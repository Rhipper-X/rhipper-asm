//! The PlayStation 2's sound processor: two cores of twenty-four voices, each much like the first
//! console's whole processor, over two megabytes of sound memory, at 48000 samples a second. The
//! first core's mix goes into the second's, whose mix is heard. Each has an input of its own too,
//! two buffers in the sound memory a DMA channel keeps full by itself, for sound the program has
//! decoded, and a reverb unit.
//!
//! Addresses are those of the sound memory's sixteen-bit words.

use crate::adpcm;
use crate::psx::spu::{Phase, Sweep, Voice, step_noise};

pub const RATE: u32 = 48_000;
const WORDS: usize = 0x10_0000;
const VOICES: usize = 24;
/// The I/O processor's cycles to a sample.
const CYCLES_PER_SAMPLE: u32 = 768;
/// The samples kept for a host that does not take them.
const KEPT: usize = RATE as usize;

/// A core's registers, by their offset. Those from `MAIN_VOLUME` on are apart from the others in
/// the processor's space, and follow them here.
const PITCH_MODULATION: usize = 0x180;
const NOISE_ON: usize = 0x184;
/// The voices heard left, sent to the reverb left, and the same to the right.
const TO: [usize; 4] = [0x188, 0x190, 0x18c, 0x194];
const MIX: usize = 0x198;
const CONTROL: usize = 0x19a;
const IRQ_ADDRESS: usize = 0x19c;
const KEY_ON: usize = 0x1a0;
const KEY_OFF: usize = 0x1a4;
const TRANSFER_ADDRESS: usize = 0x1a8;
const TRANSFER_PORT: usize = 0x1ac;
const STREAMING: usize = 0x1b0;
const VOICE_ADDRESSES: usize = 0x1c0;
const REVERB_START: usize = 0x2e0;
const REVERB_PLACES: usize = 0x2e4;
const REVERB_END: usize = 0x33c;
const ENDED: usize = 0x340;
const STATUS: usize = 0x344;
const MAIN_VOLUME: usize = 0x400;
const REVERB_VOLUME: usize = 0x404;
/// The other core's sound, and the input's.
const CORE_VOLUME: usize = 0x408;
const INPUT_VOLUME: usize = 0x40c;
const MAIN_VOLUME_NOW: usize = 0x410;
const REVERB_LEVELS: usize = 0x414;
const REGISTERS: usize = 0x428;

/// The offset of the second bank of registers in the processor's space, the size of a core's part,
/// and the register that says which core interrupted.
const APART: usize = 0x760;
const APART_SIZE: usize = 0x28;
const INTERRUPTED: usize = 0x7c2;

/// The status register's marks: a transfer may start, and one runs.
const READY: u16 = 0x80;
const MOVING: u16 = 0x400;

struct Core {
    regs: [u16; REGISTERS / 2],
    voices: Vec<Voice>,
    /// The block each voice is in.
    blocks: [usize; VOICES],
    volumes: [[Sweep; 2]; VOICES],
    main: [Sweep; 2],
    /// The voices to key off and on at the next sample.
    keys: [u32; 2],
    ended: u32,
    status: u16,
    noise: (u16, i32),
    /// The reverb's place in its work area and its last output.
    reverb_at: usize,
    reverb_out: [i32; 2],
    /// The half of the input's buffers that is to be filled.
    wants: Option<usize>,
    /// The words a channel has for the input.
    stream: std::collections::VecDeque<u16>,
    /// The words taken since the channel was last told, and whether it has any left.
    taken: u32,
    streams: bool,
}

impl Core {
    fn new() -> Self {
        Self {
            regs: [0; REGISTERS / 2],
            voices: vec![Voice::default(); VOICES],
            blocks: [0; VOICES],
            volumes: Default::default(),
            main: Default::default(),
            keys: [0; 2],
            ended: 0x00ff_ffff,
            status: READY,
            noise: (0, 0),
            reverb_at: 0,
            reverb_out: [0; 2],
            wants: None,
            stream: std::collections::VecDeque::new(),
            taken: 0,
            streams: false,
        }
    }

    fn reg(&self, at: usize) -> u16 {
        self.regs[at / 2]
    }

    fn signed(&self, at: usize) -> i32 {
        i32::from(self.reg(at).cast_signed())
    }

    /// An address, its high half first.
    fn address(&self, at: usize) -> usize {
        (usize::from(self.reg(at)) << 16 | usize::from(self.reg(at + 2))) & (WORDS - 1)
    }

    fn set_address(&mut self, at: usize, address: usize) {
        self.regs[at / 2] = (address >> 16) as u16;
        self.regs[at / 2 + 1] = address as u16;
    }

    /// The flags of the voices, their low half first.
    fn flags(&self, at: usize) -> u32 {
        u32::from(self.reg(at)) | u32::from(self.reg(at + 2)) << 16
    }

    fn watched(&self) -> Option<usize> {
        (self.reg(CONTROL) & 0x40 != 0).then(|| self.address(IRQ_ADDRESS))
    }

    /// Where the voice `n` reads next.
    fn next(&self, n: usize) -> usize {
        let voice = &self.voices[n];
        if voice.counter >= 28 << 12 { voice.at + 1 } else { self.blocks[n] + 1 + (voice.counter >> 14) as usize }
    }
}

pub struct Spu2 {
    ram: Vec<u16>,
    cores: [Core; 2],
    cycles: u32,
    /// The sample of the buffers in the sound memory that is heard, `0..0x200`.
    at: usize,
    /// The cores that interrupted, as their register has them, and the interrupt not taken yet.
    interrupted: u16,
    raised: bool,
    /// The samples mixed and not yet handed to the host.
    pub out: Vec<[i16; 2]>,
}

impl Default for Spu2 {
    fn default() -> Self {
        Self::new()
    }
}

/// The core and the register at `at` of the processor's space.
fn place(at: usize) -> Option<(usize, usize)> {
    match at {
        0..APART => Some((at >> 10, at & 0x3ff)),
        APART..0x7b0 => Some(((at - APART) / APART_SIZE, MAIN_VOLUME + (at - APART) % APART_SIZE)),
        _ => None,
    }
}

fn clamp(value: i32) -> i32 {
    value.clamp(-0x8000, 0x7fff)
}

fn scaled(value: i32, volume: i32) -> i32 {
    ((i64::from(value) * i64::from(volume)) >> 15) as i32
}

impl Spu2 {
    pub fn new() -> Self {
        Self { ram: vec![0; WORDS], cores: [Core::new(), Core::new()], cycles: 0, at: 0, interrupted: 0, raised: false, out: Vec::new() }
    }

    /// The voices that sound now.
    pub fn sounding(&self) -> u64 {
        self.cores.iter().flat_map(|core| &core.voices).filter(|voice| voice.phase != Phase::Off).count() as u64
    }

    /// What each core's input does, for a look at what a program waits for.
    pub fn report(&self) -> String {
        let core = |n: usize| {
            let core = &self.cores[n];
            format!(
                "core {n} control {:#x} status {:#x} input {:#x} streams {} holds {} wants {:?} watches {:x?}",
                core.reg(CONTROL),
                core.status,
                core.reg(STREAMING),
                core.streams,
                core.stream.len(),
                core.wants,
                core.watched()
            )
        };
        format!("sound at {:#x}: {}, {}", self.at, core(0), core(1))
    }

    /// Whether the processor raised its interrupt since this was last asked.
    pub fn interrupted(&mut self) -> bool {
        std::mem::take(&mut self.raised)
    }

    /// Those cores interrupt that watch an address `reached` has.
    fn reach(&mut self, reached: impl Fn(usize) -> bool) {
        for (n, core) in self.cores.iter().enumerate() {
            if self.interrupted & 4 << n == 0 && core.watched().is_some_and(&reached) {
                self.interrupted |= 4 << n;
                self.raised = true;
            }
        }
    }

    pub fn read(&self, at: usize) -> u16 {
        let Some((n, at)) = place(at) else { return if at == INTERRUPTED { self.interrupted } else { 0 } };
        let core = &self.cores[n];
        match at {
            0..PITCH_MODULATION => match at & 0xf {
                0xa => core.voices[at >> 4].level as u16,
                0xc | 0xe => core.volumes[at >> 4][at >> 1 & 1].level as u16,
                _ => core.reg(at),
            },
            VOICE_ADDRESSES..REVERB_START => {
                let (voice, part) = ((at - VOICE_ADDRESSES) / 12, (at - VOICE_ADDRESSES) % 12);
                let address = match part {
                    0..4 => return core.reg(at),
                    4..8 => core.voices[voice].repeat,
                    _ => core.next(voice) & (WORDS - 1),
                };
                if part & 2 == 0 { (address >> 16) as u16 } else { address as u16 }
            }
            ENDED => core.ended as u16,
            _ if at == ENDED + 2 => (core.ended >> 16) as u16,
            STATUS => core.status,
            _ if at & !2 == MAIN_VOLUME_NOW => core.main[at >> 1 & 1].level as u16,
            _ => core.reg(at),
        }
    }

    pub fn write(&mut self, at: usize, value: u16) {
        let Some((n, at)) = place(at) else { return };
        let core = &mut self.cores[n];
        let before = std::mem::replace(&mut core.regs[at / 2], value);
        match at {
            CONTROL => {
                if value & 0x40 == 0 {
                    self.interrupted &= !(4 << n);
                }
                // The mode of transfer: none, by the port, and by DMA out and in.
                if value & 0x30 == 0 && core.status & MOVING == 0 {
                    core.status &= !READY;
                } else if before & 0x30 == 0 && value & 0x30 != 0 {
                    core.status |= READY;
                }
            }
            KEY_ON => core.keys[1] |= u32::from(value),
            _ if at == KEY_ON + 2 => core.keys[1] |= u32::from(value) << 16,
            KEY_OFF => core.keys[0] |= u32::from(value),
            _ if at == KEY_OFF + 2 => core.keys[0] |= u32::from(value) << 16,
            TRANSFER_PORT => {
                let to = core.address(TRANSFER_ADDRESS);
                core.set_address(TRANSFER_ADDRESS, to + 1);
                self.ram[to] = value;
                self.reach(|watched| watched == to);
            }
            STREAMING if value & 3 == 0 && core.streams => {
                core.stream.clear();
                core.streams = false;
                let buffers = 0x2000 + 0x400 * n;
                self.ram[buffers..buffers + 0x400].fill(0);
            }
            VOICE_ADDRESSES..REVERB_START if (4..8).contains(&((at - VOICE_ADDRESSES) % 12)) => {
                let n = (at - VOICE_ADDRESSES) / 12;
                let repeat = core.address(VOICE_ADDRESSES + 12 * n + 4) & !7;
                core.voices[n].repeat = repeat;
                core.voices[n].repeat_set = true;
            }
            REVERB_START | REVERB_END => core.reverb_at = 0,
            _ if at == REVERB_START + 2 => core.reverb_at = 0,
            ENDED => core.ended &= 0x00ff_0000,
            _ if at == ENDED + 2 => core.ended &= 0xffff,
            _ => {}
        }
    }

    /// Takes the words of a channel's transfer to the core `n`. Whether that is all there is to
    /// it: what the input has yet to play is taken as it does, as [`Self::streamed`] says.
    pub fn take(&mut self, n: usize, words: &[u16]) -> bool {
        let core = &mut self.cores[n];
        if core.reg(STREAMING) & 1 << n != 0 && words.len() >= 0x100 {
            core.stream.extend(words);
            core.streams = true;
            self.fill(n);
            return false;
        }
        let from = core.address(TRANSFER_ADDRESS);
        core.set_address(TRANSFER_ADDRESS, (from + words.len()) & (WORDS - 1));
        core.status = core.status & !READY | MOVING;
        for (at, word) in words.iter().enumerate() {
            self.ram[(from + at) & (WORDS - 1)] = *word;
        }
        self.passed(from, words.len());
        true
    }

    /// The words of a channel's transfer from the core `n`.
    pub fn give(&mut self, n: usize, count: usize) -> Vec<u16> {
        let core = &mut self.cores[n];
        let from = core.address(TRANSFER_ADDRESS);
        core.set_address(TRANSFER_ADDRESS, (from + count) & (WORDS - 1));
        core.status = core.status & !READY | MOVING;
        self.passed(from, count);
        (0..count).map(|at| self.ram[(from + at) & (WORDS - 1)]).collect()
    }

    /// A transfer went over `count` words. The one it starts at does not interrupt: a program that
    /// fills one of two buffers has the processor say when it comes to that buffer.
    fn passed(&mut self, from: usize, count: usize) {
        self.reach(|watched| (1..count).contains(&(watched.wrapping_sub(from) & (WORDS - 1))));
    }

    /// The transfer of the core `n` is over.
    pub fn moved(&mut self, n: usize) {
        let core = &mut self.cores[n];
        core.status = core.status & !MOVING | READY;
    }

    /// Whether the input of the core `n` still takes from a channel's transfer.
    pub fn streams(&self, n: usize) -> bool {
        self.cores[n].streams
    }

    /// The channel of the core `n` was stopped: what it had left for the input is not played.
    pub fn stop(&mut self, n: usize) {
        self.cores[n].stream.clear();
        self.cores[n].streams = false;
    }

    /// The words the input of the core `n` took since this was last asked, and whether it took the
    /// last of a transfer.
    pub fn streamed(&mut self, n: usize) -> (u32, bool) {
        let core = &mut self.cores[n];
        let taken = std::mem::take(&mut core.taken);
        let last = core.streams && core.stream.len() < 0x100;
        if last {
            core.streams = false;
            core.stream.clear();
        }
        (taken, last)
    }

    /// Fills the half of the input's buffers that is not heard, if it is to be: 0x100 words of the
    /// left side, then as many of the right.
    fn fill(&mut self, n: usize) {
        let core = &mut self.cores[n];
        let Some(half) = core.wants else { return };
        if core.stream.len() < 0x100 {
            return;
        }
        core.wants = None;
        core.regs[STREAMING / 2] &= 3;
        for side in 0..2 {
            let to = 0x2000 + 0x400 * n + 0x200 * side + 0x100 * half;
            let count = core.stream.len().min(0x100);
            for (word, new) in self.ram[to..].iter_mut().zip(core.stream.drain(..count)) {
                *word = new;
            }
            core.taken += count as u32;
        }
    }

    /// Lets `cycles` of the I/O processor's clock pass.
    pub fn advance(&mut self, cycles: u32) {
        self.cycles += cycles;
        while self.cycles >= CYCLES_PER_SAMPLE {
            self.cycles -= CYCLES_PER_SAMPLE;
            let sample = self.mix();
            if self.out.len() >= KEPT {
                self.out.clear();
            }
            self.out.push(sample);
        }
    }

    /// Writes one of the buffers the processor keeps of its own sound.
    fn keep(&mut self, buffer: usize, value: i32) {
        let to = buffer + self.at;
        self.ram[to] = value as u16;
        self.reach(|watched| watched == to);
    }

    fn mix(&mut self) -> [i16; 2] {
        let mut heard = [0; 2];
        for n in 0..2 {
            heard = self.mix_core(n, heard);
            if n == 0 {
                self.keep(0x800, heard[0]);
                self.keep(0xa00, heard[1]);
            }
        }
        self.at = (self.at + 1) & 0x1ff;
        heard.map(|side| side as i16)
    }

    /// The mix of the core `n`, with `other`, that of the one before it.
    fn mix_core(&mut self, n: usize, other: [i32; 2]) -> [i32; 2] {
        self.keys(n);
        // The input's sample; at each half of its buffers the other is to be filled.
        let from = 0x2000 + 0x400 * n + self.at;
        self.reach(|watched| watched & !0x200 == from);
        let input = [from, from + 0x200].map(|at| i32::from(self.ram[at].cast_signed()));
        if self.at & 0xff == 0 {
            let core = &mut self.cores[n];
            core.wants = Some(usize::from(self.at == 0));
            if core.reg(STREAMING) & 1 << n != 0 && core.stream.len() < 0x100 {
                core.regs[STREAMING / 2] |= 0xfffc;
            }
            self.fill(n);
        }

        let core = &mut self.cores[n];
        let to = TO.map(|to| core.flags(to));
        step_noise(&mut core.noise.0, &mut core.noise.1, core.regs[CONTROL / 2]);
        for side in 0..2 {
            core.main[side].step(core.regs[MAIN_VOLUME / 2 + side]);
        }
        // The voices heard, left and right, and those the reverb hears.
        let mut voices = [0i32; 4];
        for v in 0..VOICES {
            let out = self.voice(n, v);
            if matches!(v, 1 | 3) {
                self.keep(0x400 + 0x800 * n + 0x100 * (v - 1), out);
            }
            if out == 0 {
                continue;
            }
            let volumes = &self.cores[n].volumes[v];
            for (part, sum) in voices.iter_mut().enumerate() {
                if to[part] >> v & 1 != 0 {
                    *sum += scaled(out, volumes[part & 1].level);
                }
            }
        }
        let voices = voices.map(clamp);
        for (part, sum) in voices.into_iter().enumerate() {
            self.keep(0x1000 + 0x800 * n + 0x200 * part, sum);
        }

        let core = &self.cores[n];
        let mix = core.reg(MIX);
        // What of the voices, the input and the other core is heard, and what the reverb hears.
        let sum = |dry: bool, side: usize| {
            let sources = [
                (if dry { 11 } else { 9 }, voices[side + if dry { 0 } else { 2 }]),
                (if dry { 7 } else { 5 }, scaled(input[side], core.signed(INPUT_VOLUME + 2 * side))),
                (if dry { 3 } else { 1 }, if n == 1 { scaled(other[side], core.signed(CORE_VOLUME + 2 * side)) } else { 0 }),
            ];
            sources.into_iter().filter(|(bit, _)| mix >> (bit - side) & 1 != 0).map(|(_, sound)| sound).sum::<i32>()
        };
        let dry = [sum(true, 0), sum(true, 1)];
        let wet = [sum(false, 0), sum(false, 1)].map(clamp);
        // The reverb runs at half the rate.
        if self.at & 1 == 0 {
            self.cores[n].reverb_out = self.reverb(n, wet);
        }
        let core = &self.cores[n];
        std::array::from_fn(|side| {
            let echo = scaled(core.reverb_out[side], core.signed(REVERB_VOLUME + 2 * side));
            scaled(clamp(dry[side] + echo), core.main[side].level)
        })
    }

    /// Keys the voices off and on that the program said to since the last sample.
    fn keys(&mut self, n: usize) {
        let core = &mut self.cores[n];
        let [off, on] = std::mem::take(&mut core.keys);
        if off | on == 0 {
            return;
        }
        for v in 0..VOICES {
            if off >> v & 1 != 0 && core.voices[v].phase != Phase::Off {
                core.voices[v].phase = Phase::Release;
                core.voices[v].wait = 0;
            }
            if on >> v & 1 != 0 {
                let at = (core.address(VOICE_ADDRESSES + 12 * v) + 7) & (WORDS - 8);
                let repeat = core.voices[v].repeat;
                core.voices[v] = Voice { at, repeat, fresh: true, phase: Phase::Attack, counter: 28 << 12, ..Voice::default() };
                core.ended &= !(1 << v);
            }
        }
    }

    /// One sample of the voice `v` of the core `n`, under its envelope. A voice that is silent
    /// still goes through its blocks, and the processor interrupts when it comes to the watched
    /// one: programs time their music by it.
    fn voice(&mut self, n: usize, v: usize) -> i32 {
        let core = &mut self.cores[n];
        let regs = v * 8;
        for side in 0..2 {
            core.volumes[v][side].step(core.regs[regs + side]);
        }
        let mut pitch = i32::from(core.regs[regs + 2]);
        if v > 0 && core.flags(PITCH_MODULATION) >> v & 1 != 0 {
            pitch = (pitch * (0x8000 + clamp(core.voices[v - 1].out))) >> 15;
        }
        let noise = core.flags(NOISE_ON) >> v & 1 != 0;
        let (low, high) = (core.regs[regs + 3], core.regs[regs + 4]);
        let voice = &mut core.voices[v];
        let mut read = None;
        if voice.counter >= 28 << 12 && (voice.phase != Phase::Off || pitch != 0) {
            voice.counter -= 28 << 12;
            voice.last.copy_from_slice(&voice.samples[25..]);
            let from = voice.at & (WORDS - 8);
            read = Some(from);
            core.blocks[v] = from;
            let mut block = [0; 16];
            for (bytes, word) in block.as_chunks_mut::<2>().0.iter_mut().zip(&self.ram[from..]) {
                *bytes = word.to_le_bytes();
            }
            let flags = if voice.phase == Phase::Off {
                voice.samples = [0; 28];
                block[1]
            } else {
                let (samples, flags) = adpcm::decode(&block, &mut voice.history);
                voice.samples = samples;
                flags
            };
            if std::mem::take(&mut voice.fresh) {
                voice.repeat_set = false;
            }
            if flags & adpcm::LOOP_START != 0 && !voice.repeat_set {
                voice.repeat = from;
            }
            voice.at = from + 8;
            if flags & adpcm::LOOP_END != 0 {
                core.ended |= 1 << v;
                voice.at = voice.repeat;
                if flags & adpcm::LOOP_REPEAT == 0 {
                    voice.phase = Phase::Off;
                    voice.level = 0;
                }
            }
        }
        let mut out = 0;
        if voice.phase != Phase::Off {
            let sample = if noise { i32::from(core.noise.0.cast_signed()) } else { voice.weighed() };
            voice.envelope(low, high);
            out = scaled(sample, voice.level);
        }
        voice.out = out;
        voice.counter += pitch.clamp(0, 0x3fff).cast_unsigned();
        if let Some(from) = read {
            self.reach(|watched| (from..from + 8).contains(&watched));
        }
        out
    }

    /// One step of the reverb unit of the core `n`: the first console's, in a work area anywhere
    /// in the sound memory.
    fn reverb(&mut self, n: usize, input: [i32; 2]) -> [i32; 2] {
        let core = &self.cores[n];
        let start = core.address(REVERB_START);
        let end = usize::from(core.reg(REVERB_END) & 0xf) << 16 | 0xffff;
        if core.reg(CONTROL) & 0x80 == 0 || start >= end {
            return [0; 2];
        }
        let size = end - start + 1;
        // The places of the unit's taps, in the order of their registers, and its levels.
        let tap = |register: usize| {
            (usize::from(core.reg(REVERB_PLACES + 4 * register)) << 16) | usize::from(core.reg(REVERB_PLACES + 4 * register + 2))
        };
        let level = |register: usize| core.signed(REVERB_LEVELS + 2 * register);
        let place = |offset: usize, back: usize| start + (core.reverb_at + offset % size + size - back % size) % size;
        let sound = |at: usize| i32::from(self.ram[at].cast_signed());
        let (iir, wall) = (level(0), level(5));
        let mut writes = [(0, 0); 8];
        let mut out = [0; 2];
        for side in 0..2 {
            let given = scaled(input[side], level(8 + side));
            // The reflections of the same side and of the other.
            for (n, (to, from)) in [(2 + side, 8 + side), (10 + side, 17 - side)].into_iter().enumerate() {
                let before = sound(place(tap(to), 1));
                let reflected = given + scaled(sound(place(tap(from), 0)), wall);
                writes[4 * side + n] = (place(tap(to), 0), clamp(scaled(reflected - before, iir) + before));
            }
            let combs = [(4, 1), (6, 2), (12, 3), (14, 4)];
            let mut heard = clamp(combs.into_iter().map(|(at, volume)| scaled(sound(place(tap(at + side), 0)), level(volume))).sum());
            for (n, (at, volume)) in [(18, 6), (20, 7)].into_iter().enumerate() {
                let delayed = sound(place(tap(at + side), tap(n)));
                heard = clamp(heard - scaled(delayed, level(volume)));
                writes[4 * side + 2 + n] = (place(tap(at + side), 0), heard);
                heard = clamp(scaled(heard, level(volume)) + delayed);
            }
            out[side] = heard;
        }
        self.cores[n].reverb_at = (core.reverb_at + 1) % size;
        for (at, value) in writes {
            self.ram[at] = value as u16;
        }
        self.reach(|watched| writes.iter().any(|(at, _)| *at == watched));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VOICE_2: usize = 0x400 + 2 * 0x10;

    /// The second core with a sound of two blocks at 0x5000 for its voice 2, the second the end.
    fn loaded() -> Spu2 {
        let mut spu = Spu2::new();
        let mut words = [0x7777u16; 16];
        words[0] = 0;
        words[8] = u16::from(adpcm::LOOP_END) << 8;
        spu.write(0x400 + TRANSFER_ADDRESS + 2, 0x5000);
        assert!(spu.take(1, &words));
        for (at, value) in [
            (APART + APART_SIZE, 0x3fff),
            (APART + APART_SIZE + 2, 0x3fff),
            (0x400 + MIX, 0xc00),
            (0x400 + TO[0], 4),
            (0x400 + TO[1], 4),
            (VOICE_2, 0x3fff),
            (VOICE_2 + 2, 0x1000),
            (VOICE_2 + 4, 0x1000),
            (VOICE_2 + 6, 0x00ff),
            (0x400 + VOICE_ADDRESSES + 2 * 12 + 2, 0x5000),
        ] {
            spu.write(at, value);
        }
        spu
    }

    #[test]
    fn a_voice_plays_to_the_end_of_its_sound() {
        let mut spu = loaded();
        spu.write(0x400 + KEY_ON, 4);
        spu.advance(CYCLES_PER_SAMPLE * 20);
        assert_eq!((spu.read(0x400 + ENDED) & 4, spu.sounding()), (0, 1));
        let [left, right] = spu.out[19].map(i32::from);
        assert!(left > 0x6000 && (left / 4 - right).abs() < 8, "{left:#x} {right:#x}");
        spu.advance(CYCLES_PER_SAMPLE * 40);
        assert_eq!((spu.read(0x400 + ENDED) & 4, spu.sounding()), (4, 0));
        assert_eq!(spu.out[59], [0, 0]);
    }

    #[test]
    fn a_core_interrupts_when_the_other_reads_what_it_watches() {
        let mut spu = loaded();
        spu.write(IRQ_ADDRESS + 2, 0x5008);
        spu.write(CONTROL, 0x40);
        spu.write(0x400 + KEY_ON, 4);
        spu.advance(CYCLES_PER_SAMPLE * 20);
        assert!(!spu.interrupted());
        spu.advance(CYCLES_PER_SAMPLE * 20);
        assert!(spu.interrupted());
        assert_eq!(spu.read(INTERRUPTED), 4);
        spu.write(CONTROL, 0);
        assert_eq!(spu.read(INTERRUPTED), 0);
    }

    #[test]
    fn the_input_plays_what_its_channel_brings_a_half_at_a_time() {
        let mut spu = loaded();
        spu.write(0x400 + MIX, 0xc0);
        spu.write(APART + APART_SIZE + 0xc, 0x7fff);
        spu.write(0x400 + STREAMING, 2);
        let words: Vec<u16> = [[0x4000; 0x100], [0; 0x100], [0x2000; 0x100], [0; 0x100]].concat();
        assert!(!spu.take(1, &words));
        spu.advance(CYCLES_PER_SAMPLE);
        assert_eq!(spu.streamed(1), (0x200, false));
        spu.advance(CYCLES_PER_SAMPLE * 0x100);
        assert_eq!(spu.streamed(1), (0x200, true));
        spu.advance(CYCLES_PER_SAMPLE * 0x120);
        let near = |at: usize, level: i16| assert!((spu.out[at][0] - level).abs() < 4, "{at}: {:?}", spu.out[at]);
        near(0x110, 0x4000);
        near(0x210, 0x2000);
        assert_eq!(spu.out[0x110][1], 0);
    }
}
