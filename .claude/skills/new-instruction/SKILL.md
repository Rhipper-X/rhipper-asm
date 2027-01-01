---
name: new-instruction
description: Teach Rhipper Asm an instruction its decoder, lift or assembler does not know, or add a processor variant's rows. Use when `ras disasm` warns "no instruction at", when a run stops on "bytes that are no instruction" or a lift trap names an unsupported word, when a compiler emits a form the engine lacks, or when adding rows for a new machine.
---

# An instruction the engine does not know

An instruction lives in more than one place, and a fix that reaches only one of them moves the
failure instead of ending it. Find the word first, then go down the list.

## Find the word

- `ras disasm FILE 0x<address> 20` prints `warning: no instruction at <address>` and stops
  there. The word is the four (or two) bytes at that address.
- Name it from the processor's public documentation by its fields, not by guessing from a
  neighbour. In WSL the console compiler's `objdump -d` names it at once, which is a fair check.
- Ask where it came from. A word in data is not an instruction: the fault is then in what found
  a function there (an extent, a symbol), not in the decoder.

## The places, for a machine described by rows (MIPS and its consoles)

1. **The row**: `crates/ra-asm-mips/src/arch.rs`. `FORMS` is every MIPS machine's; the lists
   after it are a console's own (R3000, R5900, Allegrex, VR4300). `plain(name, mask, bits,
   fields)` for an instruction that falls through, `transfer(...)` with its `Flow` and `Delay`
   for a branch. `regimm(rt)` and `op(opcode)` build the fixed bits. The table refuses two rows
   that claim one word unless one is strictly more specific: run the crate's tests.
2. **The lift**: `crates/ra-asm-lift/src/mips.rs`. The big `match w.op()` in the instruction's
   path, with guards by machine (`self.r3000`, `self.vr4300`, `self.allegrex`, `self.r5900`).
   Before adding an arm, read the helpers that classify by opcode, because a new word under an
   old opcode can be taken for something else: `is_branch`, `keeps_registers`, `may_write`, and
   the link and condition arms of the branch path. A trap is `trap_if(block, cond, ip, code)`.
3. **What the lift chooses to leave out** must be said in its comment and known to the C pass:
   `silent` in `apps/ras/src/real_c.rs` keeps a function that holds such a word. An instruction
   C cannot say but the console's compiler can is a macro of the console's header
   (`apps/ras/src/n64.h`, `psp.h`) and a word in `system_word` of `real_c.rs`.
4. **The assembler**: `crates/ra-asm-as` reads the same rows, so a row is enough, unless the
   decoder's text leaves bits out (a trap's code, the cache operation): those have rows of the
   assembler's own in `crates/ra-asm-as/src/mips.rs`.
5. **The run** is the lift through the interpreter, so it follows from 2. The PlayStation's
   processor for code with no lifted function (`crates/ra-asm-lift/src/run/r3000.rs`) is
   separate and needs the instruction too.

Other processors keep the same order in their own crate: SH-4 rows in
`crates/ra-asm-sh/src/decode.rs` and its lift in `src/lift.rs`; x86 is iced-x86's decoder with
one arm a mnemonic in `crates/ra-asm-lift/src/x86.rs`.

## Prove it

- A decode test with the word and its name beside the others (`crates/ra-asm-mips/src/arch/tests.rs`),
  and one that a neighbour under the same opcode still decodes as before.
- The row's behaviour: the reference vectors (`crates/ra-asm-mips/tests/vectors.rs` replays
  `testdata/vectors`, taken from the processor under qemu-user by the harness) where the machine
  has them; otherwise a small lift test with the values worked by hand from the documentation.
- `cargo test -q -p ra-asm-as` round-trips every word of the fixtures through the decoder's text.
- Then the program that met the word: it must get past the address.

The lift is exact or it stops. If the instruction's behaviour is not known for sure (a
coprocessor's private operation), it stays a trap that names its address.
