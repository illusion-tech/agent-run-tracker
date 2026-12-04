//! 数据仓路径与仓库键。键中的层级分隔符统一为 `/`。

use std::collections::{BTreeMap, HashMap, VecDeque};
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

fn matching_entries(parent: &Path, part: &str) -> Result<Vec<(PathBuf, fs::FileType)>, String> {
    let mut found = Vec::new();
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound && !parent.is_symlink() => return Ok(found),
        Err(err) => return Err(format!("读取目录 {} 失败: {err}", parent.display())),
    };
    for entry in entries {
        let entry =
            entry.map_err(|err| format!("读取目录 {} 的条目失败: {err}", parent.display()))?;
        if entry.file_name().eq_ignore_ascii_case(part) {
            let kind = entry
                .file_type()
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", entry.path().display()))?;
            found.push((entry.path(), kind));
        }
    }
    Ok(found)
}

/// 仅用于不存在的键。按完整键寻找唯一的实际目录。
fn historical_key(repos: &Path, key: &str) -> Result<String, String> {
    let mut candidates = vec![repos.to_owned()];
    for part in key.split('/') {
        let mut found = Vec::new();
        for parent in candidates {
            for (path, kind) in matching_entries(&parent, part)? {
                if kind.is_dir() {
                    found.push(path);
                }
            }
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
    case_alias(path).is_some()
}

fn case_alias(path: &Path) -> Option<PathBuf> {
    if !path.is_symlink() {
        return None;
    }
    let parent = path.parent()?;
    let alias = path.file_name()?;
    let actual = fs::canonicalize(path).ok()?;
    let dir = fs::canonicalize(parent).ok()?;
    // 同级别名也可以指向一个归档入口，例如 runs -> RUNS -> archive/history。
    let direct = dir.join(fs::read_link(path).ok()?);
    for candidate in [actual, direct] {
        if let Some(name) = candidate.file_name()
            && name != alias
            && name.eq_ignore_ascii_case(alias)
            && fs::canonicalize(candidate.parent()?).ok()? == dir
        {
            return Some(parent.join(name));
        }
    }
    None
}

fn real_path(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|err| format!("无法解析 {}: {err}", path.display()))
}

fn checked_link(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let target = real_path(path)?;
    let parent = real_path(path.parent().ok_or("缺少链接父目录")?)?;
    if !target.starts_with(real_path(root)?) || parent.starts_with(&target) {
        return Err(format!(
            "链接 {} 指向仓外或祖先目录 {}",
            path.display(),
            target.display()
        ));
    }
    Ok(target)
}

/// 归档内的编号区间、月份或文件本身也可能是链接。
pub(crate) fn check_record_links(root: &Path, file: &Path) -> Result<(), String> {
    for path in file.ancestors().take(2) {
        if path.is_symlink() {
            checked_link(root, path)?;
        }
    }
    Ok(())
}

/// 独立归档不能同时成为 data/v1 下另一个被扫描的来源。
fn checked_archive(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let target = checked_link(root, path)?;
    let data = real_path(&root.join("data/v1"))?;
    if target.starts_with(&data) || data.starts_with(&target) || !target.is_dir() {
        return Err(format!(
            "分类链接 {} 指向 {}，须为仓内独立的归档目录",
            path.display(),
            target.display()
        ));
    }
    Ok(target)
}

/// 按实际路径的完整分量比较，目录相同或互为祖先都会重复枚举记录。
fn archive_conflict(
    path: &Path,
    target: &Path,
    other: &Path,
    other_target: &Path,
) -> Option<String> {
    (target.starts_with(other_target) || other_target.starts_with(target)).then(|| {
        format!(
            "{} -> {} 和 {} -> {} 的归档目录重叠",
            path.display(),
            target.display(),
            other.display(),
            other_target.display()
        )
    })
}

/// 写入归档时，必须核对数据仓其他分类入口。选仓读取不调用此函数。
fn check_unique_archive(root: &Path, path: &Path, target: &Path) -> Result<(), String> {
    let origin = real_path(path.parent().ok_or("缺少仓库目录")?)?
        .join(path.file_name().ok_or("缺少分类目录名")?);
    let mut dirs = vec![real_path(&repos_dir(root))?];
    while let Some(dir) = dirs.pop() {
        for entry in
            fs::read_dir(&dir).map_err(|err| format!("无法核对目录 {}: {err}", dir.display()))?
        {
            let entry = entry.map_err(|err| format!("无法核对目录 {}: {err}", dir.display()))?;
            let kind = entry
                .file_type()
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", entry.path().display()))?;
            let other = entry.path();
            if kind.is_dir() {
                dirs.push(other);
            } else if kind.is_symlink()
                && Section::at(&other).is_some()
                && other != origin
                && !is_case_alias(&other)
                && let Some(err) = archive_conflict(path, target, &other, &real_path(&other)?)
            {
                return Err(err);
            }
        }
    }
    Ok(())
}

/// 分类目录也可能是子仓的仓库名，例如 org/PRS。只折叠分类名的 ASCII 大小写。
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Section {
    Runs,
    Prs,
    Tasks,
}

enum Access {
    Read,
    Write,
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

    /// 写入前重新解析分类入口，核对归档在全仓的归属。
    pub(crate) fn write_dir(self, root: &Path, repo: &Path) -> Result<PathBuf, String> {
        self.dir(root, repo, Access::Write)
    }

    /// 使用已有分类目录的拼写。独立的同名子仓可以共存，但本仓的记录只能有一个来源目录。
    fn dir(self, root: &Path, repo: &Path, access: Access) -> Result<PathBuf, String> {
        let mut default = repo.join(self.name());
        let mut dirs = Vec::new();
        for (path, kind) in matching_entries(repo, self.name())? {
            if kind.is_symlink() {
                if let Some(sibling) = case_alias(&path) {
                    if path == default {
                        default = sibling;
                    }
                    continue;
                }
                // 用逻辑入口核对记录身份。归档目录本身可以有不同的名称和父目录。
                let target = checked_archive(root, &path)?;
                if matches!(access, Access::Write) {
                    check_unique_archive(root, &path, &target)?;
                }
            } else if !kind.is_dir() {
                return Err(format!("分类路径 {} 不是目录", path.display()));
            }
            dirs.push(path);
        }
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
                visit_sources(root, Some(repo), dir, |p| Ok(ControlFlow::Break(p)))
                    .map_err(SourceError::into_message)?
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

pub(crate) struct SourceDir {
    pub key: String,
    pub path: PathBuf,
}

/// 只在一次只读扫描内复用目录解析。写入始终重新核对目录和冲突。
pub(crate) struct ReadLayout<'a> {
    root: &'a Path,
    repos: &'a Path,
    sections: HashMap<(String, Section), Result<SourceDir, String>>,
}

impl<'a> ReadLayout<'a> {
    pub(crate) fn new(repos: &'a Path) -> Self {
        let root = if repos.ends_with(REPOS) {
            repos.ancestors().nth(3).unwrap_or(repos)
        } else {
            repos
        };
        Self {
            root: if root.as_os_str().is_empty() {
                Path::new(".")
            } else {
                root
            },
            repos,
            sections: HashMap::new(),
        }
    }

    pub(crate) fn section(&mut self, key: &str, section: Section) -> Result<&SourceDir, String> {
        self.sections
            .entry((key.to_owned(), section))
            .or_insert_with(|| {
                let key = read_repo_key(self.repos, key)?;
                let path = section.dir(self.root, &self.repos.join(&key), Access::Read)?;
                Ok(SourceDir { key, path })
            })
            .as_ref()
            .map_err(Clone::clone)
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
pub(crate) fn run_source_repo<'a>(
    layout: &mut ReadLayout<'_>,
    file: &'a Path,
) -> Result<&'a Path, String> {
    let repos = layout.repos;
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
    let key = relative_key(repos, repo)?;
    let expected = &layout
        .section(&key, Section::Runs)
        .map_err(|err| format!("{}: {err}", file.display()))?
        .path;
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

/// 目录无法读取时校验不能完成。能确认的归档冲突则属于布局违规。
pub(crate) enum SourceError {
    Read(String),
    Conflict(String),
}

impl SourceError {
    pub(crate) fn into_message(self) -> String {
        match self {
            Self::Read(err) | Self::Conflict(err) => err,
        }
    }
}

impl From<String> for SourceError {
    fn from(err: String) -> Self {
        Self::Read(err)
    }
}

/// 全仓校验从 data/v1 开始。报告只枚举指定仓库的来源。
pub(crate) fn repo_sources(
    layout: &mut ReadLayout<'_>,
    repo: Option<&Path>,
) -> Result<RepoSources, SourceError> {
    let mut sources = RepoSources::default();
    let data = layout
        .repos
        .parent()
        .ok_or_else(|| "缺少 data/v1 目录".to_owned())?;
    let _ = visit_sources(layout.root, repo, repo.unwrap_or(data), |path| {
        if path.extension().is_some_and(|ext| ext == "json") {
            // 保留本仓错放的 PR，包括 tasks 下的记录或多嵌套一层的文件。
            sources.records.push(path);
        } else if repo.is_none() || Some(run_source_repo(layout, &path)?) == repo {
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
    root: &Path,
    repo: Option<&Path>,
    start: &Path,
    mut visit: impl FnMut(PathBuf) -> Result<ControlFlow<PathBuf>, String>,
) -> Result<ControlFlow<PathBuf>, SourceError> {
    // 先遍历当前范围内的实际目录，核对所有归档入口后再进入归档。
    let mut dirs = VecDeque::from([start.to_owned()]);
    let mut archives = BTreeMap::<PathBuf, PathBuf>::new();
    while let Some(dir) = dirs.pop_front() {
        for entry in
            fs::read_dir(&dir).map_err(|err| format!("读取目录 {} 失败: {err}", dir.display()))?
        {
            let entry =
                entry.map_err(|err| format!("读取目录 {} 的条目失败: {err}", dir.display()))?;
            let path = entry.path();
            let section = Section::at(&path).is_some();
            let descend = match repo {
                None => true,
                Some(repo) if dir == repo => section,
                Some(_) => !section,
            };
            let ext = path.extension().and_then(|s| s.to_str());
            if !descend && !matches!(ext, Some("json" | "jsonl")) {
                continue;
            }
            let meta = fs::metadata(&path)
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", path.display()))?;
            if entry
                .file_type()
                .map_err(|err| format!("无法读取 {} 的元数据: {err}", path.display()))?
                .is_symlink()
            {
                if meta.is_dir() && is_case_alias(&path) {
                    continue;
                }
                if section {
                    let target = checked_archive(root, &path)?;
                    // 已登记的目标互不重叠。按路径分量排序，若存在祖先或子目录，
                    // 必有一个与新目标相邻。无需为每个入口遍历所有仓库。
                    let prev = archives.range::<PathBuf, _>(..&target).next_back();
                    let next = archives.range::<PathBuf, _>(&target..).next();
                    for (other_target, other) in [prev, next].into_iter().flatten() {
                        if let Some(err) = archive_conflict(&path, &target, other, other_target) {
                            return Err(SourceError::Conflict(err));
                        }
                    }
                    archives.insert(target, path.clone());
                    dirs.push_back(path);
                    continue;
                }
                checked_link(root, &path)?;
            }
            if meta.is_dir() {
                if descend {
                    dirs.push_front(path);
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
