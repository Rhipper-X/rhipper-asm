//! A compiled program through the whole chain: LLVM's IR through our back end to SH-4 assembly,
//! then the assembler, the linker and the Dreamcast's packager, and the file run on the
//! repository's SH-4.
//!
//! The start code is the hand-written one of the Dreamcast fixture; `main` and what it calls are
//! IR, and the division in it is the back end's runtime, compiled the same way. As in the
//! fixture's own test, the boot ROM's part is done by hand: the file is written where the console
//! loads a program and entered there.

use ra_asm_backend::{RUNTIME, SuperH, compile};
use ra_asm_chain::{Built, Form, Source, Target, build};
use ra_asm_ir::FnType;
use ra_asm_ir::interp::{Host, Memory, Region, Stop, Value, Vm};
use ra_asm_sh::lift::{Code, RUN, SLOTS, lift};

const BASE: u64 = 0x8c01_0000;
const RAM: (u64, u64) = (0x8c00_0000, 0x100_0000);
const STATICS: (u64, u64) = (0x6000_0000, 0x10_0000);
const FRAMES: (u64, u64) = (0x6800_0000, 0x10_0000);

const TABLE: [u32; 8] = [3, 1, 4, 1, 5, 9, 2, 6];

const PROGRAM: &str = "
@table = constant [8 x i32] [i32 3, i32 1, i32 4, i32 1, i32 5, i32 9, i32 2, i32 6]
@results = global [4 x i32] zeroinitializer

define i32 @gcd(i32 %a, i32 %b) {
entry:
  br label %loop
loop:
  %x = phi i32 [ %a, %entry ], [ %y, %step ]
  %y = phi i32 [ %b, %entry ], [ %r, %step ]
  %done = icmp eq i32 %y, 0
  br i1 %done, label %out, label %step
step:
  %r = urem i32 %x, %y
  br label %loop
out:
  ret i32 %x
}

define i32 @fib(i32 %n) {
entry:
  %small = icmp ult i32 %n, 2
  br i1 %small, label %out, label %more
more:
  %n1 = sub i32 %n, 1
  %a = call i32 @fib(i32 %n1)
  %n2 = sub i32 %n, 2
  %b = call i32 @fib(i32 %n2)
  %s = add i32 %a, %b
  ret i32 %s
out:
  ret i32 %n
}

define i32 @weigh(ptr %words, i32 %count) {
entry:
  br label %loop
loop:
  %i = phi i32 [ 0, %entry ], [ %next, %loop ]
  %sum = phi i32 [ 0, %entry ], [ %kept, %loop ]
  %at = getelementptr inbounds i32, ptr %words, i32 %i
  %word = load i32, ptr %at
  %next = add i32 %i, 1
  %scaled = mul i32 %word, %next
  %kept = add i32 %sum, %scaled
  %more = icmp ult i32 %next, %count
  br i1 %more, label %loop, label %out
out:
  ret i32 %kept
}

define i32 @main() {
entry:
  %g = call i32 @gcd(i32 1071, i32 462)
  %r0 = getelementptr inbounds [4 x i32], ptr @results, i32 0, i32 0
  store i32 %g, ptr %r0
  %f = call i32 @fib(i32 12)
  %r1 = getelementptr inbounds [4 x i32], ptr @results, i32 0, i32 1
  store i32 %f, ptr %r1
  %w = call i32 @weigh(ptr @table, i32 8)
  %r2 = getelementptr inbounds [4 x i32], ptr @results, i32 0, i32 2
  store i32 %w, ptr %r2
  %q = sdiv i32 -1000000, %g
  %r3 = getelementptr inbounds [4 x i32], ptr @results, i32 0, i32 3
  store i32 %q, ptr %r3
  ret i32 0
}
";

/// The lifted code calls nothing the program needs: a trap ends the run.
struct Bare;

impl Host for Bare {
    fn call(&mut self, _vm: &mut Vm<'_>, name: &str, _ty: &FnType, args: &[Value]) -> Result<Value, Stop> {
        Err(Stop::fault(format!("the program reached {name} ({:#x})", args.first().map_or(0, Value::as_u64))))
    }
}

#[test]
fn a_compiled_program_runs_on_the_machine_and_leaves_its_results() {
    let compiled = |name: &str, module: &str| compile(module, &SuperH::Sh4).unwrap_or_else(|error| panic!("{name}: {error}"));
    let (program, runtime) = (compiled("the program", PROGRAM), compiled("the runtime", RUNTIME));
    let sources = [
        Source { name: "start.s", text: include_str!("dreamcast/start.s") },
        Source { name: "program.s", text: &program },
        Source { name: "runtime.s", text: &runtime },
    ];
    let Built { file, image } = build(&Target::Dreamcast { form: Form::Plain }, &sources).unwrap_or_else(|error| panic!("{error:#}"));
    assert_eq!(u64::from(image.entry), BASE);

    let module = lift(Code { address: BASE, bytes: &file, big_endian: false });
    let mut memory = Memory::new();
    for (name, (start, len)) in [("ram", RAM), ("statics", STATICS), ("frames", FRAMES)] {
        memory.add_region(Region::owned(start, len, name));
    }
    memory.write(BASE, &file).unwrap();
    let mut vm = Vm::new(&module, memory);
    vm.limit = 20_000_000;
    vm.set_static_region(STATICS.0, STATICS.1);
    vm.set_frame_region(FRAMES.0, FRAMES.1);
    vm.place().unwrap();
    let state = vm.allocate_static(SLOTS * 8, 8).unwrap();
    vm.memory.fill(state, SLOTS * 8, 0).unwrap();
    let stopped = vm.call_named(&mut Bare, RUN, vec![Value::Int(u128::from(state)), Value::Int(u128::from(BASE))]);
    // `main` returns to the start code's loop, which the limit ends.
    assert!(matches!(stopped, Err(Stop::Limit(_))), "{stopped:?}");

    let results = u64::from(image.symbol("results").expect("the results have a name"));
    let kept: Vec<u32> = (0..4).map(|n| vm.memory.read_u32(results + 4 * n).unwrap()).collect();
    let weight = TABLE.iter().zip(1..).map(|(word, place): (&u32, u32)| word * place).sum::<u32>();
    assert_eq!(kept, [21, 144, weight, (-1_000_000i32 / 21) as u32]);
}
