//! The sound output as the kernel gives it to the one process that feeds it: a stretch of memory
//! they share, with three rings of blocks (the analogue and digital outputs together, and the
//! two optical ones) and what says which blocks are ready. Each period the output takes a block
//! from every ring that runs, and tells the process through the ring's queue.

use std::collections::VecDeque;

use super::kernel::errors::{EFAULT, EINVAL, ENOMEM, ESRCH};
use super::kernel::{Kernel, failed};
use super::memory::PAGE;
use super::objects::Object;

/// The size of what is shared, and where in it the rings and the rest of the control are.
const SHARED: u32 = 0x2_0000;
const CONTROL: u32 = 0x1_c000;
const RING: u32 = 0x230;
const ENTRIES: i32 = 16;
/// The blocks' regions in what is shared: the first ring's, the other two's, and silence.
const REGIONS: [u32; 3] = [0, 0x1_0000, 0x1_4000];
const SILENCE: u32 = 0x1_8000;
/// The size of a block of each ring.
const BLOCKS: [u32; 3] = [0x1000, 0x400, 0x400];
/// Where the output says the shared memory is for its own reads.
const OUTPUT_BASE: u32 = 0x3000_0000;
/// The names the rings' events come under.
const NAMES: [u64; 3] = [0x8000_0000_0040_0100, 0x8000_0000_0040_0200, 0x8000_0000_0040_0300];
/// A period: a hundred and twenty-eight samples at forty-eight thousand a second.
const PERIOD: u64 = 2_666_667;
/// The most blocks kept for whoever plays them.
const KEPT: usize = 64;

#[derive(Debug, Default)]
pub struct Sound {
    handle: u32,
    process: u32,
    /// Where what is shared is in the process, or zero.
    shared: u32,
    queues: [Option<u32>; 3],
    prepared: bool,
    running: bool,
    /// When the next period starts.
    pub next: Option<u64>,
    /// The blocks the first ring gave that nobody has played yet: eight channels of floats.
    pub blocks: VecDeque<Vec<u8>>,
    /// How many blocks the output took.
    pub taken: u64,
}

impl Kernel {
    /// The sound output's calls, 650 to 659.
    pub(super) fn sound_call(&mut self, number: u64, a: &[u64; 8]) -> u64 {
        if number == 650 {
            if self.sound.shared != 0 {
                return failed(EINVAL);
            }
            let Some(at) = self.user_area.take(SHARED, PAGE as u32) else { return failed(ENOMEM) };
            self.memory.map(at, SHARED);
            // Two words the process expects to find set.
            self.memory.set_u32(at + CONTROL + 0x6cc, 0x8000);
            self.memory.set_u32(at + CONTROL + 0x6d0, 0xdead_beef);
            self.serial += 1;
            self.sound = Sound { handle: 0x6000_0000 | self.serial, process: self.process, shared: at, ..Sound::default() };
            return if self.memory.set_u32(a[0] as u32, self.sound.handle).is_some() { 0 } else { failed(EFAULT) };
        }
        if self.sound.shared == 0 || a[0] != u64::from(self.sound.handle) {
            return failed(ESRCH);
        }
        let control = self.sound.shared + CONTROL;
        match number {
            651 => {
                self.memory.unmap(self.sound.shared, SHARED);
                self.user_area.give(self.sound.shared);
                self.sound = Sound::default();
            }
            652 => {
                if self.memory.set_u64(a[1] as u32, u64::from(self.sound.shared)).is_none() {
                    return failed(EFAULT);
                }
            }
            // The queues are the ones the process wrote the ids of; each block is told where the
            // output reads it.
            654 => {
                let mut queues = [None; 3];
                for (queue, at) in queues.iter_mut().zip([0x694, 0x6a8, 0x6bc]) {
                    let id = self.memory.u32(control + at).unwrap_or(0);
                    if !matches!(self.objects.get(&id), Some(Object::Queue { .. })) {
                        return failed(ESRCH);
                    }
                    *queue = Some(id);
                }
                self.sound.queues = queues;
                for ring in 0..3 {
                    let at = control + ring * RING;
                    self.memory.set_u32(at + 0x20, OUTPUT_BASE + SILENCE);
                    self.memory.set_u32(at + 4, 100);
                    for entry in 0..ENTRIES as u32 {
                        self.memory
                            .set_u32(at + 0x30 + entry * 0x20 + 0x1c, OUTPUT_BASE + REGIONS[ring as usize] + BLOCKS[ring as usize] * entry);
                    }
                }
            }
            655 => self.sound.queues = [None; 3],
            656 => {
                if self.sound.prepared {
                    return u64::MAX;
                }
                self.sound.prepared = true;
            }
            657 | 658 => {
                for ring in 0..3 {
                    let at = control + ring * RING;
                    if self.memory.u32(at) != Some(0) {
                        self.sound_clean(at);
                    }
                }
                self.sound.running = number == 657;
                self.sound.next = self.sound.running.then(|| self.time + PERIOD);
                if number == 657 {
                    for ring in 0..3 {
                        self.memory.set_u64(control + 0x7d0 + ring * 0x100, 0);
                        self.memory.set_u32(control + 0x7d0 + ring * 0x100 + 8, 0);
                        if let (Some(queue), true) = (self.sound.queues[ring as usize], self.memory.u32(control + ring * RING) != Some(0)) {
                            self.queue_send(queue, [NAMES[ring as usize], u64::from(ring), 0, 0]);
                        }
                    }
                }
            }
            659 => {
                if self.memory.set_u64(a[2] as u32, if a[1] == 1 { 1 } else { u64::from(OUTPUT_BASE) }).is_none() {
                    return failed(EFAULT);
                }
            }
            _ => {}
        }
        0
    }

    /// Empties a ring: it is read and written from its start, and no block of it is ready.
    fn sound_clean(&mut self, ring: u32) {
        for at in [8, 0xc, 0x14] {
            self.memory.set_u32(ring + at, 0);
        }
        self.memory.set_u64(ring + 0x28, 0);
        for entry in 0..ENTRIES as u32 {
            let at = ring + 0x30 + entry * 0x20;
            self.memory.set_u32(at, 0);
            self.memory.set_u64(at + 8, 0);
            self.memory.set_u64(at + 0x10, 0);
        }
    }

    /// What the output does when a period starts: each ring that runs gives its next block, if
    /// it is ready, and the process is told every so many blocks.
    pub(super) fn sound_turn(&mut self) {
        if !self.sound.next.is_some_and(|at| at <= self.time) {
            return;
        }
        self.sound.next = self.sound.next.map(|at| (at + PERIOD).max(self.time + 1));
        self.switch(self.sound.process);
        let ticks = self.ticks();
        for ring in 0..3 {
            let at = self.sound.shared + CONTROL + ring * RING;
            let word = |kernel: &Self, offset: u32| kernel.memory.u32(at + offset).unwrap_or(0) as i32;
            let (active, read, most, step) = (word(self, 0), word(self, 8).clamp(0, ENTRIES - 1), word(self, 0x10), word(self, 0x18));
            if active == 0 || most <= 0 {
                continue;
            }
            let late = i32::from(most > 2);
            // The block before the one read is the one that sounds now.
            let sounding = (read + most - late - 1).rem_euclid(most).clamp(0, ENTRIES - 1) as u32;
            self.memory.set_u64(at + 0x30 + sounding * 0x20 + 0x10, ticks);
            let entry = at + 0x30 + read as u32 * 0x20;
            if self.memory.u32(entry).unwrap_or(0) & 1 == 0 {
                continue;
            }
            if ring == 0 {
                let from = self.memory.u32(entry + 0x1c).unwrap_or(0).wrapping_sub(OUTPUT_BASE);
                let mut block = vec![0; BLOCKS[0] as usize];
                if from <= SHARED - BLOCKS[0] && self.memory.read(self.sound.shared + from, &mut block) {
                    self.sound.blocks.push_back(block);
                    self.sound.blocks.drain(..self.sound.blocks.len().saturating_sub(KEPT));
                }
            }
            self.sound.taken += 1;
            let told = (read + most - late).rem_euclid(most).clamp(0, ENTRIES - 1) as u32;
            let count = (word(self, 0x14) + 1).rem_euclid(step.max(1));
            self.memory.set_u32(entry, 0);
            self.memory.set_u32(at + 0x14, count as u32);
            self.memory.set_u32(at + 8, (read + 1).rem_euclid(most) as u32);
            if late ^ count == 0 {
                let (block, time) = (
                    self.memory.u64(at + 0x30 + told * 0x20 + 8).unwrap_or(0),
                    self.memory.u64(at + 0x30 + told * 0x20 + 0x10).unwrap_or(0),
                );
                if let Some(queue) = self.sound.queues[ring as usize] {
                    self.queue_send(queue, [NAMES[ring as usize], u64::from(ring), block, time]);
                }
            }
        }
    }
}
