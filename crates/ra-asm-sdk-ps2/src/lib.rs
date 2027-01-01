//! The `PlayStation 2`'s definitions, the lowest layer of its SDK, and the SDK's console over them.
//!
//! This crate says where a register is and what its bits mean, builds the packets the console's
//! devices take, and implements [`ra_asm_sdk::Console`] for the console. It does not need the
//! standard library or an allocator. It does use atomic words, which on this console of one
//! processor the compiler must provide.
//!
//! What is here:
//!
//! - [`map`]: the Emotion Engine's memory map, the FIFOs, the serial port and the clocks.
//! - [`intc`] and [`timer`]: the interrupt controller and the four timers.
//! - [`dma`]: the DMA controller, its channels, and the tags of a source chain.
//! - [`gif`]: the GIF's registers, its tags and the packed forms of a register, with builders.
//! - [`gs`]: the Graphics Synthesizer's privileged and general registers, its pixel formats, and
//!   builders for the values that go in the registers.
//! - [`vif`]: the vector units' interfaces and the codes of their stream.
//! - [`ipu`]: the image unit's registers and commands.
//! - [`sif`]: the link to the I/O processor: its registers, that processor's DMA tag, and the
//!   command and remote-call packets.
//! - [`kernel`]: the EE kernel's system calls by number and name, the records they read, and
//!   typed calls over a [`kernel::Kernel`], which is the `syscall` instruction and nothing else.
//! - [`iop`]: the I/O processor's side: its map, interrupts, DMA channels and counters, the
//!   sound processor, the disc drive, and the port of the controllers and memory cards.
//! - [`bus`]: how a register is reached, in widths of 8 to 128 bits. On the console it is a
//!   volatile access; in a test it is [`fake::Fake`], a small memory that records every access.
//! - [`console`]: [`console::Ps2`], the SDK's console: memory, time, threads, a frame, the log.
//!
//! What is not here: files, sound and controllers in the console (they answer
//! [`ra_asm_sdk::Error::Unsupported`]), since nothing here speaks to the I/O processor's modules;
//! the vector units' instructions; the macros a program would draw with; and the stub that makes
//! the `syscall` instruction, which is the program's to give as its [`kernel::Kernel`].
//!
//! The referee for the facts is this repository's own machine of the console, which runs the
//! console's real boot ROM. The tests hold the builders to the words that machine's tests feed
//! it, feed this crate's packets and register writes to its Graphics Synthesizer, and hold the
//! kernel's numbers to the lift's table.
//!
//! Unchecked, which means written from the public descriptions of the hardware and not held
//! against that machine: everything each module's own doc marks so, and in sum
//!
//! - the layouts of the SIF's command and remote-call packets, its transfer record and its flag
//!   bits, which are the two kernels' software and not hardware;
//! - the serial port's status register, and the place of the picture on a television;
//! - the registers and bits the machine keeps without acting on them: the GIF's tag registers,
//!   the DMA controller's ring buffer and stall registers, the timers' gates, the privileged
//!   registers of the video timing and the feedback write, several general registers of the
//!   synthesizer, three of the interface's codes and the layout of its unpack command;
//! - which of the image unit's numbers is which command, and the names of five interrupt lines;
//! - which timer the kernel leaves a program, and what a handler's answer means to the kernel.

#![no_std]

pub mod bus;
pub mod console;
pub mod dma;
pub mod fake;
pub mod gif;
pub mod gs;
pub mod intc;
pub mod iop;
pub mod ipu;
pub mod kernel;
pub mod map;
pub mod sif;
pub mod timer;
pub mod vif;

pub use console::{Config, Ps2, Shared};
