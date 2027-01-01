//! A program of our own through all of it: written as C, built, found again in the ROM, changed.

use std::path::{Path, PathBuf};

use super::{Program, Region, Seed, Seen, decompile, rebuild};
use crate::m6502::{Kind, table};

fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("ra-asm-retro-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&folder);
    std::fs::create_dir_all(&folder).unwrap();
    folder
}

/// A ROM of 256 bytes at `ff00`, of the functions' text.
fn build(name: &str, text: &str) -> Result<Vec<u8>, String> {
    let from = folder(name);
    std::fs::write(from.join("rom.c"), format!("ROM(nes, 0x100);\nREGION(all, 0, 0x100, 0xff00, m6502);\n{text}")).unwrap();
    let result = rebuild(&from, &[table(Kind::Nmos)]).map(|(_, rom, _)| rom);
    let _ = std::fs::remove_dir_all(&from);
    result
}

fn program(rom: Vec<u8>) -> Program {
    let regions = vec![Region { name: "all".to_owned(), at: 0, len: rom.len(), base: 0xff00, cpu: Some(0), always: true }];
    let seeds = vec![Seed { at: 0, mode: 0, name: Some("start".to_owned()) }];
    Program { cpus: vec![table(Kind::Nmos)], rom, regions, seeds, seen: Seen::default(), names: &[("PORT", "U8(0x2000)")] }
}

const SOURCE: &str = "
AT(0xff00, 64) void start(void)
{
    X = 0x10;
    do {
        A = U8(0x0300 + X);
        if (A == 0) break;
        if (A < 0x20) {
            count();
        } else {
            U8(0x12) = A;
            if (X == 0x04) goto out;
        }
        X--;
    } while (X != 0);
    for (;;) {
        A = U8(0x2000);
        if (S8(A) >= 0) continue;
        if (A == 0x81) break;
    }
out:
    JUMP(start);
}
AT(0xff40, 8) void count(void)
{
    U8(0x10)++;
    C = 0;
    ADC(0x01);
    return;
}
AT(0xff48, 184) FREE(room, 0xff);
";

#[test]
fn what_is_built_is_found_again() {
    let rom = build("built", SOURCE).unwrap();
    assert_eq!(&rom[..7], [0xa2, 0x10, 0xbd, 0x00, 0x03, 0xf0, 0x13], "LDX #, LDA abs,X, BEQ out of the loop");
    let out = folder("found");
    let summary = decompile(&program(rom.clone()), "nes", &out).unwrap();
    assert_eq!((summary.functions, summary.plain, summary.kept, summary.raw), (2, 0, 0, 0));
    let text = std::fs::read_to_string(out.join("all.c")).unwrap();
    for part in ["} while (X != 0);", "for (;;) {", "} else {", "A = PORT;", "if (A < 0x20) {", "sub_ff40();", "goto L_ff26;"] {
        assert!(text.contains(part), "no `{part}` in\n{text}");
    }
    assert!(rebuild(&out, &[table(Kind::Nmos)]).unwrap().1 == rom, "it is another ROM");
    change(&out, &rom);
    let _ = std::fs::remove_dir_all(&out);
}

/// Makes a function longer and another one shorter.
fn change(out: &Path, rom: &[u8]) {
    let path = out.join("all.c");
    let text = std::fs::read_to_string(&path).unwrap();
    let longer =
        text.replace("    U8(0x10)++;\n", "    U8(0x10)++;\n    extra();\n") + "\nvoid extra(void)\n{\n    U8(0x11) = A;\n    return;\n}\n";
    std::fs::write(&path, longer).unwrap();
    let (_, new, report) = rebuild(out, &[table(Kind::Nmos)]).unwrap();
    assert_eq!(report.moved.len(), 1);
    let at = report.moved[0].1;
    assert_eq!(new[0x40..0x43], [0x4c, at as u8, 0xff], "a jump to where it is now");
    assert_eq!(new[..0x40], rom[..0x40]);
    assert_eq!(new[usize::from(at as u8)..][..3], [0xe6, 0x10, 0x20], "INC, JSR");

    std::fs::write(&path, text.replace("    C = 0;\n", "")).unwrap();
    let (_, new, report) = rebuild(out, &[table(Kind::Nmos)]).unwrap();
    assert_eq!(report.moved.len(), 0);
    assert_eq!(new[0x40..0x48], [0xe6, 0x10, 0x69, 0x01, 0x60, 0xea, 0xea, 0xea]);
}

#[test]
fn a_jump_too_far_goes_over_a_longer_one() {
    let much = "    U8(0x1234) = A;\n".repeat(50);
    let rom = build("far", &format!("AT(0xff00, 256) void start(void)\n{{\n    if (Z) {{\n{much}    }}\n    return;\n}}\n")).unwrap();
    assert_eq!(rom[..5], [0xf0, 0x03, 0x4c, 0x9b, 0xff], "BEQ over a JMP");
}

#[test]
fn what_no_instruction_does_is_an_error_with_its_line() {
    let error = build("wrong", "AT(0xff00, 8) void start(void)\n{\n    A = X * 2;\n}\n").unwrap_err();
    assert!(error.contains("rom.c:5") && error.contains("`A = X * 2`"), "{error}");
}
