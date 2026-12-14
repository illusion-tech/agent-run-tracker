//! Explicit local discovery. A receipt is a change detector, never authorization.
//! Inspect obtains its own root and anchor and repeats the entire search.
#[cfg(unix)]
#[path = "locate/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "locate/windows.rs"]
mod platform;
mod search;

use crate::{CliAdapterKind, CliError, GlobalOpts, WriteError, capabilities};
use clap::Args;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[derive(Args)]
pub(super) struct Query {
    /// 已核实的执行框架规范 ID。
    #[arg(long)]
    harness: String,
    /// capabilities 返回的精确来源名称。
    #[arg(long)]
    source: String,
    /// 明确授权的本机会话根目录（绝对路径）。允许读取候选身份与目标文件。
    #[arg(long)]
    sessions_root: PathBuf,
    /// 已独立核实的原生会话 ID。不能从文件名或时间推断。
    #[arg(long)]
    source_anchor: String,
    /// 唯一匹配时返回私有路径和复核信息。不要将结果写入共享日志。
    #[arg(long)]
    local: bool,
}

#[derive(Args)]
pub(super) struct Stdin {
    /// 读取 locate --json --local 结果，按独立提供的授权范围重新定位。
    #[arg(long, requires_all = ["harness", "sessions_root", "source_anchor"])]
    pub(super) located_stdin: bool,
    /// 原查询的执行框架入口。
    #[arg(long, requires = "located_stdin")]
    harness: Option<String>,
    /// 本次允许读取的本机绝对目录。
    #[arg(long, requires = "located_stdin")]
    sessions_root: Option<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Layout {
    MiniMax,
    Codex,
    Claude,
}

impl Layout {
    pub(super) fn root_hint(self) -> &'static str {
        match self {
            Self::MiniMax => "v2/sessions",
            Self::Codex => "sessions",
            Self::Claude => "projects",
        }
    }
    fn adapter(self) -> CliAdapterKind {
        match self {
            Self::MiniMax => CliAdapterKind::Mcode,
            Self::Codex => CliAdapterKind::Codex,
            Self::Claude => CliAdapterKind::ClaudeCode,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Error {
    InvalidSource,
    InvalidArguments,
    UnsafePath,
    AccessFailed,
    MissingLog,
    SearchIncomplete,
    MissingManifest,
    InvalidManifest,
    InsufficientEvidence,
    IdentityConflict,
    MixedSessionIds,
    InvalidLog,
    StaleSelection,
    Redaction,
}

type Result<T> = std::result::Result<T, Error>;
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self::AccessFailed
    }
}
impl From<Error> for CliError {
    fn from(error: Error) -> Self {
        let status = json!(error);
        let message = format!(
            "{}: 无法确认日志，请核实授权范围和会话身份后重新定位，或手动核对 --file",
            status.as_str().unwrap_or("invalid_source")
        );
        let err = match error {
            Error::AccessFailed | Error::MissingLog | Error::SearchIncomplete => {
                WriteError::Runtime(message)
            }
            _ => WriteError::Validation(message),
        };
        CliError::Detailed(err, json!({"status":status,"search_complete":false}))
    }
}

struct Entry {
    name: OsString,
    directory: bool,
    unsafe_type: bool,
}

fn check_name(name: &OsStr) -> Result<()> {
    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(n)) if n == name) || parts.next().is_some() {
        return Err(Error::UnsafePath);
    }
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Local {
    file: String,
    prefix_bytes: usize,
    binding: String,
}

struct Snapshot {
    path: PathBuf,
    object: Vec<u8>,
    text: String,
    complete: usize,
}

impl Snapshot {
    // Bind the source, authority, open file identity and completed records.
    // A trailing partial record may be completed or replaced by the writer.
    fn local(&self, query: &Query, n: usize) -> Result<Local> {
        if n == 0 || n > self.complete {
            return Err(Error::StaleSelection);
        }
        let file = self.path.to_str().ok_or(Error::UnsafePath)?;
        let mut hash = Sha256::new();
        for value in [
            b"art-locate-v1".as_slice(),
            query.harness.as_bytes(),
            query.source.as_bytes(),
            query.sessions_root.as_os_str().as_encoded_bytes(),
            query.source_anchor.as_bytes(),
            file.as_bytes(),
            self.object.as_slice(),
            &self.text.as_bytes()[..n],
        ] {
            hash.update((value.len() as u64).to_le_bytes());
            hash.update(value);
        }
        Ok(Local {
            file: file.to_owned(),
            prefix_bytes: n,
            binding: format!("{:x}", hash.finalize()),
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Report {
    ok: bool,
    status: String,
    harness_id: String,
    source: String,
    adapter: Option<String>,
    search_complete: bool,
    match_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local: Option<Local>,
}

impl Query {
    fn layout(&self) -> Result<Option<Layout>> {
        if self.source_anchor.trim().is_empty() {
            return Err(Error::InvalidArguments);
        }
        capabilities::location(&self.harness, &self.source)
    }
}

pub(super) fn execute(query: Query, opts: &GlobalOpts) -> std::result::Result<(), CliError> {
    let layout = query.layout()?;
    let (count, selected) = match layout {
        Some(kind) => search::find(&query, kind)?,
        None => (0, None),
    };
    let status = match (layout, count) {
        (None, _) => "unsupported_source",
        (_, 0) => "not_found",
        (_, 1) => "unique",
        _ => "ambiguous",
    };
    let local = if let Some(snapshot) = selected
        && query.local
    {
        Some(snapshot.local(&query, snapshot.complete)?)
    } else {
        None
    };
    let report = Report {
        ok: true,
        status: status.to_owned(),
        harness_id: query.harness,
        source: query.source,
        adapter: layout.map(|l| l.adapter().name().to_owned()),
        search_complete: layout.is_some(),
        match_count: layout.map(|_| count),
        local,
    };
    if opts.json {
        println!("{}", json!(report));
    } else if !opts.quiet {
        println!("{}  {}", report.source, status);
        if let Some(local) = report.local {
            println!("{}", json!(local));
        } else if count != 1 {
            println!("请核对授权目录与会话身份，必要时手动确认 --file。");
        }
    }
    Ok(())
}

impl Stdin {
    pub(super) fn recheck(
        self,
        adapter: CliAdapterKind,
        anchor: Option<&str>,
    ) -> Result<Option<String>> {
        if !self.located_stdin {
            return Ok(None);
        }
        // Limit the handoff, not the transcript. Never open a path from stdin.
        const MAX: u64 = 512 * 1024;
        let mut buf = Vec::new();
        std::io::stdin()
            .lock()
            .take(MAX + 1)
            .read_to_end(&mut buf)?;
        if buf.len() as u64 > MAX {
            return Err(Error::InvalidArguments);
        }
        let report: Report = serde_json::from_slice(&buf).map_err(|_| Error::InvalidArguments)?;
        let query = Query {
            harness: self.harness.ok_or(Error::InvalidArguments)?,
            source: report.source,
            sessions_root: self.sessions_root.ok_or(Error::InvalidArguments)?,
            source_anchor: anchor.ok_or(Error::InvalidArguments)?.to_owned(),
            local: true,
        };
        let local = report.local.ok_or(Error::InvalidArguments)?;
        let layout = query.layout()?.ok_or(Error::InvalidSource)?;
        if !report.ok
            || report.status != "unique"
            || !report.search_complete
            || report.match_count != Some(1)
            || report.harness_id != query.harness
            || report.adapter.as_deref() != Some(adapter.name())
            || layout.adapter() != adapter
        {
            return Err(Error::StaleSelection);
        }
        let (_, selected) = search::find(&query, layout).map_err(|err| match err {
            Error::AccessFailed | Error::SearchIncomplete | Error::UnsafePath => err,
            _ => Error::StaleSelection,
        })?;
        let snapshot = selected.ok_or(Error::StaleSelection)?;
        let now = snapshot.local(&query, local.prefix_bytes)?;
        if now.file != local.file || now.binding != local.binding {
            return Err(Error::StaleSelection);
        }
        Ok(Some(snapshot.text))
    }
}
