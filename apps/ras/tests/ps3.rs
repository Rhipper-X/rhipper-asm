//! `ras info` of an update package made here: it lists the entries, and says which are sealed.

use std::process::Command;

/// A package of a version, a sealed program and an entry with no name.
fn package() -> Vec<u8> {
    let mut sealed = b"SCE\0\0\0\0\x02\0\x01\0\x01".to_vec();
    sealed.extend([0x5a; 52]);
    let entries: [(u64, &[u8]); 3] = [(0x100, b"1.02\n"), (0x200, &sealed), (0x7777, b"plain")];
    let mut all = b"SCEUF\0\0\0".to_vec();
    let mut at = 0x30 + entries.len() as u64 * 0x20;
    for word in [1, 1788, entries.len() as u64, at, 74] {
        all.extend(word.to_be_bytes());
    }
    for (id, bytes) in entries {
        for word in [id, at, bytes.len() as u64, 0] {
            all.extend(word.to_be_bytes());
        }
        at += bytes.len() as u64;
    }
    entries.iter().for_each(|(_, bytes)| all.extend(*bytes));
    all
}

#[test]
fn ras_info_lists_an_update_package_and_says_what_is_sealed() {
    let path = std::env::temp_dir().join(format!("ras-ps3-{}.PUP", std::process::id()));
    std::fs::write(&path, package()).unwrap();
    let ras = |args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_ras")).args(args).arg(&path).output().unwrap();
        assert!(output.status.success(), "ras {args:?}: {}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap()
    };
    let info = ras(&["info"]);
    let json: serde_json::Value = serde_json::from_str(&ras(&["--json", "info"])).unwrap();
    std::fs::remove_file(&path).unwrap();
    for line in [
        "format         PS3-UPDATE",
        "platform       ps3",
        "version        1.02, build 1788",
        "sealed         1 files, 64 bytes",
        "plain          2 files, 10 bytes",
    ] {
        assert!(info.contains(line), "no `{line}` in:\n{info}");
    }
    assert!(info.lines().any(|line| line.starts_with("ps3swu.self") && line.ends_with("sealed, program")), "{info}");
    assert!(info.lines().any(|line| line.starts_with("entry 0x7777") && line.ends_with("plain")), "{info}");
    assert_eq!((json["platform"].as_str(), json["format"].as_str()), (Some("ps3"), Some("ps3-update")));
    assert_eq!(json["ps3_update"]["entries"][1]["sealed"], "program");
    assert_eq!(json["ps3_update"]["sealed"]["files"], 1);
}
