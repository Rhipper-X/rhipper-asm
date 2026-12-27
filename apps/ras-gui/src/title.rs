//! A title: a program, a BIOS ROM or a disc, as `ras` describes it, and the commands that run it
//! and recompile it.

use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ra_asm_platform::disc::{Cooked, Disc};
use ra_asm_platform::iso::Iso;
use serde_json::Value;

use crate::engine::{self, Step};

/// What a title is, which decides how it runs and how it is recompiled.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A PS1 disc image: the program it boots, with the disc in the drive.
    Ps1Disc,
    Ps1Program,
    Ps1Bios,
    /// A PS2 disc image, which starts from the console's ROM.
    Ps2Disc,
    Ps2Bios,
    /// A program of another console whose machine the engine has.
    Console,
    /// A Windows program.
    Windows,
    /// A Windows library, which runs in the program that loads it.
    Library,
    /// What the engine reads and this window has no way to run yet.
    Other,
}

impl Kind {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Ps1Disc => "PS1 disc",
            Self::Ps1Program => "PS1 program",
            Self::Ps1Bios => "PS1 BIOS",
            Self::Ps2Disc => "PS2 disc",
            Self::Ps2Bios => "PS2 BIOS",
            Self::Console => "console program",
            Self::Windows => "Windows program",
            Self::Library => "Windows library",
            Self::Other => "binary",
        }
    }

    /// Whether the title runs on a console's machine: it has a picture to show.
    pub(crate) fn is_console(self) -> bool {
        matches!(self, Self::Ps1Disc | Self::Ps1Program | Self::Ps1Bios | Self::Console) || self.is_ps2()
    }

    pub(crate) fn is_ps1(self) -> bool {
        matches!(self, Self::Ps1Disc | Self::Ps1Program | Self::Ps1Bios)
    }

    pub(crate) fn is_ps2(self) -> bool {
        matches!(self, Self::Ps2Disc | Self::Ps2Bios)
    }

    /// Whether its picture can be drawn finer than the console's.
    pub(crate) fn has_scale(self) -> bool {
        self.is_ps1() || self.is_ps2()
    }

    /// Whether a BIOS ROM can boot the title. A PS2 disc has no other way to start.
    pub(crate) fn takes_bios(self) -> bool {
        matches!(self, Self::Ps1Disc | Self::Ps1Program | Self::Ps2Disc)
    }

    pub(crate) fn runs(self) -> bool {
        self.is_console() || self == Self::Windows
    }

    fn of(info: &Value, disc: Option<&DiscLabel>) -> Self {
        let platform = info["platform"].as_str();
        if let Some(disc) = disc {
            if disc.second { Self::Ps2Disc } else { Self::Ps1Disc }
        } else if !info["ps2_bios"].is_null() {
            Self::Ps2Bios
        } else if !info["psx_bios"].is_null() {
            Self::Ps1Bios
        } else if !info["psx"].is_null() {
            Self::Ps1Program
        } else if platform.is_some_and(|p| ra_asm_platform::NAMES.contains(&p)) {
            Self::Console
        } else if platform.is_none() && info["format"].as_str().is_some_and(|f| f.starts_with("pe32")) {
            if info["dll"] == true { Self::Library } else { Self::Windows }
        } else {
            Self::Other
        }
    }
}

pub(crate) struct Section {
    pub name: String,
    pub address: String,
    pub size: u64,
    pub flags: String,
}

pub(crate) struct Import {
    pub dll: String,
    pub name: String,
    pub slot: String,
}

pub(crate) struct Function {
    pub address: String,
    pub name: String,
    pub bytes: u64,
    pub instructions: u64,
    pub calls: usize,
}

/// A title as it was read.
pub(crate) struct Title {
    pub path: PathBuf,
    pub kind: Kind,
    /// What the title is called: a disc's or a file's name, a ROM's version.
    pub name: String,
    /// A disc's serial, which its cover is found by, and the region it is of.
    pub serial: Option<String>,
    pub region: Option<&'static str>,
    /// What it is, a name and a value a row, under a heading a group.
    pub facts: Vec<(&'static str, Vec<(&'static str, String)>)>,
    pub warnings: Vec<String>,
    pub sections: Vec<Section>,
    pub imports: Vec<Import>,
}

/// The text of a JSON value, without a string's quotes; `None` for what says nothing.
fn text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::String(s) => Some(s.trim().to_owned()),
        other => Some(other.to_string()),
    }
}

/// A size for reading: `512.0 KB`.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn size(bytes: u64) -> String {
    let n = bytes as f64;
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..0x10_0000 => format!("{:.1} KB", n / 1024.0),
        0x10_0000..0x4000_0000 => format!("{:.1} MB", n / 1_048_576.0),
        _ => format!("{:.2} GB", n / 1_073_741_824.0),
    }
}

impl Title {
    /// Reads the title at `path` through `ras`.
    pub(crate) fn read(ras: &Path, path: &Path) -> Result<Self> {
        let ask = |command: &str| -> Result<Value> {
            let args: [OsString; 3] = ["--json".into(), command.into(), path.into()];
            serde_json::from_str(&engine::ask(ras, &args)?).with_context(|| format!("ras {command} printed no JSON"))
        };
        let (info, sections, imports) = std::thread::scope(|s| {
            let sections = s.spawn(|| ask("sections"));
            let imports = s.spawn(|| ask("imports"));
            (ask("info"), sections.join(), imports.join())
        });
        let info = info?;
        // A title without a section table or imports is described by its headers alone.
        let list = |read: std::thread::Result<Result<Value>>| read.ok().and_then(Result::ok).unwrap_or_default();
        Ok(Self::of(path, &info, &list(sections), &list(imports), DiscLabel::read(path)))
    }

    fn of(path: &Path, info: &Value, sections: &Value, imports: &Value, disc: Option<DiscLabel>) -> Self {
        let kind = Kind::of(info, disc.as_ref());
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let mut facts = Vec::new();
        let mut group = |name: &'static str, rows: Vec<(&'static str, Option<String>)>| {
            let rows: Vec<_> = rows.into_iter().filter_map(|(k, v)| Some((k, v?))).collect();
            if !rows.is_empty() {
                facts.push((name, rows));
            }
        };
        let mut name = file.clone();
        let (mut disc_serial, mut disc_region) = (None, None);
        if let Some(disc) = disc {
            name = disc_name(&path.file_stem().unwrap_or_default().to_string_lossy());
            (disc_serial, disc_region) = (disc.serial.clone(), disc.region);
            let tracks = format!("{} ({} audio)", disc.tracks, disc.audio);
            group(
                "Disc",
                vec![
                    ("serial", disc.serial),
                    ("region", disc.region.map(str::to_owned)),
                    ("volume", disc.volume),
                    ("boots", disc.boot),
                    // A DVD has neither.
                    ("tracks", Some(tracks).filter(|_| !disc.second)),
                    ("length", Some(disc.length).filter(|_| !disc.second)),
                ],
            );
        }
        let bios = &info["ps2_bios"];
        if !bios.is_null() {
            name = text(&bios["version"]).map_or(name, |version| format!("PS2 BIOS {version}"));
            group(
                "BIOS",
                vec![
                    ("version", text(&bios["version"])),
                    ("region", text(&bios["region"])),
                    ("made", text(&bios["date"])),
                    ("files", text(&bios["files"])),
                    ("programs", text(&bios["programs"])),
                    ("modules", text(&bios["modules"])),
                ],
            );
        }
        let bios = &info["psx_bios"];
        if !bios.is_null() {
            name = text(&bios["version"]).unwrap_or(name);
            group(
                "BIOS",
                vec![
                    ("version", text(&bios["version"])),
                    ("kernel", text(&bios["kernel"])),
                    ("kernel date", text(&bios["kernel_date"])),
                    ("maker", text(&bios["maker"])),
                ],
            );
        }
        let psx = &info["psx"];
        if !psx.is_null() {
            group(
                "PS1 program",
                vec![
                    ("marker", text(&psx["marker"])),
                    ("starts at", text(&psx["pc"])),
                    ("loads at", text(&psx["text"])),
                    ("size", psx["text_size"].as_u64().map(size)),
                    ("stack", text(&psx["sp"])),
                ],
            );
        }
        let toolset = &info["toolset"];
        group(
            "Program",
            vec![
                ("file", Some(file)),
                ("on disk", std::fs::metadata(path).ok().map(|m| size(m.len()))),
                ("format", text(&info["format"])),
                ("machine", text(&info["machine"])),
                ("platform", text(&info["platform"])),
                ("subsystem", text(&info["subsystem"]).filter(|s| s != "unknown")),
                ("built with", text(&toolset["name"]).filter(|s| !s.starts_with("unknown"))),
                ("runtime", text(&toolset["crt"])),
            ],
        );
        let count = |key: &str| info[key].as_u64().filter(|&n| n > 0).map(|n| n.to_string());
        group(
            "Image",
            vec![
                ("base", text(&info["image_base"])),
                ("entry point", text(&info["entry_point"])),
                ("in memory", info["size_of_image"].as_u64().map(size)),
                ("sections", count("sections")),
                ("imports", count("imports")),
                ("exports", count("exports")),
                ("symbols", count("symbols")),
                ("symbol file", text(&info["pdb"]["path"])),
            ],
        );
        let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
        let word = |value: &Value| text(value).unwrap_or_default();
        Self {
            path: path.to_owned(),
            kind,
            name,
            serial: disc_serial,
            region: disc_region,
            facts,
            warnings: rows(&info["warnings"]).iter().filter_map(text).collect(),
            sections: rows(sections)
                .iter()
                .map(|s| Section {
                    name: word(&s["name"]),
                    address: word(&s["va"]),
                    size: s["virtual_size"].as_u64().unwrap_or(0),
                    flags: word(&s["flags"]),
                })
                .collect(),
            imports: rows(imports)
                .iter()
                .map(|i| Import {
                    dll: word(&i["dll"]),
                    name: text(&i["name"]).unwrap_or_else(|| format!("#{}", word(&i["ordinal"]))),
                    slot: word(&i["iat"]),
                })
                .collect(),
        }
    }

    /// The functions the analysis finds, which for a large program takes a while.
    pub(crate) fn functions(ras: &Path, path: &Path) -> Result<Vec<Function>> {
        let args: [OsString; 3] = ["--json".into(), "functions".into(), path.into()];
        let json: Value = serde_json::from_str(&engine::ask(ras, &args)?).context("ras functions printed no JSON")?;
        Ok(functions(&json))
    }

    /// Where the title's recompiled program and its sources go, and the name of the program.
    pub(crate) fn port(&self, ports: &Path) -> Port {
        let stem = self.path.file_stem().unwrap_or_default().to_string_lossy();
        let name: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
        let name = if name.is_empty() { "title".to_owned() } else { name };
        // Two files of one name in two places are two titles.
        let hash = self.path.to_string_lossy().bytes().fold(0x811c_9dc5_u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
        Port { dir: ports.join(format!("{name}-{hash:08x}")), name }
    }

    /// The command that runs the title from its IR, booted by `bios` when one is given.
    pub(crate) fn run(&self, ras: &Path, bios: Option<&Path>) -> Step {
        let mut args: Vec<OsString> = vec!["run".into(), "--quiet".into()];
        if self.kind == Kind::Windows {
            // the window has a stop button in the limit's place
            args.extend(["--limit".into(), "0".into()]);
        }
        self.boot(&mut args, bios);
        args.push(self.path.clone().into());
        Step { program: ras.to_owned(), args, dir: self.path.parent().map(Path::to_owned) }
    }

    /// The command that runs `frames` frames of a console's title without a window and writes each
    /// into `dir`.
    pub(crate) fn preview(&self, ras: &Path, bios: Option<&Path>, frames: u32, dir: &Path) -> Step {
        let mut args: Vec<OsString> = vec!["run".into(), "--quiet".into(), "--frames".into(), frames.to_string().into()];
        args.extend(["--frame-dir".into(), dir.into()]);
        self.boot(&mut args, bios);
        args.push(self.path.clone().into());
        Step { program: ras.to_owned(), args, dir: None }
    }

    fn boot(&self, args: &mut Vec<OsString>, bios: Option<&Path>) {
        if let Some(bios) = bios.filter(|_| self.kind.takes_bios()) {
            args.extend(["--bios".into(), bios.into()]);
        }
    }

    /// The commands that recompile the title into `port`. A disc with a BIOS is the ROM compiled
    /// with the disc's program beside it; every other console title is compiled by itself.
    pub(crate) fn recompile(&self, ras: &Path, bios: Option<&Path>, port: &Port) -> Vec<Step> {
        let step = |args: Vec<OsString>| Step { program: ras.to_owned(), args, dir: None };
        if self.kind == Kind::Windows {
            // the emit does the analysis and the lift itself
            return ["unpack", "emit", "build"]
                .map(|name| step(vec!["pipeline".into(), "--project".into(), port.dir.clone().into(), "--only".into(), name.into()]))
                .into();
        }
        let mut args: Vec<OsString> = vec!["port".into(), "--quiet".into(), "--out".into(), port.dir.clone().into()];
        args.extend(["--name".into(), port.name.clone().into()]);
        // what the title's runs found is compiled with it
        if port.entries().is_file() {
            args.extend(["--entries".into(), port.entries().into()]);
        }
        if port.loaded().is_dir() {
            args.extend(["--loaded".into(), port.loaded().into()]);
        }
        match bios.filter(|_| matches!(self.kind, Kind::Ps1Disc | Kind::Ps2Disc)) {
            Some(bios) => args.extend(["--with".into(), self.path.clone().into(), bios.into()]),
            None => args.push(self.path.clone().into()),
        }
        vec![step(args)]
    }

    /// The command that runs the recompiled title. A console's port writes down what it ran that
    /// it had no compiled code of, and says how much of the run was compiled, as it ends.
    pub(crate) fn run_port(&self, ras: &Path, port: &Port) -> Step {
        if self.kind == Kind::Windows {
            let args = vec!["pipeline".into(), "--project".into(), port.dir.clone().into(), "--only".into(), "run".into()];
            return Step { program: ras.to_owned(), args, dir: None };
        }
        let program = port.dir.join(format!("{}{}", port.name, std::env::consts::EXE_SUFFIX));
        if self.kind.is_ps2() {
            // It keeps what it compiles as it runs beside itself.
            let args = if self.kind == Kind::Ps2Disc { vec![self.path.clone().into()] } else { Vec::new() };
            return Step { program, args, dir: Some(port.dir.clone()) };
        }
        let mut args: Vec<OsString> = vec!["--entries".into(), port.run_entries().into(), "--stats".into()];
        if self.kind == Kind::Ps1Disc {
            args.extend(["--disc".into(), self.path.clone().into()]);
        }
        Step { program, args, dir: Some(port.dir.clone()) }
    }

    /// Whether the recompiled title can be written as a folder that runs by itself.
    pub(crate) fn exports(&self) -> bool {
        matches!(self.kind, Kind::Ps1Disc | Kind::Ps1Program | Kind::Ps1Bios) || self.kind.is_ps2()
    }

    /// The command that writes the recompiled title into the folder `out`, with the disc's data and
    /// the source of the title and of the BIOS it was recompiled with.
    pub(crate) fn export(&self, ras: &Path, bios: Option<&Path>, port: &Port, out: &Path) -> Step {
        let program = port.dir.join(format!("{}{}", port.name, std::env::consts::EXE_SUFFIX));
        let mut args: Vec<OsString> = vec!["export".into(), program.into(), "--out".into(), out.into()];
        if matches!(self.kind, Kind::Ps1Disc | Kind::Ps2Disc) {
            args.extend(["--disc".into(), self.path.clone().into()]);
        }
        args.extend(["--source".into(), self.path.clone().into()]);
        if let Some(bios) = bios.filter(|_| matches!(self.kind, Kind::Ps1Disc | Kind::Ps2Disc)) {
            args.extend(["--source".into(), bios.into()]);
        }
        if !self.kind.is_ps2() && port.entries().is_file() {
            args.extend(["--entries".into(), port.entries().into()]);
        }
        Step { program: ras.to_owned(), args, dir: None }
    }
}

fn functions(json: &Value) -> Vec<Function> {
    let rows = json["functions"].as_array().map(Vec::as_slice).unwrap_or_default();
    rows.iter()
        .map(|f| Function {
            address: text(&f["addr"]).unwrap_or_default(),
            name: text(&f["name"]).unwrap_or_default(),
            bytes: f["bytes"].as_u64().unwrap_or(0),
            instructions: f["instrs"].as_u64().unwrap_or(0),
            calls: f["calls"].as_array().map_or(0, Vec::len),
        })
        .collect()
}

/// The recompiled form of a title: its directory and the name of its program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Port {
    pub dir: PathBuf,
    pub name: String,
}

impl Port {
    /// The file a finished recompile leaves.
    fn mark(&self) -> PathBuf {
        self.dir.join("recompiled")
    }

    /// The folder an export of it goes to.
    pub(crate) fn exported(&self, ports: &Path) -> PathBuf {
        ports.join("Exported").join(&self.name)
    }

    /// Makes the directory ready for a recompile of `title`: the last one no longer counts, and a
    /// Windows program gets the project `ras pipeline` reads. A project already there is kept, so
    /// what the person set in it stays.
    pub(crate) fn prepare(&self, title: &Title) -> Result<()> {
        std::fs::create_dir_all(&self.dir).with_context(|| format!("cannot make {}", self.dir.display()))?;
        if self.mark().exists() {
            std::fs::remove_file(self.mark()).with_context(|| format!("cannot write in {}", self.dir.display()))?;
        }
        let project = self.dir.join("rhipper.json");
        if title.kind == Kind::Windows && !project.exists() {
            let cwd = title.path.parent().unwrap_or(Path::new("."));
            let json = serde_json::json!({ "name": self.name, "exe": title.path, "run": { "cwd": cwd } });
            std::fs::write(&project, format!("{json:#}\n")).with_context(|| format!("cannot write {}", project.display()))?;
        }
        Ok(())
    }

    pub(crate) fn finish(&self) -> Result<()> {
        std::fs::write(self.mark(), "").with_context(|| format!("cannot write in {}", self.dir.display()))
    }

    /// Whether the engine the port was recompiled with knows the setting `name`: an older one does
    /// as it did, whatever is chosen.
    pub(crate) fn knows(&self, name: &str) -> bool {
        let engine = format!("{}ra_asm_port{}", std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
        let bytes = std::fs::read(self.dir.join(engine));
        bytes.map_or(true, |bytes| bytes.windows(name.len()).any(|at| at == name.as_bytes()))
    }

    /// Whether a recompile finished since `title` last changed.
    pub(crate) fn is_built(&self, title: &Title) -> bool {
        let when = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
        when(&self.mark()).is_some_and(|built| when(&title.path).is_none_or(|changed| changed <= built))
    }

    /// The file a run of the port writes its entries to: the functions it called that it had no
    /// compiled code of. The port overwrites it each run, so each run's are kept in [`Self::entries`].
    pub(crate) fn run_entries(&self) -> PathBuf {
        self.dir.join("run.txt")
    }

    /// The entries of every run of the port since the title was first recompiled.
    pub(crate) fn entries(&self) -> PathBuf {
        self.dir.join("entries.txt")
    }

    /// The code the port's runs found their program load, a record a content: the port names it
    /// after its entries file, and adds to it each run.
    pub(crate) fn loaded(&self) -> PathBuf {
        self.dir.join("run-loaded")
    }

    /// What the port said of its last run's instructions: how many ran compiled.
    fn said(&self) -> PathBuf {
        self.dir.join("last-run.txt")
    }

    /// Keeps what a run of the port left: its entries joined to those of the runs before, and
    /// `said`, its line of how much of it was compiled. A run that was stopped leaves neither.
    pub(crate) fn keep_run(&self, said: Option<&str>) -> Result<()> {
        let run = self.run_entries();
        if let Ok(text) = std::fs::read_to_string(&run) {
            let kept = std::fs::read_to_string(self.entries()).unwrap_or_default();
            let joined = join_entries(&kept, &text);
            std::fs::write(self.entries(), joined).with_context(|| format!("cannot write {}", self.entries().display()))?;
            std::fs::remove_file(&run).with_context(|| format!("cannot remove {}", run.display()))?;
        }
        if let Some(said) = said {
            std::fs::write(self.said(), format!("{said}\n")).with_context(|| format!("cannot write {}", self.said().display()))?;
        }
        Ok(())
    }

    /// What the page says of the port's runs: how much of the last was compiled, and what the
    /// runs found that the next recompile takes. `None` before the first run.
    pub(crate) fn runs(&self) -> Option<String> {
        let said = std::fs::read_to_string(self.said()).ok().map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        let entries = std::fs::read_to_string(self.entries()).map_or(0, |text| text.lines().filter(|l| !l.trim().is_empty()).count());
        let loaded = std::fs::read_dir(self.loaded())
            .map_or(0, |dir| dir.filter_map(Result::ok).filter(|e| e.path().extension().is_some_and(|x| x == "bin")).count());
        let mut parts = Vec::new();
        if let Some(said) = said {
            parts.push(format!("Last run: {said}."));
        }
        if entries + loaded > 0 {
            parts.push(format!("Kept from its runs for Recompile: entries {entries}, programs loaded as they ran {loaded}."));
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    }
}

/// The entries of `kept` and of `run` as one list, an address a line in order: an address in both
/// is called as often as the two say together, and is a `jump` where either says so.
fn join_entries(kept: &str, run: &str) -> String {
    let mut entries = std::collections::BTreeMap::<u32, (u64, bool)>::new();
    for line in kept.lines().chain(run.lines()) {
        let mut words = line.split_whitespace();
        let Some(address) = words.next().and_then(|word| u32::from_str_radix(word, 16).ok()) else { continue };
        let count = words.next().and_then(|word| word.parse::<u64>().ok()).unwrap_or(0);
        let entry = entries.entry(address).or_default();
        entry.0 = entry.0.saturating_add(count);
        entry.1 |= words.next() == Some("jump");
    }
    entries.into_iter().fold(String::new(), |mut out, (address, (count, jump))| {
        let _ = writeln!(out, "{address:08x} {count}{}", if jump { " jump" } else { "" });
        out
    })
}

/// The line a port's run says how much of it ran compiled with, without its `ra: ` and what
/// follows of the crossings: `of 120 instructions, 100 compiled and 20 by the processor (16.7%)`.
pub(crate) fn compiled_line(line: &str) -> Option<&str> {
    let line = line.strip_prefix("ra: ")?;
    (line.starts_with("of ") && line.contains(" compiled and ")).then(|| line.split(';').next().unwrap_or(line).trim_end())
}

/// What a PlayStation disc says of itself.
struct DiscLabel {
    /// It is one of the second console's.
    second: bool,
    serial: Option<String>,
    region: Option<&'static str>,
    volume: Option<String>,
    boot: Option<String>,
    tracks: usize,
    audio: usize,
    length: String,
}

impl DiscLabel {
    /// The label of the disc image at `path`; `None` for a file that is none.
    fn read(path: &Path) -> Option<Self> {
        let extension = path.extension()?.to_string_lossy().to_ascii_lowercase();
        // The extensions a disc goes by; a `.bin` may be a ROM, which holds no file system.
        if !["cue", "chd", "bin", "img", "iso"].contains(&extension.as_str()) {
            return None;
        }
        let disc = Disc::open(path).ok()?;
        let (tracks, sectors) = (disc.tracks().len(), disc.sectors());
        let audio = disc.tracks().iter().filter(|t| t.audio).count();
        let mut iso = Iso::open(Cooked::new(disc)).ok()?;
        let volume = iso.sector(16).and_then(|s| Some(String::from_utf8_lossy(s.get(40..72)?).trim().to_owned()));
        let cnf = iso.file("\\SYSTEM.CNF;1").map(|cnf| String::from_utf8_lossy(&cnf).into_owned()).unwrap_or_default();
        let second = boot_line(&cnf, "BOOT2");
        let (second, boot) = (second.is_some(), second.or_else(|| boot_line(&cnf, "BOOT")));
        let serial = boot.as_deref().and_then(serial);
        let seconds = sectors / 75;
        Some(Self {
            second,
            region: serial.as_deref().and_then(region),
            serial,
            volume: volume.filter(|v| !v.is_empty()),
            boot,
            tracks,
            audio,
            length: format!("{}:{:02}", seconds / 60, seconds % 60),
        })
    }
}

/// The game's name in a disc image's: `A Game (USA) (Disc 1)` is `A Game, disc 1`.
fn disc_name(stem: &str) -> String {
    let stem = stem.replace('_', " ");
    let end = stem.find(['(', '[']).filter(|&at| at > 0).unwrap_or(stem.len());
    let name = stem[..end].trim();
    let lower = stem.to_ascii_lowercase();
    let number = lower.split_once("(disc ").and_then(|(_, rest)| rest.split(')').next());
    number.map_or_else(|| name.to_owned(), |number| format!("{name}, disc {}", number.trim()))
}

/// The path the line `named` of a `SYSTEM.CNF` boots: `BOOT`, or `BOOT2` on the second console's.
fn boot_line(cnf: &str, named: &str) -> Option<String> {
    let (_, value) = cnf.lines().filter_map(|l| l.split_once('=')).find(|(key, _)| key.trim().eq_ignore_ascii_case(named))?;
    value.split_whitespace().next().map(str::to_owned)
}

/// The serial in a boot path: `cdrom:\SLUS_123.45;1` is `SLUS-12345`.
fn serial(boot: &str) -> Option<String> {
    let name = boot.rsplit(['\\', '/', ':']).next()?.split(';').next()?;
    let (letters, digits) = name.split_at_checked(4)?;
    let digits: String = digits.chars().filter(char::is_ascii_digit).collect();
    (letters.chars().all(|c| c.is_ascii_alphabetic()) && digits.len() == 5).then(|| format!("{}-{digits}", letters.to_ascii_uppercase()))
}

/// The region of a serial, by its third letter.
fn region(serial: &str) -> Option<&'static str> {
    match serial.as_bytes().get(2)? {
        b'U' => Some("North America"),
        b'E' => Some("Europe"),
        b'P' => Some("Japan"),
        _ => None,
    }
}

#[cfg(test)]
mod tests;
