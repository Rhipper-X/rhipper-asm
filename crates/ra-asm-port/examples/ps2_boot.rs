//! Boots a PlayStation 2 ROM on the whole machine and says how far it got.
//!
//! `ps2_boot ROM FRAMES [PICTURE [EVERY]]`: the last two write a picture as a PPM every so many frames.
//! With `PS2_CODE` set to a folder the main processor's code is compiled into it; `PS2_DISC` is the
//! image of a disc to boot from.

use std::io::Write as _;

use ra_asm_platform::meter;
use ra_asm_platform::ps2::machine::Machine;

fn main() {
    let mut args = std::env::args().skip(1);
    let rom = std::fs::read(args.next().expect("a ROM")).expect("the ROM reads");
    let frames: u64 = args.next().and_then(|n| n.parse().ok()).unwrap_or(60);
    let picture = args.next();
    let every: u64 = args.next().and_then(|n| n.parse().ok()).unwrap_or(100);
    let start = std::time::Instant::now();
    meter::watch();
    let mut machine = Machine::new(rom);
    // PS2_RENDERER: `vulkan` has the host's graphics processor draw, PS2_SCALE times as fine.
    if std::env::var_os("PS2_RENDERER").is_some_and(|name| name == "vulkan") {
        let scale = std::env::var(ra_asm_platform::ps2::SCALE).ok().and_then(|scale| scale.parse().ok()).unwrap_or(1);
        println!("drawn by {}", machine.hardware.gs.accelerate(scale).expect("a graphics processor"));
    }
    // PS2_DISC: the image of the disc in the tray.
    if let Some(disc) = std::env::var_os("PS2_DISC") {
        machine.hardware.drivers.cdvd.insert(disc.as_ref()).expect("the disc opens");
    }
    // PS2_CARD: the file of the memory card in the first socket.
    if let Some(card) = std::env::var_os("PS2_CARD") {
        let card = ra_asm_platform::ps2::card::Card::open(card.as_ref()).expect("the memory card opens");
        machine.hardware.drivers.sio2.cards[0] = Some(card);
    }
    #[cfg(windows)]
    if let Some(dir) = std::env::var_os("PS2_CODE") {
        let [main, drivers] = ra_asm_port::ee::Beside::new(dir.as_ref()).expect("the compiler starts");
        machine.compile_with(Box::new(main));
        machine.compile_drivers_with(Box::new(drivers));
        machine.compile_programs_with(ra_asm_port::ee::vectors::Programs::both(dir.as_ref()).expect("the compiler starts"));
        // PS2_SHADOW: the vector units' programs run interpreted as well, and what differs is said.
        if std::env::var_os("PS2_SHADOW").is_some() {
            machine.shadow_programs();
        }
    }
    let mut seen_at = std::collections::HashMap::new();
    // PS2_PRESS: a pad, and what is held on it when: `frame:buttons` and so on, the buttons in
    // hexadecimal.
    let presses: Vec<(u64, u16)> = std::env::var("PS2_PRESS")
        .unwrap_or_default()
        .split(',')
        .filter_map(|press| {
            let (frame, buttons) = press.split_once(':')?;
            Some((frame.parse().ok()?, u16::from_str_radix(buttons, 16).ok()?))
        })
        .collect();
    if !presses.is_empty() {
        machine.hardware.drivers.sio2.pads[0] = Some(ra_asm_platform::ps2::sio2::Pad::default());
    }
    let (mut said, mut answered) = (0, 0);
    // PS2_SOUND: a WAV file for what was heard.
    let recording = std::env::var_os("PS2_SOUND");
    let mut sound = Vec::new();
    for frame in 1..=frames {
        if let Some(pad) = &mut machine.hardware.drivers.sio2.pads[0] {
            let held = presses.iter().filter(|(at, _)| (*at..at + 6).contains(&frame));
            pad.buttons = !held.fold(0, |all, (_, buttons)| all | buttons);
        }
        let before = machine.hardware.frames;
        while machine.hardware.frames == before {
            machine.turn();
            if frame + 60 > frames {
                *seen_at.entry((false, machine.ee.pc >> 6)).or_insert(0u32) += 1;
                *seen_at.entry((true, machine.iop.pc >> 6)).or_insert(0) += 1;
            }
        }
        let heard = std::mem::take(&mut machine.hardware.drivers.spu.out);
        if recording.is_some() {
            sound.extend(heard);
        }
        let screen = machine.hardware.gs.screen();
        meter::frame(std::time::Duration::from_micros(16_683), std::time::Duration::ZERO);
        let hardware = &machine.hardware;
        for (who, text, seen) in [("ee ", &hardware.text, &mut said), ("iop", &hardware.drivers.text, &mut answered)] {
            if text.len() > *seen {
                for line in String::from_utf8_lossy(&text[*seen..]).lines() {
                    println!("{frame:5} {who} {line}");
                }
                *seen = text.len();
            }
        }
        if let Some(name) = &picture
            && (frame % every == 0 || frame + 6 > frames)
        {
            write_picture(&format!("{name}{frame:05}.ppm"), &screen);
        }
        if frame % 50 == 0 || frame == frames || frame < 10 {
            println!(
                "{frame:5}     ee {:#010x}  iop {:#010x}  {:.1} s, {} M and {} M steps",
                machine.ee.pc,
                machine.iop.pc,
                start.elapsed().as_secs_f64(),
                machine.ee.steps / 1_000_000,
                machine.iop.steps / 1_000_000
            );
            let readings = meter::readings();
            let summary = meter::summary(&readings);
            println!("          {:.1} frames a second, {:.1} ms each", summary.rate, summary.took);
            for row in meter::shown().map(|console| (console.rows)(&readings)).unwrap_or_default() {
                println!("          {:4} {:>5}  {}", row.name, row.value, row.details.join(", "));
            }
        }
    }
    println!("{frames} frames in {:.1} s", start.elapsed().as_secs_f64());
    println!("compiled (asked, had) {:?}, entered {}", machine.compiled(), machine.entered());
    let (entered, interpreted) = machine.drivers_run();
    println!("iop entered {entered}, {interpreted} of {} instructions interpreted", machine.iop.steps);
    for (code, at, address, registers) in &machine.ee.faults {
        println!("exception {code} at {at:#010x} for {address:#010x}, registers {registers:x?}");
    }
    println!("ee registers {:x?}", machine.ee.r.map(|r| r as u32));
    println!("ee cop0 {:x?}", &machine.ee.cop0[8..17]);
    println!("iop cop0 {:x?}", &machine.iop.cop0[8..15]);
    for ((iop, at), times) in machine.hardware.strays.iter().take(40) {
        println!("stray {} {at:#010x} x{times}", if *iop { "iop" } else { "ee" });
    }
    for iop in [false, true] {
        let mut most: Vec<_> = seen_at.iter().filter(|((of, _), _)| *of == iop).map(|((_, at), times)| (*times, at << 6)).collect();
        most.sort_unstable_by(|a, b| b.cmp(a));
        println!("{} was at {:x?}", if iop { "iop" } else { "ee" }, &most[..most.len().min(24)]);
    }
    if let Some(path) = recording {
        std::fs::write(path, ra_asm_port::wav(&sound, ra_asm_platform::ps2::spu2::RATE)).expect("the sound writes");
    }
    let hardware = &mut machine.hardware;
    println!("{}", hardware.report());
    if let Some(path) = std::env::var_os("PS2_MEMORY") {
        std::fs::write(path, [hardware.memory_of_ee(), &hardware.drivers.ram].concat()).expect("the memory writes");
    }
}

fn write_picture(path: &str, frame: &ra_asm_platform::host::Frame) {
    let mut out = format!("P6 {} {} 255\n", frame.width, frame.height).into_bytes();
    out.extend(frame.pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]));
    std::fs::File::create(path).and_then(|mut file| file.write_all(&out)).expect("the picture writes");
}
