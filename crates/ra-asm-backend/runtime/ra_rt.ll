; ModuleID = 'ra_rt.c'

; Function Attrs: noinline nounwind optnone
define dso_local i32 @__ra_shl32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i32, align 4
  %4 = alloca i32, align 4
  store i32 %0, ptr %3, align 4, !tbaa !6
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 16
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i32, ptr %3, align 4, !tbaa !6
  %10 = shl i32 %9, 16
  store i32 %10, ptr %3, align 4, !tbaa !6
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 8
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i32, ptr %3, align 4, !tbaa !6
  %17 = shl i32 %16, 8
  store i32 %17, ptr %3, align 4, !tbaa !6
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 4
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i32, ptr %3, align 4, !tbaa !6
  %24 = shl i32 %23, 4
  store i32 %24, ptr %3, align 4, !tbaa !6
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 2
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i32, ptr %3, align 4, !tbaa !6
  %31 = shl i32 %30, 2
  store i32 %31, ptr %3, align 4, !tbaa !6
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 1
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i32, ptr %3, align 4, !tbaa !6
  %38 = shl i32 %37, 1
  store i32 %38, ptr %3, align 4, !tbaa !6
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %3, align 4, !tbaa !6
  ret i32 %40
}

; Function Attrs: noinline nounwind optnone
define dso_local i32 @__ra_lshr32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i32, align 4
  %4 = alloca i32, align 4
  store i32 %0, ptr %3, align 4, !tbaa !6
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 16
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i32, ptr %3, align 4, !tbaa !6
  %10 = lshr i32 %9, 16
  store i32 %10, ptr %3, align 4, !tbaa !6
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 8
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i32, ptr %3, align 4, !tbaa !6
  %17 = lshr i32 %16, 8
  store i32 %17, ptr %3, align 4, !tbaa !6
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 4
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i32, ptr %3, align 4, !tbaa !6
  %24 = lshr i32 %23, 4
  store i32 %24, ptr %3, align 4, !tbaa !6
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 2
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i32, ptr %3, align 4, !tbaa !6
  %31 = lshr i32 %30, 2
  store i32 %31, ptr %3, align 4, !tbaa !6
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 1
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i32, ptr %3, align 4, !tbaa !6
  %38 = lshr i32 %37, 1
  store i32 %38, ptr %3, align 4, !tbaa !6
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %3, align 4, !tbaa !6
  ret i32 %40
}

; Function Attrs: noinline nounwind optnone
define dso_local i32 @__ra_ashr32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i32, align 4
  %4 = alloca i32, align 4
  store i32 %0, ptr %3, align 4, !tbaa !6
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 16
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i32, ptr %3, align 4, !tbaa !6
  %10 = ashr i32 %9, 16
  store i32 %10, ptr %3, align 4, !tbaa !6
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 8
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i32, ptr %3, align 4, !tbaa !6
  %17 = ashr i32 %16, 8
  store i32 %17, ptr %3, align 4, !tbaa !6
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 4
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i32, ptr %3, align 4, !tbaa !6
  %24 = ashr i32 %23, 4
  store i32 %24, ptr %3, align 4, !tbaa !6
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 2
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i32, ptr %3, align 4, !tbaa !6
  %31 = ashr i32 %30, 2
  store i32 %31, ptr %3, align 4, !tbaa !6
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 1
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i32, ptr %3, align 4, !tbaa !6
  %38 = ashr i32 %37, 1
  store i32 %38, ptr %3, align 4, !tbaa !6
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %3, align 4, !tbaa !6
  ret i32 %40
}

; Function Attrs: noinline nounwind optnone
define dso_local i64 @__ra_shl64(i64 noundef zeroext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i64, align 8
  %4 = alloca i32, align 4
  store i64 %0, ptr %3, align 8, !tbaa !7
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 32
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i64, ptr %3, align 8, !tbaa !7
  %10 = shl i64 %9, 32
  store i64 %10, ptr %3, align 8, !tbaa !7
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 16
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i64, ptr %3, align 8, !tbaa !7
  %17 = shl i64 %16, 16
  store i64 %17, ptr %3, align 8, !tbaa !7
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 8
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i64, ptr %3, align 8, !tbaa !7
  %24 = shl i64 %23, 8
  store i64 %24, ptr %3, align 8, !tbaa !7
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 4
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i64, ptr %3, align 8, !tbaa !7
  %31 = shl i64 %30, 4
  store i64 %31, ptr %3, align 8, !tbaa !7
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 2
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i64, ptr %3, align 8, !tbaa !7
  %38 = shl i64 %37, 2
  store i64 %38, ptr %3, align 8, !tbaa !7
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %4, align 4, !tbaa !6
  %41 = and i32 %40, 1
  %42 = icmp ne i32 %41, 0
  br i1 %42, label %43, label %46

43:                                               ; preds = %39
  %44 = load i64, ptr %3, align 8, !tbaa !7
  %45 = shl i64 %44, 1
  store i64 %45, ptr %3, align 8, !tbaa !7
  br label %46

46:                                               ; preds = %43, %39
  %47 = load i64, ptr %3, align 8, !tbaa !7
  ret i64 %47
}

; Function Attrs: noinline nounwind optnone
define dso_local i64 @__ra_lshr64(i64 noundef zeroext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i64, align 8
  %4 = alloca i32, align 4
  store i64 %0, ptr %3, align 8, !tbaa !7
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 32
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i64, ptr %3, align 8, !tbaa !7
  %10 = lshr i64 %9, 32
  store i64 %10, ptr %3, align 8, !tbaa !7
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 16
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i64, ptr %3, align 8, !tbaa !7
  %17 = lshr i64 %16, 16
  store i64 %17, ptr %3, align 8, !tbaa !7
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 8
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i64, ptr %3, align 8, !tbaa !7
  %24 = lshr i64 %23, 8
  store i64 %24, ptr %3, align 8, !tbaa !7
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 4
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i64, ptr %3, align 8, !tbaa !7
  %31 = lshr i64 %30, 4
  store i64 %31, ptr %3, align 8, !tbaa !7
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 2
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i64, ptr %3, align 8, !tbaa !7
  %38 = lshr i64 %37, 2
  store i64 %38, ptr %3, align 8, !tbaa !7
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %4, align 4, !tbaa !6
  %41 = and i32 %40, 1
  %42 = icmp ne i32 %41, 0
  br i1 %42, label %43, label %46

43:                                               ; preds = %39
  %44 = load i64, ptr %3, align 8, !tbaa !7
  %45 = lshr i64 %44, 1
  store i64 %45, ptr %3, align 8, !tbaa !7
  br label %46

46:                                               ; preds = %43, %39
  %47 = load i64, ptr %3, align 8, !tbaa !7
  ret i64 %47
}

; Function Attrs: noinline nounwind optnone
define dso_local i64 @__ra_ashr64(i64 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #0 {
  %3 = alloca i64, align 8
  %4 = alloca i32, align 4
  store i64 %0, ptr %3, align 8, !tbaa !7
  store i32 %1, ptr %4, align 4, !tbaa !6
  %5 = load i32, ptr %4, align 4, !tbaa !6
  %6 = and i32 %5, 32
  %7 = icmp ne i32 %6, 0
  br i1 %7, label %8, label %11

8:                                                ; preds = %2
  %9 = load i64, ptr %3, align 8, !tbaa !7
  %10 = ashr i64 %9, 32
  store i64 %10, ptr %3, align 8, !tbaa !7
  br label %11

11:                                               ; preds = %8, %2
  %12 = load i32, ptr %4, align 4, !tbaa !6
  %13 = and i32 %12, 16
  %14 = icmp ne i32 %13, 0
  br i1 %14, label %15, label %18

15:                                               ; preds = %11
  %16 = load i64, ptr %3, align 8, !tbaa !7
  %17 = ashr i64 %16, 16
  store i64 %17, ptr %3, align 8, !tbaa !7
  br label %18

18:                                               ; preds = %15, %11
  %19 = load i32, ptr %4, align 4, !tbaa !6
  %20 = and i32 %19, 8
  %21 = icmp ne i32 %20, 0
  br i1 %21, label %22, label %25

22:                                               ; preds = %18
  %23 = load i64, ptr %3, align 8, !tbaa !7
  %24 = ashr i64 %23, 8
  store i64 %24, ptr %3, align 8, !tbaa !7
  br label %25

25:                                               ; preds = %22, %18
  %26 = load i32, ptr %4, align 4, !tbaa !6
  %27 = and i32 %26, 4
  %28 = icmp ne i32 %27, 0
  br i1 %28, label %29, label %32

29:                                               ; preds = %25
  %30 = load i64, ptr %3, align 8, !tbaa !7
  %31 = ashr i64 %30, 4
  store i64 %31, ptr %3, align 8, !tbaa !7
  br label %32

32:                                               ; preds = %29, %25
  %33 = load i32, ptr %4, align 4, !tbaa !6
  %34 = and i32 %33, 2
  %35 = icmp ne i32 %34, 0
  br i1 %35, label %36, label %39

36:                                               ; preds = %32
  %37 = load i64, ptr %3, align 8, !tbaa !7
  %38 = ashr i64 %37, 2
  store i64 %38, ptr %3, align 8, !tbaa !7
  br label %39

39:                                               ; preds = %36, %32
  %40 = load i32, ptr %4, align 4, !tbaa !6
  %41 = and i32 %40, 1
  %42 = icmp ne i32 %41, 0
  br i1 %42, label %43, label %46

43:                                               ; preds = %39
  %44 = load i64, ptr %3, align 8, !tbaa !7
  %45 = ashr i64 %44, 1
  store i64 %45, ptr %3, align 8, !tbaa !7
  br label %46

46:                                               ; preds = %43, %39
  %47 = load i64, ptr %3, align 8, !tbaa !7
  ret i64 %47
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i32 @__ra_udiv32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #1 {
  br label %3

3:                                                ; preds = %2, %3
  %4 = phi i32 [ %0, %2 ], [ %9, %3 ]
  %5 = phi i32 [ 0, %2 ], [ %18, %3 ]
  %6 = phi i32 [ 0, %2 ], [ %17, %3 ]
  %7 = phi i32 [ 0, %2 ], [ %15, %3 ]
  %8 = tail call i32 @llvm.fshl.i32(i32 %6, i32 %4, i32 1)
  %9 = shl i32 %4, 1
  %10 = shl i32 %7, 1
  %11 = icmp uge i32 %8, %1
  %12 = icmp slt i32 %6, 0
  %13 = or i1 %12, %11
  %14 = zext i1 %13 to i32
  %15 = or disjoint i32 %10, %14
  %16 = select i1 %13, i32 %1, i32 0
  %17 = sub i32 %8, %16
  %18 = add nuw nsw i32 %5, 1
  %19 = icmp eq i32 %18, 32
  br i1 %19, label %20, label %3, !llvm.loop !9

20:                                               ; preds = %3
  ret i32 %15
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i32 @__ra_urem32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #1 {
  br label %3

3:                                                ; preds = %2, %3
  %4 = phi i32 [ %0, %2 ], [ %8, %3 ]
  %5 = phi i32 [ 0, %2 ], [ %14, %3 ]
  %6 = phi i32 [ 0, %2 ], [ %13, %3 ]
  %7 = tail call i32 @llvm.fshl.i32(i32 %6, i32 %4, i32 1)
  %8 = shl i32 %4, 1
  %9 = icmp uge i32 %7, %1
  %10 = icmp slt i32 %6, 0
  %11 = or i1 %10, %9
  %12 = select i1 %11, i32 %1, i32 0
  %13 = sub i32 %7, %12
  %14 = add nuw nsw i32 %5, 1
  %15 = icmp eq i32 %14, 32
  br i1 %15, label %16, label %3, !llvm.loop !9

16:                                               ; preds = %3
  ret i32 %13
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i32 @__ra_sdiv32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #1 {
  %3 = tail call i32 @llvm.abs.i32(i32 %0, i1 false)
  %4 = tail call i32 @llvm.abs.i32(i32 %1, i1 false)
  br label %5

5:                                                ; preds = %2, %5
  %6 = phi i32 [ %3, %2 ], [ %11, %5 ]
  %7 = phi i32 [ 0, %2 ], [ %20, %5 ]
  %8 = phi i32 [ 0, %2 ], [ %19, %5 ]
  %9 = phi i32 [ 0, %2 ], [ %17, %5 ]
  %10 = tail call i32 @llvm.fshl.i32(i32 %8, i32 %6, i32 1)
  %11 = shl i32 %6, 1
  %12 = shl i32 %9, 1
  %13 = icmp uge i32 %10, %4
  %14 = icmp slt i32 %8, 0
  %15 = or i1 %14, %13
  %16 = zext i1 %15 to i32
  %17 = or disjoint i32 %12, %16
  %18 = select i1 %15, i32 %4, i32 0
  %19 = sub i32 %10, %18
  %20 = add nuw nsw i32 %7, 1
  %21 = icmp eq i32 %20, 32
  br i1 %21, label %22, label %5, !llvm.loop !9

22:                                               ; preds = %5
  %23 = xor i32 %1, %0
  %24 = sub i32 0, %17
  %25 = icmp slt i32 %23, 0
  %26 = select i1 %25, i32 %24, i32 %17
  ret i32 %26
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i32 @__ra_srem32(i32 noundef signext %0, i32 noundef signext %1) local_unnamed_addr #1 {
  %3 = tail call i32 @llvm.abs.i32(i32 %0, i1 false)
  %4 = tail call i32 @llvm.abs.i32(i32 %1, i1 false)
  br label %5

5:                                                ; preds = %2, %5
  %6 = phi i32 [ %3, %2 ], [ %10, %5 ]
  %7 = phi i32 [ 0, %2 ], [ %16, %5 ]
  %8 = phi i32 [ 0, %2 ], [ %15, %5 ]
  %9 = tail call i32 @llvm.fshl.i32(i32 %8, i32 %6, i32 1)
  %10 = shl i32 %6, 1
  %11 = icmp uge i32 %9, %4
  %12 = icmp slt i32 %8, 0
  %13 = or i1 %12, %11
  %14 = select i1 %13, i32 %4, i32 0
  %15 = sub i32 %9, %14
  %16 = add nuw nsw i32 %7, 1
  %17 = icmp eq i32 %16, 32
  br i1 %17, label %18, label %5, !llvm.loop !9

18:                                               ; preds = %5
  %19 = icmp slt i32 %0, 0
  %20 = sub i32 0, %15
  %21 = select i1 %19, i32 %20, i32 %15
  ret i32 %21
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i64 @__ra_udiv64(i64 noundef zeroext %0, i64 noundef zeroext %1) local_unnamed_addr #1 {
  br label %3

3:                                                ; preds = %2, %3
  %4 = phi i64 [ %0, %2 ], [ %11, %3 ]
  %5 = phi i32 [ 0, %2 ], [ %21, %3 ]
  %6 = phi i64 [ 0, %2 ], [ %20, %3 ]
  %7 = phi i64 [ 0, %2 ], [ %18, %3 ]
  %8 = lshr i64 %6, 63
  %9 = trunc nuw nsw i64 %8 to i32
  %10 = tail call i64 @llvm.fshl.i64(i64 %6, i64 %4, i64 1)
  %11 = shl i64 %4, 1
  %12 = shl i64 %7, 1
  %13 = icmp uge i64 %10, %1
  %14 = zext i1 %13 to i32
  %15 = or i32 %14, %9
  %16 = icmp eq i32 %15, 0
  %17 = zext nneg i32 %15 to i64
  %18 = or disjoint i64 %12, %17
  %19 = select i1 %16, i64 0, i64 %1
  %20 = sub i64 %10, %19
  %21 = add nuw nsw i32 %5, 1
  %22 = icmp eq i32 %21, 64
  br i1 %22, label %23, label %3, !llvm.loop !11

23:                                               ; preds = %3
  ret i64 %18
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i64 @__ra_urem64(i64 noundef zeroext %0, i64 noundef zeroext %1) local_unnamed_addr #1 {
  br label %3

3:                                                ; preds = %2, %3
  %4 = phi i64 [ %0, %2 ], [ %10, %3 ]
  %5 = phi i32 [ 0, %2 ], [ %17, %3 ]
  %6 = phi i64 [ 0, %2 ], [ %16, %3 ]
  %7 = lshr i64 %6, 63
  %8 = trunc nuw nsw i64 %7 to i32
  %9 = tail call i64 @llvm.fshl.i64(i64 %6, i64 %4, i64 1)
  %10 = shl i64 %4, 1
  %11 = icmp uge i64 %9, %1
  %12 = zext i1 %11 to i32
  %13 = or i32 %12, %8
  %14 = icmp eq i32 %13, 0
  %15 = select i1 %14, i64 0, i64 %1
  %16 = sub i64 %9, %15
  %17 = add nuw nsw i32 %5, 1
  %18 = icmp eq i32 %17, 64
  br i1 %18, label %19, label %3, !llvm.loop !11

19:                                               ; preds = %3
  ret i64 %16
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i64 @__ra_sdiv64(i64 noundef signext %0, i64 noundef signext %1) local_unnamed_addr #1 {
  %3 = tail call i64 @llvm.abs.i64(i64 %0, i1 false)
  %4 = tail call i64 @llvm.abs.i64(i64 %1, i1 false)
  br label %5

5:                                                ; preds = %2, %5
  %6 = phi i64 [ %3, %2 ], [ %13, %5 ]
  %7 = phi i32 [ 0, %2 ], [ %23, %5 ]
  %8 = phi i64 [ 0, %2 ], [ %22, %5 ]
  %9 = phi i64 [ 0, %2 ], [ %20, %5 ]
  %10 = lshr i64 %8, 63
  %11 = trunc nuw nsw i64 %10 to i32
  %12 = tail call i64 @llvm.fshl.i64(i64 %8, i64 %6, i64 1)
  %13 = shl i64 %6, 1
  %14 = shl i64 %9, 1
  %15 = icmp uge i64 %12, %4
  %16 = zext i1 %15 to i32
  %17 = or i32 %16, %11
  %18 = icmp eq i32 %17, 0
  %19 = zext nneg i32 %17 to i64
  %20 = or disjoint i64 %14, %19
  %21 = select i1 %18, i64 0, i64 %4
  %22 = sub i64 %12, %21
  %23 = add nuw nsw i32 %7, 1
  %24 = icmp eq i32 %23, 64
  br i1 %24, label %25, label %5, !llvm.loop !11

25:                                               ; preds = %5
  %26 = lshr i64 %0, 63
  %27 = trunc nuw nsw i64 %26 to i32
  %28 = lshr i64 %1, 63
  %29 = trunc nuw nsw i64 %28 to i32
  %30 = icmp eq i32 %27, %29
  %31 = sub i64 0, %20
  %32 = select i1 %30, i64 %20, i64 %31
  ret i64 %32
}

; Function Attrs: nofree norecurse nosync nounwind memory(none)
define dso_local i64 @__ra_srem64(i64 noundef signext %0, i64 noundef signext %1) local_unnamed_addr #1 {
  %3 = tail call i64 @llvm.abs.i64(i64 %0, i1 false)
  %4 = tail call i64 @llvm.abs.i64(i64 %1, i1 false)
  br label %5

5:                                                ; preds = %2, %5
  %6 = phi i64 [ %3, %2 ], [ %12, %5 ]
  %7 = phi i32 [ 0, %2 ], [ %19, %5 ]
  %8 = phi i64 [ 0, %2 ], [ %18, %5 ]
  %9 = lshr i64 %8, 63
  %10 = trunc nuw nsw i64 %9 to i32
  %11 = tail call i64 @llvm.fshl.i64(i64 %8, i64 %6, i64 1)
  %12 = shl i64 %6, 1
  %13 = icmp uge i64 %11, %4
  %14 = zext i1 %13 to i32
  %15 = or i32 %14, %10
  %16 = icmp eq i32 %15, 0
  %17 = select i1 %16, i64 0, i64 %4
  %18 = sub i64 %11, %17
  %19 = add nuw nsw i32 %7, 1
  %20 = icmp eq i32 %19, 64
  br i1 %20, label %21, label %5, !llvm.loop !11

21:                                               ; preds = %5
  %22 = icmp slt i64 %0, 0
  %23 = sub i64 0, %18
  %24 = select i1 %22, i64 %23, i64 %18
  ret i64 %24
}

; Function Attrs: nocallback nocreateundeforpoison nofree nosync nounwind speculatable willreturn memory(none)
declare i32 @llvm.fshl.i32(i32, i32, i32) #2

; Function Attrs: nocallback nofree nosync nounwind speculatable willreturn memory(none)
declare i32 @llvm.abs.i32(i32, i1 immarg) #3

; Function Attrs: nocallback nocreateundeforpoison nofree nosync nounwind speculatable willreturn memory(none)
declare i64 @llvm.fshl.i64(i64, i64, i64) #2

; Function Attrs: nocallback nofree nosync nounwind speculatable willreturn memory(none)
declare i64 @llvm.abs.i64(i64, i1 immarg) #3

attributes #0 = { noinline nounwind optnone "no-builtins" "no-trapping-math"="true" "stack-protector-buffer-size"="8" "target-cpu"="mips32r2" "target-features"="+fpxx,+mips32r2,+nooddspreg,-noabicalls" }
attributes #1 = { nofree norecurse nosync nounwind memory(none) "no-builtins" "no-trapping-math"="true" "stack-protector-buffer-size"="8" "target-cpu"="mips32r2" "target-features"="+fpxx,+mips32r2,+nooddspreg,-noabicalls" }
attributes #2 = { nocallback nocreateundeforpoison nofree nosync nounwind speculatable willreturn memory(none) }
attributes #3 = { nocallback nofree nosync nounwind speculatable willreturn memory(none) }

!llvm.ident = !{!0}
!llvm.errno.tbaa = !{!1}

!0 = !{!"clang version 23.1.7 (https://github.com/llvm/llvm-project 6532c21545b74e8dbc62183785d397da73e2442e)"}
!1 = !{!2, !3, i64 0}
!2 = !{!"__libc_errno", !3, i64 0}
!3 = !{!"int", !4, i64 0}
!4 = !{!"omnipotent char", !5, i64 0}
!5 = !{!"Simple C/C++ TBAA"}
!6 = !{!3, !3, i64 0}
!7 = !{!8, !8, i64 0}
!8 = !{!"long long", !4, i64 0}
!9 = distinct !{!9, !10}
!10 = !{!"llvm.loop.mustprogress"}
!11 = distinct !{!11, !10}
