//! Shaders made before a console runs. A program for the console carries the vertices' and the
//! pixels' programs it will give the chip, each in a small file of its own inside it: some as
//! they are, some packed with deflate inside a file of resources. This finds them in a file's
//! bytes and makes the shader of each, into the folder a run reads its shaders from, so the run
//! finds them made.
//!
//! A shader is named by the shape of its program ([`super::shade`], [`super::place`]), so what
//! is made here is what a run would make of the same program, and no more is kept than once.

use std::collections::BTreeSet;
use std::io::Read as _;
use std::path::Path;

use super::{draw, place, shade};

/// How the making of shaders went: how many were made of vertices' programs and of pixels', how
/// many were there already, and how many programs no shader could be made of.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Made {
    pub vertex: usize,
    pub pixel: usize,
    pub kept: usize,
    pub failed: usize,
}

impl std::ops::AddAssign for Made {
    fn add_assign(&mut self, other: Self) {
        self.vertex += other.vertex;
        self.pixel += other.pixel;
        self.kept += other.kept;
        self.failed += other.failed;
    }
}

/// The kinds of program a file says it is, as the compiler that made it numbers them.
const VERTEX: u32 = 0x1b5b;
const PIXEL: u32 = 0x1b5c;
/// The one revision of these files.
const REVISION: u32 = 6;
/// The most a packed part of a file is opened to.
const MOST: u64 = 64 << 20;

/// A program found: its name as a shader, and the text of that shader.
struct Found {
    name: String,
    is_pixel: bool,
    text: Result<String, String>,
}

fn word(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(*bytes.get(at..at + 4)?.first_chunk()?))
}

/// The programs in some bytes, each once.
fn programs(bytes: &[u8], seen: &mut BTreeSet<String>, found: &mut Vec<Found>) {
    for at in 0..bytes.len().saturating_sub(32) {
        // The kind and the revision: two zero bytes are looked for first, which most places
        // do not have.
        if bytes[at] != 0 || bytes[at + 1] != 0 || word(bytes, at + 4) != Some(REVISION) {
            continue;
        }
        let kind = word(bytes, at).unwrap_or(0);
        if kind != VERTEX && kind != PIXEL {
            continue;
        }
        let field = |n: usize| word(bytes, at + 8 + 4 * n).unwrap_or(u32::MAX) as usize;
        let (total, about, size, code) = (field(0), field(3), field(4), field(5));
        let Some(file) = bytes.get(at..at.saturating_add(total)) else { continue };
        let (Some(code), Some(about)) = (file.get(code..code.saturating_add(size)), file.get(about..about.saturating_add(24))) else {
            continue;
        };
        if code.is_empty() || code.len() % 16 != 0 {
            continue;
        }
        let (name, text) = if kind == PIXEL {
            // The chip is given a pixel's program with the halves of each word the other way.
            let (steps, unread) = draw::steps_of(|from| word(code, from as usize).map(|word| word.rotate_left(16)));
            let half = about[19] != 0;
            let text = unread.map_or_else(|| shade::pixel(&steps, half), Err);
            (shade::name("p", shade::shape(&steps, half)), text)
        } else {
            let (held, start) = place::held(code, word(about, 4).unwrap_or(0) as usize);
            let plan = place::read(&held, start);
            (shade::name("v", plan.shape), Ok(place::write(&plan)))
        };
        if seen.insert(name.clone()) {
            found.push(Found { name, is_pixel: kind == PIXEL, text });
        }
    }
}

/// Makes the shaders of the programs in a file's bytes, into a folder.
pub fn ahead(bytes: &[u8], folder: &Path) -> std::io::Result<Made> {
    let (mut seen, mut found) = (BTreeSet::new(), Vec::new());
    programs(bytes, &mut seen, &mut found);
    // What is packed inside: every place that starts as deflate does is tried, and the bytes
    // that open are read the same way.
    let mut at = 0;
    while at + 2 <= bytes.len() {
        let starts = bytes[at] == 0x78 && matches!(bytes[at + 1], 0x01 | 0x5e | 0x9c | 0xda);
        if starts {
            let mut opened = Vec::new();
            let mut reader = flate2::read::ZlibDecoder::new(&bytes[at..]).take(MOST);
            if reader.read_to_end(&mut opened).is_ok() && opened.len() >= 32 {
                programs(&opened, &mut seen, &mut found);
                at += (reader.into_inner().total_in() as usize).max(1);
                continue;
            }
        }
        at += 1;
    }
    let mut made = Made::default();
    if found.is_empty() {
        return Ok(made);
    }
    std::fs::create_dir_all(folder)?;
    for program in found {
        let file = folder.join(&program.name);
        if file.exists() {
            made.kept += 1;
            continue;
        }
        match program.text.and_then(|text| shade::compile(&text)) {
            Ok(words) => {
                std::fs::write(file, words.iter().flat_map(|word| word.to_le_bytes()).collect::<Vec<u8>>())?;
                if program.is_pixel {
                    made.pixel += 1;
                } else {
                    made.vertex += 1;
                }
            }
            Err(_) => made.failed += 1,
        }
    }
    Ok(made)
}
