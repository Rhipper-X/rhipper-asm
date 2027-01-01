//! The toolchain as one call: assembly sources in, the file a console loads out.
//!
//! [`build`] takes each source through the assembler (`ra-asm-as`) to a relocatable ELF object,
//! the objects through the linker (`ra-asm-link`) by the console's layout to an image, and the
//! image through the console's packager (`ra-asm-pack`):
//!
//! - [`Target::N64`]: a `.z64` ROM, the program a flat image at offset `0x1000` for boot code
//!   that copies it to `0x80000400` and enters it there. The boot code is the caller's bytes; none
//!   is made here. Under a Nintendo CIC's boot code the packager writes the header's two
//!   checksums; under any other they stay zero, since nothing checks them.
//! - [`Target::Dreamcast`]: a `1ST_READ.BIN`, plain or scrambled, the program a flat image the
//!   boot ROM loads to `0x8c010000` and enters there. The disc's boot sector is not made.
//!
//! A program starts at `_start`, which the source marks `.global` and puts first: in a section
//! named `.start`, which the layouts place ahead of `.text`. Both consoles enter a program at its
//! first byte, and the packagers refuse one whose entry is elsewhere.
//!
//! Nothing here signs or encrypts: the files are those of an unsigned program of the caller's own.
//! There is no archive of library objects yet and no C: the sources are assembly text alone.

use anyhow::{Context, Result};
use ra_asm_as::{Cpu, assemble_source};
use ra_asm_link::{Image, Layout, Linker};
pub use ra_asm_pack::dreamcast::Form;
use ra_asm_pack::{Linked, Segment, dreamcast, n64};

/// One source file: the name errors and the link map call it by, and its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source<'a> {
    pub name: &'a str,
    pub text: &'a str,
}

/// The console to build for, and what its file needs beside the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target<'a> {
    /// The Nintendo 64: the ROM header's title, at most 20 bytes, and the boot code, the bytes
    /// of the ROM from `0x40` up to `0x1000` at the most.
    N64 { title: &'a str, boot_code: &'a [u8] },
    /// The Dreamcast, with the form of the boot program.
    Dreamcast { form: Form },
}

impl Target<'_> {
    /// The console's name: `n64` or `dreamcast`.
    pub fn name(&self) -> &'static str {
        match self {
            Target::N64 { .. } => "n64",
            Target::Dreamcast { .. } => "dreamcast",
        }
    }

    /// The processor the sources are assembled for.
    pub fn cpu(&self) -> Cpu {
        match self {
            Target::N64 { .. } => Cpu::N64,
            Target::Dreamcast { .. } => Cpu::DREAMCAST,
        }
    }

    /// Where the console's memory is and what goes where in it.
    pub fn layout(&self) -> Layout {
        match self {
            Target::N64 { .. } => Layout::n64(),
            Target::Dreamcast { .. } => Layout::dreamcast(),
        }
    }
}

/// What a build leaves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Built {
    /// The packaged file: the `.z64` ROM, or the `1ST_READ.BIN`.
    pub file: Vec<u8>,
    /// The linked program the file was made of: its segments, its symbols and the link map.
    pub image: Image,
}

/// Assembles one source to a relocatable ELF object.
pub fn assemble(cpu: Cpu, source: &Source<'_>) -> Result<Vec<u8>> {
    let object = assemble_source(cpu, source.text).map_err(|error| anyhow::anyhow!("{}: {error}", source.name))?;
    object.to_elf().with_context(|| format!("{}: the object does not fit an ELF file", source.name))
}

/// Links objects (relocatable ELF files, or archives of them) by the target's layout.
pub fn link(target: &Target<'_>, objects: &[(&str, Vec<u8>)]) -> Result<Image> {
    let layout = target.layout();
    let mut linker = Linker::new(&layout);
    for (name, object) in objects {
        linker.add(name, object)?;
    }
    Ok(linker.link()?)
}

/// The linked program as the packagers take it: each segment at its address, zeroed storage as
/// the zeroed memory that follows the bytes before it.
pub fn linked(image: &Image) -> Linked {
    let segments = image
        .segments
        .iter()
        .map(|segment| Segment {
            address: segment.address.into(),
            bytes: segment.bytes.clone(),
            bss: if segment.zeroed() { segment.size.into() } else { 0 },
            write: segment.write,
            execute: segment.execute,
        })
        .collect();
    Linked { entry: image.entry.into(), segments }
}

/// Packages a linked program as the target's file.
pub fn package(target: &Target<'_>, image: &Image) -> Result<Vec<u8>> {
    let linked = linked(image);
    match *target {
        Target::N64 { title, boot_code } => {
            let header = n64::Header::new(title, image.entry)?;
            n64::pack(&n64::Rom::flat(header, boot_code.to_vec(), &linked)?)
        }
        Target::Dreamcast { form } => dreamcast::pack(&linked, form),
    }
}

/// Builds `sources` for `target`: each assembled, all linked in their order, the image packaged.
///
/// # Errors
/// With the source's name and line for a line that does not assemble, the linker's error for
/// names undefined or defined twice or a program that does not fit, and the packager's for a
/// program its file cannot hold.
pub fn build(target: &Target<'_>, sources: &[Source<'_>]) -> Result<Built> {
    let cpu = target.cpu();
    let mut objects = Vec::with_capacity(sources.len());
    for source in sources {
        objects.push((source.name, assemble(cpu, source)?));
    }
    let image = link(target, &objects).with_context(|| format!("linking for the {}", target.name()))?;
    let file = package(target, &image).with_context(|| format!("packaging for the {}", target.name()))?;
    Ok(Built { file, image })
}
