//! The RDP's command registers. The RDP is the rasterizer. It takes a list of 64-bit commands
//! from RDRAM (or from the RSP's data memory) between a start and an end address, and draws as
//! the end moves on. The commands themselves are in [`crate::rdp`].

use crate::bus::{Bus, Stuck, wait_clear, wait_set};
use crate::map::{DP, DP_SPAN};
use crate::mi;
use crate::rdp::Command;

/// The address the command list starts at.
pub const START: u32 = DP;
/// The address the command list ends at; a write lets the RDP run up to it.
pub const END: u32 = DP + 0x04;
/// The address of the command the RDP is at; read only.
pub const CURRENT: u32 = DP + 0x08;
/// The status, written as [`StatusWrite`].
pub const STATUS: u32 = DP + 0x0c;
/// The clock counter; read only.
pub const CLOCK: u32 = DP + 0x10;
/// How long the command buffer was busy; read only.
pub const BUFFER_BUSY: u32 = DP + 0x14;
/// How long the pipeline was busy; read only.
pub const PIPE_BUSY: u32 = DP + 0x18;
/// How long the texture memory was busy; read only.
pub const TEXTURE_BUSY: u32 = DP + 0x1c;

/// The span registers' self test, for testing the chip.
pub const SPAN_SELF_TEST: u32 = DP_SPAN;
/// The span registers' test mode.
pub const SPAN_TEST_MODE: u32 = DP_SPAN + 0x04;
/// The span buffer's test address.
pub const SPAN_TEST_ADDRESS: u32 = DP_SPAN + 0x08;
/// The span buffer's test data.
pub const SPAN_TEST_DATA: u32 = DP_SPAN + 0x0c;

/// The bits of an address the start and end registers keep: a multiple of eight.
pub const ADDRESS_MASK: u32 = 0x00ff_fff8;

flags! {
    /// What a read of the status register holds.
    Status: u32 {
        /// The commands come from the RSP's data memory, not from RDRAM.
        FROM_RSP = 1 << 0;
        /// The RDP is frozen.
        FREEZE = 1 << 1;
        /// The pipeline is being flushed.
        FLUSH = 1 << 2;
        /// The RDP's clock is gated on.
        CLOCK_ON = 1 << 3;
        /// The texture memory is busy.
        TEXTURE_BUSY = 1 << 4;
        /// The pipeline is busy.
        PIPE_BUSY = 1 << 5;
        /// A command is being run.
        COMMAND_BUSY = 1 << 6;
        /// The command buffer is ready for more.
        BUFFER_READY = 1 << 7;
        /// The list is being fetched.
        DMA_BUSY = 1 << 8;
        /// An end was written that the RDP has not taken yet.
        END_PENDING = 1 << 9;
        /// A start was written that the RDP has not taken yet.
        START_PENDING = 1 << 10;
    }
}

flags! {
    /// What a write of the status register does.
    StatusWrite: u32 {
        /// Commands come from RDRAM.
        CLEAR_FROM_RSP = 1 << 0;
        /// Commands come from the RSP's data memory.
        SET_FROM_RSP = 1 << 1;
        /// Lets the RDP go on.
        CLEAR_FREEZE = 1 << 2;
        /// Freezes the RDP.
        SET_FREEZE = 1 << 3;
        /// Ends a flush.
        CLEAR_FLUSH = 1 << 4;
        /// Flushes the pipeline.
        SET_FLUSH = 1 << 5;
        /// Zeroes the texture memory's busy counter.
        CLEAR_TEXTURE_COUNTER = 1 << 6;
        /// Zeroes the pipeline's busy counter.
        CLEAR_PIPE_COUNTER = 1 << 7;
        /// Zeroes the command buffer's busy counter.
        CLEAR_BUFFER_COUNTER = 1 << 8;
        /// Zeroes the clock counter.
        CLEAR_CLOCK_COUNTER = 1 << 9;
    }
}

/// The status.
pub fn status(bus: &mut impl Bus) -> Status {
    Status(bus.read(STATUS))
}

/// Hands the RDP the commands from `start` up to `end`, two physical addresses in RDRAM. Waits
/// first until the RDP has taken an earlier list's addresses, for at most `limit` reads of the
/// status.
pub fn submit(bus: &mut impl Bus, start: u32, end: u32, limit: u32) -> Result<(), Stuck> {
    wait_clear(bus, STATUS, Status::START_PENDING.0 | Status::END_PENDING.0, limit)?;
    bus.write(STATUS, (StatusWrite::CLEAR_FROM_RSP | StatusWrite::CLEAR_FREEZE | StatusWrite::CLEAR_FLUSH).0);
    bus.write(START, start & ADDRESS_MASK);
    bus.write(END, end & ADDRESS_MASK);
    Ok(())
}

/// Moves the end on to `end`: the RDP goes on with the commands added after the last end.
pub fn extend(bus: &mut impl Bus, end: u32) {
    bus.write(END, end & ADDRESS_MASK);
}

/// Writes `commands` to RDRAM from `at` on, the upper half of each first, and gives the address
/// after the last.
pub fn write_list(bus: &mut impl Bus, at: u32, commands: &[Command]) -> u32 {
    let mut at = at;
    for command in commands {
        bus.write(at, (command.0 >> 32) as u32);
        bus.write(at + 4, command.0 as u32);
        at += 8;
    }
    at
}

/// Writes `commands` to RDRAM at `at`, a physical address that is a multiple of eight, and
/// hands them to the RDP.
pub fn run(bus: &mut impl Bus, at: u32, commands: &[Command], limit: u32) -> Result<(), Stuck> {
    let end = write_list(bus, at, commands);
    submit(bus, at, end, limit)
}

/// Waits for the interrupt a full sync command raises, for at most `limit` reads of the MIPS
/// interface, and lowers it. The line shows there whether or not the mask lets it through.
pub fn wait_full_sync(bus: &mut impl Bus, limit: u32) -> Result<(), Stuck> {
    wait_set(bus, mi::INTERRUPT, mi::Interrupts::DP.0, limit)?;
    mi::clear_dp(bus);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Access, Fake};
    use crate::rdp;

    #[test]
    fn a_list_is_written_word_by_word_and_handed_over() {
        let mut bus = Fake::new();
        let list = [rdp::set_fill_colour(0x1234_5678), rdp::fill_rectangle(0, 0, 319 << 2, 239 << 2), rdp::sync_full()];
        assert_eq!(run(&mut bus, 0x0000_2000, &list, 10), Ok(()));
        assert_eq!(
            bus.log(),
            [
                Access::Write(0x2000, 0x3700_0000),
                Access::Write(0x2004, 0x1234_5678),
                Access::Write(0x2008, 0x364f_c3bc),
                Access::Write(0x200c, 0x0000_0000),
                Access::Write(0x2010, 0x2900_0000),
                Access::Write(0x2014, 0x0000_0000),
                Access::Read(0x0410_000c, 0),
                Access::Write(0x0410_000c, 0x15),
                Access::Write(0x0410_0000, 0x2000),
                Access::Write(0x0410_0004, 0x2018),
            ]
        );
    }

    #[test]
    fn a_list_waits_for_the_one_before_it() {
        let mut bus = Fake::new();
        bus.reply(STATUS, 0x600);
        bus.reply(STATUS, 0x200);
        bus.reply(STATUS, 0x080);
        assert_eq!(submit(&mut bus, 0x8000_3000, 0x8000_3040, 10), Ok(()));
        assert_eq!(bus.reads(STATUS), 3);
        assert!(bus.wrote(&[(STATUS, 0x15), (START, 0x3000), (END, 0x3040)]));

        let mut bus = Fake::new();
        bus.set(STATUS, 0x400);
        assert_eq!(submit(&mut bus, 0, 8, 2), Err(Stuck { register: STATUS, value: 0x400 }));
        assert!(bus.wrote(&[]));
    }

    #[test]
    fn a_full_sync_is_waited_for_at_the_mips_interface_and_lowered_there() {
        let mut bus = Fake::new();
        bus.reply(mi::INTERRUPT, 0x08);
        bus.reply(mi::INTERRUPT, 0x28);
        assert_eq!(wait_full_sync(&mut bus, 10), Ok(()));
        assert_eq!(bus.reads(mi::INTERRUPT), 2);
        assert!(bus.wrote(&[(0x0430_0000, 0x800)]));
        extend(&mut bus, 0x4004);
        assert_eq!(bus.get(END), 0x4000);
    }
}
