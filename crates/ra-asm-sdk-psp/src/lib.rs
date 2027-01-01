//! The PSP's SDK.
//!
//! A program on this console does not touch a device: it calls the firmware's modules through
//! import stubs, each function named by a library's name and a 32-bit id. So most of this crate
//! is that interface. It does not need the standard library or an allocator.
//!
//! What is here:
//!
//! - [`mod@nid`]: the id of a name, the first four bytes of its SHA-1, as a `const fn`. Every id in
//!   the crate is worked out from its name; there is no table of ids.
//! - [`call`]: a function of the firmware as data ([`call::Function`]: library, name, id,
//!   arguments), and [`call::System`], the trait that stands for "call a system function".
//! - [`libs`]: the libraries a program needs, a module each: threads, semaphores, event flags,
//!   callbacks and time (`ThreadManForUser`), files (`IoFileMgrForUser`), the display
//!   (`sceDisplay`), the graphics engine's queue (`sceGe_user`), the controller (`sceCtrl`),
//!   sound (`sceAudio`), memory (`SysMemUserForUser`), leaving and loading (`LoadExecForUser`,
//!   `ModuleMgrForUser`), the caches and the C clock (`UtilsForUser`), the calendar clock
//!   (`sceRtc`) and power (`scePower`), with the numbers their arguments take.
//! - [`error`]: the system's error codes and the SDK's error for each.
//! - [`module`]: what a program carries so the loader can link it: the module information, the
//!   export and import tables and the stubs, built as bytes for a linker to place.
//! - [`ge`]: the display list's command words and builders for them.
//! - [`map`]: the memory map and the device registers, for code that runs in kernel mode.
//! - [`console`]: [`console::Psp`], the [`ra_asm_sdk::Console`] of this console over a
//!   [`call::System`].
//!
//! What is not here:
//!
//! - The [`call::System`] of the console itself: the code that puts a call's words in the
//!   argument registers and jumps through the function's stub. It needs this toolchain's
//!   compiler and linker to make the stubs first. Until then [`console::Psp`] runs over a
//!   stand-in, as its tests do.
//! - Imported variables in [`module`], the relocation records of a relocatable module, and the
//!   `PARAM.SFO` a packaged program carries.
//! - Libraries past the ones listed: the network, the disc, the utility dialogs, the media
//!   codecs, the vector unit.
//! - Registers for the devices [`map`] only places.
//! - Signing and encryption. A module built with this crate is a plain one.
//!
//! What was checked against this repository, by the tests in `tests/agreement.rs`: every
//! function's id against the repository's own table of ids; the display list's command numbers
//! and the device addresses against the machine's source; the module information, the export
//! entry, the import entries and the stubs against the fixture program `testdata/psp/hello.prx`.
//! The arguments of the display, controller and sound functions and of `sceKernelCreateThread`
//! are as the repository's machine and its C writer take them.
//!
//! What is written from memory of public documentation and not checked here:
//!
//! - The arguments of every other function in [`libs`], and the 64-bit argument's place in
//!   `sceIoLseek`.
//! - The numbers in [`libs`] for thread attributes, event flag attributes and wait modes, the
//!   `O_*` flags of a file, the layout of a file's status and of a directory entry, the mono
//!   sound format, the memory partition and block placement.
//! - The error codes of [`error`], but for the three of sound.
//! - The names `module_stop` and `module_sdk_version`, and what the attribute bits of an import
//!   and an export entry mean; their values are the fixture's.
//! - That the system does not switch between threads of one priority on a timer, and that a
//!   sound channel reads a buffer handed to `sceAudioOutput` after the call returns.

#![no_std]

#[macro_use]
pub mod call;
pub mod console;
pub mod error;
pub mod ge;
pub mod libs;
pub mod map;
pub mod module;
pub mod nid;

pub use call::{Function, System};
pub use console::Psp;
pub use nid::nid;
