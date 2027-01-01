//! The `PlayStation 3`'s link on objects this project's assembler makes: what comes out is read
//! by the repository's own reader of that console's programs, and the code, the descriptors, the
//! stubs and the table of contents are looked at word by word.

use ra_asm_as::{Cpu, assemble_source};
use ra_asm_format::ps3::module::{Memory, Module};
use ra_asm_link::Error;
use ra_asm_link::ps3::{Export, Import, Linked, MODULE_START, MODULE_STOP, Program};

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
    assert_eq!(module.exports, []);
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

/// A program of some sources, each an object, with what `set` says of it.
fn linked(sources: &[&str], set: impl Fn(&mut Program)) -> Result<Linked, Error> {
    let mut program = Program::new();
    for (n, source) in sources.iter().enumerate() {
        program.add(&format!("{n}.o"), &object(source)).unwrap();
    }
    set(&mut program);
    program.link()
}

fn link(sources: &[&str], set: impl Fn(&mut Program)) -> Linked {
    linked(sources, set).unwrap_or_else(|error| panic!("{error}"))
}

fn import(symbol: &str, id: u32) -> Import {
    Import { library: "other".to_owned(), symbol: symbol.to_owned(), id }
}

/// The start every program here has: a descriptor and its code, which goes on with `code`.
fn start(code: &str) -> String {
    format!(
        ".section .opd,\"aw\"
        .global _start
        _start: .quad .start, .TOC.@tocbase, 0
        .text
        .start: {code}
                blr\n"
    )
}

#[test]
fn common_storage_of_a_name_is_one() {
    let first = start("") + ".comm shared, 8, 4\n.comm own, 4, 4\n.comm defined, 64, 8\n.data\nat: .long shared, own, defined\n.global at";
    let second = ".comm shared, 32, 64\n.data\n.global defined, other\ndefined: .long 9\nother: .long shared+4";
    let linked = link(&[&first, second], |_| {});
    let (module, memory) = read(&linked);
    let [shared, own, defined] = ["shared", "own", "defined"].map(|name| linked.symbol(name).unwrap());
    let at = linked.symbol("at").unwrap();
    assert_eq!([0, 4, 8].map(|n| word(&memory, at + n)), [shared, own, defined]);
    assert_eq!(word(&memory, linked.symbol("other").unwrap()), shared + 4, "both objects have the same");
    assert_eq!(shared % 64, 0, "as aligned as the most one asks");
    assert!(own >= shared + 32 || own + 4 <= shared, "as large as the most one asks");
    assert_eq!(word(&memory, defined), 9, "a definition is what the others ask for");
    let data = &module.segments[1];
    assert!(u64::from(shared) >= data.address + data.file_size as u64, "no room in the file");
    assert!(u64::from(shared.max(own)) < data.address + data.size);
}

#[test]
fn what_nothing_reaches_is_dropped_when_asked() {
    let main = start("bl used\nnop\nld 3, .used_at@toc(2)")
        + ".section .toc,\"aw\"
        .used_at:   .tc text[TC], text
        .unused_at: .tc spare[TC], spare
        .rodata
        text:   .asciz \"a line\"
        .section .rodata.spare
        .global spare
        spare:  .space 256";
    let more = ".section .opd
        .global unused, used, early
        unused: .quad .unused, .TOC.@tocbase, 0
        used:   .quad .used, .TOC.@tocbase, 0
        early:  .quad .early, .TOC.@tocbase, 0
        .section .text.unused,\"ax\"
        .unused: bl nowhere
                 nop
                 blr
        .section .text.used,\"ax\"
        .used:   blr
        .section .text.early,\"ax\"
        .early:  blr
        .section .init_array,\"aw\"
                 .quad early
        .section .data.stays,\"awR\"
        .global stays
        stays:   .long 1";
    assert!(matches!(linked(&[&main, more], |_| {}), Err(Error::Undefined(list)) if list[0].symbol == "nowhere"));

    let linked = link(&[&main, more], |program| program.drop_unreached = true);
    let (_, memory) = read(&linked);
    assert_eq!((linked.symbol("unused"), linked.symbol("spare")), (None, None));
    assert!(linked.symbol("stays").is_some(), "a section that says it stays");
    let used = linked.symbol("used").unwrap();
    assert_eq!(used, linked.entry + 8, "the descriptor before it is gone");
    let early = linked.symbol("early").unwrap();
    assert_eq!(early, used + 8, "a function to run before the program is reached");
    // The entry of the table of contents that nothing reads holds nothing.
    assert_eq!([4, 12].map(|n| word(&memory, linked.toc - 0x8000 + n) != 0), [true, false]);
    let call = word(&memory, linked.entry);
    assert_eq!(call.wrapping_add(word(&memory, call) & 0x03ff_fffc), word(&memory, used));
}

#[test]
fn distances_and_weak_names() {
    let source = start("bl perhaps\nnop\nb perhaps")
        + ".weak perhaps, given
        .data
        .global here, given
        here:   .long there-., there-here, perhaps
                .balign 8
                .quad there-.
        given:  .long 1
        .rodata
        .global there
        there:  .long 0";
    let linked = link(&[&source, ".data\n.global given\ngiven: .long 2"], |_| {});
    let (_, memory) = read(&linked);
    let [here, there] = ["here", "there"].map(|name| linked.symbol(name).unwrap());
    assert_eq!([0, 4, 8].map(|n| word(&memory, here + n)), [there.wrapping_sub(here), there.wrapping_sub(here), 0]);
    assert_eq!([16, 20].map(|n| word(&memory, here + n)), [u32::MAX, there.wrapping_sub(here + 16)]);
    assert_eq!(word(&memory, linked.symbol("given").unwrap()), 2, "a weak name gives way");
    let code = word(&memory, linked.entry);
    assert_eq!([0, 8].map(|n| word(&memory, code + n)), [0x6000_0000, 0x4e80_0020], "a call of nothing, and a jump there");
}

#[test]
fn a_thread_s_own_data_is_counted_from_its_register() {
    let source = start(
        "lwz 3, second@tprel(13)
        addis 4, 13, zeroed@tprel@ha
        addi 4, 4, zeroed@tprel@l
        ld 5, zeroed@tprel@l(4)",
    ) + ".section .tdata,\"awT\"
        first:  .long 1
        second: .long 2
        .section .tbss,\"awT\",@nobits
                .balign 8
        zeroed: .zero 8";
    let linked = link(&[&source], |_| {});
    let (_, memory) = read(&linked);
    let code = word(&memory, linked.entry);
    assert_eq!(
        [0, 4, 8, 12].map(|n| word(&memory, code + n)),
        [0x806d_9004, 0x3c8d_0000, 0x3884_9008, 0xe8a4_9008],
        "the data starts 0x7000 before where the register points"
    );
    let other = start("lwz 3, plain@tprel(13)") + ".data\nplain: .long 1";
    assert!(matches!(linked_error(&other), Error::Relocation { what, .. } if what.contains("plain is not in a thread's own data")));
    let wide = start("") + ".section .tdata,\"awT\"\n.balign 32\n.long 1";
    assert!(matches!(linked_error(&wide), Error::Object { what, .. } if what.contains("aligned")));
}

fn linked_error(source: &str) -> Error {
    linked(&[source], |_| {}).expect_err("it cannot be linked")
}

#[test]
fn the_address_of_another_modules_function_is_a_descriptor() {
    let source = start("bl far\nnop\nld 3, .far_at@toc(2)")
        + ".section .toc,\"aw\"
        .far_at: .tc far[TC], far
        .data
        .global pointer
        pointer: .long near, far";
    let linked = link(&[&source], |program| program.imports = vec![import("near", 1), import("far", 2)]);
    let (module, memory) = read(&linked);
    let pointer = linked.symbol("pointer").unwrap();
    let [near, far] = [0, 4].map(|n| word(&memory, pointer + n));
    assert_eq!(word(&memory, linked.toc - 0x8000 + 4), far, "the same wherever it is taken");
    let places: Vec<u32> = module.imports[0].functions.iter().map(|&(_, place)| place).collect();
    for (descriptor, place) in [(near, places[0]), (far, places[1])] {
        assert_eq!(word(&memory, descriptor + 4), linked.toc);
        let stub = word(&memory, descriptor);
        assert!(linked.stubs.iter().all(|&(_, called)| called != stub), "a stub of its own");
        assert_eq!(word(&memory, stub + 4) & 0xffff, place.wrapping_add(0x8000) >> 16);
        assert_eq!(word(&memory, stub + 8) & 0xffff, place & 0xffff);
        assert_eq!(word(&memory, stub + 12), 0x6000_0000, "the caller's frame stays as it is");
    }
    let code = word(&memory, linked.entry);
    let to = linked.stubs.iter().find(|(name, _)| name == "far").unwrap().1;
    assert_eq!(word(&memory, code), 0x4800_0001 | to.wrapping_sub(code) & 0x03ff_fffc, "a call goes to the other");
    let jump = linked_with_import(&start("b far"));
    assert!(matches!(jump, Error::Relocation { what, .. } if what.contains("only a call")));
}

fn linked_with_import(source: &str) -> Error {
    linked(&[source], |program| program.imports = vec![import("far", 2)]).expect_err("it cannot be linked")
}

/// The list of a variable's references: of each its kind, its place and what is added.
fn references(memory: &Memory, list: u32) -> Vec<[u32; 3]> {
    (0..64).map(|n| [0, 4, 8].map(|at| word(memory, list + 12 * n + at))).take_while(|row| row[0] != 0).collect()
}

#[test]
fn variables_are_imported_and_exported() {
    let source = start("lis 4, count@ha\nlwz 4, count+4@l(4)\nld 5, .count_at@toc(2)")
        + ".section .toc,\"aw\"
        .count_at: .tc count[TC], count
        .data
        .global mine
        mine:   .long count+8, 5";
    let set = |program: &mut Program| {
        program.imports = vec![import("far", 2)];
        program.variable_imports = vec![import("count", 7), import("unused", 8)];
        program.variable_imports[1].library = "third".to_owned();
        let library = Some("mine".to_owned());
        program.exports = vec![Export { library: library.clone(), symbol: "_start".to_owned(), id: 3 }];
        program.variable_exports = vec![Export { library, symbol: "mine".to_owned(), id: 4 }];
    };
    let linked = link(&[&source], set);
    let (module, memory) = read(&linked);
    let mine = linked.symbol("mine").unwrap();
    let [exported] = &module.exports[..] else { panic!("one exported library") };
    assert_eq!((&exported.functions[..], &exported.variables[..]), (&[(3, linked.entry)][..], &[(4, mine)][..]));
    let [other, third] = &module.imports[..] else { panic!("two imported libraries") };
    assert_eq!((other.functions.len(), other.variables.len(), third.functions.len()), (1, 1, 0));
    let code = word(&memory, linked.entry);
    assert_eq!(other.variables[0].0, 7);
    assert_eq!(
        references(&memory, other.variables[0].1),
        [[6, code + 2, 0], [4, code + 6, 4], [1, linked.toc - 0x8000 + 4, 0], [1, mine, 8]],
        "two halves, the lower word of a doubleword, and a word"
    );
    assert_eq!(references(&memory, third.variables[0].1), [] as [[u32; 3]; 0]);

    let near = start("addis 3, 2, count@toc@ha");
    let near = self::linked(&[&near], |program| program.variable_imports = vec![import("count", 7)]);
    assert!(matches!(near, Err(Error::Relocation { what, .. }) if what.contains("a variable of another module")));
    let missing = self::linked(&[&start("")], |program| {
        program.variable_exports = vec![Export { library: None, symbol: "_start".to_owned(), id: 1 }];
    });
    assert_eq!(missing, Err(Error::NoEntry("_start".to_owned())), "a function is no variable");
}

const MODULE: &str = "
    .section .opd,\"aw\"
    .global module_start, module_stop, give
    module_start: .quad .module_start, .TOC.@tocbase, 0
    module_stop:  .quad .module_stop, .TOC.@tocbase, 0
    give:         .quad .give, .TOC.@tocbase, 0
    .text
    .module_start: li    3, 0
            blr
    .module_stop: li     3, 0
            blr
    .give:  lis   4, number@ha
            lwz   4, number@l(4)
            addis 5, 2, text@toc@ha
            addi  5, 5, text@toc@l
            bl    far
            nop
            ld    6, .number_at@toc(2)
            blr
    .section .toc,\"aw\"
    .number_at: .tc number[TC], number
    .rodata
    .global text
    text:   .asciz \"a line\"
            .balign 8
    .global across
    across: .quad .give-., 0
    .data
    .global number, pointer
    number: .long 7
    pointer: .long give, far, 0
    .bss
    .global zeroed
    zeroed: .space 32";

fn module() -> Program {
    let mut module = Program::module("a_module");
    module.add("module.o", &object(MODULE)).unwrap();
    module.imports = vec![import("far", 2)];
    let export = |library: Option<&str>, symbol: &str, id| Export { library: library.map(str::to_owned), symbol: symbol.to_owned(), id };
    module.exports =
        vec![export(None, "module_start", MODULE_START), export(None, "module_stop", MODULE_STOP), export(Some("mine"), "give", 5)];
    module.variable_exports = vec![export(Some("mine"), "number", 6)];
    module
}

#[test]
fn a_module_works_wherever_its_segments_are_put() {
    let linked = module().link().unwrap_or_else(|error| panic!("{error}"));
    let module = Module::read(&linked.file).unwrap_or_else(|error| panic!("{error:#}"));
    assert!(module.relocatable);
    assert_eq!((module.name.as_deref(), module.entry, module.toc), (Some("a_module"), 0, linked.toc));
    let kinds: Vec<(u32, u32)> = module.segments.iter().map(|segment| (segment.kind, segment.flags)).collect();
    assert_eq!(kinds, [(1, 5), (1, 6), (0x7000_00a4, 0)]);
    let (data, size) = (module.segments[1].address as u32, module.segments[1].size as u32);
    assert!(linked.symbol("zeroed").unwrap() + 32 <= data + size);

    // The second segment goes below the first, so no distance between them is as linked.
    let to = [0x0200_0000u32, 0x0100_0000, 0];
    let (memory, module) = module.placed(&linked.file, &to.map(u64::from)).unwrap();
    let at = |name: &str| {
        let address = linked.symbol(name).unwrap_or_else(|| panic!("no {name}"));
        if address >= data { address - data + to[1] } else { address + to[0] }
    };
    let toc = linked.toc - data + to[1];
    assert_eq!(module.toc, toc);
    let [own, mine] = &module.exports[..] else { panic!("two exported libraries") };
    assert_eq!(own.functions, [(MODULE_START, at("module_start")), (MODULE_STOP, at("module_stop"))]);
    assert_eq!((&mine.functions[..], &mine.variables[..]), (&[(5, at("give"))][..], &[(6, at("number"))][..]));
    let give = word(&memory, at("give"));
    assert!((to[0]..to[0] + 0x1000).contains(&give), "the code is in the first segment");
    assert_eq!(word(&memory, at("give") + 4), toc);

    // The halves of an address in the code, and a distance from the table of contents.
    let [upper, lower] = [0, 4].map(|n| word(&memory, give + n));
    assert_eq!((upper << 16).wrapping_add(lower as u16 as i16 as u32), at("number"));
    let [upper, lower] = [8, 12].map(|n| word(&memory, give + n));
    assert_eq!(toc.wrapping_add(upper << 16).wrapping_add(lower as u16 as i16 as u32), at("text"));
    assert_eq!(memory.at(u64::from(at("text"))).unwrap()[..7], *b"a line\0");
    assert_eq!(word(&memory, toc - 0x8000 + 4), at("number"));
    assert_eq!([0, 4].map(|n| word(&memory, at("across") + n)), [0, give - at("across")], "a distance from one segment to the other");

    // The stub reads the place the loader fills, where that is now; and so does the other one.
    let (_, place) = module.imports[0].functions[0];
    assert!((to[1]..to[1] + size).contains(&place));
    let pointer = word(&memory, at("pointer") + 4);
    assert_eq!((word(&memory, at("pointer")), word(&memory, pointer + 4)), (at("give"), toc));
    for stub in [linked.stubs[0].1 + to[0], word(&memory, pointer)] {
        let [upper, lower] = [4, 8].map(|n| word(&memory, stub + n));
        assert_eq!((upper, lower), (0x658c_0000 | place.wrapping_add(0x8000) >> 16, 0x818c_0000 | place & 0xffff));
    }
}

#[test]
fn what_a_module_s_loader_cannot_do_is_refused() {
    let refused = |source: &str| {
        let mut module = Program::module("a_module");
        module.add("module.o", &object(source)).unwrap();
        module.link().expect_err("it cannot be linked").to_string()
    };
    assert!(refused(".text\ncode: .long data-.\n.data\ndata: .long 0").contains("the other segment"));
    assert!(refused(".text\ncode: addi 3, 2, code@toc").contains("the other segment"));
    assert!(refused(".section .tdata\n.long 1").contains("thread"));
    let mut long = Program::module("a name of more than twenty-seven bytes");
    long.add("module.o", &object(MODULE)).unwrap();
    long.imports = vec![import("far", 2)];
    assert!(matches!(long.link(), Err(Error::Object { .. })));
    // What is missing is said before anything else.
    let mut short = Program::module("a_module");
    short.add("module.o", &object(MODULE)).unwrap();
    assert!(matches!(short.link(), Err(Error::Undefined(list)) if list[0].symbol == "far"));
}
