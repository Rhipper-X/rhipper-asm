//! The `PlayStation 3`'s link on objects this project's assembler makes: what comes out is read
//! by the repository's own reader of that console's programs, and the code, the descriptors, the
//! stubs and the table of contents are looked at word by word.

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_format::ps3::module::{Memory, Module};
use ra_asm_link::Error;
use ra_asm_link::ps3::{Export, Import, Linked, Program};

fn object(source: &str) -> Vec<u8> {
    assemble_source(Cpu::PS3, source).unwrap_or_else(|error| panic!("{error}")).to_elf64().unwrap()
}

const MAIN: &str = "
    .section .opd
    .global _start, helper
    _start: .quad .start, .TOC.@tocbase, 0
    helper: .quad .helper, .TOC.@tocbase, 0
    .text
    .start: ld    4, .text_at@toc(2)
            addis 5, 2, count@toc@ha
            addi  5, 5, count@toc@l
            bl    helper
            nop
            bl    far
            nop
            lis   6, number@ha
            lwz   6, number@l(6)
            blr
    .section .toc
    .text_at: .tc text[TC], text
    .rodata
    .global text
    text:   .asciz \"a line\"
    .data
    .global number, pointer
    number: .long 7
    pointer: .long helper
    .bss
    .global count
    count:  .space 16
    .section .tdata
    .long 5
    .section .tbss
    .space 12";

/// The helper is another object's code, so that a call crosses objects.
const HELPER: &str = "
    .text
    .global .helper
    .helper: blr";

fn program() -> Program {
    let mut program = Program::new();
    program.add("main.o", &object(MAIN)).unwrap();
    program.add("helper.o", &object(HELPER)).unwrap();
    program.imports.push(Import { library: "other".to_owned(), symbol: "far".to_owned(), id: 0x1234_5678 });
    program
}

/// The linked program as the reader has it, and in memory where it is linked.
fn read(linked: &Linked) -> (Module, Memory) {
    let module = Module::read(&linked.file).unwrap_or_else(|error| panic!("{error:#}"));
    let at: Vec<u64> = module.segments.iter().map(|segment| segment.address).collect();
    let memory = module.load(&linked.file, &at).unwrap();
    (module, memory)
}

fn word(memory: &Memory, at: u32) -> u32 {
    u32::from_be_bytes(memory.at(u64::from(at)).unwrap_or_else(|| panic!("nothing at {at:#x}"))[..4].try_into().unwrap())
}

#[test]
fn a_program_is_what_the_consoles_reader_takes() {
    let linked = program().link().unwrap_or_else(|error| panic!("{error}"));
    let (module, memory) = read(&linked);
    assert!(!module.relocatable);
    assert_eq!(linked.file[7], 0x66, "the console's own mark in the header");
    assert_eq!(module.entry, u64::from(linked.entry));
    let kinds: Vec<(u32, u32)> = module.segments.iter().map(|segment| (segment.kind, segment.flags)).collect();
    assert_eq!(kinds, [(1, 5), (1, 6), (7, 4), (0x6000_0001, 0), (0x6000_0002, 0)]);
    let [code, data, thread, process, _] = &module.segments[..] else { panic!("five segments") };
    assert_eq!((code.address, code.offset), (0x1_0000, 0));
    assert_eq!((data.address % 0x1_0000, data.offset % 0x1_0000), (0, 0), "a segment starts a page, in the file too");
    assert!(data.size >= data.file_size as u64 + 16 + 12, "the zeroed storage is after what the file has");
    assert_eq!((thread.file_size, thread.size), (4, 16), "a thread's own data, and the zeros after it");
    assert_eq!(word(&memory, thread.address as u32), 5);

    // The parameters of the process: their size, what says they are some, and the first thread's.
    let at = process.address as u32;
    assert_eq!([word(&memory, at), word(&memory, at + 4)], [0x30, 0x13bc_c5f6]);
    assert_eq!([word(&memory, at + 16), word(&memory, at + 20), word(&memory, at + 24)], [1001, 0x1_0000, 0x10_0000]);

    // A descriptor is two words: the code and the table of contents.
    let start = word(&memory, linked.entry);
    assert_eq!(word(&memory, linked.entry + 4), linked.toc);
    let helper = linked.symbol("helper").unwrap();
    assert_eq!(helper, linked.entry + 8, "the second descriptor is eight bytes on");
    assert_eq!((word(&memory, helper), word(&memory, helper + 4)), (linked.symbol(".helper").unwrap(), linked.toc));
    assert_eq!(word(&memory, linked.symbol("pointer").unwrap()), helper, "a pointer to a function is to its descriptor");

    // The table of contents: its one entry is where it starts, 0x8000 before its base.
    let text = linked.symbol("text").unwrap();
    assert_eq!((word(&memory, linked.toc - 0x8000), word(&memory, linked.toc - 0x8000 + 4)), (0, text));
    assert_eq!(memory.at(u64::from(text)).unwrap()[..7], *b"a line\0");
    assert_eq!(word(&memory, start), 0xe882_8000, "ld 4, -0x8000(2)");
    let count = linked.symbol("count").unwrap().wrapping_sub(linked.toc);
    assert_eq!(word(&memory, start + 4), 0x3ca2_0000 | (count.wrapping_add(0x8000) >> 16));
    assert_eq!(word(&memory, start + 8), 0x38a5_0000 | count & 0xffff);

    // A call of the program's own function goes to its code, and the `nop` after it stays.
    let distance = linked.symbol(".helper").unwrap().wrapping_sub(start + 12);
    assert_eq!(word(&memory, start + 12), 0x4800_0001 | distance & 0x03ff_fffc);
    assert_eq!(word(&memory, start + 16), 0x6000_0000);
    // A call of another module's goes to a stub, and `r2` is taken back after it.
    let stub = linked.stubs[0].1;
    assert_eq!(linked.stubs[0].0, "far");
    assert_eq!(word(&memory, start + 20), 0x4800_0001 | stub.wrapping_sub(start + 20) & 0x03ff_fffc);
    assert_eq!(word(&memory, start + 24), 0xe841_0028, "ld 2, 40(1)");
    let number = linked.symbol("number").unwrap();
    assert_eq!(word(&memory, start + 28), 0x3cc0_0000 | number.wrapping_add(0x8000) >> 16);
    assert_eq!(word(&memory, start + 32), 0x80c6_0000 | number & 0xffff);

    // The library the loader links: its name, the function's number, and the place it fills,
    // which the stub reads the descriptor's address from.
    assert!(module.exports.is_empty());
    let [library] = &module.imports[..] else { panic!("one imported library") };
    assert_eq!((library.name.as_deref(), library.functions.len()), (Some("other"), 1));
    let (id, place) = library.functions[0];
    assert_eq!(id, 0x1234_5678);
    assert!((data.address..data.address + data.file_size as u64).contains(&u64::from(place)), "the place is written to");
    let words: Vec<u32> = (0..8).map(|n| word(&memory, stub + 4 * n)).collect();
    assert_eq!(
        words,
        [
            0x3980_0000,                                    // li r12, 0
            0x658c_0000 | place.wrapping_add(0x8000) >> 16, // oris r12, r12, the upper half
            0x818c_0000 | place & 0xffff,                   // lwz r12, the lower half(r12)
            0xf841_0028,                                    // std r2, 40(r1)
            0x800c_0000,                                    // lwz r0, 0(r12)
            0x804c_0004,                                    // lwz r2, 4(r12)
            0x7c09_03a6,                                    // mtctr r0
            0x4e80_0420,                                    // bctr
        ]
    );
}

#[test]
fn what_a_program_exports_is_named_by_its_descriptor() {
    let mut program = program();
    program.base = 0x80_0000;
    program.exports.push(Export { library: None, symbol: "_start".to_owned(), id: 0xbc9a_0086 });
    program.exports.push(Export { library: Some("mine".to_owned()), symbol: "helper".to_owned(), id: 7 });
    let linked = program.link().unwrap();
    let (module, _) = read(&linked);
    assert_eq!(module.segments[0].address, 0x80_0000);
    let [own, mine] = &module.exports[..] else { panic!("two exported libraries") };
    assert_eq!((own.name.as_deref(), &own.functions[..]), (None, &[(0xbc9a_0086, linked.entry)][..]));
    assert_eq!((mine.name.as_deref(), &mine.functions[..]), (Some("mine"), &[(7, linked.symbol("helper").unwrap())][..]));
    assert_eq!(module.imports.len(), 1);
}

#[test]
fn what_cannot_be_linked_is_refused_with_its_name() {
    // A name nobody has, and that no library is said to.
    let mut alone = Program::new();
    alone.add("main.o", &object(MAIN)).unwrap();
    let Err(Error::Undefined(list)) = alone.link() else { panic!("two names are defined nowhere") };
    let names: Vec<&str> = list.iter().map(|undefined| undefined.symbol.as_str()).collect();
    assert_eq!(names, [".helper", "far"]);

    // A call of another module's function has to leave room to take `r2` back.
    let mut program = Program::new();
    program.add("main.o", &object(&MAIN.replace("bl    far\n            nop", "bl    far\n            li 3, 0"))).unwrap();
    program.add("helper.o", &object(HELPER)).unwrap();
    program.imports.push(Import { library: "other".to_owned(), symbol: "far".to_owned(), id: 1 });
    assert!(matches!(program.link(), Err(Error::Relocation { what, .. }) if what.contains("no `nop`")));

    // The entry has to be a descriptor, and a name is defined once.
    let mut program = self::program();
    program.entry = ".helper".to_owned();
    assert_eq!(program.link(), Err(Error::NoEntry(".helper".to_owned())));
    let mut twice = self::program();
    twice.add("again.o", &object(HELPER)).unwrap();
    assert!(matches!(twice.link(), Err(Error::Duplicate(list)) if list[0].symbol == ".helper"));

    // An object of another machine is no part of such a program.
    let other = assemble_source(Cpu::N64, "nop").unwrap().to_elf().unwrap();
    assert!(matches!(Program::new().add("other.o", &other), Err(Error::Object { .. })));
}
