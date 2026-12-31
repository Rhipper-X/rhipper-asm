//! A ROM as C, and the C as a ROM.
//!
//! The C is one statement an instruction: what the instruction does to the processor's registers
//! and its memory, with `if`, `do`, `while`, `for` and calls for its jumps. It is C a host's
//! compiler takes with the header of the processor; going back needs none, since each statement is
//! one of the processor's instructions ([`isa::Table`]).

pub mod find;
pub mod isa;
pub mod place;
pub mod read;
#[cfg(test)]
mod tests;
mod write;

use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;

pub use find::{Program, Region, Seed, Seen};
pub use isa::{Flow, Hole, Insn, Isa, Table};

/// The macros of every processor's C.
const COMMON: &str = include_str!("retro.h");

/// Data as long as this is a file of its own.
const EMBEDDED: usize = 1024;

/// A source file is ended after this much text.
const FILE: usize = 1 << 20;

/// How much of a ROM became C.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub functions: usize,
    pub code: usize,
    pub data: usize,
    /// The bytes of code that a run executed, and those of them that are in a function.
    pub ran: usize,
    pub ran_in_functions: usize,
    /// The functions that are written with gotos alone, and those that stay bytes.
    pub plain: usize,
    pub kept: usize,
    /// Statements that are no more than their bytes.
    pub raw: usize,
}

/// Writes the C of a program into a folder.
pub fn decompile(program: &Program, console: &str, out: &Path) -> Result<Summary, String> {
    let code = program.code();
    let names: write::Names = program.names.iter().map(|(name, place)| (*place, *name)).collect();
    let defines: HashMap<String, String> = program.names.iter().map(|(name, place)| ((*name).to_owned(), (*place).to_owned())).collect();
    let mut addresses: HashMap<String, u32> = HashMap::new();
    for f in &code.functions {
        addresses.insert(f.name.clone(), program.regions[f.region].address(f.at));
    }

    // Every function is read back at once: what does not come out as it was is written with gotos,
    // and what does not even then is its bytes.
    let text_of = |f: &find::Function| -> (String, usize) {
        let region = &program.regions[f.region];
        let table = program.cpus[region.cpu.unwrap_or_default()];
        // A long jump that a short one could take the place of only once it did, and all is a byte
        // nearer, has to say that it is one: the second try says so of all of them.
        for (plain, marked) in [(false, false), (false, true), (true, true)] {
            let text = write::function(program, &code, f, &names, plain, marked);
            let back = read::one(&text, table, &defines).and_then(|item| place::one(table, &item, &addresses));
            match back {
                Ok(bytes) if bytes == program.rom[f.at..f.end] => return (text, usize::from(plain)),
                Ok(bytes) if std::env::var_os("RAS_RETRO_WHY").is_some() => {
                    let was = &program.rom[f.at..f.end];
                    let at = bytes.iter().zip(was).position(|(a, b)| a != b).unwrap_or(0);
                    let part = |b: &[u8]| b[at..b.len().min(at + 8)].to_vec();
                    eprintln!("{}: {:02x?} for {:02x?} at {:#x}\n{text}", f.name, part(&bytes), part(was), region.address(f.at + at));
                }
                Err(why) if std::env::var_os("RAS_RETRO_WHY").is_some() => eprintln!("{}: {why}\n{text}", f.name),
                _ => {}
            }
        }
        let bytes: Vec<String> = program.rom[f.at..f.end].iter().map(|b| format!("0x{b:02x}")).collect();
        let (address, size) = (region.address(f.at), f.end - f.at);
        (format!("AT(0x{address:04x}, {size}) void {}(void)\n{{\n    RAW({});\n}}\n", f.name, bytes.join(", ")), 2)
    };
    let threads = std::thread::available_parallelism().map_or(4, usize::from).min(8);
    let chunk = code.functions.len().div_ceil(threads).max(1);
    let texts: Vec<(String, usize)> = std::thread::scope(|scope| {
        let parts: Vec<_> =
            code.functions.chunks(chunk).map(|part| scope.spawn(move || part.iter().map(text_of).collect::<Vec<_>>())).collect();
        parts.into_iter().flat_map(|p| p.join().expect("a function is written")).collect()
    });

    let mut summary = Summary::default();
    let mut in_function = vec![false; program.rom.len()];
    for (f, (text, how)) in code.functions.iter().zip(&texts) {
        if *how == 2 {
            summary.kept += 1;
            continue;
        }
        summary.functions += 1;
        summary.plain += how;
        summary.raw += text.matches("RAW(").count();
        summary.code += f.end - f.at;
        in_function[f.at..f.end].fill(true);
    }
    summary.data = program.rom.len() - summary.code;
    for (at, mode) in &program.seen.ran {
        let region = &program.regions[program.region(*at)];
        let Some(cpu) = region.cpu else { continue };
        let bytes = &program.rom[*at..(*at + 24).min(region.at + region.len)];
        let len = program.cpus[cpu].isa.read(bytes, region.address(*at), *mode, 0).map_or(1, |i| i.len);
        summary.ran += len;
        summary.ran_in_functions += if in_function[*at] { len } else { 0 };
    }

    let failed = |path: &Path, e: std::io::Error| format!("{}: {e}", path.display());
    let save = |name: &str, bytes: &[u8]| {
        let path = out.join(name);
        std::fs::write(&path, bytes).map_err(|e| failed(&path, e))
    };
    let embedded = out.join("data");
    std::fs::create_dir_all(&embedded).map_err(|e| failed(&embedded, e))?;
    save("retro.h", COMMON.as_bytes())?;
    for cpu in &program.cpus {
        save(&format!("{}.h", cpu.isa.name()), cpu.isa.header().as_bytes())?;
    }
    let mut hardware = "/* The names of the console's registers. */\n#pragma once\n".to_owned();
    for (name, place) in program.names {
        let _ = writeln!(hardware, "#define {name} {place}");
    }
    save("hardware.h", hardware.as_bytes())?;
    save(
        "rom.c",
        format!("/* What the ROM is of, and its size. */\n#include \"retro.h\"\n\nROM({console}, 0x{:x});\n", program.rom.len()).as_bytes(),
    )?;
    let mut all = "/* Every function and every array. */\n#pragma once\n#include \"retro.h\"\n\n".to_owned();

    let mut at_function = 0;
    for region in &program.regions {
        let cpu = region.cpu.map(|c| program.cpus[c].isa.name());
        let mut start = String::new();
        if let Some(cpu) = cpu {
            let _ = writeln!(start, "#include \"{cpu}.h\"\n#include \"hardware.h\"");
        }
        let _ = writeln!(
            start,
            "#include \"program.h\"\n\nREGION({}, 0x{:x}, 0x{:x}, 0x{:x}, {});",
            region.name,
            region.at,
            region.len,
            region.base,
            cpu.unwrap_or("none")
        );
        let mut text = start.clone();
        let mut part = 0;
        let mut at = region.at;
        let end = region.at + region.len;
        while at < end {
            while code.functions.get(at_function).is_some_and(|f| f.at < at) {
                at_function += 1;
            }
            let next = Some(at_function).filter(|i| code.functions.get(*i).is_some_and(|f| f.at < end));
            let until = next.map_or(end, |i| code.functions[i].at);
            if at < until {
                data(program, region, at, until, &mut text, &mut all, &embedded).map_err(|e| failed(&embedded, e))?;
                at = until;
            } else if let Some(i) = next {
                let f = &code.functions[i];
                let _ = writeln!(text, "\n{}", texts[i].0.trim_end());
                let _ = writeln!(all, "void {}(void);", f.name);
                at = f.end;
                at_function = i + 1;
            }
            if text.len() > FILE && at < end {
                save(&format!("{}_{part}.c", region.name), text.as_bytes())?;
                part += 1;
                text.clone_from(&start);
            }
        }
        let name = if part == 0 { format!("{}.c", region.name) } else { format!("{}_{part}.c", region.name) };
        save(&name, text.as_bytes())?;
    }
    save("program.h", all.as_bytes())?;
    Ok(summary)
}

/// The bytes from one place to another that are no code.
fn data(
    program: &Program,
    region: &Region,
    from: usize,
    to: usize,
    text: &mut String,
    all: &mut String,
    embedded: &Path,
) -> std::io::Result<()> {
    let rom = &program.rom;
    // Room at the end of the region: one value, over and over.
    let last = rom[to - 1];
    let run = rom[from..to].iter().rev().take_while(|b| **b == last).count();
    let ends = to == region.at + region.len;
    let free = if region.cpu.is_some() && matches!(last, 0 | 0xff) && (ends && run >= 16 || last == 0xff && run >= 256) { run } else { 0 };
    let end = to - free;
    if from < end {
        let name = program.name("data", from);
        let address = region.address(from);
        let bytes = &rom[from..end];
        let _ = writeln!(all, "extern const uint8_t {name}[{}];", bytes.len());
        let _ = writeln!(text, "\nAT(0x{address:04x}, {}) const uint8_t {name}[{}] = {{", bytes.len(), bytes.len());
        if bytes.len() >= EMBEDDED {
            std::fs::write(embedded.join(format!("{name}.bin")), bytes)?;
            let _ = writeln!(text, "#embed \"data/{name}.bin\"");
        } else {
            for row in bytes.chunks(16) {
                text.push_str("    ");
                for b in row {
                    let _ = write!(text, "0x{b:02x}, ");
                }
                text.pop();
                text.push('\n');
            }
        }
        text.push_str("};\n");
    }
    if free > 0 {
        let _ = writeln!(text, "\nAT(0x{:04x}, {free}) FREE({}, 0x{last:02x});", region.address(end), program.name("free", end));
    }
    Ok(())
}

/// Builds the ROM of the C in a folder.
pub fn rebuild(from: &Path, cpus: &[&'static Table]) -> Result<(read::Source, Vec<u8>, place::Report), String> {
    let source = read::read(from, cpus)?;
    let (rom, report) = place::build(&source, cpus).map_err(|errors| errors.join("\n"))?;
    Ok((source, rom, report))
}
