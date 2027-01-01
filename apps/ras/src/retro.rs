//! `ras info`, `run`, `decompile` and `rebuild` of the ROMs of the 8- and 16-bit consoles and the
//! older handhelds.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use ra_asm_retro::{Beside, Console, Machine, code, console, console_of, explore};
use serde_json::json;

use crate::psp::{Run, play};

/// How many pictures a ROM is run for to see its code: a minute.
const EXPLORED: u64 = 3600;

/// The console the file is a ROM of.
pub(crate) fn rom(path: &Path) -> Option<&'static Console> {
    path.is_file().then(|| console_of(path)).flatten()
}

pub(crate) fn is_c(from: &Path) -> bool {
    code::read::is_source(from)
}

pub(crate) fn open(console: &Console, path: &Path, bios: Option<&Path>, save: Option<Vec<u8>>) -> Result<(Box<dyn Machine>, usize)> {
    let read = |path: &Path| std::fs::read(path).with_context(|| format!("cannot read {}", path.display()));
    let rom = read(path)?;
    let size = rom.len();
    let beside = Beside { bios: bios.map(read).transpose()?, save };
    let machine = (console.open)(rom, beside).map_err(|e| anyhow!("{}: {e}", path.display()))?;
    Ok((machine, size))
}

pub(crate) fn info(console: &Console, path: &Path, as_json: bool) -> Result<()> {
    let (machine, size) = open(console, path, None, None)?;
    let about = machine.about();
    if as_json {
        let about: serde_json::Map<String, serde_json::Value> = about.into_iter().map(|(k, v)| (k.replace(' ', "_"), json!(v))).collect();
        let info = json!({ "path": path.display().to_string(), "format": "rom", "platform": console.name, "size": size, "rom": about });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         {} ROM", console.title);
    println!("platform       {}", console.name);
    println!("size           {size:#x}");
    for (what, value) in about {
        println!("{what:<14} {value}");
    }
    Ok(())
}

/// Runs a ROM. What its cartridge keeps is `<name>.sav` in the folder of `--files`.
pub(crate) fn run(console: &Console, path: &Path, bios: Option<&Path>, options: &Run<'_>) -> Result<()> {
    let kept: Option<PathBuf> = options.files.map(|folder| folder.join(path.file_stem().unwrap_or_default()).with_extension("sav"));
    let save = kept.as_ref().and_then(|path| std::fs::read(path).ok());
    let (mut machine, _) = open(console, path, bios, save)?;
    play(&mut *machine, console.title, options)?;
    if let (Some(path), Some(save)) = (kept, machine.kept()) {
        std::fs::create_dir_all(options.files.unwrap_or(Path::new(".")))?;
        std::fs::write(&path, save).with_context(|| format!("cannot write {}", path.display()))?;
    }
    Ok(())
}

pub(crate) fn decompile(console: &Console, path: &Path, bios: Option<&Path>, out: &Path) -> Result<()> {
    let (mut machine, size) = open(console, path, bios, None)?;
    explore(&mut *machine, size, EXPLORED);
    let program = machine.program();
    let s = code::decompile(&program, console.name, out).map_err(|e| anyhow!(e))?;
    let (_, rebuilt, _) = code::rebuild(out, &(console.cpus)()).map_err(|e| anyhow!("the C does not read back:\n{e}"))?;
    ensure!(rebuilt == program.rom, "the C does not give the ROM back: byte {:#x} differs", differs(&rebuilt, &program.rom));
    println!("{} functions, {} bytes of code and {} of data; built again it is the same ROM", s.functions, s.code, s.data);
    println!("{} of the {} bytes of code that ran are in functions", s.ran_in_functions, s.ran);
    if s.plain + s.kept + s.raw > 0 {
        println!("{} functions are written with gotos alone, {} stay bytes, {} statements are bytes", s.plain, s.kept, s.raw);
    }
    Ok(())
}

fn differs(one: &[u8], other: &[u8]) -> usize {
    one.iter().zip(other).position(|(a, b)| a != b).unwrap_or(one.len().min(other.len()))
}

pub(crate) fn rebuild(from: &Path, original: &Path, out: &Path) -> Result<()> {
    let source = std::fs::read_to_string(from.join("rom.c"))?;
    let name = source.split("ROM(").nth(1).and_then(|rest| rest.split(',').next()).unwrap_or_default().trim();
    let console = console(name).with_context(|| format!("there is no console `{name}`"))?;
    let (_, mut rom, report) = code::rebuild(from, &(console.cpus)()).map_err(|e| anyhow!(e))?;
    let was = std::fs::read(original).with_context(|| format!("cannot read {}", original.display()))?;
    let same = rom == was;
    if !same {
        // The ROM's own checksum is only touched where it was right before.
        let mut mended = was.clone();
        (console.mend)(&mut mended);
        if mended == was {
            (console.mend)(&mut rom);
        }
    }
    for (name, at) in &report.moved {
        println!("{name} grew and is at {at:#06x} now");
    }
    let changed = rom.iter().zip(&was).filter(|(a, b)| a != b).count() + rom.len().abs_diff(was.len());
    println!("{} functions; {}", report.functions, if same { "the same ROM".to_owned() } else { format!("{changed} bytes differ") });
    std::fs::write(out, rom).with_context(|| format!("cannot write {}", out.display()))
}
