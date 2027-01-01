//! This crate's packets, register values and numbers against the repository's own: the machine's
//! Graphics Synthesizer is fed what the builders make and asked what it then shows, and the
//! kernel's calls are held to the table the lift names them by.

use ra_asm_lift::raise::prototypes::ee_syscalls;
use ra_asm_platform::ps2::front::Gs;
use ra_asm_sdk_ps2::gs::{self, privileged, psm, reg};
use ra_asm_sdk_ps2::{gif, kernel};

/// A synthesizer that shows 640 by 448 from a buffer of `format` at the start of its memory,
/// set up through a packet of register writes.
fn synthesizer(format: u64) -> Gs {
    let mut chip = Gs::new();
    chip.write(u64::from(privileged::PMODE), gs::pmode(true, false, 0xff));
    chip.write(u64::from(privileged::DISPFB1), gs::dispfb(0, 640, format, 0, 0));
    chip.write(u64::from(privileged::DISPLAY1), gs::display(0, 0, 1, 1, 640, 448));
    feed(
        &mut chip,
        &[
            gif::ad_tag(4),
            gif::packed_ad(reg::FRAME_1, gs::frame(0, 640, format, 0)),
            gif::packed_ad(reg::SCISSOR_1, gs::scissor(0, 639, 0, 447)),
            gif::packed_ad(reg::TEST_1, gs::Test::default().bits()),
            gif::packed_ad(reg::XYOFFSET_1, gs::xyoffset(0, 0)),
        ],
    );
    chip
}

fn feed(chip: &mut Gs, quadwords: &[[u64; 2]]) {
    for [low, high] in quadwords {
        chip.gif(*low, *high);
    }
}

fn at(chip: &mut Gs, x: usize, y: usize) -> u32 {
    chip.frame().pixels[y * 640 + x]
}

#[test]
fn a_sprite_in_a_packed_packet_is_drawn() {
    let mut chip = synthesizer(psm::CT32);
    feed(
        &mut chip,
        &[
            gif::tag(2, true, Some(gs::prim(gs::prim::SPRITE, 0)), gif::format::PACKED, &[reg::RGBAQ, reg::XYZ2]),
            gif::packed_rgbaq(0xff, 0, 0, 0x80),
            gif::packed_xyz2(10 << 4, 20 << 4, 0, false),
            gif::packed_rgbaq(0, 0, 0xff, 0x80),
            gif::packed_xyz2(14 << 4, 22 << 4, 0, false),
        ],
    );
    assert_eq!([at(&mut chip, 10, 20), at(&mut chip, 13, 21)], [0x0000_00ff; 2], "blue: the second corner's colour");
    assert_eq!([at(&mut chip, 14, 20), at(&mut chip, 10, 22), at(&mut chip, 9, 20)], [0; 3], "the right and bottom edges are outside");
}

#[test]
fn a_vertex_that_does_not_draw_and_one_that_does() {
    let mut chip = synthesizer(psm::CT32);
    let corners = [gif::packed_xyz2(0, 0, 0, false), gif::packed_xyz2(8 << 4, 8 << 4, 0, true)];
    feed(&mut chip, &[gif::tag(1, true, Some(gs::prim::SPRITE), gif::format::PACKED, &[reg::RGBAQ, reg::XYZ2, reg::XYZ2])]);
    feed(&mut chip, &[gif::packed_rgbaq(0, 0xff, 0, 0x80), corners[0], corners[1]]);
    assert_eq!(at(&mut chip, 4, 4), 0, "the last vertex was told not to draw");
    feed(&mut chip, &[gif::tag(1, true, Some(gs::prim::SPRITE), gif::format::PACKED, &[reg::RGBAQ, reg::XYZ2, reg::XYZ2])]);
    feed(&mut chip, &[gif::packed_rgbaq(0, 0xff, 0, 0x80), corners[0], gif::packed_xyz2(8 << 4, 8 << 4, 0, false)]);
    assert_eq!(at(&mut chip, 4, 4), 0x0000_ff00);
}

#[test]
fn a_register_list_writes_64_bits_a_register() {
    let mut chip = synthesizer(psm::CT32);
    feed(
        &mut chip,
        &[
            gif::tag(1, true, None, gif::format::REGLIST, &[reg::PRIM, reg::RGBAQ, reg::XYZ2, reg::XYZ2]),
            [gs::prim(gs::prim::SPRITE, 0), gs::rgbaq(0xff, 0xff, 0, 0x80, 0)],
            [gs::xyz(100 << 4, 100 << 4, 0), gs::xyz(102 << 4, 101 << 4, 0)],
        ],
    );
    assert_eq!([at(&mut chip, 100, 100), at(&mut chip, 101, 100), at(&mut chip, 102, 100)], [0x00ff_ff00, 0x00ff_ff00, 0]);
}

#[test]
fn an_image_transfer_fills_a_rectangle_of_the_buffer() {
    let mut chip = synthesizer(psm::CT32);
    feed(
        &mut chip,
        &[
            gif::ad_tag(4),
            gif::packed_ad(reg::BITBLTBUF, gs::bitbltbuf_to(0, 640, psm::CT32)),
            gif::packed_ad(reg::TRXPOS, gs::trxpos(0, 0, 50, 60)),
            gif::packed_ad(reg::TRXREG, gs::trxreg(2, 2)),
            gif::packed_ad(reg::TRXDIR, gs::TRXDIR_TO_CHIP),
            gif::image_tag(1),
            // Red and green on the first line, blue and white on the second, as the chip keeps them.
            [0x8000_ff00_8000_00ff, 0x80ff_ffff_80ff_0000],
        ],
    );
    assert_eq!(
        [at(&mut chip, 50, 60), at(&mut chip, 51, 60), at(&mut chip, 50, 61), at(&mut chip, 51, 61), at(&mut chip, 52, 60)],
        [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff, 0]
    );
}

#[test]
fn a_textured_sprite_reads_the_texture_tex0_names() {
    let mut chip = synthesizer(psm::CT32);
    // A 2 by 2 texture at block 0x2000, then a decal of it over four pixels.
    let texture =
        gs::Tex0 { block: 0x2000, buffer_width: 64, width_log2: 1, height_log2: 1, alpha: true, function: 1, ..gs::Tex0::default() };
    feed(
        &mut chip,
        &[
            gif::ad_tag(9),
            gif::packed_ad(reg::BITBLTBUF, gs::bitbltbuf_to(0x2000, 64, psm::CT32)),
            gif::packed_ad(reg::TRXPOS, gs::trxpos(0, 0, 0, 0)),
            gif::packed_ad(reg::TRXREG, gs::trxreg(2, 2)),
            gif::packed_ad(reg::TRXDIR, gs::TRXDIR_TO_CHIP),
            gif::packed_ad(reg::HWREG, 0x8000_ff00_8000_00ff),
            gif::packed_ad(reg::HWREG, 0x80ff_ffff_80ff_0000),
            gif::packed_ad(reg::TEX0_1, texture.bits()),
            gif::packed_ad(reg::PRIM, gs::prim(gs::prim::SPRITE, gs::prim::TEXTURED | gs::prim::TEXELS)),
            gif::packed_ad(reg::RGBAQ, gs::rgbaq(0x80, 0x80, 0x80, 0x80, 0)),
            gif::tag(2, true, None, gif::format::PACKED, &[reg::UV, reg::XYZ2]),
            gif::packed_uv(0, 0),
            gif::packed_xyz2(100 << 4, 100 << 4, 0, false),
            gif::packed_uv(2 << 4, 2 << 4),
            gif::packed_xyz2(104 << 4, 104 << 4, 0, false),
        ],
    );
    assert_eq!(
        [at(&mut chip, 100, 100), at(&mut chip, 103, 100), at(&mut chip, 100, 103), at(&mut chip, 103, 103)],
        [0x00ff_0000, 0x0000_ff00, 0x0000_00ff, 0x00ff_ffff]
    );
}

#[test]
fn the_status_keeps_its_events_until_a_one_takes_them_back() {
    let mut chip = Gs::new();
    chip.vblank();
    feed(&mut chip, &[gif::ad_tag(1), gif::packed_ad(reg::FINISH, 0)]);
    let status = u64::from(privileged::CSR);
    assert_eq!(chip.read(status) & gs::csr::EVENTS, gs::csr::FINISH | gs::csr::VSINT);
    chip.write(status, gs::csr::VSINT);
    assert_eq!(chip.read(status) & gs::csr::EVENTS, gs::csr::FINISH);
    let field = chip.read(status) & gs::csr::FIELD;
    chip.vblank();
    assert_ne!(chip.read(status) & gs::csr::FIELD, field, "the field turns over at each blank");
    chip.write(u64::from(privileged::IMR), gs::imr::ALL & !gs::imr::VSINT);
    assert!(chip.interrupt(), "the blank's event is not masked");
    chip.write(u64::from(privileged::IMR), gs::imr::ALL);
    assert!(!chip.interrupt());
}

#[test]
fn the_kernels_numbers_are_the_lifts() {
    let mut lift: Vec<(i32, &str)> = ee_syscalls().map(|call| (call.number, call.name)).collect();
    let mut ours = kernel::NAMES.to_vec();
    lift.sort_unstable();
    ours.sort_unstable();
    assert_eq!(ours, lift);
}
