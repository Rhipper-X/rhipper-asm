//! A sealed file of the `PlayStation 3`, opened with a key its owner has. The file starts with a
//! plain header; after it come a key and a counter for the rest of the headers, enciphered with
//! the key of the file's kind, then the table of the file's sections and the keys of their data,
//! enciphered with that key and counter. A section's data is enciphered with one of the table's
//! keys, or plain, and may be packed.
//!
//! A sealed program keeps, plain between the header and that key, the headers of the ELF file it
//! was made from; its sections are that file's segments, and [`program`] lays the file out again.
//!
//! No key is here. [`open`] and [`program`] take those the caller read from the owner's own files
//! and try each: the right one leaves the padding after the headers' key as zeros.

use std::io::Read;

use anyhow::{Result, bail, ensure};

use super::aes::Aes;
use crate::{ByteOrder, Reader};

/// The size of the plain header.
const HEADER: usize = 0x20;
/// The size of the headers' key and counter, each with its padding.
const INFO: usize = 0x40;
/// The sizes of the table's header, of a section's row and of a key.
const TABLE: usize = 0x20;
const ROW: usize = 0x30;
const KEY: usize = 0x10;
/// A file made for a development console, whose headers' key is not enciphered.
const DEVELOPMENT: u16 = 0x8000;
/// What a row says of data that is enciphered, and of data that is packed.
const ENCIPHERED: u32 = 3;
const PACKED: u32 = 2;
/// The kind of a section that is a segment of the program.
const SEGMENT: u32 = 2;

/// A key of a kind of sealed file, with the value its chain starts from.
#[derive(Clone, PartialEq, Eq)]
pub struct Key {
    /// What its owner calls it, for a message.
    pub name: String,
    pub key: [u8; 32],
    pub start: [u8; 16],
}

/// One section of a sealed file, deciphered and unpacked.
struct Section {
    kind: u32,
    /// The segment of the program it is, if it is one.
    program: u32,
    data: Vec<u8>,
}

/// The sections of the sealed file `bytes`, with the name of the key that opened it.
fn sections<'k>(bytes: &[u8], keys: &'k [Key]) -> Result<(Vec<Section>, Option<&'k str>)> {
    let r = Reader::new(bytes).with_order(ByteOrder::Big);
    ensure!(super::seal(bytes).is_some(), "not a sealed file");
    let flags = r.u16(8, "the flags")?;
    let info_at = HEADER + r.u32(12, "the offset of the headers' key")? as usize;
    let headers_end = usize::try_from(r.u64(16, "the size of the headers")?)?;
    ensure!(info_at + INFO + TABLE <= headers_end && headers_end <= bytes.len(), "a sealed file whose headers end at {headers_end:#x}");
    let sealed = r.slice(info_at, INFO, "the headers' key")?;
    // The padding of the key and of the counter, zeros once it is plain.
    let plain = |info: &[u8]| info[0x10..0x20].iter().chain(&info[0x30..]).all(|&b| b == 0);
    let (info, opened) = if flags & DEVELOPMENT != 0 {
        (sealed.to_vec(), None)
    } else {
        let tried = keys.iter().find_map(|key| {
            let mut info = sealed.to_vec();
            Aes::new(&key.key).unchain(key.start, &mut info);
            plain(&info).then_some((info, Some(key.name.as_str())))
        });
        let Some(found) = tried else {
            bail!("none of the {} keys given opens it", keys.len());
        };
        found
    };
    ensure!(plain(&info), "the headers' key is not plain");
    let mut headers = bytes[info_at + INFO..headers_end].to_vec();
    Aes::new(&info[..0x10]).count(info[0x20..0x30].try_into()?, &mut headers);
    let table = Reader::new(&headers).with_order(ByteOrder::Big);
    let (rows, count) = (table.u32(12, "the number of sections")? as usize, table.u32(16, "the number of keys")? as usize);
    ensure!(rows <= 0x400 && count <= 0x1000, "a sealed file of {rows} sections and {count} keys");
    let keys_at = TABLE + rows * ROW;
    let key = |n: u32| -> Result<[u8; 16]> {
        ensure!((n as usize) < count, "a section with key {n} of {count}");
        Ok(table.slice(keys_at + n as usize * KEY, KEY, "a section's key")?.try_into()?)
    };
    let mut all = Vec::new();
    for n in 0..rows {
        let at = TABLE + n * ROW;
        let (offset, len) = (table.u64(at, "a section's offset")?, table.u64(at + 8, "a section's size")?);
        let mut data = r.slice(usize::try_from(offset)?, usize::try_from(len)?, "a section")?.to_vec();
        if table.u32(at + 0x20, "whether a section is enciphered")? == ENCIPHERED {
            let (with, counter) = (key(table.u32(at + 0x24, "a section's key")?)?, key(table.u32(at + 0x28, "a section's counter")?)?);
            Aes::new(&with).count(counter, &mut data);
        }
        if table.u32(at + 0x2c, "whether a section is packed")? == PACKED {
            let mut whole = Vec::new();
            flate2::read::ZlibDecoder::new(data.as_slice())
                .read_to_end(&mut whole)
                .map_err(|error| anyhow::anyhow!("section {n} does not unpack: {error}"))?;
            data = whole;
        }
        all.push(Section { kind: table.u32(at + 0x10, "a section's kind")?, program: table.u32(at + 0x14, "a section's segment")?, data });
    }
    Ok((all, opened))
}

/// The sections of the sealed file `bytes`, each deciphered and unpacked, with the name of the key
/// that opened it (`None` of a file that needed none).
pub fn open<'k>(bytes: &[u8], keys: &'k [Key]) -> Result<(Vec<Vec<u8>>, Option<&'k str>)> {
    let (all, opened) = sections(bytes, keys)?;
    Ok((all.into_iter().map(|section| section.data).collect(), opened))
}

/// Whose a sealed program is, which says the kind of key that opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Owner {
    /// The first program the console starts.
    Boot,
    Hypervisor,
    Kernel,
    /// A program or a module of the system or of a user.
    Application,
    /// A module of the secure processor.
    Isolated,
    /// One of the loaders that open the others.
    Loader,
    /// A program bought for one console, which needs its licence too.
    Licensed,
    Other(u32),
}

impl Owner {
    /// The kind of its key, as the files of a keys' folder start.
    pub fn keys(self) -> Option<&'static str> {
        Some(match self {
            Self::Boot => "lv0",
            Self::Hypervisor => "lv1",
            Self::Kernel => "lv2",
            Self::Application => "app",
            Self::Isolated => "iso",
            Self::Loader => "ldr",
            Self::Licensed | Self::Other(_) => return None,
        })
    }
}

/// Where the plain headers of a sealed program are.
struct Layout {
    identity: usize,
    elf: usize,
    segments: usize,
    sections: usize,
}

fn layout(bytes: &[u8]) -> Result<Layout> {
    ensure!(super::seal(bytes) == Some(super::Seal::Program), "not a sealed program");
    let r = Reader::new(bytes).with_order(ByteOrder::Big);
    let at = |n: usize, what: &str| -> Result<usize> { Ok(usize::try_from(r.u64(HEADER + n * 8, what)?)?) };
    Ok(Layout {
        identity: at(1, "where the program's identity is")?,
        elf: at(2, "where the ELF header is")?,
        segments: at(3, "where the segments' table is")?,
        sections: at(4, "where the sections' table is")?,
    })
}

/// The authority the sealed program `bytes` runs with: what the kernel lets it ask for goes by
/// it, and a program's ELF file does not say it.
pub fn authority(bytes: &[u8]) -> Result<u64> {
    Reader::new(bytes).with_order(ByteOrder::Big).u64(layout(bytes)?.identity, "the program's authority")
}

/// Whose the sealed program `bytes` is.
pub fn owner(bytes: &[u8]) -> Result<Owner> {
    let kind = Reader::new(bytes).with_order(ByteOrder::Big).u32(layout(bytes)?.identity + 12, "the program's kind")?;
    Ok(match kind {
        1 => Owner::Boot,
        2 => Owner::Hypervisor,
        3 => Owner::Kernel,
        4 => Owner::Application,
        5 => Owner::Isolated,
        6 => Owner::Loader,
        8 => Owner::Licensed,
        other => Owner::Other(other),
    })
}

/// The ELF file the sealed program `bytes` was made from: its headers, which the sealed file keeps
/// plain, and each segment at the place its header gives; with the name of the key that opened it.
pub fn program<'k>(bytes: &[u8], keys: &'k [Key]) -> Result<(Vec<u8>, Option<&'k str>)> {
    let at = layout(bytes)?;
    let r = Reader::new(bytes).with_order(ByteOrder::Big);
    let wide = match r.u8(at.elf + 4, "the ELF file's class")? {
        1 => false,
        2 => true,
        other => bail!("an ELF file of class {other}"),
    };
    ensure!(r.slice(at.elf, 4, "the ELF header")? == b"\x7fELF", "a sealed program with no ELF header");
    // A header's field, 32 or 64 bits wide, at its place in either class.
    let word = |base: usize, narrow: usize, broad: usize, what: &str| -> Result<usize> {
        Ok(if wide { usize::try_from(r.u64(base + broad, what)?)? } else { r.u32(base + narrow, what)? as usize })
    };
    let half = |narrow: usize, broad: usize, what: &str| -> Result<usize> {
        Ok(usize::from(r.u16(at.elf + if wide { broad } else { narrow }, what)?))
    };
    let header = r.slice(at.elf, if wide { 0x40 } else { 0x34 }, "the ELF header")?;
    let (segments_to, sections_to) = (word(at.elf, 0x1c, 0x20, "e_phoff")?, word(at.elf, 0x20, 0x28, "e_shoff")?);
    let (segment, segments) = (half(0x2a, 0x36, "e_phentsize")?, half(0x2c, 0x38, "e_phnum")?);
    let (section, count) = (half(0x2e, 0x3a, "e_shentsize")?, half(0x30, 0x3c, "e_shnum")?);
    let mut elf = Vec::new();
    let mut lay = |to: usize, data: &[u8]| {
        if elf.len() < to + data.len() {
            elf.resize(to + data.len(), 0);
        }
        elf[to..to + data.len()].copy_from_slice(data);
    };
    lay(0, header);
    lay(segments_to, r.slice(at.segments, segment * segments, "the segments' table")?);
    let (all, opened) = sections(bytes, keys)?;
    for part in all.iter().filter(|part| part.kind == SEGMENT) {
        ensure!((part.program as usize) < segments, "a section of segment {} of {segments}", part.program);
        let row = at.segments + part.program as usize * segment;
        let (to, size) = (word(row, 4, 8, "p_offset")?, word(row, 0x10, 0x20, "p_filesz")?);
        ensure!(part.data.len() <= size, "segment {} has {} bytes of {size}", part.program, part.data.len());
        lay(to, &part.data);
    }
    if at.sections != 0 && count != 0 {
        lay(sections_to, r.slice(at.sections, section * count, "the sections' table")?);
    }
    Ok((elf, opened))
}

#[cfg(test)]
pub(crate) mod tests {
    use std::io::Write;

    use super::*;

    pub(crate) fn key(name: &str, fill: u8) -> Key {
        Key { name: name.to_owned(), key: std::array::from_fn(|i| fill ^ i as u8), start: [fill; 16] }
    }

    /// A section to seal: its bytes, whether enciphered and packed, its kind and its segment.
    pub(crate) type Part<'a> = (&'a [u8], bool, bool, u32, u32);

    /// A file of a kind sealed with a key, with plain bytes between its header and its key.
    pub(crate) fn seal(kind: u16, flags: u16, with: &Key, between: &[u8], sections: &[Part<'_>]) -> Vec<u8> {
        let (headers_key, counter) = ([0x31u8; 16], [0x47u8; 16]);
        let keys: Vec<[u8; 16]> = (0..sections.len() as u8 * 2).map(|n| [0x60 + n; 16]).collect();
        let headers_end = HEADER + between.len() + INFO + TABLE + sections.len() * ROW + keys.len() * KEY;
        let mut table = vec![0u8; TABLE];
        table[12..16].copy_from_slice(&(sections.len() as u32).to_be_bytes());
        table[16..20].copy_from_slice(&(keys.len() as u32).to_be_bytes());
        let mut body = Vec::new();
        for (n, (bytes, enciphered, packed, what, program)) in sections.iter().enumerate() {
            let mut data = bytes.to_vec();
            if *packed {
                let mut packer = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                packer.write_all(bytes).unwrap();
                data = packer.finish().unwrap();
            }
            if *enciphered {
                Aes::new(&keys[n * 2]).count(keys[n * 2 + 1], &mut data);
            }
            for word in [(headers_end + body.len()) as u64, data.len() as u64] {
                table.extend(word.to_be_bytes());
            }
            let row = [
                *what,
                *program,
                0,
                0,
                if *enciphered { ENCIPHERED } else { 1 },
                n as u32 * 2,
                n as u32 * 2 + 1,
                if *packed { PACKED } else { 1 },
            ];
            row.iter().for_each(|word| table.extend(word.to_be_bytes()));
            body.extend(data);
        }
        keys.iter().for_each(|key| table.extend(key));
        Aes::new(&headers_key).count(counter, &mut table);
        let mut info = [0u8; INFO];
        info[..0x10].copy_from_slice(&headers_key);
        info[0x20..0x30].copy_from_slice(&counter);
        if flags & DEVELOPMENT == 0 {
            Aes::new(&with.key).chain(with.start, &mut info);
        }
        let mut all = b"SCE\0\0\0\0\x02".to_vec();
        all.extend(flags.to_be_bytes());
        all.extend(kind.to_be_bytes());
        all.extend((between.len() as u32).to_be_bytes());
        all.extend((headers_end as u64).to_be_bytes());
        all.extend((body.len() as u64).to_be_bytes());
        all.extend(between);
        all.extend(info);
        all.extend(table);
        all.extend(body);
        all
    }

    #[test]
    fn a_sealed_file_opens_with_the_key_that_sealed_it() {
        let (right, wrong) = (key("right", 0x5c), key("wrong", 0x11));
        let long: Vec<u8> = (0..5000u32).map(|n| (n / 7) as u8).collect();
        let sections: [Part<'_>; 3] = [(b"what it is", false, false, 1, 0), (b"a short one", true, false, 1, 0), (&long, true, true, 1, 0)];
        let file = seal(3, 0, &right, &[], &sections);
        assert!(file.len() < 1500, "the long section is packed: {}", file.len());
        let keys = [wrong.clone(), right.clone()];
        let (opened, with) = open(&file, &keys).unwrap();
        assert_eq!(with, Some("right"));
        assert_eq!(opened, [b"what it is".to_vec(), b"a short one".to_vec(), long.clone()]);
        let refused = open(&file, std::slice::from_ref(&wrong)).unwrap_err().to_string();
        assert_eq!(refused, "none of the 1 keys given opens it");
        assert!(open(&file, &[]).is_err());
    }

    #[test]
    fn a_development_file_needs_no_key_and_a_cut_one_is_refused() {
        let file = seal(1, DEVELOPMENT, &key("unused", 1), &[], &[(b"plain enough", true, false, 1, 0)]);
        let (opened, with) = open(&file, &[]).unwrap();
        assert_eq!((opened, with), (vec![b"plain enough".to_vec()], None));
        assert!(open(&file[..file.len() - 3], &[]).is_err(), "a section past the end of the file");
        assert!(open(&file[..0x50], &[]).is_err());
        assert!(open(b"SCEUF\0\0\0 and more bytes than a header", &[]).is_err());
    }

    /// An ELF file of two segments and a table of one section, and the plain headers a sealed
    /// program keeps of it: where each is, the program's identity, and the file's own headers.
    fn elf(wide: bool) -> (Vec<u8>, Vec<u8>, [Vec<u8>; 2]) {
        let (first, second) = (b"the first segment's bytes".to_vec(), vec![0xa5u8; 300]);
        let (header, segment, section) = if wide { (0x40, 0x38, 0x40) } else { (0x34, 0x20, 0x28) };
        let (first_at, second_at) = (0x100usize, 0x180usize);
        let sections_at = second_at + second.len();
        let mut file = vec![0u8; sections_at + section];
        file[..6].copy_from_slice(&[0x7f, b'E', b'L', b'F', if wide { 2 } else { 1 }, 2]);
        let mut put =
            |at: usize, value: usize, bytes: usize| file[at..at + bytes].copy_from_slice(&(value as u64).to_be_bytes()[8 - bytes..]);
        if wide {
            [(0x20, header, 8), (0x28, sections_at, 8), (0x36, segment, 2), (0x38, 2, 2), (0x3a, section, 2), (0x3c, 1, 2)]
                .into_iter()
                .for_each(|(a, v, b)| put(a, v, b));
            for (n, (at, size)) in [(first_at, first.len()), (second_at, second.len())].into_iter().enumerate() {
                put(header + n * segment + 8, at, 8);
                put(header + n * segment + 0x20, size, 8);
            }
        } else {
            [(0x1c, header, 4), (0x20, sections_at, 4), (0x2a, segment, 2), (0x2c, 2, 2), (0x2e, section, 2), (0x30, 1, 2)]
                .into_iter()
                .for_each(|(a, v, b)| put(a, v, b));
            for (n, (at, size)) in [(first_at, first.len()), (second_at, second.len())].into_iter().enumerate() {
                put(header + n * segment + 4, at, 4);
                put(header + n * segment + 0x10, size, 4);
            }
        }
        file[sections_at..].fill(0x77);
        file[first_at..first_at + first.len()].copy_from_slice(&first);
        file[second_at..].iter_mut().zip(&second).for_each(|(to, from)| *to = *from);
        // Between the sealed file's header and its key: the places, the identity, the headers.
        let (identity, elf_at) = (0x50usize, 0x70usize);
        let (segments_at, table_at) = (elf_at + header, elf_at + header + 2 * segment);
        let mut between = vec![0u8; table_at + section - HEADER];
        for (n, value) in [3, identity, elf_at, segments_at, table_at].into_iter().enumerate() {
            between[n * 8..n * 8 + 8].copy_from_slice(&(value as u64).to_be_bytes());
        }
        between[identity - HEADER + 12..identity - HEADER + 16].copy_from_slice(&4u32.to_be_bytes());
        between[elf_at - HEADER..table_at - HEADER].copy_from_slice(&file[..header + 2 * segment]);
        between[table_at - HEADER..].copy_from_slice(&file[sections_at..]);
        (file, between, [first, second])
    }

    #[test]
    fn a_sealed_program_comes_back_as_the_elf_file_it_was() {
        let with = key("app-key-made-up", 0x2b);
        for wide in [false, true] {
            let (file, between, [first, second]) = elf(wide);
            let sections: [Part<'_>; 3] =
                [(&second, true, true, SEGMENT, 1), (b"not a segment", true, false, 1, 0), (&first, true, false, SEGMENT, 0)];
            let sealed = seal(1, 0, &with, &between, &sections);
            assert_eq!(owner(&sealed).unwrap(), Owner::Application);
            assert_eq!(Owner::Application.keys(), Some("app"));
            let (opened, name) = program(&sealed, std::slice::from_ref(&with)).unwrap();
            assert_eq!(name, Some("app-key-made-up"));
            assert_eq!(opened, file, "wide: {wide}");
            assert!(program(&sealed, &[key("another", 9)]).is_err());
        }
        assert!(program(&seal(3, 0, &with, &[], &[]), std::slice::from_ref(&with)).is_err(), "a system package is no program");
    }
}
