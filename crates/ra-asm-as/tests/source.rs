//! Source texts: labels, data directives, sections, and the relocations a linker is left with.

use ra_asm_arch::Arch;
use ra_asm_as::{Cpu, Error, Object, Reloc, RelocKind, assemble_source};
use ra_asm_mips::Mips;
use ra_asm_sh::Sh4;

fn n64(source: &str) -> Object {
    assemble_source(Cpu::N64, source).unwrap_or_else(|error| panic!("{error}"))
}

fn dreamcast(source: &str) -> Object {
    assemble_source(Cpu::DREAMCAST, source).unwrap_or_else(|error| panic!("{error}"))
}

/// The text the decoder prints for each instruction of `bytes` at `base`.
fn listing(cpu: Cpu, bytes: &[u8], base: u64) -> Vec<String> {
    let text = |at: usize, word: &[u8]| match cpu {
        Cpu::Mips(mips) => mips.decode(word, base + at as u64).unwrap().text,
        Cpu::Sh4(sh4) => sh4.decode(word, base + at as u64).unwrap().text,
        Cpu::Ppc(_) => ra_asm_ppc::disasm::disassemble(u32::from_be_bytes(word.try_into().unwrap()), base + at as u64).unwrap(),
        Cpu::Arm(_) => ra_asm_as::arm_text(u32::from_le_bytes(word.try_into().unwrap()), base + at as u64).unwrap(),
    };
    bytes.chunks_exact(cpu.width()).enumerate().map(|(n, word)| text(n * cpu.width(), word)).collect()
}

#[test]
fn mips_branches_to_labels_are_filled_in() {
    let object = n64("start:
            addiu $4, $zero, 10     # a counter
        loop:
            addiu $4, $4, -1
            bnez  $4, loop
            nop
            b     done
            nop
        done:
            jr    $ra
            nop");
    assert_eq!(object.sections.len(), 1);
    let text = &object.sections[0];
    assert_eq!((text.name.as_str(), text.align), (".text", 4));
    assert_eq!(text.relocs, [] as [Reloc; 0]);
    assert_eq!(
        listing(Cpu::N64, &text.bytes, 0),
        ["addiu\t$4, $zero, 0xa", "addiu\t$4, $4, -0x1", "bnez\t$4, 0x4", "nop", "b\t0x18", "nop", "jr\t$ra", "nop"]
    );
    let offsets: Vec<(&str, u64)> = object.symbols.iter().map(|symbol| (symbol.name.as_str(), symbol.offset)).collect();
    assert_eq!(offsets, [("start", 0), ("loop", 4), ("done", 0x18)]);
}

#[test]
fn mips_addresses_are_left_to_the_linker() {
    let object = n64(".global main
        main:
            lui   $4, %hi(message)
            jal   print
            addiu $4, $4, %lo(message)
            j     main
            lw    $2, %lo(count+4)($gp)
        .data
        message: .asciz \"hi\"
            .align 2
        count: .word 1, main, 0xffffffff");
    let reloc = |offset, kind, symbol: &str, addend| Reloc { offset, kind, symbol: symbol.to_owned(), addend };
    assert_eq!(
        object.sections[0].relocs,
        [
            reloc(0, RelocKind::MipsHi16, "message", 0),
            reloc(4, RelocKind::MipsJump26, "print", 0),
            reloc(8, RelocKind::MipsLo16, "message", 0),
            reloc(12, RelocKind::MipsJump26, "main", 0),
            reloc(16, RelocKind::MipsLo16, "count", 4),
        ]
    );
    assert_eq!(object.sections[1].name, ".data");
    assert_eq!(object.sections[1].bytes, [b'h', b'i', 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff]);
    assert_eq!(object.sections[1].relocs, [reloc(8, RelocKind::Abs32, "main", 0)]);
    assert_eq!(object.undefined(), ["print"]);
    let main = object.symbol("main").unwrap();
    assert!(main.global && main.section == 0);
    assert!(!object.symbol("count").unwrap().global);
    assert_eq!(object.image(0x8000_0400), Err(Error::Symbol("print".to_owned())));
}

#[test]
fn a_mips_image_has_every_address() {
    let object = n64("main:
            lui   $4, %hi(value)
            lw    $2, %lo(value)($4)
            jal   main
            nop
        .data
            .space 0x7ffc
        value: .word main");
    let image = object.image(0x8000_0400).unwrap();
    // The value is at 0x8000840c, whose lower half is negative as the load reads it, so the upper
    // half is one more; and its word is the address of `main`.
    assert_eq!(listing(Cpu::N64, &image[..16], 0x8000_0400), ["lui\t$4, 0x8001", "lw\t$2, -0x7bf4($4)", "jal\t0x80000400", "nop"]);
    assert_eq!(image[image.len() - 4..], [0x80, 0x00, 0x04, 0x00]);
}

#[test]
fn data_is_in_the_byte_order() {
    let source = ".byte 1, -1, 0xff\n.half 0x1234\n.word 0x12345678\n.quad 0x0102030405060708\n.ascii \"a\\n\", \"\\x41\\0\"";
    let big = n64(source);
    assert_eq!(big.sections[0].bytes, [1, 0xff, 0xff, 0x12, 0x34, 0x12, 0x34, 0x56, 0x78, 1, 2, 3, 4, 5, 6, 7, 8, b'a', b'\n', b'A', 0]);
    let little = assemble_source(Cpu::Mips(Mips { big_endian: false, ..Mips::default() }), source).unwrap();
    assert_eq!(little.sections[0].bytes, [1, 0xff, 0xff, 0x34, 0x12, 0x78, 0x56, 0x34, 0x12, 8, 7, 6, 5, 4, 3, 2, 1, b'a', b'\n', b'A', 0]);
}

#[test]
fn padding_and_sections() {
    let object = n64(".rodata
            .byte 1
            .balign 8
        eight: .byte 2
            .skip 2, 0xee
        .text
            nop
        .section .rodata
        more: .byte 3");
    let names: Vec<&str> = object.sections.iter().map(|section| section.name.as_str()).collect();
    assert_eq!(names, [".rodata", ".text"]);
    assert_eq!(object.sections[0].bytes, [1, 0, 0, 0, 0, 0, 0, 0, 2, 0xee, 0xee, 3]);
    assert_eq!(object.sections[0].align, 8);
    assert_eq!(object.symbol("eight").map(|symbol| symbol.offset), Some(8));
    assert_eq!(object.symbol("more").map(|symbol| (symbol.section, symbol.offset)), Some((0, 11)));
}

#[test]
fn sh_labels_and_a_literal_pool() {
    let object = dreamcast(
        "_start:
            mov.l   stack, r15      ! the pool is past the code
            mov.l   entry, r0
            jsr     @r0
            nop
        forever:
            bra     forever
            nop
            .align 2
        stack:  .long 0x8d000000
        entry:  .long _main",
    );
    let text = &object.sections[0];
    assert_eq!(text.relocs, [Reloc { offset: 16, kind: RelocKind::Abs32, symbol: "_main".to_owned(), addend: 0 }]);
    assert_eq!(
        listing(Cpu::DREAMCAST, &text.bytes[..12], 0x8c01_0000),
        ["mov.l\t0x8c01000c,r15", "mov.l\t0x8c010010,r0", "jsr\t@r0", "nop", "bra\t0x8c010008", "nop"]
    );
    assert_eq!(text.bytes[12..], [0, 0, 0, 0x8d, 0, 0, 0, 0]);
}

#[test]
fn sh_branches_and_the_other_byte_order() {
    let source = "
        top:    tst     r1,r1
                bt      out
                add     #-1,r1
                bf.s    top
                mov.w   half,r2
        out:    rts
                nop
        half:   .short 0x1234";
    let object = dreamcast(source);
    assert_eq!(object.sections[0].relocs, [] as [Reloc; 0]);
    assert_eq!(
        listing(Cpu::DREAMCAST, &object.sections[0].bytes[..14], 0),
        ["tst\tr1,r1", "bt\t0xa", "add\t#-1,r1", "bf.s\t0x0", "mov.w\t0xe,r2", "rts", "nop"]
    );
    let big = Cpu::Sh4(Sh4 { big_endian: true, ..Sh4::default() });
    let swapped = assemble_source(big, source).unwrap();
    let pairs = |bytes: &[u8]| bytes.as_chunks::<2>().0.iter().map(|pair| [pair[1], pair[0]]).collect::<Vec<_>>().concat();
    assert_eq!(swapped.sections[0].bytes, pairs(&object.sections[0].bytes));
}

#[test]
fn an_sh_symbol_of_another_object_waits() {
    let object = dreamcast("bsr _puts\n nop\n bt elsewhere\n mov.l far_pool,r1\n mova table,r0");
    let kinds: Vec<(u64, RelocKind, &str)> = object.sections[0].relocs.iter().map(|r| (r.offset, r.kind, r.symbol.as_str())).collect();
    assert_eq!(
        kinds,
        [
            (0, RelocKind::ShBranch12, "_puts"),
            (4, RelocKind::ShBranch8, "elsewhere"),
            (6, RelocKind::ShLong8, "far_pool"),
            (8, RelocKind::ShLong8, "table")
        ]
    );
    assert_eq!(object.sections[0].bytes, [0x00, 0xb0, 0x09, 0x00, 0x00, 0x89, 0x00, 0xd1, 0x00, 0xc7]);
}

#[test]
fn errors_name_their_line() {
    let line = |source: &str| assemble_source(Cpu::N64, source).map_err(|error| (error.line, error.error));
    assert_eq!(line("nop\nfrob $2").unwrap_err(), (2, Error::Mnemonic("frob".to_owned())));
    assert_eq!(line("a: nop\na: nop").unwrap_err(), (2, Error::Duplicate("a".to_owned())));
    assert!(matches!(line("nop\n\n.bogus 1").unwrap_err(), (3, Error::Directive(_))));
    assert!(matches!(line(".byte 256").unwrap_err(), (1, Error::Range(_))));
    assert!(matches!(line(".half sym").unwrap_err(), (1, Error::Symbol(_))));
    assert!(matches!(line(".byte 1\nnop").unwrap_err(), (2, Error::Range(_))));
    assert!(matches!(line(".ascii \"open").unwrap_err(), (1, Error::Directive(_))));
    // A branch to a label too far to reach is refused at the branch's line.
    assert!(matches!(line("beqz $2, far\n.space 0x20004\nfar: nop").unwrap_err(), (1, Error::Range(_))));
    let sh = assemble_source(Cpu::DREAMCAST, "nop\nmov.l pool,r1\n.short 0\npool: .long 1").map_err(|error| error.line);
    assert_eq!(sh, Err(2), "a pool off a multiple of four");
}
