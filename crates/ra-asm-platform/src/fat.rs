//! Makes a FAT volume with files in it, for the disks a console keeps its system or its saves on.

use std::collections::BTreeMap;

const SECTOR: usize = 512;
/// The entries of the root directory, which is not made of clusters.
const ROOT: usize = 512;
const DIRECTORY: u8 = 0x10;
const NAME_PART: u8 = 0x0f;

/// A directory's entries, by name.
#[derive(Default)]
struct Directory<'a>(BTreeMap<&'a str, Node<'a>>);

enum Node<'a> {
    File(&'a [u8]),
    Directory(Directory<'a>),
}

struct Volume<'a> {
    bytes: &'a mut [u8],
    wide: bool,
    table: usize,
    table_sectors: usize,
    data: usize,
    cluster: usize,
    clusters: usize,
    next: usize,
}

/// Formats `volume`, `hidden` sectors from its disk's start, with `cluster` sectors in a cluster,
/// and writes the files, whose paths are parted by slashes; a path that ends with one is an empty
/// directory.
pub fn format<'f>(volume: &mut [u8], hidden: u32, cluster: u32, files: impl Iterator<Item = (&'f str, &'f [u8])>) -> Result<(), String> {
    let sectors = volume.len() / SECTOR;
    let cluster = cluster as usize;
    let root_sectors = ROOT * 32 / SECTOR;
    // The table's size depends on the clusters', which depend on what it leaves: the most it can be.
    let most = sectors / cluster;
    let wide = most >= 4085;
    let table_sectors = (if wide { 2 * (most + 2) } else { (3 * (most + 2)).div_ceil(2) }).div_ceil(SECTOR);
    let data = 1 + 2 * table_sectors + root_sectors;
    let clusters = sectors.checked_sub(data).ok_or("the volume is too small")? / cluster;
    let boot = &mut volume[..SECTOR];
    boot[..11].copy_from_slice(b"\xeb\x3c\x90RHIPPER ");
    boot[11..13].copy_from_slice(&(SECTOR as u16).to_le_bytes());
    boot[13] = cluster as u8;
    boot[14] = 1;
    boot[16] = 2;
    boot[17..19].copy_from_slice(&(ROOT as u16).to_le_bytes());
    if let Ok(short) = u16::try_from(sectors) {
        boot[19..21].copy_from_slice(&short.to_le_bytes());
    } else {
        boot[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    }
    boot[21] = 0xf8;
    boot[22..24].copy_from_slice(&(table_sectors as u16).to_le_bytes());
    boot[24] = 32;
    boot[26] = 16;
    boot[28..32].copy_from_slice(&hidden.to_le_bytes());
    boot[36] = 0x80;
    boot[38] = 0x29;
    boot[43..54].copy_from_slice(b"NO NAME    ");
    boot[54..62].copy_from_slice(if wide { b"FAT16   " } else { b"FAT12   " });
    boot[510..].copy_from_slice(&[0x55, 0xaa]);
    let mut root = Directory::default();
    for (path, bytes) in files {
        let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
        let mut at = &mut root;
        for folder in folders.split('/').filter(|folder| !folder.is_empty()) {
            at = match at.0.entry(folder).or_insert_with(|| Node::Directory(Directory::default())) {
                Node::Directory(directory) => directory,
                Node::File(_) => return Err(format!("{folder} is a file and a directory")),
            };
        }
        if !name.is_empty() {
            at.0.insert(name, Node::File(bytes));
        }
    }
    let mut volume = Volume { bytes: volume, wide, table: 1, table_sectors, data, cluster, clusters, next: 2 };
    volume.link(0, if wide { 0xfff8 } else { 0xff8 });
    volume.link(1, 0xffff);
    let entries = volume.entries(&root, None)?;
    if entries.len() > ROOT * 32 {
        return Err("the root directory has too many entries".to_owned());
    }
    let at = (data - root_sectors) * SECTOR;
    volume.bytes[at..at + entries.len()].copy_from_slice(&entries);
    Ok(())
}

impl Volume<'_> {
    /// Sets a cluster's successor in both tables.
    fn link(&mut self, cluster: usize, to: usize) {
        for copy in 0..2 {
            let table = (self.table + copy * self.table_sectors) * SECTOR;
            if self.wide {
                self.bytes[table + 2 * cluster..][..2].copy_from_slice(&(to as u16).to_le_bytes());
                continue;
            }
            let at = table + cluster * 3 / 2;
            let to = to & 0xfff;
            if cluster & 1 == 0 {
                self.bytes[at] = to as u8;
                self.bytes[at + 1] = self.bytes[at + 1] & 0xf0 | (to >> 8) as u8;
            } else {
                self.bytes[at] = self.bytes[at] & 0x0f | (to << 4) as u8;
                self.bytes[at + 1] = (to >> 4) as u8;
            }
        }
    }

    /// Takes the clusters for `size` bytes, one after the other; the first, zero for none.
    fn take(&mut self, size: usize) -> Result<usize, String> {
        let count = size.div_ceil(self.cluster * SECTOR);
        if count == 0 {
            return Ok(0);
        }
        let first = self.next;
        self.next += count;
        if self.next > self.clusters + 2 {
            return Err("the files do not fit".to_owned());
        }
        for cluster in first..self.next {
            self.link(cluster, if cluster + 1 == self.next { 0xffff } else { cluster + 1 });
        }
        Ok(first)
    }

    fn put(&mut self, cluster: usize, bytes: &[u8]) {
        if cluster != 0 {
            let at = (self.data + (cluster - 2) * self.cluster) * SECTOR;
            self.bytes[at..at + bytes.len()].copy_from_slice(bytes);
        }
    }

    /// Writes what a directory holds and makes its own entries; `inside` is its cluster and its
    /// parent's, which the root has none of.
    fn entries(&mut self, directory: &Directory, inside: Option<(usize, usize)>) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        if let Some((own, parent)) = inside {
            entry(&mut out, *b".          ", DIRECTORY, own, 0);
            entry(&mut out, *b"..         ", DIRECTORY, parent, 0);
        }
        for (n, (name, node)) in directory.0.iter().enumerate() {
            let short = short_name(name, n);
            long_name(&mut out, name, &short);
            match node {
                Node::File(bytes) => {
                    let first = self.take(bytes.len())?;
                    self.put(first, bytes);
                    entry(&mut out, short, 0x20, first, bytes.len());
                }
                Node::Directory(directory) => {
                    // The most entries its names take.
                    let size: usize = 64 + directory.0.keys().map(|name| 32 * (1 + name.len().div_ceil(13))).sum::<usize>();
                    let first = self.take(size)?;
                    let entries = self.entries(directory, Some((first, inside.map_or(0, |(own, _)| own))))?;
                    self.put(first, &entries);
                    entry(&mut out, short, DIRECTORY, first, 0);
                }
            }
        }
        Ok(out)
    }
}

fn entry(out: &mut Vec<u8>, name: [u8; 11], kind: u8, cluster: usize, size: usize) {
    let at = out.len();
    out.resize(at + 32, 0);
    out[at..at + 11].copy_from_slice(&name);
    out[at + 11] = kind;
    // The first of January 2005.
    out[at + 24..at + 26].copy_from_slice(&(25u16 << 9 | 1 << 5 | 1).to_le_bytes());
    out[at + 26..at + 28].copy_from_slice(&(cluster as u16).to_le_bytes());
    out[at + 28..].copy_from_slice(&(size as u32).to_le_bytes());
}

/// The old kind of name, eight letters and three: the name itself when it fits, else one made
/// from its first letters and its place in the directory.
fn short_name(name: &str, n: usize) -> [u8; 11] {
    let (stem, kind) = name.rsplit_once('.').unwrap_or((name, ""));
    let plain = |part: &str, most: usize| part.len() <= most && part.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c));
    let mut out = [b' '; 11];
    let stem = if plain(stem, 8) {
        stem.to_ascii_uppercase()
    } else {
        let start: String = stem.chars().filter(char::is_ascii_alphanumeric).take(4).collect();
        format!("{}~{n}", start.to_ascii_uppercase())
    };
    out[..stem.len()].copy_from_slice(stem.as_bytes());
    for (to, from) in out[8..].iter_mut().zip(kind.bytes()) {
        *to = from.to_ascii_uppercase();
    }
    out
}

/// The entries before a file's own that hold its name as it is written.
fn long_name(out: &mut Vec<u8>, name: &str, short: &[u8; 11]) {
    let sum = short.iter().fold(0u8, |sum, c| sum.rotate_right(1).wrapping_add(*c));
    let mut letters: Vec<u16> = name.encode_utf16().collect();
    let parts = letters.len().div_ceil(13);
    if letters.len() < 13 * parts {
        letters.push(0);
        letters.resize(13 * parts, 0xffff);
    }
    for (n, part) in letters.chunks(13).enumerate().rev() {
        let mut entry = [0u8; 32];
        entry[0] = n as u8 + 1 | if n + 1 == parts { 0x40 } else { 0 };
        entry[11] = NAME_PART;
        entry[13] = sum;
        for (k, letter) in part.iter().enumerate() {
            let at = match k {
                0..5 => 1 + 2 * k,
                5..11 => 14 + 2 * (k - 5),
                _ => 28 + 2 * (k - 11),
            };
            entry[at..at + 2].copy_from_slice(&letter.to_le_bytes());
        }
        out.extend(entry);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_in_a_directory_is_where_its_entry_says() {
        let mut volume = vec![0; 2000 * SECTOR];
        let text = vec![7; 5000];
        format(&mut volume, 0x40, 8, [("kd/a_long_name.prx", text.as_slice()), ("empty/", &[])].into_iter()).unwrap();
        let word = |at: usize| usize::from(u16::from_le_bytes([volume[at], volume[at + 1]]));
        let root = (1 + 2 * word(22)) * SECTOR;
        let data = root + ROOT * 32;
        // The second directory: a part of its name, then its own entry.
        assert_eq!(&volume[root + 96..root + 99], b"KD ");
        let kd = data + (word(root + 96 + 26) - 2) * 8 * SECTOR;
        // Itself, its parent, two parts of the name, the file.
        assert_eq!((volume[kd + 64], volume[kd + 96], volume[kd + 128]), (0x42, 1, b'A'));
        assert_eq!(u32::from_le_bytes(volume[kd + 128 + 28..kd + 160].try_into().unwrap()), 5000);
        let file = data + (word(kd + 128 + 26) - 2) * 8 * SECTOR;
        assert_eq!(&volume[file..file + 5000], text);
    }
}
