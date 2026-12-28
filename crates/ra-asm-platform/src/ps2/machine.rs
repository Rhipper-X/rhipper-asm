//! The whole console, started as its power button starts it: the Emotion Engine and the I/O
//! processor both at the reset vector of one ROM, each with its memory and its devices, and the
//! SIF between them.
//!
//! The two run in turns of a few instructions, the I/O processor's clock an eighth of the other's,
//! so a run is the same run every time.

use std::collections::{BTreeMap, VecDeque};
use std::sync::LazyLock;
use std::time::Instant;

use super::drivers::{self, Drivers, line};
use super::ee::{self, Ee};
use super::front::Gs;
use super::gif::Third;
use super::iop::{self, Iop};
use super::ipu::Ipu;
use super::meters;
use super::native::{Native, Processor, Watch};
use super::vif::{Ask, Near, Unit, Vif};
use super::vu::Vu;
use super::{NTSC, RAM_SIZE, SCRATCHPAD, Timer, intc};
use crate::clock::Scheduler;
use crate::meter;

/// The boot ROM's size, and its physical address on both processors.
pub const ROM: usize = 4 << 20;
const ROM_AT: u32 = 0x1fc0_0000;
/// The fewest cycles in a turn, an instruction of the Emotion Engine each.
const TURN: u32 = 64;
/// The most of them while a processor runs: how late one can see what the other did. Entering
/// compiled code costs more than a short turn of it.
const MOST: u32 = 8 * TURN;
/// The most while both wait.
const WAIT: u32 = 16 * TURN;
/// The Emotion Engine's cycles to one instruction of the I/O processor.
const RATIO: u32 = 8;

/// The nanoseconds between two looks at the clock with nothing between them, which a part timed
/// every so many turns would be charged that many times.
static LOOK: LazyLock<u64> = LazyLock::new(|| (0..256).map(|_| Instant::now().elapsed().as_nanos() as u64).sum::<u64>() / 256);

/// The DMA controller's channels.
const GIF: usize = 2;
const FROM_IPU: usize = 3;
const TO_IPU: usize = 4;
const SIF0: usize = 5;
const SIF1: usize = 6;
const FROM_SCRATCHPAD: usize = 8;
const TO_SCRATCHPAD: usize = 9;
/// A channel runs.
const BUSY: u32 = 1 << 8;

/// The words the SIF holds between the two memories.
const FIFO: usize = 32;

/// The cycles the image unit takes for a macroblock.
const MACROBLOCK: u64 = 512;
/// The cycles after its mask is taken off in which the third path sends one packet: a program that
/// means only that one masks it again at once.
const ALONE: u64 = 256;
/// The instructions that pass between the vertical blank's mark and its interrupt. The register is
/// read past the caches, so a loop that waits for the mark sees it before the handler clears it.
const HELD: i32 = 12;
/// The turns the main processor ends at much the same place before it may be waiting there, and the
/// most of them where it was found to do something else.
const PATIENCE: u32 = 2;
const MOST_PATIENCE: u32 = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    VBlankStart,
    VBlankEnd,
    Dma(usize),
    /// The image unit is done with a macroblock.
    Macroblock,
    /// The third path to the synthesizer has been without its mask for a while.
    Open,
}

#[derive(Debug, Clone, Copy, Default)]
struct Channel {
    control: u32,
    address: u32,
    quadwords: u32,
    tag: u32,
    calls: [u32; 2],
    scratchpad: u32,
    /// Its chain's last tag was read, or it has none.
    last: bool,
}

impl Channel {
    /// It reads tags that say where its data is.
    fn chained(&self) -> bool {
        self.control >> 2 & 3 == 1
    }

    /// Whether its data in hand is its last as it starts: a chain that was stopped in the middle of
    /// a tag's data goes on with it.
    fn starts_last(&self) -> bool {
        let ends = matches!(self.control >> 28 & 7, 0 | 7) || self.control >> 31 != 0 && self.control & 1 << 7 != 0;
        !self.chained() || self.quadwords > 0 && ends
    }
}

/// One direction of the SIF.
#[derive(Debug, Default)]
struct Way {
    fifo: VecDeque<u32>,
    /// The words the I/O processor's side has left of its packet, and those that fill its last
    /// quadword.
    words: u32,
    fill: u32,
    /// Each side saw its last tag.
    ee_last: bool,
    iop_last: bool,
    /// What each side moved, which its end waits for.
    moved: u32,
}

/// Everything but the two processors.
pub struct Hardware {
    ram: Vec<u8>,
    scratchpad: Vec<u8>,
    rom: Vec<u8>,
    pub gs: Gs,
    third: Third,
    pub drivers: Drivers,
    vu0: Vu,
    vif: [Vif; 2],
    ipu: Ipu,
    /// The interrupt controller's line is still on its way, for [`HELD`].
    held: bool,
    i_stat: u32,
    i_mask: u32,
    d_stat: u32,
    d_control: u32,
    d_enable: u32,
    d_watch: u32,
    /// What the scratchpad's channels take and leave out of memory in turn.
    d_leaves: u32,
    dma: [Channel; 10],
    timers: [Timer; 4],
    /// The registers both processors see: a word each way, flags each way, the control.
    shared: [u32; 8],
    sif: [Way; 2],
    /// The memory controller's command, and the memory chips it numbered.
    rdram: (u32, u32),
    kept: BTreeMap<u32, u32>,
    /// The words compiled code was made from, for the writes that change them.
    pub(super) watch: Watch,
    clock: Scheduler<Event>,
    pub frames: u64,
    /// What the Emotion Engine's programs print.
    pub text: Vec<u8>,
    /// The addresses of neither memory nor a device that were reached, with how often.
    pub strays: BTreeMap<(bool, u32), u64>,
}

pub struct Machine {
    pub ee: Ee,
    pub iop: Iop,
    pub hardware: Hardware,
    /// Each processor is in a loop of nothing.
    idle: (bool, bool),
    /// The words the main processor waits for one of to change, in a loop that does nothing else.
    waits: Option<Vec<(u32, u32)>>,
    /// Where the last turn left it, for how many turns it is near there, and for how many it is to be
    /// before the loop is looked at.
    near: (u32, u32, u32),
    turns: u32,
    native: Native,
    /// The main processor came to its instruction by a jump, where compiled code may start.
    arrived: bool,
    /// What compiled code ran past the end of the last turn, as a negative number.
    past: i32,
    interpreted: u64,
    drivers: Side,
}

/// What of the run is the I/O processor's.
struct Side {
    native: Native,
    arrived: bool,
    past: i32,
    interpreted: u64,
}

impl Default for Side {
    fn default() -> Self {
        Self { native: Native::default(), arrived: true, past: 0, interpreted: 0 }
    }
}

impl Machine {
    /// The console with `rom` as its boot ROM, at its first instruction.
    pub fn new(mut rom: Vec<u8>) -> Self {
        rom.resize(ROM, 0);
        meter::console(meters::CONSOLE);
        let mut clock = Scheduler::default();
        clock.after(NTSC, Event::VBlankStart);
        Self {
            ee: Ee::new(),
            iop: Iop::new(),
            idle: (false, false),
            waits: None,
            near: (0, 0, PATIENCE),
            turns: 0,
            native: Native::default(),
            arrived: true,
            past: 0,
            interpreted: 0,
            drivers: Side::default(),
            hardware: Hardware {
                ram: vec![0; RAM_SIZE as usize],
                scratchpad: vec![0; 0x4000],
                rom,
                gs: Gs::new(),
                third: Third::default(),
                drivers: Drivers::new(),
                vu0: Vu::new(0x1000),
                vif: [Vif::default(), Vif::default()],
                ipu: Ipu::default(),
                held: false,
                i_stat: 0,
                i_mask: 0,
                d_stat: 0,
                d_control: 0,
                d_enable: 0x1201,
                d_watch: 0,
                d_leaves: 0,
                dma: [Channel::default(); 10],
                timers: [Timer::default(); 4],
                shared: [0; 8],
                sif: [Way::default(), Way::default()],
                rdram: (0, 0),
                kept: BTreeMap::new(),
                watch: Watch::default(),
                clock,
                frames: 0,
                text: Vec::new(),
                strays: BTreeMap::new(),
            },
        }
    }

    /// Has the main processor's code compiled as it runs.
    pub fn compile_with(&mut self, compiler: Box<dyn super::native::Compiler>) {
        self.native = Native::new(compiler);
        self.arrived = true;
    }

    /// Has the vector units' programs compiled as they come. The main processor reads the flags of
    /// the first unit, so all of them are kept there.
    pub fn compile_programs_with(&mut self, compilers: [Box<dyn super::vu::native::Compiler>; 2]) {
        let [first, second] = compilers;
        self.hardware.vu0.compile_with(first, true);
        self.hardware.gs.unit().compile_with(second, false);
    }

    /// Has the vector units' programs run both compiled and interpreted, and say where they part.
    pub fn shadow_programs(&mut self) {
        self.hardware.vu0.shadow();
        self.hardware.gs.unit().shadow();
    }

    /// The regions of code the run asked its compiler for, and those it has.
    pub fn compiled(&self) -> (usize, usize) {
        (self.native.wanted, self.native.have)
    }

    /// Writes `bytes` into the main processor's RAM at `at`.
    pub fn write_memory(&mut self, at: u32, bytes: &[u8]) {
        self.hardware.watch.write(at, bytes.len() as u32);
        self.hardware.ram[at as usize..at as usize + bytes.len()].copy_from_slice(bytes);
    }

    /// Runs the main processor alone from `from` until it stands at one of `stops`, for no more
    /// than a hundred goes.
    pub fn run_alone(&mut self, from: u32, stops: [u32; 2]) {
        self.ee.stand(from);
        self.arrived = true;
        self.native.collect();
        for _ in 0..100 {
            self.past = 0;
            self.run_main(1);
            if stops.contains(&self.ee.pc) {
                break;
            }
        }
    }

    /// How often the run entered compiled code.
    pub fn entered(&self) -> u64 {
        self.native.entered
    }

    /// The main processor for `left` instructions, less what it ran past its last turn: how many of
    /// them it interpreted.
    fn run_main(&mut self, mut left: i32) -> u32 {
        let mut interpreted = 0;
        left += self.past;
        let native = self.native.on();
        while left > 0 {
            if native
                && self.arrived
                && self.ee.straight()
                && !self.ee.interrupted(&self.hardware)
                && let Some(ran) = self.native.run(&mut self.ee, &mut self.hardware, left)
            {
                left -= ran;
                interpreted += std::mem::take(&mut self.ee.link.stepped);
                if self.ee.link.stopped == 0 {
                    continue;
                }
                // The code stopped at an instruction that is the interpreter's.
                self.ee.step(&mut self.hardware);
                (left, interpreted) = (left - 1, interpreted + 1);
                continue;
            }
            let from = self.ee.pc;
            self.ee.step(&mut self.hardware);
            self.arrived = self.ee.pc != from.wrapping_add(4) || native && self.native.enters(self.ee.pc);
            (left, interpreted) = (left - 1, interpreted + 1);
        }
        // Compiled code ends its turn where a block does.
        self.past = left;
        self.interpreted += u64::from(interpreted);
        interpreted
    }

    /// The I/O processor for `left` instructions, as [`Self::run_main`].
    fn run_drivers(&mut self, mut left: i32) {
        let side = &mut self.drivers;
        left += side.past;
        let native = side.native.on();
        while left > 0 {
            if native
                && side.arrived
                && self.iop.ready()
                && !self.iop.interrupted(&self.hardware)
                && let Some(ran) = side.native.run(&mut self.iop, &mut self.hardware, left)
            {
                left -= ran;
                side.interpreted += u64::from(std::mem::take(&mut self.iop.link.stepped));
                if self.iop.link.stopped == 0 {
                    continue;
                }
            }
            let from = self.iop.pc;
            self.iop.step(&mut self.hardware);
            side.arrived = self.iop.pc != from.wrapping_add(4) || native && side.native.enters(self.iop.pc);
            side.interpreted += 1;
            left -= 1;
        }
        side.past = left;
    }

    /// Has the I/O processor's code compiled as it runs.
    pub fn compile_drivers_with(&mut self, compiler: Box<dyn super::native::Compiler>) {
        self.drivers = Side { native: Native::new(compiler), ..Side::default() };
    }

    /// Notes the addresses the run comes to with no compiled code, for [`Self::met`].
    pub fn note(&mut self) {
        self.native.note();
        self.drivers.native.note();
    }

    /// The addresses `of` came to since the last call.
    pub fn met(&mut self, of: Processor) -> Vec<u32> {
        if of == Processor::Main { self.native.met() } else { self.drivers.native.met() }
    }

    /// The word of code at `address` as `of` sees it, of the memories code is compiled from.
    pub fn code(&mut self, of: Processor, address: u32) -> Option<u32> {
        match of {
            Processor::Main => self.ee.code(&mut self.hardware, address),
            Processor::Io => super::native::Core::code(&self.iop, &mut self.hardware, address),
        }
    }

    /// The instructions of the main processor the run interpreted.
    pub fn interpreted(&self) -> u64 {
        self.interpreted
    }

    /// [`Self::compiled`] of the I/O processor.
    pub fn drivers_compiled(&self) -> (usize, usize) {
        (self.drivers.native.wanted, self.drivers.native.have)
    }

    /// Of the I/O processor: how often the run entered compiled code, and the instructions it
    /// interpreted.
    pub fn drivers_run(&self) -> (u64, u64) {
        (self.drivers.native.entered, self.drivers.interpreted)
    }

    /// Runs the I/O processor alone, as [`Self::run_alone`].
    pub fn run_drivers_alone(&mut self, from: u32, stops: [u32; 2]) {
        self.iop.stand(from);
        self.drivers.arrived = true;
        self.drivers.native.collect();
        for _ in 0..100 {
            self.drivers.past = 0;
            self.run_drivers(1);
            if stops.contains(&self.iop.pc) {
                break;
            }
        }
        self.iop.stand(self.iop.pc);
    }

    /// Runs both processors for a turn.
    #[inline]
    pub fn turn(&mut self) {
        self.turns = self.turns.wrapping_add(1);
        let watched = meter::on();
        let sampled = watched && self.turns % meters::SAMPLED == 0;
        let ran = (self.ee.steps, self.iop.steps);
        let mut interpreted = 0;
        if self.turns % 1024 == 0 {
            self.native.collect();
            self.drivers.native.collect();
        }
        if self.hardware.held {
            if !self.idle.0 {
                interpreted = self.run_main(HELD);
            }
            self.hardware.held = false;
        }
        // A processor that waits for an interrupt in a loop of nothing need not go round it, nor
        // one that only looks whether something changed.
        let called = self.ee.interrupted(&self.hardware);
        if called || self.waits.as_ref().is_some_and(|seen| seen.iter().any(|&(at, was)| self.hardware.word(at) != was)) {
            self.waits = None;
        }
        let busy = (!self.idle.0 && self.waits.is_none() || called, !self.idle.1 || self.iop.interrupted(&self.hardware));
        // No turn goes past the next event by more than the least of one.
        let most = if busy.0 || busy.1 { MOST } else { WAIT };
        let left = self.hardware.clock.until_next().unwrap_or(0);
        let cycles = left.next_multiple_of(u64::from(TURN)).clamp(u64::from(TURN), u64::from(most)) as u32;
        if busy.0 {
            interpreted += self.run_main(cycles as i32);
            self.idle.0 = self.ee.idles(&mut self.hardware);
            self.look();
        }
        self.ee.count(cycles);
        let begun = sampled.then(Instant::now);
        // What the main processor did may have called the other.
        if busy.1 || self.iop.interrupted(&self.hardware) {
            self.run_drivers((cycles / RATIO) as i32);
            self.idle.1 = self.iop.idles(&mut self.hardware);
        }
        let between = sampled.then(Instant::now);
        self.hardware.advance(cycles);
        if watched {
            meter::add(meters::CYCLES, u64::from(cycles));
            meter::add(meters::EE_RAN, self.ee.steps - ran.0);
            meter::add(meters::INTERPRETED, u64::from(interpreted));
            meter::add(meters::IOP_RAN, self.iop.steps - ran.1);
        }
        if let (Some(begun), Some(between)) = (begun, between) {
            let nanos = |time: std::time::Duration| (time.as_nanos() as u64).saturating_sub(*LOOK) * u64::from(meters::SAMPLED);
            meter::add(meters::IOP_NANOS, nanos(between - begun));
            meter::add(meters::DEVICE_NANOS, nanos(between.elapsed()));
        }
    }

    /// Sees whether the main processor only waits, where it stays near one place.
    fn look(&mut self) {
        const NEAR: u32 = 0x100;
        let (at, turns, patience) = &mut self.near;
        if self.ee.pc.abs_diff(*at) >= NEAR {
            (*turns, *patience) = (0, PATIENCE);
        }
        (*at, *turns) = (self.ee.pc, *turns + 1);
        if *turns > *patience {
            self.waits = self.ee.waits(&mut self.hardware);
            // That may have ended anywhere, and code is only to be made from where a jump goes.
            self.arrived = self.native.enters(self.ee.pc);
            *turns = 0;
            *patience = if self.waits.is_some() { PATIENCE } else { (*patience * 2).min(MOST_PATIENCE) };
        }
    }

    /// Runs to the next vertical blank.
    pub fn frame(&mut self) {
        let before = self.hardware.frames;
        while self.hardware.frames == before {
            self.turn();
        }
    }
}

/// Gives `vif` the first of `words`, or as many as are plain data: how many that was.
fn feed_some(vif: &mut Vif, words: &[u32], unit: &mut impl Unit) -> usize {
    let data = vif.feed_data(words, unit);
    if data > 0 {
        return data;
    }
    vif.feed(words[0], unit);
    1
}

impl Hardware {
    fn advance(&mut self, cycles: u32) {
        self.drivers.tick(cycles / RATIO);
        if std::mem::take(&mut self.drivers.calls) {
            self.i_stat |= intc::SBUS;
        }
        for (n, timer) in self.timers.iter_mut().enumerate() {
            if timer.advance(u64::from(cycles)) {
                self.i_stat |= intc::TIMER0 << n;
            }
        }
        let mut left = u64::from(cycles);
        while let Some(event) = self.clock.step(&mut left) {
            match event {
                Event::VBlankStart => {
                    self.frames += 1;
                    self.gs.vblank();
                    self.i_stat |= intc::VBLANK_START;
                    self.held = true;
                    self.drivers.raise(line::VBLANK_START);
                    self.gs_interrupt();
                    self.clock.after(NTSC / 12, Event::VBlankEnd);
                    self.clock.after(NTSC, Event::VBlankStart);
                }
                Event::VBlankEnd => {
                    self.i_stat |= intc::VBLANK_END;
                    self.drivers.raise(line::VBLANK_END);
                }
                Event::Dma(n) => self.end(n),
                Event::Macroblock => {
                    self.ipu.resume();
                    self.decode();
                }
                Event::Open => self.open_third(),
            }
        }
    }

    /// A word of the Emotion Engine's RAM.
    fn word(&self, at: u32) -> u32 {
        drivers::get(&self.ram, at as usize, 4)
    }

    /// The Emotion Engine's RAM.
    pub fn memory_of_ee(&self) -> &[u8] {
        &self.ram
    }

    /// The state of the interrupts, the channels and the SIF, for a look at what each side waits
    /// for.
    pub fn report(&mut self) -> String {
        use std::fmt::Write as _;
        let mut out = format!(
            "intc {:#x} mask {:#x}  dmac {:#x}  shared {:x?}
iop stat {:#x} mask {:#x}",
            self.i_stat, self.i_mask, self.d_stat, self.shared, self.drivers.stat, self.drivers.mask
        );
        let _ = write!(
            out,
            "
vu1 {:?}  vu0 {:?}  gs {:?}",
            { self.gs.unit().ran },
            self.vu0.ran,
            self.gs.drawn()
        );
        let _ = write!(
            out,
            "
{}
{}
{}
dmac control {:#x} enable {:#x}",
            self.ipu.report(),
            self.drivers.cdvd.report(),
            self.drivers.spu.report(),
            self.d_control,
            self.d_enable
        );
        for (n, channel) in self.dma.iter().enumerate() {
            let _ = write!(
                out,
                "
channel {n}: {:#x} at {:#x} x{:#x} tag {:#x}",
                channel.control, channel.address, channel.quadwords, channel.tag
            );
        }
        for n in [drivers::SPU_0, drivers::SPU_1, drivers::SIF0, drivers::SIF1] {
            let _ = write!(
                out,
                "
iop channel {n}: {:x?}",
                self.drivers.dma[n]
            );
        }
        out
    }

    fn gs_interrupt(&mut self) {
        if self.gs.interrupt() {
            self.i_stat |= intc::GS;
        }
    }

    // region The DMA controller

    /// The bytes a DMA address names: the scratchpad with its top bit set, or RAM.
    fn quadword(&mut self, address: u32) -> &mut [u8] {
        let (memory, mask) = if address >> 31 != 0 { (&mut self.scratchpad, 0x3ff0) } else { (&mut self.ram, RAM_SIZE as usize - 16) };
        let at = address as usize & mask;
        &mut memory[at..at + 16]
    }

    fn words(&mut self, address: u32) -> [u32; 4] {
        let bytes = self.quadword(address);
        std::array::from_fn(|n| drivers::get(bytes, 4 * n, 4))
    }

    fn set_words(&mut self, address: u32, words: [u32; 4]) {
        if address >> 31 == 0 {
            self.watch.write(address & (RAM_SIZE as u32 - 16), 16);
        }
        let bytes = self.quadword(address);
        for (n, word) in words.into_iter().enumerate() {
            drivers::put(bytes, 4 * n, 4, word);
        }
    }

    /// Reads the tag at the channel's tag address: its data's place and length go to the channel,
    /// and the next tag's place. Whether it is the last.
    fn follow(&mut self, n: usize) -> bool {
        let at = self.dma[n].tag;
        // The scratchpad's own chain has its tags there, each before its data: where that goes.
        let at = if n == FROM_SCRATCHPAD { self.inside(n) } else { at };
        let [head, address, ..] = self.words(at);
        let channel = &mut self.dma[n];
        channel.quadwords = head & 0xffff;
        channel.control = channel.control & 0xffff | head & 0xffff_0000;
        if n == FROM_SCRATCHPAD {
            channel.address = address;
            return head >> 28 & 7 == 7 || head >> 31 != 0 && channel.control & 1 << 7 != 0;
        }
        let after = at.wrapping_add(16);
        let past = after.wrapping_add(16 * channel.quadwords);
        channel.address = after;
        let depth = (channel.control >> 4 & 3) as usize;
        let set_depth = |channel: &mut Channel, depth: usize| channel.control = channel.control & !0x30 | (depth as u32) << 4;
        let last = match head >> 28 & 7 {
            // The data is elsewhere, and the next tag follows this one.
            id @ (0 | 3 | 4) => {
                channel.address = address;
                channel.tag = after;
                id == 0
            }
            1 => {
                channel.tag = past;
                false
            }
            2 => {
                channel.tag = address;
                false
            }
            5 => {
                if depth < 2 {
                    channel.calls[depth] = past;
                    set_depth(channel, depth + 1);
                }
                channel.tag = address;
                false
            }
            6 if depth > 0 => {
                channel.tag = channel.calls[depth - 1];
                set_depth(channel, depth - 1);
                false
            }
            _ => true,
        };
        last || head >> 31 != 0 && channel.control & 1 << 7 != 0
    }

    /// Words for the interface of a vector unit: the whole quadwords it took. All, unless it may
    /// `stop` before one its stream does not get to.
    fn feed(&mut self, second: bool, words: &[u32], stop: bool) -> usize {
        let n = usize::from(second);
        let mut at = 0;
        while at < words.len() {
            if stop && at % 4 == 0 && self.vif[n].waits() {
                break;
            }
            at += if second {
                feed_some(&mut self.vif[1], &words[at..], &mut self.gs)
            } else {
                feed_some(&mut self.vif[0], &words[at..], &mut Near { vu: &mut self.vu0, gs: &mut self.gs })
            };
            if self.vif[n].asks.is_some() {
                self.answer(n);
            }
        }
        self.vif_interrupt(second);
        at / 4
    }

    /// Does what the stream of a vector unit asks of the third path, and has the stream go on.
    fn answer(&mut self, n: usize) {
        while let Some(ask) = self.vif[n].asks.take() {
            match ask {
                Ask::Mask(masked) => {
                    self.third.mask(masked);
                    self.clock.cancel(|event| *event == Event::Open);
                    if !masked {
                        self.go_on_third();
                        self.clock.after(ALONE, Event::Open);
                    }
                }
                Ask::End => self.open_third(),
            }
            if n == 1 {
                self.vif[1].go_on(&mut self.gs);
            } else {
                self.vif[0].go_on(&mut Near { vu: &mut self.vu0, gs: &mut self.gs });
            }
        }
    }

    /// Lets the third path go on past the first packet since its mask was taken off.
    fn open_third(&mut self) {
        self.third.open();
        self.go_on_third();
    }

    fn go_on_third(&mut self) {
        self.third.go_on(&mut self.gs);
        if self.runs(GIF) && !self.ending(GIF) && !self.third.full(&self.gs) {
            self.go_on(GIF);
        }
        self.gs_interrupt();
    }

    fn vif_interrupt(&mut self, second: bool) {
        if std::mem::take(&mut self.vif[usize::from(second)].calls) {
            self.i_stat |= intc::VIF0 << u32::from(second);
        }
        self.gs_interrupt();
    }

    /// Channel `n` is asked to run and is not held.
    fn runs(&self, n: usize) -> bool {
        self.dma[n].control & BUSY != 0 && self.d_control & 1 != 0 && self.d_enable & 1 << 16 == 0
    }

    /// Has the image unit go on, with the two channels that feed and empty it as far as they can.
    fn decode(&mut self) {
        loop {
            let mut moved = false;
            while self.runs(TO_IPU) {
                let channel = self.dma[TO_IPU];
                if channel.quadwords > 0 {
                    if !self.ipu.room() {
                        break;
                    }
                    let words = self.words(channel.address);
                    self.ipu.feed(words);
                    self.dma[TO_IPU].address = channel.address.wrapping_add(16);
                    self.dma[TO_IPU].quadwords -= 1;
                    moved = true;
                } else if channel.last {
                    self.end(TO_IPU);
                } else {
                    self.dma[TO_IPU].last = self.follow(TO_IPU);
                }
            }
            if self.ipu.run() && !self.clock.any(|event| *event == Event::Macroblock) {
                self.clock.after(MACROBLOCK, Event::Macroblock);
            }
            while self.runs(FROM_IPU) {
                let channel = self.dma[FROM_IPU];
                if channel.quadwords == 0 {
                    self.end(FROM_IPU);
                } else if let Some(words) = self.ipu.drain() {
                    self.set_words(channel.address, words);
                    self.dma[FROM_IPU].address = channel.address.wrapping_add(16);
                    self.dma[FROM_IPU].quadwords -= 1;
                    moved = true;
                } else {
                    break;
                }
            }
            // A command that found too little asks for more than it did before.
            let asks = self.runs(TO_IPU) && self.dma[TO_IPU].quadwords > 0 && self.ipu.room();
            if !moved && !asks {
                break;
            }
        }
        if std::mem::take(&mut self.ipu.calls) {
            self.i_stat |= intc::IPU;
        }
    }

    /// Starts the channels that are asked to run and are not held.
    fn start(&mut self, n: usize) {
        if !self.runs(n) {
            return;
        }
        self.ready(n);
        match n {
            FROM_IPU | TO_IPU => self.decode(),
            SIF0 | SIF1 => {
                self.sif[n - SIF0].ee_last = false;
                self.pump();
            }
            _ => self.go_on(n),
        }
    }

    /// Notes whether what channel `n` is about to move is its last.
    fn ready(&mut self, n: usize) {
        self.dma[n].last = self.dma[n].starts_last();
    }

    /// The next quadword of the scratchpad for channel `n`, as an address of the DMA's.
    fn inside(&mut self, n: usize) -> u32 {
        let at = self.dma[n].scratchpad;
        self.dma[n].scratchpad = (at + 16) & 0x3ff0;
        1 << 31 | at
    }

    /// Runs channel `n`, from its start or from where its data was held up.
    fn go_on(&mut self, n: usize) {
        let started = meter::on().then(Instant::now);
        let (moved, done) = self.transfer(n);
        if let Some(started) = started {
            meter::add(meters::DMA_NANOS, started.elapsed().as_nanos() as u64);
        }
        if done {
            self.clock.after(u64::from(moved.max(1)) * 2 + 16, Event::Dma(n));
        }
    }

    /// Moves many of the quadwords channel `n` has to move at once, where they are for a vector unit
    /// or go straight through the third path and lie together in RAM: whether it did.
    fn transfer_many(&mut self, n: usize) -> bool {
        const MANY: usize = 64;
        let channel = &self.dma[n];
        let most = match n {
            0 | 1 => MANY,
            GIF => MANY.min(self.third.straight(&self.gs)),
            _ => 0,
        };
        if most < 2 || channel.address >> 31 != 0 {
            return false;
        }
        let at = channel.address as usize & (RAM_SIZE as usize - 16);
        let count = most.min(channel.quadwords as usize).min((RAM_SIZE as usize - at) / 16);
        if count < 2 {
            return false;
        }
        let mut words = [0u32; 4 * MANY];
        for (word, bytes) in words.iter_mut().zip(self.ram[at..at + 16 * count].as_chunks::<4>().0) {
            *word = u32::from_le_bytes(*bytes);
        }
        let words = &words[..4 * count];
        // As far as the channel sees they are all gone, until the unit's stream says it stands.
        let channel = &mut self.dma[n];
        channel.quadwords -= count as u32;
        channel.address = channel.address.wrapping_add(16 * count as u32);
        let taken = if n == GIF {
            self.third.feed_straight(words, &mut self.gs);
            count
        } else {
            self.feed(n == 1, words, true)
        };
        let channel = &mut self.dma[n];
        channel.quadwords += (count - taken) as u32;
        channel.address = channel.address.wrapping_sub(16 * (count - taken) as u32);
        true
    }

    /// Runs channel `n` as far as it can: the quadwords it moved, and whether that was all.
    fn transfer(&mut self, n: usize) -> (u32, bool) {
        let mut moved = 0;
        // A chain that loops would never end: none is longer than the memory.
        while moved < 0x20_0000 {
            let count = self.dma[n].quadwords;
            while self.dma[n].quadwords > 0 {
                if n < 2 && self.vif[n].waits() || n == GIF && self.third.full(&self.gs) {
                    return (moved + count - self.dma[n].quadwords, false);
                }
                if self.transfer_many(n) {
                    continue;
                }
                let left = self.dma[n].quadwords - 1;
                self.dma[n].quadwords = left;
                let address = self.dma[n].address;
                self.dma[n].address = address.wrapping_add(16);
                match n {
                    0 | 1 => {
                        let words = self.words(address);
                        self.feed(n == 1, &words, false);
                    }
                    GIF => {
                        let [a, b, c, d] = self.words(address);
                        self.third.feed(u64::from(a) | u64::from(b) << 32, u64::from(c) | u64::from(d) << 32, &mut self.gs);
                    }
                    FROM_SCRATCHPAD | TO_SCRATCHPAD => {
                        let inside = self.inside(n);
                        let (from, to) = if n == FROM_SCRATCHPAD { (inside, address) } else { (address, inside) };
                        let words = self.words(from);
                        self.set_words(to, words);
                        // Some quadwords of memory, and then some it leaves out.
                        let (out, some) = (self.d_leaves & 0xff, self.d_leaves >> 16 & 0xff);
                        if self.dma[n].control >> 2 & 3 == 2 && some != 0 && (count - left) % some == 0 {
                            self.dma[n].address = self.dma[n].address.wrapping_add(16 * out);
                        }
                    }
                    _ => {}
                }
            }
            moved += count + 1;
            if self.dma[n].last {
                break;
            }
            if n < 2 && self.vif[n].waits() {
                return (moved, false);
            }
            let tag = self.dma[n].tag;
            self.dma[n].last = self.follow(n);
            // The tag goes along where the channel says so: its upper half to a vector unit, and all
            // of it to the scratchpad.
            if self.dma[n].control & 0x40 != 0 && matches!(n, 0 | 1 | TO_SCRATCHPAD) {
                let words = self.words(tag);
                if n == TO_SCRATCHPAD {
                    let to = self.inside(n);
                    self.set_words(to, words);
                } else {
                    self.feed(n == 1, &words[2..], false);
                }
            }
        }
        if n == GIF {
            self.gs_interrupt();
        }
        meter::add(meters::MOVED, u64::from(moved));
        (moved, true)
    }

    // region The SIF

    /// Moves what can move between the two memories, both ways.
    fn pump(&mut self) {
        while self.to_ee_from_iop() | self.to_ee() | self.to_iop_from_ee() | self.to_iop() {}
    }

    /// The I/O processor's memory to the FIFO: its tag, the two words of it that are the other
    /// side's tag, and its data to a whole quadword.
    fn to_ee_from_iop(&mut self) -> bool {
        let channel = &mut self.drivers.dma[drivers::SIF0];
        let (way, ram) = (&mut self.sif[0], &self.drivers.ram);
        if channel.control & drivers::BUSY == 0 || way.iop_last && way.words == 0 && way.fill == 0 && way.moved == 0 {
            return false;
        }
        let word = |at: u32| drivers::get(ram, at as usize & (drivers::RAM - 4), 4);
        let room = FIFO - way.fifo.len();
        if way.words > 0 {
            let count = (way.words as usize).min(room) as u32;
            way.fifo.extend((0..count).map(|n| word(channel.address + 4 * n)));
            channel.address += 4 * count;
            way.words -= count;
            way.moved += count;
            count > 0
        } else if way.fill > 0 {
            let fits = way.fill as usize <= room;
            if fits {
                way.fifo.extend((0..way.fill).map(|_| 0));
                way.fill = 0;
            }
            fits
        } else if way.iop_last {
            let moved = std::mem::take(&mut way.moved);
            self.drivers.end_after(drivers::SIF0, moved);
            true
        } else if room >= 4 {
            let (head, words) = (word(channel.tag), word(channel.tag + 4) & 0xf_ffff);
            way.fifo.extend((2..6).map(|n| word(channel.tag + 4 * n)));
            channel.tag += 16;
            channel.address = head & 0x00ff_ffff;
            way.words = words;
            way.fill = words.wrapping_neg() & 3;
            way.iop_last = head >> 30 != 0;
            way.moved += 4;
            true
        } else {
            false
        }
    }

    /// The FIFO to the Emotion Engine's memory, where its tags say.
    fn to_ee(&mut self) -> bool {
        let channel = self.dma[SIF0];
        if channel.control & BUSY == 0 {
            return false;
        }
        let way = &mut self.sif[0];
        if channel.quadwords == 0 && (way.ee_last || channel.control >> 2 & 3 == 0) {
            if !self.ending(SIF0) {
                self.clock.after(64, Event::Dma(SIF0));
            }
            return false;
        }
        if way.fifo.len() < 4 {
            return false;
        }
        let words = std::array::from_fn(|_| way.fifo.pop_front().unwrap_or(0));
        if channel.quadwords > 0 {
            self.set_words(channel.address, words);
            self.dma[SIF0].address += 16;
            self.dma[SIF0].quadwords -= 1;
        } else {
            let [head, address, ..] = words;
            way.ee_last = head >> 28 & 7 == 7 || head >> 31 != 0 && channel.control & 1 << 7 != 0;
            let channel = &mut self.dma[SIF0];
            channel.control = channel.control & 0xffff | head & 0xffff_0000;
            channel.quadwords = head & 0xffff;
            channel.address = address;
        }
        true
    }

    /// Channel `n` has moved all it had to. The image unit's two end with their last word: a program
    /// that waits for the unit alone starts them again at once.
    fn end(&mut self, n: usize) {
        self.dma[n].control &= !BUSY;
        self.d_stat |= 1 << n;
    }

    /// Whether channel `n` has its end scheduled.
    fn ending(&self, n: usize) -> bool {
        self.clock.any(|event| *event == Event::Dma(n))
    }

    fn to_iop_from_ee(&mut self) -> bool {
        let channel = self.dma[SIF1];
        if channel.control & BUSY == 0 {
            return false;
        }
        if channel.quadwords > 0 {
            if self.sif[1].fifo.len() + 4 > FIFO {
                return false;
            }
            let words = self.words(channel.address);
            self.sif[1].fifo.extend(words);
            self.dma[SIF1].address += 16;
            self.dma[SIF1].quadwords -= 1;
            return true;
        }
        if self.sif[1].ee_last || channel.control >> 2 & 3 == 0 {
            if !self.ending(SIF1) {
                self.clock.after(64, Event::Dma(SIF1));
            }
            return false;
        }
        self.sif[1].ee_last = self.follow(SIF1);
        true
    }

    /// The FIFO to the I/O processor's memory: a quadword that is its tag, and its data.
    fn to_iop(&mut self) -> bool {
        let channel = &mut self.drivers.dma[drivers::SIF1];
        let way = &mut self.sif[1];
        if channel.control & drivers::BUSY == 0 {
            return false;
        }
        if way.words > 0 {
            let count = (way.words as usize).min(way.fifo.len());
            for word in way.fifo.drain(..count) {
                let at = channel.address & (drivers::RAM as u32 - 4);
                self.drivers.watch.write(at, 4);
                drivers::put(&mut self.drivers.ram, at as usize, 4, word);
                channel.address += 4;
            }
            way.words -= count as u32;
            way.moved += count as u32;
            count > 0
        } else if way.iop_last {
            let moved = std::mem::take(&mut way.moved);
            if moved > 0 {
                self.drivers.end_after(drivers::SIF1, moved / 4);
            }
            false
        } else if way.fifo.len() >= 4 {
            let head: Vec<u32> = way.fifo.drain(..4).collect();
            channel.address = head[0] & 0x00ff_ffff;
            way.words = head[1] & 0xf_fffc;
            way.iop_last = head[0] >> 30 != 0;
            way.moved += 4;
            true
        } else {
            false
        }
    }

    // region The registers

    fn shared_for_ee(&self, n: usize) -> u32 {
        self.shared[n] | if n == 4 { 0xf000_0102 } else { 0 }
    }

    fn set_shared_by_ee(&mut self, n: usize, value: u32) {
        match n {
            2 => self.shared[2] |= value,
            3 => self.shared[3] &= !value,
            4 => {
                if value & 1 << 18 != 0 {
                    self.drivers.raise(line::SBUS);
                }
                self.shared[4] = self.shared[4] & !0x100 | value & 0x100;
            }
            _ => self.shared[n] = value,
        }
    }

    fn set_shared_by_iop(&mut self, n: usize, value: u32) {
        match n {
            0 => {}
            2 => self.shared[2] &= !value,
            3 => self.shared[3] |= value,
            4 => {
                let turned = value & 0xf0;
                if turned & 0xa0 != 0 {
                    self.shared[4] = self.shared[4] & !0xf000 | 0x2000;
                }
                if self.shared[4] & turned != 0 { self.shared[4] &= !turned } else { self.shared[4] |= turned }
            }
            6 => self.shared[6] = 0,
            _ => self.shared[n] = value,
        }
    }

    fn stray(&mut self, iop: bool, at: u32) {
        *self.strays.entry((iop, at)).or_default() += 1;
    }

    fn register(&mut self, at: u32) -> u32 {
        match at {
            0x1000_0000..=0x1000_1fff => {
                let timer = &self.timers[(at >> 11 & 3) as usize];
                match at & 0x70 {
                    0x00 => timer.count,
                    0x10 => timer.mode,
                    0x20 => timer.compare,
                    _ => timer.hold,
                }
            }
            0x1000_8000..=0x1000_dfff => {
                let Some(channel) = channel(at).map(|n| self.dma[n]) else { return 0 };
                match at & 0xf0 {
                    0x00 => channel.control,
                    0x10 => channel.address,
                    0x20 => channel.quadwords,
                    0x30 => channel.tag,
                    0x40 => channel.calls[0],
                    0x50 => channel.calls[1],
                    0x80 => channel.scratchpad,
                    _ => 0,
                }
            }
            0x1000_e000 => self.d_control,
            0x1000_e010 => self.d_stat,
            0x1000_e020 => self.d_watch,
            0x1000_e030 => self.d_leaves,
            0x1000_f520 => self.d_enable,
            0x1000_f000 => self.i_stat,
            0x1000_f010 => self.i_mask,
            0x1000_f200..=0x1000_f27f => self.shared_for_ee((at >> 4 & 7) as usize),
            0x1000_3020 => self.third.status(&self.gs),
            0x1000_3800..=0x1000_3fff => self.vif[usize::from(at & 0x400 != 0)].read(at),
            // The memory's serial line: idle, and what the chips answer.
            0x1000_f410 | 0x1000_f430 => 0,
            0x1000_f440 => self.rdram_answer(),
            _ => self.kept.get(&at).copied().unwrap_or(0),
        }
    }

    /// What the memory chips answer to the command the controller holds: the console has two.
    fn rdram_answer(&mut self) -> u32 {
        let command = self.rdram.0;
        if command >> 6 & 0xf != 0 {
            return 0;
        }
        match command >> 16 & 0xfff {
            0x21 if self.rdram.1 < 2 => {
                self.rdram.1 += 1;
                0x1f
            }
            0x23 => 0x0d0d,
            0x24 => 0x0090,
            0x40 => command & 0x1f,
            _ => 0,
        }
    }

    fn set_register(&mut self, at: u32, value: u32) {
        match at {
            0x1000_0000..=0x1000_1fff => {
                let timer = &mut self.timers[(at >> 11 & 3) as usize];
                match at & 0x70 {
                    0x00 => timer.count = value & 0xffff,
                    0x10 => timer.mode = value & 0x3ff | timer.mode & 0xc00 & !value,
                    0x20 => timer.compare = value & 0xffff,
                    _ => timer.hold = value & 0xffff,
                }
            }
            0x1000_8000..=0x1000_dfff => {
                let Some(n) = channel(at) else { return };
                // One that has moved all it had and was given more is only here still at work: its end
                // comes no sooner than the processor's turn is over.
                if at & 0xf0 == 0 && value & BUSY != 0 && self.dma[n].quadwords != 0 && self.ending(n) {
                    self.clock.cancel(|event| *event == Event::Dma(n));
                    self.end(n);
                }
                let channel = &mut self.dma[n];
                match at & 0xf0 {
                    0x00 => {
                        let ran = channel.control & BUSY != 0;
                        // A channel at work can be stopped, and nothing else of it changed: its tag
                        // stays, by which it goes on when it is started again.
                        channel.control = if ran { channel.control & !BUSY | value & BUSY } else { value };
                        if value & BUSY == 0 {
                            self.clock.cancel(|event| *event == Event::Dma(n));
                        } else if !ran {
                            self.start(n);
                        }
                    }
                    0x10 => channel.address = value & 0xffff_fff0,
                    0x20 => channel.quadwords = value & 0xffff,
                    0x30 => channel.tag = value & 0xffff_fff0,
                    0x40 => channel.calls[0] = value & 0xffff_fff0,
                    0x50 => channel.calls[1] = value & 0xffff_fff0,
                    0x80 => channel.scratchpad = value & 0x3ff0,
                    _ => {}
                }
            }
            0x1000_e000 | 0x1000_f590 => {
                let held = |this: &Self| this.d_control & 1 == 0 || this.d_enable & 1 << 16 != 0;
                let before = held(self);
                if at == 0x1000_e000 {
                    self.d_control = value
                } else {
                    self.d_enable = value
                }
                if before && !held(self) {
                    // All of them before the first runs: the image unit's two run together.
                    let starts: Vec<usize> = (0..self.dma.len()).filter(|&n| self.runs(n) && !self.ending(n)).collect();
                    for &n in &starts {
                        self.ready(n);
                    }
                    for n in starts {
                        if !self.ending(n) {
                            self.start(n);
                        }
                    }
                }
            }
            // The reset of the graphics interface drops the packet in it.
            0x1000_3000 if value & 1 != 0 => {
                self.gs.forget();
                self.third = Third::default();
                self.go_on_third();
            }
            0x1000_3010 => {
                self.third.set_mode(value);
                self.go_on_third();
            }
            0x1000_3800..=0x1000_3fff => {
                let n = usize::from(at & 0x400 != 0);
                if n == 1 {
                    self.vif[1].write(at, value, &mut self.gs);
                } else {
                    self.vif[0].write(at, value, &mut Near { vu: &mut self.vu0, gs: &mut self.gs });
                }
                self.answer(n);
                self.vif_interrupt(n == 1);
                if at & 0x1f0 == 0x10 && self.runs(n) && !self.ending(n) && !self.vif[n].waits() {
                    self.go_on(n);
                }
            }
            0x1000_e010 => self.d_stat = (self.d_stat & !(value & 0xffff)) ^ value & 0xffff_0000,
            0x1000_e020 => self.d_watch = value,
            0x1000_e030 => self.d_leaves = value,
            // A one acknowledges a line, and turns a mask over.
            0x1000_f000 => self.i_stat &= !value,
            0x1000_f010 => self.i_mask ^= value & 0x7fff,
            0x1000_f180 => self.text.push(value as u8),
            0x1000_f200..=0x1000_f27f => self.set_shared_by_ee((at >> 4 & 7) as usize, value),
            0x1000_f430 => {
                if value >> 16 & 0xfff == 0x21 && value >> 6 & 0xf == 1 && self.kept.get(&0x1000_f440).is_none_or(|v| v & 0x80 == 0) {
                    self.rdram.1 = 0;
                }
                self.rdram.0 = value & 0x7fff_ffff;
            }
            _ => {
                self.kept.insert(at, value);
            }
        }
    }

    /// The memory a physical address of the Emotion Engine's is in, and its place there.
    #[inline]
    fn memory(&mut self, at: u32) -> Option<(&mut [u8], usize)> {
        let place = at as usize;
        match at {
            0..=0x0fff_ffff if u64::from(at) < RAM_SIZE => Some((&mut self.ram, place)),
            0x1100_0000..=0x1100_ffff => Some(match at >> 14 & 3 {
                0 => {
                    self.vu0.changed = true;
                    (&mut self.vu0.program, place & 0xfff)
                }
                1 => (&mut self.vu0.memory, place & 0xfff),
                2 => {
                    let unit = self.gs.unit();
                    unit.changed = true;
                    (&mut unit.program, place & 0x3fff)
                }
                _ => (&mut self.gs.unit().memory, place & 0x3fff),
            }),
            0x1c00_0000..=0x1c1f_ffff => Some((&mut self.drivers.ram, place & (drivers::RAM - 1))),
            ROM_AT..=0x1fff_ffff => Some((&mut self.rom, place & (ROM - 1))),
            _ if at >> 28 == (SCRATCHPAD as u32) >> 28 => Some((&mut self.scratchpad, place & 0x3fff)),
            _ => None,
        }
    }

    /// Where the page of `at` is on this machine, when compiled code may read or write it there: a
    /// page with words of compiled code is written through [`Self::watch`].
    pub(super) fn page(&mut self, at: u32, store: bool) -> Option<*mut u8> {
        let of = |memory: &mut Vec<u8>, at: u32| memory[at as usize & !0xfff..].as_mut_ptr();
        match at {
            _ if u64::from(at) < RAM_SIZE => (!store || !self.watch.page(at)).then(|| of(&mut self.ram, at)),
            ROM_AT..=0x1fff_ffff if !store => Some(of(&mut self.rom, at & (ROM as u32 - 1))),
            _ if at >> 28 == (SCRATCHPAD as u32) >> 28 => Some(of(&mut self.scratchpad, at & 0x3fff)),
            _ => None,
        }
    }

    /// [`Self::page`] for the I/O processor.
    pub(super) fn page_of_iop(&mut self, at: u32, store: bool) -> Option<*mut u8> {
        match at {
            0..=0x007f_ffff => {
                let at = at & (drivers::RAM as u32 - 1);
                (!store || !self.drivers.watch.page(at)).then(|| self.drivers.ram[at as usize & !0xfff..].as_mut_ptr())
            }
            ROM_AT..=0x1fff_ffff if !store => Some(self.rom[at as usize & (ROM - 1) & !0xfff..].as_mut_ptr()),
            _ => None,
        }
    }

    fn device(&mut self, at: u32, size: u32) -> u64 {
        match at {
            0x1200_0000..=0x1200_1fff => {
                let value = self.gs.read(u64::from(at & 0x1ff0)) >> (8 * (at & 7));
                if size >= 8 { value } else { value & ((1 << (8 * size)) - 1) }
            }
            0x1000_2000..=0x1000_2fff => {
                let value = self.ipu.read(at) >> (8 * (at & 7));
                if size >= 8 { value } else { value & ((1 << (8 * size)) - 1) }
            }
            0x1000_0000..=0x1000_ffff => {
                let value = u64::from(self.register(at & !3)) >> (8 * (at & 3));
                if size >= 4 { value } else { value & ((1 << (8 * size)) - 1) }
            }
            0x1f40_2000..=0x1f40_20ff | 0x1f80_0000..=0x1f80_ffff => u64::from(self.drivers.load(at, size.min(4))),
            _ => {
                self.stray(false, at);
                0
            }
        }
    }

    fn set_device(&mut self, at: u32, size: u32, value: u64) {
        match at {
            0x1200_0000..=0x1200_1fff => {
                let (register, shift) = (u64::from(at & 0x1ff0), 8 * (at & 7));
                let whole = if size >= 8 || register == super::gs::CSR {
                    value << shift
                } else {
                    self.gs.read(register) & !(((1u64 << (8 * size)) - 1) << shift) | value << shift
                };
                self.gs.write(register, whole);
                self.gs_interrupt();
            }
            0x1000_2000..=0x1000_2fff => {
                if at & 0xf == 0 {
                    // A reset or a new command ends the wait for the last one's macroblock.
                    self.clock.cancel(|event| *event == Event::Macroblock);
                    self.ipu.resume();
                    self.ipu.write(at, value as u32);
                    self.decode();
                }
            }
            0x1000_0000..=0x1000_ffff => {
                let shift = 8 * (at & 3);
                // Where a one has an effect of its own a narrow write is no more than its bits.
                let alone = matches!(at & !3, 0x1000_e010 | 0x1000_f000 | 0x1000_f010 | 0x1000_f180);
                let whole = if size >= 4 || alone {
                    (value as u32) << shift
                } else {
                    self.register(at & !3) & !(((1u32 << (8 * size)) - 1) << shift) | (value as u32) << shift
                };
                self.set_register(at & !3, whole);
            }
            0x1f40_2000..=0x1f40_20ff | 0x1f80_0000..=0x1f80_ffff => self.drivers.store(at, size.min(4), value as u32),
            _ => self.stray(false, at),
        }
    }
}

/// The DMA channel whose registers `at` is among.
fn channel(at: u32) -> Option<usize> {
    [0x80, 0x90, 0xa0, 0xb0, 0xb4, 0xc0, 0xc4, 0xc8, 0xd0, 0xd4].into_iter().position(|page| at >> 8 & 0xff == page)
}

/// The accesses of one width: to memory, or to a device.
macro_rules! access {
    ($read:ident, $write:ident, $type:ty, $size:literal) => {
        #[inline]
        fn $read(&mut self, at: u32) -> $type {
            if let Some((memory, at)) = self.memory(at) {
                let mut bytes = [0; $size];
                bytes.copy_from_slice(&memory[at..at + $size]);
                return <$type>::from_le_bytes(bytes);
            }
            self.device(at, $size) as $type
        }

        #[inline]
        fn $write(&mut self, at: u32, value: $type) {
            if at >= ROM_AT && at < 0x2000_0000 {
                return;
            }
            if u64::from(at) < RAM_SIZE {
                self.watch.write(at, $size);
            } else if at >> 21 == 0x1c00_0000 >> 21 {
                self.drivers.watch.write(at & (drivers::RAM as u32 - 1), $size);
            }
            if let Some((memory, at)) = self.memory(at) {
                memory[at..at + $size].copy_from_slice(&value.to_le_bytes());
                return;
            }
            self.set_device(at, $size, value as u64);
        }
    };
}

impl ee::Bus for Hardware {
    access!(read8, write8, u8, 1);
    access!(read16, write16, u16, 2);
    access!(read32, write32, u32, 4);
    access!(read64, write64, u64, 8);

    fn read128(&mut self, at: u32) -> u128 {
        if let Some((memory, at)) = self.memory(at) {
            let mut bytes = [0; 16];
            bytes.copy_from_slice(&memory[at..at + 16]);
            return u128::from_le_bytes(bytes);
        }
        if at & 0xffff_f010 == 0x1000_7000 {
            let words = self.ipu.drain().unwrap_or_default();
            self.decode();
            return words.iter().rev().fold(0, |all, word| all << 32 | u128::from(*word));
        }
        u128::from(self.device(at, 8))
    }

    fn write128(&mut self, at: u32, value: u128) {
        if at >= ROM_AT && at < 0x2000_0000 {
            return;
        }
        if u64::from(at) < RAM_SIZE {
            self.watch.write(at, 16);
        } else if at >> 21 == 0x1c00_0000 >> 21 {
            self.drivers.watch.write(at & (drivers::RAM as u32 - 1), 16);
        }
        if let Some((memory, at)) = self.memory(at) {
            memory[at..at + 16].copy_from_slice(&value.to_le_bytes());
            return;
        }
        match at {
            0x1000_6000..=0x1000_6fff => {
                self.third.feed(value as u64, (value >> 64) as u64, &mut self.gs);
                self.gs_interrupt();
            }
            0x1000_4000..=0x1000_5fff => {
                let words = [0, 32, 64, 96].map(|shift| (value >> shift) as u32);
                self.feed(at & 0x1000 != 0, &words, false);
            }
            0x1000_7000..=0x1000_7fff => {
                if at & 0x10 != 0 {
                    self.ipu.feed([0, 32, 64, 96].map(|shift| (value >> shift) as u32));
                    self.decode();
                }
            }
            _ => self.set_device(at, 8, value as u64),
        }
    }

    #[inline]
    fn lines(&self) -> u32 {
        let dma = self.d_stat & (self.d_stat >> 16) & 0x63ff != 0 || self.d_stat & 1 << 15 != 0;
        u32::from(!self.held && self.i_stat & self.i_mask != 0) << 10 | u32::from(dma) << 11
    }

    fn dma_done(&self) -> bool {
        (!self.d_watch | self.d_stat) & 0x3ff == 0x3ff
    }

    fn vu0(&mut self) -> &mut Vu {
        &mut self.vu0
    }
}

impl iop::Bus for Hardware {
    #[inline]
    fn load(&mut self, at: u32, size: u32) -> u32 {
        match at {
            ROM_AT..=0x1fdf_ffff | 0x1fe0_0000..=0x1ffd_ffff => drivers::get(&self.rom, at as usize & (ROM - 1), size as usize),
            0x1d00_0000..=0x1d00_007f => {
                let n = (at >> 4 & 7) as usize;
                let value = self.shared[n] | if n == 4 { 0xf000_0002 } else { 0 };
                let value = value >> (8 * (at & 3));
                if size == 4 { value } else { value & ((1 << (8 * size)) - 1) }
            }
            0..=0x007f_ffff | 0x1f40_2000..=0x1f40_20ff | 0x1f80_0000..=0x1f90_ffff => self.drivers.load(at, size),
            // The sockets of the ROMs this console may have beside the boot ROM, empty, and the
            // caches' control.
            0x1e00_0000..=0x1eff_ffff | 0x1ffe_0100..=0x1ffe_01ff => 0,
            _ => {
                self.stray(true, at);
                0
            }
        }
    }

    #[inline]
    fn store(&mut self, at: u32, size: u32, value: u32) {
        match at {
            0x1d00_0000..=0x1d00_007f => self.set_shared_by_iop((at >> 4 & 7) as usize, value << (8 * (at & 3))),
            0..=0x007f_ffff | 0x1f40_2000..=0x1f40_20ff | 0x1f80_0000..=0x1f90_ffff => {
                self.drivers.store(at, size, value);
                // The SIF's two channels run with the other side's.
                if let 0x1f80_1528 | 0x1f80_1538 = at
                    && value & drivers::BUSY != 0
                {
                    let way = &mut self.sif[usize::from(at == 0x1f80_1538)];
                    way.iop_last = false;
                    way.moved = 0;
                    self.pump();
                }
            }
            _ => self.stray(true, at),
        }
    }

    #[inline]
    fn line(&self) -> bool {
        self.drivers.line()
    }
}

#[cfg(test)]
mod tests {
    use super::ee::Bus as _;
    use super::iop::Bus as _;
    use super::*;

    #[test]
    fn a_loop_that_only_looks_is_not_gone_round() {
        // `lw a0, 0x200(zero)`, `beqz a0, -2`, its slot, `sw a0, 0x204(zero)` and a loop of nothing.
        let wait = [0x8c04_0200, 0x1080_fffe, 0, 0xac04_0204, 0x1000_ffff, 0];
        // The same with a count of the trips, which is something done.
        let count = [0x8c04_0200, 0x24a5_0001, 0x1080_fffd, 0, 0xac04_0204, 0x1000_ffff, 0];
        for (code, waits) in [(&wait[..], true), (&count[..], false)] {
            let mut machine = Machine::new(Vec::new());
            for (n, word) in code.iter().enumerate() {
                machine.hardware.write32(0x1000 + 4 * n as u32, *word);
            }
            machine.ee.stand(0x1000);
            for _ in 0..200 {
                machine.turn();
            }
            assert_eq!(machine.waits.is_some(), waits);
            let ran = machine.ee.steps;
            machine.turn();
            assert_eq!(machine.ee.steps == ran, waits);
            assert_eq!(machine.hardware.read32(0x204), 0);
            // As the other processor or a channel would.
            machine.hardware.write32(0x200, 7);
            machine.turn();
            assert_eq!((machine.hardware.read32(0x204), machine.waits.is_none()), (7, true));
        }
    }

    #[test]
    fn a_packet_crosses_from_the_io_processor() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        // The other side waits with a chain; its tag comes with the packet.
        hardware.write32(0x1000_c000, 0x184);
        for (at, word) in [(0x100, 0xc000_0200), (0x104, 4), (0x108, 0xf000_0001), (0x10c, 0x4000), (0x200, 7), (0x20c, 9)] {
            hardware.store(at, 4, word);
        }
        hardware.store(0x1f80_152c, 4, 0x100);
        hardware.store(0x1f80_1528, 4, 0x0100_0701);
        assert_eq!((hardware.read32(0x4000), hardware.read32(0x400c)), (7, 9));
        for _ in 0..4 {
            hardware.advance(TURN);
        }
        assert_eq!(hardware.read32(0x1000_c000) & BUSY, 0);
        assert_eq!(hardware.load(0x1f80_1528, 4) & drivers::BUSY, 0);
        assert_ne!(hardware.d_stat & 1 << SIF0, 0);
        assert_ne!(hardware.drivers.stat & line::DMA, 0);
    }

    #[test]
    fn a_packet_crosses_to_the_io_processor() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        // `refe` of two quadwords: the other side's tag, and its data.
        for (at, word) in [(0x1000, 2), (0x1004, 0x2000), (0x2000, 0x4000_0300), (0x2004, 4), (0x2010, 5)] {
            hardware.write32(at, word);
        }
        hardware.write32(0x1000_c430, 0x1000);
        hardware.write32(0x1000_c400, 0x104);
        assert_eq!(hardware.load(0x300, 4), 0, "the other side has not asked for it yet");
        hardware.store(0x1f80_1538, 4, 0x0100_0300);
        assert_eq!(hardware.load(0x300, 4), 5);
    }

    #[test]
    fn a_channel_that_is_stopped_keeps_its_tag() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        // `ref` of more than the image unit holds.
        hardware.write32(0x1000, 0x3000_0080);
        hardware.write32(0x1004, 0x2000);
        hardware.write32(0x1000_b430, 0x1000);
        hardware.write32(0x1000_b400, 0x105);
        assert_eq!(hardware.read32(0x1000_b400), 0x3000_0105);
        let left = hardware.read32(0x1000_b420);
        assert!(left > 0 && left < 0x80, "{left:#x} left");
        hardware.write32(0x1000_b400, 5);
        assert_eq!(hardware.read32(0x1000_b400), 0x3000_0005);
        // Stopped, all of it is the program's.
        hardware.write32(0x1000_b400, 1);
        assert_eq!(hardware.read32(0x1000_b400), 1);
    }

    #[test]
    fn the_image_units_channel_can_be_started_again_with_its_last_word_gone() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        hardware.write32(0x1000_b410, 0x2000);
        hardware.write32(0x1000_b420, 4);
        hardware.write32(0x1000_b400, 0x101);
        assert_eq!(hardware.read32(0x1000_b400), 1);
        assert_ne!(hardware.read32(0x1000_e010) & 1 << TO_IPU, 0);
        // More than the unit holds, by a chain whose tag was read before.
        hardware.write32(0x1000_b420, 0x80);
        hardware.write32(0x1000_b400, 0x105);
        assert_eq!(hardware.read32(0x1000_b400), 0x105);
    }

    /// A program that sends two packets in one turn of the processor sends both.
    #[test]
    fn a_channel_given_more_before_its_end_is_seen_moves_that_too() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        for (from, to, word) in [(0x0, 0x2000, 7), (0x100, 0x3000, 9)] {
            hardware.set_words(1 << 31 | from, [word, 0, 0, 0]);
            hardware.write32(0x1000_d080, from);
            hardware.write32(0x1000_d010, to);
            hardware.write32(0x1000_d020, 1);
            hardware.write32(0x1000_d000, 0x100);
        }
        assert_eq!([0x2000, 0x3000].map(|at| hardware.read32(at)), [7, 9]);
        // The second is still to end, once.
        assert_eq!(hardware.read32(0x1000_d000), 0x100);
        hardware.advance(TURN);
        assert_eq!(hardware.read32(0x1000_d000), 0);
    }

    #[test]
    fn the_scratchpads_channels_take_tags_along_and_leave_parts_out() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        for n in 0..64 {
            hardware.write32(0x2000 + 4 * n, n);
        }
        // The first word of a quadword of the scratchpad.
        let there = |hardware: &mut Hardware, at: u32| hardware.words(1 << 31 | at)[0];
        // `ref` of two quadwords and the end, their tags along.
        hardware.write32(0x1000, 0x3000_0002);
        hardware.write32(0x1004, 0x2000);
        hardware.write32(0x1010, 0x7000_0000);
        hardware.write32(0x1000_d430, 0x1000);
        hardware.write32(0x1000_d400, 0x145);
        assert_eq!([0, 0x10, 0x20, 0x30].map(|at| there(&mut hardware, at)), [0x3000_0002, 0, 4, 0x7000_0000]);
        // The other way by a chain in the scratchpad: its last tag there, with the two after it.
        hardware.set_words(1 << 31, [0x7000_0002, 0x3000, 0, 0]);
        hardware.advance(TURN);
        hardware.write32(0x1000_d000, 0x104);
        assert_eq!([0x3000, 0x3010, 0x3020].map(|at| hardware.read32(at)), [0, 4, 0]);
        // One quadword of every three.
        hardware.advance(TURN);
        hardware.write32(0x1000_e030, 0x0001_0002);
        hardware.write32(0x1000_d480, 0x100);
        hardware.write32(0x1000_d410, 0x2000);
        hardware.write32(0x1000_d420, 3);
        hardware.write32(0x1000_d400, 0x109);
        assert_eq!([0x100, 0x110, 0x120].map(|at| there(&mut hardware, at)), [0, 12, 24]);
    }

    #[test]
    fn a_chain_started_while_all_are_held_runs_beside_the_image_units_other_channel() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_e000, 1);
        // A chain of one quadword runs to its end.
        hardware.write32(0x1000, 1);
        hardware.write32(0x1004, 0x2000);
        hardware.write32(0x1000_b430, 0x1000);
        hardware.write32(0x1000_b400, 0x105);
        for _ in 0..4 {
            hardware.advance(TURN);
        }
        assert_eq!(hardware.read32(0x1000_b400) & BUSY, 0);
        // The other channel waits for what the unit decodes; the next chain is started while held.
        hardware.write32(0x1000_b020, 0x30);
        hardware.write32(0x1000_b000, 0x100);
        hardware.write32(0x1000_f590, 0x11201);
        hardware.write32(0x1010, 0x3000_0080);
        hardware.write32(0x1014, 0x3000);
        hardware.write32(0x1000_b400, 0x105);
        hardware.write32(0x1000_f590, 0x1201);
        assert_eq!(hardware.read32(0x1000_b400), 0x3000_0105);
        assert!(hardware.read32(0x1000_b410) > 0x3000);
    }

    #[test]
    fn each_side_raises_its_flags_and_takes_the_others_back() {
        let mut hardware = Machine::new(Vec::new()).hardware;
        hardware.write32(0x1000_f220, 6);
        hardware.store(0x1d00_0020, 4, 2);
        hardware.store(0x1d00_0030, 4, 3);
        hardware.write32(0x1000_f230, 1);
        assert_eq!((hardware.load(0x1d00_0020, 4), hardware.read32(0x1000_f230)), (4, 2));
    }
}
