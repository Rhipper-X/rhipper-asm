//! The Emotion Engine's DMA controller: ten channels that move quadwords between main memory (or
//! the scratchpad) and a device. A channel moves one run of quadwords, or follows a chain of
//! tags in memory that each say where the next run is.

use crate::bus::{Bus, Stuck, wait_clear};

/// The channels by their number, which is also their bit in [`D_STAT`].
pub mod channel {
    /// To the first vector unit's interface.
    pub const VIF0: u32 = 0;
    /// To and from the second vector unit's interface.
    pub const VIF1: u32 = 1;
    /// To the GIF.
    pub const GIF: u32 = 2;
    /// From the image unit.
    pub const FROM_IPU: u32 = 3;
    /// To the image unit.
    pub const TO_IPU: u32 = 4;
    /// From the I/O processor.
    pub const SIF0: u32 = 5;
    /// To the I/O processor.
    pub const SIF1: u32 = 6;
    /// The SIF's third channel, either way. Unchecked: the repository's machine has its
    /// registers and moves nothing through it.
    pub const SIF2: u32 = 7;
    /// From the scratchpad to memory.
    pub const FROM_SCRATCHPAD: u32 = 8;
    /// From memory to the scratchpad.
    pub const TO_SCRATCHPAD: u32 = 9;
}

/// How many channels there are.
pub const CHANNELS: u32 = 10;

/// The control register, from a channel's base.
pub const CHCR: u32 = 0x00;
/// The address in memory, from a channel's base.
pub const MADR: u32 = 0x10;
/// The quadwords left, from a channel's base.
pub const QWC: u32 = 0x20;
/// The address of the next tag, from a channel's base.
pub const TADR: u32 = 0x30;
/// Where the first `call` tag returns to, from a channel's base.
pub const ASR0: u32 = 0x40;
/// Where the second `call` tag returns to, from a channel's base.
pub const ASR1: u32 = 0x50;
/// The address in the scratchpad, from the base of a scratchpad channel.
pub const SADR: u32 = 0x80;

/// The controller's control register.
pub const D_CTRL: u32 = 0x1000_e000;
/// The status: a channel's interrupt in the low half, its mask in the high half.
pub const D_STAT: u32 = 0x1000_e010;
/// The priority control.
pub const D_PCR: u32 = 0x1000_e020;
/// The quadwords the scratchpad's channels take and leave out in turn.
pub const D_SQWC: u32 = 0x1000_e030;
/// The ring buffer's size. Unchecked.
pub const D_RBSR: u32 = 0x1000_e040;
/// The ring buffer's address. Unchecked.
pub const D_RBOR: u32 = 0x1000_e050;
/// The stall address. Unchecked.
pub const D_STADR: u32 = 0x1000_e060;
/// The hold state of every channel, read.
pub const D_ENABLER: u32 = 0x1000_f520;
/// The hold state of every channel, written.
pub const D_ENABLEW: u32 = 0x1000_f590;

/// The bit of [`D_CTRL`] that lets the channels run.
pub const D_CTRL_ENABLE: u32 = 1 << 0;
/// The bit of [`D_ENABLEW`] that holds every channel where it is.
pub const D_ENABLE_HOLD: u32 = 1 << 16;
/// The bit of [`D_STAT`] that says a bus error happened. Unchecked.
pub const D_STAT_BUS_ERROR: u32 = 1 << 15;

/// The bits of a channel's control register.
pub mod chcr {
    /// The channel moves from memory to its device.
    pub const FROM_MEMORY: u32 = 1 << 0;
    /// One run of quadwords.
    pub const NORMAL: u32 = 0 << 2;
    /// A chain of tags.
    pub const CHAIN: u32 = 1 << 2;
    /// Runs apart, with gaps between them. Unchecked.
    pub const INTERLEAVE: u32 = 2 << 2;
    /// How many `call` tags are open, two bits from here.
    pub const STACK_SHIFT: u32 = 4;
    /// The tag goes to the device ahead of its data.
    pub const TAG_TRANSFER: u32 = 1 << 6;
    /// A tag with its interrupt bit ends the chain.
    pub const TAG_INTERRUPT: u32 = 1 << 7;
    /// The channel runs. Written to start it; the controller clears it at the end.
    pub const START: u32 = 1 << 8;
    /// The upper half of the last tag read, sixteen bits from here.
    pub const TAG_SHIFT: u32 = 16;
}

/// What a tag of a source chain says of its data and of the next tag.
#[repr(u64)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Id {
    /// The data is at the tag's address, and the chain ends.
    RefE = 0,
    /// The data follows the tag, and the next tag follows the data.
    Cnt = 1,
    /// The data follows the tag, and the next tag is at the tag's address.
    Next = 2,
    /// The data is at the tag's address, and the next tag follows this one.
    Ref = 3,
    /// As [`Id::Ref`], with the stall address kept behind the data.
    RefS = 4,
    /// The data follows the tag, the next tag is at the tag's address, and a `ret` comes back to
    /// behind the data.
    Call = 5,
    /// The data follows the tag, and the next tag is where the last `call` left off.
    Ret = 6,
    /// The data follows the tag, and the chain ends.
    End = 7,
}

/// The bit of a tag that asks for an interrupt once its data has moved.
pub const TAG_INTERRUPT: u64 = 1 << 31;
/// The bit of a tag's address that says it is in the scratchpad.
pub const TAG_SCRATCHPAD: u64 = 1 << 63;

/// A tag of a source chain: the low half of a quadword, whose high half a channel that moves
/// tags to its device sends with it. `quadwords` of data belong to it, and `address` is the data's
/// or the next tag's as the `id` says.
pub const fn tag(id: Id, quadwords: u16, address: u32) -> u64 {
    quadwords as u64 | (id as u64) << 28 | (address as u64) << 32
}

/// The address of channel `n`'s first register.
///
/// # Panics
///
/// When there is no channel `n`.
pub const fn base(n: u32) -> u32 {
    const PAGES: [u32; 10] = [0x8000, 0x9000, 0xa000, 0xb000, 0xb400, 0xc000, 0xc400, 0xc800, 0xd000, 0xd400];
    0x1000_0000 + PAGES[n as usize]
}

/// Lets the channels run.
pub fn enable(bus: &mut impl Bus) {
    let control = bus.read32(D_CTRL);
    if control & D_CTRL_ENABLE == 0 {
        bus.write32(D_CTRL, control | D_CTRL_ENABLE);
    }
}

/// Starts channel `n` on `quadwords` of memory from `address`, towards its device.
pub fn send(bus: &mut impl Bus, n: u32, address: u32, quadwords: u16) {
    bus.write32(base(n) + MADR, address);
    bus.write32(base(n) + QWC, u32::from(quadwords));
    bus.write32(base(n) + CHCR, chcr::FROM_MEMORY | chcr::NORMAL | chcr::START);
}

/// Starts channel `n` on the chain whose first tag is at `address`, towards its device. The tags
/// go to the device too when `tags` is set, which is how a vector unit's interface gets the
/// commands in a tag's upper half.
pub fn send_chain(bus: &mut impl Bus, n: u32, address: u32, tags: bool) {
    bus.write32(base(n) + TADR, address);
    bus.write32(base(n) + QWC, 0);
    let tags = if tags { chcr::TAG_TRANSFER } else { 0 };
    bus.write32(base(n) + CHCR, chcr::FROM_MEMORY | chcr::CHAIN | tags | chcr::START);
}

/// Whether channel `n` still runs.
pub fn busy(bus: &mut impl Bus, n: u32) -> bool {
    bus.read32(base(n) + CHCR) & chcr::START != 0
}

/// Reads channel `n`'s control register until the channel has stopped, at most `limit` times.
pub fn wait(bus: &mut impl Bus, n: u32, limit: u32) -> Result<(), Stuck> {
    wait_clear(bus, base(n) + CHCR, chcr::START, limit).map(|_| ())
}

/// Takes back the interrupts of the channels whose bits are set in `channels`.
pub fn acknowledge(bus: &mut impl Bus, channels: u32) {
    bus.write32(D_STAT, channels & 0x3ff);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_channels_are_where_the_machine_has_them() {
        assert_eq!(base(channel::GIF), 0x1000_a000);
        assert_eq!(base(channel::TO_IPU), 0x1000_b400);
        assert_eq!(base(channel::SIF1), 0x1000_c400);
        assert_eq!(base(channel::TO_SCRATCHPAD) + SADR, 0x1000_d480);
    }

    #[test]
    fn a_tag_has_its_count_its_id_and_its_address() {
        assert_eq!(tag(Id::Cnt, 3, 0), 0x1000_0003);
        assert_eq!(tag(Id::Ref, 0x20, 0x0012_3450), 0x0012_3450_3000_0020);
        assert_eq!(tag(Id::End, 0, 0) | TAG_INTERRUPT, 0xf000_0000);
    }

    #[test]
    fn a_run_is_started_by_its_address_its_count_and_the_start_bit() {
        let mut bus = Fake::new();
        send(&mut bus, channel::GIF, 0x8_0000, 6);
        assert!(bus.wrote(&[(0x1000_a010, 32, 0x8_0000), (0x1000_a020, 32, 6), (0x1000_a000, 32, 0x101)]));
        assert!(busy(&mut bus, channel::GIF));
        bus.reply(0x1000_a000, 0x101);
        bus.set(0x1000_a000, 32, 1);
        assert_eq!(wait(&mut bus, channel::GIF, 4), Ok(()));
        bus.set(0x1000_a000, 32, 0x101);
        assert_eq!(wait(&mut bus, channel::GIF, 2), Err(Stuck { register: 0x1000_a000, value: 0x101 }));
    }

    #[test]
    fn a_chain_is_started_at_its_first_tag() {
        let mut bus = Fake::new();
        send_chain(&mut bus, channel::VIF1, 0x1000, true);
        assert!(bus.wrote(&[(0x1000_9030, 32, 0x1000), (0x1000_9020, 32, 0), (0x1000_9000, 32, 0x145)]));
        bus.clear_log();
        enable(&mut bus);
        enable(&mut bus);
        assert!(bus.wrote(&[(D_CTRL, 32, 1)]), "once it is on it is left alone");
    }
}
