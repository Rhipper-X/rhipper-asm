//! What a C compiler writes for the 64-bit PowerPC: its directives, its local labels and the
//! distances between labels, held to the bytes, the symbols and the records they stand for.

use ra_asm_as::{Common, Cpu, Error, Object, RelocKind, SymbolKind, assemble_source};

fn ps3(source: &str) -> Object {
    assemble_source(Cpu::PS3, source).unwrap_or_else(|error| panic!("{error}"))
}

fn refused(source: &str) -> (usize, Error) {
    let error = assemble_source(Cpu::PS3, source).expect_err("it is refused");
    (error.line, error.error)
}

fn bytes<'a>(object: &'a Object, name: &str) -> &'a [u8] {
    &object.sections.iter().find(|section| section.name == name).unwrap_or_else(|| panic!("no section {name}")).bytes
}

fn words(object: &Object, name: &str) -> Vec<u32> {
    bytes(object, name).as_chunks::<4>().0.iter().map(|word| u32::from_be_bytes(*word)).collect()
}

fn relocs<'a>(object: &'a Object, name: &str) -> Vec<(u64, RelocKind, &'a str, i64)> {
    let section = object.sections.iter().find(|section| section.name == name).unwrap_or_else(|| panic!("no section {name}"));
    section.relocs.iter().map(|reloc| (reloc.offset, reloc.kind, reloc.symbol.as_str(), reloc.addend)).collect()
}

/// A function that counts an array up, in the form a compiler gives it.
const FUNCTION: &str = r#"
        .text
        .file   "count.c"
        .machine ppc64
        .globl  count                   # -- Begin function count
        .p2align 2
        .type   count,@function
        .section .opd,"aw",@progbits
count:
        .p2align 3
        .quad   .Lfunc_begin0
        .quad   .TOC.@tocbase
        .quad   0
        .text
.Lfunc_begin0:
        .cfi_startproc
        cmplwi  4, 0
        beqlr-  0
        mtctr   4
        .p2align 4
.LBB0_1:
        lwz     5, 0(3)
        addi    5, 5, 1
        stw     5, 0(3)
        addi    3, 3, 4
        bdnz+   .LBB0_1
        blr
        .long   0
        .quad   0
.Lfunc_end0:
        .size   count, .Lfunc_end0-.Lfunc_begin0
        .cfi_endproc
        .type   .L.str,@object
        .section .rodata.str1.1,"aMS",@progbits,1
.L.str:
        .asciz  "\001\tend\0179"
        .size   .L.str, 7
        .type   own,@object
        .local  own
        .comm   own,12,4
        .type   shared,@object
        .comm   shared,40,8
        .ident  "a compiler"
        .section ".note.GNU-stack","",@progbits
"#;

#[test]
fn a_compiler_s_function_is_its_bytes() {
    let object = ps3(FUNCTION);
    // The loop starts at a multiple of sixteen, and what is run into before it does nothing.
    assert_eq!(
        words(&object, ".text"),
        [
            0x2804_0000, // cmplwi 4, 0
            0x4dc2_0020, // beqlr-
            0x7c89_03a6, // mtctr 4
            0x6000_0000, // nop
            0x80a3_0000, // lwz 5, 0(3)
            0x38a5_0001, // addi 5, 5, 1
            0x90a3_0000, // stw 5, 0(3)
            0x3863_0004, // addi 3, 3, 4
            0x4320_fff0, // bdnz+ back
            0x4e80_0020, // blr
            0,
            0,
            0,
        ]
    );
    assert_eq!(relocs(&object, ".opd"), [(0, RelocKind::Abs64, ".Lfunc_begin0", 0), (8, RelocKind::PpcTocBase, ".TOC.", 0)]);
    assert_eq!(bytes(&object, ".rodata.str1.1"), b"\x01\tend\x0f9\0");
    assert_eq!(object.file.as_deref(), Some("count.c"));

    let count = object.symbol("count").unwrap();
    assert_eq!((count.kind, count.size, count.global, count.weak), (SymbolKind::Function, 52, true, false));
    let text = object.symbol(".L.str").unwrap();
    assert_eq!((text.kind, text.size, text.global), (SymbolKind::Object, 7, false));
    // Storage of the object's own is in its `.bss`; the other a linker makes one of.
    let own = object.symbol("own").unwrap();
    assert_eq!((object.sections[own.section].name.as_str(), own.offset, own.global), (".bss", 0, false));
    assert_eq!(bytes(&object, ".bss").len(), 12);
    assert_eq!(object.commons, [Common { name: "shared".to_owned(), size: 40, align: 8 }]);
}

/// The sections (name, type, flags, size, alignment, size of a record) and the symbols (name,
/// value, size, `st_info`, section) of a 64-bit file.
#[allow(clippy::type_complexity)]
fn tables(elf: &[u8]) -> (Vec<(String, u32, u64, u64, u64, u64)>, Vec<(String, u64, u64, u8, u16)>) {
    let half = |at: usize| u16::from_be_bytes(elf[at..at + 2].try_into().unwrap());
    let word = |at: usize| u32::from_be_bytes(elf[at..at + 4].try_into().unwrap());
    let wide = |at: usize| u64::from_be_bytes(elf[at..at + 8].try_into().unwrap());
    let text = |at: usize| elf[at..].split(|&byte| byte == 0).next().map(|name| String::from_utf8(name.to_vec()).unwrap()).unwrap();
    let header = |n: usize| wide(0x28) as usize + 64 * n;
    let offset = |n: usize| wide(header(n) + 0x18) as usize;
    let titles = offset(half(0x3e) as usize);
    let sections: Vec<_> = (0..half(0x3c) as usize)
        .map(header)
        .map(|at| (text(titles + word(at) as usize), word(at + 4), wide(at + 8), wide(at + 0x20), wide(at + 0x30), wide(at + 0x38)))
        .collect();
    let table = sections.iter().position(|section| section.1 == 2).unwrap();
    let strings = offset(word(header(table) + 0x28) as usize);
    let symbols = (0..sections[table].3 as usize / 24)
        .map(|n| offset(table) + 24 * n)
        .map(|at| (text(strings + word(at) as usize), wide(at + 8), wide(at + 16), elf[at + 4], half(at + 6)))
        .collect();
    (sections, symbols)
}

#[test]
fn the_file_says_what_the_directives_said() {
    let source = format!(
        "{FUNCTION}
        .section .tbss,\"awT\",@nobits
        each:   .zero 8
        .data
        .weak   mine, theirs
        mine:   .long theirs
        .section .init_array,\"aw\",@init_array
                .quad count
        "
    );
    let (sections, symbols) = tables(&ps3(&source).to_elf64().unwrap());
    let section = |name: &str| {
        let (_, kind, flags, size, align, entry) = sections.iter().find(|section| section.0 == name).unwrap_or_else(|| panic!("no {name}"));
        (*kind, *flags, *size, *align, *entry)
    };
    assert_eq!(section(".opd"), (1, 3, 24, 8, 0));
    assert_eq!(section(".text"), (1, 6, 52, 16, 0));
    assert_eq!(section(".rodata.str1.1"), (1, 0x32, 8, 4, 1), "equal strings may be made one");
    assert_eq!(section(".note.GNU-stack"), (1, 0, 0, 4, 0), "no part of the program");
    assert_eq!(section(".tbss"), (8, 0x403, 8, 4, 0));
    assert_eq!(section(".init_array").0, 14);
    let symbol = |name: &str| {
        let (_, value, size, info, place) = symbols.iter().find(|symbol| symbol.0 == name).unwrap_or_else(|| panic!("no {name}"));
        let place = sections.get(*place as usize).map_or(format!("{place:#x}"), |section| section.0.clone());
        (*value, *size, *info, place)
    };
    assert_eq!(symbol("count.c"), (0, 0, 4, "0xfff1".to_owned()), "the source's name");
    assert_eq!(symbol("count"), (0, 52, 0x12, ".opd".to_owned()), "a global function");
    assert_eq!(symbol("own"), (0, 0, 1, ".bss".to_owned()));
    assert_eq!(symbol("shared"), (8, 40, 0x11, "0xfff2".to_owned()), "its alignment is where others have their value");
    assert_eq!(symbol("each").2, 6, "a name of a thread's own data");
    assert_eq!(symbol("mine"), (0, 0, 0x20, ".data".to_owned()));
    assert_eq!(symbol("theirs"), (0, 0, 0x20, String::new()), "weak, and defined nowhere");
}

#[test]
fn numbers_name_the_nearest_label() {
    let object = ps3("
        1:      b     1f
                bne+  1b
        1:      b     1b
                beq   2f
                b     .+8
                bl    .
        2:      blr
        .data
                .long 2b, 2b-1b");
    assert_eq!(words(&object, ".text"), [0x4800_0008, 0x40e2_fffc, 0x4800_0000, 0x4182_000c, 0x4800_0008, 0x4800_0001, 0x4e80_0020]);
    assert_eq!(words(&object, ".data"), [0, 16]);
    // Of the labels with a number, the object keeps the one a linker needs.
    assert_eq!(object.symbols.len(), 1);
    assert_eq!(relocs(&object, ".data"), [(0, RelocKind::Abs32, object.symbols[0].name.as_str(), 0)]);
    assert_eq!(object.symbols[0].offset, 24);
    assert_eq!(refused("nop\nb 1b"), (2, Error::Symbol("1b".to_owned())));
    assert_eq!(refused("1: nop\nb 1f"), (2, Error::Symbol("1f".to_owned())));
}

#[test]
fn data_may_be_an_expression() {
    let object = ps3("
        .data
        start:  .byte  4*(2+1), -1, 1<<4|1");
    assert_eq!(bytes(&object, ".data"), [12, 0xff, 17]);
    let object = ps3("
        .data
        start:  .short end-start, -2, 0x1234
                .zero  2
                .quad  end-start-1
        end:    .long  .-start, far-., far+4-start
                .quad  far-end
                .8byte far+8");
    assert_eq!(bytes(&object, ".data")[..20], [0, 16, 0xff, 0xfe, 0x12, 0x34, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 0, 0, 16]);
    // A distance to another object's name is counted from the place.
    assert_eq!(
        relocs(&object, ".data"),
        [
            (20, RelocKind::PpcRel32, "far", 4),
            (24, RelocKind::PpcRel32, "far", 28),
            (28, RelocKind::PpcRel64, "far", 12),
            (36, RelocKind::Abs64, "far", 8),
        ]
    );
    assert_eq!(refused(".data\n.long 1\n.long far-near"), (3, Error::Symbol("near".to_owned())));
    assert!(matches!(refused(".data\na: .space 300\n.byte .-a"), (3, Error::Range(_))));
}

#[test]
fn padding_has_what_it_is_told() {
    let object = ps3("
        .data
                .byte 1
                .p2align 2, 0xee
                .byte 2
                .p2align 3,, 2
                .byte 3
                .balign 4
        .text
                blr
                .balign 8
                nop
                .p2align 3, 0");
    assert_eq!(bytes(&object, ".data"), [1, 0xee, 0xee, 0xee, 2, 3, 0, 0], "three bytes are more than the two allowed");
    assert_eq!(words(&object, ".text"), [0x4e80_0020, 0x6000_0000, 0x6000_0000, 0]);
}

#[test]
fn what_is_not_taken_is_refused() {
    assert!(matches!(refused(".section .text.a,\"axG\",@progbits,a,comdat"), (1, Error::Directive(_))), "a group");
    assert!(matches!(refused(".section .a,\"aw\"\n.section .a,\"ax\""), (2, Error::Directive(_))), "two kinds of one section");
    assert!(matches!(refused(".type a,@something"), (1, Error::Directive(_))));
    assert!(matches!(refused(".comm a,4,3"), (1, Error::Directive(_))));
    assert_eq!(refused("a: nop\n.size a, far-a"), (2, Error::Symbol("far".to_owned())));
    // A branch to a weak name waits: another object's may take its place.
    let object = ps3(".weak a\na: blr\nb a");
    assert_eq!(relocs(&object, ".text"), [(4, RelocKind::PpcRel24, "a", 0)]);
}
