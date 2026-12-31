//! The Atari Lynx: a 65C02 whose programs run from its 64 KB of memory, Suzy, which draws scaled
//! sprites into it and multiplies, and Mikey, with the timers, the sound and the display. The
//! cartridge is no memory of the processor's: a program is read from it a byte at a time.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Seen};
use crate::m6502::{Bus, Core, Kind, length, table};
use crate::sound::{Mixer, RATE};
use crate::trace::{Origin, Trace, regions};
use crate::{Beside, Machine};

const WIDTH: usize = 160;
const HEIGHT: usize = 102;
/// The clock's ticks in a picture of this machine; the program chooses its own rate.
const FRAME: u64 = 16_000_000 / 60;

#[derive(Debug, Clone, Copy, Default)]
struct Timer {
    backup: u8,
    control: u8,
    count: u8,
    done: bool,
    borrowed: bool,
}

impl Timer {
    /// Counts one down; whether it went below zero.
    fn count(&mut self) -> bool {
        self.borrowed = false;
        if self.control & 8 == 0 || self.done && self.control & 0x10 == 0 {
            return false;
        }
        if self.count > 0 {
            self.count -= 1;
            return false;
        }
        self.done = true;
        self.borrowed = true;
        if self.control & 0x10 != 0 {
            self.count = self.backup;
        }
        true
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    timer: Timer,
    volume: i8,
    taps: u8,
    out: i8,
    shift: u16,
}

impl Voice {
    fn step(&mut self) {
        let taps = u16::from(self.taps & 0x3f) | u16::from(self.taps >> 6) << 10 | u16::from(self.timer.control & 0x80);
        let bit = u16::from((self.shift & taps).count_ones() & 1 == 0);
        self.shift = (self.shift << 1 | bit) & 0xfff;
        let by = if bit != 0 { self.volume } else { self.volume.saturating_neg() };
        self.out = if self.timer.control & 0x20 != 0 { self.out.saturating_add(by) } else { by };
    }
}

/// Which counter ticks each that is linked: 0 to 2 to 4, and 1, 3, 5, 7 and the four voices round.
const AFTER: [usize; 12] = [2, 3, 4, 5, 12, 7, 12, 8, 9, 10, 11, 1];

struct Mikey {
    timers: [Timer; 8],
    voices: [Voice; 4],
    attenuation: [u8; 4],
    pan: u8,
    quiet: u8,
    irq: u8,
    serial: u8,
    received: Option<u8>,
    sending: Option<(u8, u8)>,
    direction: u8,
    port: u8,
    display: u8,
    display_at: u16,
    green: [u8; 16],
    blue_red: [u8; 16],
    /// The line that is shown next, if one is, and where its picture is.
    line: Option<usize>,
    line_at: u16,
    before: u8,
    pixels: Vec<u32>,
    shown: Vec<u32>,
    micros: u32,
    mixer: Mixer,
}

impl Mikey {
    fn control(&self, n: usize) -> u8 {
        if n < 8 { self.timers[n].control } else { self.voices[n - 8].timer.control }
    }

    fn count(&mut self, n: usize, ram: &[u8]) {
        let mut n = n;
        loop {
            let borrowed = if n < 8 { self.timers[n].count() } else { self.voices[n - 8].timer.count() };
            if !borrowed {
                return;
            }
            match n {
                0 => self.end_line(ram),
                2 => {
                    self.shown.clone_from(&self.pixels);
                    self.before = 3;
                }
                4 => self.serial_step(),
                8.. => self.voices[n - 8].step(),
                _ => {}
            }
            if n < 8 && n != 4 && self.timers[n].control & 0x80 != 0 {
                self.irq |= 1 << n;
            }
            let next = AFTER[n];
            if next == 12 || self.control(next) & 7 != 7 {
                return;
            }
            n = next;
        }
    }

    fn serial_step(&mut self) {
        if let Some((byte, left)) = self.sending {
            // What it sends it also hears: there is one wire.
            self.sending = (left > 1).then_some((byte, left - 1));
            if left == 1 {
                self.received = Some(byte);
            }
        }
        if self.serial & 0x80 != 0 && self.sending.is_none() || self.serial & 0x40 != 0 && self.received.is_some() {
            self.irq |= 0x10;
        }
    }

    fn end_line(&mut self, ram: &[u8]) {
        if self.before > 0 {
            self.before -= 1;
            if self.before == 0 {
                self.line = Some(0);
                self.line_at = self.display_at & 0xfffc;
                if self.display & 2 != 0 {
                    self.line_at = self.line_at.wrapping_add(3);
                }
            }
            return;
        }
        let Some(line) = self.line else { return };
        let flip = self.display & 2 != 0;
        let row = &mut self.pixels[line * WIDTH..][..WIDTH];
        if self.display & 1 == 0 {
            row.fill(0);
        } else {
            for (i, two) in row.chunks_mut(2).enumerate() {
                let i = i as u16;
                let at = if flip { self.line_at.wrapping_sub(i) } else { self.line_at.wrapping_add(i) };
                let byte = ram[usize::from(at)];
                let pens = if flip { [byte & 15, byte >> 4] } else { [byte >> 4, byte & 15] };
                for (pixel, pen) in two.iter_mut().zip(pens) {
                    let (green, both) = (self.green[usize::from(pen)], self.blue_red[usize::from(pen)]);
                    *pixel = u32::from(both & 15) * 17 << 16 | u32::from(green & 15) * 17 << 8 | u32::from(both >> 4) * 17;
                }
            }
        }
        self.line_at = if flip { self.line_at.wrapping_sub(80) } else { self.line_at.wrapping_add(80) };
        self.line = (line + 1 < HEIGHT).then_some(line + 1);
    }

    /// A microsecond.
    fn step(&mut self, ram: &[u8]) {
        self.micros = self.micros.wrapping_add(1);
        // The bits that are zero now are the clocks that tick.
        let clocks = self.micros.trailing_zeros();
        for n in 0..12 {
            let control = self.control(n);
            if control & 8 != 0 && control & 7 != 7 && u32::from(control & 7) <= clocks {
                self.count(n, ram);
            }
        }
        if self.micros & 3 == 0 {
            let mut both = [0.0f32; 2];
            for (n, voice) in self.voices.iter().enumerate() {
                let level = f32::from(voice.out) / 128.0 * 0.25;
                for (side, out) in both.iter_mut().enumerate() {
                    // The left is in the high half of each of these.
                    let half = 4 * (1 - side);
                    if self.quiet >> (half + n) & 1 == 0 {
                        let part = if self.pan >> (half + n) & 1 != 0 { f32::from(self.attenuation[n] >> half & 15) / 15.0 } else { 1.0 };
                        *out += level * part;
                    }
                }
            }
            self.mixer.add(both, 1.0);
        }
    }

    fn read(&mut self, at: u8) -> u8 {
        let of_timer = |t: &Timer, what: u8| match what {
            0 => t.backup,
            1 => t.control,
            2 => t.count,
            _ => u8::from(t.done) << 3 | u8::from(t.borrowed),
        };
        match at {
            0..0x20 => of_timer(&self.timers[usize::from(at >> 2)], at & 3),
            0x20..0x40 => {
                let v = &self.voices[usize::from(at >> 3 & 3)];
                match at & 7 {
                    0 => v.volume as u8,
                    1 => v.taps,
                    2 => v.out as u8,
                    3 => v.shift as u8,
                    4 => v.timer.backup,
                    5 => v.timer.control,
                    6 => v.timer.count,
                    _ => (v.shift >> 4) as u8 & 0xf0 | of_timer(&v.timer, 3),
                }
            }
            0x40..0x44 => self.attenuation[usize::from(at & 3)],
            0x44 => self.pan,
            0x50 => self.quiet,
            0x80 | 0x81 => self.irq,
            0x84 | 0x85 => 0xff,
            0x86 => 0x80,
            0x88 => 1,
            // Nothing is plugged in, and the display's rest signal goes with its lines.
            0x8b => self.direction & self.port | !self.direction & 0x15 | u8::from(self.line.is_some()) << 3 & !self.direction,
            0x8c => 0x20 | u8::from(self.sending.is_none()) << 7 | u8::from(self.received.is_some()) << 6,
            0x8d => self.received.take().unwrap_or(0),
            0xa0..0xb0 => self.green[usize::from(at & 15)],
            0xb0..0xc0 => self.blue_red[usize::from(at & 15)],
            _ => 0xff,
        }
    }

    fn write(&mut self, at: u8, value: u8) {
        let to_timer = |t: &mut Timer, what: u8| match what {
            0 => t.backup = value,
            1 => {
                t.control = value & 0xbf;
                if value & 0x48 != 0 {
                    t.done = false;
                }
            }
            2 => t.count = value,
            _ => {
                t.done = value & 8 != 0;
                t.borrowed = value & 1 != 0;
            }
        };
        match at {
            0..0x20 => to_timer(&mut self.timers[usize::from(at >> 2)], at & 3),
            0x20..0x40 => {
                let v = &mut self.voices[usize::from(at >> 3 & 3)];
                match at & 7 {
                    0 => v.volume = value as i8,
                    1 => v.taps = value,
                    2 => v.out = value as i8,
                    3 => v.shift = v.shift & 0xf00 | u16::from(value),
                    4 => v.timer.backup = value,
                    5 => to_timer(&mut v.timer, 1),
                    6 => v.timer.count = value,
                    _ => {
                        v.shift = v.shift & 0xff | u16::from(value & 0xf0) << 4;
                        to_timer(&mut v.timer, 3);
                    }
                }
            }
            0x40..0x44 => self.attenuation[usize::from(at & 3)] = value,
            0x44 => self.pan = value,
            0x50 => self.quiet = value,
            0x80 => self.irq &= !value,
            0x81 => self.irq |= value,
            0x8a => self.direction = value,
            0x8b => self.port = value,
            0x8c => self.serial = value,
            0x8d => self.sending = Some((value, 11)),
            0x92 => self.display = value,
            0x94 => self.display_at = self.display_at & 0xff00 | u16::from(value),
            0x95 => self.display_at = self.display_at & 0xff | u16::from(value) << 8,
            0xa0..0xb0 => self.green[usize::from(at & 15)] = value,
            0xb0..0xc0 => self.blue_red[usize::from(at & 15)] = value,
            _ => {}
        }
    }
}

/// Suzy's registers, by their low addresses.
mod reg {
    pub(super) const TILT_SUM: usize = 0x02;
    pub(super) const LEFT: usize = 0x04;
    pub(super) const TOP: usize = 0x06;
    pub(super) const VIDEO: usize = 0x08;
    pub(super) const COLLISIONS: usize = 0x0a;
    pub(super) const NEXT: usize = 0x10;
    pub(super) const DATA: usize = 0x12;
    pub(super) const X: usize = 0x14;
    pub(super) const Y: usize = 0x16;
    pub(super) const WIDE: usize = 0x18;
    pub(super) const HIGH: usize = 0x1a;
    pub(super) const STRETCH: usize = 0x1c;
    pub(super) const TILT: usize = 0x1e;
    pub(super) const DEPOSIT: usize = 0x24;
    pub(super) const WIDE_START: usize = 0x28;
    pub(super) const HIGH_START: usize = 0x2a;
    pub(super) const BLOCK: usize = 0x2c;
    pub(super) const DIVISOR: usize = 0x56;
    pub(super) const PRODUCT: usize = 0x60;
    pub(super) const SUM: usize = 0x6c;
    pub(super) const GO: usize = 0x91;
    pub(super) const SYSTEM: usize = 0x92;
}

/// The bits of a sprite's line.
struct Bits {
    at: u16,
    left: u32,
    byte: u8,
    have: u32,
}

impl Bits {
    fn take(&mut self, ram: &[u8], count: u32) -> Option<u8> {
        self.left = self.left.checked_sub(count)?;
        let mut out = 0;
        for _ in 0..count {
            if self.have == 0 {
                self.byte = ram[usize::from(self.at)];
                self.at = self.at.wrapping_add(1);
                self.have = 8;
            }
            self.have -= 1;
            out = out << 1 | self.byte >> self.have & 1;
        }
        Some(out)
    }
}

struct Suzy {
    regs: [u8; 256],
    pens: [u8; 16],
    joystick: u8,
    switches: u8,
    overflow: bool,
    unsafe_: bool,
}

impl Suzy {
    fn word(&self, at: usize) -> u16 {
        u16::from_le_bytes([self.regs[at], self.regs[at + 1]])
    }

    fn set_word(&mut self, at: usize, value: u16) {
        self.regs[at..at + 2].copy_from_slice(&value.to_le_bytes());
    }

    fn long(&self, at: usize) -> u32 {
        u32::from(self.word(at + 2)) << 16 | u32::from(self.word(at))
    }

    fn set_long(&mut self, at: usize, value: u32) {
        self.regs[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn read(&self, at: u8, busy: bool) -> u8 {
        match at {
            0x88 => 1,
            0x92 => {
                let kept = self.regs[reg::SYSTEM] & 0x18;
                u8::from(busy) | kept | u8::from(self.unsafe_) << 2 | u8::from(self.overflow) << 6
            }
            0xb0 => {
                if self.regs[reg::SYSTEM] & 8 == 0 {
                    self.joystick
                } else {
                    self.joystick & 15 | (self.joystick & 0x50) << 1 | (self.joystick & 0xa0) >> 1
                }
            }
            0xb1 => self.switches,
            _ => self.regs[usize::from(at)],
        }
    }

    fn write(&mut self, at: u8, value: u8) {
        let place = usize::from(at);
        self.regs[place] = value;
        // The low half of a pair clears its high one.
        if at & 1 == 0 && matches!(at, 0..0x30 | 0x52..0x58 | 0x60..0x64 | 0x6c..0x70) {
            self.regs[place + 1] = 0;
        }
        match at {
            0x55 => self.multiply(),
            0x63 => self.divide(),
            0x6c => self.overflow = false,
            0x92 if value & 4 != 0 => self.unsafe_ = false,
            _ => {}
        }
    }

    fn multiply(&mut self) {
        let signed = self.regs[reg::SYSTEM] & 0x80 != 0;
        // Its idea of a sign has 8000 as a positive number.
        let part = |v: u16| if signed && v.wrapping_sub(1) & 0x8000 != 0 { (true, v.wrapping_neg()) } else { (false, v) };
        let ((minus, a), (other, b)) = (part(self.word(0x54)), part(self.word(0x52)));
        let mut product = u32::from(a) * u32::from(b);
        if minus != other {
            product = product.wrapping_neg();
        }
        self.set_long(reg::PRODUCT, product);
        if self.regs[reg::SYSTEM] & 0x40 != 0 {
            let (sum, over) = self.long(reg::SUM).overflowing_add(product);
            self.overflow = over;
            self.set_long(reg::SUM, sum);
        }
    }

    fn divide(&mut self) {
        let (number, by) = (self.long(reg::PRODUCT), u32::from(self.word(reg::DIVISOR)));
        self.overflow = by == 0;
        self.set_long(0x52, number.checked_div(by).unwrap_or(u32::MAX));
        self.set_long(reg::SUM, number.checked_rem(by).unwrap_or(0));
    }

    /// Draws the list of sprites, and gives the ticks it takes.
    fn draw(&mut self, ram: &mut [u8]) -> u64 {
        let mut ticks = 0;
        // A list that goes round would hold a real one up too.
        for _ in 0..4096 {
            let mut at = self.word(reg::NEXT);
            if at & 0xff00 == 0 {
                break;
            }
            self.set_word(reg::BLOCK, at);
            let mut byte = || {
                let value = ram[usize::from(at)];
                at = at.wrapping_add(1);
                value
            };
            for i in 0x80..0x83 {
                self.regs[i] = byte();
            }
            let mut words = |suzy: &mut Self, list: &[usize]| {
                for to in list {
                    let word = u16::from_le_bytes([byte(), byte()]);
                    suzy.set_word(*to, word);
                }
            };
            words(self, &[reg::NEXT]);
            ticks += 5 * 6;
            let how = self.regs[0x81];
            if how & 4 != 0 {
                continue;
            }
            words(self, &[reg::DATA, reg::X, reg::Y]);
            let depth = how >> 4 & 3;
            let more: &[usize] =
                [&[][..], &[reg::WIDE, reg::HIGH], &[reg::WIDE, reg::HIGH, reg::STRETCH], &[reg::WIDE, reg::HIGH, reg::STRETCH, reg::TILT]]
                    [usize::from(depth)];
            words(self, more);
            if how & 8 == 0 {
                for i in 0..8 {
                    let two = byte();
                    self.pens[2 * i] = two >> 4;
                    self.pens[2 * i + 1] = two & 15;
                }
            }
            ticks += 14 * 6 + self.sprite(ram, depth);
        }
        ticks
    }

    fn sprite(&mut self, ram: &mut [u8], depth: u8) -> u64 {
        let [first, how, collide] = [self.regs[0x80], self.regs[0x81], self.regs[0x82]];
        let (deep, kind) = (u32::from(first >> 6) + 1, first & 7);
        let collides = collide & 0x20 == 0 && self.regs[reg::SYSTEM] & 0x20 == 0 && kind != 1 && kind != 5;
        let (video, collisions) = (self.word(reg::VIDEO), self.word(reg::COLLISIONS));
        let mut found = 0;
        let mut seen = false;
        let mut ticks = 0;
        let start = match (how & 1 != 0, how & 2 != 0) {
            (false, false) => 0,
            (false, true) => 1,
            (true, true) => 2,
            (true, false) => 3,
        };
        let mut data = self.word(reg::DATA);
        self.set_word(reg::TILT_SUM, 0);
        let mut signs = None;
        'quarters: for quarter in (0..4).map(|i| (start + i) & 3) {
            let right = (quarter < 2) != (first & 0x20 != 0);
            let down = matches!(quarter, 0 | 3) != (first & 0x10 != 0);
            let (first_right, first_down) = *signs.get_or_insert((right, down));
            let (over, under) = (if right { 1 } else { -1 }, if down { 1 } else { -1 });
            let mut y = i32::from(self.word(reg::Y).wrapping_sub(self.word(reg::TOP)) as i16);
            if down != first_down {
                y += under;
            }
            let mut high = if down { self.word(reg::HIGH_START) } else { 0 };
            loop {
                high = high.wrapping_add(self.word(reg::HIGH));
                let rows = high >> 8;
                high &= 0xff;
                let length = u16::from(ram[usize::from(data)]);
                ticks += 4;
                if length < 2 {
                    data = data.wrapping_add(1);
                    if length == 0 {
                        break 'quarters;
                    }
                    break;
                }
                ticks += u64::from(length) * 3;
                for _ in 0..rows {
                    if (0..HEIGHT as i32).contains(&y) {
                        let mut x = i32::from(self.word(reg::X).wrapping_sub(self.word(reg::LEFT)) as i16);
                        if right != first_right {
                            x += over;
                        }
                        let mut wide = if right { self.word(reg::WIDE_START) } else { 0 };
                        let mut bits = Bits { at: data.wrapping_add(1), left: u32::from(length - 1) * 8, byte: 0, have: 0 };
                        let row = y as u16 * 80;
                        let put = |ram: &mut [u8], pen: u8, of: u16, x: i32| {
                            let at = usize::from(of.wrapping_add(row).wrapping_add(x as u16 / 2));
                            let shift = if x & 1 == 0 { 4 } else { 0 };
                            let old = ram[at] >> shift & 15;
                            ram[at] = ram[at] & !(15 << shift) | pen << shift;
                            old
                        };
                        // What a run of the line is: how many pixels, and whether they are one.
                        let (mut left, mut same) = (0u32, None);
                        loop {
                            if left == 0 {
                                if how & 0x80 != 0 {
                                    left = bits.left / deep;
                                    if left == 0 {
                                        break;
                                    }
                                } else {
                                    let (Some(literal), Some(count)) = (bits.take(ram, 1), bits.take(ram, 4)) else { break };
                                    if literal == 0 && count == 0 {
                                        break;
                                    }
                                    left = u32::from(count) + 1;
                                    same = None;
                                    if literal == 0 {
                                        same = bits.take(ram, deep);
                                        if same.is_none() {
                                            break;
                                        }
                                    }
                                }
                            }
                            left -= 1;
                            let Some(dot) = same.or_else(|| bits.take(ram, deep)) else { break };
                            let pen = self.pens[usize::from(dot)];
                            wide = wide.wrapping_add(self.word(reg::WIDE));
                            let count = wide >> 8;
                            wide &= 0xff;
                            for _ in 0..count {
                                if (0..WIDTH as i32).contains(&x) {
                                    seen = true;
                                    ticks += 3;
                                    let (draws, hits) = match kind {
                                        0 => (true, pen != 14),
                                        1 => (true, false),
                                        2 => (pen != 0 && pen != 15, pen != 0 && pen != 14),
                                        3 => (pen != 0 && pen != 15, pen != 0),
                                        4 => (pen != 0, pen != 0),
                                        5 => (pen != 0, false),
                                        _ => (pen != 0, pen != 0 && pen != 14),
                                    };
                                    if draws {
                                        let old = put(ram, pen, video, x);
                                        if kind == 6 {
                                            put(ram, pen ^ old, video, x);
                                        }
                                    }
                                    if hits && collides {
                                        let old = put(ram, collide & 15, collisions, x);
                                        if kind != 0 {
                                            found = found.max(old);
                                        }
                                    }
                                }
                                x += over;
                            }
                        }
                    }
                    y += under;
                    if depth > 1 {
                        self.set_word(reg::WIDE, self.word(reg::WIDE).wrapping_add(self.word(reg::STRETCH)));
                    }
                    if depth > 2 {
                        let sum = self.word(reg::TILT_SUM).wrapping_add(self.word(reg::TILT));
                        self.set_word(reg::X, self.word(reg::X).wrapping_add((sum as i16 >> 8) as u16));
                        self.set_word(reg::TILT_SUM, sum & 0xff);
                    }
                }
                if self.regs[reg::SYSTEM] & 0x10 != 0 && depth > 1 {
                    self.set_word(reg::HIGH, self.word(reg::HIGH).wrapping_add(self.word(reg::STRETCH).wrapping_mul(rows)));
                }
                data = data.wrapping_add(length);
            }
        }
        let deposit = usize::from(self.word(reg::BLOCK).wrapping_add(self.word(reg::DEPOSIT)));
        if collides && kind != 0 {
            ram[deposit] = found;
        }
        if self.regs[reg::GO] & 4 != 0 {
            ram[deposit] = ram[deposit] & 0x7f | u8::from(!seen) << 7;
        }
        ticks
    }
}

struct Board {
    rom: Vec<u8>,
    boot: Vec<u8>,
    ram: Vec<u8>,
    origin: Origin,
    map: u8,
    mikey: Mikey,
    suzy: Suzy,
    /// The cartridge's address: which of its 256 pieces, and where in it.
    piece: u8,
    offset: usize,
    strobe: bool,
    on: bool,
    ticks: u64,
    micro: u64,
    last: u16,
    /// Until when Suzy has the memory.
    busy: u64,
    asleep: bool,
    /// The bytes of the instruction that runs, which are no copy of anything when they are read.
    code: std::ops::Range<u16>,
}

impl Board {
    fn tick(&mut self, ticks: u64) {
        self.ticks += ticks;
        while self.micro + 16 <= self.ticks {
            self.micro += 16;
            self.mikey.step(&self.ram);
        }
    }

    fn cart(&mut self, step: bool) -> u8 {
        let size = self.rom.len() / 256;
        let place = usize::from(self.piece) * size + self.offset % size;
        let value = self.rom[place];
        if step {
            self.offset = (self.offset + 1) & 0x7ff;
            self.origin.read(place, value);
        }
        value
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        // An access beside the last one is a short one.
        self.tick(if at & 0xff00 == self.last & 0xff00 { 4 } else { 5 });
        self.last = at;
        match at {
            0xfc00..=0xfcff if self.map & 1 == 0 => match at as u8 {
                0xb2 => self.cart(true),
                low => self.suzy.read(low, self.busy > self.ticks),
            },
            0xfd00..=0xfdff if self.map & 2 == 0 => self.mikey.read(at as u8),
            0xfe00..=0xfff7 if self.map & 4 == 0 => self.boot[usize::from(at - 0xfe00)],
            0xfffa.. if self.map & 8 == 0 => self.boot[usize::from(at - 0xfe00)],
            0xfff9 => self.map,
            _ => {
                let value = self.ram[usize::from(at)];
                if !self.code.contains(&at) {
                    self.origin.read_copy(usize::from(at), value);
                }
                value
            }
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        self.tick(if at & 0xff00 == self.last & 0xff00 { 4 } else { 5 });
        self.last = at;
        match at {
            0xfc00..=0xfcff if self.map & 1 == 0 => {
                self.suzy.write(at as u8, value);
                if at == 0xfc91 && value & 1 != 0 {
                    self.busy = self.ticks + self.suzy.draw(&mut self.ram);
                }
            }
            0xfd00..=0xfdff if self.map & 2 == 0 => match at as u8 {
                0x87 => {
                    let strobe = value & 1 != 0;
                    if strobe {
                        self.offset = 0;
                        if !self.strobe {
                            self.piece = self.piece << 1 | self.mikey.port >> 1 & 1;
                        }
                    }
                    self.strobe = strobe;
                    self.on = value & 2 != 0;
                }
                0x91 => self.asleep = true,
                low => self.mikey.write(low, value),
            },
            0xfe00..=0xfff7 if self.map & 4 == 0 => {}
            0xfff9 => self.map = value,
            0xfffa.. if self.map & 8 == 0 => {}
            _ => {
                self.ram[usize::from(at)] = value;
                self.origin.write(usize::from(at), value);
            }
        }
    }
}

/// The console.
pub struct Lynx {
    core: Core,
    board: Board,
    /// The file, which may have 64 bytes of an emulator's before the ROM.
    file: Vec<u8>,
    header: usize,
    until: u64,
    trace: Trace,
}

impl Lynx {
    pub fn new(file: Vec<u8>, beside: Beside) -> Result<Self, String> {
        let header = if file.starts_with(b"LYNX") { 64 } else { 0 };
        let rom = file.get(header..).unwrap_or_default().to_vec();
        if rom.is_empty() || !rom.len().is_multiple_of(256) {
            return Err(format!("{} bytes are no 256 pieces", rom.len()));
        }
        let boot =
            beside.bios.filter(|b| b.len() == 512).ok_or("the console starts with its own ROM of 512 bytes, which `--bios` gives")?;
        let voice = Voice::default();
        let mikey = Mikey {
            timers: [Timer::default(); 8],
            voices: [voice; 4],
            attenuation: [0xff; 4],
            pan: 0,
            quiet: 0,
            irq: 0,
            serial: 0,
            received: None,
            sending: None,
            direction: 0,
            port: 0,
            display: 0,
            display_at: 0,
            green: [0; 16],
            blue_red: [0; 16],
            line: None,
            line_at: 0,
            before: 0,
            pixels: vec![0; WIDTH * HEIGHT],
            shown: vec![0; WIDTH * HEIGHT],
            micros: 0,
            mixer: Mixer::new(250_000.0),
        };
        let mut regs = [0; 256];
        regs[reg::WIDE_START] = 0x80;
        regs[reg::HIGH_START] = 0x80;
        let board = Board {
            rom,
            boot,
            ram: vec![0; 0x1_0000],
            origin: Origin::new(0x1_0000),
            map: 0,
            mikey,
            suzy: Suzy { regs, pens: std::array::from_fn(|i| i as u8), joystick: 0, switches: 0, overflow: false, unsafe_: false },
            piece: 0,
            offset: 0,
            strobe: false,
            on: true,
            ticks: 0,
            micro: 0,
            last: 0,
            busy: 0,
            asleep: false,
            code: 0..0,
        };
        let mut lynx = Self { core: Core::new(Kind::Cmos), board, file, header, until: 0, trace: Trace::default() };
        lynx.core.reset(&mut lynx.board);
        Ok(lynx)
    }

    fn step(&mut self) {
        let board = &mut self.board;
        self.core.irq = board.mikey.irq != 0;
        if board.asleep {
            // Until Suzy is done, or something else wants the processor.
            if board.busy > board.ticks && !self.core.irq {
                board.tick(16);
                return;
            }
            board.asleep = false;
        }
        let pc = self.core.pc;
        let opcode = board.ram[usize::from(pc)];
        // The maker's loader, which only the maker can encrypt, has a sum of the whole cartridge,
        // and where it is another one it stays in a jump to itself, `if (!Z)`. A console does so
        // for good; here a changed cartridge goes on.
        let stays = opcode == 0xd0 && board.ram[usize::from(pc.wrapping_add(1))] == 0xfe && self.core.p & 2 == 0;
        if stays && pc < 0x0800 && board.origin.around(usize::from(pc)).is_none() {
            self.core.p |= 2;
        }
        board.code = pc..pc.saturating_add(length(Kind::Cmos, opcode) as u16);
        if self.trace.on() {
            let from_ram = pc < 0xfe00 || board.map & 4 != 0;
            match board.origin.around(usize::from(pc)).filter(|_| from_ram && !self.core.irq) {
                Some(place) => self.trace.note(self.header + place, u32::from(pc), 0),
                None => {
                    if from_ram && !self.core.irq {
                        self.trace.note_outside(u32::from(pc));
                    }
                    self.trace.cut();
                }
            }
        }
        self.core.step(board);
    }
}

impl Whole for Lynx {
    fn frame(&mut self) -> bool {
        self.until += FRAME;
        while self.board.ticks < self.until && self.board.on {
            self.step();
        }
        self.board.on
    }

    fn picture(&self) -> Frame {
        // Twice as large: it is a small one.
        let (w, h) = (WIDTH as u32 * 2, HEIGHT as u32 * 2);
        let shown = &self.board.mikey.shown;
        let pixels = (0..w * h).map(|i| shown[(i / w / 2) as usize * WIDTH + (i % w / 2) as usize]).collect();
        Frame { width: w, height: h, pixels }
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.mikey.mixer.take(), RATE)
    }

    /// The first two buttons are A and B, select and the shoulders the two options, start pause.
    fn hold(&mut self, port: usize, state: pad::State) {
        if port != 0 {
            return;
        }
        let order = [
            pad::CROSS,
            pad::SQUARE | pad::CIRCLE,
            pad::R1 | pad::TRIANGLE,
            pad::L1 | pad::SELECT,
            pad::RIGHT,
            pad::LEFT,
            pad::DOWN,
            pad::UP,
        ];
        self.board.suzy.joystick = order.iter().enumerate().fold(0, |all, (i, button)| all | u8::from(state.buttons & button != 0) << i);
        self.board.suzy.switches = u8::from(state.buttons & pad::START != 0);
    }
}

#[rustfmt::skip]
const NAMES: &[(&str, &str)] = &[
    ("TILTACUM", "U8(0xfc02)"), ("HOFF", "U8(0xfc04)"), ("HOFF_HIGH", "U8(0xfc05)"), ("VOFF", "U8(0xfc06)"),
    ("VOFF_HIGH", "U8(0xfc07)"), ("VIDBAS", "U8(0xfc08)"), ("VIDBAS_HIGH", "U8(0xfc09)"), ("COLLBAS", "U8(0xfc0a)"),
    ("COLLBAS_HIGH", "U8(0xfc0b)"), ("SCBNEXT", "U8(0xfc10)"), ("SCBNEXT_HIGH", "U8(0xfc11)"), ("COLLOFF", "U8(0xfc24)"),
    ("HSIZOFF", "U8(0xfc28)"), ("VSIZOFF", "U8(0xfc2a)"), ("MATHD", "U8(0xfc52)"), ("MATHC", "U8(0xfc53)"),
    ("MATHB", "U8(0xfc54)"), ("MATHA", "U8(0xfc55)"), ("MATHP", "U8(0xfc56)"), ("MATHN", "U8(0xfc57)"),
    ("MATHH", "U8(0xfc60)"), ("MATHG", "U8(0xfc61)"), ("MATHF", "U8(0xfc62)"), ("MATHE", "U8(0xfc63)"),
    ("MATHM", "U8(0xfc6c)"), ("MATHL", "U8(0xfc6d)"), ("MATHK", "U8(0xfc6e)"), ("MATHJ", "U8(0xfc6f)"),
    ("SPRINIT", "U8(0xfc83)"), ("SUZYBUSEN", "U8(0xfc90)"), ("SPRGO", "U8(0xfc91)"), ("SPRSYS", "U8(0xfc92)"),
    ("JOYSTICK", "U8(0xfcb0)"), ("SWITCHES", "U8(0xfcb1)"), ("RCART0", "U8(0xfcb2)"), ("RCART1", "U8(0xfcb3)"),
    ("TIM0BKUP", "U8(0xfd00)"), ("TIM0CTLA", "U8(0xfd01)"), ("TIM2BKUP", "U8(0xfd08)"), ("TIM2CTLA", "U8(0xfd09)"),
    ("ATTEN_A", "U8(0xfd40)"), ("ATTEN_B", "U8(0xfd41)"), ("ATTEN_C", "U8(0xfd42)"), ("ATTEN_D", "U8(0xfd43)"),
    ("MPAN", "U8(0xfd44)"), ("MSTEREO", "U8(0xfd50)"), ("INTRST", "U8(0xfd80)"), ("INTSET", "U8(0xfd81)"),
    ("SYSCTL1", "U8(0xfd87)"), ("IODIR", "U8(0xfd8a)"), ("IODAT", "U8(0xfd8b)"), ("SERCTL", "U8(0xfd8c)"),
    ("SERDAT", "U8(0xfd8d)"), ("SDONEACK", "U8(0xfd90)"), ("CPUSLEEP", "U8(0xfd91)"), ("DISPCTL", "U8(0xfd92)"),
    ("PBKUP", "U8(0xfd93)"), ("DISPADR", "U8(0xfd94)"), ("DISPADR_HIGH", "U8(0xfd95)"), ("MAPCTL", "U8(0xfff9)"),
];

impl Machine for Lynx {
    fn console(&self) -> &'static str {
        "lynx"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        vec![
            ("processor", "65C02".to_owned()),
            ("cartridge", format!("256 pieces of {} bytes", self.board.rom.len() / 256)),
            ("header", if self.header == 0 { "no" } else { "yes" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn program(&self) -> Program {
        let regions = regions(&self.trace.pieces(), self.file.len(), "load");
        let mut program = Program {
            cpus: vec![table(Kind::Cmos)],
            rom: self.file.clone(),
            regions,
            seeds: Vec::new(),
            seen: Seen::default(),
            names: NAMES,
        };
        program.seen = self.trace.seen(&program);
        program
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suzy() -> Suzy {
        Suzy { regs: [0; 256], pens: [0; 16], joystick: 0, switches: 0, overflow: false, unsafe_: false }
    }

    #[test]
    fn suzy_multiplies_and_divides() {
        let mut suzy = suzy();
        suzy.regs[reg::SYSTEM] = 0x80;
        for (at, value) in [(0x52, 0xfe), (0x53, 0xff), (0x54, 7), (0x55, 0)] {
            suzy.write(at, value);
        }
        assert_eq!(suzy.long(reg::PRODUCT) as i32, -14);
        for (at, value) in [(0x56, 10), (0x57, 0), (0x60, 0xe8), (0x61, 3), (0x62, 0), (0x63, 0)] {
            suzy.write(at, value);
        }
        assert_eq!((suzy.long(0x52), suzy.long(reg::SUM)), (100, 0));
    }

    #[test]
    fn a_sprite_is_scaled_and_told_of_what_it_hits() {
        let mut suzy = suzy();
        let mut ram = vec![0; 0x1_0000];
        suzy.set_word(reg::VIDEO, 0x2000);
        suzy.set_word(reg::COLLISIONS, 0x6000);
        suzy.set_word(reg::DEPOSIT, 0xffff);
        suzy.set_word(reg::WIDE_START, 0x80);
        suzy.set_word(reg::HIGH_START, 0x80);
        suzy.set_word(reg::NEXT, 0x0400);
        // Four bits a pixel, a normal sprite, all literal, twice as large, at 2, 1.
        let block = [0xc4, 0x90, 0x03, 0, 0, 0, 5, 2, 0, 1, 0, 0, 2, 0, 2, 0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef];
        ram[0x400..0x400 + block.len()].copy_from_slice(&block);
        ram[0x500..0x503].copy_from_slice(&[2, 0x50, 0]);
        ram[0x6000 + 80 + 1] = 0x70;
        suzy.draw(&mut ram);
        assert_eq!(ram[0x2000 + 80..0x2000 + 84], [0, 0x55, 0, 0]);
        assert_eq!(ram[0x2000 + 160..0x2000 + 164], [0, 0x55, 0, 0]);
        assert_eq!((ram[0x3ff], ram[0x6000 + 81]), (7, 0x33));
    }
}
