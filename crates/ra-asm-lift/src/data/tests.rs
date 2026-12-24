use ra_asm_ir::{Callee, Cast, FnType, Function, FunctionBuilder, Inst, Operand, Terminator, Type};

use super::{Devices, device_accesses};
use crate::{LiftOptions, RaiseLevel, X87Unit};

fn draw_psx() -> ra_asm_pe::Image {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin/draw_psx.exe");
    ra_asm_pe::load(&path).unwrap()
}

/// The calls of `f` on the platform runtime, each with its register.
fn device_calls(f: &Function) -> Vec<(String, Operand)> {
    f.blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match &i.inst {
            Inst::Call { callee: Callee::Direct(name), args, .. } if name.starts_with("ra_") => {
                Some((name.clone(), args.first()?.1.clone()))
            }
            _ => None,
        })
        .collect()
}

/// A `PlayStation` program's ports are its devices' registers, called by the device's name at
/// the access's width through any of the three segments; the scratchpad below them, which the
/// same `0x1f80` base reaches, a port no device holds and the RAM stay loads and stores.
#[test]
fn psx_devices_are_called_by_name_and_the_scratchpad_stays_memory() {
    let devices = Devices::of(&draw_psx()).expect("the PlayStation's devices");
    let mut b = FunctionBuilder::new("f", FnType::new(Type::Void, vec![]), &[]);
    let entry = b.block("entry");
    let pointer = |b: &mut FunctionBuilder, address: i128, hint: &str| {
        b.cast(entry, Cast::IntToPtr, Type::I64, Operand::Int(address), Type::Ptr, hint)
    };
    let scratchpad = pointer(&mut b, 0x1f80_0010, "scratchpad");
    let word = b.load(entry, Type::Int(32), scratchpad, "word");
    let gp1 = pointer(&mut b, 0xbf80_1814, "gp1");
    b.store(entry, Type::Int(32), word, gp1);
    b.load(entry, Type::Int(16), Operand::Int(0x1f80_1074), "mask");
    let joy = pointer(&mut b, 0x9f80_1040, "joy");
    b.store(entry, Type::Int(8), Operand::Int(1), joy);
    let unheld = pointer(&mut b, 0xbf80_1200, "unheld");
    b.load(entry, Type::Int(32), unheld, "unheld");
    let ram = pointer(&mut b, 0x8000_1000, "ram");
    b.load(entry, Type::Int(32), ram, "ram");
    b.terminate(entry, Terminator::Ret(None));
    let mut f = b.finish();

    let declared: Vec<String> = device_accesses(&mut f, &devices).into_iter().map(|d| d.name).collect();
    assert_eq!(declared, ["ra_gpu_write32", "ra_irq_read16", "ra_joy_write8"]);
    let called = device_calls(&f);
    assert_eq!(
        called,
        [
            ("ra_gpu_write32".to_owned(), Operand::Int(0x1f80_1814)),
            ("ra_irq_read16".to_owned(), Operand::Int(0x1f80_1074)),
            ("ra_joy_write8".to_owned(), Operand::Int(0x1f80_1040)),
        ]
    );
    let gpu = f.blocks[0].instrs.iter().find_map(|i| match &i.inst {
        Inst::Call { callee: Callee::Direct(name), args, .. } if name == "ra_gpu_write32" => Some(args.clone()),
        _ => None,
    });
    assert_eq!(gpu.and_then(|args| args.get(1).cloned()), Some((Type::Int(32), Operand::Local(word))), "the store's value goes to the GPU");
    let loads = f.blocks[0].instrs.iter().filter(|i| matches!(i.inst, Inst::Load { .. })).count();
    assert_eq!(loads, 3, "the scratchpad's, the unheld port's and the RAM's loads stay");
}

/// The drawing fixture raised to the ABI level reads and writes the GPU's and the DMA
/// controller's registers by name, and keeps no load or store of a device register.
#[test]
fn draw_psx_devices_are_read_and_written_by_name() {
    let image = draw_psx();
    let analysis = ra_asm_analysis::analyze(&image);
    let mut lifted = crate::lift_with(&image, &analysis, LiftOptions { standalone: true, x87: X87Unit::Double });
    let options = lifted.raise_options(RaiseLevel::Abi);
    crate::raise(&mut lifted.module, &lifted.roots, options);
    let devices = lifted.devices.expect("the PlayStation's devices");

    let called: Vec<(String, Operand)> = lifted.module.functions.iter().flat_map(device_calls).collect();
    for (name, register) in
        [("ra_gpu_write32", 0x1f80_1814), ("ra_gpu_read32", 0x1f80_1814), ("ra_dma_write32", 0x1f80_10a0), ("ra_dma_read32", 0x1f80_10a8)]
    {
        assert!(called.contains(&(name.to_owned(), Operand::Int(register))), "no {name}({register:#x}) in {called:?}");
        assert!(lifted.module.declarations.iter().any(|d| d.name == name), "{name} is not declared");
    }
    for f in &lifted.module.functions {
        let pointers: std::collections::HashMap<ra_asm_ir::ValueId, u64> = f
            .blocks
            .iter()
            .flat_map(|b| &b.instrs)
            .filter_map(|i| match (i.result, &i.inst) {
                (Some(v), Inst::Cast { cast: Cast::IntToPtr, value: Operand::Int(c), .. }) => Some((v, *c as u64)),
                _ => None,
            })
            .collect();
        for i in f.blocks.iter().flat_map(|b| &b.instrs) {
            let (Inst::Load { ty: Type::Int(8 | 16 | 32 | 64), ptr, .. } | Inst::Store { ty: Type::Int(8 | 16 | 32 | 64), ptr, .. }) =
                &i.inst
            else {
                continue;
            };
            let address = match ptr {
                Operand::Int(c) => Some(*c as u64),
                Operand::Local(v) => pointers.get(v).copied(),
                _ => None,
            };
            assert!(address.and_then(|a| devices.device(a)).is_none(), "{}: an access of {address:#x?} stays memory", f.name);
        }
    }
}
