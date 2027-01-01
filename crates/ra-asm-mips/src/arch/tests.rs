use super::*;

#[test]
fn the_rows_make_a_table() {
    assert_eq!(Mips::machine().table.rows().len(), FORMS.len());
    assert_eq!(Mips::r5900_machine().table.rows().len(), FORMS.len() + R5900_FORMS.len());
    assert_eq!(Mips::allegrex_machine().table.rows().len(), FORMS.len() + ALLEGREX.len());
}

#[test]
fn an_allegrex_code_names_its_own_form() {
    let allegrex = Mips { allegrex: true, ..Mips::default() };
    // `bc1t`, a delayed branch of the Allegrex's FPU; on the R5900 the row at its index is another.
    let instr = allegrex.decode(&0x4501_0003u32.to_le_bytes(), 0x10_0000).unwrap();
    assert_eq!(instr.mnemonic, "bc1t");
    assert_eq!(Mips::delay(&instr), Delay::Slot);
}

#[test]
fn the_r5900_rows_decode_only_for_the_r5900() {
    let (mips, ee) = (Mips::default(), Mips { r5900: true, ..Mips::default() });
    // `sq $11, 0($sp)`, `paddw $11, $9, $10`, and `sd $ra, 8($sp)`, which MIPS III has too.
    let name = |arch: Mips, word: u32| arch.decode(&word.to_le_bytes(), 0x10_0000).map(|i| i.mnemonic);
    assert_eq!(name(ee, 0x7fab_0000).as_deref(), Some("sq"));
    assert_eq!(name(mips, 0x7fab_0000), None);
    assert_eq!(name(ee, 0x712a_5808).as_deref(), Some("paddw"));
    assert_eq!(name(mips, 0x712a_5808), None);
    assert_eq!(name(ee, 0xffbf_0008).as_deref(), Some("sd"));
    assert_eq!(name(mips, 0xffbf_0008), None);
    // `madd.s $f3, $f1, $f2`, `bc1t` and `lwc1 $f1, 0($sp)`: the EE's FPU.
    assert_eq!(name(ee, 0x4602_08dc).as_deref(), Some("madd.s"));
    assert_eq!(name(mips, 0x4602_08dc), None);
    assert_eq!(name(ee, 0x4501_0003).as_deref(), Some("bc1t"));
    assert_eq!(name(ee, 0xc7a1_0000).as_deref(), Some("lwc1"));
}

#[test]
fn the_r3000_rows_decode_only_for_the_r3000() {
    let (mips, psx) = (Mips::default(), Mips { r3000: true, ..Mips::default() });
    let text = |arch: Mips, word: u32| arch.decode(&word.to_le_bytes(), 0xbfc0_0000).map(|i| i.text);
    // `mtc0 $zero, $12`, `mfc0 $26, $14` and `rfe`, as a kernel's exception code has them.
    assert_eq!(text(psx, 0x4080_6000).as_deref(), Some("mtc0\t$zero, $12"));
    assert_eq!(text(psx, 0x401a_7000).as_deref(), Some("mfc0\t$26, $14"));
    assert_eq!(text(psx, 0x4200_0010).as_deref(), Some("rfe"));
    // The GTE: `ctc2 $4, $21`, `lwc2 $0, 0($4)` and the command RTPS.
    let name = |word: u32| psx.decode(&word.to_le_bytes(), 0x8003_0000).map(|i| i.mnemonic);
    assert_eq!(name(0x48c4_a800).as_deref(), Some("ctc2"));
    assert_eq!(name(0xc880_0000).as_deref(), Some("lwc2"));
    assert_eq!(name(0x4a18_0001).as_deref(), Some("cop2"));
    for word in [0x4080_6000, 0x401a_7000, 0x4200_0010, 0x48c4_a800, 0xc880_0000, 0x4a18_0001] {
        assert_eq!(text(mips, word), None, "{word:#010x}");
    }
    // A row of the core keeps its code, and one of the R3000's own names its form.
    let rfe = psx.decode(&0x4200_0010u32.to_le_bytes(), 0xbfc0_0000).unwrap();
    assert_eq!(Mips::delay(&rfe), Delay::None);
    let jr = psx.decode(&0x03e0_0008u32.to_le_bytes(), 0xbfc0_0000).unwrap();
    assert_eq!(Mips::delay(&jr), Delay::Slot);
}

#[test]
fn allegrex_rows_decode() {
    let psp = Mips { allegrex: true, ..Mips::default() };
    let text = |word: u32| psp.decode(&word.to_le_bytes(), 0x10_0000).map(|i| i.text);
    let rows: &[(u32, &str)] = &[
        // SPECIAL3: the bit fields and the byte and bit shuffles.
        (0x7ca4_38c0, "ext\t$4, $5, 0x3, 0x7"),
        (0x7ca4_38c4, "ins\t$4, $5, 0x3, 0x7"),
        (0x7c03_1420, "seb\t$2, $3"),
        (0x7c03_1620, "seh\t$2, $3"),
        (0x7c03_10a0, "wsbh\t$2, $3"),
        (0x7c03_1520, "bitrev\t$2, $3"),
        // SPECIAL: the functions MIPS III gives its doubleword operations.
        (0x0064_102d, "min\t$2, $3, $4"),
        (0x0064_102c, "max\t$2, $3, $4"),
        (0x0060_1016, "clz\t$2, $3"),
        (0x0060_1017, "clo\t$2, $3"),
        (0x0064_001c, "madd\t$3, $4"),
        (0x0064_001d, "maddu\t$3, $4"),
        (0x0064_002e, "msub\t$3, $4"),
        (0x0064_002f, "msubu\t$3, $4"),
        // COP1: the loads and stores, the moves, the formats and the branches.
        (0xc7a1_0000, "lwc1\t0x1, 0x0($sp)"),
        (0xe7a1_0004, "swc1\t0x1, 0x4($sp)"),
        (0x4402_0800, "mfc1\t$2, 0x1"),
        (0x4442_0800, "cfc1\t$2, 0x1"),
        (0x4482_0800, "mtc1\t$2, 0x1"),
        (0x44c2_0800, "ctc1\t$2, 0x1"),
        (0x4602_08c0, "cop1.s\t0x3, 0x1, 0x2"),
        (0x4622_08c0, "cop1.d\t0x3, 0x1, 0x2"),
        (0x4680_08e0, "cop1.w\t0x3, 0x1"),
        (0x4500_0003, "bc1f\t0x100010"),
        (0x4501_0003, "bc1t\t0x100010"),
        (0x4502_0003, "bc1fl\t0x100010"),
        (0x4503_0003, "bc1tl\t0x100010"),
    ];
    for &(word, expected) in rows {
        assert_eq!(text(word).as_deref(), Some(expected), "{word:#010x}");
    }
}

#[test]
fn every_transfer_is_delayed_and_nothing_else_is() {
    for form in FORMS.iter().chain(R5900_FORMS).chain(ALLEGREX) {
        let transfers = matches!(form.row.flow, Flow::Jump | Flow::Branch | Flow::Call | Flow::Return);
        // The returns from an exception and from the debugger are the transfers without a slot.
        assert_eq!(form.delay != Delay::None, transfers && !matches!(form.row.name, "eret" | "dret"), "{}", form.row.name);
        assert_eq!(form.reach == Reach::Region, matches!(form.row.name, "j" | "jal"), "{}", form.row.name);
    }
}

/// The traps on an immediate, which a compiler makes of a check against a constant (a divisor
/// against zero): `teqi` and its five siblings, with the sixteen bits signed.
#[test]
fn the_traps_on_an_immediate_decode() {
    let name = |word: u32| Mips::vr4300_machine().table.decode(word).map(|decoded| decoded.row.name);
    for (word, expected) in [
        (0x04c8_0000, "tgei"),
        (0x04c9_0000, "tgeiu"),
        (0x04ca_ffff, "tlti"),
        (0x04cb_0001, "tltiu"),
        (0x04cc_0000, "teqi"),
        (0x04ce_0007, "tnei"),
    ] {
        assert_eq!(name(word), Some(expected), "{word:#010x}");
    }
    // The branches of the same opcode keep their words.
    assert_eq!(name(0x04c1_0004), Some("bgez"));
}

/// The instructions of a console's own library, which no compiler writes: code goes on after them.
#[test]
fn the_r5900_has_its_coprocessors() {
    let name = |word: u32| Mips::r5900_machine().table.decode(word).map(|decoded| decoded.row.name);
    for (word, expected) in [
        (0x0419_0000, "mtsah"),
        (0x4002_6000, "mfc0"),
        (0x4082_6000, "mtc0"),
        (0x4200_0038, "ei"),
        (0x4200_0039, "di"),
        (0x4200_0018, "eret"),
        (0x4828_0800, "qmfc2"),
        (0x4bc0_02ff, "cop2"),
        (0xd881_0000, "lqc2"),
        (0xf881_0000, "sqc2"),
    ] {
        assert_eq!(name(word), Some(expected), "{word:#010x}");
    }
}

#[test]
fn an_alias_wins_its_words() {
    let name = |word: u32| Mips::machine().table.decode(word).map(|decoded| decoded.row.name);
    assert_eq!(name(0), Some("nop"));
    assert_eq!(name(0x0000_0040), Some("sll"), "sll $zero, $zero, 1");
    assert_eq!(name(0x0040_1825), Some("move"), "or $3, $2, $zero");
    assert_eq!(name(0x0041_1825), Some("or"));
    assert_eq!(name(0x1000_0003), Some("b"));
    assert_eq!(name(0x1200_0003), Some("beqz"));
    assert_eq!(name(0x1201_0003), Some("beq"));
    assert_eq!(name(0x0411_0003), Some("bal"));
    assert_eq!(name(0x0491_0003), Some("bgezal"));
}

/// The Allegrex's own forms decode only on its decoder: on another MIPS their words are other
/// machines' instructions.
#[test]
fn the_allegrex_forms_decode_on_its_decoder_alone() {
    let name = |word: u32| Mips::allegrex_machine().table.decode(word).map(|decoded| decoded.row.name);
    assert_eq!(name(0x7c06_0804), Some("ins"), "ins $6, $zero, 0x0, 0x2");
    assert_eq!(name(0x7c02_1c20), Some("seb"));
    assert_eq!(name(0x0085_102c), Some("max"));
    assert_eq!(name(0x0080_1016), Some("clz"));
    assert_eq!(name(0x0022_1882), Some("rotr"));
    assert_eq!(name(0x0040_1825), Some("move"));
    assert!(Mips::machine().table.decode(0x0085_102c).is_none());
    assert!(Mips::machine().table.decode(0x7c06_0804).is_none());
    assert_eq!(name(0x4500_0003), Some("bc1f"));
}

#[test]
fn a_must_be_zero_field_that_is_not_is_no_instruction() {
    assert!(Mips::machine().table.decode(0x0040_1865).is_none(), "or with a shift amount");
    assert!(Mips::machine().table.decode(0x0417_0001).is_none(), "REGIMM's rt 0x17");
}
