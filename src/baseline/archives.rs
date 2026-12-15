//! A task archive is tracked at its physical Git path. Reconstruct just
//! the relevant links from the commit: the working tree may have lost or
//! redirected an entry, even with every old blob still in place.
use super::git;
use crate::store::links;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Default)]
pub(super) struct Archives {
    dirs: BTreeSet<PathBuf>,
    entries: BTreeSet<PathBuf>,
}

impl Archives {
    pub(super) fn holds(&self, path: &Path) -> bool {
        links::named(path)
            && path
                .ancestors()
                .nth(2)
                .is_some_and(|p| self.dirs.contains(p))
    }

    pub(super) fn entry(&self, path: &Path) -> bool {
        self.entries.contains(path)
    }
}

struct Tree<'a> {
    root: &'a Path,
    symlinks: BTreeMap<&'a Path, &'a str>,
}

impl Tree<'_> {
    // Resolve each component against Git blobs only, never against a
    // possibly replaced filesystem path. Bound cycles and stay in the ledger.
    fn resolve(&self, path: &Path, via: &mut Vec<PathBuf>) -> Result<PathBuf, String> {
        let mut dir = PathBuf::new();
        for part in path.components() {
            match part {
                Component::Normal(name) => dir.push(name),
                Component::CurDir => continue,
                Component::ParentDir if dir.pop() => continue,
                _ => return Err("基线归档路径超出数据仓".into()),
            }
            if let Some(oid) = self.symlinks.get(dir.as_path()) {
                if via.len() >= 40 {
                    return Err("基线归档链接层数过多".into());
                }
                via.push(dir.clone());
                let target = super::git_text(self.root, &["cat-file", "blob", oid])?;
                dir.pop();
                let target = dir.join(target);
                let relative = if target.is_absolute() {
                    target
                        .strip_prefix(self.root)
                        .map_err(|_| "基线归档路径超出数据仓")?
                } else {
                    &target
                };
                dir = self.resolve(relative, via)?;
            }
        }
        Ok(dir)
    }
}

pub(super) fn for_diff(
    root: &Path,
    prefix: &str,
    base: &str,
    diff: &[u8],
    violations: &mut Vec<String>,
) -> Result<Archives, String> {
    let mut result = Archives::default();
    // Ordinary appends do not need a tree walk. An archive can lose a
    // baseline fact only through a tracked symlink or a link record.
    let data = format!("{prefix}data/v1/");
    if !diff.split(|b| *b == 0).any(|part| {
        part.starts_with(b":120000 ")
            || (!part.starts_with(data.as_bytes())
                && part.ends_with(b".json")
                && part
                    .rsplit(|b| *b == b'/')
                    .next()
                    .is_some_and(|n| n.starts_with(b"links-")))
    }) {
        return Ok(result);
    }
    // ls-tree is relative to the data root, even for a nested ledger.
    let raw = git(root, &["ls-tree", "-rz", base, "--", "."])?;
    let mut dirs = BTreeSet::new();
    let mut symlinks = BTreeMap::new();
    for row in raw.split(|b| *b == 0).filter(|r| !r.is_empty()) {
        let mut parts = row.splitn(2, |b| *b == b'\t');
        let meta = parts.next().ok_or("git ls-tree 输出不完整")?;
        let name = parts.next().ok_or("git ls-tree 路径缺失")?;
        let Ok(name) = std::str::from_utf8(name) else {
            continue;
        };
        let path = Path::new(name);
        if meta.starts_with(b"120000 ") {
            let oid = std::str::from_utf8(meta)
                .ok()
                .and_then(|s| s.split_whitespace().last())
                .ok_or("git ls-tree 对象名无效")?;
            symlinks.insert(path, oid);
        } else if meta.starts_with(b"100")
            && links::named(path)
            && let Some(dir) = path.ancestors().nth(2)
        {
            dirs.insert(dir);
        }
    }
    if dirs.is_empty() || symlinks.is_empty() {
        return Ok(result);
    }
    let root = fs::canonicalize(root).map_err(|e| format!("无法解析数据仓根目录: {e}"))?;
    let tree = Tree {
        root: &root,
        symlinks,
    };
    let logical = crate::layout::repos_dir(Path::new(""));
    let mut parents = Vec::new();
    let repos = tree.resolve(&logical, &mut parents)?;
    let prefix = Path::new(prefix);
    for &entry in tree.symlinks.keys().chain(dirs.iter()) {
        let Ok(suffix) = entry.strip_prefix(&repos) else {
            continue;
        };
        if !suffix
            .file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("tasks"))
        {
            continue;
        }
        let mut via = parents.clone();
        let target = tree.resolve(entry, &mut via)?;
        if via.is_empty() || !dirs.contains(target.as_path()) || target.starts_with("data/v1") {
            continue;
        }
        let current = root.join(&logical).join(suffix);
        if fs::canonicalize(&current).ok() != Some(root.join(&target)) {
            violations.push(format!(
                "{}: 基线归档入口已改变 (record_file_removed)",
                current.display()
            ));
            continue;
        }
        result.entries.extend(via.iter().map(|p| prefix.join(p)));
        result.dirs.insert(prefix.join(target));
    }
    Ok(result)
}
