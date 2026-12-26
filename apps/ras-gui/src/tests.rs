use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use super::{Job, Preview, State};
use crate::engine::Step;

fn frame(dir: &Path, n: u32, shade: u8) {
    image::RgbaImage::from_pixel(2, 1, image::Rgba([shade, 0, 0, 255])).save(dir.join(format!("frame-{n:05}.png"))).unwrap();
}

fn frames(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir).unwrap().flatten().map(|f| f.path()).collect()
}

#[test]
fn a_preview_shows_its_last_frame_and_keeps_none() {
    let dir = std::env::temp_dir().join(format!("ras-gui-preview-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let job = Job::start("frames", vec![Step { program: env!("CARGO").into(), args: vec!["--version".into()], dir: None }]);
    let from = Instant::now();
    while job.state() == State::Running && from.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(10));
    }
    for (n, shade) in [(1, 10), (2, 20), (3, 30)] {
        frame(&dir, n, shade);
    }
    let mut preview = Preview { job, dir: dir.clone(), read: Instant::now(), ended: false };
    assert!(preview.newest().is_none(), "the frames are not read at every repaint");
    std::thread::sleep(Duration::from_millis(210));
    let picture = preview.newest().unwrap();
    assert_eq!((picture.size, picture.pixels[0].r()), ([2, 1], 30));
    assert!(frames(&dir).is_empty() && preview.ended);
    drop(preview);
    assert!(!dir.exists(), "the frames' directory goes with the preview");
}
