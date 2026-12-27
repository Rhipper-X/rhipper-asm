//! What a frame's counts say of the PlayStation's parts: how much of its processor's and its GPU's
//! time the program used, and what the others did.

use crate::meter::{Console, Reading, Row, short};
use crate::profile::Part;

/// The counts, by their place in a [`Reading`].
///
/// The processor's cycles a frame has, and those the program only waited in: went round a loop
/// that reads what it waits for and does nothing.
pub const CYCLES: usize = 0;
pub const WAITED: usize = 1;
/// The processor's cycles the GPU was drawing in, and what it drew.
pub const DRAWING: usize = 2;
pub const PRIMITIVES: usize = 3;
pub const PIXELS: usize = 4;
/// The commands of the geometry engine.
pub const GEOMETRY: usize = 5;
/// The voices sounding as the frame ended.
pub const VOICES: usize = 6;
/// The macroblock decoder's words in, the drive's sectors, the DMA's bytes and the cycles it held
/// the processor off the bus.
pub const DECODED: usize = 7;
pub const SECTORS: usize = 8;
pub const MOVED: usize = 9;
pub const HELD: usize = 10;
/// The instructions run one at a time, not by compiled code.
pub const INTERPRETED: usize = 11;
/// The frames the host's graphics processor drew.
pub const THERE: usize = 12;

pub const CONSOLE: Console = Console { name: "PlayStation", rows };

/// The frames a figure is over, so that it can be read, and those a graph has.
const OVER: usize = 30;
const GRAPHED: usize = 120;

fn rows(readings: &[Reading]) -> Vec<Row> {
    let last = &readings[readings.len().saturating_sub(OVER)..];
    let graphed = &readings[readings.len().saturating_sub(GRAPHED)..];
    if last.is_empty() {
        return Vec::new();
    }
    let frames = last.len() as f64;
    let mean = |what: usize| last.iter().map(|r| r.counts[what]).sum::<u64>() as f64 / frames;
    let second = |what: usize| 1e3 * mean(what) * frames / f64::from(last.iter().map(|r| r.every).sum::<f32>()).max(1.0);
    let millis = |part: Part| last.iter().map(|r| r.parts[part as usize]).sum::<f32>() / last.len() as f32;
    let graph = |level: &dyn Fn(&Reading) -> f64| graphed.iter().map(|r| level(r).clamp(0.0, 1.0) as f32).collect::<Vec<f32>>();
    // Of the most there was in the graph: for what has no most of its own.
    let relative = |what: usize, least: u64| {
        let most = graphed.iter().map(|r| r.counts[what]).max().unwrap_or(0).max(least) as f64;
        graph(&|r| r.counts[what] as f64 / most)
    };

    let cycles = mean(CYCLES).max(1.0);
    let used = (cycles - mean(WAITED)).max(0.0);
    let drawing = mean(DRAWING).min(cycles);
    // The GPU's clock is eleven sevenths of the processor's.
    let gpu = |cycles: f64| short(cycles * 11.0 / 7.0);
    // What is left of the work once the devices' is taken out is the program's own code.
    let program = last
        .iter()
        .map(|r| r.took - [Part::Draw, Part::Sound, Part::Show, Part::Decode].map(|part| r.parts[part as usize]).iter().sum::<f32>())
        .sum::<f32>()
        / last.len() as f32;
    let of = |r: &Reading, n: u64| n as f64 / r.counts[CYCLES].max(1) as f64;
    vec![
        Row {
            name: "CPU",
            value: format!("{:.0}%", 100.0 * used / cycles),
            details: vec![
                format!("~{} / {} cycles", short(used), short(cycles)),
                format!("{:.1} ms here", program.max(0.0)),
                format!("{} interpreted", short(mean(INTERPRETED))),
            ],
            history: graph(&|r| 1.0 - of(r, r.counts[WAITED])),
        },
        Row {
            name: "GPU",
            value: format!("{:.0}%", 100.0 * drawing / cycles),
            details: vec![
                format!("{} / {} cycles", gpu(drawing), gpu(cycles)),
                if mean(THERE) > 0.0 {
                    format!("Vulkan, {:.1} + {:.1} ms here", millis(Part::Draw), millis(Part::Show))
                } else {
                    format!("{:.1} ms here", millis(Part::Draw))
                },
                format!("{} shapes, {} px", short(mean(PRIMITIVES)), short(mean(PIXELS))),
            ],
            history: graph(&|r| of(r, r.counts[DRAWING])),
        },
        Row { name: "GTE", value: short(mean(GEOMETRY)), details: vec!["commands a frame".to_owned()], history: relative(GEOMETRY, 100) },
        Row {
            name: "SPU",
            value: format!("{:.0} / 24", mean(VOICES)),
            details: vec!["voices".to_owned(), format!("{:.1} ms here", millis(Part::Sound))],
            history: graph(&|r| r.counts[VOICES] as f64 / 24.0),
        },
        Row {
            name: "MDEC",
            value: format!("{}B/s", short(4.0 * second(DECODED))),
            details: vec!["video in".to_owned(), format!("{:.1} ms here", millis(Part::Decode))],
            history: relative(DECODED, 1000),
        },
        Row {
            name: "CD-ROM",
            value: format!("{:.0}/s", second(SECTORS)),
            details: vec![format!("sectors, {}B/s", short(2048.0 * second(SECTORS))), "150/s at most".to_owned()],
            // A graph of a few sectors a frame would only flicker: the last eight frames'.
            history: (0..graphed.len())
                .map(|n| {
                    let near = &graphed[n.saturating_sub(7)..=n];
                    let read: u64 = near.iter().map(|r| r.counts[SECTORS]).sum();
                    let time: f32 = near.iter().map(|r| r.had).sum();
                    (read as f32 * 1e3 / time.max(1.0) / 150.0).min(1.0)
                })
                .collect(),
        },
        Row {
            name: "DMA",
            value: format!("{}B/s", short(second(MOVED))),
            details: vec![format!("holds the CPU {} cycles", short(mean(HELD)))],
            history: relative(MOVED, 1000),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of 564,480 cycles of which the program waited a quarter and the GPU drew half.
    #[test]
    fn the_processors_and_the_gpus_time_are_of_the_frames() {
        let mut reading = Reading { every: 16.7, took: 8.0, had: 16.7, ..Reading::default() };
        reading.parts[Part::Draw as usize] = 2.0;
        reading.counts[CYCLES] = 564_480;
        reading.counts[WAITED] = 141_120;
        reading.counts[DRAWING] = 282_240;
        let rows = rows(&[reading; 40]);
        let row = |name: &str| rows.iter().find(|row| row.name == name).unwrap();
        assert_eq!((row("CPU").value.as_str(), row("GPU").value.as_str()), ("75%", "50%"));
        assert_eq!(row("CPU").details[..2], ["~423k / 564k cycles", "6.0 ms here"]);
        assert_eq!(row("GPU").details[..2], ["444k / 887k cycles", "2.0 ms here"]);
        assert!(row("CPU").history.iter().all(|&level| (level - 0.75).abs() < 0.001) && row("CPU").history.len() == 40);
        assert!(super::rows(&[]).is_empty());
    }
}
