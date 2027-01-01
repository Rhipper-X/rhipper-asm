//! The PSP's small devices: the pins ([`Pins`]) and the four hardware timers ([`Timers`]).

/// The microsecond counter's and the timers' ticks in a second.
const TICKS: u64 = 48_000_000;

/// The pins the chips signal each other with. A pin that goes the way it is watched for asks for an
/// interrupt until that is acknowledged.
#[derive(Default)]
pub struct Pins {
    outputs: u32,
    level: u32,
    edges: [u32; 3],
    enabled: u32,
    asked: u32,
    other: [u32; 8],
}

impl Pins {
    pub fn line(&self) -> bool {
        self.asked & self.enabled != 0
    }

    /// A device moves its pin.
    pub fn set(&mut self, pin: u32, up: bool) {
        let bit = 1 << pin;
        let was = self.level & bit != 0;
        self.level = if up { self.level | bit } else { self.level & !bit };
        if up && !was {
            self.asked |= bit;
        }
    }

    pub fn load(&self, at: u32) -> u32 {
        match at {
            0x00 => self.outputs,
            0x04 => self.level,
            0x10..0x1c => self.edges[(at as usize - 0x10) / 4],
            0x1c => self.enabled,
            0x20 => self.asked,
            0x30..0x48 => self.other[(at as usize - 0x30) / 4],
            _ => 0,
        }
    }

    /// The pins the processor raised with this.
    pub fn store(&mut self, at: u32, value: u32) -> u32 {
        match at {
            0x00 => self.outputs = value,
            0x08 => {
                let raised = value & !self.level;
                self.level |= value;
                return raised;
            }
            0x0c => self.level &= !value,
            0x10..0x1c => self.edges[(at as usize - 0x10) / 4] = value,
            0x1c => self.enabled = value,
            0x24 => self.asked &= !value,
            0x30..0x48 => self.other[(at as usize - 0x30) / 4] = value,
            _ => {}
        }
        0
    }
}

/// A timer: it counts to its limit, asks for an interrupt and starts over, and counts how often.
#[derive(Clone, Copy, Default)]
struct Timer {
    control: u32,
    base: u32,
    /// The ticks of the clock its own is worked out of: so many of these to so many of those.
    parts: [u32; 2],
    /// The clock when it was at zero last, the times it has been full, and that it asks.
    since: u64,
    full: u32,
    asks: bool,
}

const LIMIT: u32 = 0x3f_ffff;
const RUNS: u32 = 1 << 23;

#[derive(Default)]
pub struct Timers([Timer; 4]);

impl Timer {
    /// The processor's cycles in one round of the counter.
    fn round(&self, second: u64) -> u64 {
        let limit = u64::from(self.control & LIMIT).max(1);
        let [numerator, denominator] = self.parts.map(|part| u64::from(part).max(1));
        (limit * denominator * second / (numerator * TICKS)).max(1)
    }

    fn runs(&self) -> bool {
        self.control & RUNS != 0
    }

    fn count(&self, now: u64, second: u64) -> u32 {
        if !self.runs() {
            return 0;
        }
        ((now - self.since) * u64::from(self.control & LIMIT) / self.round(second)) as u32 & LIMIT
    }
}

impl Timers {
    /// Lets the timers run to `now`; `second` is the cycles in one. Whether one asks anew.
    pub fn tick(&mut self, now: u64, second: u64) -> bool {
        let mut anew = false;
        for timer in self.0.iter_mut().filter(|timer| timer.runs()) {
            let round = timer.round(second);
            while now - timer.since >= round {
                timer.since += round;
                timer.full += 1;
                timer.asks = true;
                anew = true;
            }
        }
        anew
    }

    /// The timers that ask for an interrupt, a bit each.
    pub fn asking(&self) -> u32 {
        self.0.iter().enumerate().fold(0, |sum, (n, timer)| sum | u32::from(timer.asks) << n)
    }

    pub fn load(&mut self, at: u32, now: u64, second: u64) -> u32 {
        let timer = &mut self.0[(at >> 4 & 3) as usize];
        match at & 0x10f {
            // Reading the timer itself, not its picture, starts the count of its rounds over and
            // says the interrupt is seen to.
            0x000 => {
                timer.asks = false;
                timer.count(now, second) | std::mem::take(&mut timer.full) << 24
            }
            0x100 => timer.count(now, second) | timer.full << 24 | timer.control & RUNS,
            0x004 => timer.base,
            0x008 | 0x00c => timer.parts[(at >> 2 & 1) as usize],
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32, now: u64) {
        let timer = &mut self.0[(at >> 4 & 3) as usize];
        match at & 0x10f {
            0x000 => {
                if value >> 31 != 0 || value & RUNS != 0 && !timer.runs() {
                    (timer.since, timer.full, timer.base, timer.asks) = (now, 0, 0, false);
                }
                timer.control = value;
            }
            0x004 => timer.base = value,
            0x008 | 0x00c => timer.parts[(at >> 2 & 1) as usize] = value,
            _ => {}
        }
    }
}

/// The slow bus of two wires, with the clock generator and the amplifier on it.
#[derive(Default)]
pub struct SlowBus {
    fifo: std::collections::VecDeque<u8>,
    /// The device a read was begun with.
    asked: u8,
    clocks: [u8; 3],
    length: u32,
    speeds: [u32; 2],
    done: bool,
}

/// The clock generator's address, and the revision it answers with.
const CLOCKS: u8 = 0xd2;
const CLOCKS_REVISION: u8 = 0x18;

impl SlowBus {
    pub fn line(&self) -> bool {
        self.done
    }

    pub fn load(&mut self, at: u32) -> u32 {
        match at {
            0x08 => self.length,
            0x0c => u32::from(self.fifo.pop_front().unwrap_or(0)),
            0x10 | 0x14 => self.speeds[(at as usize - 0x10) / 4],
            0x28 => u32::from(self.done),
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32) {
        match at {
            0x04 => {
                match value {
                    // What is in the queue goes out, its first byte the device's address.
                    0x87 => {
                        let sent: Vec<u8> = self.fifo.drain(..).collect();
                        if let [CLOCKS, register, value, ..] = sent[..] {
                            if let Some(kept) = self.clocks.get_mut(usize::from(register & 0x7f)) {
                                *kept = value;
                            }
                        }
                    }
                    0x85 => {
                        self.asked = self.fifo.drain(..).next_back().unwrap_or(0) & !1;
                    }
                    0x8a => {
                        self.fifo.clear();
                        if self.asked == CLOCKS {
                            self.fifo.extend([3, CLOCKS_REVISION, self.clocks[1], self.clocks[2]]);
                        }
                    }
                    _ => {}
                }
                self.done = true;
            }
            0x08 => self.length = value & 0x7fff,
            0x0c => self.fifo.push_back(value as u8),
            0x10 | 0x14 => self.speeds[(at as usize - 0x10) / 4] = value,
            0x28 => self.done &= value & 1 == 0,
            _ => {}
        }
    }
}

/// The disc drive's controller, with no disc in it: it does what it is told and says so.
#[derive(Default)]
pub struct Drive {
    done: u32,
    tells: u32,
    kept: std::collections::BTreeMap<u32, u32>,
}

impl Drive {
    pub fn line(&self) -> bool {
        self.done & self.tells != 0
    }

    pub fn load(&self, at: u32) -> u32 {
        match at {
            0x20 => self.done,
            0x28 => self.tells,
            0x08 | 0x90 => self.kept.get(&at).copied().unwrap_or(0),
            _ => 0,
        }
    }

    pub fn store(&mut self, at: u32, value: u32) {
        match at {
            0x10 => self.done |= 1,
            0x24 => self.done &= !value,
            0x28 => self.tells |= value,
            0x2c => self.tells &= !value,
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
    fn a_pin_asks_until_it_is_acknowledged() {
        let mut pins = Pins::default();
        pins.store(0x1c, 1 << 4);
        pins.set(4, true);
        assert!(pins.line());
        pins.store(0x24, 1 << 4);
        assert!(!pins.line());
        assert_eq!(pins.store(0x08, 1 << 3), 1 << 3, "the processor raised the third");
        assert_eq!(pins.load(0x04), 0x18);
    }

    #[test]
    fn a_timer_asks_once_a_round() {
        let mut timers = Timers::default();
        timers.store(0x08, 1, 0);
        timers.store(0x0c, 48, 0);
        timers.store(0x00, RUNS | 100, 0);
        // 48 ticks of the clock to one of its own, 100 of those: 100 microseconds.
        timers.tick(222 * 99, 222_000_000);
        assert_eq!(timers.asking(), 0);
        timers.tick(222 * 201, 222_000_000);
        assert_eq!((timers.asking(), timers.load(0x100, 222 * 201, 222_000_000) >> 24), (1, 2));
        timers.load(0x000, 222 * 201, 222_000_000);
        assert_eq!(timers.asking(), 0);
    }
}
