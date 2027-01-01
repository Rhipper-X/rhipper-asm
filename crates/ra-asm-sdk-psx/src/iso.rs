//! The file system of a data disc, ISO 9660, as far as finding and listing files needs: the
//! primary volume descriptor's root directory and the records of a directory's sectors. These
//! functions read sectors a caller already has; [`crate::console`] gets them from the drive.
//!
//! Only the plain level of the format is read: names as the directory records hold them, with
//! their version cut off. The longer names of the extensions (Joliet, Rock Ridge) are not.

/// The sector the primary volume descriptor is in.
pub const VOLUME_SECTOR: u32 = 16;
/// The bytes of a sector.
pub const SECTOR: usize = 2048;

/// What a directory record says of a file or a directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Record {
    /// The first sector of its data.
    pub lba: u32,
    /// The bytes of its data.
    pub size: u32,
    /// Whether it is a directory.
    pub directory: bool,
}

fn word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn record(bytes: &[u8]) -> Record {
    Record { lba: word(&bytes[2..6]), size: word(&bytes[10..14]), directory: bytes[25] & 2 != 0 }
}

/// The root directory, from the sector [`VOLUME_SECTOR`]; `None` when that is no primary volume
/// descriptor.
pub fn root(volume: &[u8]) -> Option<Record> {
    (volume.len() >= 190 && volume[0] == 1 && &volume[1..6] == b"CD001").then(|| record(&volume[156..190]))
}

/// The record at `offset` of a directory's sector, its name, and the offset of the record after
/// it. `None` at the end of the sector's records: a directory's records never cross a sector,
/// and zeros fill the rest.
pub fn at(sector: &[u8], offset: usize) -> Option<(Record, &[u8], usize)> {
    let length = usize::from(*sector.get(offset)?);
    let bytes = sector.get(offset..offset + length)?;
    if length < 34 {
        return None;
    }
    let name = bytes.get(33..33 + usize::from(bytes[32]))?;
    Some((record(bytes), name, offset + length))
}

/// Whether a record's name is one of the two every directory starts with: itself and its parent.
pub fn special(name: &[u8]) -> bool {
    matches!(name, [0 | 1])
}

/// A record's name without its version (`;1`) and without the dot that ends a name with no
/// extension.
pub fn plain(name: &[u8]) -> &[u8] {
    let name = name.iter().position(|&byte| byte == b';').map_or(name, |end| &name[..end]);
    name.strip_suffix(b".").unwrap_or(name)
}

/// Whether a record's name is the name a program asks for, whatever the case of its letters.
pub fn named(name: &[u8], wanted: &str) -> bool {
    !special(name) && plain(name).eq_ignore_ascii_case(wanted.as_bytes())
}

#[cfg(test)]
pub(crate) mod tests {
    extern crate std;

    use std::vec;
    use std::vec::Vec;

    use super::*;

    /// A directory record of `name`.
    pub(crate) fn entry(name: &[u8], lba: u32, size: u32, directory: bool) -> Vec<u8> {
        let length = (33 + name.len() + 1) & !1;
        let mut bytes = vec![0u8; length];
        bytes[0] = length as u8;
        bytes[2..6].copy_from_slice(&lba.to_le_bytes());
        bytes[6..10].copy_from_slice(&lba.to_be_bytes());
        bytes[10..14].copy_from_slice(&size.to_le_bytes());
        bytes[14..18].copy_from_slice(&size.to_be_bytes());
        bytes[25] = if directory { 2 } else { 0 };
        bytes[32] = name.len() as u8;
        bytes[33..33 + name.len()].copy_from_slice(name);
        bytes
    }

    #[test]
    fn a_directory_s_records_are_walked_to_the_zeros() {
        let mut sector = vec![0u8; SECTOR];
        let records = [
            entry(&[0], 20, 2048, true),
            entry(&[1], 20, 2048, true),
            entry(b"DATA.BIN;1", 30, 5000, false),
            entry(b"SUB", 21, 2048, true),
        ];
        let mut offset = 0;
        for bytes in &records {
            sector[offset..offset + bytes.len()].copy_from_slice(bytes);
            offset += bytes.len();
        }
        let mut found = Vec::new();
        let mut offset = 0;
        while let Some((record, name, next)) = at(&sector, offset) {
            if !special(name) {
                found.push((plain(name).to_vec(), record));
            }
            offset = next;
        }
        assert_eq!(
            found,
            [
                (b"DATA.BIN".to_vec(), Record { lba: 30, size: 5000, directory: false }),
                (b"SUB".to_vec(), Record { lba: 21, size: 2048, directory: true })
            ]
        );
        assert!(named(b"DATA.BIN;1", "data.bin"));
        assert!(named(b"README.;1", "README"));
        assert!(!named(&[1], "\u{1}"));
    }

    #[test]
    fn the_root_is_in_the_primary_volume_descriptor() {
        let mut volume = vec![0u8; SECTOR];
        assert_eq!(root(&volume), None);
        volume[0] = 1;
        volume[1..6].copy_from_slice(b"CD001");
        volume[156..190].copy_from_slice(&entry(&[0], 20, 4096, true));
        assert_eq!(root(&volume), Some(Record { lba: 20, size: 4096, directory: true }));
    }
}
