//! The 8- and 16-bit consoles and the older handhelds.
//!
//! Each console is a machine that runs its ROMs ([`Machine`], over the platform crate's
//! [`Whole`]), and says how its ROMs lie for their processors, so that [`code`] can write one as C
//! and build it back. What a machine executes is what the C is found by: a ROM has no list of its
//! functions, and half of its jumps are worked out as it runs.

// The chips' arithmetic is written as their documents give it: a bit field is `a << 2 | b`, a
// register decode keeps the arms of two registers apart though they do the same, and a sample's
// level goes through a float on every line.
#![allow(clippy::precedence, clippy::match_same_arms, clippy::cast_precision_loss, clippy::many_single_char_names)]
// A test of bits is a mask, as the chip has it; a decoder's arms are tried in their order, and a
// later one may take in an earlier one's; a register that is one of several is a number.
#![allow(clippy::verbose_bit_mask, clippy::match_overlapping_arm, clippy::needless_range_loop, clippy::manual_midpoint)]
// One arm of a match is how a chip's one register of many is written, with the others beside it
// in the chip's document.
#![allow(clippy::single_match, clippy::doc_markdown)]
// A colour is six digits, red, green and blue.
#![allow(clippy::unreadable_literal)]
// What a processor does is its method, whether or not it needs a register for it, and its flags
// are set by name.
#![allow(clippy::unused_self, clippy::fn_params_excessive_bools)]

pub mod a2600;
pub mod arm;
pub mod code;
pub mod coleco;
pub mod gb;
pub mod gba;
pub mod gba_video;
pub mod lynx;
pub mod m6502;
pub mod m68k;
pub mod md;
pub mod md_video;
pub mod nes;
pub mod pce;
pub mod psg;
pub mod sm83;
pub mod sms;
pub mod snes;
pub mod snes_sound;
pub mod snes_video;
pub mod sound;
pub mod spc700;
pub mod superfx;
pub mod trace;
pub mod vdp;
pub mod w65816;
pub mod ym2612;
pub mod z80;

use std::path::Path;

use ra_asm_platform::play::Whole;

use code::{Program, Table};
use trace::Trace;

/// A console with a ROM in it.
pub trait Machine: Whole {
    /// The console's name in the C and on the command line.
    fn console(&self) -> &'static str;

    /// What the ROM says of itself, for `ras info`.
    fn about(&self) -> Vec<(&'static str, String)>;

    fn trace(&mut self) -> &mut Trace;

    /// The ROM as its processors see it, with what the trace has.
    fn program(&self) -> Program;

    /// What the cartridge keeps while the console is off.
    fn kept(&self) -> Option<Vec<u8>> {
        None
    }
}

/// What a console may need beside its ROM.
#[derive(Debug, Clone, Default)]
pub struct Beside {
    /// The ROM that is in the console itself.
    pub bios: Option<Vec<u8>>,
    /// What the cartridge kept while it was off.
    pub save: Option<Vec<u8>>,
}

/// A console by the files its ROMs are in.
pub type Open = fn(Vec<u8>, Beside) -> Result<Box<dyn Machine>, String>;

pub struct Console {
    pub name: &'static str,
    pub title: &'static str,
    pub extensions: &'static [&'static str],
    pub open: Open,
    /// The processors of its C.
    pub cpus: fn() -> Vec<&'static Table>,
    /// Works out again what the ROM says of itself (its checksum) after its C was changed.
    pub mend: fn(&mut [u8]),
}

fn no_sum(_: &mut [u8]) {}

/// The consoles there are.
pub static CONSOLES: &[Console] = &[
    Console {
        name: "nes",
        title: "NES",
        extensions: &["nes"],
        open: |rom, beside| Ok(Box::new(nes::Nes::new(rom, beside)?)),
        cpus: || vec![m6502::table(m6502::Kind::Nmos)],
        mend: no_sum,
    },
    Console {
        name: "a2600",
        title: "Atari 2600",
        extensions: &["a26"],
        open: a2600::open,
        cpus: || vec![m6502::table(m6502::Kind::Nmos)],
        mend: no_sum,
    },
    Console {
        name: "pce",
        title: "PC Engine",
        extensions: &["pce"],
        open: |rom, beside| Ok(Box::new(pce::Pce::new(rom, beside)?)),
        cpus: || vec![m6502::table(m6502::Kind::Huc)],
        mend: no_sum,
    },
    Console {
        name: "lynx",
        title: "Atari Lynx",
        extensions: &["lnx"],
        open: |rom, beside| Ok(Box::new(lynx::Lynx::new(rom, beside)?)),
        cpus: || vec![m6502::table(m6502::Kind::Cmos)],
        mend: no_sum,
    },
    Console {
        name: "gb",
        title: "Game Boy",
        extensions: &["gb", "gbc"],
        open: |rom, beside| Ok(Box::new(gb::GameBoy::new(rom, beside)?)),
        cpus: || vec![sm83::table()],
        mend: gb::mend,
    },
    Console {
        name: "sms",
        title: "Master System",
        extensions: &["sms"],
        open: |rom, beside| Ok(Box::new(sms::Master::new(rom, beside, false)?)),
        cpus: || vec![z80::table()],
        mend: sms::mend,
    },
    Console {
        name: "gg",
        title: "Game Gear",
        extensions: &["gg"],
        open: |rom, beside| Ok(Box::new(sms::Master::new(rom, beside, true)?)),
        cpus: || vec![z80::table()],
        mend: sms::mend,
    },
    Console {
        name: "coleco",
        title: "ColecoVision",
        extensions: &["col"],
        open: |rom, beside| Ok(Box::new(coleco::Coleco::new(rom, beside)?)),
        cpus: || vec![z80::table()],
        mend: no_sum,
    },
    Console {
        name: "snes",
        title: "Super Nintendo",
        extensions: &["sfc", "smc"],
        open: |rom, beside| Ok(Box::new(snes::Snes::new(rom, beside)?)),
        cpus: || vec![w65816::table(), spc700::table()],
        mend: snes::mend,
    },
    Console {
        name: "md",
        title: "Mega Drive",
        extensions: &["md", "gen"],
        open: |rom, beside| Ok(Box::new(md::MegaDrive::new(rom, beside)?)),
        cpus: || vec![m68k::table(), z80::table()],
        mend: md::mend,
    },
    Console {
        name: "gba",
        title: "Game Boy Advance",
        extensions: &["gba"],
        open: |rom, beside| Ok(Box::new(gba::Advance::new(rom, beside)?)),
        cpus: || vec![arm::table()],
        mend: gba::mend,
    },
];

/// The console a ROM is for, by its file's name.
pub fn console_of(path: &Path) -> Option<&'static Console> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    CONSOLES.iter().find(|c| c.extensions.contains(&extension.as_str()))
}

pub fn console(name: &str) -> Option<&'static Console> {
    CONSOLES.iter().find(|c| c.name == name)
}

/// Runs a ROM with somebody at its buttons, to see its code: the same presses every time.
/// Gives how loud it was, the mean of all of it.
pub fn explore(machine: &mut dyn Machine, size: usize, frames: u64) -> f64 {
    use ra_asm_platform::pad;
    let (mut loud, mut heard) = (0.0, 0.0);
    machine.trace().start(size);
    let mut random = 0x2545_f491_4f6c_dd1du64;
    let mut state = pad::State::default();
    for frame in 0..frames {
        // The first seconds are the titles': mostly start and the first button, one at a time.
        if frame % 12 == 0 {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            let ways = [pad::UP, pad::DOWN, pad::LEFT, pad::RIGHT, pad::RIGHT, pad::RIGHT];
            let does = [pad::CROSS, pad::CIRCLE, pad::CROSS, pad::START, pad::SQUARE, pad::TRIANGLE, pad::L1, pad::R1];
            state.buttons = if frame % 24 != 0 {
                0
            } else if frame < 1200 {
                if random & 1 == 0 { pad::START } else { pad::CROSS }
            } else {
                let way = ways[(random >> 8) as usize % ways.len()];
                let start = if random >> 40 & 15 == 0 { pad::START } else { 0 };
                way | does[(random >> 16) as usize % does.len()] & !(if start == 0 { pad::START } else { 0 }) | start
            };
        }
        // Ways are held for longer than buttons.
        if frame >= 1200 && frame % 12 == 0 && frame % 24 != 0 {
            state.buttons = [pad::RIGHT, pad::LEFT, pad::DOWN, pad::RIGHT, pad::UP, 0][(random >> 24) as usize % 6];
        }
        machine.hold(0, state);
        if !machine.frame() {
            break;
        }
        for sample in machine.sound().0 {
            loud += f64::from(sample[0]).powi(2);
            heard += 1.0;
        }
    }
    (loud / f64::max(heard, 1.0)).sqrt()
}
