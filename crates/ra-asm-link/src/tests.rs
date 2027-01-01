//! The linker over objects the tests build themselves.

use crate::object::{Machine, Order, SHF_ALLOC, SHT_PROGBITS};
use crate::reloc::{
    R_MIPS_26, R_MIPS_32, R_MIPS_GPREL16, R_MIPS_HI16, R_MIPS_JALR, R_MIPS_LO16, R_MIPS_PC16, R_SH_DIR8WPL, R_SH_DIR8WPN, R_SH_DIR8WPZ,
    R_SH_DIR32, R_SH_IND12W, R_SH_LABEL, R_SH_REL32,
};
use crate::testing::{Build, archive};
use crate::{Archive, Error, Image, Layout, Linker, Object, Result, SymbolKind};

const NOP: u32 = 0;
const JAL: u32 = 0x0c00_0000;
const LUI: u32 = 0x3c04_0000;
const ADDIU: u32 = 0x2484_0000;
const LW_GP: u32 = 0x8f82_0000;
const BAL: u32 = 0x0411_0000;

fn link(layout: &Layout, files: &[(&str, Vec<u8>)]) -> Result<Image> {
    let mut linker = Linker::new(layout);
    for (name, file) in files {
        linker.add(name, file)?;
    }
    linker.link()
}

/// The word at `at` of a segment.
fn word(image: &Image, segment: &str, at: usize) -> u32 {
    let segment = image.segment(segment).unwrap_or_else(|| panic!("no segment {segment}"));
    Order(image.big).u32(&segment.bytes, at).expect("the segment has a word there")
}

/// A layout with its data far from its code, just below where a lower half turns negative.
fn far_layout(order: &str) -> Layout {
    let text = format!(
        "machine mips {order}\nregion ram 0x80000400 0x1000\nregion high 0x80017ffc 0x1000\n\
         output .text ram align 4\n in .text\noutput .data high align 4\n in .data\n symbol _gp start 0x10\n"
    );
    Layout::parse(&text).expect("the test's layout parses")
}

/// A MIPS program of two objects: a jump, an address in two halves, and addresses in data.
fn two_objects() -> Vec<(&'static str, Vec<u8>)> {
    let mut a = Build::new(Machine::Mips, true, false);
    let start = a.code(".start", &[JAL, LUI, ADDIU, ADDIU | 4, NOP]);
    let data = a.data(".data", &[0, 8]);
    a.global("_start", start, 0);
    let helper = a.undefined("helper");
    let value = a.undefined("value");
    let own = a.section_symbol(data);
    a.reloc(start, 0, R_MIPS_26, helper, 0);
    a.reloc(start, 0, R_MIPS_JALR, helper, 0);
    a.reloc(start, 4, R_MIPS_HI16, value, 0);
    a.reloc(start, 8, R_MIPS_LO16, value, 0);
    a.reloc(start, 12, R_MIPS_LO16, value, 0);
    a.reloc(data, 0, R_MIPS_32, helper, 0);
    a.reloc(data, 4, R_MIPS_32, own, 0);

    let mut b = Build::new(Machine::Mips, true, false);
    let text = b.code(".text", &[NOP, 0x03e0_0008, NOP]);
    let data = b.data(".data", &[1, 2, 3]);
    let bss = b.zeroed(".bss", 0x20, 8);
    b.global("helper", text, 4);
    b.global("value", data, 8);
    b.global("buffer", bss, 0);
    b.local("hidden", text, 8);
    vec![("a.o", a.finish()), ("b.o", b.finish())]
}

#[test]
fn a_mips_program_of_two_objects_is_placed_and_patched() {
    let image = link(&Layout::n64(), &two_objects()).expect("it links");
    assert_eq!(image.entry, 0x8000_0400);
    assert_eq!(image.symbol("helper"), Some(0x8000_0418));
    assert_eq!(image.symbol("value"), Some(0x8000_0430));
    assert_eq!(word(&image, ".text", 0), JAL | 0x0000_0106);
    assert_eq!(word(&image, ".text", 4), LUI | 0x8000);
    assert_eq!(word(&image, ".text", 8), ADDIU | 0x0430);
    assert_eq!(word(&image, ".text", 12), ADDIU | 0x0434);
    assert_eq!(word(&image, ".data", 0), 0x8000_0418);
    assert_eq!(word(&image, ".data", 4), 0x8000_0428, "the object's own data, and the 8 its word had");
    assert_eq!(word(&image, ".data", 16), 3);

    // The layout's names: the text's edges, and the zeroed storage behind the data.
    assert_eq!(image.symbol("__text_start"), Some(0x8000_0400));
    assert_eq!(image.symbol("__text_end"), Some(0x8000_0420));
    let bss = image.segment(".bss").expect("there is zeroed storage");
    assert!(bss.zeroed() && bss.write && !bss.execute);
    assert_eq!((bss.address, bss.size), (0x8000_0438, 0x20));
    assert_eq!(image.symbol("__bss_start"), Some(0x8000_0438));
    assert_eq!(image.symbol("__bss_end"), Some(0x8000_0458));
    assert_eq!(image.symbol("_gp"), Some(0x8000_0438 + 0x7ff0));
    assert!(image.segment(".text").is_some_and(|s| s.execute && !s.write));
    let hidden = image.symbols.iter().find(|s| s.name == "hidden").expect("a local name is kept");
    assert_eq!((hidden.address, hidden.global, hidden.kind), (0x8000_041c, false, SymbolKind::Other));

    let (start, flat) = image.flat();
    assert_eq!((start, flat.len()), (0x8000_0400, 0x34));
    assert_eq!(flat[0x20..0x24], [0x80, 0x00, 0x04, 0x18]);
}

#[test]
fn the_map_says_what_went_where() {
    let image = link(&Layout::n64(), &two_objects()).expect("it links");
    let map = image.map.to_string();
    assert!(map.contains("0x80000400 0x00000020 .text"), "{map}");
    assert!(map.contains("    0x80000400 0x00000014 a.o (.start)"), "{map}");
    assert!(map.contains("    0x80000414 0x0000000c b.o (.text)"), "{map}");
    assert!(map.contains("    0x80000418 helper"), "{map}");
    assert_eq!(image.map.outputs.iter().find(|o| o.name == ".rodata").map(|o| o.size), Some(0));
}

/// An address in two halves whose lower one is negative, with one upper half and two lower
/// ones, in both forms of relocation and both byte orders.
fn halves(big: bool, rela: bool) -> Image {
    let mut a = Build::new(Machine::Mips, big, rela);
    let (first, second) = if rela { (0, 0) } else { (8, 12) };
    let text = a.code(".text", &[LUI, ADDIU | first, ADDIU | second, JAL | if rela { 0 } else { 2 }]);
    let data = a.data(".data", &[0; 8]);
    a.global("_start", text, 0);
    let value = a.global("value", data, 0);
    let own = a.section_symbol(text);
    a.reloc(text, 0, R_MIPS_HI16, value, 8);
    a.reloc(text, 4, R_MIPS_LO16, value, 8);
    a.reloc(text, 8, R_MIPS_LO16, value, 12);
    a.reloc(text, 12, R_MIPS_26, own, 8);
    link(&far_layout(if big { "big" } else { "little" }), &[("a.o", a.finish())]).expect("it links")
}

#[test]
fn an_upper_half_counts_the_carry_of_its_lower_half() {
    for (big, rela) in [(true, false), (false, false), (true, true), (false, true)] {
        let image = halves(big, rela);
        assert_eq!(image.symbol("value"), Some(0x8001_7ffc));
        assert_eq!(word(&image, ".text", 0), LUI | 0x8002, "big {big}, rela {rela}");
        assert_eq!(word(&image, ".text", 4), ADDIU | 0x8004, "big {big}, rela {rela}");
        assert_eq!(word(&image, ".text", 8), ADDIU | 0x8008, "big {big}, rela {rela}");
        assert_eq!(word(&image, ".text", 12), JAL | (0x8000_0408 >> 2 & 0x03ff_ffff), "big {big}, rela {rela}");
    }
}

#[test]
fn an_upper_half_without_a_lower_half_is_an_error() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[LUI]);
    a.global("_start", text, 0);
    let start = a.global("other", text, 0);
    a.reloc(text, 0, R_MIPS_HI16, start, 0);
    let err = link(&far_layout("big"), &[("a.o", a.finish())]).unwrap_err();
    assert!(matches!(&err, Error::Relocation { object, at: 0, .. } if object == "a.o"), "{err}");
    assert!(err.to_string().contains("R_MIPS_LO16"), "{err}");
}

#[test]
fn gp_offsets_and_branches_are_measured() {
    let mut a = Build::new(Machine::Mips, true, false);
    // A branch's own word says -1 instruction, as an assembler leaves it for the delay slot.
    let text = a.code(".text", &[LW_GP | 4, BAL | 0xffff, NOP, NOP]);
    let data = a.data(".data", &[0; 4]);
    a.global("_start", text, 0);
    let value = a.global("value", data, 8);
    let target = a.global("target", text, 12);
    let hidden = a.local("hidden", data, 8);
    a.reloc(text, 0, R_MIPS_GPREL16, value, 0);
    a.reloc(text, 4, R_MIPS_PC16, target, 0);
    a.reloc(data, 0, crate::reloc::R_MIPS_GPREL32, hidden, 0);
    let image = link(&far_layout("big"), &[("a.o", a.finish())]).expect("it links");
    // _gp is 0x10 into the data; value + 4 is 12 into it.
    assert_eq!(word(&image, ".text", 0), LW_GP | 0xfffc);
    // From 0x80000404 to 0x8000040c less one instruction: one instruction.
    assert_eq!(word(&image, ".text", 4), BAL | 1);
    assert_eq!(word(&image, ".data", 0), 0xffff_fff8);

    // A branch too far for sixteen bits of instructions.
    let mut b = Build::new(Machine::Mips, true, false);
    let text = b.code(".text", &[BAL | 0xffff]);
    let data = b.data(".data", &[0]);
    b.global("_start", text, 0);
    let far = b.global("far", data, 0);
    b.reloc(text, 0, R_MIPS_PC16, far, 0);
    let mut layout = far_layout("big");
    layout.regions[1].start = 0x8010_0000;
    let err = link(&layout, &[("b.o", b.finish())]).unwrap_err();
    assert!(err.to_string().contains("does not reach"), "{err}");
}

#[test]
fn a_jump_out_of_its_quarter_gigabyte_is_an_error() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[JAL]);
    a.global("_start", text, 0);
    let far = a.absolute("far", 0xa000_0000);
    a.reloc(text, 0, R_MIPS_26, far, 0);
    let err = link(&far_layout("big"), &[("a.o", a.finish())]).unwrap_err();
    assert!(matches!(&err, Error::Relocation { section, .. } if section == ".text"), "{err}");
}

#[test]
fn a_superh_word_adds_the_record_and_what_the_word_had() {
    let mut a = Build::new(Machine::Sh, false, true);
    let text = a.code(".text", &[0x0009_0009, 4, 0, 0x10]);
    let data = a.data(".data", &[7, 0]);
    a.global("_start", text, 0);
    let own = a.section_symbol(text);
    let value = a.global("_value", data, 4);
    a.reloc(text, 4, R_SH_DIR32, own, 0);
    a.reloc(text, 8, R_SH_DIR32, value, 2);
    a.reloc(text, 12, R_SH_REL32, value, 0);
    a.reloc(text, 0, R_SH_LABEL, own, 0);
    a.reloc(data, 4, R_SH_DIR32, value, -4);
    let image = link(&Layout::dreamcast(), &[("a.o", a.finish())]).expect("it links");
    assert_eq!(image.entry, 0x8c01_0000);
    assert_eq!(image.symbol("_value"), Some(0x8c01_0014));
    assert_eq!(word(&image, ".text", 0), 0x0009_0009);
    assert_eq!(word(&image, ".text", 4), 0x8c01_0004);
    assert_eq!(word(&image, ".text", 8), 0x8c01_0016);
    assert_eq!(word(&image, ".text", 12), 0x8c01_0014 + 0x10 - 0x8c01_000c);
    assert_eq!(word(&image, ".data", 4), 0x8c01_0010);
    assert_eq!(image.symbol("___data_start"), Some(0x8c01_0010));
    assert_eq!(image.symbol("___bss_start"), Some(0x8c01_0020), "aligned to 32 as the layout says");
}

/// The bytes of 16-bit words in the little-endian order.
fn halves_of(words: &[u16]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Two `SuperH` objects: instructions of the first reach a function and a constant of the second.
fn superh_distances(rela: bool, constant_at: u32) -> Result<Image> {
    // `bsr`, `nop`, `bt`, `mov.l` and `mov.w` from the code, their fields empty: nothing is added
    // to the symbol.
    let words = [0xb000, 0x0009, 0x8900, 0xd100, 0x9100];
    let mut a = Build::new(Machine::Sh, false, rela);
    let text = a.raw(".text", SHT_PROGBITS, SHF_ALLOC | 4, 4, &halves_of(&words));
    a.global("_start", text, 0);
    let (far, constant) = (a.undefined("far"), a.undefined("constant"));
    a.reloc(text, 0, R_SH_IND12W, far, -4);
    a.reloc(text, 4, R_SH_DIR8WPN, far, -4);
    a.reloc(text, 6, R_SH_DIR8WPL, constant, -4);
    a.reloc(text, 8, R_SH_DIR8WPZ, constant, -4);
    let mut b = Build::new(Machine::Sh, false, rela);
    let text = b.raw(".text", SHT_PROGBITS, SHF_ALLOC | 4, 4, &halves_of(&[0x000b, 0x0009, 0, 0, 0x1234, 0, 0, 0]));
    b.global("far", text, 0);
    b.global("constant", text, constant_at);
    link(&Layout::dreamcast(), &[("a.o", a.finish()), ("b.o", b.finish())])
}

#[test]
fn a_superh_instruction_holds_the_distance_to_another_object() {
    for rela in [true, false] {
        let image = superh_distances(rela, 8).expect("it links");
        assert_eq!((image.symbol("far"), image.symbol("constant")), (Some(0x8c01_000c), Some(0x8c01_0014)));
        let text = &image.segment(".text").expect("the code").bytes;
        let half = |at: usize| u16::from_le_bytes([text[at], text[at + 1]]);
        // From four bytes past each: 8 bytes, 4 bytes, 12 bytes from the long before, 8 bytes.
        assert_eq!([half(0), half(2), half(4), half(6), half(8)], [0xb004, 0x0009, 0x8902, 0xd103, 0x9104], "rela: {rela}");
    }
    // A constant off a long's boundary, and one behind the instruction that loads it.
    let err = superh_distances(true, 10).unwrap_err();
    assert!(matches!(&err, Error::Relocation { at: 6, what, .. } if what.contains("out of reach")), "{err}");
    let mut a = Build::new(Machine::Sh, false, true);
    let text = a.raw(".text", SHT_PROGBITS, SHF_ALLOC | 4, 4, &halves_of(&[0x1234, 0x0009, 0x0009, 0x9100]));
    let start = a.global("_start", text, 0);
    a.reloc(text, 6, R_SH_DIR8WPZ, start, -4);
    let err = link(&Layout::dreamcast(), &[("a.o", a.finish())]).unwrap_err();
    assert!(matches!(&err, Error::Relocation { at: 6, .. }), "{err}");
}

#[test]
fn an_undefined_name_says_who_uses_it() {
    let mut files = two_objects();
    files.pop();
    let err = link(&Layout::n64(), &files).unwrap_err();
    let Error::Undefined(list) = &err else { panic!("{err}") };
    let names: Vec<_> = list.iter().map(|u| (u.symbol.as_str(), u.object.as_str(), u.section.as_str())).collect();
    assert_eq!(names, [("helper", "a.o", ".start"), ("value", "a.o", ".start")]);
    assert!(err.to_string().contains("helper is used by a.o (.start)"), "{err}");
}

#[test]
fn a_name_defined_twice_says_by_whom() {
    let mut files = two_objects();
    let mut c = Build::new(Machine::Mips, true, false);
    let text = c.code(".text", &[NOP]);
    c.global("helper", text, 0);
    c.global("__bss_start", text, 0);
    files.push(("c.o", c.finish()));
    let err = link(&Layout::n64(), &files).unwrap_err();
    let Error::Duplicate(list) = &err else { panic!("{err}") };
    let found: Vec<_> = list.iter().map(|d| (d.symbol.as_str(), d.first.as_str(), d.second.as_str())).collect();
    assert_eq!(found, [("helper", "b.o", "c.o"), ("__bss_start", "the layout", "c.o")]);
    assert!(err.to_string().contains("helper is defined by b.o and by c.o"), "{err}");
}

#[test]
fn a_weak_name_gives_way_and_an_absent_one_is_zero() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[NOP, NOP]);
    let data = a.data(".data", &[0, 0, 0]);
    a.global("_start", text, 0);
    a.weak("choice", text, 4);
    let choice = a.undefined("choice");
    let nobody = a.weak_undefined("nobody");
    let fixed = a.absolute("fixed", 0x1234_5678);
    a.reloc(data, 0, R_MIPS_32, choice, 0);
    a.reloc(data, 4, R_MIPS_32, nobody, 0);
    a.reloc(data, 8, R_MIPS_32, fixed, 0);
    let mut b = Build::new(Machine::Mips, true, false);
    let text = b.code(".text", &[NOP, NOP, NOP]);
    b.global("choice", text, 8);
    // The weak one comes first and the strong one second, and the other way around.
    for order in [[0, 1], [1, 0]] {
        let files = [("a.o", a.finish()), ("b.o", b.finish())];
        let image = link(&far_layout("big"), &[files[order[0]].clone(), files[order[1]].clone()]).expect("it links");
        let strong = image.map.outputs[0].pieces.iter().find(|p| p.object == "b.o").expect("b.o is placed").address + 8;
        assert_eq!(word(&image, ".data", 0), strong);
        assert_eq!(word(&image, ".data", 4), 0);
        assert_eq!(word(&image, ".data", 8), 0x1234_5678);
        assert_eq!(image.symbol("nobody"), None);
    }
}

#[test]
fn common_storage_is_the_largest_request_and_goes_where_the_layout_says() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[NOP]);
    let data = a.data(".data", &[0]);
    a.global("_start", text, 0);
    let shared = a.common("shared", 8, 4);
    a.reloc(data, 0, R_MIPS_32, shared, 0);
    let mut b = Build::new(Machine::Mips, true, false);
    b.common("shared", 0x40, 16);
    b.common("alone", 4, 4);
    let image = link(&Layout::n64(), &[("a.o", a.finish()), ("b.o", b.finish())]).expect("it links");
    let bss = image.segment(".bss").expect("there is zeroed storage");
    let shared = image.symbols.iter().find(|s| s.name == "shared").expect("it has a place");
    assert_eq!((shared.size, shared.address % 16, shared.kind), (0x40, 0, SymbolKind::Object));
    assert!(shared.address >= bss.address && shared.address + 0x40 <= bss.end());
    assert_eq!(word(&image, ".data", 0), shared.address);
    assert!(image.symbol("alone").is_some());

    // A real definition takes the place of a request.
    let mut c = Build::new(Machine::Mips, true, false);
    let data = c.data(".data", &[5]);
    c.global("shared", data, 0);
    let image = link(&Layout::n64(), &[("a.o", a.finish()), ("c.o", c.finish())]).expect("it links");
    assert_eq!(image.symbol("shared"), Some(image.segment(".data").expect("data").address + 4));
    assert!(image.segment(".bss").is_none());
}

/// An archive of three members: one the program names, one that one names, one nobody names.
fn library() -> Vec<u8> {
    let mut helper = Build::new(Machine::Mips, true, false);
    let text = helper.code(".text", &[JAL, NOP]);
    let data = helper.data(".data", &[9, 9, 9]);
    helper.global("helper", text, 0);
    helper.global("value", data, 0);
    let deeper = helper.undefined("deeper");
    helper.reloc(text, 0, R_MIPS_26, deeper, 0);
    let mut value = Build::new(Machine::Mips, true, false);
    let text = value.code(".text", &[NOP]);
    value.global("deeper", text, 0);
    let mut spare = Build::new(Machine::Mips, true, false);
    let text = spare.code(".text", &[NOP; 8]);
    spare.global("spare", text, 0);
    // The spare one comes first; the one that is needed second is in front of its user.
    archive(&[("spare.o", &spare.finish()), ("a_member_with_a_long_name.o", &value.finish()), ("helper.o", &helper.finish())])
}

#[test]
fn an_archive_gives_only_the_members_that_are_needed() {
    let mut files = two_objects();
    files.pop();
    files.push(("lib.a", library()));
    let image = link(&Layout::n64(), &files).expect("it links");
    assert!(image.symbol("helper").is_some() && image.symbol("deeper").is_some());
    assert_eq!(image.symbol("spare"), None);
    let objects: Vec<_> = image.map.outputs[0].pieces.iter().map(|p| p.object.as_str()).collect();
    assert_eq!(objects, ["a.o", "lib.a(helper.o)", "lib.a(a_member_with_a_long_name.o)"]);

    let archive = Archive::parse("lib.a", &library()).expect("it is an archive");
    let names: Vec<_> = archive.members.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["lib.a(spare.o)", "lib.a(a_member_with_a_long_name.o)", "lib.a(helper.o)"]);
}

#[test]
fn a_broken_archive_or_object_is_an_error() {
    let mut cut = library();
    cut.truncate(cut.len() - 40);
    assert!(matches!(Archive::parse("lib.a", &cut), Err(Error::Archive { .. })));
    assert!(matches!(Archive::parse("lib.a", b"!<arch>\nnot a header"), Err(Error::Archive { .. })));
    assert!(matches!(Object::parse("x.o", b"\x7fELF"), Err(Error::Object { .. })));
    let file = two_objects().remove(0).1;
    for cut in [60, file.len() / 2, file.len() - 3] {
        let err = Object::parse("a.o", &file[..cut]).unwrap_err();
        assert!(matches!(err, Error::Object { .. }), "{err}");
    }
    let mut other = file.clone();
    other[19] = 3;
    assert!(Object::parse("a.o", &other).unwrap_err().to_string().contains("processor"));
}

#[test]
fn an_object_for_another_processor_is_refused() {
    let files = two_objects();
    let err = link(&Layout::dreamcast(), &files).unwrap_err();
    assert!(err.to_string().contains("a.o: it is for mips big-endian, and the layout is for sh little-endian"), "{err}");
    let image = link(&Layout::n64(), &files).expect("it links");
    let err = link(&Layout::n64(), &[("linked.elf", image.to_elf())]).unwrap_err();
    assert!(err.to_string().contains("not a relocatable object"), "{err}");
}

/// A program with a function nothing names, a table the layout keeps, and a note it discards.
fn with_unused() -> Vec<(&'static str, Vec<u8>)> {
    let mut a = Build::new(Machine::Mips, true, false);
    let start = a.code(".text.start", &[JAL, NOP]);
    let used = a.code(".text.used", &[NOP, NOP]);
    let unused = a.code(".text.unused", &[JAL, NOP]);
    let data = a.data(".data.used", &[1]);
    let orphan = a.data(".data.orphan", &[2]);
    let ctors = a.data(".ctors", &[0]);
    let made = a.code(".text.made", &[NOP]);
    a.raw(".reginfo", 0x7000_0006, SHF_ALLOC, 4, &[0; 24]);
    a.global("_start", start, 0);
    let used = a.global("used", used, 0);
    a.global("unused", unused, 0);
    let value = a.local("value", data, 0);
    a.global("orphan", orphan, 0);
    let made = a.local("made", made, 0);
    let missing = a.undefined("missing");
    a.reloc(start, 0, R_MIPS_26, used, 0);
    a.reloc(start, 4, R_MIPS_LO16, value, 0);
    a.reloc(unused, 0, R_MIPS_26, missing, 0);
    a.reloc(ctors, 0, R_MIPS_32, made, 0);
    vec![("a.o", a.finish())]
}

#[test]
fn what_nothing_reaches_is_dropped_when_asked() {
    let layout = Layout::n64();
    let files = with_unused();
    let mut linker = Linker::new(&layout).gc(true);
    linker.add(files[0].0, &files[0].1).expect("it parses");
    let image = linker.link().expect("it links: the name that is missing is only used by what is dropped");
    assert_eq!(image.symbol("unused"), None);
    assert_eq!(image.symbol("orphan"), None);
    assert_eq!(image.segment(".text").map(|s| s.size), Some(20), "the start, the used one and the one the table names");
    assert_eq!(image.segment(".data").map(|s| s.size), Some(4));
    assert_eq!(word(&image, ".ctors", 0), 0x8000_0410);
    let dropped: Vec<_> = image.map.dropped.iter().map(|(object, section)| format!("{object} {section}")).collect();
    assert_eq!(dropped, ["a.o .text.unused", "a.o .data.orphan"]);
    assert!(image.map.to_string().contains("dropped, nothing reaches them:\n    a.o (.text.unused)"));

    // Without the switch everything stays, and the missing name is an error.
    let err = link(&layout, &files).unwrap_err();
    assert!(matches!(&err, Error::Undefined(list) if list.len() == 1 && list[0].section == ".text.unused"), "{err}");
}

#[test]
fn a_section_without_a_place_and_a_full_region_are_errors() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[NOP]);
    a.raw(".odd", SHT_PROGBITS, SHF_ALLOC, 1, &[1, 2, 3]);
    a.raw(".comment", SHT_PROGBITS, 0, 1, b"a note that is not loaded");
    a.global("_start", text, 0);
    let err = link(&Layout::n64(), &[("a.o", a.finish())]).unwrap_err();
    assert_eq!(err, Error::NoPlace { object: "a.o".to_owned(), section: ".odd".to_owned() });
    assert!(err.to_string().contains("no place for .odd of a.o"));

    let mut b = Build::new(Machine::Mips, true, false);
    let text = b.code(".text", &[NOP]);
    b.zeroed(".bss", 0x1004, 4);
    b.global("_start", text, 0);
    let mut layout = far_layout("big");
    layout.outputs[1].groups[0].patterns.push(".bss".to_owned());
    let err = link(&layout, &[("b.o", b.finish())]).unwrap_err();
    assert_eq!(err, Error::Full { region: "high".to_owned(), output: ".data".to_owned(), over: 4 });
}

#[test]
fn a_name_in_a_discarded_section_is_an_error() {
    let mut a = Build::new(Machine::Mips, true, false);
    let text = a.code(".text", &[NOP]);
    let note = a.raw(".reginfo", 0x7000_0006, SHF_ALLOC, 4, &[0; 24]);
    let data = a.data(".data", &[0]);
    a.global("_start", text, 0);
    let inside = a.local("inside", note, 0);
    a.reloc(data, 0, R_MIPS_32, inside, 0);
    let err = link(&Layout::n64(), &[("a.o", a.finish())]).unwrap_err();
    assert!(err.to_string().contains("it names .reginfo of a.o, which is not part of the program"), "{err}");
}

#[test]
fn the_entry_can_be_named_and_has_to_be_there() {
    let layout = Layout::n64();
    let files = two_objects();
    let mut linker = Linker::new(&layout).entry("helper");
    for (name, file) in &files {
        linker.add(name, file).expect("it parses");
    }
    assert_eq!(linker.link().expect("it links").entry, 0x8000_0418);
    let err = link(&layout, &files[1..]).unwrap_err();
    assert_eq!(err, Error::NoEntry("_start".to_owned()));
}

#[test]
fn the_entry_pulls_its_member_out_of_an_archive() {
    let files = two_objects();
    let lib = archive(&[("b.o", &files[1].1), ("a.o", &files[0].1)]);
    let image = link(&Layout::n64(), &[("lib.a", lib)]).expect("it links");
    assert_eq!(image.entry, 0x8000_0400);
}

#[test]
fn the_written_elf_reads_back_as_the_image() {
    for image in [link(&Layout::n64(), &two_objects()).expect("it links"), halves(false, true)] {
        let file = image.to_elf();
        let order = Order(image.big);
        let read = Object::parse("linked.elf", &file).expect("the written file parses");
        assert!(!read.relocatable);
        assert_eq!((read.machine, read.big, read.entry), (image.machine, image.big, image.entry));
        for segment in &image.segments {
            let section = read.section(&segment.name).expect("each segment is a section");
            assert_eq!((section.address, section.size, section.align), (segment.address, segment.size, segment.align));
            assert_eq!(section.bytes, segment.bytes);
            assert_eq!(section.zeroed(), segment.zeroed());
        }
        for symbol in image.symbols.iter().filter(|s| s.global) {
            assert_eq!(read.symbol(&symbol.name).map(|s| s.value), Some(symbol.address), "{}", symbol.name);
        }

        // The program headers load every segment with bytes from where its section is.
        let count = order.u16(&file, 44).expect("the header is whole") as usize;
        let loads: Vec<[u32; 8]> =
            (0..count).map(|n| std::array::from_fn(|k| order.u32(&file, 52 + 32 * n + 4 * k).expect("a header"))).collect();
        for segment in &image.segments {
            let load = loads.iter().find(|l| l[2] <= segment.address && segment.end() <= l[2] + l[5]).expect("a load has it");
            assert_eq!(load[0], 1);
            assert_eq!(load[1] % load[7], load[2] % load[7], "the offset agrees with the address");
            if segment.zeroed() {
                assert!(segment.address >= load[2] + load[4], "zeroed storage is past the load's bytes");
            } else {
                let at = (load[1] + segment.address - load[2]) as usize;
                assert_eq!(file[at..at + segment.bytes.len()], segment.bytes[..]);
                assert!(segment.end() <= load[2] + load[4]);
            }
        }
    }
}
