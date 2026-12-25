//! What a run spends each frame, for the graphs over its window: how long the frame took this
//! machine and the parts of that, and what the console's own parts did in it. The window says when
//! a frame is over ([`frame`]), the devices count as they work ([`add`]), and a console says what
//! its counts mean ([`console`]). Nothing is counted while nobody looks.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::profile;

/// The counts a console has room for.
pub const COUNTS: usize = 12;
/// The frames kept: ten seconds of them.
const KEPT: usize = 600;

/// How much is shown over the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    None,
    Graphs,
    Detailed,
}

static WATCHED: AtomicBool = AtomicBool::new(false);
static MODE: AtomicU8 = AtomicU8::new(Mode::Detailed as u8);
static COUNTED: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static FLIPPED: AtomicBool = AtomicBool::new(false);
static FRAMES: Mutex<Frames> = Mutex::new(Frames { ended: None, waited: 0, nanos: [0; profile::PARTS], kept: VecDeque::new() });
static CONSOLE: Mutex<Option<Console>> = Mutex::new(None);

struct Frames {
    ended: Option<Instant>,
    /// The nanoseconds the frame before waited for its time, which its showing took and no work.
    waited: u64,
    nanos: [u64; profile::PARTS],
    kept: VecDeque<Reading>,
}

/// One frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// The milliseconds from the frame before to this one, those of them that were work, and
    /// those the console shows a frame for.
    pub every: f32,
    pub took: f32,
    pub had: f32,
    /// The milliseconds of the work by [`profile::Part`]. Showing is the frame before's.
    pub parts: [f32; profile::PARTS],
    /// What the console's devices counted.
    pub counts: [u64; COUNTS],
    /// The program showed another of its pictures.
    pub flipped: bool,
}

/// A part of the console as it is shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Row {
    pub name: &'static str,
    /// The one figure that says how busy it is, and the rest there is to say.
    pub value: String,
    pub details: Vec<String>,
    /// How busy it was in each of the frames, `0.0..=1.0`, the last the newest.
    pub history: Vec<f32>,
}

/// A console's name and what its frames say of its parts.
#[derive(Clone, Copy)]
pub struct Console {
    pub name: &'static str,
    pub rows: fn(&[Reading]) -> Vec<Row>,
}

/// The console whose devices count from here on.
pub fn console(console: Console) {
    *CONSOLE.lock().unwrap_or_else(PoisonError::into_inner) = Some(console);
}

/// The console that counts, when it has said so.
pub fn shown() -> Option<Console> {
    *CONSOLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// There is something that shows the frames.
pub fn watch() {
    WATCHED.store(true, Ordering::Relaxed);
}

pub fn mode() -> Mode {
    match MODE.load(Ordering::Relaxed) {
        0 => Mode::None,
        1 => Mode::Graphs,
        _ => Mode::Detailed,
    }
}

/// Goes on to the next mode: the details, nothing, the graphs.
pub fn cycle() {
    let next = match mode() {
        Mode::None => {
            // What was kept before the pause is no part of what comes.
            let mut frames = FRAMES.lock().unwrap_or_else(PoisonError::into_inner);
            (frames.ended, frames.kept) = (None, VecDeque::new());
            Mode::Graphs
        }
        Mode::Graphs => Mode::Detailed,
        Mode::Detailed => Mode::None,
    };
    MODE.store(next as u8, Ordering::Relaxed);
}

/// Whether the frames are looked at.
pub fn on() -> bool {
    WATCHED.load(Ordering::Relaxed) && MODE.load(Ordering::Relaxed) != 0
}

/// Counts `amount` more of `what`. The run's thread alone counts, so nothing is locked.
pub fn add(what: usize, amount: u64) {
    if on() {
        COUNTED[what].store(COUNTED[what].load(Ordering::Relaxed) + amount, Ordering::Relaxed);
    }
}

/// The program shows another of its pictures from this frame on.
pub fn flip() {
    FLIPPED.store(true, Ordering::Relaxed);
}

/// A frame is over: the console shows it for `had`, and the run `waited` for its time.
pub fn frame(had: Duration, waited: Duration) {
    if !on() {
        return;
    }
    let now = Instant::now();
    let nanos = profile::nanos();
    let counts = std::array::from_fn(|n| COUNTED[n].swap(0, Ordering::Relaxed));
    let flipped = FLIPPED.swap(false, Ordering::Relaxed);
    let mut frames = FRAMES.lock().unwrap_or_else(PoisonError::into_inner);
    let millis = |time: Duration| time.as_secs_f32() * 1e3;
    if let Some(ended) = frames.ended {
        let every = now - ended;
        let reading = Reading {
            every: millis(every),
            took: millis(every.saturating_sub(waited)),
            had: millis(had),
            parts: std::array::from_fn(|n| {
                let wait = if n == profile::Part::Show as usize { frames.waited } else { 0 };
                nanos[n].saturating_sub(frames.nanos[n] + wait) as f32 / 1e6
            }),
            counts,
            flipped,
        };
        if frames.kept.len() == KEPT {
            frames.kept.pop_front();
        }
        frames.kept.push_back(reading);
    }
    (frames.ended, frames.nanos, frames.waited) = (Some(now), nanos, waited.as_nanos() as u64);
}

/// The last frames, the newest last.
pub fn readings() -> Vec<Reading> {
    FRAMES.lock().unwrap_or_else(PoisonError::into_inner).kept.iter().copied().collect()
}

/// What the last frames say together.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Summary {
    /// The frames a second over the last one, and in the slowest hundredth of all there are.
    pub rate: f32,
    pub low: f32,
    /// The pictures of the program's own a second, where it says when it shows another.
    pub pictures: f32,
    /// How fast the run goes, `1.0` the console's speed.
    pub speed: f32,
    /// The milliseconds of work a frame, over the last second and the most of all there are.
    pub took: f32,
    pub worst: f32,
    pub had: f32,
}

pub fn summary(readings: &[Reading]) -> Summary {
    let last = &readings[readings.len().saturating_sub(60)..];
    let time: f32 = last.iter().map(|r| r.every).sum();
    if time <= 0.0 {
        return Summary::default();
    }
    let count = last.len() as f32;
    let mut every: Vec<f32> = readings.iter().map(|r| r.every).collect();
    every.sort_unstable_by(|a, b| b.total_cmp(a));
    every.truncate(readings.len().div_ceil(100));
    Summary {
        rate: 1e3 * count / time,
        low: 1e3 * every.len() as f32 / every.iter().sum::<f32>(),
        pictures: 1e3 * last.iter().filter(|r| r.flipped).count() as f32 / time,
        speed: last.iter().map(|r| r.had).sum::<f32>() / time,
        took: last.iter().map(|r| r.took).sum::<f32>() / count,
        worst: readings.iter().map(|r| r.took).fold(0.0, f32::max),
        had: last.iter().map(|r| r.had).sum::<f32>() / count,
    }
}

/// `n` in at most four figures: `412`, `9.1k`, `565k`, `1.2M`.
pub fn short(n: f64) -> String {
    match n {
        n if n < 999.5 => format!("{n:.0}"),
        n if n < 99_950.0 => format!("{:.1}k", n / 1e3),
        n if n < 999_500.0 => format!("{:.0}k", n / 1e3),
        n => format!("{:.1}M", n / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::{Reading, short, summary};

    #[test]
    fn a_second_of_frames_is_summed_up() {
        let mut readings = vec![Reading { every: 20.0, took: 5.0, had: 20.0, ..Reading::default() }; 200];
        for (n, reading) in readings.iter_mut().enumerate() {
            reading.flipped = n % 2 == 0;
        }
        (readings[10].every, readings[10].took) = (60.0, 60.0);
        readings[11].every = 40.0;
        let s = summary(&readings);
        assert!((s.rate - 50.0).abs() < 0.01 && (s.pictures - 25.0).abs() < 0.01 && (s.speed - 1.0).abs() < 0.001, "{s:?}");
        assert!((s.low - 20.0).abs() < 0.01, "two frames of the two hundred, 100 ms: {s:?}");
        assert!((s.took - 5.0).abs() < 0.01 && (s.worst - 60.0).abs() < 0.01, "{s:?}");
        assert_eq!(summary(&[]), super::Summary::default());
    }

    #[test]
    fn a_count_is_said_in_four_figures() {
        assert_eq!([0.0, 412.0, 9_140.0, 564_480.0, 1_234_567.0].map(short), ["0", "412", "9.1k", "564k", "1.2M"]);
    }
}
