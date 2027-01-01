//! A `PlayStation 2`'s boot ROM and its discs, which run on the whole machine: from the ROM's reset,
//! on both processors, with the disc in the tray. `ras run`, `ras port`, `ras info` and `ras disc`
//! come here for them; every other command reads the one program a disc boots.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_pe::ps2_rom::{Kind, Ps2Rom};
use serde_json::json;

/// The largest ROM there is: a file past it is not read to see what it is.
const MOST: u64 = 0x80_0000;

/// The bytes of the boot ROM at `path`, if it is one.
pub(crate) fn rom(path: &Path) -> Option<Vec<u8>> {
    let size = std::fs::metadata(path).ok()?.len();
    let bytes = (size <= MOST).then(|| std::fs::read(path).ok())??;
    Ps2Rom::is(&bytes).then_some(bytes)
}

/// Whether the disc at `path` is one of this console's.
pub(crate) fn is_disc(path: &Path) -> bool {
    crate::disc_boot::is_disc(path) && crate::disc_boot::is_second(path)
}

/// What the ROM says of itself: the console's version and the day it was made, off its file
/// `ROMVER` (`0230AC20080220`).
struct Version {
    number: String,
    region: &'static str,
    date: String,
}

fn version(rom: &Ps2Rom) -> Option<Version> {
    let file = rom.files.iter().find(|f| f.name == "ROMVER")?;
    let text = String::from_utf8_lossy(rom.read(file));
    let text = text.trim_matches(|c: char| c == '\0' || c.is_whitespace());
    let (number, rest) = text.split_at_checked(4)?;
    let date = rest.get(2..10)?;
    ensure_digits(number)?;
    ensure_digits(date)?;
    Some(Version {
        number: format!("{}.{}", number[..2].trim_start_matches('0'), &number[2..]),
        region: match rest.as_bytes()[0] {
            b'J' => "Japan",
            b'A' => "North America",
            b'E' => "Europe",
            b'H' => "Asia",
            b'C' => "China",
            b'T' | b'X' => "a developer's",
            _ => "unknown",
        },
        date: format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..]),
    })
}

fn ensure_digits(text: &str) -> Option<()> {
    text.bytes().all(|b| b.is_ascii_digit()).then_some(())
}

/// `ras info` of a ROM.
pub(crate) fn info(path: &Path, bytes: Vec<u8>, as_json: bool) -> Result<()> {
    let rom = Ps2Rom::parse(bytes)?;
    let count = |kind: Kind| rom.files.iter().filter(|f| f.kind == kind).count();
    let version = version(&rom);
    if as_json {
        let info = json!({
            "path": path.display().to_string(),
            "format": "ps2-bios",
            "machine": "r5900",
            "platform": "ps2",
            "ps2_bios": {
                "version": version.as_ref().map(|v| &v.number),
                "region": version.as_ref().map(|v| v.region),
                "date": version.as_ref().map(|v| &v.date),
                "files": rom.files.len(),
                "programs": count(Kind::Main),
                "modules": count(Kind::Module),
            },
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         PS2-BIOS");
    println!("platform       ps2");
    if let Some(version) = version {
        println!("version        {}, {}, {}", version.number, version.region, version.date);
    }
    println!("files          {}: {} programs, {} modules", rom.files.len(), count(Kind::Main), count(Kind::Module));
    for file in &rom.files {
        println!("  {:#08x} {:>8}  {}", file.offset, file.size, file.name);
    }
    Ok(())
}

/// The ROM and the disc of a run: `program` is either, the other is given beside it.
fn parts(program: &Path, disc: Option<PathBuf>, bios: Option<&Path>) -> Result<(Vec<u8>, Option<PathBuf>)> {
    let read = |path: &Path| rom(path).with_context(|| format!("{} is no PlayStation 2 boot ROM", path.display()));
    if let Some(bytes) = rom(program) {
        ensure!(bios.is_none(), "{} is a boot ROM itself: --bios is the ROM beside a disc", program.display());
        return Ok((bytes, disc));
    }
    let bios =
        bios.context("a PlayStation 2 disc starts from the console's boot ROM: `ras run DISC --bios ROM`, `ras port ROM --with DISC`")?;
    Ok((read(bios)?, Some(disc.unwrap_or_else(|| program.to_owned()))))
}

/// What `ras run` was asked for.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) struct Run {
    pub disc: Option<PathBuf>,
    pub bios: Option<PathBuf>,
    pub frames: Option<u64>,
    pub frame_dir: Option<PathBuf>,
    pub pads: Vec<String>,
}

/// The state a `--pad` entry gives the first pad, and from which frame.
pub(crate) fn pad(entry: &str) -> Result<(u64, ra_asm_platform::pad::State)> {
    let fields: Vec<&str> = entry.split(':').collect();
    let (frame, buttons) = match fields[..] {
        [frame, buttons] | [frame, "0", buttons] => (frame, buttons),
        _ => bail!("--pad {entry}: not `<frame>:<buttons>`, for the first pad"),
    };
    let frame = frame.parse().with_context(|| format!("--pad {entry}: the frame `{frame}` is no number"))?;
    let state = ra_asm_lift::run::pad(buttons).with_context(|| format!("--pad {entry}: `{buttons}` names a button the pad has not"))?;
    Ok((frame, state))
}

#[cfg(windows)]
pub(crate) fn run(program: &Path, options: Run) -> Result<()> {
    let (rom, disc) = parts(program, options.disc, options.bios.as_deref())?;
    let mut pads = options.pads.iter().map(|entry| pad(entry)).collect::<Result<Vec<_>>>()?;
    pads.sort_by_key(|(frame, _)| *frame);
    let kept = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from).join("rhipper/asm/ps2-code");
    ra_asm_port::ee::whole::run_rom(ra_asm_port::ee::whole::Run {
        rom,
        disc: disc.as_deref(),
        frames: options.frames,
        pictures: options.frame_dir.as_deref(),
        pads: &pads,
        kept: &kept,
    })
}

/// Builds the ROM at `program`, with the disc's programs when there is one, into `out`: a run of
/// `frames` frames with the buttons of `pads` held finds the code.
#[cfg(windows)]
pub(crate) fn port(program: &Path, disc: Option<PathBuf>, out: &Path, name: Option<&str>, frames: u64, pads: &[String]) -> Result<()> {
    let (rom, disc) = parts(program, disc, None)?;
    let own = out.file_stem().map(|stem| stem.to_string_lossy().into_owned());
    let name = name.map(str::to_owned).or(own).context("the port needs a name: --name")?;
    let library = crate::port::library_dir()?;
    let mut press = Vec::new();
    for entry in pads {
        let (frame, state) = pad(entry)?;
        press.push((frame, state.buttons));
    }
    let source = ra_asm_port::ee::whole::Source { rom: &rom, disc: disc.as_deref(), frames, press: &press };
    ra_asm_port::ee::whole::build(&source, out, &name, &library)?;
    println!("{}", out.join(format!("{name}.exe")).display());
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn run(program: &Path, options: Run) -> Result<()> {
    parts(program, options.disc, options.bios.as_deref())?;
    options.pads.iter().try_for_each(|entry| pad(entry).map(|_| ()))?;
    bail!("the PlayStation 2's machine runs on Windows only")
}

#[cfg(not(windows))]
pub(crate) fn port(program: &Path, disc: Option<PathBuf>, _: &Path, _: Option<&str>, _: u64, _: &[String]) -> Result<()> {
    parts(program, disc, None)?;
    bail!("the PlayStation 2's programs are built on Windows only")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A ROM of a `RESET`, its directory and a `ROMVER`.
    fn a_rom() -> Vec<u8> {
        let mut out = vec![0u8; 32];
        for (name, size) in [("RESET", 32u32), ("ROMDIR", 64), ("ROMVER", 16)] {
            let mut entry = [0u8; 16];
            entry[..name.len()].copy_from_slice(name.as_bytes());
            entry[12..].copy_from_slice(&size.to_le_bytes());
            out.extend(entry);
        }
        out.extend([0; 16]);
        out.extend(b"0230AC20080220\n\0");
        out
    }

    #[test]
    fn a_rom_says_its_version() {
        let version = version(&Ps2Rom::parse(a_rom()).unwrap()).unwrap();
        assert_eq!((version.number.as_str(), version.region, version.date.as_str()), ("2.30", "North America", "2008-02-20"));
    }

    #[test]
    fn a_pad_is_the_first_one() {
        assert_eq!(pad("30:cross").unwrap(), pad("30:0:cross").unwrap());
        assert!(pad("30:1:cross").is_err() && pad("x:cross").is_err() && pad("30:what").is_err());
    }
}
