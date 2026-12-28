//! `ras export`: a port as a folder that runs by itself, without the disc, this tool or a
//! compiler: the program and the run's library, and the disc's data taken off it
//! ([`ra_asm_platform::extract`]). The port takes what is in its folder when it is started with no
//! arguments, and keeps the code its runs find there. The source of it all can go along
//! ([`crate::source`]).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_lift::port::{CACHE, DATA};
use ra_asm_platform::disc::Disc;

pub(crate) struct Options<'a> {
    /// The port's program, in the directory `ras port` made.
    pub port: &'a Path,
    pub disc: Option<&'a Path>,
    pub out: &'a Path,
    /// The code the port's runs found (`--entries`' directory beside it).
    pub loaded: Option<&'a Path>,
    /// The discs, programs and ROMs whose source goes along, and the entries the runs found.
    pub source: &'a [PathBuf],
    pub entries: &'a [u64],
}

pub(crate) fn export(options: &Options<'_>) -> Result<PathBuf> {
    let Options { port, disc, out, loaded, source, entries } = *options;
    let from = port.parent().unwrap_or(Path::new("."));
    let name = port.file_name().with_context(|| format!("{} names no program", port.display()))?;
    ensure!(port.is_file(), "there is no port at {}: `ras port` makes one", port.display());
    // A library from before exports would look for no data beside it.
    let library = std::fs::read(from.join(crate::port::LIBRARY)).with_context(|| format!("{} has no library", from.display()))?;
    let map = ra_asm_platform::extract::MAP.as_bytes();
    ensure!(
        library.windows(map.len()).any(|bytes| bytes == map),
        "{} was made by a version of the engine before exports: recompile it, then export it",
        port.display()
    );
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    ensure!(out.canonicalize()? != from.canonicalize()?, "{} is the port's own directory", out.display());

    // Its library is one of the port's build; the import library is for the code it compiles.
    // A PlayStation 2's port has none: the code it compiles is given what it calls.
    let library = Some(port.with_extension("lib")).filter(|library| library.is_file());
    for file in [Some(from.join(crate::port::LIBRARY)), library].into_iter().flatten() {
        let to = out.join(file.file_name().unwrap_or_default());
        std::fs::copy(&file, &to).with_context(|| format!("cannot copy {} to {}", file.display(), to.display()))?;
    }
    let program = out.join(name);
    windowed(port, &program)?;

    // The folders of an earlier export go: files of another disc would stay in them.
    for folder in [DATA, CACHE] {
        let folder = out.join(folder);
        if folder.is_dir() {
            std::fs::remove_dir_all(&folder).with_context(|| format!("cannot replace {}", folder.display()))?;
        }
    }
    // By this folder the program knows it is an export, with a disc in it or not.
    let data = out.join(DATA);
    std::fs::create_dir_all(&data)?;
    if let Some(loaded) = loaded.filter(|dir| dir.is_dir()) {
        copy(loaded, &out.join(CACHE).join("run-loaded"))?;
    }
    if let Some(disc) = disc {
        eprintln!("ra: taking the data off {}", disc.display());
        let (map, done) = ra_asm_platform::extract::extract(disc, &data).map_err(anyhow::Error::msg)?;
        same(disc, &map)?;
        eprintln!("ra: {} files and {} sound tracks, {} MB: every sector is the disc's", done.files, done.sounds, done.bytes >> 20);
    }
    if !source.is_empty() {
        crate::source::write(source, entries, port, out)?;
    }
    eprintln!("ra: exported {}", program.display());
    Ok(program)
}

/// Holds every sector of the folder's disc against the one it was taken off.
fn same(disc: &Path, map: &Path) -> Result<()> {
    let open = |path: &Path| Disc::open(path).map_err(anyhow::Error::msg);
    let sectors = open(disc)?.sectors();
    // A part a thread, each with the two discs opened for itself.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get() as u32 / 2).clamp(1, 8);
    std::thread::scope(|scope| {
        let parts: Vec<_> = (0..threads)
            .map(|n| {
                let part = |n: u32| (u64::from(sectors) * u64::from(n) / u64::from(threads)) as u32;
                scope.spawn(move || -> Result<()> {
                    let (mut one, mut other) = (open(disc)?, open(map)?);
                    match (part(n)..part(n + 1)).find(|&lba| one.raw(lba) != other.raw(lba)) {
                        Some(lba) => bail!("the sector {lba} did not come off the disc as it is on it"),
                        None => Ok(()),
                    }
                })
            })
            .collect();
        parts.into_iter().try_for_each(|part| part.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })
}

/// Copies the program at `from` to `to` as one Windows opens no console for.
fn windowed(from: &Path, to: &Path) -> Result<()> {
    let mut bytes = std::fs::read(from).with_context(|| format!("cannot read {}", from.display()))?;
    let header = bytes.get(0x3c..0x40).map_or(0, |at| u32::from_le_bytes([at[0], at[1], at[2], at[3]]) as usize);
    ensure!(bytes.get(header..header + 4) == Some(b"PE\0\0"), "{} is no program of Windows", from.display());
    let subsystem = bytes.get_mut(header + 24 + 68..header + 24 + 70).context("the program is cut short")?;
    subsystem.copy_from_slice(&2u16.to_le_bytes());
    std::fs::write(to, bytes).with_context(|| format!("cannot write {}", to.display()))?;
    // The code compiled for a port is told from another's by the port's time.
    let time = std::fs::metadata(from)?.modified()?;
    std::fs::File::options().write(true).open(to)?.set_modified(time)?;
    Ok(())
}

fn copy(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), &target).with_context(|| format!("cannot copy {}", entry.path().display()))?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_exported_program_opens_no_console_and_keeps_its_time() {
        let dir = std::env::temp_dir().join(format!("ras-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut program = vec![0u8; 256];
        program[0x3c] = 0x80;
        program[0x80..0x84].copy_from_slice(b"PE\0\0");
        program[0x80 + 24 + 68] = 3;
        std::fs::write(dir.join("a.exe"), &program).unwrap();
        windowed(&dir.join("a.exe"), &dir.join("b.exe")).unwrap();
        program[0x80 + 24 + 68] = 2;
        assert_eq!(std::fs::read(dir.join("b.exe")).unwrap(), program);
        let time = |name: &str| std::fs::metadata(dir.join(name)).unwrap().modified().unwrap();
        assert_eq!(time("a.exe"), time("b.exe"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
