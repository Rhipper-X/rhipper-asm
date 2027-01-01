//! The Saturn's definitions, the lowest layer of its SDK, and the SDK's console over it.
//!
//! The definitions, by the part of the console they belong to:
//!
//! - [`map`]: the memory map and the system clocks.
//! - [`sh2`]: the registers inside each of the two SH-2s: the serial port, the free-running
//!   timer, the interrupt controller, the divider, the DMA controller and the cache register;
//!   and how the two processors call each other.
//! - [`scu`]: the system control unit: the interrupts, its DMA, its timers and its DSP's ports.
//! - [`smpc`]: the system manager: its commands, the controllers' data and the clock.
//! - [`vdp1`]: the first video chip: its registers, and its command tables as a typed builder.
//! - [`vdp2`]: the second video chip: its registers, with builders for the screens, the cycle
//!   patterns, the priorities and the colour memory.
//! - [`scsp`]: the sound chip: a slot's registers, the common ones, and the 68000's memory.
//! - [`cd`]: the CD block: its registers and its commands as four words each.
//!
//! The access layer is the functions in the same modules. Each takes a [`bus::Bus`], so the
//! same code writes the console's registers through [`bus::Mmio`] and a test's through
//! `fake::Fake`, which keeps every access for the test to read.
//!
//! [`console::Saturn`] is `ra_asm_sdk::Console` over that layer: memory, time, a frame, the
//! controllers, sound and a log. It has no files: reading a disc through the CD block is not
//! done here.
//!
//! # Nothing here is checked
//!
//! This repository has no Saturn machine to run against, so every address, bit and format in
//! this crate is written from memory of the public descriptions of the hardware, and the tests
//! only hold the code to what it says itself. Treat all of it as unchecked until a machine or a
//! console says otherwise. The parts least sure:
//!
//! - [`smpc::read_ports`]: that the answer is ready when the busy flag clears, that the command
//!   may be given at any time of the frame, and the break request; the order of an analog
//!   controller's four bytes in [`smpc::ports`].
//! - [`vdp2::show_bitmap`]: the cycle patterns a bitmap needs, and that the zoom registers are
//!   the two after each scroll pair.
//! - [`scsp`]: the pan values, whether a loop's end is the last sample or one past it, the
//!   monitor register's report of a slot's place, and that the slots play with the 68000 held
//!   in reset.
//! - [`scu`]: the interrupt levels, the DMA status bits and the DSP control port's bits.
//! - [`cd`]: every command's words beyond its number.
//! - [`console`]: the 59.826 frames a second of an NTSC console, and the PAL system clocks.
//! - [`map::BACKUP_RAM`] is only an address: how its bytes are laid out is not described.
//!
//! What the boot ROM does, including what it has the slave processor do once released, is not
//! described here. Neither is anything about the protection of a disc.

#![no_std]

#[cfg(any(test, feature = "fake"))]
extern crate std;

pub mod bus;
pub mod cd;
pub mod console;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod lock;
pub mod map;
pub mod scsp;
pub mod scu;
pub mod sh2;
pub mod smpc;
pub mod vdp1;
pub mod vdp2;

pub use console::{Config, Saturn, SoundRing};
