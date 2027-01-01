//! This crate's numbers against the repository's own emulated machine. The machine still keeps
//! its own copies of the addresses and bits, most of them private, so these tests read its
//! source text and compare. When the machine moves onto this crate the copies go away and so do
//! these tests.

use std::fs;
use std::path::Path;

use ra_asm_sdk_n64::{ai, cop0, dp, joybus, map, mi, pi, rdp, ri, si, sp, vi};

/// The text of a source file of a sibling crate.
fn source(path: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join(path);
    // A checkout may have either line ending.
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display())).replace("\r\n", "\n")
}

fn platform() -> String {
    source("ra-asm-platform/src/n64.rs")
}

/// A number as the sources write one: hex or decimal with underscores, a shift or a product.
fn number(text: &str) -> u64 {
    let text = text.trim();
    if let Some((left, right)) = text.split_once("<<") {
        return number(left) << number(right);
    }
    if let Some((left, right)) = text.split_once('*') {
        return number(left) * number(right);
    }
    let digits = text.replace('_', "");
    let parsed = match digits.strip_prefix("0x") {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => digits.parse(),
    };
    parsed.unwrap_or_else(|_| panic!("`{text}` is not a number this test reads"))
}

/// The value of the constant `name` among `lines`.
fn constant_in<'a>(lines: impl Iterator<Item = &'a str>, name: &str) -> u64 {
    for line in lines {
        let line = line.strip_prefix("pub ").unwrap_or(line);
        let Some(rest) = line.strip_prefix("const ").and_then(|rest| rest.strip_prefix(name)).and_then(|rest| rest.strip_prefix(':'))
        else {
            continue;
        };
        let (_, value) = rest.split_once('=').expect("a constant has a value");
        return number(value.trim_end().trim_end_matches(';'));
    }
    panic!("the machine has no constant {name} any more");
}

/// A constant at the top of a file.
fn constant(text: &str, name: &str) -> u64 {
    constant_in(text.lines(), name)
}

/// A constant inside the block that starts with the line `opening`.
fn nested(text: &str, opening: &str, name: &str) -> u64 {
    let start = text.find(opening).unwrap_or_else(|| panic!("the machine has no `{opening}` any more"));
    let block = &text[start..];
    let end = block.find("\n}").or_else(|| block.find("\n    }")).unwrap_or(block.len());
    constant_in(block[..end].lines().map(str::trim), name)
}

/// An address as the machine's source writes one.
fn literal(address: u32) -> String {
    format!("0x{:04x}_{:04x}", address >> 16, address & 0xffff)
}

#[track_caller]
fn has(text: &str, needle: &str) {
    assert!(text.contains(needle), "the machine's source no longer has `{needle}`");
}

#[test]
fn the_memory_map_is_the_machine_s() {
    let text = platform();
    let cases = [
        ("RDRAM", map::kseg0(map::RDRAM)),
        ("CLOCK", map::CPU_CLOCK),
        ("AUDIO_CLOCK", vi::NTSC.clock),
        ("SP_MEMORY", map::SP_DMEM),
        ("SP_MEMORY_LEN", 2 * map::SP_MEMORY_SIZE),
        ("SP", map::SP),
        ("DP", map::DP),
        ("MI", map::MI),
        ("VI", map::VI),
        ("AI", map::AI),
        ("PI", map::PI),
        ("RI", map::RI),
        ("SI", map::SI),
        ("DOMAINS", map::DISK_REGISTERS),
        ("CARTRIDGE", map::CARTRIDGE),
        ("PIF", map::PIF_ROM),
        ("PIF_RAM", map::PIF_RAM),
        ("PIF_END", map::PIF_RAM + map::PIF_RAM_SIZE),
        ("ISVIEWER_LENGTH", map::viewer::LENGTH),
        ("ISVIEWER_BUFFER", map::viewer::BUFFER),
    ];
    for (name, ours) in cases {
        assert_eq!(constant(&text, name), u64::from(ours), "{name}");
    }
    assert_eq!(map::SP_IMEM, map::SP_DMEM + map::SP_MEMORY_SIZE);
    has(&text, &format!("Block::new(\"sp-pc\", {}, 0x8)", literal(map::SP_PC)));
    has(&text, &format!("Block::new(\"dp-span\", {}, 0x10)", literal(map::DP_SPAN)));
    has(&text, "Block::new(\"rcp\", 0xa000_0000 | SP_MEMORY, PIF_END - SP_MEMORY)");
    assert_eq!(map::KSEG1, 0xa000_0000);
}

#[test]
fn the_image_format_s_map_and_header_are_the_same() {
    let text = source("ra-asm-format/src/n64.rs");
    let [a, b, c, d] = map::header::MAGIC.to_be_bytes();
    has(&text, &format!("pub const MAGIC: [u8; 4] = [{a:#04x}, {b:#04x}, {c:#04x}, {d:#04x}];"));
    let cases = [
        ("HEADER_SIZE", map::header::SIZE),
        ("PROGRAM_OFFSET", map::header::PROGRAM),
        ("RDRAM", map::kseg0(map::RDRAM)),
        ("RDRAM_SIZE", map::RDRAM_SIZE_EXPANDED),
        ("RCP", map::kseg1(map::SP_DMEM)),
        ("RCP_SIZE", map::SI + 0x10_0000 - map::SP_DMEM),
        ("CARTRIDGE", map::kseg1(map::CARTRIDGE)),
        ("CARTRIDGE_SIZE", map::CARTRIDGE_SIZE),
    ];
    for (name, ours) in cases {
        assert_eq!(constant(&text, name), u64::from(ours), "{name}");
    }
    has(&text, &format!("r.u32({:#04x}, \"the entry point\")", map::header::ENTRY));
    has(&text, &format!("r.u32({:#04x}, \"the first checksum\")", map::header::CHECKSUM));
    has(&text, &format!("r.u32({:#04x}, \"the second checksum\")", map::header::CHECKSUM + 4));
    has(&text, &format!("r.fixed_str({:#04x}, {:#04x}, \"the title\")", map::header::TITLE, map::header::TITLE_LENGTH));
    has(&text, &format!("r.slice({:#04x}, 4, \"the game code\")", map::header::GAME_CODE));
    has(&text, &format!("r.u8({:#04x}, \"the version\")", map::header::VERSION));

    let run = source("ra-asm-lift/src/run/mod.rs");
    assert_eq!(constant(&run, "N64_RDRAM"), u64::from(map::kseg0(map::RDRAM)));
    assert_eq!(constant(&run, "N64_RDRAM_SIZE"), u64::from(map::RDRAM_SIZE));
}

#[test]
fn the_interrupt_lines_and_the_mips_interface_are_the_machine_s() {
    let text = platform();
    let lines = [
        ("SP", mi::Interrupts::SP),
        ("SI", mi::Interrupts::SI),
        ("AI", mi::Interrupts::AI),
        ("VI", mi::Interrupts::VI),
        ("PI", mi::Interrupts::PI),
        ("DP", mi::Interrupts::DP),
    ];
    for (name, ours) in lines {
        assert_eq!(nested(&text, "pub mod intr {", name), u64::from(ours.0), "{name}");
    }
    has(&text, &format!("{} => {},", literal(mi::VERSION), literal(mi::VERSION_RETAIL)));
    has(&text, &format!("{} => self.mi_intr,", literal(mi::INTERRUPT)));
    has(&text, &format!("{} => self.mi_mask,", literal(mi::MASK)));
    // The machine clears a line's mask with bit 2n and sets it with the next.
    has(&text, "if value & (1 << (2 * line)) != 0 {\n                        self.mi_mask &= !(1 << line);");
    has(&text, "if value & (2 << (2 * line)) != 0 {\n                        self.mi_mask |= 1 << line;");
    assert_eq!(mi::mask_clear(mi::Interrupts::PI), 1 << (2 * 4));
    assert_eq!(mi::mask_set(mi::Interrupts::PI), 2 << (2 * 4));
    // The mode register is the first, and the bit that lowers the RDP's line.
    assert_eq!(u64::from(mi::MODE), constant(&text, "MI"));
    has(&text, &format!("if value & {:#x} != 0 {{\n                    self.mi_intr &= !intr::DP;", mi::ModeWrite::CLEAR_DP_INTERRUPT.0));
    has(&text, &format!("self.mi_mode = value & {:#x};", mi::Mode::INIT_LENGTH.0));
}

#[test]
fn the_video_interface_is_the_machine_s() {
    let text = platform();
    has(&text, &format!("{} => self.line(),", literal(vi::V_CURRENT)));
    has(&text, &format!("{} => self.mi_intr &= !intr::VI,", literal(vi::V_CURRENT)));
    has(&text, &format!("VI..{} => self.vi[index(VI)]", literal(vi::Y_SCALE + 4)));
    // The registers the machine reads by their index.
    let index = |register: u32| (register - map::VI) / 4;
    has(
        &text,
        &format!("match self.vi[{}] & 3 {{\n            2 => Format::RGBA5551,\n            3 => Format::RGBA8888,", index(vi::CONTROL)),
    );
    assert_eq!((vi::Depth::Bits16 as u32, vi::Depth::Bits32 as u32, vi::Control::DEPTH.0), (2, 3, 3));
    has(&text, &format!("let stride = self.vi[{}] & {:#x};", index(vi::WIDTH), vi::WIDTH_MASK));
    has(&text, &format!("self.vi[{}] & {:#x}", index(vi::V_SYNC), vi::LINE_MASK));
    has(&text, &format!("self.vi[{}] & {:#x}", index(vi::V_INTERRUPT), vi::LINE_MASK));
    has(&text, &format!("span(self.vi[{}]), self.vi[{}]", index(vi::H_VIDEO), index(vi::X_SCALE)));
    has(&text, &format!("span(self.vi[{}]) / 2, self.vi[{}]", index(vi::V_VIDEO), index(vi::Y_SCALE)));
    has(&text, &format!("self.vi[{}] & {}", index(vi::ORIGIN), literal(vi::ORIGIN_MASK)));
    has(&text, &format!("(scale & 0xfff) / {}", vi::SCALE_ONE));
    // The mode the machine's own test sets is the one this crate makes for the same picture.
    let mode = vi::Mode::new(vi::NTSC, 320, 240, vi::Depth::Bits16);
    let offset = |register: u32| register - map::VI;
    let theirs = format!(
        "[({:#04x}, {:#x}), ({:#04x}, 0x1000), ({:#04x}, {}), ({:#04x}, {}), ({:#04x}, {}), ({:#04x}, {:#x}), ({:#04x}, {:#x})]",
        offset(vi::CONTROL),
        mode.control.0,
        offset(vi::ORIGIN),
        offset(vi::WIDTH),
        mode.width,
        offset(vi::H_VIDEO),
        literal(vi::NTSC.h_video()),
        offset(vi::V_VIDEO),
        literal(vi::NTSC.v_video()),
        offset(vi::X_SCALE),
        vi::NTSC.x_scale(mode.width),
        offset(vi::Y_SCALE),
        vi::NTSC.y_scale(mode.height),
    );
    has(&text, &theirs);
}

#[test]
fn the_audio_interface_is_the_machine_s() {
    let text = platform();
    has(&text, "AI => self.ai_address = value & 0x00ff_ffff,");
    assert_eq!((ai::ADDRESS, ai::ADDRESS_MASK), (map::AI, 0x00ff_ffff));
    has(&text, &format!("{} => self.sound(memory, value & 0x3_fff8),", literal(ai::LENGTH)));
    assert_eq!(ai::LENGTH_MASK, 0x3_fff8);
    has(&text, &format!("{} => self.ai_control = value & {},", literal(ai::CONTROL), ai::CONTROL_ENABLE));
    has(&text, &format!("{} => self.mi_intr &= !intr::AI,", literal(ai::STATUS)));
    has(&text, &format!("{} => self.ai_rate = value & {:#x},", literal(ai::DAC_RATE), ai::DAC_RATE_MASK));
    // Full is the top bit and the low one, busy the next, the enable bit 25.
    has(&text, "let full = if self.ai_buffers.len() >= 2 { 0x8000_0001 } else { 0 };");
    has(&text, "full | (u32::from(!self.ai_buffers.is_empty()) << 30) | (self.ai_control << 25)");
    assert_eq!((ai::Status::FULL | ai::Status::FULL_LOW).0, 0x8000_0001);
    assert_eq!((ai::Status::BUSY.0, ai::Status::ENABLED.0), (1 << 30, 1 << 25));
    has(&text, "let rate = AUDIO_CLOCK / (u64::from(self.ai_rate) + 1);");
    // The machine's own test: a divider of 1103 is 44095 Hz.
    assert_eq!(ai::sample_rate(vi::NTSC.clock, 1103), 44_095);
}

#[test]
fn the_peripheral_interface_is_the_machine_s() {
    let text = platform();
    has(&text, &format!("{} => self.cartridge_dma(memory, value, false),", literal(pi::TO_CARTRIDGE_LENGTH)));
    has(&text, &format!("{} => self.cartridge_dma(memory, value, true),", literal(pi::TO_RAM_LENGTH)));
    has(&text, &format!("let len = u64::from(value & {}) + 1;", literal(pi::LENGTH_MASK)));
    has(&text, &format!("self.pi[0] & {}", literal(pi::RAM_ADDRESS_MASK)));
    has(&text, "u64::from(self.pi[1]) & 0x1fff_fffe");
    assert_eq!((pi::RAM_ADDRESS, pi::CARTRIDGE_ADDRESS), (map::PI, map::PI + 4));
    // The status reads the interrupt line moved down a bit, and a write of bit one lowers it.
    has(&text, &format!("{} => (self.mi_intr & intr::PI) >> 1,", literal(pi::STATUS)));
    assert_eq!(pi::Status::INTERRUPT.0, mi::Interrupts::PI.0 >> 1);
    has(
        &text,
        &format!(
            "{} => {{\n                if value & {} != 0 {{\n                    self.mi_intr &= !intr::PI;",
            literal(pi::STATUS),
            pi::StatusWrite::CLEAR_INTERRUPT.0
        ),
    );
    has(&text, &format!("PI..{} => self.pi[index(PI)]", literal(pi::DOMAIN2_RELEASE + 4)));
    has(&text, &format!("{} => 0x14,", literal(ri::SELECT)));
    assert_eq!(ri::SELECT_READY, 0x14);
}

#[test]
fn the_serial_interface_and_the_pif_s_block_are_the_machine_s() {
    let text = platform();
    has(&text, "SI => self.si_address = value & 0x00ff_ffff,");
    assert_eq!((si::RAM_ADDRESS, si::RAM_ADDRESS_MASK), (map::SI, 0x00ff_ffff));
    has(
        &text,
        &format!(
            "{} => {{\n                self.joybus();\n                memory.write(RDRAM | u64::from(self.si_address), &self.pif);",
            literal(si::READ_PIF)
        ),
    );
    has(
        &text,
        &format!("{} => {{\n                memory.read(RDRAM | u64::from(self.si_address), &mut self.pif);", literal(si::WRITE_PIF)),
    );
    has(&text, &format!("{} => (self.mi_intr & intr::SI) << 11,", literal(si::STATUS)));
    assert_eq!(si::Status::INTERRUPT.0, mi::Interrupts::SI.0 << 11);
    has(&text, &format!("{} => self.mi_intr &= !intr::SI,", literal(si::STATUS)));

    // The block: the command byte, the markers, the counts and the mark of no answer.
    has(&text, &format!("if self.pif[{}] & {} == 0 {{", joybus::COMMAND_BYTE, joybus::PIF_RUN));
    has(&text, &format!("{:#04x} => {{\n                    channel += 1;", joybus::SKIP_CHANNEL));
    has(&text, &format!("{:#04x} => break,", joybus::END));
    has(&text, &format!("{:#04x} | {:#04x} => {{\n                    at += 1;", joybus::RESET_CHANNEL, joybus::PADDING));
    has(&text, &format!("usize::from(send & {0:#04x}), usize::from(self.pif[at + 1] & {0:#04x})", joybus::COUNT_MASK));
    has(&text, &format!("None => self.pif[at + 1] |= {:#04x},", joybus::NO_DEVICE));
    has(&text, "let pad = if channel < 4 { self.host.input.pad(channel) } else { None };");
    assert_eq!(joybus::PORTS, 4);
    // The two requests the machine answers, and what it says a controller is.
    has(&text, &format!("(Some(_), {:#04x} | {:#04x}) => Some(vec![0x05, 0x00, 0x02]),", joybus::command::INFO, joybus::command::RESET));
    assert_eq!((joybus::device::CONTROLLER, joybus::slot::EMPTY), (0x0500, 0x02));
    has(&text, &format!("(Some(pad), {:#04x}) => Some(controller(&pad).to_vec()),", joybus::command::READ_CONTROLLER));
}

#[test]
fn the_controller_s_buttons_are_the_machine_s() {
    use joybus::Buttons;
    let text = platform();
    let buttons = [
        ("A", Buttons::A),
        ("B", Buttons::B),
        ("Z", Buttons::Z),
        ("START", Buttons::START),
        ("UP", Buttons::UP),
        ("DOWN", Buttons::DOWN),
        ("LEFT", Buttons::LEFT),
        ("RIGHT", Buttons::RIGHT),
        ("L", Buttons::L),
        ("R", Buttons::R),
        ("C_UP", Buttons::C_UP),
        ("C_DOWN", Buttons::C_DOWN),
        ("C_LEFT", Buttons::C_LEFT),
        ("C_RIGHT", Buttons::C_RIGHT),
    ];
    for (name, ours) in buttons {
        assert_eq!(nested(&text, "pub mod button {", name), u64::from(ours.0), "{name}");
    }
    // The machine's own test: A, start and up, the stick right and up.
    let pad = joybus::Controller::from_bytes([0x98, 0x00, 79, 80]);
    assert_eq!((pad.buttons, pad.x, pad.y), (Buttons::A | Buttons::START | Buttons::UP, 79, 80));
}

#[test]
fn the_rsp_s_registers_are_the_machine_s() {
    let text = platform();
    has(&text, &format!("{} => self.sp_control(value),", literal(sp::STATUS)));
    has(&text, &format!("{} => self.sp_dma(memory, value, true),", literal(sp::TO_RSP_LENGTH)));
    has(&text, &format!("{} => self.sp_dma(memory, value, false),", literal(sp::TO_RAM_LENGTH)));
    assert_eq!((sp::MEMORY_ADDRESS, sp::RAM_ADDRESS, sp::PC), (map::SP, map::SP + 4, map::SP_PC));
    has(&text, "u64::from(self.sp[0] & 0x1fff), RDRAM | u64::from(self.sp[1] & 0x00ff_ffff)");
    assert_eq!((sp::MEMORY_ADDRESS_MASK, sp::RAM_ADDRESS_MASK, sp::INSTRUCTION_MEMORY), (0x1fff, 0x00ff_ffff, 0x1000));
    // A transfer's word: a length, a count and a skip, the first two less one.
    has(&text, "(u64::from(value & 0xfff) + 1, u64::from((value >> 12) & 0xff) + 1, u64::from(value >> 20))");
    assert_eq!(sp::transfer(0x1000, 0x100, 0xfff), 0xffff_ffff);
    assert_eq!(sp::transfer(1, 1, 0), 0);

    // The status's commands: the pairs of bits the machine clears and sets each status bit by.
    has(&text, "[(0, 0), (5, 5), (7, 6), (9, 7), (11, 8), (13, 9), (15, 10), (17, 11), (19, 12), (21, 13), (23, 14)]");
    let mut pairs = vec![
        (sp::StatusWrite::CLEAR_HALT, sp::StatusWrite::SET_HALT, sp::Status::HALT),
        (sp::StatusWrite::CLEAR_SINGLE_STEP, sp::StatusWrite::SET_SINGLE_STEP, sp::Status::SINGLE_STEP),
        (sp::StatusWrite::CLEAR_INTERRUPT_ON_BREAK, sp::StatusWrite::SET_INTERRUPT_ON_BREAK, sp::Status::INTERRUPT_ON_BREAK),
    ];
    pairs.extend(
        (0..8).map(|signal| (sp::StatusWrite::clear_signal(signal), sp::StatusWrite::set_signal(signal), sp::Status::signal(signal))),
    );
    let theirs = [(0, 0), (5, 5), (7, 6), (9, 7), (11, 8), (13, 9), (15, 10), (17, 11), (19, 12), (21, 13), (23, 14)];
    for ((clear, set, status), (their_clear, their_bit)) in pairs.into_iter().zip(theirs) {
        assert_eq!((clear.0, set.0, status.0), (1 << their_clear, 2 << their_clear, 1 << their_bit));
    }
    has(&text, &format!("if value & {} != 0 {{\n            self.sp_status &= !{};", sp::StatusWrite::CLEAR_BROKE.0, sp::Status::BROKE.0));
    has(&text, &format!("if value & {} != 0 {{\n            self.mi_intr &= !intr::SP;", sp::StatusWrite::CLEAR_INTERRUPT.0));
    has(&text, &format!("if value & {:#x} != 0 {{\n            self.raise(intr::SP);", sp::StatusWrite::SET_INTERRUPT.0));
    has(&text, &format!("if self.sp_status & {:#x} != 0 {{\n                self.raise(intr::SP);", sp::Status::INTERRUPT_ON_BREAK.0));
}

#[test]
fn the_rdp_s_registers_and_command_lengths_are_the_machine_s() {
    let text = platform();
    assert_eq!((dp::START, dp::END, dp::CURRENT), (map::DP, map::DP + 4, map::DP + 8));
    has(
        &text,
        &format!(
            "{} => {{\n                self.dp[1] = value & {};\n                self.commands(memory);",
            literal(dp::END),
            literal(dp::ADDRESS_MASK)
        ),
    );
    has(&text, &format!("self.dp[0] = value & {};\n                self.dp[2] = self.dp[0];", literal(dp::ADDRESS_MASK)));
    has(&text, &format!("{} => {:#x} | (self.dp[3] & {}),", literal(dp::STATUS), dp::Status::BUFFER_READY.0, dp::Status::FROM_RSP.0));
    has(&text, &format!("if value & {} != 0 {{\n                    self.dp[3] &= !1;", dp::StatusWrite::CLEAR_FROM_RSP.0));
    has(&text, &format!("if value & {} != 0 {{\n                    self.dp[3] |= 1;", dp::StatusWrite::SET_FROM_RSP.0));

    // The lengths: a triangle by what it carries, two words for a textured rectangle.
    has(&text, "let command = (word(self, memory, at) >> 24) & 0x3f;");
    has(&text, "0x08..=0x0f => 4 + [0, 2, 8, 10, 8, 10, 16, 18][(command & 7) as usize],");
    for (kind, more) in [0, 2, 8, 10, 8, 10, 16, 18].into_iter().enumerate() {
        assert_eq!(rdp::words(rdp::op::TRIANGLE + kind as u8), 4 + more);
    }
    has(&text, &format!("{:#04x} | {:#04x} => 2,", rdp::op::TEXTURE_RECTANGLE, rdp::op::TEXTURE_RECTANGLE_FLIP));
    has(&text, &format!("if command == {:#04x} {{\n                self.raise(intr::DP);", rdp::op::SYNC_FULL));
    // The list the machine's own test runs: a fill, a textured rectangle, the full sync.
    has(&text, "[0x3600_0000u32, 0, 0x2400_0000, 0, 0, 0, 0x2900_0000, 0]");
    let texture = rdp::texture_rectangle(0, 0, 0, 0, 0, rdp::Texel { s: 0, t: 0, ds: 0, dt: 0 });
    let list = [rdp::fill_rectangle(0, 0, 0, 0), texture[0], texture[1], rdp::sync_full()];
    assert_eq!(list.map(|command| command.0), [0x3600_0000 << 32, 0x2400_0000 << 32, 0, 0x2900_0000 << 32]);
}

#[test]
fn coprocessor_0_is_the_run_s() {
    let text = source("ra-asm-lift/src/run/console.rs");
    let start = text.find("fn vr4300_line").expect("the run raises the VR4300's interrupt");
    let lines = || text[start..].lines().take(16).map(str::trim);
    assert_eq!(constant_in(lines(), "STATUS"), u64::from(cop0::register::STATUS) * 8);
    assert_eq!(constant_in(lines(), "CAUSE"), u64::from(cop0::register::CAUSE) * 8);
    assert_eq!(constant_in(lines(), "EPC"), u64::from(cop0::register::EPC) * 8);
    assert_eq!(constant_in(lines(), "ENABLED"), u64::from(cop0::Status::INTERRUPTS.0));
    assert_eq!(constant_in(lines(), "HANDLING"), u64::from((cop0::Status::EXCEPTION_LEVEL | cop0::Status::ERROR_LEVEL).0));
    assert_eq!(constant_in(lines(), "LINE"), u64::from(cop0::Cause::RCP.0));
    has(&text, &format!("!(LINE | {:#x})", cop0::Cause::CODE.0));
    has(&text, &format!("status | {}", cop0::Status::EXCEPTION_LEVEL.0));
}
