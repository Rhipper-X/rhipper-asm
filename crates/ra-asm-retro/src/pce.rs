//! The PC Engine, or TurboGrafx-16: a `HuC6280`, which has the sound and a timer inside, the
//! `HuC6270` that draws a tiled plane and 64 sprites from its own memory, and the `HuC6260` that
//! has the colours and the clock of a pixel.

use ra_asm_platform::host::Frame;
use ra_asm_platform::pad;
use ra_asm_platform::play::Whole;

use crate::code::{Program, Region, Seed, Seen};
use crate::m6502::{Bus, Core, Kind, table};
use crate::sound::{Mixer, RATE};
use crate::trace::Trace;
use crate::{Beside, Machine};

/// The cycles of a line, at the processor's fast clock, and where in it the picture ends.
const LINE: u32 = 455;
const PICTURE_ENDS: u32 = 370;
const PICTURE_STARTS: u32 = 48;
/// The first line that is shown, counted from the vertical sync, and how many are.
const TOP: usize = 20;
const HEIGHT: usize = 240;
/// The most dots a line is given.
const WIDEST: usize = 1024;

mod status {
    pub(super) const COLLISION: u8 = 1;
    pub(super) const OVERFLOW: u8 = 2;
    pub(super) const RASTER: u8 = 4;
    pub(super) const SPRITES_COPIED: u8 = 8;
    pub(super) const COPIED: u8 = 16;
    pub(super) const BLANK: u8 = 32;
}

/// The registers of the video chip.
mod reg {
    pub(super) const WRITE_AT: usize = 0;
    pub(super) const READ_AT: usize = 1;
    pub(super) const DATA: usize = 2;
    pub(super) const CONTROL: usize = 5;
    pub(super) const RASTER: usize = 6;
    pub(super) const SCROLL_X: usize = 7;
    pub(super) const SCROLL_Y: usize = 8;
    pub(super) const SIZES: usize = 9;
    pub(super) const SYNC_ACROSS: usize = 10;
    pub(super) const ACROSS: usize = 11;
    pub(super) const SYNC_DOWN: usize = 12;
    pub(super) const DOWN: usize = 13;
    pub(super) const COPY: usize = 15;
    pub(super) const COPY_FROM: usize = 16;
    pub(super) const COPY_TO: usize = 17;
    pub(super) const COPY_COUNT: usize = 18;
    pub(super) const SPRITES_AT: usize = 19;
}

struct Video {
    memory: Vec<u16>,
    regs: [u16; 32],
    select: usize,
    buffer: u16,
    status: u8,
    sprites: [u16; 256],
    copy_sprites: bool,
    line: usize,
    /// The raster counter, which is 64 on the first line of the picture.
    raster: usize,
    /// The line of the plane that is drawn.
    plane: u16,
    first: usize,
    /// The colours, and the chip's own registers.
    colours: [u16; 512],
    colour_at: usize,
    clock: u8,
    pixels: Vec<u32>,
    widths: [usize; HEIGHT],
    shown: Frame,
    done: bool,
    palette: Vec<u32>,
}

impl Video {
    fn new() -> Self {
        let level = |v: usize| (v * 255 / 7) as u32;
        Self {
            memory: vec![0; 0x8000],
            regs: [0; 32],
            select: 0,
            buffer: 0,
            status: 0,
            sprites: [0; 256],
            copy_sprites: false,
            line: 0,
            raster: 0,
            plane: 0,
            first: usize::MAX,
            colours: [0; 512],
            colour_at: 0,
            clock: 0,
            pixels: vec![0; WIDEST * HEIGHT],
            widths: [256; HEIGHT],
            shown: Frame::new(256, HEIGHT as u32),
            done: false,
            palette: (0..512).map(|c| level(c >> 3 & 7) << 16 | level(c >> 6) << 8 | level(c & 7)).collect(),
        }
    }

    fn irq(&self) -> bool {
        let control = self.regs[reg::CONTROL] as u8;
        // The low four enables are in the order of the chip's own list, not of the status.
        let mut asked = control & 7;
        asked |= if control & 8 != 0 { status::BLANK } else { 0 };
        let copy = self.regs[reg::COPY] as u8;
        asked |= if copy & 1 != 0 { status::SPRITES_COPIED } else { 0 } | if copy & 2 != 0 { status::COPIED } else { 0 };
        self.status & asked != 0
    }

    fn read_word(&self, at: u16) -> u16 {
        self.memory.get(usize::from(at)).copied().unwrap_or(0)
    }

    fn write_word(&mut self, at: u16, value: u16) {
        if let Some(word) = self.memory.get_mut(usize::from(at)) {
            *word = value;
        }
    }

    fn step(&self) -> u16 {
        [1, 32, 64, 128][usize::from(self.regs[reg::CONTROL] >> 11 & 3)]
    }

    fn write(&mut self, at: u16, value: u8) {
        match at & 3 {
            0 => self.select = usize::from(value & 31),
            2 => {
                let r = &mut self.regs[self.select];
                *r = *r & 0xff00 | u16::from(value);
                self.changed(false);
            }
            3 => {
                let r = &mut self.regs[self.select];
                *r = *r & 0xff | u16::from(value) << 8;
                self.changed(true);
            }
            _ => {}
        }
    }

    fn changed(&mut self, high: bool) {
        match self.select {
            reg::READ_AT if high => self.buffer = self.read_word(self.regs[reg::READ_AT]),
            reg::DATA if high => {
                self.write_word(self.regs[reg::WRITE_AT], self.regs[reg::DATA]);
                self.regs[reg::WRITE_AT] = self.regs[reg::WRITE_AT].wrapping_add(self.step());
            }
            reg::SCROLL_Y => self.plane = self.regs[reg::SCROLL_Y] & 0x1ff,
            reg::COPY_COUNT if high => {
                let how = self.regs[reg::COPY];
                let step = |down: bool| if down { 0xffff } else { 1u16 };
                loop {
                    let value = self.read_word(self.regs[reg::COPY_FROM]);
                    self.write_word(self.regs[reg::COPY_TO], value);
                    self.regs[reg::COPY_FROM] = self.regs[reg::COPY_FROM].wrapping_add(step(how & 4 != 0));
                    self.regs[reg::COPY_TO] = self.regs[reg::COPY_TO].wrapping_add(step(how & 8 != 0));
                    let (left, over) = self.regs[reg::COPY_COUNT].overflowing_sub(1);
                    self.regs[reg::COPY_COUNT] = left;
                    if over {
                        break;
                    }
                }
                self.status |= status::COPIED;
            }
            reg::SPRITES_AT => self.copy_sprites = true,
            _ => {}
        }
    }

    fn read(&mut self, at: u16) -> u8 {
        match at & 3 {
            0 => std::mem::take(&mut self.status),
            2 => self.buffer as u8,
            3 => {
                let high = (self.buffer >> 8) as u8;
                if self.select == reg::DATA {
                    self.regs[reg::READ_AT] = self.regs[reg::READ_AT].wrapping_add(self.step());
                    self.buffer = self.read_word(self.regs[reg::READ_AT]);
                }
                high
            }
            _ => 0,
        }
    }

    fn colour_write(&mut self, at: u16, value: u8) {
        let value = u16::from(value);
        match at & 7 {
            0 => self.clock = value as u8,
            2 => self.colour_at = self.colour_at & 0x100 | usize::from(value),
            3 => self.colour_at = self.colour_at & 0xff | usize::from(value & 1) << 8,
            4 => self.colours[self.colour_at] = self.colours[self.colour_at] & 0x100 | value,
            5 => {
                self.colours[self.colour_at] = self.colours[self.colour_at] & 0xff | (value & 1) << 8;
                self.colour_at = (self.colour_at + 1) & 0x1ff;
            }
            _ => {}
        }
    }

    fn colour_read(&mut self, at: u16) -> u8 {
        match at & 7 {
            4 => self.colours[self.colour_at] as u8,
            5 => {
                let high = (self.colours[self.colour_at] >> 8) as u8 | 0xfe;
                self.colour_at = (self.colour_at + 1) & 0x1ff;
                high
            }
            _ => 0xff,
        }
    }

    /// The first line of the picture and the one after its last.
    fn span(&self) -> (usize, usize) {
        let sync = usize::from(self.regs[reg::SYNC_DOWN]);
        let start = (sync & 31) + 1 + (sync >> 8) + 2;
        (start, (start + usize::from(self.regs[reg::DOWN] & 0x1ff) + 1).min(262))
    }

    /// The end of the picture in a line: the counters go on to the next one.
    fn end_line(&mut self) {
        self.line += 1;
        let lines = if self.clock & 4 != 0 { 263 } else { 262 };
        if self.line >= lines {
            self.line = 0;
            self.end_frame();
        }
        let (start, end) = self.span();
        if self.line == start {
            self.first = start;
        }
        self.raster = (self.line + lines - start) % lines + 64;
        if self.raster == usize::from(self.regs[reg::RASTER] & 0x3ff) && self.regs[reg::CONTROL] & 4 != 0 {
            self.status |= status::RASTER;
        }
        if self.line == end {
            if self.regs[reg::CONTROL] & 8 != 0 {
                self.status |= status::BLANK;
            }
            if self.copy_sprites || self.regs[reg::COPY] & 0x10 != 0 {
                self.copy_sprites = false;
                for i in 0..256 {
                    self.sprites[usize::from(i)] = self.read_word(self.regs[reg::SPRITES_AT].wrapping_add(i));
                }
                self.status |= status::SPRITES_COPIED;
            }
        }
    }

    fn end_frame(&mut self) {
        // As wide as most of its lines.
        let width = self.widths.iter().copied().max_by_key(|w| self.widths.iter().filter(|o| *o == w).count()).unwrap_or(256);
        let mut frame = Frame::new(width as u32, HEIGHT as u32);
        for (y, row) in frame.pixels.chunks_mut(width).enumerate() {
            let from = &self.pixels[y * WIDEST..][..WIDEST];
            if self.widths[y] == width {
                row.copy_from_slice(&from[..width]);
            } else {
                row.iter_mut().enumerate().for_each(|(x, p)| *p = from[x * self.widths[y] / width]);
            }
        }
        self.shown = frame;
        self.done = true;
    }

    fn draw(&mut self) {
        let (start, end) = self.span();
        let inside = (start..end).contains(&self.line);
        if self.line == start {
            self.plane = self.regs[reg::SCROLL_Y] & 0x1ff;
        } else if inside {
            self.plane = (self.plane + 1) & 0x1ff;
        }
        let control = self.regs[reg::CONTROL];
        let width = (usize::from(self.regs[reg::ACROSS] & 0x7f) + 1) * 8;
        let mut line = [0u16; WIDEST + 16];
        if inside && control & 0x80 != 0 {
            self.plane_line(&mut line[..width + 16]);
        }
        let mut dots = [0u16; WIDEST];
        dots[..width].copy_from_slice(&line[..width]);
        if inside && control & 0x40 != 0 {
            self.sprite_line(&mut dots[..width]);
        }
        let Some(y) = self.line.checked_sub(TOP).filter(|y| *y < HEIGHT) else { return };
        // What a television shows of a line depends on the clock of a dot alone.
        let shown = [256, 352, 512, 512][usize::from(self.clock & 3)];
        let edge = shown.max(width.min(shown + 32));
        let border = self.palette[usize::from(self.colours[0x100] & 0x1ff)];
        let left = (edge - width.min(edge)) / 2;
        let row = &mut self.pixels[y * WIDEST..][..edge];
        row.fill(border);
        if inside {
            for (to, dot) in row[left..].iter_mut().zip(&dots[..width]) {
                *to = self.palette[usize::from(self.colours[usize::from(*dot)] & 0x1ff)];
            }
        }
        self.widths[y] = edge;
    }

    fn plane_line(&self, line: &mut [u16]) {
        let sizes = self.regs[reg::SIZES];
        let across = [32, 64, 128, 128][usize::from(sizes >> 4 & 3)];
        let down = if sizes & 0x40 != 0 { 64 } else { 32 };
        let (x, y) = (self.regs[reg::SCROLL_X] & 0x3ff, self.plane);
        let row = y / 8 % down * across;
        let shift = usize::from(x & 7);
        let count = line.len() / 8;
        for i in 0..count {
            let entry = self.read_word(row + (x / 8 + i as u16) % across);
            let tile = (entry & 0xfff) * 16 + (y & 7);
            let (low, high) = (self.read_word(tile), self.read_word(tile + 8));
            if low | high == 0 {
                continue;
            }
            let palette = entry >> 12 << 4;
            for bit in 0..8 {
                let Some(to) = (i * 8 + bit).checked_sub(shift) else { continue };
                let s = 7 - bit;
                let dot = low >> s & 1 | (low >> (s + 8) & 1) << 1 | (high >> s & 1) << 2 | (high >> (s + 8) & 1) << 3;
                if dot != 0 {
                    line[to] = palette | dot;
                }
            }
        }
    }

    fn sprite_line(&mut self, dots: &mut [u16]) {
        // For each dot, the sprite that has it: the first in the list.
        let mut taken = [0u16; WIDEST];
        let mut of_first = [false; WIDEST];
        let mut cells = 0;
        let line = self.line - self.span().0 + 64;
        for (n, sprite) in self.sprites.chunks(4).enumerate() {
            let [y, x, pattern, how] = [sprite[0] & 0x3ff, sprite[1] & 0x3ff, sprite[2] >> 1 & 0x3ff, sprite[3]];
            let high = [16, 32, 64, 64][usize::from(how >> 12 & 3)];
            let Some(mut into) = line.checked_sub(usize::from(y)).filter(|d| *d < high) else { continue };
            let wide = usize::from(how >> 8 & 1) + 1;
            if how & 0x8000 != 0 {
                into = high - 1 - into;
            }
            // Large sprites start at a round pattern.
            let pattern = (usize::from(pattern) & !(wide - 1) & !((high / 16 - 1) << 1)) + into / 16 * 2;
            for column in 0..wide {
                if cells == 16 {
                    if self.regs[reg::CONTROL] & 2 != 0 {
                        self.status |= status::OVERFLOW;
                    }
                    return self.lay(dots, &taken);
                }
                cells += 1;
                let cell = pattern + if how & 0x800 != 0 { wide - 1 - column } else { column };
                let at = (cell * 64 + into % 16) as u16;
                let planes: [u16; 4] = std::array::from_fn(|p| self.read_word(at.wrapping_add(16 * p as u16)));
                if planes == [0; 4] {
                    continue;
                }
                for i in 0..16 {
                    let Some(to) = (usize::from(x) + column * 16 + i).checked_sub(32).filter(|t| *t < dots.len()) else { continue };
                    let bit = if how & 0x800 != 0 { i } else { 15 - i };
                    let dot = planes.iter().enumerate().fold(0, |all, (p, word)| all | (word >> bit & 1) << p);
                    if dot == 0 {
                        continue;
                    }
                    if taken[to] == 0 {
                        taken[to] = 0x100 | (how & 15) << 4 | dot | (how & 0x80) << 8;
                        of_first[to] = n == 0;
                    } else if of_first[to] && self.regs[reg::CONTROL] & 1 != 0 {
                        self.status |= status::COLLISION;
                    }
                }
            }
        }
        self.lay(dots, &taken);
    }

    fn lay(&self, dots: &mut [u16], sprites: &[u16]) {
        for (dot, sprite) in dots.iter_mut().zip(sprites) {
            if *sprite & 0x8000 != 0 || *sprite != 0 && *dot == 0 {
                *dot = sprite & 0x1ff;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    period: u16,
    control: u8,
    balance: u8,
    wave: [u8; 32],
    at: usize,
    /// What is written while the voice plays what it is given.
    level: u8,
    left: i32,
    noise: u8,
    random: u32,
    noise_left: i32,
}

struct Sound {
    voices: [Voice; 6],
    select: usize,
    balance: u8,
    wobble: [u8; 2],
    levels: [f32; 128],
    mixer: Mixer,
}

/// How many of its own clocks the sound is worked out for at a time.
const STEP: i32 = 16;

impl Sound {
    fn new() -> Self {
        Self {
            voices: [Voice { random: 1, ..Voice::default() }; 6],
            select: 0,
            balance: 0,
            wobble: [0; 2],
            // Each step of its attenuators is 1.5 dB.
            levels: std::array::from_fn(|i| if i >= 62 { 0.0 } else { 10f32.powf(-1.5 * i as f32 / 20.0) }),
            mixer: Mixer::new(3_579_545.0 / f64::from(STEP)),
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        let voice = self.voices.get_mut(self.select);
        match at & 15 {
            0 => self.select = usize::from(value & 7),
            1 => self.balance = value,
            8 | 9 => self.wobble[usize::from(at & 1)] = value,
            n => {
                let Some(v) = voice else { return };
                match n {
                    2 => v.period = v.period & 0xf00 | u16::from(value),
                    3 => v.period = v.period & 0xff | u16::from(value & 15) << 8,
                    4 => {
                        if v.control & 0x40 != 0 && value & 0x40 == 0 {
                            v.at = 0;
                        }
                        v.control = value;
                    }
                    5 => v.balance = value,
                    6 if v.control & 0x40 != 0 => v.level = value & 31,
                    6 => {
                        v.wave[v.at] = value & 31;
                        if v.control & 0x80 == 0 {
                            v.at = (v.at + 1) & 31;
                        }
                    }
                    7 => v.noise = value,
                    _ => {}
                }
            }
        }
    }

    fn step(&mut self) {
        let mut both = [0.0f32; 2];
        // The second voice may only be there to move the pitch of the first.
        let wobbles = self.wobble[1] & 3 != 0 && self.wobble[1] & 0x80 == 0;
        for n in 0..6 {
            let by = if n == 0 && wobbles {
                let second = &self.voices[1];
                (i32::from(second.wave[second.at]) - 16) << (2 * (i32::from(self.wobble[1] & 3) - 1))
            } else {
                0
            };
            let slower = if n == 1 && wobbles { i32::from(self.wobble[0]).max(1) } else { 1 };
            let v = &mut self.voices[n];
            if v.control & 0x80 == 0 {
                continue;
            }
            let level = if v.control & 0x40 != 0 {
                v.level
            } else if n >= 4 && v.noise & 0x80 != 0 {
                v.noise_left -= STEP;
                while v.noise_left <= 0 {
                    let period = i32::from(!v.noise & 31) * 64;
                    v.noise_left += if period == 0 { 32 } else { period };
                    let bit = (v.random ^ v.random >> 1 ^ v.random >> 11 ^ v.random >> 12 ^ v.random >> 17) & 1;
                    v.random = v.random >> 1 | bit << 17;
                }
                if v.random & 1 != 0 { 31 } else { 0 }
            } else {
                let period = (i32::from(v.period) + by) & 0xfff;
                let period = if period == 0 { 0x1000 } else { period } * slower;
                v.left -= STEP;
                while v.left <= 0 {
                    v.left += period;
                    v.at = (v.at + 1) & 31;
                }
                // A tone this high is there to be silent.
                if period < 5 { 16 } else { v.wave[v.at] }
            };
            if n == 1 && wobbles {
                continue;
            }
            let quiet = 31 - usize::from(v.control & 31);
            for (side, out) in both.iter_mut().enumerate() {
                let shift = 4 * (1 - side);
                let more = 15 - usize::from(v.balance >> shift & 15) + 15 - usize::from(self.balance >> shift & 15);
                *out += (f32::from(level) - 15.5) / 15.5 * self.levels[quiet + 2 * more];
            }
        }
        self.mixer.add(both.map(|b| b * 0.16), 1.0);
    }
}

struct Board {
    rom: Vec<u8>,
    /// The piece of the ROM for each of the banks 0 to 7F.
    banks: Vec<usize>,
    maps: [u8; 8],
    ram: [u8; 0x2000],
    save: Vec<u8>,
    saved: bool,
    video: Video,
    sound: Sound,
    slow: bool,
    /// The cycles since the line began.
    dot: u32,
    drawn: bool,
    ended: bool,
    sound_left: u32,
    timer_on: bool,
    timer: u8,
    reload: u8,
    timer_left: u32,
    timer_irq: bool,
    mask: u8,
    pads: [u8; 5],
    pad: usize,
    port: u8,
}

impl Board {
    fn tick(&mut self, cycles: u32) {
        let mut cycles = if self.slow { cycles * 4 } else { cycles };
        while cycles > 0 {
            let now = cycles.min(16);
            cycles -= now;
            self.dot += now;
            if !self.drawn && self.dot >= PICTURE_STARTS {
                self.drawn = true;
                self.video.draw();
            }
            if !self.ended && self.dot >= PICTURE_ENDS {
                self.ended = true;
                self.video.end_line();
            }
            if self.dot >= LINE {
                self.dot -= LINE;
                (self.drawn, self.ended) = (false, false);
            }
            self.sound_left += now;
            if self.sound_left >= 2 * STEP as u32 {
                self.sound_left -= 2 * STEP as u32;
                self.sound.step();
            }
            if self.timer_on {
                self.timer_left += now;
                if self.timer_left >= 1024 {
                    self.timer_left -= 1024;
                    if self.timer == 0 {
                        self.timer = self.reload;
                        self.timer_irq = true;
                    } else {
                        self.timer -= 1;
                    }
                }
            }
        }
    }

    /// Where the address is in the ROM.
    fn place(&self, at: u16) -> Option<usize> {
        let bank = self.maps[usize::from(at >> 13)];
        (bank < 0x80).then(|| self.banks[usize::from(bank)] + usize::from(at & 0x1fff))
    }

    fn device_read(&mut self, at: u16) -> u8 {
        match at >> 10 {
            0 => {
                self.tick(1);
                self.video.read(at)
            }
            1 => {
                self.tick(1);
                self.video.colour_read(at)
            }
            3 => self.timer & 0x7f,
            4 => {
                let pad = self.pads.get(self.pad).copied().unwrap_or(0);
                let half = if self.port & 1 != 0 { pad >> 4 } else { pad & 15 };
                // The console of the American name, with no drive.
                let state = if self.port & 2 != 0 || self.pad >= 5 { 0 } else { !half & 15 };
                0xb0 | state
            }
            5 => match at & 3 {
                2 => self.mask,
                3 => u8::from(self.video.irq()) << 1 | u8::from(self.timer_irq) << 2,
                _ => 0,
            },
            _ => 0xff,
        }
    }

    fn device_write(&mut self, at: u16, value: u8) {
        match at >> 10 {
            0 => {
                self.tick(1);
                self.video.write(at, value);
            }
            1 => {
                self.tick(1);
                self.video.colour_write(at, value);
            }
            2 => self.sound.write(at, value),
            3 if at & 1 == 0 => self.reload = value & 0x7f,
            3 => {
                let on = value & 1 != 0;
                if on && !self.timer_on {
                    self.timer = self.reload;
                    self.timer_left = 0;
                }
                self.timer_on = on;
            }
            4 => {
                let was = self.port;
                self.port = value & 3;
                if self.port & 2 != 0 && self.port & 1 != 0 {
                    self.pad = 0;
                } else if value & 1 != 0 && was & 1 == 0 && self.pad < 5 {
                    self.pad += 1;
                }
            }
            5 => match at & 3 {
                2 => self.mask = value & 7,
                3 => self.timer_irq = false,
                _ => {}
            },
            _ => {}
        }
    }
}

impl Bus for Board {
    fn read(&mut self, at: u16) -> u8 {
        let low = usize::from(at & 0x1fff);
        match self.maps[usize::from(at >> 13)] {
            bank @ 0..0x80 => self.rom.get(self.banks[usize::from(bank)] + low).copied().unwrap_or(0xff),
            0xf7 => self.save.get(low).copied().unwrap_or(0xff),
            0xf8..=0xfb => self.ram[low],
            0xff => self.device_read(at & 0x1fff),
            _ => 0xff,
        }
    }

    fn write(&mut self, at: u16, value: u8) {
        let low = usize::from(at & 0x1fff);
        match self.maps[usize::from(at >> 13)] {
            // The one cartridge that is larger than the banks there are.
            0..0x80 if self.rom.len() > 0x10_0000 && low & 0x1ffc == 0x1ff0 => {
                for bank in 0x40..0x80 {
                    self.banks[bank] = ((low & 3) + 1) * 0x8_0000 + (bank - 0x40) * 0x2000;
                }
            }
            0xf7 => {
                if let Some(byte) = self.save.get_mut(low) {
                    *byte = value;
                    self.saved = true;
                }
            }
            0xf8..=0xfb => self.ram[low] = value,
            0xff => self.device_write(at & 0x1fff, value),
            _ => {}
        }
    }

    fn idle(&mut self, cycles: u32) {
        self.tick(cycles);
    }

    fn bank(&mut self, part: usize, set: Option<u8>) -> u8 {
        match (part, set) {
            (8..=10, Some(value)) => {
                self.tick(1);
                self.video.write([0, 2, 3][part - 8], value);
                0
            }
            (_, Some(value)) => {
                self.maps[part & 7] = value;
                value
            }
            _ => self.maps[part & 7],
        }
    }

    fn fast(&mut self, fast: bool) {
        self.slow = !fast;
    }
}

/// The console.
pub struct Pce {
    core: Core,
    board: Board,
    /// The file, which may have 512 bytes of a copier before the ROM.
    file: Vec<u8>,
    header: usize,
    trace: Trace,
}

impl Pce {
    pub fn new(file: Vec<u8>, beside: Beside) -> Result<Self, String> {
        let header = file.len() % 0x2000;
        if header != 0 && header != 0x200 || file.len() < 0x2000 {
            return Err(format!("{} bytes are no whole number of its banks", file.len()));
        }
        let rom = file[header..].to_vec();
        let size = rom.len();
        // A cartridge of an odd size has its last piece in the upper half of the banks.
        let banks = (0..0x80)
            .map(|bank| {
                let at = bank * 0x2000;
                match size {
                    0x6_0000 if bank >= 0x40 => 0x4_0000 + at % 0x2_0000,
                    0x6_0000 => at % 0x4_0000,
                    0x8_0001..=0xf_ffff if bank >= 0x40 => 0x8_0000 + (at - 0x8_0000) % (size - 0x8_0000),
                    _ => at % size,
                }
            })
            .collect();
        let board = Board {
            rom,
            banks,
            maps: [0xff, 0xf8, 0, 0, 0, 0, 0, 0],
            ram: [0; 0x2000],
            save: beside.save.filter(|s| s.len() == 0x800).unwrap_or_else(|| vec![0; 0x800]),
            saved: false,
            video: Video::new(),
            sound: Sound::new(),
            slow: true,
            dot: 0,
            drawn: false,
            ended: false,
            sound_left: 0,
            timer_on: false,
            timer: 0,
            reload: 0,
            timer_left: 0,
            timer_irq: false,
            mask: 0,
            pads: [0; 5],
            pad: 0,
            port: 0,
        };
        let mut pce = Self { core: Core::new(Kind::Huc), board, file, header, trace: Trace::default() };
        pce.core.reset(&mut pce.board);
        Ok(pce)
    }

    fn step(&mut self) {
        let board = &self.board;
        // The timer is served before the video chip.
        let (video, timer) = (board.video.irq() && board.mask & 2 == 0, board.timer_irq && board.mask & 4 == 0);
        self.core.irq = video || timer;
        self.core.irq_vector = if timer { 0xfffa } else { 0xfff8 };
        if self.trace.on() {
            match board.place(self.core.pc) {
                Some(place) if !self.core.irq => self.trace.note(self.header + place, u32::from(self.core.pc), 0),
                _ => self.trace.cut(),
            }
        }
        self.core.step(&mut self.board);
    }
}

impl Whole for Pce {
    fn frame(&mut self) -> bool {
        self.board.video.done = false;
        while !self.board.video.done {
            self.step();
        }
        true
    }

    fn picture(&self) -> Frame {
        self.board.video.shown.clone()
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        (self.board.sound.mixer.take(), RATE)
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        let order = [pad::CROSS, pad::SQUARE | pad::CIRCLE, pad::SELECT, pad::START, pad::UP, pad::RIGHT, pad::DOWN, pad::LEFT];
        if let Some(pad) = self.board.pads.get_mut(port) {
            *pad = order.iter().enumerate().fold(0, |all, (i, button)| all | u8::from(state.buttons & button != 0) << i);
        }
    }
}

const NAMES: &[(&str, &str)] = &[
    ("VDC_STATUS", "U8(0x0000)"),
    ("VDC_LOW", "U8(0x0002)"),
    ("VDC_HIGH", "U8(0x0003)"),
    ("VCE_CONTROL", "U8(0x0400)"),
    ("VCE_ADDR_LOW", "U8(0x0402)"),
    ("VCE_ADDR_HIGH", "U8(0x0403)"),
    ("VCE_DATA_LOW", "U8(0x0404)"),
    ("VCE_DATA_HIGH", "U8(0x0405)"),
    ("PSG_SELECT", "U8(0x0800)"),
    ("PSG_BALANCE", "U8(0x0801)"),
    ("PSG_FREQ_LOW", "U8(0x0802)"),
    ("PSG_FREQ_HIGH", "U8(0x0803)"),
    ("PSG_CONTROL", "U8(0x0804)"),
    ("PSG_VOICE_BALANCE", "U8(0x0805)"),
    ("PSG_WAVE", "U8(0x0806)"),
    ("PSG_NOISE", "U8(0x0807)"),
    ("PSG_LFO_FREQ", "U8(0x0808)"),
    ("PSG_LFO_CONTROL", "U8(0x0809)"),
    ("TIMER_COUNT", "U8(0x0c00)"),
    ("TIMER_CONTROL", "U8(0x0c01)"),
    ("JOYPAD", "U8(0x1000)"),
    ("IRQ_DISABLE", "U8(0x1402)"),
    ("IRQ_STATUS", "U8(0x1403)"),
];

impl Machine for Pce {
    fn console(&self) -> &'static str {
        "pce"
    }

    fn about(&self) -> Vec<(&'static str, String)> {
        vec![
            ("processor", "HuC6280".to_owned()),
            ("program", format!("{} KB", self.board.rom.len() / 1024)),
            ("copier header", if self.header == 0 { "no" } else { "yes" }.to_owned()),
        ]
    }

    fn trace(&mut self) -> &mut Trace {
        &mut self.trace
    }

    fn kept(&self) -> Option<Vec<u8>> {
        self.board.saved.then(|| self.board.save.clone())
    }

    fn program(&self) -> Program {
        let mut regions = Vec::new();
        if self.header > 0 {
            regions.push(Region { name: "header".to_owned(), at: 0, len: self.header, base: 0, cpu: None, always: false });
        }
        for bank in 0..self.board.rom.len() / 0x2000 {
            let at = self.header + bank * 0x2000;
            // The processor starts in the first one, which most programs leave there.
            let base = if bank == 0 { Some(0xe000) } else { self.trace.base(at, 0x2000) };
            let cpu = base.map(|_| 0);
            regions.push(Region { name: format!("bank{bank:02x}"), at, len: 0x2000, base: base.unwrap_or(0), cpu, always: bank == 0 });
        }
        let first = usize::from(self.header > 0);
        let mut seeds: Vec<Seed> = Vec::new();
        for (name, at) in [("reset", 0x1ffe), ("nmi", 0x1ffc), ("timer", 0x1ffa), ("video", 0x1ff8), ("irq2", 0x1ff6)] {
            let at = self.header + at;
            let address = u32::from(u16::from_le_bytes([self.file[at], self.file[at + 1]]));
            if let Some(at) = regions[first].place(address).filter(|at| seeds.iter().all(|s| s.at != *at)) {
                seeds.push(Seed { at, mode: 0, name: Some(name.to_owned()) });
            }
        }
        let mut program =
            Program { cpus: vec![table(Kind::Huc)], rom: self.file.clone(), regions, seeds, seen: Seen::default(), names: NAMES };
        program.seen = self.trace.seen(&program);
        program
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tile_and_a_sprite_are_drawn() {
        let mut video = Video::new();
        let mut set = |select: usize, value: u16| {
            video.write(0, select as u8);
            video.write(2, value as u8);
            video.write(3, (value >> 8) as u8);
        };
        set(reg::CONTROL, 0xc0);
        set(reg::ACROSS, 31);
        set(reg::SYNC_DOWN, 0x0f02);
        set(reg::DOWN, 239);
        // The second tile of the plane is number 128 of palette 1; its first row is all colour 1.
        set(reg::WRITE_AT, 1);
        set(reg::DATA, 0x1080);
        set(reg::WRITE_AT, 128 * 16);
        set(reg::DATA, 0x00ff);
        // A sprite at the left edge, with one dot of colour 8.
        set(reg::WRITE_AT, 0x40 * 64 + 48);
        set(reg::DATA, 0x8000);
        video.sprites[..4].copy_from_slice(&[64, 32, 0x80, 0x83]);
        video.colours[0x11] = 0x1c0;
        video.colours[0x138] = 0x38;
        video.line = video.span().0;
        video.draw();
        let row = &video.pixels[(video.line - TOP) * WIDEST..];
        assert_eq!((row[0], row[1], row[7], row[8], row[15], row[16]), (0xff_0000, 0, 0, 0x00_ff00, 0x00_ff00, 0));
    }
}
