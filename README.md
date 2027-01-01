# Rhipper Asm

A static recompilation platform in Rust. It takes a compiled program, for a console, a PC or a
small device, and turns it into source code and a native program for today's machines.

**[Platform coverage](https://rhipper-x.github.io/rhipper-asm/)** ·
[Development](docs/development.md) · [Console runtimes](docs/platform.md) ·
[Scoreboard](docs/scoreboard.md)

## What static recompilation is

An emulator translates a program's machine code while it runs, every time it runs. A static
recompiler translates it once, ahead of time: it finds the program's functions, lifts them to a
compiler's intermediate representation, and builds them into an ordinary executable. A runtime
library stands in for the original hardware: graphics, sound, input, storage and the system's
kernel.

```text
program ─▶ load ─▶ decode ─▶ find functions ─▶ lift to IR ─┬─▶ native program + runtime
                                                           └─▶ C, C++ or Rust source
```

| | Emulator | Compatibility layer | Static recompilation |
|---|---|---|---|
| **The program's code** | Interpreted, or compiled as it runs | Runs unchanged | Compiled ahead of time |
| **Needs the original CPU type** | No | Yes, or an emulator beside it | No |
| **Optimization** | Limited by the time there is while running | As the original was built | A full optimizing compiler |
| **What you get** | The original, inside an emulator | The original, over a translated system | A native program and source to read, debug and change |

It suits preservation, porting and modding: the result can be studied, fixed, extended and rebuilt
long after the hardware is gone.

It has costs too. Each program needs its own build, the hardware still has to be modelled, and
code that a program loads or generates at run time cannot all be found ahead of time. Rhipper Asm
interprets that code when it first appears, and on Windows can compile it in the background while
the program runs.

## The goal

Every CPU and every platform, through one pipeline. Only the loader, the decoder and the runtime
belong to a platform; the intermediate representation, the analysis and the source output are
shared, so work on one platform carries over to the rest.

The same path is meant to run in reverse: a program recovered as C should build again for its
original hardware. The PlayStation is the first platform to do this, with a BIOS and a game rebuilt
from C and run in the project's own runtime. Neither has been tried on a real console yet.

## Where it stands

**The PlayStation is the furthest along.** Commercial games are playable from the user's own discs,
as native Windows programs, with video, sound, controllers and memory cards. Windows x86 and x64
programs also build and run as ports.

● working  ◐ partial  ○ planned or just started  – none yet

| Platform | CPU | Load | Decode | Lift | Source | Runtime | Retail |
|---|---|:-:|:-:|:-:|:-:|:-:|:-:|
| PlayStation | MIPS R3000A | ● | ● | ● | ◐ | ● | ● |
| PlayStation 2 | MIPS R5900 | ● | ● | ● | ◐ | ◐ | ◐ |
| PSP | MIPS Allegrex | ● | ● | ● | ● | ● | ○ |
| Nintendo 64 | MIPS VR4300 | ● | ● | ● | ○ | ◐ | ○ |
| Windows | x86, x86-64 | ● | ● | ● | ● | ● | ○ |
| Windows on ARM | ARM64 | ● | ● | ● | ◐ | ○ | – |
| Xbox | x86 | ● | ● | ● | ◐ | ○ | ○ |
| Linux | x86-64 | ● | ● | ● | ◐ | ○ | – |
| Linux, Android | ARM64 | ● | ● | ● | ◐ | ○ | – |
| Linux | ARM32 | ● | ● | ● | ● | ○ | – |
| Linux | MIPS | ● | ● | ● | ● | ◐ | – |
| macOS | x86-64, ARM64 | ● | ● | ● | ◐ | ○ | – |
| Dreamcast | SH-4 | ● | ● | ● | ◐ | ◐ | ○ |
| Saturn, 32X | SH-2 | ○ | ○ | ◐ | ◐ | ○ | ○ |
| Game Boy Advance | ARM7 | ● | ● | ● | ● | ● | ◐ |
| Nintendo DS | ARM9, ARM7 | ◐ | ● | ● | ○ | ○ | ○ |
| Nintendo 3DS | ARM11 | ◐ | ● | ● | ○ | ○ | ○ |
| Nintendo Switch | ARM64 | ◐ | ● | ● | ◐ | ○ | ○ |
| GameCube, Wii | PowerPC | ◐ | ◐ | ◐ | ◐ | ○ | ○ |
| Xbox 360 | PowerPC | ○ | ◐ | ◐ | ◐ | ○ | ○ |
| PlayStation 3 | PowerPC (Cell) | ○ | ◐ | ◐ | ◐ | ○ | ○ |
| RISC-V | RV32, RV64 | ◐ | ● | ● | ◐ | ○ | – |
| Microcontrollers | Cortex-M | ● | ● | ● | ◐ | ◐ | – |
| Microcontrollers | MSP430, AVR, Xtensa | ○ | ◐ | ◐ | ◐ | ○ | – |
| Mega Drive | 68000, Z80 | ● | ● | – | ● | ● | ◐ |
| Amiga, Macintosh, arcade | 68000 | ○ | ○ | ○ | ○ | ○ | ○ |
| Super Nintendo | 65816, SPC700 | ● | ● | – | ● | ● | ◐ |
| NES, Atari 2600, Lynx, PC Engine | 6502 and its kin | ● | ● | – | ● | ● | ◐ |
| Game Boy, Game Boy Color | SM83 | ● | ● | – | ● | ● | ◐ |
| Master System, Game Gear, ColecoVision | Z80 | ● | ● | – | ● | ● | ◐ |
| DOS | x86, real mode | ○ | ○ | ○ | ○ | ○ | – |

*Load* is reading the file format, *Lift* is translation to IR, *Source* is C output, *Runtime* is
the platform a program runs against, and *Retail* is commercial software running. The levels come
from the [coverage page](https://rhipper-x.github.io/rhipper-asm/), which explains each one.

**The 8- and 16-bit consoles and the Game Boy Advance** have a path of their own, without the IR:
a ROM runs in the console's machine, `ras decompile` writes it as C in which a statement is an
instruction, and `ras rebuild` makes the ROM of that C again, byte for byte when nothing was
changed. [docs/platform.md](docs/platform.md) says what was measured and what does not work.

**Java** bytecode has a pipeline of its own, which runs small programs from class files of several
Java releases.

**Hosts.** Game ports and their window run on Windows x64. The `ras` command line is also built for
Linux and macOS.

## Getting started

You need [Rust](https://rustup.rs) and [LLVM](https://llvm.org) with `clang`. On Windows,
`check-env.ps1` checks the machine and offers to install what is missing.

Start the window, then open a program, a PlayStation BIOS or a disc:

```powershell
.\start-gui.ps1
```

Or use the command line. This turns a sample program into C, builds it and runs it:

```powershell
cargo run -p ras -- emit testdata/bin/control64.exe --out out/control
clang -O1 out/control/program.c runtime/driver.c -I out/control -I runtime -o out/control/ported.exe
out/control/ported.exe
```

`cargo run -p ras -- --help` lists every command, and `examples/` has open source programs to
recompile.

## Legal

This repository contains no BIOS, game or other commercial software. Use your own copies. What you
recompile from them, source included, remains the work of its owners.

## License

AGPL-3.0-or-later
