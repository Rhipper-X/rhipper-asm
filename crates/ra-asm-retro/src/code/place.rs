//! Puts the C of a ROM into a ROM. What still has the size it had goes where it was, so that an
//! unedited function is the bytes it was made from; a shorter one is filled up, and a longer one
//! goes to the free room of its region, with a jump to it where it was.

use std::collections::HashMap;

use super::isa::{Flow, Made, Table, contrary};
use super::read::{Body, Item, Op, Part, Source, To, Verb};

/// The names of the functions of a region, with their addresses. Every name is in every region's
/// list, since code goes from one to another.
type Names = HashMap<String, u32>;

/// How a function is put together: in its place, where what follows it follows, or elsewhere.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stay {
    /// With this many bytes before the next function.
    Here(usize),
    Away,
}

/// What a rebuild did besides putting everything back.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    pub functions: usize,
    /// The functions that did not fit where they were, with their new addresses.
    pub moved: Vec<(String, u32)>,
}

/// The bytes of a function at an address.
fn assemble(table: &Table, set: &str, ops: &[Op], labels: usize, at: u32, names: &Names, stay: Stay) -> Result<Vec<u8>, (usize, String)> {
    let mut lens = vec![0usize; ops.len()];
    let mut least: Vec<usize> = ops.iter().map(|o| o.which).collect();
    let mut over = vec![false; ops.len()];
    for round in 0..200 {
        let mut place = vec![0u32; labels];
        let mut here = at;
        for (op, len) in ops.iter().zip(&lens) {
            if let Verb::Label(label) = op.verb {
                place[label] = here;
            }
            here = here.wrapping_add(*len as u32);
        }
        let mut out = Vec::new();
        let mut same = true;
        for (i, op) in ops.iter().enumerate() {
            // Where the instruction will be once every length is right: the lengths of the last round.
            let here = at.wrapping_add(out.len() as u32);
            let fail = |message: String| (op.line, message);
            // The first round has no places yet: every label is near, and the lengths grow from there.
            let go = |to: &To, at: u32| match to {
                To::Label(label) => Ok(if round == 0 { at } else { place[*label] }),
                To::Address(address) => Ok(*address),
                To::Name(name) => names.get(name).copied().ok_or_else(|| fail(format!("there is no function {name}"))),
            };
            let make = |cond: Option<&str>, at: u32| -> Result<Vec<Made>, (usize, String)> {
                Ok(match &op.verb {
                    Verb::Goto(to) => table.make(set, Flow::Goto, cond, "", Some(go(to, at)?), at),
                    Verb::Call(to) => table.make(set, Flow::Call, cond, "", Some(go(to, at)?), at),
                    Verb::Say(text) => {
                        // `name();` is a call.
                        let called = text.strip_suffix("()").map(str::trim).and_then(|name| names.get(name));
                        match called {
                            Some(to) => table.make(set, Flow::Call, cond, "", Some(*to), at),
                            None => table.make(set, Flow::On, cond, text, None, at),
                        }
                    }
                    _ => Vec::new(),
                })
            };
            let said = || match &op.verb {
                Verb::Say(text) => {
                    let like = table.like(set, text);
                    let like = if like.is_empty() { String::new() } else { format!("; there is: {}", like.join(", ")) };
                    format!("no instruction of the {} does `{text}`{like}", table.isa.name())
                }
                _ => format!("no jump of the {} goes this far", table.isa.name()),
            };
            let bytes = match &op.verb {
                Verb::Label(_) => Vec::new(),
                Verb::Raw(bytes) => bytes.clone(),
                Verb::Next(name) => {
                    let to = go(&To::Name(name.clone()), here)?;
                    match stay {
                        Stay::Here(size) if at.wrapping_add(size as u32) == to => Vec::new(),
                        _ if here == to && round > 0 => Vec::new(),
                        _ => {
                            let made = table.make(set, Flow::Goto, None, "", Some(to), here);
                            made.first().map(|m| m.bytes.clone()).ok_or_else(|| fail(format!("no jump to {name} from here")))?
                        }
                    }
                }
                _ => {
                    let made = make(op.cond.as_deref(), here)?;
                    let found = made.iter().find(|m| m.which >= least[i]).or(made.last()).filter(|_| !over[i]);
                    match (found, &op.cond) {
                        (Some(made), _) => {
                            // Never back to a shorter one, or two jumps could take turns for ever.
                            if round > 0 {
                                least[i] = least[i].max(made.which);
                            }
                            made.bytes.clone()
                        }
                        (None, None) => return Err(fail(said())),
                        (None, Some(cond)) => {
                            // A jump over it, under the contrary.
                            let other = contrary(table.isa, cond);
                            let skip = |to: u32| table.make(set, Flow::Goto, Some(&other), "", Some(to), here).into_iter().next();
                            let nope = || fail(format!("no jump of the {} is under `{cond}`", table.isa.name()));
                            if skip(here.wrapping_add(2)).is_none() {
                                // One that also counts has no contrary: it jumps over a jump over it.
                                let go = |cond: Option<&str>, to: u32, at: u32| {
                                    table.make(set, Flow::Goto, cond, "", Some(to), at).into_iter().next().map(|m| m.bytes)
                                };
                                let near = |at: u32| at.wrapping_add(4);
                                let first = go(Some(cond), near(here), here).ok_or_else(nope)?.len() as u32;
                                let second = go(None, near(here), here).ok_or_else(nope)?.len() as u32;
                                let inner = here.wrapping_add(first + second);
                                let inside = make(None, inner)?.into_iter().next().ok_or_else(|| fail(said()))?.bytes;
                                let mut bytes = go(Some(cond), inner, here).ok_or_else(nope)?;
                                bytes.extend(go(None, inner.wrapping_add(inside.len() as u32), here.wrapping_add(first)).ok_or_else(nope)?);
                                bytes.extend(inside);
                                over[i] |= round > 0;
                                same &= bytes.len() == lens[i];
                                lens[i] = bytes.len();
                                out.extend(bytes);
                                continue;
                            }
                            let first = skip(here.wrapping_add(2)).ok_or_else(nope)?.bytes.len();
                            let inner = here.wrapping_add(first as u32);
                            let inside = make(None, inner)?.into_iter().next().ok_or_else(|| fail(said()))?.bytes;
                            let mut bytes = skip(inner.wrapping_add(inside.len() as u32)).ok_or_else(nope)?.bytes;
                            if bytes.len() != first {
                                return Err(fail("the jump over this statement does not reach".to_owned()));
                            }
                            bytes.extend(inside);
                            // The first round has no distances yet, so nothing in it is too far.
                            over[i] |= round > 0;
                            bytes
                        }
                    }
                }
            };
            same &= bytes.len() == lens[i];
            lens[i] = bytes.len();
            out.extend(bytes);
        }
        if same && round > 0 {
            return Ok(out);
        }
    }
    Err((ops.first().map_or(0, |o| o.line), "its jumps do not settle".to_owned()))
}

/// The bytes of one function in its place.
pub(super) fn one(table: &Table, item: &Item, names: &HashMap<String, u32>) -> Result<Vec<u8>, String> {
    let (Body::Code { set, ops, labels }, Some((at, size))) = (&item.body, item.at) else { return Err("it is no function".to_owned()) };
    assemble(table, set, ops, *labels, at, names, Stay::Here(size)).map_err(|(line, message)| format!("{line}: {message}"))
}

/// The free room of a region: from and to an address, and what fills it.
struct Room {
    at: u32,
    end: u32,
}

fn take(rooms: &mut [Room], size: usize, align: u32) -> Option<u32> {
    rooms.iter_mut().find_map(|room| {
        let at = room.at.next_multiple_of(align);
        let end = at.checked_add(size as u32)?;
        (end <= room.end).then(|| {
            room.at = end;
            at
        })
    })
}

/// Builds the ROM.
pub fn build(source: &Source, cpus: &[&'static Table]) -> Result<(Vec<u8>, Report), Vec<String>> {
    let mut rom = vec![0u8; source.size];
    let mut report = Report::default();
    let mut errors = Vec::new();
    let table_of = |part: &Part| part.cpu.as_ref().and_then(|name| cpus.iter().find(|c| c.isa.name() == name)).copied();
    let mut names = Names::new();
    let mut rooms: Vec<Vec<Room>> = Vec::new();
    for part in &source.parts {
        let mut free = Vec::new();
        for item in &part.items {
            let Some((address, size)) = item.at else { continue };
            if names.insert(item.name.clone(), address).is_some() {
                errors.push(format!("{}:{}: there are two of {}", item.file, item.line, item.name));
            }
            if matches!(item.body, Body::Free(_)) {
                free.push(Room { at: address, end: address + size as u32 });
            }
        }
        rooms.push(free);
    }
    let say = |item: &Item, line: usize, message: &str| format!("{}:{line}: {}: {message}", item.file, item.name);
    // What is new has no address yet; how long it is hardly depends on where it goes.
    let new = |i: usize| source.parts[i].items.iter().filter(|item| item.at.is_none());
    for (i, part) in source.parts.iter().enumerate() {
        for item in new(i) {
            names.insert(item.name.clone(), part.base);
        }
    }
    for i in 0..source.parts.len() {
        for item in new(i) {
            let table = table_of(&source.parts[i]);
            let size = match &item.body {
                Body::Code { set, ops, labels } => {
                    let Some(table) = table else { continue };
                    match assemble(table, set, ops, *labels, source.parts[i].base, &names, Stay::Away) {
                        // A jump that is short from here may be a long one from there.
                        Ok(bytes) => bytes.len() + 8,
                        Err((line, message)) => {
                            errors.push(say(item, line, &message));
                            continue;
                        }
                    }
                }
                Body::Data(bytes) => bytes.len(),
                Body::Free(_) => continue,
            };
            match take(&mut rooms[i], size, table.map_or(1, |t| t.isa.align())) {
                Some(at) => {
                    names.insert(item.name.clone(), at);
                }
                None => errors.push(say(item, item.line, "there is no free room for it in its region")),
            }
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    for (i, part) in source.parts.iter().enumerate() {
        // The free room first: what moves goes over it.
        let mut order: Vec<&Item> = part.items.iter().collect();
        order.sort_by_key(|item| !matches!(item.body, Body::Free(_)));
        for item in order {
            let Some((address, room)) = item.at.or_else(|| names.get(&item.name).map(|a| (*a, usize::MAX))) else { continue };
            let from = address.wrapping_sub(part.base) as usize;
            if from + if room == usize::MAX { 0 } else { room } > part.len {
                errors.push(say(item, item.line, "it is outside its region"));
                continue;
            }
            let mut put = |address: u32, bytes: &[u8]| {
                let at = part.at + address.wrapping_sub(part.base) as usize;
                rom[at..at + bytes.len()].copy_from_slice(bytes);
            };
            match &item.body {
                Body::Free(fill) => put(address, &vec![*fill; room]),
                Body::Data(bytes) if bytes.len() == room || room == usize::MAX => put(address, bytes),
                Body::Data(bytes) => {
                    errors.push(say(item, item.line, &format!("it has {} bytes, and its place has {room}", bytes.len())));
                }
                Body::Code { set, ops, labels } => {
                    let Some(table) = table_of(part) else { continue };
                    report.functions += 1;
                    let here = if room == usize::MAX { Stay::Away } else { Stay::Here(room) };
                    let result = assemble(table, set, ops, *labels, address, &names, here).and_then(|mut bytes| {
                        if room == usize::MAX || bytes.len() == room {
                            put(address, &bytes);
                            return Ok(());
                        }
                        if bytes.len() < room {
                            fill(table, set, &mut bytes, room);
                            put(address, &bytes);
                            return Ok(());
                        }
                        let nowhere =
                            || (item.line, format!("it grew from {room} bytes to {}, and there is no free room for it", bytes.len()));
                        // Away from its place its end is a jump, and its jumps may be longer.
                        let away = assemble(table, set, ops, *labels, address, &names, Stay::Away)?;
                        let to = take(&mut rooms[i], away.len() + 8, table.isa.align()).ok_or_else(nowhere)?;
                        let moved = assemble(table, set, ops, *labels, to, &names, Stay::Away)?;
                        put(to, &moved);
                        let jump = table.make(set, Flow::Goto, None, "", Some(to), address);
                        let mut jump = jump.into_iter().map(|m| m.bytes).find(|b| b.len() <= room).ok_or_else(|| {
                            (item.line, format!("it grew, and its {room} bytes have no room for a jump to its new place"))
                        })?;
                        fill(table, set, &mut jump, room);
                        put(address, &jump);
                        report.moved.push((item.name.clone(), to));
                        Ok(())
                    });
                    if let Err((line, message)) = result {
                        errors.push(say(item, line, &message));
                    }
                }
            }
        }
    }
    if errors.is_empty() { Ok((rom, report)) } else { Err(errors) }
}

/// Fills the function up to its old size with instructions that do nothing.
fn fill(table: &Table, set: &str, bytes: &mut Vec<u8>, size: usize) {
    let nop = table.isa.nop_in(set);
    while bytes.len() + nop.len() <= size {
        bytes.extend_from_slice(nop);
    }
    bytes.resize(size, 0);
}
