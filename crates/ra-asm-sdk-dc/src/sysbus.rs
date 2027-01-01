//! The system bus controller of Holly: the registers every device's interrupt comes through,
//! and the DMA from main RAM into the tile accelerator.
//!
//! A device raises a line in one of three status registers: the normal one (the video chip, the
//! ends of the DMA transfers), the external one (the drive, the sound chip, the expansion
//! devices) and the error one. Three sets of masks say which lines interrupt the processor, at
//! level 2, 4 or 6. A line of the normal and error registers is put down by writing a one to it;
//! an external line goes down at the device.

use crate::bus::Bus;

/// The DMA into the tile accelerator: the address it writes to.
pub const C2DSTAT: u32 = 0x005f_6800;
/// The DMA into the tile accelerator: the bytes left.
pub const C2DLEN: u32 = 0x005f_6804;
/// The DMA into the tile accelerator: a one starts it, and stays while it runs.
pub const C2DST: u32 = 0x005f_6808;
/// The sort DMA: the address of its table of links.
pub const SDSTAW: u32 = 0x005f_6810;
/// The sort DMA: the base its links are from.
pub const SDBAAW: u32 = 0x005f_6814;
/// The sort DMA: whether a link is 16 or 32 bits.
pub const SDWLT: u32 = 0x005f_6818;
/// The sort DMA: whether a link counts bytes or 32-byte units.
pub const SDLAS: u32 = 0x005f_681c;
/// The sort DMA: a one starts it.
pub const SDST: u32 = 0x005f_6820;
/// Which view of video RAM the first direct texture path writes: 0 the split one, 1 end to end.
pub const LMMODE0: u32 = 0x005f_6884;
/// Which view of video RAM the second direct texture path writes.
pub const LMMODE1: u32 = 0x005f_6888;
/// The state of the tile accelerator's input FIFO.
pub const FFST: u32 = 0x005f_688c;
/// The revision of the system bus.
pub const SBREV: u32 = 0x005f_689c;

/// The status of the normal interrupts; a one written puts a line down.
pub const ISTNRM: u32 = 0x005f_6900;
/// The status of the external interrupts; read only.
pub const ISTEXT: u32 = 0x005f_6904;
/// The status of the error interrupts; a one written puts a line down.
pub const ISTERR: u32 = 0x005f_6908;
/// The mask of the normal lines that interrupt at level 2.
pub const IML2NRM: u32 = 0x005f_6910;
/// The mask of the external lines that interrupt at level 2.
pub const IML2EXT: u32 = 0x005f_6914;
/// The mask of the error lines that interrupt at level 2.
pub const IML2ERR: u32 = 0x005f_6918;
/// The mask of the normal lines that interrupt at level 4.
pub const IML4NRM: u32 = 0x005f_6920;
/// The mask of the external lines that interrupt at level 4.
pub const IML4EXT: u32 = 0x005f_6924;
/// The mask of the error lines that interrupt at level 4.
pub const IML4ERR: u32 = 0x005f_6928;
/// The mask of the normal lines that interrupt at level 6.
pub const IML6NRM: u32 = 0x005f_6930;
/// The mask of the external lines that interrupt at level 6.
pub const IML6EXT: u32 = 0x005f_6934;
/// The mask of the error lines that interrupt at level 6.
pub const IML6ERR: u32 = 0x005f_6938;
/// The normal lines that start the DMA into the video chip.
pub const PDTNRM: u32 = 0x005f_6940;
/// The external lines that start the DMA into the video chip.
pub const PDTEXT: u32 = 0x005f_6944;
/// The normal lines that start a DMA of the G2 bus.
pub const G2DTNRM: u32 = 0x005f_6950;
/// The external lines that start a DMA of the G2 bus.
pub const G2DTEXT: u32 = 0x005f_6954;

/// The lines of the normal status register.
pub mod normal {
    /// The renderer has written the picture out.
    pub const RENDER_DONE_VIDEO: u32 = 1 << 0;
    /// The renderer's depth stage has ended.
    pub const RENDER_DONE_ISP: u32 = 1 << 1;
    /// The renderer's texture and shading stage has ended.
    pub const RENDER_DONE_TSP: u32 = 1 << 2;
    /// The three lines of a render's end together.
    pub const RENDER_DONE: u32 = RENDER_DONE_VIDEO | RENDER_DONE_ISP | RENDER_DONE_TSP;
    /// The beam has reached the line the blank's interrupt is set at.
    pub const VBLANK_IN: u32 = 1 << 3;
    /// The beam has left the blank.
    pub const VBLANK_OUT: u32 = 1 << 4;
    /// The beam has reached the end of a line.
    pub const HBLANK_IN: u32 = 1 << 5;
    /// The YUV converter has ended.
    pub const YUV_DONE: u32 = 1 << 6;
    /// The tile accelerator has taken the whole opaque list.
    pub const OPAQUE_DONE: u32 = 1 << 7;
    /// The tile accelerator has taken the whole list of opaque modifier volumes.
    pub const OPAQUE_MODIFIER_DONE: u32 = 1 << 8;
    /// The tile accelerator has taken the whole translucent list.
    pub const TRANSLUCENT_DONE: u32 = 1 << 9;
    /// The tile accelerator has taken the whole list of translucent modifier volumes.
    pub const TRANSLUCENT_MODIFIER_DONE: u32 = 1 << 10;
    /// The DMA into the video chip has ended.
    pub const PVR_DMA: u32 = 1 << 11;
    /// The Maple bus's transfer has ended.
    pub const MAPLE_DMA: u32 = 1 << 12;
    /// The Maple bus's transfer ran past the blank.
    pub const MAPLE_LATE: u32 = 1 << 13;
    /// The drive's DMA has ended.
    pub const GD_ROM_DMA: u32 = 1 << 14;
    /// The sound chip's DMA has ended.
    pub const AICA_DMA: u32 = 1 << 15;
    /// The first DMA of the expansion port has ended.
    pub const EXPANSION_1_DMA: u32 = 1 << 16;
    /// The second DMA of the expansion port has ended.
    pub const EXPANSION_2_DMA: u32 = 1 << 17;
    /// The development port's DMA has ended.
    pub const DEVELOPMENT_DMA: u32 = 1 << 18;
    /// The DMA into the tile accelerator has ended.
    pub const TA_DMA: u32 = 1 << 19;
    /// The sort DMA has ended.
    pub const SORT_DMA: u32 = 1 << 20;
    /// The tile accelerator has taken the whole punch-through list.
    pub const PUNCH_THROUGH_DONE: u32 = 1 << 21;
    /// Read only: some line of the external register is up.
    pub const EXTERNAL: u32 = 1 << 30;
    /// Read only: some line of the error register is up.
    pub const ERROR: u32 = 1 << 31;
}

/// The lines of the external status register.
pub mod external {
    /// The GD-ROM drive.
    pub const GD_ROM: u32 = 1 << 0;
    /// The sound chip.
    pub const AICA: u32 = 1 << 1;
    /// The modem.
    pub const MODEM: u32 = 1 << 2;
    /// A device of the expansion port.
    pub const EXPANSION: u32 = 1 << 3;
}

/// The lines of the error status register a program is most likely to meet.
pub mod error {
    /// The renderer ran out of its depth cache.
    pub const RENDER_ISP_CACHE: u32 = 1 << 0;
    /// The renderer's strip buffer was read too late.
    pub const RENDER_HAZARD: u32 = 1 << 1;
    /// The tile accelerator's parameters passed their limit.
    pub const TA_PARAMETER_OVERFLOW: u32 = 1 << 2;
    /// The tile accelerator's object lists passed their limit.
    pub const TA_OBJECT_OVERFLOW: u32 = 1 << 3;
    /// The tile accelerator was sent a command that is none.
    pub const TA_ILLEGAL: u32 = 1 << 4;
    /// The tile accelerator's input FIFO overflowed.
    pub const TA_FIFO_OVERFLOW: u32 = 1 << 5;
    /// A Maple transfer named an address outside the range it may use.
    pub const MAPLE_ADDRESS: u32 = 1 << 8;
    /// A Maple transfer ran over.
    pub const MAPLE_OVERRUN: u32 = 1 << 9;
    /// The Maple bus's write FIFO overflowed.
    pub const MAPLE_FIFO_OVERFLOW: u32 = 1 << 10;
    /// A Maple transfer's table held a pattern that is none.
    pub const MAPLE_ILLEGAL: u32 = 1 << 11;
}

/// A level Holly interrupts the processor at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// The lowest.
    Two,
    /// The middle.
    Four,
    /// The highest.
    Six,
}

impl Level {
    /// The level's mask of the normal lines; the external and error masks are the next two words.
    pub const fn mask(self) -> u32 {
        match self {
            Self::Two => IML2NRM,
            Self::Four => IML4NRM,
            Self::Six => IML6NRM,
        }
    }

    /// The event code the processor sees for the level.
    pub const fn event(self) -> u32 {
        match self {
            Self::Two => crate::sh4::event::HOLLY_LEVEL_2,
            Self::Four => crate::sh4::event::HOLLY_LEVEL_4,
            Self::Six => crate::sh4::event::HOLLY_LEVEL_6,
        }
    }
}

/// The lines that are up in the three registers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Lines {
    /// The normal lines, without the two bits that stand for the other registers.
    pub normal: u32,
    /// The external lines.
    pub external: u32,
    /// The error lines.
    pub error: u32,
}

/// The lines that are up now.
pub fn pending(bus: &mut impl Bus) -> Lines {
    let normal = bus.read32(ISTNRM);
    Lines {
        normal: normal & !(normal::EXTERNAL | normal::ERROR),
        external: if normal & normal::EXTERNAL == 0 { 0 } else { bus.read32(ISTEXT) },
        error: if normal & normal::ERROR == 0 { 0 } else { bus.read32(ISTERR) },
    }
}

/// Puts the normal `lines` down.
pub fn acknowledge(bus: &mut impl Bus, lines: u32) {
    bus.write32(ISTNRM, lines);
}

/// Puts the error `lines` down.
pub fn acknowledge_errors(bus: &mut impl Bus, lines: u32) {
    bus.write32(ISTERR, lines);
}

/// Sets which lines interrupt at `level`.
pub fn set_masks(bus: &mut impl Bus, level: Level, lines: Lines) {
    bus.write32(level.mask(), lines.normal);
    bus.write32(level.mask() + 4, lines.external);
    bus.write32(level.mask() + 8, lines.error);
}

/// Lets no line interrupt at any level and puts every line that can be put down, down.
pub fn quiet(bus: &mut impl Bus) {
    for level in [Level::Two, Level::Four, Level::Six] {
        set_masks(bus, level, Lines::default());
    }
    acknowledge(bus, !(normal::EXTERNAL | normal::ERROR));
    acknowledge_errors(bus, u32::MAX);
}

/// Whether the normal `line` is up, which puts it down if so: a wait without an interrupt.
pub fn take(bus: &mut impl Bus, line: u32) -> bool {
    let up = bus.read32(ISTNRM) & line != 0;
    if up {
        acknowledge(bus, line);
    }
    up
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::*;
    use crate::bus::{Access, FakeBus};
    use crate::repo;

    #[test]
    fn the_registers_and_lines_agree_with_the_machine() {
        let platform = repo::PLATFORM;
        assert_eq!(repo::constant(platform, "ISTNRM"), u64::from(ISTNRM));
        assert_eq!(repo::constant(platform, "ISTEXT"), u64::from(ISTEXT));
        assert_eq!(repo::constant(platform, "ISTERR"), u64::from(ISTERR));
        assert_eq!(repo::constant(platform, "MASKS"), u64::from(IML2NRM));
        assert_eq!(repo::constant(platform, "MASKS_END"), u64::from(IML6ERR + 8));
        assert_eq!(repo::constant(platform, "RENDER_DONE"), u64::from(normal::RENDER_DONE));
        assert_eq!(repo::constant(platform, "VBLANK_IN"), u64::from(normal::VBLANK_IN));
        assert_eq!(repo::constant(platform, "VBLANK_OUT"), u64::from(normal::VBLANK_OUT));
        assert_eq!(repo::constant(platform, "MAPLE_DMA"), u64::from(normal::MAPLE_DMA));
        // The machine shows the other two registers in the normal one's top two bits, and its
        // test lets the blank through at the third set of masks.
        assert!(platform.contains("(u32::from(self.istext != 0) << 30) | (u32::from(self.isterr != 0) << 31)"));
        assert!(platform.contains("MASKS + 0x20, 32, u64::from(intr::VBLANK_IN)"));
        assert_eq!(Level::Six.mask(), IML2NRM + 0x20);
    }

    #[test]
    fn the_levels_have_their_masks_and_events() {
        assert_eq!([Level::Two, Level::Four, Level::Six].map(Level::mask), [0x005f_6910, 0x005f_6920, 0x005f_6930]);
        assert_eq!([Level::Two, Level::Four, Level::Six].map(Level::event), [0x3a0, 0x360, 0x320]);
    }

    #[test]
    fn the_other_registers_are_read_only_when_their_bit_is_up() {
        let mut bus = FakeBus::new();
        bus.set(ISTNRM, normal::VBLANK_IN | normal::EXTERNAL);
        bus.set(ISTEXT, external::GD_ROM);
        bus.set(ISTERR, 0xffff);
        assert_eq!(pending(&mut bus), Lines { normal: normal::VBLANK_IN, external: external::GD_ROM, error: 0 });
        assert_eq!(bus.log().len(), 2, "the error register was not read");
    }

    #[test]
    fn a_line_is_put_down_with_a_one_and_masked_by_level() {
        let mut bus = FakeBus::new();
        set_masks(&mut bus, Level::Six, Lines { normal: normal::VBLANK_IN, external: external::GD_ROM, error: 0 });
        bus.set(ISTNRM, normal::VBLANK_IN | normal::MAPLE_DMA);
        assert!(take(&mut bus, normal::VBLANK_IN));
        assert_eq!(
            bus.writes().collect::<Vec<_>>(),
            [
                Access::write32(0x005f_6930, 1 << 3),
                Access::write32(0x005f_6934, 1),
                Access::write32(0x005f_6938, 0),
                Access::write32(0x005f_6900, 1 << 3),
            ]
        );
        bus.set(ISTNRM, 0);
        assert!(!take(&mut bus, normal::VBLANK_IN));
    }

    #[test]
    fn quiet_masks_every_level_and_puts_every_line_down() {
        let mut bus = FakeBus::new();
        quiet(&mut bus);
        let writes: Vec<Access> = bus.writes().collect();
        assert_eq!(writes.len(), 11);
        assert!(writes[..9].iter().all(|access| access.value == 0 && (IML2NRM..IML6ERR + 4).contains(&access.address)));
        assert_eq!(writes[9..], [Access::write32(ISTNRM, 0x3fff_ffff), Access::write32(ISTERR, 0xffff_ffff)]);
    }
}
