//! The `PlayStation 3`'s SDK.
//!
//! A program of this console is 64-bit PowerPC code that reaches the kernel by a numbered call
//! (`sc`, the number in `r11`) and other modules through stubs the loader links. There is no
//! compiler of this project's for that processor yet, so what a program is built from is here
//! as source for this project's assembler (`ra-asm-as`) and linker (`ra-asm-link`), with the
//! numbers beside it as data. The crate itself needs neither the standard library nor an
//! allocator.
//!
//! What is here:
//!
//! - [`START`]: the start code. It is entered by the kernel with the registers [`entry`] names,
//!   sets the table of contents, gives the first thread its own data, runs the functions of
//!   `.init_array`, calls `main` with the arguments and the environment, and ends the process
//!   with what `main` gave.
//! - [`CALLS`]: a function for each of the kernel's calls in [`call::ALL`]: the process's end
//!   and id, threads, mutexes, time, memory, modules, files and the terminal. Each is the call's number
//!   and `sc`, behind a descriptor, so that C calls it as any function.
//! - [`call`]: those calls as data: the name, the number and what each takes.
//! - [`error`]: the kernel's error codes.
//! - [`THREAD`]: `ra_thread_create`, which makes and starts a thread whose function may return and
//!   that has its own data, and `ra_thread_exit`. It needs the three others of [`RUNTIME`].
//! - [`HEAP`]: `ra_malloc` and `ra_free`, first fit over the kernel's memory in pages of 64
//!   kilobytes, for any thread.
//! - [`MEMORY`]: `memcpy`, `memset`, `memcmp` and `strlen`.
//! - `include/ra_ps3.h` ([`HEADER`]): all of those declared for C.
//! - [`HELLO`]: a first program, which writes a line to the terminal and ends with a code.
//!
//! What is not here:
//!
//! - A way onto a retail console. What the linker makes is a plain, unsigned ELF file: a
//!   retail console starts only programs sealed and signed by their owner, and this project
//!   does not get around that. Such a program runs where plain ones do: on this repository's
//!   own kernel.
//! - The kernel's library that a console enters a program through, and every other module of
//!   the firmware: graphics, sound, the controller, the network. The linker makes the stubs
//!   and the tables for functions of other modules, and this crate names none of the firmware's.
//! - A C library past those four functions, and the end of C++ objects: what is in `.fini_array`
//!   is not run.
//! - Memory given back to the kernel: the heap keeps what it asked for.
//! - The console trait of `ra-asm-sdk` that the other consoles' crates implement: it is Rust,
//!   and nothing here compiles Rust for this processor.
//! - The calls past those listed: semaphores, flags, conditions, queues, timers, a
//!   module's stop.
//!
//! What was checked against this repository, by the tests: every call's number and name
//! against the table of the repository's own kernel (`ra-asm-platform`), the error codes
//! against the same, the wrappers and the header against [`call::ALL`], and the sample and a
//! program for each part of the runtime by building them with this project's assembler and linker
//! and running them on that kernel, where each ends with its code. So is a module, which a program
//! loads, starts and calls. That kernel starts a program through the firmware's
//! own library, which is in no test: the test puts a stand-in of three instructions in its
//! place, built by the same tools, which goes on to the program as that library does.
//!
//! What is from public documentation and unchecked: that `r13` is 0x7030 past the start of
//! the block a thread's own data is in, the flag that asks for memory in pages of 64 kilobytes,
//! the arguments of the calls no test makes, and the layout of the
//! attributes `sys_mutex_create` takes.

#![no_std]

pub mod call;
pub mod error;

/// The start code, as source for this project's assembler.
pub const START: &str = include_str!("../asm/start.s");
/// The functions that make the kernel's calls, as source for this project's assembler.
pub const CALLS: &str = include_str!("../asm/calls.s");
/// Threads with their own data, whose function may return, as source for this project's assembler.
pub const THREAD: &str = include_str!("../asm/thread.s");
/// The heap, as source for this project's assembler.
pub const HEAP: &str = include_str!("../asm/heap.s");
/// The functions on memory and text, as source for this project's assembler.
pub const MEMORY: &str = include_str!("../asm/memory.s");
/// Everything a program is linked with, by the name of its object. With the linker's
/// `drop_unreached` only what the program uses of it is in the program, as far as sections go: each
/// of these has one section of code.
pub const RUNTIME: [(&str, &str); 5] =
    [("start.o", START), ("calls.o", CALLS), ("thread.o", THREAD), ("heap.o", HEAP), ("memory.o", MEMORY)];
/// The sample program, as source for this project's assembler.
pub const HELLO: &str = include_str!("../asm/hello.s");
/// The header that declares all of it for C.
pub const HEADER: &str = include_str!("../include/ra_ps3.h");

/// The registers a program is entered with, by what each holds.
pub mod entry {
    /// The count of arguments, and the addresses of their texts.
    pub const ARGUMENT_COUNT: u8 = 3;
    pub const ARGUMENTS: u8 = 4;
    /// The addresses of the environment's texts, and their count.
    pub const ENVIRONMENT: u8 = 5;
    pub const ENVIRONMENT_COUNT: u8 = 6;
    /// The first thread's id.
    pub const THREAD: u8 = 7;
    /// A thread's own data: where its image is, the bytes of it the file has, and the bytes it
    /// takes in memory.
    pub const THREAD_DATA: u8 = 8;
    pub const THREAD_DATA_IN_FILE: u8 = 9;
    pub const THREAD_DATA_SIZE: u8 = 10;
    /// The address of the descriptor of the program's start.
    pub const START: u8 = 11;
    /// The size of the pages the heap is made of.
    pub const HEAP_PAGE: u8 = 12;

    /// A thread's own data starts this far into its block, and `r13` is this far past the
    /// block's start.
    pub const THREAD_HEADER: u32 = 0x30;
    pub const THREAD_POINTER: u32 = 0x7030;
}
