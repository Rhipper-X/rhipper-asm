//! The controller both PlayStations take: its buttons and sticks as the host reads them, and the
//! byte protocol the console's serial port speaks with it. The first console drives the protocol
//! from its own registers; the second's pad library asks for the same report in one piece.

/// The buttons, a bit each, set while pressed: the order of the two button bytes of the report
/// (which carries them inverted).
pub const SELECT: u16 = 1 << 0;
pub const L3: u16 = 1 << 1;
pub const R3: u16 = 1 << 2;
pub const START: u16 = 1 << 3;
pub const UP: u16 = 1 << 4;
pub const RIGHT: u16 = 1 << 5;
pub const DOWN: u16 = 1 << 6;
pub const LEFT: u16 = 1 << 7;
pub const L2: u16 = 1 << 8;
pub const R2: u16 = 1 << 9;
pub const L1: u16 = 1 << 10;
pub const R1: u16 = 1 << 11;
pub const TRIANGLE: u16 = 1 << 12;
pub const CIRCLE: u16 = 1 << 13;
pub const CROSS: u16 = 1 << 14;
pub const SQUARE: u16 = 1 << 15;

/// The buttons by the names an input script writes them with.
pub const NAMES: [(&str, u16); 16] = [
    ("select", SELECT),
    ("l3", L3),
    ("r3", R3),
    ("start", START),
    ("up", UP),
    ("right", RIGHT),
    ("down", DOWN),
    ("left", LEFT),
    ("l2", L2),
    ("r2", R2),
    ("l1", L1),
    ("r1", R1),
    ("triangle", TRIANGLE),
    ("circle", CIRCLE),
    ("cross", CROSS),
    ("square", SQUARE),
];

/// The analog pad's mode button by the name a script writes it with.
pub const MODE: &str = "analog";

/// A controller at one moment: the buttons pressed, the two sticks, `0x80` at rest, and whether
/// the mode button (the one that turns the sticks on and off) is held.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct State {
    pub buttons: u16,
    /// The right stick's x and y, then the left's, as the analog report orders them.
    pub sticks: [u8; 4],
    pub mode: bool,
}

impl Default for State {
    fn default() -> Self {
        Self { buttons: 0, sticks: [0x80; 4], mode: false }
    }
}

impl State {
    /// The buttons of a script's `up+cross` form, [`MODE`] among them; `None` for a name that is
    /// no button.
    pub fn parse(text: &str) -> Option<Self> {
        let mut state = Self::default();
        for name in text.split('+').map(str::trim).filter(|n| !n.is_empty() && *n != "none") {
            if name.eq_ignore_ascii_case(MODE) {
                state.mode = true;
            } else {
                state.buttons |= NAMES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?.1;
            }
        }
        Some(state)
    }

    /// The bytes a poll answers after its header: the two button bytes, a clear bit for a pressed
    /// button, and the four stick bytes of the analog form. The stick buttons (L3, R3) answer
    /// released in the digital form, which has none.
    pub fn report(&self, analog: bool) -> Vec<u8> {
        let buttons = if analog { self.buttons } else { self.buttons & !(L3 | R3) };
        let mut out = (!buttons).to_le_bytes().to_vec();
        if analog {
            out.extend_from_slice(&self.sticks);
        }
        out
    }
}

/// The identifier of the digital pad, of the analog one with its sticks on, and of either in its
/// configuration mode.
pub const DIGITAL: u8 = 0x41;
pub const ANALOG: u8 = 0x73;
pub const CONFIGURATION: u8 = 0xf3;

/// One port's end of the serial protocol with an analog pad (the DualShock), which starts as the
/// digital one: the console sends a byte, the device answers with the byte it had ready and
/// acknowledges while it has more. A transfer is `01` (the pad's address), the command, then a
/// byte per answer: the identifier, `5a`, and the command's reply. The poll (`42`) and the entry
/// to the configuration (`43`) are answered always; the configuration's commands `40` to `4f`
/// only inside it, where they set the analog mode, lock the mode button and map the poll's bytes
/// to the two motors.
#[derive(Debug)]
pub struct Port {
    /// The bytes still to answer in this transfer.
    answer: std::collections::VecDeque<u8>,
    /// How many bytes of this transfer the console has sent: 0 before the address, 1 before the
    /// command.
    index: usize,
    /// This transfer's command, and its parameters: the bytes sent after the `5a`'s.
    command: u8,
    parameters: [u8; 6],
    /// The sticks are on: the poll answers `73` and its report carries them.
    analog: bool,
    /// The mode button is ignored: the configuration's command `44` locked it.
    locked: bool,
    /// Inside the configuration mode, and once entered it: the old way of driving the motor then
    /// no longer works.
    config: bool,
    configured: bool,
    /// The mode button as the last command found it, which switches on a press.
    held: bool,
    /// What each of the poll's parameters drives: `00` the small motor (its low bit), `01` the
    /// large one (its level), `ff` nothing.
    rumble: [u8; 6],
    /// The large motor's level and the small one's, and those last handed to the host.
    motors: [u8; 2],
    handed: [u8; 2],
}

impl Default for Port {
    fn default() -> Self {
        Self {
            answer: std::collections::VecDeque::new(),
            index: 0,
            command: 0,
            parameters: [0; 6],
            analog: false,
            locked: false,
            config: false,
            configured: false,
            held: false,
            rumble: [0xff; 6],
            motors: [0; 2],
            handed: [0; 2],
        }
    }
}

impl Port {
    /// Ends the transfer: the console dropped the port's select line.
    pub fn deselect(&mut self) {
        self.answer.clear();
        self.index = 0;
    }

    /// The device's answer to `sent` and whether it acknowledges; `pad` is what the port holds.
    /// The memory card's address (`81`) and an empty port answer nothing.
    pub fn exchange(&mut self, pad: Option<State>, sent: u8) -> (u8, bool) {
        let Some(pad) = pad else { return (0xff, false) };
        let index = self.index;
        self.index += 1;
        match index {
            0 => {
                if sent != 0x01 {
                    self.index = 0;
                    return (0xff, false);
                }
                (0xff, true)
            }
            1 => {
                self.mode_button(pad.mode);
                let identifier = if self.config {
                    CONFIGURATION
                } else if self.analog {
                    ANALOG
                } else {
                    DIGITAL
                };
                let Some(reply) = self.reply(pad, sent) else {
                    self.index = 0;
                    return (identifier, false);
                };
                self.command = sent;
                self.parameters = [0; 6];
                self.answer = std::iter::once(0x5a).chain(reply).collect();
                (identifier, true)
            }
            _ => {
                let byte = self.answer.pop_front().unwrap_or(0xff);
                if let Some(i) = index.checked_sub(3).filter(|&i| i < 6) {
                    self.parameters[i] = sent;
                    self.receive(i, sent);
                }
                let more = !self.answer.is_empty();
                if !more {
                    self.index = 0;
                }
                (byte, more)
            }
        }
    }

    /// The motors' levels, the large one's then the small one's, when they changed since the last
    /// time they were taken.
    pub fn motors(&mut self) -> Option<[u8; 2]> {
        if self.motors == self.handed {
            return None;
        }
        self.handed = self.motors;
        Some(self.motors)
    }

    /// A press of the mode button switches the sticks unless locked; like the pad's own reset, it
    /// stops the motors and unmaps them.
    fn mode_button(&mut self, pressed: bool) {
        if pressed && !self.held && !self.locked {
            self.analog = !self.analog;
            self.rumble = [0xff; 6];
            self.motors = [0; 2];
        }
        self.held = pressed;
    }

    /// The reply to `command` after the `5a`, or `None` for a command the pad does not answer.
    fn reply(&self, pad: State, command: u8) -> Option<Vec<u8>> {
        if !self.config {
            // The entry to the configuration answers as the poll does.
            return matches!(command, 0x42 | 0x43).then(|| pad.report(self.analog));
        }
        match command {
            // The poll inside the configuration carries the sticks even in the digital mode.
            0x42 => Some(pad.report(true)),
            0x45 => Some(vec![0x01, 0x02, u8::from(self.analog), 0x02, 0x01, 0x00]),
            0x4d => Some(self.rumble.to_vec()),
            0x40..=0x4f => Some(configuration(command, 0).to_vec()),
            _ => None,
        }
    }

    /// The parameter `i` of the transfer's command arrived.
    fn receive(&mut self, i: usize, byte: u8) {
        match (self.config, self.command, i) {
            (_, 0x42, _) => self.drive(i, byte),
            (false, 0x43, 0) => {
                if byte == 0x01 {
                    self.config = true;
                    self.configured = true;
                }
            }
            (true, 0x43, 0) => self.config = byte == 0x01,
            // The other values of the mode are ignored.
            (true, 0x44, 0) if byte < 2 => self.analog = byte == 0x01,
            (true, 0x44, 1) => self.locked = byte & 3 == 3,
            (true, 0x46 | 0x48 | 0x4c, 0) => {
                // The rest of the reply depends on the parameter just sent.
                self.answer = configuration(self.command, byte)[1..].iter().copied().collect();
            }
            (true, 0x4d, _) => self.rumble[i] = byte,
            _ => {}
        }
    }

    /// A poll's parameter `i` sets the motor it is mapped to. Before any configuration the one
    /// motor of the first analog pads answers its first two parameters: on while the first is
    /// `40` to `7f` and the second odd.
    fn drive(&mut self, i: usize, byte: u8) {
        if self.configured {
            match self.rumble[i] {
                0x00 => self.motors[1] = if byte & 1 == 0 { 0 } else { 0xff },
                0x01 => self.motors[0] = byte,
                _ => {}
            }
        } else if i == 1 {
            let on = self.parameters[0] & 0xc0 == 0x40 && byte & 1 != 0;
            self.motors[1] = if on { 0xff } else { 0 };
        }
    }
}

/// The reply of a configuration command that reads constants, after its `5a`; `parameter` is the
/// one sent first, which some of them answer by.
fn configuration(command: u8, parameter: u8) -> [u8; 6] {
    match (command, parameter) {
        (0x46, 0) => [0, 0, 0x01, 0x02, 0x00, 0x0a],
        (0x46, 1) => [0, 0, 0x01, 0x01, 0x01, 0x14],
        (0x47, _) => [0, 0, 0x02, 0x00, 0x01, 0x00],
        (0x48, 0 | 1) => [0, 0, 0, 0, 0x01, 0],
        (0x4c, 0) => [0, 0, 0, 0x04, 0, 0],
        (0x4c, 1) => [0, 0, 0, 0x07, 0, 0],
        _ => [0; 6],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_poll_answers_the_identifier_and_the_buttons_inverted() {
        let pad = State { buttons: CROSS | START, ..State::default() };
        let mut port = Port::default();
        let sent = [0x01, 0x42, 0x00, 0x00, 0x00];
        let got: Vec<(u8, bool)> = sent.iter().map(|&b| port.exchange(Some(pad), b)).collect();
        assert_eq!(got, [(0xff, true), (0x41, true), (0x5a, true), (0xf7, true), (0xbf, false)]);
        // The next transfer starts over.
        assert_eq!(port.exchange(Some(pad), 0x01), (0xff, true));
    }

    #[test]
    fn an_empty_port_and_a_memory_card_address_answer_nothing() {
        let mut port = Port::default();
        assert_eq!(port.exchange(None, 0x01), (0xff, false));
        assert_eq!(port.exchange(Some(State::default()), 0x81), (0xff, false));
    }

    #[test]
    fn a_script_names_buttons_joined_by_plus() {
        assert_eq!(State::parse("up+Cross").map(|s| s.buttons), Some(UP | CROSS));
        assert_eq!(State::parse("none").map(|s| s.buttons), Some(0));
        assert_eq!(State::parse("jump"), None);
        assert_eq!(State::parse("analog+start"), Some(State { buttons: START, mode: true, ..State::default() }));
    }

    fn transfer(port: &mut Port, pad: State, sent: &[u8]) -> Vec<(u8, bool)> {
        sent.iter().map(|&b| port.exchange(Some(pad), b)).collect()
    }

    /// The answers of a whole transfer: every byte acknowledged but the last.
    fn answered(bytes: &[u8]) -> Vec<(u8, bool)> {
        bytes.iter().enumerate().map(|(i, &b)| (b, i + 1 < bytes.len())).collect()
    }

    #[test]
    fn the_configuration_sets_the_analog_mode_locks_it_and_the_poll_carries_the_sticks() {
        let mut port = Port::default();
        let pad = State { buttons: CROSS | L3, sticks: [0x10, 0x20, 0xe0, 0xf0], mode: false };
        // The digital pad first: no sticks, no stick button.
        assert_eq!(transfer(&mut port, pad, &[0x01, 0x42, 0, 0, 0]), answered(&[0xff, 0x41, 0x5a, 0xff, 0xbf]));
        // Into the configuration, answered as a poll.
        assert_eq!(transfer(&mut port, pad, &[0x01, 0x43, 0, 0x01, 0]), answered(&[0xff, 0x41, 0x5a, 0xff, 0xbf]));
        // The analog mode, locked.
        let zeros = [0xff, 0xf3, 0x5a, 0, 0, 0, 0, 0, 0];
        assert_eq!(transfer(&mut port, pad, &[0x01, 0x44, 0, 0x01, 0x03, 0, 0, 0, 0]), answered(&zeros));
        assert_eq!(
            transfer(&mut port, pad, &[0x01, 0x45, 0, 0, 0, 0, 0, 0, 0]),
            answered(&[0xff, 0xf3, 0x5a, 0x01, 0x02, 0x01, 0x02, 0x01, 0x00])
        );
        assert_eq!(
            transfer(&mut port, pad, &[0x01, 0x46, 0, 0x01, 0, 0, 0, 0, 0]),
            answered(&[0xff, 0xf3, 0x5a, 0, 0, 0x01, 0x01, 0x01, 0x14])
        );
        // Out of it.
        assert_eq!(transfer(&mut port, pad, &[0x01, 0x43, 0, 0, 0, 0, 0, 0, 0]), answered(&zeros));
        let report = answered(&[0xff, 0x73, 0x5a, 0xfd, 0xbf, 0x10, 0x20, 0xe0, 0xf0]);
        assert_eq!(transfer(&mut port, pad, &[0x01, 0x42, 0, 0, 0, 0, 0, 0, 0]), report);
        // The mode button is locked out.
        let pressed = State { mode: true, ..pad };
        assert_eq!(transfer(&mut port, pressed, &[0x01, 0x42, 0, 0, 0, 0, 0, 0, 0]), report);
    }

    #[test]
    fn the_mode_button_switches_the_sticks_on_a_press() {
        let mut port = Port::default();
        let pressed = State { mode: true, ..State::default() };
        assert_eq!(port.exchange(Some(pressed), 0x01), (0xff, true));
        assert_eq!(port.exchange(Some(pressed), 0x42), (0x73, true));
        port.deselect();
        // Held, it switches nothing more.
        assert_eq!(transfer(&mut port, pressed, &[0x01, 0x42]), [(0xff, true), (0x73, true)]);
        port.deselect();
        assert_eq!(transfer(&mut port, State::default(), &[0x01, 0x42]), [(0xff, true), (0x73, true)]);
        port.deselect();
        assert_eq!(transfer(&mut port, pressed, &[0x01, 0x42]), [(0xff, true), (0x41, true)]);
    }

    #[test]
    fn the_motors_follow_the_poll_once_mapped() {
        let mut port = Port::default();
        let pad = State::default();
        // Before any configuration, the one motor of the old way.
        transfer(&mut port, pad, &[0x01, 0x42, 0, 0x40, 0x01]);
        assert_eq!(port.motors(), Some([0, 0xff]));
        assert_eq!(port.motors(), None, "handed once");
        transfer(&mut port, pad, &[0x01, 0x42, 0, 0, 0]);
        assert_eq!(port.motors(), Some([0, 0]));
        transfer(&mut port, pad, &[0x01, 0x43, 0, 0x01, 0]);
        // The map answers its old values.
        let old = transfer(&mut port, pad, &[0x01, 0x4d, 0, 0x00, 0x01, 0xff, 0xff, 0xff, 0xff]);
        assert_eq!(old, answered(&[0xff, 0xf3, 0x5a, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]));
        transfer(&mut port, pad, &[0x01, 0x43, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(port.motors(), None);
        transfer(&mut port, pad, &[0x01, 0x42, 0, 0x01, 0x80]);
        assert_eq!(port.motors(), Some([0x80, 0xff]));
        // The old way no longer drives the small one.
        transfer(&mut port, pad, &[0x01, 0x42, 0, 0x40, 0x01]);
        assert_eq!(port.motors(), Some([0x01, 0]));
    }
}
