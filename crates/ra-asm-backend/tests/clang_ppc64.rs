//! C in the words `ras decompile` writes a `PlayStation 3` module in, through a stock `clang` to
//! IR, and the IR through the back end: the path `ras rebuild` takes with `RAS_PS3_COMPILER=own`.
//! What comes out is run on the repository's PowerPC interpreter. The tests need a `clang` with
//! the 64-bit PowerPC on the path, or one in the Ubuntu of WSL, and pass without running anything
//! where there is neither.

#[path = "support/ppc64.rs"]
mod support;

use std::io::Write;
use std::process::{Command, Stdio};

use support::{check, listing};

/// The words themselves, as the C includes them.
const WORDS: &str = include_str!("../../../apps/ras/src/ps3.h");

const MODULE: &str = r#"
#define FLOATS double f1, double f2, double f3, double f4, double f5, double f6, double f7, double f8, double f9, double f10, double f11, double f12, double f13

__attribute__((noinline)) u64 F_leaf(u64 r3, u64 r4) {
    FRAME(64);
    LINK();
    U64(link + 16) = r4;
    U32(sp - 16) = r3;
    U16(sp - 11) = r4;
    u64 r9 = S32(U32(sp - 16));
    return r9 * U64(link + 16) + ROTL32(r3, r4) + U16(sp - 11);
}

u64 F_loop(u64 r3, u64 r4) {
    FRAME(128);
    u64 r9 = 0, r10 = 0, cr7;
L_fill:;
    U8(sp - 128 + r9) = r3 + r9 * 7;
    r9 = r9 + 1;
    cr7 = CMP((u64)r9, (u64)64);
    if (cr7 & 8) goto L_fill;
    r9 = 0;
L_sum:;
    r10 = ROTL64(r10, 5) ^ U64(sp - 128 + r9);
    r10 += S32(U32(sp - 126 + r9));
    r9 = Z32(r9 + 8);
    cr7 = CMP((s32)r9, (s32)56);
    if (!(cr7 & 2)) goto L_sum;
    return F_leaf(r10, r4) + r10;
}

u64 F_pointer(u64 r3, u64 r4) {
    u64 at = (u64)F_leaf;
    u64 first = CALLR(U64(at), U64(at + 8), r3, r4, 0, 0, 0, 0, 0, 0);
    return first ^ CALLR(U64(at), U64(at + 8), first, r3, 0, 0, 0, 0, 0, 0);
}

__attribute__((noinline)) u64 F_mix(u64 r3, u64 r4, u64 r5, u64 r6, u64 r7, u64 r8, u64 r9, u64 r10, FLOATS) {
    f1 = f1 * 0.5 + (double)(s64)r4 - f2;
    return WITH_F1(r3 + 1, f1);
}

u64 F_fraction(u64 r3, u64 r4) {
    double f1 = NUMBER(r3), got;
    r3 = CALLF(F_mix, r4, r4, 0, 0, 0, 0, 0, 0, f1, 1.25, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, &got);
    u64 cr7 = FCMP(got, f1);
    if (cr7 & 8) got = FCTIDZ(got), r3 += 1000;
    return BITS(got) ^ r3 << 4 ^ cr7;
}

__attribute__((noinline)) u64 F_nine(u64 r3, u64 r4, u64 r5, u64 r6, u64 r7, u64 r8, u64 r9, u64 r10, FLOATS) {
    u64 above = ENTRY_SP();
    U64(above + 48) = r3;
    return U64(above + 112) * 10 + U64(above + 120) + U64(above + 48) + r10;
}

u64 F_memory(u64 r3, u64 r4) {
    FRAME(64);
    double f1;
    U64(sp - 32) = r3;
    U64(sp - 24) = r4;
    r3 = CALLS(F_nine, 144, 2, sp - 32, r4, 0, 0, 0, 0, 0, 0, 5, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, &f1);
    return r3 + U64(sp - 32);
}

u64 F_sums(u64 r3, u64 r4) {
    u64 ca, r5 = SRAW(r3, r4, &ca), r6;
    r6 = ADD3(r3, ~r4, ca, &ca);
    r5 ^= SRAD(r3, r4, &ca) + ca;
    r5 += SLW(r3, r4) ^ SRW(r3, r4) ^ SLD(r3, r4) ^ SRD(r3, r4);
    r5 ^= CLZ32(r3) << 8 | CLZ64(r4);
    r5 += DIVW(r3, r4) ^ DIVWU(r3, r4) ^ DIVD(r3, r4) ^ DIVDU(r3, r4);
    r5 ^= MULHD(r3, r4) + MULHDU(r3, r4);
    return r5 + SWAP16(r3) + SWAP32(r3) + r6 + ROTW(r3, r4);
}

u64 F_kernel(u64 r3, u64 r4) {
    u64 r5 = UNSET(), r6 = UNSET(), r7 = UNSET(), r8 = UNSET(), r9 = UNSET(), r10 = UNSET();
    SC(403, r3, r4, r5, r6, r7, r8, r9, r10);
    SYNC();
    return r3 + r5;
}
"#;

/// The command of a `clang` that makes IR for this processor, or none.
fn clang() -> Option<Vec<&'static str>> {
    [vec!["clang"], vec!["wsl", "-d", "Ubuntu-24.04", "clang"]].into_iter().find(|command| ir(command, "int x;").is_some())
}

/// C to the IR `ras rebuild` has made of it.
fn ir(command: &[&str], source: &str) -> Option<String> {
    let mut child = Command::new(command[0])
        .args(&command[1..])
        .args([
            "--target=powerpc64-unknown-linux-gnu",
            "-mcpu=970",
            "-mno-altivec",
            "-mno-red-zone",
            "-Os",
            "-ffreestanding",
            "-fno-builtin",
        ])
        .args(["-fno-jump-tables", "-ffunction-sections", "-w", "-c", "-fno-vectorize", "-fno-slp-vectorize", "-emit-llvm", "-S"])
        .args(["-x", "c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(source.as_bytes()).ok()?;
    let output = child.wait_with_output().ok()?;
    if !output.status.success() {
        eprintln!("clang: {}", String::from_utf8_lossy(&output.stderr));
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn leaf(a: u64, b: u64) -> u64 {
    let turned = u64::from((a as u32).rotate_left(b as u32 & 31));
    (i64::from(a as i32) as u64).wrapping_mul(b).wrapping_add(turned).wrapping_add(b & 0xffff)
}

fn looped(a: u64, b: u64) -> u64 {
    let bytes: Vec<u8> = (0..64u64).map(|n| (a.wrapping_add(n * 7)) as u8).collect();
    let mut sum = 0u64;
    for at in (0..56).step_by(8) {
        sum = sum.rotate_left(5) ^ u64::from_be_bytes(bytes[at..at + 8].try_into().unwrap());
        sum = sum.wrapping_add(i64::from(i32::from_be_bytes(bytes[at + 2..at + 6].try_into().unwrap())) as u64);
    }
    leaf(sum, b).wrapping_add(sum)
}

fn fraction(a: u64, b: u64) -> u64 {
    let x = f64::from_bits(a);
    let got = (b as i64 as f64).mul_add(1.0, x * 0.5) - 1.25;
    let (field, gives) = if got < x { (8, b + 1001) } else { (if got > x { 4 } else { 2 }, b + 1) };
    let bits = if field == 8 { got as i64 as u64 } else { got.to_bits() };
    bits ^ gives << 4 ^ field
}

fn sums(a: u64, b: u64) -> u64 {
    let (n, wide) = (b as u32 & 63, b as u32 & 127);
    let word = i64::from(a as i32);
    let carry = |lost: bool| u64::from(word < 0 && lost);
    let (sraw, ca) =
        if n > 31 { ((word >> 31) as u64, carry(true)) } else { ((word >> n) as u64, carry(a as u32 & ((1u32 << n) - 1) != 0)) };
    let sum = a.wrapping_add(!b).wrapping_add(ca);
    let long = a as i64;
    let (srad, ca) =
        if wide > 63 { ((long >> 63) as u64, long < 0) } else { ((long >> wide) as u64, long < 0 && a & ((1u64 << wide) - 1) != 0) };
    let mut r = sraw ^ srad.wrapping_add(u64::from(ca));
    let low = a as u32;
    let (slw, srw) = if n > 31 { (0, 0) } else { (u64::from(low << n), u64::from(low >> n)) };
    let (sld, srd) = if wide > 63 { (0, 0) } else { (a << wide, a >> wide) };
    r = r.wrapping_add(slw ^ srw ^ sld ^ srd);
    r ^= u64::from(low.leading_zeros()) << 8 | u64::from(b.leading_zeros());
    let quotients = u64::from((a as i32).checked_div(b as i32).unwrap_or(0) as u32)
        ^ u64::from(low.checked_div(b as u32).unwrap_or(0))
        ^ long.checked_div(b as i64).unwrap_or(0) as u64
        ^ a.checked_div(b).unwrap_or(0);
    r = r.wrapping_add(quotients);
    let signed = ((i128::from(long) * i128::from(b as i64)) >> 64) as u64;
    let unsigned = ((u128::from(a) * u128::from(b)) >> 64) as u64;
    r ^= signed.wrapping_add(unsigned);
    let turned = u64::from(low.rotate_left(b as u32 & 31));
    r.wrapping_add(u64::from((a as u16).swap_bytes()))
        .wrapping_add(u64::from(low.swap_bytes()))
        .wrapping_add(sum)
        .wrapping_add(turned << 32 | turned)
}

#[test]
fn a_module_s_c_through_clang() {
    let Some(command) = clang() else {
        eprintln!("no clang for the 64-bit PowerPC here: nothing is run");
        return;
    };
    let module = ir(&command, &format!("{WORDS}{MODULE}")).expect("the module is C");
    let pairs = [
        [0u64, 0u64],
        [5, 3],
        [0x8123_4567_89ab_cdef, 9],
        [u64::MAX, u64::MAX],
        [1 << 63, u64::MAX],
        [0x8000_0000, 40],
        [0xffff_ffff_8000_0000, 0xffff_ffff],
        [0x0123_4567_89ab_cdef, 0x7fff_ffff_0000_0045],
    ];
    let all = |function: &str, expected: &dyn Fn(u64, u64) -> u64| {
        let cases: Vec<(&[u64], u64)> = pairs.iter().map(|pair| (&pair[..], expected(pair[0], pair[1]))).collect();
        check(&module, function, &cases);
    };
    all("F_leaf", &leaf);
    all("F_loop", &looped);
    all("F_pointer", &|a, b| leaf(a, b) ^ leaf(leaf(a, b), a));
    all("F_memory", &|a, b| a.wrapping_mul(10).wrapping_add(b).wrapping_add(b).wrapping_add(5).wrapping_add(a));
    all("F_sums", &sums);
    let fractions = [(8.0f64, 3u64), (-8.0, 3), (1e6, 7), (2.5, 2)].map(|(x, n)| [x.to_bits(), n]);
    let cases: Vec<(&[u64], u64)> = fractions.iter().map(|pair| (&pair[..], fraction(pair[0], pair[1]))).collect();
    check(&module, "F_fraction", &cases);
    let kernel = listing(&module, "F_kernel");
    assert!(kernel.contains(&"sc".to_owned()) && kernel.contains(&"li 11, 403".to_owned()), "{kernel:?}");
}
