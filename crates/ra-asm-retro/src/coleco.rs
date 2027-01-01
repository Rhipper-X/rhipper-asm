//! The ColecoVision: a Z80, a TMS9918 whose picture's end is the interrupt that cannot be shut off,
//! an SN76489, 1 KB of memory, and a ROM of its own that every cartridge calls.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::psg::{Noise, Psg};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::vdp::{CLOCKS, HEIGHT, Kind, Vdp, WIDTH};
use crate::z80::{Bus, Core, table};
use crate::{Beside, Machine};

const CLOCK: f64 = 3_579_545.0;

struct Board {
    bios: Vec<u8>,
    rom: Vec<u8>,
    memory: [u8; 0x400],
    video: Vdp,
    sound: Psg,
    /// The controllers give their keypads and not their sticks.
    pads: bool,
    sticks: [u8; 2],
    keypads: [u8; 2],
    asked: bool,
    urgent: bool,
}

impl Board {
    /// The end of a picture is asked for once.
    fn look(&mut self) {
        let asks = self.video.asks();
        self.urgent |= asks && !self.asked;
        self.asked = asks;
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        let low = usize::from(at);
        match at {
            0..0x2000 => self.bios[low],
            0x6000..0x8000 => self.memory[low & 0x3ff],
            0x8000.. => self.rom.get(low - 0x8000).copied().unwrap_or(0xff),
            _ => 0xff,
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        if (0x6000..0x8000).contains(&at) {
            self.memory[usize::from(at & 0x3ff)] = value;
        }
    }

    fn input(&mut self, port: u16) -> u8 {
        match port as u8 {
            0xa0..0xc0 if port & 1 == 0 => self.video.read_data(),
            0xa0..0xc0 => {
                let status = self.video.read_status();
                self.look();
                status
            }
            0xe0.. => {
                let n = usize::from(port >> 1 & 1);
                if self.pads { self.keypads[n] } else { self.sticks[n] }
            }
            _ => 0xff,
        }
    }

    fn output(&mut self, port: u16, value: u8) {
        match port as u8 {
            0x80..0xa0 => self.pads = true,
            0xa0..0xc0 if port & 1 == 0 => self.video.write_data(value),
            0xa0..0xc0 => {
                self.video.write_control(value);
                self.look();
            }
            0xc0..0xe0 => self.pads = false,
            0xe0.. => self.sound.write(value),
            _ => {}
        }
    }

    fn asked(&mut self) -> bool {
        false
    }

    fn urgent(&mut self) -> bool {
        std::mem::take(&mut self.urgent)
    }
}

pub struct Coleco {
    core: Core,
    board: Board,
    mixer: Mixer,
    /// The clocks the processor is ahead of the line, and the sound chip of its next step.
    ahead: u32,
    sound_left: u32,
    /// The keypad's keys that a window's keyboard holds.
    typed: u32,
    held: [pad::State; 2],
    trace: Trace,
}

/// What a keypad gives for `0` to `9`, `*` and `#`.
const KEYPAD: [u8; 12] = [10, 13, 7, 12, 2, 3, 14, 5, 1, 11, 9, 6];

impl Coleco {
    pub fn new(rom: Vec<u8>, beside: Beside) -> Result<Self, String> {
        let bios = beside.bios.ok_or("a ColecoVision runs nothing without the ROM that is in it (--bios)")?;
        if bios.len() != 0x2000 {
            return Err(format!("the console's ROM has 8192 bytes, not {}", bios.len()));
        }
        if rom.len() < 0x100 || rom.len() > 0x8000 {
            return Err(format!("a cartridge of {} bytes is not modelled", rom.len()));
        }
        let board = Board {
            bios,
            rom,
            memory: [0; 0x400],
            video: Vdp::new(Kind::Tms),
            sound: Psg::new(Noise::Fifteen),
            pads: false,
            sticks: [0x7f; 2],
            keypads: [0x7f; 2],
            asked: false,
            urgent: false,
        };
        Ok(Self {
            core: Core { sp: 0xffff, ..Core::default() },
            board,
            mixer: Mixer::new(CLOCK / 16.0),
            ahead: 0,
            sound_left: 0,
            typed: 0,
            held: [pad::State::default(); 2],
            trace: Trace::default(),
        })
    }

    fn step(&mut self) -> u32 {
        if self.trace.on() && !self.core.halted {
            let pc = self.core.pc;
            if self.board.urgent {
                self.trace.cut();
            } else if usize::from(pc) >= 0x8000 && usize::from(pc) < 0x8000 + self.board.rom.len() {
                self.trace.note(usize::from(pc) - 0x8000, u32::from(pc), 0);
            } else {
                if pc >= 0x2000 {
                    self.trace.note_outside(u32::from(pc));
                }
                self.trace.cut();
            }
        }
        let clocks = self.core.step(&mut self.board);
        self.sound_left += clocks;
        while self.sound_left >= 16 {
            self.sound_left -= 16;
            let level = self.board.sound.tick();
            self.mixer.add(level, 1.0);
        }
        clocks
    }

    fn controls(&mut self) {
        for (n, state) in self.held.iter().enumerate() {
            let down = |button: u16| state.buttons & button != 0;
            let mut stick = 0x7f;
            for (bit, button) in [(0, pad::UP), (1, pad::RIGHT), (2, pad::DOWN), (3, pad::LEFT), (6, pad::CROSS)] {
                if down(button) {
                    stick &= !(1 << bit);
                }
            }
            let keys = [(pad::START, 1), (pad::SELECT, 2), (pad::SQUARE, 3), (pad::TRIANGLE, 4), (pad::L1, 10), (pad::R1, 11)];
            let typed = (0..12).find(|i| n == 0 && self.typed >> i & 1 != 0);
            let key = typed.or(keys.iter().find(|(button, _)| down(*button)).map(|(_, key)| *key));
            let fire = if down(pad::CIRCLE) { 0x40 } else { 0 };
            self.board.sticks[n] = stick;
            self.board.keypads[n] = (0x70 | key.map_or(15, |key: usize| KEYPAD[key])) & !fire;
        }
    }
}

impl Whole for Coleco {
    fn frame(&mut self) -> bool {
        for _ in 0..crate::vdp::LINES {
            while self.ahead < CLOCKS {
                self.ahead += self.step();
            }
            self.ahead -= CLOCKS;
            self.board.video.next_line();
            self.board.look();
        }
        true
    }

    fn picture(&self) -> Frame {
        Frame { width: WIDTH as u32, height: HEIGHT as u32, pixels: self.board.video.pixels.clone() }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.mixer.take(), RATE)
    }

    fn keys(&self) -> &'static [(i32, u32)] {
        const KEYS: [(i32, u32); 12] = {
            let mut keys = [(0, 0); 12];
            let mut i = 0;
            while i < 12 {
                keys[i] = (b"0123456789\xbd\xbb"[i] as i32, 1 << i);
                i += 1;
            }
            keys
        };
        &KEYS
    }

    fn hold_keys(&mut self, buttons: u32) {
        self.typed = buttons;
        self.controls();
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        if let Some(held) = self.held.get_mut(port) {
            *held = state;
            self.controls();
        }
    }
}

impl Machine for Coleco {
    fn console(&self) -> &'static str {
        "coleco"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        let rom = &self.board.rom;
        // `line / line / year`, on the title screen.
        let title: String =
            rom[0x24..rom.len().min(0x80)].iter().take_while(|b| (0x1d..0x7f).contains(*b)).map(|b| char::from(*b)).collect();
        vec![
            ("title", title.replace('/', " / ")),
            ("processor", "Z80".to_owned()),
            ("starts", if rom[0] == 0xaa { "behind the title screen" } else { "at once" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn program(&self) -> Program {
        let rom = &self.board.rom;
        let regions = vec![Region { name: "cart".to_owned(), at: 0, len: rom.len(), base: 0x8000, cpu: Some(0), always: true }];
        let start = usize::from(u16::from_le_bytes([rom[10], rom[11]])).wrapping_sub(0x8000);
        let known = [
            ("rst08", 0x0c),
            ("rst10", 0x0f),
            ("rst18", 0x12),
            ("rst20", 0x15),
            ("rst28", 0x18),
            ("rst30", 0x1b),
            ("irq", 0x1e),
            ("nmi", 0x21),
        ];
        let mut seeds = vec![Seed { at: start, mode: 0, name: Some("start".to_owned()) }];
        seeds.extend(known.iter().filter(|(_, at)| self.trace.has(*at)).map(|(name, at)| Seed {
            at: *at,
            mode: 0,
            name: Some((*name).to_owned()),
        }));
        seeds.retain(|s| s.at < rom.len());
        let mut program = Program { cpus: vec![table()], rom: rom.clone(), regions, seeds, seen: Seen::default(), names: &[] };
        program.seen = self.trace.seen(&program);
        program
    }
}
