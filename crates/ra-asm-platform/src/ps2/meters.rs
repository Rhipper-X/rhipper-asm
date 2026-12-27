//! What a frame's counts say of the PlayStation 2's parts: how much of each processor's time the
//! program used, what the others did, and what each cost this machine.

use crate::meter::{Console, Reading, Row, short};
use crate::profile::Part;

/// The counts, by their place in a [`Reading`]: the cycles a frame has, and the instructions each
/// processor ran in them.
pub const CYCLES: usize = 0;
pub const EE_RAN: usize = 1;
pub const IOP_RAN: usize = 2;
/// The nanoseconds of this machine the I/O processor and the devices took, from one turn in
/// [`SAMPLED`], and those the vector units did.
pub const IOP_NANOS: usize = 3;
pub const DEVICE_NANOS: usize = 4;
pub const VU_NANOS: usize = 5;
/// The vector units' programs and the pairs of instructions they ran.
pub const PROGRAMS: usize = 6;
pub const PAIRS: usize = 7;
/// What the synthesizer drew.
pub const PRIMITIVES: usize = 8;
pub const PIXELS: usize = 9;
/// The quadwords of the DMA controller.
pub const MOVED: usize = 10;
/// The instructions of the main processor run one at a time, not by compiled code.
pub const INTERPRETED: usize = 11;

/// The nanoseconds of this machine the DMA took, without what the synthesizer made of it. A vector
/// unit's programs, which its packets start, are in them.
pub const DMA_NANOS: usize = 12;
/// Those the synthesizer's drawing took while the console ran on.
pub const BESIDE_NANOS: usize = 13;
/// Those of the synthesizer's own thread, and those the console waited for it.
pub const GS_NANOS: usize = 14;
pub const WAIT_NANOS: usize = 15;
/// How fine the host's graphics processor drew up to each blank, or nothing where it did not.
pub const THERE: usize = 16;

/// One turn of the machine in so many is timed.
pub const SAMPLED: u32 = 16;

pub const CONSOLE: Console = Console { name: "PlayStation 2", rows };

/// The frames a figure is over, so that it can be read, and those a graph has.
const OVER: usize = 30;
const GRAPHED: usize = 120;
/// The synthesizer's pixels in a cycle, half of what it does without a texture, and its cycles to
/// one of the main processor's.
const PIPES: f64 = 8.0;
const GS_CLOCK: f64 = 0.5;

fn rows(readings: &[Reading]) -> Vec<Row> {
    let last = &readings[readings.len().saturating_sub(OVER)..];
    let graphed = &readings[readings.len().saturating_sub(GRAPHED)..];
    if last.is_empty() {
        return Vec::new();
    }
    let frames = last.len() as f64;
    let mean = |what: usize| last.iter().map(|r| r.counts[what]).sum::<u64>() as f64 / frames;
    let millis = |what: usize| mean(what) / 1e6;
    let part = |part: Part| f64::from(last.iter().map(|r| r.parts[part as usize]).sum::<f32>()) / frames;
    let took = f64::from(last.iter().map(|r| r.took).sum::<f32>()) / frames;
    let graph = |level: &dyn Fn(&Reading) -> f64| graphed.iter().map(|r| level(r).clamp(0.0, 1.0) as f32).collect::<Vec<f32>>();
    let of = |r: &Reading, n: f64| n / r.counts[CYCLES].max(1) as f64;
    let relative = |what: usize, least: u64| {
        let most = graphed.iter().map(|r| r.counts[what]).max().unwrap_or(0).max(least) as f64;
        graph(&|r| r.counts[what] as f64 / most)
    };

    let cycles = mean(CYCLES).max(1.0);
    let (ee, iop) = (mean(EE_RAN), mean(IOP_RAN));
    // What is left of the work once the others' is taken out is the main processor's.
    // The second vector unit and the synthesizer run beside it.
    let transfers = millis(DMA_NANOS);
    let others = millis(IOP_NANOS) + millis(DEVICE_NANOS) + transfers + millis(WAIT_NANOS);
    let filled = |pixels: f64| pixels / PIPES / GS_CLOCK;
    vec![
        Row {
            name: "EE",
            value: format!("{:.0}%", 100.0 * ee / cycles),
            details: vec![
                format!("{} / {} cycles", short(ee), short(cycles)),
                format!("{:.1} ms here", (took - others).max(0.0)),
                format!("{} interpreted", short(mean(INTERPRETED))),
            ],
            history: graph(&|r| of(r, r.counts[EE_RAN] as f64)),
        },
        Row {
            name: "GS",
            value: format!("{:.0}%", 100.0 * filled(mean(PIXELS)) / cycles),
            details: vec![
                if mean(THERE) > 0.0 {
                    format!("Vulkan {:.0}x, picture {:.1} ms", mean(THERE), part(Part::Show))
                } else {
                    format!("draw {:.1}, textures {:.1}, picture {:.1} ms", part(Part::Draw), part(Part::Decode), part(Part::Show))
                },
                format!("{:.1} + {:.1} ms beside, waited {:.1}", millis(GS_NANOS), millis(BESIDE_NANOS), millis(WAIT_NANOS)),
                format!("{} shapes, {} px", short(mean(PRIMITIVES)), short(mean(PIXELS))),
            ],
            history: graph(&|r| of(r, filled(r.counts[PIXELS] as f64))),
        },
        Row {
            name: "IOP",
            value: format!("{:.0}%", 800.0 * iop / cycles),
            details: vec![format!("{} / {} cycles", short(iop), short(cycles / 8.0)), format!("{:.1} ms here", millis(IOP_NANOS))],
            history: graph(&|r| of(r, 8.0 * r.counts[IOP_RAN] as f64)),
        },
        Row {
            name: "VU",
            value: format!("{:.0}%", 100.0 * mean(PAIRS) / cycles),
            details: vec![
                format!("{} programs, {} pairs", short(mean(PROGRAMS)), short(mean(PAIRS))),
                format!("{:.1} ms beside", millis(VU_NANOS)),
            ],
            history: graph(&|r| of(r, r.counts[PAIRS] as f64)),
        },
        Row {
            name: "DMA",
            value: format!("{}B", short(16.0 * mean(MOVED))),
            details: vec![format!("{transfers:.1} ms here"), format!("devices {:.1} ms", millis(DEVICE_NANOS))],
            history: relative(MOVED, 1000),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_no_other_part_took_is_the_main_processors() {
        let mut reading = Reading { every: 40.0, took: 30.0, had: 16.7, ..Reading::default() };
        reading.parts[Part::Draw as usize] = 12.0;
        reading.counts[WAIT_NANOS] = 12_000_000;
        (reading.counts[CYCLES], reading.counts[EE_RAN], reading.counts[IOP_RAN]) = (4_800_000, 1_200_000, 60_000);
        reading.counts[IOP_NANOS] = 3_000_000;
        reading.counts[PIXELS] = 1_920_000;
        let rows = rows(&[reading; 40]);
        assert_eq!(rows.iter().map(|row| row.value.as_str()).collect::<Vec<_>>(), ["25%", "10%", "10%", "0%", "0B"]);
        assert_eq!((rows[0].details[1].as_str(), rows[1].details[0].as_str()), ("15.0 ms here", "draw 12.0, textures 0.0, picture 0.0 ms"));
    }
}
