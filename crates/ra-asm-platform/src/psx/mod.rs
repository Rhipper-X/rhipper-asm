//! The PlayStation: the devices behind its I/O ports (the interrupt controller, the DMA
//! channels, the three timers, the controller port, the CD-ROM controller, the GPU and the SPU)
//! and its BIOS, over the host.
//!
//! The machine's time is the cycles of its 33.8688 MHz processor. A vertical blank comes once a
//! frame's worth of them: the picture is presented, the sound mixed since the last one is played,
//! and the interrupt is raised.

mod bios;
pub mod boot;
pub mod card;
mod cdrom;
pub mod gpu;
pub mod gte;
pub mod mdec;
pub mod meters;
pub mod spu;

use crate::clock::Scheduler;
use crate::host::Host;
use crate::{Answer, Block, Delivery, Memory, MemoryExt, Platform, Stop, meter, pad};

/// Main RAM at its `kseg0` address, where a DMA address lands.
pub const RAM: u64 = 0x8000_0000;
/// The I/O ports, at their physical address.
pub const PORTS: u64 = 0x1f80_1000;
pub const PORTS_LEN: u64 = 0x2000;
/// The cache control register, which is in no mirror.
pub const CACHE_CONTROL: u64 = 0xfffe_0130;
/// The third expansion region, at its physical address: nothing is on it in a retail console.
pub const EXPANSION3: u64 = 0x1fa0_0000;
pub const EXPANSION3_LEN: u64 = 0x20_0000;

/// The processor's cycles in a second.
pub const CLOCK: u64 = 33_868_800;
/// The video clock's cycles in a scanline of each television system, at 11/7 of the processor's,
/// and of them the part a line shows whatever its width: the rest is the horizontal blank.
const NTSC_LINE: u64 = 3413;
const PAL_LINE: u64 = 3406;
const SHOWN: u64 = 2560;
/// The processor's cycles in a frame of each television system, and its scanlines. A line of the
/// American one is 3413.6 of the video clock's cycles on average, which makes the frame the
/// 571312 cycles a console counts between two vertical blanks.
const NTSC: (u64, u64) = (263 * 34_136 * 7 / 110, 263);
const PAL: (u64, u64) = (314 * PAL_LINE * 7 / 11, 314);
/// The cycles from the last bit of a byte sent to a controller to the controller's acknowledge.
const JOY_ACK: u64 = 170;

/// The interrupt controller's lines.
pub mod irq {
    pub const VBLANK: u32 = 1 << 0;
    pub const GPU: u32 = 1 << 1;
    pub const CDROM: u32 = 1 << 2;
    pub const DMA: u32 = 1 << 3;
    pub const TIMER0: u32 = 1 << 4;
    pub const CONTROLLER: u32 = 1 << 7;
    pub const SPU: u32 = 1 << 9;
}

/// The devices by their ports.
pub const BLOCKS: [Block; 12] = [
    Block::new("memctl", 0x1f80_1000, 0x40),
    Block::new("joy", 0x1f80_1040, 0x10),
    Block::new("sio", 0x1f80_1050, 0x10),
    Block::new("memctl", 0x1f80_1060, 0x10),
    Block::new("irq", 0x1f80_1070, 0x10),
    Block::new("dma", 0x1f80_1080, 0x80),
    Block::new("timer", 0x1f80_1100, 0x30),
    Block::new("cdrom", 0x1f80_1800, 0x10),
    Block::new("gpu", 0x1f80_1810, 0x10),
    Block::new("mdec", 0x1f80_1820, 0x10),
    Block::new("spu", 0x1f80_1c00, 0x400),
    Block::new("exp2", 0x1f80_2000, 0x1000),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Event {
    VBlank,
    /// The byte sent to the controller port is out, and the device's answer is in.
    JoyByte,
    JoyAck,
    /// The last slice of the channel's transfer is off the bus: its busy bit clears.
    Dma(u8),
}

/// A word the DMA moves between the RAM and a device, in sixteenths of a cycle: one cycle, and
/// once every sixteen words the RAM's next row (psx-spx's 110h cycles for 100h words).
const DMA_WORD: u64 = 17;
/// The cycles from a block of the block mode or a node of a list to the next, as the device asks
/// for it again: the console's ten a block of `dma/chopping` past its words.
const DMA_REQUEST: u64 = 10;
/// The cycles a node of a list holds the bus past its words, its header read and the next node's
/// address taken: a list that points at itself has `dma/chain-looping`'s work of 16040 cycles
/// take 25632.
const DMA_NODE: u64 = 5;
/// The cycles each window of a chopped transfer gives the bus over in, past the processor's own
/// (`dma/chopping`: a window takes its processor's cycles and six).
const DMA_CHOP: u64 = 6;

/// A channel's transfer under way. Its data moved as it started; its time is the bus's, slice by
/// slice: each holds the processor off the bus for its words, and the processor runs in the gap
/// before the next. A burst is one slice, a chopped burst one a window, the block mode one a
/// block, a list one a node.
#[derive(Debug, Clone)]
struct Transfer {
    /// The words of each slice; none of a list, whose nodes are read as the channel comes to them.
    slices: Vec<u32>,
    list: bool,
    next: usize,
    /// The cycle the next slice takes the bus at.
    due: u64,
    /// A word's time in sixteenths of a cycle, and the cycles a slice holds the bus past its words.
    word: u64,
    overhead: u64,
    /// The cycles from a slice to the next, and of them those for each word of the slice.
    gap: u64,
    gap_word: u64,
    /// The sixteenths of a cycle the slices so far left over.
    fraction: u64,
    /// The cycle each slice may take the bus at the earliest: a block or a node to the GPU waits
    /// for its FIFO to empty of the commands before it.
    ready: Vec<u64>,
    /// The transfer's words that are pixels of an image load, which the GPU writes as they come,
    /// and the words its slices so far moved.
    image: std::ops::Range<u64>,
    moved: u64,
    /// A block of the block mode to the GPU is asked for once the GPU wrote the one before.
    drains: bool,
}

impl Transfer {
    /// Takes the next slice: the cycles it holds the bus, the gap after it, and whether it was
    /// the last.
    fn take(&mut self) -> (u64, u64, bool) {
        let words = self.slices.get(self.next).map_or(0, |&words| u64::from(words));
        self.fraction += words * self.word;
        let hold = self.fraction / 16 + self.overhead;
        self.fraction %= 16;
        self.next += 1;
        (hold, self.gap + words * self.gap_word, self.next >= self.slices.len())
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Timer {
    value: u32,
    mode: u32,
    target: u32,
    /// The upper half of the word last written to the target, which no counting reads and a
    /// read of the whole word gives back.
    above_target: u32,
    /// The cycles counted toward the next tick of the third timer's divided clock.
    fraction: u64,
    /// A one-shot timer raised its interrupt.
    fired: bool,
    /// The ticks of its clock the counter keeps its value for: a write holds it two of the
    /// processor's clock and none of the video's, and a reset at the target holds zero two.
    hold: u64,
    /// The counter shows its target, and the next tick resets it.
    reached: bool,
    /// A timer that paused until its blank came runs free since.
    free: bool,
}

impl Timer {
    /// Moves the counter on by `ticks` of its clock; whether it raised its interrupt.
    fn count(&mut self, mut ticks: u64) -> bool {
        let mut raised = false;
        while ticks > 0 {
            if self.hold > 0 {
                let held = ticks.min(self.hold);
                self.hold -= held;
                ticks -= held;
            } else if self.reached {
                // At the target the counter goes round in the target and two ticks, the target's
                // hit in each: rounds past the first change only what a toggle keeps.
                let round = u64::from(self.target) + 2;
                if ticks > round && self.target < 0xffff {
                    let rounds = (ticks - 1) / round;
                    ticks -= rounds * round;
                    self.mode |= 1 << 11;
                    if self.mode & 0x10 != 0 {
                        for _ in 0..2 - rounds % 2 {
                            raised |= self.request();
                        }
                    }
                    continue;
                }
                self.reached = false;
                self.value = 0;
                self.hold = 1;
                ticks -= 1;
            } else if self.value == 0xffff {
                // An overflow keeps zero for one tick only.
                self.value = 0;
                ticks -= 1;
            } else {
                let to_target = if self.target > self.value { self.target - self.value } else { 0xffff };
                let step = ticks.min(u64::from(to_target.min(0xffff - self.value)));
                self.value += step as u32;
                ticks -= step;
                if self.value == self.target {
                    self.mode |= 1 << 11;
                    self.reached = self.mode & 0x08 != 0;
                    if self.mode & 0x10 != 0 {
                        raised |= self.request();
                    }
                }
                if self.value == 0xffff {
                    self.mode |= 1 << 12;
                    if self.mode & 0x20 != 0 {
                        raised |= self.request();
                    }
                }
            }
        }
        raised
    }

    /// A condition of the interrupt met: whether the line goes up. A one-shot timer requests once
    /// a write of its mode; a toggling one inverts its request bit, and the line goes up as the
    /// bit goes to zero; a pulse leaves the bit set.
    fn request(&mut self) -> bool {
        if self.fired && self.mode & 0x40 == 0 {
            return false;
        }
        self.fired = true;
        if self.mode & 0x80 == 0 {
            return true;
        }
        self.mode ^= 1 << 10;
        self.mode & (1 << 10) == 0
    }
}

/// The video clock's cycles in a line of a frame of `lines`.
fn line_clocks(lines: u64) -> u64 {
    if lines == NTSC.1 { NTSC_LINE } else { PAL_LINE }
}

/// What a transfer of the controller port speaks to: the first byte is its address.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Addressed {
    Pad,
    Card,
}

/// The state of a memory card slot: tried but failed, or loaded.
enum CardSlot {
    Failed,
    Loaded(Box<dyn crate::host::File>),
}

#[derive(Default)]
struct Joy {
    ports: [pad::Port; 2],
    slots: [card::Slot; 2],
    /// The device each port's transfer in flight speaks to.
    addressed: [Option<Addressed>; 2],
    /// The answer to the byte on the wire, and whether the device acknowledges it.
    incoming: Option<(u8, bool)>,
    received: Option<u8>,
    control: u16,
    mode: u16,
    baud: u16,
    interrupt: bool,
}

pub struct Psx {
    host: Host,
    clock: Scheduler<Event>,
    i_stat: u32,
    i_mask: u32,
    /// The interrupts raised and not yet offered to the program.
    fresh: u32,
    pub gpu: gpu::Gpu,
    pub spu: spu::Spu,
    pub mdec: mdec::Mdec,
    cdrom: cdrom::Cdrom,
    /// The DMA channels' three registers each, then the control and the interrupt registers.
    dma: [[u32; 3]; 7],
    /// Each channel's transfer while it still has slices to come.
    transfers: [Option<Transfer>; 7],
    /// The channels started in the burst mode before their device asked, a bit each: each starts
    /// when its device does.
    waiting: u8,
    dpcr: u32,
    dicr: u32,
    timers: [Timer; 3],
    joy: Joy,
    /// The serial port's mode, control, misc and baud registers, a halfword each.
    sio: [u16; 4],
    /// The sixteen data lines of the third expansion region as the last access left them.
    floating: u16,
    /// The image of the card in each slot, once the slot was spoken to; `NotAccessed` before first access.
    cards: [Option<CardSlot>; 2],
    /// The memory control registers and the others that only keep what is written.
    kept: std::collections::BTreeMap<u64, u32>,
    frames: u64,
    /// The cycle of the last vertical blank.
    blank_at: u64,
    bios: bios::Bios,
    /// The person closed the picture: the run ends at its next step.
    closed: bool,
    /// The program ended itself through the debug port, with this code.
    ended: Option<i32>,
    /// How far the kernel's start says it is.
    stages: boot::Stages,
    /// The register reads a trace has said already, each with its value.
    traced: std::collections::HashSet<(u64, u32)>,
}

/// The environment variable that says who draws: `vulkan` or `software`.
pub const RENDERER: &str = "PSX_RENDERER";
/// The one that says how many pixels a picture drawn by `vulkan` has for each of the console's
/// across and down: 1, 2, 4, 6 or 8.
pub const SCALE: &str = "PSX_SCALE";

impl Psx {
    pub fn new(host: Host) -> Self {
        meter::console(meters::CONSOLE);
        let mut clock = Scheduler::default();
        clock.after(NTSC.0, Event::VBlank);
        let mut gpu = gpu::Gpu::new();
        // The host's graphics processor draws where `PSX_RENDERER` is `vulkan`, which a port with a
        // window sets; the software renderer does otherwise, and where there is none that can.
        if std::env::var_os(RENDERER).is_some_and(|name| name == "vulkan") {
            let scale = std::env::var(SCALE).ok().and_then(|scale| scale.trim().parse().ok()).unwrap_or(1);
            match gpu.accelerate(scale) {
                Ok(name) => println!("drawn by {name}"),
                Err(why) => eprintln!("drawn in software: {why}"),
            }
        }
        Self {
            host,
            clock,
            i_stat: 0,
            i_mask: 0,
            fresh: 0,
            gpu,
            spu: spu::Spu::new(),
            mdec: mdec::Mdec::default(),
            cdrom: cdrom::Cdrom::default(),
            // The ordering table's step is fixed backwards from power on.
            dma: [[0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 0], [0, 0, 2]],
            transfers: Default::default(),
            waiting: 0,
            dpcr: 0x0765_4321,
            dicr: 0,
            timers: [Timer::default(); 3],
            joy: Joy::default(),
            sio: [0; 4],
            floating: 0,
            cards: [None, None],
            kept: std::collections::BTreeMap::new(),
            frames: 0,
            blank_at: 0,
            bios: bios::Bios::default(),
            closed: false,
            ended: None,
            stages: boot::Stages::default(),
            traced: std::collections::HashSet::new(),
        }
    }

    /// The frames presented so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    fn raise(&mut self, lines: u32) {
        self.i_stat |= lines;
        self.fresh |= lines;
    }

    fn system(&self) -> (u64, u64) {
        if self.gpu.status(0, 0) & (1 << 20) != 0 { PAL } else { NTSC }
    }

    /// The scanline the beam is on: the vertical blank starts line 240.
    fn line(&self) -> u32 {
        let (frame, lines) = self.system();
        (((self.clock.now() - self.blank_at) * lines / frame + 240) % lines) as u32
    }

    // region The timers

    fn timers(&mut self, cycles: u64) {
        let from = self.clock.now();
        for n in 0..3 {
            if self.timer_run(n, from, from + cycles) {
                self.raise(irq::TIMER0 << n);
            }
        }
    }

    /// Runs timer `n` from cycle `from` to `to`; whether it raised its interrupt. The first two
    /// synchronize with a blank, the horizontal and the vertical: they pause in it or outside
    /// it, reset as it starts, or wait for it once and then run free.
    fn timer_run(&mut self, n: usize, from: u64, to: u64) -> bool {
        let sync = (self.timers[n].mode >> 1) & 3;
        // The third timer's two stopped synchronization modes.
        if n == 2 && self.timers[n].mode & 1 != 0 && matches!(sync, 0 | 3) {
            return false;
        }
        let mut raised = false;
        let mut at = from;
        while at < to {
            let gated = n < 2 && self.timers[n].mode & 1 != 0 && !self.timers[n].free;
            let (inside, edge) = if gated { self.blank(n == 1, at) } else { (false, to) };
            let end = edge.min(to);
            // The clock runs whether or not the counter takes its ticks.
            let ticks = self.ticks(n, at, end);
            let timer = &mut self.timers[n];
            if !gated || matches!((sync, inside), (0, false) | (1, _) | (2, true)) {
                raised |= timer.count(ticks);
            }
            // A blank starts at the edge of a span outside it. The console's counter reads zero
            // outside the blank in the mode that counts only in it: it resets as the blank ends too.
            if gated && end == edge {
                match (sync, inside) {
                    (1 | 2, false) | (2, true) => (timer.value, timer.reached) = (0, false),
                    (3, false) => timer.free = true,
                    _ => {}
                }
            }
            at = end;
        }
        raised
    }

    /// Whether cycle `at` is in a blank, the vertical or else the horizontal, and the cycle of
    /// the blank's next edge. A frame starts with the vertical blank, its lines 240 on as
    /// [`Self::line`] counts them, and each line with the horizontal.
    fn blank(&self, vertical: bool, at: u64) -> (bool, u64) {
        let (frame, lines) = self.system();
        let into = (at - self.blank_at) % frame;
        let start = at - into;
        if vertical {
            let end = ((lines - 240) * frame).div_ceil(lines);
            return if into < end { (true, start + end) } else { (false, start + frame) };
        }
        // In the frame's cycles times its lines, a line is a frame long.
        let clocks = line_clocks(lines);
        let blank = frame * (clocks - SHOWN) / clocks;
        let (line, within) = ((into * lines) / frame, (into * lines) % frame);
        let edge = if within < blank { line * frame + blank } else { (line + 1) * frame };
        (within < blank, start + edge.div_ceil(lines))
    }

    /// The ticks of timer `n`'s clock from cycle `from` to `to`.
    fn ticks(&mut self, n: usize, from: u64, to: u64) -> u64 {
        let source = (self.timers[n].mode >> 8) & 3;
        let divisor = match (n, source) {
            // The dot clock: a dot as wide as the display's width makes it, whole dots in a line.
            // The console counts 426 a line at a width of 320, not the 426.6 its clocks make.
            (0, 1 | 3) => {
                let (frame, lines) = self.system();
                let (clocks, dot) = (line_clocks(lines), self.gpu.dot_cycles());
                // The one count that is rounded up is of 425.75.
                let whole = if (clocks, dot) == (PAL_LINE, 8) { 426 } else { clocks / dot };
                let dots = |at: u64| {
                    let into = (at - self.blank_at) * lines;
                    into / frame * whole + (into % frame * clocks / frame / dot).min(whole)
                };
                return dots(to) - dots(from);
            }
            // The horizontal blanks that start in the span, one a line.
            (1, 1 | 3) => {
                let (frame, lines) = self.system();
                let line = |at: u64| (at - self.blank_at) * lines / frame;
                return line(to) - line(from);
            }
            (2, 2 | 3) => 8,
            _ => return to - from,
        };
        let timer = &mut self.timers[n];
        timer.fraction += to - from;
        let ticks = timer.fraction / divisor;
        timer.fraction %= divisor;
        ticks
    }

    fn timer_read(&mut self, offset: u64) -> u32 {
        let timer = &mut self.timers[(offset >> 4) as usize % 3];
        match offset & 0xc {
            0 => timer.value,
            4 => {
                // The two reached flags clear when read.
                let mode = timer.mode;
                timer.mode &= !(3 << 11);
                mode
            }
            _ => timer.target | timer.above_target,
        }
    }

    fn timer_write(&mut self, offset: u64, value: u32) {
        let n = (offset >> 4) as usize % 3;
        // The horizontal blank's clock counts every line of a frame, so a write holds no tick of
        // the video's clocks.
        let held = |mode: u32| if n < 2 && mode & 0x100 != 0 { 0 } else { 2 };
        let timer = &mut self.timers[n];
        match offset & 0xc {
            0 => (timer.value, timer.reached, timer.hold) = (value & 0xffff, false, held(timer.mode)),
            4 => {
                timer.mode = (value & 0x3ff) | (1 << 10);
                (timer.value, timer.reached, timer.hold) = (0, false, held(timer.mode));
                timer.fired = false;
                // A timer that waits for its blank once waits again.
                timer.free = false;
            }
            _ => (timer.target, timer.above_target) = (value & 0xffff, value & 0xffff_0000),
        }
    }

    // endregion

    // region The controller port

    fn joy_send(&mut self, byte: u8) {
        let port = usize::from(self.joy.control >> 13 & 1);
        // A byte takes eight bits of the baud rate's timer to go out and its answer to come in.
        let factor = [1, 1, 16, 64][usize::from(self.joy.mode & 3)];
        let reload = if self.joy.baud == 0 { 0x88 } else { u64::from(self.joy.baud) };
        let transfer = ((reload * factor) & !1).max(2) * 8;
        self.clock.cancel(|event| *event == Event::JoyByte);
        self.clock.after(transfer, Event::JoyByte);
        if self.joy.control & 0x0002 == 0 {
            self.joy.incoming = Some((0xff, false));
            return;
        }
        let addressed = *self.joy.addressed[port].get_or_insert(if byte == 0x81 { Addressed::Card } else { Addressed::Pad });
        let (answer, acknowledged) = match addressed {
            Addressed::Pad => {
                let state = self.host.input.pad(port);
                let answer = self.joy.ports[port].exchange(state, byte);
                if let Some(motors) = self.joy.ports[port].motors() {
                    self.host.input.rumble(port, motors);
                }
                answer
            }
            Addressed::Card => {
                // The card in the slot is a file of the host's, looked for when first spoken to.
                let storage = &mut self.host.storage;
                let image = self.cards[port].get_or_insert_with(|| {
                    storage
                        .open(&format!("mc{port}:card{port}.mcd"), true)
                        .map_or(CardSlot::Failed, |file| CardSlot::Loaded(card::open(file)))
                });
                match image {
                    CardSlot::Loaded(file) => self.joy.slots[port].exchange(Some(file.as_mut()), byte),
                    _ => self.joy.slots[port].exchange(None, byte),
                }
            }
        };
        if !acknowledged {
            self.joy.addressed[port] = None;
        }
        self.joy.incoming = Some((answer, acknowledged));
    }

    fn joy_control(&mut self, value: u16) {
        if value & 0x40 != 0 {
            // The port's registers reset; what a card or a pad remembers is its own.
            let mut slots = std::mem::take(&mut self.joy.slots);
            slots.iter_mut().for_each(card::Slot::deselect);
            let mut ports = std::mem::take(&mut self.joy.ports);
            ports.iter_mut().for_each(pad::Port::deselect);
            self.joy = Joy { ports, slots, ..Joy::default() };
            self.clock.cancel(|event| matches!(event, Event::JoyByte | Event::JoyAck));
            return;
        }
        if value & 0x10 != 0 {
            self.joy.interrupt = false;
        }
        self.joy.control = value & !0x50;
        if value & 0x0002 == 0 {
            self.joy.ports.iter_mut().for_each(pad::Port::deselect);
            self.joy.slots.iter_mut().for_each(card::Slot::deselect);
            self.joy.addressed = [None; 2];
        }
    }

    // endregion

    // region DMA

    /// The interrupt register with its master flag, which follows the channels' flags.
    fn dicr(&self) -> u32 {
        let flags = (self.dicr >> 24) & 0x7f;
        let enabled = (self.dicr >> 16) & 0x7f;
        let master = self.dicr & (1 << 15) != 0 || (self.dicr & (1 << 23) != 0 && flags & enabled != 0);
        (self.dicr & 0x7fff_ffff) | u32::from(master) << 31
    }

    /// Starts the transfer of `channel` as the program set it: its data moves now, and its time
    /// is the bus's from here on, a [`Transfer`] the clock runs ([`Self::dma_hold`]).
    fn dma_start(&mut self, memory: &mut dyn Memory, channel: usize) {
        let [_, block, control] = self.dma[channel];
        let mode = (control >> 9) & 3;
        if crate::tracing() && (matches!(channel, 0 | 1 | 3 | 4) || (channel == 2 && mode != 2)) {
            eprintln!(
                "dma: channel {channel} at {:08x}, block {block:08x}, control {control:08x}, decoder {:08x}, cycle {}",
                self.dma[channel][0],
                self.mdec.status(),
                self.clock.now()
            );
        }
        let words = match mode {
            0 => {
                let n = block & 0xffff;
                if n == 0 { 0x1_0000 } else { n }
            }
            _ => (block & 0xffff) * (block >> 16).max(1),
        };
        let (mut ready, mut image) = (Vec::new(), 0..0);
        // A list's nodes go to the GPU one by one ([`Self::dma_node`]).
        let list = channel == 2 && mode == 2;
        if !list {
            self.dma_move(memory, channel, words, &mut ready, &mut image);
        }
        let word = match channel {
            // The CD-ROM controller's and the expansion's buses at the BIOS's delays, the sound
            // unit's at psx-spx's 420h cycles for 100h words.
            3 => 24 * 16,
            4 => 66,
            5 => 20 * 16,
            _ => DMA_WORD,
        };
        let mut transfer = Transfer {
            slices: Vec::new(),
            list,
            next: 0,
            due: self.clock.now(),
            word,
            overhead: 0,
            gap: DMA_REQUEST,
            gap_word: 0,
            fraction: 0,
            ready,
            image,
            moved: 0,
            drains: false,
        };
        let from_gpu = channel == 2 && control & 1 == 0;
        if list {
            transfer.overhead = DMA_NODE;
        } else if mode == 0 && control & (1 << 8) != 0 {
            // Chopped: a window of the channel's words, then one of the processor's cycles, which
            // the console holds to two after a window of more than one word and to thirty-two a
            // word of the window (`dma/chopping`).
            let window = 1u32 << ((control >> 16) & 7);
            let cycles = 1u64 << ((control >> 20) & 7);
            let least = if window > 1 { 2 } else { 1 };
            transfer.gap = cycles.max(least).min(32 * u64::from(window)) + DMA_CHOP;
            transfer.slices = vec![window; (words / window) as usize];
            if words % window != 0 {
                transfer.slices.push(words % window);
            }
        } else if mode == 0 {
            transfer.slices = vec![words];
            // The GPU reads the video memory slower than the bus moves it.
            if from_gpu {
                transfer.word = transfer.word.max(gpu::READ_WORD);
            }
        } else {
            transfer.slices = vec![block & 0xffff; (block >> 16).max(1) as usize];
            // The sound unit asks for its next block once it has the last in its memory, a
            // halfword at a time over its bus.
            if channel == 4 {
                (transfer.gap, transfer.gap_word) = (0, 2 * self.load_time(PORTS + 0xc00, 16));
            }
            // The GPU asks for a block of a copy to the processor once it has read its words out
            // of the video memory.
            if from_gpu {
                let size = u64::from(block & 0xffff);
                transfer.gap = (size * gpu::READ_WORD / 16).saturating_sub(size * DMA_WORD / 16).max(DMA_REQUEST);
            }
            transfer.drains = channel == 2 && !from_gpu;
            // The macroblock decoder asks for a block to be taken once it has decoded it: a
            // program that takes a picture in columns, all to the same buffer, has the time
            // of a column to load the one before into the video memory.
            if channel == 1 {
                transfer.gap = 0;
                transfer.gap_word = self.mdec.word_time().saturating_sub(DMA_WORD / 16);
                transfer.due += u64::from(block & 0xffff) * self.mdec.word_time();
            }
        }
        self.transfers[channel] = Some(transfer);
    }

    /// Sends the GPU the node of the list its channel has come to, `from` cycles from now: a header
    /// of the packet's length and the next node's address, then the packet. The address register
    /// takes the next node's, the end mark after the last, which a program that stops the channel
    /// to draw something else first reads to go on from there. The node's words, header and all,
    /// the cycles from now the GPU has room for the next at, and whether it was the last; `None`
    /// while the RAM cannot be read.
    fn dma_node(&mut self, memory: &mut dyn Memory, from: u64) -> Option<(u32, u64, bool)> {
        let address = self.dma[2][0];
        let mut header = [0; 4];
        if !memory.read(Self::ram(address), &mut header) {
            return None;
        }
        let header = u32::from_le_bytes(header);
        if crate::tracing() && std::env::var_os("RA_GPU_TRACE").is_some() {
            eprintln!("dma: list at {address:08x}, header {header:08x}");
        }
        self.gpu.arrive(from);
        for i in 1..=(header >> 24) {
            let word = memory.u32(Self::ram(address.wrapping_add(4 * i)));
            self.gpu.gp0(word);
        }
        if self.gpu.take_interrupt() {
            self.raise(irq::GPU);
        }
        meter::add(meters::MOVED, 4 + 4 * u64::from(header >> 24));
        self.dma[2][0] = header & 0xff_ffff;
        Some((1 + (header >> 24), self.gpu.queued(), header & 0x80_0000 != 0))
    }

    /// Moves the `words` of `channel`'s transfer between the RAM and its device. To the GPU,
    /// `ready` takes the cycle each block may go at, when the commands of those before it have
    /// left the FIFO, and `image` the words of a block or a burst that are pixels of an image
    /// load.
    fn dma_move(&mut self, memory: &mut dyn Memory, channel: usize, words: u32, ready: &mut Vec<u64>, image: &mut std::ops::Range<u64>) {
        meter::add(meters::MOVED, 4 * u64::from(words));
        let [base, block, control] = self.dma[channel];
        let now = self.clock.now();
        let from_ram = control & 1 != 0;
        let step = if control & 2 != 0 { 4u32.wrapping_neg() } else { 4 };
        let mut address = base;
        match channel {
            // The macroblock decoder's two: its commands and their data in, its pixels out.
            0 | 1 => {
                for _ in 0..words {
                    if channel == 0 {
                        self.mdec.write(memory.u32(Self::ram(address)));
                    } else {
                        memory.set_u32(Self::ram(address), self.mdec.read_dma());
                    }
                    address = address.wrapping_add(step);
                }
            }
            // The GPU: a block of words to or from it.
            2 => {
                // Of the block mode, each block; a burst asks once.
                let (blocks, size) = ((control >> 9) & 3 == 1, (block & 0xffff).max(1));
                ready.push(now);
                for i in 0..words {
                    if from_ram {
                        let word = memory.u32(Self::ram(address));
                        if self.gpu.loading() {
                            if image.is_empty() {
                                image.start = u64::from(i);
                            }
                            image.end = u64::from(i) + 1;
                        }
                        self.gpu.gp0(word);
                        if blocks && (i + 1) % size == 0 {
                            ready.push(now + self.gpu.queued());
                        }
                    } else {
                        let word = self.gpu.read();
                        memory.set_u32(Self::ram(address), word);
                    }
                    address = address.wrapping_add(step);
                }
            }
            3 => {
                let bytes = self.cdrom.pull(words as usize * 4);
                for (i, chunk) in bytes.chunks(4).enumerate() {
                    memory.write(Self::ram(address.wrapping_add(4 * i as u32)), chunk);
                }
            }
            4 => {
                for _ in 0..words {
                    if from_ram {
                        self.spu.push(&memory.u32(Self::ram(address)).to_le_bytes());
                    } else {
                        memory.write(Self::ram(address), &self.spu.pull(4));
                    }
                    address = address.wrapping_add(step);
                }
                if self.spu.interrupted() {
                    self.raise(irq::SPU);
                }
            }
            // The ordering table's clear: each entry points at the one below, the last ends it.
            6 => {
                for i in 0..words {
                    let entry = if i + 1 == words { 0x00ff_ffff } else { address.wrapping_sub(4) & 0x001f_ffff };
                    memory.set_u32(Self::ram(address), entry);
                    address = address.wrapping_sub(4);
                }
            }
            _ => {}
        }
    }

    /// The cycles the transfers under way hold the processor off the bus while it runs `cycles`
    /// of its own from now: each slice due in that time takes the bus for its words, the
    /// processor's cycles going on after it, and a transfer's last slice schedules its end. Of two
    /// due at once the higher channel goes first.
    fn dma_hold(&mut self, memory: &mut dyn Memory, cycles: u64) -> u64 {
        let start = self.clock.now();
        let (mut at, mut left, mut held) = (start, cycles, 0);
        loop {
            let next = self.transfers.iter().enumerate().rev().filter_map(|(n, t)| t.as_ref().map(|t| (t.due, n)));
            let Some((due, channel)) = next.min_by_key(|&(due, _)| due) else { break };
            let due = due.max(at);
            if due - at >= left {
                break;
            }
            let node = if self.transfers[channel].as_ref().is_some_and(|transfer| transfer.list) {
                let Some(node) = self.dma_node(memory, due - start) else { break };
                Some(node)
            } else {
                None
            };
            left -= due - at;
            let Some(transfer) = self.transfers[channel].as_mut() else { break };
            if let Some((words, ready, last)) = node {
                transfer.slices.clear();
                transfer.slices.push(words);
                transfer.ready.clear();
                transfer.next = 0;
                let (hold, gap, _) = transfer.take();
                at = due + hold;
                held += hold;
                transfer.due = (at + gap).max(start + ready);
                if last {
                    self.transfers[channel] = None;
                    self.clock.after(at - start, Event::Dma(channel as u8));
                }
                continue;
            }
            let words = transfer.slices.get(transfer.next).map_or(0, |&words| u64::from(words));
            let (hold, gap, last) = transfer.take();
            at = due + hold;
            held += hold;
            transfer.due = (at + gap).max(transfer.ready.get(transfer.next).copied().unwrap_or(0));
            // The slice's pixels of an image load, which the GPU writes from the slice's start on.
            let pixels = (transfer.moved + words).min(transfer.image.end).saturating_sub(transfer.moved.max(transfer.image.start));
            transfer.moved += words;
            if pixels > 0 {
                self.gpu.write_load(due - start, pixels);
                if transfer.drains {
                    transfer.due = transfer.due.max(start + self.gpu.busy() + gap);
                }
            }
            if last {
                self.transfers[channel] = None;
                self.clock.after(at - start, Event::Dma(channel as u8));
            }
        }
        held
    }

    /// The end of `channel`'s transfer: its start and trigger bits clear, and it raises its
    /// interrupt as the interrupt register lets it.
    fn dma_end(&mut self, channel: usize) {
        if crate::tracing() && matches!(channel, 0..=2 | 4) {
            eprintln!(
                "dma: channel {channel} ended, interrupts {:08x}, status {:x}, mask {:x}, cycle {}",
                self.dicr(),
                self.i_stat,
                self.i_mask,
                self.clock.now()
            );
        }
        self.dma[channel][2] &= !((1 << 24) | (1 << 28));
        if self.dicr & (1 << (16 + channel)) != 0 {
            let before = self.dicr() >> 31;
            self.dicr |= 1 << (24 + channel);
            if before == 0 && self.dicr() >> 31 != 0 {
                self.raise(irq::DMA);
            }
        }
        if channel == 2 && self.gpu.take_interrupt() {
            self.raise(irq::GPU);
        }
    }

    /// Whether `channel`'s device asks the DMA for a transfer.
    fn asks(&self, channel: usize) -> bool {
        match channel {
            2 => self.gpu.requests(),
            4 => self.spu.requests(),
            _ => false,
        }
    }

    /// Starts the channels started before their device asked, once it does.
    fn dma_asked(&mut self, memory: &mut dyn Memory) {
        for channel in [2, 4] {
            if self.waiting & (1 << channel) != 0 && self.asks(channel) {
                self.waiting &= !(1 << channel);
                self.dma_start(memory, channel);
            }
        }
    }

    fn dma_write(&mut self, memory: &mut dyn Memory, offset: u64, value: u32) {
        match offset {
            0x70 => self.dpcr = value,
            0x74 => {
                // The flags clear where a one is written; the rest is kept.
                let (cleared, before) = (self.dicr & 0x7f00_0000 & !value, self.dicr());
                self.dicr = (value & 0x00ff_803f) | cleared;
                if crate::tracing() {
                    eprintln!("dma: interrupts {before:08x}, written {value:08x}, now {:08x}, cycle {}", self.dicr(), self.clock.now());
                }
                // The interrupt comes when the master flag rises, by a write that enables a
                // channel whose flag is up too.
                if before >> 31 == 0 && self.dicr() >> 31 != 0 {
                    self.raise(irq::DMA);
                }
            }
            _ => {
                let (channel, register) = ((offset >> 4) as usize, ((offset >> 2) & 3) as usize);
                if channel >= 7 || register >= 3 {
                    return;
                }
                // Each register keeps only the bits the console has: an address of 24, a control
                // whose unused bits read zero, and the ordering table's control only its start,
                // trigger and bit 30, its step fixed backwards.
                self.dma[channel][register] = match (channel, register) {
                    (_, 0) => value & 0x00ff_ffff,
                    (6, 2) => (value & 0x5100_0000) | 2,
                    (_, 2) => value & 0x7177_0703,
                    _ => value,
                };
                // A channel runs when it is started and enabled; the burst mode waits for its
                // trigger too, or for its device to ask: the sound unit in its DMA modes, the GPU
                // by the direction `GP1(04h)` set.
                let control = self.dma[channel][2];
                let enabled = self.dpcr >> (channel * 4 + 3) & 1 != 0;
                let triggered = (control >> 9) & 3 != 0 || control & (1 << 28) != 0 || self.asks(channel);
                if register == 2 {
                    // A write of the control ends what the channel had under way, and one that
                    // starts it starts it anew, or once its device asks.
                    self.transfers[channel] = None;
                    self.clock.cancel(|event| *event == Event::Dma(channel as u8));
                    self.waiting &= !(1 << channel);
                    if enabled && control & (1 << 24) != 0 {
                        if triggered {
                            self.dma_start(memory, channel);
                        } else if matches!(channel, 2 | 4) {
                            self.waiting |= 1 << channel;
                        }
                    }
                }
            }
        }
    }

    // endregion

    /// The serial port's internal register (`0x1f80105c`) as it reads: what was written with its
    /// bytes swapped, five bits of each kept and the top ones set, both by the character length
    /// in the mode register. psx-spx gives `C0C0h or 8080h` by that length without saying which;
    /// the eight-bit character, whose top bit alone is no data, is taken as the second.
    fn sio_internal(&self) -> u16 {
        let top = if self.sio[0] >> 2 & 3 == 3 { 0x8080 } else { 0xc0c0 };
        self.sio[2].rotate_right(8) & 0x1f1f | top
    }

    /// The port at `register` as a word, whatever part of it the access reads.
    fn port_read(&mut self, register: u64) -> u32 {
        let offset = register - PORTS;
        match offset & !3 {
            0x040 => u32::from(self.joy.received.take().unwrap_or(0xff)),
            0x044 => {
                // Ready to send; a byte received; nothing on the wire; the acknowledge's
                // interrupt.
                let idle = self.joy.incoming.is_none();
                0x01 | u32::from(self.joy.received.is_some()) << 1 | u32::from(idle) << 2 | u32::from(self.joy.interrupt) << 9
            }
            0x048 => u32::from(self.joy.mode) | u32::from(self.joy.control) << 16,
            0x04c => u32::from(self.joy.baud) << 16,
            // The serial port: ready to send, nothing received.
            0x054 => 0x05,
            0x058 => u32::from(self.sio[0]) | u32::from(self.sio[1]) << 16,
            0x05c => u32::from(self.sio_internal()) | u32::from(self.sio[3]) << 16,
            0x070 => self.i_stat,
            0x074 => self.i_mask,
            0x0f0 => self.dpcr,
            0x0f4 => self.dicr(),
            o @ 0x080..=0x0ec => self.dma[(o - 0x80) as usize >> 4].get(((o >> 2) & 3) as usize).copied().unwrap_or(0),
            o @ 0x100..=0x128 => self.timer_read(o - 0x100),
            0x810 => self.gpu.read(),
            0x814 => self.gpu.status(self.line(), self.frames),
            0x820 => self.mdec.read(),
            0x824 => self.mdec.status(),
            _ => self.kept.get(&(register & !3)).copied().unwrap_or(0),
        }
    }

    /// A read of the third expansion region, where nothing drives the bus: each halfword is the
    /// data lines as the last access left them, and once read their upper byte floats to ones.
    fn floating_read(&mut self, bits: u32) -> u32 {
        let mut value = 0;
        for half in 0..bits.min(32).div_ceil(16) {
            value |= u32::from(self.floating) << (16 * half);
            self.floating |= 0xff00;
        }
        if bits >= 32 { value } else { value & ((1 << bits) - 1) }
    }

    /// The cycles a load of `bits` at `address` takes the processor, its instruction's own with
    /// them: five from the RAM, one from the scratchpad and the cache control, three from the
    /// registers on the processor's own bus, and from what a delay register at 0x1f801000 times
    /// (the expansions, the ROM, the SPU and the CD-ROM controller) its first access and one more
    /// for each part of the load past the width of its bus. The first access takes the read delay
    /// and four cycles, each further one the read delay and two with the recovery and the float
    /// periods the register adds, and the strobe's delay is the least of either: so the console
    /// times them (`cpu/access-time`), its first access waiting for neither period.
    fn load_time(&self, address: u64, bits: u32) -> u64 {
        if address == CACHE_CONTROL {
            return 1;
        }
        // Each delay register by its offset, with the value the BIOS leaves in it.
        let delay = match address & 0x1fff_ffff {
            0..0x80_0000 => return 5,
            0x1f00_0000..0x1f80_0000 => (0x08, 0x0013_243f),
            0x1f80_0000..0x1f80_0400 => return 1,
            0x1f80_1000..0x1f80_1800 | 0x1f80_1810..0x1f80_1c00 => return 3,
            0x1f80_1800..0x1f80_1810 => (0x18, 0x0002_0843),
            0x1f80_1c00..0x1f80_2000 => (0x14, 0x2009_31e1),
            0x1f80_2000..0x1f80_4000 => (0x1c, 0x0007_0777),
            0x1fa0_0000..0x1fc0_0000 => (0x0c, 0x0000_3022),
            0x1fc0_0000..0x1fc8_0000 => (0x10, 0x0013_243f),
            _ => return 1,
        };
        let kept = |(offset, usual): (u64, u32)| self.kept.get(&(PORTS + offset)).copied().unwrap_or(usual);
        let (delay, common) = (kept(delay), kept((0x20, 0x0003_1125)));
        let period = |n: u32| u64::from((common >> (4 * n)) & 0xf);
        let read = u64::from((delay >> 4) & 0xf);
        let mut next = read + 2;
        if delay & (1 << 8) != 0 {
            next += period(0);
        }
        if delay & (1 << 10) != 0 {
            next += period(2);
        }
        let least = if delay & (1 << 11) != 0 { period(3) } else { 0 };
        let first = (read + 4).max(least + 6);
        let next = next.max(least + 2);
        let bus = if delay & (1 << 12) != 0 { 16 } else { 8 };
        first + u64::from(bits.clamp(8, 32).div_ceil(bus) - 1) * next
    }

    /// `value` is the processor's whole register whatever the store's width: the devices on the
    /// 32-bit bus take all of it, and those of sixteen bits the halfword the store addresses, a
    /// word's upper half reaching none.
    fn port_write(&mut self, memory: &mut dyn Memory, register: u64, value: u32) {
        let offset = register - PORTS;
        // A byte or a halfword inside a device's register goes out in its own lane, the bits below
        // it zero (psx-spx, "I/O Write Datasize").
        let lane = if matches!(offset, 0x040..=0x05f) { offset & 1 } else { offset & 3 };
        let (offset, value) = (offset - lane, value << (8 * lane));
        match offset {
            0x040 => self.joy_send(value as u8),
            0x048 => self.joy.mode = value as u16 & 0x13f,
            0x04a => self.joy_control(value as u16),
            0x04e => self.joy.baud = value as u16,
            0x058 => self.sio[0] = value as u16 & 0xff,
            // The reset bit clears the port's registers; it and the acknowledge read as zero.
            0x05a if value & 0x40 != 0 => self.sio = [0; 4],
            0x05a => self.sio[1] = value as u16 & !0x50,
            0x05c => self.sio[2] = value as u16,
            0x05e => self.sio[3] = value as u16,
            0x070 => self.i_stat &= value,
            // The upper half holds what was written, and no line reads it.
            0x074 => self.i_mask = value & 0xffff_07ff,
            0x080..=0x0f7 => self.dma_write(memory, (offset - 0x80) & !3, value),
            0x100..=0x12b => self.timer_write(offset - 0x100, value),
            0x810 => {
                let pixels = self.gpu.loading();
                self.gpu.gp0(value);
                if pixels {
                    self.gpu.write_load(0, 1);
                }
                if self.gpu.take_interrupt() {
                    self.raise(irq::GPU);
                }
                self.dma_asked(memory);
            }
            0x814 => {
                self.gpu.gp1(value);
                self.dma_asked(memory);
            }
            0x820 => self.mdec.write(value),
            0x824 => self.mdec.control(value),
            _ => {
                self.kept.insert(register & !3, value);
            }
        }
    }
}

impl Platform for Psx {
    fn name(&self) -> &'static str {
        "psx"
    }

    fn blocks(&self) -> &'static [Block] {
        &BLOCKS
    }

    fn map(&self) -> crate::Map {
        // The ports through the three segments, and the cache control, which is in none. The
        // 2 MiB of RAM answer through the 8 MiB the memory control maps, in every segment.
        // The third expansion region is answered as the ports are: its bus is the console's.
        const PORTS_AT: [Block; 7] = [
            Block::new("ports", PORTS, PORTS_LEN),
            Block::new("ports", 0x8000_0000 | PORTS, PORTS_LEN),
            Block::new("ports", 0xa000_0000 | PORTS, PORTS_LEN),
            Block::new("cache", CACHE_CONTROL, 4),
            Block::new("expansion 3", EXPANSION3, EXPANSION3_LEN),
            Block::new("expansion 3", 0x8000_0000 | EXPANSION3, EXPANSION3_LEN),
            Block::new("expansion 3", 0xa000_0000 | EXPANSION3, EXPANSION3_LEN),
        ];
        const SCRATCHPAD: [crate::Extra; 1] =
            [crate::Extra { name: "scratchpad", start: 0x1f80_0000, len: 0x400, mirrors: &[0x9f80_0000] }];
        crate::Map { order: crate::Order::Little, ports: &PORTS_AT, ram: &[0x0000_0000, 0xa000_0000], repeats: 4, extras: &SCRATCHPAD }
    }

    fn fold(&self, address: u64) -> Option<u64> {
        let address = u32::try_from(address).ok()?;
        if u64::from(address) == CACHE_CONTROL {
            return Some(CACHE_CONTROL);
        }
        let physical = u64::from(address & 0x1fff_ffff);
        let reached =
            (PORTS..PORTS + PORTS_LEN + 0x1000).contains(&physical) || (EXPANSION3..EXPANSION3 + EXPANSION3_LEN).contains(&physical);
        (matches!(address >> 29, 0 | 4 | 5) && reached).then_some(physical)
    }

    fn instruction_cycles(&self) -> u64 {
        1
    }

    fn load_cycles(&self, address: u64, bits: u32) -> u64 {
        self.load_time(address, bits) - 1
    }

    /// A write takes the bus for the time a read takes, and the access after a write to the RAM
    /// waits one cycle more where `DRAM_CTRL` sets its consecutive-access waitstate (bit 7, set
    /// in the BIOS's 0xb88).
    fn store_cycles(&self, address: u64, bits: u32) -> u64 {
        let control = self.kept.get(&(PORTS + 0x60)).copied().unwrap_or(0xb88);
        let waitstate = matches!(address & 0x1fff_ffff, 0..0x80_0000) && control & (1 << 7) != 0;
        self.load_time(address, bits) + u64::from(waitstate)
    }

    fn read(&mut self, _memory: &mut dyn Memory, register: u64, bits: u32) -> u64 {
        if register == CACHE_CONTROL {
            return u64::from(self.kept.get(&register).copied().unwrap_or(0));
        }
        if register >= EXPANSION3 {
            return u64::from(self.floating_read(bits));
        }
        let offset = register - PORTS;
        let value = match offset {
            // The CD-ROM controller's registers are a byte each: a wider read reads the one it
            // addresses again for each byte.
            0x800..=0x803 => (0..bits.min(32) / 8).fold(0, |word, i| word | u32::from(self.cdrom.read(offset)) << (8 * i)),
            // The SPU's are sixteen bits each.
            0xc00..=0xfff => {
                let low = u32::from(self.spu.read((offset - 0xc00) as usize));
                if bits == 32 { low | u32::from(self.spu.read((offset - 0xc00) as usize + 2)) << 16 } else { low }
            }
            // The debug ports' identifier, which a test program reads before it uses them.
            0x1080..=0x1083 => 0x5853_4350 >> (8 * (offset & 3)),
            // The rest of the second expansion region has nothing on it, and reads as ones.
            0x1000..=0x1fff => u32::MAX,
            _ => self.port_read(register) >> (8 * (register & 3)),
        };
        let value = if bits >= 32 { value } else { value & ((1 << bits) - 1) };
        // Each value of a register once: a program that polls reads the same one for long. The
        // controller port's bytes all: what a pad answered is in their order.
        if crate::tracing() && (offset == 0x040 || self.traced.insert((register, value))) {
            eprintln!("psx: read{bits} {register:#x} = {value:#x} at cycle {}", self.clock.now());
        }
        u64::from(value)
    }

    fn write(&mut self, memory: &mut dyn Memory, register: u64, bits: u32, value: u64) {
        let value = value as u32;
        if register == CACHE_CONTROL {
            self.kept.insert(register, value);
            return;
        }
        if register >= EXPANSION3 {
            // A word goes out as two halfwords, its upper one last.
            self.floating = if bits >= 32 { (value >> 16) as u16 } else { value as u16 };
            return;
        }
        let offset = register - PORTS;
        // The GPU's and the DMA's words are too many to say; the rest are the program's setup.
        if crate::tracing() && !matches!(offset, 0x80..=0xff | 0x810..=0x817 | 0x70..=0x77) {
            eprintln!("psx: write{bits} {register:#x} = {value:#x} at cycle {}", self.clock.now());
        }
        match offset {
            0x800..=0x803 => {
                if offset == 0x801 || offset == 0x800 {
                    self.cdrom.disc = self.host.storage.sector(16).is_some();
                    if self.cdrom.disc && self.cdrom.tracks.is_empty() {
                        (self.cdrom.tracks, self.cdrom.sectors) = self.host.storage.tracks();
                        self.cdrom.subchannel = self.host.storage.subchannel();
                        // A disc that is a folder of its files has one track, of any length.
                        if self.cdrom.tracks.is_empty() {
                            self.cdrom.tracks.push(crate::disc::Track { number: 1, audio: false, start: 0 });
                            self.cdrom.sectors = 333_000;
                        }
                    }
                }
                // A wider store writes the register it addresses once for each byte, lowest first.
                for i in 0..bits.min(32).div_ceil(8) {
                    self.cdrom.write(offset, (value >> (8 * i)) as u8);
                }
            }
            0xc00..=0xfff => {
                self.spu.write((offset - 0xc00) as usize, value as u16);
                if bits == 32 {
                    self.spu.write((offset - 0xc00) as usize + 2, (value >> 16) as u16);
                }
                // A write through the transfer port can reach the watched address.
                if self.spu.interrupted() {
                    self.raise(irq::SPU);
                }
                self.dma_asked(memory);
            }
            // The debug ports a development board has in the second expansion region, which a
            // test program ends itself and prints through: a character, and the exit code.
            0x1080 if bits == 8 => self.host.console.write(&[value as u8]),
            // The POST display, where the kernel shows how far its start is.
            0x1041 if bits == 8 => {
                if let Some(stage) = self.stages.show(value as u8) {
                    boot::say(stage);
                }
            }
            0x1082 if bits == 16 => self.ended = Some(i32::from(value as u16 as i16)),
            // A channel's length alone takes a narrow store for the bytes it addresses.
            0x80..=0xef if offset & 0xc == 4 && bits < 32 => {
                let (lane, mask) = (8 * (offset & 3), (1u32 << bits) - 1);
                let length = &mut self.dma[(offset as usize - 0x80) >> 4][1];
                *length = *length & !(mask << lane) | (value & mask) << lane;
            }
            _ => self.port_write(memory, register, value),
        }
    }

    fn call(&mut self, memory: &mut dyn Memory, name: &str, args: &[u64]) -> Result<Answer, Stop> {
        self.bios_call(memory, name, args)
    }

    fn resume(&mut self, _memory: &mut dyn Memory) -> Option<u64> {
        self.event_came()
    }

    fn advance(&mut self, memory: &mut dyn Memory, cycles: u64) -> Result<(), Stop> {
        if let Some(code) = self.ended {
            return Err(Stop::Exit(code));
        }
        if self.closed || !self.host.video.idle() {
            return Err(Stop::Exit(0));
        }
        // The processor's cycles and those a transfer held it off the bus in.
        let held = self.dma_hold(memory, cycles);
        meter::add(meters::HELD, held);
        let cycles = cycles + held;
        self.gpu.advance(cycles);
        self.timers(cycles);
        let started = crate::profile::start();
        self.spu.advance(cycles);
        crate::profile::end(crate::profile::Part::Sound, started);
        if self.spu.interrupted() {
            self.raise(irq::SPU);
        }
        // The GPU that drew what it waited on is ready for the block a channel holds for it.
        self.dma_asked(memory);
        let storage = &mut self.host.storage;
        // A sector as the drive reads it; of a disc the host has only the user data of, the
        // sector around the data.
        let whole = |lba: u32| {
            meter::add(meters::SECTORS, 1);
            storage.raw_sector(lba).or_else(|| {
                let data = storage.sector(lba)?;
                let mut raw = vec![0u8; crate::disc::RAW];
                raw[12..15].copy_from_slice(&crate::disc::address(lba));
                raw[15] = 2;
                raw[16..24].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
                raw[24..24 + data.len().min(crate::disc::DATA)].copy_from_slice(&data[..data.len().min(crate::disc::DATA)]);
                Some(raw)
            })
        };
        if self.cdrom.advance(cycles, whole) {
            self.raise(irq::CDROM);
        }
        // The drive's sound goes to the sound unit's mix; what the unit is a second behind on
        // is dropped, so the sound stays with the picture.
        self.spu.cd.extend(self.cdrom.audio.drain(..));
        if self.spu.cd.len() > spu::RATE as usize {
            let late = self.spu.cd.len() - spu::RATE as usize / 4;
            self.spu.cd.drain(..late);
        }
        let mut left = cycles;
        while let Some(event) = self.clock.step(&mut left) {
            match event {
                Event::VBlank => {
                    self.frames += 1;
                    gpu::Gpu::trace_frame(self.frames);
                    crate::profile::frame(self.frames, self.system().0 as f64 / CLOCK as f64);
                    if meter::on() {
                        meter::add(meters::CYCLES, self.system().0);
                        meter::add(meters::VOICES, self.spu.sounding());
                        if self.gpu.flipped() {
                            meter::flip();
                        }
                    }
                    self.blank_at = self.clock.now();
                    self.raise(irq::VBLANK);
                    // A person turns the lid between two frames.
                    let open = self.host.storage.shell_open();
                    self.cdrom.lid(open);
                    let (started, waits) = (crate::profile::start(), crate::profile::waits());
                    let samples = std::mem::take(&mut self.spu.out);
                    self.host.audio.play(&samples, spu::RATE);
                    if self.host.video.takes_video_memory() {
                        self.host.video.video_memory(self.gpu.whole_memory());
                    }
                    if !self.host.video.present(&self.gpu.frame()) {
                        self.closed = true;
                    }
                    // The wait for the frame's time in it is no work.
                    let waited = crate::profile::waits() - waits;
                    crate::profile::end(crate::profile::Part::Show, started.map(|started| started + waited));
                    // With `RA_VRAM_DUMP` naming a directory, the video memory every hundredth frame.
                    if self.frames % 100 == 0
                        && let Some(dir) = std::env::var_os("RA_VRAM_DUMP")
                    {
                        let path = std::path::Path::new(&dir).join(format!("vram-{:05}.png", self.frames));
                        let _ = std::fs::write(path, crate::png::encode(&self.gpu.video_memory()));
                    }
                    self.clock.after(self.system().0, Event::VBlank);
                }
                Event::JoyByte => {
                    if let Some((answer, acknowledged)) = self.joy.incoming.take() {
                        self.joy.received = Some(answer);
                        if acknowledged {
                            self.clock.after(JOY_ACK, Event::JoyAck);
                        }
                    }
                }
                Event::JoyAck => {
                    self.joy.interrupt = true;
                    if self.joy.control & 0x1000 != 0 {
                        self.raise(irq::CONTROLLER);
                    }
                }
                Event::Dma(channel) => self.dma_end(usize::from(channel)),
            }
        }
        if self.closed { Err(Stop::Exit(0)) } else { Ok(()) }
    }

    fn idle(&self) -> u64 {
        // A transfer's next slice too: a program that waits on its channel sees each come; and
        // the GPU's ready bits, which a program waits on to draw again.
        let now = self.clock.now();
        let slice = self.transfers.iter().flatten().map(|transfer| transfer.due.saturating_sub(now)).min();
        let gpu = [self.gpu.queued(), self.gpu.busy()].into_iter().filter(|&cycles| cycles > 0).min();
        [self.clock.until_next(), slice, gpu].into_iter().flatten().min().unwrap_or(0)
    }

    fn stacks(&self) -> Option<crate::Stacks> {
        // The kernel starts a program at the top of the memory, and runs its handlers on a stack
        // of its own in its part below the program.
        Some(crate::Stacks { program: 0x801f_fff0, handlers: 0x8000_dff0, nested: 0x1000 })
    }

    fn interrupt(&self) -> bool {
        self.i_stat & self.i_mask != 0
    }

    fn deliver(&mut self, memory: &mut dyn Memory) -> Option<Delivery> {
        if self.bios.current.is_some() {
            return None;
        }
        if self.bios.steps.is_empty() {
            let pending = self.fresh & self.i_mask;
            if self.bios.handling || self.bios.critical || pending == 0 {
                return None;
            }
            self.fresh &= !pending;
            if !self.begin_exception(memory, pending) {
                return None;
            }
        }
        self.next_step(memory)
    }

    fn delivered(&mut self, _memory: &mut dyn Memory, _delivery: &Delivery, result: u64) {
        self.end_step(result);
    }

    fn host(&mut self) -> &mut Host {
        &mut self.host
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Ram;
    use crate::host::Capture;

    fn machine() -> (Psx, Ram, Capture) {
        let capture = Capture::new();
        (Psx::new(Host::headless(&capture)), Ram::new(RAM, 0x20_0000), capture)
    }

    fn call(psx: &mut Psx, ram: &mut Ram, name: &str, args: &[u64]) -> u64 {
        match psx.call(ram, name, args) {
            Ok(Answer::Value(v)) => v,
            other => panic!("{name}: {other:?}"),
        }
    }

    #[test]
    fn the_ports_fold_from_every_segment_and_memory_does_not() {
        let (psx, ..) = machine();
        assert_eq!(psx.fold(0x1f80_1810), Some(0x1f80_1810));
        assert_eq!(psx.fold(0xbf80_1070), Some(0x1f80_1070));
        assert_eq!(psx.fold(0x9f80_1c00), Some(0x1f80_1c00));
        assert_eq!(psx.fold(0xfffe_0130), Some(CACHE_CONTROL));
        assert_eq!(psx.fold(0x8001_0000), None);
        assert_eq!(psx.fold(0x1f80_0000), None, "the scratchpad is memory");
        assert_eq!(psx.fold(0xbfa0_0000), Some(EXPANSION3));
    }

    /// A load takes what `cpu/access-time` measures on the console at each width, its
    /// instruction's cycle with it, as the BIOS leaves the delay registers; a slower ROM delay
    /// makes the ROM's loads slower.
    #[test]
    fn a_load_takes_the_time_the_console_measures_for_its_region() {
        let (mut psx, mut ram, _) = machine();
        let times = |psx: &Psx, address: u64| [8, 16, 32].map(|bits| psx.load_time(address, bits));
        assert_eq!(times(&psx, 0x8000_0000), [5, 5, 5], "RAM");
        assert_eq!(times(&psx, 0xbfc0_0000), [7, 13, 25], "ROM");
        assert_eq!(times(&psx, 0x1f80_0000), [1, 1, 1], "scratchpad");
        assert_eq!(times(&psx, 0x1f00_0000), [7, 13, 25], "expansion 1");
        assert_eq!(times(&psx, 0x1f80_2000), [11, 26, 56], "expansion 2");
        assert_eq!(times(&psx, 0x1fa0_0000), [6, 6, 10], "expansion 3");
        assert_eq!(times(&psx, 0x1f80_10f0), [3, 3, 3], "DPCR");
        assert_eq!(times(&psx, 0x1f80_1814), [3, 3, 3], "GPUSTAT");
        assert_eq!(times(&psx, 0x1f80_1800), [8, 14, 26], "CD-ROM");
        assert_eq!(times(&psx, 0x1f80_1daa), [18, 18, 39], "SPU");
        assert_eq!(times(&psx, CACHE_CONTROL), [1, 1, 1], "cache control");
        assert_eq!(psx.instruction_cycles() + psx.load_cycles(0x8000_0000, 32), 5);
        psx.write(&mut ram, 0x1f80_1010, 32, 0x0013_247f);
        assert_eq!(times(&psx, 0xbfc0_0000), [11, 21, 41], "ROM at a read delay of seven");
    }

    /// A byte stored inside the DMA interrupt register, as the console's library enables and
    /// disables a channel's interrupt, and halfwords stored in a channel's length.
    #[test]
    fn a_store_inside_a_register_goes_out_in_its_lane() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, 0x1f80_10f4, 32, 0x0096_0000);
        psx.write(&mut ram, 0x1f80_10f6, 8, 0x9e);
        assert_eq!(psx.read(&mut ram, 0x1f80_10f4, 32), 0x009e_0000);
        psx.write(&mut ram, 0x1f80_1076, 16, 0x1234);
        assert_eq!(psx.read(&mut ram, 0x1f80_1074, 32), 0x1234_0000);
        psx.write(&mut ram, 0x1f80_10a4, 16, 0x0010);
        psx.write(&mut ram, 0x1f80_10a6, 16, 0x0020);
        assert_eq!(psx.read(&mut ram, 0x1f80_10a4, 32), 0x0020_0010);
    }

    /// A transfer that ended while the master enable was off interrupts once a write turns it on,
    /// and not again for a write that leaves the master flag up.
    #[test]
    fn a_write_that_raises_the_dma_master_flag_interrupts() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, 0x1f80_10f4, 32, 1 << 19);
        psx.dma_end(3);
        assert_eq!(psx.i_stat & irq::DMA, 0, "the master enable is off");
        psx.write(&mut ram, 0x1f80_10f4, 32, 0x0088_0000);
        assert_ne!(psx.i_stat & irq::DMA, 0, "the master flag rose");
        psx.i_stat = 0;
        psx.write(&mut ram, 0x1f80_10f4, 32, 0x0098_0000);
        assert_eq!(psx.i_stat, 0, "it was up already");
    }

    /// The macroblock decoder's words come as it decodes them, 14 cycles each of 24-bit pixels,
    /// so that a program loads one column of a picture while the next is decoded.
    #[test]
    fn the_decoders_pixels_take_its_time() {
        let (mut psx, mut ram, _) = machine();
        // A decode command of 24-bit colour, and a channel that takes twelve blocks of 32 words.
        psx.mdec.write(0x3000_0010);
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0080);
        psx.write(&mut ram, PORTS + 0x090, 32, 0x1000);
        psx.write(&mut ram, PORTS + 0x094, 32, 0x000c_0020);
        psx.write(&mut ram, PORTS + 0x098, 32, 0x0100_0200);
        while psx.clock.now() < 5300 {
            psx.advance(&mut ram, 10).unwrap();
        }
        assert!(psx.read(&mut ram, PORTS + 0x098, 32) & (1 << 24) != 0, "the last block is not decoded yet");
        while psx.clock.now() < 5500 {
            psx.advance(&mut ram, 10).unwrap();
        }
        assert!(psx.read(&mut ram, PORTS + 0x098, 32) & (1 << 24) == 0, "two macroblocks take 5376 cycles");
    }

    /// The registers after a store of the whole register `0x12345678` at each width, as the
    /// console reads them back as words.
    #[test]
    fn a_narrow_store_writes_the_whole_register_where_the_device_takes_it() {
        const WORD: u64 = 0x1234_5678;
        let (mut psx, mut ram, _) = machine();
        let mut stored = |register: u64, bits: u32| {
            psx.write(&mut ram, register, 32, 0);
            psx.write(&mut ram, register, bits, WORD);
            psx.read(&mut ram, register, 32)
        };
        for bits in [8, 16, 32] {
            assert_eq!(stored(0x1f80_1080, bits), 0x34_5678, "D0_MADR at {bits}");
            assert_eq!(stored(0x1f80_10f0, bits), WORD, "DPCR at {bits}");
            assert_eq!(stored(0x1f80_10f4, bits), 0x34_0038, "DICR at {bits}");
            assert_eq!(stored(0x1f80_1048, bits), 0x38, "JOY_MODE at {bits}");
            assert_eq!(stored(0x1f80_1058, bits), 0x78, "SIO_MODE at {bits}");
            assert_eq!(stored(0x1f80_1074, bits), 0x1234_0678, "I_MASK at {bits}");
            assert_eq!(stored(0x1f80_2000, bits), 0xffff_ffff, "expansion 2 at {bits}");
        }
        assert_eq!(stored(0x1f80_1108, 16), WORD, "T0_TARGET");
        assert_eq!(stored(0x1f80_1800, 8), 0x1818_1818, "CD-ROM status, index 0");
        assert_eq!(stored(0x1f80_1800, 16), 0x1a1a_1a1a, "CD-ROM status, index 2 from the upper byte");
        assert_eq!(stored(EXPANSION3, 8), 0xff78_5678, "expansion 3 after a byte");
        assert_eq!(stored(EXPANSION3, 32), 0xff34_1234, "expansion 3 after a word");
    }

    #[test]
    fn the_tty_prints_and_the_string_functions_work_on_the_programs_memory() {
        let (mut psx, mut ram, capture) = machine();
        ram.write(RAM + 0x100, b"n=%d %s\n\0");
        ram.write(RAM + 0x120, b"pad\0");
        let printed = call(&mut psx, &mut ram, "printf", &[RAM + 0x100, 7, RAM + 0x120]);
        assert_eq!(capture.lock().console, b"n=7 pad\n");
        assert_eq!(printed, 8);
        assert_eq!(call(&mut psx, &mut ram, "strlen", &[RAM + 0x120]), 3);
        call(&mut psx, &mut ram, "strcpy", &[RAM + 0x200, RAM + 0x120]);
        call(&mut psx, &mut ram, "strcat", &[RAM + 0x200, RAM + 0x120]);
        assert_eq!(ram.cstr(RAM + 0x200, 16), b"padpad");
        assert_eq!(call(&mut psx, &mut ram, "strcmp", &[RAM + 0x200, RAM + 0x120]) as u32, 1);
        assert_eq!(call(&mut psx, &mut ram, "strchr", &[RAM + 0x200, u64::from(b'd')]), RAM + 0x202);
        ram.write(RAM + 0x300, b" -0x1f!\0");
        assert_eq!(call(&mut psx, &mut ram, "strtol", &[RAM + 0x300, RAM + 0x310, 0]) as u32, (-31i32).cast_unsigned());
        assert_eq!(u64::from(ram.u32(RAM + 0x310)), RAM + 0x306);
    }

    #[test]
    fn the_heap_hands_out_blocks_apart_and_takes_them_back() {
        let (mut psx, mut ram, _) = machine();
        call(&mut psx, &mut ram, "InitHeap", &[RAM + 0x1000, 0x100]);
        let first = call(&mut psx, &mut ram, "malloc", &[0x20]);
        let second = call(&mut psx, &mut ram, "malloc", &[0x20]);
        assert_eq!((first, second), (RAM + 0x1000, RAM + 0x1020));
        call(&mut psx, &mut ram, "free", &[first]);
        assert_eq!(call(&mut psx, &mut ram, "malloc", &[0x10]), first, "the freed block is taken again");
        assert_eq!(call(&mut psx, &mut ram, "malloc", &[0x1000]), 0, "more than the heap holds");
    }

    #[test]
    fn a_frame_of_cycles_presents_the_picture_and_raises_the_vertical_blank() {
        let (mut psx, mut ram, capture) = machine();
        psx.write(&mut ram, PORTS + 0x074, 32, 1);
        psx.advance(&mut ram, NTSC.0 - 1).unwrap();
        assert_eq!((capture.lock().frames, psx.read(&mut ram, PORTS + 0x070, 32)), (0, 0));
        psx.advance(&mut ram, 1).unwrap();
        assert_eq!((capture.lock().frames, psx.read(&mut ram, PORTS + 0x070, 32)), (1, 1));
        assert_eq!(capture.lock().samples.len() as u64, NTSC.0 / (CLOCK / u64::from(spu::RATE)));
        // The program acknowledges by writing the other bits.
        psx.write(&mut ram, PORTS + 0x070, 32, !1);
        assert_eq!(psx.read(&mut ram, PORTS + 0x070, 16), 0);
    }

    #[test]
    fn the_run_ends_when_the_picture_is_closed() {
        let capture = Capture::new().limit(2);
        let mut psx = Psx::new(Host::headless(&capture));
        let mut ram = Ram::new(RAM, 0x1000);
        assert_eq!(psx.advance(&mut ram, NTSC.0), Ok(()));
        assert_eq!(psx.advance(&mut ram, NTSC.0), Err(Stop::Exit(0)));
    }

    #[test]
    fn the_exit_hook_is_called_for_an_interrupt_outside_a_critical_section() {
        let (mut psx, mut ram, _) = machine();
        // A jmp_buf: the handler, its stack, and its gp in the twelfth word.
        ram.set_u32(RAM + 0x400, 0x8001_2340);
        ram.set_u32(RAM + 0x404, 0x801f_ff00);
        ram.set_u32(RAM + 0x400 + 44, 0x8002_0000);
        call(&mut psx, &mut ram, "SetCustomExitFromException", &[RAM + 0x400]);
        psx.write(&mut ram, PORTS + 0x074, 32, 1);
        assert_eq!(call(&mut psx, &mut ram, "syscall", &[1]), 1, "interrupts were on");
        psx.advance(&mut ram, NTSC.0).unwrap();
        assert_eq!(psx.deliver(&mut ram), None, "the critical section holds the interrupt");
        call(&mut psx, &mut ram, "syscall", &[2]);
        let delivery = psx.deliver(&mut ram).expect("the hook");
        assert_eq!((delivery.entry, delivery.stack, delivery.gp), (0x8001_2340, Some(0x801f_ff00), Some(0x8002_0000)));
        assert_eq!(psx.deliver(&mut ram), None, "one handler at a time");
        assert_eq!(psx.call(&mut ram, "ReturnFromException", &[]), Ok(Answer::Leave));
        psx.delivered(&mut ram, &delivery, 0);
        assert_eq!(psx.deliver(&mut ram), None, "the same interrupt is offered once");
    }

    #[test]
    fn the_pad_driver_fills_the_buffers_and_an_event_waits_for_the_blank() {
        let pressed = pad::State { buttons: pad::CROSS, ..pad::State::default() };
        let capture = Capture::new().press(0, 0, pressed);
        let mut psx = Psx::new(Host::headless(&capture));
        let mut ram = Ram::new(RAM, 0x1000);
        call(&mut psx, &mut ram, "InitPad", &[RAM + 0x100, 34, RAM + 0x130, 34]);
        call(&mut psx, &mut ram, "StartPad", &[]);
        let event = call(&mut psx, &mut ram, "OpenEvent", &[0xf200_0003, 2, 0x2000, 0]);
        call(&mut psx, &mut ram, "EnableEvent", &[event]);
        assert_eq!(psx.call(&mut ram, "WaitEvent", &[event]), Ok(Answer::Wait));
        assert_eq!(psx.resume(&mut ram), None);
        psx.advance(&mut ram, NTSC.0).unwrap();
        assert_eq!(psx.deliver(&mut ram), None, "nothing of the program is called");
        assert_eq!(psx.resume(&mut ram), Some(1));
        assert_eq!(ram.bytes(RAM + 0x100, 4), [0x00, 0x41, 0xff, 0xbf]);
        assert_eq!(ram.bytes(RAM + 0x130, 2), [0xff, 0x00], "the second port is empty");
    }

    #[test]
    fn the_controller_port_answers_a_poll_byte_by_byte() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, PORTS + 0x04a, 16, 0x1003);
        let mut answers = Vec::new();
        for byte in [0x01u64, 0x42, 0x00, 0x00, 0x00] {
            psx.write(&mut ram, PORTS + 0x040, 8, byte);
            assert_eq!(psx.read(&mut ram, PORTS + 0x044, 16) & 6, 0, "the byte is on the wire");
            psx.advance(&mut ram, 8 * 0x88).unwrap();
            assert_eq!(psx.read(&mut ram, PORTS + 0x044, 16) & 6, 6, "a byte came back");
            answers.push(psx.read(&mut ram, PORTS + 0x040, 8));
        }
        assert_eq!(answers, [0xff, 0x41, 0x5a, 0xff, 0xff]);
        psx.advance(&mut ram, JOY_ACK).unwrap();
        assert_ne!(psx.read(&mut ram, PORTS + 0x070, 32) & u64::from(irq::CONTROLLER), 0);
        assert_ne!(psx.read(&mut ram, PORTS + 0x044, 16) & 0x200, 0);
        psx.write(&mut ram, PORTS + 0x04a, 16, 0x1013);
        assert_eq!(psx.read(&mut ram, PORTS + 0x044, 16) & 0x200, 0, "acknowledged");
    }

    #[test]
    fn the_acknowledge_comes_after_the_byte_as_a_kernel_waits_for_it() {
        let (mut psx, mut ram, _) = machine();
        // A kernel's pad driver: select, send, acknowledge what came before while the byte is
        // on the wire, wait for the answer, then find the acknowledge's interrupt.
        psx.write(&mut ram, PORTS + 0x04a, 16, 0x1003);
        psx.write(&mut ram, PORTS + 0x040, 8, 0x01);
        psx.advance(&mut ram, 240).unwrap();
        psx.write(&mut ram, PORTS + 0x04a, 16, 0x1013);
        psx.write(&mut ram, PORTS + 0x070, 32, u64::from(!irq::CONTROLLER));
        assert_eq!(psx.read(&mut ram, PORTS + 0x044, 16) & 2, 0, "the answer is not in yet");
        psx.advance(&mut ram, 8 * 0x88 - 240).unwrap();
        assert_ne!(psx.read(&mut ram, PORTS + 0x044, 16) & 2, 0);
        assert_eq!(psx.read(&mut ram, PORTS + 0x040, 8), 0xff);
        assert_eq!(psx.read(&mut ram, PORTS + 0x070, 32) & u64::from(irq::CONTROLLER), 0, "nor the acknowledge");
        psx.advance(&mut ram, JOY_ACK).unwrap();
        assert_ne!(psx.read(&mut ram, PORTS + 0x070, 32) & u64::from(irq::CONTROLLER), 0);
    }

    #[test]
    fn dma_clears_an_ordering_table_and_sends_its_list_to_the_gpu() {
        let (mut psx, mut ram, _) = machine();
        // Four entries, cleared from the last down.
        psx.write(&mut ram, PORTS + 0x0e0, 32, 0x0000_100c);
        psx.write(&mut ram, PORTS + 0x0e4, 32, 4);
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0800_0800);
        psx.write(&mut ram, PORTS + 0x0e8, 32, 0x1100_0002);
        assert_eq!([0x1000u64, 0x1004, 0x1008, 0x100c].map(|at| ram.u32(RAM + at)), [0x00ff_ffff, 0x0000_1000, 0x0000_1004, 0x0000_1008]);
        assert_ne!(psx.read(&mut ram, PORTS + 0x0e8, 32) & (1 << 24), 0, "the channel has the bus yet");
        psx.advance(&mut ram, 1).unwrap();
        assert_eq!(psx.clock.now(), 5, "the burst held the processor for its four words");
        assert_eq!(psx.read(&mut ram, PORTS + 0x0e8, 32) & (1 << 24), 0, "the channel is done");
        // A fill hung on the last entry: three words after its header.
        ram.set_u32(RAM + 0x2000, 0x0300_1008);
        for (i, word) in [0x02ff_ffffu32, 0, 0x0001_0010].into_iter().enumerate() {
            ram.set_u32(RAM + 0x2004 + 4 * i as u64, word);
        }
        ram.set_u32(RAM + 0x100c, 0x0000_2000);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_100c);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0401);
        psx.advance(&mut ram, 100).unwrap();
        assert_eq!(psx.gpu.vram[0], 0x7fff);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the channel is done");
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a0, 32), 0x00ff_ffff, "its address is the list's end mark");
    }

    /// A program stops a list while the GPU draws it, sends another and goes on with the first
    /// from the address register: the nodes the channel had not come to are drawn then, and once.
    #[test]
    fn a_list_stopped_on_its_way_goes_on_from_the_address_register() {
        let (mut psx, mut ram, _) = machine();
        // Three fills, of two hundred rows, of one block and of another, one node each.
        for (at, next, fill) in [
            (0x1000u64, 0x1100, [0x0200_00ffu32, 0, 0x00c8_0100]),
            (0x1100, 0x1200, [0x0200_ff00, 0x0000_0200, 0x0001_0010]),
            (0x1200, 0xff_ffff, [0x02ff_0000, 0x0000_0210, 0x0001_0010]),
        ] {
            ram.set_u32(RAM + at, 0x0300_0000 | next);
            for (i, word) in fill.into_iter().enumerate() {
                ram.set_u32(RAM + at + 4 + 4 * i as u64, word);
            }
        }
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0800);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0401);
        // The second node leaves with the first being drawn; the third waits for it.
        psx.advance(&mut ram, 100).unwrap();
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0000_0401);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a0, 32), 0x1200, "the node to come");
        psx.advance(&mut ram, 100_000).unwrap();
        assert_eq!((psx.gpu.vram[0], psx.gpu.vram[0x200], psx.gpu.vram[0x210]), (0x001f, 0x03e0, 0), "the third is not drawn");
        // The program changes a node drawn already and one to come: only the second shows.
        ram.set_u32(RAM + 0x1104, 0x02ff_ffff);
        ram.set_u32(RAM + 0x1204, 0x02ff_ffff);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0401);
        psx.advance(&mut ram, 1000).unwrap();
        assert_eq!((psx.gpu.vram[0x200], psx.gpu.vram[0x210]), (0x03e0, 0x7fff));
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a0, 32), 0x00ff_ffff);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the channel is done");
    }

    /// Blocks of one word to the GPU: each holds the processor off the bus for its word, the
    /// processor runs ten cycles between two, and the channel is busy until the last is off.
    #[test]
    fn a_transfer_in_blocks_takes_the_bus_a_block_at_a_time() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0800);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0a4, 32, 0x0004_0001);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0201);
        psx.advance(&mut ram, 30).unwrap();
        assert_eq!(psx.clock.now(), 33, "three blocks of a cycle each in the processor's thirty");
        assert_ne!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the last block is to come");
        psx.advance(&mut ram, 5).unwrap();
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the channel is done");
        assert_eq!(psx.clock.now(), 39);
    }

    /// A list whose node points at itself never ends: the processor gets the bus between its
    /// nodes, ten cycles for every six the list holds it, until the program stops the channel.
    #[test]
    fn a_list_that_loops_holds_the_bus_until_it_is_stopped() {
        let (mut psx, mut ram, _) = machine();
        ram.set_u32(RAM + 0x1000, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0800);
        psx.write(&mut ram, PORTS + 0x0f4, 32, 0x0084_0000);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0401);
        psx.advance(&mut ram, 10_000).unwrap();
        assert!((15_900..16_200).contains(&psx.clock.now()), "{} cycles for the processor's 10000", psx.clock.now());
        assert_ne!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the list is not done");
        assert_eq!(psx.read(&mut ram, PORTS + 0x0f4, 32) & (1 << 26), 0, "and raised nothing");
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0);
        let stopped = psx.clock.now();
        psx.advance(&mut ram, 10_000).unwrap();
        assert_eq!(psx.clock.now(), stopped + 10_000, "a stopped channel holds nothing");
    }

    /// A chopped burst gives the processor its window between two of the channel's: a window of
    /// four words and one of eight cycles take the four words' time, eight and six.
    #[test]
    fn a_chopped_burst_takes_its_windows_in_turn() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0800);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0a4, 32, 16);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x1132_0101);
        // Four windows, 4 + 14 + 4 + 14 + 4 + 14 + 5 with the sixteenth word's row, the
        // processor's cycles in the gaps.
        psx.advance(&mut ram, 50).unwrap();
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0);
        assert_eq!(psx.clock.now(), 50 + 17);
    }

    /// A burst to the GPU without its trigger starts as the GPU asks for it, by the direction
    /// `GP1(04h)` set: at once in the direction to the GPU, and in none once that is set.
    #[test]
    fn a_burst_to_the_gpu_starts_when_the_gpu_asks_for_it() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0x0000_0800);
        psx.write(&mut ram, PORTS + 0x814, 32, 0x0400_0002);
        assert_ne!(psx.read(&mut ram, PORTS + 0x814, 32) & (1 << 25), 0, "the GPU asks for its words");
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x0000_1000);
        psx.write(&mut ram, PORTS + 0x0a4, 32, 16);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0001);
        psx.advance(&mut ram, 1).unwrap();
        assert_eq!(psx.clock.now(), 1 + 17, "the burst held the processor for its sixteen words");
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the channel is done");
        // With no direction the GPU asks for nothing: the channel waits until it does.
        psx.write(&mut ram, PORTS + 0x814, 32, 0x0400_0000);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0x0100_0001);
        psx.advance(&mut ram, 100).unwrap();
        assert_eq!(psx.clock.now(), 18 + 100, "a channel that waits holds nothing");
        assert_ne!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "and stays busy");
        psx.write(&mut ram, PORTS + 0x814, 32, 0x0400_0002);
        psx.advance(&mut ram, 1).unwrap();
        assert_eq!(psx.clock.now(), 118 + 1 + 17);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32) & (1 << 24), 0, "the channel is done");
    }

    /// The ordering table's control keeps its start, trigger and bit 30 and reads its step as
    /// backwards; another channel's keeps the bits it uses, and an address its low 24.
    #[test]
    fn dma_registers_keep_only_the_bits_the_console_has() {
        let (mut psx, mut ram, _) = machine();
        assert_eq!(psx.read(&mut ram, PORTS + 0x0e8, 32), 2);
        for (written, read) in [(0x7077_0703, 0x5000_0002), (0, 2), (0x8e88_f8fc, 2)] {
            psx.write(&mut ram, PORTS + 0x0e8, 32, written);
            assert_eq!(psx.read(&mut ram, PORTS + 0x0e8, 32), read, "{written:#x}");
        }
        psx.write(&mut ram, PORTS + 0x0f0, 32, 0);
        psx.write(&mut ram, PORTS + 0x0a8, 32, 0xffff_ffff);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a8, 32), 0x7177_0703);
        psx.write(&mut ram, PORTS + 0x0a0, 32, 0x8012_3456);
        assert_eq!(psx.read(&mut ram, PORTS + 0x0a0, 32), 0x0012_3456);
    }

    #[test]
    fn a_timer_counts_to_its_target_and_raises_its_interrupt() {
        let (mut psx, mut ram, _) = machine();
        psx.write(&mut ram, PORTS + 0x128, 32, 100);
        psx.write(&mut ram, PORTS + 0x124, 32, 0x0258);
        // The write of the mode holds the counter for two of its ticks.
        psx.advance(&mut ram, 8 * (2 + 99)).unwrap();
        assert_eq!(psx.read(&mut ram, PORTS + 0x120, 32), 99);
        assert_eq!(psx.read(&mut ram, PORTS + 0x070, 32) & u64::from(irq::TIMER0 << 2), 0);
        psx.advance(&mut ram, 8).unwrap();
        assert_eq!(psx.read(&mut ram, PORTS + 0x120, 32), 100, "the counter shows its target");
        assert_ne!(psx.read(&mut ram, PORTS + 0x070, 32) & u64::from(irq::TIMER0 << 2), 0);
        psx.advance(&mut ram, 8 * 3).unwrap();
        assert_eq!(psx.read(&mut ram, PORTS + 0x120, 32), 1, "the target resets it, and zero holds two ticks");
        assert_ne!(psx.read(&mut ram, PORTS + 0x124, 32) & (1 << 11), 0);
        assert_eq!(psx.read(&mut ram, PORTS + 0x124, 32) & (1 << 11), 0, "the flag clears when read");
    }

    /// The hardware documentation's own example: a target of one with the reset at it reads
    /// 0, 0, 1 over and over, tick by tick or many ticks at once.
    #[test]
    fn a_timer_with_a_target_of_one_reads_zero_twice() {
        for step in [1, 2, 7] {
            let (mut psx, mut ram, _) = machine();
            psx.write(&mut ram, PORTS + 0x128, 32, 1);
            psx.write(&mut ram, PORTS + 0x124, 32, 0x0208);
            for tick in (step..=30).step_by(step) {
                psx.advance(&mut ram, 8 * step as u64).unwrap();
                assert_eq!(psx.read(&mut ram, PORTS + 0x120, 32), u64::from(tick % 3 == 0), "after {tick} ticks by {step}");
            }
        }
    }

    /// Over a frame the horizontal blank's clock counts every line and the dot clock whole dots a
    /// line, as the console's log of `timers` has them (263, and 426 a line at a width of 320).
    #[test]
    fn the_video_clocks_count_whole_lines_and_whole_dots() {
        for (port, width, ticks) in [(0x110, 1, 263), (0x100, 1, 263 * 426), (0x100, 0, 263 * 341)] {
            for step in [NTSC.0, 1000] {
                let (mut psx, mut ram, _) = machine();
                psx.write(&mut ram, PORTS + 0x814, 32, 0x0800_0000 | width);
                psx.write(&mut ram, PORTS + port + 4, 32, 0x100);
                let mut left = NTSC.0;
                while left > 0 {
                    let cycles = left.min(step);
                    psx.advance(&mut ram, cycles).unwrap();
                    left -= cycles;
                }
                assert_eq!(psx.read(&mut ram, PORTS + port, 32), ticks & 0xffff, "{port:#x} by {step}");
            }
        }
    }

    /// The first timer against the horizontal blank and the second against the vertical, in each
    /// mode, over the processor's clock. A frame starts with both blanks, so the run starts in one.
    #[test]
    fn a_timer_synchronizes_with_its_blank() {
        // A line in the processor's cycles, and its blank, each up to the first whole cycle after it.
        let line = NTSC.0.div_ceil(NTSC.1);
        let line_blank = (NTSC.0 * (NTSC_LINE - SHOWN) / NTSC_LINE).div_ceil(NTSC.1);
        let frame_blank = (23 * NTSC.0).div_ceil(NTSC.1);
        for (port, blank, period) in [(0x100, line_blank, line), (0x110, frame_blank, NTSC.0)] {
            // Read 100 cycles into the first blank, 100 past its end and 100 into the next. The
            // write of the mode holds the counter for the first two cycles it counts.
            let cases = [
                // Paused in the blank: it counts from the blank's end to the next one's start.
                (0, [0, 100 - 2, period - blank - 2]),
                // Reset as the blank starts: the first started with the run.
                (1, [100 - 2, blank + 100 - 2, 100]),
                // Counts in the blank alone and reads zero outside it.
                (2, [100 - 2, 0, 100]),
                // Waits for a blank to start, the next one, and runs free from there.
                (3, [0, 0, 100 - 2]),
            ];
            for (sync, values) in cases {
                let (mut psx, mut ram, _) = machine();
                psx.write(&mut ram, PORTS + port + 4, 32, sync << 1 | 1);
                for (cycles, value) in [100, blank, period - blank].into_iter().zip(values) {
                    psx.advance(&mut ram, cycles).unwrap();
                    let read = psx.read(&mut ram, PORTS + port, 32);
                    assert_eq!(read, value & 0xffff, "timer at {port:#x}, mode {sync}, {cycles} cycles on");
                }
            }
        }
    }
}
