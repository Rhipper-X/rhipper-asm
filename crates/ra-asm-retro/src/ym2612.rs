//! The YM2612: six voices of four sine waves each, which change one another's phase, two timers,
//! and a voice that can be the bytes a program gives it instead.
//!
//! A sample is 144 of the chip's clocks. The order in which the real chip works its waves out, a
//! sample late for some, is not kept; nor is the envelope that repeats (SSG-EG), nor the timer
//! that strikes the keys of the third voice.

use std::sync::LazyLock;

/// A quarter of a sine as how much it is quieter than its top, and the way back to a level.
struct Tables {
    sine: [u16; 256],
    power: [u16; 256],
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut tables = Tables { sine: [0; 256], power: [0; 256] };
    for i in 0..256 {
        let angle = (i as f64 + 0.5) * std::f64::consts::FRAC_PI_2 / 256.0;
        tables.sine[i] = (-angle.sin().log2() * 256.0).round() as u16;
        tables.power[i] = ((2f64.powf(i as f64 / 256.0) - 1.0) * 1024.0).round() as u16;
    }
    tables
});

/// How far a wave is put off its pitch, by where the pitch is.
#[rustfmt::skip]
const DETUNE: [[u8; 32]; 4] = [
    [0; 32],
    [0, 0, 0, 0, 1, 1, 1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 8, 8, 8],
    [1, 1, 1, 1, 2, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 8, 9, 10, 11, 12, 13, 14, 16, 16, 16, 16],
    [2, 2, 2, 2, 2, 3, 3, 3, 4, 4, 4, 5, 5, 6, 6, 7, 8, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 20, 22, 22, 22, 22],
];

/// What an envelope moves by in each of eight steps, for the two low bits of its rate.
const STEPS: [[u8; 8]; 4] = [[0, 1, 0, 1, 0, 1, 0, 1], [0, 1, 0, 1, 1, 1, 0, 1], [0, 1, 1, 1, 0, 1, 1, 1], [0, 1, 1, 1, 1, 1, 1, 1]];
const FAST: [[u8; 8]; 4] = [[1, 1, 1, 1, 1, 1, 1, 1], [1, 1, 1, 2, 1, 1, 1, 2], [1, 2, 1, 2, 1, 2, 1, 2], [1, 2, 2, 2, 1, 2, 2, 2]];

/// The samples one step of the slow wave lasts, and how far it bends a pitch, in 65536ths.
const SLOW: [u32; 8] = [108, 77, 71, 67, 62, 44, 8, 5];
const BEND: [u32; 8] = [0, 129, 254, 379, 530, 758, 1515, 3031];

const SILENT: u16 = 0x3ff;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Stage {
    Attack,
    Decay,
    Sustain,
    #[default]
    Release,
}

#[derive(Debug, Clone, Copy, Default)]
struct Wave {
    phase: u32,
    multiple: u8,
    detune: u8,
    total: u8,
    scaling: u8,
    rates: [u8; 4],
    sustain: u8,
    trembles: bool,
    stage: Stage,
    /// How much quieter than its loudest it is: ten bits.
    level: u16,
    key: bool,
    out: [i32; 2],
}

#[derive(Debug, Clone, Copy, Default)]
struct Voice {
    waves: [Wave; 4],
    /// The pitch, and those of the third voice's first three waves when they have their own.
    pitch: [u16; 4],
    high: [u8; 4],
    algorithm: u8,
    feedback: u8,
    sides: [bool; 2],
    tremble: u8,
    bend: u8,
}

#[derive(Debug, Clone)]
pub struct Ym2612 {
    voices: [Voice; 6],
    /// The register each half's next byte is for.
    chosen: [u8; 2],
    slow: u8,
    slow_at: u8,
    slow_left: u32,
    byte: u8,
    bytes: bool,
    timers: [u16; 2],
    counts: [u16; 2],
    parts: u8,
    how: u8,
    status: u8,
    envelope: u32,
    third: u8,
}

impl Default for Ym2612 {
    fn default() -> Self {
        let mut voice = Voice { sides: [true; 2], ..Voice::default() };
        voice.waves.iter_mut().for_each(|w| w.level = SILENT);
        Self {
            voices: [voice; 6],
            chosen: [0; 2],
            slow: 0,
            slow_at: 0,
            slow_left: 0,
            byte: 0x80,
            bytes: false,
            timers: [0; 2],
            counts: [0; 2],
            parts: 0,
            how: 0,
            status: 0,
            envelope: 0,
            third: 0,
        }
    }
}

/// Where a pitch is among 32 steps of all pitches.
fn key_code(pitch: u16, high: u8) -> u8 {
    let (f11, rest) = (pitch >> 10 & 1, pitch >> 7 & 7);
    let low = if f11 != 0 { u16::from(rest != 0) } else { u16::from(rest == 7) };
    (high << 2) | (f11 << 1 | low) as u8
}

impl Wave {
    fn rate(&self, code: u8) -> u8 {
        let rate = match self.stage {
            Stage::Release => self.rates[3] << 1 | 1,
            stage => self.rates[stage as usize],
        };
        if rate == 0 { 0 } else { (rate * 2 + (code >> (3 - self.scaling))).min(63) }
    }

    fn strike(&mut self, down: bool, code: u8) {
        if down && !self.key {
            self.phase = 0;
            self.stage = Stage::Attack;
            if self.rate(code) >= 62 {
                self.level = 0;
                self.stage = Stage::Decay;
            }
        } else if !down && self.key {
            self.stage = Stage::Release;
        }
        self.key = down;
    }

    fn envelope(&mut self, count: u32, code: u8) {
        let rate = self.rate(code);
        let shift = 11u32.saturating_sub(u32::from(rate) / 4);
        if rate == 0 || count & ((1 << shift) - 1) != 0 {
            return;
        }
        let step = (count >> shift) as usize & 7;
        let by = match rate {
            0..48 => u16::from(STEPS[usize::from(rate & 3)][step]),
            48..60 => u16::from(FAST[usize::from(rate & 3)][step]) << ((rate - 48) / 4),
            _ => 8,
        };
        match self.stage {
            Stage::Attack => {
                // The louder it is, the less it still gains.
                self.level = self.level.saturating_sub(((self.level + 1) * by).div_ceil(16));
                if rate >= 62 {
                    self.level = 0;
                }
                if self.level == 0 {
                    self.stage = Stage::Decay;
                }
            }
            Stage::Decay => {
                self.level = (self.level + by).min(SILENT);
                let until = if self.sustain == 15 { 31 << 5 } else { u16::from(self.sustain) << 5 };
                if self.level >= until {
                    self.stage = Stage::Sustain;
                }
            }
            Stage::Sustain | Stage::Release => self.level = (self.level + by).min(SILENT),
        }
    }

    /// The wave's level now, with its phase moved by what other waves give.
    fn level(&self, moved: i32, tremble: u16) -> i32 {
        let quiet = self.level + (u16::from(self.total) << 3) + if self.trembles { tremble } else { 0 };
        if quiet >= SILENT {
            return 0;
        }
        let phase = ((self.phase >> 10) as i32 + moved) as u32 & 0x3ff;
        let at = if phase & 0x100 != 0 { !phase & 0xff } else { phase & 0xff };
        let all = u32::from(TABLES.sine[at as usize]) + (u32::from(quiet) << 2);
        let level = ((u32::from(TABLES.power[(all as usize & 0xff) ^ 0xff]) | 0x400) << 2) >> (all >> 8);
        if phase & 0x200 != 0 { -(level as i32) } else { level as i32 }
    }
}

impl Ym2612 {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The timers that ran out.
    pub fn status(&self) -> u8 {
        self.status
    }

    /// A byte to one of the four ports: the register of a half, then what goes into it.
    pub fn write(&mut self, port: u8, value: u8) {
        let half = usize::from(port >> 1 & 1);
        if port & 1 == 0 {
            self.chosen[half] = value;
            return;
        }
        let register = self.chosen[half];
        match register {
            0x22 if half == 0 => {
                self.slow = value & 15;
                if value & 8 == 0 {
                    self.slow_at = 0;
                }
            }
            0x24 if half == 0 => self.timers[0] = self.timers[0] & 3 | u16::from(value) << 2,
            0x25 if half == 0 => self.timers[0] = self.timers[0] & 0x3fc | u16::from(value & 3),
            0x26 if half == 0 => self.timers[1] = value.into(),
            0x27 if half == 0 => {
                for timer in 0..2 {
                    if value >> timer & 1 != 0 && self.how >> timer & 1 == 0 {
                        self.counts[timer] = self.timers[timer];
                    }
                }
                self.status &= !(value >> 4 & 3);
                self.how = value;
            }
            0x28 if half == 0 => {
                let voice = usize::from(value & 3) + if value & 4 != 0 { 3 } else { 0 };
                if value & 3 != 3 {
                    for wave in 0..4 {
                        let code = self.code(voice, wave);
                        self.voices[voice].waves[wave].strike(value >> (4 + wave) & 1 != 0, code);
                    }
                }
            }
            0x2a if half == 0 => self.byte = value,
            0x2b if half == 0 => self.bytes = value & 0x80 != 0,
            0x30..0xa0 if register & 3 != 3 => {
                // The waves are in the order of the first, the third, the second and the fourth.
                let wave = [0, 2, 1, 3][usize::from(register >> 2 & 3)];
                let wave = &mut self.voices[half * 3 + usize::from(register & 3)].waves[wave];
                match register >> 4 {
                    3 => (wave.detune, wave.multiple) = (value >> 4 & 7, value & 15),
                    4 => wave.total = value & 0x7f,
                    5 => (wave.scaling, wave.rates[0]) = (value >> 6, value & 31),
                    6 => (wave.trembles, wave.rates[1]) = (value & 0x80 != 0, value & 31),
                    7 => wave.rates[2] = value & 31,
                    8 => (wave.sustain, wave.rates[3]) = (value >> 4, value & 15),
                    _ => {}
                }
            }
            0xa0..0xb8 if register & 3 != 3 => {
                let n = usize::from(register & 3);
                let voice = &mut self.voices[half * 3 + n];
                match register & 0xfc {
                    0xa0 => (voice.pitch[3], voice.high[3]) = (u16::from(self.parts & 7) << 8 | u16::from(value), self.parts >> 3 & 7),
                    0xa4 => self.parts = value,
                    // The third voice's waves: the third, the first, the second.
                    0xa8 if half == 0 => {
                        let wave = [2, 0, 1][n];
                        let voice = &mut self.voices[2];
                        (voice.pitch[wave], voice.high[wave]) = (u16::from(self.third & 7) << 8 | u16::from(value), self.third >> 3 & 7);
                    }
                    0xac if half == 0 => self.third = value,
                    0xb0 => (voice.feedback, voice.algorithm) = (value >> 3 & 7, value & 7),
                    0xb4 => (voice.sides, voice.tremble, voice.bend) = ([value & 0x80 != 0, value & 0x40 != 0], value >> 4 & 3, value & 7),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Which of a voice's pitches a wave has.
    fn own(&self, voice: usize, wave: usize) -> usize {
        if voice == 2 && self.how & 0xc0 != 0 && wave < 3 { wave } else { 3 }
    }

    fn code(&self, voice: usize, wave: usize) -> u8 {
        let own = self.own(voice, wave);
        key_code(self.voices[voice].pitch[own], self.voices[voice].high[own])
    }

    /// A sample: both sides, each from -1 to 1.
    pub fn tick(&mut self) -> [f32; 2] {
        // The timers: the first every sample, the second every sixteenth.
        self.envelope = self.envelope.wrapping_add(1);
        for (timer, every, top) in [(0, 1, 0x400), (1, 16, 0x100)] {
            if self.how >> timer & 1 != 0 && self.envelope.is_multiple_of(every) {
                self.counts[timer] += 1;
                if self.counts[timer] >= top {
                    self.counts[timer] = self.timers[timer];
                    self.status |= self.how >> 2 & 1 << timer;
                }
            }
        }
        if self.slow & 8 != 0 {
            self.slow_left += 1;
            if self.slow_left >= SLOW[usize::from(self.slow & 7)] {
                self.slow_left = 0;
                self.slow_at = (self.slow_at + 1) & 0x7f;
            }
        }
        // The slow wave as a triangle: how much quieter, and which way the pitch goes.
        let at = i32::from(self.slow_at);
        let quieter = ((at & 0x3f) ^ if at & 0x40 != 0 { 0 } else { 0x3f }) as u16 * 2;
        let way = if at < 32 {
            at
        } else if at < 96 {
            64 - at
        } else {
            at - 128
        };
        let count = self.envelope / 3;
        let mut out = [0i32; 2];
        for v in 0..6 {
            let codes: [u8; 4] = std::array::from_fn(|w| self.code(v, w));
            let owns: [usize; 4] = std::array::from_fn(|w| self.own(v, w));
            let voice = &mut self.voices[v];
            let tremble = quieter >> [8, 3, 1, 0][usize::from(voice.tremble)];
            for (w, wave) in voice.waves.iter_mut().enumerate() {
                let pitch = i64::from(voice.pitch[owns[w]]);
                let pitch = (pitch * 2 + pitch * i64::from(BEND[usize::from(voice.bend)]) * i64::from(way) / (32 * 32768)) as u32;
                let base = (pitch << voice.high[owns[w]]) >> 2;
                let off = u32::from(DETUNE[usize::from(wave.detune & 3)][usize::from(codes[w])]);
                let base = if wave.detune & 4 != 0 { base.wrapping_sub(off) } else { base + off } & 0x1_ffff;
                let step = if wave.multiple == 0 { base >> 1 } else { base * u32::from(wave.multiple) };
                wave.phase = (wave.phase + step) & 0xf_ffff;
                if self.envelope.is_multiple_of(3) {
                    wave.envelope(count, codes[w]);
                }
            }
            let [a, b, c, d] = &mut voice.waves;
            let back = if voice.feedback == 0 { 0 } else { (a.out[0] + a.out[1]) >> (10 - voice.feedback) };
            let first = a.level(back, tremble);
            a.out = [first, a.out[0]];
            let m = |level: i32| level >> 1;
            let sum = match voice.algorithm {
                0 => d.level(m(c.level(m(b.level(m(first), tremble)), tremble)), tremble),
                1 => d.level(m(c.level(m(first + b.level(0, tremble)), tremble)), tremble),
                2 => d.level(m(first + c.level(m(b.level(0, tremble)), tremble)), tremble),
                3 => d.level(m(b.level(m(first), tremble) + c.level(0, tremble)), tremble),
                4 => b.level(m(first), tremble) + d.level(m(c.level(0, tremble)), tremble),
                5 => b.level(m(first), tremble) + c.level(m(first), tremble) + d.level(m(first), tremble),
                6 => b.level(m(first), tremble) + c.level(0, tremble) + d.level(0, tremble),
                _ => first + b.level(0, tremble) + c.level(0, tremble) + d.level(0, tremble),
            };
            let sum = if v == 5 && self.bytes { (i32::from(self.byte) - 0x80) << 6 } else { sum.clamp(-8192, 8191) };
            for (side, on) in voice.sides.iter().enumerate() {
                if *on {
                    out[side] += sum;
                }
            }
        }
        out.map(|level| level as f32 / (8192.0 * 4.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_struck_key_sounds_and_a_let_go_one_fades() {
        let mut chip = Ym2612::default();
        let set = |chip: &mut Ym2612, register: u8, value: u8| {
            chip.write(0, register);
            chip.write(1, value);
        };
        // One wave alone, at once as loud as it gets.
        for (register, value) in [(0xb0, 7), (0xb4, 0xc0), (0x30, 1), (0x40, 0), (0x50, 31), (0x80, 0x0f), (0xa4, 0x22), (0xa0, 0x69)] {
            set(&mut chip, register, value);
        }
        set(&mut chip, 0x28, 0x10);
        let loud = (0..2000).map(|_| chip.tick()[0].abs()).fold(0.0, f32::max);
        assert!(loud > 0.1, "{loud}");
        set(&mut chip, 0x28, 0);
        (0..20000).for_each(|_| _ = chip.tick());
        assert!(chip.tick()[0].abs() < 0.001);
    }

    #[test]
    fn a_timer_that_runs_out_says_so() {
        let mut chip = Ym2612::default();
        for (register, value) in [(0x24, 0xff), (0x25, 2), (0x27, 0x05)] {
            chip.write(0, register);
            chip.write(1, value);
        }
        assert_eq!(chip.status(), 0);
        (0..3).for_each(|_| _ = chip.tick());
        assert_eq!(chip.status(), 1);
        chip.write(0, 0x27);
        chip.write(1, 0x15);
        assert_eq!(chip.status(), 0);
    }
}
