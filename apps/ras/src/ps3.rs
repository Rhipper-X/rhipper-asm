//! `ras info` of a `PlayStation 3`'s update package: what it holds, down to the files that are
//! sealed. A sealed file's body is encrypted, and it is listed as what its header says it is.
//! `ras unpack` writes the package as a folder, its sealed system packages opened with the keys
//! in a folder of their owner's: no key is part of this program, its tests or its fixtures.

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, ensure};
use ra_asm_format::ps3::sealed::{self, Key};
use ra_asm_format::ps3::{self, Package};
use serde_json::{Value, json};

/// The bytes of the update package at `path`, if it is one.
pub(crate) fn package(path: &Path) -> Option<Vec<u8>> {
    let mut start = [0; 8];
    std::fs::File::open(path).ok()?.read_exact(&mut start).ok()?;
    (&start == ps3::MAGIC).then(|| std::fs::read(path).ok())?
}

/// One line's worth of a file: its name, its size, and whether it is sealed, an archive or plain.
struct Row<'a> {
    name: String,
    bytes: &'a [u8],
    inside: Option<Vec<Row<'a>>>,
}

impl<'a> Row<'a> {
    fn of(name: String, bytes: &'a [u8]) -> Self {
        let inside = ps3::archive(bytes).map(|files| files.into_iter().map(|(name, bytes)| Row::of(name, bytes)).collect());
        Self { name, bytes, inside }
    }

    fn state(&self) -> String {
        match (ps3::seal(self.bytes), &self.inside) {
            (Some(seal), _) => format!("sealed, {}", seal.name()),
            (None, Some(files)) => format!("archive of {} files", files.len()),
            (None, None) => "plain".to_owned(),
        }
    }

    fn json(&self) -> Value {
        json!({
            "name": self.name,
            "size": self.bytes.len(),
            "sealed": ps3::seal(self.bytes).map(ps3::Seal::name),
            "files": self.inside.as_ref().map(|files| files.iter().map(Row::json).collect::<Vec<_>>()),
        })
    }

    fn print(&self, depth: usize) {
        println!(
            "{:indent$}{:<width$} {:>10}  {}",
            "",
            self.name,
            self.bytes.len(),
            self.state(),
            indent = depth * 2,
            width = 44 - depth * 2
        );
        for file in self.inside.iter().flatten() {
            file.print(depth + 1);
        }
    }

    /// The files under this one that are sealed and those that are not, each with their bytes.
    fn count(&self, sealed: &mut (usize, usize), plain: &mut (usize, usize)) {
        match &self.inside {
            Some(files) => files.iter().for_each(|file| file.count(sealed, plain)),
            None => {
                let to = if ps3::seal(self.bytes).is_some() { sealed } else { plain };
                *to = (to.0 + 1, to.1 + self.bytes.len());
            }
        }
    }
}

/// The owner's keys of a kind of sealed file, from their folder: each `KIND-key-NAME` of 32 bytes
/// that has a `KIND-iv-NAME` of 16 beside it. Nothing else of the folder is read.
pub(crate) fn keys(folder: &Path, kind: &str) -> Result<Vec<Key>> {
    let start = format!("{kind}-key-");
    let mut all = Vec::new();
    for entry in std::fs::read_dir(folder).with_context(|| format!("the keys' folder {}", folder.display()))? {
        let name = entry?.file_name().to_string_lossy().into_owned();
        let Some(which) = name.strip_prefix(&start) else { continue };
        let (Ok(key), Ok(iv)) = (std::fs::read(folder.join(&name)), std::fs::read(folder.join(format!("{kind}-iv-{which}")))) else {
            continue;
        };
        if let (Ok(key), Ok(start)) = (key.try_into(), iv.try_into()) {
            all.push(Key { name: name.clone(), key, start });
        }
    }
    all.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(all)
}

/// The owner's keys, by the kind of file each opens.
type Keys = std::collections::HashMap<&'static str, Vec<Key>>;
/// The kinds of keys an unpacking uses: of the system packages, and of each owner of a program.
const KINDS: [&str; 7] = ["pkg", "lv0", "lv1", "lv2", "app", "iso", "ldr"];

/// What an unpacking wrote.
#[derive(Default)]
struct Written {
    files: usize,
    bytes: usize,
    /// The sealed system packages it opened.
    opened: usize,
    /// The sealed programs it wrote as the ELF files they were made from.
    programs: usize,
    /// The sealed programs it could not open, each with why.
    kept: Vec<String>,
    /// The files it wrote that are still sealed, by their kind.
    sealed: std::collections::BTreeMap<&'static str, usize>,
}

/// Writes a file of the package under `out`, and in its place what it holds if it is an archive or
/// a sealed system package. A name that would leave the folder is refused.
fn put(out: &Path, name: &str, bytes: &[u8], keys: &Keys, written: &mut Written) -> Result<()> {
    let inside = Path::new(name).components().all(|part| matches!(part, std::path::Component::Normal(_) | std::path::Component::CurDir));
    ensure!(inside && !name.is_empty(), "a file named {name:?} in the package");
    if let Some(files) = ps3::archive(bytes) {
        return files.iter().try_for_each(|(name, bytes)| put(out, name, bytes, keys, written));
    }
    if ps3::seal(bytes) == Some(ps3::Seal::Package) {
        let (sections, _) =
            sealed::open(bytes, keys.get("pkg").map_or(&[], Vec::as_slice)).with_context(|| format!("the sealed package {name}"))?;
        written.opened += 1;
        for (n, section) in sections.iter().enumerate() {
            // A package's own headers are its first sections; an archive among them is its files.
            if let Some(files) = ps3::archive(section) {
                files.iter().try_for_each(|(name, bytes)| put(out, name, bytes, keys, written))?;
            } else if let Some(files) = ps3::core_system(section) {
                files.iter().try_for_each(|(name, bytes)| put(out, &format!("core_os/{name}"), bytes, keys, written))?;
            } else {
                put(out, &format!("packages/{name}.{n}"), section, keys, written)?;
            }
        }
        return Ok(());
    }
    // A sealed program is written as the ELF file it was made from, if its owner has its key.
    let mut plain = None;
    if ps3::seal(bytes) == Some(ps3::Seal::Program) {
        let with = sealed::owner(bytes).ok().and_then(sealed::Owner::keys).and_then(|kind| keys.get(kind));
        match sealed::program(bytes, with.map_or(&[], Vec::as_slice)) {
            Ok((elf, _)) => {
                written.programs += 1;
                plain = Some(elf);
            }
            Err(error) => written.kept.push(format!("{name}: {error:#}")),
        }
    }
    if let (None, Some(seal)) = (&plain, ps3::seal(bytes)) {
        *written.sealed.entry(seal.name()).or_default() += 1;
    }
    let bytes = plain.as_deref().unwrap_or(bytes);
    let path = out.join(name);
    std::fs::create_dir_all(path.parent().unwrap_or(out))?;
    std::fs::write(&path, bytes).with_context(|| path.display().to_string())?;
    written.files += 1;
    written.bytes += bytes.len();
    Ok(())
}

/// `ras unpack` of an update package.
pub(crate) fn unpack(path: &Path, keys_folder: &Path, out: &Path) -> Result<()> {
    let bytes = package(path).with_context(|| format!("{} is not an update package", path.display()))?;
    let package = Package::read(&bytes)?;
    let keys: Keys = KINDS.iter().map(|kind| Ok((*kind, keys(keys_folder, kind)?))).collect::<Result<_>>()?;
    ensure!(!keys["pkg"].is_empty(), "no key of a system package (`pkg-key-NAME` with `pkg-iv-NAME`) in {}", keys_folder.display());
    let mut written = Written::default();
    for entry in &package.entries {
        put(out, &entry.shown(), entry.bytes, &keys, &mut written)?;
    }
    println!("{} files, {} bytes in {}", written.files, written.bytes, out.display());
    println!("{} sealed system packages opened", written.opened);
    println!("{} sealed programs written as their ELF files", written.programs);
    written.kept.iter().for_each(|why| println!("kept sealed: {why}"));
    for (kind, count) in &written.sealed {
        println!("{count} files still sealed: {kind}");
    }
    Ok(())
}

/// `ras info` of an update package.
pub(crate) fn info(path: &Path, bytes: &[u8], as_json: bool) -> Result<()> {
    let package = Package::read(bytes)?;
    let rows: Vec<Row<'_>> = package.entries.iter().map(|entry| Row::of(entry.shown(), entry.bytes)).collect();
    let (mut sealed, mut plain) = ((0, 0), (0, 0));
    rows.iter().for_each(|row| row.count(&mut sealed, &mut plain));
    if as_json {
        let info = json!({
            "path": path.display().to_string(),
            "format": "ps3-update",
            "machine": "ppc64",
            "platform": "ps3",
            "ps3_update": {
                "version": package.version(),
                "build": package.build,
                "sealed": { "files": sealed.0, "bytes": sealed.1 },
                "plain": { "files": plain.0, "bytes": plain.1 },
                "entries": rows.iter().map(Row::json).collect::<Vec<_>>(),
            },
        });
        println!("{}", serde_json::to_string_pretty(&info)?);
        return Ok(());
    }
    println!("format         PS3-UPDATE");
    println!("platform       ps3");
    if let Some(version) = package.version() {
        println!("version        {version}, build {}", package.build);
    }
    println!("sealed         {} files, {} bytes: `ras unpack` opens them with their owner's keys", sealed.0, sealed.1);
    println!("plain          {} files, {} bytes", plain.0, plain.1);
    println!();
    rows.iter().for_each(|row| row.print(0));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_key_with_its_start_beside_it_is_read_of_the_folder() {
        let folder = std::env::temp_dir().join(format!("ras-ps3-keys-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let files: [(&str, usize); 7] = [
            ("pkg-key-b", 32),
            ("pkg-iv-b", 16),
            ("pkg-key-a", 32),
            ("pkg-iv-a", 16),
            ("pkg-key-alone", 32),
            ("pkg-priv-a", 21),
            ("app-key-a", 32),
        ];
        for (n, (name, size)) in files.iter().enumerate() {
            std::fs::write(folder.join(name), vec![n as u8; *size]).unwrap();
        }
        std::fs::write(folder.join("pkg-key-short"), [1; 16]).unwrap();
        std::fs::write(folder.join("pkg-iv-short"), [1; 16]).unwrap();
        let read = keys(&folder, "pkg").unwrap();
        std::fs::remove_dir_all(&folder).unwrap();
        let names: Vec<&str> = read.iter().map(|key| key.name.as_str()).collect();
        assert_eq!(names, ["pkg-key-a", "pkg-key-b"]);
        assert_eq!((read[0].key, read[0].start), ([2; 32], [3; 16]));
        assert!(keys(&folder, "pkg").is_err(), "a folder that is not there");
    }

    #[test]
    fn a_file_whose_name_leaves_the_folder_is_refused() {
        let out = std::env::temp_dir().join(format!("ras-ps3-out-{}", std::process::id()));
        let mut written = Written::default();
        for name in ["../above", "/rooted", "a/../../b", ""] {
            assert!(put(&out, name, b"bytes", &Keys::new(), &mut written).is_err(), "{name:?}");
        }
        put(&out, "inside/it.txt", b"bytes", &Keys::new(), &mut written).unwrap();
        assert_eq!((written.files, std::fs::read(out.join("inside/it.txt")).unwrap()), (1, b"bytes".to_vec()));
        std::fs::remove_dir_all(&out).unwrap();
    }
}
