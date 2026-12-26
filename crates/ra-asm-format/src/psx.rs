//! The PSX's executable, the `PS-X EXE` the BIOS loads, and the console's memory map. The file
//! is a 2 KiB header and the text: the header gives the initial `pc` and `gp`, the address the text
//! is copied to and its size, an area the BIOS clears (the BSS), the base and offset of the initial
//! `sp` and `fp`, and the region marker the BIOS checks. The memory map folds the CPU's segments
//! onto one address per place: an address of `kuseg`, `kseg0` or `kseg1` that reaches main RAM is
//! the `kseg0` address, the one the SDK links at; the scratchpad, the hardware registers and the
//! BIOS are their physical addresses.

use anyhow::{Result, bail, ensure};

use crate::Reader;

/// The identifier at the start of the file.
pub const MAGIC: &[u8; 8] = b"PS-X EXE";
/// The size of the header: the text starts at this file offset.
pub const HEADER_SIZE: usize = 0x800;

/// Main RAM, 2 MiB, at its `kseg0` address.
pub const RAM: u64 = 0x8000_0000;
pub const RAM_SIZE: u64 = 0x20_0000;
/// The data cache the R3000 keeps as 1 KiB of fast RAM.
pub const SCRATCHPAD: u64 = 0x1f80_0000;
pub const SCRATCHPAD_SIZE: u64 = 0x400;
/// The I/O ports: the interrupt controller, DMA, the timers, the CD-ROM, the GPU, the MDEC, the SPU
/// and the expansion region 2 that ends them.
pub const HARDWARE: u64 = 0x1f80_1000;
pub const HARDWARE_SIZE: u64 = 0x2000;
/// The cache control register of `kseg2`, which is no mirror of the others.
pub const CACHE_CONTROL: u64 = 0xfffe_0130;
/// The BIOS ROM, 512 KiB.
pub const BIOS: u64 = 0x1fc0_0000;
pub const BIOS_SIZE: u64 = 0x8_0000;

/// A place of the memory map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Ram,
    Scratchpad,
    /// The device registers: an access is the platform runtime's to answer, never the image's.
    Hardware,
    Bios,
    /// The SH-4's store queues: two 32-byte buffers a write fills and a `pref` sends on to the
    /// memory its control registers name, so an access is the platform runtime's, as a device's is.
    StoreQueue,
}

impl Region {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ram => "ram",
            Self::Scratchpad => "scratchpad",
            Self::Hardware => "hardware",
            Self::Bios => "bios",
            Self::StoreQueue => "store queue",
        }
    }
}

/// The place `va` reaches and its folded address, or `None` for an address no place answers: the
/// part of `kuseg` above the first 512 MiB, the scratchpad seen through `kseg1` (it is not on the
/// bus), and `kseg2` but its cache control register. The 2 MiB of RAM are not folded within the
/// 8 MiB window the memory controller can mirror them over: that depends on its configuration.
pub fn fold(va: u64) -> Option<(Region, u64)> {
    let va = u32::try_from(va).ok()?;
    if u64::from(va) == CACHE_CONTROL {
        return Some((Region::Hardware, CACHE_CONTROL));
    }
    let segment = va >> 29;
    let physical = u64::from(match segment {
        0 | 4 | 5 => va & 0x1fff_ffff,
        _ => return None,
    });
    let within = |base: u64, size: u64| physical >= base && physical - base < size;
    if within(0, RAM_SIZE) {
        Some((Region::Ram, RAM | physical))
    } else if within(SCRATCHPAD, SCRATCHPAD_SIZE) && segment != 5 {
        Some((Region::Scratchpad, physical))
    } else if within(HARDWARE, HARDWARE_SIZE) {
        Some((Region::Hardware, physical))
    } else if within(BIOS, BIOS_SIZE) {
        Some((Region::Bios, physical))
    } else {
        None
    }
}

/// Where the BIOS ROM runs from: `kseg1`, where the processor's reset vector is its first word.
pub const BIOS_RESET: u64 = 0xbfc0_0000;

/// What a BIOS ROM says of itself: the kernel's header at `0x100` (its date and type words and
/// its maker), the kernel's own name for the consoles it was built for, and the version string of
/// the shell, which the first ROMs do not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bios {
    /// The kernel's date as the header holds it, in BCD: `0x19951204`; zero, with no type and no
    /// maker, for a ROM that has code where the header is.
    pub kernel_date: u32,
    pub kernel_type: u32,
    /// `Sony Computer Entertainment Inc.`, or another maker's name.
    pub maker: String,
    /// `CEX-3000/1001/1002 by K.S.`, when the ROM has such a string.
    pub kernel: Option<String>,
    /// `System ROM Version 2.2 12/04/95 A`, when the ROM has one.
    pub version: Option<String>,
}

impl Bios {
    /// The ROM sizes: the console's 512 KiB, the 256 KiB of a replacement ROM, and the 1 MiB of
    /// a console with a second ROM after the first.
    const SIZES: [usize; 3] = [0x4_0000, 0x8_0000, 0x10_0000];

    /// Reads what the ROM `bytes` says of itself; `None` for bytes that are no BIOS ROM: another
    /// size, or neither the kernel's header (its date and its maker's name) nor reset code that
    /// sets up the console's memory control. A ROM without the header has no date and no maker.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if !Self::SIZES.contains(&bytes.len()) {
            return None;
        }
        let word = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        // The reset vector's first instruction: a `lui`, a jump or a move to coprocessor 0, as
        // the ROMs start; a file of another kind that happens to be a ROM's size starts otherwise.
        if !matches!(word(0) >> 26, 0x02 | 0x0f | 0x10) {
            return None;
        }
        let text = |from: usize, most: usize| -> String {
            bytes[from..].iter().take(most).take_while(|b| (0x20..0x7f).contains(*b)).map(|b| char::from(*b)).collect()
        };
        let dated = word(0x100);
        let bcd = |shift: u32, digits: u32| {
            (0..digits).try_fold(0, |n, i| {
                let digit = (dated >> (shift + 4 * (digits - 1 - i))) & 0xf;
                (digit < 10).then_some(n * 10 + digit)
            })
        };
        let date = (|| {
            let (year, month, day) = (bcd(16, 4)?, bcd(8, 2)?, bcd(0, 2)?);
            ((1993..2100).contains(&year) && (1..=12).contains(&month) && (1..=31).contains(&day)).then_some(dated)
        })();
        let maker = text(0x108, 0x60);
        let header = date.filter(|_| maker.len() >= 4);
        // A ROM of another maker has code where the console's own has the header. What tells it
        // from a file of its size is what every ROM does first: its reset code sets the memory
        // control's registers, whose address it builds in its first words.
        let sets_memory_control = (0..16).any(|n| word(4 * n) & 0xffe0_ffff == 0x3c00_1f80);
        if header.is_none() && !sets_memory_control {
            return None;
        }
        let (kernel_date, kernel_type, maker) = match header {
            Some(date) => (date, word(0x104), maker),
            None => (0, 0, String::new()),
        };
        let find = |needle: &[u8]| bytes.windows(needle.len()).position(|w| w == needle);
        // The shell's string carries its date and region; a bare one of the font's ROM does not,
        // so the longest in the console's own 512 KiB is the one.
        const VERSION: &[u8] = b"System ROM Version ";
        let own = &bytes[..bytes.len().min(0x8_0000)];
        let version = (0..own.len() - VERSION.len())
            .filter(|&at| own[at..].starts_with(VERSION))
            .map(|at| text(at, 48).trim_end().to_owned())
            .max_by_key(String::len);
        // The kernel's name ends in its author's initials: `... by K.S.`.
        let kernel = find(b" by ").and_then(|by| {
            let start = bytes[..by].iter().rposition(|b| !(0x20..0x7f).contains(b)).map_or(0, |at| at + 1);
            let name = text(start, 48);
            name.ends_with('.').then(|| name.split_whitespace().collect::<Vec<_>>().join(" "))
        });
        Some(Self { kernel_date, kernel_type, maker, kernel, version })
    }

    /// The programs the ROM `bytes` keeps for RAM: each run of its bytes the start code copies
    /// into RAM before it runs it there (the kernel, the shell), as the offset in the ROM, the
    /// RAM address at `kseg0` and the length. They are read from the constants of the copies
    /// themselves: the ROM's address of the bytes, the RAM's and the length, built in the three
    /// argument registers within a few instructions of each other, in either order of the first
    /// two (a copy loop's own registers, or the arguments of a call of the copy); or from a small
    /// loop that starts from constants in any registers, by what it copies when it is run.
    pub fn copies(bytes: &[u8]) -> Vec<(usize, u32, u32)> {
        /// How far apart the three constants are built, in instructions.
        const NEAR: usize = 16;
        let rom = &bytes[..bytes.len().min(BIOS_SIZE as usize)];
        let in_rom = |value: u32| (0xbfc0_0000..0xbfc0_0000 + rom.len() as u32).contains(&value);
        let in_ram = |value: u32| matches!(value >> 28, 0x8 | 0xa) && (0x400..RAM_SIZE as u32).contains(&(value & 0x0fff_ffff));
        // The constant each register holds, with the instruction that completed it.
        let mut known: [Option<(u32, usize)>; 32] = [None; 32];
        let mut copies: Vec<(usize, u32, u32)> = Vec::new();
        // The addresses the code jumps to through a register it built them in: a run of bytes
        // copied into RAM is a program when the code enters it.
        let mut entered: Vec<u32> = Vec::new();
        // The registers before each of the last instructions, for a loop that goes back to one.
        let mut before = [[None; 32]; LOOP];
        for (at, word) in rom.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).enumerate() {
            let (op, rs, rt, rd) = (word >> 26, (word >> 21) as usize & 31, (word >> 16) as usize & 31, (word >> 11) as usize & 31);
            let low = word & 0xffff;
            before[at % LOOP] = known.map(|k| k.map(|(value, _)| value));
            let back = usize::from((low as u16).wrapping_neg()).wrapping_sub(1);
            if matches!(op, 4 | 5) && back < LOOP - 1 && back <= at {
                let copy = copied(rom, at - back, at, before[(at - back) % LOOP]).filter(|&(from, to, _)| in_rom(from) && in_ram(to));
                let copy = copy.map(|(from, to, len)| ((from - 0xbfc0_0000) as usize, 0x8000_0000 | (to & 0x1fff_ffff), len));
                if let Some(copy) = copy.filter(|copy| copy.2 >= 0x100 && !copies.contains(copy)) {
                    copies.push(copy);
                }
            }
            let source = if rs == 0 { Some(0) } else { known[rs].map(|(value, _)| value) };
            match op {
                0x0f => known[rt] = Some((low << 16, at)),
                0x09 => known[rt] = source.map(|value| (value.wrapping_add(i32::from(low as u16 as i16).cast_unsigned()), at)),
                0x0d => known[rt] = source.map(|value| (value | low, at)),
                // A register another instruction writes holds no constant; a jump out of the
                // code ends what the registers were built for.
                0 if matches!(word & 0x3f, 8 | 9) => {
                    entered.extend(known[rs].map(|(value, _)| 0x8000_0000 | (value & 0x1fff_ffff)));
                    if word & 0x3f == 8 {
                        known = [None; 32];
                    }
                }
                0 => known[rd] = None,
                0x02 | 0x04..=0x07 | 0x28..=0x2e => {}
                0x03 => known[31] = None,
                _ => known[rt] = None,
            }
            known[0] = None;
            let (Some(a0), Some(a1), Some(a2)) = (known[4], known[5], known[6]) else { continue };
            let latest = a0.1.max(a1.1).max(a2.1);
            if latest != at || latest - a0.1.min(a1.1).min(a2.1) > NEAR {
                continue;
            }
            let (source, target) = match (a0.0, a1.0) {
                (from, to) if in_rom(from) && in_ram(to) => (from, to),
                (to, from) if in_rom(from) && in_ram(to) => (from, to),
                _ => continue,
            };
            let (offset, len) = ((source - 0xbfc0_0000) as usize, a2.0);
            if len < 0x100 || len & 3 != 0 || offset + len as usize > rom.len() {
                continue;
            }
            let copy = (offset, 0x8000_0000 | (target & 0x1fff_ffff), len);
            if !copies.contains(&copy) {
                copies.push(copy);
            }
        }
        copies.retain(|&(_, address, len)| entered.iter().any(|target| target.wrapping_sub(address) < len));
        copies
    }

    /// The kernel's date as `1995-12-04`.
    pub fn date(&self) -> String {
        format!("{:04x}-{:02x}-{:02x}", self.kernel_date >> 16, (self.kernel_date >> 8) & 0xff, self.kernel_date & 0xff)
    }
}

/// The longest loop looked at as a copy, in instructions.
const LOOP: usize = 16;

/// What the loop of the ROM from the instruction `first` to the branch back at `last` copies when
/// it starts with the constants `r`: where from, where to and how many bytes, when it moves words
/// one after the other and does nothing else.
fn copied(rom: &[u8], first: usize, last: usize, mut r: [Option<u32>; 32]) -> Option<(u32, u32, u32)> {
    let word = |at: usize| rom.get(4 * at..4 * at + 4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    // The address in the ROM each register's word was loaded from.
    let mut loaded: [Option<u32>; 32] = [None; 32];
    let mut copy: Option<(u32, u32, u32)> = None;
    r[0] = Some(0);
    loop {
        let mut again = false;
        // The slot of the branch runs with it.
        for at in first..=last + 1 {
            let word = word(at)?;
            let (op, rs, rt, rd) = (word >> 26, (word >> 21) as usize & 31, (word >> 16) as usize & 31, (word >> 11) as usize & 31);
            let near = i32::from(word as u16 as i16).cast_unsigned();
            let (to, value) = match (op, word & 0x3f) {
                (4 | 5, _) if at == last => {
                    again = (r[rs]? == r[rt]?) == (op == 4);
                    continue;
                }
                (0x23, _) => {
                    loaded[rt] = Some(r[rs]?.wrapping_add(near));
                    r[rt] = None;
                    continue;
                }
                (0x2b, _) => {
                    let (from, to) = (loaded[rt]?, r[rs]?.wrapping_add(near));
                    let (start, target, len) = copy.unwrap_or((from, to, 0));
                    if from != start.wrapping_add(len) || to != target.wrapping_add(len) || u64::from(len) >= BIOS_SIZE {
                        return None;
                    }
                    copy = Some((start, target, len + 4));
                    continue;
                }
                (0x0f, _) => (rt, word << 16),
                (0x08 | 0x09, _) => (rt, r[rs]?.wrapping_add(near)),
                (0x0d, _) => (rt, r[rs]? | (word & 0xffff)),
                (0x0b, _) => (rt, u32::from(r[rs]? < near)),
                (0, 0) if word == 0 => continue,
                (0, 0x20 | 0x21) => (rd, r[rs]?.wrapping_add(r[rt]?)),
                (0, 0x22 | 0x23) => (rd, r[rs]?.wrapping_sub(r[rt]?)),
                (0, 0x25) => (rd, r[rs]? | r[rt]?),
                (0, 0x2b) => (rd, u32::from(r[rs]? < r[rt]?)),
                _ => return None,
            };
            if to != 0 {
                (r[to], loaded[to]) = (Some(value), None);
            }
        }
        // A round that copies nothing never ends by what it copied.
        copy?;
        if !again {
            return copy;
        }
    }
}

#[cfg(test)]
mod bios_tests {
    use super::Bios;

    /// A ROM of the console's size that says what a console's does, in the places it says them.
    fn rom() -> Vec<u8> {
        let mut rom = vec![0u8; 0x8_0000];
        rom[..4].copy_from_slice(&0x3c08_0013u32.to_le_bytes());
        rom[0x100..0x104].copy_from_slice(&0x1995_1204u32.to_le_bytes());
        rom[0x104..0x108].copy_from_slice(&3u32.to_le_bytes());
        rom[0x108..0x128].copy_from_slice(b"Sony Computer Entertainment Inc.");
        rom[0x12c..0x146].copy_from_slice(b"CEX-3000/1001/1002 by K.S.");
        rom[0x6_0000..0x6_0016].copy_from_slice(b"System ROM Version 1.0");
        rom[0x7_ff32..0x7_ff53].copy_from_slice(b"System ROM Version 2.2 12/04/95 A");
        rom
    }

    #[test]
    fn a_rom_says_its_kernel_and_its_shell() {
        let bios = Bios::parse(&rom()).expect("a BIOS ROM");
        assert_eq!((bios.date().as_str(), bios.kernel_type, bios.maker.as_str()), ("1995-12-04", 3, "Sony Computer Entertainment Inc."));
        assert_eq!(bios.kernel.as_deref(), Some("CEX-3000/1001/1002 by K.S."));
        assert_eq!(bios.version.as_deref(), Some("System ROM Version 2.2 12/04/95 A"), "the string with the date, not the bare one");
    }

    #[test]
    fn the_programs_for_ram_are_where_their_copies_say() {
        let mut rom = rom();
        let mut put = |at: usize, words: &[u32]| {
            for (i, word) in words.iter().enumerate() {
                rom[at + 4 * i..at + 4 * i + 4].copy_from_slice(&word.to_le_bytes());
            }
        };
        // A copy loop: lui a0, 0xbfc1; lui a1, 0xa000; addiu a0, a0, 0; ori a2, zero, 0x8bf0;
        // addiu a1, a1, 0x500.
        // Then the jump to it: lui a0, 0xa000; addiu a0, a0, 0x500; jr a0.
        put(0x420, &[0x3c04_bfc1, 0x3c05_a000, 0x2484_0000, 0x3406_8bf0, 0x24a5_0500, 0x3c04_a000, 0x2484_0500, 0x0080_0008]);
        // A call of the copy: lui a1, 0xbfc1; ori a1, a1, 0x8000; lui a2, 6; ori a2, a2, 0x7ff0;
        // jal; lui a0, 0x8003. Then the call of what it copied: lui t0, 0x8003; jalr t0.
        put(0x7000, &[0x3c05_bfc1, 0x34a5_8000, 0x3c06_0006, 0x34c6_7ff0, 0x0ff0_0000, 0x3c04_8003, 0x3c08_8003, 0x0100_f809]);
        // A copy of bytes nothing enters is data.
        put(0x7100, &[0x3c05_bfc2, 0x3c06_0000, 0x34c6_0800, 0x0ff0_0000, 0x3c04_8001]);
        assert_eq!(Bios::copies(&rom), [(0x1_0000, 0x8000_0500, 0x8bf0), (0x1_8000, 0x8003_0000, 0x6_7ff0)]);
        assert_eq!(Bios::copies(&self::rom()), [], "a ROM without a copy");
    }

    #[test]
    fn a_compilers_copy_loop_is_read_by_what_it_does() {
        let mut rom = rom();
        // The end of the bytes in a0 and the way from them to the RAM in v1: lui v0, 0xbfc1;
        // lui v1, 0xe03f; addiu v1, v1, 0x500; ori a0, v0, 0x8bf0; lw a2, 0(v0); addu a1, v0, v1;
        // addiu v0, v0, 4; sw a2, 0(a1); bne v0, a0; lui t9, 0xa000; addiu t9, t9, 0x500; jr t9.
        let words = [
            0x3c02_bfc1u32,
            0x3c03_e03f,
            0x2463_0500,
            0x3444_8bf0,
            0x8c46_0000,
            0x0043_2821,
            0x2442_0004,
            0xaca6_0000,
            0x1444_fffb,
            0x3c19_a000,
            0x2739_0500,
            0x0320_0008,
        ];
        for (i, word) in words.iter().enumerate() {
            rom[0x5c1c + 4 * i..0x5c20 + 4 * i].copy_from_slice(&word.to_le_bytes());
        }
        assert_eq!(Bios::copies(&rom), [(0x1_0000, 0x8000_0500, 0x8bf0)]);
        // One that adds to the words as it goes is no copy: addiu a2, a2, 1 in the place of the move on.
        rom[0x5c34..0x5c38].copy_from_slice(&0x24c6_0001u32.to_le_bytes());
        assert_eq!(Bios::copies(&rom), []);
    }

    #[test]
    fn bytes_of_another_size_date_or_start_are_no_rom() {
        let rom = rom();
        assert!(Bios::parse(&rom[..0x7_0000]).is_none(), "another size");
        let mut undated = rom.clone();
        undated[0x100..0x104].copy_from_slice(&0x1995_1304u32.to_le_bytes());
        assert!(Bios::parse(&undated).is_none(), "a thirteenth month");
        let mut other = rom;
        other[..4].copy_from_slice(b"MZ\x90\0");
        assert!(Bios::parse(&other).is_none(), "a file that starts as another kind does");
    }

    #[test]
    fn a_rom_without_the_header_is_one_by_its_reset_code() {
        let mut rom = vec![0u8; 0x8_0000];
        // lui t0, 0x13; ori t0, t0, 0x243f; lui at, 0x1f80; sw t0, 0x1010(at).
        for (i, word) in [0x3c08_0013u32, 0x3508_243f, 0x3c01_1f80, 0xac28_1010].into_iter().enumerate() {
            rom[4 * i..4 * i + 4].copy_from_slice(&word.to_le_bytes());
        }
        let bios = Bios::parse(&rom).expect("a ROM of another maker");
        assert_eq!((bios.kernel_date, bios.maker.as_str(), bios.version), (0, "", None));
    }
}

/// Whether `bytes` start a PS-X EXE.
pub fn is_psx(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// A PS-X EXE's header and where its text lies in the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PsxExe {
    /// The initial `pc`, the entry point.
    pub pc: u32,
    /// The initial `gp`; zero when the start routine sets it, as the SDK's does.
    pub gp: u32,
    /// The address the BIOS copies the text to, and its size, a multiple of 2 KiB.
    pub text: (u32, u32),
    /// The data range the header records beside the text; the BIOS loads nothing there.
    pub data: (u32, u32),
    /// The range the BIOS clears before the start, `(0, 0)` for none.
    pub bss: (u32, u32),
    /// The base of the initial `sp` and `fp` and the offset added to it; a base of zero leaves the
    /// BIOS's own stack.
    pub stack: (u32, u32),
    /// The region marker, `Sony Computer Entertainment Inc. for North America area` and its kin;
    /// empty in a homebrew build.
    pub marker: String,
}

impl PsxExe {
    /// Reads the header of `bytes`; the text must lie whole in the file and in main RAM, the entry
    /// point in the text, and the BSS in main RAM apart from the text.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let r = Reader::new(bytes);
        let magic = r.slice(0, MAGIC.len(), "the PS-X EXE identifier")?;
        ensure!(magic == MAGIC, "the identifier at offset 0x0 is {:?}, not \"PS-X EXE\"", String::from_utf8_lossy(magic));
        let pair =
            |offset: usize, first: &str, second: &str| -> Result<(u32, u32)> { Ok((r.u32(offset, first)?, r.u32(offset + 4, second)?)) };
        let pc = r.u32(0x10, "the initial pc")?;
        let gp = r.u32(0x14, "the initial gp")?;
        let text = pair(0x18, "the text address", "the text size")?;
        let data = pair(0x20, "the data address", "the data size")?;
        let bss = pair(0x28, "the BSS address", "the BSS size")?;
        let stack = pair(0x30, "the stack base", "the stack offset")?;
        let marker = r.fixed_str(0x4c, HEADER_SIZE - 0x4c, "the region marker")?;
        r.slice(HEADER_SIZE, text.1 as usize, "the text")?;

        let in_ram = |what: &str, (address, size): (u32, u32)| -> Result<u64> {
            let start = fold(address.into()).filter(|(region, _)| *region == Region::Ram).map(|(_, va)| va);
            let start = start.filter(|start| start + u64::from(size) <= RAM + RAM_SIZE);
            let Some(start) = start else { bail!("{what} at {address:#010x} ({size:#x} bytes) does not lie in main RAM") };
            Ok(start)
        };
        let text_start = in_ram("the text", text)?;
        let text_end = text_start + u64::from(text.1);
        let entry = in_ram("the entry point", (pc, 4))?;
        ensure!(entry >= text_start && entry + 4 <= text_end, "the initial pc {pc:#010x} at offset 0x10 does not lie in the text");
        if bss.1 != 0 {
            let bss_start = in_ram("the BSS", bss)?;
            let apart = bss_start >= text_end || bss_start + u64::from(bss.1) <= text_start;
            ensure!(apart, "the BSS at {:#010x} ({:#x} bytes) overlaps the text", bss.0, bss.1);
        }
        Ok(Self { pc, gp, text, data, bss, stack, marker })
    }

    /// The text's address in the memory map, folded.
    pub fn text_address(&self) -> u64 {
        fold(self.text.0.into()).map_or(u64::from(self.text.0), |(_, va)| va)
    }

    /// The entry point's address in the memory map, folded.
    pub fn entry(&self) -> u64 {
        fold(self.pc.into()).map_or(u64::from(self.pc), |(_, va)| va)
    }

    /// The BSS's address in the memory map, folded, and its size; `None` without one.
    pub fn bss_range(&self) -> Option<(u64, u32)> {
        (self.bss.1 != 0).then(|| (fold(self.bss.0.into()).map_or(u64::from(self.bss.0), |(_, va)| va), self.bss.1))
    }

    /// The initial `sp` and `fp`, when the header sets them.
    pub fn initial_sp(&self) -> Option<u32> {
        (self.stack.0 != 0).then(|| self.stack.0.wrapping_add(self.stack.1))
    }
}
