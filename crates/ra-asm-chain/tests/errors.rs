//! What each stage of a build refuses, and how the error says where.

use ra_asm_chain::{Form, Source, Target, build};

const N64: Target<'static> = Target::N64 { title: "ERRORS", boot_code: &[] };
const DREAMCAST: Target<'static> = Target::Dreamcast { form: Form::Plain };

fn refused(target: &Target<'_>, sources: &[(&str, &str)]) -> String {
    let sources: Vec<Source<'_>> = sources.iter().map(|&(name, text)| Source { name, text }).collect();
    format!("{:#}", build(target, &sources).expect_err("the build is refused"))
}

#[test]
fn a_line_that_does_not_assemble_is_named_by_its_file_and_number() {
    let error = refused(&N64, &[("start.s", ".global _start\n_start:\n  nop\n  frobnicate $2\n")]);
    assert!(error.contains("start.s: line 4") && error.contains("frobnicate"), "{error}");
    // The other console's syntax is no syntax of this one.
    let error = refused(&DREAMCAST, &[("start.s", ".global _start\n_start: addiu $2, $2, 1\n")]);
    assert!(error.contains("start.s: line 2"), "{error}");
}

#[test]
fn a_name_nothing_defines_and_a_program_without_a_start_are_the_linker_s_to_refuse() {
    let error = refused(&N64, &[("start.s", ".global _start\n_start: jal missing\n nop\n")]);
    assert!(error.contains("linking for the n64") && error.contains("missing is used by start.s (.text)"), "{error}");
    let error = refused(&DREAMCAST, &[("main.s", "main: rts\n nop\n")]);
    assert!(error.contains("the entry _start is not defined"), "{error}");
    let twice = ".global _start\n_start: nop\n";
    let error = refused(&N64, &[("a.s", twice), ("b.s", twice)]);
    assert!(error.contains("_start is defined by a.s and by b.s"), "{error}");
}

#[test]
fn a_start_that_is_not_the_first_byte_is_the_packager_s_to_refuse() {
    let sources = [("main.s", ".global main\nmain: jr $ra\n nop\n"), ("start.s", ".global _start\n_start: jal main\n nop\n")];
    let error = refused(&N64, &sources);
    assert!(error.contains("packaging for the n64") && error.contains("first byte"), "{error}");
    // In the section the layout puts first, the same start is the first byte whatever the order.
    let sources = [
        Source { name: "main.s", text: sources[0].1 },
        Source { name: "start.s", text: ".section .start\n.global _start\n_start: jal main\n nop\n" },
    ];
    let built = build(&N64, &sources).unwrap();
    assert_eq!((built.image.entry, built.image.symbol("_start")), (0x8000_0400, Some(0x8000_0400)));
    assert_eq!(built.file[0x1000..0x1004], 0x0c00_0102_u32.to_be_bytes(), "the call of main, 8 bytes on");
}

#[test]
fn a_title_too_long_for_the_header_is_refused() {
    let target = Target::N64 { title: "a title of more than twenty bytes", boot_code: &[] };
    let error = refused(&target, &[("start.s", ".global _start\n_start: nop\n")]);
    assert!(error.contains("20"), "{error}");
}
