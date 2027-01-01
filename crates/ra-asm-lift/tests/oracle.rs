//! The oracles of the lift. The execution oracle, which compiles the lifted fixtures with clang and
//! runs them, is the slow tier behind the `oracle` feature (`slow`); the instruction oracles here
//! run the interpreter alone and need no tool.

use std::path::{Path, PathBuf};

#[cfg(feature = "oracle")]
#[path = "oracle/slow.rs"]
mod slow;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

// region The Allegrex's integer instructions

/// Where the PSP hello's `module_start` loads: the program of the Allegrex's cases overwrites it.
const PSP_ENTRY: u64 = 0x0880_4150;
/// The operands: `$9` and `$10`; each case's result goes to `$11`.
const A: u32 = 0xf0e1_d2c3;
const B: u32 = 0x1234_5678;
const RS: u32 = 9;
const RT: u32 = 10;
const RD: u32 = 11;

fn r(op: u32, rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

fn i(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | u32::from(imm)
}

/// `lui` and `ori`: the word `v` in register `n`.
fn constant(n: u32, v: u32) -> [u32; 2] {
    [i(0x0f, 0, n, (v >> 16) as u16), i(0x0d, n, n, v as u16)]
}

/// A `SPECIAL3` byte or bit shuffle (`BSHFL`): `rd = op(rt)`.
fn shuffle(sa: u32) -> u32 {
    r(0x1f, 0, RS, RD, sa, 0x20)
}

/// `madd`, `msub` and the rest on `hi:lo` set to `B:A`, then the half `mfhi` (`0x10`) or `mflo`
/// (`0x12`) moves to the result.
fn accumulate(funct: u32, half: u32) -> Vec<u32> {
    vec![r(0, RT, 0, 0, 0, 0x11), r(0, RS, 0, 0, 0, 0x13), r(0, RS, RT, 0, 0, funct), r(0, 0, 0, RD, 0, half)]
}

/// `hi:lo` after `madd` (or `msub` with `subtract`) on `B:A` with `A * B`, by the manual's definition.
fn accumulated(subtract: bool) -> u64 {
    let acc = (u64::from(B) << 32) | u64::from(A);
    let product = (i64::from(A as i32) * i64::from(B as i32)) as u64;
    if subtract { acc.wrapping_sub(product) } else { acc.wrapping_add(product) }
}

/// Each case's words and the word its definition gives.
fn allegrex_cases() -> Vec<(&'static str, Vec<u32>, u32)> {
    let (sa, sb) = (A as i32, B as i32);
    vec![
        // ext $11, $9, 4, 12: the twelve bits from bit 4.
        ("ext", vec![r(0x1f, RS, RD, 11, 4, 0)], (A >> 4) & 0xfff),
        // ins $11, $9, 8, 8 over a copy of $10: bits 8 to 15 from the low byte of $9.
        ("ins", vec![r(0, RT, 0, RD, 0, 0x25), r(0x1f, RS, RD, 15, 8, 4)], (B & !0xff00) | ((A & 0xff) << 8)),
        ("seb", vec![shuffle(0x10)], A as u8 as i8 as i32 as u32),
        ("seh", vec![shuffle(0x18)], A as u16 as i16 as i32 as u32),
        ("wsbh", vec![shuffle(0x02)], ((A << 8) & 0xff00_ff00) | ((A >> 8) & 0x00ff_00ff)),
        ("bitrev", vec![shuffle(0x14)], A.reverse_bits()),
        ("max", vec![r(0, RS, RT, RD, 0, 0x2c)], sa.max(sb) as u32),
        ("min", vec![r(0, RS, RT, RD, 0, 0x2d)], sa.min(sb) as u32),
        ("clz", vec![r(0, RT, 0, RD, 0, 0x16)], B.leading_zeros()),
        ("clz of zero", vec![r(0, 0, 0, RD, 0, 0x16)], 32),
        ("clo", vec![r(0, RS, 0, RD, 0, 0x17)], A.leading_ones()),
        ("madd lo", accumulate(0x1c, 0x12), accumulated(false) as u32),
        ("madd hi", accumulate(0x1c, 0x10), (accumulated(false) >> 32) as u32),
        ("msub lo", accumulate(0x2e, 0x12), accumulated(true) as u32),
        ("msub hi", accumulate(0x2e, 0x10), (accumulated(true) >> 32) as u32),
    ]
}

/// The program: the operands and `setup`, then each case's words and the comparison of its result
/// with the expected word, which sets the case's bit of `v0` when they differ; `v0` is the run's
/// exit code.
fn allegrex_program(setup: &[u32], cases: &[(&str, Vec<u32>, u32)]) -> Vec<u32> {
    let mut code = vec![r(0, 0, 0, 2, 0, 0x25)];
    code.extend(constant(RS, A));
    code.extend(constant(RT, B));
    code.extend(setup);
    for (bit, (_, words, expected)) in (0..).zip(cases) {
        code.extend(words);
        code.extend(constant(12, *expected));
        // xor, sltu, sll, or: the case's bit, set when the words differ.
        code.extend([r(0, RD, 12, 13, 0, 0x26), r(0, 0, 13, 13, 0, 0x2b), r(0, 0, 13, 13, bit, 0), r(0, 2, 13, 2, 0, 0x25)]);
    }
    code.extend([0x03e0_0008, 0]);
    code
}

/// The Allegrex's own integer instructions: the PSP hello's `module_start` is overwritten with a
/// program that runs each one on two words and compares the result with the one the manual's
/// definition gives; the interpreter runs it over the mapped module.
#[test]
fn allegrex_integer_ops() {
    run_allegrex_cases(&[], &allegrex_cases());
}

/// The VFPU's singles in its storage order: register `r` of matrix `m` at column `c` is
/// `m * 4 + c + r * 32`. `C000` (matrix 0, column 0) holds 1 to 4, `C010` 10 to 40.
const C000: u32 = 0;
const C010: u32 = 1;
const C020: u32 = 2;

/// `mtv $12, reg` after `$12` is set to the single `v`.
fn vfpu_set(reg: u32, v: f32) -> Vec<u32> {
    let mut words = constant(12, v.to_bits()).to_vec();
    words.push(0x48e0_0000 | (12 << 16) | reg);
    words
}

/// `mfv $11, reg`: the single the case checks.
fn mfv(reg: u32) -> u32 {
    0x4860_0000 | (RD << 16) | reg
}

/// A quad operation of `vd`, `vs` and `vt` on the word `base`.
fn quad(base: u32, vd: u32, vs: u32, vt: u32) -> u32 {
    base | (vt << 16) | 0x8000 | (vs << 8) | 0x80 | vd
}

/// Each VFPU case's words, ending in the `mfv` of one lane, and the bits that lane holds.
fn vfpu_cases() -> Vec<(&'static str, Vec<u32>, u32)> {
    let bits = f32::to_bits;
    vec![
        ("vadd.q", vec![quad(0x6000_0000, C020, C000, C010), mfv(C020 + 32)], bits(22.0)),
        // vpfxs: lane 0 is lane 1 negated, the others as they are.
        ("vpfxs swizzle and negate", vec![0xdc01_00e5, quad(0xd000_0000, C020, C000, 0), mfv(C020)], bits(-2.0)),
        // vpfxt: lane 0 is the constant 3.
        ("vpfxt constant", vec![0xdd00_11e4, quad(0x6000_0000, C020, C000, C010), mfv(C020)], bits(4.0)),
        // vpfxd: lane 1 keeps its value, 22 from the case before the last.
        (
            "vpfxd mask",
            vec![quad(0x6000_0000, C020, C000, C010), 0xde00_0200, quad(0xd000_0000, C020, C000, 0), mfv(C020 + 32)],
            bits(22.0),
        ),
        // vpfxd: lane 2 saturates to [-1, 1].
        ("vpfxd saturate", vec![0xde00_0030, quad(0xd000_0000, C020, C000, 0), mfv(C020 + 64)], bits(1.0)),
        ("vscl.q", vec![quad(0x6500_0000, C020, C000, C010), mfv(C020 + 64)], bits(30.0)),
        ("vmin.q", vec![quad(0x6d00_0000, C020, C000, C010), mfv(C020 + 32)], bits(2.0)),
        ("vslt.q", vec![quad(0x6f80_0000, C020, C000, C010), mfv(C020 + 96)], bits(1.0)),
        // sv.q C010, -32($sp), then lv.q C020 from there.
        ("lv.q and sv.q", vec![0xfba1_ffe0, 0xdba2_ffe0, mfv(C020 + 32)], bits(20.0)),
        ("vcst.s pi", vec![0xd069_0000 | C020, mfv(C020)], bits(std::f32::consts::PI)),
        ("vfim.s", vec![0xdf80_3e00 | (C020 << 16), mfv(C020)], bits(1.5)),
        ("vf2iz.s", vec![0xd220_0000 | (C010 << 8) | C020, mfv(C020)], 10),
    ]
}

/// The Allegrex's VFPU: `C000` and `C010` set through `mtv`, then each operation and prefix on
/// them, its lane moved out with `mfv` and compared with the bits the manual's definition gives.
#[test]
fn allegrex_vfpu_ops() {
    let mut setup = Vec::new();
    for (k, v) in (0..4u32).zip([1.0f32, 2.0, 3.0, 4.0]) {
        setup.extend(vfpu_set(C000 + 32 * k, v));
        setup.extend(vfpu_set(C010 + 32 * k, v * 10.0));
    }
    run_allegrex_cases(&setup, &vfpu_cases());
}

/// Overwrites the PSP hello's `module_start` with the program of `setup` and `cases`, which must
/// lift without a trap, and runs it at the machine level over the mapped module.
fn run_allegrex_cases(setup: &[u32], cases: &[(&str, Vec<u32>, u32)]) {
    assert!(cases.len() < 32, "a case's bit in the exit code");
    let mut image = ra_asm_pe::load(&root().join("testdata/psp/hello.prx")).unwrap();
    assert_eq!((image.platform(), image.entry_point()), (Some("psp"), Some(PSP_ENTRY)), "the PSP hello");
    let bytes: Vec<u8> = allegrex_program(setup, cases).iter().flat_map(|w| w.to_le_bytes()).collect();
    image.write(PSP_ENTRY, &bytes).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, options);
    let coverage = ra_asm_lift::coverage(&analysis, &lifted);
    let trapped: Vec<_> = coverage.functions.iter().filter(|(entry, ..)| *entry == PSP_ENTRY).collect();
    assert!(trapped.is_empty(), "the program traps: {trapped:?}\n{:?}", lifted.warnings);
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Machine);
    let signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    lifted.entry = Some(PSP_ENTRY);
    let outcome = ra_asm_lift::run::run(&image, &lifted, &signatures, &ra_asm_lift::run::Options::default()).unwrap();
    assert_eq!(outcome.stop, None, "the run stopped ({} steps)", outcome.steps);
    let wrong: Vec<_> = (0..).zip(cases).filter(|(bit, _)| outcome.exit as u32 & (1 << bit) != 0).map(|(_, (name, ..))| *name).collect();
    assert!(wrong.is_empty(), "the lift differs from the manual on {wrong:?}");
}

/// The PSP hello from its `module_start`, at the machine level over the mapped module: the thread
/// the start creates, the C library's set-up in it (its locks, its descriptors, its heap) and the
/// program's writes, to `sceKernelExitGame`; what it prints is `testdata/psp/hello.txt`. The calls
/// across the boundary show the prints are `sceIoWrite`s on descriptor 1, each answered with its
/// length, and that the run ended in `sceKernelExitGame`, not in `main`'s return.
#[test]
fn psp_hello_prints() {
    use ra_asm_ir::interp::{Stop, Value};
    let image = ra_asm_pe::load(&root().join("testdata/psp/hello.prx")).unwrap();
    let analysis = ra_asm_analysis::analyze(&image);
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, options);
    let coverage = ra_asm_lift::coverage(&analysis, &lifted);
    // The C library's interrupt switch is the kernel's alone to run: in a user program it traps.
    let traps: Vec<_> = coverage.uncovered.iter().filter(|u| !matches!(u.mnemonic.as_str(), "mfic" | "mtic")).collect();
    assert!(traps.is_empty(), "the image traps: {traps:?}");
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Machine);
    let signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    lifted.entry = Some(PSP_ENTRY);
    let run_options = ra_asm_lift::run::Options { session: true, ..ra_asm_lift::run::Options::default() };
    let outcome = ra_asm_lift::run::run(&image, &lifted, &signatures, &run_options).unwrap();
    assert_eq!(outcome.stop, None, "the run stopped ({} steps)", outcome.steps);
    assert_eq!(outcome.exit, 0);
    let expected = std::fs::read_to_string(root().join("testdata/psp/hello.txt")).unwrap().replace("\r\n", "\n");
    assert_eq!(String::from_utf8_lossy(&outcome.output), expected);
    let writes: Vec<_> = outcome.boundary.iter().filter(|c| c.name == "sceIoWrite").collect();
    assert_eq!(writes.len(), 2, "the greeting and the number");
    for call in writes {
        let (fd, length) = (call.args[0].as_u64() as u32, call.args[2].as_u64() as u32);
        assert_eq!(fd, 1, "a write to standard output");
        assert!(matches!(call.result, Ok(Value::Int(n)) if n == u128::from(length)), "{:?} for {length} bytes", call.result);
    }
    let last = outcome.boundary.last().map(|c| (c.name.as_str(), &c.result));
    assert!(matches!(last, Some(("sceKernelExitGame", Err(Stop::Exit(0))))), "the last call: {last:?}");
}

// endregion

// region The Nintendo 64

/// Where `hello.elf` links the libdragon hello's `main` and `sum`.
const N64_MAIN: u64 = 0x8000_ea00;
const N64_SUM: u64 = 0x8000_e9c0;
/// The IR instructions the run takes at most: `main` returns to the start routine, which falls
/// into `_abort`, a loop on itself, as a console has nothing to return to.
const N64_LIMIT: u64 = 50_000_000;

/// The libdragon hello from its ROM, at the machine level from the start routine: the boot code's
/// report in the RSP's memory, the constructors, `debug_init_emulog`'s probe of the ISViewer and
/// the two prints through it, which are `testdata/n64/hello.txt`. The ROM's functions are named by
/// the `hello.elf` beside it, so `main`'s calls are libdragon's and newlib's by name.
#[test]
fn n64_hello_prints() {
    let image = ra_asm_pe::load(&root().join("testdata/n64/hello.z64")).unwrap();
    assert_eq!(image.platform(), Some("n64"));
    let analysis = ra_asm_analysis::analyze(&image);
    let options = ra_asm_lift::LiftOptions { standalone: false, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(&image, &analysis, options);
    let coverage = ra_asm_lift::coverage(&analysis, &lifted);
    let own: Vec<_> = coverage.functions.iter().filter(|(entry, ..)| matches!(*entry, N64_MAIN | N64_SUM)).collect();
    assert!(own.is_empty(), "the program's own code traps: {own:?}\n{:?}", lifted.warnings);
    let main = &analysis.functions[&N64_MAIN];
    assert!(!image.warnings.iter().any(|w| w.starts_with("symbols:")), "{:?}", image.warnings);
    // The ELF's names, as the symbols have them: the port's own names step aside from the host C
    // library's (`fprintf_`).
    let mut called: Vec<&str> = main.calls.iter().filter_map(|c| analysis.functions.get(c)).filter_map(|f| f.symbol.as_deref()).collect();
    called.sort_unstable();
    called.dedup();
    assert_eq!(called, ["debug_init_emulog", "fprintf", "fwrite", "sum"], "main's calls by name");
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Machine);
    let signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    let run_options = ra_asm_lift::run::Options { limit: N64_LIMIT, ..ra_asm_lift::run::Options::default() };
    let outcome = ra_asm_lift::run::run(&image, &lifted, &signatures, &run_options).unwrap();
    let expected = std::fs::read_to_string(root().join("testdata/n64/hello.txt")).unwrap().replace("\r\n", "\n");
    assert_eq!(String::from_utf8_lossy(&outcome.output), expected, "the run stopped with {:?} ({} steps)", outcome.stop, outcome.steps);
    assert!(outcome.stop.as_deref().is_some_and(|s| s.contains("limit")), "the run ended in {:?}, not in `_abort`'s loop", outcome.stop);
}

// endregion
