//! From allocated instructions to text: the frame, the descriptor, the entries of the table of
//! contents and the branches.
//!
//! The frame, from the stack pointer up: the 48 bytes of the linkage (the caller's stack
//! pointer first), the doublewords of the arguments of the calls the function makes (never
//! fewer than eight, which a callee may write its register arguments to), the doubleword
//! values cross between the units through, the function's slots and the allocator's, and the
//! registers it saves (`r14` to `r31` and `f14` to `f31` where it uses them). The link
//! register is saved in the caller's frame, sixteen bytes up from the stack pointer the
//! function was entered with. A function that calls nothing and keeps nothing in memory has
//! no frame.
//!
//! A function's name is its descriptor's: three doublewords in `.opd`, the address of the
//! code, the base of the table of contents, and a zero. The code is in a section of its own,
//! `.text.` and the name. An address the code needs is a doubleword of `.toc` that it reads
//! relative to `r2`.
//!
//! A conditional branch reaches 32 kilobytes: one that does not is the opposite branch over a
//! `b`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use super::select::{Frame, number};
use super::{CALLEE_SAVED, FPR, HEADER, INT, Kind, MI, Place, StackOp, Test};
use crate::Error;
use crate::lir::Func;
use crate::regalloc::{Alloc, Code, Reg};

enum Item {
    Label(String),
    Ins(String),
    /// A branch on the condition register's first field to a block.
    Cond {
        test: Test,
        on: bool,
        to: String,
    },
    Jump(String),
}

struct Finish<'a> {
    name: &'a str,
    alloc: &'a Alloc,
    items: Vec<Item>,
    labels: u32,
    /// The offsets from the stack pointer of the function's slots, of the allocator's, and of
    /// the doubleword values cross the units through; the size of the frame.
    slots: Vec<u32>,
    spills: Vec<u32>,
    scratch: u32,
    frame: u32,
    /// The registers the function saves, each with its offset from the stack pointer.
    saves: Vec<(u8, u32)>,
    calls: bool,
    /// The entries of the table of contents: each one's label, symbol and addend.
    entries: Vec<(String, String, i64)>,
}

fn fits16(value: i64) -> bool {
    (-0x8000..0x8000).contains(&value)
}

impl Finish<'_> {
    fn label(&mut self, kind: char) -> String {
        self.labels += 1;
        format!(".L{kind}{}${}", self.name, self.labels)
    }

    fn block(&self, place: usize) -> String {
        format!(".L{}${place}", self.name)
    }

    /// The number of a register in the text: a general and a floating-point register are both
    /// written as their numbers.
    fn reg(&self, reg: Reg) -> u8 {
        match reg {
            Reg::P(p) => p % FPR,
            Reg::V(v) => self.alloc.units[v as usize].expect("every register an instruction names is allocated") % FPR,
        }
    }

    /// The text of an instruction with its registers named.
    fn render(&self, mi: &MI) -> String {
        let mut out = String::new();
        let mut rest = mi.text.as_str();
        while let Some(open) = rest.find('{') {
            out.push_str(&rest[..open]);
            let close = open + rest[open..].find('}').expect("a field has an end");
            match rest[open + 1..close].parse::<usize>() {
                Ok(index) => {
                    let _ = write!(out, "{}", self.reg(mi.regs[index].0));
                }
                Err(_) => out.push_str(&rest[open..=close]),
            }
            rest = &rest[close + 1..];
        }
        out.push_str(rest);
        out
    }

    fn ins(&mut self, text: impl Into<String>) {
        self.items.push(Item::Ins(text.into()));
    }

    /// A load or a store of `reg` at an offset from the stack pointer: by displacement, or by
    /// `r0` as an index where the displacement has no room for the offset. `fours` is a
    /// doubleword form, whose displacement is a multiple of four.
    fn memory(&mut self, name: &str, reg: u8, off: i64, fours: bool) {
        if fits16(off) && (!fours || off % 4 == 0) {
            self.ins(format!("{name}\t{reg},{off}(1)"));
        } else {
            for line in number("0", off as u64) {
                self.ins(line);
            }
            self.ins(format!("{name}x\t{reg},1,0"));
        }
    }

    fn offset(&self, place: Place) -> i64 {
        i64::from(match place {
            Place::Slot(slot, add) => return i64::from(self.slots[slot as usize]) + i64::from(add),
            Place::Spill(slot) => self.spills[slot as usize],
            Place::Incoming(at) => self.frame + at,
            Place::Entry => self.frame,
        })
    }

    fn stack(&mut self, op: StackOp, place: Place, reg: Reg) {
        let off = self.offset(place);
        let reg = self.reg(reg);
        match op {
            StackOp::Addr if fits16(off) => self.ins(format!("addi\t{reg},1,{off}")),
            StackOp::Addr => {
                for line in number(&reg.to_string(), off as u64) {
                    self.ins(line);
                }
                self.ins(format!("add\t{reg},{reg},1"));
            }
            StackOp::Load(INT) => self.memory("ld", reg, off, true),
            StackOp::Store(INT) => self.memory("std", reg, off, true),
            StackOp::Load(_) => self.memory("lfd", reg, off, false),
            StackOp::Store(_) => self.memory("stfd", reg, off, false),
            StackOp::LoadSingle => self.memory("lfs", reg, off, false),
            StackOp::Access(name, fours) => self.memory(name, reg, off, fours),
        }
    }

    /// The saves of the registers, or the loads that give them back.
    fn saved(&mut self, restore: bool) {
        for (unit, off) in self.saves.clone() {
            let name = match (unit >= FPR, restore) {
                (false, false) => "std",
                (false, true) => "ld",
                (true, false) => "stfd",
                (true, true) => "lfd",
            };
            self.memory(name, unit % FPR, i64::from(off), unit < FPR);
        }
    }

    fn enter(&mut self) {
        if self.calls {
            self.ins("mflr\t0");
            self.ins("std\t0,16(1)");
        }
        if self.frame == 0 {
        } else if fits16(-i64::from(self.frame)) {
            self.ins(format!("stdu\t1,-{}(1)", self.frame));
        } else {
            for line in number("0", (-i64::from(self.frame)) as u64) {
                self.ins(line);
            }
            self.ins("stdux\t1,1,0");
        }
        self.saved(false);
    }

    fn leave(&mut self) {
        self.saved(true);
        if self.frame == 0 {
        } else if fits16(i64::from(self.frame)) {
            self.ins(format!("addi\t1,1,{}", self.frame));
        } else {
            // The caller's stack pointer is the first doubleword of the frame.
            self.ins("ld\t1,0(1)");
        }
        if self.calls {
            self.ins("ld\t0,16(1)");
            self.ins("mtlr\t0");
        }
        self.ins("blr");
    }

    fn lower(&mut self, mi: &MI) {
        match &mi.kind {
            Kind::Copy(_) => {
                // A move of a register to itself is no instruction.
                if self.reg(mi.regs[0].0) != self.reg(mi.regs[1].0) {
                    self.ins(self.render(mi));
                }
            }
            Kind::Plain => {
                let mut text = self.render(mi);
                if text.contains("{U}") {
                    let own = self.label('U');
                    text = text.replace("{U}", &own);
                }
                if text.contains("{T}") {
                    text = text.replace("{T}", &self.scratch.to_string());
                }
                if let Some((symbol, addend)) = &mi.toc {
                    let known =
                        self.entries.iter().find(|(_, known, add)| known == symbol && add == addend).map(|(label, ..)| label.clone());
                    let label = known.unwrap_or_else(|| {
                        let label = format!(".LC{}${}", self.name, self.entries.len());
                        self.entries.push((label.clone(), symbol.clone(), *addend));
                        label
                    });
                    text = text.replace("{A}", &label);
                }
                for line in text.lines() {
                    match line.strip_suffix(':') {
                        Some(label) => self.items.push(Item::Label(label.to_owned())),
                        None => self.ins(line),
                    }
                }
            }
            Kind::Jump(to) => self.items.push(Item::Jump(self.block(*to))),
            Kind::CondJump { test, on, to } => self.items.push(Item::Cond { test: *test, on: *on, to: self.block(*to) }),
            Kind::Ret => self.leave(),
            Kind::Stack(op, place) => self.stack(*op, *place, mi.regs[0].0),
        }
    }

    /// Shortens the ways between blocks, now that the moves the allocator made nothing of are
    /// gone: a branch to a block that is only a jump goes where the jump goes, a conditional
    /// branch over such a block is the opposite branch to where the block went, and a branch to
    /// what follows it is no instruction. `blocks` are the labels of the blocks, which only the
    /// branches here name.
    fn thread(&mut self, blocks: &HashSet<String>) {
        // The block each block that is only a jump goes to.
        let mut only: HashMap<String, String> = HashMap::new();
        for (n, item) in self.items.iter().enumerate() {
            let Item::Label(label) = item else { continue };
            let after = self.items[n..].iter().find(|item| !matches!(item, Item::Label(_)));
            if let Some(Item::Jump(to)) = after
                && blocks.contains(label)
                && to != label
            {
                only.insert(label.clone(), to.clone());
            }
        }
        let end = |label: &String| {
            let mut label = label.clone();
            // A ring of jumps has no end: what is in one stays as it is.
            for _ in 0..16 {
                match only.get(&label) {
                    Some(to) => label.clone_from(to),
                    None => return Some(label),
                }
            }
            None
        };
        for item in &mut self.items {
            if let Item::Cond { to, .. } | Item::Jump(to) = item
                && let Some(ended) = end(to)
            {
                *to = ended;
            }
        }
        let mut named: HashMap<String, u32> = HashMap::new();
        for item in &self.items {
            if let Item::Cond { to, .. } | Item::Jump(to) = item {
                *named.entry(to.clone()).or_default() += 1;
            }
        }
        let mut items: Vec<Option<Item>> = std::mem::take(&mut self.items).into_iter().map(Some).collect();
        // The first instruction from a place on, past the labels and what was taken out, and
        // whether one of those labels is the one asked.
        let past = |items: &[Option<Item>], from: usize| {
            from + items[from..].iter().take_while(|item| matches!(item, None | Some(Item::Label(_)))).count()
        };
        let follows = |items: &[Option<Item>], from: usize, label: &String| {
            items[from..past(items, from)].iter().any(|item| matches!(item, Some(Item::Label(here)) if here == label))
        };
        for n in 0..items.len() {
            let jump = past(&items, n + 1);
            let over = match (&items[n], items.get(jump)) {
                (Some(Item::Cond { to, .. }), Some(Some(Item::Jump(far)))) => {
                    let unnamed = items[n + 1..jump].iter().flatten().all(|item| match item {
                        Item::Label(label) => blocks.contains(label) && !named.contains_key(label),
                        _ => false,
                    });
                    (unnamed && follows(&items, jump + 1, to)).then(|| far.clone())
                }
                _ => None,
            };
            if let Some(far) = over {
                // The jump is passed by: the labels before it stay, and fall to what follows.
                items[jump] = None;
                if let Some(Item::Cond { on, to, .. }) = &mut items[n] {
                    (*on, *to) = (!*on, far);
                }
            }
            if matches!(&items[n], Some(Item::Cond { to, .. } | Item::Jump(to)) if follows(&items, n + 1, to)) {
                items[n] = None;
            }
        }
        // A jump that follows a jump, with no label between that anything goes to, is never
        // come to: the blocks that were only jumps, now that what went to them goes further.
        let mut after_jump = false;
        for item in &mut items {
            match item {
                Some(Item::Jump(_)) if after_jump => *item = None,
                Some(Item::Jump(_)) => after_jump = true,
                Some(Item::Label(label)) => after_jump &= blocks.contains(label) && !named.contains_key(label),
                Some(_) => after_jump = false,
                None => {}
            }
        }
        self.items = items.into_iter().flatten().collect();
    }

    /// Which conditional branches do not reach their blocks, and are the opposite branch over
    /// a `b`.
    fn relax(&self) -> Result<Vec<bool>, Error> {
        let mut over = vec![false; self.items.len()];
        loop {
            let mut labels: HashMap<&str, i64> = HashMap::new();
            let mut starts = Vec::with_capacity(self.items.len());
            let mut at = 0i64;
            for (n, item) in self.items.iter().enumerate() {
                starts.push(at);
                at += match item {
                    Item::Label(label) => {
                        labels.insert(label.as_str(), at);
                        0
                    }
                    Item::Cond { .. } if over[n] => 8,
                    _ => 4,
                };
            }
            let mut changed = false;
            for (n, item) in self.items.iter().enumerate() {
                let Item::Cond { to, .. } = item else { continue };
                let Some(&target) = labels.get(to.as_str()) else {
                    return Err(Error::at(0, format!("{}: a branch to a block that is not laid out", self.name)));
                };
                if !over[n] && (target - starts[n]).abs() > 32000 {
                    over[n] = true;
                    changed = true;
                }
            }
            if !changed {
                return Ok(over);
            }
        }
    }

    fn write(&mut self, over: &[bool], out: &mut String) {
        let items = std::mem::take(&mut self.items);
        for (item, over) in items.iter().zip(over) {
            let _ = match item {
                Item::Label(label) => writeln!(out, "{label}:"),
                Item::Ins(text) => writeln!(out, "\t{text}"),
                Item::Jump(to) => writeln!(out, "\tb\t{to}"),
                Item::Cond { test, on, to } if !over => writeln!(out, "\t{}\t{to}", test.branch(*on)),
                Item::Cond { test, on, to } => {
                    let past = self.label('S');
                    writeln!(out, "\t{}\t{past}\n\tb\t{to}\n{past}:", test.branch(!*on))
                }
            };
        }
    }
}

pub(super) fn finish(func: &Func, code: &Code<MI>, alloc: &Alloc, needs: &Frame, out: &mut String) -> Result<(), Error> {
    let mut finish = Finish {
        name: &func.name,
        alloc,
        items: Vec::new(),
        labels: 0,
        slots: Vec::new(),
        spills: Vec::new(),
        scratch: 0,
        frame: 0,
        saves: Vec::new(),
        calls: needs.calls,
        entries: Vec::new(),
    };
    let saved = (alloc.used | needs.saved) & CALLEE_SAVED;
    let framed = needs.calls || needs.scratch || !func.slots.is_empty() || !alloc.slots.is_empty() || saved != 0;
    if framed {
        let mut top = HEADER + if needs.calls { 8 * needs.outgoing.max(super::ARG_REGS) } else { 0 };
        finish.scratch = top;
        if needs.scratch {
            top += 8;
        }
        for &(size, align) in &func.slots {
            if align > 16 {
                return Err(Error::at(0, format!("{}: a stack slot aligned to {align} bytes; the stack is aligned to sixteen", func.name)));
            }
            top = top.next_multiple_of(align.max(1));
            finish.slots.push(top);
            top += size;
        }
        top = top.next_multiple_of(8);
        for _ in &alloc.slots {
            finish.spills.push(top);
            top += 8;
        }
        for unit in (0..64u8).filter(|unit| saved >> unit & 1 != 0) {
            finish.saves.push((unit, top));
            top += 8;
        }
        finish.frame = top.next_multiple_of(16);
    }

    finish.enter();
    for (place, block) in code.blocks.iter().enumerate() {
        finish.items.push(Item::Label(finish.block(place)));
        for mi in block {
            finish.lower(mi);
        }
    }
    let blocks: HashSet<String> = (0..code.blocks.len()).map(|place| finish.block(place)).collect();
    finish.thread(&blocks);
    let over = finish.relax()?;

    let name = &func.name;
    let _ = writeln!(out, "\t.section\t.opd\n\t.align\t3");
    if func.global {
        let _ = writeln!(out, "\t.global\t{name}");
    }
    let _ = writeln!(out, "{name}:\n\t.quad\t.L.{name},.TOC.@tocbase,0");
    if !finish.entries.is_empty() {
        let _ = writeln!(out, "\t.section\t.toc\n\t.align\t3");
        for (label, symbol, addend) in &finish.entries {
            let _ = match addend {
                0 => writeln!(out, "{label}:\n\t.quad\t{symbol}"),
                _ => writeln!(out, "{label}:\n\t.quad\t{symbol}{addend:+}"),
            };
        }
    }
    let _ = writeln!(out, "\t.section\t.text.{name}\n\t.align\t2\n.L.{name}:");
    finish.write(&over, out);
    Ok(())
}
