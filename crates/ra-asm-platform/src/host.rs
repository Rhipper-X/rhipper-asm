//! What a platform runtime asks of this machine: a picture, sound, the controllers, files and a
//! console. Each is a trait a window, an audio device or a directory implements, and each has a
//! headless form that keeps what it was given, which is what a test and the oracle run against.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use crate::pad;

/// A frame of the console's picture: `width * height` pixels, a row after a row, each `0x00RRGGBB`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u32>,
}

impl Frame {
    pub fn new(width: u32, height: u32) -> Self {
        Self { width, height, pixels: vec![0; width as usize * height as usize] }
    }

    /// A checksum of the picture and its size (FNV-1a over the pixels), which names a frame in a
    /// test's expectation.
    pub fn checksum(&self) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        let words = [self.width, self.height].into_iter().chain(self.pixels.iter().copied());
        for byte in words.flat_map(u32::to_le_bytes) {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        hash
    }

    /// The pixels that differ from `other`'s by more than `tolerance` in a channel; every pixel
    /// when the sizes differ.
    pub fn differing(&self, other: &Self, tolerance: u8) -> usize {
        if (self.width, self.height) != (other.width, other.height) {
            return self.pixels.len().max(other.pixels.len());
        }
        let far = |a: u32, b: u32| (0..3).any(|c| ((a >> (8 * c)) as u8).abs_diff((b >> (8 * c)) as u8) > tolerance);
        self.pixels.iter().zip(&other.pixels).filter(|(a, b)| far(**a, **b)).count()
    }
}

/// Where the console's picture goes at each vertical blank.
pub trait Video {
    /// Shows `frame`; `false` once the person closed the picture, which ends the run.
    fn present(&mut self, frame: &Frame) -> bool;

    /// The console's whole video memory as its graphics processor holds it (the PlayStation's
    /// 1024 by 512 words), given just before each `present`, for a host that compares it with a
    /// reference; a picture to show takes none.
    fn video_memory(&mut self, _words: &[u16]) {}

    /// Whether [`Video::video_memory`] is of any use to the host.
    fn takes_video_memory(&self) -> bool {
        false
    }

    /// Called often between two frames, for a picture that has to answer the system meanwhile (a
    /// window's messages); `false` once the person closed it.
    fn idle(&mut self) -> bool {
        true
    }
}

/// Where the console's sound goes: stereo samples at `rate`, as the sound processor mixes them.
pub trait Audio {
    fn play(&mut self, samples: &[[i16; 2]], rate: u32);
}

/// The controllers, read when the console polls them.
pub trait Input {
    /// The controller in `port`, counted from zero; `None` for an empty port.
    fn pad(&mut self, port: usize) -> Option<pad::State>;

    /// The levels the program set the two motors of the pad in `port` to, the large one's then
    /// the small one's, from 0 (still) to `ff`: each time they change. A host without them
    /// ignores it.
    fn rumble(&mut self, port: usize, motors: [u8; 2]) {
        let _ = (port, motors);
    }
}

/// The program's console: the BIOS's TTY, the kernel's serial port.
pub trait Console {
    fn write(&mut self, bytes: &[u8]);
}

/// An open file of the [`Storage`].
pub trait File {
    fn read(&mut self, buf: &mut [u8]) -> usize;
    fn write(&mut self, bytes: &[u8]) -> usize;
    /// Moves to `offset` from the start and gives the position; `None` past what the file takes.
    fn seek(&mut self, offset: u64) -> Option<u64>;
    fn len(&mut self) -> u64;
}

/// The console's files, by the names the program opens them under (`cdrom:\\FILE.DAT;1`,
/// `host:file`, `mc0:save`): the device before the colon picks the place.
pub trait Storage {
    fn open(&mut self, name: &str, write: bool) -> Option<Box<dyn File>>;
    /// The sector `lba` of the disc, 2048 bytes of user data; `None` without a disc or past its end.
    fn sector(&mut self, lba: u32) -> Option<Vec<u8>>;
    /// The sector `lba` as the drive reads it, 2352 bytes: a data sector with its sync, address
    /// and subheader, or a sound sector's samples. `None` without a disc image or past its end.
    fn raw_sector(&mut self, _lba: u32) -> Option<Vec<u8>> {
        None
    }
    /// The disc's tracks and the sectors of its program area; no track without a disc image.
    fn tracks(&mut self) -> (Vec<crate::disc::Track>, u32) {
        (Vec::new(), 0)
    }
    /// What the disc image's subchannel file says of the sectors' Q; nothing without one.
    fn subchannel(&mut self) -> crate::disc::Subchannel {
        crate::disc::Subchannel::default()
    }
    /// Whether the drive's lid is open now.
    fn shell_open(&mut self) -> bool {
        false
    }
}

/// The host's side of a runtime.
pub struct Host {
    pub video: Box<dyn Video>,
    pub audio: Box<dyn Audio>,
    pub input: Box<dyn Input>,
    pub storage: Box<dyn Storage>,
    pub console: Box<dyn Console>,
}

impl Host {
    /// The headless host over `capture`: nothing is shown or played, everything is kept.
    pub fn headless(capture: &Capture) -> Self {
        Self {
            video: Box::new(capture.clone()),
            audio: Box::new(capture.clone()),
            input: Box::new(capture.clone()),
            storage: Box::new(Directory::default()),
            console: Box::new(capture.clone()),
        }
    }
}

/// What a headless run kept, and the input it plays: shared, since the run that fills it and the
/// test that reads it are on two threads.
#[derive(Clone, Default)]
pub struct Capture(Arc<Mutex<Captured>>);

#[derive(Default)]
pub struct Captured {
    /// The frames presented so far.
    pub frames: u64,
    /// The last frame presented.
    pub last: Frame,
    /// The frames kept by their number, counted from one: those [`Capture::keep`] named.
    pub kept: BTreeMap<u64, Frame>,
    keep: Vec<u64>,
    /// The run ends when this many frames were presented; zero for no end.
    pub limit: u64,
    /// The directory each presented frame is written to as `frame-<n>.png`, when set.
    pub dump: Option<PathBuf>,
    /// Every sample played, and the rate of the last ones.
    pub samples: Vec<[i16; 2]>,
    pub rate: u32,
    /// What the program wrote on its console.
    pub console: Vec<u8>,
    /// Write the console through to stdout as it comes.
    pub live: bool,
    /// The input script: from the frame of each entry on, the pad of its port holds its state.
    pub script: Vec<(u64, usize, pad::State)>,
    /// Each port's motors as the program last set them, the large one's level then the small one's.
    pub motors: [[u8; 2]; 2],
    /// The video memory at the last frame, once [`Capture::keep_video_memory`] asked for it.
    pub video_memory: Option<Vec<u16>>,
    /// Ends the run at the frame it first says so, asked after each frame with what was kept: a
    /// test's end, which knows what it waits for.
    #[allow(clippy::type_complexity)]
    pub until: Option<Box<dyn FnMut(&Captured) -> bool + Send>>,
    /// The sectors of the program area of a disc made for the run ([`crate::disc::made`]), when
    /// [`Capture::disc`] put one in the drive: the run's storage is then this capture.
    pub disc: Option<u32>,
    /// Whether the drive's lid is open, as the lid script left it.
    pub shell_open: bool,
    /// The lid script, in order: when the program prints the text, the lid opens or closes the
    /// frames after; how far the text was searched, and the frame the next turn is due.
    lid: Vec<(String, u64, bool)>,
    lid_searched: usize,
    lid_due: Option<u64>,
}

impl Captured {
    /// Turns the lid when the next step of its script is due.
    fn turn_lid(&mut self) {
        let Some((prompt, after, open)) = self.lid.first() else { return };
        if self.lid_due.is_none() {
            let text = &self.console[self.lid_searched.min(self.console.len())..];
            if let Some(at) = text.windows(prompt.len()).position(|w| w == prompt.as_bytes()) {
                self.lid_searched += at + prompt.len();
                self.lid_due = Some(self.frames + after);
            }
        }
        if self.lid_due.is_some_and(|due| self.frames >= due) {
            self.shell_open = *open;
            self.lid.remove(0);
            self.lid_due = None;
        }
    }
}

impl Capture {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lock(&self) -> std::sync::MutexGuard<'_, Captured> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Ends the run after `frames` frames.
    #[must_use]
    pub fn limit(self, frames: u64) -> Self {
        self.lock().limit = frames;
        self
    }

    /// Keeps the frames of these numbers, counted from one.
    #[must_use]
    pub fn keep(self, frames: &[u64]) -> Self {
        self.lock().keep.extend_from_slice(frames);
        self
    }

    /// From `frame` on, the pad of `port` holds `state`.
    #[must_use]
    pub fn press(self, frame: u64, port: usize, state: pad::State) -> Self {
        self.lock().script.push((frame, port, state));
        self
    }

    /// Keeps the video memory of each frame, the last one's in `video_memory`.
    #[must_use]
    pub fn keep_video_memory(self) -> Self {
        self.lock().video_memory = Some(Vec::new());
        self
    }

    /// Ends the run at the first frame `until` says so of.
    #[must_use]
    pub fn until(self, until: impl FnMut(&Captured) -> bool + Send + 'static) -> Self {
        self.lock().until = Some(Box::new(until));
        self
    }

    /// Puts a disc made for the run in the drive, of `sectors` in its program area: one data
    /// track, each sector with its address ([`crate::disc::made`]).
    #[must_use]
    pub fn disc(self, sectors: u32) -> Self {
        self.lock().disc = Some(sectors);
        self
    }

    /// When the program prints `prompt`, as it asks a person to turn the lid, the lid opens (or
    /// closes) `after` frames later, a person's time; each step once, in the order given.
    #[must_use]
    pub fn lid(self, prompt: &str, after: u64, open: bool) -> Self {
        self.lock().lid.push((prompt.to_owned(), after, open));
        self
    }
}

/// The made disc of [`Capture::disc`]; nothing else of the console's files opens.
impl Storage for Capture {
    fn open(&mut self, _name: &str, _write: bool) -> Option<Box<dyn File>> {
        None
    }

    fn sector(&mut self, lba: u32) -> Option<Vec<u8>> {
        self.raw_sector(lba).map(|raw| raw[24..24 + crate::disc::DATA].to_vec())
    }

    fn raw_sector(&mut self, lba: u32) -> Option<Vec<u8>> {
        let sectors = self.lock().disc?;
        (lba < sectors).then(|| crate::disc::made(lba))
    }

    fn tracks(&mut self) -> (Vec<crate::disc::Track>, u32) {
        self.lock().disc.map_or((Vec::new(), 0), |sectors| (vec![crate::disc::Track { number: 1, audio: false, start: 0 }], sectors))
    }

    fn shell_open(&mut self) -> bool {
        self.lock().shell_open
    }
}

impl Video for Capture {
    fn present(&mut self, frame: &Frame) -> bool {
        let mut kept = self.lock();
        kept.frames += 1;
        kept.turn_lid();
        let number = kept.frames;
        if kept.keep.contains(&number) {
            kept.kept.insert(number, frame.clone());
        }
        if let Some(dir) = &kept.dump {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(dir.join(format!("frame-{number:05}.png")), crate::png::encode(frame));
        }
        kept.last.clone_from(frame);
        let mut until = kept.until.take();
        let done = until.as_mut().is_some_and(|until| until(&kept));
        kept.until = until;
        (kept.limit == 0 || number < kept.limit) && !done
    }

    fn takes_video_memory(&self) -> bool {
        self.lock().video_memory.is_some()
    }

    fn video_memory(&mut self, words: &[u16]) {
        if let Some(kept) = &mut self.lock().video_memory {
            kept.clear();
            kept.extend_from_slice(words);
        }
    }
}

impl Audio for Capture {
    fn play(&mut self, samples: &[[i16; 2]], rate: u32) {
        let mut kept = self.lock();
        kept.samples.extend_from_slice(samples);
        kept.rate = rate;
    }
}

/// The round a program's main loop is in, where a run counts them: an input script goes by these
/// then, and by the frames otherwise.
pub static ROUND: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(u64::MAX);

impl Input for Capture {
    fn pad(&mut self, port: usize) -> Option<pad::State> {
        let kept = self.lock();
        let round = ROUND.load(std::sync::atomic::Ordering::Relaxed);
        let now = if round == u64::MAX { kept.frames } else { round };
        // The first port holds a pad from the start; the second, once the script names it.
        let scripted = kept.script.iter().filter(|(from, p, _)| *p == port && *from <= now).max_by_key(|(from, ..)| *from);
        match scripted {
            Some((.., state)) => Some(*state),
            None => (port == 0).then(pad::State::default),
        }
    }

    fn rumble(&mut self, port: usize, motors: [u8; 2]) {
        if let Some(kept) = self.lock().motors.get_mut(port) {
            *kept = motors;
        }
    }
}

impl Console for Capture {
    fn write(&mut self, bytes: &[u8]) {
        use std::io::Write;
        let mut kept = self.lock();
        kept.console.extend_from_slice(bytes);
        if kept.live {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(bytes);
            let _ = out.flush();
        }
    }
}

/// The console on this process's standard output.
pub struct Stdout;

impl Console for Stdout {
    fn write(&mut self, bytes: &[u8]) {
        use std::io::Write;
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(bytes);
        let _ = out.flush();
    }
}

/// Sound nobody hears.
pub struct Silence;

impl Audio for Silence {
    fn play(&mut self, _samples: &[[i16; 2]], _rate: u32) {}
}

/// The console's files as files of this machine: a disc image or the directory of its files for
/// the disc's names (`cdrom:`, `cdrom0:`), and a directory for the others (`host:`, `mc0:`),
/// each device a folder of its name. Without either, nothing opens.
#[derive(Default)]
pub struct Directory {
    /// The disc: an image of one ([`crate::disc::Disc`]: a cue sheet, a bare image), or the
    /// directory its files were copied to.
    pub disc: Option<PathBuf>,
    /// Where the files of the other devices are.
    pub root: Option<PathBuf>,
    /// Where the memory cards are when no `root` says: a folder a title, by its ID
    /// ([`Directory::title`]). Without either no card is in a slot.
    pub saves: Option<PathBuf>,
    /// The image and its file system, once asked for; a disc with no file system (a sound
    /// disc) has the image alone.
    image: Option<Image>,
}

enum Image {
    Files(crate::iso::Iso<crate::disc::Cooked>),
    Sectors(crate::disc::Disc),
}

impl Image {
    fn disc(&mut self) -> &mut crate::disc::Disc {
        match self {
            Self::Files(iso) => &mut iso.source_mut().disc,
            Self::Sectors(disc) => disc,
        }
    }
}

impl Directory {
    pub fn new(disc: Option<PathBuf>, root: Option<PathBuf>) -> Self {
        Self { disc, root, saves: None, image: None }
    }

    /// The folder of this user's saves, a folder a title in it: `.rhipper/saves` in the home.
    pub fn user_saves() -> Option<PathBuf> {
        std::env::home_dir().map(|home| home.join(".rhipper").join("saves"))
    }

    /// The ID of the title on the disc: the name of the program its `SYSTEM.CNF` boots, as
    /// the disc has it (`SLUS_123.45`). `bios` with no disc in the drive, and `disc` for one
    /// that names no program.
    pub fn title(&mut self) -> String {
        if self.disc.is_none() {
            return "bios".to_owned();
        }
        let mut text = String::new();
        if let Some(mut file) = self.open("cdrom:\\SYSTEM.CNF;1", false) {
            let mut bytes = vec![0u8; file.len().min(0x1000) as usize];
            let read = file.read(&mut bytes);
            text = String::from_utf8_lossy(&bytes[..read]).into_owned();
        }
        title_of(&text).unwrap_or_else(|| "disc".to_owned())
    }

    /// The device and the path of a console file name: `cdrom:\\DIR\\FILE.DAT;1` gives `cdrom`
    /// and `DIR/FILE.DAT`, its version and its leading separators dropped.
    pub fn split(name: &str) -> (&str, String) {
        let (device, path) = name.split_once(':').unwrap_or(("", name));
        let path = path.split(';').next().unwrap_or(path).replace('\\', "/");
        (device, path.trim_start_matches('/').to_owned())
    }

    fn image(&mut self) -> Option<&mut Image> {
        if self.image.is_none() {
            let path = self.disc.as_ref().filter(|p| p.is_file())?;
            let disc = match crate::disc::Disc::open(path) {
                Ok(disc) => disc,
                Err(why) => {
                    eprintln!("ra: no disc: {why}");
                    // Asked once: the drive is empty from here on.
                    self.disc = None;
                    return None;
                }
            };
            self.image = Some(match crate::iso::Iso::open(crate::disc::Cooked::new(disc)) {
                Ok(iso) => Image::Files(iso),
                Err(cooked) => Image::Sectors(cooked.disc),
            });
        }
        self.image.as_mut()
    }
}

/// The name of the program the `BOOT` line of a `SYSTEM.CNF` names, in capitals and without its
/// directories and its version, when it is one a folder can have.
fn title_of(cnf: &str) -> Option<String> {
    let (_, value) = cnf.lines().filter_map(|l| l.split_once('=')).find(|(key, _)| key.trim().eq_ignore_ascii_case("BOOT"))?;
    let name = value.split_whitespace().next()?.rsplit(['\\', '/', ':']).next()?.split(';').next()?;
    let plain = name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    (plain && name.chars().any(|c| c.is_ascii_alphanumeric())).then(|| name.to_ascii_uppercase())
}

/// A file of this machine as a console's file.
struct HostFile(std::fs::File);

impl File for HostFile {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        use std::io::Read;
        let mut done = 0;
        while done < buf.len() {
            match self.0.read(&mut buf[done..]) {
                Ok(0) | Err(_) => break,
                Ok(n) => done += n,
            }
        }
        done
    }

    fn write(&mut self, bytes: &[u8]) -> usize {
        use std::io::Write;
        if self.0.write_all(bytes).is_ok() { bytes.len() } else { 0 }
    }

    fn seek(&mut self, offset: u64) -> Option<u64> {
        use std::io::Seek;
        self.0.seek(std::io::SeekFrom::Start(offset)).ok()
    }

    fn len(&mut self) -> u64 {
        self.0.metadata().map_or(0, |m| m.len())
    }
}

/// A file's bytes in memory: one read off a disc image.
pub struct Bytes {
    pub bytes: Vec<u8>,
    pub at: usize,
}

impl File for Bytes {
    fn read(&mut self, buf: &mut [u8]) -> usize {
        let n = buf.len().min(self.bytes.len().saturating_sub(self.at));
        buf[..n].copy_from_slice(&self.bytes[self.at..self.at + n]);
        self.at += n;
        n
    }

    fn write(&mut self, _bytes: &[u8]) -> usize {
        0
    }

    fn seek(&mut self, offset: u64) -> Option<u64> {
        self.at = usize::try_from(offset).ok().filter(|at| *at <= self.bytes.len())?;
        Some(offset)
    }

    fn len(&mut self) -> u64 {
        self.bytes.len() as u64
    }
}

/// The file `path` under `root`, its name matched without regard to case, as a disc's are.
fn find(root: &Path, path: &str) -> Option<PathBuf> {
    let mut at = root.to_path_buf();
    for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
        if part == ".." {
            return None;
        }
        let exact = at.join(part);
        at = if exact.exists() {
            exact
        } else {
            std::fs::read_dir(&at).ok()?.filter_map(Result::ok).find(|e| e.file_name().to_string_lossy().eq_ignore_ascii_case(part))?.path()
        };
    }
    Some(at)
}

impl Storage for Directory {
    fn open(&mut self, name: &str, write: bool) -> Option<Box<dyn File>> {
        let (device, path) = Self::split(name);
        if device.starts_with("cdrom") || device.starts_with("cdfs") {
            if write {
                return None;
            }
            match self.image() {
                Some(Image::Files(iso)) => return iso.file(&path).map(|bytes| Box::new(Bytes { bytes, at: 0 }) as Box<dyn File>),
                Some(Image::Sectors(_)) => return None,
                None => {}
            }
            let found = find(self.disc.as_ref().filter(|p| p.is_dir())?, &path)?;
            return std::fs::File::open(found).ok().map(|f| Box::new(HostFile(f)) as Box<dyn File>);
        }
        let kind = device.trim_end_matches(char::is_numeric);
        let folder = match (&self.root, &self.saves) {
            (Some(root), _) => root.join(kind),
            (None, Some(saves)) if kind == "mc" => {
                let saves = saves.clone();
                saves.join(self.title())
            }
            _ => return None,
        };
        if write {
            let _ = std::fs::create_dir_all(&folder);
            let target = folder.join(path.replace("..", "_"));
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(target).ok()?;
            return Some(Box::new(HostFile(file)));
        }
        std::fs::File::open(find(&folder, &path)?).ok().map(|f| Box::new(HostFile(f)) as Box<dyn File>)
    }

    fn sector(&mut self, lba: u32) -> Option<Vec<u8>> {
        self.image()?.disc().data(lba)
    }

    fn raw_sector(&mut self, lba: u32) -> Option<Vec<u8>> {
        self.image()?.disc().raw(lba)
    }

    fn tracks(&mut self) -> (Vec<crate::disc::Track>, u32) {
        self.image().map_or((Vec::new(), 0), |image| {
            let disc = image.disc();
            (disc.tracks().to_vec(), disc.sectors())
        })
    }

    fn subchannel(&mut self) -> crate::disc::Subchannel {
        self.image().map(|image| image.disc().subchannel().clone()).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_console_file_name_splits_into_its_device_and_its_path() {
        assert_eq!(Directory::split("cdrom:\\DATA\\FILE.DAT;1"), ("cdrom", "DATA/FILE.DAT".to_owned()));
        assert_eq!(Directory::split("host:file.txt"), ("host", "file.txt".to_owned()));
        assert_eq!(Directory::split("plain"), ("", "plain".to_owned()));
    }

    /// Two titles' cards are two files, each in the folder of the program its disc boots; without
    /// a place for saves no card opens, and a place for all the files goes before the saves.
    #[test]
    fn a_title_keeps_its_memory_cards_in_a_folder_of_its_id() {
        let at = std::env::temp_dir().join(format!("ra-saves-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&at);
        let saves = at.join("saves");
        for (disc, boot) in [("one", "BOOT = cdrom:\\SLUS_123.45;1\r\nTCB = 4\r\n"), ("two", "BOOT=cdrom:\\EXE\\slus_543.21;1 x\n")] {
            std::fs::create_dir_all(at.join(disc)).unwrap();
            std::fs::write(at.join(disc).join("SYSTEM.CNF"), boot).unwrap();
            let mut directory = Directory::new(Some(at.join(disc)), None);
            assert!(directory.open("mc0:card0.mcd", true).is_none(), "no place for saves");
            directory.saves = Some(saves.clone());
            assert_eq!(directory.open("mc0:card0.mcd", true).expect("the card").write(disc.as_bytes()), 3);
        }
        assert_eq!(std::fs::read(saves.join("SLUS_123.45/card0.mcd")).unwrap(), b"one");
        assert_eq!(std::fs::read(saves.join("SLUS_543.21/card0.mcd")).unwrap(), b"two");
        assert_eq!(Directory::new(None, None).title(), "bios");
        assert_eq!(title_of("BOOT = cdrom:\\..;1"), None, "no name a folder can have");
        let mut placed = Directory::new(Some(at.join("one")), Some(at.join("files")));
        placed.saves = Some(saves);
        placed.open("mc0:card0.mcd", true).expect("the card");
        assert!(at.join("files/mc/card0.mcd").is_file());
        std::fs::remove_dir_all(&at).unwrap();
    }

    #[test]
    fn the_headless_host_keeps_the_frames_named_and_ends_at_its_limit() {
        let capture = Capture::new().limit(3).keep(&[2]);
        let mut video: Box<dyn Video> = Box::new(capture.clone());
        let mut frame = Frame::new(2, 1);
        assert!(video.present(&frame));
        frame.pixels[0] = 0x00ff_0000;
        assert!(video.present(&frame));
        frame.pixels[0] = 0;
        assert!(!video.present(&frame), "the third frame is the last");
        let kept = capture.lock();
        assert_eq!(kept.frames, 3);
        assert_eq!(kept.kept[&2].pixels, [0x00ff_0000, 0]);
    }

    #[test]
    fn the_script_holds_a_pad_from_its_frame_on() {
        let pressed = pad::State { buttons: pad::CROSS, ..pad::State::default() };
        let capture = Capture::new().press(2, 0, pressed);
        let mut input: Box<dyn Input> = Box::new(capture.clone());
        assert_eq!(input.pad(0), Some(pad::State::default()));
        assert_eq!(input.pad(1), None, "the second port is empty");
        capture.lock().frames = 2;
        assert_eq!(input.pad(0), Some(pressed));
    }

    #[test]
    fn frames_compare_within_a_tolerance() {
        let a = Frame { width: 2, height: 1, pixels: vec![0x0010_2030, 0] };
        let b = Frame { width: 2, height: 1, pixels: vec![0x0012_2030, 0x0000_0009] };
        assert_eq!(a.differing(&b, 1), 2);
        assert_eq!(a.differing(&b, 8), 1);
        assert_eq!(a.differing(&b, 9), 0);
        assert_ne!(a.checksum(), b.checksum());
    }
}
