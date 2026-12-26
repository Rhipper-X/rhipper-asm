//! `ras port`: a console program as a program of this machine. The image is lifted whole at the
//! machine level (a ROM with the programs it keeps for RAM), the module is written for a
//! compiler (`program.ll`) with the C that ties it to the run (`port.c`), the image's bytes
//! (`image.bin`) and what the run reads of the lift (`tables.bin`), the run's library is put
//! beside them, and clang builds them into an executable that runs the program on its console's
//! machine, as `ras run` does, with the compiled functions in place of their IR and no lift as
//! it starts.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use ra_asm_lift::port::Build;
use ra_asm_pe::Image;

/// The run's library, as cargo builds it beside `ras`.
pub(crate) const LIBRARY: &str = "ra_asm_port.dll";
const IMPORT_LIBRARY: &str = "ra_asm_port.dll.lib";

/// The most parts the module is compiled in.
const PARTS: usize = 24;

pub(crate) struct Options {
    /// The name of the executable, without its extension: the directory's name without one.
    pub name: Option<String>,
    /// Write the sources and build nothing.
    pub no_build: bool,
    pub quiet: bool,
    /// The programs the console loads (a game's executable off its disc) lifted with it.
    pub with: Vec<PathBuf>,
    /// The entries a run found: the functions of those programs nothing in them names.
    pub entries: Option<PathBuf>,
    /// The directory a port's run recorded the code its program loaded into (`--entries`'s
    /// `<stem>-loaded`): each record is one more program of the port.
    pub loaded: Option<PathBuf>,
    /// Write the kernel the ROM keeps in RAM as C, compiled with debug information in place of its IR.
    pub kernel_c: bool,
}

/// Where the run's library is: the directory `RA_PORT_LIBRARY` names, else beside this
/// executable, where the same build of the workspace puts it.
pub(crate) fn library_dir() -> Result<PathBuf> {
    let dir = if let Some(dir) = std::env::var_os("RA_PORT_LIBRARY") {
        PathBuf::from(dir)
    } else {
        let exe = std::env::current_exe().context("cannot tell where ras is")?;
        exe.parent().context("ras has no directory")?.to_path_buf()
    };
    if !dir.join(LIBRARY).is_file() || !dir.join(IMPORT_LIBRARY).is_file() {
        bail!(
            "{LIBRARY} and {IMPORT_LIBRARY} are not beside ras in {}: build them with `cargo build --release -p ra-asm-port`",
            dir.display()
        );
    }
    Ok(dir)
}

/// The functions a ROM built from sources is known to have: the addresses its build left, a line
/// each, in the file of the ROM's name that ends in `.functions`. None of a ROM that is a dump.
fn own_entries(image: &Image) -> Result<Vec<u64>> {
    let Some(path) = image.path.as_ref().map(|path| path.with_extension("functions")).filter(|path| path.is_file()) else {
        return Ok(Vec::new());
    };
    let text = std::fs::read_to_string(&path).with_context(|| format!("cannot read the functions at {}", path.display()))?;
    let address = |line: &str| line.split_whitespace().next().and_then(|word| u64::from_str_radix(word.trim_start_matches("0x"), 16).ok());
    Ok(text.lines().filter_map(address).collect())
}

/// The addresses of a file of entries, a line each, that are functions: not those a run saw a jump
/// through a register come to in the middle of one.
pub(crate) fn functions_of(path: &Path) -> Result<Vec<u64>> {
    let text = std::fs::read_to_string(path).with_context(|| format!("cannot read the entries at {}", path.display()))?;
    let lines = text.lines().map(|line| line.split_whitespace().collect::<Vec<_>>());
    let functions = lines.filter(|words| words.get(2) != Some(&"jump"));
    Ok(functions.filter_map(|words| u64::from_str_radix(words.first()?.trim_start_matches("0x"), 16).ok()).collect())
}

/// Writes the port of `image` into `out` and builds it.
pub(crate) fn port(image: &Image, out: &Path, options: &Options) -> Result<()> {
    if !ra_asm_lift::run::has_machine(image) {
        bail!("the image is no console's program: `ras port` builds a program with its console's machine");
    }
    let level = ra_asm_lift::RaiseLevel::Machine;
    let lift = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    // The programs the console loads that are lifted with it, each with the entries a run found.
    // A line an address; `jump` as its third word where the run saw a jump through a register
    // come to it in the middle of a function.
    let (mut entries, mut continuations) = (Vec::new(), Vec::new());
    if let Some(path) = &options.entries {
        let text = std::fs::read_to_string(path).with_context(|| format!("cannot read the entries at {}", path.display()))?;
        for line in text.lines() {
            let mut words = line.split_whitespace();
            let Some(address) = words.next().and_then(|word| u64::from_str_radix(word, 16).ok()) else { continue };
            entries.push(address);
            if words.nth(1) == Some("jump") {
                continuations.push(address);
            }
        }
    }
    let mut loaded = Vec::new();
    for (n, path) in options.with.iter().enumerate() {
        // A disc image given to `--with` is its boot executable, read off the disc, and the
        // other programs its file system has.
        let mut others = Vec::new();
        let bytes = if crate::disc_boot::is_disc(path) {
            others = crate::disc_boot::programs(path)?;
            others.remove(0).1
        } else {
            std::fs::read(path).with_context(|| format!("cannot read {}", path.display()))?
        };
        loaded.push(ra_asm_lift::Loaded::new(bytes, &format!("loaded-{n}.exe"), &entries, &continuations)?);
        // The programs its other files are, over the same RAM: a run's entries are the first's,
        // and those in the others are in the code it recorded.
        for (name, bytes) in others {
            let file = format!("loaded-{}.exe", name.replace('/', "-"));
            match ra_asm_lift::Loaded::new(bytes, &file, &[], &[]) {
                Ok(program) => {
                    eprintln!("ra: the disc has another program, {name}");
                    loaded.push(program);
                }
                Err(error) => eprintln!("warning: {name} on the disc is left out: {error:#}"),
            }
        }
    }
    // The code a run found its program load, a program a record, each valid while the RAM
    // holds its bytes.
    if let Some(dir) = &options.loaded {
        if !dir.is_dir() {
            bail!("{} is no directory of the code a run loaded", dir.display());
        }
        let records = ra_asm_lift::run::loaded_code::Recorder::read(Vec::new(), dir)
            .with_context(|| format!("cannot read the code a run loaded in {}", dir.display()))?
            .records;
        for record in records {
            let entries: Vec<u64> = record.entries.iter().map(|&at| u64::from(at)).collect();
            let continuations: Vec<u64> = record.continuations.iter().map(|&at| u64::from(at)).collect();
            let name = format!("loaded-{}.exe", loaded.len());
            let program = ra_asm_lift::Loaded::recorded(record.start, &record.bytes, &name, &entries, &continuations)
                .with_context(|| format!("the code a run loaded at {:#010x}", record.start))?;
            loaded.push(program);
        }
    }
    let own = own_entries(image)?;
    let mut whole = ra_asm_lift::Whole::lift_rom_with(image, &own, &loaded, lift, level)?;
    if !options.quiet {
        for w in &whole.warnings {
            eprintln!("warning: {w}");
        }
        crate::run::report_images(&whole);
    }
    std::fs::create_dir_all(out).with_context(|| format!("cannot create {}", out.display()))?;
    let write = |name: &str, bytes: &[u8]| {
        std::fs::write(out.join(name), bytes).with_context(|| format!("cannot write {}", out.join(name).display()))
    };
    // What the run reads of the lift, of the module it interprets: before the module is made
    // ready for the compiler.
    write("tables.bin", &ra_asm_lift::port::tables(&whole.lifted))?;
    let bios = if options.kernel_c {
        let bios = crate::kernel_c::Bios::of(image)?;
        crate::kernel_c::plain(&mut whole.lifted.module, |at| bios.source(at).is_some());
        Some(bios)
    } else {
        None
    };
    ra_asm_lift::port::nativize(&mut whole.lifted.module);
    write("port.c", ra_asm_lift::port::source(&whole.lifted).as_bytes())?;
    // The parts of an earlier build of more of them go.
    for entry in std::fs::read_dir(out)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("program-") && name.ends_with(".ll") {
            std::fs::remove_file(entry.path())?;
        }
    }
    let functions = whole.lifted.functions.len();
    let mut readable = Vec::new();
    if let Some(bios) = &bios {
        write("kernel.h", crate::kernel_c::HEADER.as_bytes())?;
        for (name, source) in crate::kernel_c::take(&mut whole.lifted.module, bios) {
            // Somebody may have worked on the last one: it is kept beside the new one.
            let path = out.join(name);
            if std::fs::read(&path).is_ok_and(|old| old != source.as_bytes()) {
                let kept = path.with_extension("old.c");
                std::fs::rename(&path, &kept).with_context(|| format!("cannot keep the last {name} as {}", kept.display()))?;
                eprintln!("ra: the last {name} is now {}", kept.display());
            }
            write(name, source.as_bytes())?;
            readable.push(name.to_owned());
        }
    }
    let parts = ra_asm_lift::port::split(std::mem::take(&mut whole.lifted.module), PARTS);
    let mut sources = Vec::new();
    for (n, part) in parts.into_iter().enumerate() {
        let name = Build::part(n);
        write(&name, part.to_ll().as_bytes())?;
        sources.push(name);
    }
    sources.push("port.c".to_owned());
    sources.extend(readable.iter().cloned());
    write("image.bin", image.file())?;
    let library = library_dir()?;
    for name in [LIBRARY, IMPORT_LIBRARY] {
        std::fs::copy(library.join(name), out.join(name)).with_context(|| format!("cannot copy {name} into {}", out.display()))?;
    }
    let name =
        options.name.clone().or_else(|| out.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "port".to_owned());
    let exe = format!("{name}.exe");
    let mut command = format!("clang -O2 -std=c23 -Wno-override-module {} {IMPORT_LIBRARY} -o {exe}", sources.join(" "));
    if bios.is_some() {
        // The BIOS's C is for reading and stepping through, and only it is compiled again: all
        // of it, or the sources named.
        let objects: Vec<String> = sources.iter().map(|source| ra_asm_lift::port::object(source)).collect();
        command = format!(
            "cd /d \"%~dp0\"\r\nset sources=%*\r\nif \"%~1\"==\"\" set sources={}\r\n\
             for %%f in (%sources%) do clang -O0 -g -fno-builtin -std=c23 -c %%f -o %%~nf-c.obj || exit /b 1\r\n\
             clang -g {} {IMPORT_LIBRARY} -o {exe}",
            readable.join(" "),
            objects.join(" "),
        );
        // Windows gives a program a debugger starts a heap that checks itself at every use, and
        // the start of a port takes minutes on it.
        let debug = format!("@echo off\r\nset _NO_DEBUG_HEAP=1\r\ncd /d \"%~dp0\"\r\nlldb -o \"b ExceptionHandler\" -- {exe} %*\r\n");
        write("debug.cmd", debug.as_bytes())?;
    }
    write("build.cmd", format!("@echo off\r\n{command}\r\n").as_bytes())?;
    if options.no_build {
        return Ok(());
    }
    if !options.quiet {
        eprintln!("ra: {} functions; building {}", functions, out.join(&exe).display());
    }
    let build = Build {
        dir: out,
        sources,
        libraries: vec![IMPORT_LIBRARY.into()],
        output: exe.clone(),
        dll: false,
        behind: false,
        compiled: &|_| {},
    };
    build.run().with_context(|| {
        format!(
            "clang did not build the port: the command is in {}, and `ras doctor` says what a port needs",
            out.join("build.cmd").display()
        )
    })?;
    if !options.quiet {
        eprintln!("ra: built {}", out.join(&exe).display());
    }
    Ok(())
}
