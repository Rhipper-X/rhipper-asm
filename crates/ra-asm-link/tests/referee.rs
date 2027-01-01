//! The linker against a console toolchain's own, as a referee: the sources beside this file are
//! compiled by the toolchain's compiler, linked by its linker at the layout's addresses, linked by
//! ours, and the two programs compared section by section and name by name.
//!
//! The toolchains are looked for in the WSL distribution `Ubuntu-24.04` on Windows, and on the
//! machine itself elsewhere. Where one is not there its test passes with a note.
//!
//! The sources are compiled with `-fno-merge-constants`: the toolchain's linker folds equal
//! strings of different objects into one, and ours keeps each object's as they are.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use ra_asm_link::{Edge, Image, Layout, Linker, Object};

/// One toolchain: where its programs are and how its compiler is called.
struct Tools {
    name: &'static str,
    /// The path of each program up to its own name.
    prefix: &'static str,
    compile: &'static str,
    /// What the linker needs to know the byte order.
    order: &'static str,
    /// The assembly source of what the compiler does not write.
    extra: &'static str,
    /// The entry, as the objects spell the C function `start`.
    entry: &'static str,
    layout: Layout,
}

/// One way of building the program.
struct Way {
    name: &'static str,
    flags: &'static str,
    /// Both linkers drop what nothing reaches.
    gc: bool,
}

/// A path as the toolchain's shell sees it.
fn shell_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let text = text.strip_prefix("//?/").unwrap_or(&text);
    match text.split_once(":/") {
        Some((drive, rest)) if cfg!(windows) && drive.len() == 1 => format!("/mnt/{}/{rest}", drive.to_lowercase()),
        _ => text.to_owned(),
    }
}

/// Runs a command in the toolchain's shell; nothing when the shell is not there.
fn shell(arguments: &[&str]) -> Option<std::process::Output> {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("wsl");
        command.args(["-d", "Ubuntu-24.04", "--"]);
        command
    } else {
        Command::new("env")
    };
    command.args(arguments).output().ok()
}

/// The linker script that says to the toolchain's linker what the layout says to ours.
fn script(layout: &Layout, entry: &str) -> String {
    let mut text = format!("ENTRY({entry})\nSECTIONS\n{{\n");
    let mut region = "";
    for output in &layout.outputs {
        if output.region != region {
            region = &output.region;
            let start = layout.regions.iter().find(|r| r.name == region).expect("the layout's own region").start;
            writeln!(text, "  . = {start:#x};").unwrap();
        }
        writeln!(text, "  . = ALIGN({});\n  {} :\n  {{", output.align, output.name).unwrap();
        let marks = |text: &mut String, edge: Edge| {
            for mark in output.marks.iter().filter(|m| m.edge == edge) {
                writeln!(text, "    {} = . + {:#x};", mark.name, mark.offset).unwrap();
            }
        };
        marks(&mut text, Edge::Start);
        for group in &output.groups {
            let patterns = group.patterns.join(" ");
            let line = if group.keep { format!("KEEP(*({patterns}))") } else { format!("*({patterns})") };
            writeln!(text, "    {line}").unwrap();
        }
        marks(&mut text, Edge::End);
        text.push_str("  }\n");
    }
    for (name, address) in &layout.defines {
        writeln!(text, "  {name} = {address:#x};").unwrap();
    }
    writeln!(text, "  /DISCARD/ : {{ *({}) }}\n}}", layout.discard.join(" ")).unwrap();
    text
}

/// Links the built objects with ours.
fn ours(tools: &Tools, directory: &Path, way: &Way) -> Image {
    let mut linker = Linker::new(&tools.layout).entry(tools.entry).gc(way.gc);
    for name in ["main.o", "extra.o", "lib.a"] {
        let path = directory.join(name);
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
        linker.add(name, &file).unwrap_or_else(|e| panic!("{e}"));
    }
    linker.link().unwrap_or_else(|e| panic!("{} {}: {e}", tools.name, way.name))
}

/// Builds the program one way with the toolchain and with ours, and compares the two.
fn compare(tools: &Tools, way: &Way) {
    let sources = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("referee");
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("referee-{}-{}", tools.name, way.name));
    std::fs::create_dir_all(&directory).expect("the test's directory can be made");
    std::fs::write(directory.join("layout.ld"), script(&tools.layout, tools.entry)).expect("the script can be written");

    let (prefix, from) = (tools.prefix, shell_path(&sources));
    let mut build = format!("set -e\ncd '{}'\n", shell_path(&directory));
    for source in ["main", "more", "spare"] {
        writeln!(build, "{prefix}gcc {} {} -fno-merge-constants -c '{from}/{source}.c' -o {source}.o", tools.compile, way.flags).unwrap();
    }
    writeln!(build, "{prefix}gcc {} -c '{from}/{}' -o extra.o", tools.compile, tools.extra).unwrap();
    writeln!(build, "rm -f lib.a\n{prefix}ar rcs lib.a spare.o more.o").unwrap();
    let gc = if way.gc { "--gc-sections" } else { "" };
    writeln!(build, "{prefix}ld {} {gc} -T layout.ld main.o extra.o lib.a -o theirs.elf", tools.order).unwrap();
    std::fs::write(directory.join("build.sh"), build).expect("the build's steps can be written");
    let built = shell(&["bash", &shell_path(&directory.join("build.sh"))]).expect("the shell was there a moment ago");
    assert!(
        built.status.success(),
        "{} {}: the toolchain's build failed:\n{}",
        tools.name,
        way.name,
        String::from_utf8_lossy(&built.stderr)
    );

    let ours = ours(tools, &directory, way);
    let file = std::fs::read(directory.join("theirs.elf")).expect("the toolchain's program is there");
    let theirs = Object::parse("theirs.elf", &file).expect("the toolchain's program parses");
    let what = format!("{} {}", tools.name, way.name);

    assert_eq!(ours.entry, theirs.entry, "{what}: the entry");
    let mut compared = Vec::new();
    for segment in &ours.segments {
        let section = theirs.section(&segment.name).unwrap_or_else(|| panic!("{what}: theirs has no {}", segment.name));
        assert_eq!(segment.address, section.address, "{what}: where {} is", segment.name);
        assert_eq!(segment.size, section.size, "{what}: the size of {}", segment.name);
        assert_eq!(segment.zeroed(), section.zeroed(), "{what}: {} is zeroed storage", segment.name);
        if let Some(at) = segment.bytes.iter().zip(&section.bytes).position(|(a, b)| a != b) {
            panic!(
                "{what}: {} differs at {:#x}: ours {:#04x}, theirs {:#04x}",
                segment.name,
                segment.address + at as u32,
                segment.bytes[at],
                section.bytes[at]
            );
        }
        compared.push(format!("{} ({:#x} bytes)", segment.name, segment.size));
    }
    // Theirs has nothing in memory that ours lacks.
    for section in theirs.sections.iter().filter(|s| s.allocated() && s.size != 0) {
        assert!(ours.segment(&section.name).is_some(), "{what}: ours has no {}", section.name);
    }
    // Every global name of ours is where theirs is, and theirs has none that ours lacks.
    let mut names = 0;
    for symbol in ours.symbols.iter().filter(|s| s.global) {
        let other = theirs.symbol(&symbol.name).unwrap_or_else(|| panic!("{what}: theirs has no {}", symbol.name));
        assert_eq!(symbol.address, other.value, "{what}: where {} is", symbol.name);
        names += 1;
    }
    for symbol in theirs.symbols.iter().filter(|s| s.bind != ra_asm_link::object::Bind::Local && !s.name.is_empty()) {
        assert!(ours.symbol(&symbol.name).is_some(), "{what}: ours has no {}", symbol.name);
    }
    for expected in [".text", ".rodata", ".data", ".bss"] {
        assert!(ours.segment(expected).is_some(), "{what}: the program has no {expected}");
    }
    assert_eq!(ours.symbol(if tools.entry == "start" { "spare" } else { "_spare" }), None, "{what}: the spare member stays in the archive");
    println!("referee {what}: the same as the toolchain's linker in {} and {names} names", compared.join(", "));
}

/// Compares every way of building, or says that the toolchain is not there.
fn referee(tools: &Tools, ways: &[Way]) {
    let compiler = format!("{}gcc", tools.prefix);
    if !shell(&["test", "-x", &compiler]).is_some_and(|found| found.status.success()) {
        println!("referee {}: skipped, {compiler} is not there", tools.name);
        return;
    }
    for way in ways {
        compare(tools, way);
    }
}

#[test]
fn the_n64_toolchain_links_the_same_program() {
    let tools = Tools {
        name: "n64",
        prefix: "/opt/libdragon/bin/mips64-elf-",
        compile: "-O2 -march=vr4300 -mabi=o64 -ffreestanding -fno-builtin -mno-abicalls",
        order: "-EB",
        extra: "extra_mips.s",
        entry: "start",
        layout: Layout::n64(),
    };
    let ways = [
        Way { name: "plain", flags: "-G0", gc: false },
        Way { name: "small-data", flags: "-G8", gc: false },
        Way { name: "sections", flags: "-G0 -ffunction-sections -fdata-sections", gc: true },
        Way { name: "small-sections", flags: "-G8 -O1 -ffunction-sections -fdata-sections", gc: true },
    ];
    referee(&tools, &ways);
}

#[test]
fn the_dreamcast_toolchain_links_the_same_program() {
    let tools = Tools {
        name: "dreamcast",
        prefix: "/opt/toolchains/dc/sh-elf/bin/sh-elf-",
        compile: "-O2 -ml -m4-single -ffreestanding -fno-builtin",
        order: "-EL",
        extra: "extra_sh.s",
        entry: "_start",
        layout: Layout::dreamcast(),
    };
    let ways =
        [Way { name: "plain", flags: "", gc: false }, Way { name: "sections", flags: "-O1 -ffunction-sections -fdata-sections", gc: true }];
    referee(&tools, &ways);
}
