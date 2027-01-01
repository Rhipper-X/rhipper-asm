# Rhipper Asm

A reverse-engineering and porting engine in pure Rust. A program of another machine goes in (a Windows PE, a console's executable, cartridge, disc or BIOS ROM), an LLVM-IR-shaped IR comes out, and from that IR: a run on the engine's own machine (`ras run`), C that the console's compiler builds back into the original (`ras decompile`, `ras rebuild`), or a program of this machine (`ras port`, `ras emit`). Beside it grows our own toolchain: an assembler, a linker, packagers and an SDK per console. The work is split into workstreams, each with a roadmap of its own under `roadmaps/`; the one that is live is `rhipper.md`, a task is a card on it, and you are the worker of one card. The part of this file after "The workstream" is that roadmap's own.

## Layout

- The processors, each a decoder and most a lift: `crates/ra-asm-x86` (over iced-x86), `ra-asm-mips` (MIPS I to III and the consoles' own: R3000, R5900, Allegrex, VR4300, by rows), `ra-asm-vu` (the Emotion Engine's vector units), `ra-asm-sh` (SH-4), `ra-asm-arm64`, `ra-asm-ppc`, `ra-asm-riscv`, `ra-asm-msp430`, `ra-asm-jvm` (class files and bytecode, with its own runtime). `crates/ra-asm-machine` describes a machine by rows: one table gives the decoder, the lift, the access summary and the assembler. `crates/ra-asm-arch` is the neutral `Instr` record and the `Arch` trait.
- The containers: `crates/ra-asm-format` (the cursor and the console formats: PS-X EXE, N64 ROM, Dreamcast boot program and the rest), `crates/ra-asm-pe` (`Image`: a PE, ELF, Mach-O or console program behind one interface, with its symbols from a PDB, a link map or the ELF beside a ROM).
- The middle: `crates/ra-asm-analysis` (functions, blocks, jump tables), `crates/ra-asm-ir` (the IR, its `.ll` printer, the interpreter under `interp/`), `crates/ra-asm-lift` (the lifts `x86.rs`, `mips.rs`, `arm64.rs`, `thumb.rs`, `vu.rs`; `state.rs` the machine model; `raise/` the passes from the machine level up; `run/` the interpreted run and the console behind it; `port.rs` a console port's tables and C), `crates/ra-asm-emit` (structuring and the C, C++ and Rust writers).
- The machines: `crates/ra-asm-platform` is a console as its program meets it (`call`, `access`, `deliver`) with the shared devices (`clock.rs`, `raster.rs`, `pad.rs`, `adpcm.rs`, `iso.rs`, `disc.rs`) and one module a console: `psx/`, `ps2/`, `psp/`, `n64.rs`, `dreamcast.rs`. `crates/ra-asm-port` runs a console program's port with compiled functions in place of their IR.
- Proof: `crates/ra-asm-verify` (function vectors recorded and replayed at each level), `crates/ra-asm-residual` (a function no analysis found, lifted from the running program), `crates/ra-asm-host` (the Win32 answers of a run), `crates/ra-asm-protos` (import prototypes and layouts), `crates/ra-asm-testing` (a test's scratch directory), `crates/ra-asm-wasm` (the plugins' interpreter).
- Our toolchain (since 2026-12-31): `crates/ra-asm-as` (assembler for MIPS with the PlayStation 2's and the PSP's own instructions, SuperH, PowerPC, ARM and Thumb, each held to its decoder by round trip), `crates/ra-asm-link` (ELF objects and archives linked by a layout that is data), `crates/ra-asm-pack` (the consoles' file formats and disc images written and read back), `crates/ra-asm-chain` (the three as one call: sources in, a console's file out), `crates/ra-asm-backend` (LLVM's textual IR to assembly behind a `Target` trait; SuperH is the one target), `crates/ra-asm-sdk` (the `Console` trait every console's SDK implements, and its C ABI), `crates/ra-asm-sdk-n64`, `-dc`, `-psx`, `-ps2`, `-psp`, `-saturn`, `-gc` (a console's registers and structures, with access over a bus a test can fake; the Saturn's and the GameCube's are unchecked).
- `crates/ra-asm-retro` is the 8- and 16-bit consoles and the Game Boy Advance, without the IR: a table per processor that decodes, writes C and encodes again (`code/isa.rs`), each console's machine, and a ROM to C and back.
- `apps/ras` is the CLI. Reading: `info`, `sections`, `symbols`, `functions`, `cfg`, `disasm`, `callers`, `xrefs`, `diff`. Lifting: `lift`, `signatures`, `emit`, `refine`, `preflight`, `score`. Running: `run`, `shadow`, `verify`, `bisect`. Consoles: `decompile`, `rebuild`, `port`, `export`, `disc`. The C of a console's program is `real_c.rs` (the pass), `kernel_c.rs` (what a program is to it), and one file a console for the way back: `ps2_c.rs`, `psp_c.rs`, `n64_c.rs`.
- `runtime/` holds the C and Rust runtimes of a port. `testdata/` holds the fixtures with their sources and expected output; `docs/platform.md` says what each console's machine does and what is open.
- `roadmaps/<name>/rhipper.md` are the roadmaps, `rhipper.md` the live one's copy (see `roadmaps/README.md`). `var/` and `out/` are not tracked; `out/` is the scratch directory.

## Entry points of a console's program

Start a card that spans crates from the definition, not from a whole-file read.

- `Whole::lift_with` (`crates/ra-asm-lift/src/lib.rs`) — lifts a console program whole for a run or a port: the `Image`, the `&[Loaded]` programs its console loads into RAM (a disc's executable, the code a run recorded), a `LiftOptions` and the `RaiseLevel`; gives a `Whole` (the `Lifted`, the signatures, each image's base, size and function count, the warnings). A ROM's resident programs and a loaded program another lies over are lifted under `DISPLACED` tags beside the others at the same addresses.
- `port::tables` / `port::start` (`crates/ra-asm-lift/src/port.rs`) — the first writes what a port's run reads of the lift (bits, instruction set, the functions by address, the entry, the resident code and its ranges, the machine-level module as text) into `tables.bin`, before `port::nativize` rewrites the module for the compiler; the second reads them back into a `Lifted` in the port, with no lift. `port::source` writes the port's C.
- The port's `run` (`crates/ra-asm-port/src/lib.rs`) — what `ra_port_main` calls: reads the port's image, its compiled functions, globals and imports, takes the lift from `port::start` and runs the program to its exit code on its console's machine, the compiled code in place of the IR (`RA_NATIVE_SKIP=<from>-<to>` runs a range as IR instead). `ras port` (`apps/ras/src/port.rs`) makes it: `Whole::lift_with` at the machine level, then `tables.bin`, `program.ll`, `port.c`, `image.bin`.

## Build and checks

- A card's acceptance is its check: the cargo command in backticks, which runs that card's own tests. Run it before reporting. Whole suites run only in a milestone's check card and before a push. No timing or performance test runs on this machine: those guards run on CI.
- The run's environment carries `CARGO_BUILD_JOBS=6`: the machine has little RAM and a full-parallel build swaps, so never raise it and never run two cargo commands at once.
- `cargo clippy --all-targets` warns with the pedantic set (the allows are in `Cargo.toml`); a change adds no warning. `cargo fmt` (width 140) on what you touched. Edition 2024.
- `cargo test` does not always relink the `ras` binary for the integration tests: run `cargo build -q -p ras` first when a `ras` test looks stale.
- A test that needs a tool that may be absent (a console's compiler, clang, a file that is not in the repository) skips with a message. A skip is not a pass: say in the report which tests skipped.
- A new program under `testdata/bin` or a changed `PENDING.txt` needs `ras score --write` in the same card. The data manifest hashes the committed bytes, which have LF line ends, not the CRLF of this checkout.
- The consoles' own compilers are in WSL Ubuntu 24.04. Call them through a script: write it to `var/<name>.sh` with Write and run `wsl -d Ubuntu-24.04 -- bash var/<name>.sh` (a quoted inline script loses its quotes). Its first line is `. /etc/profile.d/consoles.sh`; the repository is at `/mnt/c/Users/tyler/Documents/code/rhipper-asm` there, a worktree under `var/worktrees/<id>`. They are the referee's toolchains: our own chain replaces them console by console, and a build that differs from theirs is a finding to look into.
- No third-party emulator is used as a judge. The engine's own machine runs a program (`ras run <program> --headless --frames N --frame-dir DIR`), and the console's own BIOS, firmware or log is the reference.
- `ras lift` and `ras disasm` cut their own output: `--match <text>` (repeatable), `--limit <n>`, and `lift --calls`. No pipe to `grep` or `head` is needed.
- `ras run` of a cartridge reads the ELF beside the ROM, under the ROM's stem, for its function names: a ROM copied elsewhere without it lifts differently and fails for that reason alone.
- No card measures a program or file outside the workspace, and no worker builds release for a measurement.

## Conventions

- Match the surrounding code: its comment density, naming and idiom. Doc comments say what and why in plain words. No `TODO`: an open end becomes a card or a line in the report.
- Exact or it stops: an instruction the lift does not cover becomes a trap that names its address, and a function the C pass cannot say stays the original's machine code with its reason. Never an approximation.
- The original decides: a rebuilt BIOS, firmware or program is compared with the original running on the same machine, and a difference is found by putting the original's function back, not by tuning timing.
- No name of a commercial game in a comment, a string, a test or a commit: a program is "a disc's program" or a fixture of our own.
- Nothing gets around a console's signing, encryption or copy protection. What is plain is read; what is not is left.
- Our SDKs and toolchain are written from public documentation and the engine's own behaviour. Nothing is copied from a vendor's or a homebrew SDK.
- No compatibility with the old Ghidra and Python pipeline's files or names.
- Names: an unnamed function is `F_<address>`; runtime symbols are `ra_*`.
- Never touch `../rhipper-agent`. `../rhipper-ide` reads the JSON of `ras serve` and `functions.json`: say so in the report when either changes.
- Read the files the card names first; search with Grep and Glob before exploring; do not read `rhipper.md` itself, the card's text is in your prompt.
- Never write a file with a shell heredoc or `Set-Content`; use the Write and Edit tools. Never run Python with the script on stdin.
- Report what changed and what was verified in a few lines; the check decides whether the card is done. The person commits.
