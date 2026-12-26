//! Lists the files of a PlayStation 2 boot ROM, and with a folder writes each there:
//! `ps2_files ROM [FOLDER]`. The files put back give the ROM again, which it checks.

use ra_asm_pe::Image;
use ra_asm_pe::ps2_rom::{Kind, Ps2Rom};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let bytes = std::fs::read(args.next().expect("a ROM"))?;
    let folder = args.next();
    let mut rom = Ps2Rom::parse(bytes.clone())?;
    for (n, file) in rom.files.clone().iter().enumerate() {
        let of = rom.read(file).to_vec();
        let what = match file.kind {
            Kind::Plain => String::new(),
            _ => match Image::parse(of.clone()) {
                Ok(image) => {
                    format!("{} at {:#x}, {} bytes mapped", image.platform().unwrap_or("?"), image.image_base(), image.size_of_image())
                }
                Err(error) => format!("does not load: {error:#}"),
            },
        };
        println!("{:#09x} {:#8x} of {:#8x}  {:10} {what}", file.offset, file.size, rom.room(n), file.name);
        if let Some(folder) = &folder
            && file.name != "-"
        {
            std::fs::create_dir_all(folder)?;
            std::fs::write(std::path::Path::new(folder).join(&file.name), &of)?;
        }
        rom.replace(n, &of)?;
    }
    anyhow::ensure!(rom.bytes() == bytes, "the files put back are another ROM");
    println!("{} files, put back the same", rom.files.len());
    Ok(())
}
