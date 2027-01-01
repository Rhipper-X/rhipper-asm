//! Boots a PSP's firmware on the whole machine and says how far it got.
//!
//! `psp_boot FOLDER MILLIONS`: the folder a firmware was unpacked into, and how many million
//! cycles to run, 222 of them a second. `PSP_TRACE=N` prints the last N jumps before it stops; `PSP_STOP=ADDRESS`
//! stops there, `PSP_LIST` names another start-up list. `PSP_BREAK=A,B` prints the registers each
//! time one of the addresses is run, `PSP_WATCH=A` who changes the word there. `PSP_SHOTS=FOLDER`
//! keeps the display's picture there each second, as PNG files. `PSP_SAID=A` prints what a printing
//! routine of the kernel at the address is given. `PSP_KEYS=300:circle,310:,400:up+l` holds buttons
//! from a picture on, `PSP_EVERY=N` keeps every Nth picture, `PSP_SOUND=FILE` keeps the sound as a
//! WAV file, `PSP_DRAWN=N` prints what the picture N draws, and `PSP_FLASH=FILE` the flash, whose
//! settings the next run then has, with what the battery keeps beside it in the same name with `.battery`.
//! `PSP_STICK=FILE` puts a memory stick in, a new one of 64 MB when there is no such file, with the
//! files of `PSP_STICK_FILES=FOLDER` on it. `PSP_PAGES=1` prints the runs of flash pages read, and who
//! asked. `PSP_WORDS=ADDRESS,COUNT` prints the words of memory there when it stops.

use std::collections::VecDeque;
use std::path::Path;

use ra_asm_platform::host::Frame;
use ra_asm_platform::psp::machine::Machine;
use ra_asm_platform::psp::{console, stick, syscon};
use ra_asm_platform::{png, psp};

/// Writes the display's picture into a folder.
fn shoot(machine: &Machine, folder: &Path) {
    if let Some(pixels) = machine.hardware.picture() {
        let turned = |pixel: u32| pixel >> 16 & 0xff | pixel & 0xff00 | (pixel & 0xff) << 16;
        let frame = Frame { width: psp::WIDTH, height: psp::HEIGHT, pixels: pixels.into_iter().map(turned).collect() };
        std::fs::write(folder.join(format!("{:04}.png", machine.hardware.blanks)), png::encode(&frame)).expect("the picture is written");
    }
}

/// A WAV file of the sound.
fn wave(heard: &[[i16; 2]], rate: u32) -> Vec<u8> {
    let size = heard.len() as u32 * 4;
    let mut out = Vec::with_capacity(size as usize + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(size + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    for word in [16, 2 << 16 | 1, rate, rate * 4, 16 << 16 | 4] {
        out.extend_from_slice(&u32::to_le_bytes(word));
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    heard.iter().flatten().for_each(|sample| out.extend_from_slice(&sample.to_le_bytes()));
    out
}

/// The text of a printing routine's call: its format in `a0`, what it prints in the registers after.
fn told(machine: &mut Machine) -> String {
    let hardware = &mut machine.hardware;
    let mut text = |at: u32| -> String {
        (at..at + 200).map(|at| (hardware.peek(at & !3) >> (8 * (at & 3))) as u8 as char).take_while(|c| *c != '\0').collect()
    };
    let mut given = 5;
    let mut out = String::new();
    let format = text(machine.core.r[4]);
    let mut letters = format.chars();
    while let Some(letter) = letters.next() {
        if letter != '%' {
            out.push(letter);
            continue;
        }
        let kind = letters.by_ref().find(|c| c.is_ascii_alphabetic() || *c == '%');
        let value = if given < 12 { machine.core.r[given] } else { 0 };
        given += 1;
        match kind {
            Some('s') => out.push_str(&text(value)),
            Some('d' | 'i') => out.push_str(&value.cast_signed().to_string()),
            Some('c') => out.push(value as u8 as char),
            _ => out.push_str(&format!("{value:x}")),
        }
    }
    out
}

fn main() {
    let mut args = std::env::args().skip(1);
    let folder = std::path::PathBuf::from(args.next().expect("a firmware's folder"));
    let millions: u64 = args.next().and_then(|n| n.parse().ok()).unwrap_or(100);
    let number = |name: &str| std::env::var(name).ok().and_then(|text| u32::from_str_radix(text.trim_start_matches("0x"), 16).ok());
    let all = console::flash(&folder).expect("the firmware's files");
    let (stage, list) = console::start_up(&folder).expect("the start-up program");
    let list = std::env::var("PSP_LIST").unwrap_or_else(|_| list.to_owned());
    let mut machine = Machine::new(&stage, &all, &list).expect("the flash is made");
    let trace = std::env::var("PSP_TRACE").ok().and_then(|n| n.parse().ok()).unwrap_or(0);
    let stop = number("PSP_STOP");
    let watch = number("PSP_WATCH");
    let breaks: Vec<u32> = std::env::var("PSP_BREAK")
        .map(|list| list.split(',').filter_map(|at| u32::from_str_radix(at, 16).ok()).collect())
        .unwrap_or_default();
    let printer = std::env::var("PSP_SAID").ok().and_then(|at| u32::from_str_radix(&at, 16).ok());
    let shots = std::env::var_os("PSP_SHOTS").map(std::path::PathBuf::from);
    let every: u64 = std::env::var("PSP_EVERY").ok().and_then(|n| n.parse().ok()).unwrap_or(60);
    let mut next_shot = every;
    let mut keys: VecDeque<(u64, u32)> = std::env::var("PSP_KEYS")
        .map(|list| {
            list.split(',')
                .filter_map(|key| key.split_once(':'))
                .filter_map(|(at, names)| Some((at.parse().ok()?, syscon::named(names))))
                .collect()
        })
        .unwrap_or_default();
    let mut drawn: Option<u64> = std::env::var("PSP_DRAWN").ok().and_then(|n| n.parse().ok());
    let flash = std::env::var_os("PSP_FLASH");
    let card = std::env::var_os("PSP_STICK");
    if let Some(path) = &card {
        let image = std::fs::read(path).unwrap_or_else(|_| {
            let on_it = std::env::var_os("PSP_STICK_FILES")
                .map(|folder| console::files(Path::new(&folder), 0).expect("the stick's files"))
                .unwrap_or_default();
            stick::formatted(64, on_it.iter().map(|(_, path, bytes)| (path.as_str(), bytes.as_slice()))).expect("the stick is made")
        });
        machine.insert(image);
    }
    let battery = flash.as_ref().map(|path| Path::new(path).with_extension("battery"));
    if let Some(kept) = battery.as_ref().and_then(|path| std::fs::read(path).ok()) {
        // The clock went on while the console was off.
        let since = battery.as_ref().and_then(|path| path.metadata().ok()?.modified().ok()?.elapsed().ok());
        let kept = kept.as_slice().try_into().expect("what the battery kept is whole");
        machine.hardware.syscon.restore(kept, since.map_or(0, |time| time.as_secs() as u32));
    }
    if let Some(image) = flash.as_ref().and_then(|path| std::fs::read(path).ok()) {
        assert!(machine.hardware.nand.restore(&image), "the kept flash is of another chip");
    }
    let mut shown = 0;
    let mut jumps = VecDeque::new();
    let start = std::time::Instant::now();
    let mut said = 0;
    let mut why = "ran its time";
    let paged = std::env::var_os("PSP_PAGES").is_some();
    let (mut reads, mut run) = (0, (0, 0));
    while machine.hardware.cycles < millions * 1_000_000 {
        let before = machine.core.pc;
        if printer == Some(before) {
            let line = told(&mut machine);
            println!("{:5} {}", machine.hardware.blanks, line.trim_end());
        }
        if breaks.contains(&before) && shown < 200 {
            shown += 1;
            let r = &machine.core.r;
            println!(
                "at {before:08x} ra {:08x} v {:08x} {:08x} a {:08x?} s {:08x?} sp {:08x}",
                r[31],
                r[2],
                r[3],
                &r[4..8],
                &r[16..24],
                r[29]
            );
        }
        let watched = watch.map(|at| machine.hardware.peek(at));
        machine.step();
        if let (Some(old), Some(at)) = (watched, watch) {
            let new = machine.hardware.peek(at);
            if new != old {
                println!("{at:08x}: {old:08x} -> {new:08x} by {before:08x} ra {:08x}", machine.core.r[31]);
            }
        }
        if paged && machine.hardware.nand.reads != reads {
            reads = machine.hardware.nand.reads;
            let page = machine.hardware.nand.load(0x20) >> 10;
            if page == run.1 {
                run.1 += 1;
            } else {
                println!("pages {:x} to {:x}, then by {before:08x} ra {:08x}", run.0, run.1, machine.core.r[31]);
                run = (page, page + 1);
            }
        }
        let core = &machine.core;
        if trace > 0 && core.pc.wrapping_sub(before) > 8 {
            jumps.push_back((before, core.pc, core.r[4], core.r[2]));
            if jumps.len() > trace {
                jumps.pop_front();
            }
        }
        if machine.hardware.text.len() > said && machine.hardware.text.ends_with(b"\n") {
            print!("{}", String::from_utf8_lossy(&machine.hardware.text[said..]).replace('\r', ""));
            said = machine.hardware.text.len();
        }
        if machine.hardware.blanks >= next_shot {
            next_shot += every;
            if let Some(folder) = &shots {
                shoot(&machine, folder);
            }
        }
        if drawn == Some(machine.hardware.blanks) && machine.hardware.ge.told.is_none() {
            machine.hardware.ge.told = Some(Vec::new());
        } else if drawn.is_some_and(|n| machine.hardware.blanks > n + 1) {
            drawn = None;
            machine.hardware.ge.told.take().into_iter().flatten().for_each(|line| println!("ge {line}"));
        }
        while let Some((_, down)) = keys.pop_front_if(|(at, _)| *at <= machine.hardware.blanks) {
            machine.hardware.syscon.down = down;
        }
        let core = &machine.core;
        if core.unknown.is_some() {
            why = "met an instruction that is not modelled";
            break;
        }
        if stop == Some(core.pc) {
            why = "got to the address";
            break;
        }
        if (core.pc == before && !core.halted)
            || (core.steps & 0xfff == 0 && !core.halted && (core.cop0[12] & 1 == 0 || core.gate == 0) && core.idles(&mut machine.hardware))
        {
            why = "is in a loop of nothing with interrupts off";
            break;
        }
    }
    println!("{}", String::from_utf8_lossy(&machine.hardware.text[said..]));
    if paged {
        println!("pages {:x} to {:x}, the last", run.0, run.1);
    }
    if let Some((at, words)) = std::env::var("PSP_WORDS").ok().as_deref().and_then(|text| text.split_once(',')) {
        let at = u32::from_str_radix(at, 16).expect("PSP_WORDS=ADDRESS,COUNT");
        for n in 0..words.parse::<u32>().expect("PSP_WORDS=ADDRESS,COUNT") {
            println!("word {:08x} {:08x}", at + 4 * n, machine.hardware.peek(at + 4 * n));
        }
    }
    let core = &machine.core;
    println!(
        "{why}: {} million cycles, {} million steps in {:.1} s",
        machine.hardware.cycles / 1_000_000,
        core.steps / 1_000_000,
        start.elapsed().as_secs_f64()
    );
    println!(
        "pc {:08x} epc {:08x} status {:08x} cause {:08x} bad {:08x} vector {:08x} gate {}",
        core.pc, core.cop0[14], core.cop0[12], core.cop0[13], core.cop0[8], core.cop0[25], core.gate
    );
    if let Some((at, word)) = core.unknown {
        println!("unknown {word:08x} at {at:08x}");
    }
    for row in core.r.chunks(8) {
        println!("{}", row.iter().map(|r| format!("{r:08x}")).collect::<Vec<_>>().join(" "));
    }
    println!("picture: {:x?}", machine.hardware.copier.picture);
    println!("flash: {} pages read, {} written", machine.hardware.nand.reads, machine.hardware.nand.writes);
    if let Some(path) = card {
        std::fs::write(path, machine.hardware.stick.image()).expect("the stick is kept");
    }
    println!(
        "stick: {} pages read, {} written, commands {:x?}",
        machine.hardware.stick.reads, machine.hardware.stick.writes, machine.hardware.stick.met
    );
    if let Some(path) = battery {
        std::fs::write(path, machine.hardware.syscon.kept()).expect("what the battery keeps is kept");
    }
    if let Some(path) = flash {
        std::fs::write(path, machine.hardware.nand.image()).expect("the flash is kept");
    }
    if let Some(path) = std::env::var_os("PSP_SOUND") {
        std::fs::write(path, wave(&machine.hardware.sound.heard, machine.hardware.sound.rate())).expect("the sound is kept");
    }
    let loudest = machine.hardware.sound.heard.iter().flatten().map(|sample| sample.unsigned_abs()).max();
    println!(
        "sound: {} samples, the loudest {loudest:?}; switched off {}",
        machine.hardware.sound.heard.len(),
        machine.hardware.syscon.off
    );
    println!("drawn: {} drawings, {} pixels; {} blanks", machine.hardware.ge.drawn, machine.hardware.ge.painted, machine.hardware.blanks);
    for (command, (times, handed)) in &machine.hardware.asked {
        println!("media processor: {command:x} asked {times} times, {handed:x?}");
    }
    for (from, to, a0, v0) in jumps {
        println!("{from:08x} -> {to:08x}  a0 {a0:08x} v0 {v0:08x}");
    }
    for (name, list) in [("read", &machine.hardware.loads), ("written", &machine.hardware.stores)] {
        println!("-- {name}");
        for (at, touch) in list {
            println!("{at:08x} {:>8} times, first by {:08x}, {:08x}", touch.times, touch.by, touch.value);
        }
    }
    if let Some(path) = std::env::var_os("PSP_DUMP") {
        std::fs::write(&path, &machine.hardware.ram).expect("the memory is written");
        std::fs::write(Path::new(&path).with_extension("vram"), &machine.hardware.vram).expect("the video memory is written");
    }
}
