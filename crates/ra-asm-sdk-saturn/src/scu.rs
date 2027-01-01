//! The system control unit: the console's interrupts, its three levels of DMA, two timers that
//! count lines and dots, and the ports of its DSP. Every register is 32 bits.

use crate::bus::Bus;
use crate::map::SCU;

/// Level 0's DMA: the address read. The registers of levels 1 and 2 are [`DMA_LEVEL`] and twice
/// that above level 0's.
pub const D0R: u32 = SCU;
/// Level 0's DMA: the address written.
pub const D0W: u32 = SCU + 0x04;
/// Level 0's DMA: the count of bytes.
pub const D0C: u32 = SCU + 0x08;
/// Level 0's DMA: what is added to each address after a transfer.
pub const D0AD: u32 = SCU + 0x0c;
/// Level 0's DMA: the enable.
pub const D0EN: u32 = SCU + 0x10;
/// Level 0's DMA: the mode, the address updates and what starts it.
pub const D0MD: u32 = SCU + 0x14;
/// From a DMA register of one level to the same of the next.
pub const DMA_LEVEL: u32 = 0x20;
/// Stops every DMA.
pub const DSTP: u32 = SCU + 0x60;
/// The DMA's status.
pub const DSTA: u32 = SCU + 0x7c;
/// The DSP's program control port.
pub const PPAF: u32 = SCU + 0x80;
/// The DSP's program data port: a write puts a word of program at the program counter.
pub const PPD: u32 = SCU + 0x84;
/// The DSP's data address port.
pub const PDA: u32 = SCU + 0x88;
/// The DSP's data port: a read or a write of the word the address port names.
pub const PDD: u32 = SCU + 0x8c;
/// Timer 0's compare value: a line.
pub const T0C: u32 = SCU + 0x90;
/// Timer 1's set value: a count of dots from the start of a line.
pub const T1S: u32 = SCU + 0x94;
/// The timers' mode.
pub const T1MD: u32 = SCU + 0x98;
/// The interrupt mask: a set bit holds its interrupt back.
pub const IMS: u32 = SCU + 0xa0;
/// The interrupt status: a set bit is an interrupt that waits. A write of zero to a bit clears
/// it.
pub const IST: u32 = SCU + 0xa4;
/// The acknowledge of the cartridge bus's interrupts.
pub const AIACK: u32 = SCU + 0xa8;
/// The cartridge bus's settings for its first two areas.
pub const ASR0: u32 = SCU + 0xb0;
/// The cartridge bus's settings for its other areas.
pub const ASR1: u32 = SCU + 0xb4;
/// The cartridge bus's refresh.
pub const AREF: u32 = SCU + 0xb8;
/// Whether the work RAM's second megabyte is selected.
pub const RSEL: u32 = SCU + 0xc4;
/// The unit's version.
pub const VER: u32 = SCU + 0xc8;

/// The bits of the interrupt mask and status, one an interrupt.
pub mod interrupt {
    /// The vertical blank begins.
    pub const VBLANK_IN: u32 = 1 << 0;
    /// The vertical blank ends.
    pub const VBLANK_OUT: u32 = 1 << 1;
    /// The horizontal blank begins.
    pub const HBLANK_IN: u32 = 1 << 2;
    /// Timer 0.
    pub const TIMER0: u32 = 1 << 3;
    /// Timer 1.
    pub const TIMER1: u32 = 1 << 4;
    /// The DSP ended its program.
    pub const DSP_END: u32 = 1 << 5;
    /// The sound chip asks.
    pub const SOUND: u32 = 1 << 6;
    /// The system manager answered.
    pub const SMPC: u32 = 1 << 7;
    /// A controller port.
    pub const PAD: u32 = 1 << 8;
    /// Level 2's DMA ended.
    pub const DMA2_END: u32 = 1 << 9;
    /// Level 1's DMA ended.
    pub const DMA1_END: u32 = 1 << 10;
    /// Level 0's DMA ended.
    pub const DMA0_END: u32 = 1 << 11;
    /// A DMA was not allowed.
    pub const DMA_ILLEGAL: u32 = 1 << 12;
    /// The first video chip drew its last command.
    pub const SPRITE_END: u32 = 1 << 13;
    /// Every interrupt of the console itself: the low fourteen bits.
    pub const ALL: u32 = 0x3fff;

    /// The vector number of the interrupt of bit `bit`, 0 to 13.
    pub const fn vector(bit: u32) -> u32 {
        0x40 + bit
    }

    /// The level of the interrupt of bit `bit`, 0 to 13: it is taken when the processor's mask
    /// is lower.
    pub const fn level(bit: u32) -> u32 {
        const LEVELS: [u32; 14] = [15, 14, 13, 12, 11, 10, 9, 8, 8, 6, 6, 5, 3, 2];
        LEVELS[bit as usize]
    }
}

/// What starts a DMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// The start of a vertical blank.
    VblankIn = 0,
    /// The end of a vertical blank.
    VblankOut = 1,
    /// The start of a horizontal blank.
    HblankIn = 2,
    /// Timer 0.
    Timer0 = 3,
    /// Timer 1.
    Timer1 = 4,
    /// The sound chip's request.
    Sound = 5,
    /// The first video chip's last command.
    SpriteEnd = 6,
    /// The write of the enable register's start bit.
    Now = 7,
}

/// The enable register: the level may run.
pub const DEN_ENABLE: u32 = 1 << 8;
/// The enable register: the level starts now, when that is what starts it.
pub const DEN_GO: u32 = 1 << 0;
/// The add register: the address read goes up by four after each transfer.
pub const DAD_READ: u32 = 1 << 8;
/// The mode: the addresses come from a table in memory.
pub const DMD_INDIRECT: u32 = 1 << 24;
/// The mode: the address read is kept as it is after the DMA.
pub const DMD_KEEP_READ: u32 = 1 << 16;
/// The mode: the address written is kept as it is after the DMA.
pub const DMD_KEEP_WRITE: u32 = 1 << 8;
/// The status: level 0 runs.
pub const DSTA_LEVEL0: u32 = 1 << 4;
/// The status: level 1 runs.
pub const DSTA_LEVEL1: u32 = 1 << 8;
/// The status: level 2 runs.
pub const DSTA_LEVEL2: u32 = 1 << 12;

/// One direct DMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dma {
    /// The level, 0 to 2. Level 0 moves up to a megabyte, the others up to 4 KiB.
    pub level: u32,
    /// The address read.
    pub source: u32,
    /// The address written.
    pub destination: u32,
    /// The bytes to move.
    pub bytes: u32,
    /// Whether the address read goes up.
    pub source_up: bool,
    /// What the address written goes up by: a power of two from 2 to 128, or 0 to stay. The
    /// video and sound chips' buses take 2; memory takes 4.
    pub destination_step: u32,
    /// What starts it.
    pub start: Start,
}

impl Dma {
    /// The add register.
    pub const fn add(&self) -> u32 {
        let write = if self.destination_step < 2 { 0 } else { self.destination_step.trailing_zeros() & 7 };
        (if self.source_up { DAD_READ } else { 0 }) | write
    }

    /// The count register: the bytes, within what the level can move.
    pub const fn count(&self) -> u32 {
        self.bytes & if self.level == 0 { 0x000f_ffff } else { 0x0fff }
    }
}

/// Sets a DMA up and enables it; one started by [`Start::Now`] runs at once.
pub fn dma(bus: &mut impl Bus, dma: &Dma) {
    let at = dma.level.min(2) * DMA_LEVEL;
    bus.write32(D0EN + at, 0);
    bus.write32(D0R + at, dma.source);
    bus.write32(D0W + at, dma.destination);
    bus.write32(D0C + at, dma.count());
    bus.write32(D0AD + at, dma.add());
    bus.write32(D0MD + at, dma.start as u32);
    bus.write32(D0EN + at, DEN_ENABLE | if matches!(dma.start, Start::Now) { DEN_GO } else { 0 });
}

/// Whether the DMA of `level` runs.
pub fn dma_running(bus: &mut impl Bus, level: u32) -> bool {
    bus.read32(DSTA) & [DSTA_LEVEL0, DSTA_LEVEL1, DSTA_LEVEL2][level.min(2) as usize] != 0
}

/// Holds back the interrupts of `mask`'s set bits and lets the others through.
pub fn set_mask(bus: &mut impl Bus, mask: u32) {
    bus.write32(IMS, mask);
}

/// The interrupts that wait.
pub fn pending(bus: &mut impl Bus) -> u32 {
    bus.read32(IST)
}

/// Clears the waiting interrupts of `bits`.
pub fn acknowledge(bus: &mut impl Bus, bits: u32) {
    bus.write32(IST, !bits);
}

/// The timers' mode: the timers run.
pub const T1MD_ENABLE: u32 = 1 << 0;
/// The timers' mode: timer 1 interrupts only on the line timer 0 matches, not on every line.
pub const T1MD_ON_TIMER0_LINE: u32 = 1 << 8;

/// Sets timer 0 to interrupt at `line` and timer 1 at `dot` of every line, and starts both.
pub fn start_timers(bus: &mut impl Bus, line: u32, dot: u32) {
    bus.write32(T0C, line & 0x3ff);
    bus.write32(T1S, dot & 0x1ff);
    bus.write32(T1MD, T1MD_ENABLE);
}

/// The DSP's ports. The DSP runs a program of up to 256 words of 32 bits, and has four pages
/// of 64 words of data.
pub mod dsp {
    use super::{PDA, PDD, PPAF, PPD};
    use crate::bus::Bus;

    /// The control port: the program runs. Cleared when the program ends.
    pub const PPAF_EXECUTE: u32 = 1 << 16;
    /// The control port: the low eight bits of this write are loaded into the program counter.
    pub const PPAF_LOAD: u32 = 1 << 15;
    /// The control port: the program ended, by its end instruction.
    pub const PPAF_ENDED: u32 = 1 << 18;
    /// The control port: the mask of the program counter.
    pub const PPAF_COUNTER: u32 = 0xff;

    /// Stops the DSP and loads `program` from its word 0 on.
    pub fn load(bus: &mut impl Bus, program: &[u32]) {
        bus.write32(PPAF, 0);
        bus.write32(PPAF, PPAF_LOAD);
        for word in program.iter().take(256) {
            bus.write32(PPD, *word);
        }
    }

    /// Runs the program from word `counter`.
    pub fn run(bus: &mut impl Bus, counter: u32) {
        bus.write32(PPAF, PPAF_LOAD | (counter & PPAF_COUNTER));
        bus.write32(PPAF, PPAF_EXECUTE);
    }

    /// Whether the program still runs.
    pub fn running(bus: &mut impl Bus) -> bool {
        bus.read32(PPAF) & PPAF_EXECUTE != 0
    }

    /// The address port's value for word `word`, 0 to 63, of data page `page`, 0 to 3.
    pub const fn data_address(page: u32, word: u32) -> u32 {
        (page & 3) << 6 | (word & 63)
    }

    /// Writes `words` to the DSP's data from `address` on.
    pub fn write_data(bus: &mut impl Bus, address: u32, words: &[u32]) {
        bus.write32(PDA, address & 0xff);
        for word in words {
            bus.write32(PDD, *word);
        }
    }

    /// Reads the DSP's data from `address` on into `words`.
    pub fn read_data(bus: &mut impl Bus, address: u32, words: &mut [u32]) {
        bus.write32(PDA, address & 0xff);
        for word in words {
            *word = bus.read32(PDD);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, w32};

    #[test]
    fn the_interrupts_have_their_vectors_and_levels() {
        assert_eq!(interrupt::vector(0), 0x40);
        assert_eq!(interrupt::vector(interrupt::SPRITE_END.trailing_zeros()), 0x4d);
        assert_eq!(interrupt::level(0), 15);
        assert_eq!(interrupt::level(interrupt::SMPC.trailing_zeros()), 8);
        assert_eq!(interrupt::level(13), 2);
        assert_eq!(interrupt::ALL, (interrupt::SPRITE_END << 1) - 1);
    }

    #[test]
    fn a_direct_dma_writes_its_six_registers_and_starts() {
        let mut bus = Fake::new();
        let copy = Dma {
            level: 1,
            source: 0x0600_2000,
            destination: 0x05e0_0000,
            bytes: 0x800,
            source_up: true,
            destination_step: 2,
            start: Start::Now,
        };
        assert_eq!((copy.add(), copy.count()), (0x101, 0x800));
        dma(&mut bus, &copy);
        assert!(bus.wrote(&[
            w32(0x05fe_0030, 0),
            w32(0x05fe_0020, 0x0600_2000),
            w32(0x05fe_0024, 0x05e0_0000),
            w32(0x05fe_0028, 0x800),
            w32(0x05fe_002c, 0x101),
            w32(0x05fe_0034, 7),
            w32(0x05fe_0030, 0x101),
        ]));
        let waiting = Dma { level: 0, bytes: 0x12_3456, destination_step: 0, source_up: false, start: Start::VblankIn, ..copy };
        assert_eq!((waiting.add(), waiting.count()), (0, 0x2_3456));
        bus.clear_log();
        dma(&mut bus, &waiting);
        assert_eq!(bus.writes()[5..], [w32(0x05fe_0014, 0), w32(0x05fe_0010, 0x100)]);
        assert!(!dma_running(&mut bus, 1));
        bus.set32(DSTA, 0x100);
        assert!(dma_running(&mut bus, 1));
        assert!(!dma_running(&mut bus, 0));
    }

    #[test]
    fn the_mask_the_status_and_the_timers() {
        let mut bus = Fake::new();
        set_mask(&mut bus, interrupt::ALL & !interrupt::VBLANK_IN);
        bus.set32(IST, 0x81);
        assert_eq!(pending(&mut bus), 0x81);
        acknowledge(&mut bus, interrupt::VBLANK_IN);
        start_timers(&mut bus, 100, 0x40);
        assert!(bus.wrote(&[
            w32(0x05fe_00a0, 0x3ffe),
            w32(0x05fe_00a4, 0xffff_fffe),
            w32(0x05fe_0090, 100),
            w32(0x05fe_0094, 0x40),
            w32(0x05fe_0098, 1),
        ]));
    }

    #[test]
    fn the_dsp_is_loaded_run_and_its_data_reached_through_the_ports() {
        let mut bus = Fake::new();
        dsp::load(&mut bus, &[0x0000_0001, 0xf800_0000]);
        dsp::run(&mut bus, 0);
        assert!(bus.wrote(&[
            w32(0x05fe_0080, 0),
            w32(0x05fe_0080, 0x8000),
            w32(0x05fe_0084, 1),
            w32(0x05fe_0084, 0xf800_0000),
            w32(0x05fe_0080, 0x8000),
            w32(0x05fe_0080, 0x1_0000),
        ]));
        assert!(dsp::running(&mut bus));
        bus.clear_log();
        assert_eq!(dsp::data_address(2, 5), 0x85);
        dsp::write_data(&mut bus, 0x85, &[7, 8]);
        assert!(bus.wrote(&[w32(0x05fe_0088, 0x85), w32(0x05fe_008c, 7), w32(0x05fe_008c, 8)]));
        let mut back = [0; 2];
        bus.reply(PDD, 11);
        bus.reply(PDD, 12);
        dsp::read_data(&mut bus, 0, &mut back);
        assert_eq!(back, [11, 12]);
    }
}
