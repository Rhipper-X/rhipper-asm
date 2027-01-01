//! What the back end does not take: each source is refused with the line of the construct and
//! a message that names it, on both processors, and nothing is compiled.

use ra_asm_backend::{SuperH, compile};

/// A source, the line its refusal names, and a part of the message.
const REFUSED: &[(&str, u32, &str)] = &[
    ("define <4 x i32> @f(<4 x i32> %a) {\n  ret <4 x i32> %a\n}\n", 1, "vector"),
    ("define i32 @f(i32 %a) {\n  %v = insertelement <4 x i32> undef, i32 %a, i32 0\n  ret i32 %a\n}\n", 2, "insertelement"),
    ("define i128 @f(i128 %a) {\n  ret i128 %a\n}\n", 1, "i128"),
    ("define i32 @f(i32 %a) {\n  %w = zext i32 %a to i128\n  ret i32 %a\n}\n", 2, "i128"),
    ("define i32 @f(i32* %p) {\n  ret i32 0\n}\n", 1, "typed pointer"),
    (
        "declare i32 @g()\ndefine i32 @f() personality ptr @g {\n  %r = invoke i32 @g() to label %ok unwind label %bad\nok:\n  ret i32 %r\nbad:\n  ret i32 0\n}\n",
        2,
        "personality",
    ),
    ("declare i32 @g()\ndefine i32 @f() {\n  %r = invoke i32 @g() to label %ok unwind label %ok\nok:\n  ret i32 %r\n}\n", 3, "invoke"),
    ("define i32 @f(ptr %p) {\n  %old = atomicrmw add ptr %p, i32 1 seq_cst\n  ret i32 %old\n}\n", 2, "atomicrmw"),
    ("define i32 @f(ptr %p) {\n  %pair = cmpxchg ptr %p, i32 0, i32 1 seq_cst seq_cst\n  ret i32 0\n}\n", 2, "cmpxchg"),
    ("define i32 @f({ i32, i32 } %a) {\n  ret i32 0\n}\n", 1, "aggregate"),
    (
        "define i32 @f(ptr %p) {\n  %a = load { i32, i32 }, ptr %p, align 4\n  %x = extractvalue { i32, i32 } %a, 0\n  ret i32 %x\n}\n",
        3,
        "extractvalue",
    ),
    ("define i32 @f(i32 %n) {\n  %p = alloca i32, i32 %n, align 4\n  ret i32 0\n}\n", 2, "alloca"),
    ("define i32 @f(i32 %a, ...) {\n  ret i32 %a\n}\n", 1, "variable"),
    ("%s = type { i32, i32 }\ndefine i32 @f(ptr byval(%s) align 4 %p) {\n  ret i32 0\n}\n", 2, "byval"),
    ("define swiftcc i32 @f(i32 %a) {\n  ret i32 %a\n}\n", 1, "swiftcc"),
    ("define i32 @f(i32 %a) {\n  call void asm \"nop\", \"\"()\n  ret i32 %a\n}\n", 2, "assembly"),
    ("module asm \"nop\"\n", 1, "assembly"),
    ("define i32 @f() {\n  %p = alloca i32, align 16\n  ret i32 0\n}\n", 2, "align"),
    ("define i32 @f(i32 %a) {\n  %w = zext i32 %a to i48\n  ret i32 %a\n}\n", 2, "i48"),
    ("define half @f(half %a) {\n  ret half %a\n}\n", 1, "half"),
    ("define i32 @f() section \".mine\" {\n  ret i32 0\n}\n", 1, "section"),
    ("define i32 @f() gc \"statepoint-example\" {\n  ret i32 0\n}\n", 1, "gc"),
    ("@llvm.global_ctors = appending global [0 x { i32, ptr, ptr }] zeroinitializer\n", 1, "llvm.global_ctors"),
    ("define i32 @f(ptr %list) {\n  %v = va_arg ptr %list, i32\n  ret i32 %v\n}\n", 2, "va_arg"),
    ("declare void @g()\ndefine i32 @f() {\n  call void @g() [ \"deopt\"(i32 1) ]\n  ret i32 0\n}\n", 3, "bundle"),
    ("@f = ifunc i32 (), ptr @r\n", 1, "ifunc"),
    ("@g = global i32 sub (i32 0, i32 ptrtoint (ptr @g to i32))\n", 1, "initializer"),
    (
        "define i32 @f(i32 %a) {\n  %r = call i32 @llvm.ctlz.i32(i32 %a, i1 false)\n  ret i32 %r\n}\ndeclare i32 @llvm.ctlz.i32(i32, i1)\n",
        2,
        "llvm.ctlz.i32",
    ),
    ("@t = thread_local global i32 0, align 4\n", 1, "thread_local"),
    ("@a = alias i32, ptr @b\n@b = global i32 0\n", 1, "alias"),
    ("@g = global i32 0, section \".mine\", align 4\n", 1, "section"),
    ("target datalayout = \"e-m:e-p:64:64-i64:64-n32:64-S128\"\n", 1, "pointer"),
    (
        "declare float @llvm.sqrt.f32(float)\ndefine float @f(float %a) {\n  %r = call float @llvm.sqrt.f32(float %a)\n  ret float %r\n}\n",
        3,
        "llvm.sqrt.f32",
    ),
    ("define i32 @f(i32 %a) {\n  %r = frobnicate i32 %a, 1\n  ret i32 %r\n}\n", 2, "frobnicate"),
    ("define i32 @f(i32 %a) {\n  %r = add i32 %a, %missing\n  ret i32 %r\n}\n", 2, "missing"),
    ("define i32 @f(i32 %a) {\n  br label %nowhere\n}\n", 2, "nowhere"),
    ("define i32 @f(ptr %p) {\n  %a = load i24, ptr %p, align 4\n  ret i32 0\n}\n", 2, "i24"),
    ("define x86_fp80 @f(x86_fp80 %a) {\n  ret x86_fp80 %a\n}\n", 1, "x86_fp80"),
    ("define i32 @f(i32 %a) {\nentry:\n  br label %next\nnext:\n  %v = phi i32 [ %a, %next ]\n  ret i32 %v\n}\n", 5, "phi"),
];

#[test]
fn what_is_not_taken_is_refused_by_line_and_name() {
    let mut wrong = Vec::new();
    for target in [SuperH::Sh4, SuperH::Sh2] {
        for &(source, line, part) in REFUSED {
            match compile(source, &target) {
                Ok(_) => wrong.push(format!("{target:?} compiled what it does not take:\n{source}")),
                Err(error) if error.line != line || !error.message.contains(part) => {
                    wrong.push(format!("{target:?}: `{error}` is not line {line} with `{part}` for\n{source}"));
                }
                Err(_) => {}
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn the_other_byte_order_is_refused() {
    let big = "target datalayout = \"E-m:e-p:32:32-i64:64-n32-S64\"\n";
    let little = "target datalayout = \"e-m:e-p:32:32-i64:64-n32-S64\"\n";
    assert!(compile(big, &SuperH::Sh4).is_err() && compile(little, &SuperH::Sh2).is_err());
    assert!(compile(little, &SuperH::Sh4).is_ok() && compile(big, &SuperH::Sh2).is_ok());
}
