//! `ras bootstrap`: from the `example.toml` of a directory to a project `ras pipeline` ports. The
//! file names an open source program and how its reference binary is built; everything else is
//! fetched and built beside it, so the file is all a repository keeps of an example.
//!
//! ```toml
//! about = "One line on the program"
//!
//! [[source]]                 # a git repository at one commit
//! git = "https://example.org/game"
//! rev = "0123456789abcdef0123456789abcdef01234567"
//! into = "src"
//!
//! [[source.edit]]            # a change the build needs, made once in a file of that source
//! file = "src/buffer.c"
//! from = "text that is there once"
//! to = "what it becomes"
//!
//! [[data]]                  # an archive, checked against its hash and unpacked
//! url = "https://example.org/data.zip"
//! sha256 = "..."
//! into = "data"
//! skip = 0                   # the bytes before the archive, of an installer that ends in one
//!
//! [vcpkg]                    # the libraries, from vcpkg at one commit
//! rev = "..."
//! packages = ["sdl2"]
//! reference = "x86-windows"  # the triplet the reference links
//! port = "x64-windows"       # the triplet of the DLLs the port loads, put under `dlls`
//!
//! [reference]                # the reference's CMake build, in `reference`
//! source = "src"
//! arch = "Win32"
//! config = "RelWithDebInfo"
//! target = "game"
//! options = { WITH_SOUND = "ON" }
//! dlls = ["{dir}/libs/bin"]  # put beside the reference, when its build does not
//!
//! [port]                     # the rhipper.json of the project, written to `port`
//! exe = "{dir}/reference/RelWithDebInfo/game.exe"
//! build = { dlls = ["{dir}/dlls/x64-windows/bin"] }
//! ```
//!
//! `{dir}` in an option or in the port's strings is the directory of the example. A step whose
//! result is there is not done again: the sources at their commits, the data that was unpacked, a
//! library vcpkg has. The reference is built through its own build system each time, which does
//! what is left to do. A checkout with local changes is left as it is and named.

use std::collections::BTreeMap;
use std::fs;
use std::io::{Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use serde_json::Value;

use crate::project::{Project, RHIPPER_JSON};

pub(crate) const EXAMPLE_TOML: &str = "example.toml";
const VCPKG: &str = "https://github.com/microsoft/vcpkg";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Example {
    #[serde(default)]
    about: String,
    source: Vec<Source>,
    #[serde(default)]
    data: Vec<Data>,
    vcpkg: Option<Vcpkg>,
    reference: Reference,
    port: toml::Table,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    git: String,
    rev: String,
    into: String,
    #[serde(default)]
    edit: Vec<SourceEdit>,
}

/// One change to a file of a source: `from`, which is in the file once, becomes `to`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SourceEdit {
    file: String,
    from: String,
    to: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    url: String,
    sha256: String,
    into: String,
    #[serde(default)]
    skip: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Vcpkg {
    rev: String,
    packages: Vec<String>,
    reference: String,
    port: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reference {
    source: String,
    arch: String,
    config: String,
    target: String,
    #[serde(default)]
    options: BTreeMap<String, String>,
    #[serde(default)]
    dlls: Vec<String>,
}

impl Example {
    fn parse(text: &str) -> Result<Self> {
        let example: Self = toml::from_str(text)?;
        let revs = example.source.iter().map(|s| &s.rev).chain(example.vcpkg.iter().map(|v| &v.rev));
        for rev in revs {
            // A tag or a branch can move, and the port with it.
            if !is_hex(rev, 40) {
                bail!("rev \"{rev}\" is not a whole commit hash");
            }
        }
        for data in &example.data {
            if !is_hex(&data.sha256, 64) {
                bail!("sha256 \"{}\" of {} is not a SHA-256", data.sha256, data.url);
            }
        }
        for into in example.source.iter().map(|s| &s.into).chain(example.data.iter().map(|d| &d.into)) {
            if into.is_empty() || !into.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c)) || into.starts_with('.') {
                bail!("into \"{into}\" is not the name of a directory beside {EXAMPLE_TOML}");
            }
        }
        for edit in example.source.iter().flat_map(|s| &s.edit) {
            if !Path::new(&edit.file).components().all(|c| matches!(c, std::path::Component::Normal(_))) {
                bail!("the edited file \"{}\" is not a path in its source", edit.file);
            }
            if edit.from.is_empty() || edit.to.is_empty() || edit.from.contains(&edit.to) {
                bail!("the edit of {} does not show in the file whether it was made", edit.file);
            }
        }
        Ok(example)
    }
}

fn is_hex(text: &str, length: usize) -> bool {
    text.len() == length && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Bootstraps the example of `dir`; with `fetch_only`, its sources and data alone.
pub(crate) fn bootstrap(dir: &Path, fetch_only: bool) -> Result<()> {
    let dir = std::path::absolute(dir).with_context(|| format!("no directory at {}", dir.display()))?;
    let file = dir.join(EXAMPLE_TOML);
    let text = fs::read_to_string(&file).with_context(|| format!("cannot read {}", file.display()))?;
    let example = Example::parse(&text).with_context(|| format!("in {}", file.display()))?;
    if !example.about.is_empty() {
        println!("{}", example.about);
    }

    for source in &example.source {
        let into = dir.join(&source.into);
        checkout(&source.git, &source.rev, &into)?;
        for edit in &source.edit {
            apply(edit, &into)?;
        }
    }
    for data in &example.data {
        unpack(data, &dir)?;
    }
    if fetch_only {
        return Ok(());
    }
    let vcpkg = example.vcpkg.as_ref().map(|v| libraries(v, &dir)).transpose()?;
    reference(&example, vcpkg.as_deref(), &dir)?;
    let port = project(&example, &dir)?;
    println!("ready: ras pipeline --project {}", port.display());
    Ok(())
}

fn step(what: &str) {
    println!("== {what}");
}

fn run(command: &mut Command) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    let status = command.status().with_context(|| format!("cannot start {name}"))?;
    if !status.success() {
        bail!("{name} exited with {status}");
    }
    Ok(())
}

fn output(command: &mut Command) -> Result<String> {
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command.output().with_context(|| format!("cannot start {name}"))?;
    if !output.status.success() {
        bail!("{name} exited with {}: {}", output.status, String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn git(repository: &Path) -> Command {
    let mut git = Command::new("git");
    git.arg("-C").arg(repository);
    git
}

/// The repository `url` at the commit `rev` in `into`.
fn checkout(url: &str, rev: &str, into: &Path) -> Result<()> {
    if into.join(".git").exists() {
        // An interrupted clone has no commit yet and nothing of its own to lose.
        if let Ok(head) = output(git(into).args(["rev-parse", "HEAD"])) {
            if head == rev && into.read_dir()?.count() > 1 {
                return Ok(());
            }
            if into.read_dir()?.count() > 1 && !output(git(into).args(["status", "--porcelain", "--untracked-files=no"]))?.is_empty() {
                bail!("{} is not at {rev} and has local changes: commit or undo them first", into.display());
            }
        }
        step(&format!("{url} at {rev}"));
        run(git(into).args(["fetch", "--filter=blob:none", "origin"]))?;
    } else {
        step(&format!("{url} at {rev}"));
        run(Command::new("git").args(["clone", "--filter=blob:none", "--no-checkout", url]).arg(into))?;
    }
    run(git(into).args(["-c", "advice.detachedHead=false", "checkout", "--detach", rev]))
}

/// Makes `edit` in the source at `root`, unless it is made.
fn apply(edit: &SourceEdit, root: &Path) -> Result<()> {
    let file = root.join(&edit.file);
    let text = fs::read_to_string(&file).with_context(|| format!("cannot read {}", file.display()))?;
    if let Some(edited) = edited(&text, edit).with_context(|| format!("in {}", file.display()))? {
        fs::write(&file, edited).with_context(|| format!("cannot write {}", file.display()))?;
    }
    Ok(())
}

/// `text` with `edit` made, or nothing when it is made already.
fn edited(text: &str, edit: &SourceEdit) -> Result<Option<String>> {
    if text.contains(&edit.to) {
        return Ok(None);
    }
    match text.matches(&edit.from).count() {
        1 => Ok(Some(text.replacen(&edit.from, &edit.to, 1))),
        count => bail!("\"{}\" is there {count} times, not once", edit.from),
    }
}

/// The archive of `data`, downloaded, checked and unpacked. The hash is left in the directory once
/// it is whole, so another hash in the file unpacks the new archive.
fn unpack(data: &Data, dir: &Path) -> Result<()> {
    let into = dir.join(&data.into);
    let stamp = into.join(".sha256");
    if fs::read_to_string(&stamp).is_ok_and(|s| s.trim() == data.sha256) {
        return Ok(());
    }
    if into.exists() && !stamp.exists() {
        bail!("{} was not unpacked by ras: move it away first", into.display());
    }
    step(&data.url);
    let archive = dir.join(format!("{}.part", data.into));
    run(Command::new("curl").args(["-fL", "--retry", "3", "-o"]).arg(&archive).arg(&data.url))?;
    let hash = output(Command::new("cmake").args(["-E", "sha256sum"]).arg(&archive))?;
    if !hash.starts_with(&data.sha256) {
        fs::remove_file(&archive)?;
        bail!("{} is not the file {EXAMPLE_TOML} names: its SHA-256 is {}", data.url, hash.split(' ').next().unwrap_or_default());
    }
    if data.skip > 0 {
        let bare = dir.join(format!("{}.bare", data.into));
        let mut from = fs::File::open(&archive)?;
        from.seek(SeekFrom::Start(data.skip))?;
        std::io::copy(&mut from, &mut fs::File::create(&bare)?)?;
        drop(from);
        fs::rename(&bare, &archive)?;
    }
    if into.exists() {
        fs::remove_dir_all(&into)?;
    }
    fs::create_dir_all(&into)?;
    // Stamped before it is filled, so a run that stops in the middle does it again.
    fs::write(&stamp, "unfinished\n")?;
    run(Command::new("cmake").args(["-E", "tar", "xf"]).arg(&archive).current_dir(&into))?;
    fs::write(&stamp, format!("{}\n", data.sha256))?;
    fs::remove_file(&archive)?;
    Ok(())
}

/// The vcpkg the examples beside `dir` share, at the example's commit, with the DLLs of the port
/// installed under `dlls`; gives its `CMake` toolchain file for the reference's build.
fn libraries(vcpkg: &Vcpkg, dir: &Path) -> Result<PathBuf> {
    let root = dir.parent().unwrap_or(dir).join(".vcpkg");
    checkout(VCPKG, &vcpkg.rev, &root)?;
    let exe = root.join(format!("vcpkg{}", std::env::consts::EXE_SUFFIX));
    if !exe.is_file() {
        step("vcpkg");
        let script = root.join(if cfg!(windows) { "bootstrap-vcpkg.bat" } else { "bootstrap-vcpkg.sh" });
        run(Command::new(script).arg("-disableMetrics"))?;
    }
    let manifest = dir.join("vcpkg");
    fs::create_dir_all(&manifest)?;
    let text = serde_json::to_string_pretty(&serde_json::json!({ "dependencies": vcpkg.packages }))?;
    write_changed(&manifest.join("vcpkg.json"), &text)?;
    step(&format!("the port's DLLs ({})", vcpkg.port));
    let install = Command::new(&exe)
        .args(["install", "--triplet", &vcpkg.port, "--vcpkg-root"])
        .arg(&root)
        .arg(format!("--x-manifest-root={}", manifest.display()))
        .arg(format!("--x-install-root={}", dir.join("dlls").display()))
        .status()
        .context("cannot start vcpkg")?;
    if !install.success() {
        bail!("vcpkg exited with {install}");
    }
    Ok(root.join("scripts/buildsystems/vcpkg.cmake"))
}

/// Configures and builds the reference in `reference`.
fn reference(example: &Example, toolchain: Option<&Path>, dir: &Path) -> Result<()> {
    let reference = &example.reference;
    step(&format!("the reference: {} ({}, {})", reference.target, reference.arch, reference.config));
    let build = dir.join("reference");
    let mut configure = Command::new("cmake");
    configure.arg("-S").arg(dir.join(&reference.source)).arg("-B").arg(&build).args(["-A", &reference.arch]);
    if let (Some(toolchain), Some(vcpkg)) = (toolchain, &example.vcpkg) {
        configure
            .arg(format!("-DCMAKE_TOOLCHAIN_FILE={}", toolchain.display()))
            .arg(format!("-DVCPKG_TARGET_TRIPLET={}", vcpkg.reference))
            .arg(format!("-DVCPKG_MANIFEST_DIR={}", dir.join("vcpkg").display()));
    }
    for (name, value) in &reference.options {
        configure.arg(format!("-D{name}={}", expand(value, dir)));
    }
    run(&mut configure)?;
    run(Command::new("cmake").arg("--build").arg(&build).args(["--config", &reference.config, "--target", &reference.target, "--parallel"]))
}

/// Writes the project of the port and gives its directory. A `rhipper.json` that is there stays,
/// with the functions a person took over in it.
fn project(example: &Example, dir: &Path) -> Result<PathBuf> {
    let root = dir.join("port");
    fs::create_dir_all(&root)?;
    let mut json = serde_json::to_value(&example.port)?;
    expand_all(&mut json, dir);
    let project = Project::parse(root.clone(), &json).with_context(|| format!("in the [port] of {EXAMPLE_TOML}"))?;
    if !project.exe.is_file() {
        bail!("the build left no {}: the exe of [port] must name the reference", project.exe.display());
    }
    if let Some(beside) = project.exe.parent() {
        for from in &example.reference.dlls {
            copy_dlls(Path::new(&expand(from, dir)), beside)?;
        }
    }
    let file = root.join(RHIPPER_JSON);
    if file.exists() {
        println!("kept {}", file.display());
    } else {
        fs::write(&file, serde_json::to_string_pretty(&json)? + "\n").with_context(|| format!("cannot write {}", file.display()))?;
    }
    Ok(root)
}

/// Copies the DLLs of `from` that `to` does not have.
fn copy_dlls(from: &Path, to: &Path) -> Result<()> {
    for entry in fs::read_dir(from).with_context(|| format!("no directory of DLLs at {}", from.display()))? {
        let file = entry?.path();
        let Some(name) = file.file_name().filter(|_| file.extension().is_some_and(|e| e.eq_ignore_ascii_case("dll"))) else { continue };
        if !to.join(name).exists() {
            fs::copy(&file, to.join(name)).with_context(|| format!("cannot copy {}", file.display()))?;
        }
    }
    Ok(())
}

fn write_changed(file: &Path, text: &str) -> Result<()> {
    if fs::read_to_string(file).is_ok_and(|old| old == text) {
        return Ok(());
    }
    fs::write(file, text).with_context(|| format!("cannot write {}", file.display()))
}

fn expand(text: &str, dir: &Path) -> String {
    text.replace("{dir}", &dir.to_string_lossy().replace('\\', "/"))
}

fn expand_all(value: &mut Value, dir: &Path) {
    match value {
        Value::String(text) => *text = expand(text, dir),
        Value::Array(items) => items.iter_mut().for_each(|v| expand_all(v, dir)),
        Value::Object(fields) => fields.values_mut().for_each(|v| expand_all(v, dir)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every example of the repository reads, and its `[port]` is a project.
    #[test]
    fn the_examples_read() {
        let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut read = 0;
        for entry in fs::read_dir(&examples).unwrap() {
            let dir = entry.unwrap().path();
            let Ok(text) = fs::read_to_string(dir.join(EXAMPLE_TOML)) else { continue };
            let example = Example::parse(&text).unwrap_or_else(|e| panic!("{}: {e:#}", dir.display()));
            let mut json = serde_json::to_value(&example.port).unwrap();
            expand_all(&mut json, &dir);
            assert!(!json.to_string().contains("{dir}"), "{}", dir.display());
            Project::parse(dir.join("port"), &json).unwrap_or_else(|e| panic!("{}: {e:#}", dir.display()));
            read += 1;
        }
        assert!(read > 0, "no example in {}", examples.display());
    }

    #[test]
    fn an_edit_is_made_once_and_only_where_it_is_plain() {
        let edit = SourceEdit { file: "a.c".into(), from: "p - 1".into(), to: "(char*) p - 1".into() };
        // The new text holds the old one, so a second run must see that the edit is made.
        let once = edited("q = p - 1;", &edit).unwrap().unwrap();
        assert_eq!(once, "q = (char*) p - 1;");
        assert_eq!(edited(&once, &edit).unwrap(), None);
        assert!(edited("q = p;", &edit).is_err());
        assert!(edited("p - 1, p - 1", &edit).is_err());
    }

    #[test]
    fn a_moving_revision_and_a_path_out_of_the_example_are_refused() {
        let example = |rev: &str, into: &str| {
            Example::parse(&format!(
                "[[source]]\ngit = 'g'\nrev = '{rev}'\ninto = '{into}'\n\
                 [reference]\nsource = 'src'\narch = 'Win32'\nconfig = 'Release'\ntarget = 't'\n[port]\nexe = 'e'\n"
            ))
        };
        let rev = "0123456789abcdef0123456789abcdef01234567";
        assert!(example(rev, "src").is_ok());
        assert!(example("main", "src").is_err());
        for into in ["", "..", "../src", "a/b", "a\\\\b", ".git"] {
            assert!(example(rev, into).is_err(), "{into}");
        }
    }
}
