//! The GameCube's definitions, the lowest layer of its SDK, and the SDK's console over it.
//!
//! The definitions, by the part of the console they belong to:
//!
//! - [`map`]: the memory map and the clocks.
//! - [`gekko`]: the processor's special registers a program sets: the two hardware
//!   implementation registers, the graphics quantization registers and the write-gather pipe.
//! - [`pi`]: the processor interface: the interrupts and the reset.
//! - [`vi`]: the video interface: its registers, a video mode as a table of them, and the
//!   conversion of colours to the external frame buffer's pairs.
//! - [`cp`]: the command processor and the pixel engine: the graphics FIFO's two ends.
//! - [`gx`]: the graphics FIFO's command stream: the loads of the BP, CP and XF registers, with
//!   builders for their words, and the draw commands.
//! - [`dsp`]: the DSP interface: its control, and the DMA that plays samples.
//! - [`ai`]: the audio interface: the disc's stream and the rate of the audio DMA.
//! - [`si`]: the serial interface: the controller ports.
//! - [`exi`]: the external interface: its channels, the clock, a memory card's commands, and the
//!   serial adapter that goes in a card slot.
//! - [`di`]: the disc interface: the drive's registers and a read.
//!
//! The access layer is the functions in the same modules. Each takes a [`bus::Bus`], so the
//! same code reaches the console through [`bus::Mmio`] and a test's memory through
//! `fake::Fake`, which keeps every access for the test to read.
//!
//! [`console::GameCube`] is `ra_asm_sdk::Console` over that layer: memory, time, a frame, the
//! controllers, sound and a log. It has no files.
//!
//! # Nothing here is checked
//!
//! This repository has no GameCube machine to run against, so every address, bit and format in
//! this crate is written from memory of the public descriptions of the hardware, and the tests
//! only hold the code to what it says itself. Treat all of it as unchecked until a machine or a
//! console says otherwise. The parts least sure:
//!
//! - [`pi::reset`]: the two writes that reset the console.
//! - [`vi::NTSC_480I`]: the table is the only video mode; a PAL console is not served.
//! - [`cp::attach_fifo`]: the order of the writes and the two marks.
//! - [`gx`]: the cull codes of the general mode, the copy's trigger word, and the viewport's
//!   and the projection's words.
//! - [`dsp`] and [`ai`]: that the right sample is first in memory, which way the rate bit goes,
//!   and that the audio DMA plays without the DSP's program doing anything.
//! - [`si::read`]: that the error bit of the first input buffer is how an empty port shows.
//! - [`exi`]: a memory card's address bytes and the serial adapter's protocol.
//!
//! The boot ROM, the disc's layout and anything about the protection of a disc are not
//! described here.

#![no_std]
// The console's name is two words run together, which the lint takes for an identifier.
#![allow(clippy::doc_markdown)]

#[cfg(any(test, feature = "fake"))]
extern crate std;

pub mod ai;
pub mod bus;
pub mod console;
pub mod cp;
pub mod di;
pub mod dsp;
pub mod exi;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod gekko;
pub mod gx;
pub mod lock;
pub mod map;
pub mod pi;
pub mod si;
pub mod vi;

pub use console::{Config, GameCube, SoundRing};
