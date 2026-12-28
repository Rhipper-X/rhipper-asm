use std::path::Path;

use serde_json::{Value, json};

use super::{Kind, Port, Title, boot_line, compiled_line, disc_name, functions, region, serial, size};

fn title(info: &Value) -> Title {
    Title::of(Path::new("/titles/a program.exe"), info, &Value::Null, &Value::Null, None)
}

fn words(args: &[std::ffi::OsString]) -> Vec<String> {
    args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
}

#[test]
fn the_headers_say_what_a_title_is() {
    let kind = |info: Value| title(&info).kind;
    assert_eq!(kind(json!({ "format": "pe32+", "dll": false })), Kind::Windows);
    assert_eq!(kind(json!({ "format": "pe32", "dll": true })), Kind::Library);
    assert_eq!(kind(json!({ "format": "psx-exe", "platform": "psx", "psx": { "pc": "0x80010000" } })), Kind::Ps1Program);
    assert_eq!(kind(json!({ "format": "PSX-BIOS", "platform": "psx", "psx_bios": { "version": "2.2" } })), Kind::Ps1Bios);
    assert_eq!(kind(json!({ "format": "elf32", "platform": "psp" })), Kind::Console);
    assert_eq!(kind(json!({ "format": "elf32" })), Kind::Other);
}

#[test]
fn what_says_nothing_is_no_fact() {
    let title = title(&json!({ "format": "pe32", "machine": "x86", "subsystem": "unknown", "exports": 0, "imports": 3 }));
    let names: Vec<_> = title.facts.iter().flat_map(|(_, rows)| rows.iter().map(|(name, _)| *name)).collect();
    assert_eq!(names, ["file", "format", "machine", "imports"]);
}

#[test]
fn a_bios_boots_a_ps1_program_and_nothing_else() {
    let (ras, bios) = (Path::new("ras"), Path::new("rom.bin"));
    let program = title(&json!({ "format": "psx-exe", "platform": "psx", "psx": {} }));
    assert_eq!(words(&program.run(ras, Some(bios)).args), ["run", "--quiet", "--bios", "rom.bin", "/titles/a program.exe"]);
    let windows = title(&json!({ "format": "pe32" }));
    assert_eq!(words(&windows.run(ras, Some(bios)).args), ["run", "--quiet", "--limit", "0", "/titles/a program.exe"]);
}

#[test]
fn a_disc_with_a_bios_is_the_rom_with_the_disc_beside_it() {
    let mut disc = title(&json!({ "format": "psx-exe", "platform": "psx", "psx": {} }));
    disc.kind = Kind::Ps1Disc;
    let port = Port { dir: "out".into(), name: "a".into() };
    let steps = disc.recompile(Path::new("ras"), Some(Path::new("rom.bin")), &port);
    assert_eq!(words(&steps[0].args), ["port", "--quiet", "--out", "out", "--name", "a", "--with", "/titles/a program.exe", "rom.bin"]);
    let entries = port.run_entries().to_string_lossy().into_owned();
    assert_eq!(
        words(&disc.run_port(Path::new("ras"), &port).args),
        ["--entries", entries.as_str(), "--stats", "--disc", "/titles/a program.exe"]
    );
}

#[test]
fn a_ps2_disc_starts_from_the_rom() {
    let (ras, rom, port) = (Path::new("ras"), Some(Path::new("rom.bin")), Port { dir: "out".into(), name: "a".into() });
    let mut disc = title(&json!({ "format": "elf32", "platform": "ps2" }));
    disc.kind = Kind::Ps2Disc;
    let path = "/titles/a program.exe";
    assert_eq!(words(&disc.run(ras, rom).args), ["run", "--quiet", "--bios", "rom.bin", path]);
    assert_eq!(
        words(&disc.recompile(ras, rom, &port)[0].args),
        ["port", "--quiet", "--out", "out", "--name", "a", "--with", path, "rom.bin"]
    );
    assert_eq!(words(&disc.run_port(ras, &port).args), [path]);

    let bios = title(&json!({ "format": "ps2-bios", "platform": "ps2", "ps2_bios": { "version": "2.30" } }));
    assert_eq!((bios.kind, bios.name.as_str()), (Kind::Ps2Bios, "PS2 BIOS 2.30"));
    assert_eq!(words(&bios.recompile(ras, rom, &port)[0].args), ["port", "--quiet", "--out", "out", "--name", "a", path]);
    assert!(words(&bios.run_port(ras, &port).args).is_empty());
}

#[test]
fn an_export_takes_the_disc_and_the_source_with_it() {
    let mut disc = title(&json!({ "format": "psx-exe", "platform": "psx", "psx": {} }));
    let port = Port { dir: "ports/a-1".into(), name: "a".into() };
    let program = port.dir.join(format!("a{}", std::env::consts::EXE_SUFFIX)).to_string_lossy().into_owned();
    let out = port.exported(Path::new("ports"));
    assert_eq!(out, Path::new("ports/Exported/a"));
    let out_word = out.to_string_lossy().into_owned();
    let export = |title: &Title| words(&title.export(Path::new("ras"), Some(Path::new("rom.bin")), &port, &out).args);
    let title = "/titles/a program.exe";
    assert_eq!(export(&disc), ["export", program.as_str(), "--out", out_word.as_str(), "--source", title]);
    disc.kind = Kind::Ps1Disc;
    let words = ["export", program.as_str(), "--out", out_word.as_str(), "--disc", title, "--source", title, "--source", "rom.bin"];
    assert_eq!(export(&disc), words);
    assert!(disc.exports());
    disc.kind = Kind::Ps2Disc;
    assert_eq!(export(&disc), words);
    disc.kind = Kind::Windows;
    assert!(!disc.exports());
}

#[test]
fn a_recompile_takes_what_the_runs_found() {
    let dir = std::env::temp_dir().join(format!("ras-gui-runs-{}", std::process::id()));
    let program = title(&json!({ "format": "psx-exe", "platform": "psx", "psx": {} }));
    let port = Port { dir: dir.clone(), name: "a".into() };
    port.prepare(&program).unwrap();
    let recompile = |port: &Port| words(&program.recompile(Path::new("ras"), None, port)[0].args);
    let paths = [dir.clone(), port.run_entries(), port.entries(), port.loaded()].map(|p| p.to_string_lossy().into_owned());
    let [out, run, entries, loaded] = paths.each_ref().map(String::as_str);
    assert_eq!(recompile(&port), ["port", "--quiet", "--out", out, "--name", "a", "/titles/a program.exe"]);
    assert_eq!(port.runs(), None);

    // the port writes the run's entries where the window names, and its loaded code beside them
    assert_eq!(words(&program.run_port(Path::new("ras"), &port).args), ["--entries", run, "--stats"]);
    std::fs::write(port.run_entries(), "80010000 3\n80020000 1 jump\n").unwrap();
    std::fs::create_dir_all(port.loaded()).unwrap();
    std::fs::write(port.loaded().join("80100000-0000000000000001.bin"), [0; 4]).unwrap();
    port.keep_run(Some("of 10 instructions, 8 compiled and 2 by the processor (20.0%)")).unwrap();
    std::fs::write(port.run_entries(), "80010000 2\n80030000 1\n").unwrap();
    port.keep_run(None).unwrap();

    assert!(!port.run_entries().exists());
    assert_eq!(std::fs::read_to_string(port.entries()).unwrap(), "80010000 5\n80020000 1 jump\n80030000 1\n");
    assert_eq!(
        recompile(&port),
        ["port", "--quiet", "--out", out, "--name", "a", "--entries", entries, "--loaded", loaded, "/titles/a program.exe"]
    );
    let runs = port.runs().unwrap();
    assert!(runs.contains("8 compiled and 2 by the processor") && runs.contains("entries 3, programs loaded as they ran 1"), "{runs}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_line_of_what_ran_compiled_is_found() {
    let line = "ra: of 120 instructions, 100 compiled and 20 by the processor (16.7%); 4 crossings into the processor, 4 out";
    assert_eq!(compiled_line(line), Some("of 120 instructions, 100 compiled and 20 by the processor (16.7%)"));
    assert_eq!(compiled_line("ra: of 3 frames"), None);
}

#[test]
fn titles_of_one_name_have_ports_of_their_own() {
    let info = json!({ "format": "pe32" });
    let of = |path: &str| Title::of(Path::new(path), &info, &Value::Null, &Value::Null, None).port(Path::new("ports"));
    let (a, b) = (of("/a/my game.exe"), of("/b/my game.exe"));
    assert_eq!((a.name.as_str(), b.name.as_str()), ("my_game", "my_game"));
    assert_ne!(a.dir, b.dir);
}

#[test]
fn a_port_counts_once_its_recompile_finished() {
    let dir = std::env::temp_dir().join(format!("ras-gui-port-{}", std::process::id()));
    let title = title(&json!({ "format": "pe32" }));
    let port = Port { dir: dir.clone(), name: "a".into() };
    port.prepare(&title).unwrap();
    assert!(!port.is_built(&title));
    let project: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("rhipper.json")).unwrap()).unwrap();
    assert_eq!((project["name"].as_str(), project["exe"].as_str()), (Some("a"), Some("/titles/a program.exe")));
    port.finish().unwrap();
    assert!(port.is_built(&title));
    port.prepare(&title).unwrap();
    assert!(!port.is_built(&title), "a recompile under way does not count");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_disc_is_known_by_its_boot_line() {
    let cnf = "TCB = 4\r\nBOOT = cdrom:\\SLUS_123.45;1\r\nEVENT = 10\r\n";
    let boot = boot_line(cnf, "BOOT").unwrap();
    assert_eq!(boot, "cdrom:\\SLUS_123.45;1");
    assert_eq!(boot_line(cnf, "BOOT2"), None);
    assert_eq!(boot_line("BOOT2 = cdrom0:\\SLUS_200.01;1\r\nVER = 1.00\r\n", "BOOT2").as_deref(), Some("cdrom0:\\SLUS_200.01;1"));
    assert_eq!(serial(&boot).as_deref(), Some("SLUS-12345"));
    assert_eq!(serial("cdrom:\\MAIN.EXE;1"), None);
    assert_eq!((region("SLUS-12345"), region("SCES-12345"), region("SLPS-12345")), (Some("North America"), Some("Europe"), Some("Japan")));
}

#[test]
fn a_disc_is_called_by_its_files_name() {
    for (stem, name) in [
        ("A Game - Part Two (USA) (v1.1)", "A Game - Part Two"),
        ("A Game (USA) (Disc 1)", "A Game, disc 1"),
        ("a_game [SLUS-12345]", "a game"),
        ("(USA)", "(USA)"),
    ] {
        assert_eq!(disc_name(stem), name);
    }
}

#[test]
fn functions_and_sizes_read() {
    let list = functions(&json!({ "functions": [{ "addr": "0x1000", "name": "main", "bytes": 97, "instrs": 23, "calls": ["0x1070"] }] }));
    assert_eq!((list[0].address.as_str(), list[0].name.as_str(), list[0].instructions, list[0].calls), ("0x1000", "main", 23, 1));
    assert_eq!((size(97), size(524_288), size(3 << 20)), ("97 bytes".to_owned(), "512.0 KB".to_owned(), "3.0 MB".to_owned()));
}
