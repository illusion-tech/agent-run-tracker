//! 数据仓路径与仓库键。键中的层级分隔符统一为 `/`。

use std::fs;
use std::io::ErrorKind;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

const REPOS: &str = "data/v1/repos";

/// 仓库键的共同根目录。
pub fn repos_dir(data_root: &Path) -> PathBuf {
    data_root.join(REPOS)
}

fn canonical_dir(path: &Path) -> Result<Option<PathBuf>, String> {
    match fs::canonicalize(path) {
        Ok(dir) => Ok(Some(dir)),
        Err(err) if err.kind() == ErrorKind::NotFound && !path.is_symlink() => Ok(None),
        Err(err) => Err(format!("无法核对仓库目录 {}: {err}", path.display())),
    }
}

/// 保留已有目录的实际拼写。大小写不同的独立目录仍是两个仓库。
pub fn repo_key(repos: &Path, key: &str) -> Result<String, String> {
    resolve_key(repos, key, false)
}

/// 旧记录可能保留了调用者的拼写，而 Git 检出后只有目录本身的名称。
pub(crate) fn read_repo_key(repos: &Path, key: &str) -> Result<String, String> {
    resolve_key(repos, key, true)
}

fn resolve_key(repos: &Path, key: &str, allow_historical: bool) -> Result<String, String> {
    if key.contains(['\\', ':']) || key.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(
            "仓库键须为相对名称，例如 demo 或 org/demo，不能含空段、.、..、反斜杠或盘符".into(),
        );
    }
    let Some(mut parent) = canonical_dir(repos)? else {
        return Ok(key.to_owned());
    };
    let mut names = Vec::new();
    for part in key.split('/') {
        let path = parent.join(part);
        let Some(actual) = canonical_dir(&path)? else {
            if allow_historical {
                return historical_key(repos, key);
            }
            names.push(part.to_owned());
            parent = path;
            continue;
        };
        let name = actual
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|name| name.eq_ignore_ascii_case(part));
        match name {
            Some(name) if actual.parent() == Some(parent.as_path()) => names.push(name.to_owned()),
            _ => {
                return Err(format!(
                    "仓库目录 {} 指向了另一个目录 {}",
                    path.display(),
                    actual.display()
                ));
            }
        }
        parent = actual;
    }
    Ok(names.join("/"))
}

/// 查找实际目录，大小写别名链接不重复计数。
fn matching_dirs(parent: &Path, part: &str) -> Result<Vec<PathBuf>, String> {
    let mut dirs = Vec::new();
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound && !parent.is_symlink() => return Ok(dirs),
        Err(err) => return Err(format!("读取目录 {} 失败: {err}", parent.display())),
    };
    for entry in entries {
        let entry =
            entry.map_err(|err| format!("读取目录 {} 的条目失败: {err}", parent.display()))?;
        if entry.file_name().eq_ignore_ascii_case(part)
            && entry
                .file_type()
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", entry.path().display()))?
                .is_dir()
        {
            dirs.push(entry.path());
        }
    }
    Ok(dirs)
}

/// 仅用于不存在的键。按完整键寻找唯一的实际目录。
fn historical_key(repos: &Path, key: &str) -> Result<String, String> {
    let mut candidates = vec![repos.to_owned()];
    for part in key.split('/') {
        let mut found = Vec::new();
        for parent in candidates {
            found.extend(matching_dirs(&parent, part)?);
        }
        if found.is_empty() {
            return Ok(key.to_owned());
        }
        candidates = found;
    }
    if candidates.len() > 1 {
        candidates.sort();
        return Err(format!(
            "仓库键 {key} 的大小写有歧义，请核对 {} 和 {}",
            candidates[0].display(),
            candidates[1].display()
        ));
    }
    relative_key(repos, &candidates[0])
}

fn relative_key(root: &Path, dir: &Path) -> Result<String, String> {
    let parts = dir
        .strip_prefix(root)
        .map_err(|e| e.to_string())?
        .iter()
        .map(|s| s.to_str().ok_or("仓库键必须是 UTF-8"))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(parts.join("/"))
}

/// 从数据仓内的仓库路径恢复完整键，包括所有者。
pub(crate) fn repo_location(dir: &Path) -> Result<(&Path, String), String> {
    let root = dir
        .ancestors()
        .skip(1)
        .find(|p| p.ends_with(REPOS))
        .or_else(|| dir.parent())
        .ok_or("缺少仓库目录")?;
    Ok((root, read_repo_key(root, &relative_key(root, dir)?)?))
}

/// 在区分大小写的平台上，目录链接和实际目录可能同时出现在同一批条目里。
pub(crate) fn is_case_alias(path: &Path) -> bool {
    if !path.is_symlink() {
        return false;
    }
    let Ok(actual) = fs::canonicalize(path) else {
        return false;
    };
    let (Some(alias), Some(name)) = (path.file_name(), actual.file_name()) else {
        return false;
    };
    alias != name
        && alias.eq_ignore_ascii_case(name)
        && path
            .parent()
            .and_then(|p| fs::canonicalize(p).ok())
            .as_deref()
            == actual.parent()
}

/// 分类目录也可能是子仓的仓库名，例如 org/PRS。只折叠分类名的 ASCII 大小写。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Section {
    Runs,
    Prs,
    Tasks,
}

impl Section {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Runs => "runs",
            Self::Prs => "prs",
            Self::Tasks => "tasks",
        }
    }

    fn at(path: &Path) -> Option<Self> {
        let name = path.file_name()?;
        [Self::Runs, Self::Prs, Self::Tasks]
            .into_iter()
            .find(|section| name.eq_ignore_ascii_case(section.name()))
    }

    /// 使用已有分类目录的拼写。独立的同名子仓可以共存，但本仓的记录只能有一个来源目录。
    pub(crate) fn dir(self, repo: &Path) -> Result<PathBuf, String> {
        let default = repo.join(repo_key(repo, self.name())?);
        let mut dirs = matching_dirs(repo, self.name())?;
        match dirs.as_slice() {
            [] => return Ok(default),
            [only] => return Ok(only.clone()),
            _ => {}
        }
        dirs.sort();
        let mut source: Option<(&Path, PathBuf)> = None;
        for dir in &dirs {
            // 找到一份本仓记录即可，不解析文件，也不进入子仓的分类目录。
            if let ControlFlow::Break(file) =
                visit_sources(repo, dir, |p| Ok(ControlFlow::Break(p)))?
            {
                if let Some((_, previous)) = source {
                    return Err(format!(
                        "分类目录 {} 的大小写冲突: {} 和 {}",
                        self.name(),
                        previous.display(),
                        file.display()
                    ));
                }
                source = Some((dir, file));
            }
        }
        if let Some((dir, _)) = source {
            Ok(dir.to_owned())
        } else if dirs.contains(&default) {
            Ok(default)
        } else {
            Err(format!(
                "分类目录 {} 的大小写有歧义: {} 和 {}",
                self.name(),
                dirs[0].display(),
                dirs[1].display()
            ))
        }
    }
}

/// Run 的公历年月必须是单个目录名。
pub fn validate_year_month(month: &str) -> Result<(), String> {
    let valid = month.split_once('-').is_some_and(|(year, month)| {
        year.len() == 4
            && year != "0000"
            && year.bytes().all(|b| b.is_ascii_digit())
            && matches!(month.as_bytes(), [b'0', b'1'..=b'9'] | [b'1', b'0'..=b'2'])
    });
    if valid {
        Ok(())
    } else {
        Err(format!(
            "非法 Run 年月 {month:?}，须为 YYYY-MM（年份 0001–9999，月份 01–12）"
        ))
    }
}

/// 从 Run 源文件还原所属仓库。多层月份等旧布局必须报错，不能当作空仓。
pub(crate) fn run_source_repo<'a>(repos: &Path, file: &'a Path) -> Result<&'a Path, String> {
    let misplaced = || format!("{} 应在 <repo>/runs/YYYY-MM/ 下", file.display());
    let month = file.parent().ok_or_else(misplaced)?;
    let runs = month.parent().ok_or_else(misplaced)?;
    let repo = runs.parent().ok_or_else(misplaced)?;
    if repo == repos || !repo.starts_with(repos) || Section::at(runs) != Some(Section::Runs) {
        return Err(misplaced());
    }
    let name = month
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(misplaced)?;
    validate_year_month(name).map_err(|err| format!("{}: {err}", file.display()))?;
    let expected = Section::Runs
        .dir(repo)
        .map_err(|err| format!("{}: {err}", file.display()))?;
    if runs != expected {
        return Err(format!(
            "{} 应在 {}/YYYY-MM/ 下",
            file.display(),
            expected.display()
        ));
    }
    Ok(repo)
}

#[derive(Default)]
pub(crate) struct RepoSources {
    pub runs: Vec<PathBuf>,
    pub records: Vec<PathBuf>,
}

pub(crate) fn repo_sources(repos: &Path, repo: &Path) -> Result<RepoSources, String> {
    let mut sources = RepoSources::default();
    let _ = visit_sources(repo, repo, |path| {
        if path.extension().is_some_and(|ext| ext == "json") {
            // 保留本仓错放的 PR，包括 tasks 下的记录或多嵌套一层的文件。
            sources.records.push(path);
        } else if run_source_repo(repos, &path)? == repo {
            sources.runs.push(path);
        }
        Ok(ControlFlow::Continue(()))
    })?;
    sources.runs.sort();
    sources.records.sort();
    Ok(sources)
}

/// 只进入本仓的分类目录。再次遇到分类目录时，已到达子仓库的记录。
fn visit_sources(
    repo: &Path,
    start: &Path,
    mut visit: impl FnMut(PathBuf) -> Result<ControlFlow<PathBuf>, String>,
) -> Result<ControlFlow<PathBuf>, String> {
    let mut dirs = vec![start.to_owned()];
    while let Some(dir) = dirs.pop() {
        let at_root = dir == repo;
        for entry in
            fs::read_dir(&dir).map_err(|err| format!("读取目录 {} 失败: {err}", dir.display()))?
        {
            let path = entry
                .map_err(|err| format!("读取目录 {} 的条目失败: {err}", dir.display()))?
                .path();
            let section = Section::at(&path).is_some();
            let descend = if at_root { section } else { !section };
            let ext = path.extension().and_then(|s| s.to_str());
            if !descend && !matches!(ext, Some("json" | "jsonl")) {
                continue;
            }
            let meta = fs::metadata(&path)
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", path.display()))?;
            if meta.is_dir() {
                if descend && !is_case_alias(&path) {
                    dirs.push(path);
                }
            } else if matches!(ext, Some("json" | "jsonl"))
                && let ControlFlow::Break(file) = visit(path)?
            {
                return Ok(ControlFlow::Break(file));
            }
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// 从文件一侧识别分类，仓库键可以包含所有者。错放或改名的 PR 仍按其身份检查。
pub(crate) fn is_pr_source(file: &Path, value: &serde_json::Value) -> bool {
    value.get("pr_number").is_some()
        || value.get("commit_mappings").is_some()
        || file
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.starts_with("pr-"))
        || file.ancestors().nth(2).and_then(Section::at) == Some(Section::Prs)
}
