//! The disc drive's controller as the I/O processor sees it: commands to the drive, which end with
//! an interrupt and whose sectors go out over a DMA channel, and commands to the controller beside
//! it, which keeps the clock and the console's settings, vouches for memory cards, and answers at
//! once.

use std::path::Path;

use crate::disc::{Cooked, Disc};
use crate::iso::Iso;

/// The drive's state: ready for a command, its controller started, the expansion's power on.
const READY: u8 = 0x4c;
const BUSY: u8 = 0x80;
const FAILED: u8 = 1;
/// The controller's answer has no more bytes.
const EMPTY: u8 = 0x40;
/// The drive's errors: a read that was broken off, a drive at work, a command for another kind of
/// disc, a disc that is not there, a command that asks for what there is not, and the disc's end.
mod error {
    pub(super) const BROKEN_OFF: u8 = 0x01;
    pub(super) const AT_WORK: u8 = 0x13;
    pub(super) const OTHER_DISC: u8 = 0x14;
    pub(super) const NO_DISC: u8 = 0x12;
    pub(super) const ASKED_WRONG: u8 = 0x22;
    pub(super) const PAST_THE_END: u8 = 0x32;
}
/// What the drive is doing, as its status register says it.
mod status {
    pub(super) const STOPPED: u8 = 0;
    pub(super) const READING: u8 = 0x06;
    pub(super) const PAUSED: u8 = 0x0a;
    pub(super) const SEEKING: u8 = 0x12;
}
/// The I/O processor's cycles in a second.
const SECOND: u32 = 36_864_000;
/// The cycles a command of the drive that moves nothing takes.
const COMMAND: u32 = 4_000;
/// A disc that starts to turn, the head going far and near, and half a turn of the disc.
const SPIN_UP: u32 = SECOND / 3;
const FAR: u32 = SECOND / 10;
const NEAR: u32 = SECOND / 33;
const HALF_TURN: u32 = SECOND / 200;
/// The controller's version, as a console sold in America has it.
const VERSION: [u8; 4] = [3, 6, 2, 0];
/// The settings the console keeps, and where the three sections a program opens start in them.
pub const SETTINGS: usize = 1024;
const SECTIONS: [usize; 3] = [0x270, 0x2b0, 0x200];
/// The block of the second section a console has once its owner went through the first questions,
/// in English: its last byte is the sum of the others.
const ANSWERED: [u8; 16] = [0x30, 0x21, 0x80, 0, 0, 0x70, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x41];
/// More sectors than any CD has.
const CD_SECTORS: u32 = 450_000;

/// The kinds of disc, as the drive's register says them.
mod kind {
    pub(super) const NONE: u8 = 0;
    pub(super) const FIRST_CD: u8 = 0x10;
    pub(super) const CD: u8 = 0x12;
    pub(super) const DVD: u8 = 0x14;
    pub(super) const VIDEO: u8 = 0xfe;
}

/// The disc in the tray.
struct Loaded {
    disc: Disc,
    kind: u8,
    /// The name of the program it boots, by which the disc's key goes.
    title: Option<String>,
}

/// A read that goes on: the next sector, how many are left, the bytes of one, and the cycles one
/// takes.
struct Reading {
    at: u32,
    left: u32,
    size: usize,
    each: u32,
}

pub struct Cdvd {
    drive: u8,
    parameters: Vec<u8>,
    left: u32,
    error: u8,
    failed: bool,
    interrupt: u8,
    status: u8,
    /// The sector the head is at.
    head: u32,
    loaded: Option<Loaded>,
    reading: Option<Reading>,
    /// A sector that was read and that no channel took yet.
    sector: Option<Vec<u8>>,
    /// The key the drive read from the disc, and how its sectors are to be scrambled with it.
    key: [u8; 16],
    scramble: u8,
    command: u8,
    asked: Vec<u8>,
    answer: std::collections::VecDeque<u8>,
    settings: Vec<u8>,
    /// The settings changed since they were last kept.
    pub changed: bool,
    block: usize,
    /// The sectors read since the start.
    pub sectors: u64,
    /// A command came while another was at work, which interrupts.
    refused: bool,
    /// The last commands with their parameters, and whether the drive was at work.
    last: std::collections::VecDeque<(u8, Vec<u8>, bool)>,
}

impl Default for Cdvd {
    fn default() -> Self {
        Self::new()
    }
}

impl Cdvd {
    pub fn new() -> Self {
        Self {
            drive: 0,
            parameters: Vec::new(),
            left: 0,
            error: 0,
            failed: false,
            interrupt: 0,
            status: status::STOPPED,
            head: 0,
            loaded: None,
            reading: None,
            sector: None,
            key: [0; 16],
            scramble: 0,
            command: 0,
            asked: Vec::new(),
            answer: std::collections::VecDeque::new(),
            settings: vec![0; SETTINGS],
            changed: false,
            refused: false,
            last: std::collections::VecDeque::new(),
            block: 0,
            sectors: 0,
        }
    }

    /// Puts the disc of the image at `path` into the tray.
    ///
    /// # Errors
    ///
    /// If the image cannot be opened.
    pub fn insert(&mut self, path: &Path) -> Result<(), String> {
        let mut disc = Disc::open(path)?;
        let boots = Iso::open(Cooked::new(Disc::open(path)?)).ok().and_then(|mut iso| iso.file("\\SYSTEM.CNF;1"));
        let boots = boots.map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
        let title = boots.as_deref().and_then(|text| boot_line(text, "BOOT2"));
        // A DVD's file system says so in the descriptors after the first.
        let dvd = disc.sectors() > CD_SECTORS || (17..32).any(|at| disc.data(at).is_some_and(|sector| &sector[1..6] == b"BEA01"));
        let kind = match (&title, dvd) {
            (Some(_), true) => kind::DVD,
            (Some(_), false) => kind::CD,
            (None, true) => kind::VIDEO,
            (None, false) => kind::FIRST_CD,
        };
        // A new console asks its owner's language before it looks at a disc.
        let block = &mut self.settings[SECTIONS[1] + 16..][..16];
        if block.iter().all(|byte| *byte == 0) {
            block.copy_from_slice(&ANSWERED);
        }
        self.loaded = Some(Loaded { disc, kind, title });
        self.status = status::PAUSED;
        Ok(())
    }

    /// The name of the program the disc in the tray boots.
    pub fn title(&self) -> Option<&str> {
        self.loaded.as_ref()?.title.as_deref()
    }

    pub fn settings(&self) -> &[u8] {
        &self.settings
    }

    /// Sets the console's settings to ones kept from another run.
    pub fn set_settings(&mut self, kept: &[u8]) {
        let kept = &kept[..kept.len().min(SETTINGS)];
        self.settings[..kept.len()].copy_from_slice(kept);
    }

    fn kind(&self) -> u8 {
        self.loaded.as_ref().map_or(kind::NONE, |loaded| loaded.kind)
    }

    fn is_dvd(&self) -> bool {
        matches!(self.kind(), kind::DVD | kind::VIDEO)
    }

    pub fn read(&mut self, register: u32) -> u8 {
        match register & 0xff {
            0x04 => self.drive,
            0x05 => {
                let failed = if self.failed { FAILED } else { 0 };
                if self.at_work() { READY & !0x40 | BUSY } else { READY | failed }
            }
            0x06 => std::mem::take(&mut self.error),
            0x08 => self.interrupt,
            0x0a | 0x0b => self.status,
            at @ 0x0c..=0x0e => crate::disc::address(self.head)[(at - 0x0c) as usize],
            0x0f => self.kind(),
            // The speed: a DVD's fastest, a CD's.
            0x13 if self.loaded.is_some() => {
                if self.is_dvd() {
                    0x12
                } else {
                    4
                }
            }
            0x16 => self.command,
            0x17 => {
                if self.answer.is_empty() {
                    EMPTY
                } else {
                    0
                }
            }
            0x18 => self.answer.pop_front().unwrap_or(0),
            at @ 0x20..=0x24 => self.key[(at - 0x20) as usize],
            at @ 0x28..=0x2c => self.key[(at - 0x23) as usize],
            at @ 0x30..=0x34 => self.key[(at - 0x26) as usize],
            0x38 => self.key[15],
            0x3a => self.scramble,
            // The tray closed, nothing turning, no disc.
            _ => 0,
        }
    }

    pub fn write(&mut self, register: u32, value: u8) {
        match register & 0xff {
            0x04 => {
                let parameters = std::mem::take(&mut self.parameters);
                self.start(value, &parameters);
            }
            0x05 => self.parameters.push(value),
            // Breaks off what the drive is doing.
            0x07 if self.at_work() => {
                self.reading = None;
                self.sector = None;
                self.fail(error::BROKEN_OFF);
            }
            0x08 => self.interrupt &= !value,
            0x16 => {
                self.command = value;
                let asked = std::mem::take(&mut self.asked);
                self.answer = self.control(value, &asked).into();
            }
            0x17 => self.asked.push(value),
            0x3a => self.scramble = value,
            _ => {}
        }
    }

    /// What the drive does and was last told, for a look at a boot that stopped.
    pub fn report(&self) -> String {
        let reading = self.reading.as_ref().map(|r| (r.at, r.left));
        format!(
            "drive {:#x} left {} reading {reading:?} waiting {:?} error {:#x} interrupt {} last {:x?}",
            self.drive,
            self.left,
            self.waiting(),
            self.error,
            self.interrupt,
            self.last
        )
    }

    fn at_work(&self) -> bool {
        self.left > 0 || self.reading.is_some()
    }

    fn fail(&mut self, error: u8) {
        self.error = error;
        self.failed = true;
        self.left = COMMAND;
    }

    /// A command of the drive.
    fn start(&mut self, command: u8, parameters: &[u8]) {
        self.last.push_back((command, parameters.to_vec(), self.at_work()));
        if self.last.len() > 16 {
            self.last.pop_front();
        }
        if self.at_work() {
            self.error = error::AT_WORK;
            self.failed = true;
            self.interrupt |= 1;
            self.refused = true;
            return;
        }
        self.drive = command;
        self.failed = false;
        self.left = COMMAND;
        let byte = |n: usize| parameters.get(n).copied().unwrap_or(0);
        let word = |n: usize| u32::from_le_bytes(std::array::from_fn(|at| byte(n + at)));
        if matches!(command, 2..=9 | 0x0c | 0x0e) && self.loaded.is_none() {
            self.fail(error::NO_DISC);
            return;
        }
        match command {
            // Standing by, and finding a place.
            2 | 5 => {
                let to = if command == 2 { 0 } else { word(0) };
                self.left = self.way(to);
                self.head = to;
                self.status = status::PAUSED;
            }
            1 | 3 => self.status = status::STOPPED,
            4 => self.status = status::PAUSED,
            6..=8 => {
                let of_a_dvd = command == 8;
                if of_a_dvd != self.is_dvd() && command != 6 {
                    self.fail(error::OTHER_DISC);
                    return;
                }
                let size = match (command, byte(10)) {
                    (6, 0) => 2048,
                    (6, 1) => 2328,
                    (6, 2) => 2340,
                    (7, 0) => 2352,
                    (7, 1) => 2368,
                    // A DVD's sector comes with its number before it and its checksum after.
                    (8, 0) => 2064,
                    _ => {
                        self.fail(error::ASKED_WRONG);
                        return;
                    }
                };
                let each = self.time(word(0), byte(9));
                self.left = self.way(word(0)) + each;
                self.status = status::SEEKING;
                self.reading = Some(Reading { at: word(0), left: word(4), size, each });
            }
            // The disc's table of contents, over the channel its sectors take.
            9 => self.sector = Some(self.contents()),
            0x0c => self.read_key(word(3)),
            _ => {}
        }
    }

    /// The cycles the head takes to the sector `to`.
    fn way(&self, to: u32) -> u32 {
        let (near, contiguous) = if self.is_dvd() { (14_764, 16) } else { (4_371, 8) };
        match self.head.abs_diff(to) {
            _ if self.status == status::STOPPED => SPIN_UP,
            0 => 0,
            by if by < contiguous => HALF_TURN,
            by if by < near => NEAR,
            _ => FAR,
        }
    }

    /// The cycles a sector takes at `at`, at the speed `asked`: the disc turns evenly, so that its
    /// edge, where a turn has more sectors, reads two and a half times as fast as its middle.
    fn time(&self, at: u32, asked: u8) -> u32 {
        let (single, fastest, sectors): (u32, u32, u32) = if self.is_dvd() { (676, 4, 2_298_496) } else { (75, 24, 360_000) };
        let speed = match asked & 0x3f {
            1 => 1,
            2 => 2,
            3 => 4,
            4 => 12,
            5 => 24,
            _ => fastest,
        };
        let turning = 400 + u64::from(at.min(sectors)) * 600 / u64::from(sectors);
        (u64::from(SECOND) * 1000 / (u64::from(single * speed.min(fastest)) * turning)) as u32
    }

    /// The bytes of the sector `at` as a read of `size` of them has it.
    fn sector(&mut self, at: u32, size: usize) -> Option<Vec<u8>> {
        let disc = &mut self.loaded.as_mut()?.disc;
        let mut out = match size {
            2048 => disc.data(at)?,
            2064 => {
                let data = disc.data(at)?;
                let [_, number @ ..] = (at + 0x3_0000).to_be_bytes();
                [&[0x20], &number[..], &[0; 8], &data, &[0; 4]].concat()
            }
            _ => {
                let raw = disc.raw(at)?;
                match size {
                    2328 => raw[24..].to_vec(),
                    2340 => raw[12..].to_vec(),
                    // The subchannel of the last kind is left empty.
                    _ => raw,
                }
            }
        };
        out.resize(size, 0);
        let (shift, scramble) = (u32::from(self.scramble >> 4 & 7), self.scramble);
        if scramble & 3 != 0 {
            for byte in &mut out {
                if scramble & 1 != 0 {
                    *byte ^= self.key[4];
                }
                if scramble & 2 != 0 {
                    *byte = byte.rotate_right(shift);
                }
            }
        }
        Some(out)
    }

    /// The table of contents: of a DVD what its lead-in says of its one layer, of a CD the tracks.
    fn contents(&mut self) -> Vec<u8> {
        let mut out = vec![0; 2048];
        let dvd = self.is_dvd();
        let Some(loaded) = &self.loaded else { return out };
        let sectors = loaded.disc.sectors();
        if dvd {
            out[..6].copy_from_slice(&[0x04, 0x02, 0xf2, 0x00, 0x86, 0x72]);
            out[12..20].copy_from_slice(&[1, 2, 1, 0, 0, 3, 0, 0]);
            out[20..24].copy_from_slice(&(sectors + 0x3_0000 - 1).to_be_bytes());
            return out;
        }
        let tracks = loaded.disc.tracks();
        let decimal = |n: u8| n / 10 << 4 | n % 10;
        let mut row = |n: usize, control: u8, point: u8, at: [u8; 3]| {
            let row = &mut out[n * 10..n * 10 + 10];
            (row[0], row[2]) = (control, point);
            row[7..].copy_from_slice(&at);
        };
        let control = |audio: bool| if audio { 0x01 } else { 0x41 };
        let (first, last) = (tracks.first().map_or(1, |t| t.number), tracks.last().map_or(1, |t| t.number));
        row(0, 0x41, 0xa0, [decimal(first), 0, 0]);
        row(1, 0x41, 0xa1, [decimal(last), 0, 0]);
        row(2, 0x41, 0xa2, crate::disc::address(sectors));
        for (n, track) in tracks.iter().enumerate() {
            row(3 + n, control(track.audio), decimal(track.number), crate::disc::address(track.start));
        }
        out
    }

    /// The key a disc is pressed with, which its program's name gives: four letters and five digits.
    fn read_key(&mut self, of: u32) {
        self.key = [0; 16];
        let title = self.title().unwrap_or_default();
        let digits = title.bytes().filter(u8::is_ascii_digit).take(5).fold(0u64, |all, digit| all * 10 + u64::from(digit - b'0'));
        let letters = title.bytes().take(4).fold(0u64, |all, letter| all << 7 | u64::from(letter & 0x7f));
        // The high seven bits of the number, the letters, and its low five bits, in a row.
        let row = digits >> 10 & 0x7f | letters << 7 | (digits & 0x1f) << 35;
        self.key[..5].copy_from_slice(&row.to_le_bytes()[..5]);
        self.key[15] = 1;
        if of == 75 {
            self.key[14] = (digits >> 5 & 0x1f) as u8 * 8 | 4;
            self.key[15] = 5;
        }
    }

    /// What the controller answers to `command`: a status byte, zero for done, and its data.
    fn control(&mut self, command: u8, asked: &[u8]) -> Vec<u8> {
        let at = |n: usize| usize::from(asked.get(n).copied().unwrap_or(0));
        let zeros = |n: usize| vec![0; n];
        match command {
            0x03 => match at(0) {
                0x00 => VERSION.to_vec(),
                0x30 => zeros(2),
                0xef => vec![0, 0x0f, 0x05],
                0xfd => vec![0, 0x04, 0x12, 0x10, 0x01, 0x30],
                _ => zeros(1),
            },
            // The clock, in decimal digits: the second, minute and hour, then the day, month and
            // year. A run is the same run every time, so it stands at the BIOS's own year.
            0x08 => vec![0, 0, 0, 0x12, 0, 0x01, 0x03, 0x08],
            0x0a => {
                let from = (at(0) << 8 | at(1)) * 2 % SETTINGS;
                vec![0, self.settings[from], self.settings[from + 1]]
            }
            0x0b => {
                let to = (at(0) << 8 | at(1)) * 2 % SETTINGS;
                self.settings[to] = at(2) as u8;
                self.settings[to + 1] = at(3) as u8;
                self.changed = true;
                zeros(1)
            }
            0x12 | 0x17 | 0x37 => zeros(9),
            // The two gates of a start: the DVD player's, and the ROM's own certificate.
            0x15 => vec![5],
            0x1a => vec![1],
            0x22 => zeros(10),
            0x32 => zeros(2),
            0x36 => [&[0], &VERSION[..], &[0; 10]].concat(),
            0x40 => {
                self.block = SECTIONS[at(1).min(2)];
                zeros(1)
            }
            0x41 => {
                let from = self.block;
                self.block += 16;
                (from..from + 16).map(|at| self.settings.get(at).copied().unwrap_or(0)).collect()
            }
            0x42 => {
                for (n, value) in asked.iter().take(16).enumerate() {
                    if let Some(kept) = self.settings.get_mut(self.block + n) {
                        *kept = *value;
                    }
                }
                self.changed = true;
                self.block += 16;
                zeros(1)
            }
            // A memory card's proof goes both ways through the controller, which here believes the
            // card: the two answers are any numbers, since the card here believes them too.
            0x84 | 0x85 => zeros(13),
            _ => zeros(1),
        }
    }

    /// Lets `cycles` pass; whether a command ended, which interrupts.
    pub fn tick(&mut self, cycles: u32) -> bool {
        let refused = std::mem::take(&mut self.refused);
        if self.left == 0 {
            return refused;
        }
        self.left = self.left.saturating_sub(cycles);
        if self.left > 0 {
            return refused;
        }
        let Some(&Reading { at, left, size, .. }) = self.reading.as_ref() else {
            self.interrupt |= 1;
            return true;
        };
        if left > 0 {
            self.status = status::READING;
            self.head = at;
            self.sector = self.sector(at, size);
            if self.sector.is_some() {
                self.sectors += 1;
                return refused;
            }
            self.error = error::PAST_THE_END;
            self.failed = true;
        }
        self.end_reading();
        true
    }

    fn end_reading(&mut self) {
        self.reading = None;
        self.status = status::PAUSED;
        self.interrupt |= 1;
    }

    /// The bytes that wait for the channel.
    pub fn waiting(&self) -> Option<usize> {
        self.sector.as_ref().map(Vec::len)
    }

    /// The channel takes what waits for it; whether that was the last of its command.
    pub fn take(&mut self) -> (Vec<u8>, bool) {
        let taken = self.sector.take().unwrap_or_default();
        let Some(reading) = &mut self.reading else { return (taken, false) };
        reading.at += 1;
        reading.left -= 1;
        self.head = reading.at;
        self.left = reading.each;
        let last = reading.left == 0;
        if last {
            self.left = 0;
            self.end_reading();
        }
        (taken, last)
    }
}

/// The name the line `key` of a `SYSTEM.CNF` boots: `cdrom0:\NAME;1` is `NAME`.
pub fn boot_line(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let (name, value) = line.split_once('=')?;
        if !name.trim().eq_ignore_ascii_case(key) {
            return None;
        }
        let value = value.trim();
        let value = value.split_once(':').map_or(value, |(_, rest)| rest);
        let name = value.trim_start_matches(['\\', '/']).split(';').next()?.trim();
        (!name.is_empty()).then(|| name.to_ascii_uppercase())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drive with a bare image of `sectors` in it, each filled with its own number.
    fn with_disc(name: &str, sectors: u8) -> Cdvd {
        let path = std::env::temp_dir().join(format!("ra-cdvd-{name}-{}.iso", std::process::id()));
        let image: Vec<u8> = (0..sectors).flat_map(|n| [n; 2048]).collect();
        std::fs::write(&path, image).unwrap();
        let mut drive = Cdvd::new();
        drive.insert(&path).unwrap();
        std::fs::remove_file(&path).ok();
        drive
    }

    fn ask(drive: &mut Cdvd, command: u8, parameters: &[u8]) {
        parameters.iter().for_each(|byte| drive.write(0x05, *byte));
        drive.write(0x04, command);
    }

    #[test]
    fn an_empty_tray_fails_a_read() {
        let mut drive = Cdvd::new();
        ask(&mut drive, 6, &[0; 11]);
        assert!(drive.tick(COMMAND));
        assert_eq!(drive.read(0x06), error::NO_DISC);
        assert_eq!(drive.read(0x0f), kind::NONE);
    }

    #[test]
    fn a_read_hands_over_each_sector_and_then_interrupts() {
        let mut drive = with_disc("read", 20);
        ask(&mut drive, 6, &[3, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0]);
        assert_eq!(drive.read(0x05) & BUSY, BUSY);
        for n in 3..5 {
            while drive.waiting().is_none() {
                assert!(!drive.tick(1_000));
            }
            let (bytes, last) = drive.take();
            assert_eq!((bytes.as_slice(), last), (&[n; 2048][..], n == 4));
        }
        assert_eq!((drive.read(0x05), drive.read(0x08)), (READY, 1));
    }

    #[test]
    fn a_command_to_a_drive_at_work_interrupts_and_leaves_its_read() {
        let mut drive = with_disc("busy", 20);
        ask(&mut drive, 6, &[3, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        ask(&mut drive, 0, &[]);
        assert!(drive.tick(1) && drive.read(0x08) == 1 && drive.at_work());
        while drive.waiting().is_none() {
            drive.tick(100_000);
        }
        assert!(drive.take().1);
    }

    #[test]
    fn a_read_past_the_end_fails() {
        let mut drive = with_disc("end", 20);
        ask(&mut drive, 6, &[20, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
        while !drive.tick(100_000) {}
        assert_eq!(drive.read(0x06), error::PAST_THE_END);
    }

    #[test]
    fn the_boot_line_names_the_program() {
        assert_eq!(boot_line("BOOT2 = cdrom0:\\ABCD_123.45;1\r\nVER = 1.00", "BOOT2").as_deref(), Some("ABCD_123.45"));
        assert_eq!(boot_line("BOOT = cdrom:\\ABCD_123.45;1", "BOOT2"), None);
    }
}
