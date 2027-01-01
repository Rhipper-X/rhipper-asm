//! A firmware whose files are the decrypted ones, on a console that decrypts them itself.
//!
//! A module on the flash is encrypted, behind a header of 0x150 bytes that says in the clear what
//! the module is: its attributes, its segments, its sizes. The kernel reads that header, takes room
//! for the module by it, and decrypts the module over it. The files here have been through that
//! already, and what decrypts them is hardware with keys of its own. So:
//!
//! - The first revisions take a plain module on the second processor alone, by one test in the
//!   kernel's loader ([`take_plain_files`] has it always pass). The one thing the module does not
//!   say itself is its right to be the shell's ([`trust`]).
//! - The later ones hold the header against the module at every step. The modules get their headers
//!   back ([`wrapped`]), and the routine that decrypts one takes the header off instead
//!   ([`unwrap_files`]). The larger ones are compressed again too, or they would not fit on the
//!   flash.
//!
//! The shell also has a file that says which firmware this is, encrypted, and does not start without
//! it. The same text is on the flash in the clear, and takes that file's place ([`tell_version`]).

use std::io::Write;

/// What an encrypted module's header takes.
const HEADER: usize = 0x150;
/// Where the kernel's record of a module has whether it was decrypted.
const DECRYPTED: u32 = 0x48;
/// The size from which a module is compressed: a cluster of the flash.
const LARGE: usize = 0x4000;
/// The modules the start-up program puts in place itself, before there is what decompresses.
const FIRST: [&str; 2] = ["kd/sysmem.prx", "kd/loadcore.prx"];

const RETURN: u32 = 0x03e0_0008;
const RETURN_NOUGHT: [u32; 2] = [RETURN, 0x0000_1021];

/// The modules in the shell's folder that games run instead.
const FOR_GAMES: [&str; 6] = ["dialogmain", "heaparea2", "pafmini", "savedata_utility", "netplay_server_utility", "savedata_auto_dialog"];

fn words(program: &[u8]) -> Vec<u32> {
    program.chunks_exact(4).map(|word| u32::from_le_bytes(word.try_into().unwrap())).collect()
}

fn put(program: &mut [u8], words: &[u32]) {
    for (bytes, word) in program.chunks_exact_mut(4).zip(words) {
        bytes.copy_from_slice(&word.to_le_bytes());
    }
}

fn half(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().unwrap()))
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().unwrap()))
}

/// Whether the file at the path is a module of the menu shell.
fn of_the_shell(path: &str) -> bool {
    path.contains("vsh/module/") && !FOR_GAMES.iter().any(|name| path.contains(name))
}

/// Has the first revisions' loader take a kernel module that it has not decrypted itself, which it
/// does only on the second processor (`mfc0 r,cpuid; bnez r,taken`): the branch becomes one that is
/// always taken.
pub fn take_plain_files(loader: &mut [u8]) {
    let mut code = words(loader);
    for at in 0..code.len().saturating_sub(1) {
        let (first, second) = (code[at], code[at + 1]);
        let register = first >> 16 & 31;
        if first & 0xffe0_ffff == 0x4000_b000 && second >> 16 == 0x1400 | register << 5 {
            code[at + 1] = second & 0xffff | 0x1000_0000;
        }
    }
    put(loader, &code);
}

/// Gives a module of the menu shell its right to be one, in its own description.
pub fn trust(path: &str, module: &mut [u8]) {
    if !of_the_shell(path) {
        return;
    }
    let described = word(module, 0x1c).and_then(|headers| word(module, headers as usize + 12)).map(|at| (at & 0x7fff_ffff) as usize);
    if let Some([low, high]) = described.and_then(|at| module.get_mut(at..at + 2)) {
        if [*low, *high] == [0, 0] {
            *high = 8;
        }
    }
}

/// The module at a path of the flash behind the header its encrypted file has, as far as the kernel
/// reads it. That a module is one of the menu shell's the header alone says.
pub fn wrapped(path: &str, module: &[u8]) -> Option<Vec<u8>> {
    let headers = word(module, 0x1c)? as usize;
    let segments: Vec<[u32; 8]> = (0..half(module, 0x2c)? as usize)
        .map(|n| {
            let mut segment = [0; 8];
            for (k, field) in segment.iter_mut().enumerate() {
                *field = word(module, headers + 32 * n + 4 * k)?;
            }
            Some(segment)
        })
        .collect::<Option<_>>()?;
    let loaded: Vec<&[u32; 8]> = segments.iter().filter(|segment| segment[0] == 1).take(4).collect();
    // Where the module's description is, its highest bit set in one of the kernel's.
    let described = loaded.first()?[3];
    let description = module.get((described & 0x7fff_ffff) as usize..)?;
    let mut attributes = half(description, 0)?;
    if of_the_shell(path) && attributes & 0x1e00 == 0 {
        attributes |= 0x800;
    }
    let packs = module.len() >= LARGE && !FIRST.iter().any(|first| path.ends_with(first));
    let packed = packs.then(|| {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        out.write_all(module).and_then(|()| out.finish()).expect("memory takes what it is given")
    });
    let kept = packed.as_deref().unwrap_or(module);
    let mut file = vec![0; HEADER];
    let mut set = |at: usize, bytes: &[u8]| file[at..at + bytes.len()].copy_from_slice(bytes);
    set(0, b"~PSP");
    set(4, &attributes.to_le_bytes());
    set(6, &[u8::from(packs)]);
    // The version, and the name with its nought.
    set(8, description.get(2..4)?);
    set(0xa, description.get(4..4 + 28)?);
    set(0x26, &[1, loaded.len() as u8]);
    set(0x28, &(module.len() as u32).to_le_bytes());
    set(0x2c, &((HEADER + kept.len()) as u32).to_le_bytes());
    set(0x30, &word(module, 0x18)?.to_le_bytes());
    set(0x34, &described.to_le_bytes());
    set(0x38, &loaded.last()?[5].saturating_sub(loaded.last()?[4]).to_le_bytes());
    for (n, segment) in loaded.iter().enumerate() {
        set(0x3c + 2 * n, &(segment[7] as u16).to_le_bytes());
        set(0x44 + 4 * n, &segment[2].to_le_bytes());
        set(0x54 + 4 * n, &segment[5].to_le_bytes());
    }
    // How it is encrypted: as a module of the kernel's, of the shell's or of a user's.
    set(
        0x7c,
        &[if attributes & 0x1000 != 0 {
            2
        } else if attributes & 0x800 != 0 {
            3
        } else {
            4
        }],
    );
    file.extend_from_slice(kept);
    Some(file)
}

/// Instructions that move a file over its header: `a0` is the file, `a1` the kernel's record of the
/// module, which is told that the module is decrypted.
const TAKE_OFF: [u32; 11] = [
    0x8c83_002c,                                           // lw    v1,0x2c(a0)
    0x2408_0001,                                           // li    t0,1
    0xaca8_0000 | DECRYPTED,                               // sw    t0,DECRYPTED(a1)
    0x2482_0000 | HEADER as u32,                           // addiu v0,a0,HEADER
    0x2463_0000 | (HEADER as u32).wrapping_neg() & 0xffff, // addiu v1,v1,-HEADER
    0x8c49_0000,                                           // lw    t1,0(v0)
    0x2442_0004,                                           // addiu v0,v0,4
    0xac89_0000,                                           // sw    t1,0(a0)
    0x2463_fffc,                                           // addiu v1,v1,-4
    0x1c60_fffb,                                           // bgtz  v1,the lw before
    0x2484_0004,                                           // addiu a0,a0,4
];

/// Where a later revision's kernel loader decrypts a module, and where a module that was plain joins
/// the ones that were not, in words.
fn decrypts(code: &[u32]) -> Option<(usize, usize)> {
    // addiu sp,sp,-32; sw s2,8(sp); move s2,a2; and lw v1,8(a1): what the module is loaded for.
    let at = (0..code.len().saturating_sub(24))
        .find(|&at| code[at..at + 3] == [0x27bd_ffe0, 0xafb2_0008, 0x00c0_9021] && code[at + 3..at + 12].contains(&0x8ca3_0008))?;
    // sw zero,DECRYPTED(s1); lhu v1,90(s1)
    let after = code.windows(2).position(|two| *two == [0xae20_0000 | DECRYPTED, 0x9623_005a])? + 1;
    Some((at, after))
}

/// The place in a kernel loader's module of the routine [`unwrap_files`] changes, by the module's own
/// addresses. It is known by its instructions, so a loader made anew has to keep it.
pub fn decrypting_routine(loader: &[u8]) -> Option<u32> {
    let headers = word(loader, 0x1c)? as usize;
    let (segment, address) = (word(loader, headers + 4)?, word(loader, headers + 8)?);
    let (at, _) = decrypts(&words(loader))?;
    (4 * at as u32).checked_sub(segment).map(|offset| address + offset)
}

/// Has a later revision's kernel loader take the header off a file where it decrypted it. What it
/// does after that is left: a compressed module is decompressed there.
pub fn unwrap_files(loader: &mut [u8]) -> Result<(), String> {
    /// The routine's frame, and what the rest of it has in these: the file, the record, where the
    /// module's size is told, and how it was encrypted.
    const FRAME: [u32; 11] = [
        0x27bd_ffe0, // addiu sp,sp,-32
        0xafb2_0008, // sw    s2,8(sp)
        0x00c0_9021, // move  s2,a2
        0xafb1_0004, // sw    s1,4(sp)
        0xafb0_0000, // sw    s0,0(sp)
        0xafbf_0014, // sw    ra,20(sp)
        0xafb4_0010, // sw    s4,16(sp)
        0xafb3_000c, // sw    s3,12(sp)
        0x00a0_8821, // move  s1,a1
        0x0080_8021, // move  s0,a0
        0x2414_0001, // li    s4,1
    ];
    let unknown = || "the kernel's loader decrypts in a way that is not known".to_owned();
    let mut code = words(loader);
    let (at, after) = decrypts(&code).ok_or_else(unknown)?;
    let taken = at + FRAME.len();
    let gone = taken + TAKE_OFF.len();
    let way = i16::try_from(after as isize - (gone + 1) as isize).map_err(|_| unknown())?;
    code[at..taken].copy_from_slice(&FRAME);
    code[taken..gone].copy_from_slice(&TAKE_OFF);
    // b after; nop
    code[gone..gone + 2].copy_from_slice(&[0x1000_0000 | u32::from(way.cast_unsigned()), 0]);
    put(loader, &code);
    Ok(())
}

/// Has a later revision's start-up program take what is here: a module as the kernel's loader does,
/// the table of modules, which has no header, as it is, and the table's signature as good.
pub fn start_plain(stage: &mut [u8]) -> Result<(), String> {
    let mut code = words(stage);
    let find = |what: &str, is: &dyn Fn(usize) -> bool| {
        (0..code.len().saturating_sub(16)).find(|&at| is(at)).ok_or_else(|| format!("the start-up program has no routine that {what}"))
    };
    // addiu sp,sp,-32; ...; lui v1,"~P"
    let table = find("decrypts its table", &|at| code[at] == 0x27bd_ffe0 && code[at + 2] == 0x3c03_5053)?;
    // addiu sp,sp,-32; sw s3,12(sp); move s3,a1; ...; lw a2,DECRYPTED(a0)
    let module = find("decrypts a module", &|at| {
        code[at..at + 3] == [0x27bd_ffe0, 0xafb3_000c, 0x00a0_9821] && code[at + 8] == 0x8c86_0000 | DECRYPTED
    })?;
    // The frame is made, and sltiu r,r,353: a table is as long as its signature at least.
    let signature = find("checks its table", &|at| {
        code[at] >> 16 == 0x27bd && code[at] & 0x8000 != 0 && code[at + 1..at + 16].iter().any(|word| word & 0xfc00_ffff == 0x2c00_0161)
    })?;
    // move v0,a1: the size it was asked with.
    code[table..table + 2].copy_from_slice(&[RETURN, 0x00a0_1021]);
    // Here the record is what it is given, which has the file.
    code[module..module + 3].copy_from_slice(&[
        0x0080_2821, // move a1,a0
        0x8c84_001c, // lw   a0,28(a0)
        0,
    ]);
    code[module + 3..module + 14].copy_from_slice(&TAKE_OFF);
    code[module + 14..module + 16].copy_from_slice(&RETURN_NOUGHT);
    code[signature..signature + 2].copy_from_slice(&RETURN_NOUGHT);
    put(stage, &code);
    Ok(())
}

/// The text of the version that is in the clear, and how the files start that have it encrypted.
const VERSION: &str = "vsh/etc/version.txt";
const VERSION_KEPT: &str = "vsh/etc/index";
/// The number of the kernel's function that decrypts one: a buffer, its size, where to put the
/// text's size.
const TELLS_VERSION: u32 = 0x9dc1_4891;
/// `sw a1,0(a2)`; `jr ra`; `move v0,zero`: the text is there already, all of what was read.
const IS_TEXT: [u32; 3] = [0xacc5_0000, RETURN, 0x0000_1021];

/// Puts the text of the version where its encrypted file is, and has the function that decrypts it
/// take the text as it is.
pub fn tell_version(files: &mut [(usize, String, Vec<u8>)]) {
    let Some(text) = files.iter().find(|file| file.1 == VERSION).map(|file| file.2.clone()) else { return };
    for (_, path, bytes) in files {
        if path.starts_with(VERSION_KEPT) {
            bytes.clone_from(&text);
        } else if path.starts_with("kd/mesg_led") {
            if let Some(code) = offered(bytes, TELLS_VERSION).and_then(|at| bytes.get_mut(at..at + 4 * IS_TEXT.len())) {
                put(code, &IS_TEXT);
            }
        }
    }
}

/// Where in a module's file the function is that it offers under a number.
fn offered(module: &[u8], number: u32) -> Option<usize> {
    let headers = word(module, 0x1c)? as usize;
    let segment = word(module, headers + 4)? as usize;
    let described = (word(module, headers + 12)? & 0x7fff_ffff) as usize;
    let (mut at, end) = (word(module, described + 0x24)? as usize, word(module, described + 0x28)? as usize);
    while at < end {
        // A library: the words of this entry, the variables and functions in it, and its table, which has
        // all the numbers and then all the addresses.
        let sizes = word(module, segment + at + 8)?;
        let (words, variables, functions) = (sizes & 0xff, sizes >> 8 & 0xff, sizes >> 16);
        let table = segment + word(module, segment + at + 12)? as usize;
        for n in 0..functions {
            if word(module, table + 4 * n as usize)? == number {
                return Some(segment + word(module, table + 4 * (functions + variables + n) as usize)? as usize);
            }
        }
        at += 4 * words.max(4) as usize;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::psp::allegrex::Allegrex;

    struct Memory(Vec<u8>);

    impl crate::psp::allegrex::Bus for Memory {
        fn load(&mut self, at: u32, size: u32) -> u32 {
            (0..size).map(|n| u32::from(self.0[(at + n) as usize]) << (8 * n)).sum()
        }
        fn store(&mut self, at: u32, size: u32, value: u32) {
            for n in 0..size {
                self.0[(at + n) as usize] = (value >> (8 * n)) as u8;
            }
        }
        fn line(&self) -> bool {
            false
        }
    }

    /// A module of one segment, described at its start.
    fn module(attributes: u16, kernel: bool) -> Vec<u8> {
        let mut module = vec![0; 0x60];
        module[..4].copy_from_slice(b"\x7fELF");
        module[0x1c] = 0x34;
        module[0x2c] = 1;
        let described = 0x60 | u32::from(kernel) << 31;
        for (k, field) in [1, 0x60, 0, described, 0x40, 0x50, 5, 0x40].into_iter().enumerate() {
            module[0x34 + 4 * k..0x38 + 4 * k].copy_from_slice(&u32::to_le_bytes(field));
        }
        module.extend(attributes.to_le_bytes());
        module.extend([2, 1]);
        module.extend(*b"example");
        module.resize(0xa0, 0);
        module
    }

    #[test]
    fn a_header_says_what_the_module_is() {
        let file = wrapped("kd/a.prx", &module(0x1007, true)).unwrap();
        assert_eq!(file[..0x11], *b"~PSP\x07\x10\0\0\x02\x01example");
        assert_eq!(file[0x27], 1);
        assert_eq!([0x28, 0x2c, 0x34, 0x38, 0x54].map(|at| word(&file, at).unwrap()), [0xa0, 0x1f0, 0x8000_0060, 0x10, 0x50]);
        assert_eq!(file[HEADER..], module(0x1007, true));
        assert_eq!(half(&wrapped("vsh/module/a.prx", &module(0, false)).unwrap(), 4), Some(0x800));
        assert_eq!(wrapped("kd/a.bin", b"a table"), None);
    }

    #[test]
    fn the_version_is_told_in_the_clear() {
        let mut led = module(0x1007, true);
        // One library with one function, at the segment's start: its entry, then its table.
        led.resize(0x100, 0);
        put(&mut led[0x60 + 0x24..], &[0x60, 0x70]);
        put(&mut led[0x60 + 0x60..], &[0, 0, 0x0001_0004, 0x70, TELLS_VERSION, 0x80]);
        let mut files = vec![
            (0, "kd/mesg_led_01g.prx".to_owned(), led),
            (0, "vsh/etc/index_01g.dat".to_owned(), vec![1; 40]),
            (0, VERSION.to_owned(), b"release:1.00:".to_vec()),
        ];
        tell_version(&mut files);
        assert_eq!(files[1].2, b"release:1.00:");
        assert_eq!(words(&files[0].2[0xe0..0xec]), IS_TEXT);
    }

    #[test]
    fn a_large_module_is_compressed() {
        let mut large = module(6, false);
        large.resize(LARGE, 7);
        let file = wrapped("kd/a.prx", &large).unwrap();
        assert_eq!((file[6], word(&file, 0x28), word(&file, 0x2c)), (1, Some(LARGE as u32), Some(file.len() as u32)));
        let mut back = Vec::new();
        std::io::Read::read_to_end(&mut flate2::read::GzDecoder::new(&file[HEADER..]), &mut back).unwrap();
        assert_eq!(back, large);
        assert_eq!(wrapped("kd/loadcore.prx", &large).unwrap()[HEADER..], large);
    }

    #[test]
    fn the_routine_is_told_by_the_modules_addresses() {
        let mut loader = module(0x1007, true);
        loader.resize(0x100, 0);
        assert_eq!(decrypting_routine(&loader), None);
        put(&mut loader[0xa0..], &[0x27bd_ffe0, 0xafb2_0008, 0x00c0_9021, 0x8ca3_0008]);
        loader.resize(0x200, 0);
        put(&mut loader[0x1f0..], &[0xae20_0048, 0x9623_005a]);
        assert_eq!(decrypting_routine(&loader), Some(0x40));
    }

    #[test]
    fn the_header_comes_off_in_place() {
        let plain = module(6, false);
        // The loader's routine, and the end of it that takes what was decrypted.
        let mut loader = vec![0x27bd_ffe0, 0xafb2_0008, 0x00c0_9021, 0x8ca3_0008];
        loader.resize(40, 0);
        loader.extend([0xae20_0048, 0x9623_005a]);
        let mut memory = Memory(vec![0; 0x1000]);
        put(&mut memory.0, &loader);
        unwrap_files(&mut memory.0[..4 * loader.len()]).unwrap();
        let file = wrapped("kd/a.prx", &plain).unwrap();
        memory.0[0x400..0x400 + file.len()].copy_from_slice(&file);
        let mut core = Allegrex::new(0);
        core.r[4..7].copy_from_slice(&[0x400, 0x900, 0xa00]);
        core.r[29] = 0xf00;
        while core.pc != 4 * 41 && core.steps < 1000 {
            core.step(&mut memory);
        }
        assert_eq!((core.pc, &core.r[16..19], core.r[29]), (4 * 41, &[0x400, 0x900, 0xa00][..], 0xee0));
        assert_eq!(memory.0[0x400..0x400 + plain.len()], plain);
        assert_eq!(word(&memory.0, 0x900 + DECRYPTED as usize), Some(1));
    }
}
