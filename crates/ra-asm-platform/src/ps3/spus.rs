//! The other processors as the kernel gives them to a process: programs for them, groups of
//! threads that start and end together, and what a thread of theirs reaches the rest of the
//! console by: its mailboxes and signals, its transfers to and from the process's memory, the
//! events it sends and receives, and the stops that ask the kernel for something.

use std::collections::{HashMap, VecDeque};

use super::kernel::errors::{EBUSY, EFAULT, EINVAL, EISCONN, ENOENT, ENOTCONN, ESRCH};
use super::kernel::{Kernel, State, Wait, failed};
use super::objects::Object;
use super::spu::{STORE, Spu, Stop, first, scalar};

/// A thing asked in a state it cannot be asked in.
const ESTAT: u32 = 0x8001_000f;
/// What names an event a thread of these processors sent, and one that says a group runs.
const SENT: u64 = 0xffff_ffff_5350_5501;
const RUNS: u64 = 0xffff_ffff_5350_5500;
/// Why a group ended: a thread ended it, all its threads ended, or it was ended from outside.
const BY_THREAD: u32 = 1;
const ALL_ENDED: u32 = 2;
const FROM_OUTSIDE: u32 = 4;
/// A line of memory that a thread reads to write back only if nobody else wrote it.
const LINE: usize = 128;

/// A program: where it starts, and each part with where it goes.
#[derive(Debug, Clone, Default)]
struct Image {
    entry: u32,
    parts: Vec<(u32, Vec<u8>)>,
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Run {
    Off,
    On,
    Ended,
}

#[derive(Debug)]
pub struct Worker {
    pub id: u32,
    pub name: String,
    group: u32,
    process: u32,
    pub spu: Spu,
    image: Image,
    arguments: [u64; 4],
    run: Run,
    /// What it ended with.
    status: u32,
    inward: VecDeque<u32>,
    outward: Option<u32>,
    signals: [Option<u32>; 2],
    /// Which of the two signals gather what is written to them instead of keeping the last.
    gathering: u64,
    /// The queues its events go to, by the port's number, and those it receives from.
    ports: HashMap<u32, u32>,
    queues: HashMap<u32, u32>,
    /// A transfer's parts as they are written: its own address, the process's high and low,
    /// the size, and the tag.
    transfer: [u32; 5],
    tags: u32,
    /// Whether it asked to be told of its tags, and has not read the answer.
    told: bool,
    /// What the last transfer that answers left to read.
    answer: Option<u32>,
    held: Option<(u32, Vec<u8>)>,
    wanted: u32,
    /// The count its timer was set to, and the time then.
    timer: (u32, u64),
    /// The queue it waits for an event of.
    receiving: Option<u32>,
}

#[derive(Debug)]
struct Group {
    id: u32,
    name: String,
    size: u32,
    priority: i32,
    workers: Vec<u32>,
    running: bool,
    paused: bool,
    /// Why it ended and with what, until someone who waited for its end is told.
    cause: u32,
    status: u32,
    /// The queue told when it starts.
    told: Option<u32>,
}

#[derive(Debug, Default)]
pub struct Spus {
    images: HashMap<u32, Image>,
    groups: Vec<Group>,
    pub workers: Vec<Worker>,
    made: u32,
}

/// Reads a program for these processors: the parts to copy, and the parts that are zeros.
fn image(bytes: &[u8]) -> Option<Image> {
    let word = |at: usize| bytes.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let half = |at: usize| bytes.get(at..at + 2).map(|b| usize::from(u16::from_be_bytes([b[0], b[1]])));
    if bytes.get(..6)? != [0x7f, b'E', b'L', b'F', 1, 2] || half(0x12)? != 23 {
        return None;
    }
    let (entry, headers, each, count) = (word(0x18)?, word(0x1c)? as usize, half(0x2a)?, half(0x2c)?);
    let mut parts = Vec::new();
    for n in 0..count {
        let at = headers + n * each;
        let (kind, offset, address, in_file, in_memory) =
            (word(at)?, word(at + 4)? as usize, word(at + 8)?, word(at + 16)? as usize, word(at + 20)? as usize);
        if kind == 1 {
            let mut part = bytes.get(offset..offset + in_file)?.to_vec();
            part.resize(in_memory.max(in_file), 0);
            parts.push((address, part));
        }
    }
    Some(Image { entry, parts })
}

impl Kernel {
    fn spu_id(&mut self, kind: u32) -> u32 {
        self.spus.made += 1;
        kind << 24 | self.spus.made << 8
    }

    fn worker(&self, id: u64) -> Option<usize> {
        self.spus.workers.iter().position(|worker| u64::from(worker.id) == id)
    }

    fn group(&self, id: u64) -> Option<usize> {
        self.spus.groups.iter().position(|group| u64::from(group.id) == id)
    }

    /// The program an image of the process's names: one the kernel keeps, or parts the process
    /// lists itself.
    fn spu_image(&self, at: u32) -> Option<Image> {
        let (kind, entry, parts, count) =
            (self.memory.u32(at)?, self.memory.u32(at + 4)?, self.memory.u32(at + 8)?, self.memory.u32(at + 12)?);
        if kind == 1 {
            return self.spus.images.get(&entry).cloned();
        }
        if kind != 0 || entry > 0x3_fffc || count == 0 || count > 0x20 {
            return None;
        }
        let mut image = Image { entry, parts: Vec::new() };
        for n in 0..count {
            let part = parts + n * 0x18;
            // What a part is made from is kept at the next eight bytes' boundary.
            let (kind, to, size, from) =
                (self.memory.u32(part)?, self.memory.u32(part + 4)?, self.memory.u32(part + 8)?, self.memory.u32(part + 16)?);
            let mut bytes = vec![0; size as usize];
            match kind {
                1 => {
                    self.memory.read(from, &mut bytes).then_some(())?;
                }
                2 => bytes.chunks_mut(4).for_each(|chunk| chunk.copy_from_slice(&from.to_be_bytes()[..chunk.len()])),
                _ => continue,
            }
            image.parts.push((to, bytes));
        }
        Some(image)
    }

    fn keep_image(&mut self, at: u32, bytes: &[u8]) -> u64 {
        let Some(image) = image(bytes) else { return failed(ENOENT) };
        let id = self.spu_id(0x22);
        for (n, value) in [1, id, 0, image.parts.len() as u32].into_iter().enumerate() {
            self.memory.set_u32(at + n as u32 * 4, value);
        }
        self.spus.images.insert(id, image);
        0
    }

    /// The calls of these processors' threads and groups. Nothing is given while the thread
    /// that asks waits.
    #[allow(clippy::too_many_lines)]
    pub(super) fn spu_call(&mut self, number: u64, a: &[u64; 8]) -> Option<u64> {
        let (worker, group) = (self.worker(a[0]), self.group(a[0]));
        Some(match number {
            155 => match self.spu_image(a[0] as u32) {
                Some(image) => {
                    self.memory.set_u32(a[1] as u32, image.entry);
                    self.memory.set_u32(a[2] as u32, image.parts.len() as u32);
                    0
                }
                None => failed(EINVAL),
            },
            156 => {
                let path = self.memory.text(a[1] as u32, 1024).unwrap_or_default();
                match self.host(&path).and_then(|(host, _)| std::fs::read(host).ok()) {
                    Some(bytes) => self.keep_image(a[0] as u32, &bytes),
                    None => failed(ENOENT),
                }
            }
            157 => {
                let mut bytes = vec![0; (a[2] as usize).min(0x100_0000)];
                if self.memory.read(a[1] as u32, &mut bytes) { self.keep_image(a[0] as u32, &bytes) } else { failed(EFAULT) }
            }
            158 => {
                let id = self.memory.u32(a[0] as u32 + 4).unwrap_or(0);
                if self.spus.images.remove(&id).is_some() { 0 } else { failed(ESRCH) }
            }
            165 => match worker.map(|n| &self.spus.workers[n]) {
                Some(worker) if worker.run == Run::Ended => {
                    let status = worker.status;
                    self.memory.set_u32(a[1] as u32, status);
                    0
                }
                Some(_) => failed(ESTAT),
                None => failed(ESRCH),
            },
            166 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                self.spus.workers[worker].arguments = std::array::from_fn(|n| self.memory.u64(a[1] as u32 + n as u32 * 8).unwrap_or(0));
                0
            }
            170 => {
                if a[1] == 0 || a[1] > 6 {
                    return Some(failed(EINVAL));
                }
                let name = self.memory.u32(a[3] as u32 + 4).and_then(|at| self.memory.text(at, 128)).unwrap_or_default();
                let id = self.spu_id(0x04);
                let group = Group {
                    id,
                    name,
                    size: a[1] as u32,
                    priority: a[2] as i32,
                    workers: Vec::new(),
                    running: false,
                    paused: false,
                    cause: 0,
                    status: 0,
                    told: None,
                };
                self.spus.groups.push(group);
                self.memory.set_u32(a[0] as u32, id);
                0
            }
            171 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                if self.spus.groups[group].running {
                    return Some(failed(EBUSY));
                }
                let gone = self.spus.groups.remove(group);
                self.spus.workers.retain(|worker| worker.group != gone.id);
                0
            }
            172 => {
                let Some(group) = self.group(a[1]) else { return Some(failed(ESRCH)) };
                let Some(image) = self.spu_image(a[3] as u32) else { return Some(failed(EINVAL)) };
                if self.spus.groups[group].workers.len() as u32 >= self.spus.groups[group].size {
                    return Some(failed(EBUSY));
                }
                let name = self.memory.u32(a[4] as u32).and_then(|at| self.memory.text(at, 128)).unwrap_or_default();
                let arguments = std::array::from_fn(|n| self.memory.u64(a[5] as u32 + n as u32 * 8).unwrap_or(0));
                let id = self.spu_id(0x05);
                self.spus.workers.push(Worker {
                    id,
                    name,
                    group: self.spus.groups[group].id,
                    process: self.process,
                    spu: Spu::new(),
                    image,
                    arguments,
                    run: Run::Off,
                    status: 0,
                    inward: VecDeque::new(),
                    outward: None,
                    signals: [None; 2],
                    gathering: 0,
                    ports: HashMap::new(),
                    queues: HashMap::new(),
                    transfer: [0; 5],
                    tags: 0,
                    told: false,
                    answer: None,
                    held: None,
                    wanted: 0,
                    timer: (0, 0),
                    receiving: None,
                });
                self.spus.groups[group].workers.push(id);
                self.memory.set_u32(a[0] as u32, id);
                0
            }
            173 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                if self.spus.groups[group].running {
                    return Some(failed(ESTAT));
                }
                let (id, told) = (self.spus.groups[group].id, self.spus.groups[group].told);
                self.spus.groups[group].running = true;
                self.spus.groups[group].cause = 0;
                for worker in self.spus.workers.iter_mut().filter(|worker| worker.group == id) {
                    // Each starts anew: its program in its memory, its arguments in its registers.
                    worker.spu = Spu::new();
                    for (at, part) in &worker.image.parts {
                        let at = (*at as usize).min(STORE);
                        let fits = part.len().min(STORE - at);
                        worker.spu.store[at..at + fits].copy_from_slice(&part[..fits]);
                    }
                    worker.spu.pc = worker.image.entry;
                    worker.spu.r[1] = scalar(0x3_fff0);
                    for (n, argument) in worker.arguments.iter().enumerate() {
                        worker.spu.r[3 + n] = u128::from(*argument) << 64;
                    }
                    worker.run = Run::On;
                    worker.receiving = None;
                    worker.status = 0;
                }
                if let Some(queue) = told {
                    self.queue_send(queue, [RUNS, u64::from(id), 0, 0]);
                }
                0
            }
            174 | 175 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                self.spus.groups[group].paused = number == 174;
                0
            }
            177 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                if !self.spus.groups[group].running {
                    return Some(failed(ESTAT));
                }
                self.group_end(self.spus.groups[group].id, FROM_OUTSIDE, a[1] as u32);
                0
            }
            // The end of a group, and why: the call is made again when the group has ended.
            178 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                let group = &mut self.spus.groups[group];
                if group.running || group.cause == 0 {
                    let id = group.id;
                    self.threads[self.current].ppu.pc -= 4;
                    self.wait(Wait::Group(id), 0);
                    return None;
                }
                let (cause, status) = (std::mem::take(&mut group.cause), group.status);
                if a[1] != 0 {
                    self.memory.set_u32(a[1] as u32, cause);
                }
                if a[2] != 0 {
                    self.memory.set_u32(a[2] as u32, status);
                }
                0
            }
            179 | 180 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                if number == 179 {
                    self.spus.groups[group].priority = a[1] as i32;
                } else {
                    self.memory.set_u32(a[1] as u32, self.spus.groups[group].priority as u32);
                }
                0
            }
            181 | 182 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                let (at, size) = (a[1] as usize, a[3] as usize);
                if !matches!(size, 1 | 2 | 4 | 8) || at % size != 0 || at + size > STORE {
                    return Some(failed(EINVAL));
                }
                let store = &mut self.spus.workers[worker].spu.store[at..at + size];
                if number == 181 {
                    store.copy_from_slice(&a[2].to_be_bytes()[8 - size..]);
                } else {
                    let value = store.iter().fold(0, |all, byte| all << 8 | u64::from(*byte));
                    self.memory.set_u64(a[2] as u32, value);
                }
                0
            }
            184 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                if a[1] > 1 {
                    return Some(failed(EINVAL));
                }
                let worker = &mut self.spus.workers[worker];
                let gathered = if worker.gathering >> a[1] & 1 != 0 { worker.signals[a[1] as usize].unwrap_or(0) } else { 0 };
                worker.signals[a[1] as usize] = Some(gathered | a[2] as u32);
                0
            }
            185 | 186 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                // Of a group's events, its start is told; the others never happen here.
                let kind = if number == 185 { a[2] } else { a[1] };
                if kind == 1 {
                    self.spus.groups[group].told = (number == 185).then_some(a[1] as u32);
                }
                0
            }
            187 | 188 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                if number == 187 {
                    self.spus.workers[worker].gathering = a[1] & 3;
                } else {
                    self.memory.set_u64(a[1] as u32, self.spus.workers[worker].gathering);
                }
                0
            }
            190 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                self.spus.workers[worker].inward.push_back(a[1] as u32);
                0
            }
            191 | 192 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                let (kind, port) = if number == 191 { (a[2], a[3] as u32) } else { (a[1], a[2] as u32) };
                if kind != 1 || port > 63 {
                    return Some(failed(EINVAL));
                }
                let ports = &mut self.spus.workers[worker].ports;
                if number == 192 {
                    return Some(if ports.remove(&port).is_some() { 0 } else { failed(ENOTCONN) });
                }
                if ports.contains_key(&port) {
                    return Some(failed(EISCONN));
                }
                ports.insert(port, a[1] as u32);
                0
            }
            193 | 194 => {
                let Some(worker) = worker else { return Some(failed(ESRCH)) };
                let queues = &mut self.spus.workers[worker].queues;
                if number == 193 {
                    queues.insert(a[2] as u32, a[1] as u32);
                } else if queues.remove(&(a[1] as u32)).is_none() {
                    return Some(failed(EINVAL));
                }
                0
            }
            // One port of the same number on every thread of a group, the first free of those asked.
            251 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                let id = self.spus.groups[group].id;
                let free = (0..64).find(|port| {
                    a[2] >> port & 1 != 0 && self.spus.workers.iter().all(|worker| worker.group != id || !worker.ports.contains_key(port))
                });
                let Some(port) = free else { return Some(failed(EISCONN)) };
                for worker in self.spus.workers.iter_mut().filter(|worker| worker.group == id) {
                    worker.ports.insert(port, a[1] as u32);
                }
                self.memory.store(a[3] as u32, [port as u8]);
                0
            }
            252 => {
                let Some(group) = group else { return Some(failed(ESRCH)) };
                let id = self.spus.groups[group].id;
                for worker in self.spus.workers.iter_mut().filter(|worker| worker.group == id) {
                    worker.ports.remove(&(a[1] as u32));
                }
                0
            }
            // Giving up a turn, who may be pushed aside, and the log of what groups do.
            _ => 0,
        })
    }

    /// Ends a group: its threads stop, and who waited for its end makes its call again.
    fn group_end(&mut self, id: u32, cause: u32, status: u32) {
        if let Some(group) = self.spus.groups.iter_mut().find(|group| group.id == id) {
            (group.running, group.cause, group.status) = (false, cause, status);
        }
        for worker in self.spus.workers.iter_mut().filter(|worker| worker.group == id) {
            worker.run = Run::Ended;
        }
        for thread in &mut self.threads {
            if thread.state == State::Waiting(Wait::Group(id)) {
                thread.state = State::Ready;
            }
        }
    }

    /// Takes an event of a queue for a thread that receives one: the three values after a word
    /// that says it went well.
    fn spu_receive(&mut self, n: usize, queue: u32) -> bool {
        let event = match self.objects.get_mut(&queue) {
            Some(Object::Queue { events, .. }) => events.pop_front(),
            _ => {
                self.spus.workers[n].inward = VecDeque::from([EINVAL]);
                return true;
            }
        };
        let Some(event) = event else { return false };
        self.spus.workers[n].inward = VecDeque::from([0, event[1] as u32, event[2] as u32, event[3] as u32]);
        true
    }

    /// Runs each thread of these processors that can, for at most `budget` instructions. Says
    /// whether any ran.
    pub(super) fn spu_turn(&mut self, budget: u64) -> Result<bool, String> {
        let mut ran = false;
        for n in 0..self.spus.workers.len() {
            let worker = &self.spus.workers[n];
            if worker.run != Run::On || self.spus.groups.iter().any(|group| group.id == worker.group && group.paused) {
                continue;
            }
            let (process, receiving) = (worker.process, worker.receiving);
            self.switch(process);
            if let Some(queue) = receiving {
                if !self.spu_receive(n, queue) {
                    continue;
                }
                self.spus.workers[n].receiving = None;
            }
            let mut left = budget;
            while left > 0 && self.spus.workers.get(n).is_some_and(|worker| worker.run == Run::On) {
                let spu = &mut self.spus.workers[n].spu;
                let before = spu.steps;
                let stop = spu.run(left);
                let steps = spu.steps - before;
                left = left.saturating_sub(steps.max(1));
                ran |= steps > 0;
                let goes_on = match stop {
                    Stop::Budget => break,
                    Stop::Signal(code) => self.spu_signal(n, code)?,
                    Stop::Channel => self.spu_channel(n)?,
                    Stop::Halt => return Err(format!("a thread of the other processors halted\n{}", self.spu_describe(n))),
                    Stop::Unknown(word) => {
                        return Err(format!("met {word:08x}, which is no instruction the other processors have\n{}", self.spu_describe(n)));
                    }
                };
                if !goes_on {
                    break;
                }
                ran = true;
            }
        }
        Ok(ran)
    }

    /// A line for each thread of the other processors: what it is doing and how much it has done.
    pub fn spu_report(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .spus
            .groups
            .iter()
            .map(|group| {
                format!(
                    "group {:#x} \"{}\": running {}, paused {}, {} threads",
                    group.id,
                    group.name,
                    group.running,
                    group.paused,
                    group.workers.len()
                )
            })
            .collect();
        lines.extend(self.spus.workers.iter().map(|worker| {
            format!(
                "thread {:#x} \"{}\": {:?} at {:#x} after {} instructions, receiving {:x?}, {} words in, out {:x?}, tags {:#x}",
                worker.id,
                worker.name,
                worker.run,
                worker.spu.pc,
                worker.spu.steps,
                worker.receiving,
                worker.inward.len(),
                worker.outward,
                worker.tags
            )
        }));
        lines
    }

    fn spu_describe(&self, n: usize) -> String {
        let worker = &self.spus.workers[n];
        let mut text = format!("thread {:#x} \"{}\" of the other processors at {:#x}", worker.id, worker.name, worker.spu.pc);
        for (n, register) in worker.spu.r.iter().enumerate().take(16) {
            text += &format!("{}r{n:<2} {register:032x}", if n % 2 == 0 { "\n  " } else { " " });
        }
        text
    }

    /// A stop with its code: what a thread asks of the kernel. Says whether the thread goes on.
    fn spu_signal(&mut self, n: usize, code: u32) -> Result<bool, String> {
        let worker = &mut self.spus.workers[n];
        if self.trace {
            eprintln!(
                "[{:>12}] {:#x} of the other processors stops with {code:#x}, its mail {:x?}",
                self.time / 1000,
                worker.id,
                worker.outward
            );
        }
        worker.spu.pc += 4;
        match code {
            0x100 | 0x3fff => Ok(true),
            0x101 => {
                let (group, status) = (worker.group, worker.outward.take().unwrap_or(0));
                self.group_end(group, BY_THREAD, status);
                Ok(false)
            }
            0x102 => {
                let group = worker.group;
                worker.status = worker.outward.take().unwrap_or(0);
                worker.run = Run::Ended;
                if self.spus.workers.iter().all(|worker| worker.group != group || worker.run == Run::Ended) {
                    self.group_end(group, ALL_ENDED, 0);
                }
                Ok(false)
            }
            0x110 | 0x111 => {
                let queue = worker.outward.take().and_then(|number| worker.queues.get(&number).copied());
                let Some(queue) = queue else {
                    worker.inward = VecDeque::from([EINVAL]);
                    return Ok(true);
                };
                if self.spu_receive(n, queue) {
                    return Ok(true);
                }
                if code == 0x111 {
                    self.spus.workers[n].inward = VecDeque::from([EBUSY]);
                    return Ok(true);
                }
                self.spus.workers[n].receiving = Some(queue);
                Ok(false)
            }
            _ => {
                self.spus.workers[n].spu.pc -= 4;
                Err(format!("a stop with {code:#x}, which asks nothing this kernel knows\n{}", self.spu_describe(n)))
            }
        }
    }

    /// A channel's instruction: read, counted or written. Says whether it was done; if not, the
    /// thread waits at it, and tries again in its next turn.
    #[allow(clippy::too_many_lines)]
    fn spu_channel(&mut self, n: usize) -> Result<bool, String> {
        let ticks = self.ticks();
        let worker = &mut self.spus.workers[n];
        let word = worker.spu.word(worker.spu.pc);
        let (t, channel, value) = ((word & 0x7f) as usize, word >> 7 & 0x7f, first(worker.spu.r[(word & 0x7f) as usize]));
        let timer = worker.timer.0.wrapping_sub((ticks - worker.timer.1) as u32);
        let events = u32::from(worker.told)
            | if worker.inward.is_empty() { 0 } else { 0x10 }
            | if worker.signals[1].is_some() { 0x100 } else { 0 }
            | if worker.signals[0].is_some() { 0x200 } else { 0 };
        let read = match word >> 21 {
            // How many values a channel has to read, or has room for.
            0x00f => Some(match channel {
                0 => u32::from(events & worker.wanted != 0),
                3 | 4 => u32::from(worker.signals[channel as usize - 3].is_some()),
                21 => 16,
                24 => u32::from(worker.told),
                27 => u32::from(worker.answer.is_some()),
                28 => u32::from(worker.outward.is_none()),
                29 => worker.inward.len() as u32,
                _ => 1,
            }),
            0x00d => match channel {
                0 => Some(events & worker.wanted).filter(|events| *events != 0),
                3 | 4 => worker.signals[channel as usize - 3].take(),
                8 => Some(timer),
                11 => Some(worker.wanted),
                12 => Some(worker.tags),
                13 => Some(0),
                15 => Some(worker.spu.saved),
                24 => {
                    worker.told = false;
                    Some(worker.tags)
                }
                27 => Some(worker.answer.take().unwrap_or(0)),
                29 => worker.inward.pop_front(),
                _ => return Err(format!("reads channel {channel}, which is not one to read\n{}", self.spu_describe(n))),
            },
            _ => {
                match channel {
                    1 => worker.wanted = value,
                    2 | 9 | 26 => {}
                    7 => worker.timer = (value, ticks),
                    14 => worker.spu.saved = value,
                    16..=20 => worker.transfer[channel as usize - 16] = value,
                    21 => self.spu_transfer(n, value)?,
                    22 => worker.tags = value,
                    23 => worker.told = true,
                    28 => {
                        if worker.outward.is_some() {
                            return Ok(false);
                        }
                        worker.outward = Some(value);
                    }
                    30 => self.spu_asks(n, value)?,
                    _ => return Err(format!("writes channel {channel}, which is not one to write\n{}", self.spu_describe(n))),
                }
                self.spus.workers[n].spu.pc += 4;
                return Ok(true);
            }
        };
        let Some(read) = read else { return Ok(false) };
        worker.spu.r[t] = scalar(read);
        worker.spu.pc += 4;
        Ok(true)
    }

    /// What a thread asks through its second mailbox out: an event sent to a queue, or bits of
    /// an event flag set. The top byte says which, and whether it is told how it went.
    fn spu_asks(&mut self, n: usize, value: u32) -> Result<(), String> {
        let worker = &mut self.spus.workers[n];
        let (code, low, data, id) = (value >> 24, value & 0xff_ffff, worker.outward.take().unwrap_or(0), worker.id);
        if self.trace {
            eprintln!("[{:>12}] {id:#x} of the other processors asks {code:#x} with {low:#x} and {data:#x}", self.time / 1000);
        }
        let went = match code {
            0..=127 => match worker.ports.get(&(code & 63)).copied() {
                Some(queue) => self.queue_send(queue, [SENT, u64::from(id), u64::from(code & 63) << 32 | u64::from(low), u64::from(data)]),
                None => failed(ENOTCONN),
            },
            128 | 192 if low < 64 => self.flag_set(data, 1 << low).unwrap_or(0),
            _ => return Err(format!("asks {code:#x} through its mailbox, which this kernel does not know\n{}", self.spu_describe(n))),
        };
        if code < 64 || code == 128 {
            self.spus.workers[n].inward.push_back(went as u32);
        }
        Ok(())
    }

    /// A transfer between a thread's memory and the process's, done at once.
    fn spu_transfer(&mut self, n: usize, command: u32) -> Result<(), String> {
        let worker = &mut self.spus.workers[n];
        let [own, _, there, size, _] = worker.transfer;
        let own = own as usize & (STORE - 1);
        let line = (own & !(LINE - 1), there & !(LINE as u32 - 1));
        let moved = |store: &mut [u8], memory: &mut super::memory::Memory, out: bool, own: usize, there: u32, size: usize| {
            let own = own & (STORE - 1);
            let size = size.min(STORE - own);
            if out { memory.write(there, &store[own..own + size]) } else { memory.read(there, &mut store[own..own + size]) }
        };
        let done = match command & 0xff {
            // One stretch, out or in; the low bits only say when, which here is now.
            0x20..=0x23 | 0x28..=0x2b | 0x30..=0x33 | 0x38..=0x3b => {
                moved(&mut worker.spu.store, &mut self.memory, true, own, there, size as usize)
            }
            0x40..=0x43 | 0x48..=0x4b => moved(&mut worker.spu.store, &mut self.memory, false, own, there, size as usize),
            // A list of stretches, which is in the thread's own memory: each a size and an address.
            0x24..=0x27 | 0x2c..=0x2f | 0x34..=0x37 | 0x44..=0x47 | 0x4c..=0x4f => {
                let (out, mut own, mut all) = (command & 0x40 == 0, own, true);
                for element in 0..size as usize / 8 {
                    let at = (there as usize + element * 8) & (STORE - 8);
                    let each = usize::from(u16::from_be_bytes([worker.spu.store[at + 2], worker.spu.store[at + 3]]) & 0x7fff);
                    let to = u32::from_be_bytes([
                        worker.spu.store[at + 4],
                        worker.spu.store[at + 5],
                        worker.spu.store[at + 6],
                        worker.spu.store[at + 7],
                    ]);
                    if each != 0 {
                        all &= moved(&mut worker.spu.store, &mut self.memory, out, own | (to as usize & 0xf), to, each);
                    }
                    own += each.max(16);
                }
                all
            }
            // A line read to be written back if nobody wrote it since, and that write.
            0xd0 => {
                let read = moved(&mut worker.spu.store, &mut self.memory, false, line.0, line.1, LINE);
                worker.held = Some((line.1, worker.spu.store[line.0..line.0 + LINE].to_vec()));
                worker.answer = Some(4);
                read
            }
            0xb4 => {
                let mut now = [0; LINE];
                let same = worker.held.take().is_some_and(|(at, then)| at == line.1 && self.memory.read(at, &mut now) && then == now);
                worker.answer = Some(u32::from(!same));
                !same || moved(&mut worker.spu.store, &mut self.memory, true, line.0, line.1, LINE)
            }
            0xb0 | 0xb8 => {
                if command & 0xff == 0xb0 {
                    worker.answer = Some(2);
                }
                moved(&mut worker.spu.store, &mut self.memory, true, line.0, line.1, LINE)
            }
            // A signal to another thread's, and the orders of transfers, which are all in order.
            0xa0..=0xa3 | 0xc0 | 0xc8 | 0xcc => true,
            _ => return Err(format!("a transfer of kind {command:#x}, which this kernel does not have\n{}", self.spu_describe(n))),
        };
        if done {
            Ok(())
        } else {
            Err(format!("a transfer of kind {command:#x} at {there:#x} of the process, where nothing is mapped\n{}", self.spu_describe(n)))
        }
    }
}
