//! A port's tables, read back as the lift they were written from.

use crate::tests::{AT, exe, program, rom};
use crate::{LiftOptions, Loaded, RaiseLevel, Whole};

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
