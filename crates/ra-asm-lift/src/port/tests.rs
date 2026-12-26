//! A port's tables, read back as the lift they were written from.

use crate::tests::{AT, exe, program, rom};
use crate::{LiftOptions, Loaded, RaiseLevel, Whole};

/// The program's own accesses take an address of the console, zero or sign extended, to its RAM,
/// and leave the run an address of this machine, whatever its low half looks like: Windows picks
/// where a port is loaded, and its own data can lie where that half reads as the console's.
#[test]
fn an_address_of_this_machine_is_not_the_consoles_ram() {
    let main = r"
int main(void) {
    ra_host.ram = 0x10000;
    ra_host.segments = 0x31;
    ra_host.fold = 0x1fffffff;
    ra_host.ram_limit = 0x800000;
    ra_host.ram_wrap = 0x1fffff;
    unsigned char *there = (unsigned char *)(uintptr_t)0x11000;
    if (ra_ram(0x80001000u, 4) != there || ra_ram(0xffffffff80001000u, 4) != there) return 1;
    if (ra_ram(0x1000u, 4) != there || ra_ram(0xffffffffa0201000u, 4) != there) return 2;
    if (ra_ram(0x7ff7a0001000u, 4) || ra_ram(0x7ff780001000u, 4) || ra_ram(0x7ff700001000u, 4)) return 3;
    return 0;
}
";
    let dir = std::env::temp_dir().join(format!("ra-port-address-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("a directory");
    let (source, exe) = (dir.join("address.c"), dir.join("address.exe"));
    std::fs::write(&source, format!("{}static ra_host_t ra_host;{}{main}", super::PRELUDE, super::ACCESSORS))
        .expect("the source is written");
    // The port's C is a Windows program's: elsewhere clang takes its `__declspec` only when asked.
    let built = std::process::Command::new("clang").args(["-O2", "-std=c23", "-fdeclspec", "-w"]).arg(&source).arg("-o").arg(&exe).output();
    let built = built.expect("clang runs");
    assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
    let ran = std::process::Command::new(&exe).status().expect("the program runs");
    std::fs::remove_dir_all(&dir).expect("the directory goes");
    assert_eq!(ran.code(), Some(0));
}

/// The tables a port holds give its run the lift the port was made with, the ROM's shell, a
/// loaded program and a record among its programs in RAM: the functions, the entry, each
/// program in RAM with its tag and its functions' ranges, the windows and the module. Reading
/// them back lifts nothing, and they write again as they were.
#[test]
fn port_tables_read_back_as_the_lift_without_lifting() {
    let image = ra_asm_pe::Image::parse(rom(&program(0x10, 1))).expect("the ROM parses");
    let game = Loaded::new(exe(&program(0x20, 2)), "program.exe", &[], &[]).expect("the program loads");
    let record = Loaded::recorded(AT, &program(0x30, 3), "loaded-1.exe", &[u64::from(AT)], &[]).expect("the record loads");
    let whole = Whole::lift_with(&image, &[game, record], LiftOptions::default(), RaiseLevel::Machine).expect("the lift");
    let lifted = &whole.lifted;
    let tables = super::tables(lifted);
    let lifts = crate::LIFTS.with(std::cell::Cell::get);
    assert!(lifts > 0, "the lift was not counted");
    let started = super::start(&tables).expect("the tables read back");
    assert_eq!(crate::LIFTS.with(std::cell::Cell::get), lifts, "the port's start lifted");
    assert_eq!(started.functions, lifted.functions);
    assert_eq!(started.entry, lifted.entry);
    assert!(lifted.resident.len() >= 3, "the shell, the program and the record are code in RAM: {}", lifted.resident.len());
    assert_eq!(started.resident, lifted.resident);
    assert_eq!(started.windows, lifted.windows);
    assert_eq!((started.bits, started.isa, started.standalone), (lifted.bits, lifted.isa, lifted.standalone));
    assert_eq!(started.module.to_ll(), lifted.module.to_ll(), "the module differs");
    assert_eq!(super::tables(&started), tables, "the tables write again otherwise");
}
