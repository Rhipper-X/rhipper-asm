//! What the window keeps between two starts: the titles opened, the BIOS ROM and the theme, in
//! `rhipper/asm/window.json` under the user's data directory.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ra_asm_platform::{ps2, psx};
use serde::{Deserialize, Serialize};

/// The titles the library lists at most.
const KEPT: usize = 40;

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// The titles opened, the newest first.
    pub titles: Vec<PathBuf>,
    /// The BIOS ROM the PS1 titles boot through.
    pub bios: Option<PathBuf>,
    /// Whether they do: without it the engine answers the BIOS calls itself.
    pub use_bios: bool,
    /// The BIOS ROM the PS2 discs start from.
    pub ps2_bios: Option<PathBuf>,
    pub theme: String,
    /// What was chosen for a title, by its path. One that has everything as it comes is not here.
    pub options: BTreeMap<PathBuf, Options>,
}

/// What a person chooses for one title.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Options {
    /// How many pixels are drawn for each of the console's, across and down, where one was chosen.
    pub scale: Option<u8>,
}

/// The scales the PS1's renderer has, and the PS2's.
pub(crate) const SCALES: [u8; 5] = [1, 2, 4, 6, 8];
pub(crate) const PS2_SCALES: [u8; 4] = [1, 2, 4, 8];

impl Options {
    /// The scale chosen, or the console's usual one: the PS2 draws many times as much.
    pub(crate) fn scale(self, ps2: bool) -> u8 {
        self.scale.unwrap_or(if ps2 { 2 } else { 4 })
    }

    /// The environment that has a PS1 title run so, or a PS2 one.
    pub(crate) fn environment(self, ps2: bool) -> Vec<(&'static str, String)> {
        let scale = self.scale(ps2).to_string();
        if ps2 {
            // A window has the renderer with a scale unless another is named.
            return vec![(ps2::SCALE, scale)];
        }
        let mut all = vec![(psx::SCALE, scale)];
        // Only this renderer has a scale; one named for the window stays.
        if std::env::var_os(psx::RENDERER).is_none() {
            all.push((psx::RENDERER, "vulkan".to_owned()));
        }
        all
    }
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn file() -> PathBuf {
    let data = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("XDG_DATA_HOME")).map(PathBuf::from);
    data.unwrap_or_else(|| home().join(".local/share")).join("rhipper").join("asm").join("window.json")
}

/// Where the covers that were fetched are, a file a serial. One put there by hand is shown as well.
pub(crate) fn covers() -> PathBuf {
    file().with_file_name("covers")
}

/// Where the recompiled titles go, a directory each.
pub(crate) fn ports() -> PathBuf {
    home().join("Rhipper Asm")
}

impl Settings {
    /// The settings kept; the defaults when there are none or they do not read.
    pub(crate) fn load() -> Self {
        std::fs::read_to_string(file()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default()
    }

    pub(crate) fn save(&self) -> std::io::Result<()> {
        let file = file();
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(file, serde_json::to_string_pretty(self)?)
    }

    pub(crate) fn options(&self, path: &Path) -> Options {
        self.options.get(path).copied().unwrap_or_default()
    }

    pub(crate) fn choose(&mut self, path: &Path, options: Options) {
        if options == Options::default() {
            self.options.remove(path);
        } else {
            self.options.insert(path.to_owned(), options);
        }
    }

    /// Puts `path` at the head of the library. One that is listed keeps its place, so the list
    /// does not move under the pointer that chose it.
    pub(crate) fn opened(&mut self, path: &Path) {
        if self.titles.iter().any(|t| t == path) {
            return;
        }
        self.titles.insert(0, path.to_owned());
        self.titles.truncate(KEPT);
    }
}

#[cfg(test)]
mod tests {
    use super::{Options, Settings};
    use std::path::Path;

    #[test]
    fn a_choice_is_one_titles_and_the_usual_is_not_kept() {
        let mut settings: Settings = serde_json::from_str(r#"{ "theme": "", "titles": ["a"] }"#).unwrap();
        settings.choose(Path::new("a"), Options { scale: Some(8) });
        let kept: Settings = serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        let (chosen, usual) = (kept.options(Path::new("a")), kept.options(Path::new("b")));
        assert_eq!([chosen.scale(false), usual.scale(false), usual.scale(true)], [8, 4, 2]);
        assert!(chosen.environment(false).contains(&("PSX_SCALE", "8".to_owned())));
        assert_eq!(chosen.environment(true), [("PS2_SCALE", "8".to_owned())]);
        settings.choose(Path::new("a"), Options::default());
        assert!(settings.options.is_empty());
    }

    #[test]
    fn a_new_title_is_listed_first_and_once() {
        let mut settings = Settings::default();
        for path in ["a", "b", "a"] {
            settings.opened(Path::new(path));
        }
        assert_eq!(settings.titles, [Path::new("b"), Path::new("a")]);
    }
}
