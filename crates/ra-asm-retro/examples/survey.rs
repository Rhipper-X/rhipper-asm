//! Takes every ROM of a folder through all of it, for whoever has ROMs: runs it, writes its C,
//! builds that again and compares, and leaves pictures and the sound.
//!
//! `survey FOLDER OUT [--bios FILE] [--frames N] [--at N,N,..] [--only TEXT] [--no-c]`

// A share is a float of two counts.
#![allow(clippy::cast_precision_loss)]

use std::path::{Path, PathBuf};
use std::time::Instant;

use ra_asm_platform::host::Frame;
use ra_asm_platform::play::wave;
use ra_asm_platform::png;
use ra_asm_retro::{Beside, code, console_of, explore};

fn main() -> Result<(), String> {
    let mut given = std::env::args().skip(1);
    let (mut folders, mut bios, mut frames, mut only, mut with_c) = (Vec::new(), None, 3600u64, String::new(), true);
    let mut at = vec![240u64, 900, 1800, 3000];
    while let Some(one) = given.next() {
        let mut value = || given.next().ok_or(format!("{one} takes a value"));
        match one.as_str() {
            "--bios" => bios = Some(value()?),
            "--frames" => frames = value()?.parse().map_err(|e| format!("{e}"))?,
            "--at" => at = value()?.split(',').filter_map(|n| n.parse().ok()).collect(),
            "--only" => only = value()?,
            "--no-c" => with_c = false,
            _ => folders.push(PathBuf::from(one)),
        }
    }
    let [folder, out] = &folders[..] else { return Err("survey FOLDER OUT".to_owned()) };
    let bios = bios.map(|path| std::fs::read(&path).map_err(|e| format!("{path}: {e}"))).transpose()?;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    let mut roms: Vec<PathBuf> = std::fs::read_dir(folder).map_err(|e| e.to_string())?.filter_map(|e| Some(e.ok()?.path())).collect();
    roms.sort();
    println!(
        "{:<28} {:>5} {:>6} {:>8} {:>7} {:>8} {:>5} {:>4} {:>4} {:>6} {:>6} {:>7}",
        "", "speed", "same", "funcs", "code", "ran in C", "plain", "kept", "raw", "sound", "played", "outside"
    );
    let queue = std::sync::Mutex::new(roms.into_iter());
    let work = || {
        while let Some(path) = { queue.lock().ok().and_then(|mut q| q.next()) } {
            let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            if !name.to_lowercase().contains(&only.to_lowercase()) || console_of(&path).is_none() {
                continue;
            }
            let short: String = name.chars().filter(char::is_ascii_alphanumeric).take(24).collect();
            match one(&path, &short, out, bios.clone(), frames, &at, with_c) {
                Ok(line) => println!("{short:<28} {line}"),
                Err(error) => println!("{short:<28} {error}"),
            }
        }
    };
    // Not on every processor: the machine has others to work for.
    std::thread::scope(|scope| (0..6).for_each(|_| _ = scope.spawn(work)));
    for at in at.iter().map(u64::to_string).chain(["played".to_owned()]) {
        let ending = format!("-{at}.png");
        let mut files: Vec<PathBuf> = std::fs::read_dir(out).map_err(|e| e.to_string())?.filter_map(|e| Some(e.ok()?.path())).collect();
        files.retain(|f| f.file_name().is_some_and(|n| n.to_string_lossy().ends_with(&ending)));
        files.sort();
        sheet(&files, &out.join(format!("sheet-{at}.PNG")));
    }
    Ok(())
}

/// All the pictures on one, at half their size if they are many.
fn sheet(files: &[PathBuf], to: &Path) {
    let pictures: Vec<Frame> = files.iter().filter_map(|f| png::decode(&std::fs::read(f).ok()?)).collect();
    let half = if pictures.len() > 6 { 2 } else { 1 };
    let columns = pictures.len().min(if half == 2 { 8 } else { 3 }).max(1) as u32;
    let size = |of: fn(&Frame) -> u32| pictures.iter().map(of).max().unwrap_or(0) / half + 4;
    let (w, h) = (size(|p| p.width), size(|p| p.height));
    let mut all = Frame::new(w * columns, h * (pictures.len() as u32).div_ceil(columns));
    for (i, p) in pictures.iter().enumerate() {
        let (left, top) = (i as u32 % columns * w, i as u32 / columns * h);
        for y in 0..p.height / half {
            for x in 0..p.width / half {
                all.pixels[((top + y) * all.width + left + x) as usize] = p.pixels[(y * half * p.width + x * half) as usize];
            }
        }
    }
    let _ = std::fs::write(to, png::encode(&all));
}

fn one(path: &Path, short: &str, out: &Path, bios: Option<Vec<u8>>, frames: u64, at: &[u64], with_c: bool) -> Result<String, String> {
    let console = console_of(path).ok_or("no console")?;
    let rom = std::fs::read(path).map_err(|e| e.to_string())?;
    let mut machine = (console.open)(rom.clone(), Beside { bios: bios.clone(), save: None })?;
    let started = Instant::now();
    let (mut ran, mut heard, mut rate) = (0, Vec::new(), 0);
    // Without buttons, for the pictures.
    for n in 0..=at.last().copied().unwrap_or(0) {
        if !machine.frame() {
            println!("{short:<28} stopped at picture {n}");
            break;
        }
        ran += 1;
        let (sound, of) = machine.sound();
        (rate, ()) = (of, heard.extend(sound));
        if at.contains(&n) {
            let _ = std::fs::write(out.join(format!("{short}-{n}.png")), png::encode(&machine.picture()));
        }
    }
    let speed = f64::from(ran) / 60.0 / started.elapsed().as_secs_f64().max(1e-3);
    let level = |heard: &[[i16; 2]]| (heard.iter().map(|s| f64::from(s[0]).powi(2)).sum::<f64>() / heard.len().max(1) as f64).sqrt();
    let loud = level(&heard);
    let _ = std::fs::write(out.join(format!("{short}.wav")), wave(&heard, rate));
    if !with_c {
        return Ok(format!("{speed:>4.0}x {loud:>66.0}"));
    }
    let mut machine = (console.open)(rom.clone(), Beside { bios, save: None })?;
    let played = explore(&mut *machine, rom.len(), frames);
    let _ = std::fs::write(out.join(format!("{short}-played.png")), png::encode(&machine.picture()));
    let program = machine.program();
    let outside = machine.trace().outside();
    let folder = out.join(format!("{short}-c"));
    let _ = std::fs::remove_dir_all(&folder);
    let s = code::decompile(&program, console.name, &folder)?;
    let (_, rebuilt, _) = code::rebuild(&folder, &(console.cpus)())?;
    Ok(format!(
        "{speed:>4.0}x {:>6} {:>8} {:>7} {:>7.1}% {:>5} {:>4} {:>4} {loud:>6.0} {:>6.0} {outside:>7}",
        if rebuilt == rom { "yes" } else { "NO" },
        s.functions,
        s.code,
        100.0 * s.ran_in_functions as f64 / s.ran.max(1) as f64,
        s.plain,
        s.kept,
        s.raw,
        played
    ))
}
