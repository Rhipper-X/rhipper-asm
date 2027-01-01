//! The host console through the trait: each capability, and each capability taken away.

#![cfg(feature = "std")]

mod common;

use std::sync::OnceLock;

use common::Temp;
use ra_asm_sdk::host::Host;
use ra_asm_sdk::{Bare, Console, Error, PixelFormat, caps, open};

#[test]
fn memory() {
    let temp = Temp::new("memory");
    common::memory(&common::host(&temp));
}

#[test]
fn time() {
    let temp = Temp::new("time");
    let host = common::host(&temp);
    assert_eq!(host.clock_us(), Ok(0));
    common::time(&host, &host);
}

#[test]
fn the_real_clock_never_goes_back() {
    let host = Host::new();
    let first = host.clock_us().unwrap();
    host.sleep_us(1).unwrap();
    host.advance(1_000_000);
    let second = host.clock_us().unwrap();
    assert!(second >= first);
    assert!(second < 1_000_000_000, "advance is for the manual clock alone");
}

#[test]
fn files() {
    let temp = Temp::new("files");
    common::files(&common::host(&temp));
}

#[test]
fn frame() {
    let temp = Temp::new("frame");
    let host = common::host(&temp);
    common::frame(&host, &host);
}

#[test]
fn sound() {
    let temp = Temp::new("sound");
    let host = common::host(&temp);
    common::sound(&host, &host);
}

#[test]
fn input() {
    let temp = Temp::new("input");
    let host = common::host(&temp);
    common::input(&host, &host);
}

#[test]
fn log() {
    let temp = Temp::new("log");
    let host = common::host(&temp);
    common::log(&host, &host);
}

static THREADED: OnceLock<Host> = OnceLock::new();

extern "C" fn entry(arg: usize) {
    common::worker(THREADED.get().unwrap(), arg);
}

#[test]
fn threads() {
    let host = THREADED.get_or_init(|| Host::new().manual_clock());
    common::threads(host, entry);
}

#[test]
fn a_console_with_nothing_answers_unsupported() {
    common::absent(&Bare);
    common::absent(&Host::new().without(u32::MAX));
}

#[test]
fn one_capability_taken_away_leaves_the_rest() {
    let temp = Temp::new("partial");
    let host = common::host(&temp).without(caps::SOUND | caps::PALETTE | caps::SLEEP);
    let info = host.info();
    assert!(info.has(caps::FILES | caps::FRAME | caps::CLOCK));
    assert!(!info.has(caps::SOUND) && !info.has(caps::PALETTE) && !info.has(caps::SLEEP));

    assert_eq!(host.sound_open(44_100, 2), Err(Error::Unsupported));
    assert_eq!(host.sleep_us(5), Err(Error::Unsupported));
    assert_eq!(host.clock_us(), Ok(0));
    assert_eq!(host.frame_set_mode(8, 8, PixelFormat::INDEXED8), Err(Error::Unsupported));
    assert_eq!(host.frame_set_palette(&[0]), Err(Error::Unsupported));
    assert!(host.frame_set_mode(8, 8, PixelFormat::RGBA5551).is_ok());
    let file = host.file_open("disc:/hello.txt", open::READ).unwrap();
    assert_eq!(host.file_close(file), Ok(()));
}

#[test]
fn errors_keep_their_numbers() {
    for (index, error) in Error::ALL.into_iter().enumerate() {
        assert_eq!(error.code(), -(index as i32 + 1));
        assert_eq!(Error::from_code(error.code()), Some(error));
        assert_ne!(error.to_string(), "");
    }
    assert_eq!(Error::from_code(0), None);
    assert_eq!(Error::from_code(3), None);
    assert_eq!(Error::from_code(-9999), Some(Error::Io));
}
