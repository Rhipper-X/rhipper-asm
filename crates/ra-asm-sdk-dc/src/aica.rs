//! The sound chip: 64 channels that play samples from sound RAM, the registers common to them,
//! the reset of the ARM processor that runs the sound program, and the real-time clock the chip
//! keeps on its battery.
//!
//! Every register is 32 bits apart and 16 bits wide. The main processor reaches them at the
//! addresses here; the ARM sees the same registers at `0x0080_0000` of its own space, and sound
//! RAM at zero.

use crate::bus::Bus;

/// The first channel's registers.
pub const CHANNELS: u32 = 0x0070_0000;
/// The bytes from one channel's registers to the next's.
pub const CHANNEL_STEP: u32 = 0x80;
/// The number of channels.
pub const CHANNEL_COUNT: u32 = 64;

/// The registers of a channel, as offsets from [`channel`].
pub mod ch {
    /// Key on and off, the sample's format and loop, and the top bits of its address.
    pub const PLAY: u32 = 0x00;
    /// The low 16 bits of the sample's address in sound RAM.
    pub const ADDRESS_LOW: u32 = 0x04;
    /// The sample the loop starts at.
    pub const LOOP_START: u32 = 0x08;
    /// The sample the loop, or the sound, ends at.
    pub const LOOP_END: u32 = 0x0c;
    /// The envelope: the attack and the two decay rates.
    pub const ENVELOPE_1: u32 = 0x10;
    /// The envelope: the decay level, the release rate and the key rate scaling.
    pub const ENVELOPE_2: u32 = 0x14;
    /// The pitch: an octave and a fraction.
    pub const PITCH: u32 = 0x18;
    /// The low-frequency oscillator.
    pub const LFO: u32 = 0x1c;
    /// The send to the effects processor.
    pub const EFFECT_SEND: u32 = 0x20;
    /// The direct send's level and the pan.
    pub const PAN: u32 = 0x24;
    /// The total level and the resonance of the filter.
    pub const LEVEL: u32 = 0x28;
    /// The filter's envelope: its first level; the other four follow, four bytes apart.
    pub const FILTER_LEVEL_0: u32 = 0x2c;
    /// The filter's envelope: the attack and the first decay rates.
    pub const FILTER_RATE_1: u32 = 0x40;
    /// The filter's envelope: the second decay and the release rates.
    pub const FILTER_RATE_2: u32 = 0x44;

    /// `PLAY`: written as one, every channel takes its key bit now.
    pub const KEY_EXECUTE: u16 = 1 << 15;
    /// `PLAY`: the channel's key: on as one, off as zero.
    pub const KEY_ON: u16 = 1 << 14;
    /// `PLAY`: the sample is noise and not from sound RAM.
    pub const NOISE: u16 = 1 << 10;
    /// `PLAY`: the sample loops.
    pub const LOOP: u16 = 1 << 9;
    /// `PLAY`: the shift of the sample's format, two bits: a [`Format`](super::Format).
    pub const FORMAT: u32 = 7;
    /// `PLAY`: the bits that are bits 16 to 22 of the sample's address.
    pub const ADDRESS_HIGH: u16 = 0x7f;

    /// `ENVELOPE_1`: the bits of the attack rate; the two decay rates are at bits 6 and 11.
    pub const ATTACK: u16 = 0x1f;
    /// `ENVELOPE_2`: the bits of the release rate; the decay level is at bit 5.
    pub const RELEASE: u16 = 0x1f;
    /// `PITCH`: the shift of the octave, four signed bits.
    pub const OCTAVE: u32 = 11;
    /// `PITCH`: the bits of the fraction of an octave.
    pub const FRACTION: u16 = 0x3ff;
    /// `PAN`: the shift of the direct send's level, four bits.
    pub const SEND_LEVEL: u32 = 8;
    /// `PAN`: the bits of the pan: the top one the side, the rest how far.
    pub const PAN_BITS: u16 = 0x1f;
    /// `LEVEL`: the shift of the total level, eight bits of attenuation.
    pub const TOTAL_LEVEL: u32 = 8;
    /// `LEVEL`: the filter is off.
    pub const FILTER_OFF: u16 = 1 << 5;
}

/// The address of the register at `offset` of channel `n`.
pub const fn channel(n: u32, offset: u32) -> u32 {
    CHANNELS + CHANNEL_STEP * n + offset
}

/// The format of a channel's samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// 16 bits, signed.
    Pcm16 = 0,
    /// 8 bits, signed.
    Pcm8 = 1,
    /// 4 bits, ADPCM.
    Adpcm = 2,
    /// 4 bits, ADPCM, as one long stream over a loop.
    AdpcmStream = 3,
}

/// The master volume, the output's form and the chip's version.
pub const MASTER: u32 = 0x0070_2800;
/// The effects processor's ring buffer: its place and length.
pub const RING_BUFFER: u32 = 0x0070_2804;
/// The MIDI input and the state of its buffers.
pub const MIDI_IN: u32 = 0x0070_2808;
/// The channel whose state the next two show, and the MIDI output.
pub const MONITOR_SELECT: u32 = 0x0070_280c;
/// The monitored channel's envelope and whether it has passed its loop's end.
pub const MONITOR_ENVELOPE: u32 = 0x0070_2810;
/// The monitored channel's place in its sample.
pub const MONITOR_POSITION: u32 = 0x0070_2814;
/// The three timers, four bytes apart: a divider and a count up to 255.
pub const TIMER_A: u32 = 0x0070_2890;
/// The ARM's interrupts: which sources are let through.
pub const ARM_ENABLE: u32 = 0x0070_289c;
/// The ARM's interrupts: which sources are up.
pub const ARM_PENDING: u32 = 0x0070_28a0;
/// The ARM's interrupts: a one puts a source down.
pub const ARM_RESET: u32 = 0x0070_28a4;
/// The main processor's interrupts: which sources are let through to Holly's sound chip line.
pub const MAIN_ENABLE: u32 = 0x0070_28b4;
/// The main processor's interrupts: which sources are up.
pub const MAIN_PENDING: u32 = 0x0070_28b8;
/// The main processor's interrupts: a one puts a source down.
pub const MAIN_RESET: u32 = 0x0070_28bc;
/// The ARM processor's reset, and the chip's power.
pub const ARM_CONTROL: u32 = 0x0070_2c00;
/// The ARM's interrupt request: the level it is asked at.
pub const ARM_REQUEST: u32 = 0x0070_2d00;
/// The ARM's interrupt request: a write ends it.
pub const ARM_REQUEST_CLEAR: u32 = 0x0070_2d04;

/// `MASTER`: the output is mono.
pub const MASTER_MONO: u16 = 1 << 15;
/// `MASTER`: the bits of the master volume.
pub const MASTER_VOLUME: u16 = 0xf;
/// `ARM_CONTROL`: the ARM is held in reset.
pub const ARM_HELD: u32 = 1 << 0;

/// The sources of the chip's interrupts, the same bits for the ARM and the main processor.
pub mod source {
    /// The external input.
    pub const EXTERNAL: u32 = 1 << 0;
    /// The MIDI input has data.
    pub const MIDI_IN: u32 = 1 << 3;
    /// The sound DMA has ended.
    pub const DMA: u32 = 1 << 4;
    /// Written by a program to interrupt the other processor.
    pub const PROGRAM: u32 = 1 << 5;
    /// Timer A has overflowed.
    pub const TIMER_A: u32 = 1 << 6;
    /// Timer B has overflowed.
    pub const TIMER_B: u32 = 1 << 7;
    /// Timer C has overflowed.
    pub const TIMER_C: u32 = 1 << 8;
    /// The MIDI output has room.
    pub const MIDI_OUT: u32 = 1 << 9;
    /// One sample has been played.
    pub const SAMPLE: u32 = 1 << 10;
}

/// The samples a second the chip plays at its natural pitch.
pub const SAMPLE_RATE: u32 = 44_100;

/// Holds the ARM in reset, or lets it start at the first word of sound RAM.
pub fn hold_arm(bus: &mut impl Bus, held: bool) {
    let control = bus.read32(ARM_CONTROL);
    bus.write32(ARM_CONTROL, if held { control | ARM_HELD } else { control & !ARM_HELD });
}

/// Sets the master volume, 0 to 15, in stereo.
pub fn set_volume(bus: &mut impl Bus, volume: u8) {
    bus.write32(MASTER, u32::from(volume) & u32::from(MASTER_VOLUME));
}

/// Keys a channel off at once.
pub fn key_off(bus: &mut impl Bus, n: u32) {
    let play = bus.read32(channel(n, ch::PLAY)) as u16;
    bus.write32(channel(n, ch::PLAY), u32::from((play & !ch::KEY_ON) | ch::KEY_EXECUTE));
}

/// The real-time clock: a count of seconds in two 16-bit halves.
pub mod rtc {
    use crate::bus::Bus;

    /// The top 16 bits of the seconds.
    pub const HIGH: u32 = 0x0071_0000;
    /// The low 16 bits of the seconds.
    pub const LOW: u32 = 0x0071_0004;
    /// A one lets the next write to the halves through.
    pub const WRITE_ENABLE: u32 = 0x0071_0008;

    /// The year the count is from: the first second of the first of January.
    pub const EPOCH_YEAR: u32 = 1950;
    /// The seconds from the clock's start to 1970's, where most other clocks start.
    pub const TO_1970: u32 = seconds_at(1970, 1, 1);

    /// The days from the first of January of [`EPOCH_YEAR`] to a date from then to 2099.
    pub const fn days_at(year: u32, month: u32, day: u32) -> u32 {
        const BEFORE: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
        let years = year - EPOCH_YEAR;
        // A leap day for every fourth year gone by, 1952 the first, and this year's once past.
        let leap_days = (years + 1) / 4 + (year.is_multiple_of(4) && month > 2) as u32;
        365 * years + leap_days + BEFORE[(month - 1) as usize] + day - 1
    }

    /// The clock's count at the first second of a date.
    pub const fn seconds_at(year: u32, month: u32, day: u32) -> u32 {
        86_400 * days_at(year, month, day)
    }

    /// The clock's count now: read until two readings agree, as the halves change apart.
    pub fn read(bus: &mut impl Bus) -> u32 {
        let mut last = halves(bus);
        loop {
            let next = halves(bus);
            if next == last {
                return next;
            }
            last = next;
        }
    }

    fn halves(bus: &mut impl Bus) -> u32 {
        ((bus.read32(HIGH) & 0xffff) << 16) | (bus.read32(LOW) & 0xffff)
    }

    /// Sets the clock's count.
    pub fn write(bus: &mut impl Bus, seconds: u32) {
        bus.write32(WRITE_ENABLE, 1);
        bus.write32(LOW, seconds & 0xffff);
        bus.write32(HIGH, seconds >> 16);
        bus.write32(WRITE_ENABLE, 0);
    }
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, FakeBus};
    use crate::repo;

    #[test]
    fn the_chip_and_its_clock_agree_with_the_machine() {
        let platform = repo::PLATFORM;
        assert_eq!(repo::constant(platform, "AICA"), u64::from(CHANNELS));
        assert_eq!(repo::constant(platform, "RTC"), u64::from(rtc::HIGH));
        assert!(platform.contains("0x0071_0004 => (RTC_START"));
        assert_eq!(rtc::LOW, 0x0071_0004);
        // Its registers end inside the machine's block of them, and the clock's inside its own.
        assert!(platform.contains("Block::new(\"aica\", AICA, 0x8000)"));
        assert!(u64::from(ARM_REQUEST_CLEAR) < repo::constant(platform, "AICA") + 0x8000);
        assert!(u64::from(rtc::WRITE_ENABLE) < repo::constant(platform, "AICA_END"));
        // The machine starts the clock on the ninth of September 1999, counted from 1950.
        assert_eq!(repo::constant(platform, "RTC_START"), u64::from(rtc::seconds_at(1999, 9, 9)));
    }

    #[test]
    fn the_clock_counts_days_from_1950() {
        assert_eq!(rtc::days_at(1950, 1, 1), 0);
        assert_eq!(rtc::days_at(1952, 2, 29), 365 * 2 + 31 + 28);
        assert_eq!(rtc::days_at(1952, 3, 1), 365 * 2 + 31 + 29);
        assert_eq!(rtc::days_at(1953, 1, 1), 365 * 3 + 1);
        assert_eq!(rtc::TO_1970, 631_152_000);
        assert_eq!(rtc::seconds_at(2000, 3, 1) - rtc::TO_1970, 951_868_800);
    }

    #[test]
    fn the_clock_is_read_until_it_stands_and_written_behind_its_enable() {
        let mut bus = FakeBus::new();
        bus.set(rtc::HIGH, 0x5d75);
        bus.set(rtc::LOW, 0x9602);
        assert_eq!(rtc::read(&mut bus), 0x5d75_9602);
        assert_eq!(bus.log().len(), 4, "two readings of two halves");
        bus.clear_log();
        rtc::write(&mut bus, 0x1234_5678);
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x0071_0008, 1),
                Access::write32(0x0071_0004, 0x5678),
                Access::write32(0x0071_0000, 0x1234),
                Access::write32(0x0071_0008, 0),
            ]
        );
    }

    #[test]
    fn the_arm_is_held_and_let_go_and_a_channel_keyed_off() {
        let mut bus = FakeBus::new();
        bus.set(ARM_CONTROL, 0x100);
        hold_arm(&mut bus, true);
        assert_eq!(bus.get(ARM_CONTROL), 0x101);
        hold_arm(&mut bus, false);
        assert_eq!(bus.get(ARM_CONTROL), 0x100);
        assert_eq!(channel(63, ch::FILTER_RATE_2), 0x0070_1fc4);
        bus.set(channel(2, ch::PLAY), 0x4201);
        bus.clear_log();
        key_off(&mut bus, 2);
        set_volume(&mut bus, 15);
        assert_eq!(bus.writes().collect::<Vec<_>>(), [Access::write32(0x0070_0100, 0x8201), Access::write32(0x0070_2800, 0xf)]);
    }
}
