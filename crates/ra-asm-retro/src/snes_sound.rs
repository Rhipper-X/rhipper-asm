//! The Super Nintendo's sound: an SPC700 with 64 KB of its own, three timers, four ports to the
//! console, and a chip that plays eight voices of compressed samples from the same memory with an
//! echo over them. What the 64 bytes of ROM in it do, a program's upload, is done here without them.

use std::sync::LazyLock;

use crate::sound::Mixer;
use crate::spc700::{Bus, Core};
use crate::trace::{Origin, Trace};

/// The processor's clock, and its cycles of a sample.
pub const CLOCK: f64 = 1_024_000.0;
const SAMPLE: u32 = 32;

/// The samples between two steps of an envelope or the noise.
const RATES: [u32; 32] = [
    u32::MAX,
    2048,
    1536,
    1280,
    1024,
    768,
    640,
    512,
    384,
    320,
    256,
    192,
    160,
    128,
    96,
    80,
    64,
    48,
    40,
    32,
    24,
    20,
    16,
    12,
    10,
    8,
    6,
    5,
    4,
    3,
    2,
    1,
];

/// The weights of four samples by where between the middle two a voice is, of 2048: a bell curve as
/// wide as the chip's.
static BELL: LazyLock<Vec<[i32; 4]>> = LazyLock::new(|| {
    (0..256)
        .map(|n| {
            let at = f64::from(n) / 256.0;
            let weights = [-1.0, 0.0, 1.0, 2.0].map(|sample: f64| (-(sample - at).powi(2) * 1.248).exp());
            let all: f64 = weights.iter().sum();
            weights.map(|w| (w / all * 2047.0) as i32)
        })
        .collect()
});

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    Attack,
    Decay,
    Sustain,
    #[default]
    Release,
}

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    phase: Phase,
    level: i32,
    /// The block it plays, and which of its 16 samples comes next.
    block: u16,
    next: u8,
    /// The last four samples, the newest last.
    last: [i32; 4],
    between: u32,
    /// Samples until a voice that was started is heard.
    wait: u8,
    out: i32,
}

struct Chip {
    regs: [u8; 128],
    voices: [Voice; 8],
    noise: i32,
    count: u32,
    echo_at: u16,
    echo_left: u16,
    /// The last eight samples of the echo's memory.
    taps: [[i32; 8]; 2],
}

mod reg {
    pub(super) const MAIN: usize = 0x0c;
    pub(super) const ECHO: usize = 0x2c;
    pub(super) const ON: usize = 0x4c;
    pub(super) const OFF: usize = 0x5c;
    pub(super) const FLAGS: usize = 0x6c;
    pub(super) const ENDED: usize = 0x7c;
    pub(super) const FEEDBACK: usize = 0x0d;
    pub(super) const BENT: usize = 0x2d;
    pub(super) const NOISY: usize = 0x3d;
    pub(super) const ECHOED: usize = 0x4d;
    pub(super) const TABLE: usize = 0x5d;
    pub(super) const ECHO_AT: usize = 0x6d;
    pub(super) const DELAY: usize = 0x7d;
}

fn clamp(v: i32) -> i32 {
    v.clamp(-0x8000, 0x7fff)
}

impl Chip {
    fn signed(&self, reg: usize) -> i32 {
        i32::from(self.regs[reg] as i8)
    }

    fn due(&self, rate: usize) -> bool {
        rate > 0 && self.count.is_multiple_of(RATES[rate])
    }

    /// The next sample of a voice's block.
    fn decode(&mut self, ram: &[u8], n: usize) {
        let v = &mut self.voices[n];
        let head = ram[usize::from(v.block)];
        let two = ram[usize::from(v.block.wrapping_add(1 + u16::from(v.next >> 1)))];
        let four = if v.next & 1 == 0 { two as i8 >> 4 } else { (two << 4) as i8 >> 4 };
        let range = head >> 4;
        let raw = if range > 12 { i32::from(four >> 3) * 2048 } else { i32::from(four) << range >> 1 };
        let (old, older) = (v.last[3], v.last[2]);
        let sample = raw
            + match head >> 2 & 3 {
                0 => 0,
                1 => old + (-old >> 4),
                2 => old * 2 + (-old * 3 >> 5) - older + (older >> 4),
                _ => old * 2 + (-old * 13 >> 6) - older + (older * 3 >> 4),
            };
        let sample = i32::from((clamp(sample) << 1) as i16 >> 1);
        v.last = [v.last[1], v.last[2], v.last[3], sample];
        v.next += 1;
        if v.next == 16 {
            v.next = 0;
            if head & 1 == 0 {
                v.block = v.block.wrapping_add(9);
                return;
            }
            self.regs[reg::ENDED] |= 1 << n;
            if head & 2 != 0 {
                v.block = Self::sample(&self.regs, ram, n, 2);
            } else {
                (v.phase, v.level) = (Phase::Release, 0);
            }
        }
    }

    /// Where a voice's sample starts, or where it goes on after its end.
    fn sample(regs: &[u8; 128], ram: &[u8], n: usize, which: u16) -> u16 {
        let entry = (u16::from(regs[reg::TABLE]) << 8).wrapping_add(u16::from(regs[n * 16 + 4]) * 4).wrapping_add(which);
        u16::from_le_bytes([ram[usize::from(entry)], ram[usize::from(entry.wrapping_add(1))]])
    }

    fn envelope(&mut self, n: usize) {
        let [first, second, gain] = [5, 6, 7].map(|r| self.regs[n * 16 + r]);
        let v = self.voices[n];
        let decay = |level: i32| level - 1 - ((level - 1) >> 8);
        let mut level = v.level;
        let mut phase = v.phase;
        if phase == Phase::Release {
            level -= 8;
        } else if first & 0x80 != 0 {
            let rate = match phase {
                Phase::Attack => usize::from(first & 15) * 2 + 1,
                Phase::Decay => usize::from(first >> 4 & 7) * 2 + 16,
                _ => usize::from(second & 31),
            };
            if self.due(rate) {
                level = if phase == Phase::Attack { level + if rate == 31 { 1024 } else { 32 } } else { decay(level) };
            }
        } else if gain & 0x80 == 0 {
            level = i32::from(gain & 0x7f) << 4;
        } else if self.due(usize::from(gain & 31)) {
            level = match gain >> 5 & 3 {
                0 => level - 32,
                1 => decay(level),
                2 => level + 32,
                _ => level + if level < 0x600 { 32 } else { 8 },
            };
        }
        if phase == Phase::Attack && level >= 0x7e0 {
            phase = Phase::Decay;
        }
        level = level.clamp(0, 0x7ff);
        if phase == Phase::Decay && level >> 8 <= i32::from(second >> 5) {
            phase = Phase::Sustain;
        }
        (self.voices[n].level, self.voices[n].phase) = (level, phase);
        self.regs[n * 16 + 8] = (level >> 4) as u8;
    }

    /// A sample of both sides.
    fn tick(&mut self, ram: &mut [u8]) -> [i32; 2] {
        self.count = self.count.wrapping_add(1);
        let flags = self.regs[reg::FLAGS];
        if self.count & 1 == 0 {
            let on = std::mem::take(&mut self.regs[reg::ON]);
            for n in 0..8 {
                if on >> n & 1 != 0 {
                    self.voices[n] = Voice { wait: 5, ..Voice::default() };
                    self.regs[reg::ENDED] &= !(1 << n);
                }
                if self.regs[reg::OFF] >> n & 1 != 0 || flags & 0x80 != 0 {
                    self.voices[n].phase = Phase::Release;
                    if flags & 0x80 != 0 {
                        self.voices[n].level = 0;
                    }
                }
            }
        }
        if self.due(usize::from(flags & 31)) {
            let bit = (self.noise ^ self.noise >> 1) & 1;
            self.noise = self.noise >> 1 & 0x3fff | bit << 14;
        }
        let mut dry = [0i32; 2];
        let mut wet = [0i32; 2];
        let mut before = 0;
        for n in 0..8 {
            let regs = n * 16;
            if self.voices[n].wait > 0 {
                self.voices[n].wait -= 1;
                if self.voices[n].wait == 0 {
                    let block = Self::sample(&self.regs, ram, n, 0);
                    let v = &mut self.voices[n];
                    (v.block, v.phase, v.level) = (block, Phase::Attack, 0);
                    (0..3).for_each(|_| self.decode(ram, n));
                }
                before = 0;
                continue;
            }
            self.envelope(n);
            let v = self.voices[n];
            let wave = if self.regs[reg::NOISY] >> n & 1 != 0 {
                i32::from((self.noise << 1) as i16)
            } else {
                let weights = &BELL[(v.between >> 4 & 0xff) as usize];
                let sum: i32 = v.last.iter().zip(weights).map(|(s, w)| s * w >> 10).sum();
                clamp(sum) & !1
            };
            let out = wave * v.level >> 11;
            self.voices[n].out = out;
            self.regs[regs + 9] = (out >> 8) as u8;
            for side in 0..2 {
                let one = out * self.signed(regs + side) >> 7;
                dry[side] = clamp(dry[side] + one);
                if self.regs[reg::ECHOED] >> n & 1 != 0 {
                    wet[side] = clamp(wet[side] + one);
                }
            }
            let mut pitch = i32::from(u16::from_le_bytes([self.regs[regs + 2], self.regs[regs + 3]]) & 0x3fff);
            if n > 0 && self.regs[reg::BENT] >> n & 1 != 0 {
                pitch += (before >> 5) * pitch >> 10;
            }
            before = out;
            let between = v.between + pitch.clamp(0, 0x3fff) as u32;
            self.voices[n].between = between & 0xfff;
            for _ in 0..between >> 12 {
                self.decode(ram, n);
            }
        }
        // The echo: what was written a delay ago, through a filter of eight taps.
        let place = (u16::from(self.regs[reg::ECHO_AT]) << 8).wrapping_add(self.echo_at);
        let mut out = [0; 2];
        for side in 0..2 {
            let at = |more: u16| usize::from(place.wrapping_add(side as u16 * 2 + more));
            let was = i32::from(i16::from_le_bytes([ram[at(0)], ram[at(1)]])) >> 1;
            self.taps[side].rotate_left(1);
            self.taps[side][7] = was;
            let sum = (0..8).map(|n| self.taps[side][n] * self.signed(n * 16 + 15) >> 6).sum::<i32>();
            let echo = clamp(sum) & !1;
            if flags & 0x20 == 0 {
                let new = clamp(wet[side] + (echo * self.signed(reg::FEEDBACK) >> 7)) & !1;
                [ram[at(0)], ram[at(1)]] = (new as i16).to_le_bytes();
            }
            let main = dry[side] * self.signed(reg::MAIN + 16 * side) >> 7;
            out[side] = clamp(main + (echo * self.signed(reg::ECHO + 16 * side) >> 7));
        }
        if self.echo_at == 0 {
            self.echo_left = u16::from(self.regs[reg::DELAY] & 15) << 11;
        }
        self.echo_at += 4;
        if self.echo_at >= self.echo_left {
            self.echo_at = 0;
        }
        if flags & 0x40 != 0 { [0; 2] } else { out }
    }
}

/// What the ROM of the part does, a step at a time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Boot {
    /// Says it is there.
    Start,
    /// Until the console says it is too.
    Wait,
    /// An address and what to do there: go on taking bytes, or run.
    Command,
    /// Until the count of the bytes starts.
    First,
    Bytes(u8),
    Over,
}

#[derive(Debug, Clone, Copy, Default)]
struct Timer {
    on: bool,
    every: u8,
    count: u8,
    out: u8,
}

pub struct Unit {
    pub core: Core,
    pub ram: Vec<u8>,
    chip: Chip,
    chosen: u8,
    /// What the console wrote to the ports, and what the program here did.
    pub into: [u8; 4],
    pub out: [u8; 4],
    timers: [Timer; 3],
    /// The ROM is at the end of the memory.
    rom: bool,
    boot: Boot,
    boot_at: u16,
    cycles: u64,
    /// Where in the cartridge each byte of the memory is from.
    pub origin: Origin,
    pub trace: Trace,
    pub mixer: Mixer,
}

struct Wires<'a> {
    unit: &'a mut Unit,
}

impl Unit {
    pub fn new() -> Self {
        let mut regs = [0; 128];
        regs[reg::FLAGS] = 0xe0;
        Self {
            core: Core::default(),
            ram: vec![0; 0x1_0000],
            chip: Chip { regs, voices: [Voice::default(); 8], noise: 0x4000, count: 0, echo_at: 0, echo_left: 0, taps: [[0; 8]; 2] },
            chosen: 0,
            into: [0; 4],
            out: [0; 4],
            timers: [Timer::default(); 3],
            rom: true,
            boot: Boot::Start,
            boot_at: 0,
            cycles: 0,
            origin: Origin::new(0x1_0000),
            trace: Trace::default(),
            mixer: Mixer::new(CLOCK / f64::from(SAMPLE)),
        }
    }

    /// Runs until so many cycles since the start.
    pub fn run(&mut self, until: u64) {
        while self.cycles < until {
            let cycles = if self.boot == Boot::Over { self.step() } else { self.boot() };
            self.tick(cycles);
        }
    }

    fn step(&mut self) -> u32 {
        let pc = self.core.pc;
        if self.rom && pc >= 0xffc0 {
            self.boot = Boot::Start;
            return 2;
        }
        if self.trace.on() {
            match self.origin.around(usize::from(pc)) {
                Some(place) => self.trace.note(place, u32::from(pc), 0),
                None => {
                    self.trace.note_outside(u32::from(pc));
                    self.trace.cut();
                }
            }
        }
        let mut core = std::mem::take(&mut self.core);
        let cycles = core.step(&mut Wires { unit: self });
        self.core = core;
        cycles
    }

    fn boot(&mut self) -> u32 {
        let [first, second, low, high] = self.into;
        match self.boot {
            Boot::Start => {
                self.core.sp = 0xef;
                self.ram[..0xf0].fill(0);
                self.out[..2].copy_from_slice(&[0xaa, 0xbb]);
                self.boot = Boot::Wait;
            }
            Boot::Wait if first == 0xcc => self.boot = Boot::Command,
            Boot::Command => {
                self.boot_at = u16::from_le_bytes([low, high]);
                self.out[0] = first;
                if second != 0 {
                    self.boot = Boot::First;
                } else {
                    self.boot = Boot::Over;
                    self.core = Core { sp: 0xef, pc: self.boot_at, p: 2, ..Core::default() };
                }
            }
            Boot::First if first == 0 => self.boot = Boot::Bytes(0),
            Boot::Bytes(count) if first == count => {
                self.out[0] = first;
                self.ram[usize::from(self.boot_at)] = second;
                self.origin.write(usize::from(self.boot_at), second);
                self.boot_at = self.boot_at.wrapping_add(1);
                self.boot = Boot::Bytes(count.wrapping_add(1));
                return 24;
            }
            // Further on than the next byte: that was the last one.
            Boot::Bytes(count) if (count.wrapping_sub(first) as i8) < 0 => self.boot = Boot::Command,
            _ => {}
        }
        8
    }

    fn tick(&mut self, cycles: u32) {
        let was = self.cycles;
        self.cycles += u64::from(cycles);
        for (n, shift) in [(0, 7), (1, 7), (2, 4)] {
            let timer = &mut self.timers[n];
            for _ in was >> shift..self.cycles >> shift {
                if !timer.on {
                    continue;
                }
                timer.count = timer.count.wrapping_add(1);
                if timer.count == timer.every {
                    timer.count = 0;
                    timer.out = (timer.out + 1) & 15;
                }
            }
        }
        for _ in was / u64::from(SAMPLE)..self.cycles / u64::from(SAMPLE) {
            let [left, right] = self.chip.tick(&mut self.ram);
            self.mixer.add([left as f32 / 32768.0, right as f32 / 32768.0], 1.0);
        }
    }
}

impl Default for Unit {
    fn default() -> Self {
        Self::new()
    }
}

impl Bus for Wires<'_> {
    fn fetch(&mut self, at: u16) -> u8 {
        self.unit.ram[usize::from(at)]
    }

    fn read(&mut self, at: u16) -> u8 {
        let unit = &mut *self.unit;
        match at {
            0xf2 => unit.chosen,
            0xf3 => unit.chip.regs[usize::from(unit.chosen & 0x7f)],
            0xf4..=0xf7 => unit.into[usize::from(at & 3)],
            0xfd..=0xff => std::mem::take(&mut unit.timers[usize::from(at - 0xfd)].out),
            0xf0 | 0xf1 | 0xfa..=0xfc => 0,
            _ => {
                let value = unit.ram[usize::from(at)];
                unit.origin.read_copy(usize::from(at), value);
                value
            }
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        let unit = &mut *self.unit;
        match at {
            0xf1 => {
                for (n, timer) in unit.timers.iter_mut().enumerate() {
                    let on = value >> n & 1 != 0;
                    if on && !timer.on {
                        (timer.count, timer.out) = (0, 0);
                    }
                    timer.on = on;
                }
                if value & 0x10 != 0 {
                    unit.into[..2].fill(0);
                }
                if value & 0x20 != 0 {
                    unit.into[2..].fill(0);
                }
                unit.rom = value & 0x80 != 0;
            }
            0xf2 => unit.chosen = value,
            0xf3 if unit.chosen < 0x80 => {
                let reg = usize::from(unit.chosen);
                // Writing what has ended forgets it.
                unit.chip.regs[reg] = if reg == reg::ENDED { 0 } else { value };
            }
            0xf4..=0xf7 => unit.out[usize::from(at & 3)] = value,
            0xfa..=0xfc => unit.timers[usize::from(at - 0xfa)].every = value,
            0xf0 | 0xf3 | 0xfd..=0xff => {}
            _ => {
                unit.ram[usize::from(at)] = value;
                unit.origin.write(usize::from(at), value);
            }
        }
    }
}
