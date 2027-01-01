//! The CD-ROM controller: four byte-wide registers behind an index. A command goes in with its
//! parameters; each answer comes back as a numbered interrupt with its bytes, one at a time as
//! the program acknowledges them. A read delivers a sector an interrupt, which the program
//! takes from the data port or by DMA.
//!
//! The functions here poll the controller's own interrupt flags; they do not need its line let
//! through the interrupt controller.

use crate::bus::Bus;
use crate::map::CDROM;

/// The index, when written; the status, when read.
pub const INDEX: u32 = CDROM;
/// With index 0, a write is a command. A read is the next byte of the answer.
pub const COMMAND: u32 = CDROM + 1;
/// A read is the next byte of the answer, whatever the index.
pub const RESPONSE: u32 = CDROM + 1;
/// With index 0, a write is a parameter of the next command.
pub const PARAMETER: u32 = CDROM + 2;
/// A read is the next byte of the sector, whatever the index.
pub const DATA: u32 = CDROM + 2;
/// With index 1, a write sets the interrupts that raise the controller's line.
pub const INTERRUPT_ENABLE: u32 = CDROM + 2;
/// With index 0, a write asks for the sector's data ([`REQUEST_DATA`]) or drops it (zero).
pub const REQUEST: u32 = CDROM + 3;
/// With index 1: a read is the interrupt that waits, in its low three bits; a write lowers the
/// bits written as one, and [`FLAG_CLEAR_PARAMETERS`] empties the parameters.
pub const INTERRUPT_FLAG: u32 = CDROM + 3;

/// The bit of [`REQUEST`] that puts the sector read last into the data port.
pub const REQUEST_DATA: u8 = 0x80;
/// The bits of [`INTERRUPT_FLAG`] that hold the interrupt's number.
pub const FLAG_INTERRUPT: u8 = 0x07;
/// A write of these to [`INTERRUPT_FLAG`] acknowledges whatever waits.
pub const FLAG_ACKNOWLEDGE: u8 = 0x1f;
/// The bit of a write to [`INTERRUPT_FLAG`] that empties the parameters.
pub const FLAG_CLEAR_PARAMETERS: u8 = 0x40;

flags! {
    /// The status register.
    Status: u8 {
        /// The index: two bits.
        INDEX = 3;
        /// No parameter waits.
        PARAMETERS_EMPTY = 1 << 3;
        /// There is room for a parameter.
        PARAMETERS_ROOM = 1 << 4;
        /// The answer has bytes to read.
        RESPONSE_READY = 1 << 5;
        /// The data port has bytes to read.
        DATA_READY = 1 << 6;
        /// A command is being taken.
        BUSY = 1 << 7;
    }
}

/// The answers, by their interrupt's number.
pub mod interrupt {
    /// A sector is ready.
    pub const DATA_READY: u8 = 1;
    /// A command's second answer: it is done.
    pub const COMPLETE: u8 = 2;
    /// A command's first answer: it was taken.
    pub const ACKNOWLEDGE: u8 = 3;
    /// A play reached the end of the disc.
    pub const DATA_END: u8 = 4;
    /// The command failed: the status byte, then the reason.
    pub const ERROR: u8 = 5;
}

/// The commands.
pub mod command {
    /// Answers the drive's status byte.
    pub const GETSTAT: u8 = 0x01;
    /// Sets where the next read, play or seek starts: minutes, seconds and frames in BCD.
    pub const SETLOC: u8 = 0x02;
    /// Plays sound from a track or from where the head is.
    pub const PLAY: u8 = 0x03;
    /// Searches a play ahead.
    pub const FORWARD: u8 = 0x04;
    /// Searches a play back.
    pub const BACKWARD: u8 = 0x05;
    /// Reads sectors, one an interrupt, until a pause.
    pub const READN: u8 = 0x06;
    /// Starts the motor.
    pub const MOTOR_ON: u8 = 0x07;
    /// Stops the motor.
    pub const STOP: u8 = 0x08;
    /// Ends a read or a play.
    pub const PAUSE: u8 = 0x09;
    /// Sets the drive up: the mode to its start value, the head to the first track.
    pub const INIT: u8 = 0x0a;
    /// Mutes the drive's sound.
    pub const MUTE: u8 = 0x0b;
    /// Lets the drive's sound through.
    pub const DEMUTE: u8 = 0x0c;
    /// Sets the file and the channel of the compressed sound sectors that play.
    pub const SETFILTER: u8 = 0x0d;
    /// Sets the mode byte: the `MODE_*` bits.
    pub const SETMODE: u8 = 0x0e;
    /// Answers the mode and the filter.
    pub const GETPARAM: u8 = 0x0f;
    /// Answers the header of the data sector read last.
    pub const GETLOCL: u8 = 0x10;
    /// Answers the track, the index and where the head is.
    pub const GETLOCP: u8 = 0x11;
    /// Goes to a session's start.
    pub const SETSESSION: u8 = 0x12;
    /// Answers the first and the last track's numbers.
    pub const GETTN: u8 = 0x13;
    /// Answers where a track starts.
    pub const GETTD: u8 = 0x14;
    /// Seeks as for data, and reads the header where the head lands.
    pub const SEEKL: u8 = 0x15;
    /// Seeks as for sound.
    pub const SEEKP: u8 = 0x16;
    /// The controller's tests, by the first parameter; `20` answers its version.
    pub const TEST: u8 = 0x19;
    /// Answers what the disc is.
    pub const GETID: u8 = 0x1a;
    /// Reads sectors as [`READN`] does, without trying a bad one again.
    pub const READS: u8 = 0x1b;
    /// Reads the table of contents again.
    pub const READTOC: u8 = 0x1e;
}

/// The bits of the drive's status byte, the first byte of most answers.
pub mod stat {
    /// The command failed.
    pub const ERROR: u8 = 0x01;
    /// The motor runs.
    pub const MOTOR: u8 = 0x02;
    /// A seek failed.
    pub const SEEK_ERROR: u8 = 0x04;
    /// The lid is or was open, or there is no disc.
    pub const OPEN: u8 = 0x10;
    /// A read is going.
    pub const READING: u8 = 0x20;
    /// The head is seeking.
    pub const SEEKING: u8 = 0x40;
    /// Sound is playing.
    pub const PLAYING: u8 = 0x80;
}

/// The bits of the mode byte.
pub mod mode {
    /// Sound tracks play.
    pub const CDDA: u8 = 0x01;
    /// A play ends at its track's end.
    pub const AUTO_PAUSE: u8 = 0x02;
    /// A play reports where it is.
    pub const REPORT: u8 = 0x04;
    /// Only the compressed sound sectors of the filter's file and channel play.
    pub const FILTER: u8 = 0x08;
    /// The data is the whole sector past its sync, 2340 bytes; clear, its 2048 bytes of user data.
    pub const WHOLE_SECTOR: u8 = 0x20;
    /// The compressed sound sectors of a data track play.
    pub const XA: u8 = 0x40;
    /// The drive turns at double speed.
    pub const DOUBLE_SPEED: u8 = 0x80;
}

/// The reasons an [`interrupt::ERROR`] gives in its second byte.
pub mod error {
    /// The sector could not be read.
    pub const READ: u8 = 0x04;
    /// The lid was opened.
    pub const LID_OPENED: u8 = 0x08;
    /// A parameter is wrong.
    pub const PARAMETER: u8 = 0x10;
    /// No such command.
    pub const COMMAND: u8 = 0x40;
    /// The drive cannot do it now: no disc, or the wrong moment.
    pub const NOT_READY: u8 = 0x80;
}

/// The bytes of a sector's user data.
pub const SECTOR: usize = 2048;
/// The sectors before the program area: a disc's sector 0 is at 00:02:00.
pub const PREGAP: u32 = 150;
/// The sectors a second of a disc holds.
pub const SECTORS_A_SECOND: u32 = 75;

/// A number of 0 to 99 in BCD.
pub const fn to_bcd(value: u32) -> u8 {
    (((value / 10) << 4) | (value % 10)) as u8
}

/// The minutes, seconds and frames of sector `lba` of the program area, in BCD, as
/// [`command::SETLOC`] takes them.
pub const fn msf(lba: u32) -> [u8; 3] {
    let at = lba + PREGAP;
    [to_bcd(at / (60 * SECTORS_A_SECOND)), to_bcd(at / SECTORS_A_SECOND % 60), to_bcd(at % SECTORS_A_SECOND)]
}

/// An answer: its interrupt's number and its bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Answer {
    /// The interrupt's number, one of [`interrupt`]'s.
    pub interrupt: u8,
    /// The bytes; `len` of them count.
    pub bytes: [u8; 16],
    /// How many bytes the answer has.
    pub len: usize,
}

impl Answer {
    /// The answer's bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Why a command or a read did not go through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// No answer came within the polls the caller allowed.
    Silent,
    /// The controller answered with an error: the drive's status byte and the reason, one of
    /// [`error`]'s.
    Refused(u8, u8),
}

/// The controller's status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read8(INDEX))
}

/// Sends `command` with its parameters. The answer is taken with [`answer`].
pub fn send(bus: &mut impl Bus, command: u8, parameters: &[u8]) {
    bus.write8(INDEX, 0);
    for &parameter in parameters {
        bus.write8(PARAMETER, parameter);
    }
    bus.write8(COMMAND, command);
}

/// Waits for the next answer, for at most `limit` polls of the interrupt flag, takes its bytes
/// and acknowledges it.
pub fn answer(bus: &mut impl Bus, limit: u32) -> Result<Answer, Failure> {
    bus.write8(INDEX, 1);
    let mut interrupt = 0;
    for _ in 0..limit {
        interrupt = bus.read8(INTERRUPT_FLAG) & FLAG_INTERRUPT;
        if interrupt != 0 {
            break;
        }
    }
    if interrupt == 0 {
        return Err(Failure::Silent);
    }
    let mut taken = Answer { interrupt, bytes: [0; 16], len: 0 };
    while taken.len < taken.bytes.len() && status(bus).contains(Status::RESPONSE_READY) {
        taken.bytes[taken.len] = bus.read8(RESPONSE);
        taken.len += 1;
    }
    // A sector's data is asked for before its interrupt is acknowledged, so it stays.
    if interrupt != interrupt::DATA_READY {
        acknowledge(bus);
    }
    if interrupt == interrupt::ERROR {
        return Err(Failure::Refused(taken.bytes[0], taken.bytes[1]));
    }
    Ok(taken)
}

/// Acknowledges the interrupt that waits.
pub fn acknowledge(bus: &mut impl Bus) {
    bus.write8(INDEX, 1);
    bus.write8(INTERRUPT_FLAG, FLAG_ACKNOWLEDGE);
}

/// Sends `command` and waits for its first answer.
pub fn ask(bus: &mut impl Bus, command: u8, parameters: &[u8], limit: u32) -> Result<Answer, Failure> {
    send(bus, command, parameters);
    answer(bus, limit)
}

/// Sends a command that answers twice, and waits for the second answer: [`command::INIT`],
/// [`command::PAUSE`], a seek.
pub fn complete(bus: &mut impl Bus, command: u8, parameters: &[u8], limit: u32) -> Result<Answer, Failure> {
    send(bus, command, parameters);
    loop {
        let taken = answer(bus, limit)?;
        match taken.interrupt {
            interrupt::COMPLETE => return Ok(taken),
            // A sector that was under way when a pause went in.
            interrupt::DATA_READY => acknowledge(bus),
            _ => {}
        }
    }
}

/// Sets the drive up and lets its sound through.
pub fn init(bus: &mut impl Bus, limit: u32) -> Result<(), Failure> {
    // Whatever an earlier program left waiting is dropped.
    bus.write8(INDEX, 1);
    bus.write8(INTERRUPT_FLAG, FLAG_ACKNOWLEDGE | FLAG_CLEAR_PARAMETERS);
    bus.write8(INDEX, 0);
    bus.write8(REQUEST, 0);
    complete(bus, command::INIT, &[], limit)?;
    ask(bus, command::DEMUTE, &[], limit)?;
    Ok(())
}

/// Reads the user data of whole sectors from `lba` of the program area on into `into`, whose
/// length is a multiple of [`SECTOR`], at double speed, and pauses the drive. `limit` is the
/// polls each answer may take; a seek across the disc takes about a second.
pub fn read(bus: &mut impl Bus, lba: u32, into: &mut [u8], limit: u32) -> Result<(), Failure> {
    if into.is_empty() {
        return Ok(());
    }
    ask(bus, command::SETMODE, &[mode::DOUBLE_SPEED], limit)?;
    ask(bus, command::SETLOC, &msf(lba), limit)?;
    ask(bus, command::READN, &[], limit)?;
    let mut failed = None;
    for sector in into.chunks_mut(SECTOR) {
        match answer(bus, limit) {
            Ok(taken) if taken.interrupt == interrupt::DATA_READY => {}
            Ok(_) => {
                failed = Some(Failure::Silent);
                break;
            }
            Err(failure) => {
                failed = Some(failure);
                break;
            }
        }
        bus.write8(INDEX, 0);
        bus.write8(REQUEST, 0);
        bus.write8(REQUEST, REQUEST_DATA);
        for byte in sector.iter_mut() {
            *byte = bus.read8(DATA);
        }
        bus.write8(REQUEST, 0);
        acknowledge(bus);
    }
    let paused = complete(bus, command::PAUSE, &[], limit).map(|_| ());
    match failed {
        Some(failure) => Err(failure),
        None => paused,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn a_sector_s_place_is_its_time_on_the_disc_in_bcd() {
        assert_eq!(msf(0), [0x00, 0x02, 0x00]);
        assert_eq!(msf(16), [0x00, 0x02, 0x16]);
        assert_eq!(msf(75 * 60 * 10 - 150 + 74), [0x10, 0x00, 0x74]);
    }

    #[test]
    fn a_command_goes_in_after_its_parameters_and_its_answer_is_acknowledged() {
        let mut bus = Fake::new();
        bus.reply(INTERRUPT_FLAG, 0xe0);
        bus.reply(INTERRUPT_FLAG, 0xe3);
        bus.reply(INDEX, 0x39);
        bus.reply(RESPONSE, 0x02);
        bus.set(INDEX, 0x19);
        let taken = ask(&mut bus, command::SETLOC, &[0x00, 0x02, 0x16], 8).unwrap();
        assert_eq!((taken.interrupt, taken.bytes()), (interrupt::ACKNOWLEDGE, &[0x02][..]));
        assert!(bus.wrote(&[
            (INDEX, 0),
            (PARAMETER, 0x00),
            (PARAMETER, 0x02),
            (PARAMETER, 0x16),
            (COMMAND, 0x02),
            (INDEX, 1),
            (INDEX, 1),
            (INTERRUPT_FLAG, 0x1f),
        ]));
        // The fake keeps the acknowledge in the flag's cell; a drive that says nothing reads as none.
        bus.set(INTERRUPT_FLAG, 0xe0);
        assert_eq!(ask(&mut bus, command::GETSTAT, &[], 4), Err(Failure::Silent));
        bus.reply(INTERRUPT_FLAG, 5);
        bus.reply(INDEX, 0x39);
        bus.reply(INDEX, 0x39);
        bus.reply(RESPONSE, 0x11);
        bus.reply(RESPONSE, 0x80);
        assert_eq!(ask(&mut bus, command::READN, &[], 4), Err(Failure::Refused(0x11, error::NOT_READY)));
    }
}
