//! Rhipper Asm: the command line over the disassembly core. Each subcommand prints a table for a
//! person, or JSON with `--json` for the workbench and the agents.

mod annotations;
mod bisect;
mod boots;
mod bootstrap;
mod cards;
mod case;
mod diff;
mod disasm;
mod disc_boot;
mod disc_with;
mod doctor;
mod emit;
mod export;
mod functions;
mod java;
mod kernel_c;
mod lift;
mod lockstep;
mod machines;
mod made;
mod mips_object;
mod n64_c;
mod pipeline;
mod plugins;
mod port;
mod preflight;
mod project;
mod ps2;
mod ps2_c;
mod ps3;
mod ps3_back;
mod ps3_c;
mod ps3_check;
#[cfg(windows)]
mod ps3_host;
mod psp;
mod psp_c;
mod real_c;
mod refine;
mod report;
mod retro;
mod run;
mod score;
mod serve;
mod shadow;
mod signatures;
mod smoke;
mod source;
mod stamp;
mod trace;
mod verify;
mod xrefs;

use std::path::{Path, PathBuf};

use anyhow::Context;
use clap::{Parser, Subcommand};

/// The passes thaw, raise and free functions on every thread at once; the system heap takes one
/// lock for each of those allocations, which left a 20-thread pass running on two.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "ras", version = env!("RAS_VERSION"), about = "Rhipper Asm: disassembly to the Rhipper IR")]
struct Options {
    /// Print JSON instead of a table.
    #[arg(long, global = true)]
    json: bool,
    /// Library signatures applied to the image before anything reads it: a signature file, or a
    /// `.lib`, `.a` or `.obj` the signatures are made from on the spot. A match names the
    /// function and keeps its body out of the port. Repeatable.
    #[arg(long, global = true, value_name = "FILE")]
    signatures: Vec<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

/// Loads `pe` and applies the `--signatures` to it.
fn load(pe: &Path, signatures: &[PathBuf]) -> anyhow::Result<ra_asm_pe::Image> {
    // A disc image is the program its `SYSTEM.CNF` boots: the executable is read off the disc.
    let mut image = if disc_boot::is_disc(pe) {
        let (name, bytes) = disc_boot::boot_exe(pe)?;
        ra_asm_pe::Image::parse(bytes).with_context(|| format!("{name} on {} is not an executable this loader reads", pe.display()))?
    } else {
        ra_asm_pe::load(pe)?
    };
    if !signatures.is_empty() {
        signatures::apply_files(&mut image, signatures)?;
    }
    Ok(image)
}

/// What a command keeps of the text it prints, so a reader cuts it without a pipe: the lines that
/// hold one of the `--match` texts, the first `--limit` of them, and a last line that counts the rest.
#[derive(clap::Args, Debug, Clone, Default)]
struct Cut {
    /// Keep only the lines that contain this text, case-insensitive. Repeatable: a line that holds
    /// any of them is kept.
    #[arg(long = "match", value_name = "TEXT")]
    matches: Vec<String>,
    /// Stop after this many lines and print how many were left out.
    #[arg(long, value_name = "N")]
    limit: Option<usize>,
    /// Keep the lines that hold an IR call, with or without a result: one more alternative beside
    /// the `--match` texts. Only `ras lift` sets it, from its `--calls`.
    #[arg(skip)]
    calls: bool,
}

/// Whether an IR line is a call instruction, `call` or `tail call`, after its result's name if any.
fn is_call(line: &str) -> bool {
    let inst = line.trim_start();
    let inst = match inst.split_once(" = ") {
        Some((name, rest)) if name.starts_with('%') && !name.contains(' ') => rest,
        _ => inst,
    };
    inst.starts_with("call ") || inst.starts_with("tail call ")
}

impl Cut {
    /// Writes `text` to stdout through the cut.
    fn print(&self, text: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        let mut out = std::io::stdout().lock();
        if self.matches.is_empty() && self.limit.is_none() && !self.calls {
            return out.write_all(text.as_bytes());
        }
        let needles: Vec<String> = self.matches.iter().map(|m| m.to_lowercase()).collect();
        let (mut kept, mut left) = (0usize, 0usize);
        for line in text.lines() {
            if !needles.is_empty() || self.calls {
                let lower = line.to_lowercase();
                if !(self.calls && is_call(line) || needles.iter().any(|n| lower.contains(n.as_str()))) {
                    continue;
                }
            }
            if self.limit.is_some_and(|limit| kept >= limit) {
                left += 1;
                continue;
            }
            writeln!(out, "{line}")?;
            kept += 1;
        }
        if left > 0 {
            writeln!(out, "... {left} more lines left out by --limit")?;
        }
        Ok(())
    }
}

#[derive(Subcommand)]
enum Command {
    /// The headers of a PE image: machine, subsystem, base, entry point, and the directories present.
    Info { pe: PathBuf },
    /// The section table.
    Sections { pe: PathBuf },
    /// Every import, with its IAT slot.
    Imports { pe: PathBuf },
    /// Every export.
    Exports { pe: PathBuf },
    /// Every base relocation.
    Relocs { pe: PathBuf },
    /// The debug directory and the PDB record.
    Debug { pe: PathBuf },
    /// The named functions: from the PDB or the link map of a PE, from the symbol table of an ELF.
    /// With `--data`, the variables the PDB names instead, with their sizes.
    Symbols {
        pe: PathBuf,
        #[arg(long)]
        data: bool,
    },
    /// The functions of the image. With `--pdata`, the raw exception table entries, or the function
    /// extents of an ELF file's `.eh_frame`.
    Functions {
        pe: PathBuf,
        /// List the exception table entries instead of the functions.
        #[arg(long)]
        pdata: bool,
    },
    /// The blocks of the function at an address, with the edges between them.
    Cfg {
        pe: PathBuf,
        /// `0x140001000`, `140001000` or `F_140001000`.
        address: String,
    },
    /// What each function takes and returns, as the lift infers it. With `--from`, the library
    /// recognition instead: the matches of the signatures of those files (signature files, or
    /// `.lib`/`.a`/`.obj` files to make them from) over the image's functions, and the collisions.
    /// With `--build`, writes the signature store; with `--list`, says what the stores hold and
    /// which files the image's fingerprint picks.
    Signatures {
        /// The image; with `--build` or `--list`, the one whose fingerprint keys the store.
        pe: Option<PathBuf>,
        /// Write the signatures of these libraries into the store, under the toolset of
        /// `--toolset` or of the image's fingerprint, a file per library and machine. Put the
        /// image before the flag: the paths after it are the libraries.
        #[arg(long, num_args = 0.., value_name = "LIB")]
        build: Option<Vec<PathBuf>>,
        /// With `--build`, also the installed MSVC static runtime of every machine, under its
        /// version's toolset key unless `--toolset` gives one.
        #[arg(long, requires = "build")]
        installed: bool,
        /// The toolset key the built files go under: `msvc-14.44`, `mingw`.
        #[arg(long, value_name = "KEY", requires = "build")]
        toolset: Option<String>,
        /// The store to build or list instead of the user's (`RHIPPER_SIGNATURES`, else
        /// `~/.rhipper/signatures`).
        #[arg(long, value_name = "DIR")]
        store: Option<PathBuf>,
        /// The files of the stores, and for the image (or the project's reference) the toolset
        /// key, the files it picks, and the key the installed MSVC runtime would be built under.
        #[arg(long, conflicts_with = "build")]
        list: bool,
        /// With `--list`, the project whose stores (its own and the user's) and reference to list.
        #[arg(long, value_name = "DIR", requires = "list")]
        project: Option<PathBuf>,
        /// A signature file or a library to make signatures from; repeatable.
        #[arg(long, value_name = "FILE")]
        from: Vec<PathBuf>,
        /// Recognize with the C runtime libraries the image's toolset picks (the installed MSVC
        /// runtime for a 14.x one), beside `--from`.
        #[arg(long)]
        runtime: bool,
        /// Write the signatures made from `--from` to this file, in the `ra signatures` text format.
        #[arg(long, value_name = "FILE")]
        write: Option<PathBuf>,
    },
    /// Source out of the image. With `--out`, writes `program.c`, `image.h` and `functions.json` there.
    Emit {
        pe: PathBuf,
        /// The language: `c`; `cpp` for the same source with C++ linkage and `.cpp` files; `rust` for a cargo package.
        #[arg(long, default_value = "c")]
        lang: String,
        #[arg(long)]
        out: Option<PathBuf>,
        #[arg(long)]
        quiet: bool,
        /// The x87 unit: `double` (eight doubles) or `exact` (the 80-bit unit through the runtime's `f80`).
        #[arg(long, default_value = "double")]
        x87: ra_asm_lift::X87Unit,
        /// A function the hand-written sources of the port own, by name or address: written as its declaration, not its body.
        #[arg(long, value_name = "FUNCTION")]
        hand: Vec<String>,
        /// The port project whose annotations (`rhipper/annotations/*.json`) name the functions and give them to the hand-written sources.
        #[arg(long, value_name = "DIR")]
        project: Option<PathBuf>,
        /// Write the open assumptions as checks: a `ra_assume` at each jump table whose index nothing bounds, which stops the port
        /// with the function, what was assumed and the site when it does not hold. A C or C++ translation only.
        #[arg(long)]
        checked: bool,
        /// Translate only this function and the functions it calls, directly or not: a slice of a large program that builds by
        /// itself. Repeatable; by address.
        #[arg(long, value_name = "ADDRESS")]
        only: Vec<String>,
        /// A DLL the program imports, ported with it as one: the program's calls of its exports reach the lifted functions and
        /// the port loads no DLL for them. Repeatable.
        #[arg(long, value_name = "IMAGE")]
        with: Vec<PathBuf>,
        /// Print the seconds of each stage on stderr, a line each: the analysis, the lift, each step of the raise, the names,
        /// the translation's parts, the evidence, the formatting, the writing and the regeneration. `RA_STEP_TIMES` set does too.
        #[arg(long)]
        times: bool,
        /// The entries of functions a run found, a line an address in hexadecimal (what `--entries` of a console's port
        /// writes): those in the image's code are functions of it, though nothing in the image names them.
        #[arg(long, value_name = "FILE")]
        entries: Option<PathBuf>,
        /// The code a run of the program loaded into RAM (the directory beside its `--entries` file): each record is written as
        /// source of its own under `<out>/loaded/<address>-<hash>`, its calls into the program by the program's function names.
        #[arg(long, value_name = "DIR")]
        loaded: Option<PathBuf>,
        /// Stop the raise once this many seconds have passed since the command began, naming the function and the step it was
        /// at, and exit non-zero.
        #[arg(long, value_name = "SECONDS")]
        deadline: Option<u64>,
    },
    /// The IR of every function. With `--out`, writes `program.ll`, `image.bin` and `image.h` there.
    Lift {
        pe: PathBuf,
        /// The directory to write into; without it, the IR goes to stdout.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Print no summary and no warnings.
        #[arg(long)]
        quiet: bool,
        /// How far to raise: `machine` keeps the lifted IR over `%State`, `promoted` turns the
        /// registers and flags into SSA values but keeps the `%State` interface, `abi` applies the
        /// inferred signatures.
        #[arg(long, default_value = "abi")]
        level: ra_asm_lift::RaiseLevel,
        /// Write the data sections as globals and resolve the relocated references to them, so the
        /// IR stands without the image; the default at the `abi` level, as the oracle and the emit
        /// have it. The machine and promoted IR address the mapped image without it.
        #[arg(long)]
        standalone: bool,
        /// Print the coverage report instead of the IR: the instructions the lift does not cover,
        /// the functions by trap count, the imports without a prototype, the unresolved jumps.
        #[arg(long)]
        report: bool,
        /// The x87 unit: `double` (eight doubles) or `exact` (the 80-bit unit through the runtime's `f80`).
        #[arg(long, default_value = "double")]
        x87: ra_asm_lift::X87Unit,
        /// Lift only this function and the functions it calls, directly or not. Repeatable; by address.
        #[arg(long, value_name = "ADDRESS")]
        only: Vec<String>,
        /// Stop the raise once this many seconds have passed since the command began, naming the
        /// function and the step it was at, and exit non-zero.
        #[arg(long, value_name = "SECONDS")]
        deadline: Option<u64>,
        /// Print a line on stderr for each pass of the raise over each function, `raise: <function> <pass> <ms>`, written up
        /// to the pass before it runs: the last line of a raise that hangs names the function and the pass. The passes run one
        /// at a time.
        #[arg(long)]
        timings: bool,
        /// Keep each line that holds a call, void or not, beside the lines `--match` keeps; `--limit` counts them too.
        #[arg(long)]
        calls: bool,
        #[command(flatten)]
        cut: Cut,
    },
    /// A console's program as a program of this machine: the image lifted whole (a ROM with the
    /// programs it keeps for RAM), compiled, and linked with its console's machine. Writes
    /// `program.ll`, `port.c`, `image.bin` and `tables.bin` into `--out`, puts the run's library beside them
    /// and builds the executable with clang; it runs as `ras run` does, its functions compiled.
    /// Of a `PlayStation 3`'s unpacked firmware it compiles, with no `--out`, every function of the
    /// code its runs have loaded into the folder beside it that `ras run` takes them from.
    Port {
        pe: PathBuf,
        #[arg(long)]
        out: Option<PathBuf>,
        /// The executable's name, without its extension: the directory's name without one.
        #[arg(long)]
        name: Option<String>,
        /// Write the sources and build nothing: `build.cmd` there has the command.
        #[arg(long)]
        no_build: bool,
        /// A program the console loads into RAM (a game's executable off its disc), lifted and compiled with the ROM: its
        /// functions run compiled while the RAM holds them. Repeatable.
        #[arg(long, value_name = "IMAGE")]
        with: Vec<PathBuf>,
        /// The entries of functions a run found (what `--entries` of a port writes): the functions of the `--with`
        /// programs nothing in them names.
        #[arg(long, value_name = "FILE")]
        entries: Option<PathBuf>,
        /// The directory of the code a port's run loaded (beside its `--entries` file, `<stem>-loaded`): each record is
        /// one more program of the port, its functions compiled and run while the RAM holds their bytes.
        #[arg(long, value_name = "DIR")]
        loaded: Option<PathBuf>,
        /// Write the kernel the ROM keeps in RAM as C (`kernel.c`) in place of its IR, compiled with debug information:
        /// a debugger stops in its exception handler and steps through its source while the console runs.
        #[arg(long)]
        kernel_c: bool,
        /// A PlayStation 2 ROM: run it this many frames, with the disc of `--with` in the tray, to find its code.
        #[arg(long, default_value_t = 1700)]
        frames: u64,
        /// A PlayStation 2 ROM: hold buttons in that run, from a frame on, as `ras run --pad` does. Repeatable.
        #[arg(long)]
        pad: Vec<String>,
        #[arg(long)]
        quiet: bool,
    },
    /// A Java program: the classes of class files, or of the directories given. By itself, what
    /// each class is: the release that compiled it and its methods. With `--ll`, the IR the lift
    /// makes of them; with `--run`, the `main` of a class run over the interpreter with the
    /// machine's runtime.
    Java {
        /// Class files, and directories of them.
        #[arg(required = true)]
        classes: Vec<PathBuf>,
        /// Write the lifted IR of all the classes to this file.
        #[arg(long, value_name = "FILE")]
        ll: Option<PathBuf>,
        /// Write the classes as C to this file: the lifted IR through the C backend.
        #[arg(long, value_name = "FILE")]
        c: Option<PathBuf>,
        /// The class whose `main` the C program runs: the source gets the function the runtime's
        /// `main` calls (`runtime/jvm.c`, which the program is compiled with). Without it `--c`
        /// writes the classes alone.
        #[arg(long, value_name = "CLASS")]
        main: Option<String>,
        /// Write the port of the program into this directory: `program.c`, the runtime beside it
        /// and `build.cmd`, built with clang into an executable named after the `--main` class.
        #[arg(long, value_name = "DIR", requires = "main")]
        port: Option<PathBuf>,
        /// With `--port`, write the sources and build nothing.
        #[arg(long, requires = "port")]
        no_build: bool,
        /// Run the `main` of this class (`Main`, `pkg.Main` or `pkg/Main`).
        #[arg(long, value_name = "CLASS")]
        run: Option<String>,
        /// An argument of the program's `main`. Repeatable.
        #[arg(long = "arg", value_name = "TEXT")]
        args: Vec<String>,
        /// Stop the run after this many instructions of the IR; zero for no limit.
        #[arg(long, default_value_t = 0)]
        limit: u64,
    },
    /// A program of a machine whose lift stands beside the pipeline, from its ELF file, which
    /// says the machine: RISC-V, PowerPC, SH-4 or the MSP430, under any of the command's names.
    /// By itself, the instructions of its code. With `--ll`, the IR of its lift; with `--run`,
    /// the lifted program run over the interpreter, its exit code the command's; with `--port`,
    /// the program as C beside its runtime, built with clang.
    #[command(visible_aliases = ["ppc", "sh4", "msp430"])]
    Riscv {
        program: PathBuf,
        /// Write the lifted IR to this file.
        #[arg(long, value_name = "FILE")]
        ll: Option<PathBuf>,
        /// Write the port of the program into this directory: `program.c`, the runtime beside it
        /// and `build.cmd`, built with clang into an executable named after the program.
        #[arg(long, value_name = "DIR")]
        port: Option<PathBuf>,
        /// With `--port`, write the sources and build nothing.
        #[arg(long, requires = "port")]
        no_build: bool,
        /// Run the lifted program.
        #[arg(long)]
        run: bool,
        /// Stop the run after this many instructions of the IR; zero for no limit.
        #[arg(long, default_value_t = 0)]
        limit: u64,
    },
    /// Writes a PlayStation disc with another program in the place of the one it boots: a raw image,
    /// and its cue sheet beside it.
    Disc {
        disc: PathBuf,
        /// The program (an executable of the same size) to put on it.
        #[arg(long)]
        program: PathBuf,
        /// The image to write, a `.bin`.
        #[arg(long)]
        out: PathBuf,
    },
    /// Writes the files of a PlayStation 3's update package into a folder: its entries, the members
    /// of its archives, and what its sealed system packages hold, opened with the owner's keys.
    Unpack {
        /// The update package, a `.PUP`.
        package: PathBuf,
        /// The folder of the owner's keys, files named `KIND-key-NAME` and `KIND-iv-NAME`; without
        /// it, the folder `RAS_PS3_KEYS` names. No key is part of this program.
        #[arg(long, env = "RAS_PS3_KEYS")]
        keys: PathBuf,
        /// The folder to write.
        #[arg(long)]
        out: PathBuf,
    },
    /// Makes the shaders of a PlayStation 3 program before it runs: of the vertices' and pixels'
    /// programs in a file, or in every file of a folder, such as an unpacked firmware's. A run
    /// that draws with the host's graphics processor then finds them made.
    Shaders {
        /// The file or the folder to look in.
        from: PathBuf,
        /// The folder the shaders are kept in; without it, the one a run of this firmware reads.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Writes a port as a folder that runs by itself: the program, its library and the disc's data
    /// as files, so that it needs no disc; and with `--source` what it is made from.
    Export {
        /// The port's program, as `ras port` built it.
        port: PathBuf,
        /// The disc whose data goes with it.
        #[arg(long)]
        disc: Option<PathBuf>,
        /// The code the port's runs found, the `-loaded` directory beside its `--entries`, to start
        /// the folder's cache with. The program makes one as it runs otherwise.
        #[arg(long)]
        loaded: Option<PathBuf>,
        /// A PlayStation disc, program or BIOS the port is of: its C goes into the folder with
        /// what builds it, and a page that says how much of it is C. Repeatable.
        #[arg(long)]
        source: Vec<PathBuf>,
        /// The entries the port's runs found: functions nothing in the program names, for its C.
        #[arg(long)]
        entries: Option<PathBuf>,
        /// The folder to write.
        #[arg(long)]
        out: PathBuf,
    },
    /// Whether what was rebuilt still starts as the original does: a PSP firmware's folder or its
    /// flash, a ROM of an older console or a PlayStation's boot ROM, each run from new without a
    /// window for the same frames. Their pictures are compared at the last frame and at each
    /// quarter of the way: the same, close (few pixels of the last differ by much) or different,
    /// with the first compared frame where they part. The exit code is 0 for the same and for close.
    Boots {
        original: PathBuf,
        rebuilt: PathBuf,
        /// The frames to run both for. Without it, what a firmware or a ROM takes to its first
        /// still screen.
        #[arg(long)]
        frames: Option<u64>,
        /// A cartridge's ROM: the ROM in the console beside it.
        #[arg(long)]
        bios: Option<PathBuf>,
        /// Hold buttons in both from a frame on, as `ras run` takes them. None without it.
        #[arg(long)]
        pad: Vec<String>,
        /// Write the last pictures and where they differ here: `original.png`, `rebuilt.png` and
        /// `difference.png`, and the two at the frame where they first part before the end.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// A console's program and the same one with functions rebuilt, on two machines at the same
    /// time: every call with its arguments and every result of one is held against the other's,
    /// and where the two part is told. The exit code is 0 when they never did.
    Shadow {
        original: PathBuf,
        rebuilt: PathBuf,
        /// The functions, a line each: address, size, name, how many arguments, whether it gives
        /// a result.
        #[arg(long)]
        functions: PathBuf,
        /// Where the rebuilt functions are, a line each: name, address.
        #[arg(long)]
        places: PathBuf,
        /// How many frames to run.
        #[arg(long, default_value_t = 700)]
        frames: u64,
        /// The disc in both drives.
        #[arg(long)]
        disc: Option<PathBuf>,
        /// The BIOS ROM that loads the two, when they are programs and no ROMs themselves.
        #[arg(long)]
        bios: Option<PathBuf>,
        /// Buttons held in both, as `ras run` takes them. Repeatable.
        #[arg(long)]
        pad: Vec<String>,
        /// A function that reads a clock, which no two builds find at the same time (`<name>`, or
        /// `<name>:<n>` for its first calls only, where a wait reads the same clock): its result is
        /// made the same in both. Repeatable.
        #[arg(long)]
        same: Vec<String>,
        /// Stop after this many differences of arguments and results.
        #[arg(long, default_value_t = 12)]
        most: usize,
        /// Hold the RAM of the two against each other at this call or return, and end there.
        #[arg(long)]
        ram: Option<u64>,
        /// Hold all the RAM of the two against each other at every call of these functions, which the
        /// program's main loop calls once a round (by commas), and tell who stored what differs.
        #[arg(long)]
        ram_each: Option<String>,
        /// Tell every store to this word of the RAM too (hexadecimal; more than once for more).
        #[arg(long, requires = "ram_each")]
        watch: Vec<String>,
        /// Call a function in both as a pass ends: `<pass>:<function>:<argument>`.
        #[arg(long, requires = "ram_each")]
        call: Vec<String>,
        /// Keep the memory cards of the two in `original` and `rebuilt` here.
        #[arg(long)]
        files: Option<PathBuf>,
        /// Put the frames of the two as pictures into `original` and `rebuilt` here.
        #[arg(long)]
        frame_dir: Option<PathBuf>,
    },
    /// Writes the C of a PlayStation program (its executable, its disc or a BIOS ROM) for the
    /// console's own compiler: ordinary functions, which built again take the old ones' places.
    /// `functions.txt` beside it lists every function, with why it is kept if it is.
    ///
    /// Of a PlayStation 2 disc or boot ROM, or a PSP module (PRX) or a folder of them, the C of
    /// every program it has, for `rebuild`.
    ///
    /// Of a ROM of an 8- or 16-bit console or an older handheld, the C of all of it, for `rebuild`:
    /// its code is found by running it for a minute.
    Decompile {
        pe: PathBuf,
        /// The ROM in the console itself, for a cartridge that needs one.
        #[arg(long)]
        bios: Option<PathBuf>,
        #[arg(long)]
        out: PathBuf,
        /// The entries a run found (what `--entries` of a port writes): functions nothing in the
        /// program names.
        #[arg(long)]
        entries: Option<PathBuf>,
    },
    /// Compiles the C that `decompile` wrote of a PlayStation 2 disc or boot ROM, or of PSP modules,
    /// with the console's own compilers, and writes a copy of the disc (an ISO), the ROM or the
    /// modules that runs it.
    ///
    /// The C of a ROM of an 8- or 16-bit console or an older handheld needs no compiler: each of
    /// its statements is an instruction, and the unchanged C gives the ROM back byte for byte. A
    /// function that no longer fits where it was goes to free room, with a jump where it was.
    Rebuild {
        /// The directory of the C.
        from: PathBuf,
        /// The disc, the ROM, the module or the folder it was made from.
        original: PathBuf,
        #[arg(long)]
        out: PathBuf,
    },
    /// How much of the C that `decompile` wrote into a folder is C that is built in, of any console:
    /// the functions and bytes that are C, those whose C was written but left out, those that are
    /// machine code only, the reasons in a few groups, and the programs or modules with the least C.
    Report {
        /// The directory of the C.
        folder: PathBuf,
    },
    /// What made a folder of C, from its `ras.json`: which version of `ras` and when, whether the
    /// input still is what it was, whether the C was edited since, and when it was last rebuilt.
    /// Fails unless the folder is current: made by this version, from an input that has not
    /// changed. A folder an older build made has no stamp, which is said.
    Status {
        /// The directory of the C.
        folder: PathBuf,
        /// Where the input is now, when it is not where it was.
        #[arg(long)]
        original: Option<PathBuf>,
    },
    /// Makes the C of a program's functions into what somebody would write: values where they are
    /// used, the structures of a file of what is known, a source for each part.
    Refine {
        /// The directory of the C, with its `bios.h`.
        from: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// The structures, variables, functions and sources that are known.
        #[arg(long)]
        known: Option<PathBuf>,
        /// The functions that are not to have everything done to them: `<name> <level>` a line, 0
        /// to 4.
        #[arg(long)]
        levels: Option<PathBuf>,
        /// The image of the program, for the texts its functions name.
        #[arg(long)]
        image: Option<PathBuf>,
    },
    /// The program through the IR interpreter: what it prints goes to stdout, its exit code is
    /// the command's. The lift traps and the faults of the machine stop the run with a message
    /// that names the address.
    Run {
        pe: PathBuf,
        /// The program's arguments.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
        /// How far to raise before running: `machine`, `promoted` or `abi`.
        #[arg(long, default_value = "machine")]
        level: ra_asm_lift::RaiseLevel,
        /// The x87 unit: `double` (eight doubles) or `exact` (the 80-bit unit).
        #[arg(long, default_value = "double")]
        x87: ra_asm_lift::X87Unit,
        /// Name every function entered on stderr.
        #[arg(long)]
        trace: bool,
        /// Stop after this many IR instructions; 0 for no limit. Without it a program stops after
        /// two thousand million, and a console's program, which runs until its window closes or
        /// its last frame, has no limit.
        #[arg(long)]
        limit: Option<u64>,
        /// Print no warnings of the lift.
        #[arg(long)]
        quiet: bool,
        /// A console's program: show no window, and keep going until `--frames` or the program's
        /// own end.
        #[arg(long)]
        headless: bool,
        /// A console's program: end the run after this many frames, headless.
        #[arg(long)]
        frames: Option<u64>,
        /// A console's program: write every frame here as `frame-<n>.png`, headless.
        #[arg(long)]
        frame_dir: Option<PathBuf>,
        /// A console's program, headless: hold buttons from a frame on, as `<frame>:<buttons>` or
        /// `<frame>:<port>:<buttons>`, the buttons joined by `+` (`30:start`, `60:1:up+cross`,
        /// `90:none`). Repeatable.
        #[arg(long)]
        pad: Vec<String>,
        /// A console's program: write the sound of the run here as a WAV file, headless.
        #[arg(long)]
        wav: Option<PathBuf>,
        /// A console's program: the disc in the drive, an ISO image or the directory of its files.
        #[arg(long)]
        disc: Option<PathBuf>,
        /// A PlayStation program: the BIOS ROM of its console. The run starts at the ROM's reset
        /// vector, and the program is entered where the ROM's kernel would enter its shell.
        #[arg(long)]
        bios: Option<PathBuf>,
        /// A console's program: the directory of its other devices' files, a folder per device
        /// (`host`, `mc`). Of a PSP's firmware, where its flash and its memory stick are kept.
        #[arg(long)]
        files: Option<PathBuf>,
        /// Write the facts of the run (the targets of its indirect calls, the functions entered)
        /// as JSON here, for the analysis of the next pass: `build/facts.json` in a project.
        #[arg(long)]
        facts: Option<PathBuf>,
        /// Write the record of the run here: the calls and returns of the program's functions with
        /// their values, as a port emitted with `run.trace` writes its trace, for `ras serve`'s
        /// replay against the port's. A path ending in `.session` takes the run's session instead:
        /// every host call with its arguments, its answer and the memory it wrote.
        #[arg(long)]
        record: Option<PathBuf>,
    },
    /// The instructions at an address: its `.pdata` extent, one run of code, or `length` bytes.
    Disasm {
        pe: PathBuf,
        /// `0x140001000`, `140001000` or `F_140001000`.
        address: Option<String>,
        /// The number of bytes, in hexadecimal.
        length: Option<String>,
        /// The listing of the function that starts at an address, under a line naming it, in the
        /// order given; an address that starts no function is named as such. Repeatable, and a
        /// comma-separated list; instead of the address and length.
        #[arg(long, value_delimiter = ',')]
        at: Vec<String>,
        #[command(flatten)]
        cut: Cut,
    },
    /// Every call or jump to a function, and every pointer to it in the data.
    Callers {
        pe: PathBuf,
        /// `0x140001000`, `140001000` or `F_140001000`.
        address: String,
    },
    /// Every instruction and data pointer that refers into an address range `[lo, hi)`.
    Xrefs {
        pe: PathBuf,
        lo: String,
        /// The first address after the range; `lo + 1` without it.
        hi: Option<String>,
    },
    /// Two builds of a program matched function by function: the changed functions, the most
    /// changed first, and the functions one build has alone.
    Diff {
        old: PathBuf,
        new: PathBuf,
        /// Match by structure alone, the builds' symbols aside.
        #[arg(long)]
        structure: bool,
        /// Print the diff of the raised IR of each changed function.
        #[arg(long)]
        ir: bool,
        /// The lines of context around each change of the IR diff.
        #[arg(long, default_value_t = 3)]
        context: usize,
        /// Compare two sessions of a program instead (the original's and the port's): `equal, N
        /// events` or the first event that differs, with the function that made it on each side.
        #[arg(long, conflicts_with_all = ["structure", "ir"])]
        sessions: bool,
    },
    /// Fetches and builds what the `example.toml` of a directory names: an open source program at a
    /// pinned commit, its reference binary and the `rhipper.json` of a project in `port`, which
    /// `ras pipeline` then ports.
    Bootstrap {
        dir: PathBuf,
        /// Fetch the sources and the data and build nothing.
        #[arg(long)]
        fetch: bool,
    },
    /// The steps from the reference binary to a running port: unpack (of a packed reference),
    /// analyze, lift, emit, build and run, in the project whose `rhipper.json` is in `--project` (the current directory without it).
    Pipeline {
        #[arg(long)]
        project: Option<PathBuf>,
        /// The first step to run; every step after it runs too.
        #[arg(long, conflicts_with = "only")]
        from: Option<String>,
        /// The one step to run.
        #[arg(long)]
        only: Option<String>,
        /// Stop the port after this many seconds and count the run as alive.
        #[arg(long)]
        timeout: Option<u64>,
        /// The build configuration, such as `Debug`, instead of the project's.
        #[arg(long)]
        config: Option<String>,
        /// Run the unpack, analyze, lift and emit steps whatever their stamps say, and delete the build
        /// outputs before the build.
        #[arg(long)]
        rebuild: bool,
        /// Print the wall time and the peak working set of every step, and keep them in
        /// `build/pipeline/status.json`.
        #[arg(long)]
        stats: bool,
    },
    /// The tools a port needs on this machine, each with its version or `missing` and what it is
    /// needed for; fails when a required one is missing. With `--host <exe>`, the imports of a
    /// Windows program instead, each with what answers it off Windows, and fails when one is
    /// missing from the runtime's Win32 layer.
    Doctor {
        /// The language of the port the tools are required for: `c` (also `cpp`) or `rust`.
        #[arg(long, default_value = "c")]
        lang: String,
        /// A Windows program whose imports are checked against the Win32 layer of the runtime.
        #[arg(long)]
        host: Option<PathBuf>,
    },
    /// The plugins `ras` loads: the project's (`rhipper/plugins/<name>/<name>.wasm` under
    /// `--project`) and the user's (`RHIPPER_PLUGINS`), each with what it adds.
    Plugins {
        #[arg(long)]
        project: Option<PathBuf>,
    },
    /// The engine as a service: JSON-RPC over stdio, one request and one response per line, with
    /// the image and its analysis kept in memory. Serves the project of `--project` (the current
    /// directory without it), or a bare image with `--exe`.
    Serve {
        #[arg(long, conflicts_with = "exe")]
        project: Option<PathBuf>,
        #[arg(long)]
        exe: Option<PathBuf>,
    },
    /// The scoreboard of the programs of a directory: a row per program and a total, with the
    /// functions at each level, the traps, the functions whose vectors replay at the machine and
    /// promoted levels, and the gotos and casts per thousand lines of the C; then the lengths of
    /// the pending lists and of the oracles' ignore lists. With `--source`, the lexical half of
    /// the grade of any C tree instead: lines, gotos, casts and labels, each per thousand lines,
    /// over the `.c` and `.h` files under a directory (or one file), so the old pipeline's output
    /// is a baseline. With `--write`, the board of `testdata/bin` (or the directory named) is
    /// `docs/scoreboard.md` too, the committed board a test holds every change to.
    Score {
        /// The directory of programs; `testdata/bin` with `--write`.
        #[arg(conflicts_with = "source", required_unless_present_any = ["source", "write"])]
        dir: Option<PathBuf>,
        /// Write the board to `docs/scoreboard.md` beside the `testdata` the directory lies in.
        #[arg(long, conflicts_with = "source")]
        write: bool,
        /// The directory of C, or one C file.
        #[arg(long, value_name = "DIR")]
        source: Option<PathBuf>,
        /// The time limit of one program, in seconds: a program still running then keeps the
        /// columns it reached.
        #[arg(long, default_value_t = 30)]
        timeout: u64,
        /// The programs measured at once; up to four without it.
        #[arg(long)]
        jobs: Option<usize>,
    },
    /// What a port of an image will get wrong when it runs, read off the lift and the raise before
    /// anything is built: the functions that address memory through a value nothing set (a
    /// parameter the inference dropped), the functions asked for by name with no prototype, the
    /// structures and COM interfaces the host lays out differently, the imports without a
    /// prototype or a name, and the instructions the lift traps on. Takes an image, or the
    /// directory of a project, whose reference binary it reads.
    Preflight { path: PathBuf },
    /// The analysis, the lift and the emit over every executable and library under a directory,
    /// each file in a process of its own with a time limit: the coverage summed, the traps by
    /// mnemonic, the slowest files, and the panics with their backtraces. Fails when a file
    /// panicked or crashed, after the report.
    Smoke {
        dir: PathBuf,
        /// The time limit of one file, in seconds.
        #[arg(long, default_value_t = 60)]
        timeout: u64,
        /// The files run at once.
        #[arg(long, default_value_t = 1)]
        jobs: usize,
        /// The time limit of the whole run, in seconds: a file not started when it is spent is
        /// reported as skipped. No limit without it.
        #[arg(long)]
        budget: Option<u64>,
        /// Run one share of the files, `<n>/<count>`: 1/7 to 7/7 are all of them in seven runs.
        #[arg(long, value_name = "N/COUNT")]
        part: Option<smoke::Part>,
        /// How many directory levels under `dir` to enter: 0 for its own files only; all without it.
        #[arg(long)]
        depth: Option<usize>,
        /// An extension to take, repeatable; without it, exe, dll, sys, ocx, cpl, scr, drv and efi.
        #[arg(long = "ext", value_name = "EXT")]
        extensions: Vec<String>,
        /// Write the report as JSON to this file too.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Print no line per file on stderr.
        #[arg(long)]
        quiet: bool,
        /// Print the census instead of the report: a line per mnemonic the lift traps on, the
        /// most functions affected first, then the boundary (the imports without a prototype,
        /// the structures without an adapter row, the COM interfaces without a row), the most
        /// call sites first, each as a pending list.
        #[arg(long)]
        census: bool,
    },
    /// The backlog as roadmap cards, in the outline `rc import` reads. With `--pending`, a card
    /// per ten lines of each pending list (`PENDING.txt`, `*_PENDING.txt`) at or under the
    /// paths, `testdata` without any: the title is the line, the acceptance the list's replay
    /// with the lines removed, the files the list and the source its kind points at.
    Cards {
        /// Write the cards of the pending lists.
        #[arg(long)]
        pending: bool,
        /// A pending list, or a directory searched for them.
        paths: Vec<PathBuf>,
        /// The milestone the sections go under: printed as the outline's first heading.
        #[arg(long, value_name = "TITLE")]
        milestone: Option<String>,
    },
    /// A function as a step of the raise is handed it, printed as a pass case: the function and
    /// what it references as a module, under a header that names the step and one `call:` for
    /// each vector an interpreted run of the image kept of the function. The text is a file of
    /// `testdata/cases`, which `cargo test -p ra-asm-lift --test cases` runs.
    Case {
        pe: PathBuf,
        /// The function, by name or by address: `fib`, `0x140001000` or `F_140001000`.
        function: String,
        /// The step the case is of, which is handed the function and does not run: one after
        /// `promote` in the raise to the abi level, such as `conditions`.
        #[arg(long, value_name = "STEP")]
        pass: String,
        /// Stop the raise once this many seconds have passed since the command began, naming the
        /// function and the step it was at, and exit non-zero.
        #[arg(long, value_name = "SECONDS")]
        deadline: Option<u64>,
        /// Print a line on stderr for each pass of the raise over each function, `raise: <function> <pass> <ms>`, as `ras lift
        /// --timings` does.
        #[arg(long)]
        timings: bool,
    },
    /// The vectors of the image replayed at the machine, the promoted and the ABI level: a line
    /// per function with the vectors each level replayed or the first difference, and a last line
    /// with the functions verified. The vectors come from one interpreted run of the image, or
    /// from a vector file. Fails when a function differs.
    Verify {
        pe: PathBuf,
        /// Read the vectors from this vector file instead of recording a run.
        #[arg(long, value_name = "FILE")]
        vectors: Option<PathBuf>,
        /// Write the vectors to this vector file, or to `<program>.fv` in this directory:
        /// `--write testdata/vectors/fn` stores a fixture's.
        #[arg(long, value_name = "PATH")]
        write: Option<PathBuf>,
        /// The one function to verify, by name or by address: `fib`, `0x140001000` or `F_140001000`.
        #[arg(long)]
        function: Option<String>,
        /// Merge what the machine level's replay showed into the ledger of this gen directory
        /// (`ledger.txt`): each function's tested blocks and its assumptions, discharged, checked
        /// or open.
        #[arg(long, value_name = "DIR")]
        ledger: Option<PathBuf>,
        /// Add vectors of generated inputs, boundary and seeded random ones, for each function the
        /// vectors do not enter that reads and writes only its arguments, its frame and its result.
        #[arg(long)]
        generate: bool,
        /// Write the vectors as the harness of the port in `--out` instead of replaying them:
        /// `verify.c`, a loader for each vector and a mock for each callee, and the
        /// `runtime/verify.c` it includes. Neither is built.
        #[arg(long, requires = "out")]
        built: bool,
        /// The directory of the port `ras emit --out` wrote, which `--built` writes beside.
        #[arg(long, value_name = "DIR", requires = "built")]
        out: Option<PathBuf>,
    },
    /// The first step of the raise and the first function after it that differ: the vectors of
    /// one interpreted run (or of a vector file) replayed at the machine level, then after each
    /// step of the raise to the ABI level in order, from `promote` on. A line per step until the
    /// first after which a function differs, which names the function, the vector and the
    /// difference with its values, then the case of that function ahead of the step. Fails when
    /// a step differs. `RHIPPER_FAULT_STEP=<step>` breaks a step on purpose.
    Bisect {
        pe: PathBuf,
        /// Read the vectors from this vector file instead of recording a run.
        #[arg(long, value_name = "FILE")]
        vectors: Option<PathBuf>,
        /// The one function to bisect, by name or by address: `fib`, `0x140001000` or `F_140001000`.
        #[arg(long)]
        function: Option<String>,
        /// Write the case to this file, or as `<step>/<program>_<function>.ll` in this directory:
        /// `--write testdata/cases` files it beside the others. Printed without it.
        #[arg(long, value_name = "PATH")]
        write: Option<PathBuf>,
    },
    /// One file of `ras smoke`, in the process it starts for the file.
    #[command(hide = true)]
    SmokeFile { pe: PathBuf },
    /// One program of `ras score`, in the process it starts for the program.
    #[command(hide = true)]
    ScoreFile { pe: PathBuf },
}

fn step(text: Option<String>) -> anyhow::Result<Option<pipeline::Step>> {
    text.map(|t| {
        pipeline::Step::parse(&t).ok_or_else(|| anyhow::anyhow!("no step `{t}`: the steps are unpack, analyze, lift, emit, build, run"))
    })
    .transpose()
}

/// The seconds of `--deadline`, which the message of a passed one names.
static DEADLINE_SECONDS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();

/// Ends the process when the raise is past `--deadline`: the first thread to see it names its
/// function and step and exits, every other one waits for that exit rather than raise on.
fn deadline_passed(function: &str, pass: &str) {
    static STOPPED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if STOPPED.swap(true, std::sync::atomic::Ordering::SeqCst) {
        loop {
            std::thread::park();
        }
    }
    let seconds = DEADLINE_SECONDS.get().copied().unwrap_or_default();
    eprintln!("ras: deadline of {seconds} s passed in {function} at {pass}");
    std::process::exit(1)
}

/// Counts, in the environment, the processes a command has started again in.
const STARTS: &str = "RAS_STARTS";

/// Which start the next one is, when `error` is one that a new process may not meet.
fn next_start(error: &anyhow::Error, starts: u32) -> Option<u32> {
    (error.is::<ra_asm_lift::run::AddressTaken>() && starts < 4).then_some(starts + 1)
}

/// The result of a command that runs the program. Where this process has something at the image's
/// address, nothing has run yet: the same command line does the work in a new process, and its
/// exit code is this one's.
fn or_afresh<T>(result: anyhow::Result<T>) -> anyhow::Result<T> {
    let error = match result {
        Ok(value) => return Ok(value),
        Err(error) => error,
    };
    let starts = std::env::var(STARTS).ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let Some(start) = next_start(&error, starts) else { return Err(error) };
    let status = std::process::Command::new(std::env::current_exe()?)
        .args(std::env::args_os().skip(1))
        .env(STARTS, start.to_string())
        .status()
        .context("cannot start the command again")?;
    std::process::exit(status.code().unwrap_or(1))
}

/// The command line runs on a thread of its own stack: the derived parser of every subcommand and
/// the frame of the dispatch outgrow the main thread's megabyte in a debug build.
fn main() -> anyhow::Result<()> {
    std::thread::Builder::new()
        .name("ras".into())
        .stack_size(64 << 20)
        .spawn(command)
        .context("cannot start the command's thread")?
        .join()
        .map_err(|_| anyhow::anyhow!("the command panicked"))?
}

fn command() -> anyhow::Result<()> {
    let options = Options::parse();
    if let Command::Lift { deadline: Some(seconds), .. }
    | Command::Emit { deadline: Some(seconds), .. }
    | Command::Case { deadline: Some(seconds), .. } = options.command
    {
        let _ = DEADLINE_SECONDS.set(seconds);
        ra_asm_lift::raise::stop_at(std::time::Instant::now() + std::time::Duration::from_secs(seconds), deadline_passed);
    }
    if let Command::Lift { timings: true, .. } | Command::Case { timings: true, .. } = options.command {
        ra_asm_lift::raise::print_pass_timings(true);
    }
    let json = options.json;
    let sigs = &options.signatures;
    match options.command {
        Command::Info { pe } if ps2::rom(&pe).is_some() => ps2::info(&pe, ps2::rom(&pe).unwrap_or_default(), json),
        Command::Info { pe } if ps3::package(&pe).is_some() => ps3::info(&pe, &ps3::package(&pe).unwrap_or_default(), json),
        Command::Info { pe } if ps3::is_firmware(&pe) => ps3::firmware_info(&pe, json),
        Command::Info { pe } if ps3::program(&pe).is_some() => ps3::program_info(&pe, &ps3::program(&pe).unwrap_or_default(), json),
        Command::Info { pe } if let Some(console) = retro::rom(&pe) => retro::info(console, &pe, json),
        Command::Info { pe } if pe.is_dir() => match psp::firmware(&pe) {
            Some(firmware) => psp::info(&firmware?, json),
            None => anyhow::bail!("{} is a folder with no firmware in it", pe.display()),
        },
        Command::Info { pe } => report::info(&load(&pe, sigs)?, json),
        Command::Sections { pe } => report::sections(&load(&pe, sigs)?, json),
        Command::Imports { pe } => report::imports(&load(&pe, sigs)?, json),
        Command::Exports { pe } => report::exports(&load(&pe, sigs)?, json),
        Command::Relocs { pe } => report::relocs(&load(&pe, sigs)?, json),
        Command::Debug { pe } => report::debug(&load(&pe, sigs)?, json),
        Command::Symbols { pe, data: false } => report::symbols(&load(&pe, sigs)?, json),
        Command::Symbols { pe, data: true } => report::data_symbols(&load(&pe, sigs)?, json),
        Command::Functions { pe, pdata: true } => report::functions(&load(&pe, sigs)?, true, json),
        Command::Functions { pe, pdata: false } => functions::functions(&load(&pe, sigs)?, json),
        Command::Cfg { pe, address } => functions::cfg(&load(&pe, sigs)?, disasm::parse_address(&address)?, json),
        Command::Lift { pe, out, quiet, level, standalone, report, x87, only, deadline: _, timings: _, calls, mut cut } => {
            cut.calls = calls;
            let standalone = standalone || level == ra_asm_lift::RaiseLevel::Abi;
            lift::lift(&load(&pe, sigs)?, out.as_deref(), &lift::Options { level, standalone, quiet, report, json, x87, only, cut })
        }
        Command::Signatures { pe, build: Some(libraries), installed, toolset, store, .. } => {
            let image = pe.as_deref().map(ra_asm_pe::load).transpose()?;
            signatures::build(store.as_deref(), &libraries, installed, toolset.as_deref(), image.as_ref(), json)
        }
        Command::Signatures { pe, list: true, store, project, .. } => {
            let (stores, exe) = match project {
                Some(dir) => {
                    let project = project::Project::load(&dir)?;
                    let stores = store.map_or_else(|| project.signature_stores(), |s| vec![s]);
                    (stores, pe.or(Some(project.exe)))
                }
                None => (store.or_else(signatures::user_store).into_iter().collect(), pe),
            };
            let image = exe.as_deref().map(ra_asm_pe::load).transpose()?;
            signatures::list(&stores, image.as_ref(), json)
        }
        Command::Signatures { pe, mut from, runtime, write, .. } if runtime || !from.is_empty() || write.is_some() => {
            let pe = pe.context("a PE image is required")?;
            let mut image = load(&pe, sigs)?;
            if runtime {
                let libraries = ra_asm_analysis::signatures::runtime_for(&image)
                    .with_context(|| format!("no installed runtime libraries fit the toolset {}", ra_asm_pe::Toolset::of(&image).name))?;
                from.extend(libraries);
            }
            signatures::recognize(&mut image, &from, write.as_deref(), json)
        }
        Command::Signatures { pe, .. } => signatures::signatures(&load(&pe.context("a PE image is required")?, sigs)?, json),
        Command::Emit { pe, lang, out, quiet, x87, hand, project, checked, only, with, times, entries, loaded, deadline: _ } => emit::emit(
            &load(&pe, sigs)?,
            &lang,
            out.as_deref(),
            quiet,
            x87,
            &hand,
            project.as_deref(),
            checked,
            &only,
            &with,
            times,
            entries.as_deref(),
            loaded.as_deref(),
        ),
        Command::Java { classes, ll, c, main, port, no_build, run, args, limit } => {
            java::java(&classes, &java::Options { ll, c, main, port, no_build, run, args, limit, json })
        }
        Command::Riscv { program, ll, port, no_build, run, limit } => {
            machines::machine(&program, &machines::Options { ll, port, no_build, run, limit })
        }
        #[cfg(windows)]
        Command::Port { pe, .. } if pe.is_dir() && ps3::is_firmware(&pe) => ps3_host::ahead(&pe),
        Command::Port { pe, out, name, with, frames, pad, .. } if ps2::rom(&pe).is_some() || ps2::is_disc(&pe) => {
            let out = out.context("--out names the folder the port is written to")?;
            anyhow::ensure!(with.len() <= 1, "a PlayStation 2 has one disc in its tray: --with names {}", with.len());
            ps2::port(&pe, with.into_iter().next(), &out, name.as_deref(), frames, &pad)
        }
        Command::Port { pe, out, name, no_build, quiet, with, entries, loaded, kernel_c, frames: _, pad: _ } => {
            let out = out.context("--out names the folder the port is written to")?;
            port::port(&load(&pe, sigs)?, &out, &port::Options { name, no_build, quiet, with, entries, loaded, kernel_c })
        }
        Command::Decompile { pe, out, .. } if ps2::rom(&pe).is_some() || ps2::is_disc(&pe) => {
            ps2_c::decompile(&pe, &out)?;
            stamp::decompiled(&pe, &out)
        }
        Command::Decompile { pe, out, bios, .. } if let Some(console) = retro::rom(&pe) => {
            retro::decompile(console, &pe, bios.as_deref(), &out)?;
            stamp::decompiled(&pe, &out)
        }
        Command::Decompile { pe, out, .. } if psp_c::is(&pe) => {
            psp_c::decompile(&pe, &out)?;
            stamp::decompiled(&pe, &out)
        }
        Command::Decompile { pe, out, .. } if ps3::is_firmware(&pe) || ps3::program(&pe).is_some() => {
            ps3_c::decompile(&pe, &out)?;
            stamp::decompiled(&pe, &out)
        }
        Command::Status { folder, original } => stamp::status(&folder, original.as_deref(), json),
        Command::Report { folder } => made::run(&folder, json),
        Command::Rebuild { from, original, out } => {
            if retro::is_c(&from) {
                retro::rebuild(&from, &original, &out)?;
            } else if ps3_c::is_c(&from) {
                ps3_back::rebuild(&from, &original, &out)?;
            } else if psp_c::is_c(&from) {
                psp_c::rebuild(&from, &original, &out)?;
            } else if n64_c::is_c(&from) {
                n64_c::rebuild(&from, &original, &out)?;
            } else {
                ps2_c::rebuild(&from, &original, &out)?;
            }
            stamp::rebuilt(&from, &original, &out)?;
            println!("{}", out.display());
            Ok(())
        }
        Command::Decompile { pe, out, entries, .. } => {
            let entries = entries.as_deref().map(port::functions_of).transpose()?.unwrap_or_default();
            real_c::decompile(&load(&pe, sigs)?, &out, &entries)?;
            stamp::decompiled(&pe, &out)
        }
        Command::Refine { from, out, known, levels, image } => {
            let read = |path: PathBuf| std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display()));
            refine::refine(&refine::Options { from, out, known: known.map(read).transpose()?, levels, image })
        }
        Command::Export { port, disc, loaded, source, entries, out } => {
            let entries = entries.as_deref().map(port::functions_of).transpose()?.unwrap_or_default();
            let options = export::Options {
                port: &port,
                disc: disc.as_deref(),
                out: &out,
                loaded: loaded.as_deref(),
                source: &source,
                entries: &entries,
            };
            println!("{}", export::export(&options)?.display());
            Ok(())
        }
        Command::Unpack { package, keys, out } => ps3::unpack(&package, &keys, &out),
        Command::Shaders { from, out } => ps3::shaders(&from, out.as_deref()),
        Command::Disc { disc, program, out } => {
            println!("{}", disc_with::write(&disc, &program, &out)?.display());
            Ok(())
        }
        Command::Boots { original, rebuilt, frames, bios, pad, out } => {
            let alike = boots::boots(&boots::Options { original, rebuilt, frames, bios, pads: pad, out, json })?;
            std::process::exit(i32::from(!alike))
        }
        Command::Shadow {
            original,
            rebuilt,
            functions,
            places,
            frames,
            disc,
            bios,
            pad,
            same,
            most,
            ram,
            ram_each,
            watch,
            call,
            files,
            frame_dir,
        } => {
            let alike = shadow::shadow(&shadow::Options {
                original,
                rebuilt,
                functions,
                places,
                frames,
                disc,
                bios,
                pad,
                same,
                most,
                ram,
                ram_each,
                watch,
                call,
                files,
                frame_dir,
            })?;
            std::process::exit(i32::from(!alike))
        }
        Command::Run {
            pe,
            args,
            level,
            x87,
            trace,
            limit,
            quiet,
            headless,
            frames,
            frame_dir,
            pad,
            wav,
            disc,
            bios,
            files,
            facts,
            record,
        } => {
            if ps2::rom(&pe).is_some() || ps2::is_disc(&pe) {
                // Without a window there is nobody to end the run.
                let frames = frames.or_else(|| (headless || frame_dir.is_some()).then_some(600));
                return ps2::run(&pe, ps2::Run { disc, bios, frames, frame_dir, pads: pad });
            }
            if let Some(console) = retro::rom(&pe) {
                let frames = frames.or_else(|| (headless || frame_dir.is_some() || wav.is_some()).then_some(600));
                let options =
                    psp::Run { frames, frame_dir: frame_dir.as_deref(), wav: wav.as_deref(), pads: &pad, files: files.as_deref() };
                return retro::run(console, &pe, bios.as_deref(), &options);
            }
            if pe.is_dir() && psp::firmware(&pe).is_some() {
                let frames = frames.or_else(|| (headless || frame_dir.is_some() || wav.is_some()).then_some(600));
                let options =
                    psp::Run { frames, frame_dir: frame_dir.as_deref(), wav: wav.as_deref(), pads: &pad, files: files.as_deref() };
                return psp::run(&pe, &options);
            }
            if pe.is_dir() && ps3::is_firmware(&pe) {
                let frames = frames.or_else(|| (headless || frame_dir.is_some() || wav.is_some()).then_some(600));
                let play = psp::Run { frames, frame_dir: frame_dir.as_deref(), wav: wav.as_deref(), pads: &pad, files: None };
                return ps3::run(&pe, &ps3::Run { files: files.as_deref(), trace, play });
            }
            let mut image = load(&pe, sigs)?;
            if let Some(bios) = bios {
                anyhow::ensure!(image.psx.is_some(), "--bios is the ROM beside a PlayStation program: {} is none", pe.display());
                let rom = std::fs::read(&bios).with_context(|| format!("cannot read the ROM at {}", bios.display()))?;
                anyhow::ensure!(ra_asm_format::psx::Bios::parse(&rom).is_some(), "{} is no PlayStation BIOS ROM", bios.display());
                image.rom = Some((ra_asm_format::psx::BIOS_RESET, rom));
                image.rom_boots = true;
            }
            let headless = headless || frames.is_some() || frame_dir.is_some() || wav.is_some();
            // A disc image given as the program is also the disc in the drive.
            let disc = disc.or_else(|| disc_boot::is_disc(&pe).then(|| pe.clone()));
            let console = run::console(&image, headless, frames, frame_dir, &pad, disc, files)?;
            let limit = limit.unwrap_or(if console.is_some() { 0 } else { 2_000_000_000 });
            let code = or_afresh(run::run(&image, &run::Options { level, x87, trace, limit, args, quiet, facts, record, console, wav }))?;
            std::process::exit(code)
        }
        Command::Disasm { pe, address, length, at, cut } if !at.is_empty() => {
            anyhow::ensure!(address.is_none() && length.is_none(), "--at takes every address itself: give no address or length beside it");
            let addresses = at.iter().map(|a| disasm::parse_address(a)).collect::<anyhow::Result<Vec<_>>>()?;
            disasm::functions(&load(&pe, sigs)?, &addresses, json, &cut)
        }
        Command::Disasm { pe, address, length, at: _, cut } => {
            let address = disasm::parse_address(&address.context("an address, or --at with one or more")?)?;
            let length = length.as_deref().map(disasm::parse_address).transpose()?;
            disasm::disasm(&load(&pe, sigs)?, address, length, json, &cut)
        }
        Command::Callers { pe, address } => xrefs::callers(&load(&pe, sigs)?, disasm::parse_address(&address)?, json),
        Command::Xrefs { pe, lo, hi } => {
            let lo = disasm::parse_address(&lo)?;
            let hi = hi.as_deref().map(disasm::parse_address).transpose()?;
            xrefs::xrefs(&load(&pe, sigs)?, lo, hi, json)
        }
        Command::Diff { old, new, structure, ir, context, sessions } => {
            if sessions {
                return diff::sessions(&old, &new, json);
            }
            let options = diff::Options { symbols: !structure, ir: ir.then_some(context), json };
            diff::diff(&load(&old, sigs)?, &load(&new, sigs)?, &options)
        }
        Command::Pipeline { project, from, only, timeout, config, rebuild, stats } => {
            let options = pipeline::Options { from: step(from)?, only: step(only)?, timeout, config, rebuild, stats };
            pipeline::run(&pipeline::project_dir(project.as_deref()), &options)
        }
        Command::Bootstrap { dir, fetch } => bootstrap::bootstrap(&dir, fetch),
        Command::Plugins { project } => plugins::list(project.as_deref(), json),
        Command::Preflight { path } => preflight::preflight(&path, sigs, json),
        Command::Score { source: Some(source), .. } => score::score(&source, json),
        Command::Score { dir, write, timeout, jobs, .. } => {
            let dir = match dir {
                Some(dir) => dir,
                None if write => PathBuf::from(score::BOARD_PROGRAMS),
                None => anyhow::bail!("a directory of programs, or --source and a tree of C"),
            };
            let jobs = jobs.unwrap_or_else(|| std::thread::available_parallelism().map_or(1, |n| n.get().min(4)));
            let options = score::Options { timeout: std::time::Duration::from_secs(timeout), jobs, signatures: sigs.clone(), json, write };
            score::board(&dir, &options)
        }
        Command::Doctor { lang: _, host: Some(exe) } => doctor::host(&exe, json),
        Command::Doctor { lang, host: None } => doctor::doctor(doctor::Port::of(&lang), json),
        Command::Serve { project, exe } => serve::serve(&serve::Target::of(project.as_deref(), exe.as_deref())?),
        Command::Smoke { dir, timeout, jobs, budget, part, depth, extensions, out, quiet, census } => {
            let timeout = std::time::Duration::from_secs(timeout);
            let budget = budget.map(std::time::Duration::from_secs);
            let options =
                smoke::Options { timeout, jobs, budget, part, depth, extensions, signatures: sigs.clone(), out, quiet, json, census };
            smoke::smoke(&dir, &options)
        }
        Command::Cards { pending, paths, milestone } => {
            anyhow::ensure!(pending, "`ras cards` writes the cards of the pending lists: pass --pending");
            cards::pending(&paths, milestone.as_deref())
        }
        Command::Case { pe, function, pass, deadline: _, timings: _ } => case::case(&load(&pe, sigs)?, &function, &pass),
        Command::Verify { pe, vectors, write, function, ledger, generate, built, out } => {
            let options = verify::Options {
                program: &pe,
                vectors: vectors.as_deref(),
                write: write.as_deref(),
                function: function.as_deref(),
                ledger: ledger.as_deref(),
                generate,
                built: out.as_deref().filter(|_| built),
            };
            if !or_afresh(verify::verify(&load(&pe, sigs)?, &options))? {
                std::process::exit(1)
            }
            Ok(())
        }
        Command::Bisect { pe, vectors, function, write } => {
            let options =
                bisect::Options { program: &pe, vectors: vectors.as_deref(), function: function.as_deref(), write: write.as_deref() };
            if !or_afresh(bisect::bisect(&load(&pe, sigs)?, &options))? {
                std::process::exit(1)
            }
            Ok(())
        }
        Command::SmokeFile { pe } => {
            smoke::file(&pe, sigs);
            Ok(())
        }
        Command::ScoreFile { pe } => {
            score::program(&pe, sigs);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use anyhow::{Context, anyhow};

    use super::next_start;

    #[test]
    fn a_run_starts_again_only_for_a_taken_address_and_a_few_times() {
        let taken = || anyhow::Error::from(ra_asm_lift::run::AddressTaken { base: 0x1_4000_0000 });
        assert_eq!(next_start(&taken(), 0), Some(1));
        let told = Err::<(), _>(taken()).context("the reference run").unwrap_err();
        assert_eq!(next_start(&told, 3), Some(4));
        assert_eq!(next_start(&taken(), 4), None);
        assert_eq!(next_start(&anyhow!("the address is taken"), 0), None);
    }
}
