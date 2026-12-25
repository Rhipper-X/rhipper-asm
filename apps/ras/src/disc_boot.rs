//! A PlayStation disc image as the program it boots: the executable `SYSTEM.CNF` names (or
//! `PSX.EXE` on a disc without one), read off the disc's ISO 9660 file system.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use anyhow::Context;
use ra_asm_platform::disc::{Cooked, Disc};
use ra_asm_platform::iso::Iso;

/// The twelve bytes that open every raw 2352-byte sector.
const SYNC: [u8; 12] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];

/// Whether the file at `path` is a disc image: a cue sheet, a CHD, a raw image (it opens with a
/// sector's sync pattern) or a cooked ISO (its sixteenth sector is a primary volume descriptor).
pub(crate) fn is_disc(path: &Path) -> bool {
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("cue") || e.eq_ignore_ascii_case("chd")) {
        return true;
    }
    let Ok(mut file) = File::open(path) else { return false };
    let mut head = [0u8; 12];
    if file.read_exact(&mut head).is_ok() && head == SYNC {
        return true;
    }
    let mut volume = [0u8; 6];
    file.seek(SeekFrom::Start(16 * 2048)).is_ok() && file.read_exact(&mut volume).is_ok() && volume[0] == 1 && &volume[1..] == b"CD001"
}

/// The name and the bytes of the executable the disc at `path` boots.
pub(crate) fn boot_exe(path: &Path) -> anyhow::Result<(String, Vec<u8>)> {
    boot(path).map(|(exe, _)| exe)
}

/// The executable the disc at `path` boots, and the others its file system has, which the
/// first loads as it runs: each once, whatever number of files hold it.
pub(crate) fn programs(path: &Path) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    /// The RAM a program is loaded into, and its header.
    const MOST: u32 = 0x20_0800;
    let (exe, mut iso) = boot(path)?;
    let mut programs = vec![exe];
    for (name, bytes) in iso.files_opening_with(ra_asm_format::psx::MAGIC, MOST) {
        if programs.iter().all(|(_, known)| *known != bytes) {
            programs.push((name, bytes));
        }
    }
    Ok(programs)
}

fn boot(path: &Path) -> anyhow::Result<((String, Vec<u8>), Iso<Cooked>)> {
    let disc = Disc::open(path).map_err(anyhow::Error::msg)?;
    let Ok(mut iso) = Iso::open(Cooked::new(disc)) else {
        anyhow::bail!("{} holds no ISO 9660 file system on its first data track", path.display());
    };
    let name = match iso.file("\\SYSTEM.CNF;1") {
        Some(cnf) => boot_name(&String::from_utf8_lossy(&cnf)).context("SYSTEM.CNF has no BOOT line")?,
        None => "PSX.EXE".to_owned(),
    };
    let bytes = iso.file(&name).with_context(|| format!("{name} is not on the disc {}", path.display()))?;
    Ok(((name, bytes), iso))
}

/// The file the `BOOT` line of a `SYSTEM.CNF` names: `BOOT = cdrom:\SCUS_944.67;1` is `SCUS_944.67`.
fn boot_name(cnf: &str) -> Option<String> {
    cnf.lines().find_map(|line| {
        let (key, value) = line.split_once('=')?;
        if !key.trim().eq_ignore_ascii_case("BOOT") {
            return None;
        }
        let value = value.trim();
        let value = value.split_once(':').map_or(value, |(_, rest)| rest);
        let name = value.trim_start_matches(['\\', '/']).split(';').next()?.trim();
        (!name.is_empty()).then(|| name.to_owned())
    })
}

#[cfg(test)]
mod tests {
    use super::boot_name;

    #[test]
    fn the_boot_line() {
        assert_eq!(boot_name("BOOT = cdrom:\\SCUS_944.67;1\r\nTCB = 4\r\n").as_deref(), Some("SCUS_944.67"));
        assert_eq!(boot_name("boot=cdrom:SLUS_000.01;1").as_deref(), Some("SLUS_000.01"));
        assert_eq!(boot_name("BOOT2 = cdrom0:\\SLES_500.00;1").as_deref(), None);
        assert_eq!(boot_name("TCB = 4").as_deref(), None);
    }
}
