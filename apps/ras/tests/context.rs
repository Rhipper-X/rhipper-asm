//! The project context a worker starts from names what the workspace has: every crate under
//! `crates/`, and no source file under `crates/` that is not there; and its recipes are ones the
//! worker's allowlist runs.

use std::path::Path;

/// The characters a crate's name or a path is made of; anything else ends it.
fn in_path(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/' | '.')
}

#[test]
fn the_context_names_every_crate_and_only_files_that_exist() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("rhipper.context.md")).expect("rhipper.context.md");
    // Every `crates/...` the file names, cut where the path ends.
    let named: Vec<&str> = text
        .match_indices("crates/")
        .filter(|&(at, _)| !text[..at].ends_with(|c: char| in_path(c)))
        .map(|(at, _)| {
            let rest = &text[at..];
            let path = &rest[..rest.find(|c: char| !in_path(c)).unwrap_or(rest.len())];
            path.trim_end_matches('.')
        })
        .collect();

    let mut crates: Vec<String> = std::fs::read_dir(root.join("crates"))
        .expect("crates/")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect();
    crates.sort();
    let unnamed: Vec<&String> = crates
        .iter()
        .filter(|name| {
            let dir = format!("crates/{name}");
            !named.iter().any(|path| *path == dir || path.starts_with(&format!("{dir}/")))
        })
        .collect();
    assert!(unnamed.is_empty(), "rhipper.context.md names no line for these crates: {unnamed:?}");

    let missing: Vec<&&str> = named.iter().filter(|path| path.ends_with(".rs") && !root.join(path).is_file()).collect();
    assert!(missing.is_empty(), "rhipper.context.md names files that are not there: {missing:?}");
}

/// The hand-port recipe is one the worker's allowlist runs: clang called directly in Bash, not
/// behind a PowerShell array, and the PlayStation's form names its define and its image.
#[test]
fn hand_port_recipe_runs_clang_in_bash() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = std::fs::read_to_string(root.join("rhipper.context.md")).expect("rhipper.context.md");
    let recipe = text.lines().find(|line| line.contains("A hand port for debugging")).expect("the hand-port recipe");
    assert!(!recipe.contains("PowerShell array"), "the recipe still sends -Wl, flags through a PowerShell array:\n{recipe}");
    for named in ["-DRA_PSX", "image.bin", "-Wl,/base:0x400000", "-Wl,/dynamicbase:no", "in Bash"] {
        assert!(recipe.contains(named), "the recipe does not name {named}:\n{recipe}");
    }
}
