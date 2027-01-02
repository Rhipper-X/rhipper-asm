//! The console as a whole, a picture at a time: the kernel run for a sixtieth of a second, what
//! the display shows then, the sound its output took, and the buttons held on the first pad.

use super::kernel::{Kernel, Outcome};
use crate::host::Frame;
use crate::pad;
use crate::play::Whole;

/// The picture while the system software has shown none: the size of the smallest mode.
const BLANK: (u32, u32) = (720, 480);

pub struct Console {
    pub kernel: Kernel,
    /// How many pictures' worth of time it has run.
    frames: u64,
    shown: Frame,
    /// Why it can go no further, once it cannot.
    pub stopped: Option<String>,
    /// The code its first process ended with, once it has.
    pub ended: Option<u64>,
}

impl Console {
    pub fn new(kernel: Kernel) -> Self {
        Self { kernel, frames: 0, shown: Frame::new(BLANK.0, BLANK.1), stopped: None, ended: None }
    }
}

impl Whole for Console {
    fn frame(&mut self) -> bool {
        self.frames += 1;
        match self.kernel.run(self.frames * 1_000_000_000 / 60) {
            Outcome::Time => {}
            Outcome::Exit(code) => {
                self.ended = Some(code);
                return false;
            }
            Outcome::Stopped(why) => {
                self.stopped = Some(why);
                return false;
            }
        }
        super::meters::frame(&self.kernel);
        if let Some(picture) = self.kernel.rsx_picture() {
            self.shown = picture;
        }
        true
    }

    fn picture(&self) -> Frame {
        self.shown.clone()
    }

    /// The first two of the output's eight channels, which are the left and the right.
    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        let mut heard = Vec::new();
        for block in self.kernel.sound.blocks.drain(..) {
            for sample in block.chunks_exact(32) {
                let channel = |at: usize| {
                    let level = f32::from_be_bytes([sample[at], sample[at + 1], sample[at + 2], sample[at + 3]]);
                    (level.clamp(-1.0, 1.0) * 32767.0) as i16
                };
                heard.push([channel(0), channel(4)]);
            }
        }
        (heard, 48_000)
    }

    /// The pad's buttons are in the order the older consoles' pads have them.
    fn hold(&mut self, port: usize, state: pad::State) {
        if port == 0 {
            self.kernel.pads.held = state.buttons;
        }
    }
}
