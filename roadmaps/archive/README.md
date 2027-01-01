# Where the old roadmap's cards went

Until 2026-12-31 the project had one roadmap, written around the port of an x86 Windows program
for the Rhipper Workbench. It is now one roadmap per workstream. Nothing was thrown away:

- **Accepted cards** are in `rhipper.done.md` in the root, and in the old roadmap itself, which
  is kept whole outside git as `var/roadmap-main/rhipper.md` in the main checkout.
- **Open cards a workstream needs** moved to that workstream's roadmap:

  | Roadmap | Ids |
  |---|---|
  | `playstation` | 1000s |
  | `ps2` | 2000s |
  | `psp` | 3000s |
  | `n64-dreamcast` | 4000s |
  | `retro` | 5000s |
  | `machines` | 6000s |
  | `toolchain` | 7000s |
  | `engine` | the old ids, and 8000s for what was added |

- **The PE port and the workbench** are parked under one blocked milestone (8003) of
  `engine/rhipper.md`, every card with its old id and text.
- **The rest is archived**: the list below. An archived card is either done in the code, a
  heading whose tasks are all accepted, or a note of a review that was folded into the card it
  was about.

## Carried into `engine/rhipper.md` with their old ids

Active: 248, 609, 302 to 311, 330, 332, 323, 325.

Parked: the sections 367 to 395 and 397 to 408, 424 to 432, 447 to 466 (the old milestones
367, 381, 399, 424, 447 and 458 are written as the section that opens each group), 528, 529
with 542, 556 with 557, 558, 560, 579, 582 and 607, and 589 with 611.

## Archived

### Done in the code

| Id | Title | Why |
|---|---|---|
| 312 | The table's decoder and the hand-written one agree | there is one decoder now, the table's (`crates/ra-asm-mips/src/arch.rs`) |
| 320 | The Linux syscalls of a freestanding program in the interpreter | the MIPS control program runs interpreted at every level (`mips_control_runs_interpreted`) |
| 321 | o32 is an `Abi` constant | `O32` in `crates/ra-asm-arch/src/abi.rs`, with `N32` and `EABI64` |
| 322 | The global pointer is a constant of the image, as an assumption | the lift reads `$gp` as the image's value where no instruction writes it (`crates/ra-asm-lift/src/mips.rs`) |
| 324 | MIPS through the C output | `mips_control_runs_as_c`, and as C++ and Rust |
| 331 | A big-endian program runs in the interpreter | `mips_control_big_endian_runs_interpreted` |
| 554 | The C and C++ emitters name a decorated import through an asm label | `import_aliases` in `crates/ra-asm-emit/src/c.rs` declares it with `__asm__` |

### Replaced

| Id | Title | Why |
|---|---|---|
| 319 | ra-asm-lift lifts a MIPS image through the table | the lift of `crates/ra-asm-lift/src/mips.rs` serves four consoles; card 8030 proves it against the rows' vectors instead of replacing it |
| 577 | `ras functions` takes `--limit <n>` | taken into 609, which adds `--match` too |
| 601 | The context's hand-port recipe passes clang's arguments in a response file | the context was rewritten in this refresh |
| 602 | The context says how a non-PE port reaches its data | the context was rewritten in this refresh |
| 617 | The context says `ras` commands run bare and shows the emitted C's definition line | the context was rewritten in this refresh |

### Notes of a review, folded into the card they were about

| Id | It began | Where it went |
|---|---|---|
| 588 | the acceptance (console log equal through the first map load, exit code 0) was | 560: the run that was never shown is part of that card |
| 598 | The acceptance (console log equal through the first map load, exit code 0) is | 560, with 588 |
| 600 | The card requires a reference program under testdata that reproduces the shape | 557: the fixture that did not reproduce the fault was not kept |
| 606 | The fixture does not reproduce the spin at either width | 557, with 600 |
| 603 | The acceptance (equal per-frame hashes against the reference ...) | settled: 558 compares against the deterministic copy |
| 612 | Acceptance requires ... per-frame hashes and frame count | 558: the acceptance is the three runs |
| 614 | The varblock oracle tests set `no_goto: false` | 558: the fixture is not on main; the rule is stated there |
| 616 | the objective says to bring all four rows to at or below their old values | 611: the owner's choice is stated there |

### Headings whose tasks are all accepted

These had no text of their own and nothing open under them.

| Id | Title |
|---|---|
| 155 | A check that says where |
| 160 | The default check is the fast tier |
| 166 | Build time and ownership |
| 169 | Instruction vectors |
| 177 | Function vectors |
| 186 | Pass cases |
| 196 | Level checkers |
| 200 | The structured tree runs |
| 206 | Programs that check themselves |
| 210 | The manifest and the scoreboard |
| 215 | The backlog writes its own cards |
| 218 | The old pipeline's programs: structures across the width |
| 228 | The old pipeline's programs: exceptions on x86 |
| 235 | The old pipeline's programs: the C++ runtime |
| 242 | Evidence (its one open task, 248, is carried) |
| 249 | Assumptions |
| 256 | The Win32 boundary as a file |
| 261 | Nothing stops the run: the residual engine |
| 267 | Packed programs: card 53 in four |
| 272 | The program |
| 279 | The ABI and the state are data |
| 287 | The table mechanism |
| 296 | The reference: a guest harness under qemu-user |
| 363 | The ARM lifts get their vectors (empty; the vectors are under `testdata/vectors/arm32` and `arm64`) |

### Old milestones

A milestone of the old roadmap was never marked accepted, so each stood as defined.

| Id | Title | What became of it |
|---|---|---|
| 26 | F: the backends | every task accepted |
| 37 | H: containers and hosts | every task accepted |
| 40 | I: 32-bit x86 | every task accepted |
| 44 | J: from a correct port to a readable one | every task accepted |
| 74 | K: ARM | every task accepted |
| 102 | O: signatures and libraries | every task accepted |
| 106 | P: the IR interpreter and dynamic analysis | every task accepted |
| 112 | Q: decompilation depth | every task accepted |
| 118 | R: the port as a codebase | every task accepted |
| 124 | S: the workbench end game | every task accepted |
| 130 | T: scale and release | every task accepted |
| 32 | G: the pipeline and the workbench | its two open sections (528, 529) are parked |
| 154 | The proving ground | every task accepted |
| 214 | The real program, proven | one open task (248), carried |
| 278 | Machines from descriptions: MIPS, the PlayStation and the EE | its sections 300, 313 and 326 are headings; their open tasks are carried or listed above, and the PlayStation's and the Emotion Engine's went to their roadmaps |
| 468 | Look-back | its open tasks are carried or listed above |
| 79, 88, 95, 409, 433 | The console and platform milestones | their open cards went to the workstreams' roadmaps |
