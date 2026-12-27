//! What the television shows of the graphics synthesizer's memory: the two read circuits the
//! privileged registers set up, and the fields an interlaced picture is made of. The memory may be
//! a copy of its own, for a picture that is made while the next one is drawn.

use std::collections::BTreeMap;
use std::sync::mpsc::Receiver;
use std::sync::{Mutex, PoisonError};

use super::draw::{self, MEMORY, PAGE, Pages};
use super::gs::{BGCOLOR, CSR, CSR_FIELD, DISPFB1, DISPFB2, DISPLAY1, DISPLAY2, FRESH, PMODE, SMODE2, field};
use super::layout::{self, bits_of};
use crate::host::Frame;

/// A picture, or where it comes once it is made.
pub(super) enum Picture {
    Made(Frame),
    /// Never locked: whoever has it is the only one to look.
    Coming(Mutex<Receiver<Frame>>),
}

impl Picture {
    pub(super) fn take(self) -> Frame {
        match self {
            Self::Made(frame) => frame,
            Self::Coming(from) => {
                let from = from.into_inner().unwrap_or_else(PoisonError::into_inner);
                from.recv().expect("the thread that makes the pictures is there")
            }
        }
    }
}

/// Whether two colours are as good as the same.
fn near(a: u32, b: u32) -> bool {
    a == b || [0, 8, 16].iter().all(|shift| (a >> shift & 0xff).abs_diff(b >> shift & 0xff) < 12)
}

/// `color` with each part of it held to what is between those of `a` and `b`.
fn between(color: u32, a: u32, b: u32) -> u32 {
    [0, 8, 16].iter().fold(0, |out, shift| {
        let part = |of: u32| of >> shift & 0xff;
        out | part(color).clamp(part(a).min(part(b)), part(a).max(part(b))) << shift
    })
}

/// The privileged registers.
#[derive(Clone)]
pub(super) struct Registers {
    /// All but the status register, by offset.
    pub(super) others: BTreeMap<u64, u64>,
    /// The status register, of which only the field matters here: its events are the console's.
    pub(super) csr: u64,
}

/// One read circuit: its buffer, the place and the size of its picture on the screen in pixels.
struct Circuit {
    base: usize,
    stride: usize,
    format: u32,
    from: (usize, usize),
    at: (usize, usize),
    size: (usize, usize),
}

impl Default for Registers {
    fn default() -> Self {
        Self { others: BTreeMap::new(), csr: FRESH }
    }
}

impl Registers {
    pub(super) fn read(&self, offset: u64) -> u64 {
        match offset & !0xf {
            CSR => self.csr,
            other => self.others.get(&other).copied().unwrap_or(0),
        }
    }

    fn circuit(&self, second: bool) -> Option<Circuit> {
        if self.read(PMODE) & if second { 2 } else { 1 } == 0 {
            return None;
        }
        let (dispfb, display) = if second { (self.read(DISPFB2), self.read(DISPLAY2)) } else { (self.read(DISPFB1), self.read(DISPLAY1)) };
        if display == 0 {
            return None;
        }
        let across = field(display, 23, 4) as usize + 1;
        // An interlaced display that reads every line in both fields shows each of them twice.
        let twice = if self.read(SMODE2) & 3 == 3 { 2 } else { 1 };
        let down = (field(display, 27, 2) as usize + 1) * twice;
        Some(Circuit {
            base: field(dispfb, 0, 9) as usize * 8192,
            stride: field(dispfb, 9, 6) as usize * 64,
            format: field(dispfb, 15, 5) as u32,
            from: (field(dispfb, 32, 11) as usize, field(dispfb, 43, 11) as usize),
            at: (field(display, 0, 12) as usize / across, field(display, 12, 11) as usize / down),
            size: ((field(display, 32, 12) as usize + 1) / across, (field(display, 44, 11) as usize + 1) / down),
        })
    }

    /// The pages the picture is read from.
    pub(super) fn shown(&self) -> Pages {
        let mut pages = Pages::default();
        for circuit in [self.circuit(false), self.circuit(true)].into_iter().flatten() {
            let lines = circuit.from.1..circuit.from.1 + circuit.size.1;
            for y in lines.clone().step_by(8).chain(lines.last()) {
                for x in (circuit.from.0..circuit.from.0 + circuit.size.0 + 63).step_by(64) {
                    pages.add(layout::place(circuit.format, circuit.base, circuit.stride, x, y).0 % MEMORY / PAGE);
                }
            }
        }
        pages
    }

    /// The circuits, with the picture's place on the screen and its size; nothing where they make
    /// none.
    fn laid(&self) -> Option<([Option<Circuit>; 2], [usize; 4])> {
        let circuits = [self.circuit(false), self.circuit(true)];
        let edges = |pick: fn(&Circuit) -> (usize, usize)| circuits.iter().flatten().map(pick);
        let left = edges(|c| c.at).map(|(x, _)| x).min().unwrap_or(0);
        let top = edges(|c| c.at).map(|(_, y)| y).min().unwrap_or(0);
        let width = edges(|c| (c.at.0 + c.size.0, 0)).map(|(x, _)| x).max().unwrap_or(0) - left;
        let height = edges(|c| (0, c.at.1 + c.size.1)).map(|(_, y)| y).max().unwrap_or(0) - top;
        (width != 0 && height != 0 && width <= 1024 && height <= 1100).then_some((circuits, [left, top, width, height]))
    }

    /// The picture's pixels across and down, with what `gpu/show.wgsl` makes it by where each is
    /// `scale` parts across and down; nothing where there is none.
    ///
    /// A field of an interlaced picture is a whole one here: its lines are drawn finer than those
    /// the other field has between them. Every other one is half a line lower.
    pub(super) fn screen(&self, scale: u32) -> Option<([u32; 2], [u32; 32])> {
        let (circuits, [left, top, width, height]) = self.laid()?;
        let mut out = [0; 32];
        for (circuit, out) in circuits.iter().zip(out.chunks_mut(12)) {
            if let Some(c) = circuit {
                let words = [c.base, c.stride, c.format as usize, 1, c.from.0, c.from.1, c.at.0, c.at.1, c.size.0, c.size.1];
                out.iter_mut().zip(words).for_each(|(out, word)| *out = word as u32);
            }
        }
        let odd = self.read(SMODE2) & 3 == 3 && self.csr & CSR_FIELD == 0;
        let lower = if odd { scale / 2 } else { 0 };
        let words = [left as u32, top as u32, width as u32, height as u32, self.read(PMODE) as u32, self.read(BGCOLOR) as u32 & 0xff_ffff];
        out[24..30].copy_from_slice(&words);
        out[30] = lower;
        Some(([width as u32, height as u32], out))
    }

    /// The picture of one field: what the two read circuits show of the memory whose words are
    /// `word`'s by the byte, the first mixed over the second; a black one before a program set
    /// them up.
    pub(super) fn frame(&self, word: impl Fn(usize) -> u32 + Sync) -> Frame {
        let Some((circuits, [left, top, width, height])) = self.laid() else { return Frame::new(640, 448) };
        let pmode = self.read(PMODE);
        let background = self.read(BGCOLOR) as u32 & 0xff_ffff;
        let mut frame = Frame::new(width as u32, height as u32);
        draw::share_rows(&mut frame.pixels, width, &|y, line| {
            let rows = circuits.each_ref().map(|circuit| {
                let c = circuit.as_ref()?;
                let y = (y + top).checked_sub(c.at.1).filter(|y| *y < c.size.1)?;
                Some(layout::row(c.format, c.base, c.stride, c.from.1 + y))
            });
            // Puts a circuit's part of the row into `line`, each pixel made of its colour and what is
            // there.
            let show = |n: usize, line: &mut [u32], mix: &dyn Fn(&mut [u32], &[u32])| {
                let (Some(c), Some(row)) = (&circuits[n], &rows[n]) else { return };
                let mask = u32::MAX >> (32 - bits_of(c.format));
                let mut colours = [0; 1024];
                let colours = &mut colours[..c.size.0];
                for (x, colour) in colours.iter_mut().enumerate() {
                    let (at, half) = row.at(c.from.0 + x);
                    let value = word(at) >> (8 * (at & 3) + if half { 4 } else { 0 });
                    *colour = draw::widened(value & mask, c.format);
                }
                let first = c.at.0 - left;
                mix(&mut line[first..first + c.size.0], colours);
            };
            let whole = |line: &mut [u32], colours: &[u32]| line.copy_from_slice(colours);
            line.fill(background);
            if pmode & 0x80 == 0 {
                show(1, line, &whole);
            }
            let fixed = (pmode & 0x20 != 0).then(|| field(pmode, 8, 8) as u32);
            // Nothing under it, or nothing of that seen: the first circuit as it is.
            if circuits[1].is_none() && pmode & 0x80 == 0 || fixed == Some(255) {
                show(0, line, &whole);
            } else {
                show(0, line, &|line, colours| {
                    for (under, over) in line.iter_mut().zip(colours) {
                        let alpha = fixed.unwrap_or((over >> 24) * 2).min(255);
                        let part = |shift: u32| ((over >> shift & 0xff) * alpha + (*under >> shift & 0xff) * (255 - alpha)) / 255;
                        *under = part(0) | part(8) << 8 | part(16) << 16;
                    }
                });
            }
            for pixel in line {
                *pixel = (*pixel & 0xff) << 16 | *pixel & 0xff00 | *pixel >> 16 & 0xff;
            }
        });
        frame
    }
}

#[derive(Default)]
pub(super) struct Television {
    /// The last two pictures of an interlaced screen, the newer first, and their fields.
    fields: [Option<(bool, Frame)>; 2],
}

impl Television {
    /// Forgets the last fields, for a picture that is made without them.
    pub(super) fn forget(&mut self) {
        self.fields = [None, None];
    }

    /// The picture as a person sees it. An interlaced screen whose fields a program draws one by
    /// one shows every other line at a time, half a line apart: its picture is the lines of the
    /// last two fields, but where something moved between them: there a line of the older is held
    /// to what is between its neighbours of the newer. The registers are those at the blank.
    pub(super) fn picture(&mut self, registers: &Registers, word: impl Fn(usize) -> u32 + Sync) -> Frame {
        let frame = registers.frame(word);
        if registers.read(SMODE2) & 3 != 3 {
            self.fields = [None, None];
            return frame;
        }
        // The blank that ended this field has the register at the next one's already.
        let odd = registers.csr & CSR_FIELD == 0;
        let (width, height) = (frame.width as usize, frame.height as usize);
        let [last, before] = &self.fields;
        let same =
            |held: &Option<(bool, Frame)>, of: bool| held.as_ref().is_some_and(|(o, f)| *o == of && f.pixels.len() == frame.pixels.len());
        let woven = same(last, !odd) && same(before, odd);
        let mut out = Frame::new(width as u32, height as u32 * 2);
        let line = |y: usize| y * width..(y + 1) * width;
        draw::share_rows(&mut out.pixels, 2 * width, &|y, pair| {
            let (first, second) = pair.split_at_mut(width);
            let (own, other) = if odd { (second, first) } else { (first, second) };
            own.copy_from_slice(&frame.pixels[line(y)]);
            // The lines of this field above and below the other's line.
            let (above, below) = if odd { (y.saturating_sub(1), y) } else { (y, (y + 1).min(height - 1)) };
            // A row that is the same as two fields ago all along needs no look at each pixel.
            let unmoved = |y: usize| before.as_ref().is_some_and(|(_, f)| f.pixels[line(y)] == frame.pixels[line(y)]);
            if let Some((_, last)) = last
                && woven
                && unmoved(above)
                && unmoved(below)
            {
                other.copy_from_slice(&last.pixels[line(y)]);
                return;
            }
            for (x, out) in other.iter_mut().enumerate() {
                let (a, b) = (frame.pixels[above * width + x], frame.pixels[below * width + x]);
                let still = |y: usize, now: u32| before.as_ref().is_some_and(|(_, f)| near(f.pixels[y * width + x], now));
                *out = match last {
                    Some((_, last)) if woven && still(above, a) && still(below, b) => last.pixels[y * width + x],
                    Some((_, last)) if woven => between(last.pixels[y * width + x], a, b),
                    _ => (a & b) + ((a ^ b) >> 1 & 0x7f_7f7f),
                };
            }
        });
        self.fields.swap(0, 1);
        self.fields[0] = Some((odd, frame));
        out
    }
}
