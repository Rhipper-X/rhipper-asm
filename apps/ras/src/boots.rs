//! `ras boots`: whether what was rebuilt still starts as the original does. Both are run in the
//! project's own machine for the same number of frames, each from new, and their pictures are held
//! against each other: at the last frame, and at each quarter of the way there, so that a start
//! which is only slower is told from one that went elsewhere.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use ra_asm_platform::host::Frame;
use ra_asm_platform::play::{Quiet, Whole, quiet};
use ra_asm_platform::{pad, png};
use serde_json::json;

/// The final pictures are close when fewer of their pixels than this differ by much, of a
/// thousand: a clock, or a cursor that blinks.
const CLOSE: usize = 20;

/// A pixel differs by much when a channel of it is further than this from the other's. Less is a
/// shade: a fade or a moving light that is a few frames on in one of the two.
const FAR: u8 = 32;

/// The frames a firmware is run for. A new console does not come to its menu by itself: its first
/// still screen, which asks for a button to mend its settings, is there after 300. `--pad` goes on.
const FIRMWARE: u64 = 480;
/// The frames a ROM is run for, as `ras run` without a window: ten seconds.
const ROM: u64 = 600;
/// The frames a boot ROM is run for: its own screens with no disc in the drive.
const BIOS: u64 = 900;

pub(crate) struct Options {
    pub original: PathBuf,
    pub rebuilt: PathBuf,
    pub frames: Option<u64>,
    /// The ROM in the console beside a cartridge's.
    pub bios: Option<PathBuf>,
    /// The buttons held in both runs, as `ras run` takes them. None by default.
    pub pads: Vec<String>,
    /// Where the final pictures and their difference are written.
    pub out: Option<PathBuf>,
    pub json: bool,
}

/// What the two are.
#[derive(Clone, Copy)]
enum Kind {
    Firmware,
    Rom(&'static ra_asm_retro::Console),
    Bios,
}

/// What a run left.
struct Ran {
    /// The frames it ran.
    done: u64,
    /// Why it ended before the last frame, when it did.
    stopped: Option<String>,
    /// The pictures after the frames that were asked for, as far as it came.
    shots: Vec<(u64, Frame)>,
    /// The picture it ended with.
    last: Frame,
}

/// How two runs compare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// Every picture compared is equal, and the two ended alike.
    Same,
    /// The two ended alike, and this many pixels of the final pictures differ: few.
    Close(usize),
    /// The first compared frame whose pictures differ, when there is one; without one, only how the
    /// two ended differs.
    Different(Option<u64>),
}

struct Compared {
    /// Each frame both runs reached, with how many pixels of its pictures differ.
    frames: Vec<(u64, usize)>,
    /// How many pixels of the pictures the two ended with differ, and of how many.
    last: (usize, usize),
    /// How many of those differ by much.
    far: usize,
    verdict: Verdict,
}

/// The frames whose pictures are compared: each quarter of the way, and the last.
fn marks(frames: u64) -> Vec<u64> {
    let mut marks: Vec<u64> = (1..=4).map(|quarter| frames * quarter / 4).filter(|at| *at > 0).collect();
    marks.dedup();
    marks
}

/// How many pixels of two pictures differ, and of how many: all of the larger one when their sizes
/// differ.
fn differ(one: &Frame, other: &Frame) -> (usize, usize) {
    (one.differing(other, 0), one.pixels.len().max(other.pixels.len()))
}

/// A picture of where two differ: red there, and the first one in dark grey where they are equal.
fn difference(one: &Frame, other: &Frame) -> Frame {
    let mut out = Frame::new(one.width.max(other.width), one.height.max(other.height));
    let at = |frame: &Frame, x: u32, y: u32| (x < frame.width && y < frame.height).then(|| frame.pixels[(y * frame.width + x) as usize]);
    for y in 0..out.height {
        for x in 0..out.width {
            out.pixels[(y * out.width + x) as usize] = match (at(one, x, y), at(other, x, y)) {
                (Some(a), Some(b)) if a == b => ((a >> 16 & 0xff) + (a >> 8 & 0xff) + (a & 0xff)) / 12 * 0x01_0101,
                _ => 0xff_0000,
            };
        }
    }
    out
}

fn compare(original: &Ran, rebuilt: &Ran) -> Compared {
    let frames: Vec<(u64, usize)> = original.shots.iter().zip(&rebuilt.shots).map(|((at, a), (_, b))| (*at, differ(a, b).0)).collect();
    let last = differ(&original.last, &rebuilt.last);
    let far = original.last.differing(&rebuilt.last, FAR);
    let parts = frames.iter().find(|(_, pixels)| *pixels > 0).map(|(at, _)| *at);
    let alike = (original.done, &original.stopped) == (rebuilt.done, &rebuilt.stopped);
    let verdict = if alike && parts.is_none() && last.0 == 0 {
        Verdict::Same
    } else if alike && far * 1000 < last.1 * CLOSE {
        Verdict::Close(last.0)
    } else {
        Verdict::Different(parts)
    };
    Compared { frames, last, far, verdict }
}

/// Runs a console to each of `marks` and keeps the picture there. The run itself is
/// [`quiet`]'s, a part of the way at a time.
fn watch(console: &mut dyn Whole, marks: &[u64], pads: &[(u64, usize, pad::State)]) -> Result<Ran> {
    let mut ran = Ran { done: 0, stopped: None, shots: Vec::new(), last: Frame::default() };
    for &mark in marks {
        let from = ran.done;
        let due: Vec<_> =
            pads.iter().filter(|(at, ..)| (from..mark).contains(at)).map(|&(at, port, state)| (at - from, port, state)).collect();
        ran.done += quiet(console, &Quiet { frames: mark - from, pads: &due, ..Quiet::default() }).map_err(anyhow::Error::msg)?;
        if ran.done < mark {
            ran.stopped = Some("it went off or can go no further".to_owned());
            break;
        }
        ran.shots.push((mark, console.picture()));
    }
    ran.last = console.picture();
    Ok(ran)
}

/// The buttons of `--pad`, for the first controller.
fn held(pads: &[String]) -> Result<Vec<(u64, usize, pad::State)>> {
    let mut held = pads.iter().map(|entry| crate::ps2::pad(entry).map(|(at, state)| (at, 0, state))).collect::<Result<Vec<_>>>()?;
    held.sort_by_key(|(at, ..)| *at);
    Ok(held)
}

/// Runs a firmware from a new flash and a new memory stick, kept nowhere but in `files`. `path` is
/// the folder the firmware was unpacked into or the root of its flash alone; a flash alone, as
/// what was rebuilt is, is started by the start-up program of `original`.
fn firmware(path: &Path, original: &Path, files: &Path, marks: &[u64], pads: &[String]) -> Result<Ran> {
    use ra_asm_platform::psp::console::{self, Console};
    let root = Some(path.join("F0")).filter(|root| root.is_dir()).unwrap_or_else(|| path.to_owned());
    let has = |folder: &&Path| folder.join("PSARDUMPER").is_dir();
    let unpacked = [Some(path), path.parent(), Some(original), original.parent()].into_iter().flatten().find(has);
    let unpacked = unpacked.with_context(|| format!("{}: no start-up program (`PSARDUMPER`) in it or beside it", original.display()))?;
    let stage = console::stage(unpacked).map_err(anyhow::Error::msg)?;
    let all = console::flash_at(&root).map_err(anyhow::Error::msg)?;
    let places = crate::psp::places(Some(files))?;
    let mut console = Console::with(&stage, &all, console::list(&root), places).map_err(anyhow::Error::msg)?;
    let mut ran = watch(&mut console, marks, &held(pads)?)?;
    if let Some((at, word)) = console.machine.core.unknown {
        ran.stopped = Some(format!("met an instruction that is not modelled: {word:08x} at {at:08x}"));
    } else if console.machine.hardware.syscon.off {
        ran.stopped = Some("the console turned itself off".to_owned());
    }
    Ok(ran)
}

/// Runs a ROM with nothing kept from a run before.
fn rom(console: &ra_asm_retro::Console, path: &Path, bios: Option<&Path>, marks: &[u64], pads: &[String]) -> Result<Ran> {
    let (mut machine, _) = crate::retro::open(console, path, bios, None)?;
    watch(&mut *machine, marks, &held(pads)?)
}

/// Runs a `PlayStation`'s boot ROM as `ras run` does, with no disc and no memory card. What stopped
/// a run early is on the standard error, as that run writes it.
fn bios(path: &Path, marks: &[u64], pads: &[String]) -> Result<Ran> {
    let image = ra_asm_pe::load(path)?;
    let frames = marks.last().copied().unwrap_or(0);
    let mut console = crate::run::console(&image, true, Some(frames), None, pads, None, None)?.context("no console runs this")?;
    let capture = console.capture.take().unwrap_or_default().keep(marks);
    console.capture = Some(capture.clone());
    let options = crate::run::Options {
        level: ra_asm_lift::RaiseLevel::Machine,
        x87: ra_asm_lift::X87Unit::default(),
        trace: false,
        limit: 0,
        args: Vec::new(),
        quiet: true,
        facts: None,
        record: None,
        console: Some(console),
        wav: None,
    };
    crate::run::run(&image, &options)?;
    let mut kept = capture.lock();
    let done = kept.frames;
    let stopped = (done < frames).then(|| "it ended before the last frame".to_owned());
    Ok(Ran { done, stopped, shots: std::mem::take(&mut kept.kept).into_iter().collect(), last: std::mem::take(&mut kept.last) })
}

fn kind(path: &Path) -> Result<Kind> {
    if path.is_dir() {
        ensure!(crate::psp::firmware(path).transpose()?.is_some(), "{} is no folder of a PSP's firmware", path.display());
        return Ok(Kind::Firmware);
    }
    if let Some(console) = crate::retro::rom(path) {
        return Ok(Kind::Rom(console));
    }
    if ra_asm_pe::load(path).is_ok_and(|image| image.psx_bios.is_some()) {
        return Ok(Kind::Bios);
    }
    bail!("{}: not a PSP firmware's folder, a ROM of an older console or a PlayStation's boot ROM", path.display())
}

/// Runs the two, at the same time where their machine is one of a thread's own.
fn both(kind: Kind, options: &Options, marks: &[u64]) -> Result<(Ran, Ran)> {
    let scratch = std::env::temp_dir().join(format!("ras-boots-{}", std::process::id()));
    let run = |path: &Path, name: &str| match kind {
        Kind::Firmware => firmware(path, &options.original, &scratch.join(name), marks, &options.pads),
        Kind::Rom(console) => rom(console, path, options.bios.as_deref(), marks, &options.pads),
        Kind::Bios => bios(path, marks, &options.pads),
    };
    let ran = if matches!(kind, Kind::Bios) {
        // The lifted run keeps counts that are the process's: one after the other.
        run(&options.original, "original").and_then(|original| Ok((original, run(&options.rebuilt, "rebuilt")?)))
    } else {
        std::thread::scope(|scope| {
            let start = |path, name| std::thread::Builder::new().stack_size(64 << 20).spawn_scoped(scope, move || run(path, name));
            let (original, rebuilt) = (start(&options.original, "original")?, start(&options.rebuilt, "rebuilt")?);
            let join = |run: std::thread::ScopedJoinHandle<'_, Result<Ran>>, name| {
                run.join().unwrap_or_else(|_| bail!("the run of {name} panicked"))
            };
            Ok((join(original, "the original")?, join(rebuilt, "what was rebuilt")?))
        })
    };
    let _ = std::fs::remove_dir_all(&scratch);
    ran
}

fn held_against(options: &Options) -> Result<(Ran, Ran, Compared)> {
    let kind = kind(&options.original)?;
    ensure!(options.bios.is_none() || matches!(kind, Kind::Rom(_)), "--bios is the ROM beside a cartridge's");
    let frames = options.frames.unwrap_or(match kind {
        Kind::Firmware => FIRMWARE,
        Kind::Rom(_) => ROM,
        Kind::Bios => BIOS,
    });
    ensure!(frames > 0, "--frames 0 compares nothing");
    let (original, rebuilt) = both(kind, options, &marks(frames))?;
    let compared = compare(&original, &rebuilt);
    Ok((original, rebuilt, compared))
}

/// A share as a percentage, which is not `0.00` for a pixel or two.
fn percent((pixels, all): (usize, usize)) -> String {
    let hundredths = pixels * 10000 / all.max(1);
    if pixels > 0 && hundredths == 0 { "under 0.01%".to_owned() } else { format!("{}.{:02}%", hundredths / 100, hundredths % 100) }
}

fn sentence(compared: &Compared, original: &Ran, rebuilt: &Ran) -> String {
    let much = format!("{} ({}) by more than a shade", compared.far, percent((compared.far, compared.last.1)));
    match compared.verdict {
        Verdict::Same if original.stopped.is_some() => "the same: every picture compared is equal, and both stopped alike".to_owned(),
        Verdict::Same => "the same: every picture compared is equal".to_owned(),
        Verdict::Close(pixels) => {
            let last = match pixels {
                0 => "the final pictures are equal".to_owned(),
                _ => format!("{pixels} pixels ({}) of the final pictures differ, {much}", percent(compared.last)),
            };
            // Equal at the end and not before: the two come to the same screen at another pace.
            let before = compared.frames.iter().find(|(at, pixels)| *pixels > 0 && *at < original.done).map(|(at, _)| at);
            before.map_or_else(
                || format!("close: {last}"),
                |at| format!("close: {last}; on the way there the two differ, first at frame {at}"),
            )
        }
        Verdict::Different(at) if original.stopped == rebuilt.stopped && original.done == rebuilt.done => {
            let parts = at.map_or_else(String::new, |at| format!("the two part at frame {at}, and "));
            format!("different: {parts}{} pixels ({}) of the final pictures differ, {much}", compared.last.0, percent(compared.last))
        }
        Verdict::Different(Some(at)) => format!("different: the two part at frame {at}, and did not end alike"),
        Verdict::Different(None) => "different: the pictures are equal as far as both came, and the two did not end alike".to_owned(),
    }
}

/// Runs the two and says how they compare; `true` when what was rebuilt starts as the original.
pub(crate) fn boots(options: &Options) -> Result<bool> {
    let (original, rebuilt, compared) = held_against(options)?;
    if let Some(out) = &options.out {
        std::fs::create_dir_all(out).with_context(|| format!("cannot make {}", out.display()))?;
        let mut pictures = vec![
            ("original".to_owned(), original.last.clone()),
            ("rebuilt".to_owned(), rebuilt.last.clone()),
            ("difference".to_owned(), difference(&original.last, &rebuilt.last)),
        ];
        // Where the two first part on the way, when that is not the end.
        let parts = original.shots.iter().zip(&rebuilt.shots).find(|((at, a), (_, b))| a != b && *at < original.done.max(rebuilt.done));
        if let Some(((at, a), (_, b))) = parts {
            pictures.push((format!("original-{at}"), a.clone()));
            pictures.push((format!("rebuilt-{at}"), b.clone()));
        }
        for (name, picture) in pictures {
            let path = out.join(name).with_extension("png");
            std::fs::write(&path, png::encode(&picture)).with_context(|| format!("cannot write {}", path.display()))?;
        }
    }
    let all = |at: u64, pixels: usize| {
        let size = |ran: &Ran| ran.shots.iter().find(|(frame, _)| *frame == at).map_or(0, |(_, picture)| picture.pixels.len());
        (pixels, size(&original).max(size(&rebuilt)))
    };
    let said = sentence(&compared, &original, &rebuilt);
    if options.json {
        let run = |path: &Path, ran: &Ran| {
            json!({
                "path": path.display().to_string(),
                "frames": ran.done,
                "stopped": ran.stopped,
                "final": format!("{:016x}", ran.last.checksum()),
            })
        };
        let (verdict, parts) = match compared.verdict {
            Verdict::Same => ("same", None),
            Verdict::Close(_) => ("close", None),
            Verdict::Different(parts) => ("different", parts),
        };
        let value = json!({
            "verdict": verdict,
            "says": said,
            "parts_at": parts,
            "original": run(&options.original, &original),
            "rebuilt": run(&options.rebuilt, &rebuilt),
            "compared": compared.frames.iter().map(|(at, pixels)| json!({ "frame": at, "pixels": pixels })).collect::<Vec<_>>(),
            "final": { "pixels": compared.last.0, "by_much": compared.far, "of": compared.last.1 },
        });
        println!("{}", serde_json::to_string_pretty(&value)?);
    } else {
        for (name, path, ran) in [("original", &options.original, &original), ("rebuilt", &options.rebuilt, &rebuilt)] {
            let ended = ran.stopped.as_ref().map_or_else(String::new, |why| format!(", stopped: {why}"));
            println!("{name:<9} {} frames{ended}  {}", ran.done, path.display());
        }
        for (at, pixels) in &compared.frames {
            let differs =
                if *pixels == 0 { "equal".to_owned() } else { format!("{pixels} pixels differ ({})", percent(all(*at, *pixels))) };
            println!("frame {at:<6} {differs}");
        }
        if original.stopped.is_some() || rebuilt.stopped.is_some() {
            let pixels = compared.last.0;
            let differs = if pixels == 0 { "equal".to_owned() } else { format!("{pixels} pixels differ ({})", percent(compared.last)) };
            println!("at the end   {differs}");
        }
        println!("{said}");
    }
    Ok(!matches!(compared.verdict, Verdict::Different(_)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ran(shots: &[(u64, Frame)], stopped: Option<&str>) -> Ran {
        let last = shots.last().map(|(_, picture)| picture.clone()).unwrap_or_default();
        Ran { done: shots.last().map_or(0, |(at, _)| *at), stopped: stopped.map(str::to_owned), shots: shots.to_vec(), last }
    }

    #[test]
    fn the_frames_compared_are_the_quarters() {
        assert_eq!(marks(600), [150, 300, 450, 600]);
        assert_eq!(marks(2), [1, 2]);
        assert_eq!(marks(1), [1]);
    }

    #[test]
    fn equal_pictures_are_the_same() {
        let picture = Frame::new(40, 25);
        let one = ran(&[(1, picture.clone()), (2, picture)], None);
        let compared = compare(&one, &one);
        assert_eq!((compared.verdict, compared.last, compared.frames), (Verdict::Same, (0, 1000), vec![(1, 0), (2, 0)]));
    }

    #[test]
    fn a_few_pixels_are_close_and_many_are_different() {
        let still = Frame::new(40, 25);
        let mut clock = still.clone();
        clock.pixels[..19].fill(0xff_ffff);
        let (one, other) = (ran(&[(1, still.clone()), (2, still.clone())], None), ran(&[(1, still.clone()), (2, clock.clone())], None));
        let compared = compare(&one, &other);
        assert_eq!((compared.verdict, compared.last), (Verdict::Close(19), (19, 1000)));
        assert_eq!(
            sentence(&compared, &one, &other),
            "close: 19 pixels (1.90%) of the final pictures differ, 19 (1.90%) by more than a shade"
        );
        clock.pixels[19] = 0xff_ffff;
        let other = ran(&[(1, clock.clone()), (2, clock)], None);
        assert_eq!(compare(&one, &other).verdict, Verdict::Different(Some(1)));
        // A picture that is a shade lighter all over: a fade that is a frame on.
        let mut lighter = still.clone();
        lighter.pixels.fill(0x20_2020);
        let other = ran(&[(1, still.clone()), (2, lighter)], None);
        let compared = compare(&one, &other);
        assert_eq!((compared.verdict, compared.far), (Verdict::Close(1000), 0));
        // The same pictures, but one of the two did not come to the end.
        let other = ran(&[(1, still.clone()), (2, still)], Some("it fell over"));
        let compared = compare(&one, &other);
        assert_eq!(compared.verdict, Verdict::Different(None));
        assert!(sentence(&compared, &one, &other).ends_with("did not end alike"));
    }

    #[test]
    fn pictures_of_two_sizes_differ_in_all() {
        let (small, large) = (Frame::new(2, 2), Frame::new(3, 2));
        assert_eq!(differ(&small, &large), (6, 6));
        assert_eq!(compare(&ran(&[(1, small.clone())], None), &ran(&[(1, large.clone())], None)).verdict, Verdict::Different(Some(1)));
        let shown = difference(&small, &large);
        assert_eq!((shown.width, shown.height), (3, 2));
        assert_eq!(shown.pixels, [0, 0, 0xff_0000, 0, 0, 0xff_0000]);
        let mut lit = small.clone();
        lit.pixels[3] = 0xff_ffff;
        assert_eq!(difference(&lit, &lit).pixels, [0, 0, 0, 0x3f_3f3f]);
        assert_eq!(percent((1, 1_000_000)), "under 0.01%");
    }

    /// A folder of this test's own.
    fn scratch(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("ras-boots-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn options(original: PathBuf, rebuilt: PathBuf, out: Option<PathBuf>) -> Options {
        Options { original, rebuilt, frames: Some(4), bios: None, pads: Vec::new(), out, json: false }
    }

    /// The repository's own cartridge says its text and turns the console off: so does its copy.
    #[test]
    fn a_cartridge_and_its_copy_are_the_same() {
        let folder = scratch("copy");
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin/gba.gba");
        let copy = folder.join("copy.gba");
        std::fs::copy(&fixture, &copy).unwrap();
        let (original, rebuilt, compared) = held_against(&options(fixture.clone(), copy.clone(), None)).unwrap();
        assert_eq!(compared.verdict, Verdict::Same);
        assert_eq!((original.done, &original.stopped), (rebuilt.done, &rebuilt.stopped));
        assert!(boots(&options(fixture, copy, None)).unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }

    /// A cartridge that gives the whole picture one color, and the same with a byte of its code
    /// changed: the color is another. The fixture draws nothing, so a change to it shows in no
    /// picture.
    #[test]
    fn a_cartridge_with_a_byte_changed_is_different() {
        let program: [u32; 4] = [
            0xe3a0_0405, // r0 = 0x05000000: the first color, which is behind every layer
            0xe3a0_101f, // r1 = 0x1f
            0xe1c0_10b0, // SET16(r0, r1)
            0xeaff_fffe, // here: goto here
        ];
        let mut rom = vec![0; 0x200];
        rom[..4].copy_from_slice(&0xea00_002eu32.to_le_bytes());
        rom[0xb2] = 0x96;
        for (n, word) in program.iter().enumerate() {
            rom[0xc0 + n * 4..0xc4 + n * 4].copy_from_slice(&word.to_le_bytes());
        }
        let console = ra_asm_retro::console("gba").unwrap();
        (console.mend)(&mut rom);
        let mut changed = rom.clone();
        changed[0xc0 + 4] = 0x10;
        (console.mend)(&mut changed);
        let folder = scratch("changed");
        let (one, other, out) = (folder.join("one.gba"), folder.join("other.gba"), folder.join("out"));
        std::fs::write(&one, &rom).unwrap();
        std::fs::write(&other, &changed).unwrap();

        let (original, rebuilt, compared) = held_against(&options(one.clone(), other.clone(), None)).unwrap();
        assert_eq!((original.done, rebuilt.done, original.stopped.is_none()), (4, 4, true));
        assert_eq!(original.last.pixels[0], 0xff_0000, "it is red");
        assert!(matches!(compared.verdict, Verdict::Different(Some(at)) if at <= 2), "{:?}", compared.verdict);
        assert_eq!(compared.last, (240 * 160, 240 * 160));

        assert!(!boots(&options(one.clone(), other, Some(out.clone()))).unwrap());
        let read = |name: &str| png::decode(&std::fs::read(out.join(name)).unwrap()).unwrap();
        assert_eq!(read("original.png"), original.last);
        assert_eq!(read("rebuilt.png"), rebuilt.last);
        let shown = read("difference.png");
        assert!(shown.pixels.iter().all(|pixel| *pixel == 0xff_0000));
        assert!(boots(&options(one.clone(), one, None)).unwrap());
        let _ = std::fs::remove_dir_all(&folder);
    }
}
