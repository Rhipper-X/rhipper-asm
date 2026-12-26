//! The port's command line: what its arguments ask of the run.

use std::path::PathBuf;

/// How the run meets this machine, by the port's arguments.
pub(crate) struct Arguments {
    pub frames: Option<u64>,
    pub frame_dir: Option<PathBuf>,
    pub disc: Option<PathBuf>,
    pub files: Option<PathBuf>,
    pub headless: bool,
    pub windowed: bool,
    pub stats: bool,
    /// Compile the programs the run finds loaded as it goes, which a run with a window does.
    pub live: bool,
    /// The buttons a headless run holds from a frame on: `<frame>:<buttons>`.
    pub pads: Vec<String>,
    /// Where a headless run writes its sound.
    pub wav: Option<PathBuf>,
    /// Where the run writes the entries of the functions it called that it had no lift of.
    pub entries: Option<PathBuf>,
}

const USAGE: &str = "\
The port of a console's program. It opens over the whole screen: F11 or Alt+Enter make it a window,
F9 changes what is shown over the picture. An exported one takes the disc's data from its own folder.

  --disc <PATH>       The disc in the drive: an ISO image, or the directory of its files
  --files <DIR>       The directory of the console's other devices' files (the memory cards')
  --windowed          Open as a window, not over the whole screen
  --headless          Show no window
  --frames <N>        Stop after this many frames (headless)
  --frame-dir <DIR>   Write each frame there as a PNG (headless)
  --pad <F>:<BUTTONS> Hold these buttons from frame F on (headless): `300:start`, `360:none`
  --wav <FILE>        Write the run's sound there (headless)
  --entries <FILE>    Write the entries of the functions the run called and had no lift of, and
                      the code it loaded at run time to the directory <FILE stem>-loaded beside it
  --live              Compile the code the program loads as it runs, as a run with a window does
                      when it has --entries (headless)
  --stats             Say how many instructions ran, how fast and where, as the run ends";

/// The run's options from the port's arguments, the program's name first.
pub(crate) fn arguments(args: &[String]) -> anyhow::Result<Arguments> {
    let mut out = Arguments {
        frames: None,
        frame_dir: None,
        disc: None,
        files: None,
        headless: false,
        windowed: false,
        stats: false,
        live: false,
        pads: Vec::new(),
        wav: None,
        entries: None,
    };
    let mut args = args.iter().skip(1);
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or_else(|| anyhow::anyhow!("{arg} takes a value\n\n{USAGE}"));
        match arg.as_str() {
            "--frames" => out.frames = Some(value()?.parse()?),
            "--frame-dir" => out.frame_dir = Some(value()?.into()),
            "--disc" => out.disc = Some(value()?.into()),
            "--files" => out.files = Some(value()?.into()),
            "--pad" => out.pads.push(value()?.clone()),
            "--wav" => out.wav = Some(value()?.into()),
            "--entries" => out.entries = Some(value()?.into()),
            "--headless" => out.headless = true,
            "--windowed" => out.windowed = true,
            "--stats" => out.stats = true,
            "--live" => out.live = true,
            _ => anyhow::bail!("{arg}: no such option\n\n{USAGE}"),
        }
    }
    out.headless |= out.frames.is_some() || out.frame_dir.is_some();
    Ok(out)
}

impl Arguments {
    /// Takes what an exported port has in its folder where the arguments name nothing else.
    pub(crate) fn beside(&mut self, folder: &std::path::Path) {
        let data = folder.join(ra_asm_lift::port::DATA);
        if !data.is_dir() {
            return;
        }
        let map = data.join(ra_asm_platform::extract::MAP);
        if self.disc.is_none() && map.is_file() {
            self.disc = Some(map);
        }
        // Where nothing can be written the run does without.
        let cache = folder.join(ra_asm_lift::port::CACHE);
        if self.entries.is_none() && std::fs::create_dir_all(&cache).is_ok() {
            self.entries = Some(cache.join("run.txt"));
        }
    }
}
