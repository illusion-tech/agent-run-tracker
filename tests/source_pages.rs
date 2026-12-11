//! The pages of the sources state what the code states (#65). Every
//! `SOURCE_NAME` under `src/adapters` has a page named after it under
//! `docs/sources`, the title of the page names the file of its adapter and
//! its `ADAPTER_VERSION`, and the index of the adapter guide names the source
//! with that version.

use std::fs;
use std::path::{Path, PathBuf};

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

/// The `const NAME: &str = "value";` lines of a file, public or not. A value
/// that holds the name of another constant is kept as that name.
fn string_constants(source: &str) -> Vec<(String, String)> {
    source
        .lines()
        .filter_map(|line| {
            let line = line.trim_start();
            let rest = line
                .strip_prefix("pub const ")
                .or_else(|| line.strip_prefix("const "))?;
            let (name, value) = rest.split_once(": &str = ")?;
            let value = value.strip_suffix(';')?;
            let value = match value.strip_prefix('"') {
                Some(quoted) => quoted.strip_suffix('"')?,
                None => value,
            };
            Some((name.to_owned(), value.to_owned()))
        })
        .collect()
}

/// Every Rust file under a directory, in a stable order.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut entries: Vec<PathBuf> = fs::read_dir(dir)
        .unwrap_or_else(|err| panic!("{}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    entries.sort();
    for path in entries {
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

/// One entry per file under `src/adapters` that states a `SOURCE_NAME`:
/// the source ID, its adapter version and the path of the file from the root
/// of the package.
fn sources(root: &Path) -> Vec<(String, String, String)> {
    // A `SOURCE_NAME` names a constant of `src/identity.rs` or holds the ID.
    let names = string_constants(&text(&root.join("src/identity.rs")));
    let resolve = |value: &str| {
        names
            .iter()
            .find(|(name, _)| name == value)
            .map_or_else(|| value.to_owned(), |(_, source)| source.clone())
    };
    let mut files = Vec::new();
    rust_files(&root.join("src/adapters"), &mut files);
    let mut sources = Vec::new();
    for file in files {
        let constants = string_constants(&text(&file));
        let get = |wanted: &str| {
            constants
                .iter()
                .find(|(name, _)| name == wanted)
                .map(|(_, value)| value.as_str())
        };
        let Some(source) = get("SOURCE_NAME") else {
            continue;
        };
        let version = get("ADAPTER_VERSION").unwrap_or_else(|| {
            panic!(
                "{} states a SOURCE_NAME and no ADAPTER_VERSION",
                file.display()
            )
        });
        let code = file
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        sources.push((resolve(source), version.to_owned(), code));
    }
    sources.sort();
    sources
}

#[test]
fn every_source_has_its_page_with_the_version_of_the_code() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let sources = sources(&root);
    assert!(!sources.is_empty());
    let index = text(&root.join("docs/adapters.md"));
    for (source, version, code) in &sources {
        let page = root.join("docs/sources").join(format!("{source}.md"));
        let body = text(&page);
        let title = format!("# `{source}` (`{code}`, `adapter_version = \"{version}\"`)");
        assert_eq!(
            body.lines().next(),
            Some(title.as_str()),
            "{}: the title does not name the source, its file and its version",
            page.display()
        );
        let row = format!("[`{source}`](sources/{source}.md) | `{version}` |");
        assert!(
            index.contains(&row),
            "docs/adapters.md does not list {source} with the version {version}"
        );
    }
}

#[test]
fn no_page_names_a_source_that_the_code_does_not_hold() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let held: Vec<String> = sources(&root)
        .into_iter()
        .map(|(source, _, _)| source)
        .collect();
    let mut pages: Vec<PathBuf> = fs::read_dir(root.join("docs/sources"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "md"))
        .collect();
    pages.sort();
    assert!(!pages.is_empty());
    for page in pages {
        // A page of a source starts with its title; the other pages of the
        // directory state a rule or the way to add a source.
        let body = text(&page);
        let Some(title) = body
            .lines()
            .next()
            .and_then(|line| line.strip_prefix("# `"))
        else {
            continue;
        };
        let source = title.split('`').next().unwrap();
        assert!(
            held.iter().any(|name| name == source),
            "{} names a source that no file under src/adapters states",
            page.display()
        );
    }
}
