# The engine and the PE port

## Gambits

- g1 ‹gambit› Exact or it stops: the lift traps rather than guesses, and every oracle, every vector file and every column of the scoreboard stays green through every change {w5} [active]
    focus: lift raise oracle vectors fixture interpreter scoreboard
- g2 ‹gambit› Local work first: everything runs and is proven on this machine with clang, no service and no network; a reference that needs WSL is committed as vectors, and a test that needs a tool that is absent skips with a message {w4} [active]
    focus: oracle vectors qemu wsl pipeline runtime
- g3 ‹gambit› No compatibility with Ghidra or the Python pipeline: the engine writes its own shapes, and nothing is kept for the old pipeline's sake {w3} [active]
    focus: emit functions.json serve workbench shims
- g4 ‹gambit› One IR, one raise, one set of back ends: a new architecture or container is a decoder and a loader, never a fork of the middle, and a fix for one console's port goes in the engine where every console gets it {w4} [active]
    focus: arch decoder loader container lift raise emit MIPS ARM x86

- 8000 ‹project› The engine and the PE port {c5} [in_progress]
    objective: The middle every workstream leans on: the lift, the raise, the emitters and the proof that they are exact (instruction vectors, function vectors, the oracles, the scoreboard), kept green while the consoles' roadmaps build on it. The older goal, a port of an x86 Windows program for the Rhipper Workbench that replaces Ghidra there, is parked: its cards are kept under one blocked milestone with their old ids and wait for the owner to take them up again.
    acceptance: The milestone checks are accepted.
  - 8001 ‹milestone› The evidence and the reading tools {c3} [defined]
      objective: The last step of a port, from the C's text to its behaviour, is checked per function, and the listing a worker reads first cuts itself as the other listings do.
      acceptance: Its check card is accepted.
    - 248 ‹task› Vectors replay against the compiled C {c3} [defined]
        objective: The last step, text to behaviour, is checked per function too. `ras verify --built --out <port>` already writes the harness beside the port (`verify.c`, a loader for each vector and a mock for each callee, with `runtime/verify.c` under the port's runtime; the test `harness_is_written` of apps/ras/tests/verify.rs shows it). What is left is the run: the harness is compiled with clang beside the port's C, each vector is loaded, the compiled function is called with its callees linked to the mock that answers from the record, and the same line `ras verify` prints is printed for each function. A printer bug is then one function's line, not a program's output. The test injects a printer fault through an environment variable read by the C emitter and sees exactly the functions that use the construct fail. The test skips with a message when clang is not on the PATH.
        acceptance: `cargo test -q -p ras --features oracle --test verify built` prints `test result: ok. 1 passed`: control64.exe's functions are verified through clang, and a printer fault injected by an environment variable fails exactly the functions that use the construct.
        files: apps/ras/src/verify.rs runtime/verify.c apps/ras/tests/verify.rs crates/ra-asm-emit/src/c.rs
    - 609 ‹task› `ras functions` takes `--match` and `--limit` as `lift` and `disasm` do {c2} [defined]
        objective: `ras functions <image> --match <text>` keeps the lines that contain the text, case-insensitive and repeatable. `--limit <n>` stops after n lines and ends with `... <k> more lines left out by --limit`, the same wording and code path as `lift` and `disasm`: the `Functions` command of apps/ras/src/main.rs gets the flattened `Cut` the other two have, and `functions::functions` writes its text through `Cut::print`. With `--json` the cut does not apply. This card takes in the older card 577 (`--limit` alone), since workers cut the listing with a pipe to `head`, which the agent refuses. Add the command to the `--match` line of `rhipper.context.md`.
        acceptance: `cargo test -q -p ras --test functions_match` prints `test result: ok. 2 passed`: one test keeps the lines of a committed fixture that hold a text, one counts three lines and the closing line under `--limit 3`.
        files: apps/ras/src/main.rs apps/ras/src/functions.rs +apps/ras/tests/functions_match.rs rhipper.context.md
    - 8019 ‹task› Milestone check: the evidence and the reading tools {c3} [defined]
        objective: The cards of this milestone landed on their own tests alone. Run the whole suites once over what they came to. A small regression is fixed here; a larger one becomes a card under the next milestone. Bring docs/development.md and docs/scoreboard.md (`cargo run -q -p ras -- score --write testdata/bin`) up to what is true now.
        acceptance: `cargo test -q` passes, and `cargo test -q -p ras --features oracle --test verify` passes with the built run among its tests.
        files: docs/development.md docs/scoreboard.md
        waits-on: 248 609
  - 8002 ‹milestone› The MIPS core, proven by vectors {c4} [defined]
      objective: The PlayStation, the PlayStation 2, the PSP and the Nintendo 64 all run on one MIPS lift (crates/ra-asm-lift/src/mips.rs), and only the 22 doubleword rows have vectors from a processor today (crates/ra-asm-mips/src/rows/mips3.rs against testdata/vectors/mips64el). When this is done the core every one of them shares (integer, shifts, memory, branches with their delay slots, multiply and divide, the floating-point unit) is written as rows with their semantics, each group has vectors taken under qemu-user and committed, the rows replay them, and the lift the consoles use replays the same files. The decoder is already the table's (crates/ra-asm-mips/src/arch.rs); the vectors are written once in WSL and replay on any host.
      acceptance: Its check card is accepted.
    - 302 ‹task› The MIPS machine: the spec, the state and the first five rows {c2} [defined]
        objective: (generates) MIPS32 little-endian as a machine of rows with semantics, in the shape crates/ra-asm-mips/src/rows/mips3.rs has for the doubleword forms: a `SPEC` (`StateSpec`: 32 general registers of 64 bits with a fixed zero, hi, lo, the program counter), a `ROWS` list and a `machine()` in a new module `rows/core.rs`, and the rows of `addu`, `addiu`, `or`, `ori`, `lui` in `rows/integer.rs`, declared in lib.rs. Their vectors come from the harness that is there (testdata/vectors/harness/guest.c with mipsel.S, built by run.sh in WSL and run under `qemu-mipsel-static`), written by an ignored `write_integer_vectors` test beside `write_mips3_vectors` in tests/vectors.rs into testdata/vectors/mipsel/integer.vec with an empty testdata/vectors/mipsel/PENDING.txt; the test `integer` replays them with `ra_asm_machine::replay` and needs no WSL. The shape every later group copies. A new pending list changes the board: run `cargo run -q -p ras -- score --write testdata/bin` in the same card.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors integer` prints `test result: ok. 1 passed`; the test asserts at least 200 cases over 5 rows and that `check` of the machine passes.
        files: +crates/ra-asm-mips/src/rows/core.rs +crates/ra-asm-mips/src/rows/integer.rs crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs +testdata/vectors/mipsel/integer.vec +testdata/vectors/mipsel/PENDING.txt docs/scoreboard.md
    - 303 ‹task› Rows: the rest of arithmetic, logic and comparison {c2} [defined]
        objective: (generates) `add addi sub subu and andi xor xori nor slt slti sltu sltiu`, the trapping overflow of `add`, `addi` and `sub` as a trap flow, as `dadd` traps in rows/mips3.rs.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors integer` prints `test result: ok. 1 passed`; the test asserts 18 rows and at least 700 cases.
        files: +crates/ra-asm-mips/src/rows/integer.rs +testdata/vectors/mipsel/integer.vec crates/ra-asm-mips/tests/vectors.rs
        waits-on: 302
    - 304 ‹task› Rows: shifts {c1} [defined]
        objective: (generates) `sll srl sra sllv srlv srav`, with `sll $0, $0, 0` printed as `nop`.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors shift` prints `test result: ok. 1 passed`; the test asserts 6 rows and at least 240 cases.
        files: +crates/ra-asm-mips/src/rows/shift.rs +testdata/vectors/mipsel/shift.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs
        waits-on: 303
    - 305 ‹task› Rows: aligned loads and stores {c2} [defined]
        objective: (generates) `lb lbu lh lhu lw sb sh sw` over the harness's data page, with the sign and zero extensions and an unaligned word access as a fault case.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors mem` prints `test result: ok. 1 passed`; the test asserts 8 rows and at least 320 cases.
        files: +crates/ra-asm-mips/src/rows/mem.rs +testdata/vectors/mipsel/mem.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs
        waits-on: 304
    - 306 ‹task› Rows: unaligned loads and stores {c2} [defined]
        objective: (generates) `lwl lwr swl swr` at each of the four alignments, in the byte order of the spec, since the big-endian machine reuses the rows.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors unaligned` prints `test result: ok. 1 passed`; the test asserts 4 rows and at least 160 cases covering every alignment.
        files: +crates/ra-asm-mips/src/rows/mem.rs +testdata/vectors/mipsel/unaligned.vec crates/ra-asm-mips/tests/vectors.rs
        waits-on: 305
    - 307 ‹task› Rows: branches, jumps and links {c3} [defined]
        objective: (generates) `beq bne blez bgtz bltz bgez bltzal bgezal j jal jr jalr` as delayed flows, the link register written before the slot runs, and the likely forms `beql bnel blezl bgtzl bltzl bgezl` annulling. The harness's case holds the branch, a slot that changes a register, and two landing stubs (the `slot` of `ra_asm_machine::Vectors` carries the slot's word).
        acceptance: `cargo test -q -p ra-asm-mips --test vectors branch` prints `test result: ok. 1 passed`; the test asserts 18 rows, taken and not-taken cases for each conditional row, and a slot that writes the compared register.
        files: +crates/ra-asm-mips/src/rows/branch.rs +testdata/vectors/mipsel/branch.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs testdata/vectors/harness/mipsel.S
        waits-on: 306
    - 308 ‹task› Rows: multiply, divide, hi and lo {c2} [defined]
        objective: (generates) `mult multu div divu mfhi mflo mthi mtlo`. Division by zero and the overflowing quotient are declared undefined in the rows, as the manual says, and masked in the vectors (the `undefined` of `ra_asm_machine::Cases`).
        acceptance: `cargo test -q -p ra-asm-mips --test vectors muldiv` prints `test result: ok. 1 passed`; the test asserts 8 rows and at least 320 cases.
        files: +crates/ra-asm-mips/src/rows/muldiv.rs +testdata/vectors/mipsel/muldiv.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs
        waits-on: 307
    - 309 ‹task› Rows: syscall, break and the conditional traps {c1} [defined]
        objective: `syscall` as a call of the runtime's `ra_syscall`, `break` and `teq tne tge tgeu tlt tltu` with their immediate forms as trap flows with their code. Checked by lift tests in a `system` module of tests/rows.rs, since the harness cannot run them.
        acceptance: `cargo test -q -p ra-asm-mips --test rows system` prints `test result: ok` with at least 4 tests.
        files: +crates/ra-asm-mips/src/rows/system.rs crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/rows.rs
        waits-on: 308
    - 310 ‹task› Rows: the floating-point unit's registers and moves {c2} [defined]
        objective: (generates) Coprocessor 1 as a sub-machine in the spec (32 registers of 64 bits, the control register) and `mfc1 mtc1 cfc1 ctc1 lwc1 swc1 ldc1 sdc1 mov.s mov.d`. The harness is built with `-msoft-float` for mipsel today (testdata/vectors/harness/run.sh): the floating-point groups get a build of their own with the unit on, and the case's in and out records carry the unit's registers.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors fpmove` prints `test result: ok. 1 passed`; the test asserts 10 rows and at least 300 cases.
        files: +crates/ra-asm-mips/src/rows/core.rs +crates/ra-asm-mips/src/rows/fp.rs +testdata/vectors/mipsel/fpmove.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs testdata/vectors/harness/run.sh testdata/vectors/harness/mipsel.S testdata/vectors/harness/guest.c
        waits-on: 309
    - 311 ‹task› Rows: floating-point arithmetic, conversions and compares {c3} [defined]
        objective: (generates) `add sub mul div sqrt abs neg` in single and double, `cvt.s.d cvt.d.s cvt.w.s cvt.w.d cvt.s.w cvt.d.w`, `trunc round ceil floor` to word, the sixteen `c.cond` compares and `bc1t bc1f` with their likely forms. NaNs, infinities, denormals and each rounding mode are among the cases.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors fp_ops` prints `test result: ok. 1 passed`; the test asserts at least 50 rows and 2 000 cases.
        files: +crates/ra-asm-mips/src/rows/fp.rs +crates/ra-asm-mips/src/rows/fpcmp.rs +testdata/vectors/mipsel/fp_ops.vec crates/ra-asm-mips/src/lib.rs crates/ra-asm-mips/tests/vectors.rs
        waits-on: 310
    - 330 ‹task› Big-endian MIPS vectors {c2} [defined]
        objective: (generates) The same rows under a big-endian spec, with vectors from `qemu-mips-static` (the harness's big-endian trampoline is the little-endian one reassembled; run.sh gets a `mips` machine beside `mipsel` and `mips64el`) for the groups byte order touches: loads, stores and the unaligned ones. The Nintendo 64's programs are of this order.
        acceptance: `cargo test -q -p ra-asm-mips --test vectors big_endian` prints `test result: ok. 1 passed`; the test asserts 12 rows and at least 480 cases.
        files: +crates/ra-asm-mips/src/rows/core.rs crates/ra-asm-mips/tests/vectors.rs +testdata/vectors/mips/mem.vec +testdata/vectors/mips/unaligned.vec +testdata/vectors/mips/PENDING.txt testdata/vectors/harness/run.sh docs/scoreboard.md
        waits-on: 306
    - 332 ‹task› The C of a big-endian program swaps at its loads and stores {c2} [defined]
        objective: The faithful port keeps the guest's memory in the guest's order: the C runtime's load and store macros take the order from a definition the port's header sets, and swap on a host of the other order (the `ra_bswap_*` helpers of runtime/rhipper.h). A big-endian cartridge already goes to C and back on this path; what is missing is the proof under the emit oracle, where the big-endian Linux fixture (testdata/bin/hello_mips, which the interpreter already runs) is built as C with the host's clang and prints its expected output. The test skips with a message when clang is not on the PATH.
        acceptance: `cargo test -q -p ra-asm-emit --features oracle --test oracle hello_mips_be_runs_as_c` prints `test result: ok. 1 passed`.
        files: runtime/rhipper.h crates/ra-asm-emit/src/c.rs crates/ra-asm-emit/tests/oracle.rs
    - 8030 ‹task› The lift the consoles use replays the MIPS vectors {c3} [defined]
        objective: The rows prove a second model; the consoles run on `mips::lift_function` of crates/ra-asm-lift/src/mips.rs, which no processor has checked instruction by instruction. A new test file of ra-asm-lift reads the vector files of testdata/vectors/mipsel, testdata/vectors/mips and testdata/vectors/mips64el (the format `ra_asm_machine::generate` writes: the word, the slot's word after a delayed row, the registers in, what changed out; read with ra-asm-machine's reader, made public if it is not), lifts each case from a synthetic image whose page holds the word, its slot and a stop, as crates/ra-asm-lift/tests/vectors.rs does for the ARM cases, runs it in the IR interpreter over the state and compares every register, hi and lo, the data window and where the case stopped. A form that differs is a finding: it is fixed in mips.rs when the fix is small, and is a line of testdata/vectors/mipsel/LIFT_PENDING.txt with its first difference otherwise; the test fails on an unlisted form that differs and on a listed one that passes. Run `cargo run -q -p ras -- score --write testdata/bin` in the same card, since the board counts the pending lists.
        acceptance: `cargo test -q -p ra-asm-lift --test mips_vectors` prints `test result: ok`: every group committed under testdata/vectors/mipsel, testdata/vectors/mips and testdata/vectors/mips64el is replayed through the lift, and the pending list is exact.
        files: +crates/ra-asm-lift/tests/mips_vectors.rs crates/ra-asm-lift/Cargo.toml crates/ra-asm-lift/src/mips.rs crates/ra-asm-machine/src/replay.rs crates/ra-asm-machine/src/lib.rs +testdata/vectors/mipsel/LIFT_PENDING.txt docs/scoreboard.md
        waits-on: 311 330
    - 323 ‹task› The MIPS fixtures verify at three levels {c2} [defined]
        objective: (generates) The function vectors of hello_mipsel and control_mipsel (testdata/bin) are recorded and committed, and replay at the machine, promoted and ABI levels and through the structured tree, as hello_psx and gte_psx do in `psx_programs_replay_their_vectors_at_each_level` of crates/ra-asm-verify/tests/fixtures.rs. What differs is fixed here if it is in the `O32` constant of crates/ra-asm-arch/src/abi.rs, and is a pending line otherwise. Run `cargo run -q -p ras -- score --write testdata/bin` in the same card for the new pending list.
        acceptance: `cargo test -q -p ra-asm-verify --test fixtures mipsel` prints `test result: ok. 1 passed`; the test asserts both programs, every function their runs enter, at three levels and the tree, with testdata/vectors/fn/MIPS_PENDING.txt naming what differs.
        files: +testdata/vectors/fn/hello_mipsel.fv +testdata/vectors/fn/control_mipsel.fv +testdata/vectors/fn/MIPS_PENDING.txt crates/ra-asm-verify/tests/fixtures.rs crates/ra-asm-arch/src/abi.rs docs/scoreboard.md
    - 325 ‹task› Sixteen csmith programs for mipsel {c2} [defined]
        objective: (generates) Sixteen of the csmith seeds under testdata/csmith/src built freestanding for mipsel at -O2 in WSL by a committed script, their checksums taken under `qemu-mipsel-static` and committed beside them, and run in the interpreter at three levels by a `mipsel` test of crates/ra-asm-host/tests/csmith.rs, with what differs in testdata/csmith/PENDING.txt. The first wide net over the MIPS lift; the test replays committed binaries and needs no WSL. The pending list changes the board: run `cargo run -q -p ras -- score --write testdata/bin` in the same card.
        acceptance: `cargo test -q -p ra-asm-host --test csmith mipsel` prints `test result: ok. 1 passed`; the test asserts 16 programs at three levels.
        files: +testdata/csmith/build_guest.sh testdata/csmith/bin crates/ra-asm-host/tests/csmith.rs testdata/csmith/PENDING.txt docs/scoreboard.md
        waits-on: 323
    - 8049 ‹task› Milestone check: the MIPS core, proven by vectors {c3} [defined]
        objective: The cards of this milestone landed on their own tests alone. Run the whole suites once over what they came to. A small regression is fixed here; a larger one becomes a card of its own. Bring docs/platform.md, docs/development.md and docs/scoreboard.md (`cargo run -q -p ras -- score --write testdata/bin`) up to what is true now: which MIPS groups have vectors, and what the lift's pending list holds.
        acceptance: `cargo test -q` passes, and `cargo test -q -p ra-asm-mips --test vectors` and `cargo test -q -p ra-asm-lift --test mips_vectors` pass with every group of the core replayed.
        files: docs/platform.md docs/development.md docs/scoreboard.md
        waits-on: 302 303 304 305 306 307 308 309 310 311 330 332 8030 323 325
  - 8003 ‹milestone› Parked: the PE port and the workbench {c5} [blocked]
      objective: The older goal, kept whole for the day the owner takes it up again: an x86 Windows program ported 32 to 64 and 64 to 64 for the Rhipper Workbench, with C that reads as source. Its parts are the old roadmap's milestones, each written here as a section that opens its group: types and data (367), the source (381), the store and scale (399), dynamic code (424), liberation (447), the living model (458), the example ports that run exact against their references (556), the casts of the MIPS ports (589), and the pipeline's speed and size on a large program (528, 529). Every card keeps its old id and its old text. Nothing here is walked while the milestone is blocked; a card a console's roadmap needs is moved there, not worked here.
      acceptance: The owner unparks it; then every card under it is accepted.
    - 367 ‹section› Types and data {c3} [defined]
        objective: Every value in the emitted source has a type that was inferred from evidence and that the evidence can be shown for, and every structure the program lays out in memory has a declaration; the measure is the share of loads and stores in the corpus written as a field or an element instead of pointer arithmetic, against the fixtures' own debug information.
    - 368 ‹section› Ground truth: the fixtures' debug information is the answer key {c3} [defined]
        objective: Every fixture is built once more with full debug information, and a reader in ra-asm-testing turns its PDB or DWARF into the expected type of each parameter, local and global, so that inference has a score per function before it has a single rule.
    - 369 ‹section› The constraint graph {c3} [defined]
        objective: `ra-asm-types` collects, per function at the ABI level, the constraints the code states (this value is dereferenced at offset 8 with width 4, these two values flow together, this one is passed to a parameter of known type), as plain data with the instruction that states each one.
    - 370 ‹section› Solving, within a function {c3} [defined]
        objective: A unification solver with subtyping over the lattice of widths, signedness, pointers and floats, which never picks when the evidence does not decide: an undecided value stays an integer of its width and is counted.
    - 371 ‹section› Solving, across the program {c3} [defined]
        objective: Function summaries carry type schemes, so that a callee's parameters and a caller's arguments constrain each other through the store's queries with early cutoff, and a change to one function reinfers only those whose summaries change.
    - 372 ‹section› Structures from access patterns {c3} [defined]
        objective: The offsets used through one pointer become the fields of a structure, arrays are told from structures by the stride of an index, and two structures are merged only when a value flows between them.
    - 373 ‹section› The allocation site names the size {c3} [defined]
        objective: A structure born at `malloc(48)`, `operator new`, a stack slot or a global has its size from there, which closes the open end every access-pattern method has.
    - 374 ‹section› Classes: tables, constructors, hierarchy {c3} [defined]
        objective: `rtti.rs` and the class evidence of milestone Q meet inference: the virtual table gives the methods, the constructor gives the layout and the base, and the emitted C++ declares the class with its real members where today it declares a table of pointers.
    - 375 ‹section› Unions, variants and tagged data {c3} [defined]
        objective: A location used at two incompatible types under a dominating test of a tag becomes a tagged union with the tag named; without such a test it becomes an explicit union and is counted against the measure.
    - 376 ‹section› Types from the boundary {c3} [defined]
        objective: The prototype tables of every platform (Win32, the C library, the BIOS and kernel rows of phase 3) seed inference with exact types, and those propagate inward: a handle that reaches `ReadFile` is a `HANDLE` wherever it has been.
    - 377 ‹section› Globals and the data sections {c3} [defined]
        objective: The data sections stop being byte arrays: each global has its extent from the accesses and relocations that reach it, its type from inference, and an initializer printed in that type.
    - 378 ‹section› Strings, tables and constant data {c3} [defined]
        objective: Strings in every encoding the corpus uses, jump tables, virtual tables, floating-point constants and lookup tables are recognized as what they are and printed so.
    - 379 ‹section› Types are checked, not trusted {c3} [defined]
        objective: A typed function is re-verified by its function vectors at the typed level, and a layout assumption (no access to this structure outside its fields) enters the assumption ledger and is asserted by the checked build.
    - 380 ‹section› The person's types {c3} [defined]
        objective: A type the person or a model names, corrects or imports from a header is a fact in the store with its author, outranks inference, and reinfers what depends on it; a correction that contradicts the evidence is refused with the instruction that contradicts it.
    - 381 ‹section› The source {c3} [defined]
        objective: The output reads as a programmer of the original would have written it and is proved, function by function, to be the same program; the measures are the readability score against the fixtures' own source (3.9), and the share of functions with evidence `proved` or `matched`.
    - 382 ‹section› The idiom engine: a rewrite is a rule and a proof obligation {c3} [defined]
        objective: `ra-asm-idiom` holds rewrites as data (a pattern over the typed level, a replacement, side conditions), each checked once for all inputs by the solver and again on every application by the function's vectors, so a rule cannot be added that changes behaviour.
    - 383 ‹section› A solver in the verifier {c3} [defined]
        objective: `ra-asm-verify` gains an encoding of two IR functions' equivalence into SMT (the person decides whether the solver is Z3 as a process or a pure Rust one; 4.3), with a time limit per query and the ledger recording `proved`, `refuted` with the counterexample as a new vector, or `timeout`.
    - 384 ‹section› Undoing the compiler: arithmetic {c3} [defined]
        objective: Division and remainder by constants from their multiply-and-shift forms, strength-reduced multiplications, sign and zero extension dances, branchless selects, bit tests, rotations and byte swaps, each as a rule with its proof.
    - 385 ‹section› Undoing the compiler: loops {c3} [defined]
        objective: Induction variables rejoined, unrolled and peeled bodies folded back, rotated loops restored to `for` and `while`, vectorized loops returned to their scalar source when the scalar form is proved equal.
    - 386 ‹section› Undoing the compiler: calls {c3} [defined]
        objective: Inlined library routines (`memcpy`, `strlen`, the string and math intrinsics) recognized by proof against the routine and replaced by the call; tail calls, shrink-wrapped prologues and outlined cold paths rejoined.
    - 387 ‹section› 64-bit arithmetic on 32-bit machines, and its cousins {c3} [defined]
        objective: The pairs of registers a 32-bit compiler used for a 64-bit value become one variable, the runtime helpers (`_alldiv`, `__divdi3`, soft float) become operators, and the same for 128-bit and fixed-point patterns the consoles use.
    - 388 ‹section› Structuring without `goto` {c3} [defined]
        objective: `structure.rs` is replaced by a structurer over the typed level with a proof that its tree runs as its graph (the tree interpreter of phase 1), short-circuit conditions rebuilt, `switch` with fallthrough, `break` and `continue` to labels where the language has them, and a counted `goto` only where the original source had one.
    - 389 ‹section› Extraction by cost {c3} [defined]
        objective: When the fixed schedule of rewrites becomes the source of order bugs, a function's alternatives are kept in an equality graph and the form with the lowest readability cost is extracted, with the cost model fitted against the ground-truth corpus's own source; the rules do not change.
    - 390 ‹section› Expressions and variables {c3} [defined]
        objective: Temporaries fold into expressions where a person would have folded them, variables are split by live range and merged by copy, and declarations sit at first use in the narrowest scope.
    - 391 ‹section› Names {c3} [defined]
        objective: A name comes from evidence in a stated order (symbols, debug records, exports, RTTI, strings logged beside the value, the API parameter it is passed to, the field it is stored in, a model's proposal) and carries where it came from; a model's name is a fact like the person's and never changes behaviour.
    - 392 ‹section› Files and modules {c3} [defined]
        objective: Functions are grouped into files by the object boundaries recovered from the link order, the static libraries' signatures, the string and RTTI evidence, and call clustering, with headers declaring what crosses a file and nothing else.
    - 393 ‹section› Language idiom: C {c3} [defined]
        objective: The C backend prints the typed tree as C a reviewer would accept: `for` loops, array indexing, field access, `const`, `static`, `bool`, `enum`s from the constants compared against, no casts that the types make redundant.
    - 394 ‹section› Language idiom: C++ {c3} [defined]
        objective: Classes with their methods, constructors and destructors, virtual dispatch as calls, exceptions as `try` and `catch`, the standard containers of milestone Q recognized by layout and used by name.
    - 395 ‹section› Language idiom: Rust {c3} [defined]
        objective: The Rust backend's unsafe surface shrinks by proof: a pointer whose provenance and bounds the verifier establishes becomes a reference or a slice, and the count of `unsafe` blocks is a line of the scoreboard.
    - 397 ‹section› Matching search {c3} [defined]
        objective: Where the first compile does not match, a bounded search over the equivalent forms the idiom engine knows (the order of declarations, `for` or `while`, the signedness of a counter) guided by the difference in the assembly, the permuter's work done with a prover behind it.
    - 398 ‹section› The readability score {c3} [defined]
        objective: `ras score --source` (phase 2) becomes a measure a card can move: tokens per function, `goto`s, casts, unnamed values, and the tree edit distance from the fixture's own source after normalization, so "more readable" is a number that only falls.
    - 399 ‹section› The store and scale {c3} [defined]
        objective: A program of two hundred thousand functions opens in seconds, an edit recomputes only what depends on it, and the whole corpus is processed in parallel within the machine's memory; the measures are cold and warm times on the real program and peak memory against a committed ceiling.
    - 400 ‹section› The query store {c3} [defined]
        objective: `ra-asm-db`, hand-written and small: a query is a function of keys to a value with its dependencies recorded as it runs, a red-green revalidation with early cutoff when a recomputed value is equal, and every stage of the pipeline moved behind queries one at a time with the old path as its differential oracle until it is deleted.
    - 401 ‹section› Function units and summaries {c3} [defined]
        objective: The unit of work, caching and proof is one function at one level with the summaries of its callees, so that the passes that are whole-module today (`infer`, `known`, `prototypes`) run bottom-up over the call graph's strongly connected components.
    - 402 ‹section› Persistence {c3} [defined]
        objective: The store is a directory under the project (content-addressed blobs and an index), written atomically and versioned by the hash of the pass that produced each value, so a new `ras` reuses everything a changed pass did not touch.
    - 403 ‹section› Memory {c3} [defined]
        objective: The image is mapped, not read; IR for a function lives in an arena that is dropped when its queries finish; and a ceiling on resident memory is enforced by evicting to the store, which is card 131's intent with a mechanism under it.
    - 404 ‹section› Parallelism {c3} [defined]
        objective: Queries run on a work-stealing pool bounded by the machine's cores and memory, with results identical to the serial run, which a test checks by running the fixtures both ways and comparing the stores byte for byte.
    - 405 ‹section› Incremental sessions {c3} [defined]
        objective: `ras serve` answers the workbench from the store: renaming a function, retyping a field or correcting a boundary re-emits the files it touches and re-verifies the functions it touches, and reports both lists.
    - 406 ‹section› Programs of many images {c3} [defined]
        objective: An executable with its libraries, a console disc with its overlays and modules, a firmware with its stages are one `Program` whose images share types, names and a call graph, loaded at the addresses and epochs the medium says.
    - 407 ‹section› Sibling builds {c3} [defined]
        objective: `ras relate` matches the functions of two builds of one program (another region, another version, another platform, a debug build with symbols) by the structure of their code, and carries names, types and proofs across; one labelled build labels the rest.
    - 408 ‹section› The corpus at scale {c3} [defined]
        objective: `ras smoke` grows from the system directory to a committed list of public programs per platform with a census of where each one stops, run nightly, so that the next most valuable card is always the top line of a table.
    - 424 ‹section› Dynamic code {c3} [defined]
        objective: A program that writes, decrypts, loads or generates code at run time is ported as completely as one that does not; the measure is a corpus of such programs (packed, self-patching, with a recompiler, with a bytecode machine) whose ports run their sessions with the residual engine's entered count at zero for the first two tiers, confined to the generated code for the third, and with the fourth's scripts emitted as source that passes their own tests.
    - 425 ‹section› Epochs {c3} [defined]
        objective: An address space has versions: the bytes at an address at one time and at another are two epochs, discovered by the recorder (a write to a page that was executed), each analysed as an image of its own, with the transitions between them as edges of the program's graph.
    - 426 ‹section› Tier one: code revealed once {c3} [defined]
        objective: Packers, decryptors and loaders that write the program and then run it (phase 2's UPX work, generalized): the final epoch is the program, the earlier ones are ported as the loader they are, or dropped when the person asks and the proof holds that nothing else reads them.
    - 427 ‹section› Tier two: a finite set of variants {c3} [defined]
        objective: Code that patches itself among a finite set of forms (a call site rewritten after first use, an instruction's operand changed by a mode) is ported as each form, with the patching write turned into a switch of a variable and the equivalence checked by the session.
    - 428 ‹section› Tier three: code generated at run time {c3} [defined]
        objective: A dynamic recompiler or a JIT whose output depends on run-time input has no finite static port: the generator itself is ported, what it generates runs through the residual engine, every version that proves stable across sessions joins the next static build, and the promise is limited to exactly that.
    - 429 ‹section› Tier four: a machine inside the program {c3} [defined]
        objective: A program with a bytecode interpreter or a scripting virtual machine: the dispatch loop is recognized, the bytecode's rows are derived from its handlers into a machine description, and the scripts on the disc are lifted and ported as programs of that machine, which is the same engine pointed at a machine it has just learned; where the derivation fails, the port is a correct port of an interpreter and says so.
    - 430 ‹section› The residual engine grows up {c3} [defined]
        objective: `ra-asm-residual` from phase 2 (an interpreter over the machine level, linked into the port) gains a cache, a lift at run time for hot code, and a log of everything it ran which, fed back to `ras`, turns the next build's residue into static code.
    - 431 ‹section› Coverage-directed discovery {c3} [defined]
        objective: Code the static analysis and the sessions have not reached is listed, and for each entry `ras` proposes the input that would reach it (by solving the path condition where it can, by asking the person where it cannot), so "what have we not seen" is a shrinking list.
    - 432 ‹section› Protection, within the line {c3} [defined]
        objective: Obfuscated control flow, opaque predicates and virtualized functions are tier two and tier four problems and are treated as such, on what the person supplies and what that program does by itself when run: asm carries no keys, emulates no licence server, and bypasses no online check.
    - 447 ‹section› Liberation {c3} [defined]
        objective: The faithful port, which keeps the original's memory layout, addresses and pointer width, becomes a native program with none of them; the measure is the share of the program's memory accesses that no longer go through the guest address space, reaching all of them for a fixture and then for the real program, with every session still replaying.
    - 448 ‹section› Provenance: every pointer has an origin {c3} [defined]
        objective: For each pointer-typed value, the object it points into (a global, a stack slot, an allocation site, a mapped device) is established by the type inference of phase 4 and the sessions, and the pointers for which it is not are listed with the reason.
    - 449 ‹section› Globals leave the address space {c3} [defined]
        objective: A global whose every access is by name becomes a host variable of its type, placed by the host's linker, and the address it had is gone; the assumption that no computed pointer reaches it is discharged by proof or asserted by the checked build.
    - 450 ‹section› The stack leaves the address space {c3} [defined]
        objective: A function whose frame does not escape gets host locals and the host's stack, and the guest stack pointer disappears from its signature; the ones whose frames escape keep a guest frame and are counted.
    - 451 ‹section› The heap leaves the address space {c3} [defined]
        objective: Allocations whose pointers have full provenance come from the host's allocator at the host's pointer width, structures are re-laid out for the host, and the sizes passed to the allocator are recomputed from the types.
    - 452 ‹section› Pointer width {c3} [defined]
        objective: A 32-bit program's pointers become 64-bit where every structure holding them is liberated, and stay 32-bit indices into an arena where a layout is observable (written to a file, sent over a network, hashed), which is a boundary the sessions reveal.
    - 453 ‹section› Byte order and alignment {c3} [defined]
        objective: A big-endian program's data becomes host-order where it is typed and private, with the swaps moved to the boundary where files and packets are read and written, proved equal by the sessions that cross that boundary.
    - 454 ‹section› Function pointers and tables {c3} [defined]
        objective: Indirect calls through recovered function-pointer types become host function pointers, and the address-to-function table of the faithful port shrinks to the addresses that are stored as data or computed.
    - 455 ‹section› The checked build is the safety net {c3} [defined]
        objective: Every liberation is an assumption with an assertion in the checked build; a nightly run of all sessions under it is what lets a card liberate a class of objects without proving each, and any assertion that fires becomes a vector and a pending line.
    - 456 ‹section› The mixed program {c3} [defined]
        objective: Liberation is per object and per function, never all at once: liberated and faithful code call each other through generated shims that the store tracks, so the program builds and runs its sessions after every single card.
    - 457 ‹section› Off the original's libraries {c3} [defined]
        objective: Dependencies ported as second images in phase 2 (a C++ runtime under its old layout) are replaced by the host's own once the types that cross the boundary are liberated, and the port links against nothing from the original platform.
    - 458 ‹section› The living model {c3} [defined]
        objective: The program's model outlives the port: it is the thing people and models query, edit and extend, and the source is one rendering of it; the measure is what a person can do in a session without leaving it: ask why, change a fact, see what the change touched, and get a build that still passes.
    - 459 ‹section› The model is an interface {c3} [defined]
        objective: Everything in the store is reachable by a stable, documented query interface (functions, types, evidence, assumptions, epochs, sessions, the reason for each name), which `ras serve`, the workbench and an agent's tools all use, and which is versioned so that a project opened in five years still opens.
    - 460 ‹section› Why: every fact answers for itself {c3} [defined]
        objective: `ras why <thing>` prints the chain behind any line of output: the instruction it came from, the passes that shaped it, the evidence for each step, the assumptions it rests on, who named it; nothing in the output is unexplained.
    - 461 ‹section› The person and the model as authors {c3} [defined]
        objective: A human edit to the emitted source (a rename, a rewritten function, a restructured file) is read back as facts and as a new candidate for that function, verified against its vectors like any pass's output, and kept if it holds; the generated code and the hand-written code are the same kind of thing.
    - 462 ‹section› Agents on the program {c3} [defined]
        objective: `ras cards` cuts the work on a port (the functions still at the machine level, the open assumptions, the unnamed, the unmatched) into cards with a per-function acceptance, so the same agent that builds asm improves a port with it, in parallel, with the verifier as the reviewer.
    - 463 ‹section› Changing the program {c3} [defined]
        objective: A modification (a fix, a widescreen patch, a new platform's input) is made in the source and checked by the sessions it should not affect and the ones it should, with the difference in behaviour reported as the session events that changed.
    - 464 ‹section› Back to the original {c3} [defined]
        objective: A change made in the source is compiled by the toolchain pack and patched into the original binary where the person wants the original format, which the matching work of phase 5 makes exact for matched functions.
    - 465 ‹section› Programs in relation {c3} [defined]
        objective: The models of sibling builds, sequels, engines shared across games and libraries shared across everything are linked: a function understood once is understood everywhere it occurs, and a public index of library and runtime functions grows with every project that agrees to contribute to it.
    - 466 ‹section› The archive {c3} [defined]
        objective: A project directory is self-contained and self-describing (the inputs' hashes, the store, the sessions, the tool versions, the proofs), so that the understanding of a program is preserved in a form that needs neither the original hardware nor this year's tools to be read.
    - 556 ‹section› P: the example ports run exact, headless, against their references {c3} [defined]
        objective: The three example ports kept outside the repository under C:/rhipper/ports (the fixed-point one, the x87/SSE software-rendered one and the C++ engine one) run headless (SDL_VIDEODRIVER=dummy, SDL_AUDIODRIVER=dummy) and agree with their 32-bit MSVC reference builds bit for bit: the same output, the same per-frame figures, no hang, no exception. Every fix goes in the engine (lift, raise, emit, runtime), never in a port's generated C. The programs are never named in code, comments, strings, tests or commit messages; a regression test is a small reference program of its own under testdata. The fixed-point port already plays its demos to the reference's figures, and the C++ engine port once started to the reference's console output (old cards 559 and 561, accepted).
      - 557 ‹task› The x87/SSE port's level change completes: no spin after the new map's models load {c4} [defined]
          objective: The software-rendered port is started on its first map with a change to the next level queued, with the arguments its project file under C:/rhipper/ports gives. The reference loads the new level and plays; the port loads the new map's models and then spins at 100% CPU forever. The console command sequences of the two are identical, so the command buffer is not it; the spin is in the map load or the first frame after it (server spawn, entity parse, the script machine, the zone allocation). Build ras in your own target, regenerate the port with `ras pipeline --project <port> --rebuild` (it lifts, emits, builds with clang and runs), and run the reference and the port headless. Find the first point where the two part (printf probes in the reference's source, rebuilt with its MSVC Win32 build with /INCREMENTAL:NO, relifted into the port, and the two outputs diffed), compare the parting function's generated C with its source, fix the engine, and add a small reference program under testdata that reproduces the shape (with `ras score --write` for the new fixture). An earlier run wrote a bytecode fixture that reproduced the spin at neither width and was not kept (old cards 600 and 606): a reproducing program needs the real cause first, and no comment may claim a cause that was not shown.
          acceptance: The port run with those arguments reaches the same console output as the reference through the first frames of the new level and does not hang; a reproducing reference program under testdata passes the emit oracle; `cargo test -q -p ra-asm-emit`
          files: crates/ra-asm-emit/src/structure.rs crates/ra-asm-emit/src/c.rs crates/ra-asm-lift/src/raise/frame.rs runtime/driver.c crates/ra-asm-analysis/src/jumptable.rs crates/ra-asm-emit/tests/oracle.rs testdata/MANIFEST.toml testdata/build.ps1
      - 558 ‹task› The software-rendered port's timedemo frames hash as the reference's, every frame {c4} [defined]
          objective: The reference is a copy of the program with the per-frame random call of its frame function turned into a `lea`, because the original's frame hashes differ from run to run (about 370 of the 970 frames of the first demo, through the dynamic-light radii); the port's project file lifts that same copy, so the old question of how to compare (old card 603) is settled. Already shown: the first demo matches on all 970 frames. Left: the second demo crashed at frame 402 on a realigned `__chkstk` frame, which old card 604 fixed, so it is rerun; the third demo differs in 53 frames (122-123, 191-195, 332-338, 409-447): find the first parting frame's function, compare its generated C with the reference's source (printf probes, rebuilt and relifted), fix the engine and add a small reference program under testdata that reproduces the shape (with `ras score --write`). Run both headless with the arguments of the port's project file; the port runs from its own bin directory. The card was sent back six times because no run of the three demos was ever shown (old card 612): the acceptance is the three runs with their frame counts, not a unit check. An earlier attempt's fixture for a variable-sized stack block is not on main; if it comes back, its oracle tests keep the strict no-goto rule unless the owner says otherwise (old card 614).
          acceptance: `cargo test -q -p ra-asm-emit` and `cargo test -q -p ra-asm-testing --test manifest` pass, and the three timedemos of the port regenerated with this branch's ras hash as the deterministic reference's on every frame, with the frame counts in the report.
          files: crates/ra-asm-lift/src/raise/promote.rs crates/ra-asm-lift/src/x86.rs runtime/rhipper.h runtime/driver.c crates/ra-asm-lift/src/raise/frame.rs testdata/MANIFEST.toml testdata/build.ps1 crates/ra-asm-emit/tests/labels.rs crates/ra-asm-emit/tests/oracle.rs
      - 582 ‹task› The dead lines after an exit are dropped on main {c2} [defined]
          objective: Split from #560. An earlier session fixed the dead lines the C emit wrote after a call that does not return (crates/ra-asm-emit/src/c.rs). Check whether that fix is on main; if not, land it with a unit test that emits a function ending in an exit call and finds no statement after it.
          acceptance: main drops the lines after an exit, with a unit test that shows it: `cargo test -q -p ra-asm-emit`
          files: crates/ra-asm-emit/src/c.rs
      - 579 ‹task› The C++ engine port's pipeline gets past build: every gen file compiles and the exe links {c3} [defined]
          objective: Split from #560. The structurer fix for the unplaced meeting block is on main (crates/ra-asm-emit/src/structure.rs, with the lines fixture of old card 580). Build ras in your own target and run `ras pipeline --project <port> --rebuild` on the C++ engine port under C:/rhipper/ports; confirm the file that used a label nothing placed compiles, then fix each further compile and link error in the engine (never in the generated C) until the port's exe links. Each fix that changes the emit gets a unit test or a fixture.
          acceptance: The port's pipeline gets past build (every gen file compiles, the exe links), shown by the pipeline's last lines in the handoff: `cargo test -q -p ra-asm-emit`
          files: crates/ra-asm-emit/src/structure.rs crates/ra-asm-emit/src/c.rs runtime/rhipper.h
      - 560 ‹task› The C++ engine port builds: every goto has its label {c4} [defined]
          objective: The C++ engine port under C:/rhipper/ports failed at build: one generated file used an undeclared label, because the structurer wrote a `goto` to a block twice and never placed the block. That fix, the dead lines after an exit and the `u64_v4u32` and `v8u16_u64` bit casts of runtime/rhipper.h are the cards before this one. When the port links, run the reference and the port headless with the arguments of the port's project file and find the first point where the two part (printf probes in the reference's source, rebuilt with its MSVC Win32 build with /INCREMENTAL:NO, relifted into the port, and the two outputs diffed), compare the parting function's generated C with its source, fix the engine, and add a small reference program under testdata that reproduces the shape. The port's console log equal to the reference's through startup and the first map load, with exit code 0, was accepted once (old card 561) but a later change to the structuring was never shown by a run (old cards 588 and 598): that run is part of this card.
          acceptance: `ras pipeline --project <port>` gets past build (every gen file compiles, the exe links) and the port's console log equals the reference's through the first map load with exit code 0; a reduced reference program with the unplaced-block shape passes the emit oracle; `cargo test -q -p ra-asm-emit`
          files: crates/ra-asm-emit/src/structure.rs crates/ra-asm-emit/src/c.rs runtime/rhipper.h crates/ra-asm-emit/tests/oracle.rs testdata/MANIFEST.toml testdata/bin/lines32.exe testdata/bin/lines32.map testdata/bin/lines64.exe testdata/bin/lines64.map testdata/build.ps1 testdata/expected/lines.txt testdata/src/lines.c
          waits-on: 579 582
      - 607 ‹task› The software-rendered port draws the whole sky: no black checkerboard {c4} [defined]
          objective: The owner played the port on 2026-11-17 (regenerated from main at a9aca0a, lifted from the deterministic copy of the reference): the sky renders as a checkerboard, alternate blocks black and the rest correct; the reference draws it whole. The sky is the software renderer's own path (the sky texture's two layers composed into one, then drawn in fixed-size spans by the sky scan routine with the time-scrolled offsets), so a span loop, the layer composition or a fixed-point step lifted wrong would show exactly this. Reproduce on the first map, which shows sky where the player starts, compare a frame of the port with the reference's (both can dump a frame; the port runs from its own bin directory), find the function whose output parts with printf probes in the reference's source (rebuilt with its MSVC Win32 build, /INCREMENTAL:NO, and relifted), fix the engine (lift, raise, emit or runtime, never the port's generated C), and add a small reference program under testdata that reproduces the shape, with its expected output and `ras score --write`.
          acceptance: `cargo test -q -p ra-asm-lift` · `cargo test -q -p ra-asm-testing --test manifest`
    - 589 ‹section› K: main's emit oracle green again {c3} [defined]
        objective: The nightly of 2026-11-17 18:08 on main failed eleven emit-oracle tests that earlier cards had made pass. Eight cards found the change that broke each test and made the port exact again, with no test ignored or loosened (old cards 590 to 597, accepted). What is left is the cost of one of those fixes in casts.
        acceptance: Every emit-oracle test named by the cards passes: `cargo test -q -p ra-asm-emit --features oracle --test oracle`
      - 611 ‹task› Section-global accesses in the MIPS and PS-X ports cost no extra casts {c3} [defined]
          objective: Naming lui-built MIPS addresses by their data globals (ce5e608, #597) fixed the control program's raw-address faults but raised the casts per mille of the four MIPS and PS-X programs on docs/scoreboard.md: control_mips 350.8 to 384.2, control_mipsel 451.8 to 498.0, gte_psx 421.1 to 523.6, hello_psx 300.7 to 415.1. Find the cast shapes the section-global accesses add in the emitted C (a field of sec_data reached through a byte pointer and an RA_U32 instead of the typed member), emit the typed access where the offset and width match a field, and bring the four rows to at or below their old values; then regenerate the board. The board on 2026-12-31 reads control_mips 376.2, control_mipsel 488.0, gte_psx 617.0, hello_psx 351.9. A first run reached only two of the four rows: control_mips cannot get there without a typed indexed access through a 32-bit sum, which the emit cannot prove exact, so the owner either relaxes the target for that row or approves that access shape as a card of its own (old card 616). A review also asked that a store through a scalar global's address written at each use be checked after a type pun.
          acceptance: `cargo test -q -p ras --test score` · `cargo test -q -p ra-asm-emit`
          files: crates/ra-asm-emit/src/c.rs crates/ra-asm-emit/src/layout.rs docs/scoreboard.md testdata/cases/emit/counter.c testdata/cases/emit/counter.cpp
    - 528 ‹section› Lift and emit speed {c3} [defined]
        objective: The first large program (112,587 functions) emits in about 17 minutes on b3ca9bf, after three superlinear passes were taken out; it took about 5 before that day's work and over 40 at its worst. The goal is a full emit under 5 minutes and a peak under 3 GB, with nothing superlinear in a function's size, and a guard that catches the next regression; the guard is a timing test, so it runs on CI only. Eight cards toward it are accepted (old cards 530 to 535, 548, 549); the measure on the large program is the owner's.
    - 529 ‹section› Emit size {c3} [defined]
        objective: The port of the first large program is 15,025,026 lines (627 MB) against the old pipeline's output of 2,957,149 (129 MB). The goal is respectably close to the old output, measured with `ras score --source` against it, with the program's largest function (91,943 lines against 7,012) the worst case; no verified column of the scoreboard goes down.
      - 542 ‹task› Coalescing runs in functions with loops {c3} [defined]
          objective: The coalescer of crates/ra-asm-emit/src/coalesce.rs skipped functions containing a `for` or a `strlen` loop. Extend its liveness to loop-carried values so they coalesce too. A worker's run reported the change written and both commands passing; it was never reviewed, so the card starts by reading what is on main. The owner measures the large program with `ras score --source` afterwards; no verified column of docs/scoreboard.md goes down.
          acceptance: `cargo test -q -p ra-asm-emit` and `cargo test -q -p ra-asm-emit --features oracle --test oracle` pass. The pairing session measures the large program itself after the card lands; the handoff needs no figures from it.
          files: crates/ra-asm-emit/src/coalesce.rs crates/ra-asm-emit/src/c.rs crates/ra-asm-emit/tests/oracle.rs
