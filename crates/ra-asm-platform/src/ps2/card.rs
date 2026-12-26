//! A memory card of eight megabytes: its flash as a file holds it, pages of 512 bytes with their
//! check bytes behind each, and what it answers over the port of the pads.
//!
//! The file is the one other programs for these cards use too. A new card is formatted, as the
//! console's own browser would do it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::Path;

/// A page with its spare bytes, the pages of the card, and those erased at once.
const PAGE: usize = 528;
const PAGES: usize = 0x4000;
const BLOCK: usize = 16;

/// A cluster is two pages.
const CLUSTERS: u32 = 8192;
/// The cluster that names those of the allocation table, the table's first, and the data's first
/// and last.
const INDIRECT: u32 = 8;
const TABLE: u32 = 9;
const DATA: u32 = 41;
const DATA_END: u32 = 8135;

pub struct Card {
    file: Option<File>,
    flash: Vec<u8>,
    /// The byte the next piece of a page is at.
    at: usize,
    /// What it ends an answer with.
    end: u8,
}

impl Card {
    /// The card in the file at `path`, a new one if there is none.
    pub fn open(path: &Path) -> io::Result<Self> {
        if let Some(folder) = path.parent() {
            fs::create_dir_all(folder)?;
        }
        let mut file = OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path)?;
        let mut flash = Vec::new();
        file.read_to_end(&mut flash)?;
        if flash.is_empty() {
            flash = formatted();
            file.write_all(&flash)?;
        }
        if flash.len() != PAGES * PAGE {
            return Err(io::Error::new(io::ErrorKind::InvalidData, format!("{} is no memory card of 8 MB", path.display())));
        }
        Ok(Self { file: Some(file), ..Self::with(flash) })
    }

    fn with(flash: Vec<u8>) -> Self {
        Self { file: None, flash, at: 0, end: 0x55 }
    }

    fn write(&mut self, at: usize, bytes: &[u8]) {
        let Some(place) = self.flash.get_mut(at..at + bytes.len()) else { return };
        if place == bytes {
            return;
        }
        place.copy_from_slice(bytes);
        if let Some(file) = &mut self.file
            && let Err(error) = file.seek(SeekFrom::Start(at as u64)).and_then(|_| file.write_all(bytes))
        {
            eprintln!("the memory card's file could not be written: {error}");
        }
    }

    /// The card's bytes to a command's, which start with the card's own address.
    pub(super) fn answer(&mut self, sent: &[u8]) -> Vec<u8> {
        let byte = |n: usize| sent.get(n).copied().unwrap_or(0);
        let sum = |bytes: &[u8]| bytes.iter().fold(0, |all, byte| all ^ byte);
        // Most answers are only that it heard, at their end.
        let heard = |length: usize, end: u8| [vec![0; length - 2], vec![0x2b, end]].concat();
        let end = self.end;
        match byte(1) {
            // Is there a card; the end of a write; of a transfer.
            0x11 | 0x12 | 0x81 => heard(4, end),
            // The page to erase from, to write or to read.
            0x21..=0x23 => {
                self.at = u32::from_le_bytes([byte(2), byte(3), byte(4), byte(5)]) as usize * PAGE;
                heard(9, end)
            }
            0x26 => {
                let mut out = vec![0, 0, 0x2b];
                out.extend(512u16.to_le_bytes());
                out.extend((BLOCK as u16).to_le_bytes());
                out.extend((PAGES as u32).to_le_bytes());
                out.extend([sum(&out[3..]), end]);
                out
            }
            0x27 => {
                self.end = byte(2);
                heard(5, self.end)
            }
            0x28 => vec![0, 0, 0x2b, end, end],
            0x42 => {
                let length = usize::from(byte(2));
                let data = sent.get(3..3 + length).unwrap_or_default().to_vec();
                self.write(self.at, &data);
                self.at += length;
                [vec![0, 0, 0, 0x2b], vec![0; length], vec![sum(&data), end]].concat()
            }
            0x43 => {
                let length = usize::from(byte(2));
                let mut data = self.flash.get(self.at..self.at + length).unwrap_or_default().to_vec();
                data.resize(length, 0xff);
                self.at += length;
                let check = sum(&data);
                [vec![0, 0, 0, 0x2b], data, vec![check, end]].concat()
            }
            0x82 => {
                let from = self.at / PAGE / BLOCK * BLOCK * PAGE;
                self.write(from, &[0xff; BLOCK * PAGE]);
                heard(4, end)
            }
            // The two sides show each other that they are what they say: the drive's processor
            // takes the card at its word.
            0xf0 => match byte(2) {
                0x01 | 0x02 | 0x04 | 0x0f | 0x11 | 0x13 => {
                    let check = sum(sent.get(3..11).unwrap_or_default());
                    [vec![0, 0, 0, 0x2b], vec![0; 8], vec![check, end]].concat()
                }
                0x06 | 0x07 | 0x0b => heard(14, end),
                _ => heard(5, end),
            },
            0xf3 => {
                self.end = 0x55;
                heard(5, self.end)
            }
            0xbf | 0xf7 => heard(5, end),
            _ => vec![0xff; sent.len()],
        }
    }
}

/// The three check bytes of 128: the parity of the bits by their column, and of the bytes by the
/// bits of their place.
fn check(bytes: &[u8]) -> [u8; 3] {
    let odd = |byte: u8| byte.count_ones() & 1 != 0;
    let (mut columns, mut apart, mut place) = (0x77, 0x7f, 0x7f);
    for (n, byte) in (0u8..).zip(bytes) {
        for (bit, mask) in [0x55, 0x33, 0x0f, 0, 0xaa, 0xcc, 0xf0].into_iter().enumerate() {
            columns ^= u8::from(odd(byte & mask)) << bit;
        }
        if odd(*byte) {
            apart ^= !n;
            place ^= n;
        }
    }
    [columns, apart & 0x7f, place]
}

/// The flash of a card with nothing on it.
fn formatted() -> Vec<u8> {
    let mut flash = vec![0xff; PAGES * PAGE];
    let mut put = |cluster: u32, bytes: &[u8]| {
        for (n, data) in bytes.as_chunks::<512>().0.iter().enumerate() {
            let page = &mut flash[(2 * cluster as usize + n) * PAGE..][..PAGE];
            page.fill(0);
            page[..512].copy_from_slice(data);
            for (part, bytes) in data.as_chunks::<128>().0.iter().enumerate() {
                page[512 + 3 * part..][..3].copy_from_slice(&check(bytes));
            }
        }
    };
    let words = |words: &[u32]| words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>();

    let mut first = vec![0; 1024];
    first[..0x1c].copy_from_slice(b"Sony PS2 Memory Card Format ");
    first[0x1c..0x23].copy_from_slice(b"1.2.0.0");
    // A page's bytes, a cluster's pages, a block's.
    first[0x28..0x30].copy_from_slice(&words(&[512 | 2 << 16, BLOCK as u32 | 0xff00 << 16]));
    // The root directory is the data's first cluster; the last two blocks are for a write that is
    // cut off.
    first[0x30..0x48].copy_from_slice(&words(&[CLUSTERS, DATA, DATA_END, 0, CLUSTERS / 8 - 1, CLUSTERS / 8 - 2]));
    first[0x50..0x54].copy_from_slice(&words(&[INDIRECT]));
    // No bad block.
    first[0xd0..0x150].fill(0xff);
    first[0x150..0x152].copy_from_slice(&[2, 0x2b]);
    put(0, &first);

    let table: Vec<u32> = (0..256).map(|n| if n < 32 { TABLE + n } else { u32::MAX }).collect();
    put(INDIRECT, &words(&table));
    for n in 0..32 {
        // Every cluster free but the root's, which has no next one.
        let of: Vec<u32> = (0..256).map(|k| if n == 0 && k == 0 { u32::MAX } else { 0x7fff_ffff }).collect();
        put(TABLE + n, &words(&of));
    }

    let mut root = vec![0; 1024];
    let made = [0, 0, 0, 0, 1, 1, 0xd0, 7];
    for (entry, (mode, length, name)) in [(0x8427, 2, &b"."[..]), (0xa426, 0, b"..")].into_iter().enumerate() {
        let entry = &mut root[512 * entry..][..512];
        entry[..8].copy_from_slice(&words(&[mode, length]));
        entry[8..16].copy_from_slice(&made);
        entry[24..32].copy_from_slice(&made);
        entry[64..64 + name.len()].copy_from_slice(name);
    }
    put(DATA, &root);
    flash
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(card: &mut Card, command: u8, page: u32) {
        let mut sent = vec![0x81, command];
        sent.extend(page.to_le_bytes());
        sent.extend([0; 3]);
        assert_eq!(card.answer(&sent)[7..], [0x2b, 0x55]);
    }

    #[test]
    fn a_page_comes_back_as_written_until_its_block_is_erased() {
        let mut card = Card::with(vec![0xff; PAGES * PAGE]);
        asked(&mut card, 0x22, 35);
        assert_eq!(card.answer(&[0x81, 0x42, 2, 7, 5, 2, 0, 0]), [0, 0, 0, 0x2b, 0, 0, 2, 0x55]);
        asked(&mut card, 0x23, 35);
        assert_eq!(card.answer(&[0x81, 0x43, 2, 0, 0, 0, 0, 0]), [0, 0, 0, 0x2b, 7, 5, 2, 0x55]);
        asked(&mut card, 0x21, 32);
        card.answer(&[0x81, 0x82, 0, 0]);
        assert_eq!(card.flash[35 * PAGE], 0xff);
    }

    #[test]
    fn it_says_its_size_and_a_new_one_is_formatted() {
        let mut card = Card::with(formatted());
        assert_eq!(card.answer(&[0x81, 0x26])[2..], [0x2b, 0, 2, 0x10, 0, 0, 0x40, 0, 0, 0x52, 0x55]);
        assert!(card.flash.starts_with(b"Sony PS2 Memory Card Format 1.2.0.0"));
        assert_eq!(check(&[0; 128]), [0x77, 0x7f, 0x7f]);
    }
}
