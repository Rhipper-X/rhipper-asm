//! `ras info` over the PlayStation fixture: a PS-X EXE prints its platform and its header.

use std::path::Path;
use std::process::Command;

fn ras(args: &[&str]) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/psx/hello.exe");
    let output = Command::new(env!("CARGO_BIN_EXE_ras")).args(args).arg(&path).output().unwrap();
    assert!(output.status.success(), "ras {args:?}: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn ras_info_names_the_platform_psx() {
    let info = ras(&["info"]);
    for line in [
        "machine        mips",
        "format         PSX-EXE",
        "platform       psx",
        "text           0x80010000, 0x800 bytes, pc 0x80010094, gp 0x00000000, sp the BIOS's",
        "image base     0x80010000",
        "entry point    0x80010094",
    ] {
        assert!(info.contains(line), "no `{line}` in:\n{info}");
    }
    let json: serde_json::Value = serde_json::from_str(&ras(&["--json", "info"])).unwrap();
    assert_eq!((json["platform"].as_str(), json["format"].as_str()), (Some("psx"), Some("psx-exe")));
    assert_eq!(json["psx"]["pc"], "0x80010094");
    assert_eq!(json["psx"]["text_size"], 0x800);
}

/// A PlayStation program's C port has what its build and run read: the program's image as
/// `ras lift --out` writes it, and the console's runtime `psx.h` beside `rhipper.h` and `driver.c`.
#[test]
fn ras_emit_writes_the_console_image_and_runtime() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("psx-emit");
    let _ = std::fs::remove_dir_all(&root);
    let (emitted, lifted) = (root.join("emit"), root.join("lift"));
    ras(&["emit", "--quiet", "--out", emitted.to_str().unwrap()]);
    ras(&["lift", "--quiet", "--out", lifted.to_str().unwrap()]);

    let image = std::fs::read(emitted.join("image.bin")).expect("ras emit writes image.bin");
    assert!(!image.is_empty(), "image.bin is empty");
    assert!(image == std::fs::read(lifted.join("image.bin")).unwrap(), "image.bin is not the image ras lift writes");
    let runtime = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../runtime");
    for name in ["psx.h", "rhipper.h", "driver.c"] {
        let written = std::fs::read_to_string(emitted.join("runtime").join(name)).unwrap_or_else(|e| panic!("runtime/{name}: {e}"));
        let ours = std::fs::read_to_string(runtime.join(name)).unwrap();
        assert!(written.replace("\r\n", "\n") == ours.replace("\r\n", "\n"), "runtime/{name} is not the runtime's");
    }
}

/// A function of code a run loaded at `0x80100000`: it calls the program's function at `callee`
/// with 7 and returns what that gives.
fn loaded_code(callee: u32) -> Vec<u8> {
    let words = [
        0x27bd_ffe8,                                 // addiu $sp, $sp, -24
        0xafbf_0010,                                 // sw $ra, 16($sp)
        0x0c00_0000 | ((callee & 0x0fff_ffff) >> 2), // jal callee
        0x2404_0007,                                 //   addiu $a0, $zero, 7
        0x8fbf_0010,                                 // lw $ra, 16($sp)
        0x03e0_0008,                                 // jr $ra
        0x27bd_0018,                                 //   addiu $sp, $sp, 24
    ];
    words.iter().flat_map(|w: &u32| w.to_le_bytes()).collect()
}

/// Two programs a run found loaded at one address are written side by side, each its own
/// source, and each calls the program's function by its name, declared and not defined.
#[test]
fn ras_emit_writes_the_code_a_run_loaded() {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("psx-loaded");
    let _ = std::fs::remove_dir_all(&root);
    let records = root.join("entries-loaded");
    std::fs::create_dir_all(&records).unwrap();
    let callees = [0x8001_0008u32, 0x8001_0018];
    for (n, callee) in callees.iter().enumerate() {
        std::fs::write(records.join(format!("80100000-{n}.bin")), loaded_code(*callee)).unwrap();
        std::fs::write(records.join(format!("80100000-{n}.txt")), "80100000\n").unwrap();
    }
    let out = root.join("out");
    let (records_arg, out_arg) = (records.to_str().unwrap(), out.to_str().unwrap());
    ras(&["emit", "--quiet", "--out", out_arg, "--loaded", records_arg]);

    let mut written: Vec<(String, String)> = std::fs::read_dir(out.join("loaded"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .map(|dir| {
            let name = dir.file_name().unwrap().to_string_lossy().into_owned();
            let mut text = String::new();
            for file in std::fs::read_dir(&dir).unwrap().map(|entry| entry.unwrap().path()) {
                if file.extension().is_some_and(|e| e == "c" || e == "h") {
                    text.push_str(&std::fs::read_to_string(&file).unwrap());
                }
            }
            (name, text)
        })
        .collect();
    written.sort();
    assert_eq!(written.len(), 2, "two records, two sources: {:?}", written.iter().map(|(n, _)| n).collect::<Vec<_>>());
    for (name, _) in &written {
        assert!(name.starts_with("80100000-"), "{name} is no record at 0x80100000");
    }
    for callee in callees {
        let function = format!("F_{callee:08x}");
        // Every record declares each of the program's functions; a call is a line that is no declaration.
        let calls = |text: &str| text.lines().any(|l| l.contains(&format!("{function}(")) && !l.trim_start().starts_with("extern "));
        let calling: Vec<&(String, String)> = written.iter().filter(|(_, text)| calls(text)).collect();
        assert_eq!(calling.len(), 1, "one record calls {function}");
        let (name, text) = calling[0];
        assert!(
            text.lines().any(|l| l.trim_start().starts_with("extern ") && l.contains(&format!(" {function}("))),
            "{name} does not declare the program's {function}:\n{text}"
        );
        assert!(
            !text.lines().any(|l| l.contains(&format!(" {function}(")) && l.trim_end().ends_with('{')),
            "{name} defines the program's {function}:\n{text}"
        );
    }
}
