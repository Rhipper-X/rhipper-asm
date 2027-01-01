//! The lift: each function of the analysis becomes an IR function over an explicit machine state.
//!
//! The model is the machine's. Every lifted function is `void F_<address>(ptr %state)`: the
//! registers and the flags live in `%State`, memory is the host's memory at the image's own
//! addresses (the driver maps the image at its base), the native stack is a region the driver
//! gives `rsp`, and a `call` pushes its return address as the machine does before it calls the
//! lifted callee. An import is called through an adapter that takes the four register arguments
//! and four stack slots, which is what the Win64 convention lets a caller of unknown arity do.
//! A trap, an unresolved jump or an indirect call goes to a runtime function of the driver.
//!
//! The raising passes of milestone E turn this into source-shaped IR; this milestone's job is to
//! be right, which the execution oracle checks against the native program.

pub mod arm64;
pub mod data;
pub mod ee;
pub mod eh;
pub mod mips;
pub mod port;
pub mod raise;
pub mod run;
pub mod state;
pub mod thumb;
pub mod vu;
pub mod vu_program;
pub mod x86;
pub mod x87;

pub use raise::{Level as RaiseLevel, Options as RaiseOptions, raise};
pub use state::Isa;
pub use x87::X87Unit;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

pub use ra_asm_analysis::Analysis;
use ra_asm_analysis::{Kind, Origin};
use ra_asm_ir::{CallConv, Const, Declaration, Global, Linkage, Module, Type};
use ra_asm_pe::Image;

/// What the lift produced.
pub struct Lifted {
    pub module: Module,
    /// The imports the lifted code calls, by display name.
    pub imports: BTreeSet<String>,
    /// The functions, by address and IR name.
    pub functions: BTreeMap<u64, String>,
    /// The functions of a C runtime linked into the image, by address, with the host's name for
    /// each: a call to one is a call to the host's runtime, and none of them is lifted.
    pub runtime: BTreeMap<u64, String>,
    /// The import thunks, by address, with the import each jumps to.
    pub thunks: BTreeMap<u64, String>,
    /// Whether the program throws C++ exceptions, which the lift ports over the runtime's
    /// `ra_eh_*` protocol (at 32 bits, for the x86 frame handler's frames): see [`eh`].
    pub eh: bool,
    /// The function the port starts at: the analysis's program entry.
    pub entry: Option<u64>,
    /// The functions whose callers the lift does not see: the entry, the exports, the callbacks,
    /// the functions a pointer names.
    pub roots: BTreeSet<String>,
    /// The import wrappers the code calls: the import's symbol, the stack offset of its first
    /// stack argument at the call site, and whether the call is a tail call.
    pub wrappers: BTreeSet<(String, i64, bool)>,
    /// The imports called `fastcall` (the Xbox kernel's), whose wrappers read `ecx` and `edx`
    /// ahead of the stack.
    pub fastcall: BTreeSet<String>,
    /// Whether the imports take the System V convention of a Linux or a macOS binary (an ELF or a
    /// Mach-O image) rather than the Windows one: in 64 bits six integers in `rdi`, `rsi`, `rdx`, `rcx`, `r8`, `r9`,
    /// eight floats in `xmm0` to `xmm7`, and no shadow space above the return address.
    pub sysv: bool,
    /// The data sections written as globals (standalone mode).
    pub data: Vec<DataSection>,
    /// The vtables of the program's classes, from the RTTI: the raise resolves a call through a
    /// slot of one to the functions that fill the slot.
    pub vtables: Vec<ra_asm_analysis::rtti::Vtable>,
    /// Whether the program imports the C++ standard library (`msvcp140`), whose objects the
    /// host's runtime makes with its own vtables of host functions.
    pub host_objects: bool,
    /// Whether the lift references data through globals rather than the mapped image.
    pub standalone: bool,
    /// 32 or 64: the address width of the image.
    pub bits: u32,
    /// The instruction set of the image: whose registers `%State` holds.
    pub isa: Isa,
    /// The x87 unit the lift modelled.
    pub x87: X87Unit,
    /// The addresses of the words the base relocations name: an immediate or a displacement at
    /// one of them holds an address of the image, which 32-bit code writes as a plain number.
    pub relocated: std::collections::HashSet<u64>,
    /// The indirect calls and jumps a traced run resolved, by the address of the instruction,
    /// with the lifted functions each reached: the raise calls them directly.
    pub traced_calls: BTreeMap<u64, Vec<u64>>,
    /// The initializer tables the C runtime's startup hands `_initterm_e` and `_initterm`, as
    /// `(first, last, checked)`: read at the lift, from the instructions the analysis may release
    /// after it.
    pub initializer_tables: Vec<(u64, u64, bool)>,
    /// The imports a second image ([`Companion`]) answers, by display name, with the address of
    /// the export in that image: a call to one is a call to the lifted function there, a read of
    /// its slot the address of the global, and no host import is left for it.
    pub bound: HashMap<String, u64>,
    /// The entries of the second images, each with the global of the image's headers (its
    /// instance), which the port calls with `DLL_PROCESS_ATTACH` before the program's entry, as
    /// the loader would have.
    pub attach: Vec<(u64, Option<String>)>,
    /// The device registers of the console the image runs on: the raise makes every access of
    /// one a call on the platform runtime.
    pub devices: Option<data::Devices>,
    /// The code the program copies into RAM and runs there: the programs a console's ROM keeps
    /// for RAM ([`Image::psx_bios_parts`]).
    pub resident: Vec<Resident>,
    /// The `PlayStation`'s loads the instructions after them run beside, by the load's address,
    /// with how many do, up to the first that uses the register loaded or accesses memory: the
    /// run's clock hides as many of each load's cycles.
    pub windows: HashMap<u64, u8>,
    pub warnings: Vec<String>,
}

/// Code a program copies into RAM, lifted from where the program keeps it: a function of it is
/// the code at its address only while the RAM there holds the bytes it was lifted from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resident {
    /// What the addresses of its functions carry in [`Lifted::functions`]: zero, or a multiple of
    /// [`DISPLACED`] of a program another one runs at the place of.
    pub tag: u64,
    /// Where the code runs, and the bytes it is there.
    pub start: u64,
    pub bytes: Vec<u8>,
    /// The ranges of each lifted function's instructions, by its entry.
    pub functions: BTreeMap<u64, Vec<(u64, u64)>>,
    /// The entries that are where a context the program switched away from goes on
    /// ([`Loaded::continuations`]): a jump through a register to one is no call.
    pub continuations: BTreeSet<u64>,
}

impl Resident {
    fn of(image: &Image, analysis: &Analysis<'_>) -> Self {
        let functions = analysis.ported().map(|f| (f.entry, f.blocks.iter().map(|b| (b.start, b.end)).collect())).collect();
        Self { tag: 0, start: image.image_base(), bytes: image.mapped().to_vec(), functions, continuations: BTreeSet::new() }
    }

    /// Whether `at` is in the program.
    pub fn covers(&self, at: u64) -> bool {
        at.wrapping_sub(self.start) < self.bytes.len() as u64
    }

    /// The range its lifted functions' instructions lie in, as a start and a length: a write
    /// outside it (to the program's data, which the image holds too) changes none of them.
    pub fn code(&self) -> (u64, u64) {
        let ranges = || self.functions.values().flatten();
        let start = ranges().map(|r| r.0).min().unwrap_or(self.start);
        let end = ranges().map(|r| r.1).max().unwrap_or(self.start);
        (start, end.saturating_sub(start))
    }

    /// Whether the RAM holds the bytes the function at `at` was lifted from, `read` giving its
    /// bytes at an address and of a length: a read the RAM does not answer changes nothing.
    pub fn holds(&self, at: u64, mut read: impl FnMut(u64, u64) -> Option<Vec<u8>>) -> bool {
        self.functions.get(&at).map_or(&[][..], Vec::as_slice).iter().all(|&(start, end)| {
            let from = (start - self.start) as usize;
            let expected = self.bytes.get(from..from + (end - start) as usize);
            expected.is_some_and(|bytes| read(start, end - start).is_none_or(|now| now == bytes))
        })
    }

    /// Whether a write of the bytes from `from` to `to` lands in the instructions of the function
    /// at `at`: a write elsewhere leaves the bytes [`Resident::holds`] compares as they were.
    pub fn touches(&self, at: u64, from: u64, to: u64) -> bool {
        self.functions.get(&at).is_some_and(|ranges| ranges.iter().any(|&(start, end)| from < end && start < to))
    }
}

/// What the addresses of a program's functions carry in [`Lifted::functions`] where another
/// program is loaded over it: programs have functions at one address, each while it is the one
/// in RAM. The first program over another carries it, the second twice it, and so on; all lie
/// above every address of a 32-bit console.
pub const DISPLACED: u64 = 1 << 32;

/// The region marker of the `PS-X EXE` [`Loaded::recorded()`] makes of code a run wrote down: what
/// tells the program apart when the port reads its file back.
const RECORDED: &str = "ras: code a run loaded";

/// A program a console loads into RAM and runs over its kernel, lifted beside the console's ROM
/// as the programs the ROM keeps for RAM are: its image, and the entries of its functions a run
/// of it found ([`Lifted`] has none of a program nothing in the ROM names).
pub struct Loaded {
    pub image: Image,
    pub entries: Vec<u64>,
    /// Those of the entries a run saw a jump through a register come to in the middle of a
    /// function: where a context the program switched away from goes on.
    pub continuations: Vec<u64>,
    /// The program is code a run found in RAM ([`Loaded::recorded()`]): one of the many a program
    /// loads at the same addresses, so its functions are always under a [`DISPLACED`] tag of
    /// their own and run only when the RAM holds their bytes.
    pub recorded: bool,
}

impl Loaded {
    /// The program in `bytes`, with the entries a run found among `entries` that lie in its
    /// code, and those of them that are `continuations`.
    pub fn new(bytes: Vec<u8>, name: &str, entries: &[u64], continuations: &[u64]) -> anyhow::Result<Self> {
        let mut image = Image::parse(bytes)?;
        anyhow::ensure!(image.psx.is_some(), "{name} is no program a PlayStation loads");
        image.path = Some(name.into());
        image.loaded = true;
        let recorded = image.psx.as_ref().is_some_and(|exe| exe.marker == RECORDED);
        let inside = |addresses: &[u64]| -> Vec<u64> { addresses.iter().copied().filter(|a| a % 4 == 0 && image.is_code(*a)).collect() };
        let continuations = inside(continuations);
        let mut entries = inside(entries);
        entries.extend(&continuations);
        entries.sort_unstable();
        entries.dedup();
        Ok(Self { image, entries, continuations, recorded })
    }

    /// The code a run found in RAM at `start` (a `kseg0` address) and wrote down, as a program of
    /// its own: `bytes` as a `PS-X EXE` entered at its first entry, whose file says it is one.
    pub fn recorded(start: u32, bytes: &[u8], name: &str, entries: &[u64], continuations: &[u64]) -> anyhow::Result<Self> {
        let len = u32::try_from(bytes.len())?;
        let entry = entries.iter().chain(continuations).copied().filter(|&at| at.wrapping_sub(u64::from(start)) < u64::from(len)).min();
        let entry = entry.and_then(|at| u32::try_from(at).ok()).unwrap_or(start);
        let mut exe = vec![0u8; ra_asm_format::psx::HEADER_SIZE];
        exe[..8].copy_from_slice(ra_asm_format::psx::MAGIC);
        exe[0x10..0x14].copy_from_slice(&entry.to_le_bytes());
        exe[0x18..0x1c].copy_from_slice(&start.to_le_bytes());
        exe[0x1c..0x20].copy_from_slice(&len.to_le_bytes());
        exe[0x4c..0x4c + RECORDED.len()].copy_from_slice(RECORDED.as_bytes());
        exe.extend_from_slice(bytes);
        let program = Self::new(exe, name, entries, continuations)?;
        anyhow::ensure!(program.recorded, "{name}: the program does not read back as code a run loaded");
        Ok(program)
    }

    fn facts(&self) -> ra_asm_analysis::Facts {
        entered(&self.image, &self.entries)
    }
}

/// The facts of an image that has functions at those of `entries` that are in its code.
fn entered(image: &Image, entries: &[u64]) -> ra_asm_analysis::Facts {
    ra_asm_analysis::Facts {
        input: ra_asm_analysis::facts::Input::of(image, &[]),
        residual: entries.iter().copied().filter(|at| at % 4 == 0 && image.is_code(*at)).collect(),
        ..ra_asm_analysis::Facts::default()
    }
}

/// A second image ported with the program: a DLL the program imports whose exports carry what
/// the host's own DLL cannot answer (C++ objects of another layout, the x86 mangled names the
/// 64-bit DLL lacks). Its functions and data join the program's module, and an import of the
/// program that one of its exports answers binds to the lifted function or the global.
#[derive(Clone, Copy)]
pub struct Companion<'a> {
    pub image: &'a Image,
    pub analysis: &'a Analysis<'a>,
}

/// The analyses of the second images `with`, each named apart from the program's functions and
/// the other images': a name two images share (`entry`, a thunk's) takes its image's stem, so the
/// one module defines each once.
pub fn analyze_companions<'a>(analysis: &Analysis<'_>, with: &'a [Image]) -> Vec<Analysis<'a>> {
    analyze_companions_at(analysis, with, &[])
}

/// [`analyze_companions`] of images that have functions at `entries`.
fn analyze_companions_at<'a>(analysis: &Analysis<'_>, with: &'a [Image], entries: &[u64]) -> Vec<Analysis<'a>> {
    let mut taken: HashSet<String> = analysis.functions.values().map(|f| f.name.clone()).collect();
    let mut analyses = Vec::with_capacity(with.len());
    for image in with {
        let mut analysis = ra_asm_analysis::analyze_with(image, &entered(image, entries));
        let stem = image.path.as_ref().and_then(|p| p.file_stem()).map_or_else(|| "with".to_owned(), |s| s.to_string_lossy().into_owned());
        for f in analysis.functions.values_mut() {
            if !taken.insert(f.name.clone()) {
                f.name = format!("{}_{stem}", f.name);
                taken.insert(f.name.clone());
            }
        }
        analyses.push(analysis);
    }
    analyses
}

/// A console program lifted for a run of it: the image and, of a ROM, the programs it keeps
/// for RAM ([`Image::psx_bios_parts`]) as second images, raised to `level`, the functions under
/// their final names. With the lift come the signatures of the raise, the functions each image
/// gave (the program's first) and the warnings of the analyses and the lift.
pub struct Whole {
    pub lifted: Lifted,
    pub signatures: std::collections::HashMap<String, raise::abi::Signature>,
    /// Each image's base, size and count of functions.
    pub images: Vec<(u64, u32, usize)>,
    pub warnings: Vec<String>,
}

impl Whole {
    /// Lifts `image` whole, or says why a part of a ROM does not load.
    pub fn lift(image: &Image, options: LiftOptions, level: RaiseLevel) -> anyhow::Result<Self> {
        Self::lift_with(image, &[], options, level)
    }

    /// The analysis of the ROM `image` for [`Self::lift_program`], which lifts nothing of it.
    pub fn rom_alone(image: &Image) -> Analysis<'_> {
        let mut rom = ra_asm_analysis::analyze_with(image, &ra_asm_analysis::Facts::default());
        rom.functions.clear();
        rom.program_entry = None;
        rom
    }

    /// Lifts the functions of `program` that `have` has not, for the console of the ROM `image`,
    /// which is not lifted (`rom`, from [`Self::rom_alone`]): what they call outside themselves,
    /// a function of `have` too, they call through the run.
    pub fn lift_program(
        image: &Image,
        rom: &Analysis<'_>,
        program: &Loaded,
        have: &BTreeSet<u64>,
        options: LiftOptions,
        level: RaiseLevel,
    ) -> Self {
        let mut analysis = ra_asm_analysis::analyze_with(&program.image, &program.facts());
        analysis.functions.retain(|at, _| !have.contains(at));
        let own = Companion { image: &program.image, analysis: &analysis };
        let mut lifted = lift_on(image, rom, &[], &[(DISPLACED, own)], options, None, true);
        for resident in &mut lifted.resident {
            resident.continuations = program.continuations.iter().copied().collect();
        }
        let raise_options = lifted.raise_options(level);
        let signatures = raise(&mut lifted.module, &lifted.roots, raise_options);
        let images = vec![(program.image.image_base(), program.image.size_of_image(), analysis.ported().count())];
        let warnings = analysis.warnings.iter().chain(&lifted.warnings).cloned().collect();
        Self { lifted, signatures, images, warnings }
    }

    /// Lifts `image` whole with the programs `loaded` its console loads into RAM. The functions
    /// of a program the ROM keeps for RAM where one of them is loaded later (the shell, where a
    /// game goes), of a loaded program another loaded before it lies over, and of every program
    /// a run recorded are each under a [`DISPLACED`] tag of their own, beside the others' at the
    /// same addresses.
    pub fn lift_with(image: &Image, loaded: &[Loaded], options: LiftOptions, level: RaiseLevel) -> anyhow::Result<Self> {
        Self::lift_rom_with(image, &[], loaded, options, level)
    }

    /// [`Self::lift_with`] of a ROM that is known to have functions at `entries`, in itself or in
    /// the programs it keeps for RAM: what built it can say so where nothing in it does.
    pub fn lift_rom_with(
        image: &Image,
        entries: &[u64],
        loaded: &[Loaded],
        options: LiftOptions,
        level: RaiseLevel,
    ) -> anyhow::Result<Self> {
        let analysis = ra_asm_analysis::analyze_with(image, &entered(image, entries));
        let range = |i: &Image| i.image_base()..i.image_base() + u64::from(i.size_of_image());
        let overlap = |a: &Image, b: &Image| range(a).start < range(b).end && range(b).start < range(a).end;
        let parts = image.psx_bios_parts()?;
        let (displaced, kept): (Vec<Image>, Vec<Image>) =
            parts.into_iter().partition(|part| loaded.iter().any(|l| overlap(&l.image, part)));
        let parts = kept;
        let (mut first, mut over): (Vec<&Loaded>, Vec<&Loaded>) = (Vec::new(), Vec::new());
        for program in loaded {
            if program.recorded || first.iter().any(|f| overlap(&f.image, &program.image)) {
                over.push(program);
            } else {
                first.push(program);
            }
        }
        let loaded = first;
        // The ROM's displaced programs first, so the shell keeps `DISPLACED` itself.
        let under: Vec<(&Image, Option<&Loaded>)> =
            displaced.iter().map(|part| (part, None)).chain(over.iter().map(|program| (&program.image, Some(*program)))).collect();
        let displaced_analyses: Vec<Analysis<'_>> = under
            .iter()
            .map(|&(image, program)| match program {
                Some(program) => ra_asm_analysis::analyze_with(image, &program.facts()),
                None => ra_asm_analysis::analyze_with(image, &entered(image, entries)),
            })
            .collect();
        let tags: Vec<u64> = (1..=under.len() as u64).map(|n| DISPLACED * n).collect();
        let mut part_analyses = analyze_companions_at(&analysis, &parts, entries);
        let mut taken: HashSet<String> =
            analysis.functions.values().chain(part_analyses.iter().flat_map(|a| a.functions.values())).map(|f| f.name.clone()).collect();
        for program in &loaded {
            let mut analysis = ra_asm_analysis::analyze_with(&program.image, &program.facts());
            for f in analysis.functions.values_mut() {
                if !taken.insert(f.name.clone()) {
                    f.name = format!("{}_{:08x}", f.name, program.image.image_base());
                    taken.insert(f.name.clone());
                }
            }
            part_analyses.push(analysis);
        }
        let parts: Vec<&Image> = parts.iter().chain(loaded.iter().map(|l| &l.image)).collect();
        let companions: Vec<Companion<'_>> =
            parts.iter().zip(&part_analyses).map(|(image, analysis)| Companion { image, analysis }).collect();
        let tagged: Vec<(u64, Companion<'_>)> = tags
            .iter()
            .zip(&under)
            .zip(&displaced_analyses)
            .map(|((&tag, &(image, _)), analysis)| (tag, Companion { image, analysis }))
            .collect();
        let mut lifted = lift_on(image, &analysis, &companions, &tagged, options, None, true);
        let programs = loaded.iter().map(|program| (0, *program));
        let programs = programs.chain(tags.iter().zip(&under).filter_map(|(&tag, &(_, program))| program.map(|program| (tag, program))));
        for (tag, program) in programs {
            if let Some(resident) = lifted.resident.iter_mut().find(|r| r.tag == tag && r.start == program.image.image_base()) {
                resident.continuations = program.continuations.iter().copied().collect();
            }
        }
        let raise_options = lifted.raise_options(level);
        let mut signatures = raise(&mut lifted.module, &lifted.roots, raise_options);
        lifted.apply_names(&analysis, Some(&mut signatures));
        for part in &part_analyses {
            lifted.apply_names(part, Some(&mut signatures));
        }
        let images = std::iter::once((image, &analysis))
            .chain(parts.iter().copied().zip(&part_analyses))
            .chain(under.iter().map(|&(image, _)| image).zip(&displaced_analyses))
            .map(|(image, analysis)| (image.image_base(), image.size_of_image(), analysis.ported().count()))
            .collect();
        let warnings = analysis
            .warnings
            .iter()
            .chain(part_analyses.iter().chain(&displaced_analyses).flat_map(|a| &a.warnings))
            .chain(&lifted.warnings)
            .cloned()
            .collect();
        Ok(Self { lifted, signatures, images, warnings })
    }
}

impl Companion<'_> {
    /// The prefix of the image's globals (`exports64_` for `exports64.dll`): a second image's
    /// sections are named apart from the program's.
    pub fn tag(&self) -> String {
        let stem =
            self.image.path.as_ref().and_then(|p| p.file_stem()).map_or_else(|| "with".to_owned(), |s| s.to_string_lossy().into_owned());
        let body: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        format!("{body}_")
    }

    /// Whether the image is the DLL an import names (`exports64.dll`), by its file name or the
    /// name its export table carries.
    pub fn is_named(&self, dll: &str) -> bool {
        let file = self.image.path.as_ref().and_then(|p| p.file_name()).map(|n| n.to_string_lossy().into_owned());
        let linked = self.image.exports.as_ref().map(|t| t.dll_name.clone());
        file.into_iter().chain(linked).any(|name| name.eq_ignore_ascii_case(dll))
    }
}

/// The IR name of the lifted function at `va`: `F_<address>`, as the old pipeline named them.
pub fn function_name(va: u64) -> String {
    format!("F_{va:08x}")
}

/// The name of an import's wrapper: `imp_<symbol>`, or `imp_<symbol>.tail` for a tail call.
pub fn import_wrapper_name(symbol: &str, tail: bool) -> String {
    if tail { format!("imp_{symbol}.tail") } else { format!("imp_{symbol}") }
}

/// The import of a wrapper's name, or `None` for any other function.
pub fn import_of_wrapper(name: &str) -> Option<&str> {
    name.strip_prefix("imp_").map(|rest| rest.strip_suffix(".tail").unwrap_or(rest))
}

/// The convention an import's wrapper reads its arguments in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Convention {
    /// Win64 in 64 bits; `cdecl` or `stdcall` in 32, whose arguments are all on the stack.
    Windows,
    /// The Xbox kernel's 32-bit `fastcall`: `ecx` and `edx` first.
    Fastcall,
    /// The x86 C runtime's SSE2 math: the doubles in `xmm0` and `xmm1`, the result in `xmm0`.
    Sse2Math,
    /// The System V AMD64 convention of a Linux binary.
    SystemV,
}

/// Builds the wrapper of an import. In 64 bits it reads `rcx`, `rdx`, `r8`, `r9` and four stack
/// slots from `rsp + stack_offset` out of the state, calls the import through the eight-integer
/// adapter, and stores the result to `rax`. In 32 bits every argument is on the stack: it reads
/// eight dwords from `esp + stack_offset`, zero-extended, and stores the result to `eax` and its
/// high half to `edx`. The caller pops what a `stdcall` import pops, since it knows the import.
/// An import with a typed prototype (the C runtime's math) takes its own arguments instead, a
/// double read as one, and its result goes where the convention puts it: `xmm0`, or in 32 bits
/// the x87 stack. A `fastcall` import (the Xbox kernel's) takes its first two integers from `ecx`
/// and `edx`, and the stack holds the rest. An SSE2 math import of the x86 C runtime takes its
/// doubles from `xmm0` and `xmm1` and leaves its result in `xmm0`, nothing on the stack or the
/// x87 unit. A System V import (a Linux binary's) takes its integers from `rdi`, `rsi`, `rdx`,
/// `rcx`, `r8`, `r9` and its floats from `xmm0` to `xmm7`, each class counted on its own, and the
/// stack holds what is left in order.
pub fn import_wrapper(symbol: &str, stack_offset: i64, tail: bool, bits: u32, x87: X87Unit, convention: Convention) -> ra_asm_ir::Function {
    use ra_asm_ir::{BinOp, Callee, Cast, FnType, FunctionBuilder, Terminator};
    use ra_asm_x86::iced_x86::Register as R;
    use raise::abi::{Kind, KindType};
    let name = import_wrapper_name(symbol, tail);
    let mut b = FunctionBuilder::new(&name, FnType::new(Type::Void, vec![Type::Ptr]), &["state"]);
    b.set_linkage(Linkage::Internal);
    let state = b.param(0);
    let block = b.block("entry");
    let mut m = state::Machine { b: &mut b, state, bits, x87, isa: state::Isa::X86 };
    let typed = raise::prototypes::typed(symbol);
    let kinds: Vec<Kind> = typed.as_ref().map_or_else(|| vec![Kind::Int; 8], |t| t.params.clone());
    let fn_ty = typed.as_ref().map_or_else(state::import_adapter_type, raise::prototypes::Typed::fn_type);
    let mut args = Vec::with_capacity(kinds.len());
    let sp = m.read_sp(block);
    if bits == 64 && convention == Convention::SystemV {
        let (mut ints, mut floats, mut slot) = (0usize, 0usize, 0i64);
        for kind in &kinds {
            let v = match kind {
                Kind::Int | Kind::Wide if ints < 6 => {
                    ints += 1;
                    m.read_gpr(block, [R::RDI, R::RSI, R::RDX, R::RCX, R::R8, R::R9][ints - 1])
                }
                Kind::Float | Kind::Double if floats < 8 => {
                    floats += 1;
                    m.read_xmm(block, [R::XMM0, R::XMM1, R::XMM2, R::XMM3, R::XMM4, R::XMM5, R::XMM6, R::XMM7][floats - 1], kind.ty())
                }
                _ => {
                    let addr = m.b.bin(block, BinOp::Add, Type::I64, sp, stack_offset + 8 * slot, "arg.p");
                    slot += 1;
                    m.load(block, kind.ty(), addr, "arg")
                }
            };
            args.push((kind.ty(), v.into()));
        }
    } else if bits == 64 {
        // A position is one register of either class, then a stack slot of eight bytes.
        for (p, kind) in kinds.iter().enumerate() {
            let v = match (p, kind) {
                (0..=3, Kind::Int | Kind::Wide) => m.read_gpr(block, [R::RCX, R::RDX, R::R8, R::R9][p]),
                (0..=3, Kind::Float | Kind::Double) => m.read_xmm(block, [R::XMM0, R::XMM1, R::XMM2, R::XMM3][p], kind.ty()),
                _ => {
                    // The first stack slot is at the offset: a position past the four registers.
                    let addr = m.b.bin(block, BinOp::Add, Type::I64, sp, stack_offset + 8 * (p as i64 - 4), "arg.p");
                    m.load(block, kind.ty(), addr, "arg")
                }
            };
            args.push((kind.ty(), v.into()));
        }
    } else {
        // Every argument is on the stack: a dword zero-extended, or the eight bytes of a wide
        // integer or a double.
        let mut offset = stack_offset;
        for (p, kind) in kinds.iter().enumerate() {
            if convention == Convention::Fastcall && p < 2 {
                let v = m.read_gpr(block, [R::ECX, R::EDX][p]);
                let v = m.zext(block, Type::I32, v, Type::I64, "arg.w");
                args.push((Type::I64, v.into()));
                continue;
            }
            if convention == Convention::Sse2Math && p < 2 {
                let v = m.read_xmm(block, [R::XMM0, R::XMM1][p], kind.ty());
                args.push((kind.ty(), v.into()));
                continue;
            }
            let addr = m.b.bin(block, BinOp::Add, Type::I32, sp, offset, "arg.p");
            let v = match kind {
                Kind::Int => {
                    let v = m.load(block, Type::I32, addr, "arg");
                    m.zext(block, Type::I32, v, Type::I64, "arg.w")
                }
                Kind::Wide => m.load(block, Type::I64, addr, "arg"),
                Kind::Float | Kind::Double => m.load(block, kind.ty(), addr, "arg"),
            };
            args.push((kind.ty(), v.into()));
            offset += if matches!(kind, Kind::Wide | Kind::Double) { 8 } else { 4 };
        }
    }
    let result = m.b.call(block, fn_ty, Callee::Direct(symbol.to_owned()), args, "ret");
    let returns = typed.as_ref().map_or(Some(Kind::Int), |t| t.returns);
    match (returns, result) {
        (Some(Kind::Int | Kind::Wide), Some(result)) if bits == 64 => m.write_gpr(block, R::RAX, result),
        (Some(Kind::Int | Kind::Wide), Some(result)) => {
            let low = m.trunc(block, Type::I64, result, Type::I32, "ret.lo");
            m.write_gpr(block, R::EAX, low);
            let shifted = m.b.bin(block, BinOp::LShr, Type::I64, result, 32i64, "ret.hs");
            let high = m.trunc(block, Type::I64, shifted, Type::I32, "ret.hi");
            m.write_gpr(block, R::EDX, high);
        }
        (Some(kind @ (Kind::Float | Kind::Double)), Some(result)) if bits == 64 || convention == Convention::Sse2Math => {
            m.write_xmm(block, R::XMM0, kind.ty(), result, true);
        }
        (Some(Kind::Double), Some(result)) => m.fpush(block, result),
        (Some(Kind::Float), Some(result)) => {
            let wide = m.b.cast(block, Cast::FPExt, Type::Float, result, Type::Double, "ret.d");
            m.fpush(block, wide);
        }
        _ => {}
    }
    b.terminate(block, Terminator::Ret(None));
    b.finish()
}

/// The stub of an import the host lacks: the import's own prototype when the table knows it (the
/// calls take that shape, and a host header may declare it so), else the adapter's eight integers;
/// a stop if it is ever reached.
fn host_lacking_stub(symbol: &str) -> ra_asm_ir::Function {
    use ra_asm_ir::{Callee, FnType, FunctionBuilder, Terminator};
    let ty = raise::prototypes::typed(symbol)
        .map_or_else(|| FnType::new(Type::I64, vec![Type::I64; raise::prototypes::arity(symbol).unwrap_or(8).min(8)]), |t| t.fn_type());
    let names = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];
    let arity = ty.params.len().min(8);
    let mut b = FunctionBuilder::new(symbol, ty, &names[..arity]);
    let block = b.block("entry");
    b.call(
        block,
        FnType::new(Type::Void, vec![Type::I64, Type::I64]),
        Callee::Direct("ra_unsupported".into()),
        vec![(Type::I64, 0i64.into()), (Type::I64, 0i64.into())],
        "",
    );
    b.terminate(block, Terminator::Unreachable);
    b.finish()
}

/// The options of a lift.
#[derive(Debug, Clone, Copy, Default)]
pub struct LiftOptions {
    /// Write the data sections as globals and every reference into them as an address of one, so
    /// the output stands without the image. Without it, the code addresses the mapped image.
    pub standalone: bool,
    /// The x87 unit: eight doubles, or the exact 80-bit unit through the runtime's `f80`.
    pub x87: X87Unit,
}

/// A data section of the image as a global, or a table that lies among the code.
#[derive(Debug, Clone)]
pub struct DataSection {
    pub global: String,
    pub start: u64,
    pub end: u64,
    /// A table in a code section (a two-level switch's case numbers): only an address inside it
    /// names it, never a base just before it, which is code.
    pub in_code: bool,
}

impl Lifted {
    /// The options that raise this lift to `level`, by the address width of its image.
    pub fn raise_options(&self, level: RaiseLevel) -> RaiseOptions {
        RaiseOptions {
            level,
            bits: self.bits,
            x87: self.x87,
            isa: self.isa,
            vtables: self.vtables.clone(),
            host_objects: self.host_objects,
            traced_calls: self.traced_calls.clone(),
            devices: self.devices,
        }
    }

    /// The function the code in RAM at `at` (a `kseg0` address) is, by its address in
    /// [`Lifted::functions`]. Two programs may have a function there, one loaded over the other:
    /// of the [`Lifted::resident`] programs that lie there, the first that `holds` says has its
    /// function in RAM (given the program's index and the function's tagged address), and `None`
    /// when none has, the code being no function the lift saw. `at` itself where none lies there.
    pub fn resident_function<E>(&self, at: u64, mut holds: impl FnMut(usize, u64) -> Result<bool, E>) -> Result<Option<u64>, E> {
        let mut covered = false;
        for (index, part) in self.resident.iter().enumerate().filter(|(_, part)| part.covers(at)) {
            covered = true;
            if holds(index, part.tag | at)? {
                return Ok(Some(part.tag | at));
            }
        }
        Ok((!covered).then_some(at))
    }

    /// Gives every lifted function the analysis's name for it (`main_`, `Shape_vf1`, `fib`) in
    /// place of `F_<address>`, at its definition, its calls and wherever its address is taken; a
    /// function nothing names keeps `F_<address>`. Runs after the raise, whose passes know a
    /// lifted function by the `F_` prefix; `signatures`, keyed by the old names, follow. A frozen
    /// function ([`raise::raise_frozen`]) is thawed while it is renamed and frozen again.
    pub fn apply_names(&mut self, analysis: &Analysis<'_>, signatures: Option<&mut HashMap<String, raise::abi::Signature>>) {
        let renamed: HashMap<String, String> =
            analysis.ported().filter(|f| f.name != function_name(f.entry)).map(|f| (function_name(f.entry), f.name.clone())).collect();
        if renamed.is_empty() {
            return;
        }
        for f in &mut self.module.functions {
            rename_functions(f, &renamed);
        }
        raise::held::each_mut(&mut self.module.frozen, |_, f| rename_functions(f, &renamed));
        for g in &mut self.module.globals {
            if let Some(init) = &mut g.init {
                raise::stubs::rename_const(init, &renamed);
            }
        }
        for name in self.functions.values_mut() {
            if let Some(new) = renamed.get(name) {
                *name = new.clone();
            }
        }
        self.roots = self.roots.iter().map(|r| renamed.get(r).unwrap_or(r).clone()).collect();
        if let Some(signatures) = signatures {
            *signatures = signatures.drain().map(|(k, v)| (renamed.get(&k).cloned().unwrap_or(k), v)).collect();
        }
    }

    /// A lift of the same tables with nothing lifted yet and an empty module: what one thread of a
    /// parallel lift writes into, whose outputs join the lift's after.
    fn worker(&self) -> Lifted {
        Lifted {
            module: Module::default(),
            imports: BTreeSet::new(),
            functions: self.functions.clone(),
            runtime: self.runtime.clone(),
            thunks: self.thunks.clone(),
            eh: self.eh,
            entry: self.entry,
            roots: BTreeSet::new(),
            wrappers: BTreeSet::new(),
            fastcall: BTreeSet::new(),
            sysv: self.sysv,
            data: self.data.clone(),
            vtables: Vec::new(),
            host_objects: self.host_objects,
            standalone: self.standalone,
            bits: self.bits,
            isa: self.isa,
            x87: self.x87,
            relocated: self.relocated.clone(),
            traced_calls: self.traced_calls.clone(),
            initializer_tables: Vec::new(),
            bound: self.bound.clone(),
            attach: Vec::new(),
            devices: self.devices,
            resident: Vec::new(),
            windows: HashMap::new(),
            warnings: Vec::new(),
        }
    }

    /// Takes in what `worker` lifted, whose data sections start as the lift's first `data_before`.
    fn join(&mut self, worker: Lifted, data_before: usize) {
        // Every field by name, so a field the lift comes to write cannot be left behind here.
        let Lifted {
            module,
            imports,
            functions: _,
            runtime: _,
            thunks: _,
            eh: _,
            entry: _,
            roots,
            wrappers,
            fastcall,
            sysv: _,
            data,
            vtables,
            host_objects: _,
            standalone: _,
            bits: _,
            isa: _,
            x87: _,
            relocated: _,
            traced_calls: _,
            initializer_tables: _,
            bound: _,
            attach: _,
            devices: _,
            resident: _,
            windows,
            warnings,
        } = worker;
        let Module { name: _, triple: _, data_layout: _, types, globals, declarations, functions: built, frozen, variables } = module;
        self.module.variables.extend(variables);
        self.module.types.extend(types);
        self.module.globals.extend(globals);
        self.module.declarations.extend(declarations);
        self.module.functions.extend(built);
        self.module.frozen.extend(frozen);
        self.imports.extend(imports);
        self.roots.extend(roots);
        self.wrappers.extend(wrappers);
        self.fastcall.extend(fastcall);
        // A worker's sections start as a copy of the lift's: only the ones it added are new.
        self.data.extend(data.into_iter().skip(data_before));
        self.vtables.extend(vtables);
        self.windows.extend(windows);
        self.warnings.extend(warnings);
    }

    /// The address operand of `address` in standalone mode: a byte of a data section, or a function.
    /// A base just before a section (within a page) is a byte of that section at a negative
    /// offset: the compiler folds the first index of a table into the displacement, so
    /// `[ecx*4 + table - 8]` names the table's section from before its start.
    pub fn address_of(&self, address: u64) -> Option<ra_asm_ir::Operand> {
        if let Some(name) = self.functions.get(&address) {
            return Some(ra_asm_ir::Operand::Address { global: name.clone(), offset: 0 });
        }
        if let Some(section) = self.data.iter().find(|s| address >= s.start && address < s.end) {
            return Some(ra_asm_ir::Operand::Address { global: section.global.clone(), offset: (address - section.start) as i64 });
        }
        let section =
            self.data.iter().filter(|s| !s.in_code && address < s.start && s.start - address < 0x1000).min_by_key(|s| s.start - address)?;
        Some(ra_asm_ir::Operand::Address { global: section.global.clone(), offset: -((section.start - address) as i64) })
    }
}

/// What a lift of a whole program did not cover, so the next lift work is chosen by what a real
/// program needs rather than by a guess. Counted on the machine-level module, before any raise.
#[derive(Debug, Clone, Default)]
pub struct Coverage {
    /// The mnemonics the lift traps on, most frequent first.
    pub uncovered: Vec<Uncovered>,
    /// The functions with a trap: entry, name and trap count, most traps first.
    pub functions: Vec<(u64, String, usize)>,
    /// The imports the code calls that the prototype table does not know (and the host has).
    pub unknown_imports: Vec<String>,
    /// The indirect jumps the analysis did not resolve: the jump's address and its function's entry.
    pub unresolved_jumps: Vec<(u64, u64)>,
}

/// One mnemonic the lift does not cover, with the address of one instance.
#[derive(Debug, Clone)]
pub struct Uncovered {
    pub mnemonic: String,
    pub count: usize,
    /// The functions with a trap of this mnemonic.
    pub functions: usize,
    pub example: u64,
}

impl Coverage {
    /// The traps of the whole program.
    pub fn traps(&self) -> usize {
        self.uncovered.iter().map(|u| u.count).sum()
    }
}

/// The coverage of `lifted`, counted from the `ra_unsupported` calls its IR holds: each names
/// the address and the iced code of the instruction it stands for.
pub fn coverage(analysis: &Analysis<'_>, lifted: &Lifted) -> Coverage {
    use ra_asm_ir::{Callee, Inst, Operand};
    use ra_asm_x86::iced_x86::Code;
    let mut by_mnemonic: BTreeMap<String, (usize, u64, usize)> = BTreeMap::new();
    let mut functions = Vec::new();
    for f in &lifted.module.functions {
        let Some(entry) = f.address else { continue };
        let mut traps = 0;
        let mut seen = std::collections::BTreeSet::new();
        for block in &f.blocks {
            for i in &block.instrs {
                let Inst::Call { callee: Callee::Direct(name), args, .. } = &i.inst else { continue };
                if name != "ra_unsupported" {
                    continue;
                }
                let (Some((_, Operand::Int(address))), Some((_, Operand::Int(code)))) = (args.first(), args.get(1)) else { continue };
                // An ARM64 code is yaxpeax's, which names no mnemonic: the instruction at the
                // address does.
                let mnemonic = match lifted.isa {
                    Isa::Arm64 | Isa::Arm32 | Isa::Mips | Isa::MipsN32 | Isa::MipsEabi => analysis
                        .image
                        .read(*address as u64, 4)
                        .ok()
                        .and_then(|bytes| analysis.arch.decode(bytes, *address as u64))
                        .map_or_else(|| format!("code {code}"), |i| i.mnemonic),
                    Isa::X86 => usize::try_from(*code)
                        .ok()
                        .and_then(|c| Code::try_from(c).ok())
                        .map_or_else(|| format!("code {code}"), |c| format!("{:?}", c.mnemonic()).to_ascii_lowercase()),
                };
                let first = seen.insert(mnemonic.clone());
                let slot = by_mnemonic.entry(mnemonic).or_insert((0, *address as u64, 0));
                slot.0 += 1;
                slot.1 = slot.1.min(*address as u64);
                slot.2 += usize::from(first);
                traps += 1;
            }
        }
        if traps > 0 {
            functions.push((entry, analysis.name_of(entry), traps));
        }
    }
    let mut uncovered: Vec<Uncovered> =
        by_mnemonic.into_iter().map(|(mnemonic, (count, example, functions))| Uncovered { mnemonic, count, functions, example }).collect();
    uncovered.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.mnemonic.cmp(&b.mnemonic)));
    functions.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let unknown_imports = lifted
        .imports
        .iter()
        .filter(|name| {
            raise::prototypes::arity(name).is_none() && raise::prototypes::typed(name).is_none() && !raise::prototypes::host_lacks(name)
        })
        .cloned()
        .collect();
    let unresolved_jumps = analysis
        .functions
        .values()
        .flat_map(|f| {
            f.blocks
                .iter()
                .filter(|b| matches!(b.terminator, ra_asm_analysis::Terminator::IndirectJump))
                .filter_map(|b| b.instrs.last().map(|i| (i.address, f.entry)))
        })
        .collect();
    Coverage { uncovered, functions, unknown_imports, unresolved_jumps }
}

/// Lifts every function of `analysis`.
pub fn lift(image: &Image, analysis: &Analysis<'_>) -> Lifted {
    lift_with(image, analysis, LiftOptions::default())
}

/// Lifts every function of `analysis` with `options`.
pub fn lift_with(image: &Image, analysis: &Analysis<'_>, options: LiftOptions) -> Lifted {
    lift_on(image, analysis, &[], &[], options, None, false)
}

/// [`lift_with`], each function frozen as it is lifted ([`ra_asm_ir::freeze`]) into the module's
/// `frozen`: the machine IR of a large program is never all in memory, and [`raise`] thaws one
/// function at a time. The module prints only once raised.
pub fn lift_frozen(image: &Image, analysis: &Analysis<'_>, options: LiftOptions) -> Lifted {
    lift_on(image, analysis, &[], &[], options, None, true)
}

/// [`lift_frozen`] of the program and the second images `with` as one module: the functions and
/// the data of every image, the program's imports that one of them exports bound to the lifted
/// functions and globals ([`Lifted::bound`]), and each one's entry among the attaches the port
/// runs first ([`Lifted::attach`]). The images are of one machine and one address width, and
/// their ranges do not overlap: the caller checks.
pub fn lift_frozen_with(image: &Image, analysis: &Analysis<'_>, with: &[Companion<'_>], options: LiftOptions) -> Lifted {
    lift_on(image, analysis, with, &[], options, None, true)
}

/// [`lift_with`] on `threads` threads, or on as many as the host and the program's size call for,
/// each function frozen with `freeze`. The programs of `displaced` run where another program
/// runs at other times: their functions join under the addresses their tag ([`DISPLACED`] or a
/// multiple) gives them.
fn lift_on(
    image: &Image,
    analysis: &Analysis<'_>,
    with: &[Companion<'_>],
    displaced: &[(u64, Companion<'_>)],
    options: LiftOptions,
    threads: Option<usize>,
    freeze: bool,
) -> Lifted {
    #[cfg(test)]
    LIFTS.with(|lifts| lifts.set(lifts.get() + 1));
    // The program first: its tables lead, and a second image's join them.
    let images: Vec<(&Image, &Analysis<'_>)> =
        std::iter::once((image, analysis)).chain(with.iter().map(|c| (c.image, c.analysis))).collect();
    let isa = match image.machine() {
        ra_asm_pe::Machine::Arm64 => Isa::Arm64,
        ra_asm_pe::Machine::Arm => Isa::Arm32,
        // o32: the n32 convention comes with the platforms that use it. libdragon starts the
        // VR4300 with `Status.FR = 1`, the FPU's 64-bit registers.
        ra_asm_pe::Machine::Mips if image.platform() == Some("n64") => Isa::MipsN32,
        ra_asm_pe::Machine::Mips if image.platform() == Some("ps2") => Isa::MipsEabi,
        ra_asm_pe::Machine::Mips => Isa::Mips,
        _ => Isa::X86,
    };
    let name = image_name(image);
    let mut module = match isa {
        Isa::X86 if image.elf.is_some() => Module::x86_64_linux(&name),
        // A 32-bit program's port is a program of the 64-bit host that keeps its 32-bit pointers.
        Isa::X86 | Isa::Arm32 | Isa::Mips | Isa::MipsN32 | Isa::MipsEabi => Module::x86_64_windows(&name),
        Isa::Arm64 if image.elf.is_some() => Module::aarch64_linux(&name),
        Isa::Arm64 => Module::aarch64_windows(&name),
    };
    module.types.push((state::STATE_TYPE.to_owned(), state::state_fields_for(isa)));
    state::declare_runtime(&mut module);
    // An ARM64 program declares the system call only when it makes one: a program that reaches
    // its system through a library's functions has none.
    // An x86 Linux program's is `syscall`, or `int 0x80`.
    let calls_system = || {
        let is_call = |i: &ra_asm_arch::Instr| match i.mnemonic.as_str() {
            "svc" | "syscall" => true,
            "int" => matches!(i.operands.first(), Some(ra_asm_arch::Operand::Imm { value: 0x80, .. })),
            _ => false,
        };
        analysis.functions.values().any(|f| f.blocks.iter().any(|b| b.instrs.iter().any(is_call)))
    };
    let x86_linux = isa == Isa::X86 && image.elf.is_some();
    if isa == Isa::Arm32 || isa.is_mips() || ((isa == Isa::Arm64 || x86_linux) && calls_system()) {
        state::declare_svc(&mut module);
    }
    if image.platform() == Some("psx") {
        state::declare_psx(&mut module);
    }
    if image.platform() == Some("ps2") {
        state::declare_ps2(&mut module);
    }
    if image.platform() == Some("n64") {
        state::declare_n64(&mut module);
    }
    if image.own_words {
        state::declare_allegrex_words(&mut module);
    }
    state::define_runtime_globals(&mut module, options.x87);
    let functions = || images.iter().flat_map(|(_, a)| a.functions.values());
    let runtime: BTreeMap<u64, String> = functions()
        .filter_map(|f| match &f.kind {
            Kind::Runtime(name) => Some((f.entry, name.clone())),
            _ => None,
        })
        .collect();
    let thunks: BTreeMap<u64, String> = functions()
        .filter_map(|f| match &f.kind {
            Kind::ImportThunk(name) => Some((f.entry, name.clone())),
            _ => None,
        })
        .collect();
    // A program throws when it has the throw to call or a frame to catch in; a 32-bit one when it
    // registers the x86 frame handler, whose frames are what the protocol needs there.
    let throws = |name: &String| name == "_CxxThrowException";
    let eh = if image.is_64() {
        images.iter().any(|(_, a)| !a.cxx_frames.is_empty())
            || thunks.values().any(throws)
            || runtime.values().any(throws)
            || images.iter().flat_map(|(i, _)| &i.imports).any(|i| throws(&i.display_name()))
    } else {
        images.iter().any(|(_, a)| !a.cxx_frames32.is_empty() || !a.cxx_unread32.is_empty())
    };
    if eh {
        state::declare_eh_runtime(&mut module);
        if !image.is_64() {
            state::declare_eh32_runtime(&mut module);
        }
    }
    if images.iter().any(|(_, a)| !a.seh_frames.is_empty()) {
        state::declare_seh_runtime(&mut module);
    }

    let mut lifted = Lifted {
        module,
        imports: BTreeSet::new(),
        functions: BTreeMap::new(),
        runtime,
        thunks,
        eh,
        entry: analysis.program_entry,
        roots: BTreeSet::new(),
        wrappers: BTreeSet::new(),
        fastcall: BTreeSet::new(),
        sysv: image.elf.is_some() || image.macho.is_some(),
        data: Vec::new(),
        vtables: images.iter().flat_map(|(_, a)| ra_asm_analysis::rtti::vtables(&a.classes)).collect(),
        host_objects: images.iter().flat_map(|(i, _)| &i.imports).any(|i| i.dll.to_ascii_lowercase().starts_with("msvcp")),
        standalone: options.standalone,
        bits: if image.is_64() { 64 } else { 32 },
        isa,
        x87: options.x87,
        relocated: images.iter().flat_map(|(i, _)| &i.relocations).map(|r| r.va).collect(),
        traced_calls: BTreeMap::new(),
        initializer_tables: initializer_tables(image, analysis),
        bound: HashMap::new(),
        attach: Vec::new(),
        devices: data::Devices::of(image),
        resident: with
            .iter()
            .filter(|c| c.image.is_resident())
            .map(|c| Resident::of(c.image, c.analysis))
            .chain(displaced.iter().map(|&(tag, c)| Resident { tag, ..Resident::of(c.image, c.analysis) }))
            .collect(),
        windows: HashMap::new(),
        warnings: Vec::new(),
    };
    for (image, analysis) in &images {
        for f in analysis.ported() {
            let name = function_name(f.entry);
            // The program entry is a root too: `main`'s caller is the runtime's startup, which is
            // not lifted; a second image's entry is its `DllMain`, which the attach calls.
            let root = is_root(f);
            // The `jmp [slot]` of an import the prototype tables do not know hands on the universal
            // arguments; one they know takes the import's own, which its body says.
            let unknown_thunk = matches!(&f.kind, Kind::ImportThunk(import) if raise::prototypes::arity(import).is_none());
            if root || unknown_thunk || analysis.program_entry == Some(f.entry) {
                lifted.roots.insert(name.clone());
            }
            if let Some(other) = lifted.functions.insert(f.entry, name) {
                lifted.warnings.push(format!("{}: a function at {:#x} is also {other} of another image", image_name(image), f.entry));
            }
        }
    }
    // A traced call resolves to the targets that are lifted: a runtime function or an import the
    // run reached stays with the indirect call, which the host answers.
    for f in functions() {
        for (&site, targets) in &f.traced_calls {
            let lifted_targets: Vec<u64> = targets.iter().copied().filter(|t| lifted.functions.contains_key(t)).collect();
            if !lifted_targets.is_empty() {
                lifted.traced_calls.insert(site, lifted_targets);
            }
        }
    }
    lifted.bound = bind_imports(&images, with);
    if options.standalone {
        // The second images' sections first: the program's import slots name their globals.
        for companion in with {
            data::add_sections(companion.image, companion.analysis, &mut lifted, &companion.tag());
        }
        data::add_sections(image, analysis, &mut lifted, "");
    }
    for companion in with {
        // A program a ROM keeps for RAM is entered by the ROM's own code, where it jumps to it.
        if companion.image.is_resident() {
            continue;
        }
        let name = image_name(companion.image);
        if companion.image.tls.is_some() {
            lifted.warnings.push(format!("{name}: the thread-local storage of a second image is not ported"));
        }
        if !companion.image.resources.is_empty() {
            lifted.warnings.push(format!("{name}: the resources of a second image are not ported"));
        }
        let Some(entry) = companion.analysis.program_entry.or_else(|| companion.image.entry_point()) else { continue };
        if !lifted.functions.contains_key(&entry) {
            lifted.warnings.push(format!("{name}: the entry at {entry:#x} is no lifted function: the image is not attached"));
            continue;
        }
        let headers = format!("sec_{}headers", companion.tag());
        lifted.attach.push((entry, lifted.data.iter().any(|d| d.global == headers).then_some(headers)));
    }
    let tls = state::tls_global(image, &lifted);
    lifted.module.globals.push(tls);
    for (image, analysis) in &images {
        lift_functions(image, analysis, &mut lifted, threads, freeze);
    }
    for &(tag, program) in displaced {
        lift_displaced(tag, &program, &mut lifted, threads, freeze);
    }
    // A function whose address the code or the data holds is a root as well: a window procedure
    // or a thread's start the system calls back, whose callers the raise never sees, so it keeps
    // the result it writes.
    for name in raise::stubs::address_taken(&lifted.module) {
        if name.starts_with("F_") {
            lifted.roots.insert(name);
        }
    }

    // The table the runtime resolves an indirect call through: { address, function } pairs, of the
    // functions whose address the program takes (the analysis's, the roots, what the module's data
    // and operands name) and the entries the port starts at. A computed call to any other address
    // finds no function and traps with the address, or goes to the residual engine; the functions
    // left out need no universal entry ([`raise::stubs`]).
    let mut named = raise::stubs::address_taken(&lifted.module);
    named.extend(lifted.roots.iter().cloned());
    let started: HashSet<u64> = lifted.entry.into_iter().chain(lifted.attach.iter().map(|(va, _)| *va)).collect();
    let taken = |va: u64, name: &String| {
        let of = |a: &Analysis<'_>, va: u64| a.functions.contains_key(&va) && a.is_address_taken(va);
        started.contains(&va)
            || named.contains(name)
            || images.iter().any(|(_, a)| of(a, va))
            || displaced.iter().any(|(tag, c)| va & !u64::from(u32::MAX) == *tag && of(c.analysis, va & u64::from(u32::MAX)))
    };
    let entries: Vec<Const> = lifted
        .functions
        .iter()
        .filter(|(va, name)| taken(**va, name))
        .map(|(va, name)| Const::Struct(vec![Const::Int(i128::from(*va)), Const::Global(name.clone())]))
        .collect();
    let entries_len = entries.len();
    let entry_ty = Type::Struct(vec![Type::I64, Type::Ptr]);
    lifted.module.globals.push(Global {
        name: "ra_functions".to_owned(),
        ty: Type::array(entries.len() as u64, entry_ty),
        init: Some(Const::Array(entries)),
        constant: true,
        linkage: Linkage::External,
        align: 16,
        address: None,
    });
    lifted.module.globals.push(Global {
        name: "ra_function_count".to_owned(),
        ty: Type::I64,
        init: Some(Const::Int(entries_len as i128)),
        constant: true,
        linkage: Linkage::External,
        align: 8,
        address: None,
    });
    for import in &lifted.imports {
        // An import the 64-bit host has no DLL for (the x86 exception handling of the C
        // runtime, which only an exception would call) is a stub that stops the program.
        if raise::prototypes::host_lacks(import) {
            lifted.module.functions.push(host_lacking_stub(import));
            continue;
        }
        let ty = raise::prototypes::typed(import).map_or_else(state::import_adapter_type, |t| t.fn_type());
        lifted.module.declare(Declaration { name: import.clone(), ty, conv: CallConv::C, attrs: Vec::new() });
    }
    // A 32-bit callee reached through a pointer pops what its convention says: the runtime finds
    // an import's pops in the binding table.
    if lifted.bits == 32 {
        let images: Vec<&Image> = images.iter().map(|(i, _)| *i).collect();
        lifted.module.globals.extend(state::import_pops_globals(&images, &lifted));
        lifted.module.globals.push(state::proc_pops_global(&images, &lifted));
        // The runtime names the table whoever the program is: empty for one that asks nothing.
        let asks = lifted.imports.iter().any(|i| raise::prototypes::asks_opengl(i));
        lifted.module.globals.push(state::proc_kinds_global(if asks { &images } else { &[] }));
    }
    // The host reads a 64-bit program's RTTI by offsets from the image's base, which the
    // standalone port's sections, placed apart, do not keep: the runtime rewrites them.
    if let Some(rtti) = state::rtti_global(&images.iter().map(|(i, _)| *i).collect::<Vec<_>>(), &lifted) {
        lifted.module.globals.push(rtti);
    }
    for (symbol, offset, tail) in &lifted.wrappers {
        let wrapper = match isa {
            Isa::X86 => {
                let convention = if lifted.sysv {
                    Convention::SystemV
                } else if lifted.fastcall.contains(symbol) {
                    Convention::Fastcall
                } else if lifted.bits == 32 && raise::prototypes::is_x86_sse2_math(symbol) {
                    Convention::Sse2Math
                } else {
                    Convention::Windows
                };
                import_wrapper(symbol, *offset, *tail, lifted.bits, lifted.x87, convention)
            }
            Isa::Arm64 => arm64::import_wrapper(symbol, lifted.x87),
            // The MIPS lift calls an import only from a PSP module's stubs.
            Isa::Mips | Isa::MipsN32 | Isa::MipsEabi => mips::import_wrapper(symbol, lifted.x87, isa),
            // The Thumb-2 lift calls no import: it traps at a call it cannot resolve.
            Isa::Arm32 => continue,
        };
        lifted.module.functions.push(wrapper);
    }
    lifted
}

/// Whether a function's callers are not all in the code: the entry, an export, a callback, one a
/// symbol or a pointer names, one a run found.
fn is_root(f: &ra_asm_analysis::Function) -> bool {
    f.origins.iter().any(|o| {
        matches!(
            o,
            Origin::Entry
                | Origin::Export(_)
                | Origin::TlsCallback
                | Origin::Symbol
                | Origin::Pointer(_)
                | Origin::Vtable(_)
                | Origin::Residual
        )
    })
}

/// Lifts `program`, which runs where another program runs at other times, into `lifted`: against
/// its own functions and those of the other programs that lie outside it, which are there with
/// it; its own then take the names and the addresses `tag` gives them.
fn lift_displaced(tag: u64, program: &Companion<'_>, lifted: &mut Lifted, threads: Option<usize>, freeze: bool) {
    let mut own = lifted.worker();
    let start = program.image.image_base();
    let len = u64::from(program.image.size_of_image());
    own.functions.retain(|&at, _| at.wrapping_sub(start) >= len);
    let mut renamed = HashMap::new();
    for f in program.analysis.ported() {
        let name = function_name(f.entry);
        let apart = function_name(tag | f.entry);
        if is_root(f) {
            own.roots.insert(name.clone());
        }
        own.functions.insert(f.entry, name.clone());
        lifted.functions.insert(tag | f.entry, apart.clone());
        renamed.insert(name, apart);
    }
    let data_before = own.data.len();
    lift_functions(program.image, program.analysis, &mut own, threads, freeze);
    for f in &mut own.module.functions {
        rename_functions(f, &renamed);
    }
    raise::held::each_mut(&mut own.module.frozen, |_, f| rename_functions(f, &renamed));
    own.roots = own.roots.iter().map(|r| renamed.get(r).unwrap_or(r).clone()).collect();
    // A load's window is by its address alone: the loaded program's, which runs on, are kept.
    own.windows.retain(|at, _| !lifted.windows.contains_key(at));
    lifted.join(own, data_before);
}

/// Gives the functions `renamed` names their new names in `f`: its own, its calls and wherever
/// it takes an address.
fn rename_functions(f: &mut ra_asm_ir::Function, renamed: &HashMap<String, String>) {
    use ra_asm_ir::{Callee, Inst};
    if let Some(name) = renamed.get(&f.name) {
        f.name = name.clone();
    }
    for b in &mut f.blocks {
        for i in &mut b.instrs {
            if let Inst::Call { callee: Callee::Direct(callee), .. } = &mut i.inst
                && let Some(name) = renamed.get(callee)
            {
                *callee = name.clone();
            }
            for o in i.inst.operands_mut() {
                raise::stubs::rename_operand(o, renamed);
            }
        }
        for o in b.terminator.operands_mut() {
            raise::stubs::rename_operand(o, renamed);
        }
    }
}

/// The file name of `image`, `image` for one with no path.
fn image_name(image: &Image) -> String {
    image.path.as_ref().and_then(|p| p.file_name()).map_or_else(|| "image".to_owned(), |n| n.to_string_lossy().into_owned())
}

/// The imports of `images` that a second image among `with` exports, by display name, with the
/// export's address there. An import of a second image's DLL that no export answers (a forwarder,
/// a name the DLL lacks) stays a host import.
fn bind_imports(images: &[(&Image, &Analysis<'_>)], with: &[Companion<'_>]) -> HashMap<String, u64> {
    let mut bound = HashMap::new();
    for import in images.iter().flat_map(|(i, _)| &i.imports) {
        let Some(companion) = with.iter().find(|c| c.is_named(&import.dll)) else { continue };
        let Some(table) = &companion.image.exports else { continue };
        let export = table.exports.iter().find(|e| match (&import.name, import.ordinal) {
            (Some(name), _) => e.name.as_deref() == Some(name.as_str()),
            (None, Some(ordinal)) => e.ordinal == u32::from(ordinal),
            (None, None) => false,
        });
        if let Some(va) = export.and_then(|e| e.va) {
            bound.entry(import.display_name()).or_insert(va);
        }
    }
    bound
}

#[cfg(test)]
thread_local! {
    /// The lifts this thread ran: what a test of a path that lifts nothing reads.
    static LIFTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The fewest functions a lift spreads over threads: below it a thread costs more than it saves.
const PARALLEL_FROM: usize = 64;

/// Lifts the ported functions of `analysis` into `lifted`, on `threads` threads or on every core of
/// the host for a program of [`PARALLEL_FROM`] functions or more. A function's lift reads only the
/// analysis and the lift's tables, so each thread lifts a run of consecutive functions into a
/// worker of its own and the runs join in address order: the module, the warnings, the imports
/// and every other output are the ones a lift on one thread writes.
fn lift_functions(image: &Image, analysis: &Analysis<'_>, lifted: &mut Lifted, threads: Option<usize>, freeze: bool) {
    let lift_one = |lifted: &mut Lifted, f: &ra_asm_analysis::Function| {
        let built = match lifted.isa {
            Isa::X86 => x86::lift_function(image, analysis, lifted, f),
            Isa::Arm64 => arm64::lift_function(image, analysis, lifted, f),
            Isa::Arm32 => thumb::lift_function(image, analysis, lifted, f),
            Isa::Mips | Isa::MipsN32 | Isa::MipsEabi => mips::lift_function(image, lifted, f),
        };
        if freeze {
            // A function whose address this one takes is a root, as the lift finds over the
            // module's functions when it keeps them: frozen, it is found here, before the freeze.
            raise::stubs::function_addresses(&built, &mut lifted.roots);
            lifted.module.frozen.push(ra_asm_ir::freeze::freeze(&built));
        } else {
            lifted.module.functions.push(built);
        }
    };
    let ported: Vec<&ra_asm_analysis::Function> = analysis.ported().collect();
    let threads = threads.unwrap_or_else(|| {
        if ported.len() < PARALLEL_FROM { 1 } else { std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get) }
    });
    if threads <= 1 || ported.len() < 2 {
        for f in ported {
            lift_one(lifted, f);
        }
        return;
    }
    let run = ported.len().div_ceil(threads);
    let workers: Vec<Lifted> = std::thread::scope(|scope| {
        let handles: Vec<_> = ported
            .chunks(run)
            .map(|functions| {
                let mut worker = lifted.worker();
                scope.spawn(move || {
                    for f in functions {
                        lift_one(&mut worker, f);
                    }
                    worker
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    });
    let data_before = lifted.data.len();
    for worker in workers {
        // The tables a function's lift reads and never writes.
        debug_assert_eq!(worker.functions.len(), lifted.functions.len());
        debug_assert_eq!(worker.runtime.len(), lifted.runtime.len());
        debug_assert_eq!(worker.thunks.len(), lifted.thunks.len());
        debug_assert_eq!(worker.relocated.len(), lifted.relocated.len());
        debug_assert_eq!(worker.traced_calls.len(), lifted.traced_calls.len());
        debug_assert_eq!(worker.bound.len(), lifted.bound.len());
        lifted.join(worker, data_before);
    }
}

/// The C header the driver includes: the base, the size, the entry, and the imports to bind.
/// With `signatures` (ABI mode), the entry is declared with its own prototype and the driver calls
/// it as a plain function. When the entry is the program's `main` rather than the image's entry
/// point (a C runtime's startup the host's replaces), the call hands it the driver's arguments.
/// A DLL's entry is its `DllMain`: `RA_DLL` is set and the call takes the instance, the reason and
/// the reserved pointer the loader gives the port's own.
pub fn image_header(
    image: &Image,
    analysis: &Analysis<'_>,
    lifted: &Lifted,
    signatures: Option<&std::collections::HashMap<String, raise::abi::Signature>>,
) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(out, "// Generated by ras lift. The image the lifted program runs against.");
    let _ = writeln!(out, "#define RA_IMAGE_BASE 0x{:x}ULL", image.image_base());
    let _ = writeln!(out, "#define RA_IMAGE_SIZE 0x{:x}", image.size_of_image());
    let _ = writeln!(out, "#define RA_POINTER_SIZE {}", image.pointer_size());
    // A Windows program, a PE that is no other container's: off Windows its imports are the
    // driver's Win32 layer. A Linux or macOS program binds to its own host, an Xbox image to its
    // kernel's exports.
    if image.elf.is_none() && image.macho.is_none() && image.xbe.is_none() {
        let _ = writeln!(out, "#define RA_WIN32 1");
    }
    let dll = image.headers.coff.is_dll();
    if dll {
        let _ = writeln!(out, "#define RA_DLL 1");
    }
    // The raised IR and a standalone translation are properties of the whole output, whatever its
    // entry is: every function has its own parameters, and the driver maps no image for data
    // that are the program's own.
    if signatures.is_some() {
        let _ = writeln!(out, "#define RA_ABI 1");
    }
    if lifted.standalone {
        let _ = writeln!(out, "#define RA_STANDALONE 1");
    }
    if lifted.module.globals.iter().any(|g| g.name == state::RTTI) {
        let _ = writeln!(out, "#define RA_RTTI 1");
    }
    if let Some(entry) = lifted.entry.or_else(|| image.entry_point()) {
        let name = lifted.functions.get(&entry).cloned().unwrap_or_else(|| function_name(entry));
        let is_main = lifted.entry.is_some() && lifted.entry != image.entry_point();
        let _ = writeln!(out, "#define RA_ENTRY {name}");
        match signatures.and_then(|s| s.get(&name)) {
            Some(sig) => {
                let (ret, params) = abi_prototype(sig);
                let _ = writeln!(out, "{ret} {name}({});", if params.is_empty() { "void".to_owned() } else { params.join(", ") });
                // `main(argc, argv)` takes the driver's; the argv of a 32-bit program is the
                // runtime's table of dword pointers. `WinMain` takes the image as its instance,
                // the arguments as its command line and `SW_SHOWDEFAULT`. A DLL's entry takes the
                // loader's three.
                let win_main = is_main && name == ra_asm_analysis::symbols::WIN_MAIN_C;
                let argument = |i: usize| -> &'static str {
                    match (is_main, dll, i, image.pointer_size()) {
                        (true, _, 0, _) if win_main => "RA_IMAGE_BASE",
                        (true, _, 1, _) if win_main => "0",
                        (true, _, 2, _) if win_main => "ra_win_main_command_line()",
                        (true, _, 3, _) if win_main => "10",
                        (true, _, _, _) if win_main => "0",
                        (true, _, 0, _) => "(unsigned long long)ra_argc",
                        (true, _, 1, 8) => "(unsigned long long)(uintptr_t)ra_argv",
                        (true, _, 1, _) => "*(unsigned *)(uintptr_t)ra_x86_p_argv()",
                        (false, true, 0, _) => "(unsigned long long)(uintptr_t)(instance)",
                        (false, true, 1, _) => "(unsigned long long)(reason)",
                        (false, true, 2, _) => "(unsigned long long)(uintptr_t)(reserved)",
                        _ => "0",
                    }
                };
                // A variadic entry reads the four words the startup passes through its block.
                let args: Vec<String> = if sig.variadic {
                    let mut args = vec!["0".to_owned(); params.len() - 1];
                    args.push(argument_block(&(0..4).map(|i| argument(i).to_owned()).collect::<Vec<_>>()));
                    args
                } else {
                    (0..params.len()).map(|i| argument(i).to_owned()).collect()
                };
                let macro_params = if dll { "instance, reason, reserved" } else { "" };
                let _ = writeln!(out, "#define RA_ENTRY_CALL({macro_params}) {name}({})", args.join(", "));
                // `main`'s result is the exit code the runtime's startup would have passed to
                // `exit`; a DLL's entry answers the loader whether the attach succeeded.
                if (is_main || dll) && sig.returns.is_some() {
                    let _ = writeln!(out, "#define RA_ENTRY_RETURNS 1");
                }
                // What runs before the entry: the loader's attach of each second image (its
                // `DllMain` with its headers as the instance; one that refuses fails the start as
                // the load would have), then, when the runtime's startup the driver's replaces ran
                // the program's initializers before `main`, those in its place.
                let mut calls = String::new();
                if !dll {
                    for (entry, headers) in &lifted.attach {
                        let Some(name) = lifted.functions.get(entry) else { continue };
                        let Some(sig) = signatures.and_then(|s| s.get(name)) else { continue };
                        let (ret, params) = abi_prototype(sig);
                        if let Some(headers) = headers {
                            let _ = writeln!(out, "extern const unsigned char {headers}[];");
                        }
                        let _ = writeln!(out, "{ret} {name}({});", if params.is_empty() { "void".to_owned() } else { params.join(", ") });
                        let argument = |i: usize| match (i, headers) {
                            (0, Some(headers)) => format!("(unsigned long long)(uintptr_t){headers}"),
                            (1, _) => "1".to_owned(), // DLL_PROCESS_ATTACH
                            _ => "0".to_owned(),
                        };
                        let args: Vec<String> = if sig.variadic {
                            let mut args = vec!["0".to_owned(); params.len() - 1];
                            args.push(argument_block(&(0..3).map(argument).collect::<Vec<_>>()));
                            args
                        } else {
                            (0..params.len()).map(argument).collect()
                        };
                        let call = format!("{name}({})", args.join(", "));
                        let _ = if sig.returns.is_some() {
                            writeln!(calls, "    if (!(int){call}) return 1;")
                        } else {
                            writeln!(calls, "    {call};")
                        };
                    }
                }
                if is_main && !dll {
                    for (name, checked) in &startup_initializers(image, lifted) {
                        let Some(sig) = signatures.and_then(|s| s.get(name)) else { continue };
                        let (ret, params) = abi_prototype(sig);
                        let _ = writeln!(out, "{ret} {name}({});", if params.is_empty() { "void".to_owned() } else { params.join(", ") });
                        let mut args = vec!["0".to_owned(); params.len()];
                        if sig.variadic {
                            args[params.len() - 1] = argument_block(&[]);
                        }
                        let call = format!("{name}({})", args.join(", "));
                        let _ = if *checked && sig.returns.is_some() {
                            writeln!(calls, "    if ((int){call}) return 1;")
                        } else {
                            writeln!(calls, "    {call};")
                        };
                    }
                }
                if !calls.is_empty() {
                    let _ = writeln!(out, "static int ra_initialize(void) {{\n{calls}    return 0;\n}}");
                    let _ = writeln!(out, "#define RA_INITIALIZE ra_initialize");
                }
            }
            // The machine IR's entry takes the state. A raised translation without its entry (a
            // slice of the program) calls one the build supplies, with no arguments.
            None if signatures.is_some() => {
                let _ = writeln!(out, "void {name}(void);");
                let macro_params = if dll { "instance, reason, reserved" } else { "" };
                let _ = writeln!(out, "#define RA_ENTRY_CALL({macro_params}) {name}()");
            }
            None => {
                let _ = writeln!(out, "void {name}(void *state);");
            }
        }
    }
    let _ = writeln!(
        out,
        "static const struct {{ const char *dll; const char *name; unsigned ordinal; unsigned long long slot; }} ra_imports[] = {{"
    );
    for import in &image.imports {
        let _ = writeln!(
            out,
            "    {{ \"{}\", {}, {}, 0x{:x}ULL }},",
            import.dll,
            import.name.as_ref().map_or_else(|| "0".to_owned(), |n| format!("\"{n}\"")),
            import.ordinal.unwrap_or(0),
            import.iat_va
        );
    }
    let _ = writeln!(out, "    {{ 0, 0, 0, 0 }}");
    let _ = writeln!(out, "}};");
    let _ = writeln!(out, "static const unsigned long long ra_noreturn_imports = {};", analysis.noreturn.len());
    let _ = writeln!(out, "static const unsigned ra_lifted_function_count = {};", lifted.functions.len());
    out
}

/// The C result and parameter types the driver declares a lifted function by at the ABI level.
fn abi_prototype(sig: &raise::abi::Signature) -> (&'static str, Vec<&'static str>) {
    let c_type = |k: raise::abi::Kind| match k {
        raise::abi::Kind::Int | raise::abi::Kind::Wide => "unsigned long long",
        raise::abi::Kind::Float => "float",
        raise::abi::Kind::Double => "double",
    };
    let mut params: Vec<&'static str> = sig.params.iter().chain(&sig.stack_params).map(|k| c_type(*k)).collect();
    // A variadic function takes the address of its argument block last.
    if sig.variadic {
        params.push("unsigned long long");
    }
    (sig.returns.map_or("void", c_type), params)
}

/// The argument block the driver hands a variadic function it calls: sixteen dwords, the first
/// of them `words`, as the address the function takes. A function whose stack pointer the
/// analysis lost copies that many, so an initializer of no arguments is handed a block all the
/// same: called with none, it read its block at whatever the register held.
fn argument_block(words: &[String]) -> String {
    let words: Vec<String> = words.iter().map(|w| format!("(unsigned)({w})")).collect();
    format!("(unsigned long long)(uintptr_t)(unsigned[16]){{{}}}", if words.is_empty() { "0".to_owned() } else { words.join(", ") })
}

/// The program's own initializers the C runtime's startup runs before `main`, in its order, each
/// with whether a nonzero result fails the start: the tables the startup hands `_initterm_e` (the
/// C initializers, `__xi_a` to `__xi_z`) and `_initterm` (the constructors of the C++ statics,
/// `__xc_a` to `__xc_z`), read where its calls pass them. An entry of the runtime's own is the
/// host's startup's work, and stays out.
fn startup_initializers(image: &Image, lifted: &Lifted) -> Vec<(String, bool)> {
    let width = u64::from(image.pointer_size());
    let mut initializers = Vec::new();
    for &(first, last, checked) in &lifted.initializer_tables {
        // A table is a few pointers between its two sentinels; anything longer is not one.
        if last < first || last - first > 0x1_0000 {
            continue;
        }
        for at in (first..last).step_by(width as usize) {
            if let Ok(value) = image.pointer(at)
                && let Some(name) = lifted.functions.get(&value)
            {
                initializers.push((name.clone(), checked));
            }
        }
    }
    initializers
}

/// The initializer tables the startup hands `_initterm_e` and `_initterm`, as `(first, last,
/// checked)`, in the order of the calls, each once: read from the instructions where the calls
/// pass them, which the lift does while the analysis still holds them.
fn initializer_tables(image: &Image, analysis: &Analysis<'_>) -> Vec<(u64, u64, bool)> {
    use ra_asm_arch::{Flow, Operand, Target};
    let mut tables: Vec<(u64, u64, u64, bool)> = Vec::new();
    for f in analysis.functions.values() {
        for block in &f.blocks {
            for (i, instr) in block.instrs.iter().enumerate() {
                let callee = match instr.flow {
                    Flow::Call(Target::Direct(target)) => analysis.functions.get(&target).map(|c| match &c.kind {
                        Kind::Runtime(name) | Kind::ImportThunk(name) => name.clone(),
                        Kind::Normal => c.name.clone(),
                    }),
                    Flow::Call(Target::Indirect) => match instr.indirect_operand() {
                        Some(Operand::Mem(m)) => m
                            .absolute
                            .and_then(|slot| image.imports.iter().find(|import| import.iat_va == slot))
                            .map(ra_asm_pe::Import::display_name),
                        _ => None,
                    },
                    _ => None,
                };
                let checked = match callee.as_deref() {
                    Some("_initterm") => false,
                    Some("_initterm_e") => true,
                    _ => continue,
                };
                if let Some((first, last)) = initterm_arguments(&block.instrs[..i], image.is_64()) {
                    tables.push((instr.address, first, last, checked));
                }
            }
        }
    }
    tables.sort_unstable();
    let mut seen = BTreeSet::new();
    tables.retain(|&(_, first, last, _)| seen.insert((first, last)));
    tables.into_iter().map(|(_, first, last, checked)| (first, last, checked)).collect()
}

/// The two table addresses a call to `_initterm` passes, from the instructions before it in its
/// block: x86 pushes the end, then the start; x64 loads the start into `rcx` and the end into
/// `rdx`. `None` when an argument is not a constant address.
fn initterm_arguments(before: &[ra_asm_arch::Instr], is_64: bool) -> Option<(u64, u64)> {
    use ra_asm_arch::Operand;
    let mut args: [Option<u64>; 2] = [None, None];
    for instr in before.iter().rev() {
        if let [Some(first), Some(last)] = args {
            return Some((first, last));
        }
        if instr.flow.is_call() {
            return None;
        }
        if is_64 {
            let Some(Operand::Reg(r)) = instr.operands.first() else { continue };
            let index = match r.name {
                "rcx" => 0,
                "rdx" => 1,
                _ => continue,
            };
            if args[index].is_none() {
                args[index] = Some(match (instr.mnemonic.as_str(), instr.operands.get(1)) {
                    ("lea", Some(Operand::Mem(m))) => m.absolute?,
                    ("mov", Some(Operand::Imm { value, .. })) => *value as u64,
                    _ => return None,
                });
            }
        } else if instr.mnemonic == "push" {
            let Some(Operand::Imm { value, .. }) = instr.operands.first() else { return None };
            let index = args.iter().position(Option::is_none)?;
            args[index] = Some(u64::from(*value as u32));
        }
    }
    match args {
        [Some(first), Some(last)] => Some((first, last)),
        _ => None,
    }
}

#[cfg(test)]
mod parallel_tests {
    use super::*;

    /// A lift on many threads writes what a lift on one writes: the same IR, warnings, imports and
    /// wrappers, for 32- and 64-bit code, with exceptions, and over the image or standalone.
    #[test]
    fn a_lift_on_many_threads_is_the_lift_on_one() {
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin");
        let fixtures = [("control64.exe", true), ("control32.exe", true), ("classes32.exe", false), ("throws64.exe", true)];
        for (fixture, standalone) in fixtures {
            let image = ra_asm_pe::load(&bin.join(fixture)).unwrap();
            let analysis = ra_asm_analysis::analyze(&image);
            let options = || LiftOptions { standalone, x87: X87Unit::Double };
            let one = lift_on(&image, &analysis, &[], &[], options(), Some(1), false);
            let many = lift_on(&image, &analysis, &[], &[], options(), Some(5), false);
            assert!(analysis.ported().count() >= 5, "{fixture}: too few functions to spread over the threads");
            assert_eq!(one.module.to_ll(), many.module.to_ll(), "{fixture}: the IR differs");
            assert_eq!(one.warnings, many.warnings, "{fixture}");
            assert_eq!(one.imports, many.imports, "{fixture}");
            assert_eq!(one.wrappers, many.wrappers, "{fixture}");
            assert_eq!(one.fastcall, many.fastcall, "{fixture}");
            assert_eq!(one.roots, many.roots, "{fixture}");
            assert_eq!(one.data.len(), many.data.len(), "{fixture}");
        }
    }

    /// A lift that freezes its functions raises to what a lift that keeps them raises to: the same
    /// roots, the same signatures, the same IR, at every level.
    #[test]
    fn a_frozen_lift_raises_as_a_kept_one() {
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin");
        for fixture in ["control64.exe", "control32.exe", "classes32.exe", "float32.exe", "throws64.exe"] {
            let image = ra_asm_pe::load(&bin.join(fixture)).unwrap();
            let analysis = ra_asm_analysis::analyze(&image);
            for level in [RaiseLevel::Machine, RaiseLevel::Promoted, RaiseLevel::Abi] {
                let options = LiftOptions { standalone: level == RaiseLevel::Abi, x87: X87Unit::Double };
                let mut kept = lift_on(&image, &analysis, &[], &[], options, None, false);
                let mut frozen = lift_on(&image, &analysis, &[], &[], options, None, true);
                assert!(frozen.module.functions.len() < kept.module.functions.len(), "{fixture}: the lift froze nothing");
                assert_eq!(kept.roots, frozen.roots, "{fixture}");
                let (kept_options, frozen_options) = (kept.raise_options(level), frozen.raise_options(level));
                let kept_signatures = raise(&mut kept.module, &kept.roots, kept_options);
                let frozen_signatures = raise(&mut frozen.module, &frozen.roots, frozen_options);
                assert!(frozen.module.frozen.is_empty(), "{fixture}: the raise left functions frozen");
                assert_eq!(kept_signatures, frozen_signatures, "{fixture} at {level:?}");
                assert_eq!(kept.module.to_ll(), frozen.module.to_ll(), "{fixture} at {level:?}: the IR differs");
            }
        }
    }

    /// A raise that leaves its functions frozen, named and then thawed, is the raise that thaws
    /// them, named: the same signatures, the same IR in the same order.
    #[test]
    fn a_raise_kept_frozen_thaws_to_the_raise() {
        let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../testdata/bin");
        for fixture in ["control64.exe", "classes32.exe", "throws64.exe"] {
            let image = ra_asm_pe::load(&bin.join(fixture)).unwrap();
            let analysis = ra_asm_analysis::analyze(&image);
            let options = LiftOptions { standalone: true, x87: X87Unit::Double };
            let mut thawed = lift_on(&image, &analysis, &[], &[], options, None, true);
            let mut frozen = lift_on(&image, &analysis, &[], &[], options, None, true);
            let (thawed_options, frozen_options) = (thawed.raise_options(RaiseLevel::Abi), frozen.raise_options(RaiseLevel::Abi));
            let mut thawed_signatures = raise(&mut thawed.module, &thawed.roots, thawed_options);
            let mut frozen_signatures = raise::raise_frozen(&mut frozen.module, &frozen.roots, frozen_options);
            assert!(frozen.module.functions.is_empty(), "{fixture}: the raise left {} functions thawed", frozen.module.functions.len());
            thawed.apply_names(&analysis, Some(&mut thawed_signatures));
            frozen.apply_names(&analysis, Some(&mut frozen_signatures));
            raise::thaw(&mut frozen.module);
            assert_eq!(thawed_signatures, frozen_signatures, "{fixture}");
            assert_eq!(thawed.module.to_ll(), frozen.module.to_ll(), "{fixture}: the IR differs");
        }
    }
}

#[cfg(test)]
mod tests;
