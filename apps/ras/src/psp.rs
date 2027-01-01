//! `ras info` and `ras run` of a `PlayStation Portable`'s firmware: a folder of decrypted modules.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Result, anyhow, bail};
use ra_asm_pe::psp_firmware::{Firmware, Purpose, System, Target};
use serde_json::json;

/// The firmware in `folder`, if it holds one. A folder whose version file does not read is an
/// error the caller shows.
pub(crate) fn firmware(folder: &Path) -> Option<Result<Firmware>> {
    folder.is_dir().then(|| Firmware::open(folder).transpose()).flatten()
}

/// What `ras run` was asked for.
pub(crate) struct Run<'a> {
    pub frames: Option<u64>,
    pub frame_dir: Option<&'a Path>,
    pub wav: Option<&'a Path>,
    pub pads: &'a [String],
    /// Where the console keeps its flash (`flash.bin`) and its memory stick (`stick.bin`), which
    /// has the files of the folder `stick` there on it when it is new.
    pub files: Option<&'a Path>,
}

/// Where a console keeps its things in the folder of `--files`; nowhere without one.
pub(crate) fn places(files: Option<&Path>) -> Result<ra_asm_platform::psp::console::Places> {
    use ra_asm_platform::psp::console::Places;
    let Some(files) = files else { return Ok(Places::default()) };
    std::fs::create_dir_all(files)?;
    let on_stick = Some(files.join("stick")).filter(|folder| folder.is_dir());
    Ok(Places { flash: Some(files.join("flash.bin")), stick: Some(files.join("stick.bin")), on_stick })
}

/// Starts the firmware in `folder` for its menu, on the whole console.
pub(crate) fn run(folder: &Path, options: &Run<'_>) -> Result<()> {
    use ra_asm_platform::play::Whole;
    use ra_asm_platform::psp::console::Console;
    let mut console = Console::open(folder, places(options.files)?).map_err(anyhow::Error::msg)?;
    play(&mut console, "PSP", options)?;
    if let Some((at, word)) = console.machine.core.unknown {
        bail!("met an instruction that is not modelled: {word:08x} at {at:08x}");
    }
    console.save().map_err(anyhow::Error::msg)
}

/// Runs a whole console in a window, or without one for a number of frames.
pub(crate) fn play(console: &mut dyn ra_asm_platform::play::Whole, title: &str, options: &Run<'_>) -> Result<()> {
    use ra_asm_platform::play::{Quiet, quiet, windowed};
    let Some(frames) = options.frames else {
        return windowed(console, title).map_err(|error| anyhow!(error));
    };
    let mut pads = options.pads.iter().map(|entry| crate::ps2::pad(entry).map(|(at, state)| (at, 0, state))).collect::<Result<Vec<_>>>()?;
    pads.sort_by_key(|(at, ..)| *at);
    let started = std::time::Instant::now();
    let done =
        quiet(console, &Quiet { frames, pads: &pads, pictures: options.frame_dir, sound: options.wav }).map_err(anyhow::Error::msg)?;
    let took = started.elapsed().as_secs_f64();
    println!("{done} frames in {took:.1} s; the last is {:016x}", console.picture().checksum());
    Ok(())
}

/// The imports of a system by how they end up: jumps, system calls, absent ones the module can do
/// without, and the rest.
fn bound(system: &System) -> (usize, usize, usize, usize) {
    system.links.iter().fold((0, 0, 0, 0), |(jumps, calls, weak, open), l| match l.target {
        Some(Target::Jump(_) | Target::Data(_)) => (jumps + 1, calls, weak, open),
        Some(Target::Call(_)) => (jumps, calls + 1, weak, open),
        None if l.weak => (jumps, calls, weak + 1, open),
        None => (jumps, calls, weak, open + 1),
    })
}

pub(crate) fn info(firmware: &Firmware, as_json: bool) -> Result<()> {
    let mut starts = Vec::new();
    for model in firmware.models() {
        for purpose in Purpose::ALL {
            if let Some(system) = firmware.load(model, purpose)? {
                starts.push((model, purpose, system));
            }
        }
    }
    if as_json {
        let start = |(model, purpose, system): &(u8, Purpose, System)| {
            let (jumps, calls, weak, open) = bound(system);
            json!({
                "model": model,
                "purpose": purpose.name(),
                "modules": system.modules.iter().map(|m| json!({
                    "path": m.path,
                    "name": m.prx().map(|p| &p.name),
                    "user": m.user,
                    "start": m.range.0,
                    "end": m.range.1,
                })).collect::<Vec<_>>(),
                "missing": system.missing,
                "imports": { "jumps": jumps, "system_calls": calls, "optional": weak, "unbound": open },
            })
        };
        let info = json!({
            "path": firmware.root.display().to_string(),
            "format": "psp-firmware",
            "machine": "allegrex",
            "platform": "psp",
            "psp_firmware": {
                "version": firmware.revision.name,
                "number": firmware.revision.number,
                "models": firmware.models(),
                "starts": starts.iter().map(start).collect::<Vec<_>>(),
            },
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         PSP firmware");
    println!("platform       psp");
    println!("version        {} ({:#010x})", firmware.revision.name, firmware.revision.number);
    println!();
    println!("model  starts for  modules  kernel ends  user ends   jumps   calls  optional  unbound  missing");
    for (model, purpose, system) in &starts {
        let end = |user| system.modules.iter().filter(|m| m.user == user).map(|m| m.range.1).max();
        let end = |user| end(user).map_or_else(|| "-".to_owned(), |e| format!("{e:#010x}"));
        let (jumps, calls, weak, open) = bound(system);
        println!(
            "{model:>5}  {:<10}  {:>7}  {:>11}  {:>9}  {jumps:>5}  {calls:>6}  {weak:>8}  {open:>7}  {:>7}",
            purpose.name(),
            system.modules.len(),
            end(false),
            end(true),
            system.missing.len()
        );
    }
    let Some((_, purpose, system)) = starts.first() else { return Ok(()) };
    println!();
    println!("the modules of the first model's {}:", purpose.name());
    for m in &system.modules {
        println!("  {:#010x}..{:#010x}  {}", m.range.0, m.range.1, m.path);
    }
    for path in &system.missing {
        println!("  no file                 {path}");
    }
    let mut open: BTreeMap<(&str, &str), usize> = BTreeMap::new();
    for l in system.links.iter().filter(|l| l.target.is_none() && !l.weak) {
        *open.entry((&system.modules[l.module].path, &l.library)).or_default() += 1;
    }
    for ((module, library), count) in open {
        println!("warning: {module} imports {count} functions of {library}, which nothing loaded exports");
    }
    for m in &system.modules {
        for warning in &m.image.warnings {
            println!("warning: {}: {warning}", m.path);
        }
    }
    Ok(())
}
