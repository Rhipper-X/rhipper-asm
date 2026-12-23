//! The analysis against the fixtures and their linker maps.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ra_asm_analysis::{Analysis, Terminator, analyze};
use ra_asm_pe::Image;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin").join(name)
}

fn load(name: &str) -> Image {
    ra_asm_pe::load(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e:#}"))
}

/// The functions of the `.text` section as the linker map names them: `name -> address`. The
/// import thunks the linker adds (`kernel32:KERNEL32.dll`) are left out: nothing calls them.
fn map_functions(name: &str) -> BTreeMap<String, u64> {
    let text = std::fs::read_to_string(fixture(name)).unwrap();
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 || !parts[0].starts_with("0001:") {
            continue;
        }
        // The section line (` 0001:00000000 000005f0H .text CODE`) and the linker's import thunks.
        if parts[1].ends_with('H') || parts[3].starts_with("kernel32:") {
            continue;
        }
        let address = u64::from_str_radix(parts[2], 16).unwrap();
        // The 32-bit map decorates: `_print_int`, `_WriteFile@20`. A C++ name (`?area@Rect@@UEBAHXZ`)
        // stays whole.
        let raw = parts[1];
        let name = if raw.starts_with('?') { raw } else { raw.trim_start_matches('_').split('@').next().unwrap() };
        out.insert(name.to_owned(), address);
    }
    out
}

/// The functions of an rhtest map: `address -> name`. MSVC's `link` flags a function with `f`
/// and lists the statics under `Static symbols`; lld (the clang builds) flags nothing, so there
/// every decorated code symbol counts (`_name`, `@name@4`, `?name@@...`), and the labels the
/// assembler-written runtime objects leak (`L1`, `cs10`, `$ehgcr_4_31`) do not. The import thunks
/// (`ucrt:api-ms-win-crt-runtime-l1-1-0.dll`) are left out: the analysis knows them as thunks,
/// not as functions of the program. The exception funclets (`__catch$f$0`, `?dtor$3@?0?f@4HA`)
/// are pieces of their function, not functions.
fn rhtest_map_functions(path: &Path) -> BTreeMap<u64, String> {
    let text = std::fs::read_to_string(path).unwrap();
    let msvc = text.lines().any(|l| l.split_whitespace().nth(3) == Some("f"));
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 || !parts[0].starts_with("0001:") || parts[1].ends_with('H') {
            continue;
        }
        let object = *parts.last().unwrap();
        let symbol = parts[1];
        let decorated = symbol.starts_with(['_', '@', '?']);
        let funclet = ["__catch$", "__unwindfunclet$", "?catch$", "?dtor$"].iter().any(|p| symbol.starts_with(p));
        let thunk = Path::new(object).extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"));
        let address = u64::from_str_radix(parts[2], 16).unwrap();
        // x64 decorates no C name, so an undecorated symbol of a 64-bit image is a function too,
        // but for the labels the compiler leaves inside one (`$ehgcr_…`, the EH guard targets)
        let wide = address > u64::from(u32::MAX) && !symbol.starts_with('$');
        if thunk || (msvc && parts[3] != "f") || (!msvc && !decorated && !wide) || funclet {
            continue;
        }
        out.entry(address).or_insert_with(|| parts[1].to_owned());
    }
    out
}

/// Every rhtest binary with its map: `<name>-<variant>.exe` beside `<name>-<variant>.map`.
fn rhtest_binaries() -> Vec<(PathBuf, PathBuf)> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rhtest");
    let mut out: Vec<(PathBuf, PathBuf)> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| {
            let path = e.ok()?.path();
            (path.extension()? == "exe").then(|| (path.clone(), path.with_extension("map")))
        })
        .collect();
    out.sort();
    assert!(!out.is_empty(), "rhtest binaries under {}", dir.display());
    out
}

fn by_name<'a>(analysis: &'a Analysis<'_>, map: &BTreeMap<String, u64>, name: &str) -> &'a ra_asm_analysis::Function {
    let address = map[name];
    analysis.function(address).unwrap_or_else(|| panic!("{name} at {address:#x} is a function"))
}

#[test]
fn finds_exactly_the_functions_of_the_linker_maps() {
    for (binary, map) in [
        ("hello64.exe", "hello64.map"),
        ("hello32.exe", "hello32.map"),
        ("control64.exe", "control64.map"),
        ("control32.exe", "control32.map"),
        ("classes64.exe", "classes64.map"),
        ("classes32.exe", "classes32.map"),
    ] {
        let image = load(binary);
        let analysis = analyze(&image);
        let expected = map_functions(map);
        let mut ours: Vec<u64> = analysis.functions.keys().copied().collect();
        let mut theirs: Vec<u64> = expected.values().copied().collect();
        ours.sort_unstable();
        theirs.sort_unstable();
        assert_eq!(ours, theirs, "{binary}: the functions ({})", expected.keys().cloned().collect::<Vec<_>>().join(", "));
        // classes has a virtual call in tail position: a jump through the vtable, which no
        // analysis of the image resolves.
        let unresolved: Vec<&String> = analysis.warnings.iter().filter(|w| !w.contains("indirect jump")).collect();
        assert!(unresolved.is_empty(), "{binary}: {:?}", analysis.warnings);
        // The map beside the fixture names its entry; the host's runtime owns the bare name.
        assert_eq!(analysis.name_of(image.entry_point().unwrap()), "mainCRTStartup_");
    }
}

/// computed reaches three functions only through addresses it computes at run time, and nothing
/// in the image refers to them: the analysis finds every other function of the map and not these.
#[test]
fn the_functions_computed_reaches_by_arithmetic_are_not_found() {
    for (binary, map) in [("computed64.exe", "computed64.map"), ("computed32.exe", "computed32.map")] {
        let image = load(binary);
        let analysis = analyze(&image);
        let expected = map_functions(map);
        let hidden = ["h_blend", "h_fold", "h_weigh"].map(|name| expected[name]);
        for (name, address) in &expected {
            assert_eq!(
                analysis.function(*address).is_some(),
                !hidden.contains(address),
                "{binary}: {name} at {address:#x} (found: {:x?})",
                analysis.functions.keys().collect::<Vec<_>>()
            );
        }
        assert_eq!(
            analysis.functions.len(),
            expected.len() - hidden.len(),
            "{binary}: {:x?}",
            analysis.functions.keys().collect::<Vec<_>>()
        );
    }
}

/// The MSVC map beside `core-O2.exe` names its functions: each map function keeps its symbol as
/// the map has it, and its name is the source's.
#[test]
fn the_link_map_beside_the_image_names_its_functions() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rhtest");
    let image = ra_asm_pe::load(&dir.join("core-O2.exe")).unwrap();
    assert!(!image.warnings.iter().any(|w| w.starts_with("symbols:")), "{:?}", image.warnings);
    let analysis = analyze(&image);
    let expected = rhtest_map_functions(&dir.join("core-O2.map"));
    for (&address, symbol) in &expected {
        let f = analysis.function(address).unwrap_or_else(|| panic!("{symbol} at {address:#x} is a function"));
        assert_eq!(f.symbol.as_deref(), Some(symbol.as_str()), "{symbol} at {address:#x} is named {}", f.name);
    }
    let run = analysis.functions.values().find(|f| f.symbol.as_deref() == Some("_rhtest_run")).expect("_rhtest_run");
    assert_eq!(run.name, "rhtest_run");
}

/// A Windows program the runtime's `WinMainCRTStartup` starts has no `main`: the port starts at
/// `WinMain`. A dead `main` is no entry: a program linked with SDL's `SDL2main.lib` has SDL's
/// `WinMain` and, after it, a `main` that nothing calls, which the port left out and its startup
/// called.
#[test]
fn a_program_without_a_live_main_starts_at_win_main() {
    use ra_asm_analysis::{Reach, symbols};
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rhtest");
    let image = ra_asm_pe::load(&dir.join("core-static.exe")).unwrap();
    let analysis = analyze(&image);
    let mut functions = analysis.functions.clone();
    let main = functions.values_mut().find(|f| f.symbol.as_deref() == Some("_main")).expect("_main");
    main.name = "main".to_owned();
    main.reach = Reach::Dead("after a ret and fill".to_owned());
    let mut win_main = main.clone();
    win_main.entry = 0x40fff0;
    win_main.name = symbols::WIN_MAIN.to_owned();
    win_main.reach = Reach::Named;
    functions.insert(win_main.entry, win_main);
    assert_eq!(symbols::program_entry(&image, &functions), Some(0x40fff0));
}

/// A `/MT` build with no PDB (`core-static.exe`, `int64-static.exe`): the map's libraries tell
/// the C runtime's functions apart, the startup among them, so the port starts at `main`; the
/// host links a runtime function by its plain name, underscores kept; the x86 helpers the host
/// has no equal of stay the program's.
#[test]
fn the_link_map_tells_the_static_runtime_apart() {
    use ra_asm_analysis::Kind;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/rhtest");
    for (binary, helper) in [("core-static.exe", "@__security_check_cookie@4"), ("int64-static.exe", "__alldiv")] {
        let image = ra_asm_pe::load(&dir.join(binary)).unwrap();
        let analysis = analyze(&image);
        let entry = analysis.function(image.entry_point().unwrap()).unwrap();
        assert!(matches!(&entry.kind, Kind::Runtime(host) if host == "mainCRTStartup"), "{binary}: the entry is {:?}", entry.kind);
        let main = analysis.functions.values().find(|f| f.symbol.as_deref() == Some("_main")).expect("_main");
        assert!(matches!(main.kind, Kind::Normal), "{binary}: main is {:?}", main.kind);
        assert_eq!(analysis.program_entry, Some(main.entry), "{binary}: the port starts at main");
        let ported: Vec<&str> = analysis.ported().map(|f| f.name.as_str()).collect();
        assert!(ported.len() < 100, "{binary}: {} ported functions: {ported:?}", ported.len());
        let runtime = analysis.functions.values().filter(|f| matches!(f.kind, Kind::Runtime(_))).count();
        assert!(runtime > 400, "{binary}: {runtime} runtime functions");
        assert!(
            analysis.functions.values().any(|f| matches!(&f.kind, Kind::Runtime(host) if host == "__security_init_cookie")),
            "{binary}: the host's name keeps its underscores"
        );
        let kept =
            analysis.functions.values().find(|f| f.symbol.as_deref() == Some(helper)).unwrap_or_else(|| panic!("{binary}: {helper}"));
        assert!(matches!(kept.kind, Kind::Normal), "{binary}: {} is {:?}", kept.name, kept.kind);
    }
}

/// The MSVC shapes over the rhtest programs: `int 3` padding between functions, jump tables in
/// `.text`, `__security_check_cookie`, the hot and cold halves of one function, the CRT's own
/// code. A map function the analysis misses, one it splits (an entry of ours inside a map
/// function) and one it invents all fail by name. The C runtime the map tells apart (the `/MT`
/// builds) is the host's, not ported: the labels its assembly leaks into the map (`_lu_top`,
/// `__rtinfpop`), its funclets and the pieces of its own functions are not held against it.
#[test]
fn finds_the_functions_of_the_rhtest_maps() {
    let mut failures = Vec::new();
    for (binary, map) in rhtest_binaries() {
        let name = binary.file_name().unwrap().to_string_lossy().into_owned();
        let image = ra_asm_pe::load(&binary).unwrap_or_else(|e| panic!("{name}: {e:#}"));
        let analysis = analyze(&image);
        let expected = rhtest_map_functions(&map);
        let runtime_symbol = |address: u64| {
            let library = image.symbols.binary_search_by_key(&address, |s| s.va).ok().and_then(|i| image.symbols[i].library.as_deref());
            library.is_some_and(ra_asm_analysis::symbols::is_runtime_library)
        };
        let runtime_function = |f: &ra_asm_analysis::Function| matches!(f.kind, ra_asm_analysis::Kind::Runtime(_));
        let mut lines = Vec::new();
        for (&address, symbol) in &expected {
            if analysis.function(address).is_none() && !runtime_symbol(address) {
                let inside = analysis.containing(address).map(|f| format!(" (inside {} at {:#x})", f.name, f.entry)).unwrap_or_default();
                lines.push(format!("  missed {symbol} at {address:#x}{inside}"));
            }
        }
        for f in analysis.functions.values() {
            if f.is_thunk() || expected.contains_key(&f.entry) || runtime_function(f) {
                continue;
            }
            match expected.range(..f.entry).next_back() {
                Some((&start, _)) if runtime_symbol(start) => {}
                Some((&start, symbol)) => lines.push(format!("  split {symbol} at {start:#x}: an entry at {:#x}", f.entry)),
                None => lines.push(format!("  invented {} at {:#x}", f.name, f.entry)),
            }
        }
        if !lines.is_empty() {
            failures.push(format!("{name}: {} map functions, {} found\n{}", expected.len(), analysis.functions.len(), lines.join("\n")));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_rtti_names_the_classes_and_their_virtual_functions() {
    for (binary, map) in [("classes64.exe", "classes64.map"), ("classes32.exe", "classes32.map")] {
        let image = load(binary);
        let bare_image = Image::parse(std::fs::read(fixture(binary)).unwrap()).unwrap();
        let analysis = analyze(&image);
        let expected = map_functions(map);
        let by_name = |name: &str| analysis.classes.iter().find(|c| c.name == name).unwrap_or_else(|| panic!("{binary}: class {name}"));

        // Shape is never instantiated: it has no vtable, and is known as a base of Square and Rect.
        let names: Vec<&str> = analysis.classes.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names.len(), 4, "{binary}: {names:?}");
        let shape = by_name("Shape");
        assert!(
            shape.bases.is_empty() && shape.vtables.is_empty(),
            "{binary}: Shape has {:?} and {} vtables",
            shape.bases,
            shape.vtables.len()
        );
        let square = by_name("Square");
        assert_eq!(square.bases, ["Shape"]);
        assert_eq!(square.direct_bases, ["Shape"]);
        assert_eq!(square.vtables.len(), 1);
        assert_eq!(square.vtables[0].functions.len(), 3, "{binary}: area, name and the inherited scale");
        let rect = by_name("Rect");
        assert_eq!(rect.bases, ["Shape", "Named"]);
        assert_eq!(rect.direct_bases, ["Shape", "Named"]);
        assert_eq!(rect.vtables.len(), 2, "{binary}: one vtable per base with virtual functions");
        assert_eq!(rect.vtables[0].offset, 0);
        assert_eq!(rect.vtables[0].functions.len(), 3);
        assert!(rect.vtables[1].offset > 0);
        assert_eq!(rect.vtables[1].base.as_deref(), Some("Named"));
        assert_eq!(rect.vtables[1].functions.len(), 2);
        // Each base's subobject lies where the vtable that serves it does; nothing is virtual.
        assert_eq!(rect.base_offsets, [Some(0), Some(rect.vtables[1].offset)]);
        assert!(rect.virtual_bases.is_empty() && square.virtual_bases.is_empty());
        assert_eq!(square.base_offsets, [Some(0)]);
        let named = by_name("Named");
        assert!(named.bases.is_empty());
        assert_eq!(named.vtables[0].functions.len(), 2);

        // The map beside the fixture names the functions by their C++ names. Without it (the same
        // bytes parsed without a path), they take the names of their slots: the class that
        // introduced them first.
        let mangled = |name: &str| {
            let key = if image.is_64() { name.to_owned() } else { name.replace("@@UEBA", "@@UBE").replace("PEBD", "PBD") };
            expected[key.as_str()]
        };
        let name_of = |name: &str| analysis.name_of(mangled(name));
        assert_eq!(name_of("?scale@Shape@@UEBAHH@Z"), "Shape_scale");
        assert_eq!(name_of("?area@Rect@@UEBAHXZ"), "Rect_area");
        assert_eq!(name_of("?label@Rect@@UEBAPEBDXZ"), "Rect_label");
        assert_eq!(name_of("?weight@Named@@UEBAHXZ"), "Named_weight");
        let bare = analyze(&bare_image);
        let name_of = |name: &str| bare.name_of(mangled(name));
        assert_eq!(name_of("?scale@Shape@@UEBAHH@Z"), "Square_vf2");
        assert_eq!(name_of("?area@Rect@@UEBAHXZ"), "Rect_vf0");
        assert_eq!(name_of("?label@Rect@@UEBAPEBDXZ"), "Rect_Named_vf0");
        assert_eq!(name_of("?weight@Named@@UEBAHXZ"), "Named_vf1");
        assert_eq!(bare.name_of(bare_image.entry_point().unwrap()), "entry");
        let scale = analysis.function(expected[if image.is_64() { "?scale@Shape@@UEBAHH@Z" } else { "?scale@Shape@@UBEHH@Z" }]).unwrap();
        assert_eq!(scale.virtuals.len(), 1);
        assert_eq!((scale.virtuals[0].class.as_str(), scale.virtuals[0].slot), ("Square", 2));

        // The string literals each function addresses.
        let square_name =
            analysis.function(expected[if image.is_64() { "?name@Square@@UEBAPEBDXZ" } else { "?name@Square@@UBEPBDXZ" }]).unwrap();
        assert_eq!(square_name.strings.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["square"]);
        let describe_named = analysis
            .function(expected[if image.is_64() { "?describe_named@@YAHPEBUNamed@@@Z" } else { "?describe_named@@YAHPBUNamed@@@Z" }])
            .unwrap();
        assert_eq!(describe_named.strings.iter().map(|(_, s)| s.as_str()).collect::<Vec<_>>(), ["\r\n"]);
    }
}

#[test]
fn the_switch_of_classify_resolves_to_every_case() {
    for (binary, map) in [("control64.exe", "control64.map"), ("control32.exe", "control32.map")] {
        let image = load(binary);
        let analysis = analyze(&image);
        let expected = map_functions(map);
        let classify = by_name(&analysis, &expected, "classify");
        let switch = classify
            .blocks
            .iter()
            .find_map(|b| match &b.terminator {
                Terminator::Switch { targets, .. } => Some(targets),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "{binary}: classify has a switch; terminators {:?}",
                    classify.blocks.iter().map(|b| &b.terminator).collect::<Vec<_>>()
                )
            });
        // Nine cases; the compiler may share a block between two of them.
        assert!(switch.len() >= 8 && switch.len() <= 9, "{binary}: {} switch targets", switch.len());
        for &target in switch {
            assert!(classify.block_at(target).is_some(), "{binary}: case block at {target:#x}");
        }
        // Two cases end in tail calls to collatz and fib.
        assert!(
            classify.tail_calls.contains(&expected["collatz"]) || classify.calls.contains(&expected["collatz"]),
            "{binary}: classify reaches collatz"
        );
    }
}

#[test]
fn loops_and_branches_make_the_expected_graphs() {
    let image = load("control64.exe");
    let analysis = analyze(&image);
    let expected = map_functions("control64.map");
    let collatz = by_name(&analysis, &expected, "collatz");
    // A loop: some block jumps back to an earlier block.
    assert!(collatz.blocks.iter().any(|b| b.successors().iter().any(|&s| s <= b.start)), "collatz has a back edge");
    assert!(collatz.blocks.iter().any(|b| b.terminator.is_return()));
    let fib = by_name(&analysis, &expected, "fib");
    assert!(fib.calls.contains(&fib.entry), "fib calls itself");
    assert!(fib.blocks.iter().any(|b| matches!(b.terminator, Terminator::CondJump { .. })));
}

#[test]
fn fail_never_returns_and_its_callers_stop_at_the_call() {
    for (binary, map) in [("control64.exe", "control64.map"), ("control32.exe", "control32.map")] {
        let image = load(binary);
        let analysis = analyze(&image);
        let expected = map_functions(map);
        let fail = by_name(&analysis, &expected, "fail");
        assert!(fail.noreturn, "{binary}: fail never returns: {:?}", fail.blocks.iter().map(|b| &b.terminator).collect::<Vec<_>>());
        assert!(fail.import_calls.iter().any(|i| i == "ExitProcess"));
        let op_div = by_name(&analysis, &expected, "op_div");
        let stops = op_div.blocks.iter().any(|b| b.terminator == Terminator::NoReturnCall(fail.entry));
        assert!(
            stops,
            "{binary}: op_div's call to fail ends its block: {:?}",
            op_div.blocks.iter().map(|b| &b.terminator).collect::<Vec<_>>()
        );
        let entry = analysis.function(image.entry_point().unwrap()).unwrap();
        assert!(entry.blocks.iter().any(|b| matches!(b.terminator, Terminator::NoReturnImportCall(ref i) if i == "ExitProcess")));
    }
}

/// The ARM64 build of hello: the exception table and the descent find its two functions, and the
/// calls through `x8` after `adrp`/`ldr` of an import slot resolve to the imports.
#[test]
fn finds_the_functions_and_the_import_calls_of_the_arm64_fixture() {
    let image = load("helloa64.exe");
    let analysis = analyze(&image);
    assert_eq!(analysis.arch.name(), "arm64");
    let expected = map_functions("helloa64.map");
    let mut ours: Vec<u64> = analysis.functions.keys().copied().collect();
    let mut theirs: Vec<u64> = expected.values().copied().collect();
    ours.sort_unstable();
    theirs.sort_unstable();
    assert_eq!(ours, theirs, "the functions ({})", expected.keys().cloned().collect::<Vec<_>>().join(", "));
    assert!(analysis.warnings.is_empty(), "{:?}", analysis.warnings);
    let entry = by_name(&analysis, &expected, "mainCRTStartup");
    assert_eq!(analysis.name_of(entry.entry), "mainCRTStartup_");
    let mut calls: Vec<&String> = entry.register_import_calls.values().collect();
    calls.sort();
    assert_eq!(calls, ["ExitProcess", "GetStdHandle", "WriteFile"]);
    assert_eq!(entry.calls, [expected["square"]]);
    // The `ldr` after the `adrp` names the slot it reads, as a RIP-relative load does on x64.
    let slot_loads =
        entry.blocks.iter().flat_map(|b| &b.instrs).filter(|i| i.mnemonic == "ldr" && i.absolute_memory_operand().is_some()).count();
    assert_eq!(slot_loads, 3);
    // The entry ends in ExitProcess and the `brk` after it: no return.
    assert!(analysis.noreturn.contains(&entry.entry) || entry.blocks.iter().any(|b| matches!(b.terminator, Terminator::Trap)));
}

#[test]
fn a_call_through_a_word_that_holds_an_import_slots_value_is_the_imports() {
    for (binary, map) in [("control64.exe", "control64.map"), ("control32.exe", "control32.map")] {
        let image = load(binary);
        let analysis = analyze(&image);
        let expected = map_functions(map);
        // The entry stores WriteFile's slot value in print_slot's word; print_proc's word has two
        // writers (GetProcAddress's result or the slot's value) and stays unresolved.
        let print_slot = by_name(&analysis, &expected, "print_slot");
        assert_eq!(print_slot.register_import_calls.values().collect::<Vec<_>>(), vec!["WriteFile"], "{binary}: print_slot");
        assert!(print_slot.import_calls.iter().any(|i| i == "WriteFile"), "{binary}: print_slot calls the import");
        let print_proc = by_name(&analysis, &expected, "print_proc");
        assert!(print_proc.register_import_calls.is_empty(), "{binary}: print_proc: {:?}", print_proc.register_import_calls);
    }
}

#[test]
fn the_function_pointer_table_names_its_functions_by_origin() {
    let image = load("control64.exe");
    let analysis = analyze(&image);
    let expected = map_functions("control64.map");
    // op_add is only reached through the `ops` table, so it comes from a pointer or a call.
    let op_add = by_name(&analysis, &expected, "op_add");
    assert!(!op_add.origins.is_empty());
    assert_eq!(op_add.blocks.len(), 1);
    assert!(op_add.blocks[0].terminator.is_return());
}

#[test]
fn exports_name_their_functions() {
    let image = load("exports64.dll");
    let analysis = analyze(&image);
    let table = image.exports.as_ref().unwrap();
    let add = table.by_name("ra_add").unwrap().va.unwrap();
    assert_eq!(analysis.name_of(add), "ra_add");
    // clang inlined ra_add into ra_twice: one block, no call.
    let twice = table.by_name("ra_twice").unwrap().va.unwrap();
    let twice_fn = analysis.function(twice).unwrap();
    assert_eq!((twice_fn.name.as_str(), twice_fn.blocks.len()), ("ra_twice", 1));
    let hidden = table.exports.iter().find(|e| e.ordinal == 20).unwrap().va.unwrap();
    let hidden_fn = analysis
        .function(hidden)
        .unwrap_or_else(|| panic!("ordinal 20 at {hidden:#x} is a function; found {:?}", analysis.functions.keys().collect::<Vec<_>>()));
    assert_eq!(
        (hidden_fn.name.as_str(), &hidden_fn.origins),
        ("ordinal_20", &vec![ra_asm_analysis::Origin::Export("ordinal_20".to_owned())])
    );
}

/// The Linux hello: its functions by the names of its symbol table, found from the entry and
/// `.eh_frame`, and its PLT stubs as the thunks of the imports their slots bind. A lazily bound
/// slot holds the address of its stub's second half, which is no function. `_start` is `start`
/// as an identifier, the symbol kept as the build has it.
#[test]
fn the_linux_hello_has_its_functions_and_its_plt_thunks() {
    use ra_asm_analysis::{Kind, Origin};
    let image = load("hello_linux64");
    let analysis = analyze(&image);
    let names: Vec<(&str, Option<&str>)> = analysis.functions.values().map(|f| (f.name.as_str(), f.symbol.as_deref())).collect();
    for (name, symbol) in [("square", "square"), ("start", "_start")] {
        let f = analysis.functions.values().find(|f| f.name == name).unwrap_or_else(|| panic!("no {name} in {names:?}"));
        assert_eq!(f.symbol.as_deref(), Some(symbol), "{name}");
        assert!(matches!(f.kind, Kind::Normal), "{name} is {:?}", f.kind);
        assert!(f.origins.iter().any(|o| matches!(o, Origin::Entry | Origin::ExceptionTable)), "{name}: {:?}", f.origins);
    }
    let thunks: Vec<&str> = analysis
        .functions
        .values()
        .filter_map(|f| match &f.kind {
            Kind::ImportThunk(import) => Some(import.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(thunks, ["write", "exit"]);
    assert!(!analysis.functions.values().any(|f| f.origins.iter().any(|o| matches!(o, Origin::Pointer(_)))), "a slot seeded a function");
}

/// A PDB's public symbols name each `jmp [slot]` the linker adds after its import (control32's map
/// has `_WriteFile@20` at 0x401a00, which the map reader leaves out): the thunk keeps that symbol,
/// but not the import's own name, which the port's call to the import is by. A thunk named
/// `SDLNet_Init` after its import called itself.
#[test]
fn an_import_thunk_the_symbols_name_is_not_named_as_its_import() {
    use ra_asm_analysis::{Kind, function, symbols};
    let mut image = load("control32.exe");
    let symbol = ra_asm_pe::pdb::Symbol { va: 0x401a00, name: "_WriteFile@20".to_owned(), display: false, library: None, object: None };
    image.symbols.push(symbol.clone());
    image.symbols.sort_by_key(|s| s.va);
    let analysis = analyze(&image);
    let mut thunk = analysis.functions.values().next().unwrap().clone();
    thunk.entry = symbol.va;
    thunk.kind = Kind::ImportThunk("WriteFile".to_owned());
    thunk.origins.clear();
    thunk.name = function::name_for(&image, &thunk);
    let mut functions = BTreeMap::from([(thunk.entry, thunk)]);
    symbols::name_functions(&image, &mut functions);
    let thunk = &functions[&symbol.va];
    assert_eq!(thunk.symbol.as_deref(), Some("_WriteFile@20"));
    assert_eq!(thunk.name, "thunk_WriteFile");
}

/// A PDB's procedure record names a function as the source did (`_alldiv`, `__scrt_fastfail`),
/// where a public symbol or a link map has the 32-bit linkage name (`__alldiv`): the function is
/// named the procedure's name whole. With an underscore taken off, a port called `alldiv` and
/// `_security_check_cookie`, which nothing defines.
#[test]
fn a_procedure_name_of_a_32_bit_pdb_loses_no_underscore() {
    use ra_asm_analysis::symbols;
    let mut image = load("control32.exe");
    let analysis = analyze(&image);
    let mut functions = analysis.functions.clone();
    let mut f = functions.values().next().unwrap().clone();
    drop(analysis);
    f.entry = 0x40fff0;
    f.origins.clear();
    f.name = ra_asm_analysis::function::name_for(&image, &f);
    functions.insert(f.entry, f);
    image.symbols.push(ra_asm_pe::pdb::Symbol { va: 0x40fff0, name: "_alldiv".to_owned(), display: true, library: None, object: None });
    image.symbols.sort_by_key(|s| s.va);
    symbols::name_functions(&image, &mut functions);
    assert_eq!(functions[&0x40fff0].name, "_alldiv");
}

/// The fixtures packed by UPX are named by the sections its stub leaves, and their unpacked twins
/// are not: what is in a packed image's code is the stub, not the program.
#[test]
fn the_upx_fixtures_are_named_by_their_packer() {
    use ra_asm_analysis::protector_of;
    for name in ["hello32", "hello64", "control32"] {
        assert_eq!(protector_of(&load(&format!("{name}-upx.exe"))), Some("UPX"), "{name}-upx.exe");
        assert_eq!(protector_of(&load(&format!("{name}.exe"))), None, "{name}.exe");
    }
}

/// The functions a MIPS fixture's analysis finds, checked to be exactly the function symbols of its
/// symbol table, by address.
fn mipsel_analysis(image: &Image) -> Analysis<'_> {
    let analysis = analyze(image);
    assert_eq!(analysis.arch.name(), "mipsel");
    let symbols: BTreeMap<u64, &str> = image
        .elf
        .as_ref()
        .unwrap()
        .symbols
        .iter()
        .filter(|s| s.is_defined() && s.is_function())
        .map(|s| (s.value, s.name.as_str()))
        .collect();
    let ours: Vec<u64> = analysis.functions.keys().copied().collect();
    let theirs: Vec<u64> = symbols.keys().copied().collect();
    assert_eq!(ours, theirs, "the functions ({symbols:x?})");
    analysis
}

fn block_at(f: &ra_asm_analysis::Function, start: u64) -> &ra_asm_analysis::Block {
    f.blocks.iter().find(|b| b.start == start).unwrap_or_else(|| panic!("no block at {start:#x} in {:#x}", f.entry))
}

/// The freestanding mipsel hello: every `jal` from `__start` seeds a function, and a transfer
/// ends its block past its delay slot, where its fall-through and its call's return go.
#[test]
fn the_hello_mipsel_functions_are_its_function_symbols() {
    let image = load("hello_mipsel");
    let analysis = mipsel_analysis(&image);
    // `WriteFile` calls `fs_write` with the slot after the `jal`, then skips the store on a null
    // pointer: the branch's block holds its slot, and its fall-through is the word after the slot.
    let write = analysis.function(0x2_0164).unwrap();
    assert_eq!(write.calls, [0x2_01d8]);
    let head = block_at(write, 0x2_0164);
    assert_eq!((head.end, head.instrs.last().unwrap().address), (0x2_0180, 0x2_017c));
    assert!(matches!(head.terminator, Terminator::CondJump { taken: 0x2_0190, fallthrough: 0x2_0180 }), "{:?}", head.terminator);
    assert!(matches!(block_at(write, 0x2_0190).terminator, Terminator::Return));
    // `fs_exit` loops on its system call and never returns; `ExitProcess` ends at its call, with
    // the slot in its block.
    let exit = analysis.function(0x2_01f0).unwrap();
    assert!(exit.noreturn);
    assert!(matches!(block_at(exit, 0x2_01f8).terminator, Terminator::Jump(0x2_01f8)));
    let exit_process = analysis.function(0x2_01a8).unwrap();
    let only = block_at(exit_process, 0x2_01a8);
    assert_eq!(only.end, 0x2_01b8);
    assert!(matches!(only.terminator, Terminator::NoReturnCall(0x2_01f0)), "{:?}", only.terminator);
}

/// The mipsel control: the `jal`s seed its functions, the pointers of `ops` the four it calls
/// through a register, and `classify`'s jump table, read from the `lui`/`lw` pair, keeps the cases
/// in the function, where the same words in `.rodata` would pass for pointers to functions.
#[test]
fn the_control_mipsel_functions_are_its_function_symbols() {
    let image = load("control_mipsel");
    let analysis = mipsel_analysis(&image);
    let classify = analysis.function(0x2_065c).unwrap();
    let switch = classify.blocks.iter().find(|b| matches!(b.terminator, Terminator::Switch { .. })).expect("classify switches");
    let Terminator::Switch { table, cases, bound, .. } = &switch.terminator else { unreachable!() };
    assert_eq!((*table, cases.len(), *bound), (0x1_0148, 9, Some(0x2_0664)));
    assert_eq!(cases[0], (0, 0x2_0688));
    // `fib` jumps over its recursion with `j`, inside the function.
    let fib = analysis.function(0x2_05fc).unwrap();
    assert!(matches!(block_at(fib, 0x2_061c).terminator, Terminator::Jump(0x2_0644)), "{:?}", block_at(fib, 0x2_061c).terminator);
    // `fail` never returns, and `op_div`'s call of it ends its function after the slot.
    assert!(analysis.function(0x2_08c8).unwrap().noreturn);
    let div = analysis.function(0x2_0904).unwrap();
    assert!(matches!(block_at(div, 0x2_091c).terminator, Terminator::NoReturnCall(0x2_08c8)));
    assert_eq!(div.end(), 0x2_0924);
}

/// `classify`'s switch in the mipsel control: `sltiu`/`beqz` bound the index to nine in the entry
/// block, and the block after it scales the index, forms the table's address with `lui` and the
/// `lw`'s offset and jumps through the entry with `jr`. Every case is a successor of the jump's
/// block and a block of the function, and the index is the one the compare bounds.
#[test]
fn mipsel_tables_give_the_switch_its_cases_as_successors() {
    let image = load("control_mipsel");
    let analysis = analyze(&image);
    let classify = analysis.function(0x2_065c).unwrap();
    let jump = block_at(classify, 0x2_0670);
    let Terminator::Switch { table, targets, index, load_at, cases, bound, .. } = &jump.terminator else {
        panic!("the block of the jr switches: {:?}", jump.terminator)
    };
    assert_eq!((*table, *load_at, *bound), (0x1_0148, 0x2_067c, Some(0x2_0664)));
    assert_eq!(index.name, "$4");
    assert_eq!(cases.len(), 9);
    assert_eq!(cases.iter().map(|&(n, _)| n).collect::<Vec<_>>(), (0..9).collect::<Vec<u64>>());
    assert_eq!(cases[0], (0, 0x2_0688));
    let successors = jump.successors();
    assert_eq!(&successors, targets);
    for &(n, target) in cases {
        assert!(successors.contains(&target), "case {n} at {target:#x} is a successor");
        assert!(classify.block_at(target).is_some(), "case {n} at {target:#x} is a block of classify");
    }
    // The entry's `beqz` takes the default past the table, and the jump's block is its fall-through.
    let entry = block_at(classify, 0x2_065c);
    assert!(matches!(entry.terminator, Terminator::CondJump { taken: 0x2_07ac, fallthrough: 0x2_0670 }), "{:?}", entry.terminator);
    assert!(analysis.warnings.iter().all(|w| !w.contains("0x20680")), "{:?}", analysis.warnings);
}

/// The IOP module fixture registers one RPC server whose dispatcher calls through a table of
/// three functions; the EE fixture binds a client to its id and calls numbers 0 and 1 on it.
#[test]
fn the_ps2_rpc_calls_reach_the_iop_module_functions() {
    use ra_asm_analysis::rpc;
    const LOAD: u64 = 0x0010_0000;
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/ps2");
    let module = ra_asm_pe::load(&dir.join("hello.irx")).unwrap();
    let iop = analyze(&module);
    assert_eq!(iop.name_of(LOAD + 0x240), "thunk_sceSifRegisterRpc");
    let servers = rpc::servers(&iop);
    let [server] = servers.as_slice() else { panic!("{servers:x?}") };
    assert_eq!((server.id, server.dispatch), (0x4845_4c4f, LOAD + 0x90));
    assert_eq!(server.functions, [(0, LOAD + 0x40), (1, LOAD + 0x13c), (2, LOAD + 0x70)]);

    let program = ra_asm_pe::load(&dir.join("rpc.elf")).unwrap();
    let ee = analyze(&program);
    let calls = rpc::calls(&ee);
    // The SDK's own calls (`SifLoadModule` to `loadfile`, the fileio of `printf`) are there too, on
    // servers of the IOP's ROM modules, which no module beside the program registers.
    let resolved: Vec<_> = calls.iter().map(|c| (c.client, c.server, c.function, rpc::resolve(c, &servers))).collect();
    assert_eq!(
        resolved[..2],
        [
            (Some(0x12_1500), Some(0x4845_4c4f), Some(0), Some(LOAD + 0x40)),
            (Some(0x12_1500), Some(0x4845_4c4f), Some(1), Some(LOAD + 0x13c))
        ],
        "{calls:x?}"
    );
    assert!(resolved[2..].iter().all(|&(_, server, _, target)| server != Some(0x4845_4c4f) && target.is_none()), "{calls:x?}");
}
