//! The sound chip: 32 slots, each of which plays a wave from the sound memory or makes one by
//! modulating others, a mixer, a DSP for effects, and a 68000 that normally runs the whole
//! thing from a program in the sound memory. Every register is 16 bits.
//!
//! The sound memory is the 68000's memory: its address zero is [`crate::map::SOUND_RAM`], so
//! its reset vectors are the first eight bytes, and it sees the chip's registers at
//! [`M68K_REGISTERS`]. The main processor can hold the 68000 in reset (the system manager's
//! [`crate::smpc::SOUND_OFF`]) and work the slots itself; that is what the access layer here
//! does.

use crate::bus::{Bus, write_bytes};
use crate::map::{SCSP, SOUND_RAM};

/// The 68000's address of the chip's registers.
pub const M68K_REGISTERS: u32 = 0x0010_0000;
/// The 68000's address of its first stack pointer, the first of its reset vectors.
pub const M68K_RESET_STACK: u32 = 0;
/// The 68000's address of its first program counter.
pub const M68K_RESET_COUNTER: u32 = 4;

/// The bytes of one slot's registers.
pub const SLOT: u32 = 0x20;
/// The slots.
pub const SLOTS: u32 = 32;

/// The address of register `register`, an even offset below [`SLOT`], of slot `slot`.
pub const fn slot(slot: u32, register: u32) -> u32 {
    SCSP + (slot % SLOTS) * SLOT + register
}

/// A slot's register offsets.
pub mod reg {
    /// The key, the wave's kind and loop, and the top four bits of its start address.
    pub const KEY: u32 = 0x00;
    /// The low sixteen bits of the wave's start address, in bytes.
    pub const START: u32 = 0x02;
    /// Where the loop starts, in samples from the start address.
    pub const LOOP_START: u32 = 0x04;
    /// Where the loop ends, in samples from the start address.
    pub const LOOP_END: u32 = 0x06;
    /// The envelope's two decay rates, its hold and its attack rate.
    pub const ENVELOPE: u32 = 0x08;
    /// The envelope's key rate scaling, decay level and release rate.
    pub const RELEASE: u32 = 0x0a;
    /// The total level and how the slot's output reaches the stack other slots modulate from.
    pub const LEVEL: u32 = 0x0c;
    /// The modulation by other slots.
    pub const MODULATION: u32 = 0x0e;
    /// The pitch: an octave and a fraction.
    pub const PITCH: u32 = 0x10;
    /// The low-frequency oscillator.
    pub const LFO: u32 = 0x12;
    /// The send to the effects DSP.
    pub const EFFECT_SEND: u32 = 0x14;
    /// The levels and pans of the direct and the effect outputs.
    pub const MIX: u32 = 0x16;
}

/// The key register: every slot takes up its key bit now.
pub const KEY_EXECUTE: u16 = 1 << 12;
/// The key register: the slot's key is down.
pub const KEY_ON: u16 = 1 << 11;
/// The key register: the shift of the loop's kind, two bits; see [`Loop`].
pub const KEY_LOOP: u16 = 5;
/// The key register: the wave's samples are 8 bits, not 16.
pub const KEY_8BIT: u16 = 1 << 4;

/// How a slot goes through its wave.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Loop {
    /// Once, to the loop's end.
    Off = 0,
    /// Forward, and from the loop's end back to its start.
    Forward = 1,
    /// Forward to the loop's end, then backward between the end and the start.
    Reverse = 2,
    /// Forward and backward in turn between the start and the end.
    Alternate = 3,
}

/// The pan: the middle.
pub const PAN_MIDDLE: u16 = 0x00;
/// The pan: all the way left.
pub const PAN_LEFT: u16 = 0x1f;
/// The pan: all the way right.
pub const PAN_RIGHT: u16 = 0x0f;

/// The rate a slot plays its wave at when its pitch register is zero, in samples a second.
pub const BASE_RATE: u32 = 44_100;

/// The pitch register for a wave recorded at `rate` samples a second, to play it at its own
/// speed: the octave, four signed bits, and ten bits of fraction above it.
pub const fn pitch(rate: u32) -> u16 {
    let mut octave = 0_i32;
    let mut base = BASE_RATE;
    while rate >= base * 2 && octave < 7 {
        (base, octave) = (base * 2, octave + 1);
    }
    while rate < base && octave > -8 {
        (base, octave) = (base / 2, octave - 1);
    }
    let fraction = ((rate.saturating_sub(base) as u64 * 1024 + base as u64 / 2) / base as u64) as u16;
    let fraction = if fraction > 0x3ff { 0x3ff } else { fraction };
    ((octave & 15) as u16) << 11 | fraction
}

/// A wave played as it is: no envelope to speak of, no modulation, no effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Voice {
    /// The wave's offset in the sound memory, in bytes.
    pub address: u32,
    /// Where the loop starts, in samples.
    pub loop_start: u16,
    /// Where the loop ends, in samples: the wave's length when it does not loop.
    pub loop_end: u16,
    /// How the slot goes through the wave.
    pub looping: Loop,
    /// The samples are 8 bits, not 16. They are signed either way, and a 16-bit one is
    /// big-endian.
    pub eight_bit: bool,
    /// The pitch register; see [`pitch`].
    pub pitch: u16,
    /// How loud, 0 to 7; zero is silent.
    pub level: u16,
    /// The pan, five bits; see [`PAN_MIDDLE`].
    pub pan: u16,
}

impl Voice {
    /// The slot's twelve registers, in order, with the key down.
    pub const fn registers(&self) -> [u16; 12] {
        [
            KEY_ON | (self.looping as u16) << KEY_LOOP | if self.eight_bit { KEY_8BIT } else { 0 } | (self.address >> 16) as u16 & 15,
            self.address as u16,
            self.loop_start,
            self.loop_end,
            // The fastest attack and no decay.
            0x001f,
            // The fastest release.
            0x001f,
            // The full level.
            0,
            0,
            self.pitch,
            0,
            0,
            (self.level & 7) << 13 | (self.pan & 31) << 8,
        ]
    }
}

/// The master register: the chip addresses all 512 KiB of the sound memory.
pub const MASTER_MEMORY_4M: u16 = 1 << 9;
/// The master register: the output is for an 18-bit converter.
pub const MASTER_DAC18: u16 = 1 << 8;
/// The master volume, four bits, with the two above.
pub const MASTER: u32 = SCSP + 0x400;
/// Which slot is watched, in the top five bits; read, the top four bits of that slot's place
/// in its wave, in bits 7 to 10.
pub const MONITOR: u32 = SCSP + 0x408;
/// Timer A's divider and count.
pub const TIMER_A: u32 = SCSP + 0x418;
/// Timer B's divider and count.
pub const TIMER_B: u32 = SCSP + 0x41a;
/// Timer C's divider and count.
pub const TIMER_C: u32 = SCSP + 0x41c;
/// The 68000's interrupt enables.
pub const SCIEB: u32 = SCSP + 0x41e;
/// The 68000's interrupts that wait.
pub const SCIPD: u32 = SCSP + 0x420;
/// The reset of the 68000's waiting interrupts.
pub const SCIRE: u32 = SCSP + 0x422;
/// The main processor's interrupt enables.
pub const MCIEB: u32 = SCSP + 0x42a;
/// The main processor's interrupts that wait.
pub const MCIPD: u32 = SCSP + 0x42c;
/// The reset of the main processor's waiting interrupts.
pub const MCIRE: u32 = SCSP + 0x42e;

/// Sets the chip to address the whole sound memory and the master volume to full.
pub fn start(bus: &mut impl Bus) {
    bus.write16(MASTER, MASTER_MEMORY_4M | 15);
}

/// Sets a slot's registers and puts its key down: the wave plays from its start.
pub fn play(bus: &mut impl Bus, slot_number: u32, voice: &Voice) {
    let registers = voice.registers();
    for (i, value) in registers.iter().enumerate().skip(1) {
        bus.write16(slot(slot_number, 2 * i as u32), *value);
    }
    bus.write16(slot(slot_number, reg::KEY), registers[0] | KEY_EXECUTE);
}

/// Lifts a slot's key: with the fastest release, it is silent at once.
pub fn stop(bus: &mut impl Bus, slot_number: u32) {
    let key = bus.read16(slot(slot_number, reg::KEY));
    bus.write16(slot(slot_number, reg::KEY), key & !KEY_ON | KEY_EXECUTE);
}

/// Where a slot is in its wave, in samples, to the nearest 4096 below.
pub fn position(bus: &mut impl Bus, slot_number: u32) -> u32 {
    bus.write16(MONITOR, ((slot_number % SLOTS) << 11) as u16);
    u32::from(bus.read16(MONITOR) >> 7 & 15) << 12
}

/// Puts `program` at the start of the sound memory: the 68000's vectors and all. The 68000
/// should be held in reset meanwhile and let go after.
pub fn load(bus: &mut impl Bus, program: &[u8]) {
    write_bytes(bus, SOUND_RAM, program);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w16};

    const VOICE: Voice = Voice {
        address: 0x1_2340,
        loop_start: 0,
        loop_end: 0x2000,
        looping: Loop::Forward,
        eight_bit: false,
        pitch: 0,
        level: 7,
        pan: PAN_LEFT,
    };

    #[test]
    fn the_pitch_is_an_octave_and_a_fraction_of_the_base_rate() {
        assert_eq!(pitch(44_100), 0);
        assert_eq!(pitch(22_050), 0x7800);
        assert_eq!(pitch(88_200), 0x0800);
        assert_eq!(pitch(33_075), 0x7a00, "half as much again as an octave down");
        assert_eq!(pitch(11_025), 0x7000);
        assert_eq!(pitch(48_000), 91);
    }

    #[test]
    fn a_voice_is_twelve_registers() {
        assert_eq!(VOICE.registers(), [0x0821, 0x2340, 0, 0x2000, 0x1f, 0x1f, 0, 0, 0, 0, 0, 0xff00]);
        let short = Voice { eight_bit: true, looping: Loop::Off, level: 4, pan: PAN_RIGHT, address: 0x7_0000, ..VOICE };
        assert_eq!((short.registers()[0], short.registers()[11]), (0x0817, 0x8f00));
    }

    #[test]
    fn a_slot_is_written_and_its_key_put_down_last() {
        let mut bus = Fake::new();
        start(&mut bus);
        play(&mut bus, 1, &VOICE);
        let writes = bus.writes();
        assert_eq!(writes.len(), 13);
        assert_eq!((writes[0], writes[1], writes[11]), (w16(0x05b0_0400, 0x020f), w16(0x05b0_0022, 0x2340), w16(0x05b0_0036, 0xff00)));
        assert_eq!(writes[12], w16(0x05b0_0020, 0x1821));
        bus.clear_log();
        stop(&mut bus, 1);
        assert!(bus.wrote(&[w16(0x05b0_0020, 0x1021)]));
    }

    #[test]
    fn the_place_of_a_slot_is_read_through_the_monitor() {
        let mut bus = Fake::new();
        bus.reply(MONITOR, 0x0980);
        assert_eq!(position(&mut bus, 3), 0x3000);
        assert!(bus.wrote(&[w16(0x05b0_0408, 0x1800)]));
    }

    #[test]
    fn a_program_goes_to_the_start_of_the_sound_memory() {
        let mut bus = Fake::new();
        load(&mut bus, &[0, 0, 0x10, 0, 0, 0, 4, 0]);
        assert_eq!((bus.get32(0x05a0_0000), bus.get32(0x05a0_0004)), (0x1000, 0x400));
        assert_eq!(slot(31, reg::MIX), 0x05b0_03f6);
    }
}
