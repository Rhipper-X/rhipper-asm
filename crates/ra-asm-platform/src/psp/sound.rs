//! The PSP's sound device: two queues of samples it plays and one it records into, all filled and
//! emptied by the memory controllers. The kernel mixes a program's channels itself; what comes
//! here is the mix.

use std::collections::VecDeque;

/// The samples a queue holds, each two halves in a word.
const DEPTH: usize = 24;

#[derive(Default)]
pub struct Sound {
    /// The queues that run, and those that say when they are empty.
    runs: u32,
    tells: u32,
    empty: u32,
    queues: [VecDeque<u32>; 2],
    /// Samples recorded and not taken; there is no microphone, so they are silence.
    recorded: u32,
    rate: u32,
    kept: std::collections::BTreeMap<u32, u32>,
    /// The part of a sample that has passed, in cycles times the rate.
    passed: u64,
    since: u64,
    /// What was played and not taken yet, left and right.
    pub heard: Vec<[i16; 2]>,
}

impl Sound {
    /// Samples in a second.
    pub fn rate(&self) -> u32 {
        if self.rate == 256 { 48_000 } else { 44_100 }
    }

    pub fn line(&self) -> bool {
        self.empty & self.tells != 0
    }

    /// The words a queue's register has room for, or has to give.
    pub fn ready(&self, at: u32) -> u32 {
        match at {
            0x60 | 0x70 => (DEPTH - self.queues[(at as usize - 0x60) / 16].len()) as u32,
            0x80 => self.recorded,
            _ => 0,
        }
    }

    /// Plays up to `now`; whether anything changed for the others.
    pub fn tick(&mut self, now: u64, second: u64) -> bool {
        self.passed += (now - self.since) * u64::from(self.rate());
        self.since = now;
        let samples = self.passed / second;
        self.passed %= second;
        for _ in 0..samples {
            let mut sum = [0i32; 2];
            for (n, queue) in self.queues.iter_mut().enumerate() {
                if self.runs >> n & 1 == 0 {
                    continue;
                }
                match queue.pop_front() {
                    Some(sample) => {
                        sum[0] += i32::from(sample as i16);
                        sum[1] += i32::from((sample >> 16) as i16);
                    }
                    None => self.empty |= 1 << n,
                }
            }
            self.heard.push(sum.map(|x| x.clamp(-0x8000, 0x7fff) as i16));
            if self.runs & 4 != 0 {
                self.recorded = (self.recorded + 1).min(DEPTH as u32);
            }
        }
        samples != 0
    }

    pub fn load(&mut self, at: u32) -> u32 {
        match at {
            0x04 => self.runs,
            0x0c => 0,
            0x1c => self.empty,
            0x24 => self.tells,
            // Room in each queue.
            0x28 => 0x40 | (0..2).filter(|n| self.queues[*n].len() < DEPTH).fold(0, |sum, n| sum | 0x10 << n),
            0x40 | 0x50 => 0,
            0x80 => {
                self.recorded = self.recorded.saturating_sub(1);
                0
            }
            _ => self.kept.get(&at).copied().unwrap_or(0),
        }
    }

    pub fn store(&mut self, at: u32, value: u32) {
        match at {
            0x04 => self.runs = value & 7,
            0x20 => self.empty &= !value,
            0x24 => self.tells = value & 7,
            0x2c => (0..2).filter(|n| value >> n & 1 != 0).for_each(|n| self.queues[n].clear()),
            0x38 => self.rate = value,
            0x60 | 0x70 => {
                let queue = &mut self.queues[(at as usize - 0x60) / 16];
                if queue.len() < DEPTH {
                    queue.push_back(value);
                }
            }
            _ => {
                self.kept.insert(at, value);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_queue_plays_at_its_rate_and_tells_when_it_is_empty() {
        let mut sound = Sound::default();
        for n in 0..3 {
            sound.store(0x60, 0x0001_0000 * n + 7);
        }
        sound.store(0x04, 1);
        sound.store(0x24, 1);
        assert_eq!(sound.ready(0x60), 21);
        sound.tick(3 * 100 + 1, 4_410_000);
        assert_eq!(sound.heard, [[7, 0], [7, 1], [7, 2]]);
        assert!(!sound.line());
        sound.tick(500, 4_410_000);
        assert!(sound.line());
        sound.store(0x20, 1);
        assert!(!sound.line());
    }
}
