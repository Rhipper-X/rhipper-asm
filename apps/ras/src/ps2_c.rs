//! The programs of a `PlayStation 2`'s disc or boot ROM as C, and back: `ras decompile` writes the C
//! of each program of the main processor (and of a ROM's modules for the I/O processor), `ras
//! rebuild` compiles that with the console's own compilers and puts it into a copy of the disc or
//! the ROM. What does not become C, or does not fit, stays the original's machine code.

use std::collections::HashSet;
use std::io::{Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_pe::ps2_pack::{compress, expand};
use ra_asm_pe::ps2_rom::Ps2Rom;
use ra_asm_platform::disc::{Cooked, DATA, Disc};
use ra_asm_platform::iso::Iso;

const EE: &str = include_str!("source/ee.py");
const MODULE: &str = include_str!("source/module.py");
/// The list of the programs, a line each: its folder, what it is and its name in the original.
const LIST: &str = "programs.txt";
const MODULES: &str = "modules";

/// How a program lies in what it came from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Form {
    /// A file of the disc, which may get longer.
    Elf,
    /// Code of the ROM with no header.
    Raw,
    /// Packed inside a small program of the ROM.
    Packed,
}

impl Form {
    const ALL: [(Self, &'static str); 3] = [(Self::Elf, "elf"), (Self::Raw, "raw"), (Self::Packed, "packed")];

    fn name(self) -> &'static str {
        Self::ALL.iter().find(|(form, _)| *form == self).map_or("", |(_, name)| name)
    }
}

struct Program {
    folder: String,
    form: Form,
    name: String,
}

/// A raw program of the ROM: what its start-up code says of it.
struct Layout {
    base: u32,
    /// Where its code ends, from its start.
    code: u32,
    memory_end: u32,
    gp: u32,
}

const JR_RA: u32 = 0x03e0_0008;

fn words(raw: &[u8]) -> Vec<u32> {
    raw.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect()
}

/// The value a `lui` and an `addiu` make.
fn pair(high: u32, low: u32) -> u32 {
    (high << 16).wrapping_add(low as u16 as i16 as u32)
}

/// Reads a program's layout off its start: the SDK's start-up code clears the memory after it and
/// sets the kernel up with the global pointer and with where a finished thread goes, which is
/// in the program. The kernel starts with the processor's vectors instead.
fn layout(raw: &[u8]) -> Option<Layout> {
    let w = words(raw);
    let last = w.iter().rposition(|&w| w == JR_RA)?;
    let code = (last as u32 * 4 + 8).next_multiple_of(16).min(raw.len() as u32);
    // `lui k0`: the vector of a missed translation.
    if w.first()? >> 16 == 0x3c1a {
        return Some(Layout { base: 0x8000_0000, code, memory_end: 0, gp: 0 });
    }
    let made = |high: usize, low: usize| {
        let (high, low) = (*w.get(high)?, *w.get(low)?);
        (high >> 26 == 0x0f && low >> 26 == 0x09 && high >> 16 & 31 == low >> 16 & 31).then(|| pair(high, low))
    };
    let root = made(17, 22)?;
    Some(Layout { base: root & !0xfff, code, memory_end: made(3, 5)?, gp: made(13, 18)? })
}

/// Where the program's bytes are in the ELF [`wrap`] makes.
const BODY: usize = 0x1000;

/// A raw program as an ELF, for what reads one.
fn wrap(raw: &[u8], at: &Layout) -> Vec<u8> {
    const NAMES: &[u8] = b"\0.text\0.data\0.shstrtab\0.bss\0.reginfo\0";
    let named = |name: &[u8]| NAMES.windows(name.len()).position(|w| w == name).unwrap_or(0) as u32;
    let size = raw.len() as u32;
    let strings = BODY + raw.len().next_multiple_of(4);
    let info = (strings + NAMES.len()).next_multiple_of(4);
    let table = info + 24;
    let end = at.memory_end.max(at.base + size);
    let body = BODY as u32;
    let mut rows = vec![
        [0; 10],
        [named(b".text"), 1, 6, at.base, body, at.code, 0, 0, 16, 0],
        [named(b".data"), 1, 3, at.base + at.code, body + at.code, size - at.code, 0, 0, 16, 0],
        [named(b".shstrtab"), 3, 0, 0, strings as u32, NAMES.len() as u32, 0, 0, 1, 0],
    ];
    if end > at.base + size {
        rows.push([named(b".bss"), 8, 3, at.base + size, body + size, end - at.base - size, 0, 0, 16, 0]);
    }
    if at.gp != 0 {
        rows.push([named(b".reginfo"), 0x7000_0006, 0, 0, info as u32, 24, 0, 0, 4, 1]);
    }
    let mut out = vec![0u8; table];
    out[..7].copy_from_slice(b"\x7fELF\x01\x01\x01");
    let mut put = |at: usize, words: &[u32]| {
        for (n, word) in words.iter().enumerate() {
            out[at + 4 * n..][..4].copy_from_slice(&word.to_le_bytes());
        }
    };
    put(16, &[2 | 8 << 16, 1, at.base, 52, table as u32, 0x2092_4001, 52 | 32 << 16, 1 | 40 << 16, rows.len() as u32 | 3 << 16]);
    put(52, &[1, body, at.base, at.base, size, end - at.base, 7, 0x1000]);
    put(info + 20, &[at.gp]);
    out[BODY..BODY + raw.len()].copy_from_slice(raw);
    out[strings..strings + NAMES.len()].copy_from_slice(NAMES);
    out.extend(rows.iter().flatten().flat_map(|word| word.to_le_bytes()));
    out
}

/// Where in a small program of the ROM the packed one is, and what it expands to.
fn packed(file: &[u8]) -> Option<(std::ops::Range<usize>, Vec<u8>)> {
    let image = ra_asm_pe::Image::parse(file.to_vec()).ok()?;
    let data = image.sections.iter().find(|s| s.name == ".data")?;
    let start = data.raw_offset as usize;
    let (inside, used) = expand(file.get(start..start + data.raw_size as usize)?).ok()?;
    Some((start..start + used, inside))
}

/// The main processor's programs of a ROM: those the C can go back into.
fn of_rom(rom: &Ps2Rom) -> Vec<(Program, Vec<u8>)> {
    let mut out = Vec::new();
    for file in &rom.files {
        let bytes = rom.read(file);
        let of = |form| Program { folder: file.name.to_lowercase(), form, name: file.name.clone() };
        if ["KERNEL", "EELOAD"].contains(&file.name.as_str()) {
            out.extend(layout(bytes).map(|at| (of(Form::Raw), wrap(bytes, &at))));
        } else if let Some((_, inside)) = (file.kind == ra_asm_pe::ps2_rom::Kind::Main).then(|| packed(bytes)).flatten() {
            out.extend(layout(&inside).map(|at| (of(Form::Packed), wrap(&inside, &at))));
        }
    }
    out
}

/// The main processor's programs of a disc: the one it boots, and the others it has.
fn of_disc(path: &Path) -> Result<Vec<(Program, Vec<u8>)>> {
    /// More than the console's memory: no program.
    const MOST: u32 = 0x200_0000;
    let disc = Disc::open(path).map_err(anyhow::Error::msg)?;
    let mut iso = Iso::open(Cooked::new(disc)).ok().with_context(|| format!("{} holds no ISO 9660 file system", path.display()))?;
    let mut out: Vec<(Program, Vec<u8>)> = Vec::new();
    for (name, bytes) in iso.files_opening_with(b"\x7fELF", MOST) {
        // One linked for its place, of a MIPS processor.
        if bytes.get(16..20) != Some(&[2, 0, 8, 0]) || out.iter().any(|(_, known)| *known == bytes) {
            continue;
        }
        let name = name.trim_start_matches(['\\', '/']).to_owned();
        let folder = name.split(';').next().unwrap_or(&name).replace(['\\', '/', ' '], "_").to_lowercase();
        out.push((Program { folder, form: Form::Elf, name }, bytes));
    }
    ensure!(!out.is_empty(), "{} has no program of the PlayStation 2", path.display());
    Ok(out)
}

/// Runs a command, and gives what it printed.
fn said(command: &mut Command) -> Result<String> {
    let out = command.stdin(Stdio::null()).output().with_context(|| format!("cannot run {}", command.get_program().display()))?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    if !out.status.success() {
        let errors = String::from_utf8_lossy(&out.stderr);
        let last: Vec<&str> = errors.lines().chain(text.lines()).filter(|l| !l.starts_with("warning")).collect();
        bail!("{}: {}", command.get_program().display(), last[last.len().saturating_sub(12)..].join("\n"));
    }
    Ok(text)
}

/// Writes the C of the programs of the disc or the ROM at `path` into `out`.
pub(crate) fn decompile(path: &Path, out: &Path) -> Result<()> {
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let rom = crate::ps2::rom(path).map(Ps2Rom::parse).transpose()?;
    let programs = match &rom {
        Some(rom) => of_rom(rom),
        None => of_disc(path)?,
    };
    let ras = std::env::current_exe()?;
    for (program, bytes) in &programs {
        let folder = out.join(&program.folder);
        let c = folder.join("c");
        if c.is_dir() {
            std::fs::remove_dir_all(&c).with_context(|| format!("cannot replace {}", c.display()))?;
        }
        std::fs::create_dir_all(&folder)?;
        let elf = folder.join("program.elf");
        std::fs::write(&elf, bytes)?;
        eprintln!("ra: writing the C of {}", program.name);
        said(Command::new(&ras).arg("emit").arg(&elf).arg("--out").arg(&c)).with_context(|| format!("the C of {}", program.name))?;
    }
    if rom.is_some() {
        eprintln!("ra: writing the C of the I/O processor's modules");
        modules(&ras, path, &out.join(MODULES))?;
    }
    let lines: Vec<String> = programs.iter().map(|(p, _)| format!("{} {} {}\n", p.folder, p.form.name(), p.name)).collect();
    std::fs::write(out.join(LIST), lines.concat())?;
    std::fs::write(out.join("ee.py"), EE)?;
    std::fs::write(out.join("module.py"), MODULE)?;
    Ok(())
}

/// Writes the C of a ROM's modules: each taken twice, at two addresses, whose difference is what
/// the loader relocates.
fn modules(ras: &Path, rom: &Path, out: &Path) -> Result<()> {
    std::fs::create_dir_all(out)?;
    let script = out.join("module.py");
    std::fs::write(&script, MODULE)?;
    said(python(&script).arg("take").arg(rom).arg(out))?;
    let mut taken: Vec<PathBuf> = std::fs::read_dir(out)?.map(|entry| Ok(entry?.path())).collect::<Result<_>>()?;
    taken.retain(|path| path.extension().is_some_and(|e| e == "exe"));
    taken.sort();
    let next = std::sync::Mutex::new(taken.into_iter());
    let workers = std::thread::available_parallelism().map_or(4, usize::from).div_ceil(2);
    std::thread::scope(|scope| {
        let run = || -> Result<()> {
            loop {
                let Some(exe) = next.lock().unwrap_or_else(std::sync::PoisonError::into_inner).next() else { return Ok(()) };
                said(Command::new(ras).arg("decompile").arg(&exe).arg("--out").arg(exe.with_extension("")))?;
            }
        };
        let all: Vec<_> = (0..workers).map(|_| scope.spawn(run)).collect();
        all.into_iter().try_for_each(|one| one.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    })?;
    said(python(&script).arg("source").arg(out)).map(|_| ())
}

fn python(script: &Path) -> Command {
    let mut command = Command::new("python");
    command.arg("-B").arg(script);
    if let Some(name) = distribution() {
        command.env("WSL_DISTRO", name);
    }
    command
}

/// The WSL distribution that has the console's compiler, on Windows: the one that is named, or the
/// first that has it.
fn distribution() -> Option<&'static str> {
    static FOUND: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    let find = || {
        if !cfg!(windows) {
            return None;
        }
        if let Ok(name) = std::env::var("WSL_DISTRO") {
            return Some(name);
        }
        let listed = Command::new("wsl").args(["-l", "-q"]).stdin(Stdio::null()).output().ok()?.stdout;
        let wide: Vec<u16> = listed.chunks_exact(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
        let has = |name: &&str| {
            let test = ["-d", name, "--", "test", "-x", "/usr/local/ps2dev/ee/bin/mips64r5900el-ps2-elf-gcc"];
            Command::new("wsl").args(test).stdin(Stdio::null()).output().is_ok_and(|out| out.status.success())
        };
        String::from_utf16_lossy(&wide).lines().map(str::trim).filter(|name| !name.is_empty()).find(has).map(str::to_owned)
    };
    FOUND.get_or_init(find).as_deref()
}

/// The programs `ras decompile` listed in `from`.
fn listed(from: &Path) -> Result<Vec<Program>> {
    let list = from.join(LIST);
    let text = std::fs::read_to_string(&list).with_context(|| format!("cannot read {}: `ras decompile` writes it", list.display()))?;
    text.lines()
        .map(|line| {
            let mut fields = line.splitn(3, ' ');
            let (folder, form, name) = (fields.next(), fields.next(), fields.next());
            let form = form.and_then(|form| Form::ALL.iter().find(|(_, name)| *name == form));
            let (Some(folder), Some((form, _)), Some(name)) = (folder, form, name) else { bail!("{}: `{line}`", list.display()) };
            Ok(Program { folder: folder.to_owned(), form: *form, name: name.to_owned() })
        })
        .collect()
}

/// Compiles a program's C into a new ELF: with `grow`, one that may be that much longer; with
/// `only`, from the functions a file names.
fn build(folder: &Path, grow: usize, only: Option<&Path>) -> Result<Vec<u8>> {
    let new = folder.join("program.new.elf");
    let script = folder.with_file_name("ee.py");
    let mut command = python(&script);
    command.arg("build").args([&folder.join("c"), &folder.join("program.elf"), &new]).args(only).env("EE_GROW", grow.to_string());
    let text = said(&mut command)?;
    if let Some(line) = text.lines().find(|line| line.contains(" functions are C")) {
        eprintln!("ra: {}: {line}", folder.file_name().unwrap_or_default().display());
    }
    std::fs::read(&new).with_context(|| format!("cannot read {}", new.display()))
}

/// The raw program in an ELF of [`wrap`].
fn unwrap(elf: &[u8]) -> Result<&[u8]> {
    let word = |at: usize| Some(u32::from_le_bytes(elf.get(at..at + 4)?.try_into().ok()?) as usize);
    let part = word(56).zip(word(68)).and_then(|(at, size)| elf.get(at..at + size));
    part.context("the new program has no segment")
}

/// Compiles a packed program and packs it into the room the old one had. A function that was moved
/// leaves its place empty and adds its code elsewhere: while it is too much, those that gain
/// least stay as they were.
fn build_packed(folder: &Path, file: &[u8]) -> Result<Vec<u8>> {
    let (room, _) = packed(file).context("it holds no packed program")?;
    let only = folder.join("only.txt");
    let (mut all, mut moved, mut dropped) = (Vec::new(), Vec::new(), 0);
    loop {
        let new = build(folder, 0, (dropped > 0).then_some(only.as_path()))?;
        let packed = compress(unwrap(&new)?);
        if packed.len() <= room.len() {
            let mut out = file.to_vec();
            out[room.clone()].fill(0);
            out[room.start..room.start + packed.len()].copy_from_slice(&packed);
            return Ok(out);
        }
        if dropped == 0 {
            let text = std::fs::read_to_string(folder.join("c/report.json"))?;
            let report: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&text)?;
            all = report.iter().filter(|(_, f)| f["c"] == true).map(|(name, _)| name.clone()).collect();
            moved = report.iter().filter(|(_, f)| f["moved"] == true).map(|(name, f)| (f["size"].as_u64(), name.clone())).collect();
            moved.sort();
        }
        ensure!(dropped < moved.len(), "it does not pack into its place again");
        dropped = (dropped + ((packed.len() - room.len()) / 40).max(4)).min(moved.len());
        let left: HashSet<&String> = moved[..dropped].iter().map(|(_, name)| name).collect();
        let keep: Vec<&str> = all.iter().filter(|name| !left.contains(name)).map(String::as_str).collect();
        std::fs::write(&only, keep.join("\n"))?;
    }
}

/// Builds the C that `ras decompile` wrote into `from` and puts it into a copy of `original`, the
/// disc or the ROM it came from, at `out`.
pub(crate) fn rebuild(from: &Path, original: &Path, out: &Path) -> Result<()> {
    let programs = listed(from)?;
    ensure!(original.canonicalize()? != out.canonicalize().unwrap_or_default(), "{} is the original itself", out.display());
    if let Some(bytes) = crate::ps2::rom(original) {
        return rebuild_rom(from, original, bytes, &programs, out);
    }
    let mut files = Vec::new();
    for program in &programs {
        let folder = from.join(&program.folder);
        let size = std::fs::metadata(folder.join("program.elf"))?.len() as usize;
        let new = build(&folder, (size / 2).clamp(0x1_0000, 0x30_0000), None).with_context(|| program.name.clone())?;
        files.push((program.name.as_str(), new));
    }
    disc_with(original, &files, out)
}

/// Writes the C of the port's disc and ROM into the export at `out`, and the page that says how
/// much of them it is.
pub(crate) fn source(titles: &[PathBuf], port: &Path, out: &Path) -> Result<()> {
    let source = out.join(crate::source::SOURCE);
    if source.is_dir() {
        std::fs::remove_dir_all(&source).with_context(|| format!("cannot replace {}", source.display()))?;
    }
    let mut parts = Vec::new();
    let mut readme = String::from(
        "The C of the PlayStation 2's programs, a folder for each: program.elf is the original, c has\n\
         its functions as C, and c\\console, once it is built, the same as the console's compiler takes it.\n\n\
         To build them back, with ps2dev's compilers in /usr/local/ps2dev and, for the ROM's modules,\n\
         PSn00bSDK in /opt/psn00bsdk (on Windows in WSL), run in this folder:\n\n",
    );
    let built = std::env::temp_dir().join(format!("ras-source-{}", std::process::id()));
    for title in titles {
        let rom = crate::ps2::rom(title).is_some();
        let folder = if rom { "bios" } else { "game" };
        let c = source.join(folder);
        ensure!(!c.exists(), "{} is a second {folder}: an export has the source of one", title.display());
        decompile(title, &c)?;
        // What is used is known once it is built; the result itself is no source.
        let failed = rebuild(&c, title, &built).err();
        std::fs::remove_file(&built).ok();
        if let Some(why) = &failed {
            eprintln!("warning: the C of the {folder} was not built here, so the report cannot say what of it is used: {why:#}");
        }
        let (what, original) = if rom { ("BIOS", "ROM.bin") } else { ("Game", "GAME.iso") };
        for program in listed(&c)? {
            let rows = rows(&c.join(&program.folder))?;
            parts.push(crate::source::Part { name: format!("{what}: {}", program.name), rows, built: failed.is_none(), bios: false });
        }
        if rom {
            let rows = module_rows(&c.join(MODULES))?;
            parts.push(crate::source::Part { name: format!("{what}: I/O modules"), rows, built: failed.is_none(), bios: false });
        }
        readme += &format!("    ras rebuild {folder} {original} --out NEW-{original}\n");
    }
    readme += "\nThe first name is your own copy of the original, the second the one to write. What is not C yet\n\
               stays the original's own code.\n";
    std::fs::write(source.join("README.txt"), readme.replace('\n', "\r\n"))?;
    let name = port.file_stem().unwrap_or_default().to_string_lossy();
    std::fs::write(out.join(crate::source::REPORT), crate::source::page(&name, &parts))?;
    Ok(())
}

fn json(path: &Path) -> Result<serde_json::Value> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| path.display().to_string())
}

fn address(text: &str) -> u64 {
    u64::from_str_radix(text.trim_start_matches("0x"), 16).unwrap_or(0)
}

/// What became of each function of a program in `folder`: by its build, or by what was written.
pub(crate) fn rows(folder: &Path) -> Result<Vec<crate::source::Row>> {
    use crate::source::{KEPT, UNUSED, USED};
    let report = folder.join("c/report.json");
    if report.is_file() {
        let report = json(&report)?;
        let functions = report.as_object().context("the report is no table")?;
        let row = |(name, f): (&String, &serde_json::Value)| {
            let why = f["why"].as_str().unwrap_or_default();
            let (state, why) = if f["c"] == true {
                (USED, "")
            } else if ["room", "not asked for", "middle"].iter().any(|word| why.contains(word)) {
                (UNUSED, reason(why))
            } else {
                (KEPT, reason(why))
            };
            let at = address(f["at"].as_str().unwrap_or_default());
            (name.clone(), at, f["size"].as_u64().unwrap_or(0), state, why, f["new"].as_u64().unwrap_or(0))
        };
        return Ok(functions.iter().map(row).collect());
    }
    let functions = json(&folder.join("c/functions.json"))?;
    let row = |f: &serde_json::Value| {
        let at = address(f["addr"].as_str().unwrap_or_default());
        let (state, why) = if f["status"] == "lifted" { (USED, "") } else { (KEPT, reason("the lift")) };
        (f["name"].as_str().unwrap_or_default().to_owned(), at, f["size"].as_u64().unwrap_or(0), state, why, 0)
    };
    Ok(functions.as_array().context("functions.json is no list")?.iter().map(row).collect())
}

/// What became of the functions of a ROM's modules.
pub(crate) fn module_rows(folder: &Path) -> Result<Vec<crate::source::Row>> {
    use crate::source::{KEPT, UNUSED, USED};
    let report = json(&folder.join("report.json")).ok();
    let mut taken: Vec<PathBuf> = std::fs::read_dir(folder)?.map(|entry| Ok(entry?.path())).collect::<Result<_>>()?;
    taken.retain(|path| path.extension().is_some_and(|e| e == "a") && path.is_dir());
    taken.sort();
    let mut out = Vec::new();
    for path in taken {
        let module = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let c = report.as_ref().and_then(|report| report[&module]["c"].as_array());
        let c: Option<HashSet<&str>> = c.map(|names| names.iter().filter_map(serde_json::Value::as_str).collect());
        for line in std::fs::read_to_string(path.join("functions.txt"))?.lines() {
            let words: Vec<&str> = line.splitn(6, ' ').collect();
            let [at, size, name, ..] = words[..] else { continue };
            let why = words.get(5).copied().unwrap_or_default();
            // The entry of another module's function, which the loader fills in, is no function.
            if why.contains("calls another module") {
                continue;
            }
            let is_c = c.as_ref().map_or(why.is_empty(), |c| c.contains(name));
            let (state, why) = match (is_c, why) {
                (true, _) => (USED, ""),
                (false, "") => (UNUSED, reason("no room")),
                (false, why) => (KEPT, reason(why)),
            };
            out.push((format!("{module}: {name}"), address(at), size.parse().unwrap_or(0), state, why, 0));
        }
    }
    Ok(out)
}

/// Why a function is kept, in few words for many reasons.
fn reason(why: &str) -> &'static str {
    let has = |words: &[&str]| words.iter().any(|word| why.contains(word));
    if has(&["any number"]) {
        "Takes any number of arguments, or calls one that does"
    } else if has(&["middle"]) {
        "Other code or a table goes into the middle of it"
    } else if has(&["stack", "$gp", "program ends"]) {
        "Sets up the stack or the program itself"
    } else if has(&["quadword"]) {
        "Passes a 128-bit value in a register"
    } else if has(&["room", "not asked for"]) {
        "Its C is larger, and there is no room for it"
    } else {
        "Works on the processor itself, or cannot be told in C yet"
    }
}

fn rebuild_rom(from: &Path, original: &Path, bytes: Vec<u8>, programs: &[Program], out: &Path) -> Result<()> {
    let script = from.join("module.py");
    let folder = from.join(MODULES);
    let built = said(python(&script).arg("build").arg(&folder)).context("the I/O processor's modules")?;
    if let Some(line) = built.lines().last() {
        eprintln!("ra: {MODULES}: {line}");
    }
    let with_modules = from.join("modules.bin");
    said(python(&script).arg("rom").arg(original).arg(&folder).arg(&with_modules))?;
    let old = Ps2Rom::parse(bytes)?;
    let mut rom = Ps2Rom::parse(std::fs::read(&with_modules)?)?;
    std::fs::remove_file(&with_modules).ok();
    for program in programs {
        let folder = from.join(&program.folder);
        let file = old.files.iter().find(|f| f.name == program.name).with_context(|| format!("the ROM has no {}", program.name))?;
        let file = old.read(file);
        let new = match program.form {
            Form::Packed => build_packed(&folder, file),
            Form::Raw | Form::Elf => build(&folder, 0, None).and_then(|new| Ok(unwrap(&new)?.to_vec())),
        }
        .with_context(|| program.name.clone())?;
        ensure!(new.len() == file.len(), "{} has another size than it had", program.name);
        let place = rom.files.iter().position(|f| f.name == program.name).with_context(|| format!("no {}", program.name))?;
        rom.replace(place, &new)?;
    }
    std::fs::write(out, rom.bytes()).with_context(|| format!("cannot write {}", out.display()))
}

/// Writes the disc at `from` with `files` in the places of its own as an ISO at `out`. One that is
/// longer than it was goes to the end of the disc, and its directory says so.
fn disc_with(from: &Path, files: &[(&str, Vec<u8>)], out: &Path) -> Result<()> {
    const VOLUME: u32 = 16;
    let mut disc = Disc::open(from).map_err(anyhow::Error::msg)?;
    let mut iso = Iso::open(Cooked::new(Disc::open(from).map_err(anyhow::Error::msg)?))
        .ok()
        .with_context(|| format!("{} holds no ISO 9660 file system", from.display()))?;
    let file = std::fs::File::create(out).with_context(|| format!("cannot write {}", out.display()))?;
    let mut file = std::io::BufWriter::with_capacity(1 << 20, file);
    let sectors = disc.sectors();
    for lba in 0..sectors {
        let sector = disc.data(lba).with_context(|| format!("the sector {lba} of {} cannot be read", from.display()))?;
        file.write_all(&sector)?;
    }
    let volume = iso.sector(VOLUME).context("the disc has no volume")?;
    let word = |bytes: &[u8], at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    // The format has its numbers in both orders, one after the other.
    let both = |n: u32| [n.to_le_bytes(), n.to_be_bytes()].concat();
    let mut end = sectors;
    let mut put = |at: u64, bytes: &[u8]| file.seek(SeekFrom::Start(at)).and_then(|_| file.write_all(bytes));
    for (path, bytes) in files {
        let (parent, name) = path.rsplit_once(['\\', '/']).unwrap_or(("", path));
        let (first, size) = iso.locate(path).with_context(|| format!("{path} is not on the disc"))?;
        let root = (word(&volume, 158), word(&volume, 166));
        let (at, length) = if parent.is_empty() { root } else { iso.locate(parent).with_context(|| format!("no {parent}"))? };
        let entry = (0..length.div_ceil(DATA as u32)).find_map(|n| {
            let sector = iso.sector(at + n)?;
            let place = entry(&sector, name)?;
            Some(u64::from(at + n) * DATA as u64 + place as u64)
        });
        let entry = entry.with_context(|| format!("{path} is not in its directory"))?;
        let needs = bytes.len().div_ceil(DATA) as u32;
        let longer = needs > size.div_ceil(DATA as u32);
        let to = if longer { end } else { first };
        end += if longer { needs } else { 0 };
        let mut whole = bytes.clone();
        whole.resize(needs as usize * DATA, 0);
        put(u64::from(to) * DATA as u64, &whole)?;
        put(entry + 2, &[both(to), both(bytes.len() as u32)].concat())?;
    }
    put(u64::from(VOLUME) * DATA as u64 + 80, &both(end))?;
    file.flush()?;
    Ok(())
}

/// Where the entry of the file `name` is in a sector of a directory.
fn entry(sector: &[u8], name: &str) -> Option<usize> {
    let plain = |name: &[u8]| name.split(|&b| b == b';').next().unwrap_or_default().to_ascii_uppercase();
    let mut at = 0;
    while let Some(&size) = sector.get(at).filter(|&&size| size > 33) {
        let end = at + 33 + usize::from(*sector.get(at + 32)?);
        if plain(sector.get(at + 33..end)?) == plain(name.as_bytes()) {
            return Some(at);
        }
        at += usize::from(size);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The start of a program linked for 0x100000, as the SDK's is, and a `jr $ra`.
    fn raw() -> Vec<u8> {
        let mut w = vec![0u32; 64];
        let mut made = |high: usize, low: usize, reg: u32, value: u32| {
            w[high] = 0x3c00_0000 | reg << 16 | (value.wrapping_add(0x8000) >> 16);
            w[low] = 0x2400_0000 | reg << 21 | reg << 16 | value & 0xffff;
        };
        made(2, 4, 2, 0x10_0100);
        made(3, 5, 3, 0x10_8800);
        made(13, 18, 4, 0x10_9ef0);
        made(17, 22, 8, 0x10_00b8);
        w[40] = JR_RA;
        w.iter().flat_map(|w| w.to_le_bytes()).collect()
    }

    #[test]
    fn a_raw_program_says_its_layout_and_comes_back_out_of_its_elf() {
        let raw = raw();
        let at = layout(&raw).unwrap();
        assert_eq!((at.base, at.code, at.memory_end, at.gp), (0x10_0000, 0xb0, 0x10_8800, 0x10_9ef0));
        let elf = wrap(&raw, &at);
        assert_eq!(unwrap(&elf).unwrap(), raw);
        let image = ra_asm_pe::Image::parse(elf).unwrap();
        assert!(image.is_code(0x10_0000) && !image.is_code(0x10_00c0));
    }

    #[test]
    fn the_report_tells_what_did_not_fit_from_what_is_not_c() {
        use crate::source::{KEPT, UNUSED, USED};
        let dir = std::env::temp_dir().join(format!("ras-ps2-rows-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("c")).unwrap();
        std::fs::create_dir_all(dir.join("ONE.a")).unwrap();
        let report = r#"{"a": {"at": "0x00100000", "size": 8, "c": true, "new": 12, "why": null},
                         "b": {"at": "0x00100008", "size": 8, "c": false, "new": null, "why": "it was not asked for"},
                         "c": {"at": "0x00100010", "size": 8, "c": false, "new": null, "why": "it sets $gp"}}"#;
        std::fs::write(dir.join("c/report.json"), report).unwrap();
        let functions = "0x80010000 32 a 4 1\n0x80010020 40 b 4 1\n0x80010048 8 c ? 1 it calls another module\n\
                         0x80010050 12 d ? 1 it sets gp\n";
        std::fs::write(dir.join("ONE.a/functions.txt"), functions).unwrap();
        std::fs::write(dir.join("report.json"), r#"{"ONE": {"c": ["a"], "stay": {"b": "its C is longer"}}}"#).unwrap();
        let states = |rows: Vec<crate::source::Row>| rows.into_iter().map(|row| (row.0, row.3)).collect::<Vec<_>>();
        assert_eq!(states(rows(&dir).unwrap()), [("a".into(), USED), ("b".into(), UNUSED), ("c".into(), KEPT)]);
        let modules = states(module_rows(&dir).unwrap());
        assert_eq!(modules, [("ONE: a".into(), USED), ("ONE: b".into(), UNUSED), ("ONE: d".into(), KEPT)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Runs `script`, which imports `ee.py`, where there is a python.
    fn with_builder(name: &str, script: &str) {
        let dir = std::env::temp_dir().join(format!("ras-ps2-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("ee.py"), EE).unwrap();
        let ran = Command::new("python").args(["-B", "-c", script]).current_dir(&dir).output();
        std::fs::remove_dir_all(&dir).unwrap();
        match ran {
            Ok(ran) => assert!(ran.status.success(), "{}", String::from_utf8_lossy(&ran.stderr)),
            Err(e) => eprintln!("skipped, there is no python: {e}"),
        }
    }

    /// What makes the address of the program's end is found, and what rounds it up: a heap that
    /// started at the old end would lie over the functions the program grew by.
    #[test]
    fn the_end_of_a_program_is_found_where_it_is_rounded_up() {
        let script = "import ee, struct\n\
            class Elf: pass\n\
            code = struct.pack('<6I', 0x3c040012, 0x24843457, 0x3c050012, 0x24a53454, 0x3c060012, 0x24c63464)\n\
            elf = Elf()\n\
            elf.data = bytearray(24) + struct.pack('<I', 0) + bytes(4) + struct.pack('<I', 0x123454)\n\
            elf.segments = [(1, 32, 0x200000, 0, 4, 4)]\n\
            elf.read = lambda at, size: code[at - 0x1000:at - 0x1000 + size]\n\
            pairs, data = ee.names_of(elf, {'f': {'addr': '0x1000', 'size': 24}}, 0x123454)\n\
            assert pairs == [('f', 0x1000, 0x1004, 3), ('f', 0x1008, 0x100c, 0)], pairs\n\
            assert data == [0x200000], data\n";
        with_builder("end", script);
    }

    /// A string is where the program has its text: not in the middle of a function that spells it by
    /// chance, whose place another gets, and rather where an instruction points than where a longer
    /// one ends so.
    #[test]
    fn a_string_is_not_found_inside_a_function() {
        let script = "import ee, struct\n\
            code = struct.pack('<4I', 0x3c040000, 0x24841018, 0x00732500, 0)\n\
            elf = type('Elf', (), {})()\n\
            elf.data = bytearray(code + b'a:%s\\0\\0\\0\\0%s\\0\\0\\0\\0\\0\\0')\n\
            elf.segments = [(1, 0, 0x1000, 0, len(elf.data), len(elf.data))]\n\
            elf.read = lambda at, size: bytes(elf.data[at - 0x1000:at - 0x1000 + size])\n\
            texts = ee.Texts(elf, {'f': {'addr': '0x1000', 'size': 16}})\n\
            assert elf.data.find(b'%s\\0') == 9, elf.data\n\
            assert texts.find(b'%s\\0') == 0x1018, hex(texts.find(b'%s\\0'))\n\
            assert texts.find(b'none\\0') is None\n\
            assert ee.strings('x(\"%s\", \"none\");', texts) == 'x(((uint8_t *)0x1018u), \"none\");'\n";
        with_builder("strings", script);
    }

    /// Who registers a handler keeps the `$gp` of the program that asks, which only machine code can
    /// take; a base of the program's own data is none of it.
    #[test]
    fn a_function_that_keeps_its_callers_gp_is_seen() {
        let script = "import ee, struct\n\
            elf = type('Elf', (), {})()\n\
            def asks(gp, *words):\n\
            \x20   elf.gp, elf.read = gp, lambda at, size: struct.pack(f'<{len(words)}I', *words)\n\
            \x20   return ee.keeps_gp(elf, 0x1000, 4 * len(words))\n\
            move, store, load, back = 0x0380102d, 0xac5c000c, 0x8f820010, 0x03e00008\n\
            assert asks(0, move, back) and asks(0, store, back)\n\
            assert not asks(0, load, back) and not asks(0x2000, move, back)\n";
        with_builder("gp", script);
    }

    /// Who may go by a function's address: the code that calls it or makes its address, and the
    /// words of the data. One nobody else names needs no jump where it was.
    #[test]
    fn who_names_a_function_is_found() {
        let script = "import ee, struct\n\
            words = [0x0c000408, 0, 0x03e00008, 0, 0x3c040000, 0x24841020, 0x03e00008, 0, 0x03e00008, 0, 0x03e00008, 0]\n\
            elf = type('Elf', (), {})()\n\
            elf.data = bytearray(52) + struct.pack('<12I', *words) + struct.pack('<2I', 0x1028, 7)\n\
            struct.pack_into('<I', elf.data, 24, 0x1000)\n\
            elf.segments = [(1, 52, 0x1000, 0, 56, 56)]\n\
            elf.read = lambda at, size: bytes(elf.data[at - 0x1000 + 52:at - 0x1000 + 52 + size])\n\
            address = {'a': 0x1000, 'b': 0x1010, 'c': 0x1020, 'd': 0x1028}\n\
            sizes = {'a': 16, 'b': 16, 'c': 8, 'd': 8}\n\
            functions = {n: {'addr': hex(at), 'size': sizes[n]} for n, at in address.items()}\n\
            by_code, by_all = ee.called(elf, functions, address)\n\
            assert by_code == {'a': {'c'}, 'b': {'c'}, 'c': set(), 'd': set()}, by_code\n\
            assert by_all == {'a', 'd'}, by_all\n";
        with_builder("called", script);
    }

    /// A kept register at the start of the frame is saved there, unless another place has it: then
    /// it is an argument, which a function that takes any number of them looks for there.
    #[test]
    fn a_kept_register_saved_elsewhere_is_an_argument_on_the_stack() {
        let script = "import ee\n\
            assert not ee.passes({0: {16}, 16: {17}, 32: {31}}) and not ee.passes({16: {16}})\n\
            assert ee.passes({0: {17}, 16: {16}, 32: {17}}) and ee.passes({0: {2}}) and ee.passes({0: {0}})\n\
            class Elf: pass\n\
            elf = Elf()\n\
            code = b''.join(w.to_bytes(4, 'little') for w in (0x27bdffd0, 0x7fb10010, 0xffb10000))\n\
            elf.read = lambda at, size: code\n\
            assert ee.stored(elf, 0, 12) == (48, {16: {17}, 0: {17}}), ee.stored(elf, 0, 12)\n";
        with_builder("arguments", script);
    }

    /// A caller that keeps a count in `$t1` over a call of a function that leaves it alone relies on
    /// that function; not where the function changes it, or where the caller sets it again.
    #[test]
    fn a_value_kept_in_a_scratch_register_over_a_call_is_seen() {
        let script = "import ee, struct\n\
            class Elf: pass\n\
            def asks(caller, callee):\n\
            \x20   memory = struct.pack('<16I', *caller, *[0] * (8 - len(caller)), *callee, *[0] * (8 - len(callee)))\n\
            \x20   elf = Elf()\n\
            \x20   elf.read = lambda at, size: memory[at - 0x1000:at - 0x1000 + size]\n\
            \x20   functions = {'f': {'addr': '0x1000', 'size': 32}, 'g': {'addr': '0x1020', 'size': 32}}\n\
            \x20   return ee.relies(elf, 0x1000, 32, ee.changed_by(elf, functions))\n\
            t1, call, reads, back = 0x2409004d, 0x0c000408, 0x01221021, 0x03e00008\n\
            leaves, changes = [back, 0x24820001], [0x24890001, back, 0]\n\
            assert asks([t1, call, 0, reads, back, 0], leaves) == {0x1020}\n\
            assert not asks([t1, call, 0, reads, back, 0], changes)\n\
            assert not asks([t1, call, 0, t1, reads, back, 0], leaves)\n\
            assert not asks([t1, call, 0, back, 0], leaves)\n";
        with_builder("relies", script);
    }

    /// A function that reads `$t9` before it sets it takes a value there, which C cannot hand it;
    /// one that sets it first does not, nor does one that reads an argument.
    #[test]
    fn a_value_taken_in_a_register_without_arguments_is_seen() {
        let script = "import ee, struct\n\
            class Elf: pass\n\
            def asks(*words):\n\
            \x20   memory = struct.pack('<4I', *words, *[0] * (4 - len(words)))\n\
            \x20   elf = Elf()\n\
            \x20   elf.read = lambda at, size: memory[at - 0x1000:at - 0x1000 + size]\n\
            \x20   functions = {'f': {'addr': '0x1000', 'size': 16}}\n\
            \x20   return ee.asks(elf, 0x1000, 16, ee.changed_by(elf, functions))\n\
            loads, sets, back, argument = 0x8f220000, 0x24190010, 0x03e00008, 0x8c820000\n\
            assert asks(loads, back, 0) == 1 << 25\n\
            assert not asks(sets, loads, back, 0)\n\
            assert not asks(argument, back, 0)\n\
            assert not asks(0x68820007, 0x6c820000, back, 0)\n";
        with_builder("asks", script);
    }

    /// A word of the data that lies alone leads into the middle of a function only where code can
    /// begin: past a jump that is always taken and its slot.
    #[test]
    fn a_number_that_looks_like_an_address_leads_nowhere() {
        let script = "import ee, struct\n\
            class Elf: pass\n\
            elf = Elf()\n\
            add, back, branch = 0x24420001, 0x03e00008, 0x10000003\n\
            memory = struct.pack('<8I', add, add, back, add, 0, add, branch, 0)\n\
            elf.read = lambda at, size: memory[at - 0x1000:at - 0x1000 + size]\n\
            assert [n for n in range(1, 9) if ee.begins(elf, 0x1000, 0x1000 + 4 * n)] == [3, 4, 5, 7, 8]\n\
            assert not ee.by_register(elf, 0x1000, 32)\n";
        with_builder("begins", script);
    }

    /// Who loads a quadword into an argument's register hands it on whole, through one that only
    /// calls too; who sets the register to something else on the way does not.
    #[test]
    fn who_passes_a_quadword_in_a_register_is_seen() {
        let script = "import ee, struct\n\
            class Elf: pass\n\
            elf = Elf()\n\
            call = lambda at: 3 << 26 | at >> 2\n\
            back, load, sets = 0x03e00008, 0x78650000, 0x24050001\n\
            code = [[back, 0, 0], [call(0x1000), 0, back], [call(0x1010), load, back], [sets, call(0x1000), back], [load, call(0x1030), back]]\n\
            memory = b''.join(struct.pack('<4I', *words, 0) for words in code)\n\
            elf.read = lambda at, size: memory[at - 0x1000:at - 0x1000 + size]\n\
            functions = {name: {'addr': hex(0x1000 + 16 * n), 'size': 16} for n, name in enumerate(['takes', 'between', 'loads', 'other', 'far'])}\n\
            give = ee.givers(elf, functions)\n\
            assert give(0x1000, 5) == {'between', 'loads'}, give(0x1000, 5)\n\
            assert not give(0x1000, 4)\n";
        with_builder("givers", script);
    }

    /// The upper half of a register a function hands back is a variable of its C; that of an
    /// argument may hold something, and the function stays as it was.
    #[test]
    fn the_upper_half_of_a_kept_register_is_a_variable() {
        let script = "import ee\n\
            kept = ['    uint8_t *p = state + 21;', '    RA_U64(p) = 1;', '    f(RA_U64(state + 21), RA_U64(state + 36));']\n\
            now = ee.upper_halves(kept, 'uint64_t arg0')\n\
            assert len(now) == len(kept) and 'state' not in ''.join(now), now\n\
            assert 'upper_21 = 1;' in now[1] and 'f(upper_21, upper_36);' in now[2], now\n\
            given = ['    f(RA_U64(state + 9), RA_U64(state + 21));']\n\
            assert ee.upper_halves(given, 'uint64_t arg0') == given\n\
            assert 'state' not in ee.upper_halves(given, 'void')[0]\n";
        with_builder("halves", script);
    }

    #[test]
    fn a_directory_s_entry_is_found_by_its_name() {
        let mut sector = Vec::new();
        for name in ["\0", "ONE.ELF;1", "TWO.ELF;1"] {
            let size = (33 + name.len()).next_multiple_of(2);
            let start = sector.len();
            sector.resize(start + size, 0u8);
            sector[start] = size as u8;
            sector[start + 32] = name.len() as u8;
            sector[start + 33..start + 33 + name.len()].copy_from_slice(name.as_bytes());
        }
        sector.resize(DATA, 0);
        assert_eq!(entry(&sector, "two.elf"), Some(34 + 42));
        assert_eq!(entry(&sector, "THREE.ELF;1"), None);
    }
}
