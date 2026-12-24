//! The C backend against the native programs: each fixture is lifted, raised, written as C,
//! compiled with clang against the driver and the runtime header, run, and compared. The
//! structuring must leave no `goto` in the fixtures. An rhtest port ignored here has its row in
//! `testdata/rhtest/pending.txt`, which `tests/pending.rs` holds to these ignores.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use ra_asm_analysis::Origin;
use ra_asm_arch::Operand;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The one skip a missing tool does not explain: a program of another system, which this host
/// cannot run. On a host that is not `native` it says on stderr why `what` is skipped, and answers
/// whether it is.
fn foreign_host(native: bool, program: &str, why: &str, what: &str) -> bool {
    if !native {
        eprintln!("SKIPPED: {program}: {why}: {what} is skipped");
    }
    !native
}

/// The port of a Windows program links the Windows system libraries and runs as a Windows
/// process: on another host the emit and its checks still run, the build and the run skip.
fn windows_host(binary: &str) -> bool {
    !foreign_host(cfg!(windows), binary, "the port of a Windows program runs on a Windows host", "the build and the run")
}

/// The digest's comparison of a port's output with the native program's, the two whole sides and
/// the digest line written under `failed`. The blank end of either side does not count.
fn compare_output(failed: &Path, test: &str, expected: &str, actual: &str) -> Result<(), String> {
    ra_asm_testing::digest::compare_in(failed, test, expected.trim_end(), actual.trim_end())
}

/// Fails `test` with the digest's one line when its output differs from the expected one, and
/// how the run ended (its exit code, its stderr with the runtime's trap or crash report and the
/// last functions entered, the crash site symbolized) in the panic's message under it, where a
/// failure's excerpt that starts at the panic keeps it; both whole sides are under `out/failed`.
fn assert_output(test: &str, expected: &str, actual: &str, ended: &str) {
    if let Err(line) = compare_output(&ra_asm_testing::digest::failed_dir(), test, expected, actual) {
        panic!("{line}\n{test}: {ended}");
    }
}

/// The directory of `test` under `failed`, named as the digest names the one of its two sides.
fn failed_sides(failed: &Path, test: &str) -> PathBuf {
    let name: String = test.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | '.') { c } else { '_' }).collect();
    failed.join(name)
}

/// The one line of a build of `test`'s port that `tool` failed: the test, which names the fixture
/// and the language, the tool, and the first line of its stderr that says `error` (the first line
/// when none does), without the port's directory `dir` and in fewer than the digest's limit of
/// characters. The whole stderr goes to `<failed>/<test>/build.txt` and the line to the digest
/// file, as a difference's does.
fn build_failure(failed: &Path, test: &str, tool: &str, dir: &Path, stderr: &str) -> String {
    use std::io::Write as _;
    let lines = || stderr.lines().map(str::trim);
    let first = lines().find(|l| l.contains("error")).or_else(|| lines().find(|l| !l.is_empty())).unwrap_or("no message on stderr");
    let first = first.replace(&format!("{}{}", dir.display(), std::path::MAIN_SEPARATOR), "");
    let mut line = format!("{test}: {tool}: {first}");
    let room = ra_asm_testing::digest::LIMIT - 1;
    if line.chars().count() > room {
        line = line.chars().take(room - 1).collect();
        line.push('…');
    }
    let sides = failed_sides(failed, test);
    let written = std::fs::create_dir_all(&sides)
        .and_then(|()| std::fs::write(sides.join("build.txt"), stderr))
        .and_then(|()| std::fs::OpenOptions::new().create(true).append(true).open(failed.join("digest.txt")))
        .and_then(|mut digest| digest.write_all(format!("{line}\n").as_bytes()));
    if let Err(e) = written {
        eprintln!("{}: not written: {e}", sides.display());
    }
    line
}

/// Fails `test` with [`build_failure`]'s one line when `tool` did not build the port in `dir`;
/// a build that succeeded removes the stderr an earlier failure of the test left.
fn assert_built(test: &str, tool: &str, dir: &Path, build: &std::process::Output) {
    let failed = ra_asm_testing::digest::failed_dir();
    if build.status.success() {
        let _ = std::fs::remove_file(failed_sides(&failed, test).join("build.txt"));
        return;
    }
    let line = build_failure(&failed, test, tool, dir, &String::from_utf8_lossy(&build.stderr));
    panic!("{line}");
}

/// The name a comparison or a build of a port fails under: the fixture, the language of the port
/// and what tells two ports of one fixture in one language apart.
fn port_test(binary: &str, language: &str, tag: &str) -> String {
    format!("{binary} ({language}, {tag})")
}

/// The Windows programs whose ports x86-64 Linux builds and runs over the runtime's Win32 layer:
/// the rhtest programs whose imports (the console, the time, the C runtime's startup) it covers.
const OVER_THE_LAYER: [&str; 3] = ["core-O2.exe", "core-Od.exe", "calls-clang.exe"];

/// Whether this host builds and runs the port of `binary` as C: a Windows host every program's,
/// x86-64 Linux the ones over the Win32 layer.
fn builds_here(binary: &str) -> bool {
    (cfg!(all(target_os = "linux", target_arch = "x86_64")) && OVER_THE_LAYER.contains(&binary)) || windows_host(binary)
}

/// A test's own directory under the workspace's `var/ra-asm-emit-tests`, removed when the guard
/// drops after a pass; a failing case keeps it and names it relative to the workspace, and
/// `RA_KEEP_SCRATCH` keeps every one for a person to read.
fn scratch(name: &str) -> ra_asm_testing::Scratch {
    ra_asm_testing::Scratch::in_workspace(Path::new(env!("CARGO_MANIFEST_DIR")), "ra-asm-emit-tests", name)
}

/// A program and what it prints, as paths under `testdata`: the clang fixtures sit in `bin/` with
/// their output in `expected/`, the old pipeline's MSVC test programs in `rhtest/` beside theirs.
/// An rhtest reference ends with `exit = N`, the native run's exit code, and the port's own exit
/// code is compared with it.
struct Fixture {
    binary: String,
    expected: String,
    exit_line: bool,
    /// The structuring must leave no `goto` in the clang fixtures; MSVC's optimized control flow
    /// and its C runtime keep a few, and an rhtest program is held to its output alone.
    no_goto: bool,
    /// The x87 unit the lift models: the exact one for a program built for the x87 alone, whose
    /// bits depend on the extended precision and the precision control.
    x87: ra_asm_lift::X87Unit,
    /// The image without the map or PDB beside it, its C runtime named by the signatures of the
    /// installed toolset's static runtime instead.
    by_signatures: bool,
    /// The facts of a traced run the analysis takes; none by default.
    facts: ra_asm_analysis::Facts,
    /// The output split by the modules the build's symbols name, as `ras emit` writes it, instead
    /// of by size.
    modules: bool,
    /// The second images ported with the program (`ras emit --with`): the DLLs whose exports the
    /// host's own cannot answer, the x86 C++ runtime of `stl` and `stlio` among them.
    with: Vec<PathBuf>,
}

fn fixture(binary: &str, expected: &str) -> Fixture {
    Fixture {
        binary: format!("bin/{binary}"),
        expected: format!("expected/{expected}"),
        exit_line: false,
        no_goto: true,
        x87: ra_asm_lift::X87Unit::Double,
        by_signatures: false,
        facts: ra_asm_analysis::Facts::default(),
        modules: false,
        with: Vec::new(),
    }
}

/// A 32-bit DLL of this Windows (`SysWOW64`), read from the system as the toolchain is, never
/// committed: the x86 C++ runtime a program ports with. `None` on another host, whose DLL is not
/// the one the program was linked against, or, under `RA_ALLOW_SKIP`, where it is not installed;
/// the caller returns from its test.
fn system_x86_dll(program: &str, name: &str) -> Option<PathBuf> {
    if foreign_host(cfg!(windows), program, &format!("{name} is the Windows host's"), "the port with it") {
        return None;
    }
    let root = std::env::var_os("SystemRoot")?;
    let path = Path::new(&root).join("SysWOW64").join(name);
    if path.is_file() {
        return Some(path);
    }
    assert!(
        ra_asm_testing::tools::skip_allowed(),
        "{} is not installed and the test needs it: install the x86 Visual C++ runtime, or set {}=1 to skip",
        path.display(),
        ra_asm_testing::tools::ALLOW_SKIP
    );
    eprintln!("SKIPPED: {program}: {} is not installed ({} is set)", path.display(), ra_asm_testing::tools::ALLOW_SKIP);
    None
}

/// Keeps of a second image's analysis what the program can reach: the exports the program imports
/// and the image's entry, with every function they reach by a call or a tail call, by a function's
/// address their code holds (a callback handed out), by a vtable's address their code holds (the
/// virtuals of an object they construct), and the functions whose address the image's data holds
/// (its initializer tables), to a fixpoint. The x86 C++ runtime is a few thousand functions, most
/// of them the facets of locales the programs never construct, and the lift, the formatter and
/// clang of the whole take longer than the oracle has. An import matches an export by name, or by
/// ordinal without one, as the lift binds them.
fn keep_reached(image: &ra_asm_pe::Image, with: &ra_asm_pe::Image, analysis: &mut ra_asm_analysis::Analysis<'_>) {
    let Some(table) = &with.exports else { return };
    let file = image_file_name(with);
    let is_with = |dll: &str| file.as_deref().is_some_and(|f| f.eq_ignore_ascii_case(dll)) || table.dll_name.eq_ignore_ascii_case(dll);
    let mut todo: Vec<u64> = image
        .imports
        .iter()
        .filter(|i| is_with(&i.dll))
        .filter_map(|i| {
            table.exports.iter().find(|e| match (&i.name, i.ordinal) {
                (Some(name), _) => e.name.as_deref() == Some(name.as_str()),
                (None, Some(ordinal)) => e.ordinal == u32::from(ordinal),
                (None, None) => false,
            })
        })
        .filter_map(|e| e.va)
        .collect();
    todo.extend(analysis.program_entry.or_else(|| with.entry_point()));
    // A pointer the data holds has no code of the kept functions to be found in: it lies outside
    // every function, in a data section or in the data a code section keeps (a DLL whose `.rdata`
    // is merged into `.text`), where a pointer an instruction holds is found by the kept code.
    let spans = analysis.function_spans();
    let in_data = |f: &ra_asm_analysis::Function| f.origins.iter().any(|o| matches!(o, Origin::Pointer(at) if !spans.contains(*at)));
    todo.extend(analysis.functions.values().filter(|f| in_data(f)).map(|f| f.entry));
    let vtables: HashMap<u64, &[u64]> =
        analysis.classes.iter().flat_map(|c| &c.vtables).map(|v| (v.address, v.functions.as_slice())).collect();
    let bits = u16::from(with.pointer_size()) * 8;
    let mut kept = BTreeSet::new();
    while let Some(va) = todo.pop() {
        let Some(f) = analysis.functions.get(&va) else { continue };
        if !kept.insert(va) {
            continue;
        }
        todo.extend(f.calls.iter().chain(&f.tail_calls).copied());
        for i in f.blocks.iter().flat_map(|b| &b.instrs) {
            for operand in &i.operands {
                let held = match operand {
                    Operand::Imm { value, bits: width } if *width == bits => *value as u64 & (u64::MAX >> (64 - bits)),
                    Operand::Mem(m) if i.mnemonic == "lea" => match m.absolute {
                        Some(held) => held,
                        None => continue,
                    },
                    _ => continue,
                };
                if analysis.functions.contains_key(&held) {
                    todo.push(held);
                }
                if let Some(functions) = vtables.get(&held) {
                    todo.extend(functions.iter().copied());
                }
            }
        }
    }
    analysis.functions.retain(|va, _| kept.contains(va));
}

/// The analyses of the second images `with`, as `ras emit` makes them, each kept to what the
/// program at `image` reaches ([`keep_reached`]): a function name two images share (`entry`, a
/// thunk's) takes its image's stem, so the one module defines each once.
fn companion_analyses<'a>(
    image: &ra_asm_pe::Image,
    analysis: &ra_asm_analysis::Analysis<'_>,
    with: &'a [ra_asm_pe::Image],
) -> Vec<ra_asm_analysis::Analysis<'a>> {
    let mut taken: HashSet<String> = analysis.functions.values().map(|f| f.name.clone()).collect();
    let mut analyses = Vec::with_capacity(with.len());
    for with_image in with {
        let mut analysis = ra_asm_analysis::analyze(with_image);
        let whole = analysis.functions.len();
        keep_reached(image, with_image, &mut analysis);
        let name = image_file_name(with_image).unwrap_or_default();
        eprintln!("{name}: {} of {whole} functions are reached from the program", analysis.functions.len());
        let stem =
            with_image.path.as_ref().and_then(|p| p.file_stem()).map_or_else(|| "with".to_owned(), |s| s.to_string_lossy().into_owned());
        for f in analysis.functions.values_mut() {
            if !taken.insert(f.name.clone()) {
                f.name = format!("{}_{stem}", f.name);
                taken.insert(f.name.clone());
            }
        }
        analyses.push(analysis);
    }
    analyses
}

/// The file name of `image`, as the function table names the image of a function.
fn image_file_name(image: &ra_asm_pe::Image) -> Option<String> {
    image.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned())
}

impl Fixture {
    fn name(&self) -> &str {
        Path::new(&self.binary).file_name().unwrap().to_str().unwrap()
    }

    fn binary_path(&self) -> PathBuf {
        root().join("testdata").join(&self.binary)
    }

    /// The image as the port reads it: with the names beside it, or, `by_signatures`, bare and
    /// with the installed runtime's signatures applied.
    fn image(&self) -> ra_asm_pe::Image {
        if !self.by_signatures {
            return ra_asm_pe::load(&self.binary_path()).unwrap();
        }
        let mut image = ra_asm_pe::Image::parse(std::fs::read(self.binary_path()).unwrap()).unwrap();
        let set = installed_runtime_signatures().expect("the toolset was checked before");
        let applied = ra_asm_analysis::signatures::apply(&mut image, &set);
        eprintln!("{}: {} of {} functions matched by signature", self.name(), applied.matches.len(), applied.functions);
        image
    }

    /// The port's output against the reference, as `test`: a mismatch fails in the digest's one
    /// line, after the run's exit code and stderr on stderr, and a crash's function and line of
    /// the host address, when `exe` carries debug information and llvm-symbolizer is on the PATH.
    fn compare(&self, test: &str, run: &std::process::Output, exe: &Path) {
        assert_output(test, &self.reference(), &self.printed(run), &ended(run, exe));
    }

    /// [`Self::compare`] of the lines up to the first that starts with `last`, and with it: a test
    /// of one section of the program, whatever the port does past it.
    fn compare_through(&self, test: &str, run: &std::process::Output, exe: &Path, last: &str) {
        let through = |text: &str| {
            let mut kept = String::new();
            for line in text.lines() {
                kept.push_str(line);
                kept.push('\n');
                if line.starts_with(last) {
                    break;
                }
            }
            kept
        };
        let reference = self.reference();
        assert!(reference.lines().any(|l| l.starts_with(last)), "{test}: no line of {} starts with `{last}`", self.expected);
        assert_output(test, &through(&reference), &through(&self.printed(run)), &ended(run, exe));
    }

    /// What the native program prints.
    fn reference(&self) -> String {
        std::fs::read_to_string(root().join("testdata").join(&self.expected)).unwrap()
    }

    /// What a run of the port printed, with the line of its exit code where the reference has one.
    fn printed(&self, run: &std::process::Output) -> String {
        let mut stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
        if self.exit_line {
            stdout.push_str("exit = ");
            stdout.push_str(&run.status.code().unwrap_or(-1).to_string());
            stdout.push('\n');
        }
        stdout
    }
}

/// How a run of the port at `exe` ended: its exit code and its stderr, and the crash site's
/// function and line when the stderr reports one.
fn ended(run: &std::process::Output, exe: &Path) -> String {
    let stderr = String::from_utf8_lossy(&run.stderr);
    format!("exit {:?}, stderr {}{}", run.status.code(), stderr, symbolize(&stderr, exe).unwrap_or_default())
}

/// What a failed port with a second image leaves under `out/failed/<test>` beside its two sides,
/// for whoever reads the failure without the scratch directory: `trace.txt`, every function the
/// port entered, in order, from a second run with `RA_TRACE` set (the driver of an `RA_TRACE_LAST`
/// build prints it then), and `port/`, the C and the headers of the port. A crash names the last
/// functions it entered; a wrong line names nothing, and the C of a ported DLL is what says why.
fn keep_failed_port(test: &str, dir: &Path, exe: &Path) {
    let kept = failed_sides(&ra_asm_testing::digest::failed_dir(), test);
    let port = kept.join("port");
    let traced = output_within(Command::new(exe).current_dir(dir).env("RA_TRACE", "1"), RUN_LIMIT);
    let written = std::fs::create_dir_all(&port).and_then(|()| std::fs::write(kept.join("trace.txt"), &traced.stderr)).and_then(|()| {
        for entry in std::fs::read_dir(dir)?.flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "c" || x == "cpp" || x == "h") {
                std::fs::copy(&path, port.join(entry.file_name()))?;
            }
        }
        Ok(())
    });
    if let Err(e) = written {
        eprintln!("{}: not written: {e}", kept.display());
    }
}

/// The crash site named in a driver's `module+<offset>` report, as llvm-symbolizer reads it from
/// the port's debug information, and the C there ([`crash_excerpt`]).
fn symbolize(stderr: &str, exe: &Path) -> Option<String> {
    let offset = stderr.split("module+").nth(1)?.split(')').next()?;
    let address = 0x1_4000_0000u64 + u64::from_str_radix(offset.trim_start_matches("0x"), 16).ok()?;
    let out = Command::new("llvm-symbolizer").arg(format!("--obj={}", exe.display())).arg(format!("{address:#x}")).output().ok()?;
    let symbolized = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let mut text = format!("\nat {symbolized}");
    if let Some(excerpt) = exe.parent().and_then(|dir| crash_excerpt(&symbolized, dir)) {
        text.push('\n');
        text.push_str(&excerpt);
    }
    Some(text)
}

/// The C at a symbolized crash site (`<function>` on one line, `<path>:<line>:<column>` on the
/// next): the head of the function, the lines up to the fault, and the calls of the function
/// across the port's files, which say what it was handed. Without them a fault at a small address
/// (an argument that arrived as zero) names the function and nothing of how it got there.
fn crash_excerpt(symbolized: &str, dir: &Path) -> Option<String> {
    let mut lines = symbolized.lines();
    let function = lines.next()?.trim();
    let (path, line) = lines.next()?.trim().rsplit_once(':')?.0.rsplit_once(':')?;
    let line: usize = line.parse().ok()?;
    let source = std::fs::read_to_string(path).ok()?;
    let source: Vec<&str> = source.lines().collect();
    let at = line.checked_sub(1)?.min(source.len().checked_sub(1)?);
    // The definition starts at the margin; clang-format indents everything inside it.
    let starts_at_margin = |l: &str| l.starts_with(|c: char| c.is_ascii_alphabetic());
    let head = (0..=at).rev().find(|&k| starts_at_margin(source[k]))?;
    let mut text = String::new();
    let _ = writeln!(text, "{:>6}  {}", head + 1, source[head]);
    let from = at.saturating_sub(8).max(head + 1);
    if from > head + 1 {
        text.push_str("        ...\n");
    }
    for k in from..=at {
        let _ = writeln!(text, "{:>6}  {}", k + 1, source[k]);
    }
    let call = format!("{function}(");
    let mut calls = 0;
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        if !path.extension().is_some_and(|x| x == "c" || x == "cpp") {
            continue;
        }
        let Ok(file) = std::fs::read_to_string(&path) else { continue };
        for (k, l) in file.lines().enumerate() {
            if calls < 6 && l.contains(&call) && !starts_at_margin(l) {
                let file_name = path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
                let _ = writeln!(text, "{file_name}:{}: {}", k + 1, l.trim());
                calls += 1;
            }
        }
    }
    Some(text)
}

/// The C of a fixture, with the image header and the function table beside it, and the pointer
/// width of the program. With a `functions_per_file`, the output splits into a header, a data
/// file and several function files.
fn emit(fixture: &Fixture, tag: &str, functions_per_file: usize, dialect: ra_asm_emit::Dialect) -> (ra_asm_testing::Scratch, String, u32) {
    let binary = fixture.name();
    let image = fixture.image();
    let mut analysis = ra_asm_analysis::analyze_with(&image, &fixture.facts);
    // The second images join the program's module, as `ras emit --with` ports them, and the static
    // part of a ported DLL's import library stays the program's.
    let with_images: Vec<ra_asm_pe::Image> = fixture.with.iter().map(|p| ra_asm_pe::load(p).unwrap()).collect();
    for with in &with_images {
        ra_asm_analysis::symbols::port_import_library(&image, &mut analysis.functions, with);
    }
    let with_analyses = companion_analyses(&image, &analysis, &with_images);
    let companions: Vec<ra_asm_lift::Companion<'_>> =
        with_images.iter().zip(&with_analyses).map(|(image, analysis)| ra_asm_lift::Companion { image, analysis }).collect();
    let lift_options = ra_asm_lift::LiftOptions { standalone: true, x87: fixture.x87 };
    let mut lifted = if companions.is_empty() {
        ra_asm_lift::lift_with(&image, &analysis, lift_options)
    } else {
        ra_asm_lift::lift_frozen_with(&image, &analysis, &companions, lift_options)
    };
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Abi);
    let mut signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    lifted.apply_names(&analysis, Some(&mut signatures));
    for with in &with_analyses {
        lifted.apply_names(with, Some(&mut signatures));
    }
    let mut infos = ra_asm_emit::functions::infos(&analysis);
    if !with_images.is_empty() {
        // What the lift of a system DLL traps on is the census's to list, not this port's to fix:
        // it is said on stderr, and the port runs as far as the program needs the DLL.
        let coverage = ra_asm_lift::coverage(&analysis, &lifted);
        for u in &coverage.uncovered {
            eprintln!("{binary}: the lift traps on {} ({} times, first at {:#x})", u.mnemonic, u.count, u.example);
        }
        for info in infos.values_mut() {
            info.image = image_file_name(&image);
        }
        for (with, analysis) in with_images.iter().zip(&with_analyses) {
            infos.extend(ra_asm_emit::functions::infos(analysis).into_iter().map(|(ir, mut info)| {
                info.image = image_file_name(with);
                (ir, info)
            }));
        }
    }
    let names = infos.iter().map(|(ir, i)| (ir.clone(), i.name.clone())).collect();
    let classes = std::iter::once(&analysis).chain(&with_analyses).flat_map(|a| ra_asm_emit::classes(a, &signatures)).collect();
    // A 32-bit program's imports that take a structure laid out for 4-byte pointers go through
    // the wrappers of `adapters.c`, as `ras emit` writes them.
    let guest32 = image.pointer_size() == 4;
    // In C++ the object of a container's member function reads as the container, as `ras emit` writes it.
    let containers = if dialect == ra_asm_emit::Dialect::Cpp { ra_asm_emit::containers(&analysis) } else { Vec::new() };
    let options = ra_asm_emit::COptions { names, dialect, classes, guest32, containers, ..Default::default() };
    let unit = ra_asm_emit::emit_unit(&lifted.module, &options);
    // The emit that drops each function's IR as it goes, as `ras emit` and the pipeline do, writes
    // the same unit.
    let dropping = ra_asm_emit::emit_unit_dropping(&mut lifted.module.clone(), &options);
    assert!(dropping.text() == unit.text(), "{binary}: the emit that drops the IR as it goes writes another unit");
    let mut files = if fixture.modules {
        let objects = ra_asm_emit::functions::objects(&infos);
        unit.module_files(&objects).unwrap_or_else(|| panic!("{binary}: the symbols name fewer than two modules"))
    } else {
        unit.files(functions_per_file)
    };
    // The port as `ras emit` writes it: formatted when clang-format is on the PATH.
    ra_asm_emit::format_files(&mut files, &unit.functions);
    let dir = scratch(&format!("{binary}-{tag}"));
    ra_asm_emit::write_files(&dir, &files).unwrap();
    // The bytes of the data sections the source embeds, beside it.
    for (name, bytes) in &unit.blobs {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    std::fs::write(dir.join("image.h"), ra_asm_lift::image_header(&image, &analysis, &lifted, Some(&signatures))).unwrap();
    std::fs::write(dir.join("functions.json"), ra_asm_emit::table(&unit.functions, &files, &infos)).unwrap();
    write_resources(&dir, &image);
    // A PlayStation program reads its own bytes at their addresses in the console's RAM, where the
    // port's runtime loads them.
    if image.psx.is_some() {
        std::fs::write(dir.join("image.bin"), image.mapped()).unwrap();
    }
    (dir, unit.text(), u32::from(image.pointer_size()) * 8)
}

/// The program's resources as `resources.res` in the port's directory, as `ras emit` writes them,
/// for the link to fold into the port.
fn write_resources(dir: &Path, image: &ra_asm_pe::Image) {
    if !image.resources.is_empty() {
        std::fs::write(dir.join("resources.res"), ra_asm_pe::resources::res_file(image)).unwrap();
    }
}

/// The Rust package of a fixture, built by cargo and run; its output must match the reference's.
fn run_rust_oracle(binary: &str, expected_name: &str, functions_per_file: usize) {
    run_rust_oracle_with(&fixture(binary, expected_name), functions_per_file);
}

fn run_rust_oracle_with(fixture: &Fixture, functions_per_file: usize) {
    if ra_asm_testing::tool("cargo").is_none() {
        return;
    }
    let binary = fixture.name();
    let test = port_test(binary, "Rust", &functions_per_file.to_string());
    let image = ra_asm_pe::load(&fixture.binary_path()).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, ra_asm_lift::LiftOptions { standalone: true, x87: fixture.x87 });
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Abi);
    ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    lifted.apply_names(&analysis, None);
    let infos = ra_asm_emit::functions::infos(&analysis);
    let names = infos.iter().map(|(ir, i)| (ir.clone(), i.name.clone())).collect();
    let imports = image.imports.iter().filter_map(|i| i.name.clone().map(|n| (n, i.dll.clone()))).collect();
    let entry = lifted.entry.and_then(|e| lifted.functions.get(&e).cloned());
    let package = binary.trim_end_matches(".exe").to_owned();
    let pointer_bits = u32::from(image.pointer_size()) * 8;
    let resources = !image.resources.is_empty();
    let options = ra_asm_emit::RustOptions {
        names,
        imports,
        entry,
        package: package.clone(),
        functions_per_file,
        pointer_bits,
        resources,
        ..Default::default()
    };
    let mut output = ra_asm_emit::emit_rust(&lifted.module, &options);
    // The port as `ras emit` writes it: formatted when rustfmt is on the PATH.
    ra_asm_emit::format_files(&mut output.files, &output.functions);
    let dir = scratch(&format!("{binary}-rust-{functions_per_file}"));
    ra_asm_emit::write_files(&dir, &output.files).unwrap();
    write_resources(&dir, &image);
    std::fs::write(dir.join("functions.json"), ra_asm_emit::table(&output.functions, &output.files, &infos)).unwrap();
    check_table(binary, &dir);
    if !windows_host(binary) {
        return;
    }
    let target = dir.join("target");
    // The package is lint-clean: clippy, with the compiler's warnings, finds nothing to say.
    if Command::new("cargo").args(["clippy", "--version"]).output().is_ok_and(|o| o.status.success()) {
        let clippy = Command::new("cargo")
            .args(["clippy", "--release", "--quiet", "--manifest-path"])
            .arg(dir.join("Cargo.toml"))
            .arg("--target-dir")
            .arg(&target)
            .args(["--", "-D", "warnings"])
            .output()
            .unwrap();
        assert_built(&test, "cargo clippy", &dir, &clippy);
    } else {
        // The lint is a cargo component, not a file of the PATH: it is required as a tool is.
        assert!(
            ra_asm_testing::tools::skip_allowed(),
            "cargo clippy is not installed and the test needs it: install it, or set {}=1 to skip",
            ra_asm_testing::tools::ALLOW_SKIP
        );
        eprintln!("SKIPPED: cargo clippy is not installed: the lint of {binary}'s Rust is skipped");
    }
    let build = Command::new("cargo")
        .args(["build", "--release", "--manifest-path"])
        .arg(dir.join("Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .output()
        .unwrap();
    assert_built(&test, "cargo build", &dir, &build);
    let exe = target.join("release").join(format!("{package}.exe"));
    let run = Command::new(&exe).current_dir(&dir).output().unwrap();
    fixture.compare(&test, &run, &exe);
}

#[test]
fn hello64_runs_as_rust() {
    run_rust_oracle("hello64.exe", "hello.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn control64_runs_as_rust() {
    run_rust_oracle("control64.exe", "control.txt", 4);
}

#[test]
fn float64_runs_as_rust() {
    run_rust_oracle("float64.exe", "float.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The function table names every function, and each `line` is the function's definition, under
/// its name, in its file.
fn check_table(binary: &str, dir: &Path) {
    let table: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("functions.json")).unwrap()).unwrap();
    let entries = table.as_array().unwrap();
    assert!(!entries.is_empty(), "{binary}: an empty function table");
    for e in entries {
        let addr = e["addr"].as_str().unwrap();
        assert!(addr.starts_with("0x") && addr.len() >= 10, "{binary}: address {addr}");
        let name = e["name"].as_str().unwrap();
        assert!(!name.is_empty());
        if let Some(line) = e["line"].as_u64() {
            let file = std::fs::read_to_string(dir.join(e["file"].as_str().unwrap())).unwrap();
            let text = file.lines().nth(line as usize - 1).unwrap_or("");
            // A C++ method, virtual or not, is defined as `Class::method(`, under the line of record.
            let defines = text.contains(&format!("{name}(")) || text.contains("::");
            // rustfmt breaks a long signature after its name's parenthesis; a C body opens with its
            // entry hook on the definition line.
            let opens = text.ends_with('{') || text.ends_with('(') || text.contains(" { RA_ENTER(\"");
            assert!(defines && opens, "{binary}: line {line} of {addr} is `{text}`");
            assert_eq!(e["status"], if e["traps"] == 0 { "lifted" } else { "partial" });
            assert!(e["copies"].is_u64(), "{binary}: {e}");
            let grade = &e["grade"];
            for figure in ["gotos", "casts", "unresolved_calls", "stack_accesses", "lines"] {
                assert!(grade[figure].is_u64(), "{binary}: no {figure} in the grade of {e}");
            }
            assert!(grade["lines"].as_u64() > Some(1), "{binary}: {e}");
        } else {
            // A dead function (code no path reaches) is listed with why, and not written.
            let unwritten = ["thunk", "not lifted", "runtime", "dead"];
            assert!(unwritten.iter().any(|s| e["status"] == *s), "{binary}: {e}");
            assert!(e["status"] != "dead" || e["dead"].is_string(), "{binary}: a dead function without its reason: {e}");
        }
    }
}

fn run_oracle(binary: &str, expected_name: &str) {
    run_oracle_with(binary, expected_name, "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

fn run_oracle_with(binary: &str, expected_name: &str, tag: &str, functions_per_file: usize, dialect: ra_asm_emit::Dialect) {
    run_fixture_as_c(&fixture(binary, expected_name), tag, functions_per_file, dialect);
}

fn run_fixture_as_c(fixture: &Fixture, tag: &str, functions_per_file: usize, dialect: ra_asm_emit::Dialect) {
    run_fixture_as_c_with(fixture, tag, functions_per_file, dialect, false);
}

/// The most of a port's output that is kept: past it a port that prints in a loop is read and
/// forgotten until it ends or its time is up.
const OUTPUT_KEPT: usize = 64 << 20;

/// The port's build has this long, and its run `RUN_LIMIT`: a port that loops (a lock the host
/// never releases, a trap the program retries) or a build that never ends would otherwise hold the
/// test until the harness gives up, and say nothing.
const BUILD_LIMIT: Duration = Duration::from_secs(600);
const RUN_LIMIT: Duration = Duration::from_secs(120);

/// Reads a pipe of the child to its end on a thread of its own, keeping [`OUTPUT_KEPT`] bytes.
fn drain<R: std::io::Read + Send + 'static>(pipe: Option<R>) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let Some(mut pipe) = pipe else { return bytes };
        let mut buffer = vec![0u8; 1 << 16];
        while let Ok(n) = pipe.read(&mut buffer)
            && n > 0
        {
            if bytes.len() < OUTPUT_KEPT {
                bytes.extend_from_slice(&buffer[..n]);
            }
        }
        bytes
    })
}

/// The output of `command`, run for at most `limit`: past it the process is killed and its stderr
/// ends with a line that says how long it had.
fn output_within(command: &mut Command, limit: Duration) -> std::process::Output {
    let mut child = command.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let mut killed = false;
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            killed = true;
            break child.wait().unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let stdout = stdout.join().unwrap();
    let mut stderr = stderr.join().unwrap();
    if killed {
        stderr.extend_from_slice(format!("\nthe process had not ended after {} s and was killed\n", limit.as_secs()).as_bytes());
    }
    std::process::Output { status, stdout, stderr }
}

/// With `trace`, the port names every lifted function it enters on stderr (`RA_TRACE`): the
/// ignored `_traced` tests, for a port that crashes in the clang-less shell of a worker.
fn run_fixture_as_c_with(fixture: &Fixture, tag: &str, functions_per_file: usize, dialect: ra_asm_emit::Dialect, trace: bool) {
    let Some(port) = run_port_as_c(fixture, tag, functions_per_file, dialect, trace) else { return };
    if !fixture.with.is_empty() && !trace && fixture.printed(&port.run).trim_end() != fixture.reference().trim_end() {
        keep_failed_port(&port.test, &port.dir, &port.exe);
    }
    fixture.compare(&port.test, &port.run, &port.exe);
}

/// A C port built and run: the name it fails under, its directory, its executable and the run.
struct PortRun {
    test: String,
    dir: ra_asm_testing::Scratch,
    exe: PathBuf,
    run: std::process::Output,
}

/// Emits, builds and runs the C port of `fixture`, or `None` where clang is missing or this host
/// does not build the port; a build that fails fails the test.
fn run_port_as_c(fixture: &Fixture, tag: &str, functions_per_file: usize, dialect: ra_asm_emit::Dialect, trace: bool) -> Option<PortRun> {
    let (test, dir, exe) = build_port_as_c(fixture, tag, functions_per_file, dialect, trace, false)?;
    let run = output_within(Command::new(&exe).current_dir(&dir), RUN_LIMIT);
    Some(PortRun { test, dir, exe, run })
}

/// Emits and builds the C port of `fixture`: the name it fails under, its directory and its
/// executable, or `None` where clang is missing or this host does not build the port. With
/// `session`, the port's imports go through the session's wrappers (`runtime/replay.c`).
fn build_port_as_c(
    fixture: &Fixture,
    tag: &str,
    functions_per_file: usize,
    dialect: ra_asm_emit::Dialect,
    trace: bool,
    session: bool,
) -> Option<(String, ra_asm_testing::Scratch, PathBuf)> {
    if ra_asm_testing::tool("clang").is_none() {
        return None;
    }
    let binary = fixture.name();
    let language = match dialect {
        ra_asm_emit::Dialect::C => "C",
        ra_asm_emit::Dialect::Cpp => "C++",
    };
    let test = port_test(binary, language, tag);
    let (dir, c, bits) = emit(fixture, tag, functions_per_file, dialect);
    check_table(binary, &dir);
    assert!(!fixture.no_goto || !c.contains("goto "), "{binary}: the C has a goto:\n{c}");
    if !builds_here(binary) {
        return None;
    }
    let sources: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "c" || x == "cpp"))
        .collect();
    let exe = dir.join("program.exe");
    // clang compiles each file in its own language by its extension; the driver stays C. The
    // debug information lets a crash report name its function and line. The port, the runtime
    // and the driver build warning-free under the strict flags.
    let psx = dir.join("image.bin").is_file();
    let mut build = Command::new("clang");
    build.args(["-O1", "-g", "-Wall", "-Wextra", "-Werror"]);
    // A C translation embeds its large data sections (`#embed`, C23), as the port's build compiles
    // it; a C++ one keeps their initializers, and one -std cannot name both languages.
    if sources.iter().all(|p| p.extension().is_some_and(|x| x == "c")) {
        build.arg("-std=c23");
    }
    if cfg!(windows) {
        // A 32-bit program's port keeps its 32-bit pointers: the binary is not large-address-aware.
        build.args(["-gcodeview", "-fuse-ld=lld"]);
        if psx {
            // A PlayStation program's port maps the console's RAM at 2 GB, past what a binary that
            // is not large-address-aware reaches: it is linked aware at a fixed low base, and the
            // driver's cage keeps everything it allocates below 4 GB, where the program's
            // pointers reach.
            build.args(["-DRA_PSX", "-Wl,/base:0x400000", "-Wl,/dynamicbase:no"]);
        } else if bits == 32 {
            build.arg("-Wl,/largeaddressaware:no");
        }
        if dir.join("resources.res").is_file() {
            build.arg(dir.join("resources.res"));
        }
    } else if bits == 32 {
        // On Linux the executable sits at its fixed low address, and the Win32 layer keeps the
        // stacks and the heap below 2 GB.
        build.args(["-fno-pie", "-no-pie"]);
    }
    // A crash or a trap names the last lifted functions entered, which the whole trace of a port
    // with a second image would bury: the DLL's attach runs hundreds before the program's `main`.
    build.arg(if trace { "-DRA_TRACE" } else { "-DRA_TRACE_LAST" });
    if session {
        build.arg("-DRA_SESSION").arg(root().join("runtime/replay.c"));
    }
    build.args(&sources).arg(root().join("runtime/driver.c")).arg("-I").arg(&dir).arg("-I").arg(root().join("runtime")).arg("-o").arg(&exe);
    if cfg!(windows) {
        // The system libraries the fixtures import from; an unused one costs nothing.
        build.args(["-lkernel32", "-luser32", "-lshell32", "-lws2_32", "-lole32", "-loleaut32", "-ladvapi32"]);
        // A C++ port links msvcp140's imports and the static part of its import library (the
        // vector algorithms, `std::_Facet_Register`) through msvcprt.lib.
        if sources.iter().any(|p| p.extension().is_some_and(|x| x == "cpp")) {
            build.arg("-lmsvcprt");
        }
    } else {
        // The program's imports are the Win32 layer of the driver, which dlsym finds among the
        // executable's own exports, and the host's C library.
        build.args(["-rdynamic", "-pthread", "-ldl", "-lm"]);
    }
    let build = output_within(&mut build, BUILD_LIMIT);
    assert_built(&test, "clang", &dir, &build);
    Some((test, dir, exe))
}

/// An rhtest program, MSVC-built for x86 with its static C runtime, as `<name>-<variant>.exe`;
/// the port prints `<name>.txt` and exits with its last line's code.
/// An rhtest program's variant: its reference is the program's (`<name>.txt`), unless the variant
/// prints its own (`<name>-<variant>.txt`: an x87 build whose extended precision shows in the
/// bits). The `ia32` variants, built for the x87 alone, are lifted with the exact unit.
fn rhtest(name: &str, variant: &str) -> Fixture {
    let own = format!("rhtest/{name}-{variant}.txt");
    let expected = if root().join("testdata").join(&own).is_file() { own } else { format!("rhtest/{name}.txt") };
    let x87 = if variant.starts_with("ia32") { ra_asm_lift::X87Unit::Exact } else { ra_asm_lift::X87Unit::Double };
    Fixture {
        binary: format!("rhtest/{name}-{variant}.exe"),
        expected,
        exit_line: true,
        no_goto: false,
        x87,
        by_signatures: false,
        facts: ra_asm_analysis::Facts::default(),
        modules: false,
        with: Vec::new(),
    }
}

/// The `clang` variant of a C++ rhtest program ported with the x86 C++ runtime: `msvcp140.dll`
/// of this Windows's `SysWOW64`, whose exports the 64-bit DLL does not carry under the program's
/// mangled names and whose objects have other layouts, so the DLL ports with the program.
fn run_rhtest_with_x86_cpp_runtime_as_c(name: &str) {
    let Some(dll) = system_x86_dll(name, "msvcp140.dll") else { return };
    let fixture = Fixture { with: vec![dll], ..rhtest(name, "clang") };
    run_fixture_as_c(&fixture, "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// The signatures of the installed toolset's static x86 C runtime (`libcmt.lib`,
/// `libvcruntime.lib`, `libucrt.lib`), or `None` without a toolset.
fn installed_runtime_signatures() -> Option<ra_asm_analysis::SignatureSet> {
    let paths = ra_asm_analysis::signatures::installed_msvc_runtime("x86")?;
    let mut set = ra_asm_analysis::SignatureSet::default();
    for path in &paths {
        set.extend(ra_asm_analysis::SignatureSet::from_library(path).unwrap_or_else(|e| panic!("{}: {e:#}", path.display())));
    }
    Some(set)
}

/// The release of MSVC whose static runtime the `static` variants of rhtest hold.
const RHTEST_LINKED_RUNTIME: &str = "14.51";

/// The `static` variant of an rhtest program read without its map: the installed toolset's
/// runtime signatures name the C runtime instead, and the port runs the same.
fn run_rhtest_static_by_signatures_as_c(name: &str) {
    let Some(paths) = ra_asm_analysis::signatures::installed_msvc_runtime("x86") else {
        eprintln!("no MSVC toolset with libcmt.lib: the signature oracle is skipped");
        return;
    };
    // The programs hold the runtime of one release of MSVC. Another release's library holds its
    // startup in other bytes: the entry goes unrecognized, and the port would start in a runtime
    // half its own and half the library's (the analysis's own test of the signatures skips the
    // same way).
    let linked = format!("/{RHTEST_LINKED_RUNTIME}.");
    if !paths.iter().any(|p| p.to_string_lossy().replace('\\', "/").contains(&linked)) {
        eprintln!(
            "the installed toolset is not the {RHTEST_LINKED_RUNTIME} the programs were linked with: the signature oracle is skipped"
        );
        return;
    }
    let fixture = Fixture { by_signatures: true, ..rhtest(name, "static") };
    run_fixture_as_c(&fixture, "sig", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// The native output of an rhtest binary in the form `compare` reads: the output, then `exit = N`
/// (a 32-bit Windows program runs on this host as it is).
fn native_output(path: &Path) -> String {
    let run = Command::new(path).current_dir(path.parent().unwrap()).output().unwrap();
    let mut text = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
    let _ = writeln!(text, "exit = {}", run.status.code().unwrap_or(-1));
    text
}

/// A maintenance aid, run by name: the reference of an rhtest program that has none yet, from the
/// native run of one of its variants, and the reference of a variant whose native output differs
/// from the program's (`<name>-<variant>.txt`), written or removed as the difference stands.
#[test]
#[ignore = "a maintenance aid: writes <name>.txt for every rhtest program without one, and <name>-<variant>.txt where a variant differs, run by name"]
fn rhtest_write_references() {
    let dir = root().join("testdata/rhtest");
    let mut variants = Vec::new();
    for entry in std::fs::read_dir(&dir).unwrap().flatten() {
        let path = entry.path();
        if path.extension().is_none_or(|x| x != "exe") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap().to_owned();
        let name = stem.split('-').next().unwrap().to_owned();
        let reference = dir.join(format!("{name}.txt"));
        if !reference.exists() {
            std::fs::write(&reference, native_output(&path)).unwrap();
            eprintln!("{}: written from {stem}", reference.display());
        }
        variants.push((name, stem, path));
    }
    for (name, stem, path) in variants {
        let program = std::fs::read_to_string(dir.join(format!("{name}.txt"))).unwrap().replace("\r\n", "\n");
        let own = dir.join(format!("{stem}.txt"));
        let text = native_output(&path);
        if text.trim_end() == program.trim_end() {
            if own.exists() {
                std::fs::remove_file(&own).unwrap();
                eprintln!("{}: removed, {stem} prints the program's reference", own.display());
            }
        } else if std::fs::read_to_string(&own).ok().is_none_or(|t| t.replace("\r\n", "\n") != text) {
            std::fs::write(&own, text).unwrap();
            eprintln!("{}: written, {stem} differs from the program's reference", own.display());
        }
    }
}

fn run_rhtest_as_c(name: &str, variant: &str) {
    run_fixture_as_c(&rhtest(name, variant), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

fn run_rhtest_as_rust(name: &str, variant: &str) {
    run_rust_oracle_with(&rhtest(name, variant), ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn hello64_runs_as_c() {
    run_oracle("hello64.exe", "hello.txt");
}

#[test]
fn control64_runs_as_c() {
    run_oracle("control64.exe", "control.txt");
}

/// The compiler's output read back as its source: `collatz`'s rotated loop as a `for` over its
/// two induction variables with the `cmov` of its ternary absorbed into the step, `print_int`'s
/// digit loop as the `do ... while` it is written as, the division and the remainder by ten as
/// the operators behind the magic multiply, and the walk to a string's end as `strlen`.
#[test]
fn control_reads_as_source() {
    for binary in ["control64.exe", "control32.exe"] {
        let (_, c, _) = emit(&fixture(binary, "control.txt"), "source", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        for expected in [
            "rcx_phi = 27u; rcx_phi != 1u; rax_phi++, rcx_phi = (",
            "(rcx_phi * 3u) + 1u)",
            "_phi > 9u);",
            " / 10u;",
            " % 10u)",
            "ra_strlen((const char *)(uintptr_t)(arg0))",
            // `classify`'s switch reads over an enum of its cases (task 115).
            "enum classify_case { CLASSIFY_0 = 0, CLASSIFY_1 = 1, ",
            "switch ((enum classify_case)",
            "case CLASSIFY_8:",
        ] {
            assert!(c.contains(expected), "{binary}: no `{expected}` in the C:\n{c}");
        }
        assert!(!c.contains("3435973837"), "{binary}: the magic multiply is still in the C:\n{c}");
    }
}

#[test]
fn inline64_runs_as_c() {
    run_oracle("inline64.exe", "inline.txt");
}

#[test]
fn inline32_runs_as_c() {
    run_oracle("inline32.exe", "inline.txt");
}

#[test]
fn scan64_runs_as_c() {
    run_oracle("scan64.exe", "scan.txt");
}

#[test]
fn scan32_runs_as_c() {
    run_oracle("scan32.exe", "scan.txt");
}

#[test]
fn inline64_runs_as_rust() {
    run_rust_oracle("inline64.exe", "inline.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The inlining undone: `score`, inlined into `show_low`, `show_high` and `show_from`, reads as
/// one function `H_<address>` of the C, its prototype, its definition and a call in each of the
/// three callers; no second helper is made of it.
#[test]
fn inline_reads_as_source() {
    for binary in ["inline64.exe", "inline32.exe"] {
        let (_, c, _) = emit(&fixture(binary, "inline.txt"), "source", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        let word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
        let helpers: std::collections::BTreeSet<&str> = c
            .match_indices("H_")
            .filter(|(at, _)| !c[..*at].ends_with(word))
            .map(|(at, _)| c[at..].split(|ch: char| !word(ch)).next().unwrap())
            .collect();
        assert_eq!(helpers.len(), 1, "{binary}: one outlined helper in the C, not {helpers:?}:\n{c}");
        let helper = helpers.first().unwrap();
        let calls = c.matches(&format!("{helper}(")).count();
        assert!(calls >= 5, "{binary}: {helper} is declared, defined and called three times, not {calls} mentions:\n{c}");
        for caller in ["show_low", "show_high", "show_from"] {
            // The definition: the mention whose line opens a body.
            let definition = c
                .match_indices(&format!(" {caller}("))
                .map(|(at, _)| &c[at..])
                .find(|rest| rest.lines().next().is_some_and(|line| line.contains(" { RA_ENTER(\"")))
                .unwrap_or_else(|| panic!("{binary}: no definition of {caller}:\n{c}"));
            let body = definition.split("\n}").next().unwrap();
            assert!(body.contains(&format!("{helper}(")), "{binary}: {caller} calls the helper:\n{body}");
            assert!(!body.contains("while (") && !body.contains("for ("), "{binary}: {caller} keeps no loop:\n{body}");
        }
    }
}

/// The lines fixture, held to its output alone: `load`'s guard, which the entry and the exit of
/// the handler loop share while the loop's other way out returns through the common return,
/// is still reached by `goto` in C; [`lines_places_every_label`] holds each one to its label.
fn lines_fixture(binary: &str) -> Fixture {
    Fixture { no_goto: false, ..fixture(binary, "lines.txt") }
}

#[test]
fn lines64_runs_as_c() {
    run_fixture_as_c(&lines_fixture("lines64.exe"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

#[test]
fn lines32_runs_as_c() {
    run_fixture_as_c(&lines_fixture("lines32.exe"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// `load`, whose two ways out of the handler loop both reach the line loop's head: every `goto`
/// of a function names a label line (`name:;`) of the same function, not a name another function
/// places or a substring of a longer one.
#[test]
fn lines_places_every_label() {
    for binary in ["lines64.exe", "lines32.exe"] {
        let (_, c, _) = emit(&lines_fixture(binary), "labels", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        // A function's definition ends at its unindented closing brace.
        for function in c.split("\n}\n") {
            let labels: HashSet<&str> = function.lines().filter_map(|l| l.trim().strip_suffix(":;")).collect();
            for (at, _) in function.match_indices("goto ") {
                let name = function[at + 5..].split(';').next().unwrap().trim();
                assert!(labels.contains(name), "{binary}: `goto {name}` has no label line `{name}:;` in its function:\n{function}");
            }
        }
    }
}

#[test]
fn obfusc64_runs_as_c() {
    run_oracle("obfusc64.exe", "obfusc.txt");
}

#[test]
fn obfusc32_runs_as_c() {
    run_oracle("obfusc32.exe", "obfusc.txt");
}

/// The obfuscation undone: the flattened function reads as its loop, with no dispatcher switch
/// and none of its state numbers (0x3a1 and 0x1f2 of the source) left; the encrypted strings are
/// literals; the bogus branch behind the opaque predicate, which would have decrypted "never",
/// is gone.
#[test]
fn obfusc_reads_as_source() {
    for binary in ["obfusc64.exe", "obfusc32.exe"] {
        let (_, c, _) = emit(&fixture(binary, "obfusc.txt"), "source", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        for expected in ["\"Collatz steps\\r\\n\"", "\"steps \"", "memcpy("] {
            assert!(c.contains(expected), "{binary}: no `{expected}` in the C:\n{c}");
        }
        assert!(c.contains("while (") || c.contains("for ("), "{binary}: no loop in the C:\n{c}");
        for absent in ["switch (", "929", "498", "never"] {
            assert!(!c.contains(absent), "{binary}: `{absent}` is still in the C:\n{c}");
        }
    }
}

#[test]
fn float64_runs_as_c() {
    run_oracle("float64.exe", "float.txt");
}

/// The split output: a header, a data file and several function files build and run together.
#[test]
fn classes64_runs_as_c() {
    run_oracle("classes64.exe", "classes.txt");
}

#[test]
fn classes64_runs_as_rust() {
    run_rust_oracle("classes64.exe", "classes.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The 32-bit fixtures, as C and as Rust: the port runs as a 64-bit program that keeps the
/// program's 32-bit pointers.
#[test]
fn hello32_runs_as_c() {
    run_oracle("hello32.exe", "hello.txt");
}

/// The PlayStation's hello program as C: its `printf` is the BIOS's (`runtime/psx.h`), whose fifth
/// argument the caller leaves on its stack, and the program's absolute addresses are the console's
/// RAM the driver maps.
#[test]
fn hello_psx_runs_as_c() {
    run_oracle("hello_psx.exe", "hello_psx.txt");
}

#[test]
fn control32_runs_as_c() {
    run_oracle("control32.exe", "control.txt");
}

#[test]
fn float32_runs_as_c() {
    run_oracle("float32.exe", "float.txt");
}

#[test]
fn classes32_runs_as_c() {
    run_oracle("classes32.exe", "classes.txt");
}

#[test]
fn control32_runs_as_rust() {
    run_rust_oracle("control32.exe", "control.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn float32_runs_as_rust() {
    run_rust_oracle("float32.exe", "float.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn classes32_runs_as_rust() {
    run_rust_oracle("classes32.exe", "classes.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// Thread-local storage: each thread's own block, from the image's template, and the callbacks.
/// The names the image gives its functions are the names of the C: the classes fixture has no
/// PDB, so the link map beside it names its virtual functions (`Rect::area` as `Rect_area`) and
/// its entry.
#[test]
fn classes64_names_its_functions_in_the_c() {
    let (_, c, _) = emit(&fixture("classes64.exe", "classes.txt"), "names", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    let image = ra_asm_pe::load(&root().join("testdata/bin/classes64.exe")).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let named: Vec<(&str, u64)> =
        analysis.functions.values().map(|f| (f.name.as_str(), f.entry)).filter(|(n, _)| !n.starts_with("F_")).collect();
    assert!(named.iter().any(|(n, _)| *n == "Rect_area"), "no map name among {named:?}");
    assert!(named.iter().any(|(n, _)| *n == "mainCRTStartup_"), "the entry is not named among {named:?}");
    for (name, address) in named {
        assert!(c.contains(&format!(" {name}(")), "the C does not define {name}");
        assert!(!c.contains(&ra_asm_lift::function_name(address)), "{name} is still named by its address somewhere:\n{c}");
    }
}

/// The virtual calls of the classes fixture read as direct calls: `describe` takes a `Shape` and
/// `describe_named` a `Named` whose class the call does not know, so each call tests the slot's
/// code address against the functions the vtables fill it with and calls the one it holds by
/// name; no call through a pointer is left.
#[test]
fn classes64_calls_its_virtual_functions_by_name() {
    let (_, c, _) =
        emit(&fixture("classes64.exe", "classes.txt"), "devirtualized", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    let image = ra_asm_pe::load(&root().join("testdata/bin/classes64.exe")).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let name = |address: u64| analysis.function(address).unwrap_or_else(|| panic!("a function at {address:#x}")).name.clone();
    let body = |address: u64| {
        let name = name(address);
        let start = c.find(&format!("RA_ENTER(\"{name}\")")).unwrap_or_else(|| panic!("the C does not define {name}:\n{c}"));
        let end = c[start..].find("\n}\n").map_or(c.len(), |k| start + k);
        (name, c[start..end].to_owned())
    };
    // `describe` and `describe_named`, by their addresses in `classes64.map`, with the functions
    // their calls reach: `Square::area`, `Rect::area`, `Square::name`, `Rect::name`,
    // `Shape::scale`, `Rect::scale`; `Rect::label`, `Named::label`, `Rect::weight`, `Named::weight`.
    for (caller, callees) in [
        (0x1_4000_1070, &[0x1_4000_11d0, 0x1_4000_1200, 0x1_4000_11e0, 0x1_4000_1210, 0x1_4000_11f0, 0x1_4000_1220][..]),
        (0x1_4000_10c0, &[0x1_4000_1230, 0x1_4000_1250, 0x1_4000_1240, 0x1_4000_1260][..]),
    ] {
        let (caller, text) = body(caller);
        assert!(!text.contains("(*)("), "{caller} still calls through a pointer:\n{text}");
        for &callee in callees {
            let callee = name(callee);
            assert!(text.contains(&format!("{callee}(")), "{caller} does not call {callee} by name:\n{text}");
        }
    }
}

/// A program over the static C runtime: the PDB beside it names every function, the runtime's
/// functions are called in the host's runtime rather than lifted, and the port starts at `main`.
#[test]
fn crt64_runs_as_c() {
    let (dir, c, _) = emit(&fixture("crt64.exe", "crt.txt"), "names", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    // A lifted body names itself in its entry hook; a function called in the host's runtime has none.
    let lifted = |name: &str| c.contains(&format!("RA_ENTER(\"{name}\")"));
    assert!(lifted("main_") && lifted("total") && lifted("label"), "the program's functions are not lifted under their names:\n{c}");
    assert!(c.contains("printf(") && !lifted("printf"), "printf is not called in the host's runtime:\n{c}");
    assert!(!lifted("mainCRTStartup") && !lifted("__scrt_common_main_seh"), "the runtime's startup is lifted:\n{c}");
    let table: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("functions.json")).unwrap()).unwrap();
    let entry = |name: &str| table.as_array().unwrap().iter().find(|e| e["name"] == name).cloned().unwrap_or_else(|| panic!("no {name}"));
    assert_eq!(entry("printf")["status"], "runtime");
    assert_eq!(entry("printf")["imports"], serde_json::json!(["printf"]));
    assert_eq!(entry("main_")["status"], "lifted");
    assert_eq!(entry("mainCRTStartup")["status"], "runtime");
    run_oracle("crt64.exe", "crt.txt");
}

/// The reference of the crt fixture is what the native program prints.
#[test]
#[cfg_attr(not(windows), ignore = "runs the Windows fixture natively")]
fn crt64_expected_is_the_native_output() {
    let run = Command::new(root().join("testdata/bin/crt64.exe")).output().unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
    let expected = std::fs::read_to_string(root().join("testdata/expected/crt.txt")).unwrap().replace("\r\n", "\n");
    assert_output("crt64.exe: native", &expected, &stdout, &format!("exit {:?}", run.status.code()));
    assert!(run.status.success());
}

#[test]
fn tls64_runs_as_c() {
    run_oracle("tls64.exe", "tls.txt");
}

#[test]
fn tls32_runs_as_c() {
    run_oracle("tls32.exe", "tls.txt");
}

#[test]
fn tls64_runs_as_rust() {
    run_rust_oracle("tls64.exe", "tls.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn tls32_runs_as_rust() {
    run_rust_oracle("tls32.exe", "tls.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The window program: user32 calls the program's window procedure back (on x86 through its
/// universal entry point, with the four arguments in registers), the message loop runs to the
/// quit message, and the 32-bit port's WNDCLASSA, MSG and PAINTSTRUCT go through the runtime's
/// adapters.
#[test]
fn window64_runs_as_c() {
    run_oracle("window64.exe", "window.txt");
}

/// The window program's port built with the session's wrappers: a run with `RA_RECORD` writes
/// every import it calls and every message the host calls its window procedure with, and a run
/// with `RA_REPLAY` answers each call from that file and calls the procedure itself, with no
/// window, and prints what the native program prints. A session that differs from what the port
/// calls stops the replay at that event.
#[test]
fn window64_replays_its_session() {
    let fixture = fixture("window64.exe", "window.txt");
    let Some((test, dir, exe)) =
        build_port_as_c(&fixture, "session", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, false, true)
    else {
        return;
    };
    let session = dir.join("window64.session");
    let record = output_within(Command::new(&exe).current_dir(&dir).env("RA_RECORD", &session), RUN_LIMIT);
    fixture.compare(&format!("{test}, recording"), &record, &exe);
    let text = std::fs::read_to_string(&session).unwrap();
    for event in ["call RegisterClassA ", "back i+0x", "call DispatchMessageA ", "call ExitProcess 0x0 ! exit"] {
        assert!(text.contains(event), "{test}: the session has no `{event}`:\n{text}");
    }
    let replay = output_within(Command::new(&exe).current_dir(&dir).env("RA_REPLAY", &session), RUN_LIMIT);
    fixture.compare(&format!("{test}, replaying"), &replay, &exe);
    let stderr = String::from_utf8_lossy(&replay.stderr);
    assert!(stderr.contains("ra: replayed the "), "{test}: the replay did not reach the session's end:\n{stderr}");
    // The class's instance handle, changed in the session, is a call the port does not make.
    let changed = dir.join("window64-changed.session");
    let module = "call GetModuleHandleA 0x0 = i+0x0";
    assert!(text.contains(module), "{test}: the session has no `{module}`:\n{text}");
    std::fs::write(&changed, text.replacen(module, "call GetModuleHandleA 0x1 = i+0x0", 1)).unwrap();
    let differs = output_within(Command::new(&exe).current_dir(&dir).env("RA_REPLAY", &changed), RUN_LIMIT);
    let stderr = String::from_utf8_lossy(&differs.stderr);
    assert_eq!(differs.status.code(), Some(3), "{test}: a changed session replays:\n{stderr}");
    assert!(
        stderr.contains("differs at event") && stderr.contains("`call GetModuleHandleA 0x0`"),
        "{test}: the replay of a changed session does not name the call:\n{stderr}"
    );
}

#[test]
fn window32_runs_as_c() {
    run_oracle("window32.exe", "window.txt");
}

/// The files program: a file created, written, read back, asked for its attributes and removed
/// through kernel32, with the SDK's named constants in every call.
#[test]
fn files64_runs_as_c() {
    run_oracle("files64.exe", "files.txt");
}

#[test]
fn files32_runs_as_c() {
    run_oracle("files32.exe", "files.txt");
}

#[test]
fn files64_runs_as_rust() {
    run_rust_oracle("files64.exe", "files.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The reference of the files fixture is what the native program prints.
#[test]
#[cfg_attr(not(windows), ignore = "runs the Windows fixture natively")]
fn files64_expected_is_the_native_output() {
    let run = Command::new(root().join("testdata/bin/files64.exe")).output().unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
    let expected = std::fs::read_to_string(root().join("testdata/expected/files.txt")).unwrap().replace("\r\n", "\n");
    assert_output("files64.exe: native", &expected, &stdout, &format!("exit {:?}", run.status.code()));
    assert!(run.status.success());
}

/// The constants of the Windows API calls read as the SDK names them, from the prototype table's
/// enumerations: the access mask and the share mode of `CreateFileA` in both ports, and in the
/// 32-bit port, whose pushed arguments the raise forwards into the call, the disposition and the
/// attributes too; the handle compared with `INVALID_HANDLE_VALUE`, the attribute bit tested
/// with its name, and each name defined once at the top with the value it stands for.
#[test]
fn files_read_with_the_sdk_names() {
    for binary in ["files64.exe", "files32.exe"] {
        let (_, c, _) = emit(&fixture(binary, "files.txt"), "names", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        let mut expected = vec![
            "GetStdHandle(STD_OUTPUT_HANDLE)",
            "GENERIC_READ | GENERIC_WRITE, 0ull, 0ull, ",
            "GENERIC_READ, FILE_SHARE_READ, 0ull, ",
            " INVALID_HANDLE_VALUE)",
            " & FILE_ATTRIBUTE_DIRECTORY)",
            "#define GENERIC_READ 0x80000000ull\n",
            "#define FILE_ATTRIBUTE_DIRECTORY ((uint8_t)0x10)\n",
        ];
        if binary == "files32.exe" {
            expected.extend([
                "GENERIC_READ | GENERIC_WRITE, 0ull, 0ull, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, 0ull)",
                "OPEN_EXISTING, 0ull, 0ull)",
            ]);
        }
        for text in expected {
            assert!(c.contains(text), "{binary}: no `{text}` in the C:\n{c}");
        }
        assert_eq!(c.matches("#define INVALID_HANDLE_VALUE ").count(), 1, "{binary}:\n{c}");
        // The mask may still sit inside a packed stack constant; the call itself names it.
        for call in c.lines().filter(|l| l.contains("CreateFileA(")) {
            assert!(!call.contains("3221225472"), "{binary}: the access mask is still a number:\n{call}\n{c}");
        }
    }
}

/// The resources program: a string table and an RCDATA block read through user32 and kernel32,
/// which the port finds in its own resource directory, and tables of integers, strings and
/// doubles read by index.
#[test]
fn resources64_runs_as_c() {
    run_oracle("resources64.exe", "resources.txt");
}

#[test]
fn resources32_runs_as_c() {
    run_oracle("resources32.exe", "resources.txt");
}

#[test]
fn resources64_runs_as_cpp() {
    run_oracle_with("resources64.exe", "resources.txt", "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

#[test]
fn resources64_runs_as_rust() {
    run_rust_oracle("resources64.exe", "resources.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The typed data in the C: the table of squares reads as an array of `uint32_t`, the table of
/// names as an array of address words, the halves as doubles and the counters as an array of
/// `uint16_t` in the writable section; the strings the program passes are string literals; and
/// each read by index is an element, not a cast of pointer arithmetic.
#[test]
fn resources64_data_reads_as_arrays() {
    let (_, text, _) =
        emit(&fixture("resources64.exe", "resources.txt"), "arrays", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    for expected in [
        "uint32_t f0[8]; uint64_t f32[4]; double f64[4]; double f96; ",
        // A value array's last element takes no comma, so the formatter packs the list.
        "{\n    0u, 1u, 4u, 9u, 16u, 25u, 36u, 49u\n}",
        "{\n    0.5, 1.5, 2.5, 3.5\n}",
        "\"zero\"",
        "\"three\"",
        "\"\\r\\n\"",
        "uint16_t f16[4]; } RA_PACKED_END;",
        "sec_rdata.f0[",
        "sec_rdata.f32[",
        "sec_rdata.f64[",
        "* sec_rdata.f96",
        "sec_data.f16[",
    ] {
        assert!(text.contains(expected), "`{expected}` is missing from:\n{text}");
    }
    assert!(!text.contains("(uint8_t *)&sec_rdata + ((uint64_t)"), "an indexed read is still pointer arithmetic:\n{text}");
}

/// The reference of the resources fixture is what the native program prints.
#[test]
#[cfg_attr(not(windows), ignore = "runs the Windows fixture natively")]
fn resources64_expected_is_the_native_output() {
    let run = Command::new(root().join("testdata/bin/resources64.exe")).output().unwrap();
    let stdout = String::from_utf8_lossy(&run.stdout).replace("\r\n", "\n");
    let expected = std::fs::read_to_string(root().join("testdata/expected/resources.txt")).unwrap().replace("\r\n", "\n");
    assert_output("resources64.exe: native", &expected, &stdout, &format!("exit {:?}", run.status.code()));
    assert!(run.status.success());
}

/// The struct program: a record of mixed fields filled and read through a pointer.
#[test]
fn structs64_runs_as_c() {
    run_oracle("structs64.exe", "structs.txt");
}

/// The dispatch program without facts: its calls through the table stay indirect.
#[test]
fn dispatch64_runs_as_c() {
    run_oracle("dispatch64.exe", "dispatch.txt");
}

#[test]
fn dispatch32_runs_as_c() {
    run_oracle("dispatch32.exe", "dispatch.txt");
}

/// The facts of a traced run: the interpreter runs the ABI lift and sees the four handlers behind
/// the call through the table, the analysis of the next pass takes them, and the port calls the
/// handlers directly (the indirect call stays for a target the run did not see), with the
/// function table marking what the run saw. The port runs the same.
#[test]
fn a_traced_run_makes_the_dispatch_direct() {
    for binary in ["dispatch64.exe", "dispatch32.exe"] {
        let mut fixture = fixture(binary, "dispatch.txt");
        let image = fixture.image();
        let analysis = ra_asm_analysis::analyze(&image);
        let mut lifted = ra_asm_lift::lift_with(&image, &analysis, ra_asm_lift::LiftOptions { standalone: true, x87: fixture.x87 });
        let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Abi);
        let mut signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
        lifted.apply_names(&analysis, Some(&mut signatures));
        let outcome = ra_asm_lift::run::run(&image, &lifted, &signatures, &ra_asm_lift::run::Options::default()).unwrap();
        // A host without the Windows DLLs answers only the imports the interpreter runs itself.
        if let Some(stop) = &outcome.stop
            && stop.starts_with("no binding for ")
            && foreign_host(cfg!(windows), binary, &format!("{stop}; this host has no Windows DLLs"), "the traced run")
        {
            continue;
        }
        assert_eq!(outcome.exit, 0, "{binary}: the traced run (stop: {:?})", outcome.stop);
        assert_eq!(outcome.facts.calls.len(), 1, "{binary}: the one call through the table: {:?}", outcome.facts.calls);
        fixture.facts = outcome.facts;
        let (dir, c, _) = emit(&fixture, "facts", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        // The definition of dispatch: the unindented line that opens it, to the closing brace.
        let lines: Vec<&str> = c.lines().collect();
        let opens = lines.iter().position(|l| !l.starts_with(' ') && l.contains(" dispatch(") && l.contains(" { RA_ENTER(\"")).unwrap();
        let body = lines[opens..].iter().take_while(|l| **l != "}").copied().collect::<Vec<_>>().join("\n");
        for handler in ["h_add(", "h_sub(", "h_mul(", "h_xor("] {
            assert!(body.contains(handler), "{binary}: dispatch calls {handler}) directly:\n{body}");
        }
        let table = std::fs::read_to_string(dir.join("functions.json")).unwrap();
        assert!(table.contains("\"seen\": true"), "{binary}: the table marks the functions the run entered:\n{table}");
        assert!(table.contains("\"seen_calls\""), "{binary}: the table lists the resolved calls:\n{table}");
        run_fixture_as_c(&fixture, "facts", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    }
}

#[test]
fn structs32_runs_as_c() {
    run_oracle("structs32.exe", "structs.txt");
}

#[test]
fn structs64_runs_as_rust() {
    run_rust_oracle("structs64.exe", "structs.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn structs32_runs_as_rust() {
    run_rust_oracle("structs32.exe", "structs.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

#[test]
fn structs64_runs_as_cpp() {
    run_oracle_with("structs64.exe", "structs.txt", "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

/// The type recovery in the C: the record's pointer reads as one struct with a field per
/// offset, shared by the function that fills it and the ones that read it, the double field
/// typed by the function that multiplies it, and the accesses as fields, not as casts of
/// pointer arithmetic.
#[test]
fn structs64_reads_as_a_struct() {
    let (_, text, _) = emit(&fixture("structs64.exe", "structs.txt"), "struct", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    let expected = "struct S0 {\n    uint32_t f0;\n    uint8_t f4;\n    uint8_t pad5[1];\n    uint16_t f6;\n    uint64_t f8;\n    double f16;\n    \
                    uint64_t f24;\n    uint32_t f32;\n};\n";
    assert!(text.contains(expected), "the struct is missing or differs:\n{text}");
    assert_eq!(text.matches("struct S").count(), text.matches("struct S0").count(), "one struct for one record:\n{text}");
    for access in ["arg0_s->f0 = 7u;", "arg0_s->f8 = sum;", "* arg0_s->f16;", "((struct S0 *)arg0)->f24;"] {
        assert!(text.contains(access), "`{access}` is missing:\n{text}");
    }
    assert!(!text.contains("(arg0 + "), "an access still goes through pointer arithmetic:\n{text}");
}

#[test]
fn control64_runs_as_split_c() {
    run_oracle_with("control64.exe", "control.txt", "split", 4, ra_asm_emit::Dialect::C);
}

/// The C++ dialect: the same source with C linkage, built by clang++ beside the C driver.
#[test]
fn control64_runs_as_cpp() {
    run_oracle_with("control64.exe", "control.txt", "cpp", 4, ra_asm_emit::Dialect::Cpp);
}

/// The static mipsel control program, an o32 Linux executable with no C library: its `write` and
/// `exit` are `syscall`s, which the port's `ra_syscall` hands to the host's C library. A program of
/// a third architecture through the one raise and the three backends prints what its source does.
fn mips_control() -> Fixture {
    Fixture { binary: "mips/control".to_owned(), expected: "mips/control.txt".to_owned(), ..fixture("", "") }
}

#[test]
fn mips_control_runs_as_c() {
    run_fixture_as_c(&mips_control(), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

#[test]
fn mips_control_runs_as_cpp() {
    run_fixture_as_c(&mips_control(), "cpp", 4, ra_asm_emit::Dialect::Cpp);
}

#[test]
fn mips_control_runs_as_rust() {
    run_rust_oracle_with(&mips_control(), ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// A static 32-bit ARM Linux program with no C library, through the raise and the C backend: its
/// `svc` is the port's `ra_syscall`, a word of its literal pool the constant it is or the
/// address of what it names, and a switch through a table in the code a switch on its index,
/// so the port stands without the image. It prints what its source does.
fn arm_fixture(binary: &str, expected: &str) -> Fixture {
    Fixture { no_goto: false, ..fixture(binary, expected) }
}

/// The 32-bit x86 Linux program that makes its system calls itself, by `int 0x80`. The 64-bit
/// one (`x64sys`, by `syscall`) runs lifted at the machine level and is not here: its port
/// stores through a pointer the raise did not pass, the System V convention's registers being
/// other than the ones the raise takes a 64-bit function's parameters from.
#[test]
fn x86sys_runs_as_c() {
    run_fixture_as_c(&arm_fixture("x86sys", "thumb1.txt"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// Thumb-2, its table reached by a word of the pool and the PC.
#[test]
fn thumb32_runs_as_c() {
    run_fixture_as_c(&arm_fixture("thumb32", "thumb.txt"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// The Thumb of the processors before Thumb-2, with its switch through a table of bytes; a mask
/// of its literal pool, `0xffff`, one below where the image starts, stays the number it is.
#[test]
fn thumb1_runs_as_c() {
    run_fixture_as_c(&arm_fixture("thumb1", "thumb1.txt"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// ARM code, every instruction under its condition, its switch through a table of words.
#[test]
fn arm1_runs_as_c() {
    run_fixture_as_c(&arm_fixture("arm1", "thumb1.txt"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

/// Both sets in one program, told apart as the code is followed, across the linker's thunks.
#[test]
fn armthumb_stripped_runs_as_c() {
    run_fixture_as_c(&arm_fixture("armthumb_stripped", "thumb1.txt"), "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

#[test]
fn float64_runs_as_cpp() {
    run_oracle_with("float64.exe", "float.txt", "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

/// The classes in C++: a class per RTTI class, derived from its direct bases, its virtual
/// functions as its methods, and the port prints what the program prints, on both targets.
#[test]
fn classes64_runs_as_cpp() {
    run_oracle_with("classes64.exe", "classes.txt", "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

#[test]
fn classes32_runs_as_cpp() {
    run_oracle_with("classes32.exe", "classes.txt", "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

/// The shape of the C++: `Rect` derives from `Shape` and `Named` (its direct bases, not the
/// hierarchy's full list), `Square` from `Shape`; a method that reads the object takes it as
/// `this`, one that never does is static; `Shape::scale`, inherited by `Square`, is declared once;
/// and each virtual function keeps its C name as the vtable's entry, calling the method.
#[test]
fn classes64_reads_as_classes() {
    let (_, text, _) =
        emit(&fixture("classes64.exe", "classes.txt"), "classes", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
    for expected in [
        "class Shape {\npublic:\n    uint64_t scale(uint64_t arg1); // slot 2\n",
        "class Square : public Shape {\npublic:\n    uint64_t area(); // slot 0, overrides Shape\n    static uint64_t name(); // slot 1, overrides Shape\n",
        "class Named {\n",
        "class Rect : public Shape, public Named {\npublic:\n    uint64_t area(); // slot 0, overrides Shape\n",
        "    uint64_t weight(); // slot 1 of the vtable at offset 16",
        "uint64_t Rect::area() { RA_ENTER(\"Rect_area\");\n    uint64_t arg0 = (uint64_t)(uintptr_t)this;\n",
        "extern \"C\" uint64_t Rect_area(uint64_t arg0) {\n    return ((Rect *)(uintptr_t)arg0)->area();\n}\n",
        "extern \"C\" uint64_t Rect_name(void) {\n    return Rect::name();\n}\n",
    ] {
        assert!(text.contains(expected), "`{expected}` is missing from the C++:\n{text}");
    }
    assert_eq!(text.matches("\nclass ").count(), 4, "one class per RTTI class:\n{text}");
}

/// The rhtest `cpp` program as classes, running: its C++ prints what the MSVC build prints.
/// The statically linked `operator new` and `operator delete` go to the runtime's heap.
#[test]
fn rhtest_cpp_clang_runs_as_cpp() {
    run_fixture_as_c(&rhtest("cpp", "clang"), "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

/// The rhtest `stl` program in its x64 build (`stl-clang64.exe`) as C++: its msvcp140 imports
/// link under their x64 names through assembler labels, the two variables among them through the
/// import table, and the member functions of its containers carry their `std::` names from the
/// map. A member function of `std::vector<unsigned int>` reaches its object as the vector, with
/// Microsoft's names of its three pointers. The port prints `stl64.txt`.
#[test]
fn rhtest_stl_clang64_runs_as_cpp() {
    let fixture = Fixture { expected: "rhtest/stl64.txt".to_owned(), ..rhtest("stl", "clang64") };
    let (_dir, text, _) = emit(&fixture, "cpp-containers", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
    assert!(text.contains("struct std_vector_unsigned_int {"), "stl-clang64: no std::vector<unsigned int> is declared");
    let shrink = text
        .split("void std_vector_unsigned_int_shrink_to_fit(")
        .skip(1)
        .find(|rest| rest.lines().next().is_some_and(|line| line.contains(") {")))
        .expect("stl-clang64: shrink_to_fit's definition");
    let shrink = shrink.split("\n}\n").next().unwrap_or_default();
    assert!(
        shrink.contains("struct std_vector_unsigned_int *") && shrink.contains("->_Mylast") && shrink.contains("->_Myend"),
        "stl-clang64: shrink_to_fit does not read its object as the vector:\n{shrink}"
    );
    run_fixture_as_c(&fixture, "cpp", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
}

/// The declaration of the class `head` opens, up to its closing brace.
fn class_block<'a>(text: &'a str, head: &str) -> Option<&'a str> {
    let start = text.find(head)?;
    let end = text[start..].find("\n};\n").map_or(text.len(), |e| start + e + 3);
    Some(&text[start..end])
}

/// The classes of the rhtest `cpp` program as its source declares them: the hierarchy from the
/// RTTI, `Counter`, which has no vtable, from the symbols of its member functions; the virtual
/// functions in their slots, an override naming the base whose slot it fills; a method that never
/// reads its object static; and the fields at the offsets the source's members lie at in the
/// x86 object, after the vtable pointer, each declared once, by the class whose methods reach it.
#[test]
fn rhtest_cpp_reads_as_classes() {
    let (_, text, _) = emit(&rhtest("cpp", "clang"), "classes", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::Cpp);
    let expectations: [(&str, &[&str]); 6] = [
        // n_ and steps_; total_ is static, a global.
        ("class Counter {", &[" add(", " value()", "static ", " total()", " f0; // offset 0", " f4; // offset 4"]),
        ("class Shape {", &[" kind(); // slot 3\n"]),
        // w_ and h_; Shape's id_ lies at 4, which only the functions that take a Shape read.
        (
            "class Rect : public Shape {",
            &[" area(); // slot 1, overrides Shape", " perimeter(); // slot 2, overrides Shape", " f8; // offset 8", " f12; // offset 12"],
        ),
        ("class Square : public Rect {", &[" kind(); // slot 3, overrides Rect"]),
        // a_, b_ and c_.
        (
            "class Tri : public Shape {",
            &[" area(); // slot 1, overrides Shape", " f8; // offset 8", " f12; // offset 12", " f16; // offset 16"],
        ),
        // name_ and v_, past Named (a vtable pointer and tag) and Valued (a vtable pointer and scale).
        (
            "class Item : public Named, public Valued {",
            &[" name_hash(); // slot 1", " get(); // slot 1 of the vtable at offset 8", " f16; // offset 16", " f20; // offset 20"],
        ),
    ];
    // Every miss at once, with every class the output declares.
    let mut misses = Vec::new();
    for (head, lines) in expectations {
        let Some(block) = class_block(&text, head) else {
            misses.push(format!("`{head}` is missing"));
            continue;
        };
        misses.extend(lines.iter().filter(|line| !block.contains(**line)).map(|line| format!("`{line}` is missing from `{head}`")));
        if block.contains("; // offset 0\n") && head != "class Counter {" {
            misses.push(format!("`{head}` declares its vtable pointer as a field"));
        }
    }
    let declarations: Vec<&str> =
        text.split("\n// ").filter(|d| d.contains("\nclass ")).map(|d| d.find("\n};\n").map_or(d, |end| &d[..end + 3])).collect();
    assert!(misses.is_empty(), "{}\n\nthe classes:\n// {}", misses.join("\n"), declarations.join("\n// "));
}

/// The exceptions program: the throws, the catches and the destructors on the way out, as the
/// runtime's exception protocol in C and in Rust.
#[test]
fn throws64_runs_as_c() {
    run_oracle("throws64.exe", "throws.txt");
}

#[test]
fn throws64_runs_as_rust() {
    run_rust_oracle("throws64.exe", "throws.txt", ra_asm_emit::FUNCTIONS_PER_FILE);
}

/// The rhtest programs: the MSVC C runtime, statically linked, runs lifted around each one, at
/// /O2 and at /Od.
#[test]
fn rhtest_core_o2_runs_as_c() {
    run_rhtest_as_c("core", "O2");
}

/// The port of core-O2 split by the object files its map names: `core.c` and `rhtest_main.c`,
/// each with its header, every function of an object in its object's file, and the files build
/// together into a port that runs as the reference.
#[test]
fn rhtest_core_o2_splits_into_the_maps_modules() {
    let fixture = Fixture { modules: true, ..rhtest("core", "O2") };
    {
        let (dir, _, _) = emit(&fixture, "modules", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        for file in ["program.h", "data.c", "core.c", "core.h", "rhtest_main.c", "rhtest_main.h"] {
            assert!(dir.join(file).is_file(), "core-O2: no {file} in {}", dir.shown().display());
        }
        let header = std::fs::read_to_string(dir.join("core.h")).unwrap();
        assert!(header.starts_with(ra_asm_emit::MODULE_MARK) && header.contains(" rhtest_run("), "core-O2: core.h is\n{header}");
        let program = std::fs::read_to_string(dir.join("program.h")).unwrap();
        assert!(program.contains("#include \"core.h\"\n") && program.contains("#include \"rhtest_main.h\"\n"), "{program}");
        let table: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(dir.join("functions.json")).unwrap()).unwrap();
        let entries = table.as_array().unwrap();
        for (object, file) in [("core.obj", "core.c"), ("rhtest_main.obj", "rhtest_main.c")] {
            let placed: Vec<&serde_json::Value> = entries.iter().filter(|e| e["object"] == object && e.get("file").is_some()).collect();
            assert!(!placed.is_empty(), "core-O2: no function of {object} in the table");
            assert!(placed.iter().all(|e| e["file"] == file), "core-O2: a function of {object} outside {file}: {placed:?}");
        }
        let run = entries.iter().find(|e| e["name"] == "rhtest_run").unwrap();
        assert_eq!((&run["file"], &run["object"]), (&serde_json::json!("core.c"), &serde_json::json!("core.obj")), "{run}");
    }
    run_fixture_as_c(&fixture, "modules-run", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
}

#[test]
fn rhtest_core_od_runs_as_c() {
    run_rhtest_as_c("core", "Od");
}

#[test]
#[ignore = "a debugging aid: the traced port of core-O2, run by name"]
fn rhtest_core_o2_traced() {
    run_fixture_as_c_with(&rhtest("core", "O2"), "traced", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, true);
}

#[test]
#[ignore = "a debugging aid: the traced port of core-Od, run by name"]
fn rhtest_core_od_traced() {
    run_fixture_as_c_with(&rhtest("core", "Od"), "traced", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, true);
}

/// The Rust package of a fixture as text, the modules joined, without building it.
fn rust_text(fixture: &Fixture) -> String {
    rust_text_with(fixture, true)
}

/// The functions of a fixture's Rust port, with or without the proofs of safety.
fn rust_text_with(fixture: &Fixture, proofs: bool) -> String {
    let image = ra_asm_pe::load(&fixture.binary_path()).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, ra_asm_lift::LiftOptions { standalone: true, x87: fixture.x87 });
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Abi);
    ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    lifted.apply_names(&analysis, None);
    let infos = ra_asm_emit::functions::infos(&analysis);
    let names = infos.iter().map(|(ir, i)| (ir.clone(), i.name.clone())).collect();
    let options = ra_asm_emit::RustOptions { names, proofs, ..ra_asm_emit::RustOptions::default() };
    ra_asm_emit::emit_rust(&lifted.module, &options).functions.into_iter().map(|f| f.text).collect()
}

/// The text of the function whose definition starts with `head`, up to its closing brace.
fn function_text<'a>(text: &'a str, head: &str) -> &'a str {
    let start = text.find(head).unwrap_or_else(|| panic!("no `{head}` in:\n{text}"));
    let end = text[start..].find("\n}\n").map_or(text.len(), |e| start + e + 3);
    &text[start..end]
}

/// The switches of core as their source wrote them: `fallthrough` with its cases that run into
/// the next (`case 0: r += 1;` into `case 1: r *= 3; break;`, `case 4` into `case 5` into
/// `case 6`) as C fall-throughs, and in Rust as one arm per chain whose steps test the value;
/// `vowels`, whose every case breaks (`case 'a': … case 'u': n += 1; break;` is one case of five
/// values, not a fall-through), with no fall-through, no copied case tail and no `goto`.
#[test]
fn rhtest_core_switches_read_as_source() {
    for variant in ["O2", "Od"] {
        let fixture = rhtest("core", variant);
        let (_, c, _) = emit(&fixture, "switches", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
        let f = function_text(&c, "uint32_t fallthrough(uint32_t arg0) {");
        assert_eq!(f.matches("/* falls through */").count(), 3, "core-{variant}:\n{f}");
        // The cases read over the switch's own enum (task 115).
        for (from, into) in [
            ("case FALLTHROUGH_0:", "case FALLTHROUGH_1:"),
            ("case FALLTHROUGH_4:", "case FALLTHROUGH_5:"),
            ("case FALLTHROUGH_5:", "case FALLTHROUGH_6:"),
        ] {
            let (a, b) = (f.find(from).unwrap(), f.find(into).unwrap());
            assert!(a < b && f[a..b].contains("/* falls through */"), "core-{variant}: `{from}` does not fall into `{into}`:\n{f}");
        }
        assert_eq!(f.matches("case FALLTHROUGH_1:").count(), 1, "core-{variant}:\n{f}");
        assert_eq!(f.matches("1000u").count(), 1, "core-{variant}: the tail of case 5 is copied:\n{f}");
        assert!(!f.contains("goto "), "core-{variant}:\n{f}");
        let v = function_text(&c, "uint32_t vowels(uint32_t arg0) {");
        assert!(!v.contains("falls through") && !v.contains("goto "), "core-{variant}:\n{v}");
        for tail in ["65536u", "256u"] {
            assert_eq!(v.matches(tail).count(), 1, "core-{variant}: a case tail of vowels is copied:\n{v}");
        }

        let r = rust_text(&fixture);
        let f = function_text(&r, "fn fallthrough(arg0: u32) -> u32 {");
        for arm in ["0u32 | 1u32 => {", "4u32..=6u32 => {", "if matches!(", "4u32 | 5u32) {"] {
            assert!(f.contains(arm), "core-{variant}: no `{arm}` in:\n{f}");
        }
        assert_eq!(f.matches("1000u32").count(), 1, "core-{variant}: the tail of case 5 is copied:\n{f}");
        let v = function_text(&r, "fn vowels(arg0: u32) -> u32 {");
        assert!(!v.contains("matches!(") && !v.contains("ra_goto"), "core-{variant}:\n{v}");
        for tail in ["65536u32", "256u32"] {
            assert_eq!(v.matches(tail).count(), 1, "core-{variant}: a case tail of vowels is copied:\n{v}");
        }
    }
}

#[test]
fn rhtest_core_o2_runs_as_rust() {
    run_rhtest_as_rust("core", "O2");
}

#[test]
fn rhtest_core_od_runs_as_rust() {
    run_rhtest_as_rust("core", "Od");
}

/// The `static` variant: clang-cl at /O2 /MT, the C runtime linked into the image with no PDB,
/// only the map. The runtime's functions are recognized by the map's libraries and not emitted;
/// the startup is the driver's; the x86 helpers (`_alldiv`, the probe, the cookie check) stay.
#[test]
fn rhtest_core_static_runs_as_c() {
    run_rhtest_as_c("core", "static");
}

/// clang-cl's `insertion_sort` at /MT shares a tail between two paths: the Rust writes it as a
/// labeled block the paths leave with `break`.
#[test]
fn rhtest_core_static_runs_as_rust() {
    run_rhtest_as_rust("core", "static");
}

#[test]
fn rhtest_int64_static_runs_as_c() {
    run_rhtest_as_c("int64", "static");
}

/// The same two static builds with no map at all: the signatures made from the installed
/// toolset's `libcmt.lib` (and the ucrt and vcruntime beside it) name the C runtime before the
/// lift, its bodies stay out of the port, and the port prints the reference.
#[test]
fn rhtest_core_static_runs_as_c_by_signatures() {
    run_rhtest_static_by_signatures_as_c("core");
}

#[test]
fn rhtest_int64_static_runs_as_c_by_signatures() {
    run_rhtest_static_by_signatures_as_c("int64");
}

#[test]
fn rhtest_int64_static_runs_as_rust() {
    run_rhtest_as_rust("int64", "static");
}

#[test]
fn rhtest_core_static_leaves_the_runtime_to_the_host() {
    let (dir, c, _) = emit(&rhtest("core", "static"), "static-names", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    let table = std::fs::read_to_string(dir.join("functions.json")).unwrap();
    assert!(table.contains("\"mainCRTStartup\""), "the startup is in the table:\n{table}");
    assert!(table.contains("\"runtime\""), "the startup has the runtime status:\n{table}");
    for absent in ["mainCRTStartup(", "scrt_common_main", "report_gsfailure("] {
        assert!(!c.contains(&format!(" {absent}")), "`{absent}` is a definition in the C:\n{c}");
    }
    assert!(c.contains("security_check_cookie("), "the cookie check is the program's own:\n{c}");
    assert!(c.contains("main_("), "main is ported:\n{c}");
}

/// The VS2010 `/MT` builds (`<name>-vs2010.exe` with its map, cl 16.00, built elsewhere like the
/// `-O2` and `-Od` ones) are not on every machine: a missing one is skipped with a message.
fn rhtest_vs2010(name: &str) -> Option<Fixture> {
    let fixture = rhtest(name, "vs2010");
    if fixture.binary_path().is_file() {
        return Some(fixture);
    }
    eprintln!("{} is not built here: the test is skipped", fixture.binary);
    None
}

#[test]
fn rhtest_core_vs2010_runs_as_c() {
    if let Some(f) = rhtest_vs2010("core") {
        run_fixture_as_c(&f, "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    }
}

#[test]
fn rhtest_core_vs2010_runs_as_rust() {
    if let Some(f) = rhtest_vs2010("core") {
        run_rust_oracle_with(&f, ra_asm_emit::FUNCTIONS_PER_FILE);
    }
}

#[test]
fn rhtest_int64_vs2010_runs_as_c() {
    if let Some(f) = rhtest_vs2010("int64") {
        run_fixture_as_c(&f, "one", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C);
    }
}

#[test]
fn rhtest_int64_vs2010_runs_as_rust() {
    if let Some(f) = rhtest_vs2010("int64") {
        run_rust_oracle_with(&f, ra_asm_emit::FUNCTIONS_PER_FILE);
    }
}

/// The `clang` variant of an rhtest program: clang-cl at /O2 /MD over the same MSVC C runtime,
/// built here (`testdata/rhtest/build.ps1`); the program's own code is clang's, the startup and
/// the helpers it links (`_alldvrm`, `_ftol2`) are MSVC's.
#[test]
fn rhtest_int64_clang_runs_as_c() {
    run_rhtest_as_c("int64", "clang");
}

#[test]
fn rhtest_int64_clang_runs_as_rust() {
    run_rhtest_as_rust("int64", "clang");
}

#[test]
fn rhtest_float_clang_runs_as_c() {
    run_rhtest_as_c("float", "clang");
}

#[test]
fn rhtest_float_clang_runs_as_rust() {
    run_rhtest_as_rust("float", "clang");
}

#[test]
fn rhtest_calls_clang_runs_as_c() {
    run_rhtest_as_c("calls", "clang");
}

#[test]
fn rhtest_calls_clang_runs_as_rust() {
    run_rhtest_as_rust("calls", "clang");
}

#[test]
fn rhtest_fpenv_clang_runs_as_c() {
    run_rhtest_as_c("fpenv", "clang");
}

#[test]
fn rhtest_fpenv_clang_runs_as_rust() {
    run_rhtest_as_rust("fpenv", "clang");
}

/// The floating-point programs at the other levels clang-cl offers (`testdata/rhtest/build.ps1`):
/// `/Od` over SSE2, and `/arch:IA32` at `/O2` and `/Od`, the x87 unit alone, lifted exact so the
/// extended precision of a sum kept in `st(0)` and the precision control a program sets print the
/// bits the native run prints.
#[test]
fn rhtest_float_clang_od_runs_as_c() {
    run_rhtest_as_c("float", "clang-Od");
}

#[test]
fn rhtest_float_clang_od_runs_as_rust() {
    run_rhtest_as_rust("float", "clang-Od");
}

#[test]
fn rhtest_float_ia32_runs_as_c() {
    run_rhtest_as_c("float", "ia32");
}

/// clang's x87 `fsum` at /O2 shares its loop's exit between two paths: the Rust writes it as a
/// labeled block the paths leave with `break`.
#[test]
fn rhtest_float_ia32_runs_as_rust() {
    run_rhtest_as_rust("float", "ia32");
}

#[test]
fn rhtest_float_ia32_od_runs_as_c() {
    run_rhtest_as_c("float", "ia32-Od");
}

#[test]
fn rhtest_float_ia32_od_runs_as_rust() {
    run_rhtest_as_rust("float", "ia32-Od");
}

#[test]
fn rhtest_fpenv_clang_od_runs_as_c() {
    run_rhtest_as_c("fpenv", "clang-Od");
}

#[test]
fn rhtest_fpenv_clang_od_runs_as_rust() {
    run_rhtest_as_rust("fpenv", "clang-Od");
}

#[test]
fn rhtest_fpenv_ia32_runs_as_c() {
    run_rhtest_as_c("fpenv", "ia32");
}

#[test]
fn rhtest_fpenv_ia32_runs_as_rust() {
    run_rhtest_as_rust("fpenv", "ia32");
}

#[test]
fn rhtest_fpenv_ia32_od_runs_as_c() {
    run_rhtest_as_c("fpenv", "ia32-Od");
}

#[test]
fn rhtest_fpenv_ia32_od_runs_as_rust() {
    run_rhtest_as_rust("fpenv", "ia32-Od");
}

/// The C runtime program: `printf`'s family through the `va_list` adapter, `strto*` with their end
/// pointers, qsort and bsearch calling back, the allocator, `_malloca` through the stack probe.
#[test]
fn rhtest_crt_clang_runs_as_c() {
    run_rhtest_as_c("crt", "clang");
}

/// `malloca_sum`'s two allocation paths each test the count and share the loops after it, and
/// its scalar remainder loop is entered at two blocks (at 0x40239d by the short count, at
/// 0x4023a9 after the vector loop): a cycle without one header, which C keeps with a `goto`.
#[test]
#[ignore = "needs the structuring of an irreducible loop: malloca_sum's remainder loop is entered at 0x40239d and 0x4023a9, a goto the Rust output cannot express"]
fn rhtest_crt_clang_runs_as_rust() {
    run_rhtest_as_rust("crt", "clang");
}

#[test]
#[ignore = "a debugging aid: the traced port of crt-clang, run by name"]
fn rhtest_crt_clang_traced() {
    run_fixture_as_c_with(&rhtest("crt", "clang"), "traced", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, true);
}

/// The Win32 programs wait for the runtime's adapters of the structures laid out apart on x86 and
/// x64 (`WNDCLASSEXA`, `MSG`, `OVERLAPPED`, `SLIST_HEADER`, `WSADATA`, `CRITICAL_SECTION`, a COM
/// object's vtable); `misc` also for setjmp in Rust, which has no non-local jump.
#[test]
#[ignore = "needs the Win32 structure adapters (a card of milestone I): RegisterClassExA's WNDCLASSEXA and the shell's IMalloc"]
fn rhtest_misc_clang_runs_as_c() {
    run_rhtest_as_c("misc", "clang");
}

#[test]
#[ignore = "needs the Win32 structure adapters (a card of milestone I), and setjmp, which the Rust output cannot express"]
fn rhtest_misc_clang_runs_as_rust() {
    run_rhtest_as_rust("misc", "clang");
}

/// The 32-bit Win32 programs as C: the imports that take a structure laid out apart on x86 and
/// x64 go through the wrappers of `adapters.c`, a union's and a window procedure's among them; the
/// interlocked list and the timer queue go to the runtime's, over the program's own layout, and a
/// function it asks `GetProcAddress` for is reached through a trampoline that carries its pops.
#[test]
fn rhtest_sys_clang_runs_as_c() {
    run_rhtest_as_c("sys", "clang");
}

/// The interlocked list of a 32-bit program runs on the runtime's, over the program's 8-byte head
/// and dword links: sys-clang's port prints the native lines through the list's section, whatever
/// the sections after it do.
#[test]
fn sys_slist_lines() {
    let fixture = rhtest("sys", "clang");
    let Some(port) = run_port_as_c(&fixture, "slist", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, false) else { return };
    fixture.compare_through(&port.test, &port.run, &port.exe, "slist empty");
}

/// The window procedure of a 32-bit program reads WM_CREATE's CREATESTRUCTA in its own layout, the
/// copy the runtime's adapter narrows from the host's: win-clang's port prints the native lines
/// through the create section, its `lpCreateParams` and `cx` among them. On a Windows host the port
/// must run: a missing clang fails the test rather than passing it unchecked.
#[test]
fn win_create_lines() {
    let fixture = rhtest("win", "clang");
    let Some(port) = run_port_as_c(&fixture, "create", ra_asm_emit::FUNCTIONS_PER_FILE, ra_asm_emit::Dialect::C, false) else {
        assert!(!cfg!(windows), "win-clang: no clang on the PATH, so the port of the create section was not built or run");
        return;
    };
    fixture.compare_through(&port.test, &port.run, &port.exe, "create cx");
}

#[test]
#[ignore = "needs the Win32 structure adapters (a card of milestone I): OVERLAPPED, MEMORY_BASIC_INFORMATION, SLIST, INIT_ONCE, MSG"]
fn rhtest_sys_clang_runs_as_rust() {
    run_rhtest_as_rust("sys", "clang");
}

/// The window procedure reads the CREATESTRUCTA, WINDOWPOS and NCCALCSIZE_PARAMS of its messages
/// as copies in its own layout, which the runtime's adapter brings back, and on to DefWindowProcA.
/// Its four threads take a spin lock by `xchg`, which ports as an atomic exchange.
#[test]
fn rhtest_win_clang_runs_as_c() {
    run_rhtest_as_c("win", "clang");
}

#[test]
#[ignore = "needs the Win32 structure adapters (a card of milestone I): WNDCLASSA, CREATESTRUCT, MSG, WSADATA, CRITICAL_SECTION"]
fn rhtest_win_clang_runs_as_rust() {
    run_rhtest_as_rust("win", "clang");
}

/// A 32-bit `__try` in C: the access a scope table protects asks the runtime first, the filter
/// reads the record of the fault and the `__except` block runs. The native run ends unhandled at
/// the second access violation, the reference's exit code, and the port ends there too.
#[test]
fn rhtest_seh_clang_runs_as_c() {
    run_rhtest_as_c("seh", "clang");
}

#[test]
#[ignore = "needs structured exception handling (`__try`, `_except_handler4`'s scope tables), which task 49 left after the C++ tables"]
fn rhtest_seh_clang_runs_as_rust() {
    run_rhtest_as_rust("seh", "clang");
}

#[test]
fn rhtest_eh_clang_runs_as_c() {
    run_rhtest_as_c("eh", "clang");
}

#[test]
#[ignore = "needs the x86 frame handler's registration frames, and thrown objects with destructors, which task 49 left after the x64 tables"]
fn rhtest_eh_clang_runs_as_rust() {
    run_rhtest_as_rust("eh", "clang");
}

/// The C++ programs: `stl` and `stlio` import msvcp140 under x86 mangled names the x64 DLL does
/// not export, so the system's 32-bit DLL ports with them as a second image; `cpp`, `com` and
/// `engine` build and start but go wrong in their first classes (`cpp`'s `multi`, `engine`'s
/// `stream len`, `com`'s COM vtables and an instruction the lift does not cover).
#[test]
#[ignore = "ports but goes wrong at `multi`: the C++ object model under the x64 runtime, with task 49's exceptions"]
fn rhtest_cpp_clang_runs_as_c() {
    run_rhtest_as_c("cpp", "clang");
}

#[test]
#[ignore = "ports but goes wrong at `multi`: the C++ object model under the x64 runtime, with task 49's exceptions"]
fn rhtest_cpp_clang_runs_as_rust() {
    run_rhtest_as_rust("cpp", "clang");
}

#[test]
#[ignore = "needs COM objects of the x64 runtime behind x86 vtables, and an instruction the lift does not cover (0x401e2e)"]
fn rhtest_com_clang_runs_as_c() {
    run_rhtest_as_c("com", "clang");
}

#[test]
#[ignore = "needs COM objects of the x64 runtime behind x86 vtables, and an instruction the lift does not cover (0x401e2e)"]
fn rhtest_com_clang_runs_as_rust() {
    run_rhtest_as_rust("com", "clang");
}

#[test]
fn rhtest_stl_clang_runs_as_c() {
    run_rhtest_with_x86_cpp_runtime_as_c("stl");
}

#[test]
#[ignore = "the Rust oracle ports one image: the x86 C++ runtime (msvcp140) is a second image of the port"]
fn rhtest_stl_clang_runs_as_rust() {
    run_rhtest_as_rust("stl", "clang");
}

#[test]
fn rhtest_stlio_clang_runs_as_c() {
    run_rhtest_with_x86_cpp_runtime_as_c("stlio");
}

#[test]
#[ignore = "the Rust oracle ports one image: the x86 C++ runtime (msvcp140) is a second image of the port"]
fn rhtest_stlio_clang_runs_as_rust() {
    run_rhtest_as_rust("stlio", "clang");
}

#[test]
#[ignore = "ports but goes wrong at `stream len`: the C++ object model under the x64 runtime, with task 49's exceptions"]
fn rhtest_engine_clang_runs_as_c() {
    run_rhtest_as_c("engine", "clang");
}

#[test]
#[ignore = "ports but goes wrong at `stream len`: the C++ object model under the x64 runtime, with task 49's exceptions"]
fn rhtest_engine_clang_runs_as_rust() {
    run_rhtest_as_rust("engine", "clang");
}

/// A port that prints the wrong text fails in the digest's one line, which names the fixture, the
/// language, the line and its two sides; a port that does not build fails in one line too, with
/// the first error of the build, whose whole stderr is beside the two sides. Both lines are in
/// the digest file.
#[test]
fn a_difference_is_one_line() {
    let limit = ra_asm_testing::digest::LIMIT;
    let failed = scratch("a-difference-is-one-line");
    let test = port_test("hello64.exe", "C", "one");
    let actual = "one\ntwo\nthree\nfour\nfive\n";
    // The expected file of a Windows run ends its lines in CRLF, and its blank end does not count.
    assert_eq!(compare_output(&failed, &test, "one\r\ntwo\r\nthree\r\nfour\r\nfive\r\n\r\n", actual), Ok(()));
    assert!(!failed.join("digest.txt").exists());
    let wrong = "one\r\ntwo\r\nthree\r\nfour\r\nsix\r\n";
    let message = compare_output(&failed, &test, wrong, actual).unwrap_err();
    assert_eq!(message, r#"hello64.exe (C, one): line 5: expected "six" got "five" after "two" | "three" | "four""#);
    assert!(!message.contains('\n') && message.chars().count() < limit, "{message}");
    let sides = failed.join("hello64.exe__C__one_");
    assert_eq!(std::fs::read_to_string(sides.join("expected.txt")).unwrap(), wrong.trim_end());
    assert_eq!(std::fs::read_to_string(sides.join("actual.txt")).unwrap(), actual.trim_end());

    // The first error, not the line that leads to it, and without the port's directory.
    let port = Path::new("scratch").join("hello64.exe-one");
    let header = port.join("program.h");
    let stderr = format!(
        "In file included from program.c:1:\r\n{}:7:3: error: unknown type name 'uint99_t'\r\nprogram.c:12:5: error: second\r\n2 errors generated.\r\n",
        header.display()
    );
    let build = build_failure(&failed, &test, "clang", &port, &stderr);
    assert_eq!(build, "hello64.exe (C, one): clang: program.h:7:3: error: unknown type name 'uint99_t'");
    assert_eq!(std::fs::read_to_string(sides.join("build.txt")).unwrap(), stderr);
    assert_eq!(std::fs::read_to_string(failed.join("digest.txt")).unwrap(), format!("{message}\n{build}\n"));

    // A build that names no error fails in its first line with text, cut under the digest's limit.
    let rust = port_test("control64.exe", "Rust", "4");
    let long = format!("\n   process didn't exit successfully: {}\n   Compiling control64 v0.1.0\n", "rustc ".repeat(60));
    let build = build_failure(&failed, &rust, "cargo build", &port, &long);
    assert!(build.starts_with("control64.exe (Rust, 4): cargo build: process didn't exit successfully: rustc rustc "), "{build}");
    assert!(!build.contains('\n') && build.chars().count() == limit - 1 && build.ends_with('…'), "{build}");
    assert_eq!(std::fs::read_to_string(failed.join("control64.exe__Rust__4_").join("build.txt")).unwrap(), long);
}
