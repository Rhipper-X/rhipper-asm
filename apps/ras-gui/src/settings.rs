//! What the window keeps between two starts: the titles opened, the BIOS ROM and the theme, in
//! `rhipper/asm/window.json` under the user's data directory.

use std::path::{Path, PathBuf};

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
}

fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| PathBuf::from("."))
}

fn file() -> PathBuf {
    let data = std::env::var_os("LOCALAPPDATA").or_else(|| std::env::var_os("XDG_DATA_HOME")).map(PathBuf::from);
    data.unwrap_or_else(|| home().join(".local/share")).join("rhipper").join("asm").join("window.json")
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
    use super::Settings;
    use std::path::Path;

    #[test]
    fn a_new_title_is_listed_first_and_once() {
        let mut settings = Settings::default();
        for path in ["a", "b", "a"] {
            settings.opened(Path::new(path));
        }
        assert_eq!(settings.titles, [Path::new("b"), Path::new("a")]);
    }
}
