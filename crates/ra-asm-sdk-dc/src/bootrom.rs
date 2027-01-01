//! The boot ROM's system calls, as an interface: where each is reached and the number of each
//! function. The boot ROM leaves a program no kernel; what it leaves is a few words low in main
//! RAM, each holding the address of a routine. A program loads the word and calls what it
//! holds, with the function's number in a register and the arguments in `r4` on.
//!
//! Nothing here calls them: a call is a jump a program's startup code makes. What the disc's
//! boot sector holds is not here either.

/// The word that holds the routine for the console's own information.
pub const SYSTEM_INFO: u32 = 0x8c00_00b0;
/// The word that holds the routine for the font in the boot ROM.
pub const FONT: u32 = 0x8c00_00b4;
/// The word that holds the routine for the flash memory.
pub const FLASH: u32 = 0x8c00_00b8;
/// The word that holds the routine for the drive; `r6` picks between its two sets of functions.
pub const DRIVE: u32 = 0x8c00_00bc;
/// The word that holds the routine that leaves the program.
pub const EXIT: u32 = 0x8c00_00e0;

/// The register a function's number goes in for [`SYSTEM_INFO`], [`FLASH`] and [`DRIVE`].
pub const FUNCTION_REGISTER: u8 = 7;
/// The register a function's number goes in for [`FONT`].
pub const FONT_FUNCTION_REGISTER: u8 = 1;
/// The register that picks the set of [`DRIVE`]'s functions.
pub const DRIVE_SET_REGISTER: u8 = 6;
/// [`DRIVE`]: the set of the drive's own functions.
pub const DRIVE_SET: i32 = 0;
/// [`DRIVE`]: the set of the other functions.
pub const DRIVE_SET_OTHER: i32 = -1;

/// The functions of [`SYSTEM_INFO`].
pub mod system_info {
    /// Prepare the other functions.
    pub const INIT: u32 = 0;
    /// Read one of the icons in the boot ROM.
    pub const ICON: u32 = 2;
    /// The address of the console's eight-byte identity.
    pub const ID: u32 = 3;
}

/// The functions of [`FONT`].
pub mod font {
    /// The address of the font.
    pub const ADDRESS: u32 = 0;
    /// Take the lock on the font; zero when it was free.
    pub const LOCK: u32 = 1;
    /// Give the lock back.
    pub const UNLOCK: u32 = 2;
}

/// The functions of [`FLASH`].
pub mod flash {
    /// Where a partition is and how long.
    pub const INFO: u32 = 0;
    /// Read bytes.
    pub const READ: u32 = 1;
    /// Write bytes: a one can become a zero, and not the other way.
    pub const WRITE: u32 = 2;
    /// Erase a partition to ones.
    pub const ERASE: u32 = 3;
}

/// The functions of [`DRIVE`] in its own set.
pub mod drive {
    /// Queue a command with its parameters; gives a handle.
    pub const SEND_COMMAND: u32 = 0;
    /// What has become of a handle's command.
    pub const CHECK_COMMAND: u32 = 1;
    /// Do a piece of the queued commands' work; to be called again and again.
    pub const RUN: u32 = 2;
    /// Prepare the drive's functions.
    pub const INIT: u32 = 3;
    /// The drive's state and its disc's kind.
    pub const CHECK_DRIVE: u32 = 4;
    /// Give up a handle's command.
    pub const ABORT_COMMAND: u32 = 8;
    /// Reset the drive.
    pub const RESET: u32 = 9;
    /// Read or set the form sectors are read in.
    pub const SECTOR_MODE: u32 = 10;
}

/// The commands [`drive::SEND_COMMAND`] queues.
pub mod drive_command {
    /// Read sectors through the data register.
    pub const READ_PIO: u32 = 16;
    /// Read sectors by DMA.
    pub const READ_DMA: u32 = 17;
    /// Read a table of contents.
    pub const GET_TOC: u32 = 19;
    /// Play audio tracks.
    pub const PLAY: u32 = 20;
    /// Play audio from one sector to another.
    pub const PLAY_SECTORS: u32 = 21;
    /// Pause the audio.
    pub const PAUSE: u32 = 22;
    /// Go on with the audio.
    pub const RELEASE: u32 = 23;
    /// Spin the disc up and read what it is.
    pub const INIT: u32 = 24;
    /// Move the head.
    pub const SEEK: u32 = 27;
    /// Stop the disc.
    pub const STOP: u32 = 32;
    /// Read the subcode.
    pub const GET_SUBCODE: u32 = 33;
    /// Read a session's start.
    pub const GET_SESSION: u32 = 34;
}

/// What [`drive::CHECK_COMMAND`] answers.
pub mod command_state {
    /// The command failed; the error is in the buffer given.
    pub const FAILED: i32 = -1;
    /// There is no such command.
    pub const NONE: i32 = 0;
    /// The command is being worked on.
    pub const RUNNING: i32 = 1;
    /// The command is done.
    pub const DONE: i32 = 2;
    /// The command is a stream that waits for more.
    pub const STREAMING: i32 = 3;
}

/// The argument of [`EXIT`] that goes back to the console's menu.
pub const EXIT_TO_MENU: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map;

    #[test]
    fn the_vectors_are_words_of_ram_below_a_program() {
        for vector in [SYSTEM_INFO, FONT, FLASH, DRIVE, EXIT] {
            assert!((map::p1(map::RAM)..map::BOOT_PROGRAM).contains(&vector));
            assert_eq!(vector % 4, 0);
        }
    }
}
