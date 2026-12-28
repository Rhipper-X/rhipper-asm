//! The programs of the `PlayStation 2`'s vector units as C.
//!
//! A program's pairs run in step, and all that shows of their timing is known before it runs: how
//! long an instruction stalls for a result, which of the flags of four cycles ago one sees, and
//! whether a division is through. So the C has none of it. A block of pairs is written once for
//! each state of the pipeline it is come to with, and in it each value is simply the right one.
//!
//! The numbers are the unit's: cut off, not rounded, without infinities. The processor's own
//! 32-bit arithmetic gives them when it cuts off and takes denormals as zero, but at the end of
//! the range, where the C goes over to 64 bits.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;

/// The accumulator's number among the registers.
const ACC: usize = 32;
const LATENCY: u32 = 4;
/// The blocks past which a program is left to the interpreter.
const MOST: usize = 1500;

/// A program: where it starts, in pairs, and all of its unit's program memory.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Program {
    pub entry: u16,
    /// The words, of each pair the lower instruction first.
    pub words: Vec<u32>,
    /// Whether the status register's flags are to be kept: they are only when something reads them.
    pub status: bool,
}

/// A program as C, and the pairs it was made from.
pub struct Source {
    pub c: String,
    pub pairs: Vec<u16>,
}

/// Whether a lower instruction reads the status register's flags.
pub fn reads_status(word: u32) -> bool {
    matches!(word >> 25, 0x14 | 0x16 | 0x17)
}

fn reads_mac(word: u32) -> bool {
    matches!(word >> 25, 0x18 | 0x1a | 0x1b)
}

fn reads_clip(word: u32) -> bool {
    matches!(word >> 25, 0x10 | 0x12 | 0x13 | 0x1c)
}

fn signed(word: u32, bits: u32) -> i32 {
    (word << (32 - bits)).cast_signed() >> (32 - bits)
}

fn fields(word: u32) -> (u32, usize, usize) {
    (word >> 21 & 15, (word >> 16 & 31) as usize, (word >> 11 & 31) as usize)
}

/// The code of an instruction whose code is in two fields, or its first.
fn code(word: u32) -> u32 {
    if word & 63 >= 60 { word >> 4 & 0x7c | word & 3 } else { word & 63 }
}

/// How a lower instruction goes on.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Goes {
    On,
    To(u16),
    Either(u16),
    Register,
}

impl Program {
    fn pairs(&self) -> usize {
        self.words.len() / 2
    }

    fn pair(&self, at: u16) -> (u32, u32) {
        let at = usize::from(at) % self.pairs();
        (self.words[2 * at + 1], self.words[2 * at])
    }

    fn after(&self, at: u16, by: i32) -> u16 {
        (i32::from(at) + by).rem_euclid(self.pairs() as i32) as u16
    }

    fn goes(&self, at: u16) -> Goes {
        let (upper, lower) = self.pair(at);
        if upper >> 31 != 0 {
            return Goes::On;
        }
        let to = self.after(at, 1 + signed(lower, 11));
        match lower >> 25 {
            0x20 | 0x21 => Goes::To(to),
            0x24 | 0x25 => Goes::Register,
            0x28 | 0x29 | 0x2c..=0x2f => Goes::Either(to),
            _ => Goes::On,
        }
    }

    fn links(&self, at: u16) -> bool {
        let (upper, lower) = self.pair(at);
        upper >> 31 == 0 && matches!(lower >> 25, 0x21 | 0x25)
    }

    fn ends(&self, at: u16) -> bool {
        self.pair(at).0 >> 30 & 1 != 0
    }

    /// The pairs the program comes to, those a branch goes to, and the places a jump through a
    /// register may return to. None for one with a branch where another's effect is due.
    fn reach(&self) -> Option<(BTreeSet<u16>, BTreeSet<u16>, BTreeSet<u16>)> {
        let (mut reached, mut targets, mut links) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        let mut jumps = false;
        let mut left = vec![self.entry];
        while let Some(at) = left.pop() {
            if !reached.insert(at) {
                continue;
            }
            let next = self.after(at, 1);
            let goes = self.goes(at);
            if self.ends(at) {
                reached.insert(next);
                continue;
            }
            if goes == Goes::On {
                left.push(next);
                continue;
            }
            if self.goes(next) != Goes::On || self.ends(next) {
                return None;
            }
            reached.insert(next);
            let behind = self.after(at, 2);
            if self.links(at) {
                links.insert(behind);
                if jumps {
                    targets.insert(behind);
                    left.push(behind);
                }
            }
            match goes {
                Goes::To(to) => {
                    targets.insert(to);
                    left.push(to);
                }
                Goes::Either(to) => {
                    targets.extend([to, behind]);
                    left.extend([to, behind]);
                }
                _ => {
                    if !jumps {
                        jumps = true;
                        targets.extend(&links);
                        left.extend(&links);
                    }
                }
            }
        }
        Some((reached, targets, links))
    }

    /// The program as C, if it can be.
    pub fn compile(&self) -> Option<Source> {
        let (reached, targets, links) = self.reach()?;
        let any = |test: fn(u32) -> bool| {
            reached.iter().any(|&at| {
                let (upper, lower) = self.pair(at);
                upper >> 31 == 0 && test(lower)
            })
        };
        let mut writer = Writer {
            program: self,
            targets,
            links,
            seen: [any(reads_mac), any(reads_status), any(reads_clip)],
            blocks: HashMap::new(),
            left: Vec::new(),
            out: String::new(),
            fresh: 0,
        };
        writer.block(State { at: self.entry, ..State::default() });
        while let Some((n, state)) = writer.left.pop() {
            if writer.blocks.len() > MOST {
                return None;
            }
            writer.write(n, state);
        }
        let mut c = String::from(PRELUDE);
        let _ = writeln!(c, "#define MASK {:#x}u", if self.words.len() > 1024 { 0x3ff } else { 0xff });
        c.push_str("static __attribute__((noinline)) void run(S *s) {\n  u8 *memory = s->memory;\n  i32 left = s->left;\n");
        for n in 0..33 {
            let _ = writeln!(c, "  v4 f{n} = s->f[{n}];");
        }
        for n in 0..16 {
            let _ = writeln!(c, "  u32 vi{n} = s->vi[{n}];");
        }
        c.push_str("  u32 q = s->q, i = s->i, r = s->r, p = s->p, qn = 0, pn = 0, was = 0, sent = 0, pc = 0;\n");
        for name in FLAGS {
            let _ = writeln!(c, "  u32 {name} = s->{name}, {name}_seen = {name}, {name}_0 = 0, {name}_1 = 0, {name}_2 = 0, {name}_3 = 0;");
        }
        c.push_str("  goto b0;\n");
        c.push_str(&writer.out);
        c.push_str("out:\n");
        for n in 1..33 {
            let _ = writeln!(c, "  s->f[{n}] = f{n};");
        }
        for n in 1..16 {
            let _ = writeln!(c, "  s->vi[{n}] = vi{n};");
        }
        c.push_str("  s->q = q; s->i = i; s->r = r; s->p = p; s->pc = pc; s->left = left;\n");
        for name in FLAGS {
            let _ = writeln!(c, "  s->{name} = {name};");
        }
        c.push_str("  (void)f0; (void)vi0; (void)qn; (void)pn; (void)was; (void)sent;\n}\n");
        c.push_str(ENTRY);
        Some(Source { c, pairs: reached.into_iter().collect() })
    }
}

const FLAGS: [&str; 3] = ["mac", "status", "clip"];

/// What of the pipeline a block is come to with, its times from the block's first cycle on. The
/// values themselves are in variables: the flags to come in order, the quotient, the integer
/// register as it was before the last pair, and the packet to send.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
struct State {
    at: u16,
    /// The registers' lanes not there yet, and when they are.
    ready: Vec<(u8, u8, u8)>,
    flags: [Vec<u8>; 3],
    q: Option<u8>,
    p: Option<u8>,
    before: Option<u8>,
    sends: bool,
}

struct Writer<'a> {
    program: &'a Program,
    targets: BTreeSet<u16>,
    links: BTreeSet<u16>,
    /// Which of the flags the program reads.
    seen: [bool; 3],
    blocks: HashMap<State, usize>,
    left: Vec<(usize, State)>,
    out: String,
    fresh: usize,
}

/// A block as it is written.
struct Block {
    cycle: u32,
    ready: [[u32; 4]; 33],
    /// The flags to come of each register: when, and the variable.
    coming: [Vec<(u32, String)>; 3],
    now: [String; 3],
    visible: [String; 3],
    q: Option<(u32, String)>,
    p: Option<(u32, String)>,
    before: Option<(usize, String)>,
    sends: Option<String>,
    pairs: u32,
}

impl Writer<'_> {
    fn block(&mut self, state: State) -> usize {
        let count = self.blocks.len();
        *self.blocks.entry(state.clone()).or_insert_with(|| {
            self.left.push((count, state));
            count
        })
    }

    fn name(&mut self) -> String {
        self.fresh += 1;
        format!("t{}", self.fresh)
    }

    fn line(&mut self, text: &str) {
        self.out.push_str("  ");
        self.out.push_str(text);
        self.out.push('\n');
    }

    /// A new variable with `value`.
    fn keep(&mut self, kind: &str, value: &str) -> String {
        let name = self.name();
        self.line(&format!("{kind} {name} = {value};"));
        name
    }

    fn write(&mut self, n: usize, state: State) {
        let _ = writeln!(self.out, "b{n}: {{ // {:#x}", state.at);
        let mut block = Block {
            cycle: 0,
            ready: [[0; 4]; 33],
            coming: Default::default(),
            now: FLAGS.map(str::to_owned),
            visible: FLAGS.map(|name| format!("{name}_seen")),
            q: None,
            p: None,
            before: None,
            sends: None,
            pairs: 0,
        };
        for &(n, lane, when) in &state.ready {
            block.ready[usize::from(n)][usize::from(lane)] = u32::from(when);
        }
        for (which, name) in FLAGS.iter().enumerate() {
            if self.seen[which] {
                block.now[which] = self.keep("u32", name);
                block.visible[which] = self.keep("u32", &format!("{name}_seen"));
                for (n, when) in state.flags[which].iter().enumerate() {
                    let value = self.keep("u32", &format!("{name}_{n}"));
                    block.coming[which].push((u32::from(*when), value));
                }
            }
        }
        if let Some(when) = state.q {
            block.q = Some((u32::from(when), self.keep("u32", "qn")));
        }
        if let Some(when) = state.p {
            block.p = Some((u32::from(when), self.keep("u32", "pn")));
        }
        if let Some(n) = state.before {
            block.before = Some((usize::from(n), self.keep("u32", "was")));
        }
        if state.sends {
            block.sends = Some(self.keep("u32", "sent"));
        }
        let program = self.program;
        let mut at = state.at;
        loop {
            let goes = program.goes(at);
            let next = program.after(at, 1);
            let taken = self.pair(&mut block, at);
            if program.ends(at) {
                self.pair(&mut block, next);
                let to = match (goes, taken) {
                    (Goes::On, _) | (_, None) => program.after(at, 2).to_string(),
                    (Goes::To(to), _) => to.to_string(),
                    (Goes::Either(to), Some(test)) => format!("{test} ? {to} : {}", program.after(at, 2)),
                    (_, Some(register)) => format!("{register} & {:#x}", program.pairs() - 1),
                };
                self.finish(&mut block, &to);
                break;
            }
            if goes != Goes::On {
                self.pair(&mut block, next);
                let behind = program.after(at, 2);
                match (goes, taken) {
                    (Goes::To(to), _) => self.leave(&block, to),
                    (Goes::Either(to), Some(test)) => {
                        let first = self.block(Self::state(&block, to));
                        let second = self.block(Self::state(&block, behind));
                        self.pass(&block);
                        self.line(&format!("left -= {};", block.pairs));
                        // A program that goes round for ever is given up.
                        self.line(&format!("if (left < 0) {{ pc = {behind}; goto out; }}"));
                        self.line(&format!("if ({test}) goto b{first}; else goto b{second};"));
                    }
                    (_, register) => {
                        let register = register.unwrap_or_default();
                        let links: Vec<u16> = self.links.iter().copied().collect();
                        self.line(&format!("u32 to = {register} & {:#x};", program.pairs() - 1));
                        let mut cases = String::new();
                        for link in links {
                            let n = self.block(Self::state(&block, link));
                            let _ = write!(cases, "case {link}: goto b{n}; ");
                        }
                        self.pass(&block);
                        self.line(&format!("left -= {};", block.pairs));
                        self.line(&format!("if (left >= 0) switch (to) {{ {cases}default: break; }}"));
                        // Anywhere else is a start of its own.
                        block.pairs = 0;
                        self.line("s->on = 1;");
                        self.finish(&mut block, "to");
                    }
                }
                break;
            }
            at = next;
            if self.targets.contains(&at) || block.pairs >= 256 {
                self.leave(&block, at);
                break;
            }
        }
        self.out.push_str("}\n");
    }

    /// The state `block` leaves the one at `at` with.
    fn state(block: &Block, at: u16) -> State {
        let left = |when: u32| when.checked_sub(block.cycle).filter(|&left| left > 0).map(|left| left as u8);
        let mut ready = Vec::new();
        for (n, lanes) in block.ready.iter().enumerate() {
            for (lane, &when) in lanes.iter().enumerate() {
                if let Some(left) = left(when) {
                    ready.push((n as u8, lane as u8, left));
                }
            }
        }
        State {
            at,
            ready,
            // What is through is let through where the next pair starts.
            flags: std::array::from_fn(|n| block.coming[n].iter().map(|(when, _)| when.saturating_sub(block.cycle) as u8).collect()),
            q: block.q.as_ref().map(|(when, _)| when.saturating_sub(block.cycle) as u8),
            p: block.p.as_ref().map(|(when, _)| when.saturating_sub(block.cycle) as u8),
            before: block.before.as_ref().map(|(n, _)| *n as u8),
            sends: block.sends.is_some(),
        }
    }

    /// Puts what `block` leaves where the next one looks for it.
    fn pass(&mut self, block: &Block) {
        for (which, name) in FLAGS.iter().enumerate() {
            if self.seen[which] {
                self.line(&format!("{name} = {}; {name}_seen = {};", block.now[which], block.visible[which]));
                for (n, (_, value)) in block.coming[which].iter().enumerate() {
                    self.line(&format!("{name}_{n} = {value};"));
                }
            }
        }
        for (to, from) in [
            ("qn", block.q.as_ref().map(|(_, value)| value)),
            ("pn", block.p.as_ref().map(|(_, value)| value)),
            ("was", block.before.as_ref().map(|(_, value)| value)),
            ("sent", block.sends.as_ref()),
        ] {
            if let Some(from) = from {
                self.line(&format!("{to} = {from};"));
            }
        }
    }

    fn leave(&mut self, block: &Block, at: u16) {
        let n = self.block(Self::state(block, at));
        self.pass(block);
        self.line(&format!("left -= {};", block.pairs));
        self.line(&format!("if (left < 0) {{ pc = {at}; goto out; }}"));
        self.line(&format!("goto b{n};"));
    }

    /// The program's end: all that was on its way is there.
    fn finish(&mut self, block: &mut Block, to: &str) {
        if let Some(packet) = block.sends.take() {
            self.line(&format!("SEND({packet});"));
        }
        for (to, from) in [("q", block.q.take()), ("p", block.p.take())] {
            if let Some((_, value)) = from {
                self.line(&format!("{to} = {value};"));
            }
        }
        for (which, name) in FLAGS.iter().enumerate() {
            if self.seen[which] {
                self.line(&format!("{name} = {};", block.now[which]));
            }
        }
        self.line(&format!("left -= {}; pc = {to}; goto out;", block.pairs));
    }

    /// Lets what is through by now show.
    fn settle(&mut self, block: &mut Block) {
        for which in 0..3 {
            while block.coming[which].first().is_some_and(|(when, _)| *when <= block.cycle) {
                block.visible[which] = block.coming[which].remove(0).1;
            }
        }
        if let Some((_, value)) = block.q.take_if(|(when, _)| *when <= block.cycle) {
            self.line(&format!("q = {value};"));
        }
        if let Some((_, value)) = block.p.take_if(|(when, _)| *when <= block.cycle) {
            self.line(&format!("p = {value};"));
        }
    }

    /// One pair. For a branch, what decides it: the condition, or the register jumped through.
    fn pair(&mut self, block: &mut Block, at: u16) -> Option<String> {
        let (upper, lower) = self.program.pair(at);
        let immediate = upper >> 31 != 0;
        let (lanes, ft, fs) = fields(upper);
        block.wait(fs, if upper & 0x7ff == 0x1ff { 0xe } else { lanes });
        block.wait(ft, second_source(upper));
        if !immediate {
            block.wait_for_lower(lower);
        }
        self.settle(block);
        let sent = block.sends.take();
        let numbers = [block.now[0].clone(), block.now[1].clone(), block.now[2].clone()];

        let result = self.upper(block, upper);
        let mut taken = None;
        if immediate {
            self.line(&format!("i = {lower:#x}u;"));
            block.before = None;
        } else {
            taken = self.lower(block, lower, at);
        }
        if let Some((to, value)) = result
            && to != 0
        {
            self.line(&format!("f{to} = {value};"));
            block.written(to, lanes);
        } else if let Some(to) = Some(target(upper)).filter(|to| *to != 0) {
            block.written(to, lanes);
        }
        for which in 0..3 {
            if self.seen[which] && block.now[which] != numbers[which] {
                let value = block.now[which].clone();
                block.coming[which].push((block.cycle + LATENCY, value));
            }
        }
        block.cycle += 1;
        block.pairs += 1;
        if let Some(packet) = sent {
            self.line(&format!("SEND({packet});"));
        }
        taken
    }

    /// Sets a register of flags.
    fn flag(&mut self, block: &mut Block, which: usize, value: &str) {
        if self.seen[which] {
            block.now[which] = self.keep("u32", value);
        } else {
            self.line(&format!("{} = {value};", FLAGS[which]));
        }
    }

    fn keeps_status(&self) -> bool {
        self.program.status || self.seen[1]
    }

    /// The upper instruction: the register it writes and the variable with what.
    fn upper(&mut self, block: &mut Block, word: u32) -> Option<(usize, String)> {
        let (lanes, ft, fs) = fields(word);
        let (a, b) = (format!("f{fs}"), format!("f{ft}"));
        let twice = word & 63 >= 60;
        let code = code(word);
        let to = if twice { ACC } else { (word >> 6 & 31) as usize };
        let broadcast = format!("LANE({b}, {})", word & 3);
        let point = [0, 4, 12, 15][(word & 3) as usize];
        let whole = |this: &mut Self, value: String| {
            let value = this.keep("v4", &format!("SELECT(f{ft}, {value}, {lanes})"));
            Some((ft, value))
        };
        let (operation, with) = match code {
            16..=19 if twice => return whole(self, format!("from_int({a}, {})", 1 << point)),
            20..=23 if twice => return whole(self, format!("to_int({a}, {})", 1 << point)),
            29 if twice => return whole(self, format!("({a} & 0x7fffffffu)")),
            31 if twice => {
                let now = block.now[2].clone();
                self.flag(block, 2, &format!("(({now} << 6) | clip_of({a}, LANE({b}, 3))) & 0xffffffu"));
                return None;
            }
            43 if twice => return None,
            47.. if twice => return None,
            0..=3 => ("add", broadcast),
            4..=7 => ("sub", broadcast),
            8..=11 => ("madd", broadcast),
            12..=15 => ("msub", broadcast),
            16..=19 => ("max", broadcast),
            20..=23 => ("min", broadcast),
            24..=27 => ("mul", broadcast),
            28 => ("mul", "ALL(q)".to_owned()),
            29 => ("max", "ALL(i)".to_owned()),
            30 => ("mul", "ALL(i)".to_owned()),
            31 => ("min", "ALL(i)".to_owned()),
            32 => ("add", "ALL(q)".to_owned()),
            33 => ("madd", "ALL(q)".to_owned()),
            34 => ("add", "ALL(i)".to_owned()),
            35 => ("madd", "ALL(i)".to_owned()),
            36 => ("sub", "ALL(q)".to_owned()),
            37 => ("msub", "ALL(q)".to_owned()),
            38 => ("sub", "ALL(i)".to_owned()),
            39 => ("msub", "ALL(i)".to_owned()),
            40 => ("add", b.clone()),
            41 => ("madd", b.clone()),
            42 => ("mul", b.clone()),
            43 => ("max", b.clone()),
            44 => ("sub", b.clone()),
            45 => ("msub", b.clone()),
            46 => ("outer", b.clone()),
            47 => ("min", b.clone()),
            _ => return None,
        };
        let old = format!("f{to}");
        if matches!(operation, "max" | "min") {
            let value = self.keep("v4", &format!("SELECT({old}, {operation}4({a}, {with}), {lanes})"));
            return Some((to, value));
        }
        let mut lanes = lanes;
        let value = match operation {
            "add" | "sub" | "mul" => format!("{operation}4({a}, {with}, {lanes})"),
            "madd" => format!("add4(f32, mul4({a}, {with}, {lanes}).v, {lanes})"),
            "msub" => format!("sub4(f32, mul4({a}, {with}, {lanes}).v, {lanes})"),
            _ => {
                lanes = 0xe;
                let product = format!("mul4(TURN({a}, 1, 2, 0), TURN({b}, 2, 0, 1), 14)");
                if twice { product } else { format!("sub4(f32, {product}.v, 14)") }
            }
        };
        let result = self.keep("R", &value);
        let mac = self.keep("u32", &format!("mac_of({result}, {lanes})"));
        self.flag(block, 0, &mac);
        if self.keeps_status() {
            let status = block.now[1].clone();
            self.flag(block, 1, &format!("status_of({status}, {mac})"));
        }
        let value = self.keep("v4", &format!("SELECT({old}, {result}.v, {lanes})"));
        Some((to, value))
    }

    fn set_integer(&mut self, n: usize, value: &str) {
        if n != 0 {
            self.line(&format!("vi{n} = {value};"));
        }
    }

    /// Notes the integer register `n` as it is, for a branch in the next pair.
    fn remember(&mut self, block: &mut Block, n: usize) {
        let value = self.keep("u32", &format!("vi{n}"));
        block.before = Some((n, value));
    }

    #[allow(clippy::too_many_lines)]
    fn lower(&mut self, block: &mut Block, word: u32, at: u16) -> Option<String> {
        let (lanes, ft, fs) = fields(word);
        let (it, is) = (ft & 15, fs & 15);
        let last = block.before.take();
        let offset = signed(word, 11);
        let wide = word & 0x7ff | word >> 10 & 0x7800;
        let twelve = word & 0x7ff | word >> 10 & 0x800;
        let clip = word & 0xff_ffff;
        let [mac_seen, status_seen, clip_seen] = block.visible.clone();
        let tested = |n: usize| match &last {
            Some((wrote, old)) if *wrote == n => old.clone(),
            _ => format!("vi{n}"),
        };
        let link = (usize::from(at) + 2).to_string();
        let first = (0..4).find(|lane| lanes & 8 >> lane != 0).unwrap_or(0);
        let place = |n: usize| format!("AT(vi{n} + {}u)", offset.cast_unsigned());
        let test = |this: &mut Self, text: String| Some(this.keep("u32", &text));
        match word >> 25 {
            0x00 => {
                if ft != 0 {
                    self.line(&format!("f{ft} = SELECT(f{ft}, LOAD({}), {lanes});", place(is)));
                    block.written(ft, lanes);
                }
            }
            0x01 => self.line(&format!("STORE({}, f{fs}, {lanes});", place(it))),
            0x04 => self.set_integer(it, &format!("LOAD({})[{first}] & 0xffff", place(is))),
            0x05 => self.line(&format!("STORE({}, ALL(vi{it}), {lanes});", place(is))),
            0x08 | 0x09 => {
                self.remember(block, it);
                let sign = if word >> 25 == 8 { '+' } else { '-' };
                self.set_integer(it, &format!("(vi{is} {sign} {wide}u) & 0xffff"));
            }
            0x10 => self.set_integer(1, &format!("{clip_seen} == {clip:#x}u")),
            0x11 => self.flag(block, 2, &format!("{clip:#x}u")),
            0x12 => self.set_integer(1, &format!("({clip_seen} & {clip:#x}u) != 0")),
            0x13 => self.set_integer(1, &format!("({clip_seen} | {clip:#x}u) == 0xffffffu")),
            0x14 => self.set_integer(it, &format!("({status_seen} & 0xfff) == {twelve:#x}u")),
            0x15 if self.keeps_status() => {
                let status = block.now[1].clone();
                self.flag(block, 1, &format!("({status} & 0x3f) | {:#x}u", twelve & 0xfc0));
            }
            0x16 => self.set_integer(it, &format!("{status_seen} & {twelve:#x}u")),
            0x17 => self.set_integer(it, &format!("({status_seen} & 0xfff) | {twelve:#x}u")),
            0x18 => self.set_integer(it, &format!("({mac_seen} & 0xffff) == vi{is}")),
            0x1a => self.set_integer(it, &format!("{mac_seen} & vi{is}")),
            0x1b => self.set_integer(it, &format!("({mac_seen} & 0xffff) | vi{is}")),
            0x1c => self.set_integer(it, &format!("{clip_seen} & 0xfff")),
            0x21 => self.set_integer(it, &link),
            0x24 | 0x25 => {
                let to = self.keep("u32", &format!("vi{is}"));
                if word >> 25 == 0x25 {
                    self.set_integer(it, &link);
                }
                return Some(to);
            }
            0x28 => return test(self, format!("{} == {}", tested(is), tested(it))),
            0x29 => return test(self, format!("{} != {}", tested(is), tested(it))),
            0x2c => return test(self, format!("({} & 0x8000) != 0", tested(is))),
            0x2d => return test(self, format!("(i16){} > 0", tested(is))),
            0x2e => return test(self, format!("(i16){} <= 0", tested(is))),
            0x2f => return test(self, format!("({} & 0x8000) == 0", tested(is))),
            0x40 => self.special(block, word),
            _ => {}
        }
        None
    }

    /// The lower instructions that share their codes with the main core's own.
    #[allow(clippy::too_many_lines)]
    fn special(&mut self, block: &mut Block, word: u32) {
        let (lanes, ft, fs) = fields(word);
        let (it, is, id) = (ft & 15, fs & 15, (word >> 6 & 15) as usize);
        let (from, to) = (word >> 21 & 3, word >> 23 & 3);
        let a = format!("f{fs}");
        let move_to = |this: &mut Self, block: &mut Block, value: &str| {
            if ft != 0 {
                this.line(&format!("f{ft} = SELECT(f{ft}, {value}, {lanes});"));
                block.written(ft, lanes);
            }
        };
        if word & 63 < 60 {
            let value = match word & 63 {
                48 => format!("(vi{is} + vi{it}) & 0xffff"),
                49 => format!("(vi{is} - vi{it}) & 0xffff"),
                50 => {
                    self.remember(block, it);
                    let by = signed(word >> 6, 5).cast_unsigned();
                    self.set_integer(it, &format!("(vi{is} + {by}u) & 0xffff"));
                    return;
                }
                52 => format!("vi{is} & vi{it}"),
                53 => format!("vi{is} | vi{it}"),
                _ => return,
            };
            self.remember(block, id);
            self.set_integer(id, &value);
            return;
        }
        let step = |this: &mut Self, n: usize, by: &str| this.set_integer(n, &format!("(vi{n} {by}) & 0xffff"));
        match code(word) {
            48 => move_to(self, block, &a),
            49 => move_to(self, block, &format!("__builtin_shufflevector({a}, {a}, 1, 2, 3, 0)")),
            52 => {
                self.remember(block, is);
                move_to(self, block, &format!("LOAD(AT(vi{is}))"));
                step(self, is, "+ 1");
            }
            53 => {
                self.remember(block, it);
                self.line(&format!("STORE(AT(vi{it}), {a}, {lanes});"));
                step(self, it, "+ 1");
            }
            54 => {
                self.remember(block, is);
                step(self, is, "- 1");
                move_to(self, block, &format!("LOAD(AT(vi{is}))"));
            }
            55 => {
                self.remember(block, it);
                step(self, it, "- 1");
                self.line(&format!("STORE(AT(vi{it}), {a}, {lanes});"));
            }
            code @ 56..=58 => {
                let n = self.keep("u32", &format!("{a}[{from}]"));
                let d = self.keep("u32", &format!("f{ft}[{to}]"));
                let (value, flags, takes) = match code {
                    56 => (format!("divide({n}, {d})"), format!("division_of({n}, {d})"), 7),
                    57 => (format!("root({d})"), format!("root_of({d})"), 7),
                    _ => (format!("divide_by_root({n}, {d})"), format!("division_of({n}, {d}) | root_of({d})"), 13),
                };
                if self.keeps_status() {
                    let status = block.now[1].clone();
                    self.flag(block, 1, &format!("divided({status}, {flags})"));
                }
                let value = self.keep("u32", &value);
                block.q = Some((block.cycle + takes, value));
            }
            60 => self.set_integer(it, &format!("{a}[{from}] & 0xffff")),
            61 => move_to(self, block, &format!("ALL((u32)(i32)(i16)vi{is})")),
            62 => {
                if let Some(lane) = (0..4).find(|lane| lanes & 8 >> lane != 0) {
                    self.set_integer(it, &format!("LOAD(AT(vi{is}))[{lane}] & 0xffff"));
                }
            }
            63 => self.line(&format!("STORE(AT(vi{is}), ALL(vi{it}), {lanes});")),
            64 => {
                self.line("r = ((r << 1 | ((r >> 4 ^ r >> 22) & 1)) & 0x7fffffu) | 0x3f800000u;");
                move_to(self, block, "ALL(r)");
            }
            65 => move_to(self, block, "ALL(r)"),
            66 => self.line(&format!("r = ({a}[{from}] & 0x7fffffu) | 0x3f800000u;")),
            67 => self.line(&format!("r = ((r ^ {a}[{from}]) & 0x7fffffu) | 0x3f800000u;")),
            100 => move_to(self, block, "ALL(p)"),
            104 => self.set_integer(it, "s->top"),
            105 => self.set_integer(it, "s->itop"),
            108 => block.sends = Some(self.keep("u32", &format!("AT(vi{is})"))),
            code @ (112..=122 | 124..=126) => {
                let takes = match code {
                    112 => 11,
                    113 | 114 | 121 => 18,
                    115 => 24,
                    116 | 117 | 125 => 54,
                    118 | 120 | 122 => 12,
                    124 => 29,
                    _ => 44,
                };
                let value = self.keep("u32", &format!("ELEMENTARY({code}, {a}, {from})"));
                block.p = Some((block.cycle + takes, value));
            }
            _ => {}
        }
    }
}

impl Block {
    fn wait(&mut self, n: usize, lanes: u32) {
        for lane in 0..4 {
            if n != 0 && lanes & 8 >> lane != 0 {
                self.cycle = self.cycle.max(self.ready[n][lane]);
            }
        }
    }

    fn written(&mut self, n: usize, lanes: u32) {
        for lane in 0..4 {
            if lanes & 8 >> lane != 0 {
                self.ready[n][lane] = self.cycle + LATENCY;
            }
        }
    }

    fn wait_for_q(&mut self) {
        if let Some((when, _)) = self.q {
            self.cycle = self.cycle.max(when);
        }
    }

    fn wait_for_p(&mut self) {
        if let Some((when, _)) = self.p {
            self.cycle = self.cycle.max(when);
        }
    }

    fn wait_for_lower(&mut self, word: u32) {
        let (lanes, ft, fs) = fields(word);
        let (from, to) = (8 >> (word >> 21 & 3), 8 >> (word >> 23 & 3));
        match word >> 25 {
            0x01 => self.wait(fs, lanes),
            0x40 if word & 63 >= 60 => match code(word) {
                48 | 53 | 55 => self.wait(fs, lanes),
                56 | 58 => {
                    self.wait(fs, from);
                    self.wait(ft, to);
                    self.wait_for_q();
                }
                57 => {
                    self.wait(ft, to);
                    self.wait_for_q();
                }
                59 => self.wait_for_q(),
                60 | 66 | 67 => self.wait(fs, from),
                112..=122 | 124..=126 => {
                    self.wait(fs, 0xf);
                    self.wait_for_p();
                }
                49 => self.wait(fs, 0xf),
                123 => self.wait_for_p(),
                _ => {}
            },
            _ => {}
        }
    }
}

/// The lanes of its second source an upper instruction reads.
fn second_source(word: u32) -> u32 {
    let twice = word & 63 >= 60;
    match code(word) {
        16..=23 | 29 if twice => 0,
        31 if twice => 1,
        0..=27 => 8 >> (word & 3),
        40..=46 => word >> 21 & 15,
        47 if !twice => word >> 21 & 15,
        _ => 0,
    }
}

/// The register an upper instruction writes, if it is not the accumulator.
fn target(word: u32) -> usize {
    if word & 63 < 60 {
        return (word >> 6 & 31) as usize;
    }
    if matches!(code(word), 16..=23 | 29) { (word >> 16 & 31) as usize } else { 0 }
}

/// The unit as the C has it, and its arithmetic.
const PRELUDE: &str = include_str!("vu_program.h");

const ENTRY: &str = r"
__declspec(dllexport) void ra_vu(S *s) {
  __builtin_ia32_ldmxcsr(CUT);
  run(s);
  __builtin_ia32_ldmxcsr(ROUND);
}
";

#[cfg(test)]
mod tests {
    use super::*;

    const NOP: u32 = 0x2ff;
    const END: u32 = 1 << 30;

    fn program(pairs: &[(u32, u32)]) -> Program {
        let mut words: Vec<u32> = pairs.iter().flat_map(|&(upper, lower)| [lower, upper]).collect();
        words.resize(1024, 0);
        Program { entry: 0, words, status: false }
    }

    #[test]
    fn a_loop_is_written_once_for_each_state_it_is_come_to_with() {
        // `isubiu vi1, vi1, 1`, a pair between, `ibne vi1, vi0, -3`, and its slot.
        let step = 9 << 25 | 1 << 16 | 1 << 11 | 1;
        let back = 0x29 << 25 | 1 << 11 | 0x7fd;
        let with_slot = |upper| program(&[(NOP, step), (NOP, 0), (NOP, back), (upper, 0), (NOP | END, 0), (NOP, 0)]).compile().unwrap();
        // Nothing is on its way at the loop's end: it goes back to where it started.
        let source = with_slot(NOP);
        assert_eq!(source.pairs, [0, 1, 2, 3, 4, 5]);
        assert_eq!(source.c.matches("goto b0; else goto b1;").count(), 1, "{}", source.c);
        // `add vf1, vf2, vf3` in the slot is: from the second time round, the loop is another block.
        let source = with_slot(15 << 21 | 3 << 16 | 2 << 11 | 1 << 6 | 40);
        assert_eq!(source.c.matches("goto b1; else goto b2;").count(), 2, "{}", source.c);
    }

    #[test]
    fn a_branch_where_another_is_due_is_the_interpreters() {
        let on = 0x20 << 25 | 4;
        assert!(program(&[(NOP, on), (NOP, on), (NOP | END, 0)]).compile().is_none());
    }
}
