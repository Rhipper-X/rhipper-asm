//! From allocated instructions to text: the frame, the literal pools, the delay slots and the
//! branches.
//!
//! The frame, from the stack pointer up: the arguments of the calls the function makes, its
//! slots and the allocator's, then the registers it saves (`r8` to `r14` and `fr12` to `fr15`
//! where it uses them, `pr` where it calls), then the arguments its caller left.
//!
//! A number that fits no instruction and every address is a literal: a word after the code
//! that reads it, within the 1020 bytes a `mov.l` reaches forward. The pool is written after
//! each jump that does not come back, and where the code runs on too long, in its middle with a
//! branch over it.
//!
//! `bt` and `bf` reach 256 bytes and `bra` 4096. A conditional branch that does not reach is
//! the opposite branch over a `bra`, and a branch `bra` does not reach is a `jmp` through a
//! literal of its own.

use std::collections::HashMap;
use std::fmt::Write;

use super::{DOUBLE, DR, FR, INT, Kind, Lit, MI, Place, SINGLE, StackOp, SuperH};
use crate::Error;
use crate::lir::Func;
use crate::regalloc::{Alloc, Code, Reg};

enum Item {
    Label(String),
    /// One instruction; `{L}` in it is its literal's label.
    Ins {
        text: String,
        lit: Option<Lit>,
    },
    /// `bt` or `bf` to a block.
    Cond {
        on: bool,
        to: String,
    },
    /// `bra` to a block, with the instruction of its delay slot.
    Jump {
        to: String,
        slot: Option<String>,
    },
    /// `jsr` or `rts` with its delay slot; after an `rts` the code does not run on.
    Delayed {
        text: String,
        slot: Option<String>,
    },
    /// The literals, with a branch over them where the code runs into them.
    Pool {
        entries: Vec<(String, Lit)>,
        over: Option<String>,
    },
}

/// How far a branch has been widened.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Form {
    Near,
    /// A conditional branch as the opposite one over a `bra`.
    Over,
    /// Through a literal and `jmp`.
    Far,
}

/// The words of an instruction's text: its mnemonic and the registers and numbers it names.
fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.' || c == '/' || c == '_' || c == '$')).filter(|word| !word.is_empty())
}

fn mentions(text: &str, register: &str) -> bool {
    words(text).any(|word| word == register)
}

struct Finish<'a> {
    sh: SuperH,
    name: &'a str,
    code: &'a Code<MI>,
    alloc: &'a Alloc,
    items: Vec<Item>,
    labels: u32,
    /// The offsets from the stack pointer of the function's slots and of the allocator's, the
    /// size of the frame below the saved registers, and the bytes the saved registers take.
    slots: Vec<u32>,
    spills: Vec<u32>,
    frame: u32,
    saved: u32,
}

impl Finish<'_> {
    fn label(&mut self, kind: char) -> String {
        self.labels += 1;
        format!(".L{kind}{}${}", self.name, self.labels)
    }

    fn block(&self, place: usize) -> String {
        format!(".L{}${place}", self.name)
    }

    /// The name of a register in the text: all of it, or the single that holds the high or
    /// the low word of a double.
    fn reg(&self, reg: Reg, part: Option<char>) -> String {
        let (class, number) = match reg {
            Reg::P(p @ 0..FR) => (INT, p),
            Reg::P(p @ FR..DR) => (SINGLE, p - FR),
            Reg::P(p) => (DOUBLE, 2 * (p - DR)),
            Reg::V(v) => {
                let unit = self.alloc.units[v as usize].expect("every register an instruction names is allocated");
                let class = self.code.classes[v as usize];
                (class, if class == INT { unit } else { 2 * (unit - 16) })
            }
        };
        match (class, part) {
            (INT, _) => format!("r{number}"),
            (DOUBLE, None) => format!("dr{number}"),
            (_, Some('l')) => format!("fr{}", number + 1),
            _ => format!("fr{number}"),
        }
    }

    /// The text of an instruction with its registers named.
    fn render(&self, mi: &MI) -> String {
        let mut out = String::new();
        let mut rest = mi.text.as_str();
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let close = open + rest[open..].find('}').expect("a field has an end");
            let field = &rest[open + 1..close];
            let digits = field.trim_end_matches(['h', 'l']);
            match digits.parse::<usize>() {
                Ok(index) => out.push_str(&self.reg(mi.regs[index].0, field[digits.len()..].chars().next())),
                Err(_) => out.push_str(&rest[open..=close]),
            }
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        out
    }

    fn ins(&mut self, text: impl Into<String>) {
        self.items.push(Item::Ins { text: text.into(), lit: None });
    }

    fn lit(&mut self, text: impl Into<String>, lit: Lit) {
        self.items.push(Item::Ins { text: text.into(), lit: Some(lit) });
    }

    /// Puts a number in a register: in the instruction, or from the pool.
    fn number(&mut self, value: i32, reg: &str) {
        if (-128..=127).contains(&value) {
            self.ins(format!("mov\t#{value},{reg}"));
        } else {
            self.lit(format!("mov.l\t{{L}},{reg}"), Lit::Word(value as u32));
        }
    }

    fn offset(&self, place: Place) -> i32 {
        (match place {
            Place::Slot(slot, add) => return self.slots[slot as usize] as i32 + add,
            Place::Spill(slot) => self.spills[slot as usize],
            Place::Incoming(at) => self.frame + self.saved + at,
            Place::Outgoing(at) => at,
        }) as i32
    }

    fn stack(&mut self, op: StackOp, place: Place, reg: Reg) {
        let off = self.offset(place);
        let near = off % 4 == 0 && (0..=60).contains(&off);
        let name = self.reg(reg, None);
        match op {
            StackOp::Addr => {
                if (-128..=127).contains(&off) {
                    self.ins(format!("mov\tr15,{name}"));
                    if off != 0 {
                        self.ins(format!("add\t#{off},{name}"));
                    }
                } else {
                    self.number(off, &name);
                    self.ins(format!("add\tr15,{name}"));
                }
            }
            StackOp::Load(INT) if near => self.ins(format!("mov.l\t@({off},r15),{name}")),
            StackOp::Load(INT) => {
                // Through the register itself: `r0` may hold a result on its way out.
                self.number(off, &name);
                self.ins(format!("add\tr15,{name}"));
                self.ins(format!("mov.l\t@{name},{name}"));
            }
            StackOp::Store(INT) if near => self.ins(format!("mov.l\t{name},@({off},r15)")),
            StackOp::Store(INT) => {
                self.number(off, "r0");
                self.ins(format!("mov.l\t{name},@(r0,r15)"));
            }
            StackOp::Load(SINGLE) => {
                self.number(off, "r0");
                self.ins(format!("fmov\t@(r0,r15),{name}"));
            }
            StackOp::Store(SINGLE) => {
                self.number(off, "r0");
                self.ins(format!("fmov\t{name},@(r0,r15)"));
            }
            StackOp::Load(_) | StackOp::Store(_) => {
                let (high, low) = (self.reg(reg, Some('h')), self.reg(reg, Some('l')));
                let (first, second) = if self.sh.big_endian() { (high, low) } else { (low, high) };
                self.number(off, "r0");
                for (n, half) in [first, second].into_iter().enumerate() {
                    if n == 1 {
                        self.ins("add\t#4,r0");
                    }
                    self.ins(if matches!(op, StackOp::Load(_)) {
                        format!("fmov\t@(r0,r15),{half}")
                    } else {
                        format!("fmov\t{half},@(r0,r15)")
                    });
                }
            }
        }
    }

    /// The registers the function saves, in the order it pushes them.
    fn saves(&self, calls: bool) -> Vec<String> {
        let mut out = Vec::new();
        for unit in 8..=14 {
            if self.alloc.used >> unit & 1 != 0 {
                out.push(format!("mov.l\tr{unit},@-r15"));
            }
        }
        for unit in [22, 23] {
            if self.alloc.used >> unit & 1 != 0 {
                let first = 2 * (unit - 16);
                out.push(format!("fmov\tfr{first},@-r15"));
                out.push(format!("fmov\tfr{},@-r15", first + 1));
            }
        }
        if calls {
            out.push("sts.l\tpr,@-r15".to_owned());
        }
        out
    }

    /// Moves the stack pointer by the size of the frame, through `r3` where the size fits no
    /// instruction: `r3` holds no argument and no result.
    fn adjust(&mut self, by: i32) {
        if by == 0 {
        } else if (-128..=127).contains(&by) {
            self.ins(format!("add\t#{by},r15"));
        } else {
            self.number(by, "r3");
            self.ins("add\tr3,r15");
        }
    }

    fn lower(&mut self, mi: &MI, saves: &[String]) {
        match &mi.kind {
            Kind::Copy(_) => {
                let text = self.render(mi);
                for line in text.lines() {
                    // A move of a register to itself is no instruction.
                    let (from, to) = line.split_once('\t').and_then(|(_, operands)| operands.split_once(',')).unwrap_or(("", "-"));
                    if from != to {
                        self.ins(line);
                    }
                }
            }
            Kind::Plain => {
                let text = self.render(mi);
                let own = if text.contains("{U}") { self.label('U') } else { String::new() };
                let text = text.replace("{U}", &own);
                for line in text.lines() {
                    if let Some(label) = line.strip_suffix(':') {
                        self.items.push(Item::Label(label.to_owned()));
                    } else if line.starts_with("jsr") {
                        self.items.push(Item::Delayed { text: line.to_owned(), slot: None });
                    } else if line == "{S}" {
                    } else if line.contains("{L}") {
                        self.lit(line, mi.lit.clone().expect("an instruction that reads a literal has one"));
                    } else {
                        self.ins(line);
                    }
                }
            }
            Kind::Jump(to) => self.items.push(Item::Jump { to: self.block(*to), slot: None }),
            Kind::CondJump { on, to } => self.items.push(Item::Cond { on: *on, to: self.block(*to) }),
            Kind::Ret => {
                self.adjust(self.frame as i32);
                for save in saves.iter().rev() {
                    let restore = match save.split_once('\t') {
                        Some(("sts.l", _)) => "lds.l\t@r15+,pr".to_owned(),
                        Some((name, operands)) => format!("{name}\t@r15+,{}", operands.split(',').next().unwrap_or("")),
                        None => unreachable!("a save has operands"),
                    };
                    self.ins(restore);
                }
                self.items.push(Item::Delayed { text: "rts".to_owned(), slot: None });
            }
            Kind::Stack(op, place) => self.stack(*op, *place, mi.regs[0].0),
        }
    }

    /// Gives each `bra`, `jsr` and `rts` the instruction before it for its delay slot, where
    /// that instruction may run after the transfer is decided: it is no branch, reads nothing
    /// relative to its own address, and touches neither `pr` nor the register the transfer
    /// goes through. A `bra` may become a `jmp` through `r0`, so its slot leaves `r0` alone.
    fn fill_slots(&mut self) {
        let mut at = 0;
        while at < self.items.len() {
            let through = match &self.items[at] {
                Item::Jump { .. } => Some("r0".to_owned()),
                Item::Delayed { text, .. } if text == "rts" => Some(String::new()),
                Item::Delayed { text, .. } => Some(text.rsplit('@').next().unwrap_or("").to_owned()),
                _ => None,
            };
            let Some(through) = through else {
                at += 1;
                continue;
            };
            // The load of a call's address stays before the call; the one before it may move.
            let mut before = at;
            let call = matches!(&self.items[at], Item::Delayed { .. }) && through == "r0";
            if call && before > 0 && matches!(&self.items[before - 1], Item::Ins { text, lit: Some(_) } if text.ends_with(",r0")) {
                before -= 1;
            }
            let fits = before > 0
                && match &self.items[before - 1] {
                    Item::Ins { text, lit: None } => {
                        let name = text.split('\t').next().unwrap_or("");
                        !matches!(name, "bt" | "bf" | "trapa" | "mova")
                            && !mentions(text, "pr")
                            && !mentions(text, "fpscr")
                            && (through.is_empty() || !mentions(text, &through))
                    }
                    _ => false,
                };
            if fits {
                let Item::Ins { text, .. } = self.items.remove(before - 1) else { unreachable!() };
                at -= 1;
                match &mut self.items[at] {
                    Item::Jump { slot, .. } | Item::Delayed { slot, .. } => *slot = Some(text),
                    _ => unreachable!(),
                }
            }
            at += 1;
        }
    }

    /// The most bytes an item may take, whatever its branch becomes.
    fn most(item: &Item) -> u32 {
        match item {
            Item::Label(_) => 0,
            Item::Ins { .. } => 2,
            Item::Cond { .. } => 14,
            Item::Jump { .. } => 12,
            Item::Delayed { .. } => 4,
            Item::Pool { entries, .. } => 6 + 4 * entries.len() as u32,
        }
    }

    /// Puts the pools where every `mov.l` reaches its literal.
    fn place_pools(&mut self) {
        let items = std::mem::take(&mut self.items);
        let mut out: Vec<Item> = Vec::with_capacity(items.len());
        let mut pending: Vec<(String, Lit)> = Vec::new();
        // The bytes, at most, from the first instruction that waits for the pool.
        let mut run = 0u32;
        // Inside a group with a short branch of its own, which a pool would put out of reach.
        let mut held = false;
        for mut item in items {
            match &item {
                Item::Ins { text, .. } if text.starts_with("bt\t") || text.starts_with("bf\t") => held = true,
                Item::Label(_) => held = false,
                _ => {}
            }
            if !held && !pending.is_empty() && run + Self::most(&item) + 4 * pending.len() as u32 + 24 > 1000 {
                let over = self.label('O');
                out.push(Item::Pool { entries: std::mem::take(&mut pending), over: Some(over) });
                run = 0;
            }
            if let Item::Ins { text, lit: Some(lit) } = &mut item {
                let label = if let Some((label, _)) = pending.iter().find(|(_, known)| known == lit) {
                    label.clone()
                } else {
                    let label = self.label('P');
                    pending.push((label.clone(), lit.clone()));
                    label
                };
                *text = text.replace("{L}", &label);
            }
            if !pending.is_empty() {
                run += Self::most(&item);
            }
            let ends = matches!(&item, Item::Jump { .. }) || matches!(&item, Item::Delayed { text, .. } if text == "rts");
            out.push(item);
            if ends && !pending.is_empty() {
                out.push(Item::Pool { entries: std::mem::take(&mut pending), over: None });
                run = 0;
            }
        }
        if !pending.is_empty() {
            out.push(Item::Pool { entries: pending, over: None });
        }
        self.items = out;
    }

    /// The size of each item and the offset of each label, for the forms the branches have.
    fn measure(&self, forms: &[Form]) -> (Vec<u32>, HashMap<&str, u32>) {
        let mut labels = HashMap::new();
        let mut starts = Vec::with_capacity(self.items.len());
        let mut at = 0u32;
        // A literal of a far branch's own follows its `jmp` and the slot, on a multiple of four.
        let far = |at: u32, before: u32| (at + before).next_multiple_of(4) + 4 - at;
        for (n, item) in self.items.iter().enumerate() {
            starts.push(at);
            at += match (item, forms[n]) {
                (Item::Label(label), _) => {
                    labels.insert(label.as_str(), at);
                    0
                }
                (Item::Ins { .. }, _) | (Item::Cond { .. }, Form::Near) => 2,
                (Item::Cond { .. }, Form::Over) => 6,
                (Item::Cond { .. }, _) => far(at, 8),
                (Item::Jump { .. }, Form::Far) => far(at, 6),
                (Item::Jump { .. } | Item::Delayed { .. }, _) => 4,
                (Item::Pool { entries, over }, _) => {
                    let skip = if over.is_some() { 4 } else { 0 };
                    let size = (at + skip).next_multiple_of(4) + 4 * entries.len() as u32 - at;
                    if let Some(over) = over {
                        labels.insert(over.as_str(), at + size);
                    }
                    for (k, (label, _)) in entries.iter().enumerate() {
                        labels.insert(label.as_str(), at + size - 4 * (entries.len() - k) as u32);
                    }
                    size
                }
            };
        }
        (starts, labels)
    }

    /// Widens the branches until each reaches its target.
    fn relax(&self) -> Result<Vec<Form>, Error> {
        let mut forms = vec![Form::Near; self.items.len()];
        loop {
            let (starts, labels) = self.measure(&forms);
            let mut changed = false;
            for (n, item) in self.items.iter().enumerate() {
                let (to, near, over) = match item {
                    Item::Cond { to, .. } => (to, 250, 4000),
                    Item::Jump { to, .. } => (to, 4000, 4000),
                    _ => continue,
                };
                let Some(&target) = labels.get(to.as_str()) else {
                    return Err(Error::at(0, format!("{}: a branch to a block that is not laid out", self.name)));
                };
                let distance = (i64::from(target) - i64::from(starts[n])).abs();
                let needed = if distance <= near {
                    Form::Near
                } else if distance <= over {
                    if matches!(item, Item::Cond { .. }) { Form::Over } else { Form::Near }
                } else {
                    Form::Far
                };
                let grows = matches!((forms[n], needed), (Form::Near, Form::Over | Form::Far) | (Form::Over, Form::Far));
                if grows {
                    forms[n] = needed;
                    changed = true;
                }
            }
            if !changed {
                return Ok(forms);
            }
        }
    }

    fn write(&mut self, forms: &[Form], out: &mut String) {
        let line = |out: &mut String, text: &str| {
            let _ = writeln!(out, "\t{text}");
        };
        let literal = |out: &mut String, label: &str, lit: &Lit| {
            let _ = writeln!(out, "{label}:");
            let _ = match lit {
                Lit::Word(value) => writeln!(out, "\t.long\t{value:#x}"),
                Lit::Symbol(symbol, 0) => writeln!(out, "\t.long\t{symbol}"),
                Lit::Symbol(symbol, addend) => writeln!(out, "\t.long\t{symbol}{addend:+}"),
            };
        };
        let items = std::mem::take(&mut self.items);
        for (item, form) in items.iter().zip(forms) {
            let slot = |slot: &Option<String>| slot.clone().unwrap_or_else(|| "nop".to_owned());
            match item {
                Item::Label(label) => {
                    let _ = writeln!(out, "{label}:");
                }
                Item::Ins { text, .. } => line(out, text),
                Item::Delayed { text, slot: filled } => {
                    line(out, text);
                    line(out, &slot(filled));
                }
                Item::Cond { on, to } => {
                    let name = |on: bool| if on { "bt" } else { "bf" };
                    if *form == Form::Near {
                        line(out, &format!("{}\t{to}", name(*on)));
                        continue;
                    }
                    let past = self.label('S');
                    line(out, &format!("{}\t{past}", name(!*on)));
                    if *form == Form::Over {
                        line(out, &format!("bra\t{to}"));
                        line(out, "nop");
                    } else {
                        let own = self.label('F');
                        line(out, &format!("mov.l\t{own},r0"));
                        line(out, "jmp\t@r0");
                        line(out, "nop");
                        line(out, ".align 2");
                        literal(out, &own, &Lit::Symbol(to.clone(), 0));
                    }
                    let _ = writeln!(out, "{past}:");
                }
                Item::Jump { to, slot: filled } => {
                    if *form == Form::Far {
                        let own = self.label('F');
                        line(out, &format!("mov.l\t{own},r0"));
                        line(out, "jmp\t@r0");
                        line(out, &slot(filled));
                        line(out, ".align 2");
                        literal(out, &own, &Lit::Symbol(to.clone(), 0));
                    } else {
                        line(out, &format!("bra\t{to}"));
                        line(out, &slot(filled));
                    }
                }
                Item::Pool { entries, over } => {
                    if let Some(over) = over {
                        line(out, &format!("bra\t{over}"));
                        line(out, "nop");
                    }
                    line(out, ".align 2");
                    for (label, lit) in entries {
                        literal(out, label, lit);
                    }
                    if let Some(over) = over {
                        let _ = writeln!(out, "{over}:");
                    }
                }
            }
        }
    }
}

pub(super) fn finish(
    sh: SuperH,
    func: &Func,
    code: &Code<MI>,
    alloc: &Alloc,
    outgoing: u32,
    calls: bool,
    out: &mut String,
) -> Result<(), Error> {
    let mut finish = Finish {
        sh,
        name: &func.name,
        code,
        alloc,
        items: Vec::new(),
        labels: 0,
        slots: Vec::new(),
        spills: Vec::new(),
        frame: 0,
        saved: 0,
    };
    // The frame: the outgoing arguments, the function's slots, the allocator's.
    let mut top = outgoing.next_multiple_of(4);
    for &(size, align) in &func.slots {
        if align > 8 {
            return Err(Error::at(0, format!("{}: a stack slot aligned to {align} bytes; the stack is aligned to four", func.name)));
        }
        top = top.next_multiple_of(align.clamp(1, 4));
        finish.slots.push(top);
        top += size;
    }
    top = top.next_multiple_of(4);
    for &class in &alloc.slots {
        finish.spills.push(top);
        top += if class == DOUBLE { 8 } else { 4 };
    }
    finish.frame = top;
    let saves = finish.saves(calls);
    finish.saved = 4 * saves.len() as u32;

    for save in &saves {
        finish.ins(save.clone());
    }
    finish.adjust(-(top as i32));
    for (place, block) in code.blocks.iter().enumerate() {
        finish.items.push(Item::Label(finish.block(place)));
        for mi in block {
            finish.lower(mi, &saves);
        }
    }
    finish.fill_slots();
    finish.place_pools();
    let forms = finish.relax()?;

    let _ = writeln!(out, "\t.text\n\t.align 2");
    if func.global {
        let _ = writeln!(out, "\t.global\t{}", func.name);
    }
    let _ = writeln!(out, "{}:", func.name);
    finish.write(&forms, out);
    Ok(())
}
