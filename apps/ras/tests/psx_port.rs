//! `ras port` of a PS-X EXE run over the answered kernel, without a BIOS image: the drawing
//! fixture ported, built with clang and run under the pad script of its interpreted run, whose
//! frames its own are, file for file. The machine calls the program's interrupt handler (the
//! hook its library gave the kernel) between two blocks of a compiled function, which goes on
//! when the handler is done.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// The pad script of the fixture's reference picture: right and down from the second frame, the
/// cross from the fifth, nothing from the seventh, eight frames.
const SCRIPT: [&str; 8] = ["--frames", "8", "--pad", "2:right+down", "--pad", "5:cross", "--pad", "7:none"];

fn shown(output: &Output) -> String {
    format!("{}\nstdout:\n{}\nstderr:\n{}", output.status, String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr))
}

/// The frames a run wrote, by name.
fn frames(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut frames: Vec<(String, Vec<u8>)> = std::fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("no frames in {}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "png"))
        .map(|path| (path.file_name().unwrap().to_string_lossy().into_owned(), std::fs::read(&path).unwrap()))
        .collect();
    frames.sort();
    frames
}

/// Builds the port's run, `ra-asm-port`, into this build's target directory (a test of `ras` does
/// not build it) and gives the directory its library and import library are in.
fn library() -> PathBuf {
    let output = Command::new(env!("CARGO"))
        .args(["build", "-q", "-p", "ra-asm-port", "--message-format=json"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success(), "cargo build -p ra-asm-port: {}", shown(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if message["reason"] != "compiler-artifact" || message["target"]["name"] != "ra_asm_port" {
            continue;
        }
        let files = message["filenames"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str);
        if let Some(dll) = files.map(Path::new).find(|path| path.extension().is_some_and(|e| e == "dll")) {
            return dll.parent().unwrap().to_path_buf();
        }
    }
    panic!("cargo built no ra_asm_port.dll: {}", shown(&output));
}

#[test]
fn the_port_of_a_program_without_a_bios_draws_the_frames_of_its_run() {
    if ra_asm_testing::tool("clang").is_none() {
        eprintln!("SKIPPED: clang is not on the PATH: the port is not built");
        return;
    }
    let program = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin/draw_psx.exe");
    let scratch = ra_asm_testing::Scratch::in_workspace(Path::new(env!("CARGO_MANIFEST_DIR")), "ras-tests", "psx-port");
    let ras = env!("CARGO_BIN_EXE_ras");

    let run_frames = scratch.join("run");
    let run = Command::new(ras).args(["run", "--quiet"]).args(SCRIPT).arg("--frame-dir").arg(&run_frames).arg(&program).output().unwrap();
    assert!(run.status.success(), "ras run: {}", shown(&run));

    let out = scratch.join("port");
    let port = Command::new(ras)
        .args(["port", "--quiet", "--name", "port", "--out"])
        .arg(&out)
        .arg(&program)
        .env("RA_PORT_LIBRARY", library())
        .output()
        .unwrap();
    assert!(port.status.success(), "ras port: {}", shown(&port));
    let exe: PathBuf = out.join("port.exe");
    assert!(exe.is_file(), "ras port built no {}", exe.display());

    let port_frames = scratch.join("ported");
    let ran = Command::new(&exe).args(SCRIPT).arg("--frame-dir").arg(&port_frames).output().unwrap();
    assert!(ran.status.success(), "the port: {}", shown(&ran));

    let (expected, got) = (frames(&run_frames), frames(&port_frames));
    assert_eq!(expected.len(), 8, "ras run wrote {} frames, not eight: {}", expected.len(), shown(&run));
    let names = |frames: &[(String, Vec<u8>)]| frames.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&got), names(&expected), "the port's frames are not the run's: {}", shown(&ran));
    for ((name, run), (_, ported)) in expected.iter().zip(&got) {
        assert!(
            run == ported,
            "{name} of the port differs from the run's: compare {} with {}",
            run_frames.join(name).display(),
            port_frames.join(name).display()
        );
    }
}
