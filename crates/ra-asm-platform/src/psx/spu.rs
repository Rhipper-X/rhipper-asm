//! The PlayStation's sound processor: half a megabyte of sound memory, twenty-four voices that
//! each play ADPCM from it at a pitch, under an envelope, to a left and a right volume, and the
//! mix of them at 44100 samples a second, with the reverb unit's reflections of the voices that
//! are sent to it, which it keeps in the end of the sound memory.

use crate::adpcm::{self, History};

pub const RATE: u32 = 44_100;
const RAM_SIZE: usize = 512 * 1024;
const VOICES: usize = 24;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Phase {
    #[default]
    Off,
    Attack,
    Decay,
    Sustain,
    Release,
}

/// A voice, of this processor or of the second console's.
#[derive(Debug, Clone, Default)]
pub(crate) struct Voice {
    /// The address of the block being played, in bytes, and the loop's start.
    pub at: usize,
    pub repeat: usize,
    /// The block's samples, and the three before them for the interpolation.
    pub samples: [i16; 28],
    pub last: [i16; 3],
    pub history: History,
    /// How far into the block the voice is, in 4096ths of a sample.
    pub counter: u32,
    pub phase: Phase,
    /// The envelope's level, `0..=0x7fff`, and the cycles until its next step.
    pub level: i32,
    pub wait: u32,
    /// The program set the loop's start itself: a block's own flag does not move it.
    pub repeat_set: bool,
    /// Keyed on, and its first block not read yet, which lets go of the loop's start the program
    /// set until then: the block's own flag moves it.
    pub fresh: bool,
    /// The voice's last output under its envelope, which bends the next voice's pitch when that
    /// one is modulated.
    pub out: i32,
}

/// A volume as the hardware holds it: its level now, `-0x8000..=0x7fff`, which a sweep moves a
/// step at a time toward its end, and the counter that times the steps.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Sweep {
    pub level: i32,
    counter: u32,
}

impl Sweep {
    /// One sample's step by the volume register: a fixed volume is taken as written, a sweep
    /// moves linearly or exponentially, up or down, with the phase bit turning its step's sign,
    /// as the hardware's envelope formula has it.
    pub(crate) fn step(&mut self, register: u16) {
        if register & 0x8000 == 0 {
            self.level = i32::from((register << 1).cast_signed());
            self.counter = 0;
            return;
        }
        let exponential = register & 0x4000 != 0;
        let decreasing = register & 0x2000 != 0;
        let negative = register & 0x1000 != 0;
        let shift = u32::from((register >> 2) & 0x1f);
        let mut step = 7 - i32::from(register & 3);
        if decreasing != negative {
            step = !step;
        }
        step <<= 11u32.saturating_sub(shift);
        let mut increment = 0x8000u32 >> shift.saturating_sub(11);
        if exponential && !decreasing && self.level > 0x6000 {
            // The exponential rise is a slower linear one above three quarters.
            if shift < 10 {
                step >>= 2;
            } else if shift >= 11 {
                increment >>= 2;
            } else {
                step >>= 1;
                increment >>= 1;
            }
        } else if exponential && decreasing {
            step = step * self.level / 0x8000;
        }
        // The slowest rate of all never steps.
        if register & 0x7f != 0x7f {
            increment = increment.max(1);
        }
        self.counter += increment;
        if self.counter & 0x8000 == 0 {
            return;
        }
        self.counter = 0;
        let level = self.level + step;
        self.level = if decreasing && negative {
            level.clamp(-0x8000, 0)
        } else if decreasing {
            level.max(0)
        } else {
            level.clamp(-0x8000, 0x7fff)
        };
    }
}

pub struct Spu {
    ram: Vec<u8>,
    /// The registers as written, a sixteen-bit word each, from `0x1f801c00`.
    regs: [u16; 0x200],
    voices: Vec<Voice>,
    /// Where the next byte written through the transfer port goes.
    transfer: usize,
    /// The voices that reached their end since they were last keyed on.
    endx: u32,
    /// The fraction of a sample the clock has run past the last one, in cycles.
    cycles: u64,
    /// The samples mixed and not yet handed to the host.
    pub out: Vec<[i16; 2]>,
    /// The drive's sound still to mix in, a sample of it to each of the unit's own.
    pub cd: std::collections::VecDeque<[i16; 2]>,
    /// The samples until the drive's sound starts, once there is some to play.
    cd_wait: Option<usize>,
    /// The reverb unit: whether this sample is one it steps on, its last output, and where it
    /// stands in its work area.
    reverb_tick: bool,
    reverb_out: [i32; 2],
    reverb_at: usize,
    /// The noise generator, shared by every voice in noise mode: its shift register and the
    /// timer that clocks it.
    noise_level: u16,
    noise_timer: i32,
    /// The volumes now, a left and a right for each voice and for the mix, which a sweep moves.
    volumes: [[Sweep; 2]; VOICES],
    main_volume: [Sweep; 2],
    /// The interrupt's flag in the status register, set when an access reaches the watched
    /// address and cleared by the control register's acknowledge, and its edge, which the
    /// interrupt controller has not taken yet.
    irq: bool,
    raised: bool,
    /// The sample of the four capture buffers written next, `0..0x200`.
    capture: usize,
}

impl Default for Spu {
    fn default() -> Self {
        Self::new()
    }
}

/// The processor's cycles to a sample.
const CYCLES_PER_SAMPLE: u64 = 33_868_800 / RATE as u64;

const MAIN_VOLUME: usize = 0x180;
/// The reverb's output volume, the voices it hears, its work area's base, and its registers.
const REVERB_VOLUME: usize = 0x184;
const REVERB_ON: usize = 0x198;
const REVERB_BASE: usize = 0x1a2;
const REVERB: usize = 0x1c0;
/// The voices whose pitch the voice before bends, and the voices that play the noise.
const PITCH_MODULATION: usize = 0x190;
const NOISE_ON: usize = 0x194;
const KEY_ON: usize = 0x188;
const KEY_OFF: usize = 0x18c;
const ENDX: usize = 0x19c;
/// The address in the sound memory whose access raises the interrupt, in eights of a byte.
const IRQ_ADDRESS: usize = 0x1a4;
const TRANSFER_ADDRESS: usize = 0x1a6;
const TRANSFER_FIFO: usize = 0x1a8;
const CONTROL: usize = 0x1aa;
const TRANSFER_CONTROL: usize = 0x1ac;
/// The four capture buffers at the start of the sound memory, of 0x200 samples each: the drive's
/// left and right before their volume, and voices 1 and 3 under their envelopes.
const CAPTURE: usize = 0x400;
/// The volume of the drive's sound, a side each.
const CD_VOLUME: usize = 0x1b0;
const STATUS: usize = 0x1ae;
/// How long the drive's sound is held before it starts, in samples: a sound track's sector.
const CD_LATENCY: usize = 588;
/// The volumes now, under their sweeps: the mix's, a side each, and the voices', two a voice.
const MAIN_VOLUME_NOW: usize = 0x1b8;
const VOLUME_NOW: usize = 0x200;

/// The weights a voice's four latest decoded samples are summed by, in 0x8000ths, as the hardware
/// documentation lists them: the oldest's is 0xff less the counter's eight bits below a whole
/// sample, then 0x1ff less them, 0x100 more, and the newest's those bits themselves.
#[rustfmt::skip]
static GAUSS: [i16; 512] = [
    -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 3, 3,
    3, 4, 4, 5, 5, 6, 7, 7, 8, 9, 9, 10, 11, 12, 13, 14,
    15, 16, 17, 18, 19, 21, 22, 24, 25, 27, 28, 30, 32, 33, 35, 37,
    39, 41, 44, 46, 48, 51, 53, 56, 58, 61, 64, 67, 70, 73, 77, 80,
    84, 87, 91, 95, 99, 103, 107, 111, 116, 120, 125, 130, 135, 140, 145, 150,
    156, 161, 167, 173, 179, 186, 192, 199, 205, 212, 219, 227, 234, 242, 250, 257,
    266, 274, 283, 291, 300, 309, 319, 328, 338, 348, 358, 369, 379, 390, 401, 412,
    424, 436, 448, 460, 473, 485, 498, 512, 525, 539, 553, 567, 582, 597, 612, 627,
    643, 659, 675, 692, 708, 726, 743, 761, 779, 797, 816, 835, 854, 874, 894, 914,
    935, 956, 977, 999, 1020, 1043, 1066, 1089, 1112, 1136, 1160, 1184, 1209, 1234, 1260, 1286,
    1312, 1339, 1366, 1394, 1422, 1450, 1479, 1508, 1537, 1567, 1598, 1628, 1660, 1691, 1723, 1756,
    1789, 1822, 1856, 1890, 1924, 1959, 1995, 2031, 2067, 2104, 2141, 2179, 2217, 2256, 2295, 2334,
    2374, 2415, 2456, 2497, 2539, 2582, 2624, 2668, 2712, 2756, 2801, 2846, 2892, 2938, 2985, 3032,
    3079, 3128, 3176, 3225, 3275, 3325, 3376, 3427, 3479, 3531, 3584, 3637, 3691, 3745, 3799, 3855,
    3910, 3967, 4023, 4081, 4138, 4197, 4255, 4315, 4374, 4435, 4495, 4557, 4619, 4681, 4744, 4807,
    4871, 4935, 5000, 5065, 5131, 5197, 5264, 5332, 5399, 5468, 5536, 5606, 5676, 5746, 5817, 5888,
    5959, 6032, 6104, 6177, 6251, 6325, 6400, 6475, 6550, 6626, 6702, 6779, 6856, 6934, 7012, 7091,
    7170, 7249, 7329, 7409, 7490, 7571, 7653, 7735, 7817, 7900, 7983, 8066, 8150, 8234, 8319, 8404,
    8489, 8575, 8661, 8748, 8834, 8922, 9009, 9097, 9185, 9273, 9362, 9451, 9541, 9630, 9720, 9811,
    9901, 9992, 10083, 10174, 10266, 10358, 10450, 10542, 10635, 10727, 10820, 10913, 11007, 11100, 11194, 11288,
    11382, 11476, 11571, 11665, 11760, 11855, 11950, 12045, 12140, 12236, 12331, 12427, 12522, 12618, 12714, 12809,
    12905, 13001, 13097, 13193, 13289, 13385, 13481, 13577, 13673, 13769, 13865, 13961, 14056, 14152, 14248, 14343,
    14439, 14534, 14630, 14725, 14820, 14915, 15010, 15104, 15199, 15293, 15387, 15481, 15575, 15669, 15762, 15855,
    15948, 16041, 16133, 16226, 16317, 16409, 16500, 16592, 16682, 16773, 16863, 16953, 17042, 17131, 17220, 17308,
    17396, 17484, 17571, 17658, 17744, 17830, 17916, 18001, 18086, 18170, 18254, 18337, 18420, 18502, 18584, 18665,
    18746, 18826, 18905, 18985, 19063, 19141, 19219, 19295, 19372, 19447, 19522, 19597, 19671, 19744, 19816, 19888,
    19959, 20030, 20100, 20169, 20238, 20306, 20373, 20439, 20505, 20570, 20634, 20698, 20760, 20822, 20884, 20944,
    21004, 21063, 21121, 21178, 21235, 21290, 21345, 21399, 21452, 21505, 21556, 21607, 21657, 21706, 21754, 21801,
    21848, 21893, 21938, 21982, 22025, 22066, 22107, 22148, 22187, 22225, 22262, 22299, 22334, 22369, 22402, 22435,
    22467, 22498, 22527, 22556, 22584, 22611, 22637, 22662, 22686, 22709, 22731, 22752, 22772, 22791, 22809, 22826,
    22842, 22857, 22872, 22885, 22897, 22908, 22918, 22927, 22935, 22942, 22948, 22953, 22957, 22960, 22962, 22963,
];

impl Spu {
    pub fn new() -> Self {
        Self {
            ram: vec![0; RAM_SIZE],
            regs: [0; 0x200],
            voices: vec![Voice::default(); VOICES],
            transfer: 0,
            endx: 0,
            cycles: 0,
            out: Vec::new(),
            cd: std::collections::VecDeque::new(),
            cd_wait: None,
            reverb_tick: false,
            reverb_out: [0; 2],
            reverb_at: 0,
            noise_level: 0,
            noise_timer: 0,
            volumes: [[Sweep::default(); 2]; VOICES],
            main_volume: [Sweep::default(); 2],
            irq: false,
            raised: false,
            capture: 0,
        }
    }

    /// The byte the interrupt watches, while the control register enables it.
    fn watched(&self) -> Option<usize> {
        let control = self.regs[CONTROL / 2];
        (control & 0x8040 == 0x8040).then(|| usize::from(self.regs[IRQ_ADDRESS / 2]) * 8)
    }

    /// An access reached the watched address: the flag is set, and the interrupt raised if it
    /// was not set already.
    fn reached(&mut self) {
        if !self.irq {
            self.irq = true;
            self.raised = true;
        }
    }

    /// Whether the unit raised its interrupt since this was last asked.
    pub fn interrupted(&mut self) -> bool {
        std::mem::take(&mut self.raised)
    }

    /// Whether the transfer control register's capture bits are set, without which a capture
    /// raises no interrupt and the status shows no half.
    fn capturing(&self) -> bool {
        self.regs[TRANSFER_CONTROL / 2] & 0xc != 0
    }

    /// The twenty-four voices' flags of the register pair at `at`.
    fn flags(&self, at: usize) -> u32 {
        u32::from(self.regs[at / 2]) | (u32::from(self.regs[at / 2 + 1]) << 16)
    }

    /// The register at `offset` from the processor's first, sixteen bits wide.
    pub fn read(&self, offset: usize) -> u16 {
        let offset = offset & 0x3fe;
        match offset {
            ENDX => self.endx as u16,
            o if o == ENDX + 2 => (self.endx >> 16) as u16,
            // The status mirrors the control's mode bits, which a program waits to see, with the
            // interrupt's flag and the capture buffers' half being written.
            STATUS => {
                let half = self.capturing() && self.capture >= 0x100;
                (self.regs[CONTROL / 2] & 0x3f) | (u16::from(self.irq) << 6) | (u16::from(half) << 11)
            }
            o if o < VOICES * 0x10 && o & 0xf == 0xc => self.voices[o >> 4].level as u16,
            o if o < VOICES * 0x10 && o & 0xf == 0xe => (self.voices[o >> 4].repeat / 8) as u16,
            o if o == MAIN_VOLUME_NOW || o == MAIN_VOLUME_NOW + 2 => self.main_volume[(o - MAIN_VOLUME_NOW) / 2].level as u16,
            o if (VOLUME_NOW..VOLUME_NOW + VOICES * 4).contains(&o) => self.volumes[(o - VOLUME_NOW) / 4][(o & 2) / 2].level as u16,
            _ => self.regs[offset / 2],
        }
    }

    /// The voices that sound now.
    pub fn sounding(&self) -> u64 {
        self.voices.iter().filter(|voice| voice.phase != Phase::Off).count() as u64
    }

    /// Whether the unit asks the DMA for its data: its control's transfer mode is one of the
    /// DMA's, a write or a read.
    pub fn requests(&self) -> bool {
        (self.regs[CONTROL / 2] >> 4) & 3 >= 2
    }

    pub fn write(&mut self, offset: usize, value: u16) {
        let offset = offset & 0x3fe;
        self.regs[offset / 2] = value;
        match offset {
            KEY_ON => self.key(u32::from(value), true),
            o if o == KEY_ON + 2 => self.key(u32::from(value) << 16, true),
            KEY_OFF => self.key(u32::from(value), false),
            o if o == KEY_OFF + 2 => self.key(u32::from(value) << 16, false),
            TRANSFER_ADDRESS => self.transfer = usize::from(value) * 8,
            TRANSFER_FIFO => self.push(&value.to_le_bytes()),
            // Clearing the enable acknowledges the interrupt.
            CONTROL if value & 0x40 == 0 => self.irq = false,
            o if o < VOICES * 0x10 && o & 0xf == 0xe => {
                let voice = &mut self.voices[o >> 4];
                voice.repeat = usize::from(value) * 8;
                voice.repeat_set = true;
            }
            _ => {}
        }
    }

    /// Bytes for the sound memory, as the transfer port or a DMA block writes them.
    pub fn push(&mut self, bytes: &[u8]) {
        let watched = self.watched();
        for &byte in bytes {
            let address = self.transfer & (RAM_SIZE - 1);
            self.ram[address] = byte;
            self.transfer += 1;
            if watched == Some(address) {
                self.reached();
            }
        }
    }

    /// Bytes of the sound memory from the transfer address on, as a DMA block reads them.
    pub fn pull(&mut self, len: usize) -> Vec<u8> {
        let from = self.transfer & (RAM_SIZE - 1);
        let out = (0..len).map(|i| self.ram[(from + i) & (RAM_SIZE - 1)]).collect();
        self.transfer += len;
        if let Some(watched) = self.watched()
            && (0..len).any(|i| (from + i) & (RAM_SIZE - 1) == watched)
        {
            self.reached();
        }
        out
    }

    fn key(&mut self, mask: u32, on: bool) {
        for n in (0..VOICES).filter(|n| mask >> n & 1 != 0) {
            let start = usize::from(self.regs[(n * 0x10 + 6) / 2]) * 8;
            let voice = &mut self.voices[n];
            if on {
                // The loop's start stays as the program left it: a sound whose blocks do not flag
                // theirs loops to where the register says.
                let repeat = voice.repeat;
                *voice = Voice { at: start, repeat, fresh: true, phase: Phase::Attack, counter: 28 << 12, ..Voice::default() };
                self.endx &= !(1 << n);
            } else if voice.phase != Phase::Off {
                voice.phase = Phase::Release;
                voice.wait = 0;
            }
        }
    }

    /// Lets `cycles` of the clock pass: the samples that fall in them are mixed into `out`.
    pub fn advance(&mut self, cycles: u64) {
        self.cycles += cycles;
        while self.cycles >= CYCLES_PER_SAMPLE {
            self.cycles -= CYCLES_PER_SAMPLE;
            let sample = self.mix();
            self.out.push(sample);
        }
    }

    fn mix(&mut self) -> [i16; 2] {
        let enabled = self.regs[CONTROL / 2] & 0x8000 != 0;
        let muted = self.regs[CONTROL / 2] & 0x4000 == 0;
        let mut sum = [0i32; 2];
        let mut echoed = [0i32; 2];
        let echo = self.flags(REVERB_ON);
        // A volume written this sample is applied from it on, and a sweep steps every sample.
        for (n, sides) in self.volumes.iter_mut().enumerate() {
            for (side, sweep) in sides.iter_mut().enumerate() {
                sweep.step(self.regs[(n * 0x10 + side * 2) / 2]);
            }
        }
        for (side, sweep) in self.main_volume.iter_mut().enumerate() {
            sweep.step(self.regs[MAIN_VOLUME / 2 + side]);
        }
        for n in 0..VOICES {
            if self.voices[n].phase == Phase::Off {
                self.voices[n].out = 0;
                continue;
            }
            let sample = self.voice_sample(n);
            self.envelope(n);
            let amplitude = sample * self.voices[n].level / 0x8000;
            self.voices[n].out = amplitude;
            for side in 0..2 {
                let heard = amplitude * self.volumes[n][side].level / 0x8000;
                sum[side] += heard;
                if echo >> n & 1 != 0 {
                    echoed[side] += heard;
                }
            }
        }
        self.noise_step();
        // The reverb runs at half the rate: a step every other sample, its output held between.
        self.reverb_tick = !self.reverb_tick;
        if self.reverb_tick {
            self.reverb_out = self.reverb(echoed.map(|v| v.clamp(-0x8000, 0x7fff)));
        }
        // The drive's sound, at its own volume, when the control register lets it in.
        let cd = self.cd_sample();
        self.capture_sample(cd);
        if self.regs[CONTROL / 2] & 1 != 0 {
            for side in 0..2 {
                sum[side] += i32::from(cd[side]) * i32::from(self.regs[(CD_VOLUME + side * 2) / 2].cast_signed()) / 0x8000;
            }
        }
        if !enabled || muted {
            return [0, 0];
        }
        let side = |i: usize| {
            let dry = sum[i] * self.main_volume[i].level / 0x8000;
            let wet = self.reverb_out[i] * i32::from(self.regs[(REVERB_VOLUME + i * 2) / 2].cast_signed()) / 0x8000;
            (dry + wet).clamp(-0x8000, 0x7fff) as i16
        };
        [side(0), side(1)]
    }

    /// The drive's sound for this sample. The drive reads a stream's sectors just as fast as they
    /// play, each a little before or after its time as the run looks at the drive, so a sound
    /// starts [`CD_LATENCY`] samples after its first sector came: one a little late is not heard.
    fn cd_sample(&mut self) -> [i16; 2] {
        if self.cd.is_empty() {
            self.cd_wait = None;
            return [0, 0];
        }
        let wait = self.cd_wait.get_or_insert(CD_LATENCY);
        if *wait > 0 {
            *wait -= 1;
            return [0, 0];
        }
        self.cd.pop_front().unwrap_or([0, 0])
    }

    /// Writes this sample to the four capture buffers, which are written whether or not the
    /// drive's sound is let in and whether or not the voices play; a write to the watched
    /// address raises the interrupt only while the capture bits are set.
    fn capture_sample(&mut self, cd: [i16; 2]) {
        let voice = |n: usize| self.voices[n].out.clamp(-0x8000, 0x7fff) as i16;
        let samples = [cd[0], cd[1], voice(1), voice(3)];
        let watched = if self.capturing() { self.watched() } else { None };
        for (buffer, sample) in samples.into_iter().enumerate() {
            let address = buffer * CAPTURE + self.capture * 2;
            self.ram[address..address + 2].copy_from_slice(&sample.to_le_bytes());
            if watched == Some(address) {
                self.reached();
            }
        }
        self.capture = (self.capture + 1) % (CAPTURE / 2);
    }

    /// One step of the reverb unit on the two inputs: the reflections through the sound memory's
    /// work area, by the coefficients and the offsets of its thirty-two registers, as the
    /// hardware's formula has them. The work area runs from its base to the memory's end, and
    /// every address is taken from where the unit stands in it, which moves a sample a step.
    fn reverb(&mut self, input: [i32; 2]) -> [i32; 2] {
        let base = usize::from(self.regs[REVERB_BASE / 2]) * 8;
        if self.regs[CONTROL / 2] & 0x80 == 0 || base >= RAM_SIZE - 16 {
            return [0, 0];
        }
        let span = RAM_SIZE - base;
        let at = self.reverb_at.clamp(base, RAM_SIZE - 2);
        let register = |spu: &Self, n: usize| spu.regs[(REVERB + 2 * n) / 2];
        // A coefficient, in 0x8000ths, and an offset into the work area, in bytes.
        let volume = |spu: &Self, n: usize| i32::from(register(spu, n).cast_signed());
        let place = |spu: &Self, n: usize, back: usize| base + (at - base + usize::from(register(spu, n)) * 8 + span - back) % span;
        let read = |spu: &Self, address: usize| {
            i32::from(i16::from_le_bytes([spu.ram[address & (RAM_SIZE - 1)], spu.ram[(address + 1) & (RAM_SIZE - 1)]]))
        };
        let clamp = |v: i32| v.clamp(-0x8000, 0x7fff);
        let (wall, iir) = (volume(self, 3 + 4), volume(self, 2));
        let mut writes = Vec::with_capacity(8);
        // The same-side and the cross-side reflections: each a low-pass of the input and of the
        // wall's reflection of the other tap.
        let inputs = [input[0] * volume(self, 0x1e) / 0x8000, input[1] * volume(self, 0x1f) / 0x8000];
        for (side, (store, same_from, diff_store, diff_from)) in
            [(0x0a, 0x10, 0x12, 0x19), (0x0b, 0x11, 0x13, 0x18)].into_iter().enumerate()
        {
            for (to, from) in [(store, same_from), (diff_store, diff_from)] {
                let before = read(self, place(self, to, 2));
                let reflected = inputs[side] + read(self, place(self, from, 0)) * wall / 0x8000;
                writes.push((place(self, to, 0), clamp((reflected - before) * iir / 0x8000 + before)));
            }
        }
        // The four combs summed, then through the two all-pass filters.
        let mut out = [0i32; 2];
        for side in 0..2 {
            let comb = |n: usize, coefficient: usize| read(self, place(self, n + side, 0)) * volume(self, coefficient) / 0x8000;
            let mut sound = clamp(comb(0x0c, 3) + comb(0x0e, 4) + comb(0x14, 5) + comb(0x16, 6));
            for (filter, coefficient, delay) in [(0x1a, 8, 0), (0x1c, 9, 1)] {
                let delayed = read(self, place(self, filter + side, usize::from(register(self, delay)) * 8));
                sound = clamp(sound - volume(self, coefficient) * delayed / 0x8000);
                writes.push((place(self, filter + side, 0), sound));
                sound = clamp(sound * volume(self, coefficient) / 0x8000 + delayed);
            }
            out[side] = sound;
        }
        for (address, value) in writes {
            let [low, high] = (value as i16).to_le_bytes();
            self.ram[address & (RAM_SIZE - 1)] = low;
            self.ram[(address + 1) & (RAM_SIZE - 1)] = high;
        }
        self.reverb_at = if at + 2 >= RAM_SIZE { base } else { at + 2 };
        out
    }

    /// One sample's step of the noise generator: its timer runs down by the control register's
    /// step, and each time it passes zero the shift register takes in its parity and the timer is
    /// reloaded by the control register's shift.
    fn noise_step(&mut self) {
        step_noise(&mut self.noise_level, &mut self.noise_timer, self.regs[CONTROL / 2]);
    }

    /// The voice's sample now, of the four decoded samples about its counter by [`GAUSS`], or the
    /// noise's level in noise mode, and the counter moved on by the pitch, which the voice before
    /// bends when this one is modulated. A voice playing the noise still reads its blocks.
    fn voice_sample(&mut self, n: usize) -> i32 {
        let mut step = u32::from(self.regs[(n * 0x10 + 4) / 2]);
        if n > 0 && (self.flags(PITCH_MODULATION) >> n) & 1 != 0 {
            // The factor is 0.00 to 1.99 of the pitch; the pitch is taken as signed, a fault of
            // the hardware's above 0x7fff, and the product kept to sixteen bits.
            let factor = self.voices[n - 1].out.clamp(-0x8000, 0x7fff) + 0x8000;
            let pitch = i32::from(self.regs[(n * 0x10 + 4) / 2].cast_signed());
            step = ((pitch * factor) >> 15).cast_unsigned() & 0xffff;
        }
        let pitch = step.min(0x4000);
        let noise = (self.flags(NOISE_ON) >> n) & 1 != 0;
        let noise_level = i32::from(self.noise_level.cast_signed());
        let watched = self.watched();
        let (mut reached, mut ended) = (false, false);
        let voice = &mut self.voices[n];
        while voice.counter >= 28 << 12 {
            voice.counter -= 28 << 12;
            voice.last.copy_from_slice(&voice.samples[25..]);
            // The block the voice reads is matched whole: it reads all sixteen bytes at once.
            let from = voice.at & (RAM_SIZE - 1);
            reached |= watched.is_some_and(|watched| (from..from + 16).contains(&watched));
            let mut block = [0u8; 16];
            for (i, byte) in block.iter_mut().enumerate() {
                *byte = self.ram[(voice.at + i) & (RAM_SIZE - 1)];
            }
            let (samples, flags) = adpcm::decode(&block, &mut voice.history);
            voice.samples = samples;
            if std::mem::take(&mut voice.fresh) {
                voice.repeat_set = false;
            }
            if flags & adpcm::LOOP_START != 0 && !voice.repeat_set {
                voice.repeat = voice.at;
            }
            voice.at += 16;
            if flags & adpcm::LOOP_END != 0 {
                self.endx |= 1 << n;
                voice.at = voice.repeat;
                if flags & adpcm::LOOP_REPEAT == 0 {
                    voice.phase = Phase::Off;
                    voice.level = 0;
                    ended = true;
                    break;
                }
            }
        }
        let sample = if ended {
            0
        } else {
            let weighed = voice.weighed();
            voice.counter += pitch;
            if noise { noise_level } else { weighed }
        };
        if reached {
            self.reached();
        }
        sample
    }

    /// One sample's step of the voice's envelope, by the two ADSR registers.
    fn envelope(&mut self, n: usize) {
        self.voices[n].envelope(self.regs[(n * 0x10 + 8) / 2], self.regs[(n * 0x10 + 10) / 2]);
    }
}

/// One sample's step of a noise generator under the control register `control`.
pub(crate) fn step_noise(noise: &mut u16, timer: &mut i32, control: u16) {
    let shift = (control >> 10) & 0xf;
    let step = i32::from((control >> 8) & 3) + 4;
    let level = *noise;
    let parity = ((level >> 15) ^ (level >> 12) ^ (level >> 11) ^ (level >> 10) ^ 1) & 1;
    *timer -= step;
    if *timer < 0 {
        *noise = (level << 1) | parity;
        let reload = 0x20000 >> shift;
        *timer += reload;
        if *timer < 0 {
            *timer += reload;
        }
    }
}

impl Voice {
    /// The sample at the counter, of the four decoded ones about it.
    pub(crate) fn weighed(&self) -> i32 {
        let index = (self.counter >> 12) as usize;
        let between = (self.counter >> 4 & 0xff) as usize;
        // The decoded sample `back` before the one the counter is at.
        let sample = |back: usize| i32::from(if index >= back { self.samples[index - back] } else { self.last[3 + index - back] });
        [(0xff - between, 3), (0x1ff - between, 2), (0x100 + between, 1), (between, 0)]
            .map(|(weight, back)| (i32::from(GAUSS[weight]) * sample(back)) >> 15)
            .iter()
            .sum()
    }

    /// One sample's step of the envelope, by the two ADSR registers.
    pub(crate) fn envelope(&mut self, low: u16, high: u16) {
        let (low, high) = (u32::from(low), u32::from(high));
        let voice = self;
        let sustain_level = (((low & 0xf) + 1) * 0x800) as i32;
        // Each phase's rate: exponential or linear, rising or falling, a shift and a step.
        let (exponential, rising, shift, step) = match voice.phase {
            Phase::Off => return,
            Phase::Attack => (low & 0x8000 != 0, true, (low >> 10) & 0x1f, 7 - ((low >> 8) & 3) as i32),
            Phase::Decay => (true, false, (low >> 4) & 0xf, -8),
            Phase::Sustain => {
                let rising = high & 0x4000 == 0;
                let step = ((high >> 6) & 3) as i32;
                (high & 0x8000 != 0, rising, (high >> 8) & 0x1f, if rising { 7 - step } else { -8 + step })
            }
            Phase::Release => (high & 0x20 != 0, false, high & 0x1f, -8),
        };
        if voice.wait > 0 {
            voice.wait -= 1;
            return;
        }
        let mut wait = 1u32 << shift.saturating_sub(11);
        let mut step = step << 11u32.saturating_sub(shift);
        if exponential && rising && voice.level > 0x6000 {
            wait *= 4;
        }
        if exponential && !rising {
            step = step * voice.level / 0x8000;
        }
        voice.wait = wait - 1;
        voice.level = (voice.level + step).clamp(0, 0x7fff);
        match voice.phase {
            Phase::Attack if voice.level >= 0x7fff => voice.phase = Phase::Decay,
            Phase::Decay if voice.level <= sustain_level => voice.phase = Phase::Sustain,
            Phase::Release if voice.level == 0 => voice.phase = Phase::Off,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sound of two blocks, the second the end without a loop: a ramp of the largest nibble.
    fn loaded() -> Spu {
        let mut spu = Spu::new();
        spu.write(TRANSFER_ADDRESS, 0x200);
        let mut sound = [0u8; 32];
        sound[0] = 0x00;
        sound[2..16].fill(0x77);
        sound[16] = 0x00;
        sound[17] = adpcm::LOOP_END;
        spu.push(&sound);
        spu.write(MAIN_VOLUME, 0x3fff);
        spu.write(MAIN_VOLUME + 2, 0x3fff);
        spu.write(0x00, 0x3fff);
        spu.write(0x02, 0x1000);
        spu.write(0x04, 0x1000);
        spu.write(0x06, 0x200);
        // The fastest attack, the slowest decay, the highest sustain, held.
        spu.write(0x08, 0x00ff);
        spu.write(0x0a, 0x0000);
        spu.write(CONTROL, 0xc000);
        spu
    }

    #[test]
    fn the_status_mirrors_the_control_and_the_port_fills_the_memory() {
        let mut spu = loaded();
        spu.write(CONTROL, 0xc023);
        assert_eq!(spu.read(STATUS), 0x23);
        assert_eq!(&spu.ram[0x1000..0x1003], &[0x00, 0x00, 0x77]);
        spu.write(TRANSFER_ADDRESS, 0x200);
        assert_eq!(spu.pull(3), [0x00, 0x00, 0x77]);
    }

    #[test]
    fn a_keyed_voice_plays_its_blocks_and_ends() {
        let mut spu = loaded();
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 60);
        assert_eq!(spu.out.len(), 60);
        // The nibble 7 at shift 0 is 0x7000: the left side near it at its volume, the right a
        // quarter of that, once the attack is up.
        let [left, right] = spu.out[20];
        assert!((0x6000..=0x7000).contains(&left), "{left:#x}");
        assert!((i32::from(left) / 4 - i32::from(right)).abs() <= 2, "{left:#x} {right:#x}");
        assert_eq!(spu.out[59], [0, 0], "the sound ended");
        assert_eq!(spu.read(ENDX) & 1, 1);
        assert_eq!(spu.voices[0].phase, Phase::Off);
    }

    #[test]
    fn the_reverb_gives_its_input_back_after_the_delay_its_offsets_make() {
        let mut spu = Spu::new();
        spu.write(CONTROL, 0xc080);
        spu.write(REVERB_BASE, 0xf000);
        let reg = |n: usize| REVERB + 2 * n;
        // The input at full volume into the left same-side tap, 32 bytes ahead of where the
        // first comb reads: sixteen steps later it is there. The two all-pass filters, with no
        // feedback, each hold it four steps more.
        let registers = [(0x1e, 0x7fff), (2, 0x7fff), (0x0a, 4), (3, 0x7fff), (0x0c, 0), (0, 1), (1, 1)];
        let apart = [(0x1a, 0x40), (0x1c, 0x80), (0x12, 0x100), (0x0b, 0x200), (0x13, 0x300)];
        for (n, value) in registers.into_iter().chain(apart) {
            spu.write(reg(n), value);
        }
        let first = spu.reverb([0x4000, 0]);
        assert_eq!(first, [0, 0]);
        let later: Vec<i32> = (0..30).map(|_| spu.reverb([0, 0])[0]).collect();
        let heard = later.iter().position(|v| *v != 0).expect("the echo");
        assert_eq!(heard, 23, "{later:?}");
        assert!((0x3ff0..=0x4000).contains(&later[heard]), "{:#x}", later[heard]);
        assert!(later[heard + 1..].iter().all(|v| *v == 0), "one echo of one impulse: {later:?}");
        // With the unit off in the control register nothing is reflected.
        spu.write(CONTROL, 0xc000);
        assert_eq!(spu.reverb([0x4000, 0x4000]), [0, 0]);
    }

    #[test]
    fn a_muted_processor_plays_nothing_and_key_off_releases() {
        let mut spu = loaded();
        spu.write(CONTROL, 0x8000);
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 10);
        assert!(spu.out.iter().all(|s| *s == [0, 0]));
        spu.write(KEY_OFF, 1);
        assert_eq!(spu.voices[0].phase, Phase::Release);
    }

    #[test]
    fn the_noise_shifts_in_its_parity_from_the_first_step() {
        let mut spu = Spu::new();
        // The highest shift with the smallest step: the timer passes zero every sample.
        spu.write(CONTROL, 0xfc00);
        let levels: Vec<u16> = (0..14)
            .map(|_| {
                spu.noise_step();
                spu.noise_level
            })
            .collect();
        // Ones come in until bit 10 is reached, and then the taps of bits 10, 11 and 12 flip it.
        let expected = [0x1, 0x3, 0x7, 0xf, 0x1f, 0x3f, 0x7f, 0xff, 0x1ff, 0x3ff, 0x7ff, 0xffe, 0x1ffd, 0x3ffa];
        assert_eq!(levels, expected);
    }

    #[test]
    fn the_noise_is_clocked_by_the_control_registers_shift_and_step() {
        let mut spu = Spu::new();
        // Shift 10 reloads the timer by 0x80, step 7 takes 7 a sample: it passes zero at once and
        // then every eighteenth sample.
        spu.write(CONTROL, 0xab00);
        let mut shifted = Vec::new();
        for i in 0..60 {
            let before = spu.noise_level;
            spu.noise_step();
            if spu.noise_level != before {
                shifted.push(i);
            }
        }
        assert_eq!(shifted, [0, 18, 36, 54]);
        // Shift 15 reloads by 4, less than step 7 takes: the timer is reloaded twice and the
        // register shifts every sample.
        let mut spu = Spu::new();
        spu.write(CONTROL, 0xff00);
        for _ in 0..8 {
            let before = spu.noise_level;
            spu.noise_step();
            assert_ne!(spu.noise_level, before);
            assert!((0..4).contains(&spu.noise_timer), "{}", spu.noise_timer);
        }
    }

    #[test]
    fn a_noise_voice_plays_the_level_and_still_reads_its_blocks() {
        let mut spu = loaded();
        spu.write(NOISE_ON, 1);
        spu.write(KEY_ON, 1);
        spu.noise_level = 0x9234;
        assert_eq!(spu.voice_sample(0), i32::from(0x9234u16.cast_signed()));
        assert_eq!(spu.voices[0].at, 0x1010, "the first block was read");
        assert_eq!(spu.voices[0].counter, 0x1000);
    }

    #[test]
    fn the_voice_before_bends_a_modulated_voices_pitch() {
        let mut spu = loaded();
        spu.write(0x14, 0x1000);
        spu.write(0x16, 0x200);
        spu.write(PITCH_MODULATION, 0b10);
        spu.write(KEY_ON, 0b10);
        // Half the full output before: the pitch times 1.5.
        spu.voices[0].out = 0x4000;
        spu.voice_sample(1);
        assert_eq!(spu.voices[1].counter, 0x1800);
        // The lowest output stops it.
        spu.voices[0].out = -0x8000;
        spu.voice_sample(1);
        assert_eq!(spu.voices[1].counter, 0x1800);
        // A pitch above 0x7fff is taken as signed and the product cut to sixteen bits.
        spu.write(0x14, 0x8000);
        spu.voices[0].out = 0;
        spu.voice_sample(1);
        assert_eq!(spu.voices[1].counter, 0x1800 + 0x4000);
        // Not modulated, the pitch is its own.
        spu.write(PITCH_MODULATION, 0);
        spu.write(0x14, 0x1000);
        spu.voices[0].out = 0x4000;
        spu.voice_sample(1);
        assert_eq!(spu.voices[1].counter, 0x6800);
    }

    #[test]
    fn a_mixed_voice_leaves_its_output_for_the_next() {
        let mut spu = loaded();
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 20);
        assert!(spu.voices[0].out > 0x4000, "{:#x}", spu.voices[0].out);
        assert_eq!(spu.voices[1].out, 0);
    }

    /// Voice 0's left volume now, a sample at a time, under the sweep of `register` from the
    /// fixed volume `start`.
    fn swept(start: u16, register: u16, samples: usize) -> Vec<u16> {
        let mut spu = Spu::new();
        spu.write(0x00, start);
        spu.mix();
        spu.write(0x00, register);
        (0..samples)
            .map(|_| {
                spu.mix();
                spu.read(VOLUME_NOW)
            })
            .collect()
    }

    #[test]
    fn a_linear_sweep_up_steps_by_its_shift_and_step_to_the_top() {
        // Shift 0, step +7: 0x3800 a sample.
        assert_eq!(swept(0, 0x8000, 4), [0x3800, 0x7000, 0x7fff, 0x7fff]);
        // Shift 11: +7 a sample; shift 12: every other sample.
        assert_eq!(swept(0, 0x802c, 3), [7, 14, 21]);
        assert_eq!(swept(0, 0x8030, 4), [0, 7, 7, 14]);
        // The phase bit turns the step's sign: it rises past zero to the lowest.
        assert_eq!(swept(0x1000, 0x9000, 3), [0xe000, 0xa000, 0x8000]);
    }

    #[test]
    fn a_linear_sweep_down_steps_to_zero_and_stops_there() {
        assert_eq!(swept(0x1000, 0xa02c, 4), [0x1ff8, 0x1ff0, 0x1fe8, 0x1fe0]);
        assert_eq!(swept(0x1000, 0xa000, 3), [0, 0, 0]);
        // In the negative phase a negative volume rises to zero.
        assert_eq!(swept(0x6000, 0xb000, 3), [0xf800, 0, 0]);
    }

    #[test]
    fn an_exponential_sweep_up_slows_above_three_quarters() {
        // A fast rate takes a quarter of the step above 0x6000.
        assert_eq!(swept(0, 0xc000, 4), [0x3800, 0x7000, 0x7e00, 0x7fff]);
        // A slow rate steps a quarter as often: every second sample below, every eighth above.
        let mut expected = vec![0x5ffe, 0x6005];
        expected.extend([0x6005; 7]);
        expected.push(0x600c);
        assert_eq!(swept(0x2fff, 0xc030, 10), expected);
    }

    #[test]
    fn an_exponential_sweep_down_steps_by_its_level() {
        assert_eq!(swept(0x2000, 0xe000, 4), [0x2000, 0x1000, 0x800, 0x400]);
    }

    #[test]
    fn the_volumes_now_read_where_the_sweeps_are_and_are_played() {
        let mut spu = Spu::new();
        spu.write(MAIN_VOLUME + 2, 0x8000);
        spu.write(0x172, 0x802c);
        spu.mix();
        spu.mix();
        assert_eq!(spu.read(MAIN_VOLUME_NOW), 0);
        assert_eq!(spu.read(MAIN_VOLUME_NOW + 2), 0x7000);
        assert_eq!(spu.read(VOLUME_NOW + 23 * 4), 0);
        assert_eq!(spu.read(VOLUME_NOW + 23 * 4 + 2), 14);
        // A sweep down from silence keeps the left side silent while the right plays.
        let mut spu = loaded();
        spu.write(0x00, 0xa000);
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 30);
        let [left, right] = spu.out[20];
        assert_eq!(left, 0);
        assert!(right > 0x1000, "{right:#x}");
    }

    #[test]
    fn a_voice_reading_the_watched_address_raises_the_interrupt_once_until_acknowledged() {
        let mut spu = loaded();
        // The sound loops: its two blocks, a pass every 56 samples at the pitch of one.
        spu.ram[0x1011] = adpcm::LOOP_END | adpcm::LOOP_REPEAT;
        spu.write(0x0e, 0x200);
        spu.write(IRQ_ADDRESS, 0x200);
        spu.write(KEY_ON, 1);
        // Not enabled, nothing is raised.
        spu.advance(CYCLES_PER_SAMPLE * 60);
        assert!(!spu.interrupted());
        assert_eq!(spu.read(STATUS) & 0x40, 0);
        spu.write(CONTROL, 0xc040);
        spu.advance(CYCLES_PER_SAMPLE * 60);
        assert!(spu.interrupted());
        assert_eq!(spu.read(STATUS) & 0x40, 0x40);
        // The flag set, the next passes raise nothing more.
        spu.advance(CYCLES_PER_SAMPLE * 200);
        assert!(!spu.interrupted());
        assert_eq!(spu.read(STATUS) & 0x40, 0x40);
        // Acknowledged and enabled again, the next pass raises it again.
        spu.write(CONTROL, 0xc000);
        assert_eq!(spu.read(STATUS) & 0x40, 0);
        spu.write(CONTROL, 0xc040);
        spu.advance(CYCLES_PER_SAMPLE * 60);
        assert!(spu.interrupted());
        // Blocks the voice does not read do not reach it.
        let mut spu = loaded();
        spu.ram[0x1011] = adpcm::LOOP_END | adpcm::LOOP_REPEAT;
        spu.write(0x0e, 0x200);
        spu.write(IRQ_ADDRESS, 0x204);
        spu.write(CONTROL, 0xc040);
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 200);
        assert!(!spu.interrupted());
    }

    /// A sound whose blocks flag no loop's start loops to where the program put it, before the
    /// voice is keyed on or after its first block; one written between the two is the block's
    /// own flag's to move.
    #[test]
    fn a_voice_loops_to_the_start_its_program_set() {
        let looped = |flag: u8| {
            let mut spu = loaded();
            spu.ram[0x1001] = flag;
            spu.ram[0x1011] = adpcm::LOOP_END | adpcm::LOOP_REPEAT;
            spu
        };
        // Set before the key: the second block over and over, never the first again.
        let mut spu = looped(0);
        spu.write(0x0e, 0x202);
        spu.write(KEY_ON, 1);
        spu.advance(CYCLES_PER_SAMPLE * 200);
        assert_eq!((spu.read(0x0e), spu.voices[0].repeat), (0x202, 0x1010));
        assert_eq!(spu.voices[0].samples, [0; 28], "the second block's silence");
        assert_ne!(spu.voices[0].phase, Phase::Off);
        // The first block's own flag moves it, unless it is set again after that.
        let mut spu = looped(adpcm::LOOP_START);
        spu.write(0x0e, 0x202);
        spu.write(KEY_ON, 1);
        spu.write(0x0e, 0x204);
        spu.advance(CYCLES_PER_SAMPLE);
        assert_eq!(spu.read(0x0e), 0x200);
        spu.write(0x0e, 0x202);
        spu.advance(CYCLES_PER_SAMPLE * 200);
        assert_eq!(spu.read(0x0e), 0x202);
    }

    /// The four weights of any place between two samples are one together, so a level sound
    /// stays level.
    #[test]
    fn the_weights_of_a_voices_samples_are_one() {
        for i in 0..0x100 {
            let sum: i32 = [0xff - i, 0x1ff - i, 0x100 + i, i].into_iter().map(|n: usize| i32::from(GAUSS[n])).sum();
            assert!((0x7f7f..=0x7f81).contains(&sum), "{i:#x}: {sum:#x}");
        }
    }

    /// Sectors that come a little late are played without a gap once the sound runs.
    #[test]
    fn the_drives_sound_has_no_gap_where_a_sector_is_late() {
        let mut spu = Spu::new();
        let mut heard = Vec::new();
        for n in 0..588 * 6usize {
            // A sector every 588 samples, every other one 100 samples late.
            if n % 1176 == 0 || n % 1176 == 688 {
                spu.cd.extend([[1, 1]; 588]);
            }
            heard.push(spu.cd_sample()[0]);
        }
        let start = heard.iter().position(|s| *s != 0).expect("the sound is heard");
        assert_eq!(start, CD_LATENCY);
        assert!(heard[start..].iter().all(|s| *s != 0), "a gap at {:?}", heard[start..].iter().position(|s| *s == 0));
    }

    #[test]
    fn a_transfer_through_the_watched_address_raises_the_interrupt() {
        let mut spu = Spu::new();
        spu.write(CONTROL, 0xc040);
        spu.write(IRQ_ADDRESS, 0x300);
        spu.write(TRANSFER_ADDRESS, 0x2ff);
        spu.push(&[0; 7]);
        assert!(!spu.interrupted());
        spu.push(&[0; 2]);
        assert!(spu.interrupted());
        spu.write(CONTROL, 0xc000);
        spu.write(CONTROL, 0xc040);
        spu.write(TRANSFER_ADDRESS, 0x2ff);
        spu.pull(16);
        assert!(spu.interrupted());
    }

    #[test]
    fn the_capture_buffers_hold_voice_1s_output_and_the_drives_sound() {
        let mut spu = loaded();
        spu.write(0x14, 0x1000);
        spu.write(0x16, 0x200);
        spu.write(0x18, 0x00ff);
        spu.write(KEY_ON, 0b10);
        spu.cd.extend((0..40).map(|i| [i, -i]));
        spu.cd_wait = Some(0);
        let mut outs = Vec::new();
        for _ in 0..40 {
            spu.advance(CYCLES_PER_SAMPLE);
            outs.push(spu.voices[1].out);
        }
        assert!(outs.iter().any(|out| *out > 0x1000), "{outs:x?}");
        let at = |spu: &Spu, address: usize| i32::from(i16::from_le_bytes([spu.ram[address], spu.ram[address + 1]]));
        for ((i, out), cd) in outs.iter().enumerate().zip(0i32..) {
            assert_eq!(at(&spu, 0x800 + 2 * i), *out, "sample {i}");
            assert_eq!(at(&spu, 2 * i), cd);
            assert_eq!(at(&spu, 0x400 + 2 * i), -cd);
            // Voice 3 does not play.
            assert_eq!(at(&spu, 0xc00 + 2 * i), 0);
        }
        // A capture write to the watched address raises the interrupt while the capture bits
        // are set, and the status tells the second half from the first.
        let mut spu = Spu::new();
        spu.write(CONTROL, 0xc040);
        spu.write(IRQ_ADDRESS, 0x10);
        spu.advance(CYCLES_PER_SAMPLE * 0x200);
        assert!(!spu.interrupted());
        spu.write(TRANSFER_CONTROL, 0x4);
        spu.advance(CYCLES_PER_SAMPLE * 0x40);
        assert!(!spu.interrupted());
        assert_eq!(spu.read(STATUS) & 0x800, 0);
        spu.advance(CYCLES_PER_SAMPLE);
        assert!(spu.interrupted());
        spu.advance(CYCLES_PER_SAMPLE * 0xc0);
        assert_eq!(spu.read(STATUS) & 0x800, 0x800);
    }
}
