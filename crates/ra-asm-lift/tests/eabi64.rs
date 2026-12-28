//! What the lift makes of a PlayStation 2 program's functions: their arguments and results by the
//! convention its compiler uses, and what goes over a call. Each case writes a few functions of
//! machine code over one of the ps2sdk fixture's and reads the raised IR and the signatures.

use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `_svfprintf_r`, whose 14 KB the cases' code is written over; the rest of it is cleared.
const AT: u64 = 0x10_6d38;
const SIZE: usize = 0x3000;
const TEXT_OFFSET: u64 = 0x80;
const TEXT: u64 = 0x10_0000;
/// Where a case's second and third functions go.
const SECOND: u64 = AT + 0x100;
const THIRD: u64 = AT + 0x200;

const JR_RA: u32 = 0x03e0_0008;
const NOP: u32 = 0;
const A0: u32 = 4;
const A1: u32 = 5;
const V0: u32 = 2;
const S0: u32 = 16;
const GP: u32 = 28;
const SP: u32 = 29;
const RA: u32 = 31;

fn i(op: u32, rs: u32, rt: u32, imm: u16) -> u32 {
    (op << 26) | (rs << 21) | (rt << 16) | u32::from(imm)
}

fn r(rs: u32, rt: u32, rd: u32, sa: u32, funct: u32) -> u32 {
    (rs << 21) | (rt << 16) | (rd << 11) | (sa << 6) | funct
}

fn jal(to: u64) -> u32 {
    3 << 26 | (to as u32 >> 2 & 0x3ff_ffff)
}

fn jalr(rs: u32) -> u32 {
    r(rs, 0, RA, 0, 9)
}

fn mtc1(rt: u32, fs: u32) -> u32 {
    0x11 << 26 | 4 << 21 | rt << 16 | fs << 11
}

fn sd(rt: u32, at: u16) -> u32 {
    i(0x3f, SP, rt, at)
}

fn ld(rt: u32, at: u16) -> u32 {
    i(0x37, SP, rt, at)
}

fn addiu(rt: u32, rs: u32, by: i16) -> u32 {
    i(0x09, rs, rt, by as u16)
}

fn or(rd: u32, rs: u32, rt: u32) -> u32 {
    r(rs, rt, rd, 0, 0x25)
}

/// Calls `to` and hands back what it does.
fn calls(to: u64) -> Vec<u32> {
    vec![addiu(SP, SP, -16), sd(RA, 0), jal(to), NOP, ld(RA, 0), JR_RA, addiu(SP, SP, 16)]
}

struct Raised {
    /// Where the analysis found functions.
    found: Vec<u64>,
    module: ra_asm_ir::Module,
    signatures: std::collections::HashMap<String, ra_asm_lift::raise::abi::Signature>,
}

impl Raised {
    fn function(&self, at: u64) -> &ra_asm_ir::Function {
        let name = format!("F_{at:08x}");
        self.module.functions.iter().find(|f| f.name == name).unwrap_or_else(|| panic!("{name} is not raised"))
    }

    /// The kinds of the parameters and of the result, as text.
    fn signature(&self, at: u64) -> (String, String) {
        let s = &self.signatures[&self.function(at).name];
        (format!("{:?}", s.params), format!("{:?}", s.returns))
    }
}

/// The fixture with the functions of a case.
fn with_functions(functions: &[(u64, Vec<u32>)]) -> Vec<u8> {
    let mut bytes = std::fs::read(root().join("testdata/ps2/hello.elf")).unwrap();
    let offset = |va: u64| (va - TEXT + TEXT_OFFSET) as usize;
    bytes[offset(AT)..offset(AT) + SIZE].fill(0);
    for (at, words) in functions {
        for (k, word) in words.iter().enumerate() {
            bytes[offset(*at) + 4 * k..][..4].copy_from_slice(&word.to_le_bytes());
        }
    }
    bytes
}

fn raised(functions: &[(u64, Vec<u32>)]) -> Raised {
    raise(&ra_asm_pe::Image::parse(with_functions(functions)).unwrap(), false)
}

fn raise(image: &ra_asm_pe::Image, standalone: bool) -> Raised {
    let analysis = ra_asm_analysis::analyze(image);
    let options = ra_asm_lift::LiftOptions { standalone, x87: ra_asm_lift::X87Unit::Double };
    let mut lifted = ra_asm_lift::lift_with(image, &analysis, options);
    let options = lifted.raise_options(ra_asm_lift::RaiseLevel::Abi);
    let signatures = ra_asm_lift::raise(&mut lifted.module, &lifted.roots, options);
    Raised { found: analysis.functions.keys().copied().collect(), module: lifted.module, signatures }
}

/// A float put together from its bits and moved to `$f0` last is the result, not the mask left in
/// `$v0` on the way; and a function that ends in a call of that one hands the float on.
#[test]
fn a_float_made_of_its_bits_is_the_result() {
    let packs = vec![
        i(0x0f, 0, V0, 0x7fff),
        i(0x0d, V0, V0, 0xffff),
        r(A0, V0, A0, 0, 0x24), // and $a0, $a0, $v0
        mtc1(A0, 0),
        JR_RA,
        NOP,
    ];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, packs)]);
    assert_eq!(program.signature(SECOND).1, "Some(Float)");
    assert_eq!(program.signature(AT).1, "Some(Float)", "the caller hands it on");
}

/// An integer answer stays one where `$f0` was only worked in.
#[test]
fn a_float_register_worked_in_is_no_result() {
    let truncates = vec![
        mtc1(A0, 0),
        0x4600_0024,           // cvt.w.s $f0, $f0
        0x11 << 26 | V0 << 16, // mfc1 $v0, $f0
        JR_RA,
        addiu(V0, V0, 1),
    ];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, truncates)]);
    assert_eq!(program.signature(SECOND).1, "Some(Int)");
}

/// What a caller that is not seen left in the upper bits of a register is there: a parameter of
/// which only a byte is read is no byte.
#[test]
fn a_parameter_is_no_narrower_than_a_word() {
    let byte = vec![JR_RA, i(0x0c, A0, V0, 0xff)]; // andi $v0, $a0, 0xff
    let program = raised(&[(AT, calls(SECOND)), (SECOND, byte)]);
    let f = program.function(SECOND);
    assert!(f.ty.params.iter().all(|ty| matches!(ty, ra_asm_ir::Type::Int(32 | 64) | ra_asm_ir::Type::Ptr)), "{:?}", f.ty.params);
}

/// A float goes to a function called through a pointer, and its float comes back; a second call has
/// nothing in the register, which the first left as it liked.
#[test]
fn floats_go_through_a_pointer_and_do_not_last_over_the_call() {
    let twice = vec![
        addiu(SP, SP, -32),
        sd(RA, 16),
        sd(S0, 0),
        or(S0, A1, 0),
        jalr(A0),
        mtc1(6, 12), // mtc1 $a2, $f12
        jalr(S0),
        NOP,
        0x4600_0000, // add.s $f0, $f0, $f0
        ld(RA, 16),
        ld(S0, 0),
        JR_RA,
        addiu(SP, SP, 32),
    ];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, twice)]);
    let f = program.function(SECOND);
    let calls: Vec<_> = f
        .blocks
        .iter()
        .flat_map(|b| &b.instrs)
        .filter_map(|i| match &i.inst {
            ra_asm_ir::Inst::Call { fn_ty, callee: ra_asm_ir::Callee::Indirect(_), args, .. } => {
                // After the eight integers.
                let (ty, value) = &args[8];
                assert_eq!(*ty, ra_asm_ir::Type::Float);
                Some((fn_ty.ret.clone(), *value == ra_asm_ir::Operand::Undef))
            }
            _ => None,
        })
        .collect();
    assert_eq!(calls, [(ra_asm_ir::Type::I64, false), (ra_asm_ir::Type::Float, true)]);
}

/// A temporary that the callee leaves alone is kept over the call, as the boot ROM's kernel has it.
#[test]
fn a_temporary_lasts_over_a_call_that_leaves_it_alone() {
    const T9: u32 = 25;
    let counts =
        vec![addiu(SP, SP, -16), sd(RA, 0), addiu(T9, 0, 41), jal(THIRD), NOP, addiu(V0, T9, 1), ld(RA, 0), JR_RA, addiu(SP, SP, 16)];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, counts), (THIRD, vec![JR_RA, addiu(V0, A0, 1)])]);
    let f = program.function(SECOND);
    let returned = f.blocks.iter().find_map(|b| match &b.terminator {
        ra_asm_ir::Terminator::Ret(Some((_, value))) => Some(value.clone()),
        _ => None,
    });
    assert_eq!(returned, Some(ra_asm_ir::Operand::Int(42)));
}

/// A result in `$v0` and `$v1` is all 64 bits of both, as the console's compiler has a structure of
/// two words or a 128-bit integer.
#[test]
fn two_results_are_whole_registers() {
    const V1: u32 = 3;
    let uses = vec![addiu(SP, SP, -16), sd(RA, 0), jal(THIRD), NOP, ld(RA, 0), r(V0, V1, V0, 0, 0x2d), JR_RA, addiu(SP, SP, 16)];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, uses), (THIRD, vec![or(V0, A0, 0), JR_RA, or(V1, A1, 0)])]);
    assert_eq!(program.function(THIRD).ty.ret, ra_asm_ir::Type::I128);
    // Neither side cuts a half to 32 bits.
    for at in [SECOND, THIRD] {
        let cut =
            program.function(at).blocks.iter().flat_map(|b| &b.instrs).any(|i| {
                matches!(i.inst, ra_asm_ir::Inst::Bin { op: ra_asm_ir::BinOp::And, rhs: ra_asm_ir::Operand::Int(0xffff_ffff), .. })
            });
        assert!(!cut, "{at:#x}");
    }
}

/// A callee through a pointer leaves the stack as it was, whoever it is: a function that keeps a
/// register's 128 bits over one still knows its frame, and takes no block of its caller's stack.
#[test]
fn a_call_through_a_pointer_leaves_the_stack_alone() {
    let sq = |rt, at| i(0x1f, SP, rt, at);
    let lq = |rt, at| i(0x1e, SP, rt, at);
    let through = vec![
        addiu(SP, SP, -48),
        sq(S0, 32),
        or(S0, A0, 0),
        sd(RA, 16),
        jalr(A1),
        addiu(A0, SP, 0),
        or(V0, S0, 0),
        ld(RA, 16),
        lq(S0, 32),
        JR_RA,
        addiu(SP, SP, 48),
    ];
    let program = raised(&[(AT, calls(SECOND)), (SECOND, through)]);
    let signature = &program.signatures[&program.function(SECOND).name];
    assert!(!signature.variadic, "{signature:?}");
}

/// A function that nothing in the program calls, between two that are, is found: another program
/// of the disc may call it by its address.
#[test]
fn a_function_nothing_calls_is_found_in_the_gap() {
    let answer = |n| vec![addiu(V0, A0, n), JR_RA, r(V0, A1, V0, 0, 0x21)];
    // Right after the one before it, which its end is told by.
    let between = AT + 0x20;
    let program = raised(&[(AT, calls(THIRD)), (between, answer(1)), (THIRD, answer(2))]);
    assert!(program.found.contains(&between), "{between:#x} was not found");
}

/// A `switch` whose index is compared after it is scaled, or in a block above the branch, has as
/// many cases as the compare says: the words after them are another function's.
#[test]
fn a_table_of_jumps_ends_at_its_bound() {
    const V1: u32 = 3;
    const A2: u32 = 6;
    let shift = r(0, A0, A2, 2, 0);
    let compare = i(0x0b, A0, V0, 2);
    let (high, low) = (i(0x0f, 0, V1, (THIRD >> 16) as u16), addiu(V1, V1, THIRD as u16 as i16));
    let jump = [r(A2, V1, V1, 0, 0x21), i(0x23, V1, V0, 0), r(V0, 0, 0, 0, 8), NOP];
    let cases = [JR_RA, addiu(V0, 0, 1), JR_RA, addiu(V0, 0, 2), JR_RA, addiu(V0, 0, 3)];
    // `beqz` to the last of the cases, four instructions past the first.
    let default = |reg: u32, from: usize, first: usize| i(4, reg, 0, (first + 4 - from - 1) as u16);
    let after = [vec![shift, compare, default(V0, 2, 10), NOP, high, low], jump.to_vec(), cases.to_vec()].concat();
    let above = [vec![i(4, A1, 0, 3), compare, NOP, NOP, default(V0, 4, 12), high, shift, low], jump.to_vec(), cases.to_vec()].concat();
    let other = vec![addiu(V0, 0, 1), addiu(V0, V0, 1), addiu(V0, V0, 1), JR_RA, NOP];
    for (code, first) in [(after, 10), (above, 12)] {
        let case = |n: u64| (AT + 4 * (first + n)) as u32;
        let table = vec![case(0), case(2), SECOND as u32 + 8, SECOND as u32 + 8];
        let raised = raised(&[(AT, code), (SECOND, other.clone()), (THIRD, table)]);
        assert!(raised.found.contains(&AT));
        assert!(!raised.found.contains(&(SECOND + 8)), "the next function's case is a function");
    }
}

/// A callback without a frame begins where its address says, not at what is left of dead code
/// before it, which only runs into it.
#[test]
fn a_callback_begins_where_its_address_says() {
    let callback = THIRD + 0x10;
    let (high, low) = (i(0x0f, 0, A1, (callback >> 16) as u16), addiu(A1, A1, callback as u16 as i16));
    let hands_over = vec![addiu(SP, SP, -16), sd(RA, 0), high, low, jal(SECOND), NOP, ld(RA, 0), JR_RA, addiu(SP, SP, 16)];
    let takes = vec![r(A0, A1, V0, 0, 0x21), JR_RA, NOP];
    let dead = vec![addiu(V0, 0, 1), NOP, addiu(V0, V0, 1), NOP];
    let answers = vec![addiu(V0, A0, 5), addiu(V0, V0, 2), JR_RA, NOP];
    let raised = raised(&[(AT, hands_over), (SECOND, takes), (THIRD, [dead, answers].concat())]);
    assert!(raised.found.contains(&callback), "{callback:#x} was not found");
}

/// A `switch` whose index is scaled ahead of the bounds check, for another use, and checked by the
/// copy the compiler keeps in a saved register, which the function's start puts on the stack.
#[test]
fn a_table_whose_index_is_scaled_before_its_check_is_a_switch() {
    let (at, v1, table) = (1, 3, THIRD);
    let case = |n: i16| vec![ld(S0, 0), JR_RA, addiu(V0, 0, 100 + n)];
    let mut code = vec![
        addiu(SP, SP, -16),
        sd(S0, 0),
        or(S0, A1, 0),
        r(0, A1, A1, 2, 0), // sll $a1, $a1, 2
        r(A0, A1, v1, 0, 0x21),
        i(0x23, v1, v1, 0), // lw $v1, 0($v1)
        i(4, v1, 0, 12),    // beqz $v1, to the first case
        NOP,
        i(0x0b, S0, at, 4), // sltiu $at, $s0, 4
        i(4, at, 0, 9),     // beqz $at, to the first case
        NOP,
        i(0x0f, 0, V0, (table >> 16) as u16),
        i(0x0d, V0, V0, table as u16),
        r(A1, V0, V0, 0, 0x21),
        i(0x23, V0, V0, 0),
        r(V0, 0, 0, 0, 8), // jr $v0
        NOP,
        NOP,
        NOP,
    ];
    let first = AT + 4 * code.len() as u64;
    code.extend((0..4).flat_map(case));
    let entries = (0..4).map(|n| (first + 12 * n) as u32).collect();
    let raised = raised(&[(AT, code), (table, entries)]);
    let body = format!("{:?}", raised.function(AT));
    assert!(body.contains("Switch") && !body.contains("ra_call"), "{body}");
    assert!((100..104).all(|n| body.contains(&n.to_string())), "{body}");
}

/// A register saved whole, all 128 bits of it, leaves no trace: the mask `sq` and `lq` put on
/// their address does nothing to a stack slot's, so the slot is a save's like any other.
#[test]
fn a_whole_register_saved_on_the_stack_leaves_no_frame() {
    let raised = raised(&[
        (AT, vec![addiu(SP, SP, -16), i(0x1f, SP, RA, 0), jal(SECOND), NOP, i(0x1e, SP, RA, 0), JR_RA, addiu(SP, SP, 16)]),
        (SECOND, vec![JR_RA, i(0x23, A0, V0, 0)]),
    ]);
    let body = format!("{:?}", raised.function(AT).blocks);
    assert!(body.contains("F_00106e38") && !body.contains("Alloca") && !body.contains("Store"), "{body}");
}

/// Nor does one in a frame whose address goes to a callee: what is saved is not the callee's to
/// read, and only the local it was given stays.
#[test]
fn a_whole_register_saved_beside_a_local_a_callee_fills_is_not_stored() {
    let raised = raised(&[
        (
            AT,
            vec![
                addiu(SP, SP, -48),
                i(0x1f, SP, RA, 32),
                i(0x1f, SP, S0, 16),
                or(S0, A0, 0),
                jal(SECOND),
                or(A0, SP, 0),
                i(0x23, SP, V0, 0), // lw $v0, 0($sp)
                i(0x2b, S0, V0, 0), // sw $v0, 0($s0)
                i(0x1e, SP, S0, 16),
                i(0x1e, SP, RA, 32),
                JR_RA,
                addiu(SP, SP, 48),
            ],
        ),
        (SECOND, vec![JR_RA, i(0x2b, A0, 0, 0)]),
    ]);
    let body = format!("{:?}", raised.function(AT).blocks);
    assert!(body.contains("Store { ty: Int(32)") && !body.contains("Int(128)"), "{body}");
}

/// What a call through a pointer returns is what is worked with after it, the pointer in `$v0`,
/// kept here past a branch, though the function hands on what is left in `$f0` where it ends early.
#[test]
fn a_pointer_worked_with_after_a_call_is_its_result_beside_a_float_left_at_the_end() {
    let raised = raised(&[
        (
            AT,
            vec![
                addiu(SP, SP, -16),
                sd(RA, 0),
                sd(S0, 8),
                jalr(A1),
                NOP,
                i(0x23, GP, 3, 8), // lw $v1, 8($gp)
                i(4, 3, 0, 3),     // beqz $v1, past the call
                or(S0, V0, 0),
                jal(THIRD),
                NOP,
                i(4, S0, 0, 5), // beqz $s0, to the end
                NOP,
                i(0x23, S0, 3, 28), // lw $v1, 28($s0)
                i(0x2b, GP, 3, 0),  // sw $v1, 0($gp)
                i(0x31, GP, 0, 4),  // lwc1 $f0, 4($gp)
                NOP,
                ld(S0, 8),
                ld(RA, 0),
                JR_RA,
                addiu(SP, SP, 16),
            ],
        ),
        // A caller that takes a float from it.
        (SECOND, vec![addiu(SP, SP, -16), sd(RA, 0), jal(AT), sd(S0, 8), i(0x39, GP, 0, 0), ld(RA, 0), JR_RA, addiu(SP, SP, 16)]),
        (THIRD, vec![JR_RA, i(0x2b, GP, 0, 12)]),
    ]);
    assert_eq!(raised.signature(AT).1, "Some(Float)");
    let instrs = raised.function(AT).blocks.iter().flat_map(|b| &b.instrs);
    let through_a_pointer = |i: &ra_asm_ir::Instruction| match &i.inst {
        ra_asm_ir::Inst::Call { fn_ty, callee: ra_asm_ir::Callee::Indirect(_), .. } => Some(fn_ty.ret.clone()),
        _ => None,
    };
    let returned: Vec<_> = instrs.filter_map(through_a_pointer).collect();
    assert_eq!(returned, [ra_asm_ir::Type::Int(64)]);
}

/// A float handed on over a branch stays one: what the ways bring together is a float, and none of
/// it goes through the word of its bits.
#[test]
fn a_float_handed_on_past_a_branch_does_not_become_its_bits() {
    let raised = raised(&[
        (
            AT,
            vec![
                addiu(SP, SP, -16),
                sd(RA, 0),
                i(4, A0, 0, 2), // beqz $a0, past the load
                NOP,
                i(0x31, A0, 12, 0), // lwc1 $f12, 0($a0)
                jal(SECOND),
                NOP,
                ld(RA, 0),
                JR_RA,
                addiu(SP, SP, 16),
            ],
        ),
        // add.s $f0, $f12, $f12
        (SECOND, vec![JR_RA, 0x11 << 26 | 0x10 << 21 | 12 << 16 | 12 << 11]),
    ]);
    let body = format!("{:?}", raised.function(AT).blocks);
    assert!(body.contains("Phi { ty: Float") && !body.contains("Bitcast"), "{body}");
}

/// The slot of a likely branch runs where the branch is taken and nowhere else: a float it loads
/// after a call, read past the branch, is not the call's result, which `$v0` holds.
#[test]
fn a_float_a_likely_branch_loads_is_not_the_result_of_the_call_before() {
    let raised = raised(&[(
        AT,
        vec![
            addiu(SP, SP, -16),
            sd(RA, 0),
            sd(S0, 8),
            jalr(A1),
            or(S0, A0, 0),
            i(0x23, V0, 3, 200), // lw $v1, 200($v0)
            i(0x14, 3, 0, 3),    // beqzl $v1, to the store
            i(0x31, S0, 0, 0),   // lwc1 $f0, 0($s0)
            i(4, 0, 0, 2),       // b, past it
            NOP,
            i(0x39, S0, 0, 4), // swc1 $f0, 4($s0)
            ld(S0, 8),
            ld(RA, 0),
            JR_RA,
            addiu(SP, SP, 16),
        ],
    )]);
    let body = format!("{:?}", raised.function(AT));
    assert!(body.contains("Indirect") && body.contains("fn_ty: FnType { ret: Int(64)"), "{body}");
    assert!(!body.contains("Undef"), "{body}");
}

/// A value the caller leaves in an argument register over a call that does not touch it is still
/// there after; after one that writes the register it is gone. Neither makes a parameter of it.
#[test]
fn a_value_in_a_register_the_callee_leaves_alone_is_kept() {
    let t1 = 9;
    let keeps = vec![
        addiu(SP, SP, -16),
        sd(RA, 0),
        addiu(t1, 0, 77),
        jal(SECOND),
        NOP,
        ld(RA, 0),
        r(V0, t1, V0, 0, 0x21),
        JR_RA,
        addiu(SP, SP, 16),
    ];
    for (callee, kept) in [(vec![JR_RA, addiu(V0, A0, 1)], true), (vec![addiu(t1, A0, 1), JR_RA, addiu(V0, t1, 1)], false)] {
        let raised = raised(&[(AT, keeps.clone()), (SECOND, callee)]);
        let body = format!("{:?}", raised.function(AT));
        assert_eq!(body.contains("77"), kept, "{body}");
        assert_eq!(body.contains("Undef"), !kept, "{body}");
        assert_eq!(raised.signature(AT).0, "[Int]");
    }
}

/// The parameters past the eighth are a register's size apart on the stack, with none between them.
#[test]
fn parameters_on_the_stack_are_a_register_apart() {
    let lw = |rt: u32, at: u16| i(0x23, SP, rt, at);
    let takes = vec![lw(V0, 0), lw(3, 8), lw(A0, 16), r(V0, 3, V0, 0, 0x21), JR_RA, r(V0, A0, V0, 0, 0x21)];
    let raised = raised(&[(AT, takes)]);
    let signature = &raised.signatures[&raised.function(AT).name];
    assert_eq!(signature.stack_params.len(), 3, "{signature:?}");
}

/// An argument is on the stack because the registers of its class are full, and its type says so:
/// floats beside a free integer register, and integers after eight of them, read or not.
#[test]
fn an_argument_on_the_stack_is_not_taken_from_a_free_register() {
    use ra_asm_lift::raise::abi::Kind;
    let add = |ft: u32| 0x11 << 26 | 0x10 << 21 | ft << 16; // add.s $f0, $f0, $ft
    let mut floats = vec![i(0x31, SP, 0, 0), i(0x31, SP, 1, 8), add(1)];
    floats.extend((12..20).map(add));
    floats.extend([i(0x39, A0, 0, 0), JR_RA, NOP]); // swc1 $f0, 0($a0)
    let program = raised(&[(AT, floats)]);
    let signature = &program.signatures[&program.function(AT).name];
    assert_eq!(signature.stack_params, [Kind::Float; 2], "{signature:?}");
    assert_eq!(signature.params.len(), 9, "{signature:?}");

    let integers = vec![i(0x23, SP, V0, 0), JR_RA, r(V0, A0, V0, 0, 0x21)];
    let program = raised(&[(AT, integers)]);
    let signature = &program.signatures[&program.function(AT).name];
    assert_eq!((&signature.params[..], &signature.stack_params[..]), (&[Kind::Int; 8][..], &[Kind::Int][..]), "{signature:?}");
}

/// Small data past the program's sections is still at its distance from `$gp`, which every function
/// but the first finds set. `$f28` has `$gp`'s number, and is another register.
#[test]
fn small_data_no_section_has_keeps_its_address() {
    let float = i(0x31, A0, GP, 0);
    let bytes = with_functions(&[(AT, vec![float, JR_RA, i(0x2b, GP, A0, 0x7ff0)])]);
    let image = ra_asm_pe::Image::parse(bytes).unwrap();
    let at = image.global_pointer.unwrap() + 0x7ff0;
    assert!(image.sections.iter().all(|s| at >= image.image_base() + u64::from(s.virtual_address + s.virtual_size)));
    let raised = raise(&image, true);
    let body = format!("{:?}", raised.function(AT));
    assert!(!body.contains("Undef") && body.contains(&at.to_string()), "{at}: {body}");
}

/// The middle of an interrupt's handler, where it changes to a stack of its own in two halves, is
/// no function: compiled as one it would change registers the handler has yet to save.
#[test]
fn a_change_of_stacks_is_no_function() {
    let lui_sp = i(0x0f, 0, SP, 0x20);
    let at = AT + 0x20;
    let answer = vec![addiu(V0, A0, 2), JR_RA, r(V0, A1, V0, 0, 0x21)];
    let program = raised(&[(AT, calls(THIRD)), (at - 4, vec![lui_sp, addiu(SP, SP, -64), JR_RA, 0]), (THIRD, answer)]);
    assert!(!program.found.contains(&at), "{at:#x} was found");
}
