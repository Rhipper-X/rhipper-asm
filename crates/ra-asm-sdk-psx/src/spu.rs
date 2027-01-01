//! The sound unit: half a megabyte of sound memory and twenty-four voices that each play ADPCM
//! from it at a pitch, under an envelope, to a left and a right volume. Its registers are
//! sixteen bits each. There is no port for plain samples: sound gets to the unit as ADPCM blocks
//! written into its memory, which [`encode`] makes.

use crate::bus::{self, Bus, Stuck};
use crate::map::SPU;

/// How many voices there are.
pub const VOICES: u32 = 24;
/// The samples a second the unit mixes at: the processor's clock over 768.
pub const RATE: u32 = 44_100;
/// The bytes of the sound memory.
pub const RAM_SIZE: u32 = 0x8_0000;
/// The bytes at the start of the sound memory the unit writes its four capture buffers to: the
/// drive's left and right, and voices 1 and 3.
pub const CAPTURE_SIZE: u32 = 0x1000;
/// The pitch that plays a sound at [`RATE`].
pub const PITCH_UNITY: u16 = 0x1000;
/// The highest pitch a voice plays at: four times [`RATE`].
pub const PITCH_MAX: u16 = 0x4000;

/// A voice's registers, by their offset from [`voice`].
pub mod voice {
    /// The left volume: fifteen bits, doubled, or a sweep when the top bit is set.
    pub const VOLUME_LEFT: u32 = 0x0;
    /// The right volume.
    pub const VOLUME_RIGHT: u32 = 0x2;
    /// The pitch: `1000` plays a sample a sample.
    pub const PITCH: u32 = 0x4;
    /// Where the sound starts in the sound memory, in eights of a byte.
    pub const START: u32 = 0x6;
    /// The envelope's attack, decay and sustain level.
    pub const ADSR_LOW: u32 = 0x8;
    /// The envelope's sustain and release.
    pub const ADSR_HIGH: u32 = 0xa;
    /// The envelope's level now.
    pub const ENVELOPE: u32 = 0xc;
    /// Where the voice goes at a block that ends a loop, in eights of a byte. A block that
    /// starts a loop sets it, and so can the program.
    pub const REPEAT: u32 = 0xe;
}

/// The register at `offset` of voice `n`.
pub const fn voice(n: u32, offset: u32) -> u32 {
    SPU + n * 0x10 + offset
}

/// The main volume, left; the right is two bytes on.
pub const MAIN_VOLUME: u32 = SPU + 0x180;
/// The reverb's output volume, left; the right is two bytes on.
pub const REVERB_VOLUME: u32 = SPU + 0x184;
/// The voices to start, a bit each: sixteen here and eight two bytes on.
pub const KEY_ON: u32 = SPU + 0x188;
/// The voices to release.
pub const KEY_OFF: u32 = SPU + 0x18c;
/// The voices whose pitch the voice before them bends.
pub const PITCH_MODULATION: u32 = SPU + 0x190;
/// The voices that play noise.
pub const NOISE: u32 = SPU + 0x194;
/// The voices the reverb hears.
pub const REVERB_ON: u32 = SPU + 0x198;
/// The voices that reached a block that ends a loop since they were started.
pub const ENDX: u32 = SPU + 0x19c;
/// The reverb's work area's start, in eights of a byte.
pub const REVERB_BASE: u32 = SPU + 0x1a2;
/// The address whose access raises the unit's interrupt, in eights of a byte.
pub const IRQ_ADDRESS: u32 = SPU + 0x1a4;
/// Where the next word written to [`TRANSFER_FIFO`] goes, in eights of a byte.
pub const TRANSFER_ADDRESS: u32 = SPU + 0x1a6;
/// The port sound memory is written through, a halfword at a time.
pub const TRANSFER_FIFO: u32 = SPU + 0x1a8;
/// The control.
pub const CONTROL: u32 = SPU + 0x1aa;
/// The transfer control, which the BIOS and every program leave at [`TRANSFER_CONTROL_USUAL`].
pub const TRANSFER_CONTROL: u32 = SPU + 0x1ac;
/// The status.
pub const STATUS: u32 = SPU + 0x1ae;
/// The volume of the drive's sound, left; the right is two bytes on.
pub const CD_VOLUME: u32 = SPU + 0x1b0;
/// The main volume as it is now under its sweep, left; the right is two bytes on.
pub const MAIN_VOLUME_NOW: u32 = SPU + 0x1b8;
/// The reverb's own registers, thirty-two of them.
pub const REVERB: u32 = SPU + 0x1c0;
/// The voices' volumes as they are now: left and right, four bytes a voice.
pub const VOLUME_NOW: u32 = SPU + 0x200;

/// The value of [`TRANSFER_CONTROL`] for a plain transfer.
pub const TRANSFER_CONTROL_USUAL: u16 = 0x0004;

flags! {
    /// The control register.
    Control: u16 {
        /// The drive's sound is mixed in.
        CD_ENABLE = 1 << 0;
        /// The transfer: two bits. Zero stops it.
        TRANSFER = 3 << 4;
        /// What was written to the port is put into the sound memory.
        TRANSFER_WRITE = 1 << 4;
        /// The DMA writes the sound memory.
        TRANSFER_DMA_WRITE = 2 << 4;
        /// The DMA reads the sound memory.
        TRANSFER_DMA_READ = 3 << 4;
        /// The interrupt at [`IRQ_ADDRESS`] is on; clearing it acknowledges the interrupt.
        IRQ_ENABLE = 1 << 6;
        /// The reverb writes its work area.
        REVERB_ENABLE = 1 << 7;
        /// The noise's step: two bits.
        NOISE_STEP = 3 << 8;
        /// The noise's shift: four bits.
        NOISE_SHIFT = 0xf << 10;
        /// The unit is heard; clear, it is muted.
        UNMUTE = 1 << 14;
        /// The unit runs.
        ENABLE = 1 << 15;
    }
}

flags! {
    /// The status register.
    Status: u16 {
        /// The control's low six bits as the unit has taken them.
        MODE = 0x3f;
        /// An access reached [`IRQ_ADDRESS`].
        IRQ = 1 << 6;
        /// A transfer is under way.
        BUSY = 1 << 10;
        /// The capture buffers' second half is being written.
        CAPTURE_HALF = 1 << 11;
    }
}

/// A fixed volume for a voice's or the main volume's register: `level` of `0..=0x3fff`.
pub const fn volume(level: u16) -> u16 {
    level & 0x3fff
}

/// The loudest fixed volume.
pub const VOLUME_MAX: u16 = 0x3fff;

/// An envelope that is at its full level three samples after the start and stays there:
/// [`voice::ADSR_LOW`]'s value. The fastest linear attack, the slowest decay and a sustain
/// level at the top.
pub const ADSR_LOW_HOLD: u16 = 0x00ff;
/// [`voice::ADSR_HIGH`]'s value for the same envelope: a sustain that rises at the fastest rate
/// and the fastest linear release.
pub const ADSR_HIGH_HOLD: u16 = 0x0000;

/// The pitch that plays `rate` samples a second, at most [`PITCH_UNITY`] times four.
pub const fn pitch(rate: u32) -> u16 {
    let pitch = (rate as u64 * PITCH_UNITY as u64 / RATE as u64) as u32;
    if pitch > PITCH_MAX as u32 { PITCH_MAX } else { pitch as u16 }
}

/// The samples a second a voice at `pitch` plays.
pub const fn rate(pitch: u16) -> u32 {
    (pitch as u64 * RATE as u64 / PITCH_UNITY as u64) as u32
}

/// An address of the sound memory as the address registers hold it.
pub const fn address(bytes: u32) -> u16 {
    (bytes / 8) as u16
}

/// The bytes of a block of ADPCM.
pub const BLOCK: usize = 16;
/// The samples a block decodes to.
pub const BLOCK_SAMPLES: usize = 28;

/// A block's flag: it is the last of its sound, and the voice goes to its loop's start.
pub const LOOP_END: u8 = 1;
/// With [`LOOP_END`]: the voice plays on from the loop's start; without, it stops there.
pub const LOOP_REPEAT: u8 = 2;
/// A block's flag: the loop starts here.
pub const LOOP_START: u8 = 4;

/// The filters' weights for the last decoded sample and the one before, in 64ths.
pub const FILTERS: [(i32, i32); 5] = [(0, 0), (60, 0), (115, -52), (98, -55), (122, -60)];

/// The two samples a block's first prediction reads: the last decoded and the one before. An
/// encoder keeps them from block to block as the voice that plays the blocks does; a voice
/// starts with both zero.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct History(pub i32, pub i32);

fn predict(history: History, filter: usize) -> i32 {
    let (k0, k1) = FILTERS[filter];
    (history.0 * k0 + history.1 * k1 + 32) / 64
}

/// A block that is silence whatever came before it, with these flags.
pub const fn silence(flags: u8) -> [u8; BLOCK] {
    let mut block = [0; BLOCK];
    block[1] = flags;
    block
}

/// Encodes twenty-eight samples as one block with these flags, and moves `history` on to what
/// a voice holds after it plays the block. The filter is the one whose prediction leaves the
/// least to correct, and the shift the finest that holds the largest correction.
pub fn encode(samples: &[i16; BLOCK_SAMPLES], flags: u8, history: &mut History) -> [u8; BLOCK] {
    // The filter by the largest difference each leaves, predicted from the true samples.
    let (mut filter, mut peak) = (0, i32::MAX);
    for candidate in 0..FILTERS.len() {
        let mut past = *history;
        let mut worst = 0;
        for &sample in samples {
            worst = worst.max((i32::from(sample) - predict(past, candidate)).abs());
            past = History(i32::from(sample), past.0);
        }
        if worst < peak {
            (filter, peak) = (candidate, worst);
        }
    }
    // A correction is a nibble of -8 to 7 times two to the twelve less the shift.
    let mut shift = 12;
    while shift > 0 && peak > (7 << (12 - shift)) {
        shift -= 1;
    }
    let mut block = [0; BLOCK];
    block[0] = (filter as u8) << 4 | shift as u8;
    block[1] = flags;
    let step = 12 - shift;
    for (i, &sample) in samples.iter().enumerate() {
        let predicted = predict(*history, filter);
        let wanted = i32::from(sample) - predicted;
        // Rounded to the nearest step.
        let nibble = ((wanted + ((1 << step) >> 1)) >> step).clamp(-8, 7);
        let value = (predicted + (nibble << step)).clamp(-0x8000, 0x7fff);
        *history = History(value, history.0);
        block[2 + i / 2] |= ((nibble & 0xf) as u8) << (4 * (i & 1));
    }
    block
}

/// Decodes a block as a voice does, moving `history` on: its samples and its flags.
pub fn decode(block: &[u8; BLOCK], history: &mut History) -> ([i16; BLOCK_SAMPLES], u8) {
    // A shift past twelve leaves nothing of a nibble: the unit plays it as nine.
    let shift = match block[0] & 0xf {
        shift @ 0..=12 => u32::from(shift),
        _ => 9,
    };
    let filter = usize::from((block[0] >> 4) & 7).min(4);
    let mut out = [0; BLOCK_SAMPLES];
    for (i, sample) in out.iter_mut().enumerate() {
        let nibble = (block[2 + i / 2] >> (4 * (i & 1))) & 0xf;
        let correction = (i32::from(nibble) << 28 >> 28 << 12) >> shift;
        let value = (correction + predict(*history, filter)).clamp(-0x8000, 0x7fff);
        *history = History(value, history.0);
        *sample = value as i16;
    }
    (out, block[1])
}

/// The halfwords the transfer port holds before they must be put into the sound memory.
pub const FIFO: usize = 32;

/// The control now.
pub fn control(bus: &mut impl Bus) -> Control {
    Control(bus.read16(CONTROL))
}

/// The status now.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read16(STATUS))
}

/// Sets the control and waits until the status shows its mode bits, for at most `limit` reads.
pub fn set_control(bus: &mut impl Bus, control: Control, limit: u32) -> Result<(), Stuck> {
    bus.write16(CONTROL, control.0);
    let wanted = u32::from(control.0 & Status::MODE.0);
    for _ in 0..limit {
        if u32::from(bus.read16(STATUS) & Status::MODE.0) == wanted {
            return Ok(());
        }
    }
    Err(Stuck { register: STATUS, value: u32::from(bus.read16(STATUS)) })
}

/// Writes `bytes` into the sound memory at `at`, a multiple of eight, through the transfer port:
/// at most [`FIFO`] halfwords at a time, each lot put into the memory before the next. The
/// control's other bits stay as they are, and its transfer is stopped at the end. `limit` is
/// the reads of the status each wait may take. A last odd byte is padded with a zero.
pub fn write(bus: &mut impl Bus, at: u32, bytes: &[u8], limit: u32) -> Result<(), Stuck> {
    let rest = control(bus).without(Control::TRANSFER);
    bus.write16(TRANSFER_CONTROL, TRANSFER_CONTROL_USUAL);
    let mut at = at;
    for lot in bytes.chunks(FIFO * 2) {
        set_control(bus, rest, limit)?;
        bus.write16(TRANSFER_ADDRESS, address(at));
        for pair in lot.chunks(2) {
            bus.write16(TRANSFER_FIFO, u16::from(pair[0]) | u16::from(pair.get(1).copied().unwrap_or(0)) << 8);
        }
        set_control(bus, rest | Control::TRANSFER_WRITE, limit)?;
        bus::wait_clear16(bus, STATUS, Status::BUSY.0, limit)?;
        at += lot.len() as u32;
    }
    set_control(bus, rest, limit)
}

/// Starts the voices of `mask`, a bit each.
pub fn key_on(bus: &mut impl Bus, mask: u32) {
    bus.write16(KEY_ON, mask as u16);
    bus.write16(KEY_ON + 2, (mask >> 16) as u16);
}

/// Releases the voices of `mask`.
pub fn key_off(bus: &mut impl Bus, mask: u32) {
    bus.write16(KEY_OFF, mask as u16);
    bus.write16(KEY_OFF + 2, (mask >> 16) as u16);
}

/// The voices that reached the end of a loop since they were started.
pub fn ended(bus: &mut impl Bus) -> u32 {
    u32::from(bus.read16(ENDX)) | u32::from(bus.read16(ENDX + 2)) << 16
}

/// Sets voice `n` up to play from `start` of the sound memory at `pitch` and these volumes,
/// with the envelope that holds its full level. The voice is not started.
pub fn set_voice(bus: &mut impl Bus, n: u32, start: u32, pitch: u16, left: u16, right: u16) {
    bus.write16(voice(n, voice::VOLUME_LEFT), volume(left));
    bus.write16(voice(n, voice::VOLUME_RIGHT), volume(right));
    bus.write16(voice(n, voice::PITCH), pitch);
    bus.write16(voice(n, voice::START), address(start));
    bus.write16(voice(n, voice::ADSR_LOW), ADSR_LOW_HOLD);
    bus.write16(voice(n, voice::ADSR_HIGH), ADSR_HIGH_HOLD);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_registers_are_where_the_unit_has_them() {
        assert_eq!(voice(0, voice::VOLUME_LEFT), 0x1f80_1c00);
        assert_eq!(voice(23, voice::REPEAT), 0x1f80_1d7e);
        assert_eq!((KEY_ON, CONTROL, STATUS), (0x1f80_1d88, 0x1f80_1daa, 0x1f80_1dae));
        assert_eq!((pitch(44_100), pitch(22_050), pitch(1_000_000)), (0x1000, 0x800, 0x4000));
        assert_eq!(rate(0x800), 22_050);
    }

    /// A block read back as the unit reads it is the sound that went in, to the step its shift
    /// leaves; the history the encoder keeps is the decoder's.
    #[test]
    fn an_encoded_block_decodes_to_its_samples() {
        // A triangle wave of 64 samples a period, and a quiet one.
        let wave = |i: usize, peak: i32| {
            let phase = (i % 64) as i32;
            (if phase < 32 { phase - 16 } else { 48 - phase } * peak / 16) as i16
        };
        for peak in [30_000, 2_000, 12] {
            let (mut encoder, mut decoder) = (History::default(), History::default());
            let mut worst = 0;
            for block in 0..8 {
                let samples: [i16; BLOCK_SAMPLES] = core::array::from_fn(|i| wave(block * BLOCK_SAMPLES + i, peak));
                let encoded = encode(&samples, LOOP_START, &mut encoder);
                let (decoded, flags) = decode(&encoded, &mut decoder);
                assert_eq!(flags, LOOP_START);
                assert_eq!(encoder, decoder);
                for (wanted, got) in samples.iter().zip(decoded) {
                    worst = worst.max((i32::from(*wanted) - i32::from(got)).abs());
                }
            }
            assert!(worst <= peak / 8 + 1, "a wave of {peak} came back {worst} off");
        }
        let mut history = History(1000, -1000);
        assert_eq!(decode(&silence(LOOP_END), &mut history), ([0; BLOCK_SAMPLES], LOOP_END));
        assert_eq!(history, History(0, 0));
    }

    #[test]
    fn a_write_goes_through_the_port_a_lot_at_a_time() {
        let mut bus = Fake::new();
        bus.set(CONTROL, 0xc000);
        // The status shows the control's mode as soon as it is written.
        bus.on_write(|bus, address, value| {
            if address == CONTROL {
                bus.set(STATUS, value & 0x3f);
            }
        });
        write(&mut bus, 0x1010, &[1, 2, 3], 4).unwrap();
        assert!(bus.wrote(&[
            (TRANSFER_CONTROL, 4),
            (CONTROL, 0xc000),
            (TRANSFER_ADDRESS, 0x202),
            (TRANSFER_FIFO, 0x0201),
            (TRANSFER_FIFO, 0x0003),
            (CONTROL, 0xc010),
            (CONTROL, 0xc000),
        ]));
        bus.clear_log();
        key_on(&mut bus, 0x0080_0001);
        assert!(bus.wrote(&[(KEY_ON, 1), (KEY_ON + 2, 0x80)]));
    }
}
