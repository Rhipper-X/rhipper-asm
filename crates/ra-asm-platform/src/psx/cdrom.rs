//! The PlayStation's CD-ROM controller: four registers behind an index, a command with its
//! parameters in, and the answers out as numbered interrupts, each with its bytes, one at a time
//! as the program acknowledges them. A read delivers a sector per interrupt, which the program
//! takes from the data port or by DMA: its user data, or the whole sector past its sync when the
//! mode asks. The disc is its sectors as the drive reads them and its tracks; the drive's timing
//! is a fixed delay per answer and the sector rate of its speed.

use std::collections::VecDeque;

use crate::disc::{LEAD_OUT, PREGAP, RAW, Subchannel, Track, address, blank, msf};

/// The cycles from a command to its first answer, from that to its second, and from one sector of
/// a read to the next at single speed.
const FIRST: u64 = 20_000;
const SECOND: u64 = 200_000;
const SECTOR: u64 = 33_868_800 / 75;
/// The first answer with a disc in the drive. The console's comes some 24000 to 180000 cycles
/// after the command, by what the controller is busy with (`cdrom/timing`, psx-spx: 0xc4e1 on
/// average for Getstat): one time that lies inside every command's range there. Init's first
/// sets the drive up (psx-spx: 0x13cce on average; `cdrom/timing`: 69456 to 93696).
const ACKNOWLEDGE_DISC: u64 = 42_000;
const ACKNOWLEDGE_INIT: u64 = 80_000;
/// A Pause's second answer while a read goes: some 1.01 million cycles at single speed and 1.04
/// at double (`cdrom/timing`).
const PAUSE_READING: u64 = 1_030_000;
/// A seek: the time the head settles in, then the distance, a whole disc of 72 minutes in a
/// second. psx-spx has no seek time; the settling is what `cdrom/timing`'s first sectors leave
/// after a short seek (668488 to 1024016 cycles with the sector), and a seek of forty minutes
/// still goes after `cdrom/getloc`'s million-step loop.
const SETTLE: u64 = 400_000;
const SWEEP: u64 = 33_868_800;
const DISC: u64 = 72 * 60 * 75;
/// How long the motor takes to stop once the lid opens and to start once it closes: the console
/// says it still turns at the first Getstat after an open and not yet at the first after a close
/// (`cdrom/disc-swap`).
const SPIN: u64 = 33_868_800;
/// A search's pace: the sectors the head skips at each sector's time, more each time the program
/// asks again, to a limit. psx-spx says only that the pace is fixed and grows with each Forward
/// or Backward sent again.
const SEARCH_STEP: i32 = 4;
const SEARCH_MAX: i32 = 12;
/// The places in one minute of the disc a program seeks and asks GetlocP at, each right after
/// its seek, before the drive takes it for a reading of the subchannel's changed sectors: a
/// stream that asks as it plays asks after no seek, and a check of the subchannel visits many.
const PROBES: usize = 8;

/// The answers by their interrupt's number.
const DATA_READY: u8 = 1;
const COMPLETE: u8 = 2;
const ACKNOWLEDGE: u8 = 3;
const DATA_END: u8 = 4;
const ERROR: u8 = 5;

/// The drive's status byte: the motor runs, the lid is open (no disc), a read is going, sound
/// plays.
const MOTOR: u8 = 0x02;
const SEEK_ERROR: u8 = 0x04;
const OPEN: u8 = 0x10;
const READING: u8 = 0x20;
const SEEKING: u8 = 0x40;
const PLAYING: u8 = 0x80;

/// The mode byte's bits: sound tracks play, a play ends at its track's end, a play reports where
/// it is, only the sound sectors of the filter's file and channel play, the whole sector past
/// its sync is the data, the sound sectors of a data track play, the drive turns at double speed.
const MODE_FILTER: u8 = 0x08;
const MODE_WHOLE: u8 = 0x20;
const MODE_XA: u8 = 0x40;

/// The seven tables the drive takes its compressed sound from 37800 samples a second to 44100
/// by, in 0x8000ths, the newest sample's weight first, as the hardware documentation lists them.
#[rustfmt::skip]
static ZIGZAG: [[i16; 29]; 7] = [
    [0, 0, 0, 0, 0, -2, 10, -34, 65, -84, 52, 9, -266, 1024, -2680, 9036, 26516, -6016, 3021, -1571, 848, -365, 107, 10, -16, 17, -8, 3, -1],
    [0, 0, 0, -2, 0, 3, -19, 60, -75, 162, -227, 306, -67, -615, 3229, 29883, -4532, 2488, -1471, 882, -424, 166, -27, 5, 6, -8, 3, -1, 0],
    [0, 0, -1, 3, -2, -5, 31, -74, 179, -402, 689, -926, 1272, -1446, 31033, -1446, 1272, -926, 689, -402, 179, -74, 31, -5, -2, 3, -1, 0, 0],
    [0, -1, 3, -8, 6, 5, -27, 166, -424, 882, -1471, 2488, -4532, 29883, 3229, -615, -67, 306, -227, 162, -75, 60, -19, 3, 0, -2, 0, 0, 0],
    [-1, 3, -8, 17, -16, 10, 107, -365, 848, -1571, 3021, -6016, 26516, 9036, -2680, 1024, -266, 9, 52, -84, 65, -34, 10, -1, 0, 1, 0, 0, 0],
    [2, -8, 16, -35, 43, 26, -235, 635, -1352, 2810, -5882, 21472, 15367, -4681, 2062, -839, 347, -68, -23, 70, -35, 17, -5, 0, 0, 0, 0, 0, 0],
    [-5, 17, -35, 70, -23, -68, 347, -839, 2062, -4681, 15367, 21472, -5882, 2810, -1352, 635, -235, 26, 43, -35, 16, -8, 2, 0, 0, 0, 0, 0, 0],
];
const MODE_DOUBLE: u8 = 0x80;

/// A sector's subheader: its submode says it holds sound, and is one of a stream in real time.
const SUB_AUDIO: u8 = 0x04;

#[derive(Default)]
pub(super) struct Cdrom {
    index: u8,
    parameters: Vec<u8>,
    response: VecDeque<u8>,
    data: VecDeque<u8>,
    /// The sector the drive read last, which the program asks into the data port.
    sector: Vec<u8>,
    /// The address, mode and subheader of the data sector read last, and whether the drive has
    /// read one since it was powered on.
    header: [u8; 8],
    header_read: bool,
    /// The cycles the head still moves for a seek, and whether it reads the header where it lands.
    seeking: u64,
    seek_header: bool,
    /// Whether a seek ran past the end of the disc: the motor stands, the status keeps its seek
    /// error, and the drive answers no position until an Init (psx-spx, `cdrom/getloc`).
    lost: bool,
    /// Whether the lid is open; the status's shell bit, which holds from its opening to a Getstat
    /// with it closed; whether the motor stands, and the cycles until it follows the lid.
    lid_open: bool,
    shell: bool,
    stopped: bool,
    spin: Option<u64>,
    enable: u8,
    flag: u8,
    /// The answers still to come: the cycles after the one before, the interrupt, the bytes.
    pending: VecDeque<(u64, u8, Vec<u8>)>,
    /// The cycles the head of `pending` still waits.
    wait: u64,
    /// The cycles to the next sector of a read or a play, while one goes.
    next: Option<u64>,
    /// The cycles gone by since the next sector was due.
    late: u64,
    /// Where the next sector is read, where a `Setloc` said the next read or seek starts, both
    /// in sectors from 00:00:00 (the program area starts at 00:02:00), and whether the drive is
    /// reading or playing.
    position: u32,
    target: Option<u32>,
    reading: bool,
    playing: bool,
    /// The sectors a play skips ahead (or back, below zero) at each sector's time while a
    /// Forward or a Backward searches it; none while it plays.
    search: i32,
    mode: u8,
    /// The file and the channel of the sound sectors that play, when the mode filters them.
    filter: (u8, u8),
    /// Whether the host has a disc: decided when the drive is first asked, with its tracks and
    /// the sectors of its program area.
    pub(super) disc: bool,
    pub(super) tracks: Vec<Track>,
    pub(super) sectors: u32,
    /// The sectors whose subchannel Q is not their address, as the image's subchannel file says.
    pub(super) subchannel: Subchannel,
    /// Whether the head went where a `Setloc` said since the last GetlocP; the places GetlocP
    /// was asked at right after such a seek, in one minute of the disc; and whether the drive
    /// said the image has no subchannel to answer them from.
    sought: bool,
    probes: Vec<u32>,
    told: bool,
    /// The sound the drive read and the sound unit has not taken yet, at 44100 samples a
    /// second; the last two samples of each side of a data track's sound, which the next
    /// sector's go on from; and how far the next sample is into the mixer's.
    pub(super) audio: Vec<[i16; 2]>,
    xa_history: [(i32, i32); 2],
    /// The last samples of the compressed sound, where the next goes, and how many of six have
    /// come since the last seven the mixer was given.
    xa_ring: [[i16; 2]; 32],
    xa_at: usize,
    xa_six: usize,
    muted: bool,
}

/// What starts a data sector: a sound track's sector has samples there.
const SYNC: [u8; 12] = [0, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0];

fn bcd(v: u8) -> u32 {
    u32::from(v >> 4) * 10 + u32::from(v & 0xf)
}

fn to_bcd(v: u32) -> u8 {
    ((v / 10) << 4 | v % 10) as u8
}

impl Cdrom {
    /// The status: during a seek its bit alone of the three of what the drive does (psx-spx).
    fn stat(&self) -> u8 {
        if !self.disc && !self.shell {
            return OPEN;
        }
        let busy = match (self.seeking > 0, self.reading, self.playing) {
            (true, ..) => SEEKING,
            (false, reading, playing) => (u8::from(reading) * READING) | (u8::from(playing) * PLAYING),
        };
        let motor = if self.stopped || self.lost { 0 } else { MOTOR };
        busy | motor | (u8::from(self.lost) * SEEK_ERROR) | (u8::from(self.shell) * OPEN)
    }

    /// The cycles from a command to its first answer.
    fn acknowledge_time(&self, command: u8) -> u64 {
        match command {
            0x0a => ACKNOWLEDGE_INIT,
            _ if self.disc => ACKNOWLEDGE_DISC,
            _ => FIRST,
        }
    }

    /// The lid opened or closed. Opening it ends what the drive does and says so at once, an
    /// error of 08h with the error bit alone in its status (`cdrom/disc-swap`); the shell bit holds
    /// from then, and the motor follows the lid a while later.
    pub(super) fn lid(&mut self, open: bool) {
        if open == self.lid_open {
            return;
        }
        if crate::tracing() {
            eprintln!("cdrom: lid {}", if open { "opened" } else { "closed" });
        }
        self.lid_open = open;
        self.lost = false;
        self.spin = Some(SPIN);
        if open {
            self.halt();
            (self.seeking, self.seek_header) = (0, false);
            self.shell = true;
            self.pending.clear();
            self.answer(0, ERROR, vec![1, 0x08]);
        }
    }

    /// The cycles from one sector to the next at the mode's speed.
    fn rate(&self) -> u64 {
        if self.mode & MODE_DOUBLE != 0 { SECTOR / 2 } else { SECTOR }
    }

    pub(super) fn read(&mut self, register: u64) -> u8 {
        match register & 3 {
            0 => {
                let mut status = self.index | 0x08 | 0x10;
                if !self.parameters.is_empty() {
                    status &= !0x08;
                }
                status |= u8::from(!self.response.is_empty()) << 5;
                status |= u8::from(!self.data.is_empty()) << 6;
                status
            }
            1 => self.response.pop_front().unwrap_or(0),
            2 => self.data.pop_front().unwrap_or(0),
            _ if self.index & 1 == 0 => self.enable | 0xe0,
            _ => self.flag | 0xe0,
        }
    }

    pub(super) fn write(&mut self, register: u64, value: u8) {
        match (register & 3, self.index) {
            (0, _) => self.index = value & 3,
            (1, 0) => self.command(value),
            (2, 0) => self.parameters.push(value),
            (2, 1) => self.enable = value & 0x1f,
            (3, 0) => {
                // The program wants the sector's data in the port, or drops what is there.
                if value & 0x80 != 0 {
                    if self.data.is_empty() {
                        self.data = self.sector.iter().copied().collect();
                    }
                } else {
                    self.data.clear();
                }
            }
            (3, 1) => {
                self.flag &= !(value & 0x1f);
                if value & 0x40 != 0 {
                    self.parameters.clear();
                }
            }
            _ => {}
        }
    }

    fn answer(&mut self, after: u64, interrupt: u8, bytes: Vec<u8>) {
        if self.pending.is_empty() {
            self.wait = after;
        }
        self.pending.push_back((after, interrupt, bytes));
    }

    /// Ends a read or a play, with the sectors still to come.
    fn halt(&mut self) {
        (self.reading, self.playing, self.search) = (false, false, 0);
        self.next = None;
    }

    /// A sector's time of a search: the head skips with nothing to hear. A search back plays on
    /// from the start of the first track once it gets there; one ahead stops the motor at the end
    /// of the last, with a data end (psx-spx, `Forward`).
    fn skip(&mut self) -> bool {
        let first = PREGAP + self.tracks.first().map_or(0, |t| t.start);
        let at = self.position.saturating_add_signed(self.search);
        if self.search < 0 && at <= first {
            (self.position, self.search) = (first, 0);
            return false;
        }
        if at >= self.lead_out() {
            self.position = self.lead_out();
            self.halt();
            self.stopped = true;
            return self.raise(DATA_END, vec![self.stat()]);
        }
        self.position = at;
        false
    }

    /// The head goes where the last `Setloc` said, when one did since the last read or seek: the
    /// cycles it takes, none where it stays.
    fn seek(&mut self) -> u64 {
        let Some(target) = self.target.take() else { return 0 };
        let distance = u64::from(self.position.abs_diff(target));
        (self.position, self.sought) = (target, true);
        SETTLE + distance * SWEEP / DISC
    }

    /// A GetlocP at `at` right after a seek there. A program that asks so at many places of one
    /// minute reads the subchannel's changed sectors; when the image has no subchannel to answer
    /// from, the run says so once, with the files it looked for.
    fn probe(&mut self, at: u32) {
        if self.told || self.subchannel.missing.is_empty() {
            return;
        }
        self.probes.retain(|p| p / 4500 == at / 4500);
        if !self.probes.contains(&at) {
            self.probes.push(at);
        }
        if self.probes.len() >= PROBES {
            self.told = true;
            let looked: Vec<String> = self.subchannel.missing.iter().map(|p| p.display().to_string()).collect();
            eprintln!(
                "ra: the program reads the disc's subchannel with GetlocP, and the image has no subchannel data (looked for {}); \
                 every sector answers its own address",
                looked.join(" and ")
            );
        }
    }

    /// Where the lead-out starts and where the disc's surface ends, in sectors from 00:00:00.
    fn lead_out(&self) -> u32 {
        self.sectors + PREGAP
    }

    fn end(&self) -> u32 {
        self.lead_out() + LEAD_OUT
    }

    /// Whether the seek the last `Setloc` asks goes past the end of the disc.
    fn off_disc(&self) -> bool {
        self.target.is_some_and(|target| target >= self.end())
    }

    /// The seek of a read or a seek command ran past the end of the disc: it ends in an error
    /// with the seek error bit in place of the error bit, once the head has gone (psx-spx: stat+4,
    /// 04h; `cdrom/getloc`: 04h), and the motor stops. The cycles are those of the seek.
    fn run_off(&mut self, seek: u64) {
        self.lost = true;
        self.answer(seek, ERROR, vec![self.stat(), 0x04]);
    }

    /// The sector at `at` from 00:00:00 as the drive reads it: the disc's own in the program
    /// area; before it and after it to the end of the surface, the pregap of the first track and
    /// the lead-out, a data disc's with headers and a sound disc's silent; nothing past the end.
    fn sector_at(&self, at: u32, sector: &mut impl FnMut(u32) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
        if (PREGAP..self.lead_out()).contains(&at) {
            return sector(at - PREGAP);
        }
        if at >= self.end() {
            return None;
        }
        let next = if at < PREGAP { self.tracks.first() } else { self.tracks.last() };
        Some(if next.is_some_and(|t| t.audio) { vec![0; RAW] } else { blank(at) })
    }

    fn command(&mut self, command: u8) {
        let parameters = std::mem::take(&mut self.parameters);
        let stat = self.stat();
        if crate::tracing() {
            eprintln!("cdrom: command {command:#04x} {parameters:02x?}");
        }
        let needs_disc = matches!(command, 0x02..=0x06 | 0x09 | 0x12..=0x16 | 0x1b | 0x1e);
        let ack = self.acknowledge_time(command);
        if needs_disc && (!self.disc || self.lid_open) {
            self.answer(ack, ERROR, vec![stat | 1, 0x80]);
            return;
        }
        match command {
            // Getstat, Mute, Demute. Getstat answers with the shell bit as it was, and clears it
            // for the next once the lid is closed (psx-spx).
            0x01 | 0x0b | 0x0c => {
                if command == 0x01 {
                    self.shell &= self.lid_open;
                } else {
                    self.muted = command == 0x0b;
                }
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
            }
            // Setloc: minutes, seconds and frames in BCD, of the whole disc.
            0x02 => {
                let field = |i: usize| parameters.get(i).copied().map_or(0, bcd);
                self.target = Some((field(0) * 60 + field(1)) * 75 + field(2));
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
            }
            // Play: from the track named, or from where the head is; a sector's time apart.
            0x03 => {
                self.halt();
                match parameters.first().map(|t| bcd(*t)).filter(|t| *t != 0) {
                    Some(number) => {
                        self.target = None;
                        self.position = PREGAP
                            + self.tracks.iter().find(|t| u32::from(t.number) == number).or(self.tracks.last()).map_or(0, |t| t.start);
                    }
                    None => {
                        self.seek();
                    }
                }
                self.playing = true;
                self.answer(ack, ACKNOWLEDGE, vec![self.stat()]);
                (self.next, self.late) = (Some(ack + SECTOR), 0);
            }
            // Forward, Backward: a play searches ahead or back, faster each time it is asked
            // again, until a Play goes on from where it got; without a play there is nothing to
            // search (psx-spx: INT5(stat+1, 80h)).
            0x04 | 0x05 if self.playing => {
                let step = if command == 0x04 { SEARCH_STEP } else { -SEARCH_STEP };
                if self.search.signum() != step.signum() {
                    self.search = 0;
                }
                self.search = (self.search + step).clamp(-SEARCH_MAX, SEARCH_MAX);
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
            }
            0x04 | 0x05 => self.answer(ack, ERROR, vec![stat | 1, 0x80]),
            // SetSession: the head goes to the session's start. A disc of one session has its
            // first alone: session 0 is a wrong parameter, and a later one a seek error twice
            // over, after which the motor stops and the drive answers no position until an Init;
            // a read or a play cannot be interrupted (psx-spx).
            0x12 => match parameters.first().copied().unwrap_or(0) {
                _ if self.reading || self.playing => self.answer(ack, ERROR, vec![stat | 1, 0x80]),
                0 => self.answer(ack, ERROR, vec![stat | 1, 0x10]),
                1 => {
                    self.target = Some(PREGAP + self.tracks.first().map_or(0, |t| t.start));
                    let seek = self.seek();
                    self.answer(ack, ACKNOWLEDGE, vec![stat]);
                    self.answer(if seek > 0 { seek } else { SECOND }, COMPLETE, vec![self.stat()]);
                    self.seeking = ack + seek;
                }
                _ => {
                    self.answer(ack, ACKNOWLEDGE, vec![stat]);
                    for _ in 0..2 {
                        self.answer(SECOND, ERROR, vec![stat | SEEK_ERROR, 0x40]);
                    }
                    self.lost = true;
                }
            },
            // ReadN, ReadS: an acknowledge, then after the seek a sector an interrupt until a
            // pause.
            0x06 | 0x1b => {
                self.halt();
                let off = self.off_disc();
                let seek = self.seek();
                self.reading = !off;
                self.answer(ack, ACKNOWLEDGE, vec![self.stat()]);
                if off {
                    self.run_off(seek);
                } else {
                    (self.next, self.late) = (Some(ack + seek + self.rate()), 0);
                }
                if seek > 0 {
                    self.seeking = ack + seek;
                }
            }
            // SeekL, SeekP: an acknowledge, then the end once the head is there; SeekL reads the
            // header of the sector it lands on.
            0x15 | 0x16 => {
                self.halt();
                let off = self.off_disc();
                let seek = self.seek();
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
                if off {
                    self.run_off(seek);
                } else {
                    self.answer(if seek > 0 { seek } else { SECOND }, COMPLETE, vec![self.stat()]);
                }
                self.seeking = ack + seek;
                self.seek_header = command == 0x15 && !off;
            }
            // MotorOn, Stop, Pause, Init, ReadTOC: an acknowledge, then the end; a pause of a
            // read waits for the sectors under way.
            0x07 | 0x08 | 0x09 | 0x0a | 0x1e => {
                let busy = self.reading || self.playing;
                if matches!(command, 0x08..=0x0a) {
                    self.halt();
                    (self.seeking, self.seek_header) = (0, false);
                }
                if matches!(command, 0x07 | 0x0a) {
                    (self.stopped, self.spin, self.lost) = (false, None, false);
                }
                // Init leaves the head at the start of the first track, and reads the header
                // there unless the drive read none since it was powered on (`cdrom/getloc`).
                if command == 0x0a {
                    self.mode = MODE_WHOLE;
                    self.position = PREGAP + self.tracks.first().map_or(0, |t| t.start);
                    self.seek_header = self.header_read;
                }
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
                self.answer(if command == 0x09 && busy { PAUSE_READING } else { SECOND }, COMPLETE, vec![self.stat()]);
            }
            // Setfilter: the file and the channel of the sound sectors that play.
            0x0d => {
                self.filter = (parameters.first().copied().unwrap_or(0), parameters.get(1).copied().unwrap_or(0));
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
            }
            0x0e => {
                self.mode = parameters.first().copied().unwrap_or(0);
                self.answer(ack, ACKNOWLEDGE, vec![stat]);
            }
            // Getparam: the mode and the filter.
            0x0f => self.answer(ack, ACKNOWLEDGE, vec![stat, self.mode, 0, self.filter.0, self.filter.1]),
            // After a seek past the end of the disc, the commands that ask where the head is or
            // what the disc holds fail (psx-spx, `cdrom/getloc`); GetlocL and GetlocP with the seek
            // error bit alone, as the console's log shows them.
            0x10 | 0x11 if self.lost => self.answer(ack, ERROR, vec![stat, 0x80]),
            0x13 | 0x14 | 0x1a if self.lost => self.answer(ack, ERROR, vec![stat | 1, 0x80]),
            // GetlocL: the header of the data sector read last; an error before the drive read
            // one, and while the head seeks, which reads no header (psx-spx, `cdrom/getloc`).
            0x10 if !self.header_read || self.seeking > 0 => self.answer(ack, ERROR, vec![stat | 1, 0x80]),
            0x10 => self.answer(ack, ACKNOWLEDGE, self.header.to_vec()),
            // GetlocP: the track, its index, and the head's place in the track and on the disc.
            // Before the program area it is the first track's pregap, index 00, whose time counts
            // down to 00:00:00 at its last sector (`cdrom/getloc`); past it the lead-out, track
            // AAh, index 01, its time counting up from its start (psx-spx). The place is that of
            // the last sector whose subchannel Q had a right checksum, and that sector's Q where
            // the image's subchannel file says it is not its address.
            0x11 => {
                if std::mem::take(&mut self.sought) {
                    self.probe(self.position);
                }
                let (at, q) = self.subchannel.position(self.position);
                if let Some(q) = q {
                    self.answer(ack, ACKNOWLEDGE, vec![q[1], q[2], q[3], q[4], q[5], q[7], q[8], q[9]]);
                    return;
                }
                let (number, index, within) = if at < PREGAP {
                    (to_bcd(self.tracks.first().map_or(1, |t| t.number).into()), 0, PREGAP - 1 - at)
                } else if at >= self.lead_out() {
                    (0xaa, 1, at - self.lead_out())
                } else {
                    let lba = at - PREGAP;
                    let track = self.tracks.iter().rev().find(|t| t.start <= lba).or(self.tracks.first()).copied();
                    let (number, start) = track.map_or((1, 0), |t| (u32::from(t.number), t.start));
                    (to_bcd(number), 1, lba.saturating_sub(start))
                };
                let relative = [to_bcd(within / 4500), to_bcd(within / 75 % 60), to_bcd(within % 75)];
                self.answer(ack, ACKNOWLEDGE, [&[number, index][..], &relative, &msf(at)].concat());
            }
            // GetTN: the first track and the last.
            0x13 => {
                let (first, last) = (self.tracks.first().map_or(1, |t| t.number), self.tracks.last().map_or(1, |t| t.number));
                self.answer(ack, ACKNOWLEDGE, vec![stat, to_bcd(first.into()), to_bcd(last.into())]);
            }
            // GetTD: where a track starts, or the lead-out for track zero.
            0x14 => {
                let number = parameters.first().map_or(0, |t| bcd(*t));
                let start = match number {
                    0 => Some(self.sectors),
                    _ => self.tracks.iter().find(|t| u32::from(t.number) == number).map(|t| t.start),
                };
                match start {
                    Some(start) => {
                        let [minutes, seconds, _] = address(start);
                        self.answer(ack, ACKNOWLEDGE, vec![stat, minutes, seconds]);
                    }
                    None => self.answer(ack, ERROR, vec![stat | 1, 0x10]),
                }
            }
            // Test, by its first parameter. 20: the controller's version. 04: count the licence
            // strings the drive reads from here on; 05: how many it tried and how many it read,
            // none where the head is in the program area, which has no such string (a program
            // that finds one there has found a chip that feeds it).
            0x19 => match parameters.first() {
                Some(0x20) => self.answer(ack, ACKNOWLEDGE, vec![0x94, 0x09, 0x19, 0xc0]),
                Some(0x04) => self.answer(ack, ACKNOWLEDGE, vec![stat]),
                Some(0x05) => self.answer(ack, ACKNOWLEDGE, vec![stat, 0, 0]),
                _ => self.answer(ack, ERROR, vec![stat | 1, 0x10]),
            },
            // GetID: a licensed data disc, or none.
            0x1a => {
                if self.disc {
                    self.answer(ack, ACKNOWLEDGE, vec![stat]);
                    self.answer(SECOND, COMPLETE, vec![0x02, 0x00, 0x20, 0x00, b'S', b'C', b'E', b'A']);
                } else {
                    self.answer(ack, ERROR, vec![0x11, 0x80]);
                }
            }
            // GetQ, VideoCD and the unlocks: this controller, version C0, has none of them, and
            // answers as to an invalid command but leaves the parameters to the next (psx-spx).
            0x1d | 0x1f | 0x50..=0x57 => {
                self.parameters = parameters;
                self.answer(ack, ERROR, vec![stat | 1, 0x40]);
            }
            // An invalid command: the error bit and 40h.
            _ => self.answer(ack, ERROR, vec![stat | 1, 0x40]),
        }
    }

    /// Lets `cycles` pass. When an answer comes due and the program has acknowledged the one
    /// before, it is raised, a sector's with what `sector` reads off the disc for its number,
    /// whole; the result says whether the controller's interrupt line rose.
    pub(super) fn advance(&mut self, cycles: u64, mut sector: impl FnMut(u32) -> Option<Vec<u8>>) -> bool {
        self.wait = self.wait.saturating_sub(cycles);
        if let Some(due) = &mut self.next {
            self.late += cycles.saturating_sub(*due);
            *due = due.saturating_sub(cycles);
        }
        self.seeking = self.seeking.saturating_sub(cycles);
        if self.seeking == 0
            && std::mem::take(&mut self.seek_header)
            && let Some(raw) = self.sector_at(self.position, &mut sector).filter(|raw| raw.len() >= 20 && raw[..12] == SYNC)
        {
            self.header.copy_from_slice(&raw[12..20]);
            self.header_read = true;
        }
        if let Some(left) = &mut self.spin {
            *left = left.saturating_sub(cycles);
            if *left == 0 {
                (self.stopped, self.spin) = (self.lid_open, None);
            }
        }
        if self.flag != 0 {
            return false;
        }
        // A command's answer comes ahead of the next sector.
        if self.wait == 0
            && let Some((_, interrupt, bytes)) = self.pending.pop_front()
        {
            return self.raise(interrupt, bytes);
        }
        if self.next != Some(0) {
            return false;
        }
        // The disc turns on while the sector waits to be looked at: the next one is due by when
        // this one was, or a sound's sectors would come slower than they play.
        let late = std::mem::take(&mut self.late) % self.rate();
        if self.search != 0 {
            self.next = Some(self.rate() - late);
            return self.skip();
        }
        let Some(raw) = self.sector_at(self.position, &mut sector).filter(|raw| raw.len() >= RAW) else {
            self.halt();
            return self.raise(ERROR, vec![self.stat() | 1, 0x04]);
        };
        self.position += 1;
        self.next = Some(self.rate() - late);
        if self.playing {
            // A sound track's sector is its samples, and nothing for the program to take; a
            // data track played as sound is noise the drive keeps to itself.
            if raw[..12] != SYNC && !self.muted {
                self.audio.extend(raw.chunks_exact(4).map(|s| [i16::from_le_bytes([s[0], s[1]]), i16::from_le_bytes([s[2], s[3]])]));
            }
            return false;
        }
        let whole = raw[15] != 1;
        if whole {
            self.header.copy_from_slice(&raw[12..20]);
        } else {
            self.header = [raw[12], raw[13], raw[14], raw[15], 0, 0, 0, 0];
        }
        self.header_read = true;
        // A sound sector of a data track plays when the mode says so, and is none of the
        // program's data: the one of the filter's file and channel, or any.
        if whole && self.mode & MODE_XA != 0 && raw[18] & SUB_AUDIO != 0 {
            if (self.mode & MODE_FILTER == 0 || (raw[16], raw[17]) == self.filter) && !self.muted {
                self.xa(&raw);
            }
            return false;
        }
        let user = if whole { 24 } else { 16 };
        self.sector = if self.mode & MODE_WHOLE != 0 { raw[12..].to_vec() } else { raw[user..user + 2048].to_vec() };
        // What the program left of the sector before is gone with it.
        self.data.clear();
        self.raise(DATA_READY, vec![self.stat()])
    }

    /// The sound of a data track's sound sector: eighteen groups of eight units of twenty-eight
    /// samples, four bits each, by the coding its subheader says (two sides or one, 37800 or
    /// 18900 samples a second), brought to the 44100 a second the sound unit mixes at.
    fn xa(&mut self, raw: &[u8]) {
        let (stereo, half_rate, wide) = (raw[19] & 1 != 0, raw[19] & 4 != 0, raw[19] & 0x10 != 0);
        if wide {
            // Eight bits a sample: no program of the console's is known to use it.
            return;
        }
        let mut sides: [Vec<i16>; 2] = [Vec::new(), Vec::new()];
        for group in raw[24..24 + 18 * 128].chunks_exact(128) {
            for unit in 0..8 {
                let side = if stereo { unit & 1 } else { 0 };
                let parameter = group[4 + unit];
                let shift = match parameter & 0xf {
                    s @ 0..=12 => u32::from(s),
                    _ => 9,
                };
                let (k0, k1) = [(0, 0), (60, 0), (115, -52), (98, -55)][usize::from((parameter >> 4) & 3)];
                let history = &mut self.xa_history[side];
                for sample in 0..28 {
                    let nibble = (group[16 + sample * 4 + unit / 2] >> (4 * (unit & 1))) & 0xf;
                    let correction = (i32::from(nibble) << 28 >> 28 << 12) >> shift;
                    let value = (correction + (history.0 * k0 + history.1 * k1 + 32) / 64).clamp(-0x8000, 0x7fff);
                    *history = (value, history.0);
                    sides[side].push(value as i16);
                }
            }
        }
        let count = sides[0].len();
        for n in 0..count {
            let pair = if stereo { [sides[0][n], sides[1].get(n).copied().unwrap_or(0)] } else { [sides[0][n]; 2] };
            // Half the rate is each sample twice at the whole.
            for _ in 0..if half_rate { 2 } else { 1 } {
                self.xa_sample(pair);
            }
        }
    }

    /// A sample at 37800 a second: six of them give the mixer seven at its 44100, each a sum of
    /// the last twenty-nine by a table of [`ZIGZAG`].
    fn xa_sample(&mut self, pair: [i16; 2]) {
        self.xa_ring[self.xa_at] = pair;
        self.xa_at = (self.xa_at + 1) % 32;
        self.xa_six += 1;
        if self.xa_six < 6 {
            return;
        }
        self.xa_six = 0;
        for table in &ZIGZAG {
            let side = |side: usize| {
                let taps = table.iter().enumerate();
                let sum: i32 =
                    taps.map(|(n, weight)| i32::from(self.xa_ring[(self.xa_at + 31 - n) % 32][side]) * i32::from(*weight) / 0x8000).sum();
                sum.clamp(-0x8000, 0x7fff) as i16
            };
            let mixed = [side(0), side(1)];
            self.audio.push(mixed);
        }
    }

    fn raise(&mut self, interrupt: u8, bytes: Vec<u8>) -> bool {
        self.wait = self.pending.front().map_or(0, |(after, ..)| *after);
        if crate::tracing() {
            eprintln!("cdrom: interrupt {interrupt} {bytes:02x?}, enabled {:#04x}", self.enable);
        }
        self.response = bytes.into();
        self.flag = interrupt;
        self.enable & interrupt != 0
    }

    /// Bytes of the data port, as a DMA block takes them.
    pub(super) fn pull(&mut self, len: usize) -> Vec<u8> {
        if self.data.is_empty() {
            self.data = self.sector.iter().copied().collect();
        }
        (0..len).map(|_| self.data.pop_front().unwrap_or(0)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive() -> Cdrom {
        let tracks = vec![Track { number: 1, audio: false, start: 0 }];
        let mut cd = Cdrom { disc: true, sectors: 1000, tracks, position: PREGAP, ..Cdrom::default() };
        cd.write(0, 1);
        cd.write(2, 0x1f);
        cd.write(0, 0);
        cd
    }

    fn acknowledge(cd: &mut Cdrom) {
        cd.write(0, 1);
        cd.write(3, 0x1f);
        cd.write(0, 0);
    }

    /// A whole mode 2 sector: its address, a subheader of `submode`, and `byte` as its data.
    fn raw(lba: u32, submode: u8, byte: u8) -> Option<Vec<u8>> {
        let mut out = vec![0u8; 2352];
        out[12..15].copy_from_slice(&address(lba));
        out[15] = 2;
        out[16..20].copy_from_slice(&[1, 2, submode, 0]);
        out[24..24 + 2048].fill(byte);
        Some(out)
    }

    #[test]
    fn a_command_answers_with_its_interrupt_and_waits_for_the_acknowledge() {
        let mut cd = drive();
        cd.write(1, 0x0a);
        assert!(!cd.advance(ACKNOWLEDGE_INIT - 1, |_| None));
        assert!(cd.advance(1, |_| None), "the acknowledge raises the line");
        cd.write(0, 1);
        assert_eq!(cd.read(3) & 7, ACKNOWLEDGE);
        assert_eq!(cd.read(1), MOTOR);
        // The second answer waits for the program to acknowledge the first.
        assert!(!cd.advance(SECOND * 2, |_| None));
        acknowledge(&mut cd);
        assert!(cd.advance(0, |_| None));
        cd.write(0, 1);
        assert_eq!(cd.read(3) & 7, COMPLETE);
    }

    #[test]
    fn a_read_delivers_the_sectors_from_the_location_set() {
        let mut cd = drive();
        for parameter in [0x00, 0x02, 0x16] {
            cd.write(2, parameter);
        }
        cd.write(1, 0x02);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        cd.write(1, 0x06);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        assert_eq!(cd.stat(), MOTOR | SEEKING, "the head seeks before it reads");
        let seek = SETTLE + 16 * SWEEP / DISC;
        assert!(!cd.advance(seek + SECTOR - 1, |lba| raw(lba, 8, lba as u8)));
        let mut asked = Vec::new();
        assert!(cd.advance(1, |lba| {
            asked.push(lba);
            raw(lba, 8, lba as u8)
        }));
        assert_eq!(asked, [16], "00:02:16 is the sixteenth sector");
        assert_eq!(cd.read(1), MOTOR | READING);
        assert_eq!(cd.pull(4), [16, 16, 16, 16]);
        acknowledge(&mut cd);
        assert!(cd.advance(SECTOR, |lba| raw(lba, 8, lba as u8)));
        assert_eq!(cd.pull(1), [17]);
        // The header of the sector read last is what GetlocL answers.
        acknowledge(&mut cd);
        cd.write(1, 0x10);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        let header: Vec<u8> = (0..8).map(|_| cd.read(1)).collect();
        assert_eq!(header, [0x00, 0x02, 0x17, 2, 1, 2, 8, 0]);
    }

    #[test]
    fn getlocl_fails_until_a_header_was_read_and_a_seek_reads_one() {
        let mut cd = drive();
        cd.write(1, 0x10);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        cd.write(0, 1);
        assert_eq!(cd.read(3) & 7, ERROR, "no header was read since power on");
        acknowledge(&mut cd);
        for parameter in [0x00, 0x02, 0x16] {
            cd.write(2, parameter);
        }
        cd.write(1, 0x02);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        cd.write(1, 0x15);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        let made = |lba| Some(crate::disc::made(lba));
        assert!(cd.advance(SETTLE + 16 * SWEEP / DISC, made), "the seek completes");
        acknowledge(&mut cd);
        cd.write(1, 0x10);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        let header: Vec<u8> = (0..4).map(|_| cd.read(1)).collect();
        assert_eq!(header, [0x00, 0x02, 0x16, 2], "the header where the head landed");
    }

    #[test]
    fn the_lid_breaks_off_with_an_error_and_the_motor_follows_it() {
        let mut cd = drive();
        cd.lid(true);
        assert!(cd.advance(0, |_| None));
        assert_eq!((cd.read(1), cd.read(1)), (1, 0x08), "the error bit alone");
        acknowledge(&mut cd);
        cd.write(1, 0x01);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        assert_eq!(cd.read(1), OPEN | MOTOR, "the motor still turns");
        acknowledge(&mut cd);
        assert!(!cd.advance(SPIN, |_| None));
        cd.write(1, 0x01);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        assert_eq!(cd.read(1), OPEN);
        acknowledge(&mut cd);
        cd.lid(false);
        for want in [OPEN, 0] {
            cd.write(1, 0x01);
            assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
            assert_eq!(cd.read(1), want, "a Getstat clears the shell bit for the next");
            acknowledge(&mut cd);
        }
        assert!(!cd.advance(SPIN, |_| None));
        assert_eq!(cd.stat(), MOTOR);
    }

    #[test]
    fn the_mode_gives_the_whole_sector_and_keeps_a_sound_sector_from_the_data() {
        let mut cd = drive();
        // The whole sector, the sound sectors played, at double speed.
        cd.write(2, MODE_WHOLE | MODE_XA | MODE_DOUBLE);
        cd.write(1, 0x0e);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        cd.write(1, 0x06);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        assert!(!cd.advance(SECTOR / 2, |lba| raw(lba, 0x64, 9)), "a sound sector is none of the program's");
        assert!(cd.advance(SECTOR / 2, |lba| raw(lba, 8, 9)));
        let sector = cd.pull(2340);
        assert_eq!((&sector[..8], sector[12]), (&[0x00, 0x02, 0x01, 2, 1, 2, 8, 0][..], 9), "from the address on");
    }

    /// A sector looked at late does not put off the ones after it: over a stretch as many come
    /// as the disc turned past.
    #[test]
    fn sectors_keep_the_discs_time_however_late_each_is_looked_at() {
        let mut cd = drive();
        cd.write(2, MODE_XA | MODE_DOUBLE);
        cd.write(1, 0x0e);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        cd.write(1, 0x06);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        acknowledge(&mut cd);
        let (step, mut read) = (1000, 0);
        for _ in 0..200 * (SECTOR / 2) / step {
            cd.advance(step, |lba| {
                read += 1;
                raw(lba, 0x64, 0)
            });
        }
        assert!((198..=200).contains(&read), "{read} of 200");
    }

    #[test]
    fn the_tracks_answer_the_contents_commands() {
        let mut cd = drive();
        cd.tracks.push(Track { number: 2, audio: true, start: 4500 - 150 });
        cd.write(1, 0x13);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        assert_eq!((cd.read(1), cd.read(1), cd.read(1)), (MOTOR, 1, 2));
        acknowledge(&mut cd);
        cd.write(2, 0x02);
        cd.write(1, 0x14);
        assert!(cd.advance(ACKNOWLEDGE_DISC, |_| None));
        assert_eq!((cd.read(1), cd.read(1), cd.read(1)), (MOTOR, 0x01, 0x00), "track 2 starts at 01:00");
    }

    /// The interrupt and the bytes of the answer raised, acknowledged.
    fn take(cd: &mut Cdrom) -> (u8, Vec<u8>) {
        cd.write(0, 1);
        let interrupt = cd.read(3) & 7;
        let bytes = cd.response.drain(..).collect();
        acknowledge(cd);
        (interrupt, bytes)
    }

    /// Sends `command` with `parameters`: its first answer.
    fn ask(cd: &mut Cdrom, command: u8, parameters: &[u8]) -> (u8, Vec<u8>) {
        for &parameter in parameters {
            cd.write(2, parameter);
        }
        cd.write(1, command);
        assert!(cd.advance(ACKNOWLEDGE_INIT, |lba| Some(crate::disc::made(lba))), "command {command:#04x} answers");
        take(cd)
    }

    /// A Setloc to `msf` and a SeekL there, to its end: the second answer.
    fn seek_to(cd: &mut Cdrom, msf: [u8; 3]) -> (u8, Vec<u8>) {
        assert_eq!(ask(cd, 0x02, &msf).0, ACKNOWLEDGE);
        assert_eq!(ask(cd, 0x15, &[]).0, ACKNOWLEDGE);
        assert!(cd.advance(SWEEP * 2, |lba| Some(crate::disc::made(lba))), "the seek ends");
        take(cd)
    }

    #[test]
    fn before_the_program_area_is_the_pregap_with_its_time_counting_down() {
        let mut cd = drive();
        assert_eq!(seek_to(&mut cd, [0x00, 0x00, 0x30]), (COMPLETE, vec![MOTOR]));
        assert_eq!(ask(&mut cd, 0x10, &[]), (ACKNOWLEDGE, vec![0x00, 0x00, 0x30, 2, 0, 0, 0, 0]), "a data track's pregap has headers");
        assert_eq!(ask(&mut cd, 0x11, &[]), (ACKNOWLEDGE, vec![0x01, 0x00, 0x00, 0x01, 0x44, 0x00, 0x00, 0x30]), "index 00, 1:44 to go");
        seek_to(&mut cd, [0x00, 0x01, 0x74]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x74], "the last sector of the pregap");
        // Init brings the head to the start of the track and reads the header there.
        assert_eq!(ask(&mut cd, 0x0a, &[]).0, ACKNOWLEDGE);
        assert!(cd.advance(SECOND, |_| None));
        assert_eq!(take(&mut cd).0, COMPLETE);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00]);
        assert_eq!(ask(&mut cd, 0x10, &[]).1[..4], [0x00, 0x02, 0x00, 2]);
    }

    #[test]
    fn past_the_program_area_is_the_lead_out_track_aa() {
        let mut cd = drive();
        // The lead-out of the thousand sectors starts at 00:15:25.
        assert_eq!(seek_to(&mut cd, [0x00, 0x16, 0x00]), (COMPLETE, vec![MOTOR]));
        assert_eq!(ask(&mut cd, 0x10, &[]).1[..4], [0x00, 0x16, 0x00, 2], "a data disc's lead-out has headers");
        assert_eq!(ask(&mut cd, 0x11, &[]), (ACKNOWLEDGE, vec![0xaa, 0x01, 0x00, 0x00, 0x50, 0x00, 0x16, 0x00]), "fifty sectors in");
        // The last sector of the program area is still track 1's.
        seek_to(&mut cd, [0x00, 0x15, 0x24]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x13, 0x24, 0x00, 0x15, 0x24]);
    }

    #[test]
    fn a_seek_past_the_end_of_the_disc_fails_and_the_drive_loses_its_place() {
        let mut cd = drive();
        // The surface ends four minutes after the lead-out starts, at 04:15:25.
        assert_eq!(seek_to(&mut cd, [0x04, 0x15, 0x24]), (COMPLETE, vec![MOTOR]), "the last sector of the lead-out");
        assert_eq!(seek_to(&mut cd, [0x04, 0x15, 0x25]), (ERROR, vec![SEEK_ERROR, 0x04]), "the motor stops");
        assert_eq!(ask(&mut cd, 0x10, &[]), (ERROR, vec![SEEK_ERROR, 0x80]));
        assert_eq!(ask(&mut cd, 0x11, &[]), (ERROR, vec![SEEK_ERROR, 0x80]));
        assert_eq!(ask(&mut cd, 0x01, &[]), (ACKNOWLEDGE, vec![SEEK_ERROR]));
        // A read there fails alike, after its acknowledge.
        assert_eq!(ask(&mut cd, 0x02, &[0x05, 0x00, 0x00]).0, ACKNOWLEDGE);
        assert_eq!(ask(&mut cd, 0x06, &[]).0, ACKNOWLEDGE);
        assert!(cd.advance(SWEEP * 2, |_| None));
        assert_eq!(take(&mut cd), (ERROR, vec![SEEK_ERROR, 0x04]));
        // Init finds the disc again.
        assert_eq!(ask(&mut cd, 0x0a, &[]), (ACKNOWLEDGE, vec![SEEK_ERROR]));
        assert!(cd.advance(SECOND, |_| None));
        assert_eq!(take(&mut cd), (COMPLETE, vec![MOTOR]));
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x00, 0x00, 0x00, 0x02, 0x00]);
    }

    fn made(lba: u32) -> Option<Vec<u8>> {
        Some(crate::disc::made(lba))
    }

    #[test]
    fn forward_and_backward_search_a_play_and_fail_without_one() {
        let mut cd = drive();
        assert_eq!(ask(&mut cd, 0x04, &[]), (ERROR, vec![MOTOR | 1, 0x80]), "no play to search");
        assert_eq!(ask(&mut cd, 0x05, &[]), (ERROR, vec![MOTOR | 1, 0x80]));
        assert_eq!(ask(&mut cd, 0x03, &[]), (ACKNOWLEDGE, vec![MOTOR | PLAYING]));
        // Asked twice, the search goes twice the pace.
        assert_eq!(ask(&mut cd, 0x04, &[]), (ACKNOWLEDGE, vec![MOTOR | PLAYING]));
        assert_eq!(ask(&mut cd, 0x04, &[]), (ACKNOWLEDGE, vec![MOTOR | PLAYING]));
        assert!(!cd.advance(SECTOR, made));
        assert_eq!(cd.position, PREGAP + 2 * SEARCH_STEP.unsigned_abs());
        // Back, it stops at the start of the first track and plays on from there.
        assert_eq!(ask(&mut cd, 0x05, &[]), (ACKNOWLEDGE, vec![MOTOR | PLAYING]));
        assert!(!cd.advance(SECTOR, made));
        assert_eq!(cd.position, PREGAP + SEARCH_STEP.unsigned_abs());
        assert!(!cd.advance(SECTOR, made));
        assert_eq!((cd.position, cd.search, cd.stat()), (PREGAP, 0, MOTOR | PLAYING));
        assert!(!cd.advance(SECTOR, made));
        assert_eq!(cd.position, PREGAP + 1, "a sector played");
        // Ahead, it stops the motor at the end of the last track with a data end.
        for _ in 0..3 {
            assert_eq!(ask(&mut cd, 0x04, &[]).0, ACKNOWLEDGE);
        }
        assert_eq!(cd.search, SEARCH_MAX);
        let ended = (0..100).any(|_| cd.advance(SECTOR, made));
        assert!(ended, "the search reaches the lead-out");
        assert_eq!(take(&mut cd), (DATA_END, vec![0]));
        assert_eq!(cd.position, cd.lead_out());
        // A Play ends a search where it got.
        let mut cd = drive();
        assert_eq!(ask(&mut cd, 0x03, &[]).0, ACKNOWLEDGE);
        assert_eq!(ask(&mut cd, 0x04, &[]).0, ACKNOWLEDGE);
        assert!(!cd.advance(SECTOR, made));
        assert_eq!(ask(&mut cd, 0x03, &[]), (ACKNOWLEDGE, vec![MOTOR | PLAYING]));
        assert_eq!((cd.position, cd.search), (PREGAP + SEARCH_STEP.unsigned_abs(), 0));
    }

    #[test]
    fn setsession_goes_to_the_first_session_and_fails_past_it() {
        let mut cd = drive();
        assert_eq!(ask(&mut cd, 0x12, &[0x00]), (ERROR, vec![MOTOR | 1, 0x10]), "no session 0");
        seek_to(&mut cd, [0x00, 0x05, 0x00]);
        assert_eq!(ask(&mut cd, 0x12, &[0x01]), (ACKNOWLEDGE, vec![MOTOR]));
        assert_eq!(cd.stat(), MOTOR | SEEKING, "the head goes back");
        assert!(cd.advance(SWEEP, made));
        assert_eq!(take(&mut cd), (COMPLETE, vec![MOTOR]));
        assert_eq!(cd.position, PREGAP);
        // A disc of one session has no second: a seek error twice, and the drive is lost.
        assert_eq!(ask(&mut cd, 0x12, &[0x02]), (ACKNOWLEDGE, vec![MOTOR]));
        for _ in 0..2 {
            assert!(cd.advance(SECOND, |_| None));
            assert_eq!(take(&mut cd), (ERROR, vec![MOTOR | SEEK_ERROR, 0x40]));
        }
        assert_eq!(ask(&mut cd, 0x13, &[]), (ERROR, vec![SEEK_ERROR | 1, 0x80]));
        // Not during a play.
        let mut cd = drive();
        assert_eq!(ask(&mut cd, 0x03, &[]).0, ACKNOWLEDGE);
        assert_eq!(ask(&mut cd, 0x12, &[0x01]), (ERROR, vec![MOTOR | PLAYING | 1, 0x80]));
    }

    #[test]
    fn an_invalid_command_answers_40h_and_getq_leaves_its_parameters() {
        let mut cd = drive();
        for command in [0x00, 0x17, 0x20, 0x60] {
            assert_eq!(ask(&mut cd, command, &[0x01]), (ERROR, vec![MOTOR | 1, 0x40]), "command {command:#04x}");
            assert!(cd.parameters.is_empty());
        }
        assert_eq!(ask(&mut cd, 0x1d, &[0x01, 0x02]), (ERROR, vec![MOTOR | 1, 0x40]), "version C0 has no GetQ");
        assert_eq!(cd.parameters, [0x01, 0x02], "left to the next command");
        assert_eq!(ask(&mut cd, 0x0e, &[]), (ACKNOWLEDGE, vec![MOTOR]));
        assert_eq!(cd.mode, 0x01, "Setmode took the first");
    }

    /// The Q of the sector at `at` from 00:00:00 as a `.sub` keeps it, with its checksum: data
    /// track 1, index 1, its place in the track and on the disc.
    fn q(at: u32) -> [u8; 12] {
        let mut q = [0u8; 12];
        q[..3].copy_from_slice(&[0x41, 0x01, 0x01]);
        q[3..6].copy_from_slice(&msf(at - PREGAP));
        q[7..10].copy_from_slice(&msf(at));
        let sum = crate::disc::q_checksum(&q[..10]);
        q[10..].copy_from_slice(&sum);
        q
    }

    /// GetlocP's answer at 00:04:74, a regular sector before those the tests change.
    const BEFORE: [u8; 8] = [0x01, 0x01, 0x00, 0x02, 0x74, 0x00, 0x04, 0x74];

    #[test]
    fn getlocp_keeps_the_answer_before_a_sector_an_sbi_lists() {
        let mut cd = drive();
        // 00:05:00, whose Q the dump says was changed, here its relative address (format 2).
        cd.subchannel = Subchannel::sbi(&[&b"SBI\0"[..], &[0x00, 0x05, 0x00, 2, 0x00, 0x03, 0x01]].concat()).unwrap();
        seek_to(&mut cd, [0x00, 0x04, 0x74]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, BEFORE);
        seek_to(&mut cd, [0x00, 0x05, 0x00]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, BEFORE, "a changed sector leaves the answer of the one before");
        seek_to(&mut cd, [0x00, 0x05, 0x01]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x03, 0x01, 0x00, 0x05, 0x01], "a regular one answers its own address");
    }

    #[test]
    fn getlocp_answers_a_q_a_sub_keeps_and_keeps_it_over_a_wrong_checksum() {
        let mut cd = drive();
        // The image's first sectors: 00:04:74 as it should be, 00:05:00 saying it is 00:05:10,
        // 00:05:01 with a wrong checksum; the rest were not read.
        let mut sub = vec![0u8; 96 * 230];
        let mut put = |at: u32, q: [u8; 12]| {
            let from = (at - PREGAP) as usize * 96 + 12;
            sub[from..from + 12].copy_from_slice(&q);
        };
        put(374, q(374));
        let mut moved = q(375);
        moved[9] = 0x10;
        let sum = crate::disc::q_checksum(&moved[..10]);
        moved[10..].copy_from_slice(&sum);
        put(375, moved);
        let mut wrong = q(376);
        wrong[11] ^= 0x80;
        put(376, wrong);
        cd.subchannel = Subchannel::sub(&sub);
        seek_to(&mut cd, [0x00, 0x04, 0x74]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, BEFORE);
        let kept = [0x01, 0x01, 0x00, 0x03, 0x00, 0x00, 0x05, 0x10];
        seek_to(&mut cd, [0x00, 0x05, 0x00]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, kept, "the Q of a right checksum, as it is");
        seek_to(&mut cd, [0x00, 0x05, 0x01]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, kept, "a wrong checksum leaves the answer before");
        seek_to(&mut cd, [0x00, 0x05, 0x02]);
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x03, 0x02, 0x00, 0x05, 0x02]);
    }

    #[test]
    fn without_a_subchannel_file_getlocp_answers_as_before_and_the_drive_says_so_once() {
        let mut cd = drive();
        cd.subchannel.missing = vec!["disc.sbi".into(), "disc.sub".into()];
        for frame in 0..u8::try_from(PROBES).unwrap() {
            seek_to(&mut cd, [0x00, 0x05, frame]);
            assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x03, frame, 0x00, 0x05, frame]);
            assert_eq!(cd.told, usize::from(frame) + 1 == PROBES, "after {} seeks", frame + 1);
        }
        // A GetlocP after no seek is no probe; the drive said it once.
        assert_eq!(ask(&mut cd, 0x11, &[]).1, [0x01, 0x01, 0x00, 0x03, 0x07, 0x00, 0x05, 0x07]);
        assert!(cd.told && cd.probes.len() == PROBES);
    }

    #[test]
    fn a_drive_without_a_disc_answers_with_an_error() {
        let mut cd = drive();
        cd.disc = false;
        cd.write(1, 0x06);
        assert!(cd.advance(FIRST, |_| None));
        cd.write(0, 1);
        assert_eq!(cd.read(3) & 7, ERROR);
        assert_eq!(cd.read(1), OPEN | 1);
    }
}
