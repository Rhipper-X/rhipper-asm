; ModuleID = 'ra_rt_fp.c'

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local double @__ra_u64_to_f64(i64 noundef zeroext %0) local_unnamed_addr #0 {
  %2 = lshr i64 %0, 32
  %3 = trunc nuw i64 %2 to i32
  %4 = uitofp i32 %3 to double
  %5 = trunc i64 %0 to i32
  %6 = uitofp i32 %5 to double
  %7 = tail call double @llvm.fmuladd.f64(double %4, double f0x41F0000000000000, double %6)
  ret double %7
}

; Function Attrs: mustprogress nocallback nocreateundeforpoison nofree nosync nounwind speculatable willreturn memory(none)
declare double @llvm.fmuladd.f64(double, double, double) #1

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local double @__ra_i64_to_f64(i64 noundef signext %0) local_unnamed_addr #0 {
  %2 = lshr i64 %0, 32
  %3 = trunc nuw i64 %2 to i32
  %4 = sitofp i32 %3 to double
  %5 = trunc i64 %0 to i32
  %6 = uitofp i32 %5 to double
  %7 = tail call double @llvm.fmuladd.f64(double %4, double f0x41F0000000000000, double %6)
  ret double %7
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local float @__ra_u64_to_f32(i64 noundef zeroext %0) local_unnamed_addr #0 {
  %2 = icmp ult i64 %0, 9007199254740992
  br i1 %2, label %17, label %3

3:                                                ; preds = %1
  %4 = lshr i64 %0, 11
  %5 = and i64 %0, 2047
  %6 = icmp ne i64 %5, 0
  %7 = zext i1 %6 to i64
  %8 = or i64 %4, %7
  %9 = lshr i64 %0, 43
  %10 = trunc nuw nsw i64 %9 to i32
  %11 = uitofp nneg i32 %10 to double
  %12 = trunc i64 %8 to i32
  %13 = uitofp i32 %12 to double
  %14 = tail call nnan double @llvm.fmuladd.f64(double %11, double f0x41F0000000000000, double %13)
  %15 = fptrunc nnan double %14 to float
  %16 = fmul nnan float %15, 2.048000e+03
  br label %25

17:                                               ; preds = %1
  %18 = lshr i64 %0, 32
  %19 = trunc nuw nsw i64 %18 to i32
  %20 = uitofp nneg i32 %19 to double
  %21 = trunc i64 %0 to i32
  %22 = uitofp i32 %21 to double
  %23 = tail call double @llvm.fmuladd.f64(double %20, double f0x41F0000000000000, double %22)
  %24 = fptrunc double %23 to float
  br label %25

25:                                               ; preds = %17, %3
  %26 = phi float [ %16, %3 ], [ %24, %17 ]
  ret float %26
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local float @__ra_i64_to_f32(i64 noundef signext %0) local_unnamed_addr #0 {
  %2 = icmp slt i64 %0, 0
  br i1 %2, label %3, label %31

3:                                                ; preds = %1
  %4 = sub i64 0, %0
  %5 = icmp ult i64 %4, 9007199254740992
  br i1 %5, label %20, label %6

6:                                                ; preds = %3
  %7 = lshr i64 %4, 11
  %8 = and i64 %4, 2047
  %9 = icmp ne i64 %8, 0
  %10 = zext i1 %9 to i64
  %11 = or i64 %7, %10
  %12 = lshr i64 %4, 43
  %13 = trunc nuw nsw i64 %12 to i32
  %14 = uitofp nneg i32 %13 to double
  %15 = trunc i64 %11 to i32
  %16 = uitofp i32 %15 to double
  %17 = tail call nnan double @llvm.fmuladd.f64(double %14, double f0x41F0000000000000, double %16)
  %18 = fptrunc nnan double %17 to float
  %19 = fmul nnan float %18, 2.048000e+03
  br label %28

20:                                               ; preds = %3
  %21 = lshr i64 %4, 32
  %22 = trunc nuw nsw i64 %21 to i32
  %23 = uitofp nneg i32 %22 to double
  %24 = trunc i64 %4 to i32
  %25 = uitofp i32 %24 to double
  %26 = tail call double @llvm.fmuladd.f64(double %23, double f0x41F0000000000000, double %25)
  %27 = fptrunc double %26 to float
  br label %28

28:                                               ; preds = %6, %20
  %29 = phi float [ %19, %6 ], [ %27, %20 ]
  %30 = fneg float %29
  br label %55

31:                                               ; preds = %1
  %32 = icmp samesign ult i64 %0, 9007199254740992
  br i1 %32, label %47, label %33

33:                                               ; preds = %31
  %34 = lshr i64 %0, 11
  %35 = and i64 %0, 2047
  %36 = icmp ne i64 %35, 0
  %37 = zext i1 %36 to i64
  %38 = or i64 %34, %37
  %39 = lshr i64 %0, 43
  %40 = trunc nuw nsw i64 %39 to i32
  %41 = uitofp nneg i32 %40 to double
  %42 = trunc i64 %38 to i32
  %43 = uitofp i32 %42 to double
  %44 = tail call nnan double @llvm.fmuladd.f64(double %41, double f0x41F0000000000000, double %43)
  %45 = fptrunc nnan double %44 to float
  %46 = fmul nnan float %45, 2.048000e+03
  br label %55

47:                                               ; preds = %31
  %48 = lshr i64 %0, 32
  %49 = trunc nuw nsw i64 %48 to i32
  %50 = uitofp nneg i32 %49 to double
  %51 = trunc i64 %0 to i32
  %52 = uitofp i32 %51 to double
  %53 = tail call double @llvm.fmuladd.f64(double %50, double f0x41F0000000000000, double %52)
  %54 = fptrunc double %53 to float
  br label %55

55:                                               ; preds = %47, %33, %28
  %56 = phi float [ %30, %28 ], [ %46, %33 ], [ %54, %47 ]
  ret float %56
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local i64 @__ra_f64_to_u64(double noundef %0) local_unnamed_addr #0 {
  %2 = fmul double %0, f0x3DF0000000000000
  %3 = fptoui double %2 to i32
  %4 = uitofp i32 %3 to double
  %5 = fneg double %4
  %6 = tail call double @llvm.fmuladd.f64(double %5, double f0x41F0000000000000, double %0)
  %7 = fptoui double %6 to i32
  %8 = zext i32 %3 to i64
  %9 = shl nuw i64 %8, 32
  %10 = zext i32 %7 to i64
  %11 = or disjoint i64 %9, %10
  ret i64 %11
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local i64 @__ra_f64_to_i64(double noundef %0) local_unnamed_addr #0 {
  %2 = fcmp olt double %0, 0.000000e+00
  br i1 %2, label %3, label %16

3:                                                ; preds = %1
  %4 = fneg double %0
  %5 = fmul nnan double %0, f0xBDF0000000000000
  %6 = fptoui double %5 to i32
  %7 = uitofp i32 %6 to double
  %8 = fneg double %7
  %9 = tail call double @llvm.fmuladd.f64(double %8, double f0x41F0000000000000, double %4)
  %10 = fptoui double %9 to i32
  %11 = sub i32 0, %6
  %12 = zext i32 %11 to i64
  %13 = shl nuw i64 %12, 32
  %14 = zext i32 %10 to i64
  %15 = sub i64 %13, %14
  br label %27

16:                                               ; preds = %1
  %17 = fmul double %0, f0x3DF0000000000000
  %18 = fptoui double %17 to i32
  %19 = uitofp i32 %18 to double
  %20 = fneg double %19
  %21 = tail call double @llvm.fmuladd.f64(double %20, double f0x41F0000000000000, double %0)
  %22 = fptoui double %21 to i32
  %23 = zext i32 %18 to i64
  %24 = shl nuw i64 %23, 32
  %25 = zext i32 %22 to i64
  %26 = or disjoint i64 %24, %25
  br label %27

27:                                               ; preds = %16, %3
  %28 = phi i64 [ %15, %3 ], [ %26, %16 ]
  ret i64 %28
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local i64 @__ra_f32_to_u64(float noundef %0) local_unnamed_addr #0 {
  %2 = fpext float %0 to double
  %3 = fmul double %2, f0x3DF0000000000000
  %4 = fptoui double %3 to i32
  %5 = uitofp i32 %4 to double
  %6 = fneg double %5
  %7 = tail call double @llvm.fmuladd.f64(double %6, double f0x41F0000000000000, double %2)
  %8 = fptoui double %7 to i32
  %9 = zext i32 %4 to i64
  %10 = shl nuw i64 %9, 32
  %11 = zext i32 %8 to i64
  %12 = or disjoint i64 %10, %11
  ret i64 %12
}

; Function Attrs: mustprogress nofree norecurse nosync nounwind willreturn memory(none)
define dso_local i64 @__ra_f32_to_i64(float noundef %0) local_unnamed_addr #0 {
  %2 = fpext float %0 to double
  %3 = fcmp olt float %0, 0.000000e+00
  br i1 %3, label %4, label %17

4:                                                ; preds = %1
  %5 = fneg double %2
  %6 = fmul nnan double %2, f0xBDF0000000000000
  %7 = fptoui double %6 to i32
  %8 = uitofp i32 %7 to double
  %9 = fneg double %8
  %10 = tail call double @llvm.fmuladd.f64(double %9, double f0x41F0000000000000, double %5)
  %11 = fptoui double %10 to i32
  %12 = sub i32 0, %7
  %13 = zext i32 %12 to i64
  %14 = shl nuw i64 %13, 32
  %15 = zext i32 %11 to i64
  %16 = sub i64 %14, %15
  br label %28

17:                                               ; preds = %1
  %18 = fmul double %2, f0x3DF0000000000000
  %19 = fptoui double %18 to i32
  %20 = uitofp i32 %19 to double
  %21 = fneg double %20
  %22 = tail call double @llvm.fmuladd.f64(double %21, double f0x41F0000000000000, double %2)
  %23 = fptoui double %22 to i32
  %24 = zext i32 %19 to i64
  %25 = shl nuw i64 %24, 32
  %26 = zext i32 %23 to i64
  %27 = or disjoint i64 %25, %26
  br label %28

28:                                               ; preds = %4, %17
  %29 = phi i64 [ %16, %4 ], [ %27, %17 ]
  ret i64 %29
}

attributes #0 = { mustprogress nofree norecurse nosync nounwind willreturn memory(none) "no-builtins" "no-trapping-math"="true" "stack-protector-buffer-size"="8" "target-cpu"="mips32r2" "target-features"="+fpxx,+mips32r2,+nooddspreg,-noabicalls" }
attributes #1 = { mustprogress nocallback nocreateundeforpoison nofree nosync nounwind speculatable willreturn memory(none) }

!llvm.ident = !{!0}
!llvm.errno.tbaa = !{!1}

!0 = !{!"clang version 23.1.7 (https://github.com/llvm/llvm-project 6532c21545b74e8dbc62183785d397da73e2442e)"}
!1 = !{!2, !3, i64 0}
!2 = !{!"__libc_errno", !3, i64 0}
!3 = !{!"int", !4, i64 0}
!4 = !{!"omnipotent char", !5, i64 0}
!5 = !{!"Simple C/C++ TBAA"}
