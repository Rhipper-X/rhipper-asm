//! The cover of a disc's box, by the disc's serial: from the directory the window keeps them in,
//! or, the first time, from a public collection. The serial is all that is sent.

use std::path::Path;
use std::process::Stdio;

use crate::{engine, settings};

/// Where the collection has the cover of `serial`, a disc of the first console or the `second`.
fn address(serial: &str, second: bool) -> String {
    let console = if second { "ps2" } else { "psx" };
    format!("https://raw.githubusercontent.com/xlenore/{console}-covers/main/covers/default/{serial}.jpg")
}

fn decoded(bytes: &[u8]) -> Option<egui::ColorImage> {
    let rgba = image::load_from_memory(bytes).ok()?.thumbnail(512, 512).to_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// What is at `address`, by the system's curl; `None` when there is no such file, or no network.
fn fetched(address: &str) -> Option<Vec<u8>> {
    let mut curl = engine::quiet(Path::new("curl"));
    curl.args(["--silent", "--fail", "--location", "--proto", "=https", "--proto-redir", "=https"]);
    curl.args(["--max-time", "20", "--max-filesize", "8000000", address]);
    let out = curl.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then_some(out.stdout)
}

/// The cover of the disc `serial`, which is kept once it was fetched.
pub(crate) fn of(serial: &str, second: bool) -> Option<egui::ColorImage> {
    let file = settings::covers().join(format!("{serial}.jpg"));
    if let Some(cover) = std::fs::read(&file).ok().and_then(|bytes| decoded(&bytes)) {
        return Some(cover);
    }
    let bytes = fetched(&address(serial, second))?;
    let cover = decoded(&bytes)?;
    // One that cannot be kept is fetched again the next time.
    let _ = std::fs::create_dir_all(settings::covers()).and_then(|()| std::fs::write(&file, &bytes));
    Some(cover)
}

#[cfg(test)]
mod tests {
    use super::{address, decoded};

    #[test]
    fn each_console_has_its_own_collection() {
        assert!(address("SLUS-12345", false).ends_with("/psx-covers/main/covers/default/SLUS-12345.jpg"));
        assert!(address("SLUS-12345", true).ends_with("/ps2-covers/main/covers/default/SLUS-12345.jpg"));
    }

    #[test]
    fn a_page_in_a_covers_place_is_none() {
        assert!(decoded(b"<html>not found</html>").is_none());
    }
}
