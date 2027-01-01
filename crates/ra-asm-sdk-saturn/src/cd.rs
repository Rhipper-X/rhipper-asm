//! The CD block: a processor of its own that runs the drive, keeps the sectors it reads in 200
//! buffers, sorts them through filters, and knows the disc's file system. The main processor
//! talks to it through four command registers of 16 bits and a data port.
//!
//! A command goes in like this: clear the command-done flag, write the four registers, wait
//! for the flag, and read the four registers back as the answer. [`execute`] does that; the
//! functions around it make the four words of the commonest commands.
//!
//! A place on the disc is a frame address: the sector's number counted from the start of the
//! disc, 150 more than its logical block number.

use crate::bus::{Bus, Stuck, wait16};
use crate::map::CD_BLOCK;

/// The data port, 16 bits at a time.
pub const DATA: u32 = CD_BLOCK;
/// The interrupt flags; a write of zero to a bit clears it.
pub const HIRQ: u32 = CD_BLOCK + 0x08;
/// The mask of the interrupt flags.
pub const HIRQ_MASK: u32 = CD_BLOCK + 0x0c;
/// The first command register; the other three follow, four bytes apart.
pub const CR1: u32 = CD_BLOCK + 0x18;

/// The flags: the command is done and its answer is there.
pub const HIRQ_CMOK: u16 = 1 << 0;
/// The flags: the data port is ready.
pub const HIRQ_DRDY: u16 = 1 << 1;
/// The flags: a sector was read.
pub const HIRQ_CSCT: u16 = 1 << 2;
/// The flags: the buffers are full.
pub const HIRQ_BFUL: u16 = 1 << 3;
/// The flags: the play came to its end.
pub const HIRQ_PEND: u16 = 1 << 4;
/// The flags: the disc was changed.
pub const HIRQ_DCHG: u16 = 1 << 5;
/// The flags: the selector's work is done.
pub const HIRQ_ESEL: u16 = 1 << 6;
/// The flags: the host's data transfer is done.
pub const HIRQ_EHST: u16 = 1 << 7;
/// The flags: a copy or a move is done.
pub const HIRQ_ECPY: u16 = 1 << 8;
/// The flags: the file system's work is done.
pub const HIRQ_EFLS: u16 = 1 << 9;
/// The flags: the subcode was updated.
pub const HIRQ_SCDQ: u16 = 1 << 10;

/// The drive's status, the low four bits of the first answer register's high byte.
pub mod status {
    /// Busy.
    pub const BUSY: u8 = 0x00;
    /// Paused.
    pub const PAUSE: u8 = 0x01;
    /// Stopped, the disc not turning.
    pub const STANDBY: u8 = 0x02;
    /// Playing or reading.
    pub const PLAY: u8 = 0x03;
    /// Seeking.
    pub const SEEK: u8 = 0x04;
    /// Scanning.
    pub const SCAN: u8 = 0x05;
    /// The lid is open.
    pub const OPEN: u8 = 0x06;
    /// No disc.
    pub const NO_DISC: u8 = 0x07;
    /// Reading again after an error.
    pub const RETRY: u8 = 0x08;
    /// A read error.
    pub const ERROR: u8 = 0x09;
    /// A fault the drive does not recover from.
    pub const FATAL: u8 = 0x0a;
    /// The whole high byte when the command was refused.
    pub const REJECT: u8 = 0xff;
}

/// The four words of a command, or of its answer.
pub type Words = [u16; 4];

/// The drive's status in an answer.
pub const fn drive_status(answer: &Words) -> u8 {
    let high = (answer[0] >> 8) as u8;
    if high == status::REJECT { high } else { high & 0x0f }
}

/// Runs a command: the answer, or the flag register when the block did not finish within
/// `limit` reads of it.
pub fn execute(bus: &mut impl Bus, command: &Words, limit: u32) -> Result<Words, Stuck> {
    bus.write16(HIRQ, !HIRQ_CMOK);
    for (i, word) in command.iter().enumerate() {
        bus.write16(CR1 + 4 * i as u32, *word);
    }
    wait16(bus, HIRQ, HIRQ_CMOK, HIRQ_CMOK, limit)?;
    let mut answer = [0; 4];
    for (i, word) in answer.iter_mut().enumerate() {
        *word = bus.read16(CR1 + 4 * i as u32);
    }
    Ok(answer)
}

/// Reads `words` from the data port.
pub fn read_data(bus: &mut impl Bus, words: &mut [u16]) {
    for word in words {
        *word = bus.read16(DATA);
    }
}

/// The command that asks for the drive's status and where it is.
pub const fn get_status() -> Words {
    [0x0000, 0, 0, 0]
}

/// The command that asks for the block's versions.
pub const fn get_hardware_info() -> Words {
    [0x0100, 0, 0, 0]
}

/// The command that puts the table of contents at the data port: 102 entries of four bytes.
pub const fn get_toc() -> Words {
    [0x0200, 0, 0, 0]
}

/// The command that ends a transfer through the data port.
pub const fn end_data_transfer() -> Words {
    [0x0600, 0, 0, 0]
}

/// The mark of a frame address in a play command; without it the number is a track.
pub const FRAME_ADDRESS: u32 = 0x80_0000;

/// The command that reads `sectors` sectors from frame address `start` into the buffers, through
/// whatever filter the drive is connected to.
pub const fn play(start: u32, sectors: u32) -> Words {
    let (from, count) = (FRAME_ADDRESS | start & 0x7f_ffff, FRAME_ADDRESS | sectors & 0x7f_ffff);
    [0x1000 | (from >> 16) as u16, from as u16, (count >> 16) as u16, count as u16]
}

/// The command that moves the pickup to frame address `at` and pauses there.
pub const fn seek(at: u32) -> Words {
    let at = FRAME_ADDRESS | at & 0x7f_ffff;
    [0x1100 | (at >> 16) as u16, at as u16, 0, 0]
}

/// The command that connects the drive to filter `filter`, 0 to 23; 0xff connects it to none.
pub const fn set_device_connection(filter: u8) -> Words {
    [0x3000, 0, (filter as u16) << 8, 0]
}

/// The command that resets the selector: with `flags` zero it empties buffer `buffer` alone;
/// the bits of `flags` pick what is reset for every buffer and filter instead.
pub const fn reset_selector(flags: u8, buffer: u8) -> Words {
    [0x4800 | flags as u16, 0, (buffer as u16) << 8, 0]
}

/// The sector length: the 2048 bytes of data.
pub const LENGTH_2048: u8 = 0;
/// The sector length: the whole 2352 bytes.
pub const LENGTH_2352: u8 = 3;

/// The command that sets how much of a sector the data port gives and takes.
pub const fn set_sector_length(get: u8, put: u8) -> Words {
    [0x6000 | get as u16, (put as u16) << 8, 0, 0]
}

/// The command that asks how many sectors buffer `buffer` holds; the count is the answer's
/// last word.
pub const fn get_sector_number(buffer: u8) -> Words {
    [0x5100, 0, (buffer as u16) << 8, 0]
}

/// The command that puts `count` sectors of buffer `buffer`, from its sector `first` on, at the
/// data port.
pub const fn get_sector_data(buffer: u8, first: u16, count: u16) -> Words {
    [0x6100, first, (buffer as u16) << 8, count]
}

/// The command that drops `count` sectors of buffer `buffer` from its sector `first` on.
pub const fn delete_sector_data(buffer: u8, first: u16, count: u16) -> Words {
    [0x6200, first, (buffer as u16) << 8, count]
}

/// The command that puts sectors at the data port as [`get_sector_data`] does and drops them
/// once they are read.
pub const fn get_then_delete_sector_data(buffer: u8, first: u16, count: u16) -> Words {
    [0x6300, first, (buffer as u16) << 8, count]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16};

    #[test]
    fn a_command_clears_the_flag_writes_four_words_and_reads_four_back() {
        let mut bus = Fake::new();
        bus.reply(HIRQ, 0);
        bus.reply(HIRQ, 1);
        bus.reply(CR1, 0x0100);
        bus.reply(CR1 + 4, 0x4101);
        bus.reply(CR1 + 8, 0x0100);
        bus.reply(CR1 + 12, 0x0096);
        let answer = execute(&mut bus, &play(150, 16), 8).unwrap();
        assert_eq!(answer, [0x0100, 0x4101, 0x0100, 0x0096]);
        assert_eq!(drive_status(&answer), status::PAUSE);
        assert!(bus.wrote(&[
            w16(0x0589_0008, 0xfffe),
            w16(0x0589_0018, 0x1080),
            w16(0x0589_001c, 0x0096),
            w16(0x0589_0020, 0x0080),
            w16(0x0589_0024, 0x0010),
        ]));
        assert_eq!(bus.reads(HIRQ), 2);
        assert_eq!(execute(&mut bus, &get_status(), 4).map_err(|stuck| stuck.register), Err(HIRQ), "the block never answers");
        assert_eq!(drive_status(&[0xff00, 0, 0, 0]), status::REJECT);
        assert_eq!(drive_status(&[0x2300, 0, 0, 0]), status::PLAY, "the periodic answer's mark is not the status");
    }

    #[test]
    fn the_commands_are_their_four_words() {
        assert_eq!(get_status(), [0, 0, 0, 0]);
        assert_eq!(get_hardware_info(), [0x0100, 0, 0, 0]);
        assert_eq!(get_toc(), [0x0200, 0, 0, 0]);
        assert_eq!(end_data_transfer(), [0x0600, 0, 0, 0]);
        assert_eq!(play(0x01_2345, 0x10_0000), [0x1081, 0x2345, 0x0090, 0x0000]);
        assert_eq!(seek(150), [0x1180, 0x0096, 0, 0]);
        assert_eq!(set_device_connection(3), [0x3000, 0, 0x0300, 0]);
        assert_eq!(reset_selector(0xfc, 0), [0x48fc, 0, 0, 0]);
        assert_eq!(reset_selector(0, 5), [0x4800, 0, 0x0500, 0]);
        assert_eq!(set_sector_length(LENGTH_2048, LENGTH_2352), [0x6000, 0x0300, 0, 0]);
        assert_eq!(get_sector_number(2), [0x5100, 0, 0x0200, 0]);
        assert_eq!(get_sector_data(1, 2, 3), [0x6100, 2, 0x0100, 3]);
        assert_eq!(delete_sector_data(1, 0, 0xffff), [0x6200, 0, 0x0100, 0xffff]);
        assert_eq!(get_then_delete_sector_data(0, 0, 1), [0x6300, 0, 0, 1]);
    }

    #[test]
    fn the_data_port_is_read_a_word_at_a_time() {
        let mut bus = Fake::new();
        bus.reply(DATA, 0x4344);
        bus.reply(DATA, 0x3030);
        let mut words = [0; 2];
        read_data(&mut bus, &mut words);
        assert_eq!(words, [0x4344, 0x3030]);
    }
}
