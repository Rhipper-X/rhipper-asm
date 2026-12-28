//! Builds a PlayStation 2 boot ROM into a program of this machine:
//! `ps2_build ROM FOLDER NAME [FRAMES]`. The ROM is run for that many frames, to have its programs
//! where the console has them. `PS2_DISC` is the image of a disc whose programs are built in as well,
//! and `PS2_PRESS` holds buttons on the pad: `frame:buttons`, in hexadecimal.

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use ra_asm_port::ee::whole;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [rom, out, name, ..] = &args[..] else { anyhow::bail!("ps2_build ROM FOLDER NAME [FRAMES]") };
    let frames = args.get(3).and_then(|n| n.parse().ok()).unwrap_or(1700);
    let press = whole::presses(&std::env::var("PS2_PRESS").unwrap_or_default());
    // The run's library is where cargo puts it: beside the examples' folder.
    let exe = std::env::current_exe()?;
    let library = std::env::var_os("RA_PORT_LIBRARY").map_or_else(|| exe.with_file_name("..").clone(), Into::into);
    let rom = std::fs::read(rom)?;
    let disc = std::env::var_os("PS2_DISC").map(std::path::PathBuf::from);
    whole::build(&whole::Source { rom: &rom, disc: disc.as_deref(), frames, press: &press }, out.as_ref(), name, &library)
}

#[cfg(not(windows))]
fn main() {
    eprintln!("the executables are for Windows only");
}
