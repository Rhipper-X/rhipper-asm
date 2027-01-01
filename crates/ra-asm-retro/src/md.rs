//! The Mega Drive: a 68000 with 64 KB of memory, a Z80 with 8 KB that mostly plays the music, the
//! picture chip, a YM2612 and an SN76489. The cartridge is at the start of the 68000's addresses
//! as it is in the file.
//!
//! Not here: the pad with six buttons, cartridges that keep their scores in a serial chip, the
//! lock-on and other cartridges with chips of their own, and what is plugged in from below.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::md_video::{HEIGHT, LINE, Video, WIDTH};
use crate::psg::{Noise, Psg};
use crate::sound::{Mixer, RATE};
use crate::trace::{Origin, Trace};
use crate::ym2612::Ym2612;
use crate::{Beside, Machine, m68k, z80};

/// The crystal, of which the 68000 has a seventh and the Z80 a fifteenth.
const CRYSTAL: f64 = 53_693_175.0;
const CRYSTAL_PAL: f64 = 53_203_424.0;
const SLOT: usize = 0x8_0000;

struct Board {
    rom: Vec<u8>,
    memory: Vec<u8>,
    /// The Z80's memory, what it sees of the cartridge, and its lines.
    small: Vec<u8>,
    small_bank: u32,
    small_held: bool,
    small_reset: bool,
    small_fresh: bool,
    small_asked: bool,
    video: Video,
    fm: Ym2612,
    psg: Psg,
    pads: [u16; 2],
    /// The three ports' data and which of their lines go out.
    ports: [u8; 3],
    out: [u8; 3],
    version: u8,
    /// Which eighth of a megabyte each eighth of the first four megabytes is.
    slots: [u8; 8],
    /// The cartridge's own memory: where it is, and whether it is there now.
    kept: Vec<u8>,
    kept_at: u32,
    kept_on: bool,
    kept_used: bool,
    /// The clocks of the crystal into the line.
    clock: u32,
    tracing: bool,
    origin: Origin,
    small_origin: Origin,
}

impl Board {
    fn place(&self, at: u32) -> Option<usize> {
        let place = usize::from(self.slots[at as usize / SLOT & 7]) * SLOT + at as usize % SLOT;
        (at < 0x40_0000 && place < self.rom.len()).then_some(place)
    }

    fn keeps(&self, at: u32) -> Option<usize> {
        let away = at.wrapping_sub(self.kept_at) as usize;
        (away < self.kept.len() && (self.kept_on || self.kept_at as usize >= self.rom.len())).then_some(away)
    }

    fn pad(&self, n: usize) -> u8 {
        let Some(buttons) = self.pads.get(n) else { return 0x7f };
        let held = |button: u16| u8::from(buttons & button != 0);
        let high = self.out[n] & 0x40 == 0 || self.ports[n] & 0x40 != 0;
        let lines = if high {
            0x7f & !(held(pad::CIRCLE) << 5
                | held(pad::CROSS) << 4
                | held(pad::RIGHT) << 3
                | held(pad::LEFT) << 2
                | held(pad::DOWN) << 1
                | held(pad::UP))
        } else {
            0x33 & !(held(pad::START) << 5 | held(pad::SQUARE) << 4 | held(pad::DOWN) << 1 | held(pad::UP))
        };
        lines & !self.out[n] | self.ports[n] & self.out[n]
    }

    /// The Z80's addresses, as either processor has them.
    fn small_read(&mut self, at: u16) -> u8 {
        match at {
            0..0x4000 => self.small[usize::from(at) & 0x1fff],
            0x4000..0x6000 => self.fm.status(),
            0x6000..0x8000 => 0xff,
            _ => self.place(self.small_bank << 15 | u32::from(at) & 0x7fff).map_or(0xff, |place| self.rom[place]),
        }
    }

    fn small_write(&mut self, at: u16, value: u8) {
        match at {
            0..0x4000 => self.small[usize::from(at) & 0x1fff] = value,
            0x4000..0x6000 => self.fm.write(at as u8 & 3, value),
            0x6000..0x6100 => self.small_bank = (self.small_bank >> 1 | u32::from(value & 1) << 8) & 0x1ff,
            0x7f10..0x7f18 => self.psg.write(value),
            _ => {}
        }
    }

    fn reset_small(&mut self, held: bool) {
        if held && !self.small_reset {
            self.small_fresh = true;
            self.fm.reset();
        }
        self.small_reset = held;
    }

    fn video_read(&mut self, port: u32) -> u16 {
        match port & 0x1c {
            0 => self.video.read_data(),
            4 => self.video.status(self.clock),
            8 | 0xc => self.video.counters(self.clock),
            _ => 0xffff,
        }
    }

    fn video_write(&mut self, port: u32, word: u16) {
        match port & 0x1c {
            0 => self.video.data(word),
            4 => {
                let Some((from, count)) = self.video.control(word) else { return };
                for n in 0..count {
                    // The copy stays in the 128 KB it starts in.
                    let at = from & 0xfe_0000 | (from + n * 2) & 0x1_fffe;
                    let word = u16::from_be_bytes([self.plain(at), self.plain(at + 1)]);
                    self.video.data(word);
                }
            }
            0x10 | 0x14 => self.psg.write(word as u8),
            _ => {}
        }
    }

    /// A byte of the cartridge or the memory, with nothing that reading does besides.
    fn plain(&self, at: u32) -> u8 {
        match at >> 16 {
            0..0x40 => self.keeps(at).map(|k| self.kept[k]).or_else(|| self.place(at).map(|p| self.rom[p])).unwrap_or(0xff),
            0xe0.. => self.memory[at as usize & 0xffff],
            _ => 0xff,
        }
    }

    fn byte(&mut self, at: u32) -> u8 {
        match at >> 16 {
            0..0x40 | 0xe0.. => {
                let value = self.plain(at);
                if self.tracing {
                    // What is read may be a program on its way to one of the memories.
                    let place = if at >> 16 < 0x40 {
                        self.place(at).filter(|_| self.keeps(at).is_none())
                    } else {
                        self.origin.of(at as usize & 0xffff)
                    };
                    if let Some(place) = place {
                        self.origin.read(place, value);
                        self.small_origin.read(place, value);
                    }
                }
                value
            }
            0xa0 => self.small_read(at as u16 & 0x7fff),
            0xa1 => match at & 0xffff {
                low @ 0..0x20 if at & 1 != 0 => match low >> 1 {
                    0 => self.version,
                    n @ 1..4 => self.pad(n as usize - 1),
                    n @ 4..7 => self.out[n as usize - 4],
                    _ => 0,
                },
                0x1100 => u8::from(!self.small_held),
                _ => 0,
            },
            0xc0..0xe0 => {
                let word = self.video_read(at);
                if at & 1 == 0 { (word >> 8) as u8 } else { word as u8 }
            }
            _ => 0xff,
        }
    }

    fn set_byte(&mut self, at: u32, value: u8) {
        match at >> 16 {
            0..0x40 => {
                if let Some(k) = self.keeps(at) {
                    self.kept[k] = value;
                    self.kept_used = true;
                }
            }
            0xe0.. => {
                let at = at as usize & 0xffff;
                self.memory[at] = value;
                if self.tracing {
                    self.origin.write(at, value);
                }
            }
            0xa0 => {
                let at = at as u16 & 0x7fff;
                self.small_write(at, value);
                if self.tracing && at < 0x4000 {
                    self.small_origin.write(usize::from(at) & 0x1fff, value);
                }
            }
            0xa1 => match at & 0xffff {
                low @ 0..0x20 if at & 1 != 0 => match low >> 1 {
                    n @ 1..4 => self.ports[n as usize - 1] = value,
                    n @ 4..7 => self.out[n as usize - 4] = value,
                    _ => {}
                },
                0x1100 => self.small_held = value & 1 != 0,
                0x1200 => self.reset_small(value & 1 == 0),
                0x30f1 => self.kept_on = value & 1 != 0,
                low @ 0x30f3..0x3100 if low & 1 != 0 => self.slots[(low as usize >> 1) & 7] = value & 0x3f,
                _ => {}
            },
            0xc0..0xe0 if at & 0x10 != 0 => self.psg.write(value),
            0xc0..0xe0 => self.video_write(at, u16::from(value) << 8 | u16::from(value)),
            _ => {}
        }
    }
}

impl m68k::Bus for Board {
    fn read(&mut self, at: u32, size: u8) -> u32 {
        match (size, at >> 16) {
            (1, _) => self.byte(at).into(),
            (2, 0xc0..0xe0) => self.video_read(at).into(),
            (2, 0xa0) => u32::from(self.byte(at)) * 0x101,
            (2, _) => u32::from(self.byte(at)) << 8 | u32::from(self.byte(at | 1)),
            _ => self.read(at, 2) << 16 | self.read(at.wrapping_add(2) & 0xff_ffff, 2),
        }
    }

    fn write(&mut self, at: u32, size: u8, value: u32) {
        match (size, at >> 16) {
            (1, _) => self.set_byte(at, value as u8),
            (2, 0xc0..0xe0) => self.video_write(at, value as u16),
            (2, 0xa0) => self.set_byte(at, (value >> 8) as u8),
            (2, 0xa1) if at & 0xff00 == 0x1100 || at & 0xff00 == 0x1200 => self.set_byte(at, (value >> 8) as u8),
            (2, 0xa1) => self.set_byte(at | 1, value as u8),
            (2, _) => {
                self.set_byte(at, (value >> 8) as u8);
                self.set_byte(at | 1, value as u8);
            }
            _ => {
                self.write(at, 2, value >> 16);
                self.write(at.wrapping_add(2) & 0xff_ffff, 2, value & 0xffff);
            }
        }
    }

    fn fetch(&mut self, at: u32) -> u16 {
        u16::from_be_bytes([self.plain(at), self.plain(at | 1)])
    }

    fn level(&mut self) -> u8 {
        self.video.level()
    }

    fn taken(&mut self, level: u8) {
        self.video.taken(level);
    }
}

/// The board as the Z80 has it.
struct Small<'a>(&'a mut Board);

impl z80::Bus for Small<'_> {
    fn read(&mut self, at: u16) -> u8 {
        self.0.small_read(at)
    }

    fn write(&mut self, at: u16, value: u8) {
        self.0.small_write(at, value);
        if self.0.tracing && at < 0x4000 {
            self.0.small_origin.set(usize::from(at) & 0x1fff, None);
        }
    }

    fn input(&mut self, _: u16) -> u8 {
        0xff
    }

    fn output(&mut self, _: u16, _: u8) {}

    fn asked(&mut self) -> bool {
        self.0.small_asked
    }
}

pub struct MegaDrive {
    core: m68k::Core,
    small: z80::Core,
    board: Board,
    mixer: Mixer,
    /// The clocks the Z80 and the sound chips have still to run.
    owed: [i64; 3],
    level: [f32; 2],
    trace: Trace,
    small_trace: Trace,
}

/// The text of the header between two places, without what pads it.
fn text(rom: &[u8], from: usize, to: usize) -> String {
    let all: String = rom[from..to].iter().map(|b| if b.is_ascii_graphic() { *b as char } else { ' ' }).collect();
    all.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl MegaDrive {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        if rom.len() < 0x200 {
            return Err(format!("{} bytes are no ROM of this console", rom.len()));
        }
        if !rom[0x100..0x104].eq(b"SEGA") && !rom[0x101..0x105].eq(b"SEGA") {
            let mixed = rom.len() % 0x4000 == 0x200 && rom[8..10] == [0xaa, 0xbb];
            return Err(if mixed {
                "the ROM is as a copier keeps it, with a header and every other byte apart; bring it into the plain order first".to_owned()
            } else {
                "the ROM does not say that it is of this console".to_owned()
            });
        }
        // Where it is sold says how many lines a picture has.
        let places = &rom[0x1f0..0x1f3];
        let old = |letter: u8| places.contains(&letter);
        let new = u8::from_str_radix(&(places[0] as char).to_string(), 16).ok().filter(|_| places[1] == b' ' || places[1] == 0);
        let (america, japan, europe) = match new {
            Some(bits) if !old(b'E') => (bits & 4 != 0, bits & 1 != 0, bits & 8 != 0),
            _ => (old(b'U'), old(b'J'), old(b'E')),
        };
        let version = if america || !(japan || europe) {
            0xa0
        } else if japan {
            0x20
        } else {
            0xe0
        };
        let pal = version & 0x40 != 0;
        // Its own memory, if the header has one.
        let word = |at: usize| u32::from_be_bytes([rom[at], rom[at + 1], rom[at + 2], rom[at + 3]]);
        let (kept_at, kept_len) = match (&rom[0x1b0..0x1b2], word(0x1b4), word(0x1b8)) {
            (b"RA", from, to) if (0x20_0000..0x40_0000).contains(&from) && to >= from => {
                (from & !1, ((to | 1) - (from & !1) + 1).min(0x1_0000) as usize)
            }
            _ => (0x20_0000, 0),
        };
        let size = rom.len();
        let mut board = Board {
            rom,
            memory: vec![0; 0x1_0000],
            small: vec![0; 0x2000],
            small_bank: 0,
            small_held: false,
            small_reset: true,
            small_fresh: true,
            small_asked: false,
            video: Video::new(pal),
            fm: Ym2612::default(),
            psg: Psg::new(Noise::Sixteen),
            pads: [0; 2],
            ports: [0; 3],
            out: [0; 3],
            version,
            slots: [0, 1, 2, 3, 4, 5, 6, 7],
            kept: beside.save.filter(|s| s.len() == kept_len).unwrap_or_else(|| vec![0xff; kept_len]),
            kept_at,
            kept_on: false,
            kept_used: false,
            clock: 0,
            tracing: false,
            origin: Origin::new(0x1_0000),
            small_origin: Origin::new(0x2000),
        };
        let mut core = m68k::Core::default();
        core.reset(&mut board);
        if core.pc as usize >= size || core.pc & 1 != 0 {
            return Err(format!("the ROM starts at {:#x}, where it has nothing", core.pc));
        }
        Ok(Self {
            core,
            small: z80::Core::default(),
            board,
            mixer: Mixer::new(if pal { CRYSTAL_PAL } else { CRYSTAL } / 240.0),
            owed: [0; 3],
            level: [0.0; 2],
            trace: Trace::default(),
            small_trace: Trace::default(),
        })
    }

    fn step(&mut self) -> u32 {
        let board = &mut self.board;
        if self.trace.on() {
            let level = board.video.level();
            let pc = self.core.pc & 0xff_ffff;
            if level > (self.core.sr >> 8) as u8 & 7 {
                self.trace.cut();
            } else if !self.core.stopped {
                let place = if pc >= 0xe0_0000 { board.origin.around(pc as usize & 0xffff) } else { board.place(pc) };
                match place {
                    Some(place) => self.trace.note(place, pc, 0),
                    None => {
                        self.trace.note_outside(pc);
                        self.trace.cut();
                    }
                }
            }
        }
        self.core.step(board)
    }

    fn step_small(&mut self) -> u32 {
        let board = &mut self.board;
        if std::mem::take(&mut board.small_fresh) {
            self.small = z80::Core::default();
        }
        if self.small_trace.on() && !self.small.halted {
            let pc = self.small.pc;
            let place = match pc {
                _ if self.small.enabled && !self.small.held && board.small_asked => None,
                0..0x4000 => board.small_origin.around(usize::from(pc) & 0x1fff),
                0x8000.. => board.place(board.small_bank << 15 | u32::from(pc) & 0x7fff),
                _ => None,
            };
            match place {
                Some(place) => self.small_trace.note(place, u32::from(pc), 0),
                None => {
                    if !board.small_asked {
                        self.small_trace.note_outside(u32::from(pc));
                    }
                    self.small_trace.cut();
                }
            }
        }
        self.small.step(&mut Small(board))
    }

    /// The parts of the ROM that run somewhere else: where they start, how long they are, their
    /// address there and the processor.
    fn copied(&self) -> Vec<(usize, usize, u32, usize)> {
        let rom = &self.board.rom;
        let tables = [m68k::table(), z80::table()];
        let mut out: Vec<(usize, usize, u32, usize)> = Vec::new();
        let here: Vec<_> = self.trace.ran().filter(|(_, at, _)| *at >= 0xe0_0000).collect();
        let there: Vec<_> = self.small_trace.ran().collect();
        for (cpu, all) in [(0, here), (1, there)] {
            let first = out.len();
            for (place, at, _) in all {
                let len = tables[cpu].isa.read(&rom[place..(place + 24).min(rom.len())], at, 0, 0).map_or(1, |i| i.len);
                match out[first..].last_mut() {
                    // What lies between two parts of a piece is its own, if it is not too much.
                    Some((start, size, base, _)) if at.wrapping_sub(*base) as usize == place - *start && place < *start + *size + 0x400 => {
                        *size = (place + len - *start).max(*size);
                    }
                    _ => out.push((place, len, at, cpu)),
                }
            }
        }
        // As far as the copy goes, for what did not run.
        for (start, size, base, cpu) in &mut out {
            let (origin, mask) = if *cpu == 0 { (&self.board.origin, 0xffff) } else { (&self.board.small_origin, 0x1fff) };
            if *cpu == 1 && *base >= 0x4000 {
                continue;
            }
            let same = |away: i64| {
                let at = usize::try_from(i64::from(*base & mask) + away).ok().filter(|at| *at <= mask as usize);
                at.and_then(|at| origin.of(at)).is_some_and(|p| p as i64 == *start as i64 + away)
            };
            let before = (1..0x1000i64).take_while(|n| same(-n)).count();
            let after = (*size as i64..0x8000).take_while(|n| same(*n)).count();
            (*start, *base, *size) = (*start - before, *base - before as u32, *size + before + after);
        }
        // A few instructions are what a packed program has as it is, between its marks.
        out.retain(|(_, size, ..)| *size >= 48);
        out.sort_unstable();
        let mut end = 0;
        out.retain_mut(|(start, size, base, _)| {
            let over = end.max(*start) - *start;
            if over >= *size {
                return false;
            }
            (*start, *base, *size) = (*start + over, *base + over as u32, *size - over);
            end = *start + *size;
            true
        });
        out
    }
}

impl Whole for MegaDrive {
    fn frame(&mut self) -> bool {
        if self.trace.on() && !self.small_trace.on() {
            self.small_trace.start(self.board.rom.len());
            self.board.tracing = true;
        }
        for line in 0..self.board.video.lines() {
            self.board.video.begin(line);
            self.board.small_asked = line == self.board.video.height();
            while self.board.clock < LINE {
                let clocks = i64::from(self.step()) * 7;
                self.board.clock += clocks as u32;
                self.owed.iter_mut().for_each(|owed| *owed += clocks);
                if self.board.small_held || self.board.small_reset {
                    self.owed[0] = 0;
                }
                while self.owed[0] > 0 {
                    self.owed[0] -= i64::from(self.step_small()) * 15;
                }
                while self.owed[1] >= 1008 {
                    self.owed[1] -= 1008;
                    self.level = self.board.fm.tick();
                }
                while self.owed[2] >= 240 {
                    self.owed[2] -= 240;
                    let psg = self.board.psg.tick();
                    self.mixer.add([psg[0] * 0.3 + self.level[0], psg[1] * 0.3 + self.level[1]], 1.0);
                }
            }
            self.board.clock -= LINE;
        }
        true
    }

    fn picture(&self) -> Frame {
        let video = &self.board.video;
        let (width, height) = (video.width(), video.height().min(HEIGHT));
        let pixels = video.pixels.chunks(WIDTH).take(height).flat_map(|row| &row[..width]).copied().collect();
        Frame { width: width as u32, height: height as u32, pixels }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        if let Some(pad) = self.board.pads.get_mut(port) {
            *pad = state.buttons;
        }
    }
}

const VECTORS: [(usize, &str); 14] = [
    (2, "bus_error"),
    (3, "address_error"),
    (4, "illegal"),
    (5, "divide_by_zero"),
    (6, "out_of_bounds"),
    (7, "overflowed"),
    (8, "privileged"),
    (9, "traced"),
    (10, "line_a"),
    (11, "line_f"),
    (26, "external"),
    (28, "line_end"),
    (30, "picture_end"),
    (32, "trap"),
];

const NAMES: &[(&str, &str)] = &[
    ("VDP_DATA", "M16(0x00c00000)"),
    ("VDP_DATA_LONG", "M32(0x00c00000)"),
    ("VDP_CONTROL", "M16(0x00c00004)"),
    ("VDP_CONTROL_LONG", "M32(0x00c00004)"),
    ("VDP_COUNTERS", "M16(0x00c00008)"),
    ("PSG", "M8(0x00c00011)"),
    ("VERSION", "M8(0x00a10001)"),
    ("PAD1", "M8(0x00a10003)"),
    ("PAD2", "M8(0x00a10005)"),
    ("PAD1_LINES", "M8(0x00a10009)"),
    ("PAD2_LINES", "M8(0x00a1000b)"),
    ("Z80_HOLD", "M16(0x00a11100)"),
    ("Z80_RESET", "M16(0x00a11200)"),
    ("FM_REGISTER", "M8(0x00a04000)"),
    ("FM_VALUE", "M8(0x00a04001)"),
    ("FM_REGISTER2", "M8(0x00a04002)"),
    ("FM_VALUE2", "M8(0x00a04003)"),
];

impl Machine for MegaDrive {
    fn console(&self) -> &'static str {
        "md"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let rom = &self.board.rom;
        let sum = u16::from_be_bytes([rom[0x18e], rom[0x18f]]);
        let mut about = vec![
            ("processor", "68000, and a Z80".to_owned()),
            ("system", text(rom, 0x100, 0x110)),
            ("name", text(rom, 0x150, 0x180)),
            ("product", text(rom, 0x180, 0x18e)),
            ("checksum", format!("{sum:#06x}, {}", if sum == checksum(rom) { "which it is" } else { "which it is not" })),
            ("sold in", text(rom, 0x1f0, 0x1f3)),
            ("picture", if self.board.video.pal { "50 a second".to_owned() } else { "60 a second".to_owned() }),
        ];
        if !self.board.kept.is_empty() {
            about.push(("keeps", format!("{} bytes at {:#x}", self.board.kept.len(), self.board.kept_at)));
        }
        about
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        self.board.kept_used.then(|| self.board.kept.clone())
    }

    fn program(&self) -> Program {
        let rom = &self.board.rom;
        let mut regions = Vec::new();
        let mut from = 0;
        let cart = |from: usize, to: usize| Region {
            name: if from == 0 { "cart".to_owned() } else { format!("cart_{from:06x}") },
            at: from,
            len: to - from,
            base: from as u32,
            cpu: Some(0),
            always: true,
        };
        for (start, size, address, cpu) in self.copied() {
            if start > from {
                regions.push(cart(from, start));
            }
            let name = format!("{}_{start:x}", if cpu == 1 { "sound" } else { "memory" });
            regions.push(Region { name, at: start, len: size, base: address, cpu: Some(cpu), always: false });
            from = start + size;
        }
        if from < rom.len() {
            regions.push(cart(from, rom.len()));
        }
        let vector = |n: usize| u32::from_be_bytes([rom[n * 4], rom[n * 4 + 1], rom[n * 4 + 2], rom[n * 4 + 3]]) as usize;
        let mut seeds = vec![Seed { at: vector(1), mode: 0, name: Some("start".to_owned()) }];
        for n in 2..48 {
            let place = vector(n);
            if place < rom.len() && place & 1 == 0 && self.trace.has(place) && seeds.iter().all(|s| s.at != place) {
                let name = VECTORS.iter().rev().find(|(first, _)| *first <= n).map(|(first, name)| match n - first {
                    0 if n < 32 => (*name).to_owned(),
                    more if n >= 32 => format!("{name}_{more}"),
                    _ => format!("vector_{n}"),
                });
                seeds.push(Seed { at: place, mode: 0, name });
            }
        }
        let mut program =
            Program { cpus: vec![m68k::table(), z80::table()], rom: rom.clone(), regions, seeds, seen: Seen::default(), names: NAMES };
        for (cpu, trace) in [(0, &self.trace), (1, &self.small_trace)] {
            let seen = trace.seen(&program);
            let ours = |place: &usize| program.regions[program.region(*place)].cpu == Some(cpu);
            let ran: Vec<_> = seen.ran.into_iter().filter(|(at, _)| ours(at)).collect();
            let went: Vec<_> = seen.went.into_iter().filter(|(at, to)| ours(at) && to.iter().all(&ours)).collect();
            program.seen.ran.extend(ran);
            program.seen.went.extend(went);
        }
        program
    }
}

/// The sum of the words after the header.
fn checksum(rom: &[u8]) -> u16 {
    rom[0x200..].chunks(2).fold(0, |sum, word| sum.wrapping_add(u16::from(word[0]) << 8 | u16::from(word.get(1).copied().unwrap_or(0))))
}

/// The sum in the header, which some programs look at before they start.
pub fn mend(rom: &mut [u8]) {
    if rom.len() >= 0x200 {
        let sum = checksum(rom);
        rom[0x18e..0x190].copy_from_slice(&sum.to_be_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ROM whose program is the words given, with what a header has to have.
    fn rom(program: &[u16]) -> Vec<u8> {
        let mut rom = vec![0; 0x400];
        rom[..8].copy_from_slice(&[0, 0xff, 0xff, 0, 0, 0, 2, 0]);
        rom[0x100..0x110].copy_from_slice(b"SEGA MEGA DRIVE ");
        rom[0x1f0..0x1f3].copy_from_slice(b"JUE");
        for (i, word) in program.iter().enumerate() {
            rom[0x200 + i * 2..][..2].copy_from_slice(&word.to_be_bytes());
        }
        rom
    }

    #[test]
    fn a_program_writes_its_memory_and_waits() {
        // MOVE.w #$1234,$FFFF8000; STOP #$2700.
        let mut machine = MegaDrive::new(rom(&[0x31fc, 0x1234, 0x8000, 0x4e72, 0x2700]), Beside::default()).unwrap();
        assert!(machine.frame());
        assert_eq!(machine.board.memory[0x8000..0x8002], [0x12, 0x34]);
        assert!(machine.core.stopped);
        let picture = machine.picture();
        assert_eq!((picture.width, picture.height, picture.pixels.len()), (256, 224, 256 * 224));
    }

    #[test]
    fn the_pad_answers_on_both_halves() {
        let mut machine = MegaDrive::new(rom(&[0x4e72, 0x2700]), Beside::default()).unwrap();
        machine.hold(0, pad::State { buttons: pad::START | pad::CROSS | pad::UP, ..pad::State::default() });
        let board = &mut machine.board;
        board.set_byte(0xa1_0009, 0x40);
        board.set_byte(0xa1_0003, 0x40);
        assert_eq!(board.byte(0xa1_0003), 0x6e);
        board.set_byte(0xa1_0003, 0);
        assert_eq!(board.byte(0xa1_0003), 0x12);
    }

    #[test]
    fn the_sum_is_mended() {
        let mut rom = rom(&[0x1234, 0x0001]);
        mend(&mut rom);
        assert_eq!(rom[0x18e..0x190], [0x12, 0x35]);
    }
}
