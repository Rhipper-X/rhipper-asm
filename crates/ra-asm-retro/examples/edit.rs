//! Changes the C of every ROM of a folder a little and looks whether the picture changes: a number
//! that is loaded becomes another one, and its statement is there twice, so that the function is
//! too long for its place and has to move. What is run is the ROM that was built of the changed C.
//!
//! `edit ROMS SURVEY [--bios FILE] [--frames N] [--only TEXT]`, where SURVEY is the folder `survey`
//! left the C in.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ra_asm_platform::host::Frame;
use ra_asm_platform::png;
use ra_asm_retro::{Beside, Console, code, console_of, explore};

fn main() -> Result<(), String> {
    let mut given = std::env::args().skip(1);
    let (mut folders, mut bios, mut frames, mut only) = (Vec::new(), None, 600u64, String::new());
    while let Some(one) = given.next() {
        let mut value = || given.next().ok_or(format!("{one} takes a value"));
        match one.as_str() {
            "--bios" => bios = Some(value()?),
            "--frames" => frames = value()?.parse().map_err(|e| format!("{e}"))?,
            "--only" => only = value()?,
            _ => folders.push(PathBuf::from(one)),
        }
    }
    let [roms, out] = &folders[..] else { return Err("edit ROMS SURVEY".to_owned()) };
    let bios = bios.map(|path| std::fs::read(&path).map_err(|e| format!("{path}: {e}"))).transpose()?;
    let mut roms: Vec<PathBuf> = std::fs::read_dir(roms).map_err(|e| e.to_string())?.filter_map(|e| Some(e.ok()?.path())).collect();
    roms.sort();
    let queue = std::sync::Mutex::new(roms.into_iter());
    let work = || {
        while let Some(path) = { queue.lock().ok().and_then(|mut q| q.next()) } {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let Some(console) = console_of(&path).filter(|_| name.to_lowercase().contains(&only.to_lowercase())) else { continue };
            let short: String = name.chars().filter(char::is_ascii_alphanumeric).take(24).collect();
            let said = one(console, &path, &short, out, bios.as_deref(), frames).unwrap_or_else(|e| e);
            println!("{short:<28} {said}");
        }
    };
    std::thread::scope(|scope| (0..6).for_each(|_| _ = scope.spawn(work)));
    Ok(())
}

/// The pictures of a run at some times, and which places of the ROM it was at.
fn run(console: &Console, rom: &[u8], bios: Option<Vec<u8>>, frames: u64) -> Result<(Vec<Frame>, Vec<bool>), String> {
    let mut machine = (console.open)(rom.to_vec(), Beside { bios, save: None })?;
    // As `survey` played it, but shorter; the pictures on the way are taken by running in parts.
    let mut pictures = Vec::new();
    explore(&mut *machine, rom.len(), frames);
    pictures.push(machine.picture());
    let ran = (0..rom.len()).map(|at| machine.trace().has(at)).collect();
    for _ in 0..3 {
        (0..40).for_each(|_| _ = machine.frame());
        pictures.push(machine.picture());
    }
    Ok((pictures, ran))
}

fn colours(frame: &Frame) -> usize {
    frame.pixels.iter().collect::<HashSet<_>>().len()
}

fn one(console: &Console, path: &Path, short: &str, out: &Path, bios: Option<&[u8]>, frames: u64) -> Result<String, String> {
    let rom = std::fs::read(path).map_err(|e| e.to_string())?;
    let (was, ran) = run(console, &rom, bios.map(<[u8]>::to_vec), frames)?;
    let from = out.join(format!("{short}-c"));
    let copy = out.join(format!("{short}-edited"));
    let _ = std::fs::remove_dir_all(&copy);
    std::fs::create_dir_all(copy.join("data")).map_err(|e| e.to_string())?;
    let list = |folder: &Path| -> Vec<PathBuf> {
        std::fs::read_dir(folder).into_iter().flatten().filter_map(|e| Some(e.ok()?.path())).filter(|p| p.is_file()).collect()
    };
    for file in list(&from) {
        std::fs::copy(&file, copy.join(file.file_name().unwrap_or_default())).map_err(|e| e.to_string())?;
    }
    for file in list(&from.join("data")) {
        std::fs::copy(&file, copy.join("data").join(file.file_name().unwrap_or_default())).map_err(|e| e.to_string())?;
    }
    // Every statement that loads a number, in a function that ran.
    let mut places = Vec::new();
    for file in list(&from).into_iter().filter(|f| f.extension().is_some_and(|e| e == "c")) {
        let text = std::fs::read_to_string(&file).map_err(|e| e.to_string())?;
        let mut inside = false;
        let number = |text: &str| u32::from_str_radix(text.trim().trim_start_matches("0x"), 16).unwrap_or(0);
        let (mut region, mut base) = (0, 0);
        for (n, line) in text.lines().enumerate() {
            if let Some(what) = line.strip_prefix("REGION(") {
                let what: Vec<&str> = what.split(',').collect();
                (region, base) = (number(what[1]), number(what[3]));
            }
            if let Some(at) = line.strip_prefix("AT(") {
                let place = number(at.split(',').next().unwrap_or_default()).wrapping_sub(base).wrapping_add(region);
                inside = ran.get(place as usize).is_some_and(|r| *r) && line.contains(" void ");
            }
            let loads = line.trim().split_once(" = 0x").is_some_and(|(to, number)| {
                to.bytes().all(|b| b.is_ascii_alphanumeric())
                    && number.strip_suffix(';').is_some_and(|n| n.bytes().all(|b| b.is_ascii_hexdigit()))
            });
            if inside && loads {
                places.push((file.clone(), n));
            }
        }
    }
    let count = places.len();
    let mut at = 0;
    let (mut tried, mut unbuilt, mut same, mut why) = (0, 0, 0, String::new());
    while tried < 40 && tried < count {
        tried += 1;
        // From all over the program.
        at = (at + count * 5 / 13 + 1) % count;
        let (file, n) = &places[at];
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        let line = text.lines().nth(*n).unwrap_or_default();
        let (to, number) = line.split_once("0x").unwrap_or_default();
        let digits = number.trim_end_matches(';');
        let value = u32::from_str_radix(digits, 16).unwrap_or(0) ^ 0x15;
        let changed = format!("{to}0x{value:0w$x};", w = digits.len());
        let edited = copy.join(file.file_name().unwrap_or_default());
        // Twice if the ROM has the room, once if it has none.
        let mut done = None;
        for line in [format!("{changed}\n{changed}"), changed.clone()] {
            let new: Vec<&str> = text.lines().enumerate().map(|(i, l)| if i == *n { &*line } else { l }).collect();
            let new = new.join("\n");
            std::fs::write(&edited, &new).map_err(|e| e.to_string())?;
            let built = code::rebuild(&copy, &(console.cpus)());
            std::fs::write(&edited, &text).map_err(|e| e.to_string())?;
            match built {
                Ok((_, built, report)) => {
                    done = Some((new, built, report));
                    break;
                }
                Err(e) => e.lines().next().unwrap_or_default().clone_into(&mut why),
            }
        }
        let Some((new, mut built, report)) = done else {
            unbuilt += 1;
            continue;
        };
        if built == rom {
            return Err("the changed C gave the same ROM".to_owned());
        }
        (console.mend)(&mut built);
        let Ok((now, _)) = run(console, &built, bios.map(<[u8]>::to_vec), frames) else { continue };
        let differs = was.iter().zip(&now).any(|(a, b)| a.pixels != b.pixels);
        let alive = now.iter().zip(&was).all(|(n, w)| colours(n) * 4 >= colours(w) * 3 && colours(n) > 1);
        same += usize::from(!differs);
        if differs && alive {
            std::fs::write(&edited, new).map_err(|e| e.to_string())?;
            let which = was.iter().zip(&now).position(|(a, b)| a.pixels != b.pixels).unwrap_or(0);
            let _ = std::fs::write(out.join(format!("{short}-edit-was.png")), png::encode(&was[which]));
            let _ = std::fs::write(out.join(format!("{short}-edit-now.png")), png::encode(&now[which]));
            let dots = was[which].pixels.iter().zip(&now[which].pixels).filter(|(a, b)| a != b).count();
            let moved = report.moved.first().map_or("stayed in its place".to_owned(), |(name, to)| format!("{name} moved to {to:#x}"));
            return Ok(format!("`{}` is `{}`: {dots} dots differ, {moved} (try {tried})", line.trim(), changed.trim()));
        }
    }
    Err(format!("no change of {tried} was visible: {unbuilt} did not build ({why}), {same} changed no picture"))
}
