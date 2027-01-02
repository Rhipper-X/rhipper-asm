//! `ras info` of a `PlayStation 3`'s update package: what it holds, down to the files that are
//! sealed. A sealed file's body is encrypted, and it is listed as what its header says it is.
//! `ras unpack` writes the package as a folder, its sealed system packages opened with the keys
//! in a folder of their owner's: no key is part of this program, its tests or its fixtures.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use ra_asm_format::ps3::module::{LOAD, Module};
use ra_asm_format::ps3::sealed::{self, Key};
use ra_asm_format::ps3::{self, Package};
use serde_json::{Value, json};

/// The bytes of the update package at `path`, if it is one.
pub(crate) fn package(path: &Path) -> Option<Vec<u8>> {
    let mut start = [0; 8];
    std::fs::File::open(path).ok()?.read_exact(&mut start).ok()?;
    (&start == ps3::MAGIC).then(|| std::fs::read(path).ok())?
}

/// One line's worth of a file: its name, its size, and whether it is sealed, an archive or plain.
struct Row<'a> {
    name: String,
    bytes: &'a [u8],
    inside: Option<Vec<Row<'a>>>,
}

impl<'a> Row<'a> {
    fn of(name: String, bytes: &'a [u8]) -> Self {
        let inside = ps3::archive(bytes).map(|files| files.into_iter().map(|(name, bytes)| Row::of(name, bytes)).collect());
        Self { name, bytes, inside }
    }

    fn state(&self) -> String {
        match (ps3::seal(self.bytes), &self.inside) {
            (Some(seal), _) => format!("sealed, {}", seal.name()),
            (None, Some(files)) => format!("archive of {} files", files.len()),
            (None, None) => "plain".to_owned(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "size": self.bytes.len(),
            "sealed": ps3::seal(self.bytes).map(ps3::Seal::name),
            "files": self.inside.as_ref().map(|files| files.iter().map(Row::json).collect::<Vec<_>>()),
        })
    }

    fn print(&self, depth: usize) {
        println!(
            "{:indent$}{:<width$} {:>10}  {}",
            "",
            self.name,
            self.bytes.len(),
            self.state(),
            indent = depth * 2,
            width = 44 - depth * 2
        );
        for file in self.inside.iter().flatten() {
            file.print(depth + 1);
        }
    }

    /// The files under this one that are sealed and those that are not, each with their bytes.
    fn count(&self, sealed: &mut (usize, usize), plain: &mut (usize, usize)) {
        match &self.inside {
            Some(files) => files.iter().for_each(|file| file.count(sealed, plain)),
            None => {
                let to = if ps3::seal(self.bytes).is_some() { sealed } else { plain };
                *to = (to.0 + 1, to.1 + self.bytes.len());
            }
        }
    }
}

/// The owner's keys of a kind of sealed file, from their folder: each `KIND-key-NAME` of 32 bytes
/// that has a `KIND-iv-NAME` of 16 beside it. Nothing else of the folder is read.
pub(crate) fn keys(folder: &Path, kind: &str) -> Result<Vec<Key>> {
    let start = format!("{kind}-key-");
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).with_context(|| format!("the keys' folder {}", folder.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let Some(which) = name.strip_prefix(&start) else { continue };
        let (Ok(key), Ok(iv)) = (std::fs::read(folder.join(&name)), std::fs::read(folder.join(format!("{kind}-iv-{which}")))) else {
            continue;
        };
        if let (Ok(key), Ok(start)) = (key.try_into(), iv.try_into()) {
            all.push(Key { name: name.clone(), key, start });
        }
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(all)
}

/// The owner's keys, by the kind of file each opens.
type Keys = std::collections::HashMap<&'static str, Vec<Key>>;
/// The kinds of keys an unpacking uses: of the system packages, and of each owner of a program.
const KINDS: [&str; 7] = ["pkg", "lv0", "lv1", "lv2", "app", "iso", "ldr"];

/// What an unpacking wrote.
#[derive(Default)]
struct Written {
    files: usize,
    bytes: usize,
    /// The sealed system packages it opened.
    opened: usize,
    /// The sealed programs it wrote as the ELF files they were made from.
    programs: usize,
    /// The authority each of those runs with, which its ELF file does not say: a line each.
    authorities: Vec<String>,
    /// The sealed programs it could not open, each with why.
    kept: Vec<String>,
    /// The files it wrote that are still sealed, by their kind.
    sealed: std::collections::BTreeMap<&'static str, usize>,
}

/// Writes a file of the package under `out`, and in its place what it holds if it is an archive or
/// a sealed system package. A name that would leave the folder is refused.
fn put(out: &Path, name: &str, bytes: &[u8], keys: &Keys, written: &mut Written) -> Result<()> {
    let inside = Path::new(name).components().all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir));
    ensure!(inside && !name.is_empty(), "a file named {name:?} in the package");
    if let Some(files) = ps3::archive(bytes) {
        return files.iter().try_for_each(|(name, bytes)| put(out, name, bytes, keys, written));
    }
    if ps3::seal(bytes) == Some(ps3::Seal::Package) {
        let (sections, _) =
            sealed::open(bytes, keys.get("pkg").map_or(&[], Vec::as_slice)).with_context(|| format!("the sealed package {name}"))?;
        written.opened += 1;
        for (n, section) in sections.iter().enumerate() {
            // A package's own headers are its first sections; an archive among them is its files.
            if let Some(files) = ps3::archive(section) {
                files.iter().try_for_each(|(name, bytes)| put(out, name, bytes, keys, written))?;
            } else if let Some(files) = ps3::core_system(section) {
                files.iter().try_for_each(|(name, bytes)| put(out, &format!("core_os/{name}"), bytes, keys, written))?;
            } else {
                put(out, &format!("packages/{name}.{n}"), section, keys, written)?;
            }
        }
        return Ok(());
    }
    // A sealed program is written as the ELF file it was made from, if its owner has its key.
    let mut plain = None;
    if ps3::seal(bytes) == Some(ps3::Seal::Program) {
        let with = sealed::owner(bytes).ok().and_then(sealed::Owner::keys).and_then(|kind| keys.get(kind));
        match sealed::program(bytes, with.map_or(&[], Vec::as_slice)) {
            Ok((elf, _)) => {
                written.programs += 1;
                if let Ok(authority) = sealed::authority(bytes) {
                    written.authorities.push(format!("{authority:016x} {name}"));
                }
                plain = Some(elf);
            }
            Err(error) => written.kept.push(format!("{name}: {error:#}")),
        }
    }
    if let (None, Some(seal)) = (&plain, ps3::seal(bytes)) {
        *written.sealed.entry(seal.name()).or_default() += 1;
    }
    let bytes = plain.as_deref().unwrap_or(bytes);
    let path = out.join(name);
    std::fs::create_dir_all(path.parent().unwrap_or(out))?;
    std::fs::write(&path, bytes).with_context(|| path.display().to_string())?;
    written.files += 1;
    written.bytes += bytes.len();
    Ok(())
}

/// `ras unpack` of an update package.
pub(crate) fn unpack(path: &Path, keys_folder: &Path, out: &Path) -> Result<()> {
    let bytes = package(path).with_context(|| format!("{} is not an update package", path.display()))?;
    let package = Package::read(&bytes)?;
    let keys: Keys = KINDS.iter().map(|kind| Ok((*kind, keys(keys_folder, kind)?))).collect::<Result<_>>()?;
    ensure!(!keys["pkg"].is_empty(), "no key of a system package (`pkg-key-NAME` with `pkg-iv-NAME`) in {}", keys_folder.display());
    let mut written = Written::default();
    for entry in &package.entries {
        put(out, &entry.shown(), entry.bytes, &keys, &mut written)?;
    }
    if !written.authorities.is_empty() {
        written.authorities.sort_by(|a, b| a[17..].cmp(&b[17..]));
        std::fs::write(out.join(AUTHORITIES), written.authorities.join("\n") + "\n")?;
    }
    println!("{} files, {} bytes in {}", written.files, written.bytes, out.display());
    println!("{} sealed system packages opened", written.opened);
    println!("{} sealed programs written as their ELF files", written.programs);
    written.kept.iter().for_each(|why| println!("kept sealed: {why}"));
    for (kind, count) in &written.sealed {
        println!("{count} files still sealed: {kind}");
    }
    Ok(())
}

/// Where the menu's program is in an unpacked firmware, which tells such a folder.
const MENU: &str = "dev_flash/vsh/module/vsh.self";

/// The list an unpacking writes of its programs' authorities: sixteen digits, a space and the
/// program's path in the folder, a line each.
const AUTHORITIES: &str = "authorities.txt";

/// The authority each program of an unpacked firmware runs with, by its path in the folder.
fn authorities(folder: &Path) -> std::collections::HashMap<String, u64> {
    let list = std::fs::read_to_string(folder.join(AUTHORITIES)).unwrap_or_default();
    list.lines()
        .filter_map(|line| line.split_once(' '))
        .filter_map(|(digits, path)| Some((path.to_owned(), u64::from_str_radix(digits, 16).ok()?)))
        .collect()
}

/// What a run of the firmware is given.
pub(crate) struct Run<'a> {
    /// Where what the console writes is kept; nothing is kept without it.
    pub files: Option<&'a Path>,
    /// Say each call to the kernel on the standard error.
    pub trace: bool,
    /// The frames the run lasts without a window, with the pictures, the sound and the buttons
    /// of such a run; in a window without them.
    pub play: crate::psp::Run<'a>,
}

/// Where the shaders made of a firmware's programs are kept: beside its folder.
fn shader_folder(firmware: &Path) -> std::path::PathBuf {
    let mut name = firmware.file_name().unwrap_or_default().to_owned();
    name.push(".shaders");
    firmware.with_file_name(name)
}

/// Makes the shaders of the programs in a file, or in every file of a folder, ahead of a run.
pub(crate) fn shaders(from: &Path, out: Option<&Path>) -> Result<()> {
    use ra_asm_platform::ps3::ahead::{Made, ahead};
    let out = out.map_or_else(|| shader_folder(from), Path::to_owned);
    let mut files = Vec::new();
    let mut folders = vec![from.to_owned()];
    while let Some(next) = folders.pop() {
        if next.is_dir() {
            for entry in std::fs::read_dir(&next).with_context(|| format!("cannot read {}", next.display()))? {
                folders.push(entry?.path());
            }
        } else {
            files.push(next);
        }
    }
    files.sort();
    let mut all = Made::default();
    for file in &files {
        let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
        let made = ahead(&bytes, &out).with_context(|| format!("cannot write to {}", out.display()))?;
        if made != Made::default() {
            let name = file.strip_prefix(from).unwrap_or(file).display();
            println!(
                "{name}: {} of vertices, {} of pixels, {} there already, {} not made",
                made.vertex, made.pixel, made.kept, made.failed
            );
        }
        all += made;
    }
    println!(
        "{}: {} shaders of vertices' programs and {} of pixels' made, {} there already, {} not made",
        out.display(),
        all.vertex,
        all.pixel,
        all.kept,
        all.failed
    );
    Ok(())
}

/// Runs the system software of an unpacked firmware: its menu, over this program's own kernel.
pub(crate) fn run(folder: &Path, options: &Run) -> Result<()> {
    use ra_asm_platform::ps3::console::Console;
    use ra_asm_platform::ps3::kernel::{Kernel, Places};
    let mut kernel = Kernel::new(Places { firmware: folder.to_owned(), files: options.files.map(Path::to_owned) });
    kernel.trace = options.trace;
    kernel.authorities = authorities(folder);
    // To read what a program does: `RAS_PS3_FOLLOW=thread,from,to`, a thread's id in hex and two
    // times in milliseconds, says each call and return of that thread between them.
    if let Ok(follow) = std::env::var("RAS_PS3_FOLLOW") {
        let parts: Vec<&str> = follow.split(',').collect();
        // A fourth part, an address in hex as a report's places give it, says only when the code
        // there is reached and from where; a thread of zero is every thread.
        if let [thread, from, to, ..] = parts[..] {
            if let Some(only) = parts.get(3) {
                kernel.follow_only = Some(u32::from_str_radix(only.trim_start_matches("0x"), 16).context("the place to follow")?);
            }
            let thread = u32::from_str_radix(thread.trim_start_matches("0x"), 16).context("the thread to follow")?;
            let (from, to): (u64, u64) = (from.parse().context("when to follow from")?, to.parse().context("when to follow to")?);
            kernel.follow = Some((thread, from * 1_000_000, to * 1_000_000));
        }
    }
    if std::env::var_os("RAS_PS3_CENSUS").is_some() {
        kernel.rsx.census = Some(BTreeMap::new());
    }
    // `RAS_PS3_PULL=address,ms` takes the page at an address in hex away at a time, so that the
    // run stops at whatever uses it next.
    if let Ok(pull) = std::env::var("RAS_PS3_PULL") {
        if let Some((at, when)) = pull.split_once(',') {
            if let (Ok(at), Ok(when)) = (u32::from_str_radix(at.trim(), 16), when.trim().parse::<u64>()) {
                kernel.pull = Some((at, when * 1_000_000));
            }
        }
    }
    // The host's graphics processor draws, with Vulkan, when there is one: the shaders made of
    // the console's programs are kept beside the firmware, where `ras shaders` makes them ahead.
    // `RAS_PS3_RENDERER=host` has the host draw instead, pixel by pixel.
    if std::env::var("RAS_PS3_RENDERER").is_ok_and(|renderer| renderer == "host") {
        eprintln!("drawn by the host");
    } else {
        match kernel.rsx.draw.draw_with_vulkan(Some(shader_folder(folder))) {
            Ok(name) => eprintln!("drawn by {name}"),
            Err(why) => eprintln!("drawn by the host: {why}"),
        }
    }
    // `RAS_PS3_SLOW=ms` says each shape that takes that long to draw.
    kernel.rsx.draw.slow = std::env::var("RAS_PS3_SLOW").ok().and_then(|least| least.parse().ok());
    // `RAS_PS3_DRAW_EVERY=n` draws one picture in n, to get through a run sooner.
    kernel.rsx.draw.every = std::env::var("RAS_PS3_DRAW_EVERY").ok().and_then(|every| every.parse().ok()).unwrap_or(0);
    // `RAS_PS3_COMMANDS=from,to` lists the graphics chip's commands between two pictures shown.
    if let Ok(listed) = std::env::var("RAS_PS3_COMMANDS") {
        let parts: Vec<u64> = listed.split(',').filter_map(|part| part.trim().parse().ok()).collect();
        if let [from, to] = parts[..] {
            kernel.rsx.listed = Some((from, to));
        }
    }
    // The console's clock starts at the host's in a window, so that the menu has the day's and
    // the hour's colours, and at the first of 2007 in a run without one, which is then the same
    // run every time. `RAS_PS3_CLOCK=seconds` starts it that many seconds from 1970 in either.
    if let Some(seconds) = std::env::var("RAS_PS3_CLOCK").ok().and_then(|seconds| seconds.trim().parse().ok()) {
        kernel.clock = seconds;
    } else if options.play.frames.is_none() {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        kernel.clock = now.map_or(kernel.clock, |now| now.as_secs());
    }
    // `RAS_PS3_SHAPES=picture` says each shape of one picture as it is drawn: where to, how it is
    // mixed and tested, its first vertices placed, its textures and its pixels' program. With a
    // folder after a comma, the picture each shape is drawn to is written there after it.
    if let Ok(shapes) = std::env::var("RAS_PS3_SHAPES") {
        let (picture, folder) = shapes.split_once(',').map_or((shapes.as_str(), None), |(picture, folder)| (picture, Some(folder)));
        if let Ok(picture) = picture.trim().parse() {
            kernel.rsx.draw.told = Some((picture, folder.map(std::path::PathBuf::from)));
        }
    }
    // `RAS_PS3_LEAVE=from-to,...` leaves shapes out of every picture, by their numbers within it
    // as `RAS_PS3_SHAPES` says them: the first and the one after the last, or one alone.
    if let Ok(left) = std::env::var("RAS_PS3_LEAVE") {
        kernel.rsx.draw.left = left
            .split(',')
            .filter_map(|part| {
                let (from, to) = part.split_once('-').unwrap_or((part, ""));
                let from: u64 = from.trim().parse().ok()?;
                Some((from, to.trim().parse().unwrap_or(from + 1)))
            })
            .collect();
    }
    // The firmware's code runs compiled for the host: what earlier runs and `ras port` compiled
    // is loaded, and what this run meets besides is compiled behind it. The interpreter runs all
    // of it only to debug: under the switches that follow or watch a thread an instruction at a
    // time, and under `RAS_PS3_INTERPRETED`, to hold a compiled run against.
    #[cfg(windows)]
    let (code_told, code_news) = std::sync::mpsc::channel();
    #[cfg(windows)]
    let mut count = None;
    #[cfg(windows)]
    if kernel.follow.is_none() && ["RAS_PS3_INTERPRETED", "RAS_PS3_WATCH"].iter().all(|switch| std::env::var_os(switch).is_none()) {
        let (host, counts) = crate::ps3_host::start(folder, move |news| {
            let _ = code_told.send(news);
        })?;
        kernel.compiler = Some(Box::new(host));
        count = Some(counts);
    }
    kernel.start(&format!("/{}", MENU.replace('\\', "/"))).map_err(anyhow::Error::msg)?;
    // A run in a window has the graphs of its frames and of the console's parts over it, and a
    // bar while code or shaders are compiled. `RAS_PS3_OVERLAY=none` runs without, to see what
    // they cost.
    #[cfg(windows)]
    if options.play.frames.is_none() && !std::env::var("RAS_PS3_OVERLAY").is_ok_and(|overlay| overlay == "none") {
        use ra_asm_port::overlay;
        ra_asm_platform::meter::console(ra_asm_platform::ps3::meters::CONSOLE);
        overlay::start(vec![(code_news, overlay::CODE), (ra_asm_platform::notice::listen(), overlay::SHADERS)])?;
    }
    let mut console = Console::new(kernel);
    let played = crate::psp::play(&mut console, "PlayStation 3", &options.play);
    let Console { mut kernel, stopped, ended, .. } = console;
    if !options.trace {
        eprint!("{}", String::from_utf8_lossy(&kernel.tty));
    }
    match (stopped, ended) {
        (None, None) => {
            played?;
            eprintln!(
                "{} ms: {} frames, {} pictures shown, {} threads in {} processes",
                kernel.time / 1_000_000,
                kernel.rsx.frames,
                kernel.rsx.flips,
                kernel.threads.len(),
                kernel.threads.iter().map(|thread| thread.process).collect::<std::collections::BTreeSet<_>>().len()
            );
            // How much of the run was the host's own code: the interpreter's count is of the
            // instructions no function was there for, or that a function left to it.
            #[cfg(windows)]
            if let Some(count) = &count {
                let (functions, ran) = count.functions();
                eprintln!(
                    "code: {ran} functions ran compiled of {functions}, {} places met with none, {} instructions interpreted of {}",
                    kernel.ran.met, kernel.ran.interpreted, kernel.ran.all
                );
            } else {
                eprintln!("code: all {} instructions interpreted", kernel.ran.all);
            }
            #[cfg(not(windows))]
            eprintln!("code: all {} instructions interpreted", kernel.ran.all);
            eprintln!("the main processor: {:.1} s over its threads' {} turns", kernel.ran.spent.as_secs_f32(), kernel.ran.turns);
            if let Some([put, get, reference]) = kernel.rsx_control() {
                let commands = kernel.rsx.commands;
                eprintln!("the graphics chip: {commands} commands read, written to {put:#x}, read to {get:#x}, asked for {reference:#x}");
            }
            let [placing, drawing, settling] = kernel.rsx.draw.spent.map(|spent| spent.as_secs_f32());
            eprintln!(
                "drawn: {} triangles in {} shapes; {placing:.1} s reading and placing vertices, {drawing:.1} s drawing with that, {settling:.1} s reading pictures back",
                kernel.rsx.draw.triangles, kernel.rsx.draw.shapes
            );
            if let Some(gpu) = &kernel.rsx.draw.gpu {
                eprintln!("shaders: {} made, {} found made", gpu.made, gpu.found);
                let [shaders, pictures, textures, numbers, commands] = gpu.spent.map(|spent| spent.as_secs_f32());
                eprintln!(
                    "the graphics processor's shapes: {shaders:.1} s finding shaders, {pictures:.1} s pictures, {textures:.1} s textures, {numbers:.1} s vertices and numbers, {commands:.1} s commands"
                );
            }
            for what in &kernel.rsx.draw.missing {
                eprintln!("not drawn: {what}");
            }
            // `RAS_PS3_PICTURE` names a file the picture on the display is written to at the end.
            if let (Some(to), Some(picture)) = (std::env::var_os("RAS_PS3_PICTURE"), kernel.rsx_picture()) {
                std::fs::write(to, ra_asm_platform::png::encode(&picture))?;
            }
            if options.trace || std::env::var_os("RAS_PS3_SPUS").is_some() {
                for line in kernel.spu_report() {
                    eprintln!("the other processors: {line}");
                }
            }
            // `RAS_PS3_CENSUS` counts the graphics chip's commands, to see which a program uses.
            if let Some(census) = &kernel.rsx.census {
                let all: Vec<String> = census.iter().map(|(command, times)| format!("{command:#06x}×{times}")).collect();
                eprintln!("the graphics chip's commands: {}", all.join(" "));
            }
            // To read a program's own variables: `RAS_PS3_PEEK=module:offset:offset;...` starts at
            // a module's table of contents and, for each offset, reads the word there and goes
            // on from it; the last place and the words at it are said.
            if let Ok(peeks) = std::env::var("RAS_PS3_PEEK") {
                let first = kernel.threads.first().map_or(0, |thread| thread.process);
                kernel.switch(first);
                for peek in peeks.split(';') {
                    let mut parts = peek.split(':');
                    let name = parts.next().unwrap_or_default();
                    let Some(mut at) = kernel.modules.iter().find(|module| module.name == name).map(|module| module.toc) else {
                        eprintln!("{peek}: no module of that name");
                        continue;
                    };
                    let offsets: Vec<i64> = parts.filter_map(|part| part.parse().ok()).collect();
                    for (n, offset) in offsets.iter().enumerate() {
                        at = (i64::from(at) + offset) as u32;
                        if n + 1 < offsets.len() {
                            at = kernel.memory.u32(at).unwrap_or(0);
                        }
                    }
                    let words: Vec<String> =
                        (0..8).map(|n| kernel.memory.u32(at + n * 4).map_or("-".to_owned(), |word| format!("{word:08x}"))).collect();
                    eprintln!("{peek}: at {at:#x}: {}", words.join(" "));
                }
            }
            if options.trace {
                for thread in &kernel.threads {
                    let at = kernel.place(thread.ppu.pc as u32);
                    eprintln!(
                        "  {:#x} {:?} {:?} at {at}, called from {}",
                        thread.id,
                        thread.name,
                        thread.state,
                        kernel.place(thread.ppu.lr as u32)
                    );
                }
            }
            Ok(())
        }
        (None, Some(code)) => std::process::exit(code as i32),
        (Some(why), _) => {
            let calls: Vec<String> = kernel.counts.iter().map(|(number, times)| format!("{number}×{times}")).collect();
            anyhow::bail!("the run stopped after {} ms: {why}\nthe kernel's calls: {}", kernel.time / 1_000_000, calls.join(" "))
        }
    }
}

/// Whether `folder` is an unpacked firmware of this console.
pub(crate) fn is_firmware(folder: &Path) -> bool {
    folder.join(MENU).is_file()
}

/// The numbers of the calls a program makes into what runs it, by counting in its code each call
/// instruction of a level (`sc`, or `sc 1` for the hypervisor's) with the `li r11, N` before it.
fn calls(module: &Module, bytes: &[u8], level: u32, into: &mut BTreeMap<u32, usize>) {
    let call = 0x4400_0002 | level << 5;
    for segment in module.segments.iter().filter(|segment| segment.kind == LOAD && segment.flags & 1 != 0) {
        let words: Vec<u32> = bytes[segment.offset..segment.offset + segment.file_size]
            .chunks_exact(4)
            .map(|word| u32::from_be_bytes(word.try_into().expect("four bytes")))
            .collect();
        for at in (0..words.len()).filter(|&at| words[at] == call) {
            if let Some(number) = words[at.saturating_sub(6)..at].iter().rev().find(|word| *word >> 16 == 0x3960) {
                *into.entry(number & 0xffff).or_default() += 1;
            }
        }
    }
}

/// The bytes of the file at `path` if it is a program or a module of this console, unsealed: a
/// 64-bit big-endian ELF file for the console's kernel.
pub(crate) fn program(path: &Path) -> Option<Vec<u8>> {
    let mut start = [0; 20];
    std::fs::File::open(path).ok()?.read_exact(&mut start).ok()?;
    (start.starts_with(b"\x7fELF\x02\x02") && start[7] == 0x66 && start[18..20] == [0, 21]).then(|| std::fs::read(path).ok()).flatten()
}

/// Each function a program or a module exports: its library, its number, where its code is, and
/// the kernel's calls its code makes up to its first return.
fn functions(module: &Module, bytes: &[u8]) -> Result<Vec<serde_json::Value>> {
    let linked: Vec<u64> = module.segments.iter().map(|segment| segment.address).collect();
    let memory = module.load(bytes, &linked)?;
    let word =
        |at: u64| memory.at(at).and_then(|bytes| bytes.get(..4)).map(|bytes| u32::from_be_bytes(bytes.try_into().expect("four bytes")));
    let mut all = Vec::new();
    for library in &module.exports {
        for (number, descriptor) in &library.functions {
            let code = word(u64::from(*descriptor));
            let mut calls = Vec::new();
            let mut last = None;
            for n in 0..2000 {
                match code.and_then(|code| word(u64::from(code) + 4 * n)) {
                    None | Some(0x4e80_0020) => break,
                    Some(0x4400_0002) => calls.extend(last),
                    Some(other) if other >> 16 == 0x3960 => last = Some(other & 0xffff),
                    Some(_) => {}
                }
            }
            all.push(json!({ "library": library.name, "number": number, "descriptor": descriptor, "code": code, "calls": calls }));
        }
    }
    Ok(all)
}

/// `ras info` of a program or a module.
pub(crate) fn program_info(path: &Path, bytes: &[u8], as_json: bool) -> Result<()> {
    let module = Module::read(bytes)?;
    let library = |library: &ra_asm_format::ps3::module::Library| {
        json!({
            "name": library.name,
            "attributes": library.attributes,
            "functions": library.functions.len(),
            "variables": library.variables.len(),
        })
    };
    if as_json {
        let info = json!({
            "path": path.display().to_string(),
            "format": if module.relocatable { "ps3-module" } else { "ps3-program" },
            "machine": "ppc64",
            "platform": "ps3",
            "entry": module.entry,
            "name": module.name,
            "toc": module.toc,
            "segments": module.segments.iter().map(|s| json!({
                "kind": s.kind, "flags": s.flags, "address": s.address, "file_size": s.file_size, "size": s.size,
            })).collect::<Vec<_>>(),
            "exports": module.exports.iter().map(library).collect::<Vec<_>>(),
            "imports": module.imports.iter().map(library).collect::<Vec<_>>(),
            "relocations": module.relocations.len(),
            "functions": functions(&module, bytes)?,
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         {}", if module.relocatable { "PS3-MODULE" } else { "PS3-PROGRAM" });
    println!("platform       ps3");
    if let Some(name) = &module.name {
        println!("name           {name}");
    }
    if module.relocatable {
        println!("toc            {:#x}", module.toc);
    } else {
        println!("entry          {:#x}", module.entry);
    }
    for segment in &module.segments {
        let flags: String =
            [(4, 'r'), (2, 'w'), (1, 'x')].iter().map(|(bit, letter)| if segment.flags & bit != 0 { *letter } else { '-' }).collect();
        println!(
            "segment        {:#010x} {flags} at {:#x}, {:#x} bytes of {:#x}",
            segment.kind, segment.address, segment.file_size, segment.size
        );
    }
    let shown = |library: &ra_asm_format::ps3::module::Library| {
        format!("{} ({}, {})", library.name.as_deref().unwrap_or("its own"), library.functions.len(), library.variables.len())
    };
    println!("exports        {}", module.exports.iter().map(shown).collect::<Vec<_>>().join(", "));
    println!("imports        {}", module.imports.iter().map(shown).collect::<Vec<_>>().join(", "));
    println!("relocations    {}", module.relocations.len());
    let linked: Vec<u64> = module.segments.iter().map(|segment| segment.address).collect();
    let found = module.functions(&module.load(bytes, &linked)?, &linked);
    println!(
        "functions      {}: {} exported, {} more with a descriptor, {} only called",
        found.len(),
        found.iter().filter(|function| function.export.is_some()).count(),
        found.iter().filter(|function| function.export.is_none() && function.descriptor.is_some()).count(),
        found.iter().filter(|function| function.descriptor.is_none()).count()
    );
    Ok(())
}

/// `ras info` of an unpacked firmware: its programs and modules, what they export and import, and
/// the calls they make into the kernel and the kernel into the hypervisor.
pub(crate) fn firmware_info(folder: &Path, as_json: bool) -> Result<()> {
    let mut files = Vec::new();
    let mut left = vec![folder.to_path_buf()];
    while let Some(at) = left.pop() {
        for entry in std::fs::read_dir(&at)? {
            let path = entry?.path();
            if path.is_dir() {
                left.push(path);
            } else if matches!(path.extension().and_then(|e| e.to_str()), Some("self" | "sprx")) {
                files.push(path);
            }
        }
    }
    files.sort();
    let (mut programs, mut modules, mut secure, mut others, mut code) = (0, 0, 0, Vec::new(), 0usize);
    let mut exported: BTreeMap<String, usize> = BTreeMap::new();
    let mut imported: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    let (mut kernel, mut hypervisor) = (BTreeMap::new(), BTreeMap::new());
    let mut relocations: BTreeMap<u32, usize> = BTreeMap::new();
    for path in &files {
        let bytes = std::fs::read(path)?;
        let shown = path.strip_prefix(folder).unwrap_or(path).display().to_string().replace('\\', "/");
        // A 32-bit program is one of the secure processor, which this does not read.
        if bytes.starts_with(b"\x7fELF\x01") {
            secure += 1;
            continue;
        }
        let module = match Module::read(&bytes) {
            Ok(module) => module,
            Err(error) => {
                others.push(format!("{shown}: {error:#}"));
                continue;
            }
        };
        if module.relocatable {
            modules += 1;
        } else {
            programs += 1;
        }
        code += module.segments.iter().filter(|s| s.kind == LOAD && s.flags & 1 != 0).map(|s| s.file_size).sum::<usize>();
        for library in &module.exports {
            *exported.entry(library.name.clone().unwrap_or_default()).or_default() += library.functions.len();
        }
        for library in &module.imports {
            imported
                .entry(library.name.clone().unwrap_or_default())
                .or_default()
                .extend(library.functions.iter().map(|(number, _)| number));
        }
        module.relocations.iter().for_each(|r| *relocations.entry(r.kind).or_default() += 1);
        calls(&module, &bytes, 0, &mut kernel);
        calls(&module, &bytes, 1, &mut hypervisor);
    }
    // A library no module of the firmware exports is one the kernel gives.
    let missing: Vec<(&String, usize)> =
        imported.iter().filter(|(name, _)| !exported.contains_key(*name)).map(|(name, all)| (name, all.len())).collect();
    let version = std::fs::read_to_string(folder.join("version.txt")).ok().map(|text| text.trim().to_owned());
    if as_json {
        let info = json!({
            "path": folder.display().to_string(),
            "format": "ps3-firmware",
            "machine": "ppc64",
            "platform": "ps3",
            "ps3_firmware": {
                "version": version,
                "programs": programs,
                "modules": modules,
                "secure_processor_programs": secure,
                "code": code,
                "libraries": exported.len(),
                "kernel_calls": kernel.keys().collect::<Vec<_>>(),
                "hypervisor_calls": hypervisor.keys().collect::<Vec<_>>(),
                "libraries_of_no_module": missing.iter().map(|(name, _)| name).collect::<Vec<_>>(),
                "not_read": others,
            },
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         PS3-FIRMWARE");
    println!("platform       ps3");
    if let Some(version) = version {
        println!("version        {version}");
    }
    println!("programs       {programs}, and {secure} of the secure processor");
    println!("modules        {modules}, {code} bytes of code with the programs'");
    println!("libraries      {} exported, {} functions", exported.len(), exported.values().sum::<usize>());
    println!("imported       {} libraries, {} functions", imported.len(), imported.values().map(BTreeSet::len).sum::<usize>());
    println!("of no module   {}", missing.iter().map(|(name, count)| format!("{name} ({count})")).collect::<Vec<_>>().join(", "));
    let numbers = |all: &BTreeMap<u32, usize>| all.keys().map(u32::to_string).collect::<Vec<_>>().join(" ");
    println!("kernel calls   {} numbers: {}", kernel.len(), numbers(&kernel));
    println!("hypervisor     {} numbers: {}", hypervisor.len(), numbers(&hypervisor));
    println!("relocations    {}", relocations.iter().map(|(kind, count)| format!("kind {kind}: {count}")).collect::<Vec<_>>().join(", "));
    others.iter().for_each(|why| println!("not read       {why}"));
    Ok(())
}

/// `ras info` of an update package.
pub(crate) fn info(path: &Path, bytes: &[u8], as_json: bool) -> Result<()> {
    let package = Package::read(bytes)?;
    let rows: Vec<Row<'_>> = package.entries.iter().map(|entry| Row::of(entry.shown(), entry.bytes)).collect();
    let (mut sealed, mut plain) = ((0, 0), (0, 0));
    rows.iter().for_each(|row| row.count(&mut sealed, &mut plain));
    if as_json {
        let info = json!({
            "path": path.display().to_string(),
            "format": "ps3-update",
            "machine": "ppc64",
            "platform": "ps3",
            "ps3_update": {
                "version": package.version(),
                "build": package.build,
                "sealed": { "files": sealed.0, "bytes": sealed.1 },
                "plain": { "files": plain.0, "bytes": plain.1 },
                "entries": rows.iter().map(Row::json).collect::<Vec<_>>(),
            },
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         PS3-UPDATE");
    println!("platform       ps3");
    if let Some(version) = package.version() {
        println!("version        {version}, build {}", package.build);
    }
    println!("sealed         {} files, {} bytes: `ras unpack` opens them with their owner's keys", sealed.0, sealed.1);
    println!("plain          {} files, {} bytes", plain.0, plain.1);
    println!();
    rows.iter().for_each(|row| row.print(0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_key_with_its_start_beside_it_is_read_of_the_folder() {
        let folder = std::env::temp_dir().join(format!("ras-ps3-keys-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files: [(&str, usize); 7] = [
            ("pkg-key-b", 32),
            ("pkg-iv-b", 16),
            ("pkg-key-a", 32),
            ("pkg-iv-a", 16),
            ("pkg-key-alone", 32),
            ("pkg-priv-a", 21),
            ("app-key-a", 32),
        ];
        for (n, (name, size)) in files.iter().enumerate() {
            std::fs::write(folder.join(name), vec![n as u8; *size]).unwrap();
        }
        std::fs::write(folder.join("pkg-key-short"), [1; 16]).unwrap();
        std::fs::write(folder.join("pkg-iv-short"), [1; 16]).unwrap();
        let read = keys(&folder, "pkg").unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        let names: Vec<&str> = read.iter().map(|key| key.name.as_str()).collect();
        assert_eq!(names, ["pkg-key-a", "pkg-key-b"]);
        assert_eq!((read[0].key, read[0].start), ([2; 32], [3; 16]));
        assert!(keys(&folder, "pkg").is_err(), "a folder that is not there");
    }

    #[test]
    fn a_file_whose_name_leaves_the_folder_is_refused() {
        let out = std::env::temp_dir().join(format!("ras-ps3-out-{}", std::process::id()));
        let mut written = Written::default();
        for name in ["../above", "/rooted", "a/../../b", ""] {
            assert!(put(&out, name, b"bytes", &Keys::new(), &mut written).is_err(), "{name:?}");
        }
        put(&out, "inside/it.txt", b"bytes", &Keys::new(), &mut written).unwrap();
        assert_eq!((written.files, std::fs::read(out.join("inside/it.txt")).unwrap()), (1, b"bytes".to_vec()));
        std::fs::remove_dir_all(&out).unwrap();
    }
}
