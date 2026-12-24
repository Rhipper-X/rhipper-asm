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
const CAP_UNREFERENCED: u64 = 120;
/// The frames a run prints no new line before it ends, when its text is short of the reference or
/// only repeats its last line: such a program is stuck, waits for what the console would give it
/// and the run does not, or is past its end.
const QUIET: u64 = 200;
/// How often a program may print one line in a row before the next says nothing new.
const REPEATS: usize = 5;
/// The programs that run to the cap, longest first when no run of theirs left its frames.
const LONG: &[&str] =
    &["timers", "cdrom_timing", "cpu_access_time", "dma_chopping", "mdec_step_by_step_log", "cdrom_getloc", "cdrom_disc_swap"];
/// The processes the board runs at most at once, some 100 MB each.
const JOBS: usize = 16;
/// The video memory, in words.
const VRAM: (u32, u32) = (1024, 512);
/// The programs that print what they measured of the console's time, and the tolerance in
/// percent their numbers compare within; every other program is exact. The only source of a
/// tolerance: the board's column shows it, so no row can raise its own.
const TOLERANCES: &[(&str, u32)] =
    &[("cdrom_timing", 10), ("cpu_access_time", 10), ("dma_chain_looping", 10), ("dma_chopping", 10), ("gpu_bandwidth", 10), ("timers", 5)];
/// The programs that print a measure as `%2d.%2-d` of a count over a hundred, with the reason:
/// the remainder comes left-aligned with no leading zero, so `3.8` is three and eight hundredths,
/// and the run's lines and the console's compare as the numbers they mean.
const HUNDREDTHS: &[(&str, &str)] =
    &[("cpu_access_time", "prints cycles over a hundred reads as `%2d.%2-d`: `3.8 ` is 3.08, not 3.8, on either side")];
/// The starts of the lines the kernel prints as it sets itself up, before it enters a program.
const BANNER: &[&str] =
    &["PS-X Realtime Kernel", "Copyright 1993", "KERNEL SETUP!", "Configuration :", "BOOTSTRAP LOADER", "System ROM Version"];
/// The lines left out of the comparison, by their start, with the reason: the programs were built
/// after their references, and these lines say where the build put a buffer, not what the
/// console did.
const RULES: &[(&str, &str)] =
    &[("mdec_readDecodedDma(addr=", "the buffer it reads into is on the stack, whose address moves with the program's build")];
/// The pictures whose console reference, outside the displayed part at the top left, is taken as
/// the colour the program's build clears the video memory to, with the part's width and height,
/// that colour's word and the reason: the reference is of an earlier build that cleared to another
/// colour, and the run's pixels there are still compared, with the colour this build leaves.
const CLEARED: &[(&str, (u32, u32), u16, &str)] = &[(
    "gpu_transparency",
    (320, 240),
    0,
    "the console's picture is white outside the display, of an earlier build; this one clears the whole video memory to black \
     before its loop (`clearScreen`, four fills of colour word 0x02000000) and draws nothing outside the displayed 320 by 240",
)];
/// The whole lines a program prints that its log is too old to have, by the program's id: the
/// released programs were built after their logs, with tests and a total the logs never printed.
/// Each is forgiven once, and only to its own program.
const UNRECORDED: &[(&str, &[&str])] = &[
    ("dma_otc_test", &["pass - testOtcBigTransfer", "pass - testOtcControlBitsAfterTransferWithChopping"]),
    ("gte_test_all", &["Total tests: 1150"]),
    ("spu_memory_transfer", &["pass - testDMAWriteToRamSyncMode0", "pass - testDMAReadToRamSyncMode0"]),
];
/// The lines a program's log has in another wording than the released program prints, by the
/// program's id: the log's line, the program's and the reason. The log's line is read as the
/// program's.
const REWORDED: &[(&str, &str, &str, &str)] =
    &[("cdrom_disc_swap", "> Disc inserted?", "> Disc detected", "the log is of an earlier build, which printed its last line so")];
/// The programs that go on past where their log stops, with the reason: the run's lines after as
/// many as the log has are none of the comparison.
const PAST_LOG: &[(&str, &str)] =
    &[("cdrom_disc_swap", "it waits for a disc to be swapped for ever, and its log stops after the first swap")];
/// The programs that wait for a disc, and the sectors of the program area of the one made for
/// them ([`Capture::disc`]): a data track as long as the console's disc was, whose lead-out
/// `cdrom/getloc` finds at 70:25:16.
const DISCS: &[(&str, u32)] = &[("cdrom_disc_swap", DISC_SECTORS), ("cdrom_getloc", DISC_SECTORS), ("cdrom_timing", DISC_SECTORS)];
const DISC_SECTORS: u32 = (70 * 60 + 25) * 75 + 16 - 150;
/// The programs that ask a person to open and close the drive's lid: what each prints to ask, the
/// frames a person takes to do it, and whether the lid opens. `cdrom/disc-swap` sees the motor still
/// turn after the lid opened and stand when it closes, so the lid stays open some seconds.
const LIDS: &[(&str, &[(&str, u64, bool)])] =
    &[("cdrom_disc_swap", &[("*** Open the shell now ***", 30, true), ("*** Close the shell now ***", 150, false)])];
/// The programs that stay short of the console for a reason no change of the runtime can reach,
/// with the reason: what the console's run held that no program sets, or what no public source
/// has exact. The board writes them under its rows and a failing `exact::` names its program's.
const KNOWN: &[(&str, &str)] = &[
    (
        "cdrom_getloc",
        "GetlocL and GetlocP after a seek read where a paused drive's head sits, a few sectors before or after the sector sought \
         (40:00:13 and 39:58:16 for 40:00:00, 00:00:33 for 00:00:30), by no rule the documentation gives; and its GetlocP lines \
         cannot match, as the released getloc.exe reads one byte and at most six more of the drive's answer (0x800115a0: slti \
         at,a1,7), so the last part of its absolute time always prints 00, and its psx.log is of another build",
    ),
    (
        "cpu_io_access_bitwidth",
        "T0_TARGET's word store and EXPANSION3's reads keep values the console's bus was left with, and GPUSTAT's bit 31 is the \
         interlace field of the moment it was read",
    ),
    (
        "gpu_lines",
        "64 pixels, the last segment of each of its two gouraudMultiLine calls: the source sets the second colour twice (setRGB2) \
         and never the fourth vertex's, so the console drew with what its stack held there",
    ),
    ("mdec_8bit", "no public source has the decoder's transform exact"),
    ("mdec_frame_15bit", "no public source has the decoder's transform exact; this build reads by hand, see close::"),
    ("mdec_frame_15bit_dma", "no public source has the decoder's transform exact; held close by close::"),
    ("mdec_frame_24bit", "no public source has the decoder's transform exact; this build reads by hand, see close::"),
    ("mdec_frame_24bit_dma", "no public source has the decoder's transform exact; held close by close::"),
    ("mdec_movie_15bit", "no public source has the decoder's transform exact, and the reference is one frame of the film"),
    ("mdec_movie_24bit", "no public source has the decoder's transform exact, and the reference is one frame of the film"),
    (
        "mdec_step_by_step_log",
        "the decoder's status a word at a time depends on how long the console takes to decode a block (it says block 4 and \
         empty where ours has block 1 out), and its addresses are of another build",
    ),
    (
        "timer_dump",
        "its log is of a modified board, as its first lines say: the processor's RTS pin clocks timer 0 in place of the GPU's dot \
         clock, which on any other console runs by itself",
    ),
    (
        "timers",
        "its sampling loop runs 127 cycles where the console's runs 123, each of its two timer reads two cycles too long: a load's \
         time is hidden only up to the next branch, and these reads return right after theirs (jr), while cpu/access-time's \
         loads, followed by a branch too, show their whole time on the console, and no rule found gives both; its other lines \
         depend on where the program starts against the scanline and the frame",
    ),
];
/// The programs whose numbered lines match the console's only by chance, with the reason: their
/// log is of a machine no runtime is, so a count of their lines moves with every change of the
/// processor's time and a row of theirs may count fewer than the board's. Their text lines, their
/// pixels and their faults are still held.
const CHANCE: &[(&str, &str)] = &[(
    "timer_dump",
    "its log is of a board whose timer 0 the program clocks by hand; here the dot clock runs it, so which of its counter and \
     mode lines meet the console's follows the cycles between two reads",
)];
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

/// `line` with each number of one digit after its point written as the hundredths it is, for a
/// program of [`HUNDREDTHS`]: `5.1` is `5.01`, and `17.99` stays.
fn hundredths(line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    let mut out = String::with_capacity(line.len() + 8);
    for (i, &c) in chars.iter().enumerate() {
        out.push(c);
        let one_digit = c == '.'
            && i > 0
            && chars[i - 1].is_ascii_digit()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit)
            && !chars.get(i + 2).is_some_and(char::is_ascii_digit);
        if one_digit {
            out.push('0');
        }
    }
    out
}

/// Why the program `id` stays short of the console, from [`KNOWN`].
fn known(id: &str) -> Option<&'static str> {
    KNOWN.iter().find(|(program, _)| *program == id).map(|&(_, why)| why)
}

/// The board's lines under its rows: each of [`KNOWN`]'s programs and its reason.
fn reasons() -> String {
    KNOWN.iter().map(|(id, why)| format!("# {id}: {why}\n")).collect()
}

/// The lines of [`UNRECORDED`] for the program `id`.
fn unrecorded(id: &str) -> &'static [&'static str] {
    UNRECORDED.iter().find(|(program, _)| *program == id).map(|&(_, listed)| listed).unwrap_or_default()
}

/// The line the program `id` prints where its log has `line`, when [`REWORDED`] names one.
fn reworded(id: &str, line: &str) -> Option<&'static str> {
    REWORDED.iter().find(|(program, log, ..)| *program == id && *log == line).map(|&(_, _, printed, _)| printed)
}

/// A run's lines without the first copy of each `listed` line, which its log is too old to have.
fn recorded(mut ours: Vec<String>, listed: &[&str]) -> Vec<String> {
    for line in listed {
        if let Some(at) = ours.iter().position(|printed| printed == line) {
            ours.remove(at);
        }
    }
    ours
}

/// Compares a run's lines with the log's after the lines the log is too old to have are taken out:
/// the lines that match, the differences, and whether the text is the console's.
fn against(listed: &[&str], ours: Vec<String>, theirs: &[String], tolerance: u32) -> (usize, Vec<String>, bool) {
    let ours = recorded(ours, listed);
    let (matched, differences) = compare(&ours, theirs, tolerance);
    (matched, differences, matched == theirs.len() && ours.len() == theirs.len())
}

/// A piece of a line: a number, which a timing program's tolerance applies to, and whether it is
/// whole (printed without a point), or the text between (a run of spaces is one, so a number
/// printed wider still lines up).
#[derive(PartialEq)]
enum Token {
    Number(f64, bool),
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
            let whole = !word.contains('.');
            tokens.push(match number {
                Some(number) => Token::Number(number, whole),
                None => Token::Text(word),
            });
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
/// the same numbers between the same text. With a tolerance two whole numbers also match within
/// one of each other: a percent of a small count is less than one, and the console counts 1, 0,
/// 1, 0 where a run is regular.
fn same(ours: &str, theirs: &str, tolerance: u32) -> bool {
    within(ours, theirs, &[], tolerance)
}

/// [`same`], with each of the console's numbers standing for the range `spread` gives it, in the
/// order the line has them ([`spreads`]): a number of the run's matches anywhere in its range,
/// widened by the tolerance. A number `spread` has no range for stands for itself.
fn within(ours: &str, theirs: &str, spread: &[(f64, f64)], tolerance: u32) -> bool {
    if ours == theirs {
        return true;
    }
    if tolerance == 0 {
        return false;
    }
    let slack = f64::from(tolerance) / 100.0;
    let (ours, theirs) = (tokens(ours), tokens(theirs));
    let mut nth = 0;
    ours.len() == theirs.len()
        && ours.iter().zip(&theirs).all(|pair| match pair {
            (Token::Number(a, a_whole), Token::Number(b, b_whole)) => {
                let (least, most) = spread.get(nth).copied().unwrap_or((*b, *b));
                nth += 1;
                (least - least.abs() * slack..=most + most.abs() * slack).contains(a) || (*a_whole && *b_whole && (a - b).abs() <= 1.0)
            }
            (a, b) => a == b,
        })
}

/// The range each number of the console's lines stands for: a time that varies on the console
/// compares inside its least and most, never one sample of it. A line that prints a measure's
/// least and most (`min 24024, max 137104, average 45993`) bounds those numbers and the average by
/// them; a run of such lines alike but for their numbers, a measure the program repeats, bounds
/// each column by its least and most. Every other number stands for itself: lines alike that print
/// no least and most are measures of different things, as `dma/chopping`'s are.
fn spreads(theirs: &[String]) -> Vec<Vec<(f64, f64)>> {
    // Each line's text, a number's place in it empty, and the numbers.
    let parsed: Vec<(Vec<Option<String>>, Vec<f64>)> = theirs
        .iter()
        .map(|line| {
            let (mut skeleton, mut numbers) = (Vec::new(), Vec::new());
            for token in tokens(line) {
                match token {
                    Token::Number(n, _) => {
                        skeleton.push(None);
                        numbers.push(n);
                    }
                    Token::Text(text) => skeleton.push(Some(text)),
                }
            }
            (skeleton, numbers)
        })
        .collect();
    let mut spreads: Vec<Vec<(f64, f64)>> = parsed.iter().map(|(_, numbers)| numbers.iter().map(|&n| (n, n)).collect()).collect();
    let varies = |skeleton: &[Option<String>]| ["min", "max"].iter().all(|word| skeleton.iter().flatten().any(|text| text == word));
    let mut start = 0;
    while start < parsed.len() {
        let end = (start..parsed.len()).find(|&j| parsed[j].0 != parsed[start].0).unwrap_or(parsed.len());
        let columns = if varies(&parsed[start].0) { parsed[start].1.len() } else { 0 };
        for column in 0..columns {
            let (least, most) = parsed[start..end]
                .iter()
                .map(|(_, numbers)| numbers[column])
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(least, most), n| (least.min(n), most.max(n)));
            for spread in &mut spreads[start..end] {
                spread[column] = (least, most);
            }
        }
        start = end;
    }
    for ((skeleton, _), spread) in parsed.iter().zip(&mut spreads) {
        // The numbers that follow a word of the measure, by the word.
        let (mut word, mut nth, mut named) = ("", 0, Vec::new());
        for token in skeleton {
            match token {
                None => {
                    if matches!(word, "min" | "max" | "average" | "avg") {
                        named.push((word, nth));
                    }
                    nth += 1;
                }
                Some(text) if !text.is_empty() && text.chars().all(char::is_alphanumeric) => word = text.as_str(),
                Some(_) => {}
            }
        }
        let find = |wanted: &str| named.iter().find(|(word, _)| *word == wanted).map(|&(_, nth)| spread[nth]);
        if let (Some(least), Some(most)) = (find("min"), find("max")) {
            for &(_, nth) in &named {
                spread[nth] = (spread[nth].0.min(least.0), spread[nth].1.max(most.1));
            }
        }
    }
    spreads
}

/// A run's line and the console's, as [`align`] lines them up.
#[derive(Debug, PartialEq)]
enum Pair {
    /// The run's next line is the console's line `.0`.
    Both(usize),
    /// A line only the run printed.
    Ours(usize),
    /// A line only the console printed.
    Theirs(usize),
}

/// The run's lines lined up with the console's: the longest run of lines both print in the same
/// order, under [`same`], so a line more or less on one side moves no other line out of place.
fn align(ours: &[String], theirs: &[String], tolerance: u32) -> Vec<Pair> {
    let (n, m) = (ours.len(), theirs.len());
    let at = move |i: usize, j: usize| i * (m + 1) + j;
    let spread = spreads(theirs);
    let same = |i: usize, j: usize| within(&ours[i], &theirs[j], &spread[j], tolerance);
    // The longest common run of `ours[i..]` and `theirs[j..]`, at `at(i, j)`.
    let mut longest = vec![0u32; (n + 1) * (m + 1)];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            longest[at(i, j)] = if same(i, j) { longest[at(i + 1, j + 1)] + 1 } else { longest[at(i + 1, j)].max(longest[at(i, j + 1)]) };
        }
    }
    let (mut i, mut j, mut pairs) = (0, 0, Vec::new());
    while i < n || j < m {
        if i < n && j < m && longest[at(i, j)] == longest[at(i + 1, j + 1)] + 1 && same(i, j) {
            pairs.push(Pair::Both(j));
            (i, j) = (i + 1, j + 1);
        } else if j == m || (i < n && longest[at(i + 1, j)] >= longest[at(i, j + 1)]) {
            pairs.push(Pair::Ours(i));
            i += 1;
        } else {
            pairs.push(Pair::Theirs(j));
            j += 1;
        }
    }
    pairs
}

/// The lines of the run that match the console's, and how the rest differ: between two matching
/// lines, a line of each side is one that differs, and a line more on either side is named as
/// one only that side has.
fn compare(ours: &[String], theirs: &[String], tolerance: u32) -> (usize, Vec<String>) {
    let (mut matched, mut differences) = (0, Vec::new());
    // The lines of each side since the last matching line, and the console's lines before them.
    let (mut gap_ours, mut gap_theirs, mut passed) = (Vec::new(), Vec::new(), 0);
    let pairs = align(ours, theirs, tolerance);
    for pair in pairs.iter().map(Some).chain([None]) {
        match pair {
            Some(Pair::Ours(i)) => gap_ours.push(*i),
            Some(Pair::Theirs(j)) => gap_theirs.push(*j),
            Some(Pair::Both(_)) | None => {
                let after = passed + gap_theirs.len();
                for k in 0..gap_ours.len().max(gap_theirs.len()) {
                    differences.push(match (gap_ours.get(k), gap_theirs.get(k)) {
                        (Some(&i), Some(&j)) => format!("line {}: `{}`, the console `{}`", j + 1, ours[i], theirs[j]),
                        (None, Some(&j)) => format!("line {}: only the console's `{}`", j + 1, theirs[j]),
                        (Some(&i), None) if after == 0 => format!("before line 1: only the run's `{}`", ours[i]),
                        (Some(&i), None) => format!("after line {after}: only the run's `{}`", ours[i]),
                        (None, None) => unreachable!("k is below the longer side's length"),
                    });
                }
                gap_ours.clear();
                gap_theirs.clear();
                if let Some(Pair::Both(j)) = pair {
                    matched += 1;
                    passed = j + 1;
                }
            }
        }
    }
    (matched, differences)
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

/// The whole lines of a console's text that do not only repeat the [`REPEATS`] lines before them:
/// a program past its end may print the same line for ever, which says nothing new, but one that
/// measures the same thing a few times may well print the same measure each time.
fn fresh(console: &[u8]) -> usize {
    let whole = console.iter().rposition(|&byte| byte == b'\n').map_or(0, |at| at + 1);
    let lines = lines(&String::from_utf8_lossy(&console[..whole]));
    (0..lines.len()).filter(|&n| n < REPEATS || lines[n - REPEATS..n].iter().any(|line| *line != lines[n])).count()
}

/// When a run has what it is compared on: the text has as many lines as the reference and has
/// not moved for some frames, and the video memory, once the program drew, has not either; or
/// the text has printed no new line, only repeats of its last, and the video memory has not moved,
/// for [`QUIET`] frames. The text's lines are counted without the `listed` ones its log is too old
/// to have, which would otherwise end it short of its last.
fn end(lines_wanted: Option<usize>, drawing: bool, listed: &'static [&'static str]) -> impl FnMut(&Captured) -> bool + Send + 'static {
    let (mut printed, mut counted, mut text_still) = (0, 0, 0);
    let (mut new_lines, mut silent, mut repeating) = (0, 0, false);
    let (mut first, mut last, mut drew, mut picture_still) = (None, 0, false, 0);
    move |kept: &Captured| {
        if kept.console.len() == printed {
            text_still += 1;
            silent += 1;
        } else {
            printed = kept.console.len();
            counted = recorded(lines(&String::from_utf8_lossy(&kept.console)), listed).len();
            text_still = 0;
            let now = fresh(&kept.console);
            repeating = now == new_lines;
            if repeating {
                silent += 1;
            } else {
                (new_lines, silent) = (now, 0);
            }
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
        // A run with all its lines that only repeats its last never stills its text, and would run
        // to the cap.
        let quiet =
            lines_wanted.is_some_and(|wanted| counted < wanted || repeating) && silent >= QUIET && (!drawing || picture_still >= QUIET);
        (lines_wanted.is_some() || drawing) && ((text && picture) || quiet)
    }
}

/// Runs `program` over the BIOS in this process and writes what it printed, its video memory and
/// how it ended under `out/ps1/<id>/`.
fn run_here(suite: &Suite, program: &Program) {
    let wanted = program.log.as_ref().map(|log| lines(&std::fs::read_to_string(log).unwrap_or_default()).len());
    let cap = if wanted.is_some() || program.picture.is_some() { CAP } else { CAP_UNREFERENCED };
    let mut capture = Capture::new().limit(cap).keep_video_memory().until(end(wanted, program.picture.is_some(), unrecorded(&program.id)));
    if let Some(&(_, sectors)) = DISCS.iter().find(|(id, _)| *id == program.id) {
        capture = capture.disc(sectors);
    }
    for &(prompt, after, open) in LIDS.iter().filter(|(id, _)| *id == program.id).flat_map(|(_, steps)| *steps) {
        capture = capture.lid(prompt, after, open);
    }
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
    /// The percent a timing program's numbers compare within, from [`TOLERANCES`]: the board's
    /// column shows it and is never read back as one.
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

    /// How this row is worse than `board`'s; nothing when it is as good or better. Lines counted
    /// under another tolerance do not compare: the code's table changed, not the run; nor do the
    /// lines of a program of [`CHANCE`].
    fn worse(&self, board: &Self) -> Vec<String> {
        let mut worse = Vec::new();
        if let (Some((now, total)), Some((was, _))) = (self.lines, board.lines)
            && now < was
            && self.tolerance == board.tolerance
            && !CHANCE.iter().any(|(id, _)| *id == self.id)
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
# measures it, a row a program: the lines that match the console's in order of the console's, the
# pixels of the video memory that differ, whether every line and pixel is the console's, whether
# the run ended without a fault, and the percent a timing program's numbers compare within, which
# the test's table sets and this column only shows. A row may get better, never worse;
# `RA_PS1=write` rewrites the rows.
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

/// The percent the program `id`'s numbers compare within: [`TOLERANCES`]', or none.
fn tolerance(id: &str) -> u32 {
    TOLERANCES.iter().find(|(program, _)| *program == id).map_or(0, |(_, tolerance)| *tolerance)
}

/// The word the console's picture of the program `id` is taken to hold at (`x`, `y`), where its
/// reference holds `console`: outside the part [`CLEARED`] names, the colour the build clears to.
fn console_word(id: &str, (x, y): (usize, usize), console: u16) -> u16 {
    match CLEARED.iter().find(|(program, ..)| *program == id) {
        Some(&(_, (width, height), cleared, _)) if x >= width as usize || y >= height as usize => cleared,
        _ => console,
    }
}

/// The pixels where the run's picture of the program `id` differs from the console's, both
/// `width` wide: each place, the run's word and the console's.
fn differing(id: &str, width: usize, ours: &[u32], theirs: &[u32]) -> Vec<((usize, usize), u16, u16)> {
    ours.iter()
        .zip(theirs)
        .enumerate()
        .map(|(n, (a, b))| {
            let at = (n % width, n / width);
            (at, word(*a), console_word(id, at, word(*b)))
        })
        .filter(|(_, now, console)| now != console)
        .collect()
}

/// The frames the last run of the program `id` took, from what it left under `out/ps1/<id>/`.
fn last_frames(id: &str) -> Option<u64> {
    let ran = std::fs::read_to_string(out(id).join("run.txt")).ok()?;
    ran.lines().next()?.strip_prefix("frames ")?.trim().parse().ok()
}

/// The frames a run of `program` is expected to take: its last run's, or those of [`LONG`] the
/// cap, one without a reference its own cap, and any other few. The board starts the longest
/// first, so none is left running alone at the end.
fn expected_frames(program: &Program, last: Option<u64>) -> u64 {
    last.unwrap_or_else(|| {
        if LONG.contains(&program.id.as_str()) {
            CAP
        } else if program.log.is_none() && program.picture.is_none() {
            CAP_UNREFERENCED
        } else {
            0
        }
    })
}

/// The processes the board runs at once on a machine of `threads` threads, unless `RA_PS1_JOBS`
/// says: four threads are left to the rest of the machine.
fn processes(threads: usize) -> usize {
    threads.saturating_sub(4).clamp(1, JOBS)
}

/// Why `board` does not run in this build, if it does not: with debug assertions the interpreter
/// is some ten times slower, and a landing's debug `cargo test` would run the whole suite again.
fn unoptimized(debug_assertions: bool, asked: bool) -> Option<&'static str> {
    (debug_assertions && !asked).then_some(
        "this build has debug assertions; run the board in the `suite` profile, which has none \
         (`cargo test --profile suite -p ra-asm-lift --test ps1`), or set RA_PS1 to run it here",
    )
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
    let (mut text_differences, mut differences) = (Vec::new(), Vec::new());
    let text = std::fs::read(dir.join("console.txt")).unwrap_or_default();
    let decoded = |lines: Vec<String>| {
        if HUNDREDTHS.iter().any(|(id, _)| *id == program.id) { lines.iter().map(|line| hundredths(line)).collect() } else { lines }
    };
    let mut ours = decoded(lines(&String::from_utf8_lossy(&text)));
    let lines = program.log.as_ref().map(|log| {
        let theirs: Vec<String> = decoded(lines(&std::fs::read_to_string(log).unwrap_or_default()))
            .into_iter()
            .map(|line| reworded(&program.id, &line).map_or(line, str::to_owned))
            .collect();
        if PAST_LOG.iter().any(|(id, _)| *id == program.id) {
            ours.truncate(theirs.len() + unrecorded(&program.id).len());
        }
        let (matched, differ, exact) = against(unrecorded(&program.id), ours, &theirs, tolerance);
        text_differences = differ;
        (matched, theirs.len(), exact)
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
        let differ = differing(&program.id, ours.width as usize, &ours.pixels, &theirs.pixels);
        let channels = |word: u16| [word & 31, (word >> 5) & 31, (word >> 10) & 31];
        for &((x, y), now, console) in differ.iter().take(SHOWN) {
            differences.push(if bytes {
                let ([low, high], [console_low, console_high]) = (now.to_le_bytes(), console.to_le_bytes());
                format!("word ({x}, {y}): bytes {low:02x} {high:02x}, the console {console_low:02x} {console_high:02x}")
            } else {
                format!("pixel ({x}, {y}): {:?}, the console {:?}", channels(now), channels(console))
            });
        }
        differ.len()
    });
    let text_exact = lines.is_none_or(|(_, _, exact)| exact);
    let exact = (lines.is_some() || pixels.is_some()).then_some(text_exact && pixels.is_none_or(|p| p == 0));
    let all: Vec<&str> = text_differences.iter().chain(&differences).map(String::as_str).collect();
    let _ = std::fs::write(dir.join("differences.txt"), all.join("\n"));
    let shown: Vec<String> = text_differences.iter().take(SHOWN).chain(differences.iter().take(SHOWN)).cloned().collect();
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
    if let Some(why) = unoptimized(cfg!(debug_assertions), std::env::var_os("RA_PS1").is_some()) {
        eprintln!("ps1: skipped: {why}");
        return;
    }
    let suite = match Suite::find() {
        Ok(suite) => suite,
        Err(why) => {
            eprintln!("ps1: skipped: {why}");
            return;
        }
    };
    let started = Instant::now();
    let mut programs = suite.programs();
    programs.sort_by_cached_key(|program| std::cmp::Reverse(expected_frames(program, last_frames(&program.id))));
    let board = committed();
    let jobs = std::env::var("RA_PS1_JOBS")
        .ok()
        .and_then(|j| j.parse().ok())
        .unwrap_or_else(|| processes(std::thread::available_parallelism().map_or(1, std::num::NonZero::get)));
    let next = AtomicUsize::new(0);
    let measured = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                while let Some(program) = programs.get(next.fetch_add(1, Ordering::SeqCst)) {
                    let row = measure(program, tolerance(&program.id)).row;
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
        std::fs::write(board_path(), format!("{HEAD}{table}{}", reasons())).expect("the board is written");
        eprintln!("ps1: wrote {}", board_path().display());
    }
}

/// Holds the program `id` to the console: every line and every pixel, and no fault.
fn exact(id: &str) {
    let suite = Suite::find().unwrap_or_else(|why| panic!("ps1: {why}"));
    let program = suite.program(id);
    let measured = measure(&program, tolerance(id));
    let row = &measured.row;
    let why = known(id).map_or_else(String::new, |why| format!("\nknown: {why}"));
    assert!(
        row.exact.unwrap_or(true) && !row.fault,
        "ps1: {id} is not the console's ({}); the first differences:\n{}{why}",
        row.line().split_whitespace().skip(1).collect::<Vec<_>>().join(" "),
        measured.differences.join("\n")
    );
}

/// The part of the video memory a decoded picture is displayed from: 320 by 240 at its origin.
const DISPLAYED: (usize, usize) = (320, 240);
/// How far a channel of a decoded picture may lie from the console's and be close: a step of 31
/// at fifteen bits, 4 of 255 a byte at twenty-four. No public source has the decoder's transform
/// exact, so its pictures are held to these, not to every pixel as `exact::` holds them.
const NEAR_STEP: u16 = 1;
const NEAR_BYTE: u8 = 4;
/// The percent of a decoded picture's pixels that must be close.
const NEAR_PERCENT: usize = 99;

/// The three bytes of the twenty-four-bit pixel (`x`, `y`) of the video memory's words `width` a
/// row.
fn bytes(words: &[u16], width: usize, (x, y): (usize, usize)) -> [u8; 3] {
    [0, 1, 2].map(|k| words[y * width + (x * 3 + k) / 2].to_le_bytes()[(x * 3 + k) & 1])
}

/// The pixels of the displayed picture, those close to the console's, and where the others lie,
/// over the video memory's words `width` a row. At fifteen bits a pixel is a word and each channel
/// is close within [`NEAR_STEP`]; at twenty-four it is three bytes laid over one and a half words,
/// each close within [`NEAR_BYTE`], and the odd bytes, whose top bit is the mask bit neither
/// picture keeps, compare in their seven bits, around.
fn closeness(ours: &[u16], theirs: &[u16], width: usize, wide: bool) -> (usize, usize, Vec<String>) {
    let (columns, rows) = DISPLAYED;
    let (mut near, mut far, mut stripes) = (0, Vec::new(), [0usize; DISPLAYED.0 / 16]);
    for y in 0..rows {
        for x in 0..columns {
            let close = if wide {
                (0..3).all(|k| {
                    let (now, console) = (bytes(ours, width, (x, y))[k], bytes(theirs, width, (x, y))[k]);
                    if (x * 3 + k) & 1 == 0 {
                        now.abs_diff(console) <= NEAR_BYTE
                    } else {
                        let apart = now.wrapping_sub(console) & 0x7f;
                        apart.min(0x80 - apart) <= NEAR_BYTE
                    }
                })
            } else {
                let (now, console) = (ours[y * width + x], theirs[y * width + x]);
                (0..3).all(|c| ((now >> (5 * c)) & 31).abs_diff((console >> (5 * c)) & 31) <= NEAR_STEP)
            };
            if close {
                near += 1;
                continue;
            }
            stripes[x / 16] += 1;
            if far.len() < SHOWN {
                far.push(if wide {
                    format!(
                        "pixel ({x}, {y}): bytes {:02x?}, the console {:02x?}",
                        bytes(ours, width, (x, y)),
                        bytes(theirs, width, (x, y))
                    )
                } else {
                    let channels = |word: u16| [word & 31, (word >> 5) & 31, (word >> 10) & 31];
                    format!("pixel ({x}, {y}): {:?}, the console {:?}", channels(ours[y * width + x]), channels(theirs[y * width + x]))
                });
            }
        }
    }
    far.push(format!("the pixels not close in each stripe of 16 columns, from the left: {stripes:?}"));
    (near, columns * rows, far)
}

/// Holds the program `id`'s displayed picture close to the console's: [`NEAR_PERCENT`] of its
/// pixels within a step, and no fault.
fn close(id: &str) {
    let suite = Suite::find().unwrap_or_else(|why| panic!("ps1: {why}"));
    let program = suite.program(id);
    let measured = measure(&program, tolerance(id));
    assert!(!measured.row.fault, "ps1: {id} stopped:\n{}", measured.differences.join("\n"));
    let reference = program.picture.as_ref().unwrap_or_else(|| panic!("ps1: {id} has no picture of the console's"));
    let words = |path: &Path| {
        let png = std::fs::read(path).unwrap_or_else(|e| panic!("ps1: {} is read: {e}", path.display()));
        let frame = ra_asm_platform::png::decode(&png).unwrap_or_else(|| panic!("ps1: {} is a picture", path.display()));
        (frame.width as usize, frame.pixels.iter().map(|pixel| word(*pixel)).collect::<Vec<u16>>())
    };
    let ((width, ours), (console_width, theirs)) = (words(&out(id).join("vram.png")), words(reference));
    assert_eq!(width, console_width, "ps1: {id}'s picture is as wide as the console's");
    let wide = reference.file_name().is_some_and(|name| name.to_string_lossy().contains("24bit"));
    let (near, total, far) = closeness(&ours, &theirs, width, wide);
    assert!(
        near * 100 >= total * NEAR_PERCENT,
        "ps1: {id} has {near} of {total} pixels ({}.{:02}%) close to the console's, short of {NEAR_PERCENT}%; the first that are not:\n{}",
        near * 100 / total,
        near * 10_000 / total % 100,
        far.join("\n")
    );
}

/// The board's own rules, which need no suite.
mod rules {
    use super::{
        CAP, CAP_UNREFERENCED, CHANCE, CLEARED, Captured, JOBS, KNOWN, Pair, PathBuf, Program, QUIET, REPEATS, Row, STILL, VRAM, against,
        align, board_path, committed, compare, differing, end, expected_frames, hundredths, known, lines, processes, reasons, same,
        tolerance, unoptimized, unrecorded,
    };

    /// A `%2d.%2-d` number of one digit after its point is that many hundredths; two digits, an
    /// address and a whole number stay as they are.
    #[test]
    fn a_hundredth_printed_without_its_zero_reads_as_one() {
        assert_eq!(
            hundredths("DMAC_CTRL  (0x1f8010f0)    3.8      3.8      3.1     "),
            "DMAC_CTRL  (0x1f8010f0)    3.08      3.08      3.01     "
        );
        assert_eq!(hundredths("SPUCNT     (0x1f801daa)   17.99    17.99    38.94"), "SPUCNT     (0x1f801daa)   17.99    17.99    38.94");
        assert_eq!(hundredths("EXPANSION2 11.0 Done. 4000"), "EXPANSION2 11.00 Done. 4000");
        assert!(same(&hundredths("I_STAT 3.0"), &hundredths("I_STAT 3.8"), 10));
    }

    /// Nothing of a picture is skipped: outside its displayed part the console's picture of a
    /// program [`CLEARED`] names is taken as the colour its build clears to, so a pixel of the run's
    /// there that is not that colour differs; every other program's picture compares as it is.
    #[test]
    fn a_picture_outside_the_display_is_the_colour_its_build_clears_to() {
        let (width, height) = (VRAM.0 as usize, VRAM.1 as usize);
        let (black, white) = (0, 0x00ff_ffff);
        let console: Vec<u32> = (0..width * height).map(|n| if n % width < 320 && n / width < 240 { black } else { white }).collect();
        let mut ours = vec![black; width * height];
        assert!(differing("gpu_transparency", width, &ours, &console).is_empty());
        ours[300 * width + 400] = white;
        assert_eq!(differing("gpu_transparency", width, &ours, &console), [((400, 300), 0x7fff, 0)]);
        ours[10 * width + 10] = white;
        assert_eq!(
            differing("gpu_transparency", width, &ours, &console).len(),
            2,
            "a pixel inside the display compares with the console's"
        );
        let whole = differing("gpu_clipping", width, &ours, &console);
        assert_eq!(whole.len(), width * height - 320 * 240, "another program's picture compares as it is");
        for (id, (part_width, part_height), _, why) in CLEARED {
            assert!(
                *part_width <= VRAM.0 && *part_height <= VRAM.1 && !why.is_empty(),
                "{id}'s part lies in the video memory and says why"
            );
        }
    }

    fn text(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|&line| line.to_owned()).collect()
    }

    /// A line more or less on one side spoils no other line, the differences name it, and the
    /// run is exact only with as many lines as the console's.
    #[test]
    fn lines_match_in_order_not_by_position() {
        let theirs = text(&["start", "one", "two", "three", "end"]);
        let ours = lines("% start\r\n\r\none\nextra\ntwo\nthree\n");
        assert_eq!(ours, text(&["start", "one", "extra", "two", "three"]));
        let (matched, differences) = compare(&ours, &theirs, 0);
        assert_eq!(matched, 4);
        assert_eq!(differences, ["after line 2: only the run's `extra`", "line 5: only the console's `end`"]);
        let (matched, differences) = compare(&text(&["start", "uno", "two"]), &text(&["start", "one", "two"]), 0);
        assert_eq!((matched, differences), (2, vec!["line 2: `uno`, the console `one`".to_owned()]));
        assert_eq!(compare(&text(&["zero", "one"]), &text(&["one"]), 0).1, ["before line 1: only the run's `zero`"]);
        let pairs = align(&text(&["a", "b", "b"]), &text(&["a", "b"]), 0);
        assert_eq!(pairs, [Pair::Both(0), Pair::Both(1), Pair::Ours(2)]);
    }

    /// A time the console prints with its least and most, or on lines that repeat such a measure,
    /// is matched anywhere between them; a number that does not vary stays one number, and so does
    /// each of lines alike that print no least and most.
    #[test]
    fn a_varying_time_matches_between_its_least_and_most() {
        let theirs = text(&[
            "CdlNop: min 24024, max 137104, average 45993 over 100 runs",
            "speed: ack = 50240 ticks, sector = min 400 max 500",
            "speed: ack = 118112 ticks, sector = min 410 max 490",
            "window: 1 took 50240 ticks",
            "window: 2 took 118112 ticks",
        ]);
        assert_eq!(compare(&text(&["CdlNop: min 42000, max 42000, average 42000 over 100 runs"]), &theirs[..1], 10).0, 1);
        assert_eq!(compare(&text(&["CdlNop: min 42000, max 42000, average 42000 over 50 runs"]), &theirs[..1], 10).0, 0);
        assert_eq!(compare(&text(&["CdlNop: min 20000, max 20000, average 20000 over 100 runs"]), &theirs[..1], 10).0, 0);
        let speed = "speed: ack = 80000 ticks, sector = min 450 max 450";
        let ours = text(&[speed, speed, "window: 1 took 80000 ticks", "window: 2 took 118112 ticks"]);
        let (matched, differences) = compare(&ours, &theirs[1..], 10);
        assert_eq!(
            (matched, differences),
            (3, vec!["line 3: `window: 1 took 80000 ticks`, the console `window: 1 took 50240 ticks`".to_owned()])
        );
        assert!(!same("speed: ack = 80000 ticks", "speed: ack = 50240 ticks", 10));
    }

    /// A tolerance comes from the code's table alone, and the board's column shows it.
    #[test]
    fn tolerances_are_the_codes() {
        assert_eq!(tolerance("timers"), 5);
        assert_eq!(tolerance("dma_chopping"), 10);
        assert_eq!(tolerance("dma_chain_looping"), 10);
        assert_eq!(tolerance("cpu_cop"), 0);
        let board = committed();
        assert!(!board.is_empty(), "{} has rows", board_path().display());
        for row in board.values() {
            assert_eq!(row.tolerance, tolerance(&row.id), "{}'s column shows the table's tolerance", row.id);
        }
    }

    /// With a tolerance, two whole numbers within one of each other match; without, nothing
    /// but the same line does.
    #[test]
    fn small_whole_numbers_match_within_one() {
        assert!(same("blanks 1", "blanks 0", 10));
        assert!(same("blanks 0", "blanks 1", 5));
        assert!(!same("blanks 2", "blanks 0", 10));
        assert!(!same("blanks 1", "blanks 0", 0));
        assert!(!same("took 1.5", "took 0.5", 10));
        assert!(same("took 105 cycles", "took   100 cycles", 5));
        assert!(!same("took 106 cycles", "took 100 cycles", 5));
    }

    /// The longest runs start first, and a run short of the reference ends once it has been
    /// quiet for `QUIET` frames.
    #[test]
    fn long_runs_start_first_and_quiet_ones_end() {
        let program = |id: &str, log: bool| Program {
            id: id.to_owned(),
            exe: PathBuf::new(),
            log: log.then(|| PathBuf::from("psx.log")),
            picture: None,
        };
        assert_eq!(expected_frames(&program("timers", true), None), CAP);
        assert_eq!(expected_frames(&program("spu_test", false), None), CAP_UNREFERENCED);
        assert_eq!(expected_frames(&program("cpu_cop", true), None), 0);
        assert_eq!(expected_frames(&program("cpu_cop", true), Some(141)), 141);
        let mut kept = Captured::default();
        kept.console = b"one\n".to_vec();
        let mut short = end(Some(3), false, &[]);
        for frame in 0..QUIET {
            assert!(!short(&kept), "frame {frame} ends a run short of its reference before it was quiet");
        }
        assert!(short(&kept));
        let mut whole = end(Some(1), false, &[]);
        assert!((0..STILL).all(|_| !whole(&kept)) && whole(&kept));
    }

    /// A line that only repeats the few before it is silence: a run past its end that repeats
    /// its last line ends once it has been quiet for `QUIET` frames, one still printing new lines
    /// runs on.
    #[test]
    fn a_repeated_line_is_silence() {
        let mut kept = Captured::default();
        kept.console = b"Done.\n".to_vec();
        let mut repeating = end(Some(2), false, &[]);
        for frame in 0..QUIET + REPEATS as u64 - 1 {
            kept.console.extend_from_slice(b"VSync: timeout\n\n");
            assert!(!repeating(&kept), "frame {frame} ends a run that repeats its line before it was quiet");
        }
        kept.console.extend_from_slice(b"VSync: timeout\n");
        assert!(repeating(&kept));

        let mut kept = Captured::default();
        let mut printing = end(Some(2), false, &[]);
        for frame in 0..QUIET * 2 {
            kept.console.extend_from_slice(format!("step {frame}\n").as_bytes());
            assert!(!printing(&kept), "frame {frame} ends a run still printing new lines");
        }
    }

    /// A line its log is too old to have is taken out of a program's run once and only for its
    /// own program: its failing form, a second copy and another program's line still spoil it.
    #[test]
    fn a_line_the_log_is_too_old_for_is_forgiven_once() {
        let (otc, gte) = (unrecorded("dma_otc_test"), unrecorded("gte_test_all"));
        assert!(unrecorded("gpu_quad").is_empty());
        let theirs = text(&["pass - testOtcStandard", "Done"]);
        let listed = text(&["pass - testOtcStandard", "pass - testOtcBigTransfer", "Done"]);
        assert_eq!(against(otc, listed.clone(), &theirs, 0), (2, Vec::new(), true));
        assert!(!against(&[], listed.clone(), &theirs, 0).2);
        assert!(!against(gte, listed, &theirs, 0).2, "another program's line is forgiven");
        let (matched, differences, exact) =
            against(otc, text(&["pass - testOtcStandard", "fail - testOtcBigTransfer: 1 != 0", "Done"]), &theirs, 0);
        assert_eq!((matched, exact), (2, false));
        assert_eq!(differences, ["after line 1: only the run's `fail - testOtcBigTransfer: 1 != 0`"]);
        let twice = text(&["pass - testOtcStandard", "pass - testOtcBigTransfer", "pass - testOtcBigTransfer", "Done"]);
        assert_eq!(
            against(otc, twice, &theirs, 0),
            (2, vec!["after line 1: only the run's `pass - testOtcBigTransfer`".to_owned()], false)
        );
        let total = text(&["Passed tests: 1150", "Failed tests: 0", "Total tests: 1150"]);
        assert!(against(gte, total, &text(&["Passed tests: 1150", "Failed tests: 0"]), 0).2);

        // Counted with its listed line, a run would have the log's two lines before its last.
        let mut kept = Captured::default();
        kept.console = b"pass - testOtcStandard\npass - testOtcBigTransfer\n".to_vec();
        let mut run = end(Some(2), false, otc);
        assert!((0..=STILL).all(|_| !run(&kept)), "a run ends on a line its log is too old to have");
        kept.console.extend_from_slice(b"Done\n");
        assert!((0..STILL).all(|_| !run(&kept)) && run(&kept));
    }

    /// Each known reason names a program of the board that is not exact, once, and the board's
    /// lines of reasons read back as no row.
    #[test]
    fn a_known_reason_is_of_a_row_short_of_the_console() {
        let board = committed();
        for (n, (id, why)) in KNOWN.iter().enumerate() {
            assert!(!why.is_empty() && known(id) == Some(*why), "{id} has one reason");
            assert!(KNOWN[..n].iter().all(|(other, _)| other != id), "{id} is known once");
            assert!(board.get(*id).is_some_and(|row| row.exact == Some(false)), "{id} is a row of the board short of the console");
        }
        assert_eq!(reasons().lines().filter(|line| line.starts_with("# ")).count(), KNOWN.len(), "committed() skips each");
        assert_eq!(known("gpu_quad"), None);
    }

    /// A program of `CHANCE` may count fewer lines than its row and is known short of the
    /// console; any other program may not, and a fault still counts against both.
    #[test]
    fn lines_met_by_chance_may_count_fewer() {
        let row = |id: &str, matched: usize, fault: bool| Row {
            id: id.to_owned(),
            lines: Some((matched, 283)),
            pixels: None,
            exact: Some(false),
            fault,
            tolerance: tolerance(id),
        };
        for (id, why) in CHANCE {
            assert!(!why.is_empty() && known(id).is_some(), "{id} has a reason it is short of the console");
            assert!(row(id, 70, false).worse(&row(id, 81, false)).is_empty());
            assert_eq!(row(id, 70, true).worse(&row(id, 81, false)).len(), 1, "{id}'s fault is held");
        }
        assert_eq!(row("cdrom_getloc", 29, false).worse(&row("cdrom_getloc", 30, false)).len(), 1);
    }

    /// The board leaves four threads to the machine, runs at least one process and at most `JOBS`.
    #[test]
    fn the_board_leaves_four_threads() {
        assert_eq!(processes(1), 1);
        assert_eq!(processes(4), 1);
        assert_eq!(processes(12), 8);
        assert_eq!(processes(64), JOBS);
    }

    /// Only a build without debug assertions, or one asked to, runs the board.
    #[test]
    fn a_debug_build_skips_the_board() {
        assert!(unoptimized(true, false).is_some_and(|why| why.contains("`suite` profile")));
        assert_eq!(unoptimized(true, true), None);
        assert_eq!(unoptimized(false, false), None);
    }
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

/// One test a program that shows a decoded picture, ignored: its displayed picture close to the
/// console's, as no public source has the decoder exact. `cargo test --profile suite -p ra-asm-lift
/// --test ps1 -- --ignored close::mdec_frame_15bit_dma`.
///
/// Only the builds that read the decoder by DMA are here. The suite has one reference a depth for
/// both builds, and the ones that read by hand cannot come to it: at 24 bits their library leaves
/// the blocks in the decoder's order ("not implemented" in its log), and at either depth its loop
/// waits after the last word for output that never comes, so the last stripe is never copied.
mod close {
    macro_rules! programs {
        ($($id:ident)*) => {$(
            #[test]
            #[ignore = "runs a program of the ps1-tests suite over the BIOS, neither of which the repository holds"]
            fn $id() {
                super::close(stringify!($id));
            }
        )*};
    }

    programs! {
        mdec_frame_15bit_dma mdec_frame_24bit_dma
    }
}
