//! The PlayStation's SDK: the console's definitions, a thin access layer over a bus, and
//! [`ra_asm_sdk::Console`] over that bus.
//!
//! This crate says where a register is and what its bits mean, and does the plain things a
//! program needs of each device. It does not need the standard library or an allocator.
//!
//! What is here:
//!
//! - [`map`]: the memory map, the processor's segments, the memory control registers, a
//!   development board's debug ports, and the clocks.
//! - [`irq`]: the interrupt controller.
//! - [`dma`]: the seven DMA channels, with the ordering table's clear and the GPU's list.
//! - [`timer`]: the three root counters.
//! - [`gpu`]: the GPU's two ports, its status, and builders for the words of every `GP0`
//!   drawing packet and `GP1` setting; loads into and copies out of the video memory.
//! - [`spu`]: the sound unit's registers, the transfer into its memory, and its ADPCM, with an
//!   encoder and the decoder a voice is.
//! - [`cdrom`]: the CD-ROM controller's registers, commands, answers and modes; a command and
//!   its answers, and reading sectors.
//! - [`iso`]: the directory records of a data disc.
//! - [`sio`]: the controller port and the serial port, the controller's protocol and the
//!   memory card's; polling a pad, reading and writing a card's sectors.
//! - [`mdec`]: the macroblock decoder's registers and commands.
//! - [`cop0`]: coprocessor 0's registers, the exception vectors and the causes.
//! - [`bios`]: the BIOS's `A0`, `B0` and `C0` tables by number and name.
//! - [`bus`]: how a register is reached. On the console it is a volatile access through the
//!   uncached segment; in a test it is [`fake::Fake`], a small memory that records every
//!   access, or the repository's emulated machine.
//! - [`console`]: [`console::Psx`], the console trait over a bus. Its module says what each
//!   capability is made of and what the console lacks: no threads, no sleep, no palette, files
//!   on the disc only and read only, a log only on a development board.
//!
//! What is not here: the geometry engine (coprocessor 2), the reverb's registers one by one,
//! the memory card's file system, compressed sound sectors and playing sound tracks off the
//! disc, the link cable's protocol, a program's start code and an exception handler. Nothing
//! here deals with a disc's licence check: a disc is read as the drive gives it.
//!
//! # Where the facts are from
//!
//! The referee is the repository's own PlayStation (`ra-asm-platform`), which runs the
//! console's BIOS. `tests/machine.rs` drives its devices through this crate's bus, and checks
//! there the interrupt controller, the root counters, the DMA's ordering table and list, the
//! GPU's commands, status and copies, the sound unit's transfer, voices and ADPCM, the
//! controller's and the memory card's protocol, the CD-ROM controller's commands and reads,
//! the macroblock decoder's commands and status, the memory map, and every part of
//! [`console::Psx`]. The BIOS tables are held against the list in `ra-asm-lift`.
//!
//! Unchecked, written from the public descriptions of the hardware because the machine does
//! not model them or nothing in the repository says them:
//!
//! - all of [`cop0`];
//! - in [`irq`], the serial port's and the light pen's lines;
//! - in [`sio`], [`sio::Status::ACK_LOW`], the receive enable and the two interrupt enables
//!   other than the acknowledge's, and the waiting times of [`sio::Patience::USUAL`];
//! - in [`spu`], [`spu::Status::BUSY`], [`spu::Control::REVERB_ENABLE`], the value of the
//!   transfer control register, and that a write through the port needs the control's transfer
//!   mode set after it (the machine takes the words as they are written);
//! - in [`cdrom`], [`cdrom::Status::BUSY`] and the two status bits about the parameters' room;
//! - in [`mdec`], [`mdec::Status::IN_FULL`];
//! - in [`gpu`], that a load's words can be written without waiting between them, and in
//!   [`console`] the horizontal and vertical ranges a frame is shown with;
//! - in [`console`], that a voice's loop start reads back on the console as it does on the
//!   machine, and the poll counts of [`console::Polls::USUAL`].

#![no_std]
// The console's name is a word of the text, not an item of the code.
#![allow(clippy::doc_markdown)]

/// A set of bits of one register, as a type of its own.
macro_rules! flags {
    ($(#[$meta:meta])* $name:ident: $ty:ty { $($(#[$flag_meta:meta])* $flag:ident = $value:expr;)* }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
        pub struct $name(pub $ty);

        impl $name {
            /// No bit.
            pub const NONE: Self = Self(0);
            $($(#[$flag_meta])* pub const $flag: Self = Self($value);)*

            /// The bits as the register holds them.
            pub const fn bits(self) -> $ty {
                self.0
            }

            /// Whether every bit of `other` is set.
            pub const fn contains(self, other: Self) -> bool {
                self.0 & other.0 == other.0
            }

            /// Whether any bit of `other` is set.
            pub const fn intersects(self, other: Self) -> bool {
                self.0 & other.0 != 0
            }

            /// These bits and `other`'s.
            #[must_use]
            pub const fn with(self, other: Self) -> Self {
                Self(self.0 | other.0)
            }

            /// These bits less `other`'s.
            #[must_use]
            pub const fn without(self, other: Self) -> Self {
                Self(self.0 & !other.0)
            }
        }

        impl core::ops::BitOr for $name {
            type Output = Self;

            fn bitor(self, other: Self) -> Self {
                self.with(other)
            }
        }

        impl core::ops::BitAnd for $name {
            type Output = Self;

            fn bitand(self, other: Self) -> Self {
                Self(self.0 & other.0)
            }
        }
    };
}

pub mod bios;
pub mod bus;
pub mod cdrom;
pub mod console;
pub mod cop0;
pub mod dma;
pub mod fake;
pub mod gpu;
pub mod irq;
pub mod iso;
pub mod map;
pub mod mdec;
pub mod sio;
pub mod spu;
pub mod timer;

pub use console::{Config, Polls, Psx, System};
