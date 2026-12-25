//! `ras disc`: a PlayStation disc with another executable in the place of the one it boots, as a
//! raw image and its cue sheet. Every other sector is the disc's own; those of the program get
//! their checksum and their error correction anew, as a drive looks at both.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use ra_asm_platform::disc::{Cooked, DATA, Disc, msf};
use ra_asm_platform::iso::Iso;
use ra_asm_platform::sector::seal;

/// Writes the disc at `from` with `program` in the place of its executable to `out` (`.bin`) and
/// its cue sheet beside it, whose path it gives.
pub(crate) fn write(from: &Path, program: &Path, out: &Path) -> Result<PathBuf> {
    let bytes = std::fs::read(program).with_context(|| format!("cannot read {}", program.display()))?;
    ra_asm_format::psx::PsxExe::parse(&bytes).ok().with_context(|| format!("{} is no PlayStation program", program.display()))?;
    let (name, own) = crate::disc_boot::boot_exe(from)?;
    ensure!(bytes.len() == own.len(), "{name} has {} bytes on the disc, and {} has {}", own.len(), program.display(), bytes.len());
    let open = || Disc::open(from).map_err(anyhow::Error::msg);
    let (first, _) = Iso::open(Cooked::new(open()?))
        .ok()
        .and_then(|mut iso| iso.locate(&name))
        .with_context(|| format!("{name} is not on the disc {}", from.display()))?;

    let mut disc = open()?;
    let file = std::fs::File::create(out).with_context(|| format!("cannot write {}", out.display()))?;
    let mut file = std::io::BufWriter::with_capacity(1 << 20, file);
    for lba in 0..disc.sectors() {
        let mut raw = disc.raw(lba).with_context(|| format!("the sector {lba} of {} cannot be read", from.display()))?;
        let part = lba.checked_sub(first).and_then(|n| bytes.chunks(DATA).nth(n as usize));
        if let Some(part) = part {
            ensure!(raw[15] == 2 && raw[18] & 0x20 == 0, "the sector {lba} of the program is not of mode 2, form 1");
            raw[24..24 + part.len()].copy_from_slice(part);
            seal(&mut raw);
        }
        file.write_all(&raw)?;
    }
    file.flush()?;

    let mut cue = format!("FILE \"{}\" BINARY\r\n", out.file_name().unwrap_or_default().to_string_lossy());
    for track in disc.tracks() {
        let [m, s, f] = msf(track.start);
        let kind = if track.audio { "AUDIO" } else { "MODE2/2352" };
        cue += &format!("  TRACK {:02} {kind}\r\n    INDEX 01 {m:02x}:{s:02x}:{f:02x}\r\n", track.number);
    }
    let sheet = out.with_extension("cue");
    std::fs::write(&sheet, cue)?;
    Ok(sheet)
}
