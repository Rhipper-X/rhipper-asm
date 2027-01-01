//! `ras report`: how much of what `ras decompile` wrote is C, one way for every console. A folder
//! of the C of a `PlayStation` program, of a `PlayStation 2`'s programs, of PSP modules or of an older
//! console's ROM is read into the same units and functions, and the reasons a function is no C are
//! put into the same few groups.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};
use ra_asm_retro::code::read::{Body, Verb};
use serde_json::json;

use crate::source::{KEPT, Row, UNUSED};

/// What became of a function.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum State {
    /// It is C, and the C is what is built in.
    C,
    /// C was written of it, but the original's bytes are kept.
    Left,
    /// It is machine code only.
    Code,
    /// The entry of another module's function: no function of its own.
    Stub,
}

impl State {
    const ALL: [Self; 4] = [Self::C, Self::Left, Self::Code, Self::Stub];
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Function {
    pub name: String,
    pub at: u64,
    pub size: u64,
    pub state: State,
    /// Why it is not built-in C, as its own path says it.
    pub why: String,
}

/// A program or a module.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Unit {
    pub name: String,
    pub functions: Vec<Function>,
}

pub(crate) struct Report {
    /// What the folder is the C of.
    pub kind: String,
    /// What a unit of it is called.
    pub unit: &'static str,
    pub units: Vec<Unit>,
    /// Whether the folder says which of the C is built in. Without that all C counts as built in.
    pub told: bool,
    /// What the numbers do not say.
    pub notes: Vec<String>,
}

pub(crate) const MODULE: &str = "It calls another module";
pub(crate) const FLOW: &str = "A call or a jump that is not followed";
pub(crate) const MACHINE: &str = "The stack or a register is used in a way C has no word for";
pub(crate) const INTO: &str = "An address elsewhere points into it";
pub(crate) const NEEDS: &str = "It needs a function, a section or room it cannot be given";
pub(crate) const NEIGHBOUR: &str = "It runs on into a neighbour, or one runs on into it";
pub(crate) const OTHER: &str = "Other";

/// The group a reason is in, whichever path gave it and whether in its own words or in those of
/// its report. Names and addresses in it do not count: only plain words are looked at.
pub(crate) fn group(why: &str) -> &'static str {
    let plain = |(at, word): (usize, &str)| {
        // A sentence may begin with a capital letter.
        let skip = usize::from(at == 0 && word.starts_with(char::is_alphabetic));
        let named = word.chars().skip(skip).any(|c| c.is_uppercase() || c.is_ascii_digit() || c == '_');
        (!named).then(|| word.to_lowercase())
    };
    let words: Vec<String> = why.split_whitespace().enumerate().filter_map(plain).collect();
    let text = format!(" {} ", words.join(" "));
    let has = |words: &[&str]| words.iter().any(|word| text.contains(word));
    if has(&["calls another module"]) {
        MODULE
    } else if has(&["names what is in it", "middle", "read or change"]) {
        INTO
    } else if has(&["goes on in ", "run on into", "runs on"]) {
        NEIGHBOUR
    } else if has(&[" wants ", " room ", "not asked for", "longer", "larger"]) {
        NEEDS
    } else if has(&[
        "stack",
        "register",
        " reads ",
        " gives ",
        "caller",
        "global pointer",
        " gp ",
        " $gp ",
        "setjmp",
        "arguments",
        "exception",
        "processor",
        "quadword",
    ]) {
        MACHINE
    } else if has(&[" call", "jump", "no code was found", "calculated"]) {
        FLOW
    } else {
        OTHER
    }
}

/// Reads the folder `ras decompile` wrote, whichever console it is of.
pub(crate) fn read(folder: &Path) -> Result<Report> {
    if crate::retro::is_c(folder) {
        rom(folder)
    } else if crate::psp_c::is_c(folder) {
        modules(folder)
    } else if folder.join("programs.txt").is_file() {
        programs(folder)
    } else if folder.join("functions.txt").is_file() {
        program(folder)
    } else {
        bail!("{} is no folder that `ras decompile` wrote", folder.display())
    }
}

fn of_rows(rows: Vec<Row>) -> Vec<Function> {
    let function = |(name, at, size, state, why, _): Row| {
        let state = [State::C, State::Left, State::Code][usize::from(state.min(KEPT))];
        Function { name, at, size, state, why: why.to_owned() }
    };
    rows.into_iter().map(function).collect()
}

/// A `PlayStation` program or BIOS: its list says what is C, and only a build what of it fits.
fn program(folder: &Path) -> Result<Report> {
    let list = std::fs::read_to_string(folder.join("functions.txt"))?;
    let name = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
    Ok(Report {
        kind: "PlayStation program".to_owned(),
        unit: "program",
        units: vec![Unit { name, functions: of_rows(crate::source::rows(&list, None)) }],
        told: false,
        notes: vec!["What of the C a build leaves out is not kept in this folder: all of it counts as built in.".to_owned()],
    })
}

/// The programs of a `PlayStation 2`'s disc or ROM, and a ROM's modules.
fn programs(folder: &Path) -> Result<Report> {
    let mut report =
        Report { kind: "PlayStation 2 programs".to_owned(), unit: "program", units: Vec::new(), told: true, notes: Vec::new() };
    for line in std::fs::read_to_string(folder.join("programs.txt"))?.lines() {
        let name = line.split(' ').next().unwrap_or_default();
        let functions = of_rows(crate::ps2_c::rows(&folder.join(name))?);
        report.told &= folder.join(name).join("c/report.json").is_file();
        report.units.push(Unit { name: name.to_owned(), functions });
    }
    let modules = folder.join("modules");
    if modules.is_dir() {
        report.told &= modules.join("report.json").is_file();
        let mut units: BTreeMap<String, Vec<Row>> = BTreeMap::new();
        for mut row in crate::ps2_c::module_rows(&modules)? {
            let (module, name) = row.0.split_once(": ").map(|(module, name)| (module.to_owned(), name.to_owned())).unwrap_or_default();
            row.0 = name;
            units.entry(format!("modules/{module}")).or_default().push(row);
        }
        report.units.extend(units.into_iter().map(|(name, rows)| Unit { name, functions: of_rows(rows) }));
        report.notes.push("The entries of other modules' functions in the ROM's modules are not listed here.".to_owned());
    }
    if !report.told {
        report.notes.push("Not all of it was built yet: what was not counts as C where C was written.".to_owned());
    }
    Ok(report)
}

/// PSP modules: each has its list, and the rebuild's report says what of the C was built in.
fn modules(folder: &Path) -> Result<Report> {
    let built: Option<serde_json::Value> = match std::fs::read_to_string(folder.join("report.json")) {
        Ok(text) => Some(serde_json::from_str(&text).context("report.json")?),
        Err(_) => None,
    };
    let mut report = Report { kind: "PSP modules".to_owned(), unit: "module", units: Vec::new(), told: true, notes: Vec::new() };
    for module in std::fs::read_to_string(folder.join("modules.txt"))?.lines().filter(|line| !line.is_empty()) {
        let of = folder.join(module.rsplit_once('.').map_or(module, |(stem, _)| stem)).join("functions.txt");
        let list = std::fs::read_to_string(&of).with_context(|| format!("cannot read {}", of.display()))?;
        let said = built.as_ref().map(|built| &built[module]).filter(|said| said.is_object());
        report.told &= said.is_some();
        let c: Option<HashSet<&str>> =
            said.map(|said| said["c"].as_array().into_iter().flatten().filter_map(|name| name.as_str()).collect());
        let function = |line: &str| {
            let words: Vec<&str> = line.splitn(6, ' ').collect();
            let [at, size, name, ..] = words[..] else { return None };
            let why = words.get(5).copied().unwrap_or_default();
            let (state, why) = if why.ends_with("it calls another module") {
                (State::Stub, why)
            } else if !why.is_empty() {
                (State::Code, why)
            } else if c.as_ref().is_none_or(|c| c.contains(name)) {
                (State::C, "")
            } else {
                (State::Left, said.and_then(|said| said["stay"][name].as_str()).unwrap_or_default())
            };
            let at = u64::from_str_radix(at.trim_start_matches("0x"), 16).ok()?;
            Some(Function { name: name.to_owned(), at, size: size.parse().ok()?, state, why: why.to_owned() })
        };
        report.units.push(Unit { name: module.to_owned(), functions: list.lines().filter_map(function).collect() });
    }
    if !report.told {
        report.notes.push("Not all of it was built yet: what was not counts as C where C was written.".to_owned());
    }
    Ok(report)
}

/// The ROM of an older console: all of it is built in, and what is no C is bytes.
fn rom(folder: &Path) -> Result<Report> {
    let source = std::fs::read_to_string(folder.join("rom.c"))?;
    let name = source.split("ROM(").nth(1).and_then(|rest| rest.split(',').next()).unwrap_or_default().trim();
    let console = ra_asm_retro::console(name).with_context(|| format!("there is no console `{name}`"))?;
    let source = ra_asm_retro::code::read::read(folder, &(console.cpus)()).map_err(|e| anyhow::anyhow!(e))?;
    let unit = |part: &ra_asm_retro::code::read::Part| {
        let function = |item: &ra_asm_retro::code::read::Item| {
            let Body::Code { ops, .. } = &item.body else { return None };
            let raw = ops.iter().filter(|op| matches!(op.verb, Verb::Raw(_))).count();
            let (state, why) = match raw {
                0 => (State::C, ""),
                raw if raw == ops.len() => (State::Code, "it stays bytes"),
                _ => (State::Code, "a statement of it is bytes"),
            };
            let (at, size) = item.at.map_or((0, 0), |(at, size)| (u64::from(at), size as u64));
            Some(Function { name: item.name.clone(), at, size, state, why: why.to_owned() })
        };
        Unit { name: part.name.clone(), functions: part.items.iter().filter_map(function).collect() }
    };
    let mut units: Vec<Unit> = source.parts.iter().map(unit).collect();
    units.retain(|unit| !unit.functions.is_empty());
    Ok(Report { kind: format!("{} ROM", console.title), unit: "part", units, told: true, notes: Vec::new() })
}

/// Functions and bytes, by what became of them.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct Tally {
    pub functions: [u64; 4],
    pub bytes: [u64; 4],
}

impl Tally {
    fn of<'a>(functions: impl IntoIterator<Item = &'a Function>) -> Self {
        let mut tally = Self::default();
        for f in functions {
            tally.functions[f.state as usize] += 1;
            tally.bytes[f.state as usize] += f.size;
        }
        tally
    }

    /// The functions that are functions, and their bytes.
    fn real(&self) -> (u64, u64) {
        (self.functions[..3].iter().sum(), self.bytes[..3].iter().sum())
    }
}

impl Report {
    pub(crate) fn tally(&self) -> Tally {
        Tally::of(self.units.iter().flat_map(|unit| &unit.functions))
    }

    /// The groups of reasons with their functions and bytes, the most functions first.
    pub(crate) fn reasons(&self) -> Vec<(&'static str, u64, u64)> {
        let mut groups: BTreeMap<&'static str, (u64, u64)> = BTreeMap::new();
        let not_c = |f: &&Function| matches!(f.state, State::Left | State::Code);
        for f in self.units.iter().flat_map(|unit| &unit.functions).filter(not_c) {
            let group = groups.entry(group(&f.why)).or_default();
            *group = (group.0 + 1, group.1 + f.size);
        }
        let mut groups: Vec<_> = groups.into_iter().map(|(group, (functions, bytes))| (group, functions, bytes)).collect();
        groups.sort_by_key(|&(_, functions, bytes)| std::cmp::Reverse((functions, bytes)));
        groups
    }

    /// Each unit that has functions with its bytes of built-in C and of all of them, the least C
    /// first.
    fn shares(&self) -> Vec<(&str, u64, u64)> {
        let mut shares = Vec::new();
        for unit in self.units.iter().filter(|unit| unit.functions.iter().any(|f| f.state != State::Stub)) {
            let tally = Tally::of(&unit.functions);
            shares.push((unit.name.as_str(), tally.bytes[State::C as usize], tally.real().1));
        }
        // The larger of two that are alike comes first.
        shares.sort_by(|a, b| (a.1 * b.2).cmp(&(b.1 * a.2)).then(b.2.cmp(&a.2)));
        shares
    }

    fn wholly(&self) -> usize {
        let real = |unit: &&Unit| unit.functions.iter().any(|f| f.state != State::Stub);
        self.units.iter().filter(real).filter(|unit| unit.functions.iter().all(|f| matches!(f.state, State::C | State::Stub))).count()
    }
}

#[allow(clippy::cast_precision_loss)] // Bytes of code stay far below 2^53.
fn percent(part: u64, of: u64) -> f64 {
    if of == 0 { 0.0 } else { (part as f64 * 1000.0 / of as f64).round() / 10.0 }
}

const LEAST: usize = 5;

pub(crate) fn json(report: &Report) -> serde_json::Value {
    let tally = report.tally();
    let (functions, bytes) = tally.real();
    let code: u64 = tally.bytes.iter().sum();
    let names = ["c", "left_out", "machine_code", "stubs"];
    let states: serde_json::Map<String, serde_json::Value> = State::ALL
        .iter()
        .map(|&state| {
            let (n, b) = (tally.functions[state as usize], tally.bytes[state as usize]);
            let mut said = json!({ "functions": n, "bytes": b, "percent_of_bytes": percent(b, code) });
            if state != State::Stub {
                said["percent_of_functions"] = json!(percent(n, functions));
            }
            (names[state as usize].to_owned(), said)
        })
        .collect();
    let reasons: Vec<_> = report.reasons().into_iter().map(|(why, n, b)| json!({ "why": why, "functions": n, "bytes": b })).collect();
    let least: Vec<_> = report
        .shares()
        .into_iter()
        .take(LEAST)
        .map(|(unit, c, of)| json!({ "unit": unit, "c_bytes": c, "bytes": of, "percent": percent(c, of) }))
        .collect();
    json!({
        "kind": report.kind,
        "units": report.units.len(),
        "built": report.told,
        "functions": functions,
        "function_bytes": bytes,
        "code_bytes": code,
        "states": states,
        "reasons": reasons,
        "least_c": least,
        "wholly_c": report.wholly(),
        "notes": report.notes,
    })
}

pub(crate) fn text(report: &Report) -> String {
    use std::fmt::Write as _;
    let tally = report.tally();
    let (functions, bytes) = tally.real();
    let code: u64 = tally.bytes.iter().sum();
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut out = format!("{}: {} {}{}\n\n", report.kind, report.units.len(), report.unit, plural(report.units.len()));
    let first = if report.told { "C, built in" } else { "C, built in or not: see below" };
    let labels = [first, "C written, the original's bytes kept", "machine code only", "entries of other modules' functions"];
    let wide = report.units.iter().map(|unit| unit.name.len()).chain(report.reasons().iter().map(|r| r.0.len())).max().unwrap_or(0).max(38);
    let _ = writeln!(out, "{:wide$} {:>10} {:>6} {:>11} {:>6}", "", "functions", "%", "bytes", "%");
    for state in &State::ALL[..3] {
        let (n, b) = (tally.functions[*state as usize], tally.bytes[*state as usize]);
        let _ = writeln!(out, "{:wide$} {n:>10} {:>6.1} {b:>11} {:>6.1}", labels[*state as usize], percent(n, functions), percent(b, code));
    }
    let _ = writeln!(out, "{:wide$} {functions:>10} {:>6.1} {bytes:>11} {:>6.1}", "functions", 100.0, percent(bytes, code));
    let (n, b) = (tally.functions[3], tally.bytes[3]);
    let _ = writeln!(out, "{:wide$} {n:>10} {:>6} {b:>11} {:>6.1}", labels[3], "", percent(b, code));
    let _ = writeln!(out, "{:wide$} {:>10} {:>6} {code:>11} {:>6.1}", "code", "", "", 100.0);

    let reasons = report.reasons();
    if !reasons.is_empty() {
        let _ = writeln!(out, "\n{:wide$} {:>10} {:>6} {:>11}", "why a function is not built-in C", "functions", "", "bytes");
        for (why, n, b) in reasons {
            let _ = writeln!(out, "{why:wide$} {n:>10} {:>6} {b:>11}", "");
        }
    }
    let shares = report.shares();
    if shares.len() > 1 {
        let _ = writeln!(out, "\n{:wide$} {:>10} {:>6} {:>11} {:>6}", "the least C by bytes", "C bytes", "", "of bytes", "%");
        for (unit, c, of) in shares.iter().take(LEAST) {
            let _ = writeln!(out, "{unit:wide$} {c:>10} {:>6} {of:>11} {:>6.1}", "", percent(*c, *of));
        }
    }
    let _ = writeln!(out, "\nwholly C: {} of {} {}{} with functions", report.wholly(), shares.len(), report.unit, plural(shares.len()));
    for note in &report.notes {
        let _ = writeln!(out, "{note}");
    }
    out
}

/// `ras report`: what of the C in a folder is built in, and why the rest is not.
pub(crate) fn run(folder: &Path, as_json: bool) -> Result<()> {
    let report = read(folder)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&json(&report))?);
    } else {
        print!("{}", text(&report));
    }
    Ok(())
}

// A state of the rows is one of the three of a function.
const _: () = assert!(UNUSED == 1 && KEPT == 2);

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("ras-made-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn states(unit: &Unit) -> Vec<(&str, State)> {
        unit.functions.iter().map(|f| (f.name.as_str(), f.state)).collect()
    }

    #[test]
    fn a_reason_is_in_its_group_whatever_it_names() {
        assert_eq!(group("0x00001234 names what is in it"), INTO);
        assert_eq!(group("0x0000beef names what is in it"), group("0x00001234 names what is in it"));
        assert_eq!(group("a call of F_00012340"), FLOW);
        assert_eq!(group("a call of stack_of_jumps_12"), group("a call of F_00012340"));
        assert_eq!(group("F_00001000 may run on into it"), NEIGHBOUR);
        assert_eq!(group("sceOne_driver_0BADF00D goes on in it"), NEIGHBOUR);
        assert_eq!(group("it goes on where no code was found"), FLOW);
        assert_eq!(group("it reads v1 after a call"), MACHINE);
        assert_eq!(group("it leaves another stack at 24"), group("it leaves another stack at 112"));
        assert_eq!(group("it wants __extendsfdf2"), NEEDS);
        assert_eq!(group("it wants .rodata"), NEEDS);
        assert_eq!(group("it calls another module"), MODULE);
        assert_eq!(group("its C is another at another address"), OTHER);
        assert_eq!(group(""), OTHER);
        // The words the two older reports have for their reasons.
        assert_eq!(group("Only calls a BIOS function by number"), FLOW);
        assert_eq!(group("Jumps to a calculated place"), FLOW);
        assert_eq!(group("Sets the global pointer"), MACHINE);
        assert_eq!(group("Programs read or change its original code"), INTO);
        assert_eq!(group("No room for it in the image"), NEEDS);
        assert_eq!(group("Its C is larger, and there is no room for it"), NEEDS);
        assert_eq!(group("Other code or a table goes into the middle of it"), INTO);
        assert_eq!(group("Passes a 128-bit value in a register"), MACHINE);
        assert_eq!(group("it sets gp"), MACHINE);
    }

    #[test]
    fn a_program_s_list_is_read() {
        let dir = folder("program");
        let list = "0x80010000 16 one 0 1\n0x80010010 32 two 1 1\n0x80010030 8 three 0 0 it calls the BIOS: A0(3Fh)\n\
                    0x80010038 64 four ? 1 it sets gp\n";
        std::fs::write(dir.join("functions.txt"), list).unwrap();
        let report = read(&dir).unwrap();
        assert!(!report.told && !report.notes.is_empty());
        assert_eq!(states(&report.units[0]), [("one", State::C), ("two", State::C), ("three", State::Code), ("four", State::Code)]);
        let tally = report.tally();
        assert_eq!((tally.functions, tally.bytes), ([2, 0, 2, 0], [48, 0, 72, 0]));
        assert_eq!(report.reasons(), [(MACHINE, 1, 64), (FLOW, 1, 8)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_programs_and_modules_of_the_second_console_are_read() {
        let dir = folder("programs");
        std::fs::create_dir_all(dir.join("MAIN/c")).unwrap();
        std::fs::create_dir_all(dir.join("modules/ONE.a")).unwrap();
        std::fs::write(dir.join("programs.txt"), "MAIN elf MAIN.ELF;1\n").unwrap();
        let built = r#"{"a": {"at": "0x00100000", "size": 8, "c": true, "new": 12, "why": null},
                        "b": {"at": "0x00100008", "size": 16, "c": false, "new": null, "why": "it was not asked for"},
                        "c": {"at": "0x00100018", "size": 4, "c": false, "new": null, "why": "it sets $gp"}}"#;
        std::fs::write(dir.join("MAIN/c/report.json"), built).unwrap();
        let list = "0x80010000 32 a 4 1\n0x80010020 40 b 4 1\n0x80010048 8 c ? 1 it calls another module\n0x80010050 12 d ? 1 it sets gp\n";
        std::fs::write(dir.join("modules/ONE.a/functions.txt"), list).unwrap();
        std::fs::write(dir.join("modules/report.json"), r#"{"ONE": {"c": ["a"], "stay": {"b": "its C is longer"}}}"#).unwrap();
        let report = read(&dir).unwrap();
        assert!(report.told);
        assert_eq!(report.units.iter().map(|unit| unit.name.as_str()).collect::<Vec<_>>(), ["MAIN", "modules/ONE"]);
        assert_eq!(states(&report.units[0]), [("a", State::C), ("b", State::Left), ("c", State::Code)]);
        assert_eq!(states(&report.units[1]), [("a", State::C), ("b", State::Left), ("d", State::Code)]);
        let tally = report.tally();
        assert_eq!((tally.functions, tally.bytes), ([2, 2, 2, 0], [40, 56, 16, 0]));
        assert_eq!(report.reasons(), [(NEEDS, 2, 56), (MACHINE, 2, 16)]);
        // Before a build nothing says what of the C fits.
        std::fs::remove_file(dir.join("modules/report.json")).unwrap();
        assert!(!read(&dir).unwrap().told);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn modules_are_read_and_an_entry_of_another_s_function_is_no_function() {
        let dir = folder("modules");
        std::fs::create_dir_all(dir.join("kd/one")).unwrap();
        std::fs::create_dir_all(dir.join("kd/two")).unwrap();
        std::fs::write(dir.join("modules.txt"), "kd/one.prx\nkd/two.prx\n").unwrap();
        let one = "0x00000000 100 a 1 1\n0x00000064 60 b 0 1\n0x000000a0 40 c 2 1\n0x000000c8 20 d ? 1 it reads v1 after a call\n\
                   0x000000dc 4 e 0 0 it calls another module\n0x000000e0 4 f 0 0 it calls another module\n";
        std::fs::write(dir.join("kd/one/functions.txt"), one).unwrap();
        std::fs::write(dir.join("kd/two/functions.txt"), "0x00000000 80 a 1 1\n0x00000050 4 b 0 0 it calls another module\n").unwrap();

        // Before a rebuild all the C that was written counts, and the report says that it does.
        let report = read(&dir).unwrap();
        assert!(!report.told && !report.notes.is_empty());
        assert_eq!(report.tally().functions, [4, 0, 1, 3]);

        let built = r#"{"kd/one.prx": {"c": ["a"], "stay": {"b": "0x000000a0 names what is in it"}, "bytes": 100, "of": 220, "front": 0},
                        "kd/two.prx": {"c": ["a"], "stay": {}, "bytes": 80, "of": 80, "front": 0}}"#;
        std::fs::write(dir.join("report.json"), built).unwrap();
        let report = read(&dir).unwrap();
        assert!(report.told && report.notes.is_empty());
        let one = [("a", State::C), ("b", State::Left), ("c", State::Left), ("d", State::Code), ("e", State::Stub), ("f", State::Stub)];
        assert_eq!(states(&report.units[0]), one);
        let tally = report.tally();
        assert_eq!((tally.functions, tally.bytes), ([2, 2, 1, 3], [180, 100, 20, 12]));
        assert_eq!(tally.real(), (5, 300));
        // A stub is in no group of reasons, and one that was left out without a word is.
        assert_eq!(report.reasons(), [(INTO, 1, 60), (OTHER, 1, 40), (MACHINE, 1, 20)]);
        assert_eq!(report.shares(), [("kd/one.prx", 100, 220), ("kd/two.prx", 80, 80)]);
        assert_eq!(report.wholly(), 1);

        let said = json(&report);
        assert_eq!(said["functions"], 5);
        assert_eq!(said["code_bytes"], 312);
        assert_eq!(said["states"]["c"]["percent_of_functions"], 40.0);
        assert_eq!(said["states"]["stubs"]["functions"], 3);
        assert!(said["states"]["stubs"].get("percent_of_functions").is_none());
        assert_eq!(said["least_c"][0]["unit"], "kd/one.prx");
        let text = text(&report);
        let line = text.lines().find(|line| line.starts_with("C, built in")).unwrap();
        assert_eq!(line.split_whitespace().skip(3).collect::<Vec<_>>(), ["2", "40.0", "180", "57.7"]);
        let widths: HashSet<usize> = text.lines().take(9).skip(2).map(str::len).collect();
        assert_eq!(widths.len(), 1, "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_rom_s_functions_are_c_but_those_with_bytes() {
        let rom = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin/gba.gba");
        let console = ra_asm_retro::console_of(&rom).unwrap();
        let bytes = std::fs::read(&rom).unwrap();
        let size = bytes.len();
        let mut machine = (console.open)(bytes, ra_asm_retro::Beside { bios: None, save: None }).unwrap();
        ra_asm_retro::explore(&mut *machine, size, 30);
        let dir = folder("rom");
        let summary = ra_asm_retro::code::decompile(&machine.program(), console.name, &dir).unwrap();
        let report = read(&dir).unwrap();
        assert!(report.told);
        let tally = report.tally();
        assert_eq!(tally.real().0 as usize, summary.functions + summary.kept);
        assert!(tally.functions[State::Code as usize] as usize >= summary.kept);
        assert!(tally.functions[State::Code as usize] as usize <= summary.kept + summary.raw);
        assert_eq!((tally.functions[State::Left as usize], tally.functions[State::Stub as usize]), (0, 0));
        assert!(tally.functions[State::C as usize] > 0);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
