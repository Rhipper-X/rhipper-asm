//! The PSP's two memory controllers of eight channels each, which are ARM's PrimeCell 080: a
//! channel moves a block a unit at a time, then takes the next from a chain in memory.
//!
//! The channels are here; [`super::machine`] moves the bytes, because the devices are its.

/// The channels of both controllers.
pub const CHANNELS: usize = 16;

/// A channel's switches: on, an interrupt when a block is done, held still.
const ON: u32 = 1;
const TELLS: u32 = 1 << 15;
const HELD: u32 = 1 << 18;

#[derive(Debug, Clone, Copy, Default)]
pub struct Channel {
    pub from: u32,
    pub to: u32,
    pub next: u32,
    pub control: u32,
    pub switches: u32,
}

/// The kinds of a channel's transfers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    /// Memory to memory.
    Within,
    ToDevice,
    FromDevice,
}

impl Channel {
    pub fn runs(&self) -> bool {
        self.switches & (ON | HELD) == ON
    }

    pub fn way(&self) -> Way {
        match self.switches >> 11 & 3 {
            1 => Way::ToDevice,
            2 => Way::FromDevice,
            _ => Way::Within,
        }
    }

    /// The units left in the block.
    pub fn left(&self) -> u32 {
        self.control & 0xfff
    }

    /// The bytes of a unit, where it is read and where it is written.
    pub fn units(&self) -> (u32, u32) {
        (1 << (self.control >> 18 & 3).min(2), 1 << (self.control >> 21 & 3).min(2))
    }

    /// Steps past `count` units.
    pub fn pass(&mut self, count: u32) {
        let (size, _) = self.units();
        if self.control & 1 << 26 != 0 {
            self.from = self.from.wrapping_add(count * size);
        }
        if self.control & 1 << 27 != 0 {
            self.to = self.to.wrapping_add(count * size);
        }
        self.control -= count;
    }
}

#[derive(Default)]
pub struct Dma {
    pub channels: [Channel; CHANNELS],
    /// The blocks done and not acknowledged, a bit for each channel.
    done: u32,
    settings: [u32; 2],
}

impl Dma {
    /// Whether a controller asks for the processor.
    pub fn line(&self, controller: usize) -> bool {
        self.done >> (8 * controller) & 0xff != 0
    }

    /// Whether a channel has anything to do.
    pub fn busy(&self) -> bool {
        self.channels.iter().any(Channel::runs)
    }

    /// A channel's block is over: it says so if it was asked to. Its next is at the address given
    /// back; without one it stops.
    pub fn finish(&mut self, n: usize) -> Option<u32> {
        let channel = &mut self.channels[n];
        if channel.control >> 31 != 0 && channel.switches & TELLS != 0 {
            self.done |= 1 << n;
        }
        let next = channel.next & !3;
        if next == 0 {
            channel.switches &= !ON;
        }
        (next != 0).then_some(next)
    }

    pub fn load(&self, controller: usize, at: u32) -> u32 {
        let done = self.done >> (8 * controller) & 0xff;
        match at {
            0x000 | 0x004 | 0x014 => done,
            0x01c => (0..8).filter(|n| self.channels[8 * controller + n].switches & ON != 0).fold(0, |sum, n| sum | 1 << n),
            0x030 => self.settings[controller],
            0x100..0x200 => {
                let channel = &self.channels[8 * controller + (at >> 5 & 7) as usize];
                match at & 0x1f {
                    0x00 => channel.from,
                    0x04 => channel.to,
                    0x08 => channel.next,
                    0x0c => channel.control,
                    0x10 => channel.switches,
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    pub fn store(&mut self, controller: usize, at: u32, value: u32) {
        match at {
            0x008 => self.done &= !((value & 0xff) << (8 * controller)),
            0x030 => self.settings[controller] = value,
            0x100..0x200 => {
                let channel = &mut self.channels[8 * controller + (at >> 5 & 7) as usize];
                match at & 0x1f {
                    0x00 => channel.from = value,
                    0x04 => channel.to = value,
                    0x08 => channel.next = value,
                    0x0c => channel.control = value,
                    // The bit that says it is in the middle of something cannot be set.
                    0x10 => channel.switches = value & !(1 << 17),
                    _ => {}
                }
            }
            _ => {}
        }
    }
}

/// The third controller: the picture's way to the display, and three channels that copy memory in
/// units of up to sixteen bytes. A copy takes its time: the driver counts on a thread that started
/// one getting to wait for it before it is done.
#[derive(Default)]
pub struct Copier {
    pub channels: [Channel; 3],
    /// When each channel is done.
    due: [Option<u64>; 3],
    done: u32,
    /// The picture: where it is, its pixels' format, its width, its row, and its switches.
    pub picture: [u32; 5],
    kept: std::collections::BTreeMap<u32, u32>,
}

impl Copier {
    /// The first copying channel's place among the controller's.
    const FIRST: u32 = 2;
    /// The processor's cycles before a copy is under way, and the bytes copied in one after that: the
    /// memory's bus takes four at half the processor's clock, twice in a beat, there and back.
    const BEGIN: u64 = 1024;
    const RATE: u64 = 2;

    pub fn line(&self) -> bool {
        self.done != 0
    }

    /// The bytes a channel's block has.
    pub fn bytes(channel: &Channel) -> u32 {
        channel.left() << (channel.control >> 18 & 7).min(4)
    }

    /// A channel, and the chain after it, has copied `bytes` from `now` on, in cycles.
    pub fn takes(&mut self, n: usize, bytes: u32, now: u64) {
        self.due[n] = Some(now + Self::BEGIN + u64::from(bytes) / Self::RATE);
    }

    /// Ends the copies that are over by `now`; whether there was one.
    pub fn tick(&mut self, now: u64) -> bool {
        let mut any = false;
        for n in 0..self.due.len() {
            if self.due[n].is_some_and(|due| due <= now) {
                self.due[n] = None;
                self.channels[n].switches &= !ON;
                self.done |= 1 << (Self::FIRST + n as u32);
                any = true;
            }
        }
        any
    }

    fn channel(at: u32) -> Option<(usize, u32)> {
        (0x180..0x1e0).contains(&at).then(|| (((at - 0x180) / 0x20) as usize, at & 0x1f))
    }

    pub fn load(&self, at: u32) -> u32 {
        if let Some((n, at)) = Self::channel(at) {
            let channel = &self.channels[n];
            return [channel.from, channel.to, channel.next, channel.control, channel.switches].get(at as usize / 4).copied().unwrap_or(0);
        }
        match at {
            0x004 | 0x014 => self.done,
            0x100..0x114 => self.picture[(at as usize - 0x100) / 4],
            _ => self.kept.get(&at).copied().unwrap_or(0),
        }
    }

    /// Gives back the channel this starts.
    pub fn store(&mut self, at: u32, value: u32) -> Option<usize> {
        if let Some((n, at)) = Self::channel(at) {
            let channel = &mut self.channels[n];
            match at {
                0x00 => channel.from = value,
                0x04 => channel.to = value,
                0x08 => channel.next = value,
                0x0c => channel.control = value,
                0x10 => {
                    channel.switches = value;
                    return (value & ON != 0).then_some(n);
                }
                _ => {}
            }
            return None;
        }
        match at {
            0x008 => self.done &= !value,
            0x100..0x114 => self.picture[(at as usize - 0x100) / 4] = value,
            _ => {
                self.kept.insert(at, value);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_channel_steps_through_its_block_and_says_it_is_done() {
        let mut dma = Dma::default();
        for (at, value) in [(0x120, 0x0800_0000), (0x124, 0x1e00_0060), (0x12c, 0x8448_9004), (0x130, 0xc841)] {
            dma.store(1, at, value);
        }
        let channel = &mut dma.channels[9];
        assert!(channel.runs() && channel.way() == Way::ToDevice);
        assert_eq!((channel.left(), channel.units()), (4, (4, 4)));
        channel.pass(4);
        assert_eq!((channel.from, channel.to, channel.left()), (0x0800_0010, 0x1e00_0060, 0));
        assert_eq!(dma.finish(9), None);
        assert!(dma.line(1) && !dma.line(0) && !dma.busy());
        dma.store(1, 0x008, 2);
        assert!(!dma.line(1));
    }
}
