//! Runs a PlayStation 2 ROM on the whole machine in a window, with the keyboard or a gamepad as
//! the first pad: `ps2_window ROM`.

#[cfg(windows)]
fn main() {
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use ra_asm_platform::host::{Input as _, Video as _};
    use ra_asm_platform::ps2::{machine::Machine, sio2::Pad};
    use ra_asm_platform::window::{Shared, Window, windowed};

    let rom = std::fs::read(std::env::args().nth(1).expect("a ROM")).expect("the ROM reads");
    windowed();
    let mut window = Shared(Rc::new(RefCell::new(Window::open("PlayStation 2 BIOS").expect("a window"))));
    let mut machine = Machine::new(rom);
    machine.hardware.drivers.sio2.pads[0] = Some(Pad::default());
    let kept = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, Into::into).join("rhipper/asm/ps2-code");
    machine.compile_with(Box::new(ra_asm_port::ee::Beside::shown(&kept).expect("the compiler starts")));
    let (start, mut told) = (Instant::now(), 0);
    loop {
        let before = machine.hardware.frames;
        let mut turns = 0u32;
        while machine.hardware.frames == before {
            machine.turn();
            turns += 1;
            // A slow frame still answers the system, and sees a short press.
            if turns & 0xfff == 0 {
                if !window.idle() {
                    return;
                }
                poll(&mut machine, &mut window);
            }
        }
        poll(&mut machine, &mut window);
        if !window.present(&machine.hardware.gs.screen()) {
            return;
        }
        let frame = machine.hardware.frames;
        if start.elapsed() > Duration::from_secs(told * 5) {
            told += 1;
            println!("frame {frame}, {:.0} s", start.elapsed().as_secs_f64());
        }
    }

    fn poll(machine: &mut Machine, window: &mut Shared) {
        if let (Some(pad), Some(state)) = (&mut machine.hardware.drivers.sio2.pads[0], window.pad(0)) {
            pad.buttons = !state.buttons;
            pad.sticks = state.sticks;
        }
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("the window is for Windows only");
}
