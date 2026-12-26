//! A disc as a folder: its files as files, its sound tracks as WAV files, and a map (`disc.map`)
//! that says where each sector of the disc is in them, so that the folder is the disc still
//! ([`Disc::open`] takes the map). A program reads a disc by its sectors, most of them of no file
//! or not the plain data a file is, so each has to come back as it was:
//!
//! - a file of plain data sectors is its bytes; what is around them in a sector is made again;
//! - a file with other sectors (films and sound: mode 2 form 2) is its sectors whole;
//! - a sector in no file, or one that would not come back the same, is whole in `system.bin`;
//!   one of zeros is only in the map, or in nothing.
//!
//! The map is text, a line an entry: `sectors`, `track`, `file` (numbered from zero in their
//! order) and `span`, a run of sectors with the file they are in, where, and in what form.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use crate::disc::{Cooked, DATA, Disc, Form, RAW, Span, Subchannel, Track, enclose};
use crate::iso::Iso;

/// The first line of a map.
const HEAD: &str = "rhipper disc 1";
/// The map's name in its folder.
pub const MAP: &str = "disc.map";
/// The bytes before the samples of a WAV file.
const WAV_HEAD: usize = 44;

/// What an extraction wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Extracted {
    pub files: usize,
    pub sounds: usize,
    pub bytes: u64,
}

struct Folder {
    root: PathBuf,
    names: Vec<String>,
    taken: HashSet<String>,
    spans: Vec<Span>,
    bytes: u64,
}

impl Folder {
    /// Makes the file `name` under the root, or one of a like name where it is taken.
    fn create(&mut self, name: &str) -> Result<(usize, BufWriter<File>), String> {
        let mut free = name.to_owned();
        let mut n = 2;
        while !self.taken.insert(free.to_ascii_lowercase()) {
            free = format!("{name}~{n}");
            n += 1;
        }
        let path = self.root.join(&free);
        let file = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| File::create(&path));
        let file = file.map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        self.names.push(free);
        Ok((self.names.len() - 1, BufWriter::with_capacity(1 << 20, file)))
    }

    /// Puts a sector in the map, on the end of the last run where it goes on from it.
    fn span(&mut self, lba: u32, file: usize, offset: u64, form: Form) {
        let stride = form.stride();
        if let Some(last) = self.spans.last_mut()
            && last.start + last.sectors == lba
            && last.form == form
            && last.file == file
            && last.offset + u64::from(last.sectors) * stride == offset
        {
            last.sectors += 1;
            return;
        }
        self.spans.push(Span { start: lba, sectors: 1, file, offset, stride, form });
    }
}

/// The name as one this machine's file system takes.
fn plain(path: &str) -> String {
    let part = |part: &str| {
        let name: String = part.chars().map(|c| if c.is_control() || "<>:\"\\|?*".contains(c) { '_' } else { c }).collect();
        let name = name.trim_end_matches(['.', ' ']).to_owned();
        let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
        let device = ["CON", "PRN", "AUX", "NUL"].contains(&stem.as_str())
            || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
        if name.is_empty() || device { format!("_{name}") } else { name }
    };
    path.split('/').map(part).collect::<Vec<_>>().join("/")
}

/// The form a whole sector comes back from when only its user data is kept, or nothing of it;
/// `None` when it would not be the same.
fn form(lba: u32, raw: &[u8]) -> Option<Form> {
    let around: [u8; 4] = raw[16..20].try_into().ok()?;
    let zeros = raw[24..24 + DATA].iter().all(|&byte| byte == 0);
    let form = if zeros { Form::Blank(around) } else { Form::Data(around) };
    let user = if zeros { &[][..] } else { &raw[24..24 + DATA] };
    (enclose(lba, around, user) == raw).then_some(form)
}

fn wav_head(bytes: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(WAV_HEAD);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(36 + bytes).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0\x02\0");
    out.extend_from_slice(&44_100u32.to_le_bytes());
    out.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
    out.extend_from_slice(b"\x04\0\x10\0data");
    out.extend_from_slice(&bytes.to_le_bytes());
    out
}

fn read(disc: &mut Disc, lba: u32) -> Result<Vec<u8>, String> {
    disc.raw(lba).ok_or_else(|| format!("the sector {lba} of the disc cannot be read"))
}

/// Writes the disc at `from` into the folder `to`, and gives its map and what was written.
pub fn extract(from: &Path, to: &Path) -> Result<(PathBuf, Extracted), String> {
    let mut disc = Disc::open(from)?;
    let failed = |e: std::io::Error| format!("cannot write in {}: {e}", to.display());
    std::fs::create_dir_all(to).map_err(failed)?;
    let mut folder = Folder { root: to.to_owned(), names: Vec::new(), taken: HashSet::new(), spans: Vec::new(), bytes: 0 };
    let mut done = Extracted::default();
    let sectors = disc.sectors();
    let tracks = disc.tracks().to_vec();
    // The sectors that are in a file already.
    let mut claimed = vec![false; sectors as usize];

    for (n, track) in tracks.iter().enumerate().filter(|(_, track)| track.audio) {
        let end = tracks.get(n + 1).map_or(sectors, |next| next.start).min(sectors);
        let (file, mut out) = folder.create(&format!("music/track{:02}.wav", track.number))?;
        out.write_all(&wav_head(end.saturating_sub(track.start) * RAW as u32)).map_err(failed)?;
        for lba in track.start..end {
            out.write_all(&read(&mut disc, lba)?).map_err(failed)?;
            folder.span(lba, file, WAV_HEAD as u64 + u64::from(lba - track.start) * RAW as u64, Form::Whole);
            claimed[lba as usize] = true;
        }
        out.flush().map_err(failed)?;
        folder.bytes += u64::from(end.saturating_sub(track.start)) * RAW as u64;
        done.sounds += 1;
    }

    // A disc without a file system is its tracks alone.
    let files = Iso::open(Cooked::new(Disc::open(from)?)).map(|mut iso| iso.files()).unwrap_or_default();
    for (path, (first, len)) in files {
        let count = len.div_ceil(DATA as u32);
        let Some(end) = first.checked_add(count).filter(|&end| count > 0 && end <= sectors) else { continue };
        // Two names of the same sectors, or a file laid over another's: the first has them.
        if claimed[first as usize..end as usize].contains(&true) {
            continue;
        }
        let (file, mut out) = folder.create(&format!("files/{}", plain(&path)))?;
        let before = folder.spans.len();
        let mut whole = false;
        let mut lba = first;
        while lba < end {
            let raw = read(&mut disc, lba)?;
            let at = u64::from(lba - first);
            if whole {
                out.write_all(&raw).map_err(failed)?;
                folder.span(lba, file, at * RAW as u64, Form::Whole);
            } else {
                let left = (len as usize - at as usize * DATA).min(DATA);
                let user = &raw[24..24 + DATA];
                if raw[15] == 2 && form(lba, &raw).is_some() && user[left..].iter().all(|&byte| byte == 0) {
                    out.write_all(&user[..left]).map_err(failed)?;
                    let around = [raw[16], raw[17], raw[18], raw[19]];
                    folder.span(lba, file, at * DATA as u64, Form::Data(around));
                } else {
                    // Not a file of plain data: from its start again, its sectors whole.
                    out.flush().map_err(failed)?;
                    let path = folder.root.join(&folder.names[file]);
                    out = BufWriter::with_capacity(1 << 20, File::create(path).map_err(failed)?);
                    folder.spans.truncate(before);
                    (whole, lba) = (true, first);
                    continue;
                }
            }
            lba += 1;
        }
        out.flush().map_err(failed)?;
        claimed[first as usize..end as usize].fill(true);
        folder.bytes += if whole { u64::from(count) * RAW as u64 } else { u64::from(len) };
        done.files += 1;
    }

    let (system, mut out) = folder.create("system.bin")?;
    let mut at = 0;
    for lba in (0..sectors).filter(|&lba| !claimed[lba as usize]) {
        let raw = read(&mut disc, lba)?;
        if raw.iter().all(|&byte| byte == 0) {
            // What no run has reads as this.
            continue;
        }
        if let Some(blank @ Form::Blank(_)) = form(lba, &raw) {
            folder.span(lba, system, 0, blank);
            continue;
        }
        out.write_all(&raw).map_err(failed)?;
        folder.span(lba, system, at, Form::Whole);
        at += RAW as u64;
    }
    out.flush().map_err(failed)?;
    done.bytes = folder.bytes + at;

    let map = to.join(MAP);
    std::fs::write(&map, text(&folder, &tracks, sectors)).map_err(failed)?;
    // What the dump says of the subchannel goes with the disc.
    for kind in ["sbi", "sub"] {
        let beside = from.with_extension(kind);
        if beside.is_file() {
            std::fs::copy(&beside, map.with_extension(kind)).map_err(failed)?;
        }
    }
    Ok((map, done))
}

fn text(folder: &Folder, tracks: &[Track], sectors: u32) -> String {
    let mut out = format!("{HEAD}\nsectors {sectors}\n");
    for track in tracks {
        let _ = writeln!(out, "track {} {} {}", track.number, if track.audio { "audio" } else { "data" }, track.start);
    }
    for name in &folder.names {
        let _ = writeln!(out, "file {name}");
    }
    let mut spans = folder.spans.clone();
    spans.sort_by_key(|span| span.start);
    for span in spans {
        let (form, around) = match span.form {
            Form::Data(around) => ("data", around),
            Form::Blank(around) => ("blank", around),
            _ => ("whole", [0; 4]),
        };
        let around = u32::from_be_bytes(around);
        let _ = writeln!(out, "span {} {} {} {} {form} {around:08x}", span.start, span.sectors, span.file, span.offset);
    }
    out
}

/// The disc the map at `path` is of.
pub(crate) fn open(path: &Path) -> Result<Disc, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let folder = path.parent().unwrap_or(Path::new("."));
    let mut lines = text.lines();
    if lines.next() != Some(HEAD) {
        return Err(format!("{} is no map of a disc", path.display()));
    }
    let (mut files, mut spans, mut tracks, mut sectors) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for line in lines.filter(|line| !line.is_empty()) {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        let fields: Vec<&str> = rest.split(' ').collect();
        let read = match (word, fields.as_slice()) {
            ("sectors", [n]) => n.parse().map(|n| sectors = n).ok(),
            ("track", [number, kind, start]) => number
                .parse()
                .ok()
                .zip(start.parse().ok())
                .map(|(number, start)| tracks.push(Track { number, audio: *kind == "audio", start })),
            ("file", _) => {
                let at = folder.join(rest);
                files.push(File::open(&at).map_err(|e| format!("cannot open {}, a part of the disc: {e}", at.display()))?);
                Some(())
            }
            ("span", fields) => span(fields).filter(|span| span.file < files.len()).map(|span| spans.push(span)),
            _ => None,
        };
        read.ok_or_else(|| format!("{}: `{line}` is not understood", path.display()))?;
    }
    Ok(Disc::of(files, spans, tracks, sectors, Subchannel::default()))
}

fn span(fields: &[&str]) -> Option<Span> {
    let [start, sectors, file, offset, form, around] = fields else { return None };
    let around = u32::from_str_radix(around, 16).ok()?.to_be_bytes();
    let form = match *form {
        "data" => Form::Data(around),
        "blank" => Form::Blank(around),
        "whole" => Form::Whole,
        _ => return None,
    };
    let (start, sectors) = (start.parse().ok()?, sectors.parse().ok()?);
    Some(Span { start, sectors, file: file.parse().ok()?, offset: offset.parse().ok()?, stride: form.stride(), form })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A disc of the file system [`crate::iso`]'s tests use, its sectors whole, then sectors a
    /// file of films has, a gap and a sound track.
    fn image() -> Vec<u8> {
        let mut out = Vec::new();
        for (lba, user) in (0u32..).zip(crate::iso::tests::image().chunks(DATA)) {
            out.extend(enclose(lba, [0, 0, 8, 0], user));
        }
        for lba in 24..30u32 {
            let mut raw = enclose(lba, [1, 2, 0x64, 4], &[]);
            for (n, byte) in raw[24..].iter_mut().enumerate() {
                *byte = (n as u32 * 7 + lba) as u8;
            }
            out.extend(raw);
        }
        out.extend(vec![0; 2 * RAW]);
        out.extend((0..5 * RAW).map(|n| (n * 13 / 5) as u8));
        out
    }

    #[test]
    fn a_disc_comes_back_from_its_folder_sector_by_sector() {
        let dir = std::env::temp_dir().join(format!("ra-extract-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("d.bin"), image()).unwrap();
        let cue = "FILE \"d.bin\" BINARY\n TRACK 01 MODE2/2352\n INDEX 01 00:00:00\n TRACK 02 AUDIO\n INDEX 01 00:00:32\n";
        std::fs::write(dir.join("d.cue"), cue).unwrap();
        let mut sbi = b"SBI\0".to_vec();
        sbi.extend([0, 2, 5, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        std::fs::write(dir.join("d.sbi"), sbi).unwrap();

        let (map, done) = extract(&dir.join("d.cue"), &dir.join("out")).unwrap();
        assert_eq!((done.files, done.sounds), (2, 1));
        assert_eq!(std::fs::read(dir.join("out/files/DATA/HELLO.TXT")).unwrap(), b"hello\n");
        assert_eq!(std::fs::metadata(dir.join("out/music/track02.wav")).unwrap().len(), (WAV_HEAD + 5 * RAW) as u64);

        let (mut disc, mut back) = (Disc::open(&dir.join("d.cue")).unwrap(), Disc::open(&map).unwrap());
        assert_eq!((back.sectors(), back.tracks()), (disc.sectors(), disc.tracks()));
        for lba in 0..=disc.sectors() {
            assert!(disc.raw(lba) == back.raw(lba), "the sector {lba}");
        }
        assert_eq!(back.subchannel().position(155), disc.subchannel().position(155));
        assert_eq!(back.subchannel().position(155).0, 154);
        drop((disc, back));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_is_one_the_file_system_takes() {
        assert_eq!(plain("DATA/A?B.DAT"), "DATA/A_B.DAT");
        assert_eq!(plain("../AUX.BIN"), "_/_AUX.BIN");
    }
}
