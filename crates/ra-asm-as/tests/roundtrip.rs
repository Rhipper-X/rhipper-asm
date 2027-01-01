//! The round trip over real code: every instruction word of the console fixtures is decoded, its
//! text assembled, and the word that comes out is the word that went in.
//!
//! A MIPS word whose text leaves bits out (the function of an FPU operation, the operation of
//! `cache`, a code) cannot come back from that text; it comes back from the text of the
//! assembler's own rows instead, and the test counts both ways.

use std::collections::BTreeMap;
use std::path::Path;

use ra_asm_arch::Arch;
use ra_asm_as::{Cpu, assemble, own_text};
use ra_asm_mips::Mips;
use ra_asm_sh::Sh4;

fn fixture(name: &str) -> Vec<u8> {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata").join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// The executable sections of an ELF32 file of either byte order, each with its address.
fn code(elf: &[u8]) -> Vec<(u64, &[u8])> {
    assert_eq!(&elf[..5], b"\x7fELF\x01", "not an ELF32 file");
    let big = elf[5] == 2;
    let half = |at: usize| {
        let bytes = [elf[at], elf[at + 1]];
        usize::from(if big { u16::from_be_bytes(bytes) } else { u16::from_le_bytes(bytes) })
    };
    let word = |at: usize| {
        let bytes = [elf[at], elf[at + 1], elf[at + 2], elf[at + 3]];
        (if big { u32::from_be_bytes(bytes) } else { u32::from_le_bytes(bytes) }) as usize
    };
    let (headers, size, count) = (word(0x20), half(0x2e), half(0x30));
    let mut out = Vec::new();
    for header in (0..count).map(|n| headers + n * size) {
        let (kind, flags, address, offset, len) =
            (word(header + 4), word(header + 8), word(header + 12), word(header + 16), word(header + 20));
        // A section of the file's bytes that the program runs.
        if kind == 1 && flags & 4 != 0 && len != 0 {
            out.push((address as u64, &elf[offset..offset + len]));
        }
    }
    assert!(!out.is_empty(), "the file has no executable section");
    out
}

/// The bytes a ROM's program has at the executable sections of `linked`, the same program as its
/// linker left it: the ROM's copy has its segments and no sections, and a segment holds the data
/// too.
fn rom_code<'a>(rom: &'a [u8], linked: &[u8]) -> Vec<(u64, &'a [u8])> {
    assert_eq!(&rom[..6], b"\x7fELF\x01\x02", "not a big-endian ELF32 file");
    let half = |at: usize| usize::from(u16::from_be_bytes([rom[at], rom[at + 1]]));
    let word = |at: usize| u32::from_be_bytes([rom[at], rom[at + 1], rom[at + 2], rom[at + 3]]) as usize;
    let (headers, size, count) = (word(0x1c), half(0x2a), half(0x2c));
    let segments: Vec<(usize, usize, usize)> =
        (0..count).map(|n| headers + n * size).filter(|&at| word(at) == 1).map(|at| (word(at + 8), word(at + 4), word(at + 16))).collect();
    code(linked)
        .into_iter()
        .map(|(start, bytes)| {
            let (address, offset, _) = *segments
                .iter()
                .find(|&&(address, _, len)| (address..address + len).contains(&(start as usize)))
                .expect("the section is in a segment of the ROM");
            let at = offset + (start as usize - address);
            let held = &rom[at..at + bytes.len()];
            assert_eq!(held, bytes, "the ROM holds the linked program");
            (start, held)
        })
        .collect()
}

/// What became of a fixture's words.
#[derive(Default)]
struct Tally {
    words: usize,
    /// Words no row of the decoder accepts: data among the code.
    undecoded: usize,
    /// Words the decoder's text assembles back to.
    same: usize,
    /// Words only the text of the assembler's own rows brings back, by the decoder's mnemonic.
    own: BTreeMap<String, usize>,
    failures: Vec<String>,
}

impl Tally {
    fn report(&self, name: &str) {
        let own: usize = self.own.values().sum();
        eprintln!(
            "{name}: {} words, {} not instructions, {} round-trip from the decoder's text, {own} from the assembler's own rows {:?}, {} fail",
            self.words,
            self.undecoded,
            self.same,
            self.own,
            self.failures.len()
        );
        assert!(self.failures.is_empty(), "{name}: {} words do not round-trip, the first:\n{}", self.failures.len(), {
            let first: Vec<&str> = self.failures.iter().take(40).map(String::as_str).collect();
            first.join("\n")
        });
        assert!(self.same > 0, "{name}: no word was tried");
    }
}

const VR4300: Mips = Mips { big_endian: true, r5900: false, allegrex: false, vr4300: true, r3000: false };

fn mips(name: &str, code: &[(u64, &[u8])]) {
    let mut tally = Tally::default();
    for &(start, bytes) in code {
        for (n, word) in bytes.as_chunks::<4>().0.iter().enumerate() {
            let address = start + 4 * n as u64;
            tally.words += 1;
            let Some(instr) = VR4300.decode(word, address) else {
                tally.undecoded += 1;
                continue;
            };
            let word = u32::from_be_bytes(*word);
            let back = assemble(Cpu::Mips(VR4300), &instr.text, address);
            if back == Ok(word) {
                tally.same += 1;
                continue;
            }
            let own = own_text(VR4300, word).map(|text| (assemble(Cpu::Mips(VR4300), &text, address), text));
            match own {
                Some((Ok(again), _)) if again == word => *tally.own.entry(instr.mnemonic.clone()).or_default() += 1,
                _ => tally.failures.push(format!("{address:#x}: {word:#010x} `{}` gave {back:x?}; own rows: {own:x?}", instr.text)),
            }
        }
    }
    tally.report(name);
}

/// The words of `bytes` at `start`, in each of the FPU's four modes: the mode changes what a word
/// is, and the text of each reading must bring the word back.
fn sh(name: &str, start: u64, bytes: &[u8], big_endian: bool) {
    let mut tally = Tally::default();
    for (double, pairs) in [(false, false), (true, false), (false, true), (true, true)] {
        let sh4 = Sh4 { big_endian, double, pairs };
        for (n, word) in bytes.as_chunks::<2>().0.iter().enumerate() {
            let address = start + 2 * n as u64;
            tally.words += 1;
            let Some(instr) = sh4.decode(word, address) else {
                tally.undecoded += 1;
                continue;
            };
            let word = u32::from(if big_endian { u16::from_be_bytes(*word) } else { u16::from_le_bytes(*word) });
            let back = assemble(Cpu::Sh4(sh4), &instr.text, address);
            if back == Ok(word) {
                tally.same += 1;
            } else {
                tally.failures.push(format!("{address:#x}: {word:#06x} `{}` gave {back:x?} (double {double}, pairs {pairs})", instr.text));
            }
        }
    }
    tally.report(name);
}

fn sh_elf(name: &str) {
    let elf = fixture(name);
    let big_endian = elf[5] == 2;
    for (start, bytes) in code(&elf) {
        sh(name, start, bytes, big_endian);
    }
}

#[test]
fn n64_hello() {
    // The ROM holds the program as an ELF file past its boot code.
    mips("n64/hello.z64", &rom_code(&fixture("n64/hello.z64")[0x1d00..], &fixture("n64/hello.elf")));
}

#[test]
fn n64_draw() {
    mips("n64/draw.z64", &rom_code(&fixture("n64/draw.z64")[0x1d00..], &fixture("n64/draw.elf")));
}

#[test]
fn dreamcast_program() {
    // A raw image, loaded where the console's boot loads it; its data is tried as code too.
    sh("dc/1ST_READ.BIN", 0x8c01_0000, &fixture("dc/1ST_READ.BIN"), false);
}

#[test]
fn dreamcast_elf() {
    sh_elf("dc/hello.elf");
}

#[test]
fn sh4_programs() {
    for name in ["sh4/sh4.elf", "sh4/sh4eb.elf", "sh4/sh4fp.elf", "sh4/sh4fpd.elf", "sh4/sh4mac.elf"] {
        sh_elf(name);
    }
}

/// Every 16-bit word there is, in each mode, at an address of each alignment: the SH's whole
/// encoding, not only what a compiler happens to emit.
#[test]
fn every_sh_word() {
    let words: Vec<u8> = (0..=u16::MAX).flat_map(u16::to_le_bytes).collect();
    sh("every word", 0x8c01_0000, &words, false);
    sh("every word, big-endian", 0x0600_0000, &words, true);
}
