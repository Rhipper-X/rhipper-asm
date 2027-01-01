//! The SIF: the link between the Emotion Engine and the I/O processor.
//!
//! The hardware is eight registers both processors see, and a FIFO between two DMA channels on
//! each side: [`crate::dma::channel::SIF0`] carries data from the I/O processor and
//! [`crate::dma::channel::SIF1`] to it. Over that the two kernels speak in packets: a command
//! packet is a header and a payload, sent to the other side's receive buffer, and a remote
//! procedure call is three kinds of command packet.
//!
//! The registers and the I/O processor's DMA tag are as the repository's machine has them. The
//! packets are software's, between the two kernels the boot ROM holds; the machine runs those
//! kernels and so has no description of the packets. Their layouts here are written from the
//! public descriptions and are unchecked.

use crate::bus::Bus;

/// The registers as the Emotion Engine sees them.
pub const EE_BASE: u32 = 0x1000_f200;
/// The registers as the I/O processor sees them.
pub const IOP_BASE: u32 = 0x1d00_0000;

/// The registers, from either base. A flag register is one where one side sets bits and the
/// other clears them, each by writing ones.
pub mod register {
    /// A word from the Emotion Engine to the I/O processor, which cannot write it.
    pub const MSCOM: u32 = 0x00;
    /// A word from the I/O processor to the Emotion Engine.
    pub const SMCOM: u32 = 0x10;
    /// Flags the Emotion Engine sets and the I/O processor clears.
    pub const MSFLG: u32 = 0x20;
    /// Flags the I/O processor sets and the Emotion Engine clears.
    pub const SMFLG: u32 = 0x30;
    /// The control register.
    pub const CTRL: u32 = 0x40;
    /// A register that reads zero once the I/O processor has written it.
    pub const BD6: u32 = 0x60;
}

/// The bit of the control register the Emotion Engine writes to interrupt the I/O processor.
pub const CTRL_INTERRUPT_IOP: u32 = 1 << 18;

/// The bits of the two flag registers, as the two kernels use them. Unchecked.
pub mod flag {
    /// The side's SIF is set up.
    pub const INIT: u32 = 0x1_0000;
    /// The side's command layer is set up.
    pub const CMD_INIT: u32 = 0x2_0000;
    /// The I/O processor has started again after a reset.
    pub const BOOT_END: u32 = 0x4_0000;
}

/// Reads one of the registers from the Emotion Engine's side.
pub fn read(bus: &mut impl Bus, register: u32) -> u32 {
    bus.read32(EE_BASE + register)
}

/// Writes one of the registers from the Emotion Engine's side.
pub fn write(bus: &mut impl Bus, register: u32, value: u32) {
    bus.write32(EE_BASE + register, value);
}

/// The tag in front of each run of data the I/O processor sends: four words in its memory. The
/// first two are its own channel's: where the data is, with a mark on the last tag, and how many
/// words there are. The other two go over the link as the Emotion Engine's channel's tag: the
/// quadwords, with the `end` id on the last, and where they go. The id given to a tag that is
/// not the last, and the interrupt bit on the last, are unchecked.
pub const fn iop_tag(source: u32, words: u32, destination: u32, last: bool) -> [u32; 4] {
    let quadwords = words.div_ceil(4);
    let (mark, id) = if last { (0xc000_0000, 7 << 28 | 1 << 31) } else { (0, 1 << 28) };
    [source & 0x00ff_ffff | mark, words & 0xf_ffff, quadwords & 0xffff | id, destination]
}

/// One transfer, as the kernel's `SifSetDma` takes an array of them: sixteen bytes. Unchecked.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Transfer {
    /// The data's address in the sender's memory.
    pub source: u32,
    /// The address in the receiver's memory.
    pub destination: u32,
    /// The bytes.
    pub size: u32,
    /// The [`transfer`] bits.
    pub attributes: u32,
}

/// The bits of [`Transfer::attributes`]. Unchecked.
pub mod transfer {
    /// The receiver is interrupted when the data is there.
    pub const INTERRUPT_RECEIVER: u32 = 0x02;
    /// The sender is interrupted when the data has gone.
    pub const INTERRUPT_SENDER: u32 = 0x04;
    /// The destination is the receiver's command buffer, whatever the address says.
    pub const TO_COMMAND_BUFFER: u32 = 0x40;
}

/// The ids of the commands the two kernels handle themselves. Unchecked.
pub mod command {
    /// Tells the other side where this side's receive buffer is.
    pub const CHANGE_ADDRESS: u32 = 0x8000_0000;
    /// Sets one of the other side's software registers.
    pub const SET_REGISTER: u32 = 0x8000_0001;
    /// Sets up the other side's command layer.
    pub const INIT: u32 = 0x8000_0002;
    /// Starts the I/O processor again, with the modules the payload names.
    pub const RESET: u32 = 0x8000_0003;
    /// The answer to a bind or a call.
    pub const RPC_END: u32 = 0x8000_0008;
    /// Asks which server answers a service number.
    pub const RPC_BIND: u32 = 0x8000_0009;
    /// Calls a function of a bound server.
    pub const RPC_CALL: u32 = 0x8000_000a;
    /// Asks for data out of the other side's memory.
    pub const RPC_READ: u32 = 0x8000_000c;
}

/// The bytes of a command packet's header.
pub const HEADER_SIZE: u32 = 16;
/// The most bytes a command packet has with its header.
pub const PACKET_MAX: u32 = 112;

/// The header of every command packet. Unchecked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Header {
    /// The bytes of the packet, header and payload: at most [`PACKET_MAX`].
    pub packet_size: u8,
    /// The bytes of the data sent along with the packet, apart from it.
    pub data_size: u32,
    /// Where that data goes in the receiver's memory.
    pub data_address: u32,
    /// The command's id.
    pub id: u32,
    /// A word the command is free to use.
    pub option: u32,
}

impl Header {
    /// The header's four words.
    pub const fn words(&self) -> [u32; 4] {
        [self.packet_size as u32 | (self.data_size & 0x00ff_ffff) << 8, self.data_address, self.id, self.option]
    }
}

/// What follows the header in each of the three packets of a remote call. Unchecked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RpcHead {
    /// The packet's number among those the sender keeps.
    pub record: u32,
    /// The packet's own address in the sender's memory, by which the answer finds it.
    pub packet: u32,
    /// The call's number, which the answer repeats.
    pub call: u32,
}

/// The packet that asks which server answers `service`: eleven words. Unchecked.
pub const fn rpc_bind(head: RpcHead, client: u32, service: u32) -> [u32; 11] {
    let header = Header { packet_size: 44, data_size: 0, data_address: 0, id: command::RPC_BIND, option: 0 }.words();
    [header[0], header[1], header[2], header[3], head.record, head.packet, head.call, client, service, 0, 0]
}

/// A call of a bound server. Unchecked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RpcCall {
    /// The client's record in the caller's memory.
    pub client: u32,
    /// The function's number.
    pub function: u32,
    /// The bytes of arguments, which are sent apart to the server's buffer.
    pub send_size: u32,
    /// Where the result goes in the caller's memory.
    pub receive: u32,
    /// The bytes of the result.
    pub receive_size: u32,
    /// Whether the answer comes as a command (1) or not at all (0).
    pub mode: u32,
    /// The server's record in the other side's memory, as the bind's answer gave it.
    pub server: u32,
}

/// The packet of a call: fourteen words. Unchecked.
pub const fn rpc_call(head: RpcHead, call: RpcCall, buffer: u32) -> [u32; 14] {
    let header = Header { packet_size: 56, data_size: call.send_size, data_address: buffer, id: command::RPC_CALL, option: 0 }.words();
    [
        header[0],
        header[1],
        header[2],
        header[3],
        head.record,
        head.packet,
        head.call,
        call.client,
        call.function,
        call.send_size,
        call.receive,
        call.receive_size,
        call.mode,
        call.server,
    ]
}

/// The packet that answers a bind or a call: twelve words. `answered` is the id of the command
/// it answers, and the three last words are the server's record, its buffer and its client data
/// in the answer to a bind. Unchecked.
pub const fn rpc_end(head: RpcHead, client: u32, answered: u32, server: [u32; 3]) -> [u32; 12] {
    let header = Header { packet_size: 48, data_size: 0, data_address: 0, id: command::RPC_END, option: 0 }.words();
    [header[0], header[1], header[2], header[3], head.record, head.packet, head.call, client, answered, server[0], server[1], server[2]]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn the_registers_are_a_sixteenth_apart_on_both_sides() {
        let mut bus = Fake::new();
        write(&mut bus, register::MSFLG, flag::INIT);
        assert!(bus.wrote(&[(0x1000_f220, 32, 0x1_0000)]));
        bus.set(0x1000_f230, 32, 2);
        assert_eq!(read(&mut bus, register::SMFLG), 2);
        assert_eq!(IOP_BASE + register::CTRL, 0x1d00_0040);
    }

    #[test]
    fn the_io_processors_tag_carries_the_other_sides() {
        assert_eq!(iop_tag(0x0001_2340, 6, 0x0008_0000, false), [0x0001_2340, 6, 0x1000_0002, 0x0008_0000]);
        assert_eq!(iop_tag(0x0001_2340, 16, 0x0008_0000, true), [0xc001_2340, 16, 0xf000_0004, 0x0008_0000]);
    }

    #[test]
    fn a_packet_starts_with_its_size_its_data_and_its_id() {
        let header = Header { packet_size: 24, data_size: 0x100, data_address: 0x8_0000, id: command::INIT, option: 1 };
        assert_eq!(header.words(), [0x18 | 0x100 << 8, 0x8_0000, 0x8000_0002, 1]);
        let head = RpcHead { record: 1, packet: 0x10_0000, call: 7 };
        let bind = rpc_bind(head, 0x10_1000, 0x8000_0100);
        assert_eq!((bind[0], bind[2], bind[4..9].to_vec()), (44, 0x8000_0009, [1, 0x10_0000, 7, 0x10_1000, 0x8000_0100].to_vec()));
        let call =
            RpcCall { client: 0x10_1000, function: 3, send_size: 32, receive: 0x10_2000, receive_size: 16, mode: 1, server: 0x2_0000 };
        let packet = rpc_call(head, call, 0x3_0000);
        assert_eq!((packet[0], packet[1], packet[2]), (0x38 | 32 << 8, 0x3_0000, 0x8000_000a));
        assert_eq!(packet[7..], [0x10_1000, 3, 32, 0x10_2000, 16, 1, 0x2_0000]);
        assert_eq!(rpc_end(head, 0x10_1000, command::RPC_BIND, [1, 2, 3])[7..], [0x10_1000, 0x8000_0009, 1, 2, 3]);
    }
}
