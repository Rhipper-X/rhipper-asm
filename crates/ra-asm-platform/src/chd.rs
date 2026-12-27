//! A CHD (MAME's compressed hunks of data, version 5) of a compact disc: its header, the map of
//! its hunks, the tracks its metadata lists, and each hunk through the codec it is kept with.
//!
//! A disc's CHD keeps a frame a unit: a sector's 2352 bytes, then its 96 of subcode. A track's
//! frames follow the track's before it, padded to a multiple of four, and a sound track keeps
//! its samples big-endian. The CD codecs keep a hunk's sectors apart from its subcode: `cdlz` the
//! sectors in LZMA, `cdzl` in deflate, both the subcode in deflate, and both leave out the sync
//! and the error bytes of a mode 1 sector that rebuilds them; `cdfl` keeps the sectors as FLAC
//! sound. The decoders are crates: `lzma-rs`, `flate2` and `claxon`.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use crate::disc::{SYNC, Track};

/// A frame: a sector, then its subcode.
pub(crate) const FRAME: usize = 2448;
const SECTOR: usize = 2352;
const SUBCODE: usize = 96;
/// The bytes of a version 5 header.
const HEADER: usize = 124;

const CDLZ: u32 = u32::from_be_bytes(*b"cdlz");
const CDZL: u32 = u32::from_be_bytes(*b"cdzl");
const CDFL: u32 = u32::from_be_bytes(*b"cdfl");
/// The metadata of a track, and its older form without the gaps.
const CHT2: u32 = u32::from_be_bytes(*b"CHT2");
const CHTR: u32 = u32::from_be_bytes(*b"CHTR");

/// How the map says a hunk is kept: 0 to 3 through the header's codec of that number, or stored,
/// or as a copy of an earlier hunk, or in the parent CHD. The rest only abbreviate these.
const STORED: u8 = 4;
const SELF: u8 = 5;
const PARENT: u8 = 6;
const RLE_SMALL: u8 = 7;
const RLE_LARGE: u8 = 8;
const SELF_0: u8 = 9;
const SELF_1: u8 = 10;
const PARENT_SELF: u8 = 11;
const PARENT_0: u8 = 12;
const PARENT_1: u8 = 13;

/// A hunk of the map: how it is kept, the bytes it takes, where they are (the hunk it copies,
/// for a copy) and the check of its decoded bytes, which a map without compression has not.
#[derive(Clone, Copy)]
struct Entry {
    kind: u8,
    length: u32,
    offset: u64,
    crc: Option<u16>,
}

/// A track as the CHD lists it: the sectors of the disc its frames are, from `start` on, and
/// the bytes of each sector its frames keep.
pub(crate) struct Piece {
    pub(crate) track: Track,
    pub(crate) start: u32,
    pub(crate) sectors: u32,
    pub(crate) frame: u64,
    pub(crate) kept: u64,
}

pub(crate) struct Chd {
    path: PathBuf,
    hunks: Hunks,
    /// The hunk read last, decoded: a sector's neighbours are read next.
    hunk: Option<(u32, Vec<u8>)>,
    ahead: Option<Ahead>,
}

/// What it takes to decode a hunk.
struct Hunks {
    file: File,
    hunk_bytes: u32,
    codecs: [u32; 4],
    map: Arc<[Entry]>,
}

/// The thread that decodes the hunk after the one a program reads, which takes longer than the
/// program has between two of a drive's sectors. It ends with its CHD.
struct Ahead {
    ask: Sender<u32>,
    done: Receiver<(u32, Result<Vec<u8>, String>)>,
    /// The hunk it was asked for and has not given yet.
    asked: Option<u32>,
}

impl Ahead {
    fn start(mut hunks: Hunks) -> Self {
        let (ask, asked) = channel();
        let (give, done) = channel();
        std::thread::spawn(move || {
            while let Ok(n) = asked.recv() {
                if give.send((n, hunks.hunk(n))).is_err() {
                    break;
                }
            }
        });
        Self { ask, done, asked: None }
    }

    /// The hunk `n`, when it is the one asked for: waited for where it is not done yet.
    fn take(&mut self, n: u32) -> Option<Vec<u8>> {
        let asked = self.asked?;
        let done = if asked == n { self.done.recv().ok() } else { self.done.try_recv().ok() };
        // Another one still under way is dropped once it is done.
        let (at, bytes) = done?;
        self.asked = None;
        bytes.ok().filter(|_| at == n)
    }

    fn ask(&mut self, n: u32) {
        if self.asked.is_none() && self.ask.send(n).is_ok() {
            self.asked = Some(n);
        }
    }
}

impl Chd {
    /// The CHD at `path` and its tracks; a fault names the file.
    pub(crate) fn open(path: &Path) -> Result<(Self, Vec<Piece>), String> {
        Self::read(path).map_err(|e| format!("the CHD {}: {e}", path.display()))
    }

    fn read(path: &Path) -> Result<(Self, Vec<Piece>), String> {
        let mut file = File::open(path).map_err(|e| format!("cannot open it: {e}"))?;
        let head = bytes(&mut file, 0, HEADER, "the header")?;
        if &head[..8] != b"MComprHD" {
            return Err("it does not start with `MComprHD`".into());
        }
        let version = be(&head[12..16]);
        if version != 5 {
            return Err(format!("it is of version {version}, and only version 5 is read"));
        }
        let codecs = [16, 20, 24, 28].map(|at| be(&head[at..at + 4]) as u32);
        let logical = be(&head[32..40]);
        let (map_at, meta_at) = (be(&head[40..48]), be(&head[48..56]));
        let (hunk_bytes, unit_bytes) = (be(&head[56..60]) as u32, be(&head[60..64]) as u32);
        if unit_bytes as usize != FRAME || hunk_bytes == 0 || hunk_bytes % unit_bytes != 0 {
            return Err(format!("its units are {unit_bytes} bytes in hunks of {hunk_bytes}, not a compact disc's frames"));
        }
        if head[104..124].iter().any(|&b| b != 0) {
            return Err("it is the child of a parent CHD, which is not read".into());
        }
        let hunks = u32::try_from(logical.div_ceil(u64::from(hunk_bytes))).map_err(|_| "it holds too many hunks".to_owned())?;
        let map = if codecs[0] == 0 { flat_map(&mut file, map_at, hunks, hunk_bytes)? } else { map(&mut file, map_at, hunks, hunk_bytes)? };
        if let Some(n) = map.iter().position(|e| e.kind == PARENT) {
            return Err(format!("hunk {n} is its parent's, and it has no parent"));
        }
        let pieces = pieces(&tracks(&mut file, meta_at)?)?;
        let frames = logical / FRAME as u64;
        if let Some(p) = pieces.iter().find(|p| p.frame + u64::from(p.sectors) > frames) {
            return Err(format!("track {} runs past its {frames} frames", p.track.number));
        }
        let hunks = Hunks { file, hunk_bytes, codecs, map: map.into() };
        let mut chd = Self { path: path.to_owned(), hunks, hunk: None, ahead: None };
        // A disc whose first sector cannot be read says why here: a read past this gives none.
        if let Some(first) = pieces.iter().find(|p| p.sectors > 0) {
            chd.frame(first.frame)?;
        }
        Ok((chd, pieces))
    }

    /// The frame `n`: a sector's bytes, then its subcode.
    pub(crate) fn frame(&mut self, n: u64) -> Result<&[u8], String> {
        let per = u64::from(self.hunks.hunk_bytes) / FRAME as u64;
        let hunk = u32::try_from(n / per).map_err(|_| format!("frame {n} is past the map's end"))?;
        let last = self.hunk.as_ref().map(|(at, _)| *at);
        if last != Some(hunk) {
            let bytes = match self.ahead.as_mut().and_then(|ahead| ahead.take(hunk)) {
                Some(bytes) => bytes,
                None => self.hunks.hunk(hunk)?,
            };
            self.hunk = Some((hunk, bytes));
            // One read after the other goes on so.
            if last.is_some_and(|last| last + 1 == hunk) && hunk + 1 < self.hunks.map.len() as u32 {
                self.ask_ahead(hunk + 1);
            }
        }
        let at = (n % per) as usize * FRAME;
        Ok(&self.hunk.as_ref().expect("read above").1[at..at + FRAME])
    }

    fn ask_ahead(&mut self, n: u32) {
        if self.ahead.is_none() {
            // A file of its own, as each has one place it reads at. Without it nothing is ahead.
            let Ok(file) = File::open(&self.path) else { return };
            let Hunks { hunk_bytes, codecs, ref map, .. } = self.hunks;
            self.ahead = Some(Ahead::start(Hunks { file, hunk_bytes, codecs, map: map.clone() }));
        }
        if let Some(ahead) = &mut self.ahead {
            ahead.ask(n);
        }
    }
}

impl Hunks {
    /// The hunk `n`, decoded and checked.
    fn hunk(&mut self, mut n: u32) -> Result<Vec<u8>, String> {
        let mut entry = *self.map.get(n as usize).ok_or_else(|| format!("hunk {n} is past the map's end"))?;
        while entry.kind == SELF {
            let to = u32::try_from(entry.offset)
                .ok()
                .filter(|&to| to < n)
                .ok_or_else(|| format!("hunk {n} copies hunk {}, which is not before it", entry.offset))?;
            n = to;
            entry = self.map[n as usize];
        }
        let mut out = vec![0u8; self.hunk_bytes as usize];
        match entry.kind {
            // A map without compression leaves a hunk no data was written to at no place.
            STORED if entry.length == 0 => {}
            STORED => out = bytes(&mut self.file, entry.offset, out.len(), "a hunk")?,
            kind @ 0..=3 => {
                let packed = bytes(&mut self.file, entry.offset, entry.length as usize, "a hunk")?;
                cd(self.codecs[kind as usize], &packed, &mut out).map_err(|e| format!("hunk {n}: {e}"))?;
            }
            _ => return Err(format!("hunk {n} is its parent's")),
        }
        if entry.crc.is_some_and(|crc| crc16(&out) != crc) {
            return Err(format!("hunk {n} fails its check"));
        }
        Ok(out)
    }
}

/// A big-endian number.
fn be(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0, |v, &b| v << 8 | u64::from(b))
}

/// The `len` bytes at `at`, or what of the file they would be.
fn bytes(file: &mut File, at: u64, len: usize, what: &str) -> Result<Vec<u8>, String> {
    let size = file.metadata().map_err(|e| format!("cannot read it: {e}"))?.len();
    if at.checked_add(len as u64).is_none_or(|end| end > size) {
        return Err(format!("{what} at {at} runs past the file's end"));
    }
    let mut out = vec![0u8; len];
    file.seek(SeekFrom::Start(at)).and_then(|_| file.read_exact(&mut out)).map_err(|e| format!("cannot read {what} at {at}: {e}"))?;
    Ok(out)
}

/// The check of a hunk and of the map (CRC-16, CCITT's polynomial from all ones).
pub(crate) fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for &byte in bytes {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

/// A map without compression: a hunk's place in hunks from the file's start, each stored.
fn flat_map(file: &mut File, at: u64, hunks: u32, hunk_bytes: u32) -> Result<Vec<Entry>, String> {
    let flat = bytes(file, at, hunks as usize * 4, "the map")?;
    Ok(flat
        .as_chunks::<4>()
        .0
        .iter()
        .map(|e| {
            let block = be(e);
            let length = if block == 0 { 0 } else { hunk_bytes };
            Entry { kind: STORED, length, offset: block * u64::from(hunk_bytes), crc: None }
        })
        .collect())
}

/// The compressed map: a header, then a Huffman code of the hunks' kinds, the kinds, and each
/// hunk's length, place and check, which its kind says the width of.
fn map(file: &mut File, at: u64, hunks: u32, hunk_bytes: u32) -> Result<Vec<Entry>, String> {
    let head = bytes(file, at, 16, "the map's header")?;
    let length = be(&head[0..4]) as usize;
    let mut offset = be(&head[4..10]);
    let crc = be(&head[10..12]) as u16;
    let (length_bits, self_bits, parent_bits) = (head[12], head[13], head[14]);
    if length_bits.max(self_bits).max(parent_bits) > 32 {
        return Err("the map's fields are wider than 32 bits".into());
    }
    let packed = bytes(file, at + 16, length, "the map")?;
    let mut bits = Bits { bytes: &packed, at: 0 };
    let tree = Tree::read(&mut bits)?;
    let mut kinds = Vec::with_capacity(hunks as usize);
    let (mut last, mut repeat) = (0u8, 0u32);
    for _ in 0..hunks {
        if repeat > 0 {
            kinds.push(last);
            repeat -= 1;
            continue;
        }
        match tree.decode(&mut bits)? {
            RLE_SMALL => {
                kinds.push(last);
                repeat = 2 + u32::from(tree.decode(&mut bits)?);
            }
            RLE_LARGE => {
                kinds.push(last);
                repeat = 2 + 16 + (u32::from(tree.decode(&mut bits)?) << 4);
                repeat += u32::from(tree.decode(&mut bits)?);
            }
            kind => {
                last = kind;
                kinds.push(kind);
            }
        }
    }
    let frames_a_hunk = u64::from(hunk_bytes) / FRAME as u64;
    let (mut last_self, mut last_parent) = (0u64, 0u64);
    let mut map = Vec::with_capacity(kinds.len());
    // The map as twelve bytes a hunk, which the map's check is of.
    let mut raw = Vec::with_capacity(kinds.len() * 12);
    for (n, kind) in kinds.into_iter().enumerate() {
        let entry = match kind {
            0..=3 => {
                let length = bits.read(length_bits)?;
                let entry = Entry { kind, length, offset, crc: Some(bits.read(16)? as u16) };
                offset += u64::from(length);
                entry
            }
            STORED => {
                let entry = Entry { kind, length: hunk_bytes, offset, crc: Some(bits.read(16)? as u16) };
                offset += u64::from(hunk_bytes);
                entry
            }
            SELF | SELF_0 | SELF_1 => {
                match kind {
                    SELF => last_self = u64::from(bits.read(self_bits)?),
                    SELF_1 => last_self += 1,
                    _ => {}
                }
                Entry { kind: SELF, length: 0, offset: last_self, crc: None }
            }
            PARENT | PARENT_SELF | PARENT_0 | PARENT_1 => {
                match kind {
                    PARENT => last_parent = u64::from(bits.read(parent_bits)?),
                    PARENT_SELF => last_parent = n as u64 * frames_a_hunk,
                    PARENT_1 => last_parent += frames_a_hunk,
                    _ => {}
                }
                Entry { kind: PARENT, length: 0, offset: last_parent, crc: None }
            }
            _ => return Err(format!("hunk {n} is of kind {kind}, which no map has")),
        };
        raw.push(entry.kind);
        raw.extend_from_slice(&entry.length.to_be_bytes()[1..]);
        raw.extend_from_slice(&entry.offset.to_be_bytes()[2..]);
        raw.extend_from_slice(&entry.crc.unwrap_or(0).to_be_bytes());
        map.push(entry);
    }
    if crc16(&raw) != crc {
        return Err("the map fails its check".into());
    }
    Ok(map)
}

/// The map's bits, the first of a byte its highest.
struct Bits<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn read(&mut self, n: u8) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..n {
            let byte = *self.bytes.get(self.at / 8).ok_or("the map runs past its end")?;
            value = value << 1 | u32::from(byte >> (7 - self.at % 8) & 1);
            self.at += 1;
        }
        Ok(value)
    }
}

/// The Huffman code of the map's kinds: sixteen of them, each a code of at most eight bits, the
/// codes given by their lengths alone.
struct Tree {
    lengths: [u8; 16],
    codes: [u32; 16],
}

impl Tree {
    fn read(bits: &mut Bits) -> Result<Self, String> {
        let mut lengths = [0u8; 16];
        let mut n = 0;
        // A length a kind; a 1 escapes: 1 again is a 1, another length repeats it.
        while n < 16 {
            let length = bits.read(4)? as u8;
            if length != 1 {
                lengths[n] = length;
                n += 1;
                continue;
            }
            let length = bits.read(4)? as u8;
            if length == 1 {
                lengths[n] = 1;
                n += 1;
                continue;
            }
            let repeat = bits.read(4)? as usize + 3;
            if n + repeat > 16 {
                return Err("the map's code names more than sixteen kinds".into());
            }
            lengths[n..n + repeat].fill(length);
            n += repeat;
        }
        // The canonical codes: the longest take the lowest numbers.
        let mut start = [0u32; 33];
        for &length in &lengths {
            if length > 8 {
                return Err("the map's code is longer than eight bits".into());
            }
            start[length as usize] += 1;
        }
        let mut current = 0u32;
        for length in (1..=32).rev() {
            let next = (current + start[length]) >> 1;
            if length != 1 && next * 2 != current + start[length] {
                return Err("the map's code is not whole".into());
            }
            start[length] = current;
            current = next;
        }
        let mut codes = [0u32; 16];
        for (code, &length) in codes.iter_mut().zip(&lengths) {
            if length > 0 {
                *code = start[length as usize];
                start[length as usize] += 1;
            }
        }
        Ok(Self { lengths, codes })
    }

    fn decode(&self, bits: &mut Bits) -> Result<u8, String> {
        let mut code = 0u32;
        for length in 1..=8u8 {
            code = code << 1 | bits.read(1)?;
            if let Some(kind) = (0..16).find(|&k| self.lengths[k] == length && self.codes[k] == code) {
                return Ok(kind as u8);
            }
        }
        Err("the map holds a code its tree has not".into())
    }
}

/// The tracks the metadata lists, as its text.
fn tracks(file: &mut File, mut at: u64) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    let mut entries = 0;
    while at != 0 {
        entries += 1;
        if entries > 1 << 16 {
            return Err("its metadata runs in a loop".into());
        }
        let head = bytes(file, at, 16, "a metadata entry")?;
        let (tag, length, next) = (be(&head[0..4]) as u32, be(&head[5..8]) as usize, be(&head[8..16]));
        if tag == CHT2 || tag == CHTR {
            let text = bytes(file, at + 16, length, "a track's metadata")?;
            found.push(String::from_utf8_lossy(&text).trim_end_matches('\0').to_owned());
        }
        at = next;
    }
    Ok(found)
}

/// A track's metadata: `TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:1234 PREGAP:0 PGTYPE:MODE1
/// PGSUB:RW POSTGAP:0`. A pregap whose type starts with `V` is in the track's frames.
struct Listed<'a> {
    number: u8,
    kind: &'a str,
    frames: u32,
    pregap: u32,
    in_frames: bool,
    postgap: u32,
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_whitespace().find_map(|f| f.strip_prefix(key)?.strip_prefix(':'))
}

fn listed(line: &str) -> Result<Listed<'_>, String> {
    let number =
        |key: &str| field(line, key).map_or(Ok(0), |v| v.parse::<u32>().map_err(|_| format!("`{line}` holds no number for {key}")));
    let track = field(line, "TRACK").and_then(|n| n.parse::<u8>().ok()).ok_or_else(|| format!("`{line}` names no track"))?;
    Ok(Listed {
        number: track,
        kind: field(line, "TYPE").ok_or_else(|| format!("`{line}` names no type"))?,
        frames: number("FRAMES")?,
        pregap: number("PREGAP")?,
        in_frames: field(line, "PGTYPE").is_some_and(|t| t.starts_with('V')),
        postgap: number("POSTGAP")?,
    })
}

/// Where each track's frames are on the disc and in the CHD.
fn pieces(lines: &[String]) -> Result<Vec<Piece>, String> {
    let mut listed = lines.iter().map(|line| listed(line)).collect::<Result<Vec<_>, _>>()?;
    listed.sort_by_key(|t| t.number);
    let (mut lba, mut frame) = (0u64, 0u64);
    let mut pieces = Vec::with_capacity(listed.len());
    for (i, t) in listed.iter().enumerate() {
        let kept = match t.kind {
            "MODE1" | "MODE2_FORM1" => 2048,
            "MODE2" | "MODE2_FORM_MIX" => 2336,
            "MODE1_RAW" | "MODE2_RAW" | "AUDIO" => 2352,
            kind => return Err(format!("track {} is `{kind}`, a form this reads no sectors of", t.number)),
        };
        let sector = |at: u64| u32::try_from(at).map_err(|_| format!("track {} runs past a disc's end", t.number));
        // A pregap no frame keeps is silence before the track; the first track's is the two
        // seconds before the program area, which sector 0 already follows.
        if !t.in_frames && i > 0 {
            lba += u64::from(t.pregap);
        }
        let start = lba + if t.in_frames { u64::from(t.pregap) } else { 0 };
        let track = Track { number: t.number, audio: t.kind == "AUDIO", start: sector(start)? };
        pieces.push(Piece { track, start: sector(lba)?, sectors: t.frames, frame, kept });
        lba += u64::from(t.frames);
        sector(lba)?;
        lba += u64::from(t.postgap);
        frame += u64::from(t.frames).next_multiple_of(4);
    }
    if pieces.iter().all(|p| p.sectors == 0) {
        return Err("it lists no track".into());
    }
    Ok(pieces)
}

/// A hunk kept through the CD codec `codec`, decoded into `out`.
fn cd(codec: u32, packed: &[u8], out: &mut [u8]) -> Result<(), String> {
    let frames = out.len() / FRAME;
    let mut sectors = vec![0u8; frames * SECTOR];
    let mut subcode = vec![0u8; frames * SUBCODE];
    // A bit a frame: its sync and error bytes were left out, to be rebuilt.
    let mut rebuilt: &[u8] = &[];
    match codec {
        CDLZ | CDZL => {
            let marks = frames.div_ceil(8);
            let wide = if out.len() < 1 << 16 { 2 } else { 3 };
            let head = packed.get(..marks + wide).ok_or("it is shorter than its header")?;
            let base = be(&head[marks..]) as usize;
            let rest = &packed[marks + wide..];
            let kept = rest.get(..base).ok_or("its sectors run past its end")?;
            if codec == CDLZ {
                lzma(kept, &mut sectors, out.len())?;
            } else {
                inflate(kept, &mut sectors)?;
            }
            inflate(&rest[base..], &mut subcode)?;
            rebuilt = &head[..marks];
        }
        CDFL => {
            let used = flac(packed, &mut sectors)?;
            inflate(&packed[used..], &mut subcode)?;
        }
        _ => return Err(format!("it is kept with `{}`, a codec this does not read", String::from_utf8_lossy(&codec.to_be_bytes()))),
    }
    for (f, frame) in out.as_chunks_mut::<FRAME>().0.iter_mut().enumerate() {
        frame[..SECTOR].copy_from_slice(&sectors[f * SECTOR..][..SECTOR]);
        frame[SECTOR..].copy_from_slice(&subcode[f * SUBCODE..][..SUBCODE]);
        if rebuilt.get(f / 8).is_some_and(|m| m >> (f % 8) & 1 != 0) {
            frame[..12].copy_from_slice(&SYNC);
            ecc(frame);
        }
    }
    Ok(())
}

/// A raw deflate stream that fills `out`.
fn inflate(packed: &[u8], out: &mut [u8]) -> Result<(), String> {
    flate2::read::DeflateDecoder::new(packed).read_exact(out).map_err(|e| format!("its deflate stream: {e}"))
}

/// A raw LZMA stream that fills `out`, with the properties MAME's encoder gives a hunk of
/// `hunk` bytes.
fn lzma(packed: &[u8], out: &mut [u8], hunk: usize) -> Result<(), String> {
    use lzma_rs::decompress::raw::{LzmaDecoder, LzmaParams, LzmaProperties};
    let params = LzmaParams::new(LzmaProperties { lc: 3, lp: 0, pb: 2 }, hunk.max(1 << 12) as u32, Some(out.len() as u64));
    let mut decoder = LzmaDecoder::new(params, None).map_err(|e| format!("its LZMA stream: {e}"))?;
    let mut sink = Vec::with_capacity(out.len());
    decoder.decompress(&mut &packed[..], &mut sink).map_err(|e| format!("its LZMA stream: {e}"))?;
    if sink.len() != out.len() {
        return Err(format!("its LZMA stream gives {} bytes of {}", sink.len(), out.len()));
    }
    out.copy_from_slice(&sink);
    Ok(())
}

/// FLAC frames without the stream's header, of 16-bit stereo sound, into `out` as big-endian
/// samples; gives the bytes they took.
fn flac(packed: &[u8], out: &mut [u8]) -> Result<usize, String> {
    let mut input = std::io::Cursor::new(packed);
    {
        let mut reader = claxon::frame::FrameReader::new(&mut input);
        let (mut at, mut buffer) = (0, Vec::new());
        while at < out.len() {
            let block =
                reader.read_next_or_eof(buffer).map_err(|e| format!("its sound: {e}"))?.ok_or("its sound ends before its sectors do")?;
            if block.channels() != 2 {
                return Err(format!("its sound has {} channels", block.channels()));
            }
            for (left, right) in block.channel(0).iter().zip(block.channel(1)) {
                let pair = out.get_mut(at..at + 4).ok_or("its sound runs past its sectors")?;
                pair[..2].copy_from_slice(&(*left as i16).to_be_bytes());
                pair[2..].copy_from_slice(&(*right as i16).to_be_bytes());
                at += 4;
            }
            buffer = block.into_buffer();
        }
    }
    Ok(input.position() as usize)
}

/// The arithmetic of the error bytes, in GF(2^8): a byte times two, and its inverse of the sum.
static GF: ([u8; 256], [u8; 256]) = {
    let (mut forward, mut back) = ([0u8; 256], [0u8; 256]);
    let mut i = 0;
    while i < 256 {
        let j = ((i << 1) ^ if i & 0x80 != 0 { 0x11d } else { 0 }) as u8;
        forward[i] = j;
        back[i ^ j as usize] = i as u8;
        i += 1;
    }
    (forward, back)
};

/// Rebuilds the P and Q parity of a sector, over its header, user data and EDC. A mode 2 sector's
/// counts its header as zeroes, so the sector reads the same wherever on the disc it is.
pub(crate) fn ecc(sector: &mut [u8]) {
    parity(sector, 86, 24, 2, 86, 0x81c);
    parity(sector, 52, 43, 86, 88, 0x8c8);
}

fn parity(sector: &mut [u8], majors: usize, minors: usize, major_step: usize, minor_step: usize, to: usize) {
    let (forward, back) = &GF;
    let size = majors * minors;
    let mode2 = sector[15] == 2;
    for major in 0..majors {
        let mut index = (major >> 1) * major_step + (major & 1);
        let (mut a, mut b) = (0u8, 0u8);
        for _ in 0..minors {
            let byte = if mode2 && index < 4 { 0 } else { sector[12 + index] };
            index += minor_step;
            if index >= size {
                index -= size;
            }
            a ^= byte;
            b ^= byte;
            a = forward[a as usize];
        }
        a = back[(forward[a as usize] ^ b) as usize];
        sector[to + major] = a;
        sector[to + major + majors] = a ^ b;
    }
}

/// A CHD made as `chdman` makes one, for a test: never one read off a disc.
#[cfg(test)]
pub(crate) mod writer {
    use super::{CDLZ, CDZL, FRAME, HEADER, SECTOR, STORED, SYNC, crc16, ecc};
    use std::io::Write;

    /// How a hunk is kept.
    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Kept {
        Deflate,
        Lzma,
        Stored,
    }

    /// Bits, the first of a byte its highest.
    #[derive(Default)]
    struct Bits {
        bytes: Vec<u8>,
        at: usize,
    }

    impl Bits {
        fn put(&mut self, value: u32, n: u32) {
            for bit in (0..n).rev() {
                if self.at % 8 == 0 {
                    self.bytes.push(0);
                }
                let last = self.bytes.last_mut().expect("pushed above");
                *last |= (((value >> bit) & 1) as u8) << (7 - self.at % 8);
                self.at += 1;
            }
        }
    }

    fn deflate(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    /// The raw stream: the `.lzma` file without its 13 bytes of header.
    fn lzma(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        lzma_rs::lzma_compress(&mut &bytes[..], &mut out).unwrap();
        out.split_off(13)
    }

    /// A CHD of `frames`, `per` frames a hunk, each hunk kept as `kept` says, whose tracks are
    /// the `CHT2` lines `tracks`; gives the frames it left the sync and error bytes out of, and
    /// its bytes: the header, the hunks, the metadata and the map.
    pub(crate) fn chd(frames: &[Vec<u8>], per: usize, kept: &[Kept], tracks: &[&str]) -> (usize, Vec<u8>) {
        let mut dropped = 0;
        let mut hunks: Vec<(u8, Vec<u8>, u16)> = Vec::new();
        for (hunk, how) in frames.chunks(per).zip(kept) {
            let whole = hunk.concat();
            let crc = crc16(&whole);
            if *how == Kept::Stored {
                hunks.push((STORED, whole, crc));
                continue;
            }
            let mut marks = vec![0u8; per.div_ceil(8)];
            let (mut sectors, mut subcode) = (Vec::new(), Vec::new());
            for (f, frame) in hunk.iter().enumerate() {
                let mut sector = frame[..SECTOR].to_vec();
                let mut check = sector.clone();
                ecc(&mut check);
                if sector[..12] == SYNC && check == sector {
                    marks[f / 8] |= 1 << (f % 8);
                    sector[..12].fill(0);
                    sector[0x81c..0x930].fill(0);
                    dropped += 1;
                }
                sectors.extend(sector);
                subcode.extend_from_slice(&frame[SECTOR..]);
            }
            let (kind, base) = if *how == Kept::Lzma { (1, lzma(&sectors)) } else { (0, deflate(&sectors)) };
            let mut bytes = marks;
            bytes.extend((base.len() as u16).to_be_bytes());
            bytes.extend(base);
            bytes.extend(deflate(&subcode));
            hunks.push((kind, bytes, crc));
        }
        let body: Vec<u8> = hunks.iter().flat_map(|h| h.1.iter().copied()).collect();
        let meta_at = HEADER + body.len();
        let mut meta = Vec::new();
        for (i, line) in tracks.iter().enumerate() {
            let text = [line.as_bytes(), &[0]].concat();
            let next = if i + 1 < tracks.len() { meta_at + meta.len() + 16 + text.len() } else { 0 };
            meta.extend_from_slice(b"CHT2");
            meta.push(1);
            meta.extend_from_slice(&(text.len() as u32).to_be_bytes()[1..]);
            meta.extend((next as u64).to_be_bytes());
            meta.extend(text);
        }
        let map_at = meta_at + meta.len();
        let length_bits = hunks.iter().filter(|h| h.0 != STORED).map(|h| 32 - (h.1.len() as u32).leading_zeros()).max().unwrap_or(1);
        let mut bits = Bits::default();
        // Every code four bits long: a kind's code is the kind.
        for _ in 0..16 {
            bits.put(4, 4);
        }
        for hunk in &hunks {
            bits.put(u32::from(hunk.0), 4);
        }
        let (mut raw, mut offset) = (Vec::new(), HEADER as u64);
        for (kind, bytes, crc) in &hunks {
            if *kind != STORED {
                bits.put(bytes.len() as u32, length_bits);
            }
            bits.put(u32::from(*crc), 16);
            raw.push(*kind);
            raw.extend_from_slice(&(bytes.len() as u32).to_be_bytes()[1..]);
            raw.extend_from_slice(&offset.to_be_bytes()[2..]);
            raw.extend(crc.to_be_bytes());
            offset += bytes.len() as u64;
        }
        let mut map = (bits.bytes.len() as u32).to_be_bytes().to_vec();
        map.extend_from_slice(&(HEADER as u64).to_be_bytes()[2..]);
        map.extend(crc16(&raw).to_be_bytes());
        map.extend([length_bits as u8, 0, 0, 0]);
        map.extend(bits.bytes);
        let mut out = b"MComprHD".to_vec();
        for word in [HEADER as u32, 5, CDZL, CDLZ, 0, 0] {
            out.extend(word.to_be_bytes());
        }
        for word in [(frames.len() * FRAME) as u64, map_at as u64, meta_at as u64] {
            out.extend(word.to_be_bytes());
        }
        for word in [(per * FRAME) as u32, FRAME as u32] {
            out.extend(word.to_be_bytes());
        }
        out.resize(HEADER, 0);
        out.extend(body);
        out.extend(meta);
        out.extend(map);
        (dropped, out)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_frame_is_the_same_whether_its_hunk_was_decoded_ahead_or_not() {
        use super::writer::{Kept, chd};
        use super::{Chd, FRAME};
        const FRAMES: u32 = 40;
        let kept = |n: u32| (0..FRAME as u32).map(|i| (i * 7 + n * 31 + i / 256) as u8).collect::<Vec<u8>>();
        let frames: Vec<Vec<u8>> = (0..FRAMES).map(kept).collect();
        let track = format!("TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:{FRAMES} PREGAP:0 PGTYPE:MODE1 PGSUB:RW POSTGAP:0");
        let (_, image) = chd(&frames, 2, &[Kept::Lzma; FRAMES as usize / 2], &[&track]);
        let path = std::env::temp_dir().join(format!("ra-chd-ahead-{}.chd", std::process::id()));
        std::fs::write(&path, image).unwrap();
        let (mut disc, _) = Chd::open(&path).unwrap();
        // In order; then past what is on its way, back, and on from there; and in order to the end.
        let order = (0..12).chain([30, 31, 4, 5, 6, 7, 8, 9, 0, 1, 2, 3, 4]).chain(20..FRAMES);
        for n in order {
            assert!(disc.frame(u64::from(n)).unwrap() == frames[n as usize], "frame {n}");
        }
        assert!(disc.ahead.is_some());
        assert!(disc.frame(u64::from(FRAMES)).is_err());
        drop(disc);
        let _ = std::fs::remove_file(path);
    }

    /// The parity of a mode 2 sector is the same at any address, its header counted as zeroes,
    /// and the one a mode 1 sector of a zero header but for its mode has not; a mode 1 sector's
    /// is of its address too.
    #[test]
    fn a_mode_2_sectors_parity_leaves_its_header_out() {
        let sector = |mode: u8, second: u8| {
            let mut sector: Vec<u8> = (0..2352u32).map(|n| (n * 7 + n / 256) as u8).collect();
            sector[12..16].copy_from_slice(&[0, second, 0x16, mode]);
            super::ecc(&mut sector);
            sector[0x81c..].to_vec()
        };
        assert_eq!(sector(2, 0x02), sector(2, 0x59));
        assert_eq!(sector(2, 0x02), {
            let mut zero: Vec<u8> = (0..2352u32).map(|n| (n * 7 + n / 256) as u8).collect();
            zero[12..16].fill(0);
            super::ecc(&mut zero);
            zero[0x81c..].to_vec()
        });
        assert_ne!(sector(1, 0x02), sector(1, 0x59));
    }
}
