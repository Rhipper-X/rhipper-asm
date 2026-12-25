//! A compact disc as the files a dump of one is kept in: its tracks, and each sector as the 2352
//! bytes the drive reads, whatever the dump stores of them.
//!
//! - A cue sheet (`.cue`) names the files and the tracks in them: one file for the disc, or one
//!   a track; data tracks of whole sectors (`MODE1/2352`, `MODE2/2352`) or of their user data
//!   alone (`MODE1/2048`), and audio tracks.
//! - A bare image (`.bin`, `.img`, `.iso`) is one data track: whole sectors when it starts with
//!   a sector's sync pattern, the user data of each otherwise.
//! - A CHD (`.chd`, version 5) keeps the tracks and their sectors compressed (`crate::chd`).
//! - A map (`.map`) is of a disc taken apart into its files (`crate::extract`).
//!
//! A sector kept as its user data is given back whole, as a mode 2 form 1 sector with its
//! address: what a program that asks the drive for whole sectors reads.
//!
//! The subchannel a dump kept beside the image, under its name (`.sbi`, redump's sectors whose Q
//! is wrong; `.sub`, CloneCD's 96 bytes a sector), says which sectors' Q is not their address.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::chd::Chd;

/// The bytes of a sector as the drive reads it, and of the user data in a data sector.
pub const RAW: usize = 2352;
pub const DATA: usize = 2048;
/// What starts a data sector.
pub(crate) const SYNC: [u8; 12] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];

/// A track of the disc: its number, whether it is sound, and where it starts, in sectors from
/// the start of the program area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Track {
    pub number: u8,
    pub audio: bool,
    pub start: u32,
}

/// How a file keeps the sectors of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Form {
    /// The bytes of a sector its length says: all, or a part the rest is put around.
    Whole,
    /// All of them, the samples big-endian, as a CHD keeps a sound track's.
    Swapped,
    /// The user data of a mode 2 form 1 sector with this subheader and its checksums, the last
    /// one's as far as the file goes and zeros past it.
    Data([u8; 4]),
    /// Nothing: a sector as `Data`'s, its user data zeros.
    Blank([u8; 4]),
}

impl Form {
    /// The bytes a sector of a disc taken apart has in its file.
    pub(crate) fn stride(self) -> u64 {
        match self {
            Self::Whole | Self::Swapped => RAW as u64,
            Self::Data(_) => DATA as u64,
            Self::Blank(_) => 0,
        }
    }
}

/// A run of sectors a file holds.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Span {
    /// The first sector on the disc and how many follow.
    pub start: u32,
    pub sectors: u32,
    pub file: usize,
    /// Where the run starts in the file (in a CHD, its first frame), and the bytes the file
    /// keeps of each sector.
    pub offset: u64,
    pub stride: u64,
    pub form: Form,
}

pub struct Disc {
    files: Vec<File>,
    /// The CHD the sectors are read from, for a disc that is one.
    chd: Option<Chd>,
    spans: Vec<Span>,
    tracks: Vec<Track>,
    /// The sectors of the program area: where the lead-out starts.
    sectors: u32,
    subchannel: Subchannel,
}

/// The sectors whose subchannel Q is not their regular position, as the dump of a disc's
/// subchannel says; none for an image without one.
#[derive(Debug, Clone, Default)]
pub struct Subchannel {
    /// By the sector, from 00:00:00: its Q's ten bytes when their checksum is right, none when
    /// it is wrong (psx-spx, `SBI`: every sector an `.sbi` lists has a wrong one).
    changed: BTreeMap<u32, Option<[u8; 10]>>,
    /// The files looked for beside an image that has none of them.
    pub missing: Vec<PathBuf>,
}

/// The checksum of a Q's ten bytes, as its last two keep it: CRC-16-CCITT, inverted, high byte
/// first.
pub(crate) fn q_checksum(q: &[u8]) -> [u8; 2] {
    let mut crc = 0u16;
    for &byte in q {
        crc ^= u16::from(byte) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    (!crc).to_be_bytes()
}

impl Subchannel {
    /// The subchannel kept beside the image at `image`: its `.sbi`, else its `.sub`. A file that
    /// cannot be read is said on stderr, and the disc's Q is then regular.
    pub fn beside(image: &Path) -> Self {
        let (sbi, sub) = (image.with_extension("sbi"), image.with_extension("sub"));
        let read = |path: &Path| std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()));
        let kept = if sbi.is_file() {
            read(&sbi).and_then(|bytes| Self::sbi(&bytes).map_err(|why| format!("{}: {why}", sbi.display())))
        } else if sub.is_file() {
            read(&sub).map(|bytes| Self::sub(&bytes))
        } else {
            return Self { missing: vec![sbi, sub], ..Self::default() };
        };
        kept.unwrap_or_else(|why| {
            eprintln!("ra: {why}; the disc's subchannel is read as regular");
            Self::default()
        })
    }

    /// An `.sbi`: `SBI\0`, then a sector's absolute address in BCD, a format, and the Q bytes it
    /// says (1: all ten; 2: the relative address; 3: the absolute one). Its checksums are not
    /// kept, and the sectors are there for theirs being wrong: their Q is never answered.
    pub fn sbi(bytes: &[u8]) -> Result<Self, String> {
        let entries = bytes.strip_prefix(b"SBI\0").ok_or("not an SBI file")?;
        let mut changed = BTreeMap::new();
        let mut at = 0;
        while at < entries.len() {
            let entry = entries.get(at..at + 4).ok_or("an entry cut short")?;
            let bcd = |v: u8| u32::from(v >> 4) * 10 + u32::from(v & 0xf);
            let sector = (bcd(entry[0]) * 60 + bcd(entry[1])) * 75 + bcd(entry[2]);
            let kept = match entry[3] {
                1 => 10,
                2 | 3 => 3,
                format => return Err(format!("sector {sector} has format {format}, which SBI has not")),
            };
            if entries.len() < at + 4 + kept {
                return Err("an entry cut short".into());
            }
            changed.insert(sector, None);
            at += 4 + kept;
        }
        Ok(Self { changed, missing: Vec::new() })
    }

    /// A `.sub`: 96 bytes a sector of the image from its first, the subchannels P to W of 12
    /// each. A sector is kept whose Q's checksum is wrong, or whose absolute address is not the
    /// sector's own; a Q of zeros is one the dump did not read.
    pub fn sub(bytes: &[u8]) -> Self {
        let mut changed = BTreeMap::new();
        let (chunks, _) = bytes.as_chunks::<96>();
        for (lba, sector) in (0u32..).zip(chunks) {
            let q = &sector[12..24];
            if q.iter().all(|b| *b == 0) {
                continue;
            }
            let at = lba + PREGAP;
            if q[10..] != q_checksum(&q[..10]) {
                changed.insert(at, None);
            } else if q[7..10] != msf(at) {
                changed.insert(at, Some(q[..10].try_into().expect("ten bytes")));
            }
        }
        Self { changed, missing: Vec::new() }
    }

    /// What GetlocP answers from with the head at `at`, from 00:00:00: the last sector up to it
    /// whose Q's checksum is right, the drive keeping that one's past those with a wrong one
    /// (psx-spx, `LibCrypt`); and that sector's Q, when it is not the sector's regular position.
    pub fn position(&self, at: u32) -> (u32, Option<[u8; 10]>) {
        let mut at = at;
        loop {
            match self.changed.get(&at) {
                Some(None) if at > 0 => at -= 1,
                Some(Some(q)) => return (at, Some(*q)),
                _ => return (at, None),
            }
        }
    }
}

/// `mm:ss:ff` as sectors.
fn frames(text: &str) -> Option<u32> {
    let mut fields = text.split(':').map(|f| f.trim().parse::<u32>().ok());
    let (m, s, f) = (fields.next()??, fields.next()??, fields.next()??);
    Some((m * 60 + s) * 75 + f)
}

/// The sectors before the program area: the two seconds of the first track's pregap.
pub const PREGAP: u32 = 150;

/// The sectors of the lead-out a drive finds past the program area, to the end of the disc's
/// surface. The standard asks 90 seconds at least, and a disc's runs as far as it was pressed or
/// written: the console's disc of ps1-tests' `cdrom/getloc` reads lead-out at 3:34 past its start
/// and nothing at 4:05. Four minutes, a length inside that.
pub const LEAD_OUT: u32 = 4 * 60 * 75;

/// A sector's number as the minutes, seconds and frames of its address, in BCD.
pub fn address(lba: u32) -> [u8; 3] {
    msf(lba + PREGAP)
}

/// A place on the disc, in sectors from 00:00:00, as minutes, seconds and frames in BCD.
pub fn msf(at: u32) -> [u8; 3] {
    let bcd = |v: u32| (((v / 10) << 4) | (v % 10)) as u8;
    [bcd(at / 4500), bcd(at / 75 % 60), bcd(at % 75)]
}

/// The sector at `at`, in sectors from 00:00:00, of a data disc's pregap or lead-out: a mode 2
/// sector of zeros with its address, whose header the console reads in both (`cdrom/getloc`).
pub fn blank(at: u32) -> Vec<u8> {
    let mut raw = vec![0u8; RAW];
    raw[..12].copy_from_slice(&SYNC);
    raw[12..15].copy_from_slice(&msf(at));
    raw[15] = 2;
    raw
}

/// The sector `lba` of a disc made for a run, never read off one: a whole mode 2 data sector,
/// its sync, its address in the header, a subheader of data and user data of zeros.
pub fn made(lba: u32) -> Vec<u8> {
    let mut raw = vec![0u8; RAW];
    raw[..12].copy_from_slice(&SYNC);
    raw[12..15].copy_from_slice(&address(lba));
    raw[15] = 2;
    raw[16..24].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
    raw
}

/// The mode 2 form 1 sector `lba` around its user data, zeros past what there is of it: its address,
/// the subheader `around`, its checksum and its error correction.
pub(crate) fn enclose(lba: u32, around: [u8; 4], user: &[u8]) -> Vec<u8> {
    let mut raw = made(lba);
    raw[16..20].copy_from_slice(&around);
    raw[20..24].copy_from_slice(&around);
    raw[24..24 + user.len()].copy_from_slice(user);
    crate::sector::seal(&mut raw);
    raw
}

impl Disc {
    /// The disc the file at `path` is, or is the cue sheet of.
    pub fn open(path: &Path) -> Result<Self, String> {
        let is = |kind: &str| path.extension().is_some_and(|e| e.eq_ignore_ascii_case(kind));
        let mut disc = if is("cue") {
            Self::cue(path)
        } else if is("chd") {
            Self::chd(path)
        } else if is("map") {
            crate::extract::open(path)
        } else {
            Self::image(path)
        }?;
        disc.subchannel = Subchannel::beside(path);
        Ok(disc)
    }

    /// The disc whose sectors are `spans` of `files`, in their order.
    pub(crate) fn of(files: Vec<File>, spans: Vec<Span>, tracks: Vec<Track>, sectors: u32, subchannel: Subchannel) -> Self {
        Self { files, chd: None, spans, tracks, sectors, subchannel }
    }

    /// A CHD: the tracks its metadata lists, each a run of its frames.
    fn chd(path: &Path) -> Result<Self, String> {
        let (chd, pieces) = Chd::open(path)?;
        let spans: Vec<Span> = pieces
            .iter()
            .map(|p| Span {
                start: p.start,
                sectors: p.sectors,
                file: 0,
                offset: p.frame,
                stride: p.kept,
                form: if p.track.audio { Form::Swapped } else { Form::Whole },
            })
            .collect();
        let sectors = spans.iter().map(|s| s.start + s.sectors).max().unwrap_or(0);
        let tracks = pieces.iter().map(|p| p.track).collect();
        Ok(Self { files: Vec::new(), chd: Some(chd), spans, tracks, sectors, subchannel: Subchannel::default() })
    }

    /// A bare image: one data track.
    fn image(path: &Path) -> Result<Self, String> {
        let mut file = File::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        let len = file.metadata().map_err(|e| e.to_string())?.len();
        let mut head = [0u8; 12];
        let whole = file.read_exact(&mut head).is_ok() && head == SYNC && len % RAW as u64 == 0;
        let stride = if whole { RAW } else { DATA } as u64;
        let sectors = u32::try_from(len / stride).map_err(|_| format!("{} is too large for a disc", path.display()))?;
        if sectors == 0 {
            return Err(format!("{} holds no sector", path.display()));
        }
        let span = Span { start: 0, sectors, file: 0, offset: 0, stride, form: Form::Whole };
        let track = Track { number: 1, audio: false, start: 0 };
        Ok(Self { files: vec![file], chd: None, spans: vec![span], tracks: vec![track], sectors, subchannel: Subchannel::default() })
    }

    /// A cue sheet: the files it names, beside it, and the tracks in them.
    fn cue(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
        let folder = path.parent().unwrap_or(Path::new("."));
        let mut disc =
            Self { files: Vec::new(), chd: None, spans: Vec::new(), tracks: Vec::new(), sectors: 0, subchannel: Subchannel::default() };
        // The file being read: its length in bytes, and where its first sector is on the disc.
        let mut current: Option<(usize, u64, u32)> = None;
        // The track being read: its number, the bytes a sector takes in the file, whether it is
        // sound, and where its sectors start in the file (its first index).
        let mut track: Option<(u8, u64, bool, Option<u32>)> = None;
        // The track before it in the same file, until this one's first index says where it ends.
        let mut before: Option<(u8, u64, bool, Option<u32>)> = None;
        // The sectors a `PREGAP` says precede a track without being in any file.
        let mut gaps = 0u32;
        let close =
            |disc: &mut Self, track: &mut Option<(u8, u64, bool, Option<u32>)>, current: Option<(usize, u64, u32)>, until: Option<u32>| {
                let (Some((_, stride, audio, Some(first))), Some((file, len, base))) = (track.take(), current) else { return };
                let end = until.unwrap_or((len / stride) as u32);
                if end > first {
                    let _ = audio;
                    disc.spans.push(Span {
                        start: base + first,
                        sectors: end - first,
                        file,
                        offset: u64::from(first) * stride,
                        stride,
                        form: Form::Whole,
                    });
                }
            };
        for line in text.lines() {
            let line = line.trim();
            let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            match word.to_ascii_uppercase().as_str() {
                "FILE" => {
                    close(&mut disc, &mut before, current, None);
                    close(&mut disc, &mut track, current, None);
                    // The file's sectors are the disc's after those of the files before it.
                    let base = disc.spans.iter().map(|s| s.start + s.sectors).max().unwrap_or(0) + std::mem::take(&mut gaps);
                    let name = rest
                        .trim()
                        .strip_prefix('"')
                        .and_then(|r| r.split_once('"'))
                        .map_or_else(|| rest.split_whitespace().next().unwrap_or(""), |(name, _)| name);
                    let at = folder.join(name);
                    let file = File::open(&at).map_err(|e| format!("cannot open {}, which {} names: {e}", at.display(), path.display()))?;
                    let len = file.metadata().map_err(|e| e.to_string())?.len();
                    disc.files.push(file);
                    current = Some((disc.files.len() - 1, len, base));
                }
                "TRACK" => {
                    let mut fields = rest.split_whitespace();
                    let number: u8 = fields
                        .next()
                        .and_then(|n| n.parse().ok())
                        .ok_or_else(|| format!("{}: a track without a number", path.display()))?;
                    let kind = fields.next().unwrap_or("").to_ascii_uppercase();
                    let stride = match kind.rsplit('/').next().and_then(|s| s.parse::<u64>().ok()) {
                        Some(stride @ (2048 | 2352)) => stride,
                        None if kind == "AUDIO" => RAW as u64,
                        _ => return Err(format!("{}: track {number} is `{kind}`, a form this reads no sectors of", path.display())),
                    };
                    // The track before ends where this one's first index is, once it is read.
                    before = track.take();
                    track = Some((number, stride, kind == "AUDIO", None));
                }
                "PREGAP" => gaps += frames(rest).unwrap_or(0),
                "INDEX" => {
                    let mut fields = rest.split_whitespace();
                    let (Some(index), Some(at)) = (fields.next().and_then(|n| n.parse::<u32>().ok()), fields.next().and_then(frames))
                    else {
                        continue;
                    };
                    let Some((number, _, audio, first)) = &mut track else { continue };
                    if first.is_none() {
                        // The track's sectors start here: the one before it in the file ends.
                        *first = Some(at);
                        close(&mut disc, &mut before, current, Some(at));
                    }
                    if index == 1 {
                        let base = current.map_or(0, |(_, _, base)| base);
                        disc.tracks.push(Track { number: *number, audio: *audio, start: base + at });
                    }
                }
                _ => {}
            }
        }
        close(&mut disc, &mut track, current, None);
        disc.sectors = disc.spans.iter().map(|s| s.start + s.sectors).max().unwrap_or(0);
        if disc.tracks.is_empty() || disc.sectors == 0 {
            return Err(format!("{} names no track", path.display()));
        }
        Ok(disc)
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    /// The sectors of the program area: where the lead-out starts.
    pub fn sectors(&self) -> u32 {
        self.sectors
    }

    /// What the subchannel kept beside the image says of the sectors' Q.
    pub fn subchannel(&self) -> &Subchannel {
        &self.subchannel
    }

    /// The track the sector `lba` is in.
    pub fn track_at(&self, lba: u32) -> Option<Track> {
        self.tracks.iter().rev().find(|t| t.start <= lba).or(self.tracks.first()).copied()
    }

    /// The sector `lba` as the drive reads it; `None` past the disc's end, or where its file
    /// cannot be read. A sector no file holds (a gap the cue sheet only declares) is silence.
    pub fn raw(&mut self, lba: u32) -> Option<Vec<u8>> {
        if lba >= self.sectors {
            return None;
        }
        // The runs are in the disc's order.
        let after = self.spans.partition_point(|s| s.start <= lba);
        let span = after.checked_sub(1).map(|n| self.spans[n]).filter(|s| lba - s.start < s.sectors);
        let Some(span) = span else { return Some(vec![0u8; RAW]) };
        let at = u64::from(lba - span.start);
        match span.form {
            Form::Blank(around) => return Some(enclose(lba, around, &[])),
            Form::Data(around) => {
                let file = &mut self.files[span.file];
                file.seek(SeekFrom::Start(span.offset + at * DATA as u64)).ok()?;
                let mut user = Vec::with_capacity(DATA);
                file.take(DATA as u64).read_to_end(&mut user).ok()?;
                return Some(enclose(lba, around, &user));
            }
            Form::Whole | Form::Swapped => {}
        }
        let mut kept = vec![0u8; span.stride as usize];
        if let Some(chd) = &mut self.chd {
            // A frame keeps the bytes of its sector the track keeps from its start.
            let frame = chd.frame(span.offset + at).ok()?;
            kept.copy_from_slice(&frame[..span.stride as usize]);
        } else {
            let file = &mut self.files[span.file];
            file.seek(SeekFrom::Start(span.offset + at * span.stride)).ok()?;
            file.read_exact(&mut kept).ok()?;
        }
        if span.form == Form::Swapped {
            for sample in kept.as_chunks_mut::<2>().0 {
                sample.swap(0, 1);
            }
        }
        if kept.len() == RAW {
            return Some(kept);
        }
        let mut out = vec![0u8; RAW];
        out[..12].copy_from_slice(&SYNC);
        out[12..15].copy_from_slice(&address(lba));
        out[15] = 2;
        if kept.len() == DATA {
            // The user data alone: the sector around it, as mode 2 form 1 has it.
            out[16..24].copy_from_slice(&[0, 0, 8, 0, 0, 0, 8, 0]);
            out[24..24 + DATA].copy_from_slice(&kept);
        } else {
            // A mode 2 sector without its sync and header.
            out[16..].copy_from_slice(&kept);
        }
        Some(out)
    }

    /// The user data of the data sector `lba`.
    pub fn data(&mut self, lba: u32) -> Option<Vec<u8>> {
        let raw = self.raw(lba)?;
        let from = if raw[15] == 1 { 16 } else { 24 };
        Some(raw[from..from + DATA].to_vec())
    }
}

/// The disc's user data as one run of bytes, a sector after a sector: what a file system on
/// it is read from.
pub struct Cooked {
    pub disc: Disc,
    at: u64,
}

impl Cooked {
    pub fn new(disc: Disc) -> Self {
        Self { disc, at: 0 }
    }
}

impl Read for Cooked {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let (lba, within) = ((self.at / DATA as u64) as u32, (self.at % DATA as u64) as usize);
        let Some(sector) = self.disc.data(lba) else { return Ok(0) };
        let n = buf.len().min(DATA - within);
        buf[..n].copy_from_slice(&sector[within..within + n]);
        self.at += n as u64;
        Ok(n)
    }
}

impl Seek for Cooked {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let len = u64::from(self.disc.sectors) * DATA as u64;
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => len.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or_else(|| std::io::Error::other("a seek before the disc's first byte"))?;
        Ok(self.at)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratch folder of this test's own.
    fn folder(name: &str) -> std::path::PathBuf {
        let at = std::env::temp_dir().join(format!("ra-disc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        std::fs::create_dir_all(&at).unwrap();
        at
    }

    /// A whole mode 2 sector whose user data is all `byte`.
    fn sector(lba: u32, byte: u8) -> Vec<u8> {
        let mut out = vec![0u8; RAW];
        out[..12].copy_from_slice(&SYNC);
        out[12..15].copy_from_slice(&address(lba));
        out[15] = 2;
        out[24..24 + DATA].fill(byte);
        out
    }

    #[test]
    fn a_bare_image_is_whole_sectors_or_their_user_data() {
        let dir = folder("bare");
        std::fs::write(dir.join("whole.bin"), [sector(0, 1), sector(1, 2)].concat()).unwrap();
        std::fs::write(dir.join("data.iso"), [vec![3u8; DATA], vec![4u8; DATA]].concat()).unwrap();
        let mut whole = Disc::open(&dir.join("whole.bin")).unwrap();
        assert_eq!((whole.sectors(), whole.data(1).unwrap()[0], whole.raw(1).unwrap()[15]), (2, 2, 2));
        assert!(whole.raw(2).is_none(), "past the end");
        let mut data = Disc::open(&dir.join("data.iso")).unwrap();
        let raw = data.raw(1).unwrap();
        assert_eq!((&raw[..12], &raw[12..16], raw[24]), (&SYNC[..], &[0, 2, 1, 2][..], 4), "the sector around the data, with its address");
        assert_eq!(data.data(0).unwrap(), vec![3u8; DATA]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_cue_sheet_names_the_tracks_of_one_file_or_of_several() {
        let dir = folder("cue");
        // One file: a data track of three sectors, then sound whose first index is two in.
        std::fs::write(dir.join("one.bin"), [sector(0, 1), sector(1, 1), sector(2, 1), vec![7u8; RAW * 4]].concat()).unwrap();
        std::fs::write(
            dir.join("one.cue"),
            "FILE \"one.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 00 00:00:03\n    INDEX 01 00:00:05\n",
        )
        .unwrap();
        let mut one = Disc::open(&dir.join("one.cue")).unwrap();
        assert_eq!(one.tracks(), [Track { number: 1, audio: false, start: 0 }, Track { number: 2, audio: true, start: 5 }]);
        assert_eq!((one.sectors(), one.data(2).unwrap()[0], one.raw(4).unwrap()[100]), (7, 1, 7));
        assert_eq!(one.track_at(6).map(|t| t.number), Some(2));
        // A file a track, the second with its gap in it; the first of user data alone.
        std::fs::write(dir.join("a.bin"), vec![9u8; DATA * 2]).unwrap();
        std::fs::write(dir.join("b.bin"), vec![5u8; RAW * 3]).unwrap();
        std::fs::write(
            dir.join("two.cue"),
            "FILE \"a.bin\" BINARY\n TRACK 01 MODE1/2048\n  INDEX 01 00:00:00\nFILE \"b.bin\" BINARY\n TRACK 02 AUDIO\n  INDEX 00 00:00:00\n  INDEX 01 00:00:01\n",
        )
        .unwrap();
        let mut two = Disc::open(&dir.join("two.cue")).unwrap();
        assert_eq!(two.tracks()[1], Track { number: 2, audio: true, start: 3 });
        assert_eq!((two.sectors(), two.data(1).unwrap()[5], two.raw(4).unwrap()[0]), (5, 9, 5));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_disc_reads_the_subchannel_kept_beside_its_image() {
        assert_eq!(q_checksum(b"123456789"), [0xce, 0x3c], "CRC-16-CCITT of the check string, inverted");
        let dir = folder("subchannel");
        let image = [sector(0, 1), sector(1, 2)].concat();
        for name in ["plain.bin", "listed.bin", "kept.bin", "cut.bin"] {
            std::fs::write(dir.join(name), &image).unwrap();
        }
        // Without a file every sector is its own, and the files looked for are named.
        let plain = Disc::open(&dir.join("plain.bin")).unwrap();
        assert_eq!(plain.subchannel().position(PREGAP + 1), (PREGAP + 1, None));
        assert_eq!(plain.subchannel().missing, [dir.join("plain.sbi"), dir.join("plain.sub")]);
        // An .sbi's sector has a wrong checksum: the place stays the sector's before it.
        std::fs::write(dir.join("listed.sbi"), [&b"SBI\0"[..], &[0x00, 0x02, 0x01, 3, 0x00, 0x02, 0x11]].concat()).unwrap();
        let listed = Disc::open(&dir.join("listed.bin")).unwrap();
        assert!(listed.subchannel().missing.is_empty());
        assert_eq!(listed.subchannel().position(PREGAP + 1), (PREGAP, None));
        assert_eq!(listed.subchannel().position(PREGAP), (PREGAP, None), "a regular sector is its own");
        // A .sub's Q with a right checksum and another address is answered as it is.
        let mut q = [0x41, 0x01, 0x01, 0x00, 0x00, 0x01, 0x00, 0x00, 0x02, 0x09, 0, 0];
        let sum = q_checksum(&q[..10]);
        q[10..].copy_from_slice(&sum);
        let mut sub = vec![0u8; 96 * 2];
        sub[96 + 12..96 + 24].copy_from_slice(&q);
        std::fs::write(dir.join("kept.sub"), sub).unwrap();
        let kept = Disc::open(&dir.join("kept.bin")).unwrap();
        assert_eq!(kept.subchannel().position(PREGAP + 1), (PREGAP + 1, Some(q[..10].try_into().unwrap())));
        assert_eq!(kept.subchannel().position(PREGAP), (PREGAP, None), "a Q of zeros is one the dump did not read");
        // An .sbi cut short is read as regular.
        std::fs::write(dir.join("cut.sbi"), [&b"SBI\0"[..], &[0x00, 0x02, 0x01, 1, 0x00]].concat()).unwrap();
        let cut = Disc::open(&dir.join("cut.bin")).unwrap();
        assert_eq!((cut.subchannel().position(PREGAP + 1), cut.subchannel().missing.len()), ((PREGAP + 1, None), 0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_user_data_reads_as_one_run_of_bytes() {
        let dir = folder("cooked");
        std::fs::write(dir.join("d.bin"), [sector(0, 1), sector(1, 2)].concat()).unwrap();
        let mut cooked = Cooked::new(Disc::open(&dir.join("d.bin")).unwrap());
        cooked.seek(SeekFrom::Start(DATA as u64 - 1)).unwrap();
        let mut two = [0u8; 2];
        cooked.read_exact(&mut two).unwrap();
        assert_eq!(two, [1, 2]);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_chd_is_the_disc_of_the_cue_sheet_it_was_made_from() {
        use crate::chd::FRAME;
        use crate::chd::writer::{Kept, chd};
        let dir = folder("chd");
        // A mode 1 sector, whose sync and error bytes the CHD leaves out and rebuilds.
        let mut one = sector(1, 0);
        one[15] = 1;
        one[16..16 + DATA].fill(6);
        one[2064..2068].copy_from_slice(&[1, 2, 3, 4]);
        crate::chd::ecc(&mut one);
        let sound: Vec<Vec<u8>> = (3..7u32).map(|lba| (0..RAW as u32).map(|i| (i * 7 + lba) as u8).collect()).collect();
        let sectors = [vec![sector(0, 1), one, sector(2, 3)], sound.clone()].concat();
        std::fs::write(dir.join("disc.bin"), sectors.concat()).unwrap();
        std::fs::write(
            dir.join("disc.cue"),
            "FILE \"disc.bin\" BINARY\n  TRACK 01 MODE2/2352\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 00 00:00:03\n    INDEX 01 00:00:05\n",
        )
        .unwrap();
        // As `chdman` keeps them: a frame a sector and its subcode, the data track padded to
        // four frames, the sound's samples big-endian.
        let frame = |sector: &[u8], audio: bool| {
            let mut frame = sector.to_vec();
            if audio {
                frame.chunks_exact_mut(2).for_each(|s| s.swap(0, 1));
            }
            frame.resize(FRAME, 0x40);
            frame
        };
        let mut frames: Vec<Vec<u8>> = sectors[..3].iter().map(|s| frame(s, false)).collect();
        frames.push(vec![0; FRAME]);
        frames.extend(sound.iter().map(|s| frame(s, true)));
        let tracks = [
            "TRACK:1 TYPE:MODE2_RAW SUBTYPE:NONE FRAMES:3 PREGAP:0 PGTYPE:MODE1 PGSUB:RW POSTGAP:0",
            "TRACK:2 TYPE:AUDIO SUBTYPE:NONE FRAMES:4 PREGAP:2 PGTYPE:VAUDIO PGSUB:RW POSTGAP:0",
        ];
        let (dropped, image) = chd(&frames, 2, &[Kept::Deflate, Kept::Lzma, Kept::Stored, Kept::Deflate], &tracks);
        assert_eq!(dropped, 1, "the mode 1 sector is kept without its sync and error bytes");
        std::fs::write(dir.join("disc.chd"), &image).unwrap();
        let mut cue = Disc::open(&dir.join("disc.cue")).unwrap();
        let mut made = Disc::open(&dir.join("disc.chd")).unwrap();
        assert_eq!((made.tracks(), made.sectors()), (cue.tracks(), cue.sectors()));
        for lba in 0..=cue.sectors() {
            assert!(made.raw(lba) == cue.raw(lba), "sector {lba}");
        }
        // Cut short, its map is gone; with its tag changed, it is no CHD: each is refused by name.
        std::fs::write(dir.join("cut.chd"), &image[..image.len() - 8]).unwrap();
        let mut tag = image.clone();
        tag[0] = b'X';
        std::fs::write(dir.join("tag.chd"), tag).unwrap();
        for name in ["cut.chd", "tag.chd"] {
            let refused = Disc::open(&dir.join(name)).err().expect(name);
            assert!(refused.contains(name), "{refused}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }
}
