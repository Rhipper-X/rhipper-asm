//! Functions as C: `if`, `else`, `do`, `while` and `for` laid over the instructions in the order of
//! their addresses, so that the way back is to go through the text in its order.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;

use super::find::{Code, Function, Program};
use super::isa::{Flow, Table, contrary, key};

/// How deep blocks go before a jump is written as one.
const DEEP: usize = 14;

/// Where a jump or a call of a function goes.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Way {
    /// To a line of the function, or to its end.
    Line(usize),
    Function(String),
    Address(u32),
}

/// A line as it is to be written.
#[derive(Debug, Clone, Default)]
struct Step {
    flow: Flow,
    cond: Option<String>,
    text: String,
    way: Option<Way>,
    /// The macro that picks one of several encodings, with a space behind it.
    mark: String,
    /// The comparison before it is in its condition.
    fused: bool,
    address: u32,
}

#[derive(Debug, Clone, Copy)]
struct Loop {
    out: usize,
    again: usize,
}

struct Writer<'a> {
    table: &'a Table,
    steps: Vec<Step>,
    out: String,
    /// The lines that a `goto` names.
    named: BTreeSet<usize>,
    /// Only gotos: no block is laid over the lines.
    plain: bool,
}

/// The names of the hardware, by the text they stand for.
pub(super) type Names = HashMap<&'static str, &'static str>;

/// Puts the hardware's names where the statement has their places.
fn name_places(text: String, names: &Names) -> String {
    let mut from = 0;
    let mut out = String::new();
    while let Some(at) = text[from..].find("(0x").map(|i| from + i) {
        let start = text[..at].rfind(|c: char| !c.is_ascii_alphanumeric()).map_or(0, |i| i + 1).max(from);
        let Some(end) = text[at..].find(')').map(|i| at + i + 1) else { break };
        if let Some(name) = names.get(&text[start..end]) {
            out.push_str(&text[from..start]);
            out.push_str(name);
        } else {
            out.push_str(&text[from..end]);
        }
        from = end;
    }
    if from == 0 { text } else { out + &text[from..] }
}

/// The C of a function.
pub(super) fn function(program: &Program, code: &Code, function: &Function, names: &Names, plain: bool, marked: bool) -> String {
    let table = program.cpus[program.regions[function.region].cpu.unwrap_or_default()];
    let mut writer =
        Writer { table, steps: steps(program, code, function, table, names, marked), out: String::new(), named: BTreeSet::new(), plain };
    let count = writer.steps.len();
    // Once to know which lines a goto names, and once more with their labels.
    loop {
        let before = writer.named.clone();
        writer.out.clear();
        writer.block(0, count, 1, None, None);
        if writer.named == before {
            break;
        }
    }
    writer.label(count, 1);
    let mut out = String::new();
    let size = function.end - function.at;
    let address = program.regions[function.region].address(function.at);
    let mode = table.isa.set(code.lines[function.lines.start].mode);
    let mode = if mode.is_empty() { String::new() } else { format!("{mode} ") };
    let _ = writeln!(out, "AT(0x{address:04x}, {size}) {mode}void {}(void)\n{{", function.name);
    out.push_str(&writer.out);
    let last = &code.lines[function.lines.end - 1];
    let falls = matches!(last.insn.flow, Flow::On | Flow::Call) || last.insn.cond.is_some();
    let to_end = writer.steps.iter().any(|s| s.flow == Flow::Goto && s.way == Some(Way::Line(count)));
    if falls || to_end {
        match code.starts.get(&function.end) {
            Some(next) if program.region(function.end) == function.region => {
                let _ = writeln!(out, "    NEXT({});", code.functions[*next].name);
            }
            _ if falls => out.push_str("    UNKNOWN();\n"),
            _ => {}
        }
    }
    out.push_str("}\n");
    out
}

fn steps(program: &Program, code: &Code, function: &Function, table: &Table, names: &Names, marked: bool) -> Vec<Step> {
    let lines = &code.lines[function.lines.clone()];
    let index: HashMap<usize, usize> = lines.iter().enumerate().map(|(i, l)| (l.at, i)).chain([(function.end, lines.len())]).collect();
    let isa = table.isa;
    let mut targets = vec![false; lines.len() + 1];
    for to in lines.iter().filter(|l| l.insn.flow == Flow::Goto).filter_map(|l| index.get(&l.to?)) {
        targets[*to] = true;
    }
    let bytes = |i: usize| &program.rom[lines[i].at..lines[i].at + lines[i].insn.len];
    let read = |i: usize, live: u16| {
        let l = &lines[i];
        isa.read(bytes(i), l.address, l.mode, live).unwrap_or_else(|| l.insn.clone())
    };
    let set = isa.set(lines[0].mode);
    let mut out: Vec<Step> = Vec::with_capacity(lines.len());
    for (i, line) in lines.iter().enumerate() {
        let live = code.live[function.lines.start + i];
        let insn = read(i, live);
        let to_end = line.to == Some(function.end) && program.region(function.end.min(program.rom.len() - 1)) != function.region;
        let way = insn.target.map(|address| match line.to {
            Some(to) if insn.flow == Flow::Goto && index.contains_key(&to) && !to_end => Way::Line(index[&to]),
            Some(to) => code.starts.get(&to).map_or(Way::Address(address), |f| Way::Function(code.functions[*f].name.clone())),
            None => Way::Address(address),
        });
        let made = table.make(set, insn.flow, insn.cond.as_deref(), &insn.text, insn.target, line.address);
        let mut step = Step { flow: insn.flow, cond: insn.cond.clone(), text: insn.text, way, address: line.address, ..Step::default() };
        match made.iter().position(|m| m.bytes == bytes(i)) {
            Some(0) if !(marked && insn.target.is_some() && made[0].which > 0) => {}
            Some(n) => {
                let which = made[n].which;
                step.mark = match (insn.target.is_some(), which) {
                    (true, 1) => "LONG ".to_owned(),
                    (true, n) => format!("LONG{n} "),
                    (false, n) => format!("ALT({n}) "),
                };
            }
            None => {
                let all: Vec<String> = bytes(i).iter().map(|b| format!("0x{b:02x}")).collect();
                let was = std::mem::take(&mut step.text);
                step = Step { text: format!("RAW({}) /* {was} */", all.join(", ")), address: line.address, ..Step::default() };
            }
        }
        // A condition on what the line before it worked out.
        if let (Some(cond), Some(before)) = (&step.cond, i.checked_sub(1))
            && !targets[i]
            && out[before].flow == Flow::On
            && out[before].cond.is_none()
        {
            let was = &lines[before].insn;
            let compared = isa.compares().iter().find_map(|(function, conds)| {
                let operands = out[before].text.strip_prefix(function)?.strip_prefix('(')?.strip_suffix(')')?;
                let how = conds.iter().find(|(c, _)| c == cond)?.1;
                let around = how.trim_end_matches(['<', '>', '=', '!']);
                let operator = &how[around.len()..];
                let side = |side: &str| if around.is_empty() { side.to_owned() } else { format!("{around}({side})") };
                let Some((left, right)) = operands.split_once(", ") else {
                    // Against 0. A register that is known already is not tested, so that one is.
                    let known = before > 0 && !targets[before] && lines[before - 1].insn.tells == Some(operands);
                    return (!known).then(|| format!("{} {operator} 0", side(operands)));
                };
                Some(format!("{} {operator} {}", side(left), side(right)))
            });
            if let Some(text) = compared.filter(|_| live & was.writes == 0 && out[before].mark.is_empty()) {
                step.cond = Some(text);
                step.fused = true;
            } else if let Some(register) = was.tells.filter(|_| live & isa.zero_sign() == 0)
                && let Some((_, told)) = isa.told().iter().find(|(c, _)| c == cond)
            {
                let quiet = read(before, code.live[function.lines.start + before] & !isa.zero_sign());
                let same = table.make(set, Flow::On, None, &quiet.text, None, lines[before].address);
                if same.first().is_some_and(|m| m.bytes == bytes(before) && m.tells == Some(register)) {
                    out[before].text = quiet.text;
                    out[before].mark.clear();
                    step.cond = Some(told.replace('R', register));
                }
            }
        }
        out.push(step);
    }
    for step in &mut out {
        step.text = name_places(std::mem::take(&mut step.text), names);
        step.cond = step.cond.take().map(|c| name_places(c, names));
    }
    out
}

impl Writer<'_> {
    fn line(&mut self, depth: usize, text: &str) {
        for _ in 0..depth {
            self.out.push_str("    ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    fn label(&mut self, at: usize, depth: usize) {
        if self.named.contains(&at) {
            let name = self.label_name(at);
            self.line(depth - 1, &format!("{name}:;"));
        }
    }

    fn label_name(&self, at: usize) -> String {
        self.steps.get(at).map_or_else(|| "L_end".to_owned(), |s| format!("L_{:04x}", s.address))
    }

    /// The last line of the loop that starts at `head`, inside the lines before `hi`.
    fn loop_end(&self, head: usize, hi: usize) -> Option<usize> {
        (head..hi).rev().find(|i| self.steps[*i].flow == Flow::Goto && self.steps[*i].way == Some(Way::Line(head)))
    }

    /// What a line does, without its condition.
    fn verb(&mut self, i: usize, around: Option<Loop>) -> String {
        let step = &self.steps[i];
        match (step.flow, step.way.clone()) {
            (Flow::Goto, Some(Way::Line(to))) => match around {
                Some(l) if l.out == to => "break;".to_owned(),
                Some(l) if l.again == to => "continue;".to_owned(),
                _ => {
                    self.named.insert(to);
                    format!("goto {};", self.label_name(to))
                }
            },
            (Flow::Goto, Some(Way::Function(name))) => format!("JUMP({name});"),
            (Flow::Goto, Some(Way::Address(to))) => format!("JUMP_TO(0x{to:04x});"),
            (_, Some(Way::Function(name))) => format!("{name}();"),
            (_, Some(Way::Address(to))) => format!("CALL_TO(0x{to:04x});"),
            _ => format!("{};", step.text),
        }
    }

    /// The contrary of a line's condition, if it reads back as the condition.
    fn against(&self, i: usize) -> Option<String> {
        let cond = self.steps[i].cond.as_deref()?;
        let other = contrary(self.table.isa, cond);
        (key(&[], &contrary(self.table.isa, &other)) == key(&[], cond)).then_some(other)
    }

    fn block(&mut self, lo: usize, hi: usize, depth: usize, around: Option<Loop>, inside: Option<usize>) {
        let mut i = lo;
        while i < hi {
            // A comparison is written with its condition.
            let at = i;
            let looped = self.loop_end(i, hi).filter(|_| !self.plain && inside != Some(i) && depth < DEEP);
            if let Some(end) = looped {
                self.label(at, depth);
                let step = self.steps[end].clone();
                let mark = &step.mark;
                if let Some(cond) = &step.cond {
                    let test = if step.fused { end - 1 } else { end };
                    if test >= i {
                        self.line(depth, "do {");
                        self.block(i, test, depth + 1, Some(Loop { out: end + 1, again: test }), None);
                        self.label(test, depth + 1);
                        self.line(depth, &format!("}} {mark}while ({cond});"));
                        i = end + 1;
                        continue;
                    }
                } else {
                    self.line(depth, &format!("{mark}for (;;) {{"));
                    self.block(i, end, depth + 1, Some(Loop { out: end + 1, again: i }), Some(i));
                    self.label(end, depth + 1);
                    self.line(depth, "}");
                    i = end + 1;
                    continue;
                }
            } else if inside != Some(i) {
                self.label(at, depth);
            }
            if self.steps.get(i + 1).is_some_and(|s| s.fused) && i + 1 < hi {
                i += 1;
            }
            let step = self.steps[i].clone();
            let mark = &step.mark;
            let Some(cond) = &step.cond else {
                let verb = self.verb(i, around);
                self.line(depth, &format!("{mark}{verb}"));
                i += 1;
                continue;
            };
            let inner = match step.way {
                Some(Way::Line(to)) if step.flow == Flow::Goto && to > i && to <= hi && !self.plain && depth < DEEP => Some(to),
                _ => None,
            };
            let (Some(to), Some(other)) = (inner, self.against(i)) else {
                let verb = self.verb(i, around);
                self.line(depth, &format!("{mark}if ({cond}) {verb}"));
                i += 1;
                continue;
            };
            self.line(depth, &format!("{mark}if ({other}) {{"));
            // A jump over what follows, at the end of the block, is the start of an else.
            let over = to.checked_sub(1).filter(|j| *j > i).map(|j| (j, self.steps[j].clone()));
            match over {
                Some((jump, Step { flow: Flow::Goto, cond: None, way: Some(Way::Line(past)), mark: far, .. }))
                    if past > to && past <= hi =>
                {
                    self.block(i + 1, jump, depth + 1, around, None);
                    self.label(jump, depth + 1);
                    self.line(depth, &format!("}} {far}else {{"));
                    self.block(to, past, depth + 1, around, None);
                    i = past;
                }
                _ => {
                    self.block(i + 1, to, depth + 1, around, None);
                    i = to;
                }
            }
            self.line(depth, "}");
        }
    }
}
