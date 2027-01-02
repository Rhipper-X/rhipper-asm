//! The `PlayStation 3`, as the programs of its system software see it: a process's memory, the
//! main processor's threads, and the kernel's calls, answered here.
//!
//! The console starts through a chain of loaders and a hypervisor that are sealed for the one
//! console they are in; what runs here is what comes after them, the programs and modules of the
//! system software, with the kernel they call being this.

pub mod ahead;
mod av;
mod calls;
pub mod compiled;
pub mod console;
pub mod draw;
#[cfg(test)]
mod drawn;
mod files;
pub mod gpu;
pub mod kernel;
pub mod memory;
pub mod meters;
mod net;
mod objects;
pub mod pad;
mod place;
pub mod ppu;
pub mod rsx;
mod shade;
pub mod sound;
pub mod spu;
pub mod spus;
mod storage;
#[cfg(test)]
mod tests;
