//! The I/O processor's side: its memory map, its interrupt controller, DMA channels and
//! counters, and the devices behind it: the sound processor, the disc drive, and the port of
//! the controllers and memory cards.
//!
//! These are the addresses a program of the I/O processor uses. The Emotion Engine reaches that
//! processor's memory at [`crate::map::IOP_RAM`] and nothing else of it; a program there talks
//! to these devices through the modules that run on the I/O processor, over the SIF.
//!
//! Where a register is and what the repository's machine does with it is the machine's; the
//! names are the usual ones.

/// Main memory: 2 MiB from address zero.
pub const RAM: u32 = 0;
/// The bytes of main memory.
pub const RAM_SIZE: u32 = 2 << 20;
/// The SIF's registers, as this side sees them.
pub const SIF: u32 = 0x1d00_0000;
/// The disc drive's registers, a byte each.
pub const CDVD: u32 = 0x1f40_2000;
/// The scratchpad, 1 KiB.
pub const SCRATCHPAD: u32 = 0x1f80_0000;
/// The bit 1 written here interrupts the Emotion Engine.
pub const SBUS_INTERRUPT: u32 = 0x1f80_1450;
/// A byte written here is a character of the processor's own text output.
pub const TTY: u32 = 0x1f80_380c;
/// The port of the controllers and the memory cards.
pub const SIO2: u32 = 0x1f80_8200;
/// The sound processor's registers, sixteen bits each.
pub const SPU2: u32 = 0x1f90_0000;
/// The boot ROM, at the same address as on the Emotion Engine.
pub const ROM: u32 = 0x1fc0_0000;
/// The processor's cycles in a second: an eighth of the Emotion Engine's.
pub const CLOCK: u32 = 36_864_000;

/// The interrupt controller.
pub mod intc {
    /// The lines that asked: a zero written takes a line back.
    pub const I_STAT: u32 = 0x1f80_1070;
    /// The lines that interrupt the processor.
    pub const I_MASK: u32 = 0x1f80_1074;
    /// The master switch in bit 0. Reading it turns it off, which is how a program takes a lock.
    pub const I_CTRL: u32 = 0x1f80_1078;

    /// The start of the vertical blank.
    pub const VBLANK_START: u32 = 1 << 0;
    /// The Emotion Engine.
    pub const SBUS: u32 = 1 << 1;
    /// The disc drive.
    pub const CDVD: u32 = 1 << 2;
    /// A DMA channel.
    pub const DMA: u32 = 1 << 3;
    /// The sound processor.
    pub const SPU2: u32 = 1 << 9;
    /// The end of the vertical blank.
    pub const VBLANK_END: u32 = 1 << 11;
    /// The port of the controllers and the memory cards.
    pub const SIO2: u32 = 1 << 17;
    /// The USB ports.
    pub const USB: u32 = 1 << 22;
    /// The six counters' lines.
    pub const COUNTERS: [u32; 6] = [1 << 4, 1 << 5, 1 << 6, 1 << 14, 1 << 15, 1 << 16];
}

/// The DMA controller: thirteen channels in two banks.
pub mod dma {
    /// The channel of the disc drive.
    pub const CDVD: u32 = 3;
    /// The channel of the sound processor's first core.
    pub const SPU2_CORE0: u32 = 4;
    /// The channel of the sound processor's second core.
    pub const SPU2_CORE1: u32 = 7;
    /// The channel that sends to the Emotion Engine.
    pub const SIF0: u32 = 9;
    /// The channel that receives from the Emotion Engine.
    pub const SIF1: u32 = 10;
    /// The channel that sends to the controllers' port.
    pub const SIO2_IN: u32 = 11;
    /// The channel that receives from the controllers' port.
    pub const SIO2_OUT: u32 = 12;
    /// How many channels there are.
    pub const CHANNELS: u32 = 13;

    /// The address in memory, from a channel's base.
    pub const MADR: u32 = 0x0;
    /// The block size in words in the low half and the blocks in the high half, from a
    /// channel's base.
    pub const BCR: u32 = 0x4;
    /// The control register, from a channel's base.
    pub const CHCR: u32 = 0x8;
    /// The address of the next tag, from a channel's base.
    pub const TADR: u32 = 0xc;

    /// The bit of a control register that says the channel moves from memory to its device.
    pub const CHCR_FROM_MEMORY: u32 = 1 << 0;
    /// The bit of a control register that says the channel runs.
    pub const CHCR_START: u32 = 1 << 24;

    /// The first bank's priorities. Unchecked.
    pub const DPCR: u32 = 0x1f80_10f0;
    /// The first bank's interrupts: a channel's enable from bit 16, its mark from bit 24 (a one
    /// written clears it), the switch for all of them in bit 23 and whether any asked in bit 31.
    pub const DICR: u32 = 0x1f80_10f4;
    /// The second bank's priorities. Unchecked.
    pub const DPCR2: u32 = 0x1f80_1570;
    /// The second bank's interrupts, as [`DICR`] for the channels from the eighth on.
    pub const DICR2: u32 = 0x1f80_1574;

    /// The address of channel `n`'s first register.
    pub const fn base(n: u32) -> u32 {
        if n < 7 { 0x1f80_1080 + 0x10 * n } else { 0x1f80_1500 + 0x10 * (n - 7) }
    }
}

/// The six counters: three of sixteen bits and three of thirty-two.
pub mod counter {
    /// The count, from a counter's base.
    pub const COUNT: u32 = 0x0;
    /// The mode, from a counter's base.
    pub const MODE: u32 = 0x4;
    /// The target, from a counter's base.
    pub const TARGET: u32 = 0x8;

    /// The count goes back to zero at the target.
    pub const MODE_ZERO_AT_TARGET: u32 = 1 << 3;
    /// Reaching the target interrupts.
    pub const MODE_TARGET_INTERRUPT: u32 = 1 << 4;
    /// An overflow interrupts.
    pub const MODE_OVERFLOW_INTERRUPT: u32 = 1 << 5;
    /// The counter interrupts every time; clear, once.
    pub const MODE_REPEAT: u32 = 1 << 6;
    /// The interrupt's flag turns over at each interrupt; clear, it falls and stays.
    pub const MODE_TOGGLE: u32 = 1 << 7;
    /// The second and the fourth counter count the lines of the picture.
    pub const MODE_OTHER_SOURCE: u32 = 1 << 8;
    /// The third counter's eighth of the clock.
    pub const MODE_EIGHTH: u32 = 1 << 9;
    /// The interrupt's flag.
    pub const MODE_INTERRUPT_FLAG: u32 = 1 << 10;
    /// The target was reached; cleared when the mode is read.
    pub const MODE_REACHED: u32 = 1 << 11;
    /// The count overflowed; cleared when the mode is read.
    pub const MODE_OVERFLOWED: u32 = 1 << 12;
    /// Where the last two counters' divider is, two bits: the clock, an eighth, a sixteenth and
    /// a 256th of it.
    pub const MODE_DIVIDER_SHIFT: u32 = 13;

    /// The address of counter `n`'s first register.
    pub const fn base(n: u32) -> u32 {
        if n < 3 { 0x1f80_1100 + 0x10 * n } else { 0x1f80_1480 + 0x10 * (n - 3) }
    }
}

/// The sound processor: two cores of twenty-four voices over two megabytes of sound memory, at
/// 48000 samples a second. Offsets are from [`super::SPU2`]; the second core's are `0x400`
/// after the first's, but for the last block of each, which are `0x28` apart.
pub mod spu2 {
    /// Samples a second.
    pub const RATE: u32 = 48_000;
    /// The voices of a core.
    pub const VOICES: u32 = 24;
    /// From one core's registers to the other's.
    pub const CORE: u32 = 0x400;

    /// A voice's registers are sixteen bytes, from the core's start: the two volumes, the
    /// pitch, the two envelope registers, the envelope's level now and the two volumes now.
    pub const VOICE_SIZE: u32 = 0x10;
    /// A voice's left volume, from its registers' start.
    pub const VOICE_VOLUME_LEFT: u32 = 0x0;
    /// A voice's right volume.
    pub const VOICE_VOLUME_RIGHT: u32 = 0x2;
    /// A voice's pitch: `0x1000` plays a sample a sample.
    pub const VOICE_PITCH: u32 = 0x4;
    /// The first envelope register.
    pub const VOICE_ADSR1: u32 = 0x6;
    /// The second envelope register.
    pub const VOICE_ADSR2: u32 = 0x8;
    /// The envelope's level now.
    pub const VOICE_ENVELOPE: u32 = 0xa;

    /// Which voices' pitch the voice before modulates: 24 bits in two registers, as all the
    /// switches of voices are.
    pub const PITCH_MODULATION: u32 = 0x180;
    /// Which voices play noise.
    pub const NOISE: u32 = 0x184;
    /// Which voices are heard left.
    pub const MIX_LEFT: u32 = 0x188;
    /// Which voices go to the reverb left.
    pub const MIX_REVERB_LEFT: u32 = 0x18c;
    /// Which voices are heard right.
    pub const MIX_RIGHT: u32 = 0x190;
    /// Which voices go to the reverb right.
    pub const MIX_REVERB_RIGHT: u32 = 0x194;
    /// What else is mixed in and sent on.
    pub const MIX: u32 = 0x198;
    /// The core's control.
    pub const CONTROL: u32 = 0x19a;
    /// The address in sound memory that interrupts when it is reached, in two registers with the
    /// high half first, as every address here.
    pub const IRQ_ADDRESS: u32 = 0x19c;
    /// Starts voices.
    pub const KEY_ON: u32 = 0x1a0;
    /// Releases voices.
    pub const KEY_OFF: u32 = 0x1a4;
    /// Where the next word written through the port goes.
    pub const TRANSFER_ADDRESS: u32 = 0x1a8;
    /// A word written here goes to sound memory at the transfer address, which moves on.
    pub const TRANSFER_PORT: u32 = 0x1ac;
    /// The switch of the input the DMA channel keeps full.
    pub const STREAMING: u32 = 0x1b0;
    /// A voice's addresses are twelve bytes from here: where its sound starts, where it
    /// repeats from and where it is now.
    pub const VOICE_ADDRESSES: u32 = 0x1c0;
    /// The bytes of a voice's addresses.
    pub const VOICE_ADDRESSES_SIZE: u32 = 12;
    /// Where the reverb's work area starts.
    pub const REVERB_START: u32 = 0x2e0;
    /// Where the reverb's work area ends.
    pub const REVERB_END: u32 = 0x33c;
    /// Which voices reached the end of their sound.
    pub const ENDED: u32 = 0x340;
    /// The core's status.
    pub const STATUS: u32 = 0x344;

    /// The last block of the first core's registers: the volumes of the mix.
    pub const VOLUMES: u32 = 0x760;
    /// From one core's last block to the other's.
    pub const VOLUMES_CORE: u32 = 0x28;
    /// The main volume, left and right, from a core's last block.
    pub const MAIN_VOLUME: u32 = 0x0;
    /// The reverb's volume, left and right.
    pub const REVERB_VOLUME: u32 = 0x4;
    /// The volume of the other core's sound, left and right.
    pub const CORE_VOLUME: u32 = 0x8;
    /// The volume of the input, left and right.
    pub const INPUT_VOLUME: u32 = 0xc;
    /// The main volume now, left and right.
    pub const MAIN_VOLUME_NOW: u32 = 0x10;
    /// Which core interrupted: bit 2 the first, bit 3 the second.
    pub const INTERRUPTED: u32 = 0x7c2;

    /// The bit of a core's control that lets its address interrupt.
    pub const CONTROL_IRQ: u16 = 0x40;
    /// The two bits of a core's control that say how sound memory is moved: zero not at all,
    /// otherwise by the port or by DMA, out or in.
    pub const CONTROL_TRANSFER: u16 = 0x30;
    /// The bit of a core's status that says a transfer may start.
    pub const STATUS_READY: u16 = 0x80;
    /// The bit of a core's status that says one runs.
    pub const STATUS_MOVING: u16 = 0x400;

    /// The offset of the register at `register` of `core`, for the registers before
    /// [`VOLUMES`].
    pub const fn core(core: u32, register: u32) -> u32 {
        core * CORE + register
    }

    /// The offset of the register `register` of `voice` of `core`.
    pub const fn voice(core: u32, voice: u32, register: u32) -> u32 {
        core * CORE + voice * VOICE_SIZE + register
    }

    /// The offset of the volume register at `register` of `core`'s last block.
    pub const fn volume(core: u32, register: u32) -> u32 {
        VOLUMES + core * VOLUMES_CORE + register
    }
}

/// The disc drive. It takes two kinds of command: those that move the disc, with their
/// parameters written first, and those of its controller, which answer with bytes.
pub mod cdvd {
    /// Written: starts a command of the drive with the parameters given. Read: the last one.
    pub const COMMAND: u32 = 0x04;
    /// Read: whether the drive is ready. Written: a parameter of the next command.
    pub const READY: u32 = 0x05;
    /// The last command's error; reading it clears it.
    pub const ERROR: u32 = 0x06;
    /// Written while the drive works: breaks it off.
    pub const BREAK: u32 = 0x07;
    /// The interrupt's reasons: a one written takes one back.
    pub const INTERRUPT: u32 = 0x08;
    /// What the drive is doing.
    pub const STATUS: u32 = 0x0a;
    /// The kind of disc.
    pub const DISC: u32 = 0x0f;
    /// Written: starts a command of the controller with the parameters given. Read: the last one.
    pub const CONTROL_COMMAND: u32 = 0x16;
    /// Read: bit 6 says the answer has no more bytes. Written: a parameter of the next command.
    pub const CONTROL_STATUS: u32 = 0x17;
    /// The next byte of the controller's answer.
    pub const CONTROL_ANSWER: u32 = 0x18;

    /// [`READY`]: the drive is ready for a command.
    pub const READY_FOR_COMMAND: u8 = 0x40;
    /// [`READY`]: the drive is at work.
    pub const READY_BUSY: u8 = 0x80;
    /// [`CONTROL_STATUS`]: the answer has no more bytes.
    pub const CONTROL_EMPTY: u8 = 0x40;

    /// [`STATUS`]: the disc stands still.
    pub const STATUS_STOPPED: u8 = 0x00;
    /// [`STATUS`]: the drive reads.
    pub const STATUS_READING: u8 = 0x06;
    /// [`STATUS`]: the disc turns and nothing is read.
    pub const STATUS_PAUSED: u8 = 0x0a;
    /// [`STATUS`]: the head moves.
    pub const STATUS_SEEKING: u8 = 0x12;

    /// [`DISC`]: no disc.
    pub const DISC_NONE: u8 = 0x00;
    /// [`DISC`]: a CD of the first console.
    pub const DISC_PS1_CD: u8 = 0x10;
    /// [`DISC`]: a CD of this console.
    pub const DISC_PS2_CD: u8 = 0x12;
    /// [`DISC`]: a DVD of this console.
    pub const DISC_PS2_DVD: u8 = 0x14;
    /// [`DISC`]: a DVD of video.
    pub const DISC_DVD_VIDEO: u8 = 0xfe;

    /// [`ERROR`]: the command was broken off.
    pub const ERROR_BROKEN_OFF: u8 = 0x01;
    /// [`ERROR`]: there is no disc.
    pub const ERROR_NO_DISC: u8 = 0x12;
    /// [`ERROR`]: the drive is at work.
    pub const ERROR_AT_WORK: u8 = 0x13;
    /// [`ERROR`]: the disc is not of the kind the command is for.
    pub const ERROR_OTHER_DISC: u8 = 0x14;
    /// [`ERROR`]: the command or its parameters are wrong.
    pub const ERROR_ASKED_WRONG: u8 = 0x22;
    /// [`ERROR`]: the sector is past the disc's end.
    pub const ERROR_PAST_THE_END: u8 = 0x32;
}

/// The port of the controllers and the memory cards. A program queues commands, each a run of
/// bytes to one of the sockets with as many coming back, writes the bytes, starts the queue and
/// reads the answers.
pub mod sio2 {
    /// The queue: sixteen words from here, each a command's socket and, from bit 8, its length
    /// in nine bits; a zero ends the queue.
    pub const QUEUE: u32 = 0x1f80_8200;
    /// The commands of the queue.
    pub const QUEUE_LEN: u32 = 16;
    /// A byte written here is sent.
    pub const DATA_IN: u32 = 0x1f80_8260;
    /// A byte read here is the next one that came back; `0xff` when there is none.
    pub const DATA_OUT: u32 = 0x1f80_8264;
    /// The control: bit 0 starts the queue, bits 2 and 3 without it empty both directions.
    pub const CONTROL: u32 = 0x1f80_8268;
    /// What came of the queue.
    pub const STATUS: u32 = 0x1f80_826c;
    /// [`STATUS`] of a queue some device answered.
    pub const STATUS_ANSWERED: u32 = 0x1100;
    /// [`STATUS`] of a queue nothing answered.
    pub const STATUS_NOBODY: u32 = 0x1_d100;

    /// The bit of [`CONTROL`] that starts the queue.
    pub const CONTROL_START: u32 = 1 << 0;
    /// The bits of [`CONTROL`] that empty the port.
    pub const CONTROL_RESET: u32 = 0xc;

    /// The first byte sent to a memory card, as a controller's is [`pad::ADDRESS`].
    pub const CARD_ADDRESS: u8 = 0x81;

    /// An entry of the queue: `length` bytes to `socket`, the first or the second.
    pub const fn command(socket: u32, length: u32) -> u32 {
        socket & 1 | (length & 0x1ff) << 8
    }

    /// The commands of a controller, the second byte sent after its address `0x01`. A controller
    /// outside its settings answers only the poll and the way into the settings.
    pub mod pad {
        /// The address byte of a controller.
        pub const ADDRESS: u8 = 0x01;
        /// Which buttons have a pressure.
        pub const QUERY_PRESSURES: u8 = 0x40;
        /// Which of them are reported.
        pub const QUERY_REPORTED: u8 = 0x41;
        /// The buttons and the sticks.
        pub const POLL: u8 = 0x42;
        /// Into the settings (a fourth byte of one) or out of them.
        pub const CONFIGURE: u8 = 0x43;
        /// Sticks on or off.
        pub const SET_ANALOG: u8 = 0x44;
        /// The controller's model and whether its sticks are on.
        pub const QUERY_MODEL: u8 = 0x45;
        /// Which motors the six bytes of a poll drive.
        pub const SET_MOTORS: u8 = 0x4d;
        /// Which pressures a poll reports.
        pub const SET_PRESSURES: u8 = 0x4f;

        /// The second byte of an answer from a controller with buttons alone.
        pub const KIND_DIGITAL: u8 = 0x41;
        /// From one with its sticks on.
        pub const KIND_ANALOG: u8 = 0x73;
        /// From one with its sticks on and pressures reported.
        pub const KIND_PRESSURES: u8 = 0x79;
        /// From one in its settings.
        pub const KIND_CONFIGURING: u8 = 0xf3;
        /// The third byte of every answer.
        pub const ANSWER_MARK: u8 = 0x5a;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_banks_of_channels_and_counters_are_where_the_machine_has_them() {
        assert_eq!(dma::base(dma::SPU2_CORE0) + dma::CHCR, 0x1f80_10c8);
        assert_eq!(dma::base(dma::SIF0) + dma::CHCR, 0x1f80_1528);
        assert_eq!(dma::base(dma::SIF1) + dma::CHCR, 0x1f80_1538);
        assert_eq!(dma::base(dma::SIO2_OUT) + dma::BCR, 0x1f80_1554);
        assert_eq!(counter::base(2) + counter::TARGET, 0x1f80_1128);
        assert_eq!(counter::base(5) + counter::MODE, 0x1f80_14a4);
    }

    #[test]
    fn the_sound_processors_registers_are_a_core_apart() {
        assert_eq!(spu2::core(1, spu2::KEY_ON), 0x5a0);
        assert_eq!(spu2::voice(1, 2, spu2::VOICE_PITCH), 0x424);
        assert_eq!(spu2::volume(1, spu2::MAIN_VOLUME_NOW), 0x798);
        assert_eq!(SPU2 + spu2::INTERRUPTED, 0x1f90_07c2);
    }

    #[test]
    fn a_queued_command_is_its_socket_and_its_length() {
        assert_eq!(sio2::command(1, 5), 0x501);
        assert_eq!(sio2::command(0, 0x1ff), 0x1_ff00);
    }
}
