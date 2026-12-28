//! The graphics synthesizer as the console sees it: the packets of the GIF's paths and the
//! privileged registers. The chip itself (`gs`) works through what it is given on a thread of its
//! own, in order, while the console runs on. What a program can tell of it is answered here: where
//! a packet ends, and the events of the status register, which its packets carry.
//!
//! The second vector unit is a stage before it with a thread of its own too: its programs' packets
//! take their place among those of the other paths. The unit comes home when the console looks at
//! it, and at every blank.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use super::gs::{CSR, CSR_FIELD, CSR_FINISH, CSR_SIGNAL, CSR_VSINT, Chip, FINISH, FRESH, IMR, SIGNAL, field};
use super::meters;
use super::television::Picture;
use super::vif::{self, Unit, Unpack};
use super::vu::Vu;
use crate::host::Frame;
use crate::meter;

/// The words that are worth a thread's while.
const LARGE: usize = 4096;
/// The batches that may be on their way at once: a console that is this far ahead waits.
const MOST: usize = 256;

/// What the unit and the chip are to do next.
#[derive(Debug, Clone, Copy)]
enum Step {
    /// So many of the batch's words are a path's, the third one's or that of the others.
    Path {
        third: bool,
        words: usize,
    },
    Write(u64, u64),
    Blank,
    Forget,
    /// The unit's: words of a program for its place, packed data, and a start. The unit's thread
    /// puts the packets its programs send in their place.
    Load {
        at: usize,
        words: usize,
    },
    Unpack(Unpack, usize),
    Start {
        at: Option<u16>,
        top: u16,
        itop: u16,
    },
    /// The console asks for the unit back.
    Home,
    /// The picture of the blank that was.
    Show,
}

/// Steps in order, with the words of their packets.
#[derive(Default)]
struct Batch {
    steps: Vec<Step>,
    words: Vec<u32>,
    /// The unit, once it has something to do.
    unit: Option<Box<Vu>>,
    /// Whether any step is the unit's.
    units: bool,
    /// What the chip showed.
    picture: Option<Picture>,
}

/// The unit's thread: the unit while it is there, and the events its packets had in them.
#[derive(Default)]
struct Away {
    unit: Option<Box<Vu>>,
    events: u64,
    path: Packet,
}

impl Batch {
    fn give(&mut self, third: bool, words: &[u32]) {
        match self.steps.last_mut() {
            Some(Step::Path { third: last, words: count }) if *last == third => *count += words.len(),
            _ => self.steps.push(Step::Path { third, words: words.len() }),
        }
        self.words.extend_from_slice(words);
    }

    /// Does the unit's steps, and leaves the chip's in `out` with what the unit made of them.
    fn go_through(&mut self, away: &mut Away, out: &mut Self, home: &Sender<(Box<Vu>, u64)>) {
        if let Some(unit) = self.unit.take() {
            away.unit = Some(unit);
        }
        let Away { unit, events, path } = away;
        let there = "the unit is there while it has something to do";
        let mut left = self.words.as_slice();
        let mut next = |count: usize| {
            let (these, rest) = left.split_at(count);
            left = rest;
            these
        };
        for step in self.steps.drain(..) {
            match step {
                Step::Path { third, words } => out.give(third, next(words)),
                Step::Load { at, words } => vif::load(unit.as_mut().expect(there), at, next(words)),
                Step::Unpack(mut unpack, words) => unpack.write(next(words), &mut unit.as_mut().expect(there).memory),
                Step::Start { at, top, itop } => {
                    let unit = unit.as_mut().expect(there);
                    (unit.top, unit.itop) = (top, itop);
                    unit.run(at, &mut |memory, at| {
                        vif::kick(memory, at, |words| {
                            *events |= path.follow(words);
                            out.give(false, words);
                        });
                    });
                }
                // A console that is gone needs it no more.
                Step::Home => drop(home.send((unit.take().expect(there), std::mem::take(events)))),
                other => out.steps.push(other),
            }
        }
        self.words.clear();
        self.units = false;
    }

    fn play(&mut self, chip: &mut Chip) {
        let mut left = self.words.as_slice();
        for step in self.steps.drain(..) {
            match step {
                Step::Path { third, words } => {
                    let (these, rest) = left.split_at(words);
                    left = rest;
                    if third { chip.third_all(these) } else { chip.gif_all(these) }
                }
                Step::Write(offset, value) => chip.write(offset, value),
                Step::Blank => chip.vblank(),
                Step::Forget => chip.forget(),
                Step::Show => self.picture = Some(chip.show()),
                Step::Load { .. } | Step::Unpack(..) | Step::Start { .. } | Step::Home => unreachable!("the unit's own"),
            }
        }
        self.words.clear();
    }
}

/// How far a path is in its packet.
#[derive(Debug, Clone, Copy, Default)]
struct Packet {
    /// The quadwords of data the last tag has left, and whether it is the packet's last.
    left: usize,
    open: bool,
    /// The registers of each quadword, where one of them may be an address and data.
    registers: Option<(u64, usize)>,
    at: usize,
}

impl Packet {
    /// Follows `words`, and returns the events they have in them.
    fn follow(&mut self, words: &[u32]) -> u64 {
        let mut events = 0;
        let mut left = words;
        while let [a, b, c, d, rest @ ..] = left {
            if self.left == 0 {
                self.begin(u64::from(*a) | u64::from(*b) << 32, u64::from(*c) | u64::from(*d) << 32);
                left = rest;
                continue;
            }
            let count = self.left.min(left.len() / 4);
            let (data, rest) = left.split_at(4 * count);
            if let Some((registers, each)) = self.registers {
                for quadword in data.as_chunks::<4>().0 {
                    if registers >> (4 * self.at) & 0xf == 0xe {
                        events |= match quadword[2] as u8 {
                            SIGNAL => CSR_SIGNAL,
                            FINISH => CSR_FINISH,
                            _ => 0,
                        };
                    }
                    self.at = (self.at + 1) % each;
                }
            }
            self.left -= count;
            left = rest;
        }
        events
    }

    fn begin(&mut self, tag: u64, registers: u64) {
        let loops = field(tag, 0, 15) as usize;
        let each = match field(tag, 60, 4) as usize {
            0 => 16,
            count => count,
        };
        let format = field(tag, 58, 2);
        self.left = match format {
            0 => loops * each,
            1 => (loops * each).div_ceil(2),
            _ => loops,
        };
        self.open = tag & 0x8000 == 0;
        self.at = 0;
        let addressed = format == 0 && (0..each).any(|n| registers >> (4 * n) & 0xf == 0xe);
        self.registers = addressed.then_some((registers, each));
    }

    /// Whether the next quadword begins a packet.
    fn is_over(&self) -> bool {
        self.left == 0 && !self.open
    }
}

struct Threads {
    give: Sender<Batch>,
    /// Never locked: only the console's own thread looks at them.
    done: Mutex<Receiver<Batch>>,
    home: Mutex<Receiver<(Box<Vu>, u64)>>,
}

pub struct Gs {
    /// The second vector unit, whose programs send most of the packets: here, or with its thread.
    unit: Option<Box<Vu>>,
    /// Its programs' packets carry events, so the console waits for each of them.
    in_step: bool,
    chip: Arc<Mutex<Chip>>,
    threads: Option<Threads>,
    /// The pictures done, and how many were asked for and not given yet.
    pictures: VecDeque<Picture>,
    asked: usize,
    /// How many batches are on their way.
    flying: usize,
    batch: Batch,
    room: Vec<Batch>,
    pub csr: u64,
    pub imr: u64,
    privileged: BTreeMap<u64, u64>,
    path: Packet,
    third: Packet,
}

impl Default for Gs {
    fn default() -> Self {
        Self::new()
    }
}

impl Gs {
    pub fn new() -> Self {
        Self {
            unit: Some(Box::new(Vu::new(0x4000))),
            in_step: false,
            threads: None,
            pictures: VecDeque::new(),
            asked: 0,
            flying: 0,
            batch: Batch::default(),
            room: Vec::new(),
            csr: FRESH,
            imr: 0x7f00,
            privileged: BTreeMap::new(),
            path: Packet::default(),
            third: Packet::default(),
            chip: Arc::new(Mutex::new(Chip::new())),
        }
    }

    // region The paths

    /// A quadword of a GIF path: a tag, or the data the tag in flight says it is.
    pub fn gif(&mut self, low: u64, high: u64) {
        self.gif_all(&words(low, high));
    }

    /// Quadwords of a GIF path, four words each.
    pub fn gif_all(&mut self, words: &[u32]) {
        self.csr |= self.path.follow(words);
        self.give(false, words);
    }

    /// A quadword of the third path, which can stop halfway while others pass.
    pub fn third(&mut self, low: u64, high: u64) {
        self.third_all(&words(low, high));
    }

    pub fn third_all(&mut self, words: &[u32]) {
        self.csr |= self.third.follow(words);
        self.give(true, words);
    }

    /// Whether the third path is between two packets.
    pub fn third_idle(&self) -> bool {
        self.third.is_over()
    }

    /// The quadwords of data the third path's last tag has left.
    pub fn third_left(&self) -> usize {
        self.third.left
    }

    /// Whether the path's packet ended: its last tag had the end bit and its data is through.
    pub fn idle(&self) -> bool {
        self.path.is_over()
    }

    /// Drops the packets in flight: the next quadword is a tag.
    pub fn forget(&mut self) {
        (self.path, self.third) = (Packet::default(), Packet::default());
        self.batch.steps.push(Step::Forget);
    }

    fn give(&mut self, third: bool, words: &[u32]) {
        self.batch.give(third, words);
        self.send_large();
    }

    // endregion

    // region The unit

    /// The second vector unit, once it is through with everything it was given.
    pub fn unit(&mut self) -> &mut Vu {
        if self.unit.is_none() {
            self.batch.steps.push(Step::Home);
            self.batch.units = true;
            self.send();
            let started = meter::on().then(Instant::now);
            let threads = self.threads.as_mut().expect("the unit is with its thread");
            let home = threads.home.get_mut().unwrap_or_else(PoisonError::into_inner).recv();
            let (unit, events) = home.expect("the unit's thread is there while it has the unit");
            if let Some(started) = started {
                meter::add(meters::WAIT_NANOS, started.elapsed().as_nanos() as u64);
            }
            self.unit = Some(unit);
            self.csr |= events;
            self.in_step |= events != 0;
        }
        self.unit.as_mut().expect("the unit came home")
    }

    /// Has the unit do `step` with `words`.
    fn work(&mut self, step: Step, words: &[u32]) {
        if let Some(unit) = self.unit.take() {
            self.batch.unit = Some(unit);
        }
        self.batch.units = true;
        self.batch.steps.push(step);
        self.batch.words.extend_from_slice(words);
        self.send_large();
    }

    // endregion

    // region The privileged registers

    pub fn read(&self, offset: u64) -> u64 {
        match offset & !0xf {
            CSR => self.csr,
            IMR => self.imr,
            other => self.privileged.get(&other).copied().unwrap_or(0),
        }
    }

    pub fn write(&mut self, offset: u64, value: u64) {
        match offset & !0xf {
            CSR => {
                // A one acknowledges an event; the reset bit clears the chip's state.
                self.csr &= !(value & 0x1f);
                if value & 0x200 != 0 {
                    (self.csr, self.imr) = (FRESH, 0x7f00);
                    self.privileged.clear();
                    (self.path, self.third) = (Packet::default(), Packet::default());
                    self.batch.steps.push(Step::Write(CSR, value));
                }
            }
            IMR => self.imr = value & 0x7f00,
            other => {
                self.privileged.insert(other, value);
                self.batch.steps.push(Step::Write(other, value));
            }
        }
    }

    /// The vertical blank: the status register's event, and the field that alternates. The events
    /// of the unit's packets, if there are any, are known by now.
    pub fn vblank(&mut self) {
        self.unit();
        self.csr |= CSR_VSINT;
        self.csr ^= CSR_FIELD;
        self.batch.steps.push(Step::Blank);
        self.send();
    }

    /// Whether an event the interrupt mask lets through is pending.
    pub fn interrupt(&self) -> bool {
        (self.csr & 0x1f) & !(self.imr >> 8) != 0
    }

    // endregion

    // region What the chip made of it

    /// The picture as a person sees it on the television, now. Called at the blank.
    pub fn screen(&mut self) -> Frame {
        let mut chip = self.chip();
        let started = meter::on().then(Instant::now);
        let screen = chip.screen();
        if let Some(started) = started {
            meter::add(meters::WAIT_NANOS, started.elapsed().as_nanos() as u64);
        }
        drop(chip);
        self.pictures.clear();
        self.asked = 0;
        screen
    }

    /// Asks for this blank's picture, and gives the last one's: the chip draws the one while the
    /// console goes on with the next. None at first.
    pub fn next_screen(&mut self) -> Option<Frame> {
        self.batch.steps.push(Step::Show);
        self.send();
        self.asked += 1;
        if self.asked == 1 {
            return None;
        }
        let started = meter::on().then(Instant::now);
        while self.pictures.is_empty() {
            self.wait();
        }
        let picture = self.pictures.pop_front().map(Picture::take);
        if let Some(started) = started {
            meter::add(meters::WAIT_NANOS, started.elapsed().as_nanos() as u64);
        }
        self.asked -= 1;
        picture
    }

    /// The picture of one field.
    pub fn frame(&mut self) -> Frame {
        let mut chip = self.chip();
        chip.flush();
        chip.frame()
    }

    /// Has the host's graphics processor draw from here on, a picture of `scale` pixels for each of
    /// the console's across and down (1, 2, 4 or 8), and says which that is.
    ///
    /// # Errors
    ///
    /// Why there is none that can: the software renderer goes on.
    pub fn accelerate(&mut self, scale: u32) -> Result<String, String> {
        self.chip().accelerate(scale)
    }

    /// The primitives and the pixels drawn so far.
    pub fn drawn(&self) -> [u64; 2] {
        self.chip.lock().unwrap_or_else(PoisonError::into_inner).drawn
    }

    /// The chip once it is through with everything it was given.
    fn chip(&mut self) -> MutexGuard<'_, Chip> {
        if self.threads.is_some() || self.batch.units {
            self.send();
            let started = meter::on().then(Instant::now);
            while self.flying > 0 {
                self.wait();
            }
            if let Some(started) = started {
                meter::add(meters::WAIT_NANOS, started.elapsed().as_nanos() as u64);
            }
        }
        let mut chip = self.chip.lock().unwrap_or_else(PoisonError::into_inner);
        // What was too little for the thread.
        self.batch.play(&mut chip);
        chip
    }

    // endregion

    // region The threads

    fn send_large(&mut self) {
        if self.batch.words.len() >= LARGE {
            self.send();
        }
    }

    /// Has the threads go on with what there is.
    fn send(&mut self) {
        if self.batch.steps.is_empty() {
            return;
        }
        while let Some(batch) = self.done().and_then(|done| done.try_recv().ok()) {
            self.take(batch);
        }
        if self.flying >= MOST {
            self.wait();
        }
        let batch = std::mem::replace(&mut self.batch, self.room.pop().unwrap_or_default());
        let threads = self.threads.get_or_insert_with(|| start(self.chip.clone()));
        assert!(threads.give.send(batch).is_ok(), "the synthesizer's thread is gone");
        self.flying += 1;
    }

    fn done(&mut self) -> Option<&Receiver<Batch>> {
        self.threads.as_mut().map(|threads| &*threads.done.get_mut().unwrap_or_else(PoisonError::into_inner))
    }

    fn wait(&mut self) {
        let batch = self.done().and_then(|done| done.recv().ok());
        self.take(batch.expect("the synthesizer's thread is there while a batch is on its way"));
    }

    fn take(&mut self, mut batch: Batch) {
        self.flying -= 1;
        self.pictures.extend(batch.picture.take());
        self.room.push(batch);
    }

    // endregion
}

fn words(low: u64, high: u64) -> [u32; 4] {
    [low as u32, (low >> 32) as u32, high as u32, (high >> 32) as u32]
}

impl Unit for Gs {
    fn load(&mut self, at: usize, words: &[u32]) {
        self.work(Step::Load { at, words: words.len() }, words);
    }

    fn unpack(&mut self, mut unpack: Unpack, data: &[u32]) -> [u32; 4] {
        if unpack.sums() {
            // The next one needs the row this one leaves.
            unpack.write(data, &mut self.unit().memory);
        } else {
            self.work(Step::Unpack(unpack, data.len()), data);
        }
        unpack.row
    }

    fn start(&mut self, at: Option<u16>, top: u16, itop: u16) {
        self.work(Step::Start { at, top, itop }, &[]);
        if self.in_step {
            self.unit();
        }
    }

    fn packet(&mut self, words: &[u32]) {
        self.gif_all(words);
    }
}

/// Starts the unit's thread and the chip's behind it.
fn start(chip: Arc<Mutex<Chip>>) -> Threads {
    let (give, given) = channel::<Batch>();
    let (on, batches) = channel::<Batch>();
    let (back, done) = channel();
    let (send_home, home) = channel();
    let programs = move || {
        crate::thread::ahead();
        let (mut away, mut out) = (Away::default(), Batch::default());
        // The console's end of the channel closes with it.
        while let Ok(mut batch) = given.recv() {
            if batch.units {
                batch.go_through(&mut away, &mut out, &send_home);
                std::mem::swap(&mut batch, &mut out);
            }
            if on.send(batch).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("vector unit".into()).spawn(programs).expect("a thread for the vector unit");
    let work = move || {
        crate::thread::ahead();
        while let Ok(mut batch) = batches.recv() {
            let begun = meter::on().then(Instant::now);
            batch.play(&mut chip.lock().unwrap_or_else(PoisonError::into_inner));
            if let Some(begun) = begun {
                meter::add(meters::GS_NANOS, begun.elapsed().as_nanos() as u64);
            }
            if back.send(batch).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("synthesizer".into()).spawn(work).expect("a thread for the synthesizer");
    Threads { give, done: Mutex::new(done), home: Mutex::new(home) }
}

#[cfg(test)]
mod tests {
    use super::super::gs::BGCOLOR;
    use super::*;

    #[test]
    fn a_packets_end_and_its_events_are_known_at_once() {
        let mut gs = Gs::new();
        // Two loops of an address and data and of a vertex, the last tag of the packet.
        gs.gif(2 | 0x8000 | 2 << 60, 0x5e);
        assert!(!gs.idle());
        for register in [0x61, 0, 0x50, 0] {
            gs.gif(0, register);
        }
        assert!(gs.idle());
        gs.vblank();
        assert_eq!(gs.read(CSR) & 0xf, CSR_FINISH | CSR_VSINT);
        assert!(!gs.interrupt(), "every event is masked at first");
        gs.write(IMR, 0x7700);
        assert!(gs.interrupt());
        gs.write(CSR, CSR_VSINT);
        assert_eq!(gs.read(CSR) & 0xf, CSR_FINISH);
        // The third path's packet goes on past a tag that is not the last.
        gs.third(1 | 2 << 58, 0);
        gs.third(0, 0);
        assert!(!gs.third_idle() && gs.idle());
    }

    #[test]
    fn a_program_of_the_unit_runs_beside_and_its_events_are_known_at_the_blank() {
        let mut gs = Gs::new();
        // `xgkick vi00` and the end, its slot behind it.
        gs.load(0, &[0x8000_06fc, 0x02ff, 0x8000_033c, 0x4000_02ff, 0x8000_033c, 0x02ff]);
        // A packet of one register: an event.
        let mut vif = vif::Vif::default();
        for word in [0x0100_0101, 0x6c02_0000, 1 | 0x8000, 1 << 28, 0xe, 0, 0, 0, 0x61, 0, 0x1400_0000] {
            vif.feed(word, &mut gs);
        }
        assert!(gs.unit.is_none(), "with its thread");
        gs.vblank();
        assert_eq!(gs.read(CSR) & 0xf, CSR_FINISH | CSR_VSINT);
        assert_eq!(gs.unit().ran[0], 1);
        // From here on the console waits for each.
        gs.write(CSR, CSR_FINISH);
        vif.feed(0x1400_0000, &mut gs);
        assert_ne!(gs.read(CSR) & CSR_FINISH, 0);
    }

    #[test]
    fn a_picture_asked_for_comes_at_the_next_blank() {
        let (mut gs, mut now) = (Gs::new(), Gs::new());
        let mut shown = Vec::new();
        for frame in 0..4 {
            for gs in [&mut gs, &mut now] {
                // Another colour behind the picture each time.
                gs.write(BGCOLOR, 0x10 << frame);
                gs.vblank();
            }
            let last = gs.next_screen();
            assert_eq!(last.map(|picture| picture.pixels), shown.last().cloned());
            shown.push(now.screen().pixels);
        }
        // One asked for at once leaves none behind.
        gs.vblank();
        gs.screen();
        gs.vblank();
        assert!(gs.next_screen().is_none());
    }

    #[test]
    fn the_chip_does_what_it_is_given_in_order() {
        let mut gs = Gs::new();
        let mut alone = Chip::new();
        // A point of each colour and place, in more packets than a batch holds.
        for n in 0..5000u64 {
            let packet = [
                [1 | 0x8000 | 4 << 60, 0xeeee],
                [10 << 16, 0x4c],
                [639 << 16 | 447 << 48, 0x40],
                [n.wrapping_mul(0x0123_4567) & 0xffff_ffff, 0x01],
                [(n % 640) << 4 | (n / 640) << 20, 0x05],
            ];
            for [low, high] in packet {
                gs.gif(low, high);
                alone.gif(low, high);
            }
        }
        for (offset, value) in [(0, 1), (0x70, 10 << 9), (0x80, 639 << 32 | 447 << 44)] {
            gs.write(offset, value);
            alone.write(offset, value);
        }
        gs.vblank();
        alone.vblank();
        alone.flush();
        assert!(gs.frame().pixels == alone.frame().pixels);
        assert_eq!(gs.drawn(), alone.drawn);
        assert!(gs.frame().pixels.iter().any(|pixel| *pixel != 0));
    }
}
