//! What a MIPS compiler leaves of each function of a source: an object file of 32-bit ELF, in either
//! byte order, compiled with a section a function (`-ffunction-sections`).

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result, ensure};
use ra_asm_format::elf::reloc;

/// The section types of a symbol table and of the two forms of relocations.
const SHT_SYMTAB: u32 = 2;
const SHT_RELA: u32 = 4;
const SHT_REL: u32 = 9;

/// A name in a function's code: what it is of, and what comes on top.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Named {
    pub kind: u32,
    /// Where in the function's code the instruction or the word is.
    pub at: u32,
    pub symbol: String,
    /// All of the address past the symbol's, with the low half for an upper one too.
    pub more: u32,
}

/// What an object file has of each function: its code and the names in it.
#[derive(Debug, Default)]
pub(crate) struct Object {
    pub code: BTreeMap<String, Vec<u8>>,
    pub names: HashMap<String, Vec<Named>>,
    /// Functions that need what cannot be given them, and what it is.
    pub lost: HashMap<String, String>,
    /// Its words have their high byte first.
    pub big: bool,
}

/// The lower half of an instruction, with its sign.
pub(crate) fn low(word: u32) -> u32 {
    i32::from(word as u16 as i16).cast_unsigned()
}

/// The upper half that makes `value` with its lower one.
pub(crate) fn high(value: u32) -> u32 {
    value.wrapping_add(0x8000) >> 16
}

pub(crate) fn with_half(word: u32, half: u32) -> u32 {
    word & 0xffff_0000 | half & 0xffff
}

/// The word at `at` of `bytes`, in the order `big` says.
pub(crate) fn word(bytes: &[u8], at: usize, big: bool) -> Result<u32> {
    let word = bytes.get(at..).and_then(|b| b.first_chunk::<4>()).with_context(|| format!("nothing is at {at:#x}"))?;
    Ok(if big { u32::from_be_bytes(*word) } else { u32::from_le_bytes(*word) })
}

pub(crate) fn put(bytes: &mut [u8], at: usize, value: u32, big: bool) {
    bytes[at..at + 4].copy_from_slice(&if big { value.to_be_bytes() } else { value.to_le_bytes() });
}

impl Object {
    /// Reads the functions of an object file: the sections `.text.<name>` and their relocations.
    ///
    /// # Errors
    /// When the file is no such object, or one of its tables points past its end.
    pub(crate) fn read(file: &[u8]) -> Result<Self> {
        ensure!(file.starts_with(b"\x7fELF") && file.get(4) == Some(&1), "it is no object file of 32 bits");
        let big = file.get(5) == Some(&2);
        let half = |at: usize| -> Result<u32> {
            let half = file.get(at..).and_then(|b| b.first_chunk::<2>()).with_context(|| format!("nothing is at {at:#x}"))?;
            Ok(u32::from(if big { u16::from_be_bytes(*half) } else { u16::from_le_bytes(*half) }))
        };
        let text = |table: u32, at: u32| -> Result<String> {
            let bytes = file.get((table + at) as usize..).context("a name past the end")?;
            Ok(String::from_utf8_lossy(bytes.split(|&b| b == 0).next().unwrap_or_default()).into_owned())
        };
        let start = word(file, 32, big)? as usize;
        let (count, strings) = (half(48)? as usize, half(50)? as usize);
        let sections = (0..count)
            .map(|n| (0..10).map(|k| word(file, start + 40 * n + 4 * k, big)).collect::<Result<Vec<u32>>>())
            .collect::<Result<Vec<_>>>()?;
        let strings = sections.get(strings).context("it has no names")?[4];
        let titles = sections.iter().map(|s| text(strings, s[0])).collect::<Result<Vec<_>>>()?;
        // Each symbol: its name, its value, its section and its kind.
        let mut symbols = Vec::new();
        for s in sections.iter().filter(|s| s[1] == SHT_SYMTAB) {
            let strings = sections.get(s[6] as usize).context("its symbols have no names")?[4];
            for at in (s[4]..s[4] + s[5]).step_by(16) {
                let at = at as usize;
                let info = u32::from(*file.get(at + 12).context("a symbol past the end")?);
                symbols.push((text(strings, word(file, at, big)?)?, word(file, at + 4, big)?, half(at + 14)?, info & 15));
            }
        }
        let mut out = Self { big, ..Self::default() };
        for (s, title) in sections.iter().zip(&titles) {
            if let Some(name) = title.strip_prefix(".text.") {
                let code = file.get(s[4] as usize..(s[4] + s[5]) as usize).context("code past the end")?;
                out.code.insert(name.to_owned(), code.to_vec());
            }
        }
        for s in sections.iter().filter(|s| matches!(s[1], SHT_REL | SHT_RELA)) {
            let Some(of) = titles.get(s[7] as usize).and_then(|title| title.strip_prefix(".text.")) else { continue };
            let code = &out.code[of];
            let size = if s[1] == SHT_RELA { 12 } else { 8 };
            let mut names = Vec::new();
            for record in (s[4]..s[4] + s[5]).step_by(size) {
                let record = record as usize;
                let (at, info) = (word(file, record, big)?, word(file, record + 4, big)?);
                let (symbol, value, section, kind) = symbols.get(info as usize >> 8).context("a name that is not there")?;
                let mut symbol = symbol.clone();
                // A name of the object's own: in the function, or in a part that is no function.
                let local = *section != 0 && *section < 0xff00 && (*kind == 3 || !out.code.contains_key(&symbol));
                if local {
                    match titles.get(*section as usize).and_then(|title| title.strip_prefix(".text.")) {
                        Some(name) => name.clone_into(&mut symbol),
                        None => {
                            let wanted = titles.get(*section as usize).map_or("a section", String::as_str);
                            out.lost.insert(of.to_owned(), format!("it wants {wanted}"));
                            continue;
                        }
                    }
                }
                let value = if local { *value } else { 0 };
                let has = word(code, at as usize, big)?;
                let more = match info & 0xff {
                    // A record that has what is added itself leaves the instruction's own bits be.
                    reloc::MIPS_32 | reloc::MIPS_26 | reloc::MIPS_HI16 | reloc::MIPS_LO16 if s[1] == SHT_RELA => {
                        word(file, record + 8, big)?
                    }
                    reloc::MIPS_32 => has,
                    reloc::MIPS_26 => (has & 0x3ff_ffff) << 2,
                    reloc::MIPS_HI16 => has << 16,
                    reloc::MIPS_LO16 => low(has),
                    // Of a branch over nothing, or a mark for the linker.
                    0 | 37 => continue,
                    kind => {
                        out.lost.insert(of.to_owned(), format!("a relocation of kind {kind}"));
                        continue;
                    }
                };
                names.push(Named { kind: info & 0xff, at, symbol, more: more.wrapping_add(value) });
            }
            // An upper half goes with the next lower one of the same name.
            if s[1] == SHT_REL {
                for n in 0..names.len() {
                    if names[n].kind != reloc::MIPS_HI16 {
                        continue;
                    }
                    let lower = names[n + 1..].iter().find(|other| other.kind == reloc::MIPS_LO16 && other.symbol == names[n].symbol);
                    match lower {
                        Some(lower) => names[n].more = names[n].more.wrapping_add(lower.more),
                        None => {
                            out.lost.insert(of.to_owned(), format!("half of the address of {}", names[n].symbol));
                        }
                    }
                }
            }
            out.names.entry(of.to_owned()).or_default().append(&mut names);
        }
        Ok(out)
    }
}
