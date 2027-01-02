//! A whole console, run a picture at a time: in a window with its sound and its buttons, or with no
//! window for a number of pictures, which leaves pictures and the sound in files.

use std::path::Path;

use crate::host::Frame;
use crate::{pad, png};

/// A console that is all there: its processors, its memory and its devices.
pub trait Whole {
    /// Runs to the next picture; `false` once the console is off or can go no further.
    fn frame(&mut self) -> bool;

    fn picture(&self) -> Frame;

    /// Says whether the picture of the frames from here on is looked at. A console may leave
    /// unmade the picture of a frame that is not, where making it costs: each is looked at
    /// until this says otherwise.
    fn look(&mut self, _looked: bool) {}

    /// Shows the picture in a window of the host's, by its handle, from where the console keeps
    /// it, and gives whether it did. A console whose pictures the host's graphics processor
    /// holds shows them from there: its run asks for no [`Self::picture`], which would have
    /// each brought back to the host only to be sent out again.
    fn show(&mut self, _window: isize) -> bool {
        false
    }

    /// The window [`Self::show`] was given is about to close.
    fn leave(&mut self) {}

    /// The sound since the last time it was asked for, and how many samples of it a second has.
    fn sound(&mut self) -> (Vec<[i16; 2]>, u32);

    /// Holds a controller's buttons.
    fn hold(&mut self, port: usize, state: pad::State);

    /// The buttons no controller has, each by the key of a window it is on: the key's number, then
    /// the button's own.
    fn keys(&self) -> &'static [(i32, u32)] {
        &[]
    }

    /// Holds those of `keys` that are down.
    fn hold_keys(&mut self, _buttons: u32) {}

    /// Writes what the console keeps while it is off.
    fn save(&self) -> Result<(), String> {
        Ok(())
    }
}

/// What a run without a window is asked for.
#[derive(Debug, Default)]
pub struct Quiet<'a> {
    pub frames: u64,
    /// The buttons of a controller from a picture on, in the order of the pictures.
    pub pads: &'a [(u64, usize, pad::State)],
    pub pictures: Option<&'a Path>,
    pub sound: Option<&'a Path>,
}

/// A WAV file of the sound.
pub fn wave(heard: &[[i16; 2]], rate: u32) -> Vec<u8> {
    let size = heard.len() as u32 * 4;
    let mut out = Vec::with_capacity(size as usize + 44);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(size + 36).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    for word in [16, 2 << 16 | 1, rate, rate * 4, 16 << 16 | 4] {
        out.extend_from_slice(&u32::to_le_bytes(word));
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size.to_le_bytes());
    heard.iter().flatten().for_each(|sample| out.extend_from_slice(&sample.to_le_bytes()));
    out
}

/// Runs with no window, and gives how many pictures there were.
pub fn quiet(console: &mut dyn Whole, options: &Quiet<'_>) -> Result<u64, String> {
    let failed = |path: &Path, error: std::io::Error| format!("{}: {error}", path.display());
    if let Some(folder) = options.pictures {
        std::fs::create_dir_all(folder).map_err(|error| failed(folder, error))?;
    }
    let mut pads = options.pads.iter().peekable();
    let (mut heard, mut rate) = (Vec::new(), 0);
    let mut done = 0;
    while done < options.frames {
        while let Some((_, port, state)) = pads.next_if(|(at, ..)| *at <= done) {
            console.hold(*port, *state);
        }
        // Without a folder for them, only the last picture is anybody's to look at.
        console.look(options.pictures.is_some() || done + 1 >= options.frames);
        let on = console.frame();
        let (sound, of) = console.sound();
        if options.sound.is_some() {
            heard.extend(sound);
            rate = of;
        }
        if let Some(folder) = options.pictures {
            let path = folder.join(format!("frame-{done}.png"));
            std::fs::write(&path, png::encode(&console.picture())).map_err(|error| failed(&path, error))?;
        }
        done += 1;
        if !on {
            break;
        }
    }
    if let Some(path) = options.sound {
        std::fs::write(path, wave(&heard, rate)).map_err(|error| failed(path, error))?;
    }
    Ok(done)
}

/// Runs in a window until that is closed or the console goes off. The keys are those of
/// [`crate::window`], with `I`, `J`, `K`, `L` for the right stick.
#[cfg(windows)]
pub fn windowed(console: &mut dyn Whole, title: &str) -> Result<(), String> {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::host::{Audio, Input};
    use crate::window::{self, Shared, Window};

    window::windowed();
    let shared = Rc::new(RefCell::new(Window::open(title).ok_or("there is no desktop to open a window on")?));
    let mut host = Shared(shared.clone());
    let handle = shared.borrow().handle();
    loop {
        let on = console.frame();
        let (sound, rate) = console.sound();
        host.play(&sound, rate);
        if !shared.borrow_mut().answer() {
            break;
        }
        // A console that shows its picture itself is asked for none from then on; one that
        // does not, or cannot this once, has the window draw the picture it gives.
        let shown = console.show(handle);
        if !shown {
            shared.borrow_mut().draw(&console.picture());
        }
        console.look(!shown);
        shared.borrow_mut().pace();
        if !on {
            break;
        }
        for port in 0..2 {
            let mut state = host.pad(port).unwrap_or_default();
            if port == 0 {
                let window = shared.borrow();
                let lean = |less: i32, more: i32| match (window.holds(less), window.holds(more)) {
                    (true, false) => Some(0),
                    (false, true) => Some(0xff),
                    _ => None,
                };
                state.sticks[2] = lean(0x4a, 0x4c).unwrap_or(state.sticks[2]);
                state.sticks[3] = lean(0x49, 0x4b).unwrap_or(state.sticks[3]);
                let down = console.keys().iter().filter(|(key, _)| window.holds(*key)).fold(0, |all, (_, button)| all | button);
                drop(window);
                console.hold_keys(down);
            }
            console.hold(port, state);
        }
    }
    // What the console made to show in the window goes before the window does.
    console.leave();
    Ok(())
}

#[cfg(not(windows))]
pub fn windowed(_: &mut dyn Whole, _: &str) -> Result<(), String> {
    Err("there is no window for this system yet: --frames runs without one".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Counts its pictures, and goes off after five.
    #[derive(Default)]
    struct Counts {
        at: u64,
        held: Vec<(u64, usize, u16)>,
    }

    impl Whole for Counts {
        fn frame(&mut self) -> bool {
            self.at += 1;
            self.at < 5
        }

        fn picture(&self) -> Frame {
            Frame::new(2, 2)
        }

        fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
            (vec![[1, -1]; 3], 8000)
        }

        fn hold(&mut self, port: usize, state: pad::State) {
            self.held.push((self.at, port, state.buttons));
        }
    }

    #[test]
    fn a_quiet_run_holds_the_buttons_at_their_pictures() {
        let start = pad::State { buttons: pad::START, ..pad::State::default() };
        let pads = [(0, 0, start), (3, 1, pad::State::default())];
        let mut console = Counts::default();
        assert_eq!(quiet(&mut console, &Quiet { frames: 4, pads: &pads, ..Quiet::default() }), Ok(4));
        assert_eq!(console.held, [(0, 0, pad::START), (3, 1, 0)]);
        assert_eq!(quiet(&mut console, &Quiet { frames: 9, ..Quiet::default() }), Ok(1), "it goes off");
    }

    #[test]
    fn a_wave_says_its_size() {
        let wave = wave(&[[1, 2], [3, 4]], 44100);
        assert_eq!((wave.len(), &wave[..4], wave[40]), (52, &b"RIFF"[..], 8));
    }
}
