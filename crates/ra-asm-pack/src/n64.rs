//! The Nintendo 64's `.z64` ROM: the 64-byte header, the boot code, the program, whatever is
//! appended to it, and zeros up to the ROM's length.
//!
//! The boot code is never made here. The caller gives its bytes, and what it is decides where the
//! program goes, the same way the loader of `ra-asm-format` reads a ROM:
//!
//! - Boot code of a Nintendo CIC copies the 1 MiB at offset `0x1000` to the header's entry point,
//!   so the program is a flat image there ([`Program::Flat`]). Such boot code also works out two
//!   checksums over that 1 MiB and compares them with the header's; [`pack`] writes them.
//! - Other boot code that loads an ELF file finds it at a 256-byte boundary after itself
//!   ([`Program::Elf`]). It checks no sums and the header's stay as they are.
//!
//! Only the `.z64` byte order is written and read; `ra_asm_format::n64::to_z64` folds the others.

use anyhow::{Context, Result, bail, ensure};
use ra_asm_format::n64::{
    CARTRIDGE_SIZE, Cic, ELF_ALIGN, ELF_SEARCH_END, HEADER_SIZE, MAGIC, PROGRAM_OFFSET, PROGRAM_SIZE, RDRAM, RDRAM_SIZE, find_elf,
};

use crate::{Linked, align_up, elf};

/// The longest boot code a flat program can follow: the header's end to the program's offset.
pub const BOOT_CODE_SIZE: usize = PROGRAM_OFFSET - HEADER_SIZE;

const ENTRY: usize = 0x08;
const CHECKSUMS: usize = 0x10;
const TITLE: std::ops::Range<usize> = 0x20..0x34;
const GAME_CODE: std::ops::Range<usize> = 0x3b..0x3f;
const VERSION: usize = 0x3f;

/// The ROM's header, as its 64 bytes: every byte is kept, and the fields with a meaning have a
/// getter and a setter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header(pub [u8; HEADER_SIZE]);

impl Header {
    /// A header with the first word of a `.z64` ROM, the title and the entry point, and zeros in
    /// every other field.
    pub fn new(title: &str, entry: u32) -> Result<Self> {
        let mut header = Self([0; HEADER_SIZE]);
        header.0[..4].copy_from_slice(&MAGIC);
        header.set_title(title, b' ')?;
        header.set_entry(entry);
        Ok(header)
    }

    fn word(&self, at: usize) -> u32 {
        u32::from_be_bytes([self.0[at], self.0[at + 1], self.0[at + 2], self.0[at + 3]])
    }

    /// The entry point, before the boot code of a CIC moves it.
    pub fn entry(&self) -> u32 {
        self.word(ENTRY)
    }

    pub fn set_entry(&mut self, entry: u32) {
        self.0[ENTRY..ENTRY + 4].copy_from_slice(&entry.to_be_bytes());
    }

    /// The two checksums of the program.
    pub fn checksums(&self) -> (u32, u32) {
        (self.word(CHECKSUMS), self.word(CHECKSUMS + 4))
    }

    pub fn set_checksums(&mut self, (first, second): (u32, u32)) {
        self.0[CHECKSUMS..CHECKSUMS + 4].copy_from_slice(&first.to_be_bytes());
        self.0[CHECKSUMS + 4..CHECKSUMS + 8].copy_from_slice(&second.to_be_bytes());
    }

    /// The title, without the spaces or zeros that fill its 20 bytes.
    pub fn title(&self) -> String {
        let title = &self.0[TITLE];
        let end = title.iter().rposition(|&b| b != 0 && b != b' ').map_or(0, |last| last + 1);
        String::from_utf8_lossy(&title[..end]).into_owned()
    }

    /// Sets the title, its 20 bytes filled up with `fill`: a space on a cartridge, a zero in the
    /// ROMs of some tools.
    pub fn set_title(&mut self, title: &str, fill: u8) -> Result<()> {
        ensure!(title.len() <= TITLE.len(), "the title {title:?} is {} bytes, more than the header's {}", title.len(), TITLE.len());
        self.0[TITLE].fill(fill);
        self.0[TITLE.start..TITLE.start + title.len()].copy_from_slice(title.as_bytes());
        Ok(())
    }

    /// The category, the two-letter game id and the region.
    pub fn game_code(&self) -> [u8; 4] {
        [self.0[0x3b], self.0[0x3c], self.0[0x3d], self.0[0x3e]]
    }

    pub fn set_game_code(&mut self, code: [u8; 4]) {
        self.0[GAME_CODE].copy_from_slice(&code);
    }

    pub fn version(&self) -> u8 {
        self.0[VERSION]
    }

    pub fn set_version(&mut self, version: u8) {
        self.0[VERSION] = version;
    }
}

/// The program of a ROM, in the form its boot code loads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Program {
    /// A flat image at offset `0x1000`, for boot code that copies it to the header's entry point.
    Flat(Vec<u8>),
    /// An ELF file at the first 256-byte boundary after the boot code, from `0x1000` on.
    Elf(Vec<u8>),
}

/// How long the ROM is made: zeros fill it up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Length {
    /// This many bytes.
    Exact(usize),
    /// The next multiple of this many bytes. A flat program's ROM is also made to hold the whole
    /// 1 MiB the boot code copies and sums.
    MultipleOf(usize),
}

/// The parts of a ROM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rom {
    pub header: Header,
    /// The boot code, from offset `0x40`: the caller's, never made here.
    pub boot_code: Vec<u8>,
    pub program: Program,
    /// What follows the program at once: a symbol table, a file system, more of the game.
    pub appended: Vec<u8>,
    pub length: Length,
}

/// The CIC of `boot_code`, filled up to the program's offset as it is in the ROM.
fn cic_of(boot_code: &[u8]) -> Option<Cic> {
    let mut whole = boot_code.to_vec();
    whole.resize(BOOT_CODE_SIZE, 0);
    Cic::of(&whole)
}

/// Refuses memory that is not all in RDRAM.
fn in_rdram(address: u64, size: u64) -> Result<()> {
    ensure!(
        address >= RDRAM && address + size <= RDRAM + RDRAM_SIZE,
        "the program's {size:#x} bytes at {address:#010x} do not fit RDRAM, {RDRAM_SIZE:#x} bytes at {RDRAM:#010x}"
    );
    Ok(())
}

impl Rom {
    /// A ROM of `linked` as a flat image, for boot code that copies it: a Nintendo CIC's, or other
    /// boot code that does the same. The header's entry point is set to where the image goes, moved
    /// the way the CIC's boot code moves it back. The program must be entered at its first byte,
    /// be no more than the 1 MiB the boot code copies, and fit RDRAM with its BSS.
    pub fn flat(mut header: Header, boot_code: Vec<u8>, linked: &Linked) -> Result<Self> {
        ensure!(
            boot_code.len() <= BOOT_CODE_SIZE,
            "the boot code is {:#x} bytes, more than the {BOOT_CODE_SIZE:#x} before a flat program",
            boot_code.len()
        );
        let image = linked.image()?;
        ensure!(
            linked.entry == image.base,
            "the entry point {:#x} is not the program's first byte at {:#x}, which the boot code enters",
            linked.entry,
            image.base
        );
        ensure!(
            image.bytes.len() <= PROGRAM_SIZE,
            "the program is {:#x} bytes, more than the {PROGRAM_SIZE:#x} the boot code copies",
            image.bytes.len()
        );
        in_rdram(image.base, image.end() - image.base)?;
        let base = image.base as u32;
        // What the boot code takes off the header's entry point is put on.
        let moved = cic_of(&boot_code).map_or(0, |cic| 0u32.wrapping_sub(cic.entry(0)));
        header.set_entry(base.wrapping_add(moved));
        Ok(Self { header, boot_code, program: Program::Flat(image.bytes), appended: Vec::new(), length: Length::MultipleOf(PROGRAM_SIZE) })
    }

    /// A ROM of `linked` as an ELF file, for boot code that loads one. The header's entry point is
    /// set to the program's. Every segment must fit RDRAM with its BSS.
    pub fn elf(mut header: Header, boot_code: Vec<u8>, linked: &Linked, kind: &elf::Kind) -> Result<Self> {
        for segment in &linked.segments {
            in_rdram(segment.address, segment.end() - segment.address)?;
        }
        in_rdram(linked.entry, 4).context("the entry point")?;
        header.set_entry(linked.entry as u32);
        let program = Program::Elf(elf::write(linked, kind)?);
        Ok(Self { header, boot_code, program, appended: Vec::new(), length: Length::MultipleOf(0x1000) })
    }
}

/// The `.z64` file of `rom`. Under boot code of a CIC that checks them, the header's two checksums
/// are worked out and written; under any other they stay as `rom.header` has them.
pub fn pack(rom: &Rom) -> Result<Vec<u8>> {
    let mut out = rom.header.0.to_vec();
    out.extend_from_slice(&rom.boot_code);
    let flat = match &rom.program {
        Program::Flat(program) => {
            ensure!(
                out.len() <= PROGRAM_OFFSET,
                "the boot code is {:#x} bytes, more than the {BOOT_CODE_SIZE:#x} before a flat program",
                rom.boot_code.len()
            );
            out.resize(PROGRAM_OFFSET, 0);
            out.extend_from_slice(program);
            true
        }
        Program::Elf(program) => {
            ensure!(program.starts_with(b"\x7fELF"), "the program is no ELF file");
            let offset = align_up(out.len().max(PROGRAM_OFFSET), ELF_ALIGN);
            ensure!(
                offset < ELF_SEARCH_END,
                "the ELF file would be at offset {offset:#x}, past the {ELF_SEARCH_END:#x} the boot code searches"
            );
            out.resize(offset, 0);
            out.extend_from_slice(program);
            false
        }
    };
    out.extend_from_slice(&rom.appended);
    let length = match rom.length {
        Length::Exact(length) => {
            ensure!(out.len() <= length, "the ROM's parts are {:#x} bytes, more than the {length:#x} it is to be", out.len());
            length
        }
        Length::MultipleOf(unit) => {
            let least = if flat { PROGRAM_OFFSET + PROGRAM_SIZE } else { 0 };
            align_up(out.len().max(least), unit)
        }
    };
    ensure!(length as u64 <= CARTRIDGE_SIZE, "the ROM is {length:#x} bytes, more than the {CARTRIDGE_SIZE:#x} a cartridge is mapped in");
    out.resize(length, 0);
    let cic = if flat { Cic::of(&out[HEADER_SIZE..PROGRAM_OFFSET]) } else { None };
    if let Some(sums) = cic.and_then(|cic| checksums(&out, cic)) {
        let mut header = rom.header;
        header.set_checksums(sums);
        out[..HEADER_SIZE].copy_from_slice(&header.0);
    }
    Ok(out)
}

/// Takes the `.z64` file `z64` apart: the inverse of [`pack`]. The boot code of a ROM with an ELF
/// file is everything between the header and the file, its padding with it.
pub fn unpack(z64: &[u8]) -> Result<Rom> {
    ensure!(z64.len() >= PROGRAM_OFFSET, "the ROM's {:#x} bytes end before the program at offset {PROGRAM_OFFSET:#x}", z64.len());
    ensure!(z64[..4] == MAGIC, "the first word at offset 0x0 is {:02x?}, not a .z64 ROM's 80 37 12 40", &z64[..4]);
    let mut header = Header([0; HEADER_SIZE]);
    header.0.copy_from_slice(&z64[..HEADER_SIZE]);
    let trimmed = |bytes: &[u8]| bytes[..bytes.iter().rposition(|&b| b != 0).map_or(0, |last| last + 1)].to_vec();
    let elf = if Cic::of(&z64[HEADER_SIZE..PROGRAM_OFFSET]).is_none() { find_elf(z64) } else { None };
    let (boot_end, program, appended) = match elf {
        Some(offset) => {
            let end = offset + elf::extent(&z64[offset..]).with_context(|| format!("the ELF file at offset {offset:#x} of the ROM"))?;
            (offset, Program::Elf(z64[offset..end].to_vec()), trimmed(&z64[end..]))
        }
        None => (PROGRAM_OFFSET, Program::Flat(trimmed(&z64[PROGRAM_OFFSET..])), Vec::new()),
    };
    Ok(Rom { header, boot_code: z64[HEADER_SIZE..boot_end].to_vec(), program, appended, length: Length::Exact(z64.len()) })
}

/// The number each CIC's boot code starts its sums from; `None` for the 64DD's, whose sums are
/// not worked out here.
fn seed(cic: Cic) -> Option<u32> {
    match cic {
        Cic::Cic6101 | Cic::Cic6102 | Cic::Cic7102 => Some(0xf8ca_4ddc),
        Cic::Cic6103 => Some(0xa388_6759),
        Cic::Cic6105 => Some(0xdf26_f436),
        Cic::Cic6106 => Some(0x1fea_617a),
        Cic::Cic8303 => None,
    }
}

/// The two checksums the boot code of `cic` works out over the 1 MiB of `rom` from offset
/// `0x1000`, which the header must say for the program to start. Bytes the ROM does not have
/// count as zeros. `None` for a CIC whose sums are not known here.
///
/// Six sums run over the big-endian words: a 64-bit sum as a low word and its carries, an
/// exclusive or, a sum of each word turned left by its own low five bits, two that mix the others
/// in, and at the end the six fold into two in the CIC's own way. The 6105's boot code takes a
/// word of itself into every round.
pub fn checksums(rom: &[u8], cic: Cic) -> Option<(u32, u32)> {
    let seed = seed(cic)?;
    let word = |at: usize| rom.get(at..at + 4).map_or(0, |b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let (mut sum, mut carries, mut xor, mut turned, mut mixed, mut last) = (seed, seed, seed, seed, seed, seed);
    for at in (PROGRAM_OFFSET..PROGRAM_OFFSET + PROGRAM_SIZE).step_by(4) {
        let data = word(at);
        let (low, carry) = sum.overflowing_add(data);
        sum = low;
        carries = carries.wrapping_add(u32::from(carry));
        xor ^= data;
        let turn = data.rotate_left(data & 31);
        turned = turned.wrapping_add(turn);
        mixed ^= if mixed > data { turn } else { sum ^ data };
        let with = if cic == Cic::Cic6105 { word(HEADER_SIZE + 0x710 + (at & 0xff)) } else { turned };
        last = last.wrapping_add(with ^ data);
    }
    Some(match cic {
        Cic::Cic6103 => ((sum ^ carries).wrapping_add(xor), (turned ^ mixed).wrapping_add(last)),
        Cic::Cic6106 => (sum.wrapping_mul(carries).wrapping_add(xor), turned.wrapping_mul(mixed).wrapping_add(last)),
        _ => (sum ^ carries ^ xor, turned ^ mixed ^ last),
    })
}

/// Refuses a ROM that is not in the `.z64` order, naming the order it is in.
pub fn ensure_z64(rom: &[u8]) -> Result<()> {
    match ra_asm_format::n64::Order::of(rom) {
        Some(ra_asm_format::n64::Order::Z64) => Ok(()),
        Some(order) => bail!("the ROM is in the .{} byte order; fold it to .z64 first", order.extension()),
        None => bail!("the file is no Nintendo 64 ROM"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Segment, fixture};

    /// A ROM of zeros long enough for the sums.
    fn zeros() -> Vec<u8> {
        vec![0; PROGRAM_OFFSET + PROGRAM_SIZE]
    }

    const ROUNDS: u32 = (PROGRAM_SIZE / 4) as u32;

    #[test]
    fn a_fixture_rom_comes_apart_and_packs_to_the_same_bytes() {
        for name in ["hello", "draw"] {
            let z64 = fixture(&format!("n64/{name}.z64"));
            let rom = unpack(&z64).unwrap();
            assert_eq!(rom.header.title(), format!("rhipper {name}"));
            assert_eq!((rom.header.entry(), rom.header.game_code(), rom.header.checksums()), (0x8000_0400, [b'N', 0, 0, 0], (0, 0)));
            assert_eq!(rom.boot_code.len(), 0x1d00 - HEADER_SIZE, "the ELF file is at offset 0x1d00");
            assert!(matches!(&rom.program, Program::Elf(program) if program.starts_with(b"\x7fELF")));
            assert!(rom.appended.starts_with(b"SYMT"), "the symbol table follows the program");
            assert_eq!(rom.length, Length::Exact(z64.len()));
            assert_eq!(pack(&rom).unwrap(), z64, "{name}");
        }
    }

    #[test]
    fn a_fixture_rom_is_made_again_from_its_linked_program() {
        for name in ["hello", "draw"] {
            let z64 = fixture(&format!("n64/{name}.z64"));
            let taken = unpack(&z64).unwrap();
            let Program::Elf(program) = &taken.program else { panic!("the fixture carries an ELF file") };
            let (linked, kind) = elf::read(program).unwrap();
            assert_eq!((linked.entry, linked.segments.len(), kind.machine, kind.big_endian), (0x8000_0400, 2, elf::MACHINE_MIPS, true));
            assert_eq!(&elf::write(&linked, &kind).unwrap(), program, "the ELF file is written as the fixture's is");

            let mut header = Header::new("", 0).unwrap();
            header.set_title(&format!("rhipper {name}"), 0).unwrap();
            header.set_game_code([b'N', 0, 0, 0]);
            let mut rom = Rom::elf(header, taken.boot_code.clone(), &linked, &kind).unwrap();
            assert_eq!(rom.header, taken.header);
            rom.appended.clone_from(&taken.appended);
            rom.length = Length::MultipleOf(0x4000);
            assert_eq!(pack(&rom).unwrap(), z64, "{name}");
        }
    }

    #[test]
    fn the_sums_of_a_program_of_zeros_are_the_seed_and_its_multiple() {
        // Every round of a zero word adds the seed to the last sum and leaves the others.
        let rom = zeros();
        let last = |seed: u32| seed.wrapping_mul(ROUNDS + 1);
        let seed = 0xf8ca_4ddc_u32;
        assert_eq!(checksums(&rom, Cic::Cic6102), Some((seed, last(seed))));
        assert_eq!(checksums(&rom, Cic::Cic6101), checksums(&rom, Cic::Cic7102));
        let seed = 0xa388_6759_u32;
        assert_eq!(checksums(&rom, Cic::Cic6103), Some((seed, last(seed))));
        let seed = 0x1fea_617a_u32;
        let square = seed.wrapping_mul(seed);
        assert_eq!(checksums(&rom, Cic::Cic6106), Some((square.wrapping_add(seed), square.wrapping_add(last(seed)))));
        assert_eq!(checksums(&rom, Cic::Cic8303), None);
        assert_eq!(checksums(&rom[..PROGRAM_OFFSET + 8], Cic::Cic6102), checksums(&rom, Cic::Cic6102), "missing bytes count as zeros");
    }

    #[test]
    fn the_6105_takes_its_own_boot_code_into_the_sums() {
        // The 64 words of the boot code at 0x750 each go into 0x1000 rounds of a program of zeros.
        let mut rom = zeros();
        let mut total = 0u32;
        for n in 0..64u32 {
            let word = 0x0101_0101_u32.wrapping_mul(n + 3) ^ (n << 13);
            rom[0x750 + 4 * n as usize..0x754 + 4 * n as usize].copy_from_slice(&word.to_be_bytes());
            total = total.wrapping_add(word);
        }
        let seed = 0xdf26_f436_u32;
        assert_eq!(checksums(&rom, Cic::Cic6105), Some((seed, seed.wrapping_add(total.wrapping_mul(ROUNDS / 64)))));
    }

    #[test]
    fn one_word_goes_into_every_sum() {
        // The first round by hand for one word, then the rounds of zeros after it.
        let (seed, data) = (0xf8ca_4ddc_u32, 0x1234_5683_u32);
        let mut rom = zeros();
        rom[PROGRAM_OFFSET..PROGRAM_OFFSET + 4].copy_from_slice(&data.to_be_bytes());
        let sum = seed.wrapping_add(data);
        let carries = seed + 1;
        assert!(sum < seed, "the sum of the two carries");
        let turn = data.rotate_left(3);
        let turned = seed.wrapping_add(turn);
        // The seed is the greater, so the turned word goes into the fifth sum.
        let mixed = seed ^ turn;
        let last = seed.wrapping_add(turned ^ data).wrapping_add(turned.wrapping_mul(ROUNDS - 1));
        assert_eq!(checksums(&rom, Cic::Cic6102), Some((sum ^ carries ^ seed ^ data, turned ^ mixed ^ last)));
        // A word greater than the fifth sum goes in with the first sum instead.
        let data = 0xffff_ff00_u32;
        rom[PROGRAM_OFFSET..PROGRAM_OFFSET + 4].copy_from_slice(&data.to_be_bytes());
        let sum = seed.wrapping_add(data);
        let mixed = seed ^ sum ^ data;
        let turned = seed.wrapping_add(data);
        let last = seed.wrapping_add(turned ^ data).wrapping_add(turned.wrapping_mul(ROUNDS - 1));
        assert_eq!(checksums(&rom, Cic::Cic6102), Some((sum ^ (seed + 1) ^ seed ^ data, turned ^ mixed ^ last)));
    }

    #[test]
    fn a_flat_program_goes_to_offset_0x1000_and_comes_back() {
        let linked = Linked::flat(0x8000_0400, 0x8000_0400, vec![0x3c, 0x08, 0x80, 0x00, 1, 2, 3, 4]);
        let boot_code = vec![0xaa; 0x123];
        let rom = Rom::flat(Header::new("FLAT", 0).unwrap(), boot_code.clone(), &linked).unwrap();
        assert_eq!(rom.header.entry(), 0x8000_0400);
        let z64 = pack(&rom).unwrap();
        assert_eq!(z64.len(), 0x20_0000, "the 1 MiB the boot code copies is all there");
        assert_eq!(&z64[PROGRAM_OFFSET..PROGRAM_OFFSET + 8], &linked.segments[0].bytes[..]);
        assert_eq!(ra_asm_format::n64::Rom::parse(&z64, ra_asm_format::n64::Order::Z64).unwrap().title, "FLAT");
        let back = unpack(&z64).unwrap();
        assert_eq!(back.program, rom.program);
        assert_eq!(&back.boot_code[..0x123], &boot_code[..]);
        assert_eq!(pack(&back).unwrap(), z64);
    }

    #[test]
    fn a_program_that_does_not_fit_is_refused_with_the_sizes() {
        let header = Header::new("BIG", 0).unwrap();
        let kind = elf::Kind { big_endian: true, machine: elf::MACHINE_MIPS, flags: 0, page: 0x1000 };
        let linked = Linked { entry: 0x8000_0400, segments: vec![Segment::data(0x8000_0400, vec![0; 16], 0x80_0000)] };
        let err = Rom::elf(header, Vec::new(), &linked, &kind).unwrap_err().to_string();
        assert!(err.contains("0x800010") && err.contains("0x800000"), "{err}");
        let err = Rom::flat(header, Vec::new(), &linked).unwrap_err().to_string();
        assert!(err.contains("0x800010") && err.contains("0x800000"), "{err}");
        let linked = Linked::flat(0x8000_0400, 0x8000_0400, vec![0; PROGRAM_SIZE + 4]);
        let err = Rom::flat(header, Vec::new(), &linked).unwrap_err().to_string();
        assert!(err.contains("0x100004") && err.contains("0x100000"), "{err}");
        let err = Rom::flat(header, vec![0; BOOT_CODE_SIZE + 1], &linked).unwrap_err().to_string();
        assert!(err.contains("0xfc1"), "{err}");
        let linked = Linked::flat(0x8000_0404, 0x8000_0400, vec![0; 8]);
        assert!(Rom::flat(header, Vec::new(), &linked).unwrap_err().to_string().contains("first byte"));
    }

    #[test]
    fn a_rom_longer_than_asked_or_in_another_order_is_refused() {
        let mut rom = unpack(&fixture("n64/hello.z64")).unwrap();
        rom.length = Length::Exact(0x2000);
        let err = pack(&rom).unwrap_err().to_string();
        assert!(err.contains("0x2000") && err.contains("0x26d60"), "{err}");
        assert!(ensure_z64(&[0x37, 0x80, 0x40, 0x12]).unwrap_err().to_string().contains(".v64"));
        assert!(unpack(&[0x37, 0x80, 0x40, 0x12]).is_err());
        let mut title = Header::new("", 0).unwrap();
        assert!(title.set_title("a title of more than twenty bytes", b' ').unwrap_err().to_string().contains("20"));
    }
}
