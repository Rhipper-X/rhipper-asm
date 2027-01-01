//! A console as someone has it: the machine with what it keeps while it is off (its flash, what its
//! battery holds, its memory stick) in files, and its buttons by a controller's.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use super::machine::Machine;
use super::{HEIGHT, WIDTH, stick};
use crate::host::Frame;
use crate::pad;
use crate::play::Whole;

/// The size of a memory stick made anew, in megabytes.
const STICK: usize = 64;

/// The buttons of a controller that are the console's own, with their bits.
const BUTTONS: [(u16, u32); 12] = [
    (pad::UP, 0),
    (pad::RIGHT, 1),
    (pad::DOWN, 2),
    (pad::LEFT, 3),
    (pad::TRIANGLE, 4),
    (pad::CIRCLE, 5),
    (pad::CROSS, 6),
    (pad::SQUARE, 7),
    (pad::SELECT, 8),
    (pad::L1, 9),
    (pad::R1, 10),
    (pad::START, 11),
];

/// Where the console keeps its things; one with no place forgets them.
#[derive(Debug, Clone, Default)]
pub struct Places {
    pub flash: Option<PathBuf>,
    pub stick: Option<PathBuf>,
    /// A folder whose files a new memory stick has on it.
    pub on_stick: Option<PathBuf>,
}

pub struct Console {
    pub machine: Machine,
    places: Places,
    /// The buttons no controller has, that are held.
    others: u32,
}

/// The console's own buttons by the keys of a window: `Home`, `N` its note, `-` and `+` its volume.
const KEYS: [(i32, u32); 4] = [(0x24, 1 << 12), (0x4e, 1 << 19), (0xbd, 1 << 17), (0xbb, 1 << 16)];

/// The home button, which is on the left stick of a controller.
const HOME: u32 = 1 << 12;

/// The files of a folder and the folders in it, each with the partition they are for.
pub fn files(root: &Path, partition: usize) -> Result<Vec<(usize, String, Vec<u8>)>, String> {
    let mut out = Vec::new();
    inside(root, partition, "", &mut out).map_err(|error| format!("{}: {error}", root.display()))?;
    Ok(out)
}

fn inside(root: &Path, partition: usize, at: &str, out: &mut Vec<(usize, String, Vec<u8>)>) -> std::io::Result<()> {
    let mut entries = std::fs::read_dir(root.join(at))?.collect::<Result<Vec<_>, _>>()?;
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let path = format!("{at}{}", entry.file_name().to_string_lossy());
        if entry.path().is_dir() {
            out.push((partition, format!("{path}/"), Vec::new()));
            inside(root, partition, &format!("{path}/"), out)?;
        } else {
            out.push((partition, path, std::fs::read(entry.path())?));
        }
    }
    Ok(())
}

/// A file's bytes, or nothing where there is no such file yet.
fn kept(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// Writes a file whole or not at all: beside its place first, then into it.
fn keep(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut beside = path.as_os_str().to_owned();
    beside.push(OsStr::new(".new"));
    std::fs::write(&beside, bytes).and_then(|()| std::fs::rename(&beside, path)).map_err(|error| format!("{}: {error}", path.display()))
}

/// What is in the names of files that only later models have, for a second media processor, a
/// microphone or a tuner.
const OF_LATER_MODELS: [&str; 4] = ["me_t2img", "me_sdimg", "skype", "oneseg"];

/// Whether a file of the flash is another model's than the first: `kd/pspbtcnf_02g.bin`. The files
/// of every model were unpacked into one folder, and a console has its own only: all of them do not
/// fit on the first model's flash.
fn of_another_model(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.ends_with(".img.2") || OF_LATER_MODELS.iter().any(|part| name.contains(part)) {
        return true;
    }
    let model = |at: usize| name.get(at + 1..at + 4).filter(|text| text.ends_with('g') && text[..2].bytes().all(|b| b.is_ascii_digit()));
    name.match_indices('_').filter_map(|(at, _)| model(at)).any(|model| model != "01g")
}

/// The files on the flash of a console of the first model with the firmware unpacked into `folder`.
pub fn flash(folder: &Path) -> Result<Vec<(usize, String, Vec<u8>)>, String> {
    let mut all = flash_at(&folder.join("F0"))?;
    // A new console has nothing on its second partition.
    let mut second = files(&folder.join("F1"), 1).unwrap_or_default();
    second.retain(|(_, path, _)| !of_another_model(path));
    all.extend(second);
    Ok(all)
}

/// The files of the first model on the first partition of a flash whose root is `root`.
pub fn flash_at(root: &Path) -> Result<Vec<(usize, String, Vec<u8>)>, String> {
    let mut all = files(root, 0)?;
    all.retain(|(_, path, _)| !of_another_model(path));
    Ok(all)
}

/// The start-up program of the firmware unpacked into `folder`, and the path on its flash of the
/// list of modules it starts for the menu. The first revisions have one program and a text list;
/// the later ones have a program and a table for each model, of which this is the first's.
pub fn start_up(folder: &Path) -> Result<(Vec<u8>, &'static str), String> {
    Ok((stage(folder)?, list(&folder.join("F0"))))
}

/// The start-up program of the firmware unpacked into `folder`.
pub fn stage(folder: &Path) -> Result<Vec<u8>, String> {
    let program = |name: &str| kept(&folder.join("PSARDUMPER").join(name));
    match program("reboot.bin")? {
        Some(stage) => Ok(stage),
        None => program("reboot_01g.bin")?.ok_or_else(|| format!("{}: no start-up program", folder.display())),
    }
}

/// The path of the list of modules that the flash whose root is `root` starts for the menu.
pub fn list(root: &Path) -> &'static str {
    if root.join("kd/pspbtcnf.bin").is_file() { "/kd/pspbtcnf.bin" } else { "/kd/pspbtcnf.txt" }
}

impl Console {
    /// The console with the firmware that was unpacked into `folder`, started for its menu.
    pub fn open(folder: &Path, places: Places) -> Result<Self, String> {
        let (stage, list) = start_up(folder)?;
        Self::with(&stage, &flash(folder)?, list, places)
    }

    /// The console with the files `all` on its flash, started by `stage` for the menu of `list`.
    pub fn with(stage: &[u8], all: &[(usize, String, Vec<u8>)], list: &str, places: Places) -> Result<Self, String> {
        let mut machine = Machine::new(stage, all, list)?;
        if let Some(path) = &places.stick {
            let image = if let Some(image) = kept(path)? {
                image
            } else {
                let on_it = places.on_stick.as_ref().map_or_else(|| Ok(Vec::new()), |folder| files(folder, 0))?;
                stick::formatted(STICK, on_it.iter().map(|(_, path, bytes)| (path.as_str(), bytes.as_slice())))?
            };
            machine.insert(image);
        }
        if let Some(path) = &places.flash {
            if let Some(image) = kept(path)?
                && !machine.hardware.nand.restore(&image)
            {
                return Err(format!("{}: not the image of this console's flash", path.display()));
            }
            let battery = path.with_extension("battery");
            if let Some(held) = kept(&battery)? {
                let held = held.as_slice().try_into().map_err(|_| format!("{}: not what a battery keeps", battery.display()))?;
                // The clock went on while the console was off.
                let since = battery.metadata().ok().and_then(|data| data.modified().ok()?.elapsed().ok());
                machine.hardware.syscon.restore(held, since.map_or(0, |time| time.as_secs() as u32));
            }
        }
        Ok(Self { machine, places, others: 0 })
    }
}

impl Whole for Console {
    /// Runs to the next blank; `false` once the console is off or can go no further.
    fn frame(&mut self) -> bool {
        let now = self.machine.hardware.blanks;
        while self.machine.hardware.blanks == now {
            self.machine.step();
        }
        !self.machine.hardware.syscon.off && self.machine.core.unknown.is_none()
    }

    fn sound(&mut self) -> (Vec<[i16; 2]>, u32) {
        let sound = &mut self.machine.hardware.sound;
        (std::mem::take(&mut sound.heard), sound.rate())
    }

    fn keys(&self) -> &'static [(i32, u32)] {
        &KEYS
    }

    fn hold_keys(&mut self, buttons: u32) {
        self.others = buttons;
    }

    fn hold(&mut self, port: usize, state: pad::State) {
        if port != 0 {
            return;
        }
        let others = self.others | if state.buttons & pad::L3 != 0 { HOME } else { 0 };
        let syscon = &mut self.machine.hardware.syscon;
        syscon.down = BUTTONS.iter().filter(|(button, _)| state.buttons & button != 0).fold(others, |all, (_, bit)| all | 1 << bit);
        syscon.stick = [state.sticks[2], state.sticks[3]];
    }

    /// The picture the display shows, black while it is off.
    fn picture(&self) -> Frame {
        let turned = |pixel: u32| pixel >> 16 & 0xff | pixel & 0xff00 | (pixel & 0xff) << 16;
        self.machine.hardware.picture().map_or_else(
            || Frame::new(WIDTH, HEIGHT),
            |pixels| Frame { width: WIDTH, height: HEIGHT, pixels: pixels.into_iter().map(turned).collect() },
        )
    }

    fn save(&self) -> Result<(), String> {
        let hardware = &self.machine.hardware;
        if let Some(path) = &self.places.flash {
            keep(path, &hardware.nand.image())?;
            keep(&path.with_extension("battery"), &hardware.syscon.kept())?;
        }
        if let Some(path) = &self.places.stick {
            keep(path, hardware.stick.image())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psp::syscon;

    #[test]
    fn the_keys_are_the_buttons_no_controller_has() {
        assert_eq!(KEYS.map(|(_, button)| button), ["home", "note", "volume-down", "volume-up"].map(syscon::named));
    }

    #[test]
    fn every_button_is_the_one_of_its_name() {
        for (button, bit) in BUTTONS {
            let name = pad::NAMES.iter().find(|(_, other)| *other == button).unwrap().0;
            let name = match name {
                "l1" => "l",
                "r1" => "r",
                name => name,
            };
            assert_eq!(syscon::named(name), 1 << bit, "{name}");
        }
    }

    #[test]
    fn a_console_has_the_files_of_its_own_model() {
        assert!(
            ["kd/resource/meimg.img.2", "vsh/module/skype_main.prx", "kd/pspbtcnf_02g.bin", "kd/a_11g.prx", "vsh/x_04g_y.rco"]
                .iter()
                .all(|path| of_another_model(path))
        );
        assert!(
            !["kd/loadexec_01g.prx", "kd/pspbtcnf.bin", "kd_02g/a.prx", "a_big.prx", "é_é.prx"].iter().any(|path| of_another_model(path))
        );
    }

    #[test]
    fn a_file_is_replaced_whole() {
        let folder = std::env::temp_dir().join(format!("ra-psp-console-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("flash.bin");
        assert_eq!(kept(&path), Ok(None));
        keep(&path, b"one").unwrap();
        keep(&path, b"two").unwrap();
        assert_eq!(kept(&path), Ok(Some(b"two".to_vec())));
        assert_eq!(files(&folder, 1).unwrap().len(), 1, "nothing is left beside it");
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
