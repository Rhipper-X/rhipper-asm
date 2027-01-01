//! A Nintendo 64 cartridge to C and back: `ras decompile` writes the program's functions as C,
//! `ras rebuild` compiles them with the console's compiler and puts them into a copy of the ROM,
//! and the copy runs as the original does. Without the compiler the test says so and passes.

use std::path::{Path, PathBuf};
use std::process::Command;

const COMPILER: &str = "/opt/libdragon/bin/mips64-elf-gcc";

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/n64").join(name)
}

/// Whether the console's compiler is there: in the WSL distribution on Windows, on the machine
/// itself elsewhere.
fn compiler() -> bool {
    let found = if cfg!(windows) {
        Command::new("wsl").args(["-d", "Ubuntu-24.04", "--", "test", "-x", COMPILER]).status()
    } else {
        Command::new("test").args(["-x", COMPILER]).status()
    };
    found.is_ok_and(|status| status.success())
}

fn ras(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_ras")).args(args).output().unwrap()
}

/// What a run of the ROM prints, with how it ended.
fn run(rom: &Path, more: &[&str]) -> (String, Option<i32>) {
    let mut args = vec!["run", rom.to_str().unwrap(), "--headless", "--quiet"];
    args.extend(more);
    let output = ras(&args);
    (String::from_utf8_lossy(&output.stdout).into_owned(), output.status.code())
}

/// The ROM `name` as C in a new directory, and the ROM made again of that C beside a copy of the
/// ELF that names its functions. The line `ras rebuild` prints of how much is C comes with it.
fn rebuilt(name: &str) -> (PathBuf, PathBuf, String) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("n64-c").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    let (c, original) = (dir.join("c"), fixture(&format!("{name}.z64")));
    let made = ras(&["decompile", original.to_str().unwrap(), "--out", c.to_str().unwrap()]);
    assert!(made.status.success(), "decompile: {}", String::from_utf8_lossy(&made.stderr));
    let functions = std::fs::read_to_string(c.join("functions.txt")).unwrap();
    assert!(functions.lines().any(|line| line.ends_with("it sets gp")), "the start is kept:\n{functions}");
    let beside = dir.join("run");
    std::fs::create_dir_all(&beside).unwrap();
    std::fs::copy(fixture(&format!("{name}.elf")), beside.join(format!("{name}.elf"))).unwrap();
    let rom = beside.join(format!("{name}.z64"));
    let built = ras(&["rebuild", c.to_str().unwrap(), original.to_str().unwrap(), "--out", rom.to_str().unwrap()]);
    let said = String::from_utf8_lossy(&built.stderr).into_owned();
    assert!(built.status.success(), "rebuild: {said}");
    (dir, rom, said)
}

/// How many functions the line says are C.
fn count(said: &str) -> usize {
    let line = said.lines().find(|line| line.contains("functions are C")).unwrap_or_else(|| panic!("no count in: {said}"));
    line.split_whitespace().nth(1).and_then(|n| n.parse().ok()).unwrap_or_else(|| panic!("no count in: {line}"))
}

#[test]
fn a_program_that_prints_runs_the_same_from_its_c() {
    if !compiler() {
        eprintln!("skipped: no {COMPILER}");
        return;
    }
    let (_dir, rom, said) = rebuilt("hello");
    assert!(count(&said) >= 50, "{said}");
    assert_ne!(std::fs::read(&rom).unwrap(), std::fs::read(fixture("hello.z64")).unwrap(), "the ROM has the new code");
    let limit = ["--limit", "30000000"];
    let (want, got) = (run(&fixture("hello.z64"), &limit), run(&rom, &limit));
    assert!(want.0.contains("sum 1..10 = 55"), "{want:?}");
    assert_eq!(got, want);
}

#[test]
fn a_program_that_draws_shows_the_same_frames_from_its_c() {
    if !compiler() {
        eprintln!("skipped: no {COMPILER}");
        return;
    }
    let (dir, rom, said) = rebuilt("draw");
    assert!(count(&said) >= 50, "{said}");
    let frames = |rom: &Path, to: &str| {
        let folder = dir.join(to);
        let printed = run(rom, &["--frames", "3", "--frame-dir", folder.to_str().unwrap()]);
        let shown: Vec<Vec<u8>> = (1..=3).map(|n| std::fs::read(folder.join(format!("frame-{n:05}.png"))).unwrap()).collect();
        (printed, shown)
    };
    let (want, got) = (frames(&fixture("draw.z64"), "original"), frames(&rom, "rebuilt"));
    assert!(want.0.0.contains("draw: ready"), "{:?}", want.0);
    assert_eq!(got.0, want.0);
    assert!(got.1 == want.1, "a frame differs");
}
