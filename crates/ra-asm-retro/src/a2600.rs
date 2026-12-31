//! The Atari 2600: a 6507, 128 bytes of memory with a timer (RIOT), and the TIA, which has no
//! picture memory at all. The program makes each line as the beam draws it, so the TIA here runs a
//! colour clock at a time beside every access of the processor.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::m6502::{Bus, Core, Kind, table};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::{Beside, Machine};

const WIDTH: usize = 160;
/// The lines that are shown, from the first after the vertical sync.
const TOP: usize = 34;
const HEIGHT: usize = 210;

/// How a cartridge larger than the 4 KB the processor sees changes what is there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Banks {
    /// 2 or 4 KB, all of it there.
    None,
    /// 4 KB pieces, by a touch of one of the last addresses.
    Whole { first: u16 },
    /// 1 KB pieces in three places, and the last one for good.
    Slices,
    /// 4 KB pieces and a chip that hands out picture data and music.
    Fetchers,
}

/// The chip of [`Banks::Fetchers`].
#[derive(Debug, Clone, Default)]
struct Fetchers {
    top: [u8; 8],
    bottom: [u8; 8],
    counter: [u16; 8],
    flag: [u8; 8],
    music: [bool; 8],
    random: u8,
    /// What is left of a tick of its oscillator, in cycles.
    ticks: f32,
}

impl Fetchers {
    fn step(&mut self, n: usize) {
        self.counter[n] = self.counter[n].wrapping_sub(1) & 0x7ff;
        self.mark(n);
    }

    fn mark(&mut self, n: usize) {
        let low = self.counter[n] as u8;
        if low == self.top[n] {
            self.flag[n] = 0xff;
        } else if low == self.bottom[n] {
            self.flag[n] = 0;
        }
    }

    fn read(&mut self, at: u16, data: &[u8]) -> u8 {
        let (n, what) = (usize::from(at & 7), at >> 3 & 7);
        if what == 0 {
            if n < 4 {
                let bit = !(self.random >> 7 ^ self.random >> 5 ^ self.random >> 4 ^ self.random >> 3) & 1;
                self.random = self.random << 1 | bit;
                return self.random;
            }
            let voices = (5..8).fold(0, |all, v| all | usize::from(self.music[v] && self.flag[v] != 0) << (v - 5));
            return [0, 4, 5, 9, 6, 10, 11, 15][voices];
        }
        let value = data.get(0x7ff - usize::from(self.counter[n])).copied().unwrap_or(0);
        let flag = self.flag[n];
        let out = match what {
            1 => value,
            2 => value & flag,
            3 => value.rotate_left(4) & flag,
            4 => value.reverse_bits() & flag,
            5 => value.rotate_right(1) & flag,
            6 => value.rotate_left(1) & flag,
            _ => flag,
        };
        if n < 5 || !self.music[n] {
            self.step(n);
        }
        out
    }

    fn write(&mut self, at: u16, value: u8) {
        let n = usize::from(at & 7);
        match at >> 3 & 7 {
            0 => {
                self.top[n] = value;
                self.flag[n] = 0;
            }
            1 => self.bottom[n] = value,
            2 => {
                let low = if n >= 5 && self.music[n] { self.top[n] } else { value };
                self.counter[n] = self.counter[n] & 0x700 | u16::from(low);
            }
            3 => {
                self.counter[n] = u16::from(value & 7) << 8 | self.counter[n] & 0xff;
                if n >= 5 {
                    self.music[n] = value & 0x10 != 0;
                }
            }
            6 => self.random = 1,
            _ => {}
        }
        self.mark(n);
    }

    /// The oscillator that the music's counters go by.
    fn tick(&mut self) {
        self.ticks += 20000.0 / 1_193_182.0;
        if self.ticks >= 1.0 {
            self.ticks -= 1.0;
            for n in 5..8 {
                if self.music[n] {
                    let low = self.counter[n] as u8;
                    let next = if low == 0 { self.top[n] } else { low - 1 };
                    self.counter[n] = self.counter[n] & 0x700 | u16::from(next);
                    self.mark(n);
                }
            }
        }
    }
}

/// A thing the TIA moves: a player, a missile or the ball. Its counter goes round once a line,
/// and is how far the beam is into it.
#[derive(Debug, Clone, Copy, Default)]
struct Object {
    counter: u8,
    /// Its place was just set: it is not drawn before the counter comes round.
    fresh: bool,
    motion: u8,
    /// The clocks a move still gives it.
    moves: u8,
}

impl Object {
    fn tick(&mut self) {
        self.counter = if self.counter >= 159 { 0 } else { self.counter + 1 };
        if self.counter == 80 {
            self.fresh = false;
        }
    }

    /// Which of the copies the beam is in, as how far it is into it.
    fn within(&self, copies: u8, width: u8) -> Option<u8> {
        let starts: &[u8] = match copies & 7 {
            1 => &[0, 16],
            2 => &[0, 32],
            3 => &[0, 16, 32],
            4 => &[0, 64],
            6 => &[0, 32, 64],
            _ => &[0],
        };
        starts.iter().filter(|s| !(self.fresh && **s == 0)).map(|s| self.counter.wrapping_sub(*s)).find(|away| *away < width)
    }
}

/// The missiles among the objects, after the two players, and the ball.
const M0: usize = 2;
const BALL: usize = 4;

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    control: u8,
    divide: u8,
    volume: u8,
    count: u8,
    third: u8,
    four: u8,
    five: u8,
    nine: u16,
    out: bool,
}

impl Voice {
    fn tick(&mut self) {
        if self.count < self.divide {
            self.count += 1;
            return;
        }
        self.count = 0;
        if self.control & 0xc == 0xc {
            self.third = (self.third + 1) % 3;
            if self.third != 0 {
                return;
            }
        }
        // The five bits that hold back or make the other sounds.
        let five = self.five & 1 != 0;
        self.five = self.five >> 1 | ((self.five ^ self.five >> 2) & 1) << 4;
        let go = match self.control & 3 {
            2 => self.five & 0xf == 8,
            3 => five,
            _ => true,
        };
        if !go {
            return;
        }
        self.out = match self.control {
            0 | 11 => true,
            1..=3 => {
                self.four = self.four >> 1 | ((self.four ^ self.four >> 1) & 1) << 3;
                self.four & 1 != 0
            }
            8 => {
                self.nine = self.nine >> 1 | ((self.nine ^ self.nine >> 4) & 1) << 8;
                self.nine & 1 != 0
            }
            7 | 9 => five,
            _ => !self.out,
        };
    }
}

struct Tia {
    clock: usize,
    line: usize,
    objects: [Object; 5],
    colours: [u8; 4],
    field: u32,
    ctrl: u8,
    nusiz: [u8; 2],
    graphics: [[u8; 2]; 2],
    delay: [bool; 3],
    reflect: [bool; 2],
    enable: [bool; 2],
    ball: [bool; 2],
    locked: [bool; 2],
    late: bool,
    moving: bool,
    vsync: bool,
    vblank: u8,
    hits: [u8; 8],
    pixels: Vec<u32>,
    shown: Vec<u32>,
    done: bool,
    voices: [Voice; 2],
    mixer: Mixer,
    palette: Vec<u32>,
    /// How long the paddles' condensers have been filling, in lines.
    filling: u32,
}

/// What a television makes of the TIA's colours: a phase and a brightness.
fn palette() -> Vec<u32> {
    (0..128u32)
        .map(|i| {
            let (hue, light) = (i >> 3, f64::from(i & 7));
            let y = 0.05 + light / 7.0 * 0.88 + if hue == 0 { -0.05 } else { 0.0 };
            let angle = (f64::from(hue) * 25.7 - 58.0).to_radians();
            let strength = if hue == 0 { 0.0 } else { 0.27 };
            // The two colour signals, then the three guns.
            let (u, v) = (-strength * angle.cos(), -strength * angle.sin());
            let guns = [y - 1.14 * v, y + 0.395 * u + 0.581 * v, y + 2.032 * u * 0.9];
            guns.iter().fold(0, |all, gun| all << 8 | (gun.clamp(0.0, 1.0) * 255.0) as u32)
        })
        .collect()
}

impl Tia {
    fn new() -> Self {
        let voice = Voice { four: 0xf, five: 0x1f, nine: 0x1ff, ..Voice::default() };
        Self {
            clock: 0,
            line: 0,
            objects: [Object::default(); 5],
            colours: [0; 4],
            field: 0,
            ctrl: 0,
            nusiz: [0; 2],
            graphics: [[0; 2]; 2],
            delay: [false; 3],
            reflect: [false; 2],
            enable: [false; 2],
            ball: [false; 2],
            locked: [false; 2],
            late: false,
            moving: false,
            vsync: false,
            vblank: 0,
            hits: [0; 8],
            pixels: vec![0; WIDTH * HEIGHT],
            shown: vec![0; WIDTH * HEIGHT],
            done: false,
            voices: [voice; 2],
            mixer: Mixer::new(262.0 * 60.0 * 2.0),
            palette: palette(),
            filling: 0,
        }
    }

    fn end_frame(&mut self) {
        self.shown.clone_from(&self.pixels);
        self.pixels.fill(0);
        self.line = 0;
        self.done = true;
    }

    fn player(&self, n: usize) -> bool {
        let scale = match self.nusiz[n] & 7 {
            5 => 2,
            7 => 4,
            _ => 1,
        };
        let graphics = self.graphics[n][usize::from(self.delay[n])];
        if graphics == 0 {
            return false;
        }
        let first = u8::from(scale > 1);
        let Some(into) = self.objects[n].within(self.nusiz[n], 8 * scale + first).filter(|i| *i >= first) else { return false };
        let bit = (into - first) / scale;
        graphics >> if self.reflect[n] { bit } else { 7 - bit } & 1 != 0
    }

    fn missile(&self, n: usize) -> bool {
        self.enable[n] && !self.locked[n] && self.objects[M0 + n].within(self.nusiz[n], 1 << (self.nusiz[n] >> 4 & 3)).is_some()
    }

    fn pixel(&mut self, x: usize) {
        let column = x / 4;
        let bit = if column < 20 {
            column
        } else if self.ctrl & 1 != 0 {
            39 - column
        } else {
            column - 20
        };
        let field = self.field >> bit & 1 != 0;
        let ball = self.ball[usize::from(self.delay[2])] && self.objects[BALL].counter < 1 << (self.ctrl >> 4 & 3);
        let (p0, p1, m0, m1) = (self.player(0), self.player(1), self.missile(0), self.missile(1));
        if u8::from(p0) + u8::from(p1) + u8::from(m0) + u8::from(m1) + u8::from(ball) + u8::from(field) > 1 {
            let pairs = [
                (m0 && p1, m0 && p0),
                (m1 && p0, m1 && p1),
                (p0 && field, p0 && ball),
                (p1 && field, p1 && ball),
                (m0 && field, m0 && ball),
                (m1 && field, m1 && ball),
                (ball && field, false),
                (p0 && p1, m0 && m1),
            ];
            for (hit, (high, low)) in self.hits.iter_mut().zip(pairs) {
                *hit |= u8::from(high) << 7 | u8::from(low) << 6;
            }
        }
        if self.vblank & 2 != 0 || self.line < TOP || self.line >= TOP + HEIGHT || self.late && x < 8 {
            return;
        }
        let front = field || ball;
        let of_field = if ball || self.ctrl & 2 == 0 || self.ctrl & 4 != 0 { 2 } else { usize::from(x >= 80) };
        let colour = if self.ctrl & 4 != 0 && front {
            of_field
        } else if p0 || m0 {
            0
        } else if p1 || m1 {
            1
        } else if front {
            of_field
        } else {
            3
        };
        self.pixels[(self.line - TOP) * WIDTH + x] = self.palette[usize::from(self.colours[colour] >> 1)];
    }

    /// A colour clock.
    fn step(&mut self) {
        let blank = self.clock < 68 || self.late && self.clock < 76;
        if self.moving && self.clock & 3 == 0 {
            self.moving = false;
            for object in &mut self.objects {
                if object.moves > 0 {
                    object.moves -= 1;
                    self.moving = true;
                    if blank {
                        object.tick();
                    }
                }
            }
        }
        if self.clock >= 68 {
            self.pixel(self.clock - 68);
        }
        if !blank {
            self.objects.iter_mut().for_each(Object::tick);
            for n in 0..2 {
                if self.locked[n] {
                    // In the middle of its player.
                    let middle = match self.nusiz[n] & 7 {
                        5 => 8,
                        7 => 16,
                        _ => 4,
                    };
                    self.objects[M0 + n].counter = (self.objects[n].counter + 160 - middle) % 160;
                }
            }
        }
        self.clock += 1;
        if self.clock == 114 || self.clock == 228 {
            let level = |v: &Voice| if v.out { f32::from(v.volume) / 15.0 * 0.4 } else { 0.0 };
            self.voices.iter_mut().for_each(Voice::tick);
            let all = level(&self.voices[0]) + level(&self.voices[1]);
            self.mixer.add([all; 2], 1.0);
        }
        if self.clock == 228 {
            self.clock = 0;
            self.line += 1;
            self.late = false;
            self.filling = self.filling.saturating_add(1);
            // A program that does not say where the picture ends.
            if self.line > 340 {
                self.end_frame();
            }
        }
    }

    fn set_place(&mut self, n: usize) {
        let wait = if n < 2 { 5 } else { 4 };
        self.objects[n].counter = 160 - if self.clock < 68 { wait - 2 } else { wait };
        self.objects[n].fresh = n != BALL;
    }

    fn write(&mut self, at: u16, value: u8) {
        let one = usize::from(at & 1);
        match at & 0x3f {
            0x00 => {
                let on = value & 2 != 0;
                if on && !self.vsync {
                    self.end_frame();
                }
                self.vsync = on;
            }
            0x01 => {
                if value & 0x80 != 0 {
                    self.filling = 0;
                }
                self.vblank = value;
            }
            0x04 | 0x05 => self.nusiz[one] = value,
            0x06..=0x09 => self.colours[usize::from(at & 0x3f) - 6] = value,
            0x0a => self.ctrl = value,
            0x0b | 0x0c => self.reflect[usize::from(at & 0x3f == 0x0c)] = value & 8 != 0,
            0x0d => self.field = self.field & !0xf | u32::from(value >> 4),
            0x0e => self.field = self.field & !0xff0 | u32::from(value.reverse_bits()) << 4,
            0x0f => self.field = self.field & 0xfff | u32::from(value) << 12,
            0x10..=0x14 => self.set_place(usize::from(at & 0x3f) - 0x10),
            0x15 | 0x16 => self.voices[usize::from(at & 0x3f == 0x16)].control = value & 15,
            0x17 | 0x18 => self.voices[usize::from(at & 0x3f == 0x18)].divide = value & 31,
            0x19 | 0x1a => self.voices[usize::from(at & 0x3f == 0x1a)].volume = value & 15,
            0x1b => {
                self.graphics[0][0] = value;
                self.graphics[1][1] = self.graphics[1][0];
            }
            0x1c => {
                self.graphics[1][0] = value;
                self.graphics[0][1] = self.graphics[0][0];
                self.ball[1] = self.ball[0];
            }
            0x1d | 0x1e => self.enable[usize::from(at & 0x3f == 0x1e)] = value & 2 != 0,
            0x1f => self.ball[0] = value & 2 != 0,
            0x20..=0x24 => self.objects[usize::from(at & 0x3f) - 0x20].motion = value >> 4,
            0x25..=0x27 => {
                let which = usize::from(at & 0x3f) - 0x25;
                self.delay[which] = value & 1 != 0;
            }
            0x28 | 0x29 => self.locked[one] = value & 2 != 0,
            0x2a => {
                for object in &mut self.objects {
                    object.moves = object.motion ^ 8;
                }
                self.moving = true;
                // Early in the line the blank is made longer, so that the clocks it takes away and
                // those the move gives come to what was asked for.
                self.late |= self.clock < 68;
            }
            0x2b => self.objects.iter_mut().for_each(|o| o.motion = 0),
            0x2c => self.hits = [0; 8],
            _ => {}
        }
    }
}

struct Board {
    rom: Vec<u8>,
    banks: Banks,
    /// Which piece is in each quarter of the 4 KB.
    piece: [usize; 4],
    /// The memory some cartridges have.
    more: Option<Box<[u8; 128]>>,
    fetchers: Fetchers,
    ram: [u8; 128],
    timer: u8,
    interval: u32,
    left: u32,
    expired: bool,
    tia: Tia,
    joystick: u8,
    switches: u8,
    fire: [bool; 2],
    paddles: bool,
    paddle: f32,
    turn: f32,
    paddle_fire: bool,
    bus: u8,
}

impl Board {
    fn tick(&mut self) {
        for _ in 0..3 {
            self.tia.step();
        }
        self.left -= 1;
        if self.left == 0 {
            let (next, under) = self.timer.overflowing_sub(1);
            self.timer = next;
            self.expired |= under;
            self.left = if self.expired { 1 } else { self.interval };
        }
        if self.banks == Banks::Fetchers {
            self.fetchers.tick();
        }
    }

    fn place(&self, at: u16) -> usize {
        self.piece[usize::from(at >> 10 & 3)] + usize::from(at & 0x3ff)
    }

    /// The touch of an address may change the pieces.
    fn touch(&mut self, at: u16) {
        let low = at & 0xfff;
        match self.banks {
            Banks::Whole { first } => {
                let bank = usize::from(low.wrapping_sub(first));
                if bank < self.rom.len() / 0x1000 {
                    self.piece = std::array::from_fn(|i| bank * 0x1000 + i * 0x400);
                }
            }
            Banks::Fetchers if low == 0xff8 || low == 0xff9 => {
                self.piece = std::array::from_fn(|i| usize::from(low & 1) * 0x1000 + i * 0x400);
            }
            Banks::Slices if (0xfe0..0xff8).contains(&low) => {
                self.piece[usize::from(low - 0xfe0) / 8] = usize::from(low & 7) * 0x400;
            }
            _ => {}
        }
    }

    fn port(&mut self, at: u16) -> u8 {
        match at & 7 {
            0 => {
                let mut out = self.joystick;
                if self.paddles && self.paddle_fire {
                    out &= 0x7f;
                }
                out
            }
            2 => self.switches,
            4 | 6 => {
                let value = self.timer;
                if self.expired {
                    self.expired = false;
                    self.left = self.interval;
                }
                value
            }
            5 | 7 => u8::from(self.expired) << 7,
            _ => 0,
        }
    }

    fn tia_read(&mut self, at: u16) -> u8 {
        let kept = self.bus & 0x3f;
        kept | match at & 15 {
            n @ 0..=7 => self.tia.hits[usize::from(n)],
            8 => {
                let full = self.tia.vblank & 0x80 == 0 && self.tia.filling as f32 > 8.0 + self.paddle * 370.0;
                u8::from(full) << 7
            }
            0xc => u8::from(!self.fire[0]) << 7,
            0xd => u8::from(!self.fire[1]) << 7,
            _ => 0,
        }
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        self.tick();
        let at = at & 0x1fff;
        self.bus = if at & 0x1000 != 0 {
            self.touch(at);
            let low = at & 0xfff;
            match &self.more {
                Some(more) if (0x80..0x100).contains(&low) => more[usize::from(low - 0x80)],
                _ if self.banks == Banks::Fetchers && low < 0x40 => {
                    let Self { fetchers, rom, .. } = self;
                    fetchers.read(low, &rom[0x2000..])
                }
                _ => self.rom[self.place(at)],
            }
        } else if at & 0x80 == 0 {
            self.tia_read(at)
        } else if at & 0x200 == 0 {
            self.ram[usize::from(at & 0x7f)]
        } else {
            self.port(at)
        };
        self.bus
    }

    fn write(&mut self, at: u16, value: u8) {
        self.tick();
        self.bus = value;
        let at = at & 0x1fff;
        if at & 0x1000 != 0 {
            self.touch(at);
            let low = at & 0xfff;
            match &mut self.more {
                Some(more) if low < 0x80 => more[usize::from(low)] = value,
                _ if self.banks == Banks::Fetchers && (0x40..0x80).contains(&low) => self.fetchers.write(low, value),
                _ => {}
            }
        } else if at & 0x80 == 0 {
            match at & 0x3f {
                // The processor waits for the end of the line.
                2 => {
                    while self.tia.clock != 0 {
                        self.tick();
                    }
                }
                3 => self.tia.clock = 0,
                1 if value & 0x80 != 0 => {
                    self.paddles = true;
                    self.tia.write(at, value);
                }
                _ => self.tia.write(at, value),
            }
        } else if at & 0x200 == 0 {
            self.ram[usize::from(at & 0x7f)] = value;
        } else if at & 0x14 == 0x14 {
            self.interval = [1, 8, 64, 1024][usize::from(at & 3)];
            self.timer = value;
            self.expired = false;
            self.left = 1;
        }
    }
}

/// Whether the ROM has one of the texts.
fn has(rom: &[u8], texts: &[[u8; 3]]) -> bool {
    texts.iter().any(|text| rom.windows(3).any(|w| w == text))
}

pub struct Atari {
    core: Core,
    board: Board,
    rom: Vec<u8>,
    trace: Trace,
}

impl Atari {
    pub fn new(rom: Vec<u8>) -> Result<Self, String> {
        let banks = match rom.len() {
            0x800 | 0x1000 => Banks::None,
            0x2000 => {
                // The stores and loads that change a slice.
                let slices: Vec<[u8; 3]> = [0x8d, 0xad, 0x0c, 0x2c]
                    .iter()
                    .flat_map(|op| (0xe0..=0xf7).flat_map(move |low| [0x1f, 0x5f, 0x9f, 0xbf, 0xdf, 0xff].map(|high| [*op, low, high])))
                    .collect();
                if has(&rom, &slices)
                    && !has(&rom, &[[0xad, 0xf8, 0xff], [0xad, 0xf9, 0xff], [0x8d, 0xf9, 0x1f], [0x2c, 0xf9, 0xff], [0x8d, 0xf8, 0xff]])
                {
                    Banks::Slices
                } else {
                    Banks::Whole { first: 0xff8 }
                }
            }
            0x3000 => Banks::Whole { first: 0xff8 },
            0x4000 => Banks::Whole { first: 0xff6 },
            0x8000 => Banks::Whole { first: 0xff4 },
            0x2800..=0x2900 => Banks::Fetchers,
            size => return Err(format!("no cartridge of {size} bytes is modelled")),
        };
        // Where a cartridge has memory of its own its ROM has nothing to say.
        let more = matches!(banks, Banks::Whole { .. })
            && rom.chunks(0x1000).all(|bank| bank[..0x80] == bank[0x80..0x100] || bank[..0x100].iter().all(|b| *b == bank[0]));
        let last = if matches!(banks, Banks::Whole { .. }) { rom.len() - 0x1000 } else { 0 };
        let mut piece: [usize; 4] = std::array::from_fn(|i| last + i * 0x400);
        match banks {
            Banks::Slices => piece = [0x1000, 0x1400, 0x1800, 0x1c00],
            Banks::Fetchers => piece = [0x1000, 0x1400, 0x1800, 0x1c00],
            Banks::None if rom.len() == 0x800 => piece = [0, 0x400, 0, 0x400],
            _ => {}
        }
        let board = Board {
            rom: rom.clone(),
            banks,
            piece,
            more: more.then(|| Box::new([0; 128])),
            fetchers: Fetchers { random: 1, ..Fetchers::default() },
            ram: [0; 128],
            timer: 0x5a,
            interval: 1024,
            left: 1024,
            expired: false,
            tia: Tia::new(),
            joystick: 0xff,
            switches: 0x0b,
            fire: [false; 2],
            paddles: false,
            paddle: 0.5,
            turn: 0.0,
            paddle_fire: false,
            bus: 0,
        };
        let mut atari = Self { core: Core::new(Kind::Nmos), board, rom, trace: Trace::default() };
        atari.core.reset(&mut atari.board);
        Ok(atari)
    }
}

impl Whole for Atari {
    fn frame(&mut self) -> bool {
        self.board.tia.done = false;
        self.board.paddle = (self.board.paddle + self.board.turn).clamp(0.0, 1.0);
        while !self.board.tia.done {
            if self.trace.on() {
                let pc = self.core.pc;
                if pc & 0x1000 != 0 {
                    self.trace.note(self.board.place(pc), u32::from(pc), 0);
                }
            }
            self.core.step(&mut self.board);
        }
        !self.core.stuck
    }

    fn picture(&self) -> Frame {
        // A pixel of it is about twice as wide as it is high.
        let pixels = self.board.tia.shown.iter().flat_map(|p| [*p; 2]).collect();
        Frame { width: 2 * WIDTH as u32, height: HEIGHT as u32, pixels }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.tia.mixer.take(), RATE)
    }

    /// The first button is fire; start and select are the console's reset and select switches.
    /// Left and right also turn the paddle.
    fn hold(&mut self, port: usize, state: pad::State) {
        let down = |button: u16| state.buttons & button != 0;
        let ways = [pad::RIGHT, pad::LEFT, pad::DOWN, pad::UP];
        let mut all = ways.iter().enumerate().fold(0, |all, (i, w)| all | u8::from(down(*w)) << (3 - i));
        // A stick does not lean both ways at once.
        for both in [3, 0xc] {
            if all & both == both {
                all &= !both;
            }
        }
        let fire = down(pad::CROSS | pad::SQUARE | pad::CIRCLE);
        match port {
            0 => {
                self.board.joystick = self.board.joystick & 0xf | !all << 4;
                self.board.fire[0] = fire;
                self.board.paddle_fire = fire;
                self.board.turn = (f32::from(u8::from(down(pad::LEFT))) - f32::from(u8::from(down(pad::RIGHT)))) * 0.02;
                let switches = u8::from(down(pad::START)) | u8::from(down(pad::SELECT)) << 1;
                self.board.switches = 0x0b & !switches;
            }
            1 => {
                self.board.joystick = self.board.joystick & 0xf0 | !all & 0xf;
                self.board.fire[1] = fire;
            }
            _ => {}
        }
    }
}

#[rustfmt::skip]
const NAMES: &[(&str, &str)] = &[
    ("VSYNC", "U8(0x00)"), ("VBLANK", "U8(0x01)"), ("WSYNC", "U8(0x02)"), ("RSYNC", "U8(0x03)"),
    ("NUSIZ0", "U8(0x04)"), ("NUSIZ1", "U8(0x05)"), ("COLUP0", "U8(0x06)"), ("COLUP1", "U8(0x07)"),
    ("COLUPF", "U8(0x08)"), ("COLUBK", "U8(0x09)"), ("CTRLPF", "U8(0x0a)"), ("REFP0", "U8(0x0b)"),
    ("REFP1", "U8(0x0c)"), ("PF0", "U8(0x0d)"), ("PF1", "U8(0x0e)"), ("PF2", "U8(0x0f)"),
    ("RESP0", "U8(0x10)"), ("RESP1", "U8(0x11)"), ("RESM0", "U8(0x12)"), ("RESM1", "U8(0x13)"),
    ("RESBL", "U8(0x14)"), ("AUDC0", "U8(0x15)"), ("AUDC1", "U8(0x16)"), ("AUDF0", "U8(0x17)"),
    ("AUDF1", "U8(0x18)"), ("AUDV0", "U8(0x19)"), ("AUDV1", "U8(0x1a)"), ("GRP0", "U8(0x1b)"),
    ("GRP1", "U8(0x1c)"), ("ENAM0", "U8(0x1d)"), ("ENAM1", "U8(0x1e)"), ("ENABL", "U8(0x1f)"),
    ("HMP0", "U8(0x20)"), ("HMP1", "U8(0x21)"), ("HMM0", "U8(0x22)"), ("HMM1", "U8(0x23)"),
    ("HMBL", "U8(0x24)"), ("VDELP0", "U8(0x25)"), ("VDELP1", "U8(0x26)"), ("VDELBL", "U8(0x27)"),
    ("RESMP0", "U8(0x28)"), ("RESMP1", "U8(0x29)"), ("HMOVE", "U8(0x2a)"), ("HMCLR", "U8(0x2b)"),
    ("CXCLR", "U8(0x2c)"), ("SWCHA", "U8(0x0280)"), ("SWACNT", "U8(0x0281)"), ("SWCHB", "U8(0x0282)"),
    ("SWBCNT", "U8(0x0283)"), ("INTIM", "U8(0x0284)"), ("TIMINT", "U8(0x0285)"), ("TIM1T", "U8(0x0294)"),
    ("TIM8T", "U8(0x0295)"), ("TIM64T", "U8(0x0296)"), ("T1024T", "U8(0x0297)"),
];

impl Machine for Atari {
    fn console(&self) -> &'static str {
        "a2600"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let banks = match self.board.banks {
            Banks::None => "none",
            Banks::Whole { .. } => "4 KB pieces",
            Banks::Slices => "1 KB slices",
            Banks::Fetchers => "4 KB pieces, with a chip that fetches data",
        };
        vec![
            ("processor", "6507".to_owned()),
            ("banks", banks.to_owned()),
            ("memory", if self.board.more.is_some() { "128 bytes" } else { "none" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn program(&self) -> Program {
        let program_len = if self.board.banks == Banks::Fetchers { 0x2000 } else { self.rom.len() };
        let bank = match self.board.banks {
            Banks::Slices => 0x400,
            _ => program_len.min(0x1000),
        };
        let count = program_len / bank;
        let mut regions: Vec<Region> = (0..count)
            .map(|i| {
                let at = i * bank;
                let guess = 0xf000 + if self.board.banks == Banks::Slices { 0xc00 } else { 0x1000 - bank as u32 };
                Region {
                    name: format!("bank{i:x}"),
                    at,
                    len: bank,
                    base: self.trace.base(at, bank).unwrap_or(guess),
                    cpu: Some(0),
                    always: self.board.banks == Banks::Slices && i + 1 == count,
                }
            })
            .collect();
        if program_len < self.rom.len() {
            let len = self.rom.len() - program_len;
            regions.push(Region { name: "display".to_owned(), at: program_len, len, base: 0, cpu: None, always: false });
        }
        // The processor starts in the last piece, or in whichever is there: all of them say where.
        let last = program_len - 4;
        let start = u32::from(u16::from_le_bytes([self.rom[last], self.rom[last + 1]]));
        let seeds = regions[count - 1].place(start).map(|at| Seed { at, mode: 0, name: Some("reset".to_owned()) }).into_iter().collect();
        let mut program =
            Program { cpus: vec![table(Kind::Nmos)], rom: self.rom.clone(), regions, seeds, seen: Seen::default(), names: NAMES };
        program.seen = self.trace.seen(&program);
        program
    }
}

/// The console by its ROM alone: there is nothing else in it.
pub fn open(rom: Vec<u8>, _: Beside) -> Result<Box<dyn Machine>, String> {
    Ok(Box::new(Atari::new(rom)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_object_is_where_it_was_put_and_moved() {
        let mut tia = Tia::new();
        let run = |tia: &mut Tia, clocks: usize| (0..clocks).for_each(|_| tia.step());
        tia.colours = [0x0e, 0, 0, 0];
        tia.line = TOP;
        tia.objects[0].counter = 85;
        tia.graphics[0] = [0x80, 0x80];
        run(&mut tia, 68 + 40);
        tia.write(0x10, 0);
        run(&mut tia, 228);
        let of = |tia: &Tia, line: usize| (0..WIDTH).find(|x| tia.pixels[line * WIDTH + x] != 0);
        assert_eq!(of(&tia, 0), None, "it is not drawn as its place is set");
        run(&mut tia, 120);
        assert_eq!(of(&tia, 1), Some(45));
        // Two to the left, on the next line.
        tia.write(0x20, 0x20);
        run(&mut tia, 9);
        tia.write(0x2a, 0);
        run(&mut tia, 219);
        assert_eq!(of(&tia, 2), Some(43));
    }
}
