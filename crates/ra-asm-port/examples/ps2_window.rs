//! Runs a PlayStation 2 ROM on the whole machine in a window, with the keyboard or a gamepad as
//! the first pad: `ps2_window ROM [DISC]`.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use ra_asm_platform::ps2::{machine::Machine, sio2::Pad};

    let mut machine = Machine::new(std::fs::read(std::env::args().nth(1).expect("a ROM"))?);
    machine.hardware.drivers.sio2.pads[0] = Some(Pad::default());
    ra_asm_port::ee::whole::load(&mut machine, std::env::args_os().nth(2).as_deref().map(std::path::Path::new))?;
    let kept = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, Into::into).join("rhipper/asm/ps2-code");
    let [main, drivers] = ra_asm_port::ee::Beside::shown(&kept)?;
    machine.compile_with(Box::new(main));
    machine.compile_drivers_with(Box::new(drivers));
    machine.compile_programs_with(ra_asm_port::ee::vectors::Programs::both(&kept)?);
    ra_asm_port::ee::whole::play(&mut machine)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("the window is for Windows only");
}
