//! The third of the paths to the graphics synthesizer, the one from memory. A program can mask it,
//! by the interface's mode or a command to the second vector unit's: it then stands between two
//! packets, with what comes in a queue, until it is let through beside the other paths.

use std::collections::VecDeque;

use super::front::Gs;

/// The quadwords the interface holds.
const ROOM: usize = 16;

#[derive(Default)]
pub struct Third {
    mode: u32,
    /// The mask of the vector unit's interface.
    masked: bool,
    /// The mask was taken off just now, which may be for one packet alone: the path stands after it
    /// until [`Self::open`].
    once: bool,
    paused: bool,
    queue: VecDeque<[u64; 2]>,
}

impl Third {
    /// Whether the path stands before a packet.
    pub fn stands(&self, gs: &Gs) -> bool {
        (self.masked || self.mode & 1 != 0 || self.paused) && gs.third_idle()
    }

    /// How many of the quadwords that come go straight on, whatever they are: all while the path is
    /// open, and a tag's data in any case.
    pub fn straight(&self, gs: &Gs) -> usize {
        if !self.queue.is_empty() {
            0
        } else if !self.masked && self.mode & 1 == 0 && !self.paused && !self.once {
            usize::MAX
        } else {
            gs.third_left()
        }
    }

    /// Sends on quadwords that go straight, four words each.
    pub fn feed_straight(&mut self, words: &[u32], gs: &mut Gs) {
        gs.third_all(words);
        self.pause(gs);
    }

    /// The path stands after the one packet it was let through for.
    fn pause(&mut self, gs: &Gs) {
        if self.once && gs.third_idle() {
            (self.once, self.paused) = (false, true);
        }
    }

    /// Whether it takes no more for now.
    pub fn full(&self, gs: &Gs) -> bool {
        self.queue.len() >= ROOM && self.stands(gs)
    }

    pub fn feed(&mut self, low: u64, high: u64, gs: &mut Gs) {
        self.queue.push_back([low, high]);
        self.go_on(gs);
    }

    /// Sends on what is held, as far as the path is open.
    pub fn go_on(&mut self, gs: &mut Gs) {
        while !self.stands(gs)
            && let Some([low, high]) = self.queue.pop_front()
        {
            gs.third(low, high);
            self.pause(gs);
        }
    }

    /// The vector unit's interface masks the path, or takes its mask off.
    pub fn mask(&mut self, masked: bool) {
        self.once = !masked && (self.masked || self.once);
        self.paused &= !masked;
        self.masked = masked;
    }

    /// The path is open for more than a packet.
    pub fn open(&mut self) {
        (self.once, self.paused) = (false, false);
    }

    pub fn set_mode(&mut self, mode: u32) {
        self.mode = mode & 5;
    }

    pub fn status(&self, gs: &Gs) -> u32 {
        let active = if gs.third_idle() { 0 } else { 0xe00 };
        self.mode | u32::from(self.masked) << 1 | active | (self.queue.len().min(ROOM) as u32) << 24
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A packet of one register that does nothing.
    const PACKET: [[u64; 2]; 2] = [[1 | 0x8000 | 1 << 60, 0xe], [0, 0x0f]];

    #[test]
    fn a_tags_data_goes_straight_through_a_mask() {
        let (mut path, mut gs) = (Third::default(), Gs::new());
        assert_eq!(path.straight(&gs), usize::MAX);
        // The mask comes off for one packet, of three quadwords after its tag.
        path.mask(true);
        assert_eq!(path.straight(&gs), 0);
        path.mask(false);
        path.feed(3 | 0x8000 | 1 << 60, 0xe, &mut gs);
        assert_eq!(path.straight(&gs), 3);
        path.feed_straight(&[0, 0, 0x0f, 0].repeat(2), &mut gs);
        assert!(!path.stands(&gs));
        path.feed_straight(&[0, 0, 0x0f, 0], &mut gs);
        assert!(path.stands(&gs) && path.straight(&gs) == 0);
    }

    #[test]
    fn a_masked_path_stands_between_packets() {
        let (mut path, mut gs) = (Third::default(), Gs::new());
        let mut feed = |path: &mut Third, [low, high]: [u64; 2]| path.feed(low, high, &mut gs);
        feed(&mut path, PACKET[0]);
        path.mask(true);
        // The packet in flight goes to its end, and the next ones wait.
        feed(&mut path, PACKET[1]);
        assert_eq!(path.queue.len(), 0);
        for _ in 0..8 {
            PACKET.into_iter().for_each(|quadword| feed(&mut path, quadword));
        }
        assert!(path.full(&gs));
        assert_eq!(path.status(&gs), 0x1000_0002);
        // Without the mask one passes, and all of them once it stays off.
        path.mask(false);
        path.go_on(&mut gs);
        assert_eq!(path.queue.len(), 14);
        path.mask(true);
        path.go_on(&mut gs);
        assert_eq!(path.queue.len(), 14);
        path.mask(false);
        path.open();
        path.go_on(&mut gs);
        assert_eq!((path.queue.len(), path.status(&gs)), (0, 0));
    }
}
