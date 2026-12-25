//! `ras shadow`: a console's program and the same program with functions rebuilt, on two machines
//! at the same time, and where the two part.
//!
//! Each machine tells its calls and returns ([`ra_asm_lift::run::shadow`]); here they are held
//! against each other. The two are never at the same cycle, so what waits for the time goes
//! round more often in one than in the other: a stretch that only one has and that repeats what
//! it did just before is passed over. What an interrupt's handler does comes at another place in
//! each and is held against the other's handlers alone.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::io::Read;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, sync_channel};

use anyhow::{Context, Result};
use ra_asm_lift::run::shadow::{Event, Listed, NO_PASS, NOBODY, ON_STACK, PASS, STANDS, STORED, Store, list};

pub(crate) struct Options {
    pub original: PathBuf,
    pub rebuilt: PathBuf,
    /// The list of the functions, and where the rebuilt ones are.
    pub functions: PathBuf,
    pub places: PathBuf,
    pub frames: u64,
    pub disc: Option<PathBuf>,
    pub pad: Vec<String>,
    /// The BIOS that loads the two, which are programs then and no ROMs.
    pub bios: Option<PathBuf>,
    /// The functions that read a clock, whose result is made the same.
    pub same: Vec<String>,
    /// How many differences of values to tell before it is enough.
    pub most: usize,
    /// Hold the RAM of the two against each other at this call or return.
    pub ram: Option<u64>,
    /// Hold all the RAM of the two against each other at every call of these functions, which the
    /// program's main loop calls once a round (by commas), instead of the calls.
    pub ram_each: Option<String>,
    /// Words of the RAM (hexadecimal addresses) whose every store is told with `ram_each`.
    pub watch: Vec<String>,
    /// Functions both call as a pass ends: `<pass>:<function>:<argument>`.
    pub call: Vec<String>,
    /// Where each of the two keeps its own memory cards.
    pub files: Option<PathBuf>,
    /// Where each of the two puts its frames as pictures.
    pub frame_dir: Option<PathBuf>,
}

/// How far ahead to look for where the two go on alike, and how many events have to agree there.
const AHEAD: usize = 3000;
const AGREE: usize = 24;
/// How far back a wait's round may have been before.
const BEHIND: usize = 400;
/// The most events in a round of a wait, and how many of them are no wait any more.
const ROUND: usize = 8;
const LONG_ROUND: usize = 64;
const ENDLESS: usize = 3_000_000;

struct Side {
    child: Child,
    events: Receiver<Event>,
    /// What came and was not compared yet: the program's own, and its handlers'.
    waiting: [VecDeque<Event>; 2],
    past: [VecDeque<Event>; 2],
    over: bool,
}

impl Side {
    fn start(options: &Options, rebuilt: bool) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).context("cannot listen for the machine")?;
        let port = listener.local_addr()?.port();
        let image = if rebuilt { &options.rebuilt } else { &options.original };
        let places = if rebuilt { options.places.display().to_string() } else { String::new() };
        let mut command = Command::new(std::env::current_exe()?);
        command.arg("run").arg(options.bios.as_ref().unwrap_or(image)).args([
            "--quiet",
            "--headless",
            "--frames",
            &options.frames.to_string(),
        ]);
        if let Some(disc) = &options.disc {
            command.arg("--disc").arg(disc);
        }
        if options.bios.is_some() {
            let bytes = std::fs::read(image).with_context(|| format!("cannot read {}", image.display()))?;
            ra_asm_format::psx::PsxExe::parse(&bytes).ok().with_context(|| format!("{} is no program a BIOS loads", image.display()))?;
            anyhow::ensure!(options.disc.is_some(), "the BIOS loads the program from its disc: --disc says which");
            command.env("RA_SHADOW_FROM", std::fs::canonicalize(image)?);
        }
        for pad in &options.pad {
            command.args(["--pad", pad]);
        }
        if let Some(dir) = &options.files {
            let dir = dir.join(if rebuilt { "rebuilt" } else { "original" });
            std::fs::create_dir_all(&dir)?;
            command.arg("--files").arg(dir);
        }
        if let Some(dir) = &options.frame_dir {
            let dir = dir.join(if rebuilt { "rebuilt" } else { "original" });
            std::fs::create_dir_all(&dir)?;
            command.arg("--frame-dir").arg(dir);
        }
        if let Some(name) = &options.ram_each {
            command
                .env("RA_SHADOW_RAM", name)
                .env("RA_SHADOW_WATCH", options.watch.join(","))
                .env("RA_SHADOW_CALL", options.call.join(","));
        }
        let keep = options.ram.map(|n| format!("|{n}|{}", ram_file(rebuilt).display())).unwrap_or_default();
        command.env("RA_SHADOW", format!("{port}|{}|{places}|{}{keep}", options.functions.display(), options.same.join(",")));
        let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
        listener.set_nonblocking(true)?;
        let started = std::time::Instant::now();
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(_) if child.try_wait()?.is_some() || started.elapsed().as_secs() > 60 => {
                    let _ = child.kill();
                    anyhow::bail!("the machine of {} never started", image.display());
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        };
        stream.set_nonblocking(false)?;
        let (send, events) = sync_channel(1 << 16);
        std::thread::spawn(move || {
            let mut stream = std::io::BufReader::with_capacity(1 << 16, &mut stream);
            let mut bytes = [0; Event::SIZE];
            let mut stores = Vec::new();
            while stream.read_exact(&mut bytes).is_ok() {
                stores.resize(Event::follow(&bytes), 0);
                let mut event = Event::of(&bytes);
                if stream.read_exact(&mut stores).is_err() {
                    break;
                }
                event.take(&stores);
                if send.send(event).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, events, waiting: Default::default(), past: Default::default(), over: false })
    }

    /// Whether there are `count` events of `stream` to look at.
    fn fill(&mut self, stream: usize, count: usize) -> bool {
        while self.waiting[stream].len() < count && !self.over {
            match self.events.recv() {
                Ok(event) => self.waiting[usize::from(event.interrupt)].push_back(event),
                Err(_) => self.over = true,
            }
        }
        self.waiting[stream].len() >= count
    }

    fn take(&mut self, stream: usize, count: usize) {
        for _ in 0..count {
            let Some(event) = self.waiting[stream].pop_front() else { return };
            let past = &mut self.past[stream];
            past.push_back(event);
            // A round of a wait is kept once.
            let end = past.len();
            let round = (1..=LONG_ROUND.min(end / 2)).find(|&n| (1..=n).all(|k| again(&past[end - k], &past[end - n - k])));
            if let Some(n) = round {
                past.truncate(end - n);
            }
            if past.len() > BEHIND {
                past.pop_front();
            }
        }
    }

    /// Passes over the rounds of a wait the events stand in, and gives how many events they were.
    /// One that never ends leaves the rest to be told.
    fn wait_out(&mut self, stream: usize) -> usize {
        let mut passed = 0;
        // A round of several calls: the events before, once more and in their order.
        self.fill(stream, LONG_ROUND);
        let behind = self.past[stream].len();
        let round = (1..=LONG_ROUND.min(behind).min(self.waiting[stream].len()))
            .find(|&n| (0..n).all(|k| again(&self.past[stream][behind - n + k], &self.waiting[stream][k])));
        if let Some(n) = round {
            // A clock goes on from round to round.
            let mut last: Vec<Event> = self.past[stream].iter().skip(behind - n).cloned().collect();
            while passed < ENDLESS && self.fill(stream, n) && (0..n).all(|k| again(&last[k], &self.waiting[stream][k])) {
                last = self.waiting[stream].drain(..n).collect();
                passed += n;
            }
            return if passed >= ENDLESS { 0 } else { passed };
        }
        while passed < ENDLESS && self.fill(stream, 1) {
            let event = self.waiting[stream][0].clone();

            if !self.past[stream].iter().rev().take(ROUND).any(|k| again(k, &event)) {
                break;
            }
            self.waiting[stream].pop_front();
            passed += 1;
        }
        if passed == ENDLESS { 0 } else { passed }
    }

    /// Whether the next `count` events only repeat what was before them.
    fn repeats(&self, stream: usize, count: usize) -> bool {
        let known: HashSet<(bool, u16)> = self.past[stream].iter().map(|e| (e.returns, e.function)).collect();
        self.waiting[stream].iter().take(count).all(|e| known.contains(&(e.returns, e.function)))
    }
}

impl Side {
    /// Whether the next `count` events are calls with all that is in them, one after another.
    fn whole_calls(&self, stream: usize, count: usize) -> bool {
        let events = &self.waiting[stream];
        let depth = events[0].depth;
        let mut open = None;
        for event in events.iter().take(count) {
            match open {
                None if !event.returns && event.depth == depth => open = Some(event.function),
                Some(function) if event.returns && event.depth == depth && event.function == function => open = None,
                Some(_) if event.depth > depth => {}
                _ => return false,
            }
        }
        open.is_none()
    }
}

impl Drop for Side {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn ram_file(rebuilt: bool) -> PathBuf {
    std::env::temp_dir().join(format!("ras-shadow-{}-{}.ram", std::process::id(), u8::from(rebuilt)))
}

/// Tells where the RAM of the two is not the same, by stretches.
fn ram() -> Result<()> {
    let [a, b] = [false, true].map(|r| {
        let bytes = std::fs::read(ram_file(r));
        let _ = std::fs::remove_file(ram_file(r));
        bytes
    });
    let (Ok(a), Ok(b)) = (a, b) else { anyhow::bail!("the run did not come to that call") };
    let word = |r: &[u8], n: usize| u32::from_le_bytes([r[n], r[n + 1], r[n + 2], r[n + 3]]);
    let mut other = (0..a.len()).step_by(4).filter(|&n| word(&a, n) != word(&b, n)).peekable();
    while let Some(start) = other.next() {
        let mut end = start + 4;
        while let Some(n) = other.next_if(|&n| n < end + 32) {
            end = n + 4;
        }
        let few = |r: &[u8]| (start..end).step_by(4).take(5).map(|n| format!("{:08x}", word(r, n))).collect::<Vec<_>>().join(" ");
        println!("ram {:#x} ({} bytes): {} | {}", 0x8000_0000 + start, end - start, few(&a), few(&b));
    }
    Ok(())
}

fn step(e: &Event) -> (bool, u16) {
    (e.returns, e.function)
}

/// Whether an event is another once more, as in the next round of a wait: what a clock gives may be
/// a little later.
fn again(a: &Event, b: &Event) -> bool {
    let later = a.returns && b.values[0].wrapping_sub(a.values[0]) <= 2;
    step(a) == step(b) && (a.values == b.values || later) && a.depth == b.depth
}

/// Whether a value is as good as the other: the same, or a place on a stack in both, where a
/// function's locals are laid out otherwise.
fn alike(a: &Event, b: &Event, n: usize) -> bool {
    let near = |value: u32, sp: u32| (value & 0x1fff_ffff).wrapping_sub(sp & 0x1fff_ffff).wrapping_add(0x1000) < 0x3000;
    a.values[n] == b.values[n] || near(a.values[n], a.sp) && near(b.values[n], b.sp)
}

/// The first store of the two that is not the same: what each has there.
fn other_store(a: &Event, b: &Event) -> Option<(Option<Store>, Option<Store>)> {
    let near = |value: u32, sp: u32| (value & 0x1fff_ffff).wrapping_sub(sp & 0x1fff_ffff).wrapping_add(0x1000) < 0x5000;
    let same = |x: &Store, y: &Store| x.at == y.at && (x.value == y.value || near(x.value, a.sp) && near(y.value, b.sp));
    let count = a.stores.len().max(b.stores.len());
    (0..count).map(|n| (a.stores.get(n), b.stores.get(n))).find_map(|(x, y)| match (x, y) {
        (Some(x), Some(y)) if same(x, y) => None,
        _ => Some((x.copied(), y.copied())),
    })
}

fn say_store(store: Option<Store>) -> String {
    let Some(s) = store else { return "nothing more".to_owned() };
    format!("{:#x} into {} byte(s) at {:#x} (by {:#x})", s.value, 1 << (s.at >> 29), s.at & 0x1fff_ffff, s.pc)
}

fn say(event: &Event, listed: &[Listed]) -> String {
    let f = &listed[usize::from(event.function)];
    let indent = "  ".repeat(event.depth.min(12) as usize);
    if event.returns {
        let value = if f.returns { format!(" = {:#x}", event.values[0]) } else { String::new() };
        return format!("{indent}{} returns{value}", f.name);
    }
    let args = match f.params {
        Some(n) => event.values.iter().take(n).map(|v| format!("{v:#x}")).collect::<Vec<_>>().join(", "),
        None => "?".to_owned(),
    };
    format!("{indent}{}({args})  from {:#x}", f.name, event.from.wrapping_sub(8))
}

/// The functions of one of the two by where their code starts.
fn starts(options: &Options, listed: &[Listed], rebuilt: bool) -> Result<BTreeMap<u32, String>> {
    let mut starts: BTreeMap<u32, String> = listed.iter().map(|f| (f.address & 0x1fff_ffff, f.name.clone())).collect();
    if rebuilt {
        let places = std::fs::read_to_string(&options.places).with_context(|| format!("cannot read {}", options.places.display()))?;
        let places: Vec<(&str, u32)> = places
            .lines()
            .filter_map(|line| line.split_once(' '))
            .filter_map(|(name, at)| Some((name, u32::from_str_radix(at.trim().trim_start_matches("0x"), 16).ok()?)))
            .collect();
        starts.retain(|_, name| !places.iter().any(|(placed, _)| placed == name));
        starts.extend(places.iter().map(|&(name, at)| (at & 0x1fff_ffff, name.to_owned())));
    }
    Ok(starts)
}

/// Holds the RAM of the two against each other at each pass of the main loop: tells the words that
/// come to differ, by the function that stored them last, each pair of functions once.
fn rams(sides: &mut [Side; 2], options: &Options, listed: &[Listed], text: &str) -> Result<bool> {
    let starts = [starts(options, listed, false)?, starts(options, listed, true)?];
    let who = |side: usize, pc: u32| {
        let at = pc & 0x1fff_ffff;
        let name = starts[side].range(..=at).next_back().map_or("?", |(_, name)| name);
        match pc {
            0 => "a device".to_owned(),
            _ if at < 0x1_0000 => format!("the kernel at {pc:#x}"),
            _ => format!("{name} at {pc:#x}"),
        }
    };
    // The code itself is another in the two, and so is what holds the address of some.
    let extent = |line: &str| {
        let mut words = line.split_whitespace();
        let at = u32::from_str_radix(words.next()?.trim_start_matches("0x"), 16).ok()? & 0x1fff_ffff;
        Some((at, at + words.next()?.parse::<u32>().ok()?))
    };
    let code = text.lines().filter_map(extent).fold((u32::MAX, 0), |(low, high), (a, b)| (low.min(a), high.max(b)));
    let in_code = |value: u32| value & 3 == 0 && value >> 28 == 8 && (code.0..code.1).contains(&(value & 0x1fff_ffff));
    // Where a function starts, now or in the program as it was; an address inside one is no matter.
    let function = |side: usize, at: u32| starts[side].get(&(at & 0x1fff_ffff)).or_else(|| starts[0].get(&(at & 0x1fff_ffff)));
    let mut words = [vec![0u32; 0x8_0000], vec![0u32; 0x8_0000]];
    let mut writers = [vec![0u32; 0x8_0000], vec![0u32; 0x8_0000]];
    let mut other = vec![false; 0x8_0000];
    let mut told: HashSet<(String, String)> = HashSet::new();
    let mut stood = [0; 2];
    let mut pass = 0;
    let mut alike = true;
    loop {
        let mut sp = [0u32; 2];
        let mut ended = [false; 2];
        let mut of = [0u16; 2];
        for (n, side) in sides.iter_mut().enumerate() {
            loop {
                let Ok(event) = side.events.recv() else {
                    ended[n] = true;
                    break;
                };
                if event.mark == STORED {
                    let within = event.values[3..].iter().filter_map(|&f| listed.get(f as usize)).map(|f| f.name.as_str());
                    println!(
                        "after pass {pass}: the {} one stores {:#x} at {:#x}: {}, in {}{}",
                        ["original", "rebuilt"][n],
                        event.values[1],
                        event.values[0],
                        who(n, event.values[2]),
                        if event.interrupt { "a handler, " } else { "" },
                        within.collect::<Vec<_>>().join(" < ")
                    );
                }
                if event.mark == STANDS {
                    stood[n] += 1;
                    let (code, pc) = (event.values[0], event.values[1]);
                    if stood[n] <= 6 {
                        let within = event.values[2..].iter().filter_map(|&f| listed.get(f as usize)).map(|f| f.name.as_str());
                        let what = if code == NO_PASS { "makes no more passes".to_owned() } else { format!("took the exception {code}") };
                        println!(
                            "after pass {pass}: the {} one {what}: {}, in {}",
                            ["original", "rebuilt"][n],
                            who(n, pc),
                            within.collect::<Vec<_>>().join(" < ")
                        );
                    }
                }
                if event.mark != PASS {
                    continue;
                }
                for s in &event.stores {
                    let at = (s.at / 4) as usize;
                    (words[n][at], writers[n][at]) = (s.value, s.pc);
                }
                sp[n] = event.sp & 0x1f_ffff;
                of[n] = event.function;
                if event.values[1] != 0 {
                    break;
                }
            }
        }
        if ended[0] || ended[1] {
            println!("{pass} passes; the {} ended first", if ended[1] { "rebuilt one" } else { "original" });
            return Ok(alike);
        }
        pass += 1;
        if of[0] != of[1] {
            let name = |n: usize| &listed[usize::from(of[n])].name;
            println!("pass {pass}: the original comes to {}, and the rebuilt one to {}", name(0), name(1));
            return Ok(false);
        }
        // Not the kernel's, and not what is on the stack.
        let stack = sp[0].min(sp[1]).max(0x1_0000) / 4;
        let mut groups: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
        for at in 0x4000..stack as usize {
            let (a, b) = (words[0][at], words[1][at]);
            let differs = a != b
                && ![writers[0][at], writers[1][at]].contains(&ON_STACK)
                && !(code.0..code.1).contains(&(4 * at as u32))
                && !(in_code(a) && in_code(b) && function(0, a) == function(1, b));
            if differs && !other[at] {
                groups.entry((who(0, writers[0][at]), who(1, writers[1][at]))).or_default().push(at);
            }
            other[at] = differs;
        }
        let count = other.iter().filter(|&&o| o).count();
        for ((a, b), places) in groups {
            if !told.insert((a.clone(), b.clone())) {
                continue;
            }
            alike = false;
            let some: Vec<String> = places
                .iter()
                .take(4)
                .map(|&at| format!("{:#x}: {:#x} | {:#x}", 0x8000_0000 + 4 * at, words[0][at], words[1][at]))
                .collect();
            println!(
                "pass {pass} ({}): {} of {count} words, by {a} | {b}:  {}",
                listed[usize::from(of[0])].name,
                places.len(),
                some.join(",  ")
            );
        }
        if told.len() >= options.most {
            println!("that is enough of them");
            return Ok(false);
        }
    }
}

/// Runs the two and tells where they part; gives whether they never did.
pub(crate) fn shadow(options: &Options) -> Result<bool> {
    let text = std::fs::read_to_string(&options.functions).with_context(|| format!("cannot read {}", options.functions.display()))?;
    let listed = list(&text);
    let (one, two) = std::thread::scope(|s| {
        let one = s.spawn(|| Side::start(options, false));
        let two = Side::start(options, true);
        (one.join(), two)
    });
    let mut sides = [one.map_err(|_| anyhow::anyhow!("the first machine's start failed"))??, two?];
    if options.ram_each.is_some() {
        return rams(&mut sides, options, &listed, &text);
    }
    let mut compared = [0u64; 2];
    let mut waits = 0u64;
    let mut told: HashSet<(bool, u16, usize)> = HashSet::new();
    let mut parted = [false; 2];
    // The calls only one of the two made, and how many there were.
    let mut more: HashSet<(bool, u16)> = HashSet::new();
    let mut extras = 0u64;
    // Whether the event before was the same in both: what was stored since is the same function's.
    let mut beside = [false; 2];
    let mut wrong: HashSet<(u16, u32)> = HashSet::new();
    let mut stream = 0;
    loop {
        // The program's own events mostly; a handler's as they are there in both.
        if !parted[1] && sides.iter().all(|s| s.waiting[1].len() > AHEAD + AGREE) {
            stream = 1;
        } else if !parted[0] {
            stream = 0;
        }
        let [a, b] = &mut sides;
        if options.ram.is_some_and(|n| compared[0] > n) {
            ram()?;
            return Ok(false);
        }
        if !a.fill(stream, 1) || !b.fill(stream, 1) {
            break;
        }
        let (x, y) = (a.waiting[stream][0].clone(), b.waiting[stream][0].clone());
        if step(&x) == step(&y) {
            let kept = x.writer != NOBODY && listed[usize::from(x.writer)].kept;
            if std::mem::replace(&mut beside[stream], true)
                && x.writer == y.writer
                && !kept
                && let Some((s, t)) = other_store(&x, &y)
                && wrong.insert((x.writer, s.or(t).map_or(0, |s| s.at)))
            {
                let who = listed.get(usize::from(x.writer)).map_or("no function of the list", |f| f.name.as_str());
                let whose = if stream == 1 { " (in a handler)" } else { "" };
                println!("event {}: {who}{whose} stores {}, and {} in the rebuilt one", compared[stream], say_store(s), say_store(t));
                for event in a.past[stream].iter().rev().take(8).collect::<Vec<_>>().into_iter().rev() {
                    println!("    {}", say(event, &listed));
                }
                if wrong.len() >= options.most {
                    println!("that is enough of them");
                    return Ok(false);
                }
            }
            let f = &listed[usize::from(x.function)];
            let count = if x.returns { usize::from(f.returns) } else { f.params.unwrap_or(0).min(8) };
            for n in (0..count).filter(|&n| !alike(&x, &y, n)) {
                if !told.insert((x.returns, x.function, n)) {
                    continue;
                }
                let what = if x.returns { "result".to_owned() } else { format!("argument {}", n + 1) };
                let whose = if stream == 1 { " (in a handler)" } else { "" };
                println!(
                    "event {}: {what} of {} is {:#x}, and {:#x} in the rebuilt one{whose}; called from {:#x} and {:#x}",
                    compared[stream], f.name, x.values[n], y.values[n], x.from, y.from
                );
                if told.len() == 1 {
                    for event in a.past[stream].iter().rev().take(12).collect::<Vec<_>>().into_iter().rev() {
                        println!("    {}", say(event, &listed));
                    }
                    println!("  > {}\n  > {}", say(&x, &listed), say(&y, &listed));
                }
            }
            if told.len() >= options.most {
                println!("that is enough of them");
                return Ok(false);
            }
            a.take(stream, 1);
            b.take(stream, 1);
            compared[stream] += 1;
            continue;
        }
        beside[stream] = false;
        // One waited longer than the other, or they have parted.
        if a.wait_out(stream) + b.wait_out(stream) != 0 {
            waits += 1;
            continue;
        }
        a.fill(stream, AHEAD + AGREE);
        b.fill(stream, AHEAD + AGREE);
        let steps = |s: &Side| s.waiting[stream].iter().map(step).collect::<Vec<_>>();
        let (p, q) = (steps(a), steps(b));
        let agree = |i: usize, j: usize| p.len() >= i + AGREE && q.len() >= j + AGREE && p[i..i + AGREE] == q[j..j + AGREE];
        // The end of a run cuts the other's short.
        if p.len() < AGREE || q.len() < AGREE {
            break;
        }
        let ahead = (1..AHEAD).find_map(|n| {
            if agree(n, 0) && a.repeats(stream, n) {
                return Some((n, 0));
            }
            if agree(0, n) && b.repeats(stream, n) {
                return Some((0, n));
            }
            (n < 120)
                .then(|| (1..n).find(|&m| agree(n - m, m) && a.repeats(stream, n - m) && b.repeats(stream, m)).map(|m| (n - m, m)))
                .flatten()
        });
        if let Some((i, j)) = ahead {
            a.take(stream, i);
            b.take(stream, j);
            waits += 1;
            continue;
        }
        // One asked once more, as a clock or a device answered otherwise: a call only it makes, and
        // both go on alike after it.
        let extra = (2..=LONG_ROUND).find_map(|n| {
            (agree(n, 0) && a.whole_calls(stream, n))
                .then_some((false, n))
                .or_else(|| (agree(0, n) && b.whole_calls(stream, n)).then_some((true, n)))
        });
        if let Some((rebuilt, n)) = extra {
            let side = if rebuilt { &mut *b } else { &mut *a };
            let first = side.waiting[stream][0].clone();
            if more.insert((rebuilt, first.function)) {
                let who = if rebuilt { "the rebuilt one" } else { "the original" };
                println!("event {}: only {who} calls {}", compared[stream], say(&first, &listed).trim_start());
            }
            side.take(stream, n);
            extras += 1;
            continue;
        }
        // Or while one asked once more, the other waited.
        let passes = |s: &Side, n: usize| n == 0 || s.repeats(stream, n) || s.whole_calls(stream, n);
        let both = (1..=LONG_ROUND).find_map(|m| {
            (1..AHEAD).find_map(|n| {
                let fits = |i: usize, j: usize| agree(i, j) && passes(a, i) && passes(b, j);
                fits(n, m).then_some((n, m)).or_else(|| fits(m, n).then_some((m, n)))
            })
        });
        if let Some((i, j)) = both {
            a.take(stream, i);
            b.take(stream, j);
            extras += 1;
            continue;
        }
        if a.over || b.over {
            break;
        }
        parted[stream] = true;
        println!("{} part after {} calls and returns alike:", if stream == 1 { "The handlers" } else { "The two" }, compared[stream]);
        for event in a.past[stream].iter().skip(a.past[stream].len().saturating_sub(60)) {
            println!("    {}", say(event, &listed));
        }
        for (name, side) in [("the original", &*a), ("the rebuilt one", &*b)] {
            println!("  {name} goes on:");
            for event in side.waiting[stream].iter().take(10) {
                println!("    {}", say(event, &listed));
            }
        }
        if stream == 0 {
            // Each goes on for itself, for its pictures.
            if options.frame_dir.is_some() {
                std::thread::scope(|s| {
                    for side in &mut sides {
                        s.spawn(move || while side.events.recv().is_ok() {});
                    }
                });
            }
            return Ok(false);
        }
    }
    for (name, side) in [("original", &sides[0]), ("rebuilt", &sides[1])] {
        let last = side.past[0].back().map_or_else(String::new, |e| say(e, &listed));
        let left = side.waiting[0].len();
        println!("the {name} one {} at:{last}, with {left} more to compare", if side.over { "ended" } else { "was left" });
        for event in side.past[0].iter().skip(side.past[0].len().saturating_sub(24)) {
            println!("  < {}", say(event, &listed));
        }
        for event in side.waiting[0].iter().take(24) {
            println!("    {}", say(event, &listed));
        }
    }
    println!(
        "{} calls and returns alike, and {} of the interrupts' handlers; {waits} waits of another length; {extras} calls by one alone; {} values and {} stores other",
        compared[0],
        compared[1],
        told.len(),
        wrong.len()
    );
    Ok(told.is_empty() && wrong.is_empty() && !parted[1])
}
