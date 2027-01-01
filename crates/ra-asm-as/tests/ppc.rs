//! PowerPC against `ra-asm-ppc`'s disassembler: what it prints for a word assembles to a word it
//! prints the same for, a text of its kind assembles to the word that reads back as that text, and
//! a source text with labels makes the program its listing says.

use std::collections::BTreeSet;

use ra_asm_as::{Cpu, Ppc, RelocKind, assemble, assemble_source};
use ra_asm_ppc::disasm::disassemble;

/// A processor with the doubleword instructions, which the disassembler reads.
const WIDE: Cpu = Cpu::Ppc(Ppc { doubleword: true, paired: false, vector: false });

/// The words of a test: for each primary opcode, a run of words whose other bits are spread by a
/// multiplication, so that every extended opcode is met.
fn words() -> impl Iterator<Item = u32> {
    (0..64u32).flat_map(|primary| {
        (0..6000u32).map(move |n| {
            let spread = (n + 1).wrapping_mul(0x9e37_79b9).wrapping_add(primary.wrapping_mul(0x85eb_ca6b));
            (primary << 26) | ((spread >> 6) ^ (spread & 0x3f)) & 0x03ff_ffff
        })
    })
}

/// The disassembler prints an overflow form of the multiplies that keep the high half, which the
/// processor does not have.
fn has_no_such_form(text: &str) -> bool {
    text.starts_with("mulh") && text.split(' ').next().is_some_and(|name| name.trim_end_matches('.').ends_with('o'))
}

#[test]
fn what_the_disassembler_prints_assembles_back() {
    let mut names = BTreeSet::new();
    let mut count = 0;
    for address in [0x8000_3100_u64, 0xffff_fff0] {
        for word in words() {
            let Some(text) = disassemble(word, address) else { continue };
            if has_no_such_form(&text) {
                continue;
            }
            let back = assemble(WIDE, &text, address).unwrap_or_else(|error| panic!("{word:08x} `{text}`: {error}"));
            assert_eq!(disassemble(back, address).as_deref(), Some(text.as_str()), "{word:08x} came back as {back:08x}");
            // The word the text made is the one the same text makes again.
            assert_eq!(assemble(WIDE, &text, address), Ok(back));
            names.insert(text.split(' ').next().unwrap().to_owned());
            count += 1;
        }
    }
    assert!(count > 500_000, "{count} words were read");
    assert!(names.len() > 300, "{} names were met", names.len());
}

/// Words with no bit outside an instruction's fields set: the text of each assembles to the word
/// itself.
#[test]
fn a_word_comes_back_as_itself() {
    let words = [
        0x9421_fff0_u32, // stwu 1, -16(1)
        0x7c08_02a6,     // mflr 0
        0x7c08_03a6,     // mtlr 0
        0x7d89_03a6,     // mtctr 12
        0x4e80_0020,     // blr
        0x4e80_0421,     // bctrl
        0x3860_0001,     // li 3, 1
        0x3c80_8000,     // lis 4, -32768
        0x7c7f_1b78,     // mr 31, 3
        0x5463_103a,     // slwi 3, 3, 2
        0x5463_c23e,     // srwi 3, 3, 8
        0x5464_043e,     // clrlwi 4, 3, 16
        0x5464_0038,     // clrrwi 4, 3, 3
        0x5464_6226,     // rlwinm 4, 3, 12, 8, 19
        0x7c64_2a14,     // add 3, 4, 5
        0x7c64_2e15,     // addo. 3, 4, 5
        0x7c64_2850,     // sub 3, 5, 4
        0x7c64_00d0,     // neg 3, 4
        0x7c64_2b96,     // divwu 3, 4, 5
        0x7c83_2e70,     // srawi 3, 4, 5
        0x7c83_0034,     // cntlzw 3, 4
        0x2c03_0000,     // cmpwi 3, 0
        0x2b84_0005,     // cmplwi 7, 4, 5
        0x7c23_2000,     // cmpd 3, 4
        0x7c64_282e,     // lwzx 3, 4, 5
        0x7c64_2d2e,     // stfsx 3, 4, 5
        0xc823_0008,     // lfd 1, 8(3)
        0xfc22_182a,     // fadd 1, 2, 3
        0xec22_00f2,     // fmuls 1, 2, 3
        0xfc22_20fa,     // fmadd 1, 2, 3, 4
        0xfc20_1090,     // fmr 1, 2
        0xfc00_081e,     // fctiwz 0, 1
        0xff81_1000,     // fcmpu 7, 1, 2
        0xe841_0028,     // ld 2, 40(1)
        0xf821_ff91,     // stdu 1, -112(1)
        0x7864_1f24,     // sldi 4, 3, 3
        0x7864_e8c2,     // srdi 4, 3, 3
        0x7864_0020,     // clrldi 4, 3, 32
        0x7c64_07b4,     // extsw 4, 3
        0x7c64_29d2,     // mulld 3, 4, 5
        0x7d80_0026,     // mfcr 12
        0x4400_0002,     // sc
        0x6000_0000,     // nop
        0x6063_ffff,     // ori 3, 3, 65535
    ];
    for address in [0x8000_3100_u64, 0x1000] {
        for word in words {
            let text = disassemble(word, address).unwrap_or_else(|| panic!("{word:08x} is no instruction"));
            assert_eq!(assemble(WIDE, &text, address), Ok(word), "`{text}`");
        }
    }
    // The branches, whose text is the address they go to.
    for (word, address) in [(0x4800_0101_u32, 0x100_u64), (0x4bff_fff0, 0x8000_3100), (0x4082_fff8, 0x100), (0x419e_0010, 0x100)] {
        let text = disassemble(word, address).unwrap();
        assert_eq!(assemble(WIDE, &text, address), Ok(word), "`{text}`");
    }
}

/// Texts as a programmer writes them, each read back as the disassembler names the word.
#[test]
fn a_text_reads_back() {
    let lines = [
        ("addi r3, r1, 8", "addi 3, 1, 8"),
        ("or 31, 3, 3", "mr 31, 3"),
        ("rlwinm 3, 3, 2, 0, 29", "slwi 3, 3, 2"),
        ("rotrwi 3, 4, 8", "rotlwi 3, 4, 24"),
        ("subf 3, 5, 4", "sub 3, 4, 5"),
        ("subi 3, 3, 1", "addi 3, 3, -1"),
        ("la 3, 8(4)", "addi 3, 4, 8"),
        ("cmpw cr0, 3, 4", "cmpw 3, 4"),
        ("cmpi 1, 0, 3, -1", "cmpwi 1, 3, -1"),
        ("beq 0x1010", "bt 2, 0x1010"),
        ("bne cr7, 0x1010", "bf 30, 0x1010"),
        ("bgel 0x1010", "bfl 0, 0x1010"),
        ("bdnzl 0xff0", "bdnzl 0xff0"),
        ("bdzf eq, 0x1010", "bc 2, 2, 0x1010"),
        ("bnelr", "bclr 4, 2"),
        ("bltctr cr1", "bcctr 12, 4"),
        ("bctr", "bctr"),
        ("mtxer 3", "mtxer 3"),
        ("mfspr 3, 9", "mfctr 3"),
        ("mfocrf 3, 128", "mfocrf 3, 128"),
        ("rotldi 3, 4, 8", "rotldi 3, 4, 8"),
        ("rotrdi 3, 4, 8", "rotldi 3, 4, 56"),
        ("clrrdi 3, 4, 4", "rldicr 3, 4, 0, 59"),
        ("extrdi 3, 4, 8, 16", "rldicl 3, 4, 24, 56"),
        ("sradi 3, 4, 33", "sradi 3, 4, 33"),
        ("lfs f1, 0(r3)", "lfs 1, 0(3)"),
        ("fsel 1, 2, 3, 4", "fsel 1, 2, 3, 4"),
    ];
    for (line, reads) in lines {
        let word = assemble(WIDE, line, 0x1000).unwrap_or_else(|error| panic!("`{line}`: {error}"));
        assert_eq!(disassemble(word, 0x1000).as_deref(), Some(reads), "`{line}` made {word:08x}");
    }
}

const PROGRAM: &str = r#"
        .text
        .global start
start:  stwu 1, -16(1)          # the frame
        mflr 0
        stw 0, 20(1)
        lis 3, message@ha
        addi 3, 3, message@l
        li 4, 3
        mtctr 4
loop:   lbzu 5, 1(3)
        cmpwi 5, 0
        beq done
        bdnz loop
done:   bl leaf
        lwz 0, 20(1)
        mtlr 0
        addi 1, 1, 16
        blr
leaf:   blr
        .data
message: .asciz "abc"
"#;

fn listing(bytes: &[u8], base: u64) -> Vec<String> {
    let words = bytes.as_chunks::<4>().0.iter().enumerate();
    words.map(|(n, word)| disassemble(u32::from_be_bytes(*word), base + 4 * n as u64).unwrap()).collect()
}

#[test]
fn a_source_text_makes_its_program() {
    let object = assemble_source(Cpu::GAMECUBE, PROGRAM).unwrap_or_else(|error| panic!("{error}"));
    // The branches to labels of the section are filled in; the halves of the address wait.
    let kinds: Vec<RelocKind> = object.sections[0].relocs.iter().map(|reloc| reloc.kind).collect();
    assert_eq!(kinds, [RelocKind::PpcHa16, RelocKind::PpcLo16]);
    assert!(object.symbol("start").unwrap().global);

    let image = object.image(0x8000_3100).unwrap();
    let expected = [
        "stwu 1, -16(1)",
        "mflr 0",
        "stw 0, 20(1)",
        "lis 3, -32768",
        "addi 3, 3, 12612",
        "li 4, 3",
        "mtctr 4",
        "lbzu 5, 1(3)",
        "cmpwi 5, 0",
        "bt 2, 0x8000312c",
        "bdnz 0x8000311c",
        "bl 0x80003140",
        "lwz 0, 20(1)",
        "mtlr 0",
        "addi 1, 1, 16",
        "blr",
        "blr",
    ];
    assert_eq!(listing(&image[..68], 0x8000_3100), expected);
    assert_eq!(&image[68..], b"abc\0");
}

#[test]
fn the_halves_of_an_address_add_up() {
    let object = assemble_source(Cpu::GAMECUBE, PROGRAM).unwrap();
    // Where the lower half is negative as a signed number, the upper half is one more.
    for base in [0x8000_3100_u64, 0x8000_7ff0, 0x8000_8000, 0x8000_fffc] {
        let image = object.image(base).unwrap();
        let word = |at: usize| u32::from_be_bytes(image[at..at + 4].try_into().unwrap());
        let upper = (word(12) & 0xffff) << 16;
        let lower = (word(16) & 0xffff) as u16 as i16;
        assert_eq!(u64::from(upper.wrapping_add_signed(i32::from(lower))), base + 68);
    }
}

#[test]
fn a_symbol_of_elsewhere_is_left_to_the_linker() {
    let source = "bl elsewhere\nlis 3, far+8@h\nori 3, 3, far+8@l\nb near\n.data\nnear: .word elsewhere\n";
    let object = assemble_source(Cpu::GAMECUBE, source).unwrap();
    let relocs: Vec<(u64, RelocKind, &str, i64)> =
        object.sections[0].relocs.iter().map(|reloc| (reloc.offset, reloc.kind, reloc.symbol.as_str(), reloc.addend)).collect();
    assert_eq!(
        relocs,
        [
            (0, RelocKind::PpcRel24, "elsewhere", 0),
            (4, RelocKind::PpcHi16, "far", 8),
            (8, RelocKind::PpcLo16, "far", 8),
            (12, RelocKind::PpcRel24, "near", 0),
        ]
    );
    assert_eq!(object.undefined(), ["elsewhere", "far"]);
}
