---
name: debug-rebuilt
description: Find why a program, BIOS or firmware rebuilt from its C (`ras rebuild`) does not run as the original does in Rhipper Asm. Use when a rebuilt ROM, module or executable crashes, prints something else, draws differently or hangs, and the original does not.
---

# A rebuilt binary that differs from its original

The original is the answer. Do not reason about timing or guess at a device: find the one
function whose recompiled code differs in behaviour by putting the original's functions back,
then read that function three ways.

## First, make sure the comparison itself is right

These cost hours when skipped:

- **The names beside the file.** `ras run` of a cartridge reads `<stem>.elf` beside the ROM for
  its functions. A trial ROM in another folder without a copy of that ELF fails for that reason
  alone, whatever is in it. Put the trial file beside a copy, under the same stem.
- **Run the original the same way from the same kind of place** and check it gives what you
  expect. A plain copy of the original in the trial folder must pass before any trial means
  anything.
- **A program that never ends** needs `--frames N` (one that draws) or `--limit N` (one that
  only prints). Compare stdout, the exit code, and the frames of `--frame-dir`.
- **Nothing replaced must be byte-identical.** Keep every function (below) and `cmp` the result
  with the original. If that differs, the fault is in the writing of the file, not in any C.

## Halve it

A file `keep.txt` in the C's folder names functions that stay the original's machine code, one a
line (`n64_c.rs` and `psp_c.rs` read it; give a console that lacks it the same file before
debugging by hand). `halve.py` beside this file reads the list of C functions from the `c` of
`report.json`, as the cartridge's rebuild writes it. It does the search: it rebuilds with half of the C functions kept,
runs, compares with the original, and goes on until it names each function that breaks the run
by itself.

```
python .claude/skills/debug-rebuilt/halve.py RAS C_FOLDER ORIGINAL TRIAL -- --frames 3
```

`TRIAL` is where the rebuilt file is written each time: a path beside a copy of the names file.
What follows `--` goes to `ras run`. Each step is a rebuild and a run, so start it in the
background. "only together" means no single function breaks it: two depend on each other (a
caller and a callee whose convention changed), so look at that printed set as a whole.

Where the console has it, `ras shadow ORIGINAL REBUILT --functions F --places P` runs both on two
machines at once and stops at the first call whose arguments or result part. It is faster than
halving when it applies.

## Read the function three ways

1. The original: `ras disasm ORIGINAL 0x<address> <length>`.
2. The C: the function in `program.c` (search `// 0x<address>`).
3. What the compiler made: in WSL, `<prefix>-objdump -dr program.o --section=.text.<name>`.

Walk the original beside the C first: every instruction must be somewhere in the C. Then the
usual causes, most common first:

- An instruction is missing from the C because the lift drops it (cache and TLB operations), or
  because the pass knew the value already (a write of `gp`).
- The function's extent is wrong: it holds a second entry that other code reaches, or stops short.
  Check the symbols, and who jumps to addresses inside it.
- An argument past the registers is read from the wrong stack slot, or a value wider than the
  pass models was cut.
- The compiler used an instruction our decoder or lift does not know: `ras disasm` of the rebuilt
  file warns "no instruction at".
- A callee is kept and reads a register its C caller no longer sets, or the other way round.
  `functions.txt` shows each function's parameter count and whether it gives a result.

## Fix in the pass, not in the function

A fix belongs where every program gets it: the function is kept with a reason that names the
cause (`functions` and `store` in `apps/ras/src/real_c.rs`), or the lift or the decoder learns
the instruction. Then decompile, rebuild and compare again, and add the case to the console's
round-trip test.
