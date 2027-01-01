//! The SDK's sources built by this project's assembler and linker, and run on the repository's
//! own kernel of the console.
//!
//! That kernel starts a program as the console does: through the firmware's own library, which
//! sets itself up and goes on to the program. The firmware is in no test, so a stand-in built by
//! the same tools is put where the kernel looks for that library: its start goes on at once. It
//! also exports a function, so that a call through a stub is run and not only looked at.

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_link::ps3::{Export, Import, MODULE_START, Program};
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
    program.exports.push(Export { library: None, symbol: "start".to_owned(), id: MODULE_START });
    program.exports.push(Export { library: Some("stand_in".to_owned()), symbol: "seven".to_owned(), id: 7 });
    program.link().unwrap_or_else(|error| panic!("{error}")).file
}

/// A program of the start code, the calls and a `main`.
fn program(main: &str) -> Vec<u8> {
    program_with(main, |_| {})
}

/// The same, with what `set` says of it.
fn program_with(main: &str, set: impl Fn(&mut Program)) -> Vec<u8> {
    let mut program = Program::new();
    program.add("start.o", &object(START)).unwrap();
    program.add("calls.o", &object(CALLS)).unwrap();
    program.add("main.o", &object(main)).unwrap();
    program.imports.push(Import { library: "stand_in".to_owned(), symbol: "seven".to_owned(), id: 7 });
    set(&mut program);
    program.link().unwrap_or_else(|error| panic!("{error}")).file
}

/// Runs a program for at most a second of the console's time. Gives how it ended and what it
/// wrote to the terminal.
fn run(name: &str, program: &[u8]) -> (Outcome, String) {
    run_beside(name, program, &[])
}

/// The same, with other files beside the program's.
fn run_beside(name: &str, program: &[u8], beside: &[(&str, &[u8])]) -> (Outcome, String) {
    let root = std::env::temp_dir().join(format!("ra-sdk-ps3-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let (firmware, files) = (root.join("firmware"), root.join("files"));
    std::fs::create_dir_all(firmware.join("dev_flash/sys/external")).unwrap();
    std::fs::create_dir_all(files.join("dev_hdd0")).unwrap();
    std::fs::write(firmware.join("dev_flash/sys/external/liblv2.sprx"), stand_in()).unwrap();
    std::fs::write(files.join("dev_hdd0/program.elf"), program).unwrap();
    for (name, bytes) in beside {
        std::fs::write(files.join("dev_hdd0").join(name), bytes).unwrap();
    }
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

/// A module: its start counts in its own data, its `add` adds another module's answer, asked
/// through a pointer to the function, to what it is given, and `number` is a variable of its own.
const MODULE: &str = "
    .section .opd
    .global module_start, add
    module_start: .quad .module_start, .TOC.@tocbase, 0
    add:    .quad .add, .TOC.@tocbase, 0
    .text
    .module_start:
            lis   4, number@ha
            lwz   3, number@l(4)
            addi  3, 3, 30
            stw   3, number@l(4)
            li    3, 0
            blr
    .add:   mflr  0
            std   0, 16(1)
            stdu  1, -128(1)
            std   3, 112(1)
            ld    11, .seven_at@toc(2)
            std   2, 40(1)
            lwz   0, 0(11)
            lwz   2, 4(11)
            mtctr 0
            bctrl
            ld    2, 40(1)
            ld    4, 112(1)
            add   3, 3, 4
            addis 4, 2, one@toc@ha
            lwz   4, one@toc@l(4)
            add   3, 3, 4
            addi  1, 1, 128
            ld    0, 16(1)
            mtlr  0
            blr
    .section .toc
    .seven_at: .tc seven[TC], seven
    .rodata
    one:    .long 1
    .data
    .global number
    number: .long 10";

fn module() -> Vec<u8> {
    let mut module = Program::module("a_module");
    module.add("module.o", &object(MODULE)).unwrap();
    module.imports.push(Import { library: "stand_in".to_owned(), symbol: "seven".to_owned(), id: 7 });
    let library = Some("a_module".to_owned());
    module.exports.push(Export { library: None, symbol: "module_start".to_owned(), id: MODULE_START });
    module.exports.push(Export { library: library.clone(), symbol: "add".to_owned(), id: 1 });
    module.variable_exports.push(Export { library, symbol: "number".to_owned(), id: 2 });
    module.link().unwrap_or_else(|error| panic!("{error}")).file
}

/// `main` loads the module, calls its start as the kernel names it, calls its function through a
/// stub, and adds its variable, whose address the loader wrote.
const LOADS: &str = "
    .section .opd
    .global main
    main:   .quad .main, .TOC.@tocbase, 0
    .text
    .main:  mflr  0
            std   0, 16(1)
            stdu  1, -160(1)
            ld    3, .path_at@toc(2)
            li    4, 0
            li    5, 0
            bl    sys_prx_load_module
            nop
            std   3, 112(1)
            li    0, 24
            std   0, 120(1)
            li    0, 1
            std   0, 128(1)
            li    4, 0
            addi  5, 1, 120
            bl    sys_prx_start_module
            nop
            ld    11, 136(1)
            std   2, 40(1)
            lwz   0, 0(11)
            lwz   2, 4(11)
            mtctr 0
            bctrl
            ld    2, 40(1)
            li    0, 2
            std   0, 128(1)
            ld    3, 112(1)
            li    4, 0
            addi  5, 1, 120
            bl    sys_prx_start_module
            nop
            li    3, 100
            bl    add
            nop
            ld    4, .number_at@toc(2)
            lwz   4, 0(4)
            add   3, 3, 4
            addi  1, 1, 160
            ld    0, 16(1)
            mtlr  0
            blr
    .section .toc
    .path_at: .tc path[TC], path
    .number_at: .tc number[TC], number
    .rodata
    path:   .asciz \"/dev_hdd0/module.sprx\"";

#[test]
fn a_module_is_loaded_started_and_called() {
    let program = program_with(LOADS, |program| {
        let import = |symbol: &str, id| Import { library: "a_module".to_owned(), symbol: symbol.to_owned(), id };
        program.imports.push(import("add", 1));
        program.variable_imports.push(import("number", 2));
    });
    let (outcome, _) = run_beside("module", &program, &[("module.sprx", &module())]);
    assert_eq!(outcome, Outcome::Exit(100 + 7 + 1 + 10 + 30), "the other module's seven, and the variable its start changed");
}

#[test]
fn a_program_without_what_nothing_reaches_runs_the_same() {
    let small = program_with(HELLO, |program| program.drop_unreached = true);
    assert!(small.len() <= program(HELLO).len());
    let (outcome, written) = run("dropped", &small);
    assert_eq!((outcome, written.as_str()), (Outcome::Exit(42), "hello from our own tools\n"));
}
