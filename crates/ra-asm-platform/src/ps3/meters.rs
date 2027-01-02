//! What a frame's counts say of the PlayStation 3's parts: how much of the main processor's time
//! its threads used, what the other processors ran, what the graphics chip drew and what that cost
//! this machine, and whether the sound output is taking its blocks. The parts keep their own
//! totals as they work; once a frame the differences are counted here, and only while the graphs
//! are looked at.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use super::kernel::{EACH, Kernel, State};
use crate::meter::{self, Console, Reading, Row, short};
use crate::profile::{self, Part};

/// The counts, by their place in a [`Reading`]: the instructions the main processor has time for
/// in a frame, those its threads ran, and how many threads there are and are ready to run.
pub const ROOM: usize = 0;
pub const PPU_RAN: usize = 1;
pub const THREADS: usize = 2;
pub const READY: usize = 3;
/// The instructions the other processors' threads ran, and how many of those there are.
pub const SPU_RAN: usize = 4;
pub const WORKERS: usize = 5;
/// The graphics chip's commands read, and what was drawn of them.
pub const COMMANDS: usize = 6;
pub const SHAPES: usize = 7;
pub const TRIANGLES: usize = 8;
/// The nanoseconds of this machine that went to placing vertices, to drawing, and to bringing the
/// memory up to date with the graphics processor.
pub const PLACE_NANOS: usize = 9;
pub const DRAW_NANOS: usize = 10;
pub const SETTLE_NANOS: usize = 11;
/// The periods the sound output took.
pub const PERIODS: usize = 12;
/// The frames the host's graphics processor drew.
pub const THERE: usize = 13;

pub const CONSOLE: Console = Console { name: "PlayStation 3", rows };

/// The frames a figure is over, so that it can be read, and those a graph has.
const OVER: usize = 30;
const GRAPHED: usize = 120;
/// The nanoseconds of a frame, and the samples of a period of the sound output.
const FRAME: u64 = 1_000_000_000 / 60;
const PERIOD: f64 = 128.0;

/// The parts' totals at the frame before.
#[derive(Clone, Copy, Default)]
struct Totals {
    ppu: u64,
    spu: u64,
    commands: u64,
    shapes: u64,
    triangles: u64,
    spent: [Duration; 3],
    periods: u64,
    flips: u64,
}

static BEFORE: Mutex<Totals> =
    Mutex::new(Totals { ppu: 0, spu: 0, commands: 0, shapes: 0, triangles: 0, spent: [Duration::ZERO; 3], periods: 0, flips: 0 });
/// Nothing was counted at the frame before, so the totals then are not known.
static APART: AtomicBool = AtomicBool::new(true);

/// A frame of the console is over: counts what its parts did in it.
pub fn frame(kernel: &Kernel) {
    if !meter::on() {
        APART.store(true, Ordering::Relaxed);
        return;
    }
    let draw = &kernel.rsx.draw;
    let now = Totals {
        ppu: kernel.threads.iter().map(|thread| thread.ppu.steps).sum(),
        spu: kernel.spus.workers.iter().map(|worker| worker.spu.steps).sum(),
        commands: kernel.rsx.commands,
        shapes: draw.shapes,
        triangles: draw.triangles,
        spent: draw.spent,
        periods: kernel.sound.taken,
        flips: kernel.rsx.flips,
    };
    let before = std::mem::replace(&mut *BEFORE.lock().unwrap_or_else(PoisonError::into_inner), now);
    // The first frame that is looked at has nothing to be compared with.
    if APART.swap(false, Ordering::Relaxed) {
        return;
    }
    // A thread that ended takes its count with it: the frame it ended in says a little less.
    let more = |now: u64, before: u64| now.saturating_sub(before);
    meter::add(ROOM, FRAME / EACH);
    meter::add(PPU_RAN, more(now.ppu, before.ppu));
    meter::add(THREADS, kernel.threads.iter().filter(|thread| thread.state != State::Done).count() as u64);
    meter::add(READY, kernel.threads.iter().filter(|thread| thread.state == State::Ready).count() as u64);
    meter::add(SPU_RAN, more(now.spu, before.spu));
    meter::add(WORKERS, kernel.spus.workers.len() as u64);
    meter::add(COMMANDS, more(now.commands, before.commands));
    meter::add(SHAPES, more(now.shapes, before.shapes));
    meter::add(TRIANGLES, more(now.triangles, before.triangles));
    let spent: [Duration; 3] = std::array::from_fn(|n| now.spent[n].saturating_sub(before.spent[n]));
    for (what, spent) in [PLACE_NANOS, DRAW_NANOS, SETTLE_NANOS].into_iter().zip(spent) {
        meter::add(what, spent.as_nanos() as u64);
    }
    profile::spent(Part::Draw, spent.iter().sum());
    meter::add(PERIODS, more(now.periods, before.periods));
    meter::add(THERE, u64::from(draw.gpu.is_some()));
    if now.flips > before.flips {
        meter::flip();
    }
}

fn rows(readings: &[Reading]) -> Vec<Row> {
    let last = &readings[readings.len().saturating_sub(OVER)..];
    let graphed = &readings[readings.len().saturating_sub(GRAPHED)..];
    if last.is_empty() {
        return Vec::new();
    }
    let frames = last.len() as f64;
    let mean = |what: usize| last.iter().map(|r| r.counts[what]).sum::<u64>() as f64 / frames;
    let millis = |what: usize| mean(what) / 1e6;
    let second = |what: usize| 1e3 * mean(what) * frames / f64::from(last.iter().map(|r| r.every).sum::<f32>()).max(1.0);
    let took = f64::from(last.iter().map(|r| r.took).sum::<f32>()) / frames;
    let graph = |level: &dyn Fn(&Reading) -> f64| graphed.iter().map(|r| level(r).clamp(0.0, 1.0) as f32).collect::<Vec<f32>>();
    let of = |r: &Reading, what: usize| r.counts[what] as f64 / r.counts[ROOM].max(1) as f64;
    // Of the most there was in the graph: for what has no most of its own.
    let relative = |what: usize, least: u64| {
        let most = graphed.iter().map(|r| r.counts[what]).max().unwrap_or(0).max(least) as f64;
        graph(&|r| r.counts[what] as f64 / most)
    };

    let room = mean(ROOM).max(1.0);
    let (ppu, spu) = (mean(PPU_RAN), mean(SPU_RAN));
    let drawing = millis(PLACE_NANOS) + millis(DRAW_NANOS) + millis(SETTLE_NANOS);
    vec![
        Row {
            name: "PPU",
            value: format!("{:.0}%", 100.0 * ppu / room),
            details: vec![
                format!("{} / {} instructions", short(ppu), short(room)),
                format!("{:.1} ms here", (took - drawing).max(0.0)),
                format!("{:.0} threads, {:.0} ready", mean(THREADS), mean(READY)),
            ],
            history: graph(&|r| of(r, PPU_RAN)),
        },
        Row {
            name: "RSX",
            value: format!("{} tri", short(mean(TRIANGLES))),
            details: vec![
                format!("{}, {drawing:.1} ms here", if mean(THERE) > 0.0 { "Vulkan" } else { "drawn by the host" }),
                format!("{} commands", short(mean(COMMANDS))),
                format!("{} shapes", short(mean(SHAPES))),
            ],
            history: relative(TRIANGLES, 100),
        },
        Row {
            name: "SPU",
            // Of one processor's time: several of them together run past the whole of it.
            value: format!("{:.0}%", 100.0 * spu / room),
            details: vec![format!("{} instructions", short(spu)), format!("{:.0} threads", mean(WORKERS))],
            history: graph(&|r| of(r, SPU_RAN)),
        },
        Row {
            name: "Sound",
            value: format!("{:.0} kHz", second(PERIODS) * PERIOD / 1e3),
            details: vec![format!("{:.1} blocks a frame", mean(PERIODS)), format!("{PERIOD:.0} samples each")],
            history: relative(PERIODS, 8),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frames_counts_are_said_of_each_part() {
        let mut reading = Reading { every: 33.4, took: 30.0, had: 16.7, ..Reading::default() };
        (reading.counts[ROOM], reading.counts[PPU_RAN], reading.counts[SPU_RAN]) = (8_333_333, 2_500_000, 833_333);
        (reading.counts[THREADS], reading.counts[READY], reading.counts[WORKERS]) = (41, 3, 2);
        (reading.counts[COMMANDS], reading.counts[SHAPES], reading.counts[TRIANGLES]) = (9_140, 412, 12_400);
        (reading.counts[PLACE_NANOS], reading.counts[DRAW_NANOS], reading.counts[SETTLE_NANOS]) = (2_000_000, 5_000_000, 1_000_000);
        (reading.counts[PERIODS], reading.counts[THERE]) = (6, 1);
        let rows = rows(&[reading; 40]);
        assert_eq!(rows.iter().map(|row| row.name).collect::<Vec<_>>(), ["PPU", "RSX", "SPU", "Sound"]);
        assert_eq!(rows.iter().map(|row| row.value.as_str()).collect::<Vec<_>>(), ["30%", "12.4k tri", "10%", "23 kHz"]);
        assert_eq!(rows[0].details, ["2.5M / 8.3M instructions", "22.0 ms here", "41 threads, 3 ready"]);
        assert_eq!(rows[1].details, ["Vulkan, 8.0 ms here", "9.1k commands", "412 shapes"]);
        assert!(rows.iter().all(|row| row.history.len() == 40));
        assert!((rows[0].history[0] - 0.3).abs() < 0.001 && (rows[1].history[0] - 1.0).abs() < 0.001, "{:?}", rows[0].history[0]);
        assert!(super::rows(&[]).is_empty());
    }
}
