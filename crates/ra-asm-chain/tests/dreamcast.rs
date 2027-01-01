//! A Dreamcast program of our own from assembly text to a `1ST_READ.BIN`, with no other
//! toolchain, and the file run on the repository's SH-4 and the console's devices.
//!
//! The repository has no carrier that boots a Dreamcast disc: the boot ROM's part, loading the
//! file to `0x8c010000` and entering it there, is done here by hand. The code is lifted by
//! `ra-asm-sh` and run over the IR's interpreter for a bounded number of instructions, with the
//! console's RAM and video memory as memory and Holly's registers answered by the platform's
//! Dreamcast; the frame is then scanned out by that machine.

mod common;

use std::cell::RefCell;
use std::rc::Rc;

use ra_asm_chain::{Built, Form, Source, Target, build};
use ra_asm_ir::FnType;
use ra_asm_ir::interp::memory::Device;
use ra_asm_ir::interp::{Host, Memory, Region, Stop, Value, Vm};
use ra_asm_platform::dreamcast::{CLOCK, Dreamcast, RAM, VRAM, VRAM_SIZE};
use ra_asm_platform::host::Capture;
use ra_asm_platform::{Platform, Ram};
use ra_asm_sh::lift::{Code, RUN, SLOTS, lift};

const SOURCES: [Source<'static>; 3] = [
    Source { name: "start.s", text: include_str!("dreamcast/start.s") },
    Source { name: "main.s", text: include_str!("dreamcast/main.s") },
    Source { name: "sum.s", text: include_str!("dreamcast/sum.s") },
];

/// Where the boot ROM loads the boot program, and the size of the console's RAM.
const BASE: u64 = 0x8c01_0000;
const RAM_SIZE: u64 = 0x100_0000;
/// Holly's registers as a program reaches them, through the uncached segment.
const HOLLY: (u64, u64) = (0xa05f_6800, 0x3800);
/// Memory of the run that is not the console's: the lifted code's own storage.
const STATICS: (u64, u64) = (0x6000_0000, 0x10_0000);
const FRAMES: (u64, u64) = (0x6800_0000, 0x10_0000);

fn built(form: Form) -> Built {
    build(&Target::Dreamcast { form }, &SOURCES).unwrap_or_else(|error| panic!("{error:#}"))
}

/// Holly's registers in the interpreter's memory: each access goes to the platform's machine.
struct Holly(Rc<RefCell<Dreamcast>>);

impl Device for Holly {
    fn read(&mut self, address: u64, buf: &mut [u8]) {
        let mut machine = self.0.borrow_mut();
        let register = machine.fold(address).expect("the range is Holly's");
        let value = machine.read(&mut Ram::new(0, 0), register, 8 * buf.len() as u32);
        buf.copy_from_slice(&value.to_le_bytes()[..buf.len()]);
    }

    fn write(&mut self, address: u64, bytes: &[u8]) {
        let mut machine = self.0.borrow_mut();
        let register = machine.fold(address).expect("the range is Holly's");
        let value = bytes.iter().rev().fold(0, |value, &byte| (value << 8) | u64::from(byte));
        machine.write(&mut Ram::new(0, 0), register, 8 * bytes.len() as u32, value);
    }
}

/// The lifted code calls nothing the fixture needs: a trap ends the run.
struct Bare;

impl Host for Bare {
    fn call(&mut self, _vm: &mut Vm<'_>, name: &str, _ty: &FnType, args: &[Value]) -> Result<Value, Stop> {
        Err(Stop::fault(format!("the program reached {name} ({:#x})", args.first().map_or(0, Value::as_u64))))
    }
}

#[test]
fn the_sources_link_where_the_console_loads_a_program() {
    let Built { file, image } = built(Form::Plain);
    assert_eq!((u64::from(image.entry), image.symbol("_start")), (BASE, Some(BASE as u32)));
    let text = image.segment(".text").expect("the code");
    let (hang, main, checksum) = (image.symbol("hang").unwrap(), image.symbol("main").unwrap(), image.symbol("checksum").unwrap());
    assert!(text.address < hang && hang < main && main < checksum && checksum < text.end(), "{}", image.map);
    let rodata = image.segment(".rodata").expect("the read-only data");
    let table: Vec<u8> = common::TABLE.iter().flat_map(|word| word.to_le_bytes()).collect();
    assert_eq!((image.symbol("table"), &rodata.bytes), (Some(rodata.address), &table));
    let bss = image.segment(".bss").expect("the zeroed storage");
    assert!(bss.zeroed() && bss.size >= 4096 + 4);

    // The file is the program from its first byte to the last byte of its data; the scrambled
    // form is the same bytes in the order a disc of the CD-ROM kind carries.
    assert_eq!(&file[..text.bytes.len()], &text.bytes[..]);
    let at = (rodata.address - text.address) as usize;
    assert_eq!(&file[at..at + table.len()], &table[..]);
    let data = image.segment(".data").expect("the data");
    assert_eq!(file.len() as u32, data.end() - text.address);
    let scrambled = built(Form::Scrambled).file;
    assert_ne!(scrambled, file);
    assert_eq!(ra_asm_pack::dreamcast::unscramble(&scrambled), file);
}

#[test]
fn the_boot_program_runs_on_the_machine_and_leaves_its_results() {
    let Built { file, image } = built(Form::Plain);
    let module = lift(Code { address: BASE, bytes: &file, big_endian: false });

    let capture = Capture::new();
    let machine = Rc::new(RefCell::new(Dreamcast::new(ra_asm_platform::host::Host::headless(&capture))));
    let mut memory = Memory::new();
    for (name, (start, len)) in [("ram", (RAM, RAM_SIZE)), ("vram", (VRAM, VRAM_SIZE)), ("statics", STATICS), ("frames", FRAMES)] {
        memory.add_region(Region::owned(start, len, name));
    }
    memory.add_device(HOLLY.0, HOLLY.1, Box::new(Holly(machine.clone())));
    // What the boot ROM does with the file.
    memory.write(BASE, &file).unwrap();

    let mut vm = Vm::new(&module, memory);
    vm.limit = 2_000_000;
    vm.set_static_region(STATICS.0, STATICS.1);
    vm.set_frame_region(FRAMES.0, FRAMES.1);
    vm.place().unwrap();
    let state = vm.allocate_static(SLOTS * 8, 8).unwrap();
    vm.memory.fill(state, SLOTS * 8, 0).unwrap();
    let stopped = vm.call_named(&mut Bare, RUN, vec![Value::Int(u128::from(state)), Value::Int(u128::from(BASE))]);
    // The program ends in a loop, which the limit ends.
    assert!(matches!(stopped, Err(Stop::Limit(_))), "{stopped:?}");

    // The five results in the program's data, and the counter in its zeroed storage.
    let results = u64::from(image.symbol("results").expect("the results have a name"));
    let kept: Vec<u32> = (0..5).map(|n| vm.memory.read_u32(results + 4 * n).unwrap()).collect();
    assert_eq!(kept, common::results());
    let local = |name: &str| image.symbols.iter().find(|symbol| symbol.name == name).expect("a local name is kept").address;
    let bss = image.segment(".bss").unwrap();
    assert!((bss.address..bss.end()).contains(&local("counter")));
    assert_eq!(vm.memory.read_u32(local("counter").into()).unwrap(), 7);
    // The stack pointer is back where the program's start put it: at the top of its stack.
    let stack = vm.memory.read_u64(state + 15 * 8).unwrap();
    assert_eq!(stack as u32, local("stack_top"), "r15");

    // The frame buffer in the video memory, as the machine's video output shows it.
    let mut video = Ram::new(VRAM, 0x4_0000);
    ra_asm_platform::Memory::write(&mut video, VRAM, &vm.memory.read_vec(VRAM, 0x4_0000).unwrap());
    machine.borrow_mut().advance(&mut video, CLOCK * 1001 / 60_000).unwrap();
    let kept = capture.lock();
    assert_eq!((kept.frames, kept.last.width, kept.last.height), (1, 320, 240));
    let at = |x: usize, y: usize| kept.last.pixels[y * 320 + x];
    assert_eq!((at(0, 0), at(31, 0), at(32, 0), at(63, 0)), (0, 0x00ff_0000, 0, 0x00ff_0000), "the ramp of red");
    assert!(at(1, 0) > at(0, 0) && at(30, 0) > at(1, 0), "the ramp rises");
    assert_eq!((at(0, 1), at(1, 1)), (0x0000_00ff, 0), "the one pixel of blue");
}
