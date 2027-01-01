//! C through a stock `clang` to IR, and the IR through the back end: the whole path a program
//! takes. The test needs a `clang` on the path, or one in the Ubuntu of WSL, and passes without
//! running anything where there is neither.
//!
//! `clang` has no SuperH target, so the IR is made for a 32-bit MIPS of the same byte order:
//! the IR of a freestanding C file depends on its target only in the data layout, and the
//! back end reads the layout from the IR.

#![allow(clippy::doc_markdown, clippy::cast_precision_loss, reason = "the expected values are Rust's own arithmetic on the same numbers")]

mod support;

use std::io::Write;
use std::process::{Command, Stdio};

use ra_asm_backend::{RUNTIME, SuperH};
use support::check_on;

const INTEGERS: &str = r#"
typedef unsigned int u32;
typedef unsigned long long u64;

struct point { short x; signed char tag; int y; };

static const char text[] = "the quick brown fox";
static struct point points[6];

static u32 hash(const char *s) {
    u32 h = 2166136261u;
    while (*s) { h ^= (unsigned char)*s++; h *= 16777619u; }
    return h;
}

static int classify(int c) {
    switch (c) {
    case 'a': case 'e': case 'i': case 'o': case 'u': return 1;
    case ' ': return 2;
    case 'q': return 7;
    case 'x': return 9;
    default: return 0;
    }
}

__attribute__((noinline)) static u64 mix(u64 a, u32 b) {
    return (a * 6364136223846793005ull + b) ^ (a >> 29);
}

u32 entry(u32 seed, u32 rounds) {
    u32 acc = hash(text) ^ seed;
    u64 wide = seed;
    for (u32 i = 0; i < 6; i++) {
        points[i].x = (short)(seed * (i + 1));
        points[i].tag = (signed char)(i - 3);
        points[i].y = (int)(acc >> i);
    }
    for (u32 r = 0; r < rounds; r++) {
        for (const char *p = text; *p; p++) acc = acc * 31 + (u32)classify(*p) + (u32)(p - text);
        wide = mix(wide, acc);
        struct point *q = &points[r % 6];
        acc += (u32)q->x + (u32)q->tag * 3u + (u32)q->y / (r + 1);
        acc ^= (u32)(wide % 1000003u);
    }
    return acc ^ (u32)(wide >> 32);
}
"#;

fn entry(seed: u32, rounds: u32) -> u32 {
    let text = b"the quick brown fox";
    let hash = text.iter().fold(2_166_136_261u32, |h, &c| (h ^ u32::from(c)).wrapping_mul(16_777_619));
    let mut acc = hash ^ seed;
    let mut wide = u64::from(seed);
    let points: Vec<(i16, i8, i32)> =
        (0..6u32).map(|i| (seed.wrapping_mul(i + 1) as i16, (i as i32 - 3) as i8, (acc >> i) as i32)).collect();
    for r in 0..rounds {
        for (at, &c) in text.iter().enumerate() {
            let class = match c {
                b'a' | b'e' | b'i' | b'o' | b'u' => 1,
                b' ' => 2,
                b'q' => 7,
                b'x' => 9,
                _ => 0,
            };
            acc = acc.wrapping_mul(31).wrapping_add(class).wrapping_add(at as u32);
        }
        wide = (wide.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(u64::from(acc))) ^ (wide >> 29);
        let (x, tag, y) = points[(r % 6) as usize];
        acc = acc.wrapping_add((x as u32).wrapping_add((tag as u32).wrapping_mul(3)).wrapping_add(y as u32 / (r + 1)));
        acc ^= (wide % 1_000_003) as u32;
    }
    acc ^ (wide >> 32) as u32
}

const FLOATS: &str = r"
typedef unsigned int u32;

__attribute__((noinline)) static double scale(float s, double by) { return s * by; }

u32 fentry(u32 n) {
    float s = 0.0f;
    for (u32 i = 1; i <= n; i++) s += 1.0f / (float)i * ((i & 1) ? 1.0f : -0.5f);
    double d = scale(s, 3.25);
    if (d < 0.0) d = -d;
    return (u32)(int)(d * 1000.0) + (u32)(s > 0.25f);
}
";

fn fentry(n: u32) -> u32 {
    let mut s = 0f32;
    for i in 1..=n {
        s += 1.0 / i as f32 * if i & 1 == 1 { 1.0 } else { -0.5 };
    }
    let d = (f64::from(s) * 3.25).abs();
    ((d * 1000.0) as i32 as u32).wrapping_add(u32::from(s > 0.25))
}

/// The command of a `clang` that answers, or none.
fn clang() -> Option<Vec<&'static str>> {
    [vec!["clang"], vec!["wsl", "-d", "Ubuntu-24.04", "clang"]].into_iter().find(|command| {
        Command::new(command[0])
            .args(&command[1..])
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    })
}

/// A C source to optimized IR for a 32-bit target of one byte order.
fn ir(command: &[&str], target: SuperH, source: &str) -> String {
    let triple = if target == SuperH::Sh2 { "--target=mips-unknown-elf" } else { "--target=mipsel-unknown-elf" };
    let mut child = Command::new(command[0])
        .args(&command[1..])
        .args([triple, "-O2", "-ffreestanding", "-fno-builtin", "-S", "-emit-llvm", "-x", "c", "-", "-o", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("clang answered a moment ago");
    child.stdin.take().expect("the pipe was asked for").write_all(source.as_bytes()).expect("clang reads its input");
    let output = child.wait_with_output().expect("clang ends");
    assert!(output.status.success(), "clang: {}", String::from_utf8_lossy(&output.stderr));
    String::from_utf8(output.stdout).expect("IR is text")
}

#[test]
fn c_through_clang() {
    let Some(command) = clang() else {
        eprintln!("no clang here: nothing is run");
        return;
    };
    for target in [SuperH::Sh4, SuperH::Sh2] {
        let module = ir(&command, target, INTEGERS);
        let expected: Vec<([u32; 2], u32)> =
            [(0u32, 0u32), (1, 1), (0xdead_beef, 7), (12345, 40)].iter().map(|&(s, r)| ([s, r], entry(s, r))).collect();
        let cases: Vec<(&[u32], u32)> = expected.iter().map(|(args, value)| (&args[..], *value)).collect();
        check_on(target, &[&module, RUNTIME], "entry", &cases);
    }
    let module = ir(&command, SuperH::Sh4, FLOATS);
    check_on(SuperH::Sh4, &[&module], "fentry", &[(&[0], fentry(0)), (&[1], fentry(1)), (&[10], fentry(10)), (&[1000], fentry(1000))]);
}
