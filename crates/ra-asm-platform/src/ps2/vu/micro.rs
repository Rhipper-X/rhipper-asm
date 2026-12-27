//! A vector unit running a program of its own: pairs of an upper and a lower instruction, both
//! reading what was there before the pair.
//!
//! A result stalls whoever reads it too early, so its time shows nowhere but in the things that do
//! not wait: the flags, which an instruction sees as they were four cycles ago, and `Q` and `P`,
//! which keep their old value until their division is through.

use crate::ps2::meters;
use crate::{meter, profile};
use std::collections::VecDeque;

use super::{Vu, float};

/// The cycles an operation takes until its result and its flags are there.
const LATENCY: u64 = 4;
/// The pairs after which a program that does not end is given up.
const LIMIT: u32 = 1 << 20;

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    mac: u32,
    status: u32,
    clip: u32,
}

/// Where a program stands.
#[derive(Default)]
pub(super) struct Pipeline {
    cycle: u64,
    /// The cycle each lane of each register can be read at.
    ready: Vec<[u64; 4]>,
    seen: Flags,
    coming: VecDeque<(u64, Flags)>,
    q: Option<(u64, u32)>,
    p: Option<(u64, u32)>,
    /// The integer register the last pair wrote, and its value before: what a branch right after
    /// still sees.
    before: Option<(usize, u16)>,
}

/// The lanes of `ft` an upper instruction reads.
fn second_source(word: u32) -> u32 {
    let first = word & 63;
    let twice = first >= 60;
    let code = if twice { word >> 4 & 0x7c | word & 3 } else { first };
    match code {
        16..=23 | 29 if twice => 0,
        31 if twice => 1,
        0..=27 => 8 >> (word & 3),
        40..=46 => word >> 21 & 15,
        47 if !twice => word >> 21 & 15,
        _ => 0,
    }
}

/// The register an upper instruction writes, if it is not the accumulator.
fn target(word: u32) -> usize {
    if word & 63 < 60 {
        return (word >> 6 & 31) as usize;
    }
    if matches!(word >> 4 & 0x7c | word & 3, 16..=23 | 29) { (word >> 16 & 31) as usize } else { 0 }
}

fn signed(word: u32, bits: u32) -> u16 {
    ((word << (32 - bits)).cast_signed() >> (32 - bits)) as u16
}

impl Vu {
    /// Runs the program at the pair `start`, or on from where the last one ended, to its end.
    /// `kick` is given the memory and the quadword of each packet the program sends.
    pub fn run(&mut self, start: Option<u16>, kick: &mut dyn FnMut(&[u8], usize)) {
        let size = self.program.len();
        let began = meter::on().then(std::time::Instant::now);
        // What the synthesizer made of its packets is counted there.
        let (pairs, before) = (self.ran[1], profile::nanos());
        if let Some(start) = start {
            self.pc = usize::from(start) * 8 % size;
        }
        if self.native.shadowed {
            self.run_shadowed(kick, LIMIT);
        } else if !self.run_compiled(kick, LIMIT) {
            self.interpret(kick);
        }
        if let Some(began) = began {
            let spent: u64 = profile::nanos().iter().zip(before).map(|(now, before)| now - before).sum();
            meter::add(meters::VU_NANOS, (began.elapsed().as_nanos() as u64).saturating_sub(spent));
            meter::add(meters::PROGRAMS, 1);
            meter::add(meters::PAIRS, self.ran[1] - pairs);
        }
    }

    /// Runs the program at the unit's place pair by pair.
    pub(super) fn interpret(&mut self, kick: &mut dyn FnMut(&[u8], usize)) {
        let size = self.program.len();
        let flags = Flags { mac: self.mac, status: self.status, clip: self.clip };
        self.pipeline = Pipeline { ready: vec![[0; 4]; 33], seen: flags, ..Pipeline::default() };
        let mut branch = None;
        let mut ending = false;
        let mut ended = false;
        let mut kicked = None;
        self.ran[0] += 1;
        for _ in 0..LIMIT {
            let at = self.pc;
            let word = |at: usize| u32::from_le_bytes(self.program[at..at + 4].try_into().unwrap_or_default());
            let (lower, upper) = (word(at), word(at + 4));
            self.pc = branch.take().unwrap_or((at + 8) % size);
            // A packet leaves behind the pair that sent it, whose stores it still takes along.
            let sent = std::mem::take(&mut kicked);
            self.pair(upper, lower, at, &mut branch, &mut kicked);
            if let Some(packet) = sent {
                kick(&self.memory, packet);
            }
            self.ran[1] += 1;
            if ending {
                ended = true;
                break;
            }
            ending = upper >> 30 & 1 != 0;
        }
        self.ran[2] += u64::from(!ended);
        if let Some(packet) = kicked {
            kick(&self.memory, packet);
        }
        self.settle(u64::MAX);
    }

    /// Lets what is through by `cycle` show.
    fn settle(&mut self, cycle: u64) {
        while let Some(&(when, flags)) = self.pipeline.coming.front()
            && when <= cycle
        {
            self.pipeline.seen = flags;
            self.pipeline.coming.pop_front();
        }
        if let Some((_, value)) = self.pipeline.q.take_if(|(when, _)| *when <= cycle) {
            self.q = value;
        }
        if let Some((_, value)) = self.pipeline.p.take_if(|(when, _)| *when <= cycle) {
            self.p = value;
        }
    }

    /// Waits until the `lanes` of register `n` are there.
    fn wait(&mut self, n: usize, lanes: u32) {
        for lane in 0..4 {
            if n != 0 && lanes & 8 >> lane != 0 {
                self.pipeline.cycle = self.pipeline.cycle.max(self.pipeline.ready[n][lane]);
            }
        }
    }

    fn written(&mut self, n: usize, lanes: u32) {
        for lane in 0..4 {
            if lanes & 8 >> lane != 0 {
                self.pipeline.ready[n][lane] = self.pipeline.cycle + LATENCY;
            }
        }
    }

    fn pair(&mut self, upper: u32, lower: u32, at: usize, branch: &mut Option<usize>, kicked: &mut Option<usize>) {
        let immediate = upper >> 31 != 0;
        let lanes = upper >> 21 & 15;
        self.wait((upper >> 11 & 31) as usize, if upper & 0x7ff == 0x1ff { 0xe } else { lanes });
        self.wait((upper >> 16 & 31) as usize, second_source(upper));
        if !immediate {
            self.wait_for_lower(lower);
        }
        self.settle(self.pipeline.cycle);

        let to = target(upper);
        let held = self.f[to];
        let before = (self.mac, self.status, self.clip);
        self.macro_mode(upper & 0x7ff_ffff);
        if immediate {
            self.i = lower;
            self.pipeline.before = None;
        } else {
            // The lower one reads what was there before the upper one wrote; where both write a
            // register the upper one's stays.
            let result = std::mem::replace(&mut self.f[to], held);
            self.lower(lower, at, branch, kicked);
            if to != 0 {
                self.f[to] = result;
            }
        }
        if to != 0 {
            self.written(to, lanes);
        }
        if before != (self.mac, self.status, self.clip) {
            let flags = Flags { mac: self.mac, status: self.status, clip: self.clip };
            self.pipeline.coming.push_back((self.pipeline.cycle + LATENCY, flags));
        }
        self.pipeline.cycle += 1;
    }

    fn wait_for_lower(&mut self, word: u32) {
        let (lanes, ft, fs) = super::fields(word);
        let (from, to) = (8 >> (word >> 21 & 3), 8 >> (word >> 23 & 3));
        match word >> 25 {
            0x01 => self.wait(fs, lanes),
            0x40 if word & 63 >= 60 => match word >> 4 & 0x7c | word & 3 {
                48 | 53 | 55 => self.wait(fs, lanes),
                56 | 58 => {
                    self.wait(fs, from);
                    self.wait(ft, to);
                    self.wait_for_q();
                }
                57 => {
                    self.wait(ft, to);
                    self.wait_for_q();
                }
                59 => self.wait_for_q(),
                60 | 66 | 67 => self.wait(fs, from),
                112..=122 | 124..=126 => {
                    self.wait(fs, 0xf);
                    self.wait_for_p();
                }
                49 => self.wait(fs, 0xf),
                123 => self.wait_for_p(),
                _ => {}
            },
            _ => {}
        }
    }

    fn wait_for_q(&mut self) {
        if let Some((when, _)) = self.pipeline.q {
            self.pipeline.cycle = self.pipeline.cycle.max(when);
        }
    }

    fn wait_for_p(&mut self) {
        if let Some((when, _)) = self.pipeline.p {
            self.pipeline.cycle = self.pipeline.cycle.max(when);
        }
    }

    fn set_integer(&mut self, n: usize, value: u16) {
        if n != 0 {
            self.vi[n] = value;
        }
    }

    #[allow(clippy::too_many_lines)]
    fn lower(&mut self, word: u32, at: usize, branch: &mut Option<usize>, kicked: &mut Option<usize>) {
        let (lanes, ft, fs) = super::fields(word);
        let (it, is) = (ft & 15, fs & 15);
        let last = self.pipeline.before.take();
        let offset = signed(word, 11);
        let wide = (word & 0x7ff | word >> 10 & 0x7800) as u16;
        let flags = self.pipeline.seen;
        let twelve = word & 0x7ff | word >> 10 & 0x800;
        let clip = word & 0xff_ffff;
        let size = self.program.len();
        // A branch right behind the instruction that wrote its register still sees the old value.
        let tested = |this: &Self, n: usize| match last {
            Some((wrote, old)) if wrote == n => old,
            _ => this.vi[n],
        };
        let place = (at + 8).wrapping_add_signed(isize::from(offset.cast_signed()) * 8) % size;
        let link = ((at + 16) / 8) as u16;
        let (a, b) = (tested(self, is), tested(self, it));
        let first = (0..4).find(|lane| lanes & 8 >> lane != 0);
        match word >> 25 {
            0x00 => {
                let value = self.load(self.vi[is].wrapping_add(offset));
                self.write(ft, lanes, value);
                self.written(ft, lanes);
            }
            0x01 => self.store(self.vi[it].wrapping_add(offset), lanes, self.f[fs]),
            0x04 => {
                let value = self.load(self.vi[is].wrapping_add(offset));
                self.set_integer(it, value[first.unwrap_or(0)] as u16);
            }
            0x05 => self.store(self.vi[is].wrapping_add(offset), lanes, [u32::from(self.vi[it]); 4]),
            0x08 | 0x09 => {
                self.pipeline.before = Some((it, self.vi[it]));
                let value = if word >> 25 == 8 { self.vi[is].wrapping_add(wide) } else { self.vi[is].wrapping_sub(wide) };
                self.set_integer(it, value);
            }
            0x10 => self.vi[1] = u16::from(flags.clip == clip),
            0x11 => self.clip = clip,
            0x12 => self.vi[1] = u16::from(flags.clip & clip != 0),
            0x13 => self.vi[1] = u16::from(flags.clip | clip == 0xff_ffff),
            0x14 => self.set_integer(it, u16::from(flags.status & 0xfff == twelve)),
            0x15 => self.status = self.status & 0x3f | twelve & 0xfc0,
            0x16 => self.set_integer(it, (flags.status & twelve) as u16),
            0x17 => self.set_integer(it, (flags.status & 0xfff | twelve) as u16),
            0x18 => self.set_integer(it, u16::from(flags.mac as u16 == self.vi[is])),
            0x1a => self.set_integer(it, flags.mac as u16 & self.vi[is]),
            0x1b => self.set_integer(it, flags.mac as u16 | self.vi[is]),
            0x1c => self.set_integer(it, (flags.clip & 0xfff) as u16),
            0x20 => *branch = Some(place),
            0x21 => {
                self.set_integer(it, link);
                *branch = Some(place);
            }
            0x24 | 0x25 => {
                *branch = Some(usize::from(self.vi[is]) * 8 % size);
                if word >> 25 == 0x25 {
                    self.set_integer(it, link);
                }
            }
            0x28 if a == b => *branch = Some(place),
            0x29 if a != b => *branch = Some(place),
            0x2c if a.cast_signed() < 0 => *branch = Some(place),
            0x2d if a.cast_signed() > 0 => *branch = Some(place),
            0x2e if a.cast_signed() <= 0 => *branch = Some(place),
            0x2f if a.cast_signed() >= 0 => *branch = Some(place),
            0x40 => self.special(word, kicked),
            _ => {}
        }
    }

    /// The lower instructions that share their codes with the main core's own.
    fn special(&mut self, word: u32, kicked: &mut Option<usize>) {
        let (lanes, ft, fs) = super::fields(word);
        let (it, is) = (ft & 15, fs & 15);
        let code = if word & 63 >= 60 { word >> 4 & 0x7c | word & 3 } else { word & 63 };
        let cycle = self.pipeline.cycle;
        match code {
            48..=53 => {
                let to = if word & 63 == 50 { it } else { (word >> 6 & 15) as usize };
                if word & 63 < 60 {
                    self.pipeline.before = Some((to, self.vi[to]));
                } else if code >= 52 {
                    let stepped = if code == 52 { is } else { it };
                    self.pipeline.before = Some((stepped, self.vi[stepped]));
                }
                self.macro_mode(word);
                if word & 63 >= 60 && code != 53 {
                    self.written(ft, lanes);
                }
            }
            54 | 55 => {
                let stepped = if code == 54 { is } else { it };
                self.pipeline.before = Some((stepped, self.vi[stepped]));
                self.macro_mode(word);
                if code == 54 {
                    self.written(ft, lanes);
                }
            }
            56..=58 => {
                let old = self.q;
                self.macro_mode(word);
                let result = std::mem::replace(&mut self.q, old);
                self.pipeline.q = Some((cycle + if code == 58 { 13 } else { 7 }, result));
            }
            60..=67 => {
                self.macro_mode(word);
                if matches!(code, 61 | 64 | 65) {
                    self.written(ft, lanes);
                }
            }
            100 => {
                self.write(ft, lanes, [self.p; 4]);
                self.written(ft, lanes);
            }
            104 => self.set_integer(it, self.top),
            105 => self.set_integer(it, self.itop),
            108 => *kicked = Some(usize::from(self.vi[is]) * 16 % self.memory.len()),
            112..=122 | 124..=126 => {
                let (result, takes) = Self::elementary_of(code, self.f[fs], (word >> 21 & 3) as usize);
                self.pipeline.p = Some((cycle + takes, result));
            }
            _ => {}
        }
    }

    /// The elementary functions, with the cycles each takes.
    pub(super) fn elementary_of(code: u32, v: [u32; 4], lane: usize) -> (u32, u64) {
        const ONE: u32 = 0x3f80_0000;
        let real = |bits: u32| f32::from_bits(bits);
        let add = |a: u32, b: u32| float::add(a, b).value;
        let squares = || (0..3).map(|n| float::mul(v[n], v[n]).value).fold(0, add);
        let one_over = |value: u32| float::div(ONE, value);
        let x = v[lane];
        match code {
            112 => (squares(), 11),
            113 => (one_over(squares()), 18),
            114 => (float::sqrt(squares()), 18),
            115 => (one_over(float::sqrt(squares())), 24),
            116 => (real(v[1]).atan2(real(v[0])).to_bits(), 54),
            117 => (real(v[2]).atan2(real(v[0])).to_bits(), 54),
            118 => (v.into_iter().fold(0, add), 12),
            120 => (float::sqrt(x), 12),
            121 => (one_over(float::sqrt(x)), 18),
            122 => (one_over(x), 12),
            124 => (real(x).sin().to_bits(), 29),
            125 => (real(x).atan().to_bits(), 54),
            _ => ((-real(x)).exp().to_bits(), 44),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOP: u32 = 0x2ff;
    const END: u32 = 1 << 30;

    fn program(pairs: &[(u32, u32)]) -> Vu {
        let mut vu = Vu::new(0x1000);
        for (n, (upper, lower)) in pairs.iter().enumerate() {
            vu.program[8 * n..8 * n + 4].copy_from_slice(&lower.to_le_bytes());
            vu.program[8 * n + 4..8 * n + 8].copy_from_slice(&upper.to_le_bytes());
        }
        vu
    }

    fn iaddiu(it: u32, is: u32, by: u32) -> u32 {
        8 << 25 | it << 16 | is << 11 | by
    }

    #[test]
    fn a_program_ends_behind_the_pair_after_its_mark() {
        let mut vu = program(&[(NOP, iaddiu(1, 0, 1)), (NOP | END, iaddiu(2, 0, 2)), (NOP, iaddiu(3, 0, 3)), (NOP, iaddiu(4, 0, 4))]);
        vu.run(Some(0), &mut |_, _| {});
        assert_eq!((1..5).map(|n| vu.control(n)).collect::<Vec<_>>(), [1, 2, 3, 0]);
        // The next start goes on from there.
        vu.program[0x24..0x28].copy_from_slice(&END.to_le_bytes());
        vu.run(None, &mut |_, _| {});
        assert_eq!(vu.control(4), 4);
    }

    #[test]
    fn a_branch_sees_the_register_as_it_was_before_the_pair_ahead_of_it() {
        // `ibne vi1, vi0, +2` right behind the write of vi1, and again a pair later.
        let ibne = 0x29 << 25 | 1 << 11 | 2;
        let mut vu = program(&[
            (NOP, iaddiu(1, 0, 1)),
            (NOP, ibne),
            (NOP, iaddiu(2, 0, 1)),
            (NOP, ibne),
            (NOP, 0x40 << 25),
            (NOP, iaddiu(3, 0, 1)),
            (NOP | END, iaddiu(4, 0, 1)),
        ]);
        vu.run(Some(0), &mut |_, _| {});
        assert_eq!((vu.control(2), vu.control(3), vu.control(4)), (1, 0, 1));
    }

    #[test]
    fn a_packet_is_sent_from_where_the_register_says() {
        let xgkick = 0x40 << 25 | 1 << 11 | 27 << 6 | 60;
        let mut vu = program(&[(NOP, iaddiu(1, 0, 5)), (NOP | END, xgkick)]);
        let mut sent = Vec::new();
        vu.run(Some(0), &mut |_, at| sent.push(at));
        assert_eq!(sent, [0x50]);
    }
}
