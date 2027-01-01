//! The GD-ROM drive: an ATA device that takes packet commands. Its task file is the set of
//! registers a command is given through; a packet command is 12 bytes sent after the ATA command
//! that announces it. The G1 bus's registers move a read's data by DMA.
//!
//! Only the names and numbers are here, and the reading of the drive's state. The commands that
//! check a disc are not.

use crate::bus::Bus;

/// Read: the status, without putting the drive's interrupt down. Write: the device control.
pub const ALT_STATUS: u32 = 0x005f_7018;
/// The data, 16 bits at a time.
pub const DATA: u32 = 0x005f_7080;
/// Read: the error of the last command. Write: the features of the next.
pub const ERROR_FEATURES: u32 = 0x005f_7084;
/// Read: why the drive interrupts. Write: the sector count.
pub const REASON_COUNT: u32 = 0x005f_7088;
/// Read: the disc's kind and the drive's state. Write: the sector number.
pub const SECTOR: u32 = 0x005f_708c;
/// The low byte of the count of bytes the drive will move next.
pub const BYTE_COUNT_LOW: u32 = 0x005f_7090;
/// The high byte of the count of bytes the drive will move next.
pub const BYTE_COUNT_HIGH: u32 = 0x005f_7094;
/// The drive select.
pub const DRIVE_SELECT: u32 = 0x005f_7098;
/// Read: the status, which puts the drive's interrupt down. Write: the command.
pub const STATUS_COMMAND: u32 = 0x005f_709c;

/// The status register's bits.
pub mod status {
    /// The last command ended in an error.
    pub const CHECK: u8 = 1 << 0;
    /// A correctable error was corrected.
    pub const CORRECTED: u8 = 1 << 2;
    /// The drive wants data moved: the packet, or a command's data.
    pub const DATA_REQUEST: u8 = 1 << 3;
    /// A seek has ended.
    pub const SEEK_DONE: u8 = 1 << 4;
    /// The drive has a fault.
    pub const FAULT: u8 = 1 << 5;
    /// The drive can take an ATA command.
    pub const READY: u8 = 1 << 6;
    /// The drive is busy and the other registers are not to be trusted.
    pub const BUSY: u8 = 1 << 7;
}

/// The bits of the interrupt reason register.
pub mod reason {
    /// The drive waits for a packet command and not for data.
    pub const COMMAND: u8 = 1 << 0;
    /// The data goes from the drive to the console.
    pub const TO_HOST: u8 = 1 << 1;
}

/// `ERROR_FEATURES`, written: the command's data is moved by DMA.
pub const FEATURE_DMA: u8 = 1 << 0;
/// `ALT_STATUS`, written: the drive does not interrupt.
pub const CONTROL_NO_INTERRUPT: u8 = 1 << 1;

/// The ATA commands the drive knows.
pub mod ata {
    /// Nothing, which ends a command in progress.
    pub const NOP: u8 = 0x00;
    /// Reset the drive.
    pub const SOFT_RESET: u8 = 0x08;
    /// Run the drive's self test.
    pub const DIAGNOSTIC: u8 = 0x90;
    /// A packet command follows, 12 bytes through the data register.
    pub const PACKET: u8 = 0xa0;
    /// What are you?
    pub const IDENTIFY: u8 = 0xa1;
    /// Set a feature: the transfer mode.
    pub const SET_FEATURES: u8 = 0xef;
}

/// The bytes of a packet command.
pub const PACKET_BYTES: usize = 12;

/// The packet commands, by the first byte of the packet.
pub mod packet {
    /// Is the drive ready?
    pub const TEST_UNIT: u8 = 0x00;
    /// The drive's state and where the head is.
    pub const REQUEST_STATUS: u8 = 0x10;
    /// Read the drive's settings.
    pub const REQUEST_MODE: u8 = 0x11;
    /// Write the drive's settings.
    pub const SET_MODE: u8 = 0x12;
    /// What went wrong with the last command.
    pub const REQUEST_ERROR: u8 = 0x13;
    /// The table of contents of one of the disc's two areas.
    pub const GET_TOC: u8 = 0x14;
    /// A session's start.
    pub const REQUEST_SESSION: u8 = 0x15;
    /// Open the tray, on a drive that has one.
    pub const OPEN_TRAY: u8 = 0x16;
    /// Play audio.
    pub const PLAY: u8 = 0x20;
    /// Move the head.
    pub const SEEK: u8 = 0x21;
    /// Play audio fast, forward or back.
    pub const SCAN: u8 = 0x22;
    /// Read sectors.
    pub const READ: u8 = 0x30;
    /// Read sectors, the header and the data apart.
    pub const READ_SPLIT: u8 = 0x31;
    /// The subcode of where the head is.
    pub const GET_SUBCODE: u8 = 0x40;
}

/// The drive's state, the low four bits of [`SECTOR`] as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Working on something.
    Busy = 0,
    /// Paused on a track.
    Paused = 1,
    /// Spun up and waiting.
    Standby = 2,
    /// Playing audio.
    Playing = 3,
    /// Moving the head.
    Seeking = 4,
    /// Playing audio fast.
    Scanning = 5,
    /// The lid is open.
    Open = 6,
    /// No disc is in.
    NoDisc = 7,
    /// Reading again after an error.
    Retrying = 8,
    /// Stopped by an error.
    Error = 9,
}

/// The kind of disc, the high four bits of [`SECTOR`] as read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Disc {
    /// An audio CD.
    Audio = 0,
    /// A CD-ROM.
    CdRom = 1,
    /// A CD-ROM with XA sectors.
    CdRomXa = 2,
    /// A CD-i disc.
    CdI = 3,
    /// A GD-ROM.
    GdRom = 8,
}

/// The drive's state and its disc's kind from [`SECTOR`] as read; `None` for a number that
/// names neither.
pub const fn decode(sector: u8) -> (Option<State>, Option<Disc>) {
    let state = match sector & 0xf {
        0 => Some(State::Busy),
        1 => Some(State::Paused),
        2 => Some(State::Standby),
        3 => Some(State::Playing),
        4 => Some(State::Seeking),
        5 => Some(State::Scanning),
        6 => Some(State::Open),
        7 => Some(State::NoDisc),
        8 => Some(State::Retrying),
        9 => Some(State::Error),
        _ => None,
    };
    let disc = match sector >> 4 {
        0 => Some(Disc::Audio),
        1 => Some(Disc::CdRom),
        2 => Some(Disc::CdRomXa),
        3 => Some(Disc::CdI),
        8 => Some(Disc::GdRom),
        _ => None,
    };
    (state, disc)
}

/// The bytes of a sector's data in the form programs are stored in.
pub const SECTOR_BYTES: usize = 2048;
/// The sector a GD-ROM's high-density area starts at.
pub const HIGH_DENSITY_START: u32 = 45_000;
/// What is added to a sector's number for its address on the disc: the two seconds of lead-in.
pub const LEAD_IN: u32 = 150;

/// The G1 bus: the address in main RAM the drive's DMA writes at.
pub const GDSTAR: u32 = 0x005f_7404;
/// The G1 bus: the bytes the drive's DMA moves.
pub const GDLEN: u32 = 0x005f_7408;
/// The G1 bus: the direction, 1 from the drive to main RAM.
pub const GDDIR: u32 = 0x005f_740c;
/// The G1 bus: a one turns the drive's DMA on.
pub const GDEN: u32 = 0x005f_7414;
/// The G1 bus: a one starts the drive's DMA and stays while it runs.
pub const GDST: u32 = 0x005f_7418;
/// The G1 bus: the address the drive's DMA has reached; read only.
pub const GDSTARD: u32 = 0x005f_74f4;
/// The G1 bus: the bytes the drive's DMA has moved; read only.
pub const GDLEND: u32 = 0x005f_74f8;

/// The status, read without putting the drive's interrupt down.
pub fn peek_status(bus: &mut impl Bus) -> u8 {
    bus.read8(ALT_STATUS)
}

/// The drive's state and its disc's kind.
pub fn state(bus: &mut impl Bus) -> (Option<State>, Option<Disc>) {
    decode(bus.read8(SECTOR))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::FakeBus;
    use crate::repo;

    #[test]
    fn the_drive_is_where_the_machine_has_its_blocks() {
        let platform = repo::PLATFORM;
        let (drive, g1) = (repo::block(platform, "gd-rom"), repo::block(platform, "g1"));
        assert!(platform.contains("Block::new(\"gd-rom\", 0x005f_7000, 0x100)"));
        assert!(platform.contains("Block::new(\"g1\", 0x005f_7400, 0x100)"));
        for register in
            [ALT_STATUS, DATA, ERROR_FEATURES, REASON_COUNT, SECTOR, BYTE_COUNT_LOW, BYTE_COUNT_HIGH, DRIVE_SELECT, STATUS_COMMAND]
        {
            assert!((drive..drive + 0x100).contains(&u64::from(register)), "{register:#x}");
        }
        for register in [GDSTAR, GDLEN, GDDIR, GDEN, GDST, GDSTARD, GDLEND] {
            assert!((g1..g1 + 0x100).contains(&u64::from(register)), "{register:#x}");
        }
    }

    #[test]
    fn the_state_and_the_disc_are_the_two_halves_of_one_register() {
        assert_eq!(decode(0x82), (Some(State::Standby), Some(Disc::GdRom)));
        assert_eq!(decode(0x07), (Some(State::NoDisc), Some(Disc::Audio)));
        assert_eq!(decode(0x4f), (None, None));
        let mut bus = FakeBus::new();
        // The machine's drive is empty: its registers read what was written, zero at first.
        assert_eq!(state(&mut bus), (Some(State::Busy), Some(Disc::Audio)));
        bus.set(SECTOR, 0x16);
        bus.set(ALT_STATUS, u32::from(status::READY | status::SEEK_DONE));
        assert_eq!(state(&mut bus), (Some(State::Open), Some(Disc::CdRom)));
        assert_eq!(peek_status(&mut bus), 0x50);
    }
}
