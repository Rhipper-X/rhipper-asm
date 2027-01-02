//! The functions of a `PlayStation 3` program or module as functions of C.
//!
//! A function of the processor's code becomes one of C with the same registers for its arguments
//! and its result, so that either may call the other: the registers are locals, the arguments the
//! processor's convention passes in registers are parameters, and what the code kept below the
//! stack pointer it was entered with is kept in a buffer of the function's own. What it reads
//! above that, where a caller passes the arguments past the eighth, is read where it really is.
//!
//! The C is at the level of the registers: an instruction is a statement, a branch a `goto`. A
//! function that does what this has no words for stays as its machine code, and is said with why
//! in `functions.txt` ([`Kept`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use ra_asm_format::ps3::module::{LOAD, Module};

/// The header the C is written against.
const HEADER: &str = include_str!("ps3.h");

/// The registers by number: the general ones, those of numbers with fractions, the fields of the
/// condition register, and the rest.
const F: u32 = 32;
const CR: u32 = 64;
const LR: u32 = 72;
const CTR: u32 = 73;
const CA: u32 = 74;
const VRSAVE: u32 = 75;
/// The registers of the vector unit.
const V: u32 = 76;
/// No register: what a callee gave in the first register of numbers with fractions, as what a
/// return may give on. It is only in the sets of what is read after an instruction.
const PASSED: u32 = 108;

type Set = u128;

fn bit(register: u32) -> Set {
    1 << register
}

fn name(register: u32) -> String {
    match register {
        0..32 => format!("r{register}"),
        32..64 => format!("f{}", register - F),
        64..72 => format!("cr{}", register - CR),
        LR => "lr".to_owned(),
        CTR => "ctr".to_owned(),
        CA => "ca".to_owned(),
        76..108 => format!("v{}", register - V),
        _ => "vrsave".to_owned(),
    }
}

/// Why a function stays as its machine code.
type Kept = String;

/// What a function takes: how many of the registers of whole numbers from `r3` on, how many of
/// those of numbers with fractions from `f1` on, and how many words of its caller's stack.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Takes {
    whole: u8,
    fractions: u8,
    stack: u8,
    /// It may read any number of words of its caller's stack.
    open: bool,
}

/// Whom a call is of.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Callee {
    At(u32),
    /// Through the register named: the count register, as a call through a pointer is made.
    Through(&'static str),
}

/// Where control goes after an instruction.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Flow {
    Next,
    Jump(u32),
    /// To an address if a condition holds.
    Branch(u32, String),
    /// Back to the caller, always or if a condition holds.
    Return(Option<String>),
    Call(Callee),
    /// A call made if a condition holds.
    CallIf(Callee, String),
    /// A jump through a register, which leaves the function.
    Leave(Callee),
    /// A jump through a table of places in the function: the register that has four times the
    /// number of the place, and the places.
    Switch(u32, Vec<u32>),
    Stop,
}

/// What is known and kept while a function's instructions are read in their order.
#[derive(Debug, Clone, PartialEq, Eq)]
struct State {
    /// The registers that hold the stack pointer of the entry plus a constant.
    sp: [Option<i32>; 32],
    /// The registers that hold a number the code says: with one that has the stack pointer they
    /// are the address of what only two registers reach, as a vector is.
    numbers: [Option<i32>; 32],
    /// The words for a callee's arguments in memory that were written since the last call.
    slots: u32,
    /// The registers of arguments that have what may be one: all as the function is entered,
    /// and after a call those of its results and what was written since. Of numbers with
    /// fractions by the register's number, of whole ones from `r3` on.
    fractions: u16,
    ints: u8,
    /// No call was made since the function was entered: its arguments are where they were.
    fresh: bool,
    /// The registers a call left as it pleased and nothing wrote since: all that a function
    /// need not keep but the two of its result.
    stale: Set,
    /// The registers a function keeps for its caller that nothing wrote since the entry, and
    /// those of them (and the link register) that were put in the function's frame.
    unset: Set,
    saved: Set,
    /// The vector unit's registers of arguments that the function wrote since it was entered or
    /// since its last call, by the register's number: its locals have what the unit's own do not.
    vectors: u16,
    /// The first register of numbers with fractions is as a call left it: what the callee gave
    /// there, if it gave anything.
    given: bool,
}

/// The registers a function keeps for its caller.
fn kept_for_caller() -> Set {
    (14..32).fold(0, |all, n| all | bit(n) | bit(F + n))
}

/// The registers of the vector unit a function keeps for its caller.
fn kept_vectors() -> Set {
    (20..32).fold(0, |all, n| all | bit(V + n))
}

/// Those that have nothing a function may read as it is entered: all but the twelve of the
/// arguments.
fn unset_vectors() -> Set {
    (14..20).fold(kept_vectors() | bit(V) | bit(V + 1), |all, n| all | bit(V + n))
}

/// The registers that have nothing a function may read as it is entered: those it keeps for
/// its caller, but to put them away, and those that are nobody's.
fn unset() -> Set {
    kept_for_caller() | unset_vectors() | bit(0) | bit(11) | bit(12) | bit(CTR) | bit(CA) | bit(F)
}

/// The registers that have nothing of use after a call.
fn stale() -> Set {
    let mut all = bit(0) | bit(CTR) | bit(CA) | bit(F);
    for n in 4..13 {
        all |= bit(n);
    }
    for n in 2..14 {
        all |= bit(F + n);
    }
    // Of the vector unit's, all that a function need not keep but the one of its result.
    for n in (0..20).filter(|&n| n != 2) {
        all |= bit(V + n);
    }
    all
}

impl State {
    fn meet(&mut self, other: &Self) -> bool {
        let before = self.clone();
        for (mine, theirs) in self.sp.iter_mut().zip(&other.sp) {
            if mine != theirs {
                *mine = None;
            }
        }
        for (mine, theirs) in self.numbers.iter_mut().zip(&other.numbers) {
            if mine != theirs {
                *mine = None;
            }
        }
        self.slots |= other.slots;
        self.fractions |= other.fractions;
        self.ints |= other.ints;
        self.fresh &= other.fresh;
        self.stale |= other.stale;
        self.unset &= other.unset;
        self.saved &= other.saved;
        self.vectors |= other.vectors;
        self.given |= other.given;
        *self != before
    }
}

/// One instruction, read: its statements, and what it reads and writes.
#[derive(Debug, Clone)]
struct Ctx {
    state: State,
    reads: Set,
    writes: Set,
    out: Vec<String>,
    /// The lowest place below the entry's stack pointer that is named.
    low: i32,
    link: bool,
    above: bool,
    /// How many words of the caller's arguments in memory are read.
    stack: u8,
    /// The address of the caller's arguments in memory is taken.
    open: bool,
    /// The entry's stack pointer is named as a value.
    frame: bool,
    /// The address the loader writes a half of into this instruction, and which half.
    moved: Option<(u8, String)>,
    /// The registers read only to be put in the function's frame.
    saves: Set,
    /// What shows that this is no function's start but code of the middle of one.
    piece: Option<String>,
}

impl Ctx {
    fn new(state: State) -> Self {
        Self {
            state,
            reads: 0,
            writes: 0,
            out: Vec::new(),
            low: 0,
            link: false,
            above: false,
            stack: 0,
            open: false,
            frame: false,
            moved: None,
            saves: 0,
            piece: None,
        }
    }

    fn g(&mut self, n: u32) -> String {
        self.reads |= bit(n);
        name(n)
    }

    fn gw(&mut self, n: u32) -> String {
        self.writes |= bit(n);
        if n < 32 {
            self.state.sp[n as usize] = None;
            self.state.numbers[n as usize] = None;
        }
        if (F + 1..F + 14).contains(&n) {
            self.state.fractions |= 1 << (n - F);
        }
        if (3..11).contains(&n) {
            self.state.ints |= 1 << (n - 3);
        }
        if (V + 2..V + 14).contains(&n) {
            self.state.vectors |= 1 << (n - V);
        }
        if n == F + 1 {
            self.state.given = false;
        }
        name(n)
    }

    fn say(&mut self, text: String) {
        self.out.push(text);
    }

    /// The address that is the entry's stack pointer plus a constant.
    fn place(&mut self, o: i32) -> String {
        if o < 0 {
            self.low = self.low.min(o);
            format!("sp - {}", -i64::from(o))
        } else if o < 48 {
            self.link = true;
            format!("link + {o}")
        } else {
            self.above = true;
            format!("above + {o}")
        }
    }

    /// The entry's stack pointer plus a constant as a value a register holds.
    fn value(&mut self, o: i32) -> String {
        if o == 0 {
            self.frame = true;
            "sp".to_owned()
        } else {
            self.place(o)
        }
    }

    /// The address a register and a displacement make, and what is known of it.
    fn ea(&mut self, ra: u32, d: i32) -> (String, Option<i32>) {
        if let Some((4 | 57, whole)) = &self.moved {
            let half = format!("LO({whole})");
            self.moved = None;
            return (if ra == 0 { half } else { format!("{} + {half}", self.g(ra)) }, None);
        }
        if ra != 0 {
            if let Some(k) = self.state.sp[ra as usize] {
                let o = k + d;
                return (self.place(o), Some(o));
            }
        }
        if ra == 0 {
            return (format!("{}", i64::from(d) as u32), None);
        }
        let r = self.g(ra);
        (offset(&r, i64::from(d)), None)
    }

    /// What two registers come to when added, if that is the entry's stack pointer and a number.
    fn both(&self, ra: u32, rb: u32) -> Option<i32> {
        let (a, b) = (ra as usize, rb as usize);
        let State { sp, numbers, .. } = &self.state;
        if ra == 0 {
            return sp[b];
        }
        sp[a].zip(numbers[b]).or(sp[b].zip(numbers[a])).and_then(|(k, n)| k.checked_add(n))
    }

    /// The address two registers make, and what is known of it.
    fn eax(&mut self, ra: u32, rb: u32) -> (String, Option<i32>) {
        if let Some(o) = self.both(ra, rb) {
            return (self.place(o), Some(o));
        }
        let b = self.g(rb);
        (if ra == 0 { b } else { format!("{} + {b}", self.g(ra)) }, None)
    }

    fn loaded(&mut self, known: Option<i32>) {
        if let Some(o) = known.filter(|&o| o >= 112) {
            self.stack = self.stack.max(((o - 112) / 8 + 1).min(32) as u8);
        }
    }

    fn stored(&mut self, known: Option<i32>) {
        if let (Some(o), Some(k)) = (known, self.state.sp[1]) {
            let from = o - k;
            // Past the function's own frame are its caller's words, which are no arguments of
            // what it calls: only what it goes on as, with the stack put back, finds its own there.
            if (112..112 + 8 * 16).contains(&from) && (o < 0 || k >= 0) {
                self.state.slots |= 1 << ((from - 112) / 8);
            }
        }
    }

    /// `cr0` as the result of an instruction that records compares with zero.
    fn record(&mut self, result: &str, rc: bool) {
        if rc {
            let cr = self.gw(CR);
            self.say(format!("{cr} = CMP((s64){result}, 0);"));
        }
    }
}

/// A register's name with a constant added.
fn offset(r: &str, d: i64) -> String {
    match d {
        0 => r.to_owned(),
        d if d > 0 => format!("{r} + {d}"),
        d => format!("{r} - {}", -d),
    }
}

/// A constant as C writes it.
fn constant(value: i64) -> String {
    if (-0x8000..0x1_0000).contains(&value) { format!("{value}") } else { format!("{:#x}ull", value as u64) }
}

/// The mask of the bits from `mb` to `me`, the first being the highest of 64, around the end if
/// `mb` is past `me`.
fn mask(mb: u32, me: u32) -> u64 {
    let (from, to) = (!0u64 >> mb, !0u64 << (63 - me));
    if mb <= me { from & to } else { from | to }
}

/// The condition a branch is taken under; none if it always is.
fn condition(w: u32, c: &mut Ctx) -> Option<String> {
    let (bo, bi) = ((w >> 21) & 31, (w >> 16) & 31);
    let mut parts = Vec::new();
    if bo & 4 == 0 {
        c.reads |= bit(CTR);
        c.writes |= bit(CTR);
        parts.push(format!("--ctr {} 0", if bo & 2 != 0 { "==" } else { "!=" }));
    }
    if bo & 16 == 0 {
        let field = c.g(CR + bi / 4);
        let holds = format!("{field} & {}", 8 >> (bi & 3));
        parts.push(if bo & 8 != 0 { format!("({holds})") } else { format!("!({holds})") });
    }
    (!parts.is_empty()).then(|| parts.join(" && "))
}

/// What a trap compares for.
fn trap(to: u32, a: &str, b: &str, wide: bool) -> String {
    let (signed, unsigned) = if wide { ("s64", "u64") } else { ("s32", "u32") };
    let mut parts = Vec::new();
    for (flag, how, ty) in [(16, "<", signed), (8, ">", signed), (4, "==", unsigned), (2, "<", unsigned), (1, ">", unsigned)] {
        if to & flag != 0 {
            parts.push(format!("({ty}){a} {how} ({ty}){b}"));
        }
    }
    if parts.is_empty() { "0".to_owned() } else { parts.join(" || ") }
}

/// Reads one instruction: its statements go to the context, and where control goes is given.
#[expect(clippy::too_many_lines, reason = "one arm an instruction")]
fn step(w: u32, pc: u32, c: &mut Ctx) -> Result<Flow, Kept> {
    let op = w >> 26;
    let (rt, ra, rb) = ((w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31);
    let rs = rt;
    let simm = i32::from(w as u16 as i16);
    let uimm = u64::from(w & 0xffff);
    let rc = w & 1 != 0;
    let xo = (w >> 1) & 0x3ff;
    let unknown = || Err(format!("an instruction this has no words for, {w:#010x}"));
    match op {
        2 | 3 => {
            let a = c.g(ra);
            if rt == 31 && ra == 0 && simm == 0 {
                c.say("TRAP();".to_owned());
                return Ok(Flow::Stop);
            }
            c.say(format!("if ({}) TRAP();", trap(rt, &a, &simm.to_string(), op == 2)));
        }
        7 => {
            let a = c.g(ra);
            let d = c.gw(rt);
            c.say(format!("{d} = {a} * (u64){simm};"));
        }
        8 | 12 | 13 => {
            let a = c.g(ra);
            c.writes |= bit(CA);
            let d = c.gw(rt);
            let (a, carry) = if op == 8 { (format!("~{a}"), 1) } else { (a, 0) };
            c.say(format!("{d} = ADD3({a}, (u64){simm}, {carry}, &ca);"));
            c.record(&d, op == 13);
        }
        10 | 11 => {
            let wide = w >> 21 & 1 != 0;
            let a = c.g(ra);
            let field = c.gw(CR + (w >> 23 & 7));
            let ty = match (op, wide) {
                (10, false) => "u32",
                (10, true) => "u64",
                (_, false) => "s32",
                (_, true) => "s64",
            };
            let b = if op == 10 { format!("({ty}){uimm}") } else { format!("({ty}){simm}") };
            c.say(format!("{field} = CMP(({ty}){a}, {b});"));
        }
        14 | 15 if c.moved.is_some() => {
            let half = match (op, c.moved.take()) {
                (14, Some((4, whole))) => format!("LO({whole})"),
                (15, Some((6, whole))) => format!("HA({whole})"),
                (15, Some((5, whole))) => format!("HI({whole})"),
                _ => return Err("an address in its code that the loader changes".to_owned()),
            };
            let text = if ra == 0 { half } else { format!("{} + {half}", c.g(ra)) };
            let d = c.gw(rt);
            c.say(format!("{d} = {text};"));
        }
        24 if matches!(c.moved, Some((4, _))) => {
            let Some((_, whole)) = c.moved.take() else { return unknown() };
            let s = c.g(rs);
            let d = c.gw(ra);
            c.say(format!("{d} = {s} | LO16({whole});"));
        }
        25 if matches!(c.moved, Some((5 | 6, _))) => {
            let Some((kind, whole)) = c.moved.take() else { return unknown() };
            let s = c.g(rs);
            let d = c.gw(ra);
            c.say(format!("{d} = {s} | ({}({whole}) & 0xffff0000ull);", if kind == 6 { "HA" } else { "HI" }));
        }
        14 | 15 => {
            let value = if op == 14 { i64::from(simm) } else { i64::from(simm) << 16 };
            let known = if ra == 0 || op == 15 { None } else { c.state.sp[ra as usize] };
            if let Some(k) = known {
                let o = k + simm;
                let text = c.value(o);
                // The address of what a caller passed in memory: it may read any number of them.
                c.open |= o >= 48;
                let d = c.gw(rt);
                c.say(format!("{d} = {text};"));
                c.state.sp[rt as usize] = Some(o);
            } else if ra == 0 {
                let d = c.gw(rt);
                c.say(format!("{d} = {};", constant(value)));
                c.state.numbers[rt as usize] = i32::try_from(value).ok();
            } else {
                let a = c.g(ra);
                let d = c.gw(rt);
                c.say(format!("{d} = {};", offset(&a, value)));
            }
        }
        16 => {
            if w & 2 != 0 {
                return Err("a branch to a fixed address".to_owned());
            }
            let target = pc.wrapping_add_signed(i32::from((w & 0xfffc) as u16 as i16));
            if w & 1 != 0 {
                return match condition(w, c) {
                    Some(holds) if target != pc + 4 => Ok(Flow::CallIf(Callee::At(target), holds)),
                    _ => Err("a call that only reads where it is".to_owned()),
                };
            }
            return Ok(match condition(w, c) {
                Some(holds) => Flow::Branch(target, holds),
                None => Flow::Jump(target),
            });
        }
        17 => {
            let number = c.g(11);
            let arguments: Vec<String> = (3..11).map(|n| c.g(n)).collect();
            // The kernel gives its results in the registers of the arguments.
            for n in 3..11 {
                c.gw(n);
            }
            c.say(format!("SC({number}, {});", arguments.join(", ")));
        }
        18 => {
            if w & 2 != 0 {
                return Err("a branch to a fixed address".to_owned());
            }
            let target = pc.wrapping_add_signed(((w & 0x03ff_fffc) as i32) << 6 >> 6);
            if w & 1 == 0 {
                return Ok(Flow::Jump(target));
            }
            if target == pc + 4 {
                return Err("a call that only reads where it is".to_owned());
            }
            return Ok(Flow::Call(Callee::At(target)));
        }
        4 => return vectors(w, c),
        19 => match xo {
            16 | 528 => {
                let through = if xo == 16 { "lr" } else { "ctr" };
                let holds = condition(w, c);
                return match (xo, rc, holds) {
                    (16, false, holds) => Ok(Flow::Return(holds)),
                    (528, false, None) => {
                        c.reads |= bit(CTR);
                        Ok(Flow::Leave(Callee::Through(through)))
                    }
                    (528, true, None) => {
                        c.reads |= bit(CTR);
                        Ok(Flow::Call(Callee::Through(through)))
                    }
                    _ => Err("a call through a register under a condition, or back through the link".to_owned()),
                };
            }
            0 => {
                let from = c.g(CR + (w >> 18 & 7));
                let to = c.gw(CR + (w >> 23 & 7));
                c.say(format!("{to} = {from};"));
            }
            33 | 129 | 193 | 225 | 257 | 289 | 417 | 449 => {
                let part = |c: &mut Ctx, b: u32| format!("!!({} & {})", c.g(CR + b / 4), 8 >> (b & 3));
                let (a, b) = (part(c, ra), part(c, rb));
                let holds = match xo {
                    33 => format!("!({a} | {b})"),
                    129 => format!("{a} & !{b}"),
                    193 => format!("{a} ^ {b}"),
                    225 => format!("!({a} & {b})"),
                    257 => format!("{a} & {b}"),
                    289 => format!("!({a} ^ {b})"),
                    417 => format!("{a} | !{b}"),
                    _ => format!("{a} | {b}"),
                };
                c.reads |= bit(CR + rt / 4);
                let field = c.gw(CR + rt / 4);
                c.say(format!("CRBIT({field}, {}, {holds});", 8 >> (rt & 3)));
            }
            150 => c.say("ISYNC();".to_owned()),
            _ => return unknown(),
        },
        20 | 21 | 23 => {
            let (mb, me) = ((w >> 6) & 31, (w >> 1) & 31);
            let m = mask(mb + 32, me + 32);
            let s = c.g(rs);
            let text = match op {
                21 if mb <= me && rb == 0 => format!("{s} & {m:#x}"),
                21 if mb == 0 && me == 31 - rb => format!("Z32({s} << {rb})"),
                21 if me == 31 && mb == 32 - rb => format!("Z32({s}) >> {mb}"),
                21 if mb <= me => format!("ROTL32({s}, {rb}) & {m:#x}"),
                21 => format!("ROTW({s}, {rb}) & {m:#x}ull"),
                20 => {
                    let old = c.g(ra);
                    format!("({old} & ~{m:#x}ull) | (ROTW({s}, {rb}) & {m:#x}ull)")
                }
                _ => {
                    let by = c.g(rb);
                    format!("ROTW({s}, {by}) & {m:#x}ull")
                }
            };
            let d = c.gw(ra);
            c.say(format!("{d} = {text};"));
            c.record(&d, rc);
        }
        24..=29 => {
            if op == 24 && rs == 0 && ra == 0 && uimm == 0 {
                return Ok(Flow::Next);
            }
            let s = c.g(rs);
            let value = if op % 2 == 1 { uimm << 16 } else { uimm };
            let how = ["|", "|", "^", "^", "&", "&"][(op - 24) as usize];
            let known = c.state.sp[rs as usize];
            let d = c.gw(ra);
            if value == 0 && op < 28 {
                c.say(format!("{d} = {s};"));
                c.state.sp[ra as usize] = known;
            } else {
                c.say(format!("{d} = {s} {how} {value:#x};"));
            }
            c.record(&d, op >= 28);
        }
        30 => {
            let sh = rb | (w >> 1 & 1) << 5;
            let m6 = (w >> 6 & 31) | (w >> 5 & 1) << 5;
            let s = c.g(rs);
            let text = match (w >> 2 & 7, w >> 1 & 15) {
                (0, _) if sh == 0 => format!("{s} & {:#x}ull", mask(m6, 63)),
                (0, _) if m6 == 64 - sh => format!("{s} >> {m6}"),
                (0, _) => format!("ROTL64({s}, {sh}) & {:#x}ull", mask(m6, 63)),
                (1, _) if m6 == 63 - sh => format!("{s} << {sh}"),
                (1, _) => format!("ROTL64({s}, {sh}) & {:#x}ull", mask(0, m6)),
                (2, _) => format!("ROTL64({s}, {sh}) & {:#x}ull", mask(m6, 63 - sh)),
                (3, _) => {
                    let (old, m) = (c.g(ra), mask(m6, 63 - sh));
                    format!("({old} & ~{m:#x}ull) | (ROTL64({s}, {sh}) & {m:#x}ull)")
                }
                (_, 8) => format!("ROTL64({s}, {}) & {:#x}ull", c.g(rb), mask(m6, 63)),
                (_, 9) => format!("ROTL64({s}, {}) & {:#x}ull", c.g(rb), mask(0, m6)),
                _ => return unknown(),
            };
            let d = c.gw(ra);
            c.say(format!("{d} = {text};"));
            c.record(&d, rc);
        }
        31 => return extended(w, c),
        32..=45 | 48..=55 => {
            // The loads and stores with a displacement: the kind, whether it stores, whether it
            // moves the base.
            let (kind, stores, moves) = match op {
                32 | 33 => ("U32", false, op == 33),
                34 | 35 => ("U8", false, op == 35),
                36 | 37 => ("U32", true, op == 37),
                38 | 39 => ("U8", true, op == 39),
                40 | 41 => ("U16", false, op == 41),
                42 | 43 => ("(u64)(s64)(s16)U16", false, op == 43),
                44 | 45 => ("U16", true, op == 45),
                48 | 49 => ("F32", false, op == 49),
                50 | 51 => ("F64", false, op == 51),
                52 | 53 => ("F32", true, op == 53),
                54 | 55 => ("F64", true, op == 55),
                _ => return unknown(),
            };
            let register = if op >= 48 { F + rt } else { rt };
            access(c, kind, register, ra, simm, stores, moves);
        }
        46 | 47 => {
            let (at, _) = c.ea(ra, simm);
            for n in rt..32 {
                let place = format!("U32({at} + {})", 4 * (n - rt));
                if op == 46 {
                    let d = c.gw(n);
                    c.say(format!("{d} = {place};"));
                } else {
                    let s = c.g(n);
                    c.say(format!("{place} = {s};"));
                }
            }
        }
        58 | 62 => {
            let d = simm & !3;
            match (op, w & 3) {
                (58, 0 | 1) => access(c, "U64", rt, ra, d, false, w & 3 == 1),
                (58, 2) => access(c, "(u64)(s64)(s32)U32", rt, ra, d, false, false),
                (62, 0 | 1) => access(c, "U64", rt, ra, d, true, w & 3 == 1),
                _ => return unknown(),
            }
        }
        59 | 63 => return fractions(w, c),
        _ => return unknown(),
    }
    Ok(Flow::Next)
}

/// A load or a store at a register and a displacement.
fn access(c: &mut Ctx, kind: &str, register: u32, ra: u32, d: i32, stores: bool, moves: bool) {
    // What is stored is read before the base moves: the stack pointer stores itself.
    let value = if stores { c.g(register) } else { String::new() };
    let (at, known) = c.ea(ra, d);
    // A register kept for the caller is put in the frame and taken back from it; what takes one
    // back that was never put there is the end of a function whose start is elsewhere.
    let kept = kept_for_caller() & bit(register) != 0 && known.is_some();
    if stores && kept {
        c.saves |= bit(register);
        c.state.saved |= bit(register);
    }
    if stores && known == Some(16) {
        c.state.saved |= bit(LR);
    }
    if !stores && kept && c.state.saved & bit(register) == 0 {
        c.piece = Some(format!("it takes {} back from a frame it did not put it in", name(register)));
    }
    if !stores && known == Some(16) && c.state.saved & bit(LR) == 0 {
        c.piece = Some("it takes back where it returns to from a frame it did not put that in".to_owned());
    }
    if stores {
        c.stored(known);
        let value = if kind == "F32" { format!("(float){value}") } else { value };
        c.say(format!("{kind}({at}) = {value};"));
    } else {
        c.loaded(known);
        // The stack pointer read back from where the function's own frame starts is the one
        // the function was entered with, which it stored there.
        let back = register < 32 && known.is_some() && known == c.state.sp[1] && matches!(kind, "U64" | "U32");
        // The table of contents read back after a call of another module's function: that
        // one kept it in the frame the call was really made from, which is the compiler's.
        let contents = register == 2 && known.is_some() && known == c.state.sp[1].map(|k| k + 40);
        let into = c.gw(register);
        c.say(if contents { format!("{into} = TOC();") } else { format!("{into} = {kind}({at});") });
        if back {
            c.state.sp[register as usize] = Some(0);
        }
    }
    if moves && ra != 0 {
        let to = known.map_or(at, |o| c.value(o));
        let base = c.gw(ra);
        c.say(format!("{base} = {to};"));
        c.state.sp[ra as usize] = known;
    }
}

/// The instructions of the extended group.
#[expect(clippy::too_many_lines, reason = "one arm an instruction")]
fn extended(w: u32, c: &mut Ctx) -> Result<Flow, Kept> {
    let (rt, ra, rb) = ((w >> 21) & 31, (w >> 16) & 31, (w >> 11) & 31);
    let rs = rt;
    let rc = w & 1 != 0;
    let xo = (w >> 1) & 0x3ff;
    let unknown = || Err(format!("an instruction this has no words for, {w:#010x}"));
    // The loads and stores by two registers.
    let by_two = match xo {
        87 | 119 => Some(("U8", false, xo == 119, rt)),
        279 | 311 => Some(("U16", false, xo == 311, rt)),
        343 | 375 => Some(("(u64)(s64)(s16)U16", false, xo == 375, rt)),
        23 | 55 => Some(("U32", false, xo == 55, rt)),
        341 | 373 => Some(("(u64)(s64)(s32)U32", false, xo == 373, rt)),
        21 | 53 => Some(("U64", false, xo == 53, rt)),
        215 | 247 => Some(("U8", true, xo == 247, rt)),
        407 | 439 => Some(("U16", true, xo == 439, rt)),
        151 | 183 => Some(("U32", true, xo == 183, rt)),
        149 | 181 => Some(("U64", true, xo == 181, rt)),
        535 | 567 => Some(("F32", false, xo == 567, F + rt)),
        599 | 631 => Some(("F64", false, xo == 631, F + rt)),
        663 | 695 => Some(("F32", true, xo == 695, F + rt)),
        727 | 759 => Some(("F64", true, xo == 759, F + rt)),
        _ => None,
    };
    if let Some((kind, stores, moves, register)) = by_two {
        if moves && ra == 1 {
            return Err("a stack that grows by what a register says".to_owned());
        }
        let value = if stores { c.g(register) } else { String::new() };
        let (at, known) = c.eax(ra, rb);
        if stores {
            c.stored(known);
            let value = if kind == "F32" { format!("(float){value}") } else { value };
            c.say(format!("{kind}({at}) = {value};"));
        } else {
            c.loaded(known);
            let into = c.gw(register);
            c.say(format!("{into} = {kind}({at});"));
        }
        if moves && ra != 0 {
            let base = c.gw(ra);
            c.say(format!("{base} = {at};"));
            c.state.sp[ra as usize] = known;
        }
        return Ok(Flow::Next);
    }
    // The arithmetic of two registers, whose overflow is not kept.
    let sum = match xo & 0x1ff {
        _ if xo & 0x200 != 0
            && matches!(xo & 0x1ff, 8 | 10 | 40 | 104 | 136 | 138 | 200 | 202 | 232 | 234 | 233 | 235 | 266 | 457 | 459 | 489 | 491) =>
        {
            return Err("arithmetic that keeps its overflow".to_owned());
        }
        266 => Some("{a} + {b}"),
        40 => Some("{b} - {a}"),
        104 => Some("-{a}"),
        235 => Some("(u64)(S32({a}) * S32({b}))"),
        233 => Some("{a} * {b}"),
        75 => Some("(u64)((S32({a}) * S32({b})) >> 32)"),
        11 => Some("(Z32({a}) * Z32({b})) >> 32"),
        73 => Some("MULHD({a}, {b})"),
        9 => Some("MULHDU({a}, {b})"),
        491 => Some("DIVW({a}, {b})"),
        459 => Some("DIVWU({a}, {b})"),
        489 => Some("DIVD({a}, {b})"),
        457 => Some("DIVDU({a}, {b})"),
        10 => Some("ADD3({a}, {b}, 0, &ca)"),
        8 => Some("ADD3(~{a}, {b}, 1, &ca)"),
        138 => Some("ADD3({a}, {b}, ca, &ca)"),
        136 => Some("ADD3(~{a}, {b}, ca, &ca)"),
        202 => Some("ADD3({a}, 0, ca, &ca)"),
        200 => Some("ADD3(~{a}, 0, ca, &ca)"),
        234 => Some("ADD3({a}, ~0ull, ca, &ca)"),
        232 => Some("ADD3(~{a}, ~0ull, ca, &ca)"),
        _ => None,
    };
    // Those numbers are of nine bits; the others of the group are of ten and must not be taken
    // for them.
    let nine =
        matches!(xo, 266 | 40 | 104 | 235 | 233 | 75 | 11 | 73 | 9 | 491 | 459 | 489 | 457 | 10 | 8 | 138 | 136 | 202 | 200 | 234 | 232);
    if let Some(form) = sum.filter(|_| nine) {
        let a = c.g(ra);
        let b = if form.contains("{b}") { c.g(rb) } else { String::new() };
        if form.contains("ca,") {
            c.reads |= bit(CA);
        }
        if form.contains("&ca") {
            c.writes |= bit(CA);
        }
        let d = c.gw(rt);
        c.say(format!("{d} = {};", form.replace("{a}", &a).replace("{b}", &b)));
        c.record(&d, rc);
        return Ok(Flow::Next);
    }
    // The logic of two registers, which writes the second field.
    let logic = match xo {
        28 => Some("{s} & {b}"),
        60 => Some("{s} & ~{b}"),
        444 => Some("{s} | {b}"),
        412 => Some("{s} | ~{b}"),
        316 => Some("{s} ^ {b}"),
        476 => Some("~({s} & {b})"),
        124 => Some("~({s} | {b})"),
        284 => Some("~({s} ^ {b})"),
        24 => Some("SLW({s}, {b})"),
        536 => Some("SRW({s}, {b})"),
        27 => Some("SLD({s}, {b})"),
        539 => Some("SRD({s}, {b})"),
        792 => Some("SRAW({s}, {b}, &ca)"),
        794 => Some("SRAD({s}, {b}, &ca)"),
        _ => None,
    };
    if let Some(form) = logic {
        let s = c.g(rs);
        let known = if xo == 444 && rs == rb { c.state.sp[rs as usize] } else { None };
        let b = c.g(rb);
        if form.contains("&ca") {
            c.writes |= bit(CA);
        }
        let d = c.gw(ra);
        if xo == 444 && rs == rb {
            c.say(format!("{d} = {s};"));
            c.state.sp[ra as usize] = known;
        } else if xo == 124 && rs == rb {
            c.say(format!("{d} = ~{s};"));
        } else {
            c.say(format!("{d} = {};", form.replace("{s}", &s).replace("{b}", &b)));
        }
        c.record(&d, rc);
        return Ok(Flow::Next);
    }
    match xo {
        0 | 32 => {
            let wide = w >> 21 & 1 != 0;
            let (a, b) = (c.g(ra), c.g(rb));
            let field = c.gw(CR + (w >> 23 & 7));
            let ty = match (xo, wide) {
                (32, false) => "u32",
                (32, true) => "u64",
                (_, false) => "s32",
                (_, true) => "s64",
            };
            c.say(format!("{field} = CMP(({ty}){a}, ({ty}){b});"));
        }
        4 | 68 => {
            if rt == 31 && ra == 0 && rb == 0 {
                c.say("TRAP();".to_owned());
                return Ok(Flow::Stop);
            }
            let (a, b) = (c.g(ra), c.g(rb));
            c.say(format!("if ({}) TRAP();", trap(rt, &a, &b, xo == 68)));
        }
        954 | 922 | 986 | 26 | 58 => {
            let s = c.g(rs);
            let d = c.gw(ra);
            let text = match xo {
                954 => format!("(u64)(s64)(s8){s}"),
                922 => format!("(u64)(s64)(s16){s}"),
                986 => format!("(u64)S32({s})"),
                26 => format!("CLZ32({s})"),
                _ => format!("CLZ64({s})"),
            };
            c.say(format!("{d} = {text};"));
            c.record(&d, rc);
        }
        824 => {
            let s = c.g(rs);
            c.writes |= bit(CA);
            let d = c.gw(ra);
            c.say(format!("{d} = SRAW({s}, {rb}, &ca);"));
            c.record(&d, rc);
        }
        826 | 827 => {
            let s = c.g(rs);
            c.writes |= bit(CA);
            let d = c.gw(ra);
            c.say(format!("{d} = SRAD({s}, {}, &ca);", rb | (w >> 1 & 1) << 5));
            c.record(&d, rc);
        }
        790 | 534 => {
            let (at, known) = c.eax(ra, rb);
            c.loaded(known);
            let d = c.gw(rt);
            c.say(if xo == 790 { format!("{d} = SWAP16(U16({at}));") } else { format!("{d} = SWAP32(U32({at}));") });
        }
        918 | 662 => {
            let s = c.g(rs);
            let (at, known) = c.eax(ra, rb);
            c.stored(known);
            c.say(if xo == 918 { format!("U16({at}) = SWAP16({s});") } else { format!("U32({at}) = SWAP32({s});") });
        }
        983 => {
            let value = c.g(F + rt);
            let (at, known) = c.eax(ra, rb);
            c.stored(known);
            c.say(format!("U32({at}) = (u32)BITS({value});"));
        }
        20 | 84 => {
            let (at, _) = c.eax(ra, rb);
            let d = c.gw(rt);
            c.say(format!("{d} = {}({at});", if xo == 20 { "LWARX" } else { "LDARX" }));
        }
        150 | 214 => {
            let s = c.g(rs);
            let (at, _) = c.eax(ra, rb);
            let field = c.gw(CR);
            c.say(format!("{field} = {}({s}, {at});", if xo == 150 { "STWCX" } else { "STDCX" }));
        }
        1014 => {
            let (at, _) = c.eax(ra, rb);
            c.say(format!("DCBZ({at});"));
        }
        // What only tells the cache.
        278 | 246 | 86 | 54 | 982 => {}
        // The same of the vector unit, and its loads and stores.
        342 | 374 | 822 => {}
        6 | 38 | 7 | 39 | 71 | 103 | 359 | 231 | 487 | 135 | 167 | 199 | 519 | 775 | 551 | 807 | 647 | 903 | 679 | 935 => {
            vector_memory(w, c)
        }
        598 => c.say("SYNC();".to_owned()),
        854 => c.say("EIEIO();".to_owned()),
        339 | 371 => {
            let spr = ra | rb << 5;
            let from = match spr {
                8 => c.g(LR),
                9 => c.g(CTR),
                256 => c.g(VRSAVE),
                1 => format!("({} << 29)", c.g(CA)),
                268 | 269 if xo == 371 => "MFTB()".to_owned(),
                _ => return Err(format!("a register of the processor's own, {spr}")),
            };
            let d = c.gw(rt);
            c.say(format!("{d} = {from};"));
        }
        467 => {
            let spr = ra | rb << 5;
            let s = c.g(rs);
            match spr {
                8 | 9 | 256 => {
                    let d = c.gw(if spr == 8 {
                        LR
                    } else if spr == 9 {
                        CTR
                    } else {
                        VRSAVE
                    });
                    c.say(format!("{d} = {s};"));
                }
                1 => {
                    let d = c.gw(CA);
                    c.say(format!("{d} = {s} >> 29 & 1;"));
                }
                _ => return Err(format!("a register of the processor's own, {spr}")),
            }
        }
        19 => {
            // All the fields, or the one a mask names.
            let one = w >> 20 & 1 != 0;
            let fields: Vec<u32> = (0..8).filter(|n| !one || w >> (19 - n) & 1 != 0).collect();
            let parts: Vec<String> = fields.iter().map(|&n| format!("{} << {}", c.g(CR + n), 28 - 4 * n)).collect();
            let d = c.gw(rt);
            c.say(format!("{d} = {};", parts.join(" | ")));
        }
        144 => {
            let s = c.g(rs);
            for n in (0..8).filter(|n| w >> (19 - n) & 1 != 0) {
                let field = c.gw(CR + n);
                c.say(format!("{field} = {s} >> {} & 15;", 28 - 4 * n));
            }
        }
        _ => return unknown(),
    }
    Ok(Flow::Next)
}

/// The instructions of numbers with fractions.
fn fractions(w: u32, c: &mut Ctx) -> Result<Flow, Kept> {
    let op = w >> 26;
    let (frt, fra, frb, frc) = (F + ((w >> 21) & 31), F + ((w >> 16) & 31), F + ((w >> 11) & 31), F + ((w >> 6) & 31));
    let unknown = || Err(format!("an instruction this has no words for, {w:#010x}"));
    if w & 1 != 0 {
        return Err("arithmetic of fractions that records".to_owned());
    }
    let single = op == 59;
    let five = match (w >> 1) & 31 {
        18 => Some("{a} / {b}"),
        20 => Some("{a} - {b}"),
        21 => Some("{a} + {b}"),
        25 => Some("{a} * {c}"),
        22 if single => Some("FSQRTS({b})"),
        22 => Some("FSQRT({b})"),
        24 if single => Some("FRES({b})"),
        26 if !single => Some("FRSQRTE({b})"),
        23 if !single => Some("FSEL({a}, {c}, {b})"),
        28 => Some("__builtin_fma({a}, {c}, -{b})"),
        29 => Some("__builtin_fma({a}, {c}, {b})"),
        30 => Some("-__builtin_fma({a}, {c}, -{b})"),
        31 => Some("-__builtin_fma({a}, {c}, {b})"),
        _ => None,
    };
    // The numbers of five bits are those whose sixth is set; the others are of ten.
    if let Some(form) = five.filter(|_| w >> 5 & 1 != 0) {
        let read = |c: &mut Ctx, key: &str, register: u32| if form.contains(key) { c.g(register) } else { String::new() };
        let (a, b, cc) = (read(c, "{a}", fra), read(c, "{b}", frb), read(c, "{c}", frc));
        let d = c.gw(frt);
        let text = form.replace("{a}", &a).replace("{b}", &b).replace("{c}", &cc);
        // A single's product and sum in one is rounded once, as a single.
        let text = if single { text.replace("__builtin_fma(", "__builtin_fmaf(") } else { text };
        c.say(if single { format!("{d} = (float)({text});") } else { format!("{d} = {text};") });
        return Ok(Flow::Next);
    }
    if single {
        return unknown();
    }
    match (w >> 1) & 0x3ff {
        0 | 32 => {
            let (a, b) = (c.g(fra), c.g(frb));
            let field = c.gw(CR + (w >> 23 & 7));
            c.say(format!("{field} = FCMP({a}, {b});"));
        }
        xo @ (12 | 14 | 15 | 814 | 815 | 846 | 40 | 72 | 136 | 264) => {
            let b = c.g(frb);
            let d = c.gw(frt);
            let text = match xo {
                12 => format!("(float){b}"),
                14 => format!("FCTIW({b})"),
                15 => format!("FCTIWZ({b})"),
                814 => format!("FCTID({b})"),
                815 => format!("FCTIDZ({b})"),
                846 => format!("FCFID({b})"),
                40 => format!("-{b}"),
                72 => b,
                136 => format!("-__builtin_fabs({b})"),
                _ => format!("__builtin_fabs({b})"),
            };
            c.say(format!("{d} = {text};"));
        }
        583 => {
            let d = c.gw(frt);
            c.say(format!("{d} = MFFS();"));
        }
        711 => {
            let b = c.g(frb);
            c.say(format!("MTFSF({}, {b});", w >> 17 & 0xff));
        }
        134 => c.say(format!("MTFSFI({}, {});", w >> 23 & 7, w >> 12 & 15)),
        70 => c.say(format!("MTFSB0({});", w >> 21 & 31)),
        38 => c.say(format!("MTFSB1({});", w >> 21 & 31)),
        _ => return unknown(),
    }
    Ok(Flow::Next)
}

/// The word of the header for an instruction of the vector unit that is of two registers, by
/// its eleven bits.
fn vector_of_two(code: u32) -> Option<&'static str> {
    const WORDS: &[(u32, &str)] = &[
        (0, "VADDUBM"),
        (64, "VADDUHM"),
        (128, "VADDUWM"),
        (384, "VADDCUW"),
        (512, "VADDUBS"),
        (576, "VADDUHS"),
        (640, "VADDUWS"),
        (768, "VADDSBS"),
        (832, "VADDSHS"),
        (896, "VADDSWS"),
        (1024, "VSUBUBM"),
        (1088, "VSUBUHM"),
        (1152, "VSUBUWM"),
        (1408, "VSUBCUW"),
        (1536, "VSUBUBS"),
        (1600, "VSUBUHS"),
        (1664, "VSUBUWS"),
        (1792, "VSUBSBS"),
        (1856, "VSUBSHS"),
        (1920, "VSUBSWS"),
        (2, "VMAXUB"),
        (66, "VMAXUH"),
        (130, "VMAXUW"),
        (258, "VMAXSB"),
        (322, "VMAXSH"),
        (386, "VMAXSW"),
        (514, "VMINUB"),
        (578, "VMINUH"),
        (642, "VMINUW"),
        (770, "VMINSB"),
        (834, "VMINSH"),
        (898, "VMINSW"),
        (1026, "VAVGUB"),
        (1090, "VAVGUH"),
        (1154, "VAVGUW"),
        (1282, "VAVGSB"),
        (1346, "VAVGSH"),
        (1410, "VAVGSW"),
        (4, "VRLB"),
        (68, "VRLH"),
        (132, "VRLW"),
        (260, "VSLB"),
        (324, "VSLH"),
        (388, "VSLW"),
        (516, "VSRB"),
        (580, "VSRH"),
        (644, "VSRW"),
        (772, "VSRAB"),
        (836, "VSRAH"),
        (900, "VSRAW"),
        (452, "VSL"),
        (708, "VSR"),
        (1036, "VSLO"),
        (1100, "VSRO"),
        (1028, "VAND"),
        (1092, "VANDC"),
        (1156, "VOR"),
        (1220, "VXOR"),
        (1284, "VNOR"),
        (8, "VMULOUB"),
        (520, "VMULEUB"),
        (264, "VMULOSB"),
        (776, "VMULESB"),
        (72, "VMULOUH"),
        (584, "VMULEUH"),
        (328, "VMULOSH"),
        (840, "VMULESH"),
        (1544, "VSUM4UBS"),
        (1800, "VSUM4SBS"),
        (1608, "VSUM4SHS"),
        (1672, "VSUM2SWS"),
        (1928, "VSUMSWS"),
        (10, "VADDFP"),
        (74, "VSUBFP"),
        (1034, "VMAXFP"),
        (1098, "VMINFP"),
        (12, "VMRGHB"),
        (268, "VMRGLB"),
        (76, "VMRGHH"),
        (332, "VMRGLH"),
        (140, "VMRGHW"),
        (396, "VMRGLW"),
        (14, "VPKUHUM"),
        (78, "VPKUWUM"),
        (142, "VPKUHUS"),
        (206, "VPKUWUS"),
        (270, "VPKSHUS"),
        (334, "VPKSWUS"),
        (398, "VPKSHSS"),
        (462, "VPKSWSS"),
        (782, "VPKPX"),
        // The comparisons, which may record: their tenth bit says so.
        (6, "VCMPEQUB"),
        (70, "VCMPEQUH"),
        (134, "VCMPEQUW"),
        (198, "VCMPEQFP"),
        (454, "VCMPGEFP"),
        (518, "VCMPGTUB"),
        (582, "VCMPGTUH"),
        (646, "VCMPGTUW"),
        (710, "VCMPGTFP"),
        (774, "VCMPGTSB"),
        (838, "VCMPGTSH"),
        (902, "VCMPGTSW"),
        (966, "VCMPBFP"),
    ];
    WORDS.iter().find(|(number, _)| *number == code).map(|(_, word)| *word)
}

/// The instructions of the vector unit. A register of it is a local of sixteen bytes, and an
/// instruction a word of the header that does to those what the unit does to its own.
fn vectors(w: u32, c: &mut Ctx) -> Result<Flow, Kept> {
    let (vd, va, vb, vc) = (V + ((w >> 21) & 31), V + ((w >> 16) & 31), V + ((w >> 11) & 31), V + ((w >> 6) & 31));
    let immediate = (w >> 16) & 31;
    let unknown = || Err(format!("an instruction this has no words for, {w:#010x}"));
    // Those of three registers and a fourth, by their six bits.
    let four = match w & 0x3f {
        32 => Some("VMHADDSHS"),
        33 => Some("VMHRADDSHS"),
        34 => Some("VMLADDUHM"),
        36 => Some("VMSUMUBM"),
        37 => Some("VMSUMMBM"),
        38 => Some("VMSUMUHM"),
        39 => Some("VMSUMUHS"),
        40 => Some("VMSUMSHM"),
        41 => Some("VMSUMSHS"),
        42 => Some("VSEL"),
        43 => Some("VPERM"),
        46 => Some("VMADDFP"),
        47 => Some("VNMSUBFP"),
        _ => None,
    };
    if let Some(word) = four {
        let (a, b, third) = (c.g(va), c.g(vb), c.g(vc));
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({a}, {b}, {third});"));
        return Ok(Flow::Next);
    }
    if w & 0x3f == 44 {
        let (a, b) = (c.g(va), c.g(vb));
        let d = c.gw(vd);
        c.say(format!("{d} = VSLDOI({a}, {b}, {});", (w >> 6) & 15));
        return Ok(Flow::Next);
    }
    if (32..48).contains(&(w & 0x3f)) {
        return unknown();
    }
    let code = w & 0x7ff;
    // A register with itself is nought or all ones whatever it had, and is not read for it.
    if va == vb && matches!(code, 1220 | 1092 | 1024 | 1088 | 1152 | 6 | 70 | 134) {
        let d = c.gw(vd);
        c.say(format!("{d} = {};", if code < 1024 { "VONES()" } else { "VZERO()" }));
        return Ok(Flow::Next);
    }
    if va == vb && code == 1156 {
        let a = c.g(va);
        let d = c.gw(vd);
        c.say(format!("{d} = {a};"));
        return Ok(Flow::Next);
    }
    // Those of one register, of one and a number, and of a number alone.
    let one = match code {
        266 => Some("VREFP"),
        330 => Some("VRSQRTEFP"),
        394 => Some("VEXPTEFP"),
        458 => Some("VLOGEFP"),
        522 => Some("VRFIN"),
        586 => Some("VRFIZ"),
        650 => Some("VRFIP"),
        714 => Some("VRFIM"),
        526 => Some("VUPKHSB"),
        654 => Some("VUPKLSB"),
        590 => Some("VUPKHSH"),
        718 => Some("VUPKLSH"),
        846 => Some("VUPKHPX"),
        974 => Some("VUPKLPX"),
        _ => None,
    };
    let numbered = match code {
        778 => Some("VCFUX"),
        842 => Some("VCFSX"),
        906 => Some("VCTUXS"),
        970 => Some("VCTSXS"),
        524 => Some("VSPLTB"),
        588 => Some("VSPLTH"),
        652 => Some("VSPLTW"),
        _ => None,
    };
    let number = match code {
        780 => Some("VSPLTISB"),
        844 => Some("VSPLTISH"),
        908 => Some("VSPLTISW"),
        _ => None,
    };
    if let Some(word) = one {
        let b = c.g(vb);
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({b});"));
    } else if let Some(word) = numbered {
        let b = c.g(vb);
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({b}, {immediate});"));
    } else if let Some(word) = number {
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({});", (immediate as i32) << 27 >> 27));
    } else if code == 1540 {
        let d = c.gw(vd);
        c.say(format!("{d} = MFVSCR();"));
    } else if code == 1604 {
        let b = c.g(vb);
        c.say(format!("MTVSCR({b});"));
    } else if let Some(word) = vector_of_two(code) {
        let (a, b) = (c.g(va), c.g(vb));
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({a}, {b});"));
    } else if let Some(word) = vector_of_two(code & 0x3ff).filter(|word| word.starts_with("VCMP")) {
        // A comparison that records says in the sixth field whether it held for all or none.
        let (a, b) = (c.g(va), c.g(vb));
        let d = c.gw(vd);
        c.say(format!("{d} = {word}({a}, {b});"));
        let field = c.gw(CR + 6);
        c.say(format!("{field} = {}({d});", if word == "VCMPBFP" { "VCR6B" } else { "VCR6" }));
    } else {
        return unknown();
    }
    Ok(Flow::Next)
}

/// The vector unit's loads and stores, which are all by two registers.
fn vector_memory(w: u32, c: &mut Ctx) {
    let (v, ra, rb) = (V + ((w >> 21) & 31), (w >> 16) & 31, (w >> 11) & 31);
    let xo = (w >> 1) & 0x3ff;
    // A register kept for the caller is put in the frame and taken back from it as the others
    // are; the frame is where the stack pointer and a number in a register say. Without a frame
    // made, that is in the room below the stack pointer a function may use as it is.
    let framed = (ra != 0 && c.state.sp[ra as usize].is_some()) || c.state.sp[rb as usize].is_some();
    if framed {
        c.low = c.low.min(-288);
    }
    let kept = framed && kept_vectors() & bit(v) != 0;
    if matches!(xo, 231 | 487 | 135 | 167 | 199 | 647 | 903 | 679 | 935) {
        if kept && matches!(xo, 231 | 487) {
            c.saves |= bit(v);
            c.state.saved |= bit(v);
        }
        let value = c.g(v);
        let (at, known) = c.eax(ra, rb);
        // Both of the doublewords it is, which may be a callee's arguments.
        for word in [0, 8] {
            c.stored(known.map(|o| (o & !15) + word));
        }
        let word = match xo {
            231 | 487 => "STVX",
            135 => "STVEBX",
            167 => "STVEHX",
            199 => "STVEWX",
            647 | 903 => "STVLX",
            _ => "STVRX",
        };
        c.say(format!("{word}({value}, {at});"));
    } else {
        if kept && !matches!(xo, 6 | 38) && c.state.saved & bit(v) == 0 {
            c.piece = Some(format!("it takes {} back from a frame it did not put it in", name(v)));
        }
        let (at, known) = c.eax(ra, rb);
        if !matches!(xo, 6 | 38) {
            c.loaded(known.map(|o| (o & !15) + 8));
        }
        let word = match xo {
            6 => "LVSL",
            38 => "LVSR",
            519 | 775 => "LVLX",
            551 | 807 => "LVRX",
            _ => "LVX",
        };
        let d = c.gw(v);
        c.say(format!("{d} = {word}({at});"));
    }
}

/// What a module's functions are read against.
struct Env<'a> {
    /// The word at an address of the code.
    word: &'a dyn Fn(u32) -> Option<u32>,
    /// Where each function starts, with its size.
    functions: &'a BTreeMap<u32, u32>,
    /// What each function that is C takes.
    takes: &'a HashMap<u32, Takes>,
    /// The words of the code that the loader changes when it moves the module: the kind of the
    /// change, and the address it writes as C has it.
    moved: &'a BTreeMap<u32, (u8, String)>,
    /// Where something says a function starts: a descriptor, a call, what the module exports.
    declared: &'a BTreeSet<u32>,
}

/// A function, read to the end.
struct Read {
    start: u32,
    /// Each instruction that is reached: what it says, where it goes, and what was known before.
    steps: Vec<Option<(Ctx, Flow, State)>>,
    /// What is read after each instruction.
    live: Vec<Set>,
    takes: Takes,
    /// The registers of the vector unit it takes what its caller passed in.
    vectors: Set,
}

/// The registers a call reads: those of the arguments its callee takes, or all of them if that
/// is not known.
fn given(callee: &Callee, env: &Env<'_>, state: &State) -> (Set, u8, u8, u8, bool) {
    let known = match callee {
        Callee::At(at) => env.takes.get(at).copied(),
        Callee::Through(_) => None,
    };
    // The words for arguments in memory up to the last that was written since the last call. One
    // before it that was not is no end: a number with a fraction has a word there too, and is
    // passed in its register alone. What is no argument but the function's own is given on for
    // nothing, which does no harm.
    let written = (u32::BITS - state.slots.leading_zeros()) as u8;
    let (whole, fractions, stack) = match match known {
        Some(takes) if takes.open => (takes.whole, takes.fractions, takes.stack.max(written)),
        Some(takes) => (takes.whole, takes.fractions, takes.stack),
        None => {
            // What is passed is what was written since the last call.
            let fractions = (state.fractions >> 1).trailing_ones() as u8;
            (8, fractions, written)
        }
    } {
        // What is passed in memory is after what all eight registers pass.
        (_, fractions, stack) if stack > 0 => (8, fractions, stack),
        other => other,
    };
    // Only a register that has what may be an argument is read: another is passed as it is.
    let mut reads: Set = 0;
    for n in (0..u32::from(whole)).filter(|n| state.ints >> n & 1 != 0) {
        reads |= bit(3 + n);
    }
    for n in (0..u32::from(fractions)).filter(|n| state.fractions >> (n + 1) & 1 != 0) {
        reads |= bit(F + 1 + n);
    }
    if let Callee::Through(_) = callee {
        reads |= bit(CTR) | bit(2);
    }
    (reads, whole, fractions, stack, known.is_some())
}

/// The table a jump through the count register at instruction `i` goes by, if the instructions
/// before it are those of a `switch`: the entry loaded by an index, made an address by adding
/// the table's own, and moved to the count register. The table is right after the jump, and
/// ends where the first of its places starts. Given is the register of the index, which counts
/// in fours, and the places.
fn table(i: usize, start: u32, size: u32, env: &Env<'_>) -> Option<(u32, Vec<u32>)> {
    let at = |n: usize| (env.word)(start + 4 * n as u32);
    if i < 4 {
        return None;
    }
    let to_count = at(i - 1)?;
    if to_count & 0xfc1f_fffe != 0x7c09_03a6 {
        return None;
    }
    let x = to_count >> 21 & 31;
    let add = at(i - 2)?;
    if add >> 26 != 31 || (add >> 1) & 0x3ff != 266 || add >> 21 & 31 != x {
        return None;
    }
    let (a, b) = (add >> 16 & 31, add >> 11 & 31);
    let t = if a == x {
        b
    } else if b == x {
        a
    } else {
        return None;
    };
    let mut index = None;
    for n in (i.saturating_sub(6)..i - 2).rev() {
        let w = at(n)?;
        if w >> 26 == 31 && matches!((w >> 1) & 0x3ff, 23 | 341) && w >> 21 & 31 == x {
            let (a, b) = (w >> 16 & 31, w >> 11 & 31);
            index = Some(if a == t {
                b
            } else if b == t {
                a
            } else {
                return None;
            });
            break;
        }
    }
    let index = index.filter(|&index| index != x && index != t)?;
    let table = start + 4 * (i as u32 + 1);
    let end = start + size;
    let (mut places, mut first, mut place) = (Vec::new(), end, table);
    // The table also ends where a branch of the function goes: the code for a number that is
    // none of the table's is often right after it. A place may be before the jump.
    let branched = branch_targets(start, size, env);
    // The compare that keeps the index within the table, where the code runs straight from it
    // to the jump, says how many places there are: no fewer may be found, and no more are
    // read, whatever comes after them.
    let bound = table_bound(i, start, index, &branched, env);
    while place < first && !branched.contains(&place) && bound.is_none_or(|most| places.len() <= most as usize) {
        let target = table.wrapping_add_signed((env.word)(place)? as i32);
        if target % 4 != 0 || target < start || target >= end || (table..=place).contains(&target) {
            return None;
        }
        if target > place {
            first = first.min(target);
        }
        places.push(target);
        place += 4;
    }
    if places.iter().any(|at| (table..place).contains(at)) {
        return None;
    }
    if bound.is_some_and(|most| places.len() <= most as usize) {
        return None;
    }
    (!places.is_empty()).then_some((index, places))
}

/// Where the branches of a function go that name their place.
fn branch_targets(start: u32, size: u32, env: &Env<'_>) -> BTreeSet<u32> {
    let mut all = BTreeSet::new();
    for at in (start..start + size).step_by(4) {
        let Some(w) = (env.word)(at) else { continue };
        let target = match w >> 26 {
            18 if w & 2 == 0 => at.wrapping_add_signed(((w & 0x03ff_fffc) as i32) << 6 >> 6),
            16 if w & 2 == 0 => at.wrapping_add_signed(i32::from((w & 0xfffc) as u16 as i16)),
            _ => continue,
        };
        all.insert(target);
    }
    all
}

/// The most the number of a table's place may be, by the code before the jump through it at
/// instruction `i`: the register that counts in fours is the number shifted, and the number was
/// compared, without its sign, with a constant, right before a branch away if it is more. None
/// if the code between does not run straight, or another branch comes into it.
fn table_bound(i: usize, start: u32, index: u32, branched: &BTreeSet<u32>, env: &Env<'_>) -> Option<u32> {
    let at = |n: usize| (env.word)(start + 4 * n as u32);
    // The number's register, and the field the branch away reads once that is found.
    let (mut number, mut field) = (None, None);
    for n in (i.saturating_sub(24)..i).rev() {
        let w = at(n)?;
        let (op, rt, ra) = (w >> 26, w >> 21 & 31, w >> 16 & 31);
        let compares = matches!(op, 10 | 11) || (op == 31 && matches!((w >> 1) & 0x3ff, 0 | 32));
        match (number, field) {
            // The shift by two of a number of 32 bits or of 64 into the register of the index.
            (None, _) if op == 30 && ra == index && (w >> 11 & 31) == 2 && w & 2 == 0 && matches!(w >> 2 & 7, 1 | 2) => number = Some(rt),
            (None, _) if op == 21 && ra == index && (w >> 11 & 31) == 2 && (w >> 1 & 31) == 29 => number = Some(rt),
            (None, _) => {}
            // The branch away if the number is more; the fields an instruction that records
            // writes are not followed.
            (Some(_), None) if op == 16 && w & 3 == 0 && rt == 12 && ra & 3 == 1 && ra >> 2 >= 2 => field = Some(ra >> 2),
            (Some(number), Some(field)) if compares && w >> 23 & 7 == field => {
                return (op == 10 && ra == number).then_some(w & 0xffff);
            }
            (Some(number), _) => {
                // What may write the number, or leaves, and the compare is not found.
                let written = match op {
                    16..=19 => true,
                    _ if compares => false,
                    // What may write the field: a compare of fractions, a move to the fields.
                    63 if matches!((w >> 1) & 0x3ff, 0 | 32) => true,
                    31 if (w >> 1) & 0x3ff == 144 => true,
                    36 | 38 | 44 | 47 | 52 | 54 => false,
                    37 | 39 | 45 | 53 | 55 => ra == number,
                    62 => w & 3 == 1 && ra == number,
                    58 => rt == number || (w & 3 == 1 && ra == number),
                    46 => rt <= number,
                    20..=31 | 33 | 35 | 41 | 43 | 49 | 51 => rt == number || ra == number,
                    _ => rt == number,
                };
                if written {
                    return None;
                }
            }
        }
        if branched.contains(&(start + 4 * n as u32)) {
            return None;
        }
    }
    None
}

/// Reads a function: what is known at each instruction, then what is read after each.
fn read(start: u32, size: u32, env: &Env<'_>) -> Result<Read, Kept> {
    let count = (size / 4) as usize;
    if count == 0 {
        return Err("no code".to_owned());
    }
    let mut sp = [None; 32];
    sp[1] = Some(0);
    let entry = State {
        sp,
        numbers: [None; 32],
        slots: 0,
        fractions: 0x3ffe,
        ints: 0xff,
        fresh: true,
        stale: 0,
        unset: unset(),
        saved: 0,
        vectors: 0,
        given: false,
    };
    let mut before: Vec<Option<State>> = vec![None; count];
    before[0] = Some(entry);
    let mut steps: Vec<Option<(Ctx, Flow, State)>> = vec![None; count];
    let mut next: Vec<Vec<usize>> = vec![Vec::new(); count];
    let mut todo = vec![0usize];
    let inside = |at: u32| (start..start + size).contains(&at) && at % 4 == 0;
    let leaves = |state: &State, what: &str| match state.sp[1] {
        Some(0) => Ok(()),
        _ => Err(format!("{what} with the stack not put back")),
    };
    while let Some(i) = todo.pop() {
        let pc = start + 4 * i as u32;
        let Some(state) = before[i].clone() else { continue };
        let word = (env.word)(pc).ok_or_else(|| format!("code that is not loaded, 0x{:x}", u32::from(i > 0)))?;
        let mut c = Ctx::new(state.clone());
        c.moved = env.moved.get(&pc).cloned();
        let flow = step(word, pc, &mut c)?;
        if c.writes & bit(13) != 0 {
            c.say("SET_R13(r13);".to_owned());
        }
        // A function of C gives one register of each kind back: what reads another after a
        // call is not said by a call of C.
        if c.reads & state.stale != 0 {
            return Err(format!("a register read as a call left it: {}", name((c.reads & state.stale).trailing_zeros())));
        }
        c.state.stale &= !c.writes;
        if let Some(what) = &c.piece {
            return Err(format!("a piece of a function: {what}"));
        }
        let unset = c.reads & !c.saves & state.unset;
        if unset != 0 {
            return Err(format!("a piece of a function: it reads {}, which it did not set", name(unset.trailing_zeros())));
        }
        c.state.unset &= !c.writes;
        if c.moved.is_some() && word >> 26 == 25 {
            return Err("a stub of another module's function".to_owned());
        }
        if let Some((kind, whole)) = &c.moved {
            return Err(format!("an address in its code that the loader changes: kind {kind} {whole} on instruction {}", word >> 26));
        }
        if c.state.sp[1].is_none() {
            return Err(format!("a stack pointer that is not followed, {word:#010x}"));
        }
        let flow = match flow {
            Flow::Leave(Callee::Through("ctr")) => match table(i, start, size, env) {
                Some((index, places)) => {
                    c.reads |= bit(index);
                    Flow::Switch(index, places)
                }
                // A jump to a function through a pointer takes the function's table of contents
                // from its descriptor just before. Without that it is a `switch` by a table
                // this does not know the shape of, and goes to the middle of this function.
                None => {
                    let contents = |w: u32| w >> 26 == 32 && (w >> 21) & 31 == 2 && w & 0xffff == 4;
                    let mut before = (i.saturating_sub(8)..i).filter_map(|n| (env.word)(start + 4 * n as u32));
                    if !before.any(contents) {
                        return Err("a jump through a table".to_owned());
                    }
                    Flow::Leave(Callee::Through("ctr"))
                }
            },
            other => other,
        };
        let mut after = c.state.clone();
        let mut to = Vec::new();
        match &flow {
            Flow::Switch(_, places) => to.extend(places.iter().map(|at| ((at - start) / 4) as usize)),
            Flow::Next => to.push(i + 1),
            Flow::Jump(at) if inside(*at) => to.push(((at - start) / 4) as usize),
            Flow::Jump(_) => leaves(&after, "a jump to another function")?,
            Flow::Branch(at, _) => {
                to.push(i + 1);
                if inside(*at) {
                    to.push(((at - start) / 4) as usize);
                } else {
                    leaves(&after, "a jump to another function")?;
                }
            }
            Flow::Return(holds) => {
                leaves(&after, "a return")?;
                if holds.is_some() {
                    to.push(i + 1);
                }
            }
            Flow::Call(_) | Flow::CallIf(..) => {
                if matches!(flow, Flow::Call(_)) {
                    after.stale = stale();
                    // Of the registers of arguments only those of the results have anything.
                    (after.fractions, after.ints, after.fresh) = (2, 1, false);
                    after.vectors = 0;
                    after.given = true;
                }
                after.slots = 0;
                // What a call may change is not the stack pointer's any more.
                for n in (0..14).filter(|&n| n != 1) {
                    after.sp[n] = None;
                    after.numbers[n] = None;
                }
                to.push(i + 1);
            }
            Flow::Leave(_) => {
                if after.sp[1] != Some(0) {
                    return Err("a jump through a table".to_owned());
                }
            }
            Flow::Stop => {}
        }
        for &t in &to {
            if t >= count {
                // It runs on into the function after it.
                leaves(&after, "code that runs on into the next function")?;
                continue;
            }
            let changed = match &mut before[t] {
                Some(known) => known.meet(&after),
                none => {
                    *none = Some(after.clone());
                    true
                }
            };
            if changed {
                todo.push(t);
            }
        }
        next[i] = to.into_iter().filter(|&t| t < count).collect();
        steps[i] = Some((c, flow, state));
    }
    // A function of a few instructions that only jumps through a pointer is the stub of
    // another module's function, which the loader fills.
    let reached = steps.iter().flatten().count();
    if reached <= 12 && steps.iter().flatten().any(|(_, flow, _)| matches!(flow, Flow::Leave(_))) {
        return Err("a stub of another module's function".to_owned());
    }
    // What is read after each instruction, from the ends back.
    let mut uses = vec![0 as Set; count];
    let mut writes = vec![0 as Set; count];
    let (mut stack, mut open) = (0u8, false);
    for (i, step) in steps.iter().enumerate() {
        let Some((c, flow, _)) = step else { continue };
        uses[i] = c.reads;
        writes[i] = c.writes | if c.writes & bit(F + 1) != 0 { bit(PASSED) } else { 0 };
        stack = stack.max(c.stack);
        open |= c.open;
        let falls =
            i + 1 == count && matches!(flow, Flow::Next | Flow::Call(_) | Flow::CallIf(..) | Flow::Branch(..) | Flow::Return(Some(_)));
        let mut made: Vec<(Callee, bool)> = Vec::new();
        let mut sure = true;
        match flow {
            Flow::Call(callee) => made.push((callee.clone(), false)),
            Flow::CallIf(callee, _) => {
                made.push((callee.clone(), false));
                sure = false;
            }
            Flow::Leave(callee) => made.push((callee.clone(), true)),
            Flow::Jump(at) | Flow::Branch(at, _) if !inside(*at) => made.push((Callee::At(*at), true)),
            // What a callee gave in the first register of fractions and nothing wrote since is
            // given on to the caller, which may be what reads it.
            Flow::Return(_) => uses[i] |= bit(3) | if c.state.given { bit(PASSED) } else { 0 },
            _ => {}
        }
        if falls {
            made.push((Callee::At(start + size), true));
        }
        for (callee, leaves) in made {
            if let Callee::At(at) = &callee {
                if !env.functions.contains_key(at) {
                    return Err(format!("a call of what is no function, {at:#010x}"));
                }
            }
            let (reads, _, _, slots, _) = given(&callee, env, &c.state);
            uses[i] |= reads;
            if leaves {
                // What the function it goes on as takes of the stack, this one takes.
                stack = stack.max(slots);
                open |= matches!(&callee, Callee::At(at) if env.takes.get(at).is_some_and(|takes| takes.open));
            } else if sure {
                // A call leaves nothing in the registers a function need not keep.
                writes[i] |= bit(0) | bit(LR) | bit(CTR) | bit(CA) | bit(CR) | bit(CR + 1) | bit(CR + 5) | bit(CR + 6) | bit(CR + 7);
                for n in 3..13 {
                    writes[i] |= bit(n);
                }
                for n in 0..14 {
                    writes[i] |= bit(F + n);
                }
                for n in 0..20 {
                    writes[i] |= bit(V + n);
                }
                writes[i] |= bit(PASSED);
            }
        }
    }
    let mut live = vec![0 as Set; count];
    let mut into = vec![0 as Set; count];
    loop {
        let mut changed = false;
        for i in (0..count).rev() {
            if steps[i].is_none() {
                continue;
            }
            let out = next[i].iter().fold(0, |all, &t| all | into[t]);
            let new = uses[i] | (out & !writes[i]);
            if out != live[i] || new != into[i] {
                (live[i], into[i], changed) = (out, new, true);
            }
        }
        if !changed {
            break;
        }
    }
    let first = into[0];
    // The vectors it takes are in the unit's own registers, which are not the compiler's to
    // pass: the function takes them from there.
    let vectors = (2..14).fold(0, |all, n| all | (first & bit(V + n)));
    let highest = |from: u32, count: u32| (0..count).rev().find(|n| first & bit(from + n) != 0).map_or(0, |n| n + 1) as u8;
    let takes = Takes { whole: highest(3, 8), fractions: highest(F + 1, 13), stack, open };
    Ok(Read { start, steps, live, takes, vectors })
}

fn function_name(at: u32) -> String {
    format!("F_{at:08x}")
}

/// The type of a function that takes so many of each.
fn type_of(gives: &str, whole: u8, stack: u8, fractions: u8) -> String {
    let mut parts = vec!["u64"; usize::from(whole) + usize::from(stack)];
    parts.extend(std::iter::repeat_n("double", usize::from(fractions)));
    format!("{gives} (*)({})", if parts.is_empty() { "void".to_owned() } else { parts.join(", ") })
}

fn prototype(at: u32, takes: Takes) -> String {
    let mut parts: Vec<String> = (0..u32::from(takes.whole)).map(|n| format!("u64 r{}", 3 + n)).collect();
    parts.extend((0..u32::from(takes.fractions)).map(|n| format!("double f{}", 1 + n)));
    format!("u64 {}({})", function_name(at), if parts.is_empty() { "void".to_owned() } else { parts.join(", ") })
}

/// A call as C: the callee as a function of the type the call is made with, and its arguments.
fn call(callee: &Callee, env: &Env<'_>, state: &State, fraction: bool) -> Result<String, Kept> {
    let (reads, whole, fractions, stack, known) = given(callee, env, state);
    // A register of an argument by its name, or as nothing in particular if it has none.
    let passed = |register: u32| match (reads & bit(register) != 0, register < F) {
        (true, _) => name(register),
        (false, true) => "UNSET()".to_owned(),
        (false, false) => "FUNSET()".to_owned(),
    };
    let mut arguments: Vec<String> = (0..u32::from(whole)).map(|n| passed(3 + n)).collect();
    arguments.extend((0..u32::from(fractions)).map(|n| passed(F + 1 + n)));
    let gives = if fraction { "double" } else { "u64" };
    let function = match callee {
        Callee::At(at) if known && stack == 0 && !fraction => function_name(*at),
        // With arguments in memory the call is made by its instructions, in a frame that has
        // them where what is called reads them.
        _ if stack > 0 => {
            let Some(k) = state.sp[1] else { return Err("a stack pointer that is not followed".to_owned()) };
            let o = k + 112;
            let from = if o < 0 { format!("sp - {}", -o) } else { format!("above + {o}") };
            let size = (112 + 8 * u32::from(stack)).next_multiple_of(16);
            let mut all: Vec<String> = (0..8).map(|n| passed(3 + n)).collect();
            all.extend((0..13).map(|n| if n < u32::from(fractions) { passed(F + 1 + n) } else { "FUNSET()".to_owned() }));
            let gives = if fraction { "&f1" } else { "&(double){0}" };
            let made = match callee {
                Callee::At(at) => format!("CALLS({}", function_name(*at)),
                Callee::Through(_) => "CALLRS(ctr, r2".to_owned(),
            };
            return Ok(format!("{made}, {size}, {stack}, {from}, {}, {gives})", all.join(", ")));
        }
        // What gives a number with a fraction may give a whole one beside it: the call is made
        // so that both are had.
        Callee::At(at) if fraction => {
            let mut all: Vec<String> = (0..8).map(|n| if n < u32::from(whole) { passed(3 + n) } else { "UNSET()".to_owned() }).collect();
            all.extend((0..13).map(|n| if n < u32::from(fractions) { passed(F + 1 + n) } else { "FUNSET()".to_owned() }));
            return Ok(format!("CALLF({}, {}, &f1)", function_name(*at), all.join(", ")));
        }
        Callee::At(at) => format!("(({}){})", type_of(gives, whole, stack, fractions), function_name(*at)),

        Callee::Through(_) if fractions == 0 && !fraction => return Ok(format!("CALLR(ctr, r2, {})", arguments.join(", "))),
        Callee::Through(_) => {
            arguments.extend((u32::from(fractions)..13).map(|_| "FUNSET()".to_owned()));
            return Ok(format!("CALLRF(ctr, r2, {}, &f1)", arguments.join(", ")));
        }
    };
    Ok(format!("{function}({})", arguments.join(", ")))
}

/// Writes a function that was read as C.
fn write(read: &Read, size: u32, env: &Env<'_>, note: &str) -> Result<String, Kept> {
    let start = read.start;
    let inside = |at: u32| (start..start + size).contains(&at);
    // Where a branch goes has a label.
    let mut labels = BTreeSet::new();
    let (mut all, mut low, mut link, mut above): (Set, i32, bool, bool) = (0, 0, false, false);
    for (c, flow, state) in read.steps.iter().flatten() {
        if let Flow::Jump(at) | Flow::Branch(at, _) = flow {
            if inside(*at) {
                labels.insert(*at);
            }
        }
        if let Flow::Switch(_, places) = flow {
            labels.extend(places);
        }
        all |= c.reads | c.writes;
        if let Flow::Call(Callee::Through(_)) | Flow::CallIf(Callee::Through(_), _) | Flow::Leave(Callee::Through(_)) = flow {
            all |= bit(2) | bit(CTR);
        }
        // What a call passes is named, whether or not anything else names it.
        let callee = match flow {
            Flow::Call(callee) | Flow::CallIf(callee, _) | Flow::Leave(callee) => Some(callee.clone()),
            Flow::Jump(at) | Flow::Branch(at, _) if !inside(*at) => Some(Callee::At(*at)),
            _ => None,
        };
        for callee in callee.into_iter().chain([Callee::At(start + size)]) {
            all |= given(&callee, env, state).0 | given(&callee, env, &c.state).0;
        }
        low = low.min(c.low);
        link |= c.link;
        above |= c.above;
    }
    // The function has instructions of numbers with fractions: what the compiler makes of them
    // may use the register a callee gave its result in.
    let fractional = read.steps.iter().flatten().any(|(c, ..)| (c.reads | c.writes) >> F & 0xffff_ffff != 0);
    let mut body = String::new();
    // Whether `f1` holds what the function gives: written since the entry or the last call.
    let mut set = vec![false; read.steps.len()];
    for (i, step) in read.steps.iter().enumerate() {
        let Some((c, flow, state)) = step else { continue };
        let pc = start + 4 * i as u32;
        if labels.contains(&pc) {
            let _ = writeln!(body, "L_{pc:08x}:;");
        }
        for line in &c.out {
            let _ = writeln!(body, "    {line}");
        }
        // What `f1` has is given back beside `r3` if the function wrote it, or took it and
        // made no call since.
        let fraction_set = set[i] || c.writes & bit(F + 1) != 0 || (read.takes.fractions > 0 && c.state.fresh);
        let passed_on = fractional && c.state.given && matches!(flow, Flow::Return(_));
        if passed_on {
            all |= bit(F + 1);
        }
        let gives = if fraction_set || passed_on { "WITH_F1(r3, f1)".to_owned() } else { "r3".to_owned() };
        let leave = |callee: &Callee, state: &State| -> Result<String, Kept> {
            // What is jumped to is given the registers of a call's arguments and no more. Code
            // that stays as it is and that nothing calls may be of this function's middle,
            // and read any register.
            if let Callee::At(at) = callee {
                if !env.takes.contains_key(at) && !env.declared.contains(at) {
                    return Err("a jump into code that stays machine code".to_owned());
                }
            }
            Ok(format!("return {};", call(callee, env, state, false)?))
        };
        let mut carried = fraction_set;
        // What the function wrote to the vector unit's registers of arguments is in its locals:
        // it is put in the unit's own before anything else reads it there, which is at a call,
        // where the function is left for another, and, for the one of the result, at a return.
        let read_there = match flow {
            Flow::Call(_) | Flow::CallIf(..) | Flow::Leave(_) => 0x3ffc,
            Flow::Jump(at) | Flow::Branch(at, _) if !inside(*at) => 0x3ffc,
            Flow::Return(_) => 4,
            Flow::Next | Flow::Branch(..) if i + 1 == read.steps.len() => 0x3ffc,
            _ => 0,
        };
        for n in (2..14).filter(|n| (c.state.vectors & read_there) >> n & 1 != 0) {
            let _ = writeln!(body, "    VPUT({n}, v{n});");
        }
        if matches!(flow, Flow::CallIf(..)) && read.live[i] & bit(V + 2) != 0 {
            return Err("a vector read after a call made under a condition".to_owned());
        }
        match flow {
            Flow::Next | Flow::Stop => {}
            Flow::Jump(at) if inside(*at) => {
                let _ = writeln!(body, "    goto L_{at:08x};");
            }
            Flow::Jump(at) => {
                let _ = writeln!(body, "    {}", leave(&Callee::At(*at), &c.state)?);
            }
            Flow::Branch(at, holds) if inside(*at) => {
                let _ = writeln!(body, "    if ({holds}) goto L_{at:08x};");
            }
            Flow::Branch(at, holds) => {
                let _ = writeln!(body, "    if ({holds}) {}", leave(&Callee::At(*at), &c.state)?);
            }
            Flow::Return(None) => {
                let _ = writeln!(body, "    return {gives};");
            }
            Flow::Return(Some(holds)) => {
                let _ = writeln!(body, "    if ({holds}) return {gives};");
            }
            Flow::Call(callee) => {
                // The call gives a number with a fraction if that is what is read after it.
                let fraction = read.live[i] & bit(F + 1) != 0;
                let text = call(callee, env, state, fraction)?;
                all |= bit(3) | if fraction { bit(F + 1) } else { 0 };
                // A call through a pointer that has to do with fractions sets `f1` itself.
                let both = ["CALLRF(", "CALLF(", "CALLS(", "CALLRS("].iter().any(|made| text.starts_with(made));
                let _ = writeln!(body, "    {} = {text};", if fraction && !both { "f1" } else { "r3" });
                carried = fraction;
                // What it gave in the first register of fractions is given on at a return
                // that nothing writes that register before: it is taken here, so that what the
                // function does with fractions in between does not go over it.
                if fractional && !fraction && read.live[i] & bit(PASSED) != 0 {
                    all |= bit(F + 1);
                    let _ = writeln!(body, "    f1 = F1();");
                }
                // The vector it gives, if that is read after it, is taken from the unit's own.
                if read.live[i] & bit(V + 2) != 0 {
                    all |= bit(V + 2);
                    let _ = writeln!(body, "    v2 = VGET(2);");
                }
            }
            Flow::Switch(index, places) => {
                let _ = writeln!(body, "    switch ({}) {{", name(*index));
                let mut seen = BTreeMap::new();
                for (n, at) in places.iter().enumerate() {
                    seen.entry(*at).or_insert_with(Vec::new).push(4 * n);
                }
                for (at, cases) in seen {
                    let cases: Vec<String> = cases.iter().map(|case| format!("case {case}:")).collect();
                    let _ = writeln!(body, "    {} goto L_{at:08x};", cases.join(" "));
                    set[((at - start) / 4) as usize] |= carried;
                }
                let _ = writeln!(body, "    default: TRAP();\n    }}");
            }
            Flow::CallIf(callee, holds) => {
                let text = call(callee, env, state, false)?;
                all |= bit(3);
                let _ = writeln!(body, "    if ({holds}) r3 = {text};");
                carried = false;
            }
            Flow::Leave(callee) => {
                let _ = writeln!(body, "    {}", leave(callee, &c.state)?);
            }
        }
        let falls = matches!(flow, Flow::Next | Flow::Call(_) | Flow::CallIf(..) | Flow::Branch(..) | Flow::Return(Some(_)));
        if falls {
            match set.get_mut(i + 1) {
                Some(next) => *next |= carried,
                None => {
                    let _ = writeln!(body, "    {}", leave(&Callee::At(start + size), &c.state)?);
                }
            }
        }
        if let Flow::Jump(at) | Flow::Branch(at, _) = flow {
            if inside(*at) && *at > pc {
                set[((at - start) / 4) as usize] |= carried;
            }
        }
    }
    // The locals: every register named that is no parameter.
    let takes = read.takes;
    let parameter = |n: u32| (3..3 + u32::from(takes.whole)).contains(&n) || (F + 1..F + 1 + u32::from(takes.fractions)).contains(&n);
    let mut text = String::new();
    let _ = writeln!(text, "/* {start:#010x}{note} */");
    // What reads or writes its caller's frame is never made part of another function: the
    // frame it would find is that one's caller's.
    if above || body.contains("above + ") {
        let _ = writeln!(text, "__attribute__((noinline))");
    }
    let _ = writeln!(text, "{} {{", prototype(start, takes));
    if low < 0 || all & bit(1) != 0 {
        let _ = writeln!(text, "    FRAME({});", (-low + 15) / 16 * 16 + 32);
    }
    if link {
        let _ = writeln!(text, "    LINK();");
    }

    if above || body.contains("above + ") {
        let _ = writeln!(text, "    u64 above = ENTRY_SP();");
    }
    let mut whole = Vec::new();
    let mut fraction = Vec::new();
    for n in (0..76).filter(|&n| all & bit(n) != 0 && !parameter(n)) {
        match n {
            1 => whole.push("r1 = sp".to_owned()),
            2 => whole.push("r2 = TOC()".to_owned()),
            13 => whole.push("r13 = R13()".to_owned()),
            32..64 => fraction.push(format!("{} = FUNSET()", name(n))),
            _ => whole.push(format!("{} = UNSET()", name(n))),
        }
    }
    if !whole.is_empty() {
        let _ = writeln!(text, "    u64 {};", whole.join(", "));
    }
    if !fraction.is_empty() {
        let _ = writeln!(text, "    double {};", fraction.join(", "));
    }
    let vector: Vec<String> = (V..V + 32)
        .filter(|&n| all & bit(n) != 0)
        .map(|n| if read.vectors & bit(n) != 0 { format!("{} = VGET({})", name(n), n - V) } else { format!("{} = VUNSET()", name(n)) })
        .collect();
    if !vector.is_empty() {
        let _ = writeln!(text, "    ra_v {};", vector.join(", "));
    }
    for place in never_stored(&body) {
        let _ = writeln!(text, "    {place} = 0;");
    }
    text.push_str(&body);
    text.push_str("}\n");
    Ok(text)
}

/// The places of a function's own frame that its statements read and never store to: what is
/// there is a callee's to write, through an address it was given, and where it does not, the
/// original reads whatever an earlier call left at that depth of the stack. A frame of C is
/// elsewhere and of another size, so what is left there is something else with each compiler:
/// such a place starts as zero, so that what the function does is the same with all of them.
fn never_stored(body: &str) -> Vec<String> {
    const KINDS: [(&str, i64); 6] = [("U8", 1), ("U16", 2), ("U32", 4), ("U64", 8), ("F32", 4), ("F64", 8)];
    let (mut stores, mut loads): (Vec<(i64, i64)>, BTreeSet<(i64, &str)>) = (Vec::new(), BTreeSet::new());
    for line in body.lines() {
        let statement = line.trim_start();
        // A vector is stored whole, at the sixteen bytes its address is in.
        if let Some(below) = statement.strip_prefix("STVX(").and_then(|stored| stored.split_once(", sp - ")) {
            let digits = below.1.bytes().take_while(u8::is_ascii_digit).count();
            if let Ok(below) = below.1[..digits].parse::<i64>() {
                stores.push((-((below + 15) / 16 * 16), 16));
            }
        }
        let mut rest = line;
        while let Some(at) = rest.find("(sp - ") {
            let (before, after) = (&rest[..at], &rest[at + 6..]);
            rest = after;
            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
            let Ok(below) = after[..digits].parse::<i64>() else { continue };
            if !after[digits..].starts_with(')') {
                continue;
            }
            let named = |&&(kind, _): &&(&str, i64)| {
                before.strip_suffix(kind).is_some_and(|head| !head.ends_with(|c: char| c.is_ascii_alphanumeric() || c == '_'))
            };
            let Some(&(kind, size)) = KINDS.iter().find(named) else { continue };
            let first = before.len() == line.len() - statement.len() + kind.len();
            if first && after[digits + 1..].starts_with(" = ") {
                stores.push((-below, size));
            } else {
                loads.insert((-below, kind));
            }
        }
    }
    let size = |kind: &str| KINDS.iter().find(|(name, _)| *name == kind).map_or(8, |&(_, size)| size);
    let stored = |at: i64, kind: &str| stores.iter().any(|&(from, bytes)| from < at + size(kind) && at < from + bytes);
    loads.into_iter().filter(|&(at, kind)| !stored(at, kind)).map(|(at, kind)| format!("{kind}(sp - {})", -at)).collect()
}

/// How the writing of a module went.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct Counts {
    pub functions: usize,
    pub written: usize,
    /// What was taken for a function and is another module's function or no code at all.
    pub others: usize,
}

/// Whether what a function is kept for says it is no code of the module's own: a stub the
/// loader fills, or numbers that were taken for instructions.
fn other(why: &str) -> bool {
    let word = why.rsplit_once(", 0x").and_then(|(_, word)| u32::from_str_radix(word, 16).ok());
    why.starts_with("a stub")
        || why.starts_with("a branch to a fixed address")
        || why.starts_with("code that is not loaded")
        || why.starts_with("no code")
        || (why.starts_with("an instruction") && word.is_some_and(|word| matches!(word >> 26, 0 | 1 | 5 | 6 | 9 | 22 | 56 | 57 | 60 | 61)))
}

/// The C of a program's or a module's functions: the text of its header's prototypes, of its
/// source, and of the list of its functions.
fn sources(bytes: &[u8]) -> Result<(String, String, String, Counts)> {
    let module = Module::read(bytes)?;
    let linked: Vec<u64> = module.segments.iter().map(|segment| segment.address).collect();
    let memory = module.load(bytes, &linked)?;
    let found = module.functions(&memory, &linked);
    let code: Vec<(u32, u32)> = module
        .segments
        .iter()
        .filter(|segment| segment.kind == LOAD && segment.flags & 1 != 0)
        .map(|segment| (segment.address as u32, (segment.address + segment.file_size as u64) as u32))
        .collect();
    // The kernel is linked high in the 64 bits; what is above the low word is the same for all
    // of a program.
    let high = module.segments.iter().find(|segment| segment.kind == LOAD).map_or(0, |segment| segment.address & !0xffff_ffff);
    let word = |at: u32| {
        code.iter().any(|&(from, to)| (from..to).contains(&at)).then_some(())?;
        memory.at(high | u64::from(at))?.first_chunk::<4>().map(|bytes| u32::from_be_bytes(*bytes))
    };
    // Where each segment is loaded, as the C finds it: the one the table of contents is in by
    // that, and another by a word of that one which the loader sets to an address of it.
    let toc = module.contents(&memory).unwrap_or(0);
    // The table of contents is where the loader says by a word it sets: that word's segment
    // and what it adds are how far the table is from where the segment is loaded.
    let home = module.relocations.iter().find_map(|relocation| {
        let base = usize::from(relocation.base?);
        let at = module.segments.get(base)?.address.wrapping_add(relocation.addend);
        (relocation.kind == 1 && at == u64::from(toc)).then_some((base, relocation.addend))
    });
    let mut bases = String::new();
    let mut based = BTreeSet::new();
    if let Some((home, within)) = home.filter(|_| toc != 0) {
        let _ = writeln!(bases, "#define SEG{home} (TOC() - {within:#x}ull)");
        based.insert(home);
        for relocation in &module.relocations {
            let Some(base) = relocation.base.map(usize::from) else { continue };
            if relocation.kind == 1 && usize::from(relocation.segment) == home && based.insert(base) {
                let _ = writeln!(bases, "#define SEG{base} (Z32(U32(SEG{home} + {:#x})) - {:#x}ull)", relocation.offset, relocation.addend);
            }
        }
    }
    // The words of the code the loader changes: a half of an address, mostly.
    let mut moved = BTreeMap::new();
    for relocation in &module.relocations {
        let Some(segment) = module.segments.get(usize::from(relocation.segment)) else { continue };
        if segment.flags & 1 != 0 && !matches!(relocation.kind, 10 | 11) {
            let whole = match relocation.base.map(usize::from) {
                Some(base) if based.contains(&base) => (relocation.kind as u8, format!("SEG{base} + {:#x}", relocation.addend)),
                other => (0, format!("(was {}, of segment {other:?})", relocation.kind)),
            };
            moved.insert((segment.address + relocation.offset) as u32 & !3, whole);
        }
    }
    let exported: HashMap<u32, String> = found
        .iter()
        .filter_map(|function| {
            let (library, number) = function.export.as_ref()?;
            Some((function.address, format!(", {} {number:#010x}", library.as_deref().unwrap_or("its own"))))
        })
        .collect();
    // Where a function starts: where one was found, and where a jump out of another goes.
    let mut starts: BTreeSet<u32> = found.iter().map(|function| function.address).collect();
    let end_of = |at: u32| code.iter().find(|&&(from, to)| (from..to).contains(&at)).map_or(at, |&(_, to)| to);
    for _ in 0..6 {
        let mut more = Vec::new();
        let all: Vec<u32> = starts.iter().copied().collect();
        for (n, &start) in all.iter().enumerate() {
            let end = all.get(n + 1).copied().unwrap_or(u32::MAX).min(end_of(start));
            let mut at = start;
            while at < end {
                let Some(w) = word(at) else { break };
                let target = match w >> 26 {
                    18 if w & 3 == 0 => Some(at.wrapping_add_signed(((w & 0x03ff_fffc) as i32) << 6 >> 6)),
                    16 if w & 3 == 0 => Some(at.wrapping_add_signed(i32::from((w & 0xfffc) as u16 as i16))),
                    _ => None,
                };
                if let Some(target) = target.filter(|&target| !(start..end).contains(&target) && word(target).is_some()) {
                    more.push(target);
                }
                at += 4;
            }
        }
        let before = starts.len();
        starts.extend(more);
        if starts.len() == before {
            break;
        }
    }
    // Where a jump goes is no start if the code there is of the middle of a function: it uses
    // what the code before it set up. Such a piece is of the function before it, which other
    // functions jump into.
    let declared: BTreeSet<u32> = found.iter().map(|function| function.address).collect();
    let mut pieces: BTreeSet<u32> = BTreeSet::new();
    let sized = |starts: &BTreeSet<u32>| -> BTreeMap<u32, u32> {
        let all: Vec<u32> = starts.iter().copied().collect();
        all.iter().enumerate().map(|(n, &start)| (start, all.get(n + 1).copied().unwrap_or(u32::MAX).min(end_of(start)) - start)).collect()
    };
    for _ in 0..8 {
        let functions = sized(&starts);
        let none = HashMap::new();
        let env = Env { word: &word, functions: &functions, takes: &none, moved: &moved, declared: &declared };
        let gone: Vec<u32> = functions
            .iter()
            .filter(|&(start, _)| !exported.contains_key(start))
            .filter(|&(&start, &size)| read(start, size, &env).is_err_and(|why| why.starts_with("a piece of a function")))
            .map(|(&start, _)| start)
            .collect();
        if gone.is_empty() {
            break;
        }
        for start in gone {
            starts.remove(&start);
            pieces.insert(start);
        }
    }
    let functions = sized(&starts);
    // What each takes depends on what those it calls take: read until nothing changes.
    let mut takes: HashMap<u32, Takes> = HashMap::new();
    let mut kept: BTreeMap<u32, Kept> = BTreeMap::new();
    for round in 0..400 {
        let mut changed = false;
        for (&start, &size) in &functions {
            if kept.contains_key(&start) {
                continue;
            }
            let env = Env { word: &word, functions: &functions, takes: &takes, moved: &moved, declared: &declared };
            match read(start, size, &env) {
                Ok(read) => {
                    let old = takes.get(&start).copied();
                    let new = old.map_or(read.takes, |old| Takes {
                        whole: old.whole.max(read.takes.whole),
                        fractions: old.fractions.max(read.takes.fractions),
                        stack: old.stack.max(read.takes.stack),
                        open: old.open || read.takes.open,
                    });
                    if old != Some(new) {
                        takes.insert(start, new);
                        changed = true;
                    }
                }
                Err(why) => {
                    kept.insert(start, why);
                    changed |= takes.remove(&start).is_some() || round == 0;
                }
            }
        }
        if !changed {
            break;
        }
    }
    // Written again until no function that was to be C turns out to stay machine code: what
    // calls or jumps to one was written for what it then was.
    loop {
        let mut late: Vec<(u32, Kept)> = Vec::new();
        let (mut prototypes, mut source, mut list) = (bases.clone(), String::from("#include \"module.h\"\n"), String::new());
        let mut counts = Counts { functions: functions.len(), written: 0, others: 0 };
        for (&start, &size) in &functions {
            let env = Env { word: &word, functions: &functions, takes: &takes, moved: &moved, declared: &declared };
            let note = exported.get(&start).map_or("", String::as_str);
            let written = if kept.contains_key(&start) {
                Err(kept[&start].clone())
            } else {
                read(start, size, &env).and_then(|mut read| {
                    let settled = takes.get(&start).copied().unwrap_or(read.takes);
                    // What it takes is what every caller was told: if the reading did not settle,
                    // a register it reads would be no parameter.
                    if read.takes.whole > settled.whole || read.takes.fractions > settled.fractions || read.takes.stack > settled.stack {
                        return Err("what it takes did not settle".to_owned());
                    }
                    read.takes = settled;
                    // The bytes that are the function's code for sure: to the last instruction it
                    // reaches. After that may be what another reads.
                    let reached = 4 * read.steps.iter().rposition(Option::is_some).map_or(0, |last| last + 1);
                    write(&read, size, &env, note).map(|text| (text, reached))
                })
            };
            match written {
                Ok((text, reached)) => {
                    let own = takes.get(&start).copied().unwrap_or_default();
                    let _ = writeln!(prototypes, "{};", prototype(start, own));
                    let _ = writeln!(source, "\n{text}");
                    // Another function jumps into this one: the original stays where it is for that.
                    let apart = if pieces.range(start + 1..start + reached as u32).next().is_some() { " apart" } else { "" };
                    let _ = writeln!(list, "{start:#010x} {reached} {} {} {}{apart}", function_name(start), own.whole, own.fractions);
                    counts.written += 1;
                }
                Err(why) => {
                    if !kept.contains_key(&start) {
                        late.push((start, why.clone()));
                    }
                    if std::env::var("RAS_PS3_C_LIST").is_ok_and(|wanted| why.contains(&wanted)) {
                        let _ = writeln!(list, "; {start:#010x} {why}");
                        for at in (start..start + size.min(1024)).step_by(4) {
                            let Some(w) = word(at) else { break };
                            let text = ra_asm_ppc::disasm::disassemble(w, u64::from(at)).unwrap_or_else(|| format!(".long {w:#010x}"));
                            let _ = writeln!(list, ";   {at:08x} {w:08x} {text}");
                        }
                    }
                    if other(&why) {
                        counts.functions -= 1;
                        counts.others += 1;
                    }
                    // What stays machine code takes what each call of it gives.
                    let _ = writeln!(prototypes, "u64 {}();", function_name(start));
                    let _ = writeln!(list, "{start:#010x} {size} {} - - {why}", function_name(start));
                }
            }
        }
        if late.is_empty() {
            return Ok((prototypes, source, list, counts));
        }
        for (start, why) in late {
            takes.remove(&start);
            kept.insert(start, why);
        }
    }
}

/// Whether a folder of C was made of a `PlayStation 3` program.
pub(crate) fn is_c(from: &Path) -> bool {
    from.join("ps3.h").is_file()
}

/// Writes a file unless it has that in it already: what was made from it is then still good.
pub(crate) fn write_new(path: &Path, text: &str) -> Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == text.as_bytes()) {
        return Ok(());
    }
    std::fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))
}

/// Writes the C of one file of what is at `path`, if it is a program: its folder's name, the
/// list of its functions and how many of them there are.
fn module(path: &Path, file: &Path, out: &Path) -> Result<Option<(String, String, Counts)>> {
    let Some(bytes) = crate::ps3::program(file) else { return Ok(None) };
    let inner = file.strip_prefix(path).ok().filter(|inner| !inner.as_os_str().is_empty());
    let folder: String = inner.map_or_else(
        || file.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        |inner| inner.to_string_lossy().replace(['\\', '/'], "_"),
    );
    let (prototypes, source, list, counts) = match sources(&bytes) {
        Ok(made) => made,
        Err(error) => {
            println!("{folder}: not read: {error:#}");
            return Ok(None);
        }
    };
    let into = out.join(&folder);
    std::fs::create_dir_all(&into)?;
    write_new(&into.join("module.h"), &format!("#pragma once\n#include \"../ps3.h\"\n\n{prototypes}"))?;
    write_new(&into.join("module.c"), &source)?;
    write_new(&into.join("functions.txt"), &list)?;
    Ok(Some((folder, list, counts)))
}

/// `ras decompile` of a program, a module, or every one of an unpacked firmware.
pub(crate) fn decompile(path: &Path, out: &Path) -> Result<()> {
    let mut files = Vec::new();
    let mut folders = vec![path.to_owned()];
    while let Some(next) = folders.pop() {
        if next.is_dir() {
            for entry in std::fs::read_dir(&next).with_context(|| format!("cannot read {}", next.display()))? {
                folders.push(entry?.path());
            }
        } else {
            files.push(next);
        }
    }
    files.sort();
    std::fs::create_dir_all(out).with_context(|| format!("cannot make {}", out.display()))?;
    write_new(&out.join("ps3.h"), &HEADER.replace("/* prototypes */\n", ""))?;
    let (mut modules, mut all) = (String::new(), Counts::default());
    let mut why: BTreeMap<String, usize> = BTreeMap::new();
    let only = std::env::var("RAS_PS3_ONLY").unwrap_or_default();
    files.retain(|file| only.is_empty() || only.split(',').any(|part| file.to_string_lossy().contains(part)));
    // The modules are none of each other's business: as many at a time as there is work for.
    let next = AtomicUsize::new(0);
    let work = || -> Result<Vec<(usize, String, String, Counts)>> {
        let mut made = Vec::new();
        loop {
            let n = next.fetch_add(1, Ordering::Relaxed);
            let Some(file) = files.get(n) else { return Ok(made) };
            if let Some((folder, list, counts)) = module(path, file, out)? {
                made.push((n, folder, list, counts));
            }
        }
    };
    let threads = std::thread::available_parallelism().map_or(1, |cores| (cores.get() / 2).clamp(1, 8));
    let ends: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads.into_iter().map(|thread| thread.join().expect("a reading that panicked")).collect()
    });
    let mut made = Vec::new();
    for end in ends {
        made.extend(end?);
    }
    made.sort_by_key(|&(n, ..)| n);
    for (_, folder, list, counts) in made {
        for line in list.lines() {
            let parts: Vec<&str> = line.splitn(6, ' ').collect();
            if let Some(reason) = parts.get(5).filter(|reason| !other(reason)) {
                // The instruction's own bits are not part of the reason.
                let reason = reason.split(", 0x").next().unwrap_or(reason);
                let reason = reason.split(": ").next().unwrap_or(reason);
                *why.entry(reason.to_owned()).or_default() += 1;
            }
        }
        let _ = writeln!(modules, "{folder} {} {} {}", counts.functions, counts.written, counts.others);
        println!("{folder}: {} of {} functions are C", counts.written, counts.functions);
        all.functions += counts.functions;
        all.written += counts.written;
        all.others += counts.others;
    }
    std::fs::write(out.join("modules.txt"), modules)?;
    println!("{}: {} of {} functions are C; {} more are stubs or no code", out.display(), all.written, all.functions, all.others);
    let mut reasons: Vec<(usize, String)> = why.into_iter().map(|(reason, count)| (count, reason)).collect();
    reasons.sort_by(|a, b| b.cmp(a));
    for (count, reason) in reasons {
        println!("  {count} kept: {reason}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The statements of one instruction at the start of a function.
    fn said(word: u32) -> Vec<String> {
        let mut sp = [None; 32];
        sp[1] = Some(0);
        let mut c = Ctx::new(State {
            sp,
            numbers: [None; 32],
            slots: 0,
            fractions: 0x3ffe,
            ints: 0xff,
            fresh: true,
            stale: 0,
            unset: 0,
            saved: 0,
            vectors: 0,
            given: false,
        });
        step(word, 0x1000, &mut c).expect("an instruction the writer has words for");
        c.out
    }

    /// A function of the words given, read at `0x1000` with one more function after it.
    fn function(words: &[u32]) -> Result<(Read, String), Kept> {
        let word = |at: u32| words.get((at.checked_sub(0x1000)? / 4) as usize).copied();
        let size = 4 * words.len() as u32;
        let functions = BTreeMap::from([(0x1000, size), (0x2000, 4)]);
        let (takes, moved) = (HashMap::new(), BTreeMap::new());
        let declared = BTreeSet::from([0x1000, 0x2000]);
        let env = Env { word: &word, functions: &functions, takes: &takes, moved: &moved, declared: &declared };
        let read = read(0x1000, size, &env)?;
        let text = write(&read, size, &env, "")?;
        Ok((read, text))
    }

    #[test]
    fn what_only_a_callee_may_have_written_starts_as_zero() {
        // stdu r1, -128(r1); mflr r0; std r31, 120(r1); std r0, 144(r1); addi r3, r1, 112; bl 0x2000;
        // lwz r3, 112(r1); ld r0, 144(r1); ld r31, 120(r1); mtlr r0; addi r1, r1, 128; blr
        let words = [
            0xf821_ff81,
            0x7c08_02a6,
            0xfbe1_0078,
            0xf801_0090,
            0x3861_0070,
            0x4800_0fed,
            0x8061_0070,
            0xe801_0090,
            0xebe1_0078,
            0x7c08_03a6,
            0x3821_0080,
            0x4e80_0020,
        ];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("r3 = U32(sp - 16);"), "{text}");
        let (starts, stores) =
            (text.find("U32(sp - 16) = 0;").expect("it starts as zero"), text.find("U64(sp - 128) = r1;").expect("the frame"));
        assert!(starts < stores, "before anything else of the function\n{text}");
        assert!(!text.contains("U64(sp - 8) = 0;"), "what the function stores itself is left alone\n{text}");
    }

    #[test]
    fn an_instruction_is_a_statement_of_its_registers() {
        assert_eq!(said(0x3864_0005), ["r3 = r4 + 5;"], "addi r3, r4, 5");
        assert_eq!(said(0x8123_0008), ["r9 = U32(r3 + 8);"], "lwz r9, 8(r3)");
        assert_eq!(said(0x2f83_0000), ["cr7 = CMP((s32)r3, (s32)0);"], "cmpwi cr7, r3, 0");
        assert_eq!(said(0x7c63_2214), ["r3 = r3 + r4;"], "add r3, r3, r4");
        assert_eq!(said(0x5463_103a), ["r3 = Z32(r3 << 2);"], "slwi r3, r3, 2");
    }

    #[test]
    fn what_a_function_keeps_below_its_stack_pointer_is_in_its_own_buffer() {
        // stdu r1, -112(r1); std r31, 104(r1); addi r1, r1, 112; blr
        let (read, text) = function(&[0xf821_ff91, 0xfbe1_0068, 0x3821_0070, 0x4e80_0020]).expect("a function of C");
        assert_eq!(read.takes, Takes { whole: 1, ..Takes::default() }, "what it gives back in r3 is what it took there");
        assert!(text.contains("FRAME(144);"), "{text}");
        assert!(text.contains("U64(sp - 8) = r31;"), "{text}");
        assert!(text.contains("r1 = sp;"), "{text}");
    }

    #[test]
    fn a_vector_among_the_arguments_in_memory_is_passed_and_taken() {
        // mflr r0; std r0, 16(r1); stdu r1, -160(r1); addi r29, r1, 48 as r9; li r0, 64;
        // stvx v2, r9, r0; mtctr r3; bctrl; addi r1, r1, 160; ld r0, 16(r1); mtlr r0; blr.
        let words = [
            0x7c08_02a6,
            0xf801_0010,
            0xf821_ff61,
            0x3921_0030,
            0x3800_0040,
            0x7c49_01ce,
            0x7c69_03a6,
            0x4e80_0421,
            0x3821_00a0,
            0xe801_0010,
            0x7c08_03a6,
            0x4e80_0020,
        ];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("STVX(v2, sp - 48);"), "{text}");
        assert!(text.contains("CALLRS("), "the callee finds it in memory: {text}");

        // li r0, 112; lvx v2, r1, r0; blr
        let (read, text) = function(&[0x3800_0070, 0x7c41_00ce, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains("LVX(above + 112)"), "{text}");
        assert_eq!(read.takes.stack, 2);
    }

    #[test]
    fn a_jump_through_the_table_after_it_is_a_switch() {
        // lwzx r0, r9, r10; extsw r0, r0; add r0, r0, r10; mtctr r0; bctr; the table of two
        // places; li r3, 1; blr.
        let words = [0x7c09_502e, 0x7c00_07b4, 0x7c00_5214, 0x7c09_03a6, 0x4e80_0420, 8, 12, 0x3860_0001, 0x4e80_0020];
        let (read, text) = function(&words).expect("a function of C");
        assert!(matches!(&read.steps[4], Some((_, Flow::Switch(9, places), _)) if places == &[0x101c, 0x1020]));
        assert!(text.contains("switch (r9) {"), "{text}");
        assert!(text.contains("case 0: goto L_0000101c;") && text.contains("case 4: goto L_00001020;"), "{text}");
        assert_eq!(read.takes.whole, 8, "the index and the table are read before they are written");
    }

    /// The jump of a `switch` as compilers make it: the table's address from the table of
    /// contents, the number in `number` shifted into r9, and the jump; seven instructions.
    fn jump_by_table(number: u32) -> [u32; 7] {
        // lwz r11, -32764(r2); rldic r9, number, 2, 30; lwzx r0, r9, r11; extsw r0, r0;
        // add r0, r0, r11; mtctr r0; bctr
        [0x8162_8004, 0x7809_1788 | number << 21, 0x7c09_582e, 0x7c00_07b4, 0x7c00_5a14, 0x7c09_03a6, 0x4e80_0420]
    }

    #[test]
    fn a_table_ends_where_the_code_for_another_number_starts() {
        // cmplwi cr7, r3, 1; bgt cr7, 0x102c; the jump; the table of two places; li r3, 0; blr;
        // li r3, 1; blr.
        let mut words = vec![0x2b83_0001, 0x419d_0028];
        words.extend(jump_by_table(3));
        words.extend([0x10, 0x14, 0x3860_0000, 0x4e80_0020, 0x3860_0001, 0x4e80_0020]);
        let (read, text) = function(&words).expect("a function of C");
        assert!(matches!(&read.steps[8], Some((_, Flow::Switch(9, places), _)) if places == &[0x1034, 0x1038]));
        assert!(text.contains("case 0: goto L_00001034;") && text.contains("case 4: goto L_00001038;"), "{text}");
        assert!(text.contains("if ((cr7 & 4)) goto L_0000102c;") && text.contains("default: TRAP();"), "{text}");
        // A compare that lets more numbers through than the table has places keeps the function:
        // cmplwi cr7, r3, 5.
        words[0] = 0x2b83_0005;
        let why = function(&words).err().expect("a function that stays");
        assert_eq!(why, "a jump through a table");
        // One that lets fewer through leaves the rest of the table out: cmplwi cr7, r3, 0.
        words[0] = 0x2b83_0000;
        let (read, _) = function(&words).expect("a function of C");
        assert!(matches!(&read.steps[8], Some((_, Flow::Switch(9, places), _)) if places == &[0x1034]));
    }

    #[test]
    fn a_place_of_a_table_may_be_before_the_jump() {
        // b 0x100c; li r3, 7; blr; the jump; the table of two places, the first of them back at
        // 0x1004; li r3, 1; blr.
        let mut words = vec![0x4800_000c, 0x3860_0007, 0x4e80_0020];
        words.extend(jump_by_table(4));
        words.extend([0xffff_ffdc, 8, 0x3860_0001, 0x4e80_0020]);
        let (read, text) = function(&words).expect("a function of C");
        assert!(matches!(&read.steps[9], Some((_, Flow::Switch(9, places), _)) if places == &[0x1004, 0x1030]));
        assert!(text.contains("case 0: goto L_00001004;") && text.contains("case 4: goto L_00001030;"), "{text}");
        // A place that is in the table itself is none.
        words[10] = 0;
        let why = function(&words).err().expect("a function that stays");
        assert_eq!(why, "a jump through a table");
    }

    #[test]
    fn a_function_that_reads_what_a_call_left_stays_machine_code() {
        // bl 0x2000; mr r3, r4; blr
        let why = function(&[0x4800_1001, 0x7c83_2378, 0x4e80_0020]).err().expect("a function that stays");
        assert!(why.starts_with("a register read as a call left it"), "{why}");
        // A call of what is no function is not written either: b 0x3000.
        let why = function(&[0x4800_2000]).err().expect("a function that stays");
        assert!(why.starts_with("a call of what is no function"), "{why}");
    }

    #[test]
    fn code_that_takes_back_what_it_did_not_put_away_is_a_piece_of_a_function() {
        // ld r31, -8(r1); blr
        let why = function(&[0xebe1_fff8, 0x4e80_0020]).err().expect("a piece");
        assert_eq!(why, "a piece of a function: it takes r31 back from a frame it did not put it in");
        // mr r3, r30; blr
        let why = function(&[0x7fc3_f378, 0x4e80_0020]).err().expect("a piece");
        assert_eq!(why, "a piece of a function: it reads r30, which it did not set");
        // The same after it put them away is a function: std r31, -8(r1); ld r31, -8(r1); blr.
        function(&[0xfbe1_fff8, 0xebe1_fff8, 0x4e80_0020]).expect("a function of C");
    }

    #[test]
    fn a_jump_through_a_table_of_no_known_shape_is_kept() {
        // mtctr r9; bctr: no table after it, and no descriptor's table of contents before it.
        let why = function(&[0x7d29_03a6, 0x4e80_0420]).err().expect("a function that stays");
        assert_eq!(why, "a jump through a table");
    }

    #[test]
    fn a_call_with_arguments_in_memory_is_made_in_a_frame_with_them() {
        // stdu r1, -144(r1); mflr r0; std r0, 160(r1); std r3, 112(r1); bl 0x2000; ld r0, 160(r1);
        // mtlr r0; addi r1, r1, 144; blr
        let words = [0xf821_ff71, 0x7c08_02a6, 0xf801_00a0, 0xf861_0070, 0x4800_0ff1, 0xe801_00a0, 0x7c08_03a6, 0x3821_0090, 0x4e80_0020];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("U64(sp - 32) = r3;"), "{text}");
        assert!(text.contains("r3 = CALLS(F_00002000, 128, 1, sp - 32, r3, r4, r5, r6, r7, r8, r9, r10, f1, "), "{text}");
        assert!(text.contains("U64(link + 16) = r0;"), "{text}");
    }

    #[test]
    fn a_word_of_a_fraction_is_no_end_of_the_arguments_in_memory() {
        // The same, with the second word of the arguments in memory and none in the first, which
        // is that of a number passed in f1: std r3, 120(r1).
        let words = [0xf821_ff71, 0x7c08_02a6, 0xf801_00a0, 0xf861_0078, 0x4800_0ff1, 0xe801_00a0, 0x7c08_03a6, 0x3821_0090, 0x4e80_0020];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("r3 = CALLS(F_00002000, 128, 2, sp - 32, r3, "), "{text}");
        // The word its caller left for r3, std r3, 192(r1), is no argument of what it calls.
        let words = [0xf821_ff71, 0x7c08_02a6, 0xf801_00a0, 0xf861_00c0, 0x4800_0ff1, 0xe801_00a0, 0x7c08_03a6, 0x3821_0090, 0x4e80_0020];
        let (_, text) = function(&words).expect("a function of C");
        assert!(!text.contains("CALLS("), "{text}");
    }

    #[test]
    fn a_call_through_a_pointer_is_made_with_its_arguments_in_memory() {
        // stdu r1, -144(r1); mflr r0; std r0, 160(r1); std r3, 112(r1); std r2, 40(r1);
        // lwz r0, 0(r4); mtctr r0; lwz r2, 4(r4); bctrl; ld r2, 40(r1); ld r0, 160(r1);
        // mtlr r0; addi r1, r1, 144; blr
        let words = [
            0xf821_ff71,
            0x7c08_02a6,
            0xf801_00a0,
            0xf861_0070,
            0xf841_0028,
            0x8004_0000,
            0x7c09_03a6,
            0x8044_0004,
            0x4e80_0421,
            0xe841_0028,
            0xe801_00a0,
            0x7c08_03a6,
            0x3821_0090,
            0x4e80_0020,
        ];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("r3 = CALLRS(ctr, r2, 128, 1, sp - 32, r3, "), "{text}");
    }

    #[test]
    fn a_fraction_a_callee_gave_is_given_on_at_a_return() {
        // bl 0x2000; lfs f0, 0(r3); stfs f0, 4(r3); blr: what the compiler makes of the load
        // and the store may use f1, so what the callee left there is taken right after the call.
        let (_, text) = function(&[0x4800_1001, 0xc003_0000, 0xd003_0004, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains(");\n    f1 = F1();\n    f0 = F32(r3);"), "{text}");
        assert!(text.contains("    return WITH_F1(r3, f1);"), "{text}");
        // A function that writes that register itself gives its own: bl 0x2000; lfs f1, 0(r3); blr.
        let (_, text) = function(&[0x4800_1001, 0xc023_0000, 0x4e80_0020]).expect("a function of C");
        assert!(!text.contains("F1()") && text.contains("    return WITH_F1(r3, f1);"), "{text}");
        // One with no instruction of fractions leaves the register as it is: bl 0x2000; blr.
        let (_, text) = function(&[0x4800_1001, 0x4e80_0020]).expect("a function of C");
        assert!(!text.contains("F1()") && text.contains("    return r3;"), "{text}");
        // What is between two calls is not given on: bl 0x2000; lfs f0, 0(r3); bl 0x2000; blr.
        let (_, text) = function(&[0x4800_1001, 0xc003_0000, 0x4800_0ff9, 0x4e80_0020]).expect("a function of C");
        assert_eq!(text.matches("F1()").count(), 1, "{text}");
    }

    #[test]
    fn an_instruction_of_the_vector_unit_is_a_word_of_the_header() {
        assert_eq!(said(0x1064_2800), ["v3 = VADDUBM(v4, v5);"], "vaddubm v3, v4, v5");
        assert_eq!(said(0x1064_2a00), ["v3 = VADDUBS(v4, v5);"], "vaddubs v3, v4, v5");
        assert_eq!(said(0x1064_29ab), ["v3 = VPERM(v4, v5, v6);"], "vperm v3, v4, v5, v6");
        assert_eq!(said(0x1064_2a2c), ["v3 = VSLDOI(v4, v5, 8);"], "vsldoi v3, v4, v5, 8");
        assert_eq!(said(0x103f_038c), ["v1 = VSPLTISW(-1);"], "vspltisw v1, -1");
        assert_eq!(said(0x1064_2b4a), ["v3 = VCFSX(v5, 4);"], "vcfsx v3, v5, 4");
        assert_eq!(said(0x1064_2c86), ["v3 = VCMPEQUW(v4, v5);", "cr6 = VCR6(v3);"], "vcmpequw. v3, v4, v5");
        assert_eq!(said(0x1064_2fc6), ["v3 = VCMPBFP(v4, v5);", "cr6 = VCR6B(v3);"], "vcmpbfp. v3, v4, v5");
        assert_eq!(said(0x1060_0604), ["v3 = MFVSCR();"], "mfvscr v3");
        assert_eq!(said(0x1000_2e44), ["MTVSCR(v5);"], "mtvscr v5");
        assert_eq!(said(0x7c64_28ce), ["v3 = LVX(r4 + r5);"], "lvx v3, r4, r5");
        assert_eq!(said(0x7c64_29ce), ["STVX(v3, r4 + r5);"], "stvx v3, r4, r5");
        assert_eq!(said(0x7c60_280c), ["v3 = LVSL(r5);"], "lvsl v3, 0, r5");
        assert_eq!(said(0x7c64_2c0e), ["v3 = LVLX(r4 + r5);"], "lvlx v3, r4, r5");
    }

    #[test]
    fn a_vector_register_with_itself_is_not_read() {
        // vxor v0, v0, v0; vcmpequw v1, v1, v1; vor v3, v0, v0; stvx v3, 0, r3; stvx v1, 0, r4; blr
        let words = [0x1000_04c4, 0x1021_0886, 0x1060_0484, 0x7c60_19ce, 0x7c20_21ce, 0x4e80_0020];
        let (read, text) = function(&words).expect("a function of C");
        assert!(text.contains("ra_v v0 = VUNSET(), v1 = VUNSET(), v3 = VUNSET();"), "{text}");
        assert!(text.contains("v0 = VZERO();") && text.contains("v1 = VONES();") && text.contains("v3 = v0;"), "{text}");
        assert_eq!(read.takes.whole, 2);
    }

    #[test]
    fn a_vector_across_a_call_is_in_the_units_own_register() {
        // What it takes, it takes from there: stvx v2, 0, r3; blr.
        let (_, text) = function(&[0x7c40_19ce, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains("ra_v v2 = VGET(2);"), "{text}");
        // What it gives, it puts there: vspltisw v2, 1; vspltisw v13, 1; blr.
        let (_, text) = function(&[0x1041_038c, 0x11a1_038c, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains("ra_v v2 = VUNSET(), v13 = VUNSET();"), "{text}");
        assert!(text.contains("    VPUT(2, v2);\n    return r3;") && !text.contains("VPUT(13"), "{text}");
        // What it passes, all of it: vspltisw v2, 1; vspltisw v13, 1; bl 0x2000; blr, which has
        // nothing of its own to give after the call.
        let (_, text) = function(&[0x1041_038c, 0x11a1_038c, 0x4800_0ff9, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains("    VPUT(2, v2);\n    VPUT(13, v13);\n    r3 = "), "{text}");
        assert!(text.ends_with("f13);\n    return r3;\n}\n"), "{text}");
        // What a call gives is taken from there if it is read: bl 0x2000; stvx v2, 0, r3; blr.
        let (_, text) = function(&[0x4800_1001, 0x7c40_19ce, 0x4e80_0020]).expect("a function of C");
        assert!(text.contains(");\n    v2 = VGET(2);\n    STVX(v2, r3);"), "{text}");
        // Another register has nothing after a call: bl 0x2000; stvx v3, 0, r3; blr.
        let why = function(&[0x4800_1001, 0x7c60_19ce, 0x4e80_0020]).err().expect("a function that stays");
        assert_eq!(why, "a register read as a call left it: v3");
    }

    #[test]
    fn a_vector_register_kept_for_the_caller_is_put_in_the_frame() {
        // stdu r1, -160(r1); li r0, 112; stvx v20, r1, r0; vspltisw v20, 1; lvx v20, r1, r0;
        // addi r1, r1, 160; blr
        let words = [0xf821_ff61, 0x3800_0070, 0x7e81_01ce, 0x1281_038c, 0x7e81_00ce, 0x3821_00a0, 0x4e80_0020];
        let (_, text) = function(&words).expect("a function of C");
        assert!(text.contains("STVX(v20, sp - 48);") && text.contains("v20 = LVX(sp - 48);"), "{text}");
        assert!(text.contains("FRAME(320);"), "{text}");
        // Taken back and never put there, it is the end of a function that starts elsewhere.
        let why = function(&words[4..]).err().expect("a piece");
        assert_eq!(why, "a piece of a function: it takes v20 back from a frame it did not put it in");
    }
}
