---
name: console-c-and-back
description: Bring a console's program, BIOS or firmware to C and back in Rhipper Asm (`ras decompile`, `ras rebuild`), or deepen one that already goes. Use when adding the C pass for a new console or processor, when raising how many functions come back from C, or when asked why a function "stays machine code".
---

# A console to C and back

The end is always the same: the original binary with functions replaced by what the console's own
compiler made of our C, running as the original does. A function that cannot be said in C stays
the original's machine code, with its reason written down. Never an approximation.

## The pieces, and where each console's are

| Piece | Where | What to give a new console |
|---|---|---|
| The lift of one function at the machine level | `crates/ra-asm-lift` (`mips.rs`), or the processor's own crate | A function of the IR per function of the program. A lift that is one dispatch function (SH-4 today) is not enough |
| What the program is to the pass | `kernel_c::Bios` in `apps/ras/src/kernel_c.rs` (`of`, `of_program`) | Its parts, bytes, byte order (`big`), names, `gp`, and its `Abi` |
| The convention | `Abi` in `apps/ras/src/real_c.rs`: `O32`, `EABI`, `O64` | Argument registers, the home area, the width of a stack slot, where a narrow value sits in a wide slot |
| The pass | `real_c::decompile`, `sources`, `functions`, `once` | Usually nothing new; a reason to keep a function where the console differs |
| The C's header | `apps/ras/src/real.h`, `psp.h`, `n64.h`, `kernel.h` | The types, memory macros, and a macro per instruction C cannot say |
| The way back | `ps2_c.rs`, `psp_c.rs`, `n64_c.rs` | Compile with the console's compiler in WSL, read the object (`mips_object.rs`), place each function, apply the relocations, write the file |
| The mark | a file in the C's folder (`n64.txt`) | So `ras rebuild` knows whose C it is (`main.rs`, `Command::Rebuild`) |

## The order that works

1. `ras info` and `ras run` of a fixture of our own first. No C before the program runs on the
   engine's machine with the output its source says.
2. `ras decompile FIXTURE --out DIR` and read `functions.txt`: count the reasons. The big groups
   tell what the pass lacks for this console (a convention, a byte order, wide values).
3. Make the compiler take the C before placing anything: `compile.sh` and `program.log` in the
   folder. Flags that matter everywhere: no jump tables, function sections, no sibling calls, no
   built-ins, no reordering.
4. Place functions back. Where the program has relocations (a PSP module) it can grow; where it
   has none (a cartridge, a PS-X EXE) a function stands where it stood if it fits, else where
   another left room with a jump at its old start, else it stays.
5. A function must stay when: other code branches into its middle, the function before it runs on
   into it, it has a relocation the linker does not know, or there is no room. Each gets its
   reason in `report.json`.
6. Prove it: the rebuilt file and the original on the same machine, same text, same frames. Then
   a test that does exactly that and skips when the compiler is absent (`apps/ras/tests/n64_c.rs`).
   If it differs, use the `debug-rebuilt` skill.

## What has bitten before

- **An instruction the lift drops is lost in the C.** The VR4300's lift leaves out `cache`, the
  TLB instructions and `eret` because the port's machine has nothing for them to do. A function
  with one is kept (`silent` in `real_c.rs`). Check what the new processor's lift drops.
- **A write the pass knows the value of looks like no write.** The start sets `gp`; the pass
  holds `gp` as a constant, so the C left the write out and everything after read zero.
- **The compiler emits instructions our decoder must know.** GCC turned a zero check into `teqi`;
  the decoder and the lift had only the register forms.
- **Function starts come from symbols where there are some.** A tail jump to a named function
  is a call, not part of the caller. Without the names, two functions merge and the rebuilt code
  loses the second entry.
- **A big-endian lift wraps every access in a byte swap.** The console's compiler swaps nothing:
  take them out before the pass (`kernel_c::in_its_order`).
- **Wide registers.** On a 64-bit convention the pass models a register as its 32-bit value;
  real 64-bit arithmetic keeps the function until wide values are modelled.

## Boundaries

Nothing gets around signing, encryption or copy protection: a module that is not plain is left.
No commercial game is named in code, tests, comments or commits. The user's own ROMs and BIOS
files are for local runs only; nothing from them is committed.
