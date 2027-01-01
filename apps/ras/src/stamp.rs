//! The stamp of a folder of C: `ras.json`, which `decompile` writes beside the C and `rebuild`
//! adds to. It says which build of `ras` made the folder, from what input and when, and holds a
//! hash of the C as it was written, so `ras status` can tell a folder made by another build, an
//! input that changed and C that was edited, without making the folder again.
//!
//! The hash of a file is the SHA-256 of its bytes. The hash of a set of files is one SHA-256 over
//! each file in the order of its relative path (with `/` between the parts): the path, a zero
//! byte, the length in 8 little-endian bytes, the bytes.

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

/// The stamp's file in the folder of the C.
const NAME: &str = "ras.json";

/// What `ras.json` holds.
#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Stamp {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    decompile: Option<Decompiled>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rebuild: Option<Rebuilt>,
}

/// The decompile that wrote the folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Decompiled {
    /// The version of the `ras` that wrote the C.
    version: String,
    /// The input's path, absolute.
    input: String,
    /// The hash of the input: of a file's bytes, or of a directory's files.
    input_sha256: String,
    /// Seconds since the epoch.
    time: u64,
    /// The hash of every `.c`, `.h` and `functions.txt` under the folder.
    c_sha256: String,
}

/// The last rebuild of the folder's C.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rebuilt {
    /// The version of the `ras` that rebuilt.
    version: String,
    /// The original's path, absolute.
    original: String,
    original_sha256: String,
    /// Where the rebuilt program went, absolute.
    out: String,
    /// Seconds since the epoch.
    time: u64,
}

/// Writes the stamp of a decompile of `input` into `out`. A rebuild an older stamp records was of
/// other C, and goes.
pub(crate) fn decompiled(input: &Path, out: &Path) -> Result<()> {
    let stamp = Stamp { decompile: Some(decompile_of(input, out, env!("RAS_VERSION"))?), rebuild: None };
    write(out, &stamp)
}

/// Adds the rebuild of the C in `from` against `original` into `out` to the stamp of `from`.
pub(crate) fn rebuilt(from: &Path, original: &Path, out: &Path) -> Result<()> {
    let mut stamp = read(from)?.unwrap_or_default();
    stamp.rebuild = Some(Rebuilt {
        version: env!("RAS_VERSION").to_owned(),
        original: absolute(original),
        original_sha256: hash_input(original, from)?,
        out: absolute(out),
        time: now(),
    });
    write(from, &stamp)
}

/// `ras status`: what the stamp of `folder` says against what is there now. Fails unless the
/// folder is current: made by this version, from an input that still has its hash.
pub(crate) fn status(folder: &Path, original: Option<&Path>, json: bool) -> Result<()> {
    let report = report(folder, original, env!("RAS_VERSION"))?;
    let mut out = std::io::stdout().lock();
    if json {
        serde_json::to_writer_pretty(&mut out, &report)?;
        writeln!(out)?;
    } else {
        for line in report.lines() {
            writeln!(out, "{line}")?;
        }
    }
    drop(out);
    if let Some(failure) = report.failure(folder) {
        bail!("{failure}");
    }
    Ok(())
}

/// How the input is against its recorded hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Input {
    Unchanged,
    Changed,
    Missing,
}

/// What `status` says of a folder.
#[derive(Debug, Serialize)]
struct Report {
    /// The version running now.
    running: String,
    /// The decompile's stamp; none in a folder an older build made.
    decompile: Option<Decompiled>,
    /// Whether the version that made the folder is the one running.
    same_version: bool,
    /// The path the input was looked for at: the recorded one, or `--original`.
    input: Option<String>,
    input_state: Option<Input>,
    /// Whether the C differs from what was written.
    c_edited: Option<bool>,
    rebuild: Option<Rebuilt>,
    /// Same version and same input.
    current: bool,
}

impl Report {
    fn lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        match &self.decompile {
            None => lines.push("no stamp: an older build of ras made this folder".to_owned()),
            Some(made) => {
                lines.push(format!("made by ras {} on {}", made.version, date(made.time)));
                lines.push(if self.same_version {
                    "version: the one running now".to_owned()
                } else {
                    format!("version: not the one running now, ras {}", self.running)
                });
                let input = self.input.as_deref().unwrap_or_default();
                lines.push(match self.input_state {
                    Some(Input::Unchanged) => format!("input: unchanged, {input}"),
                    Some(Input::Changed) => format!("input: changed, {input}"),
                    Some(Input::Missing) | None => format!("input: not there, {input}"),
                });
                lines.push(if self.c_edited == Some(true) { "C: edited since it was written" } else { "C: as it was written" }.to_owned());
            }
        }
        lines.push(match &self.rebuild {
            None => "rebuilt: never".to_owned(),
            Some(rebuilt) => format!("rebuilt: by ras {} on {}, to {}", rebuilt.version, date(rebuilt.time), rebuilt.out),
        });
        lines
    }

    /// Why the folder is not current, when it is not.
    fn failure(&self, folder: &Path) -> Option<String> {
        let folder = folder.display();
        match (&self.decompile, self.input_state) {
            (None, _) => Some(format!("{folder} has no stamp")),
            (Some(made), _) if !self.same_version => Some(format!("{folder} was made by ras {}, not {}", made.version, self.running)),
            (Some(_), Some(Input::Changed)) => Some(format!("the input of {folder} changed")),
            (Some(_), Some(Input::Missing) | None) => Some(format!("the input of {folder} is not there")),
            (Some(_), Some(Input::Unchanged)) => None,
        }
    }
}

/// The report of `folder` for a `ras` of version `running`.
fn report(folder: &Path, original: Option<&Path>, running: &str) -> Result<Report> {
    if !folder.is_dir() {
        bail!("{} is not a folder", folder.display());
    }
    let stamp = read(folder)?.unwrap_or_default();
    let mut report = Report {
        running: running.to_owned(),
        same_version: false,
        input: None,
        input_state: None,
        c_edited: None,
        rebuild: stamp.rebuild,
        current: false,
        decompile: stamp.decompile,
    };
    if let Some(made) = &report.decompile {
        let input = original.map_or_else(|| PathBuf::from(&made.input), Path::to_path_buf);
        let state = if !input.exists() {
            Input::Missing
        } else if hash_input(&input, folder)? == made.input_sha256 {
            Input::Unchanged
        } else {
            Input::Changed
        };
        report.same_version = made.version == running;
        report.input = Some(absolute(&input));
        report.input_state = Some(state);
        report.c_edited = Some(hash_c(folder)? != made.c_sha256);
        report.current = report.same_version && state == Input::Unchanged;
    }
    Ok(report)
}

/// The stamp of a decompile of `input` into `out` by a `ras` of `version`.
fn decompile_of(input: &Path, out: &Path, version: &str) -> Result<Decompiled> {
    Ok(Decompiled {
        version: version.to_owned(),
        input: absolute(input),
        input_sha256: hash_input(input, out)?,
        time: now(),
        c_sha256: hash_c(out)?,
    })
}

/// The stamp of `folder`, if it has one.
fn read(folder: &Path) -> Result<Option<Stamp>> {
    let path = folder.join(NAME);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error).with_context(|| format!("cannot read {}", path.display())),
    };
    serde_json::from_str(&text).map(Some).with_context(|| format!("{} is not a stamp", path.display()))
}

fn write(folder: &Path, stamp: &Stamp) -> Result<()> {
    let path = folder.join(NAME);
    let mut text = serde_json::to_string_pretty(stamp)?;
    text.push('\n');
    std::fs::write(&path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// The path from the root, as the stamp writes it.
fn absolute(path: &Path) -> String {
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf()).display().to_string()
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_secs())
}

/// Seconds since the epoch as a date and a time of day, UTC.
fn date(time: u64) -> String {
    // The civil date of a day number, counted in eras of 400 years that begin on a 1 March.
    let (days, second) = (time / 86_400, time % 86_400);
    let shifted = days + 719_468;
    let (era, day_of_era) = (shifted / 146_097, shifted % 146_097);
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 { shifted_month + 3 } else { shifted_month - 9 };
    let year = era * 400 + year_of_era + u64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC", second / 3_600, second / 60 % 60, second % 60)
}

/// The hash of an input: a file's bytes, or every file of a directory. The folder of the C is
/// left out of a directory that holds it.
fn hash_input(path: &Path, c: &Path) -> Result<String> {
    if path.is_dir() {
        let skip = std::path::absolute(c).ok();
        return hash_files(files_under(path, skip.as_deref(), |_| true)?);
    }
    let mut hash = Sha256::new();
    hash.file(path)?;
    Ok(hash.finish())
}

/// The hash of the C under `folder`: its `.c` and `.h` files and each `functions.txt`.
fn hash_c(folder: &Path) -> Result<String> {
    let is_c = |path: &Path| {
        path.extension().is_some_and(|extension| extension == "c" || extension == "h")
            || path.file_name().is_some_and(|name| name == "functions.txt")
    };
    hash_files(files_under(folder, None, is_c)?)
}

/// The files under `root` that `keep` takes, each with its path from `root`; `skip` is a
/// directory not to enter.
fn files_under(root: &Path, skip: Option<&Path>, keep: impl Fn(&Path) -> bool) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir).with_context(|| format!("cannot read {}", dir.display()))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_dir() {
                if skip.is_none_or(|skip| std::path::absolute(&path).map_or(true, |path| path != skip)) {
                    pending.push(path);
                }
            } else if path.is_file() && keep(&path) {
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let parts: Vec<_> = relative.components().map(|part| part.as_os_str().to_string_lossy()).collect();
                files.push((parts.join("/"), path));
            }
        }
    }
    Ok(files)
}

/// One hash of the files, in the order of their relative paths whatever order they come in.
fn hash_files(mut files: Vec<(String, PathBuf)>) -> Result<String> {
    files.sort();
    let mut hash = Sha256::new();
    for (relative, path) in &files {
        let length = std::fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?.len();
        hash.update(relative.as_bytes());
        hash.update(&[0]);
        hash.update(&length.to_le_bytes());
        hash.file(path)?;
    }
    Ok(hash.finish())
}

/// SHA-256 fed a piece at a time, so a disc is hashed without being held in memory.
struct Sha256 {
    state: [u32; 8],
    /// The bytes of a block not yet full.
    block: [u8; 64],
    filled: usize,
    /// The bytes fed so far.
    length: u64,
}

impl Sha256 {
    fn new() -> Self {
        let state = [0x6a09_e667, 0xbb67_ae85, 0x3c6e_f372, 0xa54f_f53a, 0x510e_527f, 0x9b05_688c, 0x1f83_d9ab, 0x5be0_cd19];
        Self { state, block: [0; 64], filled: 0, length: 0 }
    }

    fn update(&mut self, mut bytes: &[u8]) {
        self.length += bytes.len() as u64;
        while !bytes.is_empty() {
            let take = bytes.len().min(64 - self.filled);
            self.block[self.filled..self.filled + take].copy_from_slice(&bytes[..take]);
            self.filled += take;
            bytes = &bytes[take..];
            if self.filled == 64 {
                let block = self.block;
                self.compress(&block);
                self.filled = 0;
            }
        }
    }

    /// Feeds the bytes of a file.
    fn file(&mut self, path: &Path) -> Result<()> {
        let mut file = std::fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
        let mut buffer = vec![0; 1 << 16];
        loop {
            let read = file.read(&mut buffer).with_context(|| format!("cannot read {}", path.display()))?;
            if read == 0 {
                return Ok(());
            }
            self.update(&buffer[..read]);
        }
    }

    /// The hash, in hexadecimal.
    fn finish(mut self) -> String {
        // The padding: a 1 bit, zeros to 56 mod 64, the bit length in 8 big-endian bytes.
        let bits = self.length * 8;
        self.update(&[0x80]);
        while self.filled != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut hex = String::with_capacity(64);
        for word in self.state {
            let _ = write!(hex, "{word:08x}");
        }
        hex
    }

    fn compress(&mut self, block: &[u8; 64]) {
        #[rustfmt::skip]
        const K: [u32; 64] = [
            0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4, 0xab1c_5ed5, 0xd807_aa98,
            0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe, 0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786,
            0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f, 0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8,
            0xbf59_7fc7, 0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc, 0x5338_0d13,
            0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b, 0xc24b_8b70, 0xc76c_51a3, 0xd192_e819,
            0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116, 0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a,
            0x5b9c_ca4f, 0x682e_6ff3, 0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
            0xc671_78f2,
        ];
        let mut schedule = [0u32; 64];
        for (slot, word) in schedule.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = schedule[i - 15].rotate_right(7) ^ schedule[i - 15].rotate_right(18) ^ (schedule[i - 15] >> 3);
            let s1 = schedule[i - 2].rotate_right(17) ^ schedule[i - 2].rotate_right(19) ^ (schedule[i - 2] >> 10);
            schedule[i] = schedule[i - 16].wrapping_add(s0).wrapping_add(schedule[i - 7]).wrapping_add(s1);
        }
        // The working variables a..h of the standard are `working[0..8]`: each round shifts them
        // down one and puts the two new values at the top and the middle.
        let mut working = self.state;
        for (constant, word) in K.iter().zip(schedule) {
            let (top, fifth) = (working[0], working[4]);
            let s1 = fifth.rotate_right(6) ^ fifth.rotate_right(11) ^ fifth.rotate_right(25);
            let choice = (fifth & working[5]) ^ (!fifth & working[6]);
            let t1 = working[7].wrapping_add(s1).wrapping_add(choice).wrapping_add(*constant).wrapping_add(word);
            let s0 = top.rotate_right(2) ^ top.rotate_right(13) ^ top.rotate_right(22);
            let majority = (top & working[1]) ^ (top & working[2]) ^ (working[1] & working[2]);
            working = [
                t1.wrapping_add(s0.wrapping_add(majority)),
                working[0],
                working[1],
                working[2],
                working[3].wrapping_add(t1),
                working[4],
                working[5],
                working[6],
            ];
        }
        for (sum, value) in self.state.iter_mut().zip(working) {
            *sum = sum.wrapping_add(value);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own under the temporary directory, removed when the test is over.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("ras-stamp-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// Writes a file under the folder, with the directories it needs.
        fn put(&self, relative: &str, text: &str) -> PathBuf {
            let path = self.0.join(relative);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, text).unwrap();
            path
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn sha256(bytes: &[u8]) -> String {
        let mut hash = Sha256::new();
        hash.update(bytes);
        hash.finish()
    }

    /// A folder of C made from an input file, stamped by version `1.0.5`.
    fn stamped(scratch: &Scratch) -> (PathBuf, PathBuf) {
        let input = scratch.put("input.bin", "the program");
        let out = scratch.0.join("c");
        scratch.put("c/program.c", "int main(void) { return 0; }\n");
        scratch.put("c/include/program.h", "int main(void);\n");
        scratch.put("c/functions.txt", "main\n");
        let stamp = Stamp { decompile: Some(decompile_of(&input, &out, "1.0.5").unwrap()), rebuild: None };
        write(&out, &stamp).unwrap();
        (input, out)
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(sha256(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(sha256(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(sha256(&[b'a'; 56]), "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a");
        // Fed in pieces that do not end on a block.
        let mut hash = Sha256::new();
        for piece in b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".chunks(7) {
            hash.update(piece);
        }
        assert_eq!(hash.finish(), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn a_date_is_of_the_calendar() {
        assert_eq!(date(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(date(951_782_400), "2000-02-29 00:00:00 UTC");
        assert_eq!(date(1_798_761_599), "2026-12-31 23:59:59 UTC");
    }

    #[test]
    fn the_hash_of_a_folder_does_not_depend_on_the_order_of_its_files() {
        let scratch = Scratch::new("order");
        let files = vec![
            ("b/two.c".to_owned(), scratch.put("b/two.c", "two")),
            ("a.c".to_owned(), scratch.put("a.c", "one")),
            ("c.h".to_owned(), scratch.put("c.h", "three")),
        ];
        let reversed: Vec<_> = files.iter().rev().cloned().collect();
        let hash = hash_files(files).unwrap();
        assert_eq!(hash, hash_files(reversed).unwrap());
        assert_eq!(hash, hash_c(&scratch.0).unwrap());
        assert_eq!(hash, hash_input(&scratch.0, Path::new("elsewhere")).unwrap());
        // Where a byte belongs is part of the hash: the same bytes split otherwise are other files.
        scratch.put("a.c", "onet");
        scratch.put("b/two.c", "wo");
        assert_ne!(hash, hash_c(&scratch.0).unwrap());
    }

    #[test]
    fn a_stamp_round_trips_and_a_rebuild_keeps_the_decompile() {
        let scratch = Scratch::new("round");
        let (input, out) = stamped(&scratch);
        let written = read(&out).unwrap().unwrap();
        let made = written.decompile.clone().unwrap();
        assert_eq!(made.version, "1.0.5");
        assert_eq!(made.input_sha256, sha256(b"the program"));
        assert!(Path::new(&made.input).is_absolute());
        rebuilt(&out, &input, &scratch.0.join("rebuilt.bin")).unwrap();
        let after = read(&out).unwrap().unwrap();
        assert_eq!(after.decompile, written.decompile);
        let rebuild = after.rebuild.unwrap();
        assert_eq!(rebuild.original_sha256, made.input_sha256);
        assert_eq!(rebuild.version, env!("RAS_VERSION"));
        // The stamp is not part of the C it stamps.
        assert_eq!(hash_c(&out).unwrap(), made.c_sha256);
    }

    #[test]
    fn status_tells_an_edited_file_and_a_changed_input() {
        let scratch = Scratch::new("status");
        let (input, out) = stamped(&scratch);
        let fresh = report(&out, None, "1.0.5").unwrap();
        assert!(fresh.current && fresh.same_version, "{:?}", fresh.lines());
        assert_eq!((fresh.input_state, fresh.c_edited), (Some(Input::Unchanged), Some(false)));
        assert_eq!(fresh.failure(&out), None);
        assert!(fresh.lines().contains(&"rebuilt: never".to_owned()), "{:?}", fresh.lines());

        // Edited C is said, and the folder is still current.
        scratch.put("c/include/program.h", "int main(void); /* mine */\n");
        let edited = report(&out, None, "1.0.5").unwrap();
        assert_eq!(edited.c_edited, Some(true));
        assert!(edited.current);
        assert!(edited.lines().contains(&"C: edited since it was written".to_owned()), "{:?}", edited.lines());

        // Another version running.
        let other = report(&out, None, "1.0.6").unwrap();
        assert!(!other.current && !other.same_version);
        assert!(other.failure(&out).unwrap().contains("1.0.6"));

        // The same bytes at another path are the same input.
        let copy = scratch.put("copy.bin", "the program");
        assert_eq!(report(&out, Some(&copy), "1.0.5").unwrap().input_state, Some(Input::Unchanged));

        std::fs::write(&input, "another program").unwrap();
        let changed = report(&out, None, "1.0.5").unwrap();
        assert_eq!(changed.input_state, Some(Input::Changed));
        assert!(!changed.current);
        assert!(changed.failure(&out).unwrap().contains("changed"));

        std::fs::remove_file(&input).unwrap();
        let gone = report(&out, None, "1.0.5").unwrap();
        assert_eq!(gone.input_state, Some(Input::Missing));
        assert!(gone.failure(&out).unwrap().contains("not there"));
    }

    #[test]
    fn a_directory_as_input_leaves_out_the_c_inside_it() {
        let scratch = Scratch::new("inside");
        scratch.put("modules/one.bin", "one");
        let (input, out) = (scratch.0.join("modules"), scratch.0.join("modules/c"));
        scratch.put("modules/c/one.c", "int one;\n");
        write(&out, &Stamp { decompile: Some(decompile_of(&input, &out, "1.0.5").unwrap()), rebuild: None }).unwrap();
        assert!(report(&out, None, "1.0.5").unwrap().current);
        scratch.put("modules/two.bin", "two");
        assert_eq!(report(&out, None, "1.0.5").unwrap().input_state, Some(Input::Changed));
    }

    #[test]
    fn a_folder_without_a_stamp_is_said_plainly() {
        let scratch = Scratch::new("none");
        scratch.put("program.c", "int main(void) { return 0; }\n");
        let bare = report(&scratch.0, None, "1.0.5").unwrap();
        assert!(!bare.current);
        assert_eq!(bare.lines()[0], "no stamp: an older build of ras made this folder");
        assert!(bare.failure(&scratch.0).unwrap().ends_with("has no stamp"));
        assert!(report(&scratch.0.join("absent"), None, "1.0.5").is_err());
    }
}
