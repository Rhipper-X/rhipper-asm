//! The SDK's sources built by this project's assembler and linker, and run on the repository's
//! own kernel of the console.
//!
//! That kernel starts a program as the console does: through the firmware's own library, which
//! sets itself up and goes on to the program. The firmware is in no test, so a stand-in built by
//! the same tools is put where the kernel looks for that library: its start goes on at once. It
//! also exports a function, so that a call through a stub is run and not only looked at.

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_link::ps3::{Export, Import, Program};
use ra_asm_platform::ps3::kernel::{Kernel, Outcome, Places};
use ra_asm_sdk_ps3::{CALLS, HELLO, START};

fn object(source: &str) -> Vec<u8> {
    assemble_source(Cpu::PS3, source).unwrap_or_else(|error| panic!("{error}")).to_elf64().unwrap()
}

/// What stands in for the kernel's library. It is entered with the descriptor of the kernel's
/// own code in `r11`, and goes there; its `seven` reads its answer through its own table of
/// contents, so a caller that came with another's gets nothing.
const STAND_IN: &str = "
    .section .opd
    .global start, seven
    start:  .quad .start, .TOC.@tocbase, 0
    seven:  .quad .seven, .TOC.@tocbase, 0
    .text
    .start: lwz   0, 0(11)
            mtctr 0
            bctr
    .seven: ld    3, .value_at@toc(2)
            lwz   3, 0(3)
            blr
    .section .toc
    .value_at: .tc value[TC], value
    .data
    value:  .long 7";

fn stand_in() -> Vec<u8> {
    let mut program = Program::new();
    program.base = 0x80_0000;
    "start".clone_into(&mut program.entry);
    program.add("stand_in.o", &object(STAND_IN)).unwrap();
    // The number a module's start has among its own entries.
    program.exports.push(Export { library: None, symbol: "start".to_owned(), id: 0xbc9a_0086 });
    program.exports.push(Export { library: Some("stand_in".to_owned()), symbol: "seven".to_owned(), id: 7 });
    program.link().unwrap_or_else(|error| panic!("{error}")).file
}

/// A program of the start code, the calls and a `main`.
fn program(main: &str) -> Vec<u8> {
    let mut program = Program::new();
    program.add("start.o", &object(START)).unwrap();
    program.add("calls.o", &object(CALLS)).unwrap();
    program.add("main.o", &object(main)).unwrap();
    program.imports.push(Import { library: "stand_in".to_owned(), symbol: "seven".to_owned(), id: 7 });
    program.link().unwrap_or_else(|error| panic!("{error}")).file
}

/// Runs a program for at most a second of the console's time. Gives how it ended and what it
/// wrote to the terminal.
fn run(name: &str, program: &[u8]) -> (Outcome, String) {
    let root = std::env::temp_dir().join(format!("ra-sdk-ps3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (firmware, files) = (root.join("firmware"), root.join("files"));
    std::fs::create_dir_all(firmware.join("dev_flash/sys/external")).unwrap();
    std::fs::create_dir_all(files.join("dev_hdd0")).unwrap();
    std::fs::write(firmware.join("dev_flash/sys/external/liblv2.sprx"), stand_in()).unwrap();
    std::fs::write(files.join("dev_hdd0/program.elf"), program).unwrap();
    let mut kernel = Kernel::new(Places { firmware, files: Some(files) });
    kernel.start("/dev_hdd0/program.elf").unwrap_or_else(|error| panic!("{error}"));
    let outcome = kernel.run(1_000_000_000);
    let written = String::from_utf8_lossy(&kernel.tty).into_owned();
    drop(kernel);
    let _ = std::fs::remove_dir_all(&root);
    (outcome, written)
}

#[test]
fn the_sample_writes_its_line_and_ends_with_its_code() {
    let (outcome, written) = run("hello", &program(HELLO));
    assert_eq!(outcome, Outcome::Exit(42));
    assert_eq!(written, "hello from our own tools\n");
}

/// `main` calls another module's function through its stub, then reads a value of its own
/// through its table of contents, which the stub's caller took back, and the first thread's own
/// data, which the start code set up.
const ACROSS: &str = "
    .section .opd
    .global main
    main:   .quad .main, .TOC.@tocbase, 0
    .text
    .main:  mflr  0
            std   0, 16(1)
            stdu  1, -128(1)
            bl    seven
            nop
            ld    4, .own_at@toc(2)
            lwz   4, 0(4)
            add   3, 3, 4
            lwz   4, -0x7000(13)
            add   3, 3, 4
            lwz   4, -0x6ffc(13)
            add   3, 3, 4
            addi  1, 1, 128
            ld    0, 16(1)
            mtlr  0
            blr
    .section .toc
    .own_at: .tc own[TC], own
    .data
    own:    .long 100
    .section .tdata
    .long 30
    .section .tbss
    .space 8";

#[test]
fn a_call_of_another_module_comes_back_to_the_callers_own_table() {
    let (outcome, _) = run("across", &program(ACROSS));
    assert_eq!(outcome, Outcome::Exit(7 + 100 + 30), "the other's seven, its own hundred, the thread's thirty and a zero");
}

/// `main` makes a thread, starts it, waits for it and gives what it ended with; the thread
/// takes a mutex `main` made, and ends itself.
const THREADS: &str = "
    .section .opd
    .global main
    main:   .quad .main, .TOC.@tocbase, 0
    worker: .quad .worker, .TOC.@tocbase, 0
    .text
    .main:  mflr  0
            std   0, 16(1)
            stdu  1, -160(1)
            ld    3, .mutex_at@toc(2)
            ld    4, .attributes_at@toc(2)
            bl    sys_mutex_create
            nop
            addi  3, 1, 112
            ld    4, .entry_at@toc(2)
            li    5, 70
            li    6, 0
            li    7, 1000
            li    8, 0x4000
            li    9, 1
            li    10, 0
            bl    sys_ppu_thread_create
            nop
            ld    3, 112(1)
            bl    sys_ppu_thread_start
            nop
            ld    3, 112(1)
            addi  4, 1, 120
            bl    sys_ppu_thread_join
            nop
            ld    3, 120(1)
            addi  1, 1, 160
            ld    0, 16(1)
            mtlr  0
            blr
    .worker: stdu 1, -128(1)
            std   3, 112(1)
            ld    4, .mutex_at@toc(2)
            lwz   3, 0(4)
            li    4, 0
            bl    sys_mutex_lock
            nop
            ld    4, 112(1)
            add   3, 3, 4
            addi  3, 3, 7
            bl    sys_ppu_thread_exit
            nop
    .section .toc
    .mutex_at: .tc mutex[TC], mutex
    .attributes_at: .tc attributes[TC], attributes
    .entry_at: .tc entry[TC], entry
    .data
    entry:  .long worker, 0
    attributes: .long 2, 0, 0, 0, 0, 0, 0, 0, 0, 0
    .bss
    mutex:  .space 8";

#[test]
fn a_thread_is_made_joined_and_gives_what_it_ended_with() {
    let (outcome, _) = run("threads", &program(THREADS));
    assert_eq!(outcome, Outcome::Exit(77), "the argument it was given, and seven");
}
