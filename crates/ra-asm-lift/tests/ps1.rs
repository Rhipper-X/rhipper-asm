//! The ps1-tests suite over the console's BIOS: each program runs in process as
//! `ras run <exe> --headless --bios <rom>` runs it, and what it printed and what it left in the
//! video memory are compared with what the console did. `board` runs them all and holds each to
//! its row of `ps1-board.txt`; `exact::<area>_<name>` (ignored) holds one to the console itself.
//!
//! Neither the suite nor the ROM is in the repository: the suite is `var/ps1-tests` and the ROM
//! `bios.bin` in the workspace or one of its ancestors (a card's worktree lies under the project),
//! or at `RA_PS1_TESTS` and `RA_PS1_BIOS`. Without them `board` skips and `exact` fails. A run
//! takes this process's memory at the console's addresses, one at a time, so each program runs in
//! a process of its own, this test binary again with `RA_PS1_ONE` naming it, several at once.
//! Each run's text and picture are written under `out/ps1/<area>_<name>/` for reading.
//!
//! Meant for the `suite` profile, an optimized build that links in seconds:
//! `cargo test --profile suite -p ra-asm-lift --test ps1`; `RA_PS1=write` rewrites the board with
//! the rows that got better, and refuses when one got worse.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use ra_asm_lift::run::{self, Capture, Console};
use ra_asm_lift::{LiftOptions, RaiseLevel, Whole};
use ra_asm_platform::host::{Captured, Frame};

/// The board, from the package's directory.
const BOARD: &str = "tests/ps1-board.txt";
/// Names the program a child process of the board runs.
const ONE: &str = "RA_PS1_ONE";
/// The frames a program's text, or its video memory, stays as it is before its run ends: past
/// its last line a program loops for ever.
const STILL: u64 = 10;
/// The frames a program with a reference runs at most, the BIOS's start with them; one without a
/// reference, which only must not fault, runs fewer.
const CAP: u64 = 1200;
const CAP_UNREFERENCED: u64 = 300;
/// The video memory, in words.
const VRAM: (u32, u32) = (1024, 512);
/// The programs that print what they measured of the console's time, and the tolerance in
/// percent their numbers compare within, until their row states its own.
const TIMING: &[&str] = &["cdrom_timing", "cpu_access_time", "gpu_bandwidth", "timers"];
const TIMING_TOLERANCE: u32 = 10;
/// The starts of the lines the kernel prints as it sets itself up, before it enters a program.
const BANNER: &[&str] =
    &["PS-X Realtime Kernel", "Copyright 1993", "KERNEL SETUP!", "Configuration :", "BOOTSTRAP LOADER", "System ROM Version"];
/// The lines left out of the comparison, by their start, with the reason: the programs were built
/// after their references, and these lines say where the build put a buffer, not what the
/// console did.
const RULES: &[(&str, &str)] =
    &[("mdec_readDecodedDma(addr=", "the buffer it reads into is on the stack, whose address moves with the program's build")];
/// The differences a failure names.
const SHOWN: usize = 10;

/// Where the suite and the ROM are.
struct Suite {
    root: PathBuf,
    bios: PathBuf,
}

/// A program of the suite and the console's references for it.
struct Program {
    /// `<area>_<name>`, the dashes underscores: `gpu_texture_flip`, `mdec_frame_15bit_dma`.
    id: String,
    exe: PathBuf,
    /// What the console printed.
    log: Option<PathBuf>,
    /// The console's video memory at the end.
    picture: Option<PathBuf>,
}

/// The workspace's root, two levels above this package.
fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).ancestors().nth(2).expect("the package lies two levels under the workspace").to_path_buf()
}

fn out(id: &str) -> PathBuf {
    workspace().join("out").join("ps1").join(id)
}

impl Suite {
    /// The suite and the ROM, or what is missing.
    fn find() -> Result<Self, String> {
        let given = |name: &str| std::env::var_os(name).map(PathBuf::from);
        let near = |relative: &str| workspace().ancestors().map(|a| a.join(relative)).find(|p| p.exists());
        let root = given("RA_PS1_TESTS").or_else(|| near("var/ps1-tests"));
        let bios = given("RA_PS1_BIOS").or_else(|| near("bios.bin"));
        match (root, bios) {
            (Some(root), Some(bios)) if root.join("bin").is_dir() && bios.is_file() => Ok(Self { root, bios }),
            (root, bios) => {
                let root =
                    root.map_or_else(|| "no var/ps1-tests in the workspace or its ancestors".to_owned(), |r| format!("{}", r.display()));
                let bios = bios.map_or_else(|| "no bios.bin in the workspace or its ancestors".to_owned(), |b| format!("{}", b.display()));
                Err(format!("the ps1-tests suite and the BIOS are needed (RA_PS1_TESTS, RA_PS1_BIOS): suite {root}, ROM {bios}"))
            }
        }
    }

    /// Every program under `bin`, by its id; the tools are none.
    fn programs(&self) -> Vec<Program> {
        let bin = self.root.join("bin");
        let mut exes = Vec::new();
        walk(&bin, &mut exes);
        let mut programs: Vec<Program> = exes
            .into_iter()
            .filter_map(|exe| {
                let dir = exe.parent()?.strip_prefix(&bin).ok()?.to_path_buf();
                if dir.starts_with("tools") {
                    return None;
                }
                let stem = exe.file_stem()?.to_str()?.to_owned();
                let area: Vec<String> = dir
                    .parent()
                    .map(|a| a.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect())
                    .unwrap_or_default();
                let id = area.iter().map(String::as_str).chain([stem.as_str()]).collect::<Vec<_>>().join("_").replace('-', "_");
                let source = self.root.join("src").join(&dir);
                let log = Some(source.join("psx.log")).filter(|p| p.is_file());
                // A directory of several programs has a picture for each depth they decode to.
                let name = if stem.contains("15bit") {
                    "vram-15bit.png"
                } else if stem.contains("24bit") {
                    "vram-24bit.png"
                } else {
                    "vram.png"
                };
                let picture = Some(source.join(name)).filter(|p| p.is_file());
                Some(Program { id, exe, log, picture })
            })
            .collect();
        programs.sort_by(|a, b| a.id.cmp(&b.id));
        programs
    }

    fn program(&self, id: &str) -> Program {
        self.programs().into_iter().find(|p| p.id == id).unwrap_or_else(|| panic!("ps1: no program {id} in {}", self.root.display()))
    }
}

fn walk(dir: &Path, exes: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk(&path, exes);
        } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")) {
            exes.push(path);
        }
    }
}

/// The lines of a console's text that compare: no carriage returns, no `% ` the console's log
/// starts its lines with, no blank line, no line of the kernel's banner or of `ResetGraph`, and
/// none a rule leaves out.
fn lines(text: &str) -> Vec<String> {
    text.split('\n')
        .map(|raw| {
            let line = raw.replace('\r', "");
            let line = if line == "%" { "" } else { line.strip_prefix("% ").unwrap_or(&line) };
            line.trim_end().to_owned()
        })
        .filter(|line| {
            !line.is_empty()
                && !line.starts_with("ResetGraph")
                && !BANNER.iter().any(|start| line.starts_with(start))
                && !RULES.iter().any(|(start, _)| line.starts_with(start))
        })
        .collect()
}

/// A piece of a line: a number, which a timing program's tolerance applies to, or the text
/// between (a run of spaces is one, so a number printed wider still lines up).
#[derive(PartialEq)]
enum Token {
    Number(f64),
    Text(String),
}

fn tokens(line: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut chars = line.chars().peekable();
    while let Some(&c) = chars.peek() {
        let mut word = String::new();
        if c.is_ascii_alphanumeric() || c == '_' || c == '.' {
            while let Some(&c) = chars.peek().filter(|c| c.is_ascii_alphanumeric() || **c == '_' || **c == '.') {
                word.push(c);
                chars.next();
            }
            let number = word.starts_with(|c: char| c.is_ascii_digit()).then(|| word.parse::<f64>().ok()).flatten();
            tokens.push(number.map_or(Token::Text(word), Token::Number));
        } else if c.is_whitespace() {
            while chars.peek().is_some_and(|c| c.is_whitespace()) {
                chars.next();
            }
            tokens.push(Token::Text(" ".to_owned()));
        } else {
            word.push(c);
            chars.next();
            tokens.push(Token::Text(word));
        }
    }
    tokens
}

/// Whether a line the run printed is the console's: the same, or, within `tolerance` percent,
/// the same numbers between the same text.
fn same(ours: &str, theirs: &str, tolerance: u32) -> bool {
    if ours == theirs {
        return true;
    }
    if tolerance == 0 {
        return false;
    }
    let (ours, theirs) = (tokens(ours), tokens(theirs));
    ours.len() == theirs.len()
        && ours.iter().zip(&theirs).all(|pair| match pair {
            (Token::Number(a), Token::Number(b)) => (a - b).abs() <= b.abs() * f64::from(tolerance) / 100.0,
            (a, b) => a == b,
        })
}

/// The five bits of each channel of a picture's pixel: the references widen five bits to eight
/// by a shift, the run's picture by repeating the high bits, and both keep the five on top.
fn five(pixel: u32) -> [u32; 3] {
    [(pixel >> 19) & 31, (pixel >> 11) & 31, (pixel >> 3) & 31]
}

/// The video memory's word a picture's pixel shows, but for its mask bit, which no picture keeps:
/// a 24-bit reference is the same 1024 by 512 picture of the words, its colours three bytes laid
/// across one and a half words, so its bytes compare as they lie, never as colours.
fn word(pixel: u32) -> u16 {
    let [red, green, blue] = five(pixel);
    (red | green << 5 | blue << 10) as u16
}

/// The video memory's words as a picture, as the GPU's `video_memory` shows it.
fn picture(words: &[u16]) -> Frame {
    let wide = |five: u16| u32::from((five << 3) | (five >> 2));
    let mut frame = Frame::new(VRAM.0, VRAM.1);
    for (pixel, word) in frame.pixels.iter_mut().zip(words) {
        *pixel = wide(word & 0x1f) << 16 | wide((word >> 5) & 0x1f) << 8 | wide((word >> 10) & 0x1f);
    }
    frame
}

/// When a run has what it is compared on: the text has as many lines as the reference and has
/// not moved for some frames, and the video memory, once the program drew, has not either.
fn end(lines_wanted: Option<usize>, drawing: bool) -> impl FnMut(&Captured) -> bool + Send + 'static {
    let (mut printed, mut counted, mut text_still) = (0, 0, 0);
    let (mut first, mut last, mut drew, mut picture_still) = (None, 0, false, 0);
    move |kept: &Captured| {
        if kept.console.len() == printed {
            text_still += 1;
        } else {
            printed = kept.console.len();
            counted = lines(&String::from_utf8_lossy(&kept.console)).len();
            text_still = 0;
        }
        if drawing {
            let words = kept.video_memory.as_deref().unwrap_or_default();
            let hash = words.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, word| (hash ^ u64::from(*word)).wrapping_mul(0x0100_0000_01b3));
            drew |= first.is_some_and(|first| first != hash);
            first.get_or_insert(hash);
            if hash == last {
                picture_still += 1;
            } else {
                (last, picture_still) = (hash, 0);
            }
        }
        let text = lines_wanted.is_none_or(|wanted| counted >= wanted && text_still >= STILL);
        let picture = !drawing || (drew && picture_still >= STILL);
        (lines_wanted.is_some() || drawing) && text && picture
    }
}

/// Runs `program` over the BIOS in this process and writes what it printed, its video memory and
/// how it ended under `out/ps1/<id>/`.
fn run_here(suite: &Suite, program: &Program) {
    let wanted = program.log.as_ref().map(|log| lines(&std::fs::read_to_string(log).unwrap_or_default()).len());
    let cap = if wanted.is_some() || program.picture.is_some() { CAP } else { CAP_UNREFERENCED };
    let capture = Capture::new().limit(cap).keep_video_memory().until(end(wanted, program.picture.is_some()));
    let fault = start(suite, program, &capture).unwrap_or_else(|e| Some(format!("{e:#}")));
    let kept = capture.lock();
    let dir = out(&program.id);
    std::fs::create_dir_all(&dir).expect("the run's directory is made");
    let words = kept.video_memory.clone().unwrap_or_default();
    std::fs::write(dir.join("console.txt"), &kept.console).expect("the run's text is written");
    std::fs::write(dir.join("vram.png"), ra_asm_platform::png::encode(&picture(&words))).expect("the run's picture is written");
    let end = fault.map_or_else(|| "ok".to_owned(), |f| format!("fault {}", f.replace(['\r', '\n'], " ")));
    std::fs::write(dir.join("run.txt"), format!("frames {}\n{end}\n", kept.frames)).expect("the run's end is written");
}

/// Lifts `program` with the ROM beside it and runs it headless into `capture`, as `ras run <exe>
/// --headless --bios <rom>` does: the fault that stopped it, if one did.
fn start(suite: &Suite, program: &Program, capture: &Capture) -> anyhow::Result<Option<String>> {
    let mut image = ra_asm_pe::load(&program.exe)?;
    let rom = std::fs::read(&suite.bios)?;
    anyhow::ensure!(ra_asm_format::psx::Bios::parse(&rom).is_some(), "{} is no PlayStation BIOS ROM", suite.bios.display());
    image.rom = Some((ra_asm_format::psx::BIOS_RESET, rom));
    image.rom_boots = true;
    let Whole { lifted, signatures, .. } = Whole::lift(&image, LiftOptions::default(), RaiseLevel::Machine)?;
    let console = Console { capture: Some(capture.clone()), disc: None, files: None, native: None };
    let options = run::Options { limit: 0, console: Some(console), ..run::Options::default() };
    Ok(run::run(&image, &lifted, &signatures, &options)?.stop)
}

/// A program's row of the board.
#[derive(Clone, PartialEq)]
struct Row {
    id: String,
    /// The lines that match the console's, of the console's.
    lines: Option<(usize, usize)>,
    /// The pixels of the video memory that differ from the console's.
    pixels: Option<usize>,
    /// Whether every line and every pixel is the console's; `None` without a reference.
    exact: Option<bool>,
    /// Whether the run stopped with a fault.
    fault: bool,
    /// The percent a timing program's numbers compare within.
    tolerance: u32,
}

impl Row {
    fn parse(line: &str) -> Option<Self> {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let [id, lines, pixels, exact, ends, tolerance] = fields[..] else { return None };
        let lines = match lines.split_once('/') {
            Some((matched, total)) => Some((matched.parse().ok()?, total.parse().ok()?)),
            None => None,
        };
        Some(Self {
            id: id.to_owned(),
            lines,
            pixels: pixels.parse().ok(),
            exact: match exact {
                "yes" => Some(true),
                "no" => Some(false),
                _ => None,
            },
            fault: ends == "fault",
            tolerance: tolerance.trim_end_matches('%').parse().ok()?,
        })
    }

    fn line(&self) -> String {
        let lines = self.lines.map_or_else(|| "-".to_owned(), |(matched, total)| format!("{matched}/{total}"));
        let pixels = self.pixels.map_or_else(|| "-".to_owned(), |p| p.to_string());
        let exact = self.exact.map_or("-", |e| if e { "yes" } else { "no" });
        let ends = if self.fault { "fault" } else { "ok" };
        format!("{:<32} {lines:>9} {pixels:>7} {exact:>5} {ends:>5} {:>4}%", self.id, self.tolerance)
    }

    /// How this row is worse than `board`'s; nothing when it is as good or better.
    fn worse(&self, board: &Self) -> Vec<String> {
        let mut worse = Vec::new();
        if let (Some((now, total)), Some((was, _))) = (self.lines, board.lines)
            && now < was
        {
            worse.push(format!("{now} of {total} lines match, the board's {was}"));
        }
        if let (Some(now), Some(was)) = (self.pixels, board.pixels)
            && now > was
        {
            worse.push(format!("{now} pixels differ, the board's {was}"));
        }
        if board.exact == Some(true) && self.exact != Some(true) {
            worse.push("not exact, the board's is".to_owned());
        }
        if self.fault && !board.fault {
            worse.push("stopped with a fault, the board's did not".to_owned());
        }
        worse
    }
}

const HEAD: &str = "\
# The ps1-tests suite over the BIOS, as `cargo test --profile suite -p ra-asm-lift --test ps1`
# measures it, a row a program: the lines that match the console's of the console's, the pixels
# of the video memory that differ, whether every line and pixel is the console's, whether the run
# ended without a fault, and the percent a timing program's numbers compare within. A row may get
# better, never worse; `RA_PS1=write` rewrites the rows.
# program                              lines  pixels exact  ends  tol
";

fn board_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(BOARD)
}

/// The committed rows, by program.
fn committed() -> BTreeMap<String, Row> {
    let text = std::fs::read_to_string(board_path()).unwrap_or_default();
    text.lines().filter(|l| !l.starts_with('#')).filter_map(Row::parse).map(|row| (row.id.clone(), row)).collect()
}

fn tolerance(id: &str, board: &BTreeMap<String, Row>) -> u32 {
    board.get(id).map_or(if TIMING.contains(&id) { TIMING_TOLERANCE } else { 0 }, |row| row.tolerance)
}

/// A program measured: its row, and the first differences of its text and of its picture.
struct Measured {
    row: Row,
    differences: Vec<String>,
}

/// Runs `program` in a process of its own and compares what it left with the console's.
fn measure(program: &Program, tolerance: u32) -> Measured {
    let dir = out(&program.id);
    let _ = std::fs::create_dir_all(&dir);
    for name in ["console.txt", "vram.png", "run.txt", "differences.txt"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let exe = std::env::current_exe().expect("the test binary is found");
    let child = Command::new(exe).args(["one", "--exact", "--nocapture", "--test-threads=1", "-q"]).env(ONE, &program.id).output();
    let ran = std::fs::read_to_string(dir.join("run.txt")).ok();
    let fault = match &ran {
        Some(text) => text.lines().nth(1).and_then(|l| l.strip_prefix("fault ")).map(str::to_owned),
        None => Some(match child {
            Ok(output) => {
                let stderr = String::from_utf8_lossy(&output.stderr);
                format!("its process ended ({}) without a word: {}", output.status, stderr.lines().last().unwrap_or_default())
            }
            Err(e) => format!("its process did not start: {e}"),
        }),
    };
    let mut differences = Vec::new();
    let text = std::fs::read(dir.join("console.txt")).unwrap_or_default();
    let ours = lines(&String::from_utf8_lossy(&text));
    let lines = program.log.as_ref().map(|log| {
        let theirs = lines(&std::fs::read_to_string(log).unwrap_or_default());
        let mut matched = 0;
        for i in 0..ours.len().max(theirs.len()) {
            match (ours.get(i), theirs.get(i)) {
                (Some(a), Some(b)) if same(a, b, tolerance) => matched += 1,
                (Some(a), Some(b)) => differences.push(format!("line {}: `{a}`, the console `{b}`", i + 1)),
                (None, Some(b)) => differences.push(format!("line {}: nothing, the console `{b}`", i + 1)),
                (Some(a), None) => differences.push(format!("line {}: `{a}`, the console nothing", i + 1)),
                (None, None) => {}
            }
        }
        (matched, theirs.len(), ours.len() == theirs.len())
    });
    let pixels = program.picture.as_ref().map(|path| {
        let theirs = std::fs::read(path).ok().and_then(|png| ra_asm_platform::png::decode(&png)).unwrap_or_default();
        let ours = std::fs::read(dir.join("vram.png"))
            .ok()
            .and_then(|png| ra_asm_platform::png::decode(&png))
            .unwrap_or_else(|| Frame::new(VRAM.0, VRAM.1));
        if (theirs.width, theirs.height) != (ours.width, ours.height) {
            differences.push(format!(
                "the console's picture is {}x{}, the video memory {}x{}",
                theirs.width, theirs.height, ours.width, ours.height
            ));
            return ours.pixels.len();
        }
        let bytes = path.file_name().is_some_and(|name| name.to_string_lossy().contains("24bit"));
        let (width, mut differ) = (ours.width as usize, 0);
        for (n, (a, b)) in ours.pixels.iter().zip(&theirs.pixels).enumerate() {
            let (now, console) = (word(*a), word(*b));
            if now != console {
                if differ < SHOWN {
                    let (x, y) = (n % width, n / width);
                    differences.push(if bytes {
                        let ([low, high], [console_low, console_high]) = (now.to_le_bytes(), console.to_le_bytes());
                        format!("word ({x}, {y}): bytes {low:02x} {high:02x}, the console {console_low:02x} {console_high:02x}")
                    } else {
                        format!("pixel ({x}, {y}): {:?}, the console {:?}", five(*a), five(*b))
                    });
                }
                differ += 1;
            }
        }
        differ
    });
    let text_exact = lines.is_none_or(|(matched, total, whole)| matched == total && whole);
    let exact = (lines.is_some() || pixels.is_some()).then_some(text_exact && pixels.is_none_or(|p| p == 0));
    let _ = std::fs::write(dir.join("differences.txt"), differences.join("\n"));
    let shown: Vec<String> = differences
        .iter()
        .filter(|d| d.starts_with("line"))
        .take(SHOWN)
        .chain(differences.iter().filter(|d| !d.starts_with("line")).take(SHOWN))
        .cloned()
        .collect();
    let row = Row {
        id: program.id.clone(),
        lines: lines.map(|(matched, total, _)| (matched, total)),
        pixels,
        exact,
        fault: fault.is_some(),
        tolerance,
    };
    let mut differences = shown;
    if let Some(fault) = fault {
        differences.insert(0, format!("the run stopped: {fault}"));
    }
    Measured { row, differences }
}

/// Runs one program for the board, in the process the board started for it.
#[test]
fn one() {
    let Some(id) = std::env::var_os(ONE) else { return };
    let suite = Suite::find().unwrap_or_else(|why| panic!("ps1: {why}"));
    let program = suite.program(&id.to_string_lossy());
    run_here(&suite, &program);
}

#[test]
fn board() {
    let suite = match Suite::find() {
        Ok(suite) => suite,
        Err(why) => {
            eprintln!("ps1: skipped: {why}");
            return;
        }
    };
    let started = Instant::now();
    let programs = suite.programs();
    let board = committed();
    let jobs = std::env::var("RA_PS1_JOBS")
        .ok()
        .and_then(|j| j.parse().ok())
        .unwrap_or_else(|| std::thread::available_parallelism().map_or(2, |n| n.get() / 2).clamp(1, 6));
    let next = AtomicUsize::new(0);
    let measured = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                while let Some(program) = programs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let row = measure(program, tolerance(&program.id, &board)).row;
                    measured.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(row);
                }
            });
        }
    });
    let mut rows = measured.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    let seconds = started.elapsed().as_secs_f64();
    let table: String = rows.iter().map(|row| row.line() + "\n").collect();
    let exact = rows.iter().filter(|r| r.exact == Some(true)).count();
    let summary = format!("# {} programs, {exact} exact, in {seconds:.0} s on {jobs} processes\n", rows.len());
    let _ = std::fs::create_dir_all(workspace().join("out").join("ps1"));
    let _ = std::fs::write(workspace().join("out").join("ps1").join("board.txt"), format!("{HEAD}{table}{summary}"));
    // Written past the test's capture: the board is what a run of it is for.
    let _ = write!(std::io::stderr().lock(), "{HEAD}{table}{summary}");
    let worse: Vec<String> = rows
        .iter()
        .filter_map(|row| board.get(&row.id).map(|was| (row, row.worse(was))))
        .filter(|(_, worse)| !worse.is_empty())
        .map(|(row, worse)| format!("{}: {}", row.id, worse.join("; ")))
        .collect();
    assert!(worse.is_empty(), "ps1: rows got worse than {}:\n{}", board_path().display(), worse.join("\n"));
    if std::env::var("RA_PS1").is_ok_and(|v| v == "write") {
        std::fs::write(board_path(), format!("{HEAD}{table}")).expect("the board is written");
        eprintln!("ps1: wrote {}", board_path().display());
    }
}

/// Holds the program `id` to the console: every line and every pixel, and no fault.
fn exact(id: &str) {
    let suite = Suite::find().unwrap_or_else(|why| panic!("ps1: {why}"));
    let program = suite.program(id);
    let measured = measure(&program, tolerance(id, &committed()));
    let row = &measured.row;
    assert!(
        row.exact.unwrap_or(true) && !row.fault,
        "ps1: {id} is not the console's ({}); the first differences:\n{}",
        row.line().split_whitespace().skip(1).collect::<Vec<_>>().join(" "),
        measured.differences.join("\n")
    );
}

/// One test a program, ignored: `cargo test --profile suite -p ra-asm-lift --test ps1 -- --ignored
/// exact::gpu_quad`.
mod exact {
    macro_rules! programs {
        ($($id:ident)*) => {$(
            #[test]
            #[ignore = "runs a program of the ps1-tests suite over the BIOS, neither of which the repository holds"]
            fn $id() {
                super::exact(stringify!($id));
            }
        )*};
    }

    programs! {
        cdrom_disc_swap cdrom_getloc cdrom_terminal cdrom_timing
        cpu_access_time cpu_code_in_io cpu_cop cpu_io_access_bitwidth
        dma_chain_looping dma_chopping dma_dpcr dma_otc_test
        gpu_animated_triangle gpu_bandwidth gpu_benchmark gpu_clipping gpu_clut_cache gpu_gp0_e1 gpu_lines gpu_mask_bit gpu_quad
        gpu_rectangles gpu_texture_flip gpu_texture_overflow gpu_transparency gpu_triangle gpu_uv_interpolation gpu_version_detect
        gpu_vram_to_vram_overlap
        gte_fuzz gte_test_all
        input_pad
        mdec_4bit mdec_8bit mdec_frame_15bit mdec_frame_15bit_dma mdec_frame_24bit mdec_frame_24bit_dma mdec_movie_15bit
        mdec_movie_24bit mdec_step_by_step_log
        spu_memory_transfer spu_ram_sandbox spu_stereo spu_test spu_toolbox
        timer_dump timers
    }
}
