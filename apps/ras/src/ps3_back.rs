//! The compiled C of a `PlayStation 3` program's or module's functions, put back into it.
//!
//! A function goes where the original is if it is no longer than that. Its calls of the other
//! functions are made to where those are in the original, whether they are C or not, so that
//! any part of a module may be C and the rest its machine code. A function that is longer than
//! the original, or that needs of its object what is not put back here, stays as it was.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_format::ps3::module::{LOAD, Module, Segment};

/// The segment of a module's relocations, and the size of one.
const RELOCATIONS: u32 = 0x7000_00a4;
const RELOCATION: usize = 0x18;
/// The relocation of a call: a branch's 24 bits, relative.
const CALL: u32 = 10;
/// Nothing, which a compiler leaves after a call for a linker to make the next.
const NOP: u32 = 0x6000_0000;
/// `ld r2, 40(r1)`: the table of contents back after a call of another module's function.
const CONTENTS_BACK: u32 = 0xe841_0028;
/// `std r2, 40(r1)`, which the stub of another module's function starts by.
const CONTENTS_KEPT: u32 = 0xf841_0028;

/// A function of an object: its code, its calls by where they are in it and whom they are of,
/// and the kind of a relocation it has that is none of a call.
#[derive(Debug, Default)]
struct Compiled {
    code: Vec<u8>,
    calls: Vec<(usize, String)>,
    other: Option<u32>,
}

/// The numbers of a big-endian file.
struct File<'a>(&'a [u8]);

impl File<'_> {
    fn bytes(&self, at: usize, size: usize) -> Result<&[u8]> {
        self.0.get(at..at.saturating_add(size)).with_context(|| format!("an object that ends before {at:#x}"))
    }

    fn u16(&self, at: usize) -> Result<usize> {
        Ok(usize::from(u16::from_be_bytes(self.bytes(at, 2)?.try_into()?)))
    }

    fn u32(&self, at: usize) -> Result<u32> {
        Ok(u32::from_be_bytes(self.bytes(at, 4)?.try_into()?))
    }

    fn u64(&self, at: usize) -> Result<usize> {
        Ok(usize::try_from(u64::from_be_bytes(self.bytes(at, 8)?.try_into()?))?)
    }

    fn text(&self, at: usize) -> Result<&str> {
        let rest = self.0.get(at..).context("a name past an object's end")?;
        let end = rest.iter().position(|&byte| byte == 0).unwrap_or(rest.len());
        Ok(std::str::from_utf8(&rest[..end])?)
    }
}

/// The functions of a compiled object, by name: each is a section of its own.
fn object(bytes: &[u8]) -> Result<HashMap<String, Compiled>> {
    let file = File(bytes);
    ensure!(bytes.starts_with(b"\x7fELF\x02\x02"), "not an object of the 64-bit big-endian kind");
    let table = file.u64(0x28)?;
    let (mut count, mut names) = (file.u16(0x3c)?, file.u16(0x3e)?);
    // An object of more sections than sixteen bits count says so in its first section.
    if count == 0 {
        count = file.u64(table + 0x20)?;
    }
    if names == 0xffff {
        names = file.u32(table + 0x28)? as usize;
    }
    let section = |n: usize| table + n * 0x40;
    let names = file.u64(section(names) + 0x18)?;
    let mut functions: HashMap<usize, (String, Compiled)> = HashMap::new();
    for n in 0..count {
        let at = section(n);
        let name = file.text(names + file.u32(at)? as usize)?;
        if let Some(function) = name.strip_prefix(".text.").filter(|_| matches!(file.u32(at + 4), Ok(1))) {
            let mut code = file.bytes(file.u64(at + 0x18)?, file.u64(at + 0x20)?)?.to_vec();
            // After a function the compiler leaves a table for a debugger, which is zeros and
            // no code.
            while code.len() >= 4 && code[code.len() - 4..] == [0; 4] {
                code.truncate(code.len() - 4);
            }
            functions.insert(n, (function.to_owned(), Compiled { code, ..Compiled::default() }));
        }
    }
    for n in 0..count {
        let at = section(n);
        if file.u32(at + 4)? != 4 {
            continue;
        }
        let Some((_, function)) = functions.get_mut(&(file.u32(at + 0x2c)? as usize)) else { continue };
        let symbols = section(file.u32(at + 0x28)? as usize);
        let (symbols, strings) = (file.u64(symbols + 0x18)?, file.u64(section(file.u32(symbols + 0x28)? as usize) + 0x18)?);
        let (from, size) = (file.u64(at + 0x18)?, file.u64(at + 0x20)?);
        for entry in (from..from + size).step_by(0x18) {
            let (place, symbol, kind) = (file.u64(entry)?, file.u32(entry + 8)? as usize, file.u32(entry + 12)?);
            let name = file.text(strings + file.u32(symbols + symbol * 0x18)? as usize)?.trim_start_matches('.');
            let added = file.u64(entry + 16)?;
            if kind == CALL && name.starts_with("F_") && added == 0 {
                function.calls.push((place, name.to_owned()));
            } else {
                function.other = Some(kind);
            }
        }
    }
    Ok(functions.into_values().collect())
}

/// How putting a module's functions back went.
#[derive(Debug, Default, Clone, Copy)]
struct Counts {
    /// The functions that are C.
    written: usize,
    /// Those of them that are in the rebuilt module.
    back: usize,
    /// Those of them that are longer than the original, and are in the room after the code.
    moved: usize,
    /// Those that are longer than the original and have no room.
    longer: usize,
    /// Those the object has not, or that need of it what is not put back.
    without: usize,
}

/// The module with each function of `list` that the object has put over its original.
fn put_back(original: &[u8], list: &str, object: &HashMap<String, Compiled>, only: Option<&[String]>) -> Result<(Vec<u8>, Counts)> {
    let module = Module::read(original)?;
    let mut bytes = original.to_vec();
    // Where an address of the code is in the file. Only the low word of an address counts: all
    // of a program has the same above it.
    let place = |address: u32| {
        module.segments.iter().filter(|segment| segment.kind == LOAD && segment.flags & 1 != 0).find_map(|segment| {
            let within = usize::try_from(address.checked_sub(segment.address as u32)?).ok()?;
            (within < segment.file_size).then_some(segment.offset + within)
        })
    };
    let word = |at: usize| original.get(at..at + 4).map(|bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")));
    // A stub of another module's function keeps the caller's table of contents for it, and the
    // caller takes it back after the call.
    let stub = |address: u32| {
        let Some(at) = place(address) else { return false };
        // It keeps it in the caller's frame, so before it makes one of its own, and it goes on
        // by a jump, not a call: a function that calls through a pointer keeps it in its own.
        let words: Vec<u32> = (0..8).map_while(|n| word(at + 4 * n)).take_while(|&word| word != 0x4e80_0020).collect();
        let Some(kept) = words.iter().position(|&word| word == CONTENTS_KEPT) else { return false };
        words[..kept].iter().all(|word| word & 0xffff_0003 != 0xf821_0001) && words[kept..].contains(&0x4e80_0420)
    };
    // The room for what is longer than its original: in a module, after the code's segment,
    // which grows; in a program, a segment of its own after all the others. The kernel's own
    // programs get none.
    let ends = |segment: &Segment| segment.address + segment.size.max(segment.file_size as u64);
    let text = module.segments.iter().position(|segment| segment.kind == LOAD && segment.flags & 1 != 0);
    let room: Option<u32> = text.and_then(|text| {
        let segment = &module.segments[text];
        let end = match module.relocatable {
            _ if segment.address >> 32 != 0 => return None,
            true => ends(segment).next_multiple_of(16),
            // After what is linked near the code: a program's other data is far past where a
            // branch reaches.
            false => {
                let near = segment.address + 0x100_0000;
                let linked = module.segments.iter().filter(|other| other.kind == LOAD && other.address < near);
                linked.map(ends).max()?.next_multiple_of(0x1_0000)
            }
        };
        u32::try_from(end).ok()
    });
    let mut added: Vec<u8> = Vec::new();
    let mut counts = Counts::default();
    let mut replaced: Vec<(u64, u64)> = Vec::new();
    for line in list.lines().filter(|line| !line.starts_with(';')) {
        let parts: Vec<&str> = line.split(' ').collect();
        let [start, size, name, whole, ..] = parts[..] else { continue };
        if whole == "-" {
            continue;
        }
        counts.written += 1;
        if only.is_some_and(|only| !only.iter().any(|one| one == name)) {
            counts.without += 1;
            continue;
        }
        let (start, size) = (u32::from_str_radix(start.trim_start_matches("0x"), 16)?, size.parse::<usize>()?);
        let Some(compiled) = object.get(name).filter(|compiled| compiled.other.is_none()) else {
            counts.without += 1;
            continue;
        };
        let Some(at) = place(start).filter(|at| at + size <= bytes.len()) else {
            counts.without += 1;
            continue;
        };
        // Over the original if it is no longer; else in the room after the code, with a jump
        // to it where the original starts.
        // What another function jumps into the middle of is never put over the original.
        let fits = compiled.code.len() <= size && parts.get(5) != Some(&"apart");
        let base = match room.filter(|_| size >= 4) {
            _ if fits => start,
            Some(room) => room + added.len() as u32,
            None => {
                counts.longer += 1;
                continue;
            }
        };
        let mut code = compiled.code.clone();
        let mut reaches = true;
        for (offset, callee) in &compiled.calls {
            let target = u32::from_str_radix(&callee[2..], 16).with_context(|| format!("a call of {callee}"))?;
            let distance = i64::from(target) - (i64::from(base) + *offset as i64);
            reaches &= (-0x200_0000..0x200_0000).contains(&distance) && distance % 4 == 0;
            let Some(call) = code.get_mut(*offset..*offset + 4) else { bail!("a call past the end of {name}") };
            let old = u32::from_be_bytes((&*call).try_into()?);
            call.copy_from_slice(&(old & !0x03ff_fffc | (distance as u32 & 0x03ff_fffc)).to_be_bytes());
            if let Some(after) = code.get_mut(*offset + 4..*offset + 8).filter(|after| **after == NOP.to_be_bytes()) {
                if stub(target) {
                    after.copy_from_slice(&CONTENTS_BACK.to_be_bytes());
                }
            }
        }
        if !reaches {
            counts.without += 1;
            continue;
        }
        if std::env::var_os("RAS_PS3_MAP").is_some() {
            println!("  {name} at {base:#x}, {} bytes", code.len());
        }
        if fits {
            bytes[at..at + code.len()].copy_from_slice(&code);
            replaced.push((u64::from(start), u64::from(start) + code.len() as u64));
        } else {
            let jump = i64::from(base) - i64::from(start);
            if !(-0x200_0000..0x200_0000).contains(&jump) {
                counts.longer += 1;
                continue;
            }
            bytes[at..at + 4].copy_from_slice(&(0x4800_0000 | (jump as u32 & 0x03ff_fffc)).to_be_bytes());
            added.extend_from_slice(&code);
            replaced.push((u64::from(start), u64::from(start) + 4));
            counts.moved += 1;
        }
        counts.back += 1;
    }
    // What the loader would write into the code that was there, it must not write into this: a
    // relocation of a place that was replaced is made one more of another place, which changes
    // nothing.
    replaced.sort_unstable();
    let inside = |address: u64| {
        let next = replaced.partition_point(|&(from, _)| from <= address);
        next > 0 && address < replaced[next - 1].1
    };
    for table in module.segments.iter().filter(|segment| segment.kind == RELOCATIONS) {
        let entries: Vec<usize> = (table.offset..table.offset + table.file_size).step_by(RELOCATION).collect();
        let lands = |entry: usize| -> Option<bool> {
            let segment = module.segments.get(usize::from(*original.get(entry + 11)?))?;
            let offset = u64::from_be_bytes(original.get(entry..entry + 8)?.try_into().ok()?);
            Some(segment.flags & 1 != 0 && inside((segment.address & 0xffff_ffff) + offset))
        };
        let Some(&harmless) = entries.iter().find(|&&entry| lands(entry) == Some(false)) else { continue };
        let harmless = original[harmless..harmless + RELOCATION].to_vec();
        for &entry in &entries {
            if lands(entry) == Some(true) {
                bytes[entry..entry + RELOCATION].copy_from_slice(&harmless);
            }
        }
    }
    if let (Some(text), Some(room)) = (text.filter(|_| !added.is_empty()), room) {
        grow(&mut bytes, &module, text, room, &added)?;
    }
    Ok((bytes, counts))
}

/// Writes a number of a file's header, big end first.
fn put(bytes: &mut [u8], at: usize, value: u64, size: usize) -> Result<()> {
    let field = bytes.get_mut(at..at + size).with_context(|| format!("a header that ends before {at:#x}"))?;
    field.copy_from_slice(&value.to_be_bytes()[8 - size..]);
    Ok(())
}

/// Gives a program or a module the code that was added, at the address `room`.
fn grow(bytes: &mut Vec<u8>, module: &Module, text: usize, room: u32, added: &[u8]) -> Result<()> {
    let file = File(bytes);
    let (table, row, count) = (file.u64(0x20)?, file.u16(0x36)?, file.u16(0x38)?);
    let segment = &module.segments[text];
    if !module.relocatable {
        // A segment more, and so the table of the segments anew, both after all there is.
        let at = bytes.len().next_multiple_of(0x1_0000);
        let flags = u64::from(file.u32(table + text * row + 4)?);
        let mut segments = file.bytes(table, row * count)?.to_vec();
        bytes.resize(at, 0);
        bytes.extend_from_slice(added);
        let mut one = vec![0u8; row];
        put(&mut one, 0, u64::from(LOAD), 4)?;
        put(&mut one, 4, flags, 4)?;
        put(&mut one, 8, at as u64, 8)?;
        put(&mut one, 0x10, u64::from(room), 8)?;
        put(&mut one, 0x18, u64::from(room), 8)?;
        put(&mut one, 0x20, added.len() as u64, 8)?;
        put(&mut one, 0x28, added.len() as u64, 8)?;
        put(&mut one, 0x30, 0x1_0000, 8)?;
        segments.extend(one);
        let new = bytes.len().next_multiple_of(16);
        bytes.resize(new, 0);
        bytes.extend(segments);
        put(bytes, 0x20, new as u64, 8)?;
        return put(bytes, 0x38, count as u64 + 1, 2);
    }
    // The segment of the code grows: what the file has after it moves on, by whole pages so
    // that each segment stays where its address would have it in one.
    let cut = segment.offset + segment.file_size;
    let before = usize::try_from(u64::from(room) - segment.address)?;
    let mut more = vec![0u8; before - segment.file_size];
    more.extend_from_slice(added);
    let grown = more.len();
    more.resize(grown.next_multiple_of(0x1_0000), 0);
    let by = more.len();
    let (sections, section_row, section_count) = (file.u64(0x28)?, file.u16(0x3a)?, file.u16(0x3c)?);
    bytes.splice(cut..cut, more);
    let moved = |at: usize| if at >= cut { at + by } else { at };
    let (table, sections) = (moved(table), if sections == 0 { 0 } else { moved(sections) });
    put(bytes, 0x20, table as u64, 8)?;
    put(bytes, 0x28, sections as u64, 8)?;
    for n in 0..count {
        let at = table + n * row;
        if n == text {
            put(bytes, at + 0x20, (segment.file_size + grown) as u64, 8)?;
            put(bytes, at + 0x28, (segment.file_size + grown) as u64, 8)?;
        } else {
            let offset = File(bytes).u64(at + 8)?;
            put(bytes, at + 8, moved(offset) as u64, 8)?;
            // What is linked after the code is linked as much further on, so that no two
            // segments are linked over each other: a module's addresses are all the loader's
            // to set, by the segment and not by where it is linked.
            let (address, physical) = (File(bytes).u64(at + 0x10)? as u64, File(bytes).u64(at + 0x18)? as u64);
            if address >= segment.address + segment.size.max(segment.file_size as u64) {
                put(bytes, at + 0x10, address + by as u64, 8)?;
                if physical == address {
                    put(bytes, at + 0x18, address + by as u64, 8)?;
                }
            }
        }
    }
    for n in 0..if sections == 0 { 0 } else { section_count } {
        let at = sections + n * section_row + 0x18;
        let Ok(offset) = File(bytes).u64(at) else { break };
        put(bytes, at, moved(offset) as u64, 8)?;
    }
    Ok(())
}

/// A path as the tools in the Linux beside Windows have it.
fn there(path: &Path) -> Result<String> {
    let whole = std::fs::canonicalize(path).with_context(|| format!("there is no {}", path.display()))?;
    let text = whole.to_string_lossy().replace('\\', "/");
    let text = text.trim_start_matches("//?/");
    Ok(match text.split_once(":/") {
        Some((drive, rest)) if drive.len() == 1 => format!("/mnt/{}/{rest}", drive.to_ascii_lowercase()),
        _ => text.to_owned(),
    })
}

/// How the C is compiled. The compiler is the stock one unless `RAS_PS3_COMPILER` is `own`: then
/// it only reads the C, and the code is made by this project's own back end.
const COMPILE: &str = "clang --target=powerpc64-unknown-linux-gnu -mcpu=970 -mno-altivec -mno-red-zone -Os -ffreestanding -fno-builtin -fno-jump-tables \
                       -ffunction-sections -w -c";

/// How much C is compiled at once. A compiler takes some hundred times that in memory, which
/// for the largest modules whole is more than there is.
const PART: usize = 2 << 20;

/// A module's C cut between its functions into parts of about `most` bytes. Each part starts as
/// the whole does, by the module's header, which declares every function. Past that length the
/// cut is at a function whose address says so, one of some sixteen: when a function's C becomes
/// longer the cuts after it stay where they were, and so do the parts and their objects.
fn parts(source: &str, most: usize) -> Vec<String> {
    const FUNCTION: &str = "\n/* 0x";
    let head = source.find(FUNCTION).unwrap_or(source.len());
    let (head, mut rest) = source.split_at(head);
    let mut parts = Vec::new();
    while rest.len() > most {
        let marked = |at: usize| {
            let digits = rest.get(at + FUNCTION.len()..at + FUNCTION.len() + 8);
            digits.and_then(|digits| u32::from_str_radix(digits, 16).ok()).is_some_and(|at| (at >> 2).wrapping_mul(0x9e37_79b1) >> 28 == 0)
        };
        // Not for more than half as much again: after that any function does.
        let mut starts = rest[most..].match_indices(FUNCTION).map(|(at, _)| most + at);
        let Some(past) = starts.find(|&at| marked(at) || at > most + most / 2) else { break };
        let (part, after) = rest.split_at(past);
        parts.push(format!("{head}{part}"));
        rest = after;
    }
    parts.push(format!("{head}{rest}"));
    parts
}

/// The names, without their ends, of what a module's C is compiled from: the whole, or its
/// parts where it is long, which are written here where they are not what they were.
fn sources(folder: &Path) -> Result<Vec<String>> {
    let whole = folder.join("module.c");
    let about = std::fs::metadata(&whole).with_context(|| format!("there is no {}", whole.display()))?;
    if about.len() <= PART as u64 {
        return Ok(vec!["module".to_owned()]);
    }
    let source = std::fs::read_to_string(&whole)?;
    let mut names = Vec::new();
    for (n, part) in parts(&source, PART).into_iter().enumerate() {
        let name = format!("part-{n}");
        crate::ps3_c::write_new(&folder.join(format!("{name}.c")), &part)?;
        names.push(name);
    }
    Ok(names)
}

/// What `COMPILE` is given besides where the compiler only reads the C: the module as IR, with
/// no vectors in it, which the back end has none of.
const AS_IR: &str = "-fno-vectorize -fno-slp-vectorize -emit-llvm -S";

/// The object this project's own back end makes of a module's IR, or why it makes none.
fn own_object(ir: &str) -> Result<Vec<u8>, String> {
    let assembly = ra_asm_backend::compile(ir, &ra_asm_backend::PowerPc64).map_err(|error| error.to_string())?;
    let object = ra_asm_as::assemble_source(ra_asm_as::Cpu::PS3, &assembly).map_err(|error| format!("the assembler: {error}"))?;
    object.to_elf64().map_err(|error| format!("the object: {error}"))
}

/// How the one way of compiling a file of C went that has this project's own back end in it.
enum Own {
    Made,
    /// The stock compiler did not read the C.
    Unread,
    /// The back end has no code for something in the IR.
    Refused,
}

/// Compiles `<name>.c` of a folder to `<name>.o`: by the stock compiler as far as IR, in
/// `<name>.ll`, and from there by this project's own back end. Where it is refused there is no
/// object, and `<name>.log` says why.
fn compile_own(from: &Path, folder: &Path, name: &str) -> Result<Own> {
    let file = |kind: &str| folder.join(format!("{name}.{kind}"));
    let (source, ir, object, log) = (file("c"), file("ll"), file("o"), file("log"));
    let written = |path: &Path| std::fs::metadata(path).and_then(|data| data.modified()).ok();
    let fresh = written(&ir).is_some_and(|made| {
        [&source, &folder.join("module.h"), &from.join("ps3.h")].iter().all(|path| written(path).is_none_or(|at| made > at))
    });
    if !fresh {
        // Asked for from the folder itself: the IR has no place yet that a path can be made of.
        let quoted = |path: &Path| there(path).map(|path| path.replace('\'', "'\\''"));
        let line = format!("cd '{}' && {COMPILE} {AS_IR} '{}' -o '{name}.ll'", quoted(folder)?, quoted(&source)?);
        let mut command = if cfg!(windows) { Command::new("wsl") } else { Command::new("bash") };
        if cfg!(windows) {
            command.args(["--exec", "bash"]);
        }
        let out = command.args(["-c", &line]).stdin(Stdio::null()).output().context("cannot run the compiler")?;
        if !out.status.success() {
            std::fs::write(&log, &out.stderr)?;
            let _ = std::fs::remove_file(&ir);
            let _ = std::fs::remove_file(&object);
            return Ok(Own::Unread);
        }
    }
    match own_object(&std::fs::read_to_string(&ir)?) {
        Ok(bytes) => {
            std::fs::write(&object, bytes)?;
            std::fs::write(&log, "")?;
            Ok(Own::Made)
        }
        Err(why) => {
            let _ = std::fs::remove_file(&object);
            std::fs::write(&log, format!("{name}.ll: {why}\n"))?;
            Ok(Own::Refused)
        }
    }
}

/// Compiles the C of each module's folder through this project's own back end, as many parts at a
/// time as there are `jobs`.
fn compile_all_own(from: &Path, folders: &[String], jobs: usize) -> Result<()> {
    let mut all = Vec::new();
    for folder in folders {
        all.extend(sources(&from.join(folder))?.into_iter().map(|source| (folder, source)));
    }
    let next = AtomicUsize::new(0);
    let work = || -> Result<[usize; 3]> {
        let mut counts = [0; 3];
        while let Some((folder, source)) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
            match compile_own(from, &from.join(folder), source).with_context(|| format!("compiling {folder}/{source}"))? {
                Own::Made => counts[0] += 1,
                Own::Refused => {
                    counts[1] += 1;
                    println!("{folder}: refused by the back end, see {source}.log");
                }
                Own::Unread => {
                    counts[2] += 1;
                    println!("{folder}: not compiled, see {source}.log");
                }
            }
        }
        Ok(counts)
    };
    let ends: Vec<Result<[usize; 3]>> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..jobs).map(|_| scope.spawn(work)).collect();
        threads.into_iter().map(|thread| thread.join().expect("a compile that panicked")).collect()
    });
    let mut counts = [0; 3];
    for end in ends {
        counts.iter_mut().zip(end?).for_each(|(all, one)| *all += one);
    }
    let [made, refused, unread] = counts;
    println!("{made} sources compiled by this project's own back end, {refused} refused by it, {unread} not read by the C compiler");
    Ok(())
}

/// Takes away the objects of a folder that this project's own back end made, each of which has
/// its IR beside it: the stock compiler is to make them anew.
fn forget_own(folder: &Path) -> Result<()> {
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|kind| kind == "ll") {
            let _ = std::fs::remove_file(path.with_extension("o"));
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// Compiles the C of each module's folder that has no object newer than its source.
fn compile(from: &Path, folders: &[String]) -> Result<()> {
    // Six run at a time, or as many as `RAS_PS3_JOBS` says.
    let jobs = std::env::var("RAS_PS3_JOBS").ok().and_then(|jobs| jobs.parse::<u32>().ok()).filter(|jobs| *jobs > 0).unwrap_or(6);
    match std::env::var("RAS_PS3_COMPILER").as_deref() {
        Ok("own") => return compile_all_own(from, folders, jobs as usize),
        // What is compiled already is put back as it is, by whichever it was.
        Ok("none") => return Ok(()),
        Ok("clang") | Err(_) => folders.iter().try_for_each(|folder| forget_own(&from.join(folder)))?,
        Ok(other) => bail!("RAS_PS3_COMPILER is `{other}`, and only `clang`, `own` and `none` are known"),
    }
    let mut script = format!("cd '{}' || exit 1\none() {{\n", there(from)?.replace('\'', "'\\''"));
    let _ =
        writeln!(script, "  [ \"$1.o\" -nt \"$1.c\" ] && [ \"$1.o\" -nt \"${{1%/*}}/module.h\" ] && [ \"$1.o\" -nt ps3.h ] && return 0");
    // Written beside and moved: an object cut short by a stop is none.
    let _ = writeln!(
        script,
        "  {COMPILE} \"$1.c\" -o \"$1.o.new\" 2> \"$1.log\" && mv \"$1.o.new\" \"$1.o\" || {{ rm -f \"$1.o\" \"$1.o.new\"; echo \"$1: not compiled, see $1.log\"; }}"
    );
    let _ = writeln!(script, "}}\nexport -f one\nxargs -P {jobs} -I{{}} bash -c 'one \"{{}}\"' <<'MODULES'");
    for folder in folders {
        for source in sources(&from.join(folder))? {
            let _ = writeln!(script, "{folder}/{source}");
        }
    }
    script.push_str("MODULES\n");
    let path = from.join("compile.sh");
    std::fs::write(&path, script)?;
    let mut command = if cfg!(windows) {
        let mut command = Command::new("wsl");
        command.args(["--exec", "bash"]);
        command
    } else {
        Command::new("bash")
    };
    let out = command.arg(there(&path)?).stdin(Stdio::null()).output().context("cannot run the compiler")?;
    print!("{}", String::from_utf8_lossy(&out.stdout));
    ensure!(out.status.success(), "the compiler's script failed: {}", String::from_utf8_lossy(&out.stderr));
    Ok(())
}

/// Every file of a folder and of those in it, or the one file.
fn files(path: &Path) -> Result<Vec<PathBuf>> {
    let (mut files, mut folders) = (Vec::new(), vec![path.to_owned()]);
    while let Some(next) = folders.pop() {
        if next.is_dir() {
            for entry in std::fs::read_dir(&next).with_context(|| format!("cannot read {}", next.display()))? {
                folders.push(entry?.path());
            }
        } else {
            files.push(next);
        }
    }
    files.sort();
    Ok(files)
}

/// The functions of all the objects of a module's folder.
fn objects(folder: &Path) -> Result<HashMap<String, Compiled>> {
    let mut functions = HashMap::new();
    for source in sources(folder)? {
        if let Ok(compiled) = std::fs::read(folder.join(format!("{source}.o"))) {
            functions.extend(object(&compiled).with_context(|| format!("the object {source}.o of {}", folder.display()))?);
        }
    }
    Ok(functions)
}

/// Says which functions of a module's objects do other than those of another compiler's, which
/// are in the same folder of `other`.
fn check(original: &[u8], folder: &str, from: &Path, other: &Path, only: Option<&[String]>) -> Result<[usize; 3]> {
    let ours = objects(&from.join(folder))?;
    // Theirs may be objects alone, of this project's IR.
    let mut theirs = HashMap::new();
    for path in files(&other.join(folder))?.iter().filter(|path| path.extension().is_some_and(|kind| kind == "o")) {
        theirs.extend(object(&std::fs::read(path)?).with_context(|| format!("the object {}", path.display()))?);
    }

    let (ours, theirs) = (codes_of(&ours), codes_of(&theirs));
    let both = ours.keys().filter(|name| theirs.contains_key(*name)).count();
    let found = crate::ps3_check::compare(&crate::ps3_check::Place::of(original)?, &theirs, &ours, only);
    for (name, sure, how) in &found {
        println!("{folder} {name}: {}{how}", if *sure { "" } else { "perhaps " });
    }
    let sure = found.iter().filter(|(_, sure, _)| *sure).count();
    Ok([both, sure, found.len() - sure])
}

/// The functions that can be run by themselves: one that needs of its object what is not put
/// back cannot.
fn codes_of(functions: &HashMap<String, Compiled>) -> HashMap<String, crate::ps3_check::Code<'_>> {
    let address = |name: &str| u32::from_str_radix(name.trim_start_matches("F_"), 16).ok();
    let mut codes = HashMap::new();
    for (name, function) in functions.iter().filter(|(_, function)| function.other.is_none()) {
        let calls: Option<Vec<_>> = function.calls.iter().map(|(at, name)| Some((*at, address(name)?))).collect();
        if let Some(calls) = calls {
            codes.insert(name.clone(), crate::ps3_check::Code { code: &function.code, calls });
        }
    }
    codes
}

/// `ras rebuild`: the program, the module or the unpacked firmware at `original` with the C of
/// `from` compiled and put back, at `out`.
pub(crate) fn rebuild(from: &Path, original: &Path, out: &Path) -> Result<()> {
    let files = files(original)?;
    let one = original.is_file();
    // Each file with where it is under the original, and the folder its C is in.
    let mut modules = Vec::new();
    for file in &files {
        let inner = if one { PathBuf::from(file.file_name().unwrap_or_default()) } else { file.strip_prefix(original)?.to_owned() };
        let folder = inner.to_string_lossy().replace(['\\', '/'], "_");
        let has = from.join(&folder).join("functions.txt").is_file() && crate::ps3::program(file).is_some();
        modules.push((file, inner, has.then_some(folder)));
    }
    let folders: Vec<String> = modules.iter().filter_map(|(_, _, folder)| folder.clone()).collect();
    ensure!(!folders.is_empty(), "{} has the C of nothing that is in {}", from.display(), original.display());
    compile(from, &folders)?;
    // For finding which function of C does other than its original: only the modules whose
    // folders' names have one of these in them are put back, and of their functions only those
    // a file lists.
    let wanted = std::env::var("RAS_PS3_BACK").ok();
    let only: Option<Vec<String>> = match std::env::var_os("RAS_PS3_FUNCTIONS") {
        Some(path) => Some(std::fs::read_to_string(path)?.split_whitespace().map(str::to_owned).collect()),
        None => None,
    };
    let chosen = |folder: &str| wanted.as_ref().is_none_or(|wanted| wanted.split(',').any(|part| folder.contains(part)));
    // For finding what this project's own back end does wrong: nothing is put back, and each
    // function is run beside the one of the stock compiler's object.
    if let Some(other) = std::env::var_os("RAS_PS3_CHECK") {
        let mut all = [0; 3];
        for (file, _, folder) in &modules {
            let Some(folder) = folder.as_ref().filter(|folder| chosen(folder)) else { continue };
            let counts = check(&std::fs::read(file)?, folder, from, Path::new(&other), only.as_deref())
                .with_context(|| format!("checking {folder}"))?;
            all.iter_mut().zip(counts).for_each(|(all, one)| *all += one);
        }
        println!("{} functions of both: {} do other things, {} perhaps", all[0], all[1], all[2]);
        return Ok(());
    }
    let mut all = Counts::default();
    let mut report = String::new();
    for (file, inner, folder) in &modules {
        let to = if one && !out.is_dir() { out.to_owned() } else { out.join(inner) };
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let Some(folder) = folder.as_ref().filter(|folder| chosen(folder)) else {
            let same = |a: &Path, b: &Path| {
                let (a, b) = (std::fs::metadata(a).ok()?, std::fs::metadata(b).ok()?);
                Some(a.len() == b.len() && a.modified().ok()? == b.modified().ok()?)
            };
            if same(&to, file) != Some(true) {
                std::fs::copy(file, &to).with_context(|| format!("cannot write {}", to.display()))?;
            }
            continue;
        };
        let bytes = std::fs::read(file)?;
        let list = std::fs::read_to_string(from.join(folder).join("functions.txt"))?;
        let functions = objects(&from.join(folder))?;
        let (rebuilt, counts) = put_back(&bytes, &list, &functions, only.as_deref()).with_context(|| format!("putting back {folder}"))?;
        std::fs::write(&to, rebuilt).with_context(|| format!("cannot write {}", to.display()))?;
        println!(
            "{folder}: {} of {} functions of C are back, {} of them moved; {} are longer with no room, {} are without",
            counts.back, counts.written, counts.moved, counts.longer, counts.without
        );
        let _ = writeln!(report, "{folder} {} {} {} {} {}", counts.written, counts.back, counts.moved, counts.longer, counts.without);
        all.moved += counts.moved;
        all.written += counts.written;
        all.back += counts.back;
        all.longer += counts.longer;
        all.without += counts.without;
    }
    std::fs::write(from.join("rebuilt.txt"), report)?;
    println!(
        "{}: {} of {} functions of C are back, {} of them moved; {} are longer with no room, {} are without an object",
        out.display(),
        all.back,
        all.written,
        all.moved,
        all.longer,
        all.without
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_c_is_cut_between_its_functions() {
        let head = "#include \"module.h\"\n";
        let functions: Vec<String> =
            (0..5).map(|n| format!("\n/* 0x0000000{n} */\nu64 F_0000000{n}(u64 r3) {{\n    return r3;\n}}\n")).collect();
        let whole = format!("{head}{}", functions.concat());

        let cut = parts(&whole, functions[0].len() + 1);
        assert!(cut.len() > 1);
        assert!(cut.iter().all(|part| part.starts_with(&format!("{head}\n/* 0x")) && part.ends_with("}\n")));
        let again: String = cut.iter().map(|part| &part[head.len()..]).collect();
        assert_eq!(format!("{head}{again}"), whole);

        // A function that becomes longer moves no cut but those right after it.
        let many = |first: &str| {
            let functions =
                (0..4000).map(|n| format!("\n/* 0x{:08x} */\nu64 F(u64 r3) {{\n{}}}\n", n * 36, if n == 0 { first } else { "" }));
            parts(&format!("{head}{}", functions.collect::<String>()), 20_000)
        };
        let (short, long) = (many(""), many(&"    r3 = r3 + 1;\n".repeat(20)));
        assert!(short.len() > 5 && short[2..] == long[2..]);

        assert_eq!(parts(&whole, whole.len()), [whole.clone()]);
        assert_eq!(parts(head, 1), [head]);
    }

    /// IR in the shape the compiler makes of a module's C.
    const IR: &str = "target datalayout = \"E-m:e-Fi64-i64:64-n32:64-S128\"
declare i64 @F_00002000(i64)
define i64 @F_00001000(i64 %a, ptr %p) {
  %v = load i32, ptr %p, align 1
  %z = zext i32 %v to i64
  %s = add i64 %z, %a
  store i64 %s, ptr %p, align 1
  ret i64 %s
}
define i64 @F_00001020(i64 %a) {
  %r = call i64 @F_00002000(i64 %a)
  %s = add i64 %r, 1
  ret i64 %s
}
define i64 @F_00001060(i64 %a) {
  %r = call { i64, i64 } asm sideeffect \"bl F_00001020\\0A\\09nop\", \"={r3},={r4},{r3},~{r0},~{r11},~{r12},~{lr},~{ctr},~{memory}\"(i64 %a)
  %x = extractvalue { i64, i64 } %r, 1
  ret i64 %x
}
";

    #[test]
    fn what_the_own_back_end_makes_is_read_as_any_object() {
        let functions = object(&own_object(IR).unwrap()).unwrap();
        assert_eq!(functions.len(), 3);
        let leaf = &functions["F_00001000"];
        assert!(leaf.calls.is_empty() && leaf.other.is_none());
        assert_eq!(leaf.code[leaf.code.len() - 4..], 0x4e80_0020_u32.to_be_bytes(), "it ends by its return");
        for (name, callee) in [("F_00001020", "F_00002000"), ("F_00001060", "F_00001020")] {
            let function = &functions[name];
            let [(at, called)] = &function.calls[..] else { panic!("{name} has the calls {:?}", function.calls) };
            assert_eq!((called.as_str(), function.other), (callee, None));
            let word = |at: usize| u32::from_be_bytes(function.code[at..at + 4].try_into().unwrap());
            assert_eq!((word(*at), word(at + 4)), (0x4800_0001, NOP), "a call to fill in, and the room after it");
        }
    }

    #[test]
    fn what_the_own_back_end_refuses_is_named() {
        let why = own_object("define <4 x i32> @F_00001000(<4 x i32> %a) {\n  ret <4 x i32> %a\n}\n").unwrap_err();
        assert!(why.contains("vector"), "{why}");
    }
}
