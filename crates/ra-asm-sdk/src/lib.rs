//! The console SDK's core: what every console offers a program, with no console in it.
//!
//! [`Console`] is the one trait. A console's own SDK crate implements it over its hardware; a
//! program, or the Windows runtime that answers a ported program's calls, is written against it
//! and so runs on every console. It covers memory, time, threads, files, a frame to draw into,
//! sound, controllers and a text log, at the level such a program needs and no lower.
//!
//! Consoles differ a great deal: 2 MB of memory or 64, a kernel or none, one byte order or the
//! other. So nothing is assumed. [`Console::info`] reports what is there as [`caps`] bits, and a
//! call into what is absent returns [`Error::Unsupported`]; no call panics.
//!
//! The rest of the crate:
//!
//! - [`types`] is the plain data, `#[repr(C)]` where it crosses to C.
//! - [`abi`] is the C face: a table of functions the console installs, the `ra_sdk_*` functions
//!   over it, and the header `include/ra_sdk.h` that declares them.
//! - [`util`], with the `alloc` feature, has the helpers that return owned data.
//! - [`host`], with the `std` feature, is the trait over the build machine, so that programs and
//!   tests run there.

#![no_std]

#[cfg(feature = "alloc")]
extern crate alloc;
#[cfg(feature = "std")]
extern crate std;

pub mod abi;
pub mod console;
#[cfg(feature = "std")]
pub mod host;
pub mod types;
#[cfg(feature = "alloc")]
pub mod util;

pub use console::{Bare, Console, Log};
pub use types::{
    Device, DeviceKind, Dir, DirEntry, ENTRY_DIRECTORY, Error, Event, FOREVER, File, FrameInfo, Info, LogLevel, MemoryKind, MemoryRegion,
    Mutex, NAME_MAX, PadInfo, PadState, PixelFormat, Region, Result, SoundFormat, Thread, ThreadEntry, Whence, axis, button, caps, device,
    event, open,
};
