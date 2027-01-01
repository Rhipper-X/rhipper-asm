//! The Dreamcast's definitions, and the lowest layer of its SDK: one place for every address,
//! register, bit and structure of the console, which both the emulated machine and a program
//! built for the real one use, so neither keeps its own copy.
//!
//! The definitions, by the part of the console they belong to:
//!
//! - [`map`]: the memory map, the SH-4's five areas and what is where in them.
//! - [`sh4`]: the processor's own modules: the cache and the store queues, the interrupt
//!   controller, the timers, the serial port, the DMA controller, and the event codes and vectors.
//! - [`sysbus`]: the system bus controller of Holly: the interrupt registers and their lines.
//! - [`pvr`]: the video chip's core registers and the video modes as data.
//! - [`ta`]: the tile accelerator's command words as a typed encoder, and its lists.
//! - [`aica`]: the sound chip's registers, the reset of its ARM, and the real-time clock.
//! - [`maple`]: the Maple bus: its registers, frames, commands, the controller and the memory unit.
//! - [`gdrom`]: the GD-ROM drive's task file and its packet commands.
//! - [`bootrom`]: the boot ROM's system calls, by vector and function number.
//!
//! The access layer is the functions in the same modules. Each takes a [`bus::Bus`], so the same
//! code writes the console's registers through [`bus::Mmio`] and a test's through
//! [`bus::FakeBus`], which keeps every access for the test to read.
//!
//! A register's address here is its physical address, or its `P4` address for one of the SH-4's
//! own. [`bus::Mmio`] reaches a physical address through `P2`, uncached.
//!
//! Everything is written from public hardware documentation and from this repository's own
//! emulated machine. The contents of a disc's boot sector, and anything about the protection of
//! a disc or a region, are not here.

#![no_std]

#[cfg(test)]
extern crate std;

pub mod aica;
pub mod bootrom;
pub mod bus;
pub mod gdrom;
pub mod map;
pub mod maple;
pub mod pvr;
pub mod sh4;
pub mod sysbus;
pub mod ta;

#[cfg(test)]
mod repo;
