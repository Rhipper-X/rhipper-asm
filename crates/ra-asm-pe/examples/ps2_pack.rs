//! The program packed inside a program of the PlayStation 2's boot ROM:
//! `ps2_pack out PROGRAM RAW` writes what it expands to, `ps2_pack in PROGRAM RAW OUT` the program
//! with another in its place, which must pack into the same room.

use anyhow::{Context, Result, bail, ensure};
use ra_asm_pe::Image;
use ra_asm_pe::ps2_pack::{compress, expand};

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (program, raw) = (args.get(1).context("a program")?, args.get(2).context("a raw file")?);
    let mut file = std::fs::read(program)?;
    let image = Image::parse(file.clone())?;
    let data = image.sections.iter().find(|s| s.name == ".data").context("no .data")?;
    let start = data.raw_offset as usize;
    let (inside, used) = expand(&file[start..start + data.raw_size as usize])?;
    println!("{program}: {used:#x} bytes at {start:#x} expand to {:#x}", inside.len());
    match args[0] {
        "out" => std::fs::write(raw, inside)?,
        "in" => {
            let packed = compress(&std::fs::read(raw)?);
            println!("{raw}: packs into {:#x}", packed.len());
            ensure!(packed.len() <= used, "{:#x} bytes too many", packed.len() - used);
            file[start..start + used].fill(0);
            file[start..start + packed.len()].copy_from_slice(&packed);
            std::fs::write(args.get(3).context("an output")?, file)?;
        }
        other => bail!("{other} is neither `out` nor `in`"),
    }
    Ok(())
}
