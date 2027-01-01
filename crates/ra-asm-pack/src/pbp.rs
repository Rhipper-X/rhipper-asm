//! The PSP's `EBOOT.PBP`: a container of eight named parts. The file is a 40-byte header (the
//! identifier, a version and the offset of each part) and the parts one after the other in a fixed
//! order; a part's size is the way to the next offset, and a part that is not there has none.
//!
//! The parts are bytes to this module; it reads none of them. Only plain containers are made and
//! taken apart: a `DATA.PSP` in the encrypted form is refused both ways, and nothing here signs.

use anyhow::{Context, Result, ensure};

/// The identifier at the start of the file.
pub const MAGIC: [u8; 4] = *b"\0PBP";
/// The version every container carries.
pub const VERSION: u32 = 0x0001_0000;
/// The size of the header: the first part starts here.
pub const HEADER_SIZE: usize = 0x28;
/// The names of the parts, in the order they are in the file.
pub const NAMES: [&str; 8] = ["PARAM.SFO", "ICON0.PNG", "ICON1.PMF", "PIC0.PNG", "PIC1.PNG", "SND0.AT3", "DATA.PSP", "DATA.PSAR"];

/// The index of the program among the parts.
const DATA_PSP: usize = 6;
/// What an encrypted program starts with.
const ENCRYPTED: &[u8] = b"~PSP";

/// A container: its version and its parts, in the order of [`NAMES`]. An empty part is one the
/// container does not have.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pbp {
    pub version: u32,
    pub parts: [Vec<u8>; 8],
}

impl Default for Pbp {
    fn default() -> Self {
        Self { version: VERSION, parts: Default::default() }
    }
}

impl Pbp {
    /// The part named `name`; `None` for a name no part has.
    pub fn part(&self, name: &str) -> Option<&[u8]> {
        NAMES.iter().position(|n| *n == name).map(|n| self.parts[n].as_slice())
    }

    /// Sets the part named `name`.
    pub fn set(&mut self, name: &str, bytes: Vec<u8>) -> Result<()> {
        let n = NAMES.iter().position(|n| *n == name).with_context(|| format!("a container has no part named {name:?}"))?;
        self.parts[n] = bytes;
        Ok(())
    }
}

fn plain(program: &[u8]) -> Result<()> {
    ensure!(
        !program.starts_with(ENCRYPTED),
        "the DATA.PSP is an encrypted program; only a plain one goes into or comes out of a container here"
    );
    Ok(())
}

/// The `EBOOT.PBP` file of `pbp`.
pub fn pack(pbp: &Pbp) -> Result<Vec<u8>> {
    plain(&pbp.parts[DATA_PSP])?;
    let total = HEADER_SIZE as u64 + pbp.parts.iter().map(|part| part.len() as u64).sum::<u64>();
    ensure!(
        u32::try_from(total).is_ok(),
        "the parts are {total:#x} bytes with the header, more than the {:#x} its offsets can say",
        u32::MAX
    );
    let mut out = Vec::with_capacity(total as usize);
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&pbp.version.to_le_bytes());
    let mut at = HEADER_SIZE as u32;
    for part in &pbp.parts {
        out.extend_from_slice(&at.to_le_bytes());
        at += part.len() as u32;
    }
    for part in &pbp.parts {
        out.extend_from_slice(part);
    }
    Ok(out)
}

/// Takes the `EBOOT.PBP` file `file` apart: the inverse of [`pack`].
pub fn unpack(file: &[u8]) -> Result<Pbp> {
    ensure!(file.len() >= HEADER_SIZE, "the file's {:#x} bytes are less than a container's {HEADER_SIZE:#x}-byte header", file.len());
    ensure!(file[..4] == MAGIC, "the identifier at offset 0x0 is {:02x?}, not a container's 00 50 42 50", &file[..4]);
    let word = |at: usize| u32::from_le_bytes([file[at], file[at + 1], file[at + 2], file[at + 3]]);
    let mut offsets: Vec<usize> = (0..NAMES.len()).map(|n| word(8 + 4 * n) as usize).collect();
    offsets.push(file.len());
    ensure!(offsets[0] == HEADER_SIZE, "the first part is at offset {:#x}, not straight after the header at {HEADER_SIZE:#x}", offsets[0]);
    let mut pbp = Pbp { version: word(4), ..Pbp::default() };
    for (n, name) in NAMES.iter().enumerate() {
        let (from, to) = (offsets[n], offsets[n + 1]);
        ensure!(from <= to && to <= file.len(), "the part {name} is from offset {from:#x} to {to:#x} of a file of {:#x} bytes", file.len());
        pbp.parts[n] = file[from..to].to_vec();
    }
    plain(&pbp.parts[DATA_PSP])?;
    Ok(pbp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture;

    /// A container of a fixture program and two small parts that stand for the others.
    fn container() -> Pbp {
        let mut pbp = Pbp::default();
        pbp.set("PARAM.SFO", b"\0PSF not a real one".to_vec()).unwrap();
        pbp.set("ICON0.PNG", vec![0x89, b'P', b'N', b'G']).unwrap();
        pbp.set("DATA.PSP", fixture("psp/hello.prx")).unwrap();
        pbp
    }

    #[test]
    fn a_container_of_the_fixture_program_comes_apart_and_packs_to_the_same_bytes() {
        let pbp = container();
        let file = pack(&pbp).unwrap();
        assert_eq!(&file[..8], b"\0PBP\0\0\x01\0");
        // The parts that are not there share the offset of the next one.
        let offset = |n: usize| u32::from_le_bytes(file[8 + 4 * n..12 + 4 * n].try_into().unwrap());
        assert_eq!((offset(0), offset(1), offset(2), offset(6)), (0x28, 0x28 + 19, 0x28 + 23, 0x28 + 23));
        assert_eq!(offset(7) as usize, file.len());
        let back = unpack(&file).unwrap();
        assert_eq!(back, pbp);
        assert_eq!(back.part("DATA.PSP"), Some(&fixture("psp/hello.prx")[..]));
        assert_eq!(back.part("DATA.PSAR"), Some(&[][..]));
        assert_eq!(pack(&back).unwrap(), file);
    }

    #[test]
    fn an_encrypted_program_is_refused_both_ways() {
        let mut pbp = container();
        pbp.set("DATA.PSP", b"~PSP and the rest".to_vec()).unwrap();
        assert!(pack(&pbp).unwrap_err().to_string().contains("encrypted"));
        // The same container, made by hand.
        let mut file = pack(&container()).unwrap();
        let at = u32::from_le_bytes(file[0x20..0x24].try_into().unwrap()) as usize;
        file[at..at + 4].copy_from_slice(b"~PSP");
        assert!(unpack(&file).unwrap_err().to_string().contains("encrypted"));
    }

    #[test]
    fn a_file_that_is_cut_or_out_of_order_is_refused() {
        let file = pack(&container()).unwrap();
        assert!(unpack(&file[..0x20]).unwrap_err().to_string().contains("0x28"));
        let mut swapped = file.clone();
        swapped[0x0c..0x10].copy_from_slice(&0xffff_u32.to_le_bytes());
        assert!(unpack(&swapped).unwrap_err().to_string().contains("ICON0.PNG"));
        let mut late = file;
        late[0x08..0x0c].copy_from_slice(&0x2c_u32.to_le_bytes());
        assert!(unpack(&late).unwrap_err().to_string().contains("0x2c"));
        assert!(unpack(b"\x7fELF and more bytes than a header is, to get to the identifier").is_err());
        assert!(Pbp::default().set("EBOOT.BIN", Vec::new()).is_err());
    }
}
