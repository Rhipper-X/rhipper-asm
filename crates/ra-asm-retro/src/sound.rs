//! What the sound chips share: bringing their steps down to a rate a host plays.

/// The rate every console's sound is given at.
pub const RATE: u32 = 48000;

/// Averages what a chip gives each of its steps over the time of a sample, and takes away the
/// level it rests at.
#[derive(Debug, Clone)]
pub struct Mixer {
    /// How many steps a second has.
    clock: f64,
    /// How much of a step is left until the next sample.
    left: f64,
    sum: [f32; 2],
    weight: f32,
    rest: [f32; 2],
    out: Vec<[i16; 2]>,
}

impl Mixer {
    pub fn new(clock: f64) -> Self {
        Self { clock, left: clock / f64::from(RATE), sum: [0.0; 2], weight: 0.0, rest: [0.0; 2], out: Vec::new() }
    }

    pub fn set_clock(&mut self, clock: f64) {
        self.clock = clock;
    }

    /// The chip gave `level`, each side from -1 to 1, for `steps` of its steps.
    pub fn add(&mut self, level: [f32; 2], steps: f64) {
        if steps < self.left {
            for (sum, level) in self.sum.iter_mut().zip(level) {
                *sum += level * steps as f32;
            }
            self.weight += steps as f32;
            self.left -= steps;
            return;
        }
        let mut steps = steps;
        while steps > 0.0 {
            let now = steps.min(self.left);
            for (sum, level) in self.sum.iter_mut().zip(level) {
                *sum += level * now as f32;
            }
            self.weight += now as f32;
            self.left -= now;
            steps -= now;
            if self.left <= 1e-9 {
                let mut sample = [0i16; 2];
                for ((sample, sum), rest) in sample.iter_mut().zip(&mut self.sum).zip(&mut self.rest) {
                    let level = *sum / self.weight.max(1e-6);
                    // What a condenser at the output does: a level that stays goes away.
                    *rest += (level - *rest) * 0.0008;
                    *sample = ((level - *rest) * 32000.0).clamp(-32768.0, 32767.0) as i16;
                    *sum = 0.0;
                }
                self.weight = 0.0;
                self.left += self.clock / f64::from(RATE);
                self.out.push(sample);
            }
        }
    }

    pub fn take(&mut self) -> Vec<[i16; 2]> {
        std::mem::take(&mut self.out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_of_steps_is_a_second_of_samples() {
        let mut mixer = Mixer::new(1_789_773.0);
        for _ in 0..1_789_773 {
            mixer.add([0.1, 0.1], 1.0);
        }
        assert!(mixer.take().len().abs_diff(RATE as usize) <= 1);
    }
}
