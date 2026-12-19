//! `art --version` and `art version` report where the binary comes from
//! (#137): the commit of the checkout and whether its build inputs differ
//! from that commit. Tests are not packaged, so they run from a checkout, or
//! from an export without Git.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use serde_json::Value;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn art(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_art"))
        .args(args)
        .env("ART_LANG", "en")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(ROOT)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

/// The paths that `build.rs` treats as build inputs.
fn inputs() -> Vec<&'static str> {
    env!("ART_BUILD_INPUTS").split(',').collect()
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

#[test]
fn version_reports_the_checkout_it_was_built_from() {
    let info: Value = serde_json::from_str(&art(&["--json", "version"])).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(info["version"], version);
    assert_eq!(info["registry_version"], agent_run_registry::VERSION);
    assert!(info["profile"].as_str().is_some_and(|p| !p.is_empty()));
    assert!(info["target"].as_str().is_some_and(|t| !t.is_empty()));

    let tracked = git(&["ls-files", "--error-unmatch", "--", "Cargo.toml"]).is_some();
    let short = match git(&["rev-parse", "--verify", "HEAD"]).filter(|_| tracked) {
        Some(head) => {
            assert_eq!(info["source"], "git");
            assert_eq!(info["commit"], head.as_str());
            let mut status = vec![
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--",
            ];
            status.extend(inputs());
            let dirty = !git(&status).unwrap().is_empty();
            assert_eq!(info["dirty"], dirty);
            let date = info["commit_date"].as_str().unwrap();
            assert!(is_date(date), "{date}");
            let dirty = if dirty { "-dirty" } else { "" };
            format!("{version} ({}{dirty} {date})", &head[..7])
        }
        None => {
            assert_eq!(info["source"], "unknown");
            for key in ["commit", "commit_date", "dirty"] {
                assert!(info[key].is_null(), "{key}");
            }
            format!("{version} (source unknown)")
        }
    };
    assert_eq!(art(&["--version"]), format!("art {short}\n"));

    // The text form starts with the same line and names every JSON field.
    let text = art(&["version"]);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(format!("art {short}").as_str()));
    let fields: Vec<(&str, &str)> = lines.map(|l| l.split_once(": ").unwrap()).collect();
    let object = info.as_object().unwrap();
    assert_eq!(fields.len(), object.len(), "{text}");
    for (key, value) in fields {
        let expected = match &object[key] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        assert_eq!(value, expected, "{key}");
    }
    // Language changes neither form.
    let zh = Command::new(env!("CARGO_BIN_EXE_art"))
        .args(["version"])
        .env("ART_LANG", "zh-CN")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(zh.stdout).unwrap(), text);
}

/// Every Rust file under a directory.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A path without `.` and `..` components.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A file that the binary embeds must be a build input, or a change to it
/// would neither rebuild the binary nor count as `dirty`.
#[test]
fn embedded_files_are_build_inputs() {
    let root = normalize(Path::new(ROOT));
    let inputs = inputs();
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("registry").join("src"), &mut files);
    let mut embedded = 0;
    for file in files {
        let source = fs::read_to_string(&file).unwrap();
        for call in ["include_str!(", "include_bytes!(", "include!("] {
            for (at, _) in source.match_indices(call) {
                // The first literal is the path, or its first part in `concat!`.
                let rest = &source[at + call.len()..];
                let Some((_, rest)) = rest.split_once('"') else {
                    continue;
                };
                let literal = rest.split_once('"').unwrap().0;
                let path = normalize(&file.parent().unwrap().join(literal));
                let relative = path.strip_prefix(&root).unwrap_or_else(|_| {
                    panic!("{}: {literal} is outside the package", file.display())
                });
                let first = relative.components().next().unwrap();
                let first = first.as_os_str().to_str().unwrap();
                assert!(
                    inputs.contains(&first),
                    "{}: {literal} is embedded but {first} is not a build input of build.rs",
                    file.display()
                );
                embedded += 1;
            }
        }
    }
    // The locale catalogs and the three registries.
    assert!(embedded >= 7, "{embedded}");
}
