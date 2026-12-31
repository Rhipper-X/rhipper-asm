//! The SN76489: three tones and a noise, each with 16 levels, all behind one port.

/// Which bits of the noise's register are fed back, and how long it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Noise {
    /// Texas Instruments' own chip, in the ColecoVision.
    Fifteen,
    /// Sega's copy.
    Sixteen,
}

#[derive(Debug, Clone)]
pub struct Psg {
    noise: Noise,
    /// The periods of the three tones, and how the noise is.
    tones: [u16; 3],
    how: u8,
    volumes: [u8; 4],
    /// The register the next byte without a top bit is for.
    latch: u8,
    left: [i32; 4],
    high: [bool; 4],
    random: u16,
    /// Which voices each side has: the left ones in the high half.
    pub sides: u8,
}

/// Two decibels a step.
const LEVELS: [f32; 16] = [1.0, 0.794, 0.631, 0.501, 0.398, 0.316, 0.251, 0.2, 0.158, 0.126, 0.1, 0.079, 0.063, 0.05, 0.04, 0.0];

impl Psg {
    pub fn new(noise: Noise) -> Self {
        Self { noise, tones: [0; 3], how: 0, volumes: [15; 4], latch: 0, left: [0; 4], high: [false; 4], random: 0x8000, sides: 0xff }
    }

    pub fn write(&mut self, value: u8) {
        let first = value & 0x80 != 0;
        if first {
            self.latch = value >> 4 & 7;
        }
        let voice = usize::from(self.latch >> 1);
        if self.latch & 1 != 0 {
            self.volumes[voice] = value & 15;
        } else if voice == 3 {
            self.how = value & 7;
            self.random = if self.noise == Noise::Fifteen { 0x4000 } else { 0x8000 };
        } else if first {
            self.tones[voice] = self.tones[voice] & 0x3f0 | u16::from(value & 15);
        } else {
            self.tones[voice] = self.tones[voice] & 15 | u16::from(value & 63) << 4;
        }
    }

    /// 16 of its clocks.
    pub fn tick(&mut self) -> [f32; 2] {
        for voice in 0..3 {
            self.left[voice] -= 1;
            if self.left[voice] <= 0 {
                self.left[voice] = i32::from(self.tones[voice]).max(1);
                self.high[voice] = !self.high[voice];
            }
        }
        self.left[3] -= 1;
        if self.left[3] <= 0 {
            self.left[3] = match self.how & 3 {
                3 => i32::from(self.tones[2]).max(1),
                n => 0x10 << n,
            };
            self.high[3] = !self.high[3];
            if self.high[3] {
                let (tap, top) = if self.noise == Noise::Fifteen { (1, 14) } else { (3, 15) };
                let bit = if self.how & 4 != 0 { (self.random ^ self.random >> tap) & 1 } else { self.random & 1 };
                self.random = self.random >> 1 | bit << top;
            }
        }
        let mut out = [0.0; 2];
        for voice in 0..4 {
            // A tone faster than anybody hears is a level: samples are played by it.
            let on = match voice {
                3 => self.random & 1 != 0,
                _ => self.high[voice] || self.tones[voice] <= 1,
            };
            if !on {
                continue;
            }
            let level = LEVELS[usize::from(self.volumes[voice])] * 0.2;
            for (side, out) in out.iter_mut().enumerate() {
                if self.sides >> (4 * (1 - side) + voice) & 1 != 0 {
                    *out += level;
                }
            }
        }
        out
    }
}
