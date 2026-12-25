//! `ras disc`: a PlayStation disc with another executable in the place of the one it boots, as a
//! raw image and its cue sheet. Every other sector is the disc's own; those of the program get
//! their checksum and their error correction anew, as a drive looks at both.

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use ra_asm_platform::disc::{Cooked, DATA, Disc, RAW, msf};
use ra_asm_platform::iso::Iso;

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

/// Makes the checksum (EDC) and the error correction (ECC) of a mode 2, form 1 sector.
fn seal(raw: &mut [u8]) {
    debug_assert_eq!(raw.len(), RAW);
    let mut edc = 0u32;
    for &byte in &raw[16..2072] {
        edc ^= u32::from(byte);
        for _ in 0..8 {
            edc = if edc & 1 != 0 { (edc >> 1) ^ 0xd801_8001 } else { edc >> 1 };
        }
    }
    raw[2072..2076].copy_from_slice(&edc.to_le_bytes());
    // The address does not count in this mode.
    let header: [u8; 4] = [raw[12], raw[13], raw[14], raw[15]];
    raw[12..16].fill(0);
    parity(raw, 86, 24, 2, 86, 2076);
    parity(raw, 52, 43, 86, 88, 2248);
    raw[12..16].copy_from_slice(&header);
}

/// One of the two parities over the sector from its header on: `major` codes of `minor` bytes.
fn parity(raw: &mut [u8], major: usize, minor: usize, mult: usize, step: usize, to: usize) {
    let twice = |v: u8| (v << 1) ^ if v & 0x80 != 0 { 0x1d } else { 0 };
    let mut undo = [0u8; 256];
    for v in 0..=255u8 {
        undo[usize::from(v ^ twice(v))] = v;
    }
    let size = major * minor;
    for code in 0..major {
        let mut at = (code >> 1) * mult + (code & 1);
        let (mut a, mut b) = (0u8, 0u8);
        for _ in 0..minor {
            let byte = raw[12 + at];
            at += step;
            if at >= size {
                at -= size;
            }
            a = twice(a ^ byte);
            b ^= byte;
        }
        a = undo[usize::from(twice(a) ^ b)];
        raw[to + code] = a;
        raw[to + code + major] = a ^ b;
    }
}

/// Whether a sector has the checksum and the correction this makes for it.
#[cfg(test)]
fn sealed(raw: &[u8]) -> bool {
    let mut again = raw.to_vec();
    seal(&mut again);
    again == raw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sector_of_zeros_has_no_correction() {
        assert!(sealed(&vec![0; RAW]));
    }

    #[test]
    fn a_changed_byte_shows() {
        let mut raw = ra_asm_platform::disc::made(20);
        seal(&mut raw);
        assert!(sealed(&raw));
        raw[100] ^= 1;
        assert!(!sealed(&raw));
    }

    #[test]
    fn both_parities_are_codes_of_the_sector() {
        let mut raw = ra_asm_platform::disc::made(20);
        for (n, byte) in raw[24..2072].iter_mut().enumerate() {
            *byte = (n * 7 + n / 256) as u8;
        }
        seal(&mut raw);
        // Each P code with its two parity bytes sums to nothing.
        raw[12..16].fill(0);
        for code in 0..86 {
            let sum = (0..26).fold(0, |sum, n| sum ^ raw[12 + code + 86 * n]);
            assert_eq!(sum, 0, "the code {code}");
        }
    }
}
