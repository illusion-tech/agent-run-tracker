//! Helpers shared by the library-level integration tests.
#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::identity::{ArtCliEvent, RecordKey};
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunRole,
};
use agent_run_tracker::work_item::DATASETS_FILE;
use agent_run_tracker::write::{CommitReport, DataRepo, RunRef};

static SEQ: AtomicU64 = AtomicU64::new(0);

/// A fresh, empty directory under the system temporary directory.
pub fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "art-test-{label}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The `n`-th test Run ID.
pub fn run(n: u8) -> String {
    encode_run_id(1_800_000_000_000 + u64::from(n), [n; 10]).unwrap()
}

/// The `n`-th test work item, of the repository that [`append`] declares.
pub fn task(n: u32) -> String {
    format!("gh:illusion-tech/demo#{n}")
}

/// The record that links `run` to work item `task`.
pub fn linked(run: &str, task: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run.to_owned(),
            event: ArtCliEvent::TaskLinked {
                task_id: task.to_owned(),
            },
        }
        .encode(),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: None,
        payload: EventPayload::TaskLinked {
            task_id: task.to_owned(),
        },
    }
}

/// The `run_started` record of `run`.
pub fn started(run: &str) -> EventEnvelope {
    started_under(run, None)
}

/// The `run_started` record of a child Run.
pub fn started_under(run: &str, parent: Option<&str>) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_started"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1),
        payload: EventPayload::RunStarted {
            parent_run_id: parent.map(str::to_owned),
            role: RunRole::Implementation,
            harness_id: "openai/codex/cli".to_owned(),
            harness_version: "0".to_owned(),
            base_oid: None,
            service_tier: None,
            started_at_ms: 1,
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
        },
    }
}

/// Parse a Claude Code session transcript of `run`.
pub fn claude(run: &str, log: &str, finalize: bool) -> Vec<EventEnvelope> {
    parse_claude_code_jsonl(run, "prod", None, finalize, log).unwrap()
}

/// One message of a session transcript: an `api-request` at `at` seconds, a
/// terminal block of message `message` one second later, then a prompt.
/// `session` names the session; a `sidechain` message is a subagent's.
pub struct Message<'a> {
    pub session: &'a str,
    pub message: &'a str,
    pub at: u32,
    pub input: u64,
    pub output: u64,
    pub sidechain: bool,
    /// The `message.usage` it states in place of `input` and `output`.
    pub usage: Option<serde_json::Value>,
}

impl Message<'_> {
    /// The transcript lines of the message.
    pub fn lines(&self) -> String {
        let time =
            |second: u32| format!("2026-12-08T10:{:02}:{:02}.000Z", second / 60, second % 60);
        let request = format!("{}-req", self.message);
        let api = serde_json::json!({
            "type": "api-request", "sessionId": self.session, "id": request,
            "timestamp": time(self.at), "version": "2.1.335",
            "isSidechain": self.sidechain,
            "params": {"model": "claude", "output_config": {"effort": "medium"}},
        });
        let block = serde_json::json!({
            "type": "assistant", "sessionId": self.session,
            "uuid": format!("{}-a", self.message), "parentUuid": null,
            "timestamp": time(self.at + 1), "version": "2.1.335",
            "entrypoint": "cli", "isSidechain": self.sidechain, "requestRef": request,
            "message": {
                "id": self.message, "model": "claude", "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "x"}],
                "usage": self.usage.clone().unwrap_or_else(|| serde_json::json!({
                    "input_tokens": self.input, "cache_read_input_tokens": 0,
                    "cache_creation_input_tokens": 0, "output_tokens": self.output,
                })),
            },
        });
        let prompt = serde_json::json!({
            "type": "user", "sessionId": self.session,
            "uuid": format!("{}-u", self.message), "parentUuid": null,
            "timestamp": time(self.at + 2), "version": "2.1.335", "entrypoint": "cli",
            "message": {"content": "next"},
        });
        format!(
            "{api}
{block}
{prompt}
"
        )
    }

    /// The request record of the message in `run`.
    pub fn request(&self, run: &str) -> EventEnvelope {
        claude(run, &self.lines(), false).remove(0)
    }
}

/// A top-level message of session S.
pub fn message(id: &str, at: u32, input: u64, output: u64) -> Message<'_> {
    Message {
        session: "S",
        message: id,
        at,
        input,
        output,
        sidechain: false,
        usage: None,
    }
}

/// One cumulative Codex reading of thread S: its running totals at `at`,
/// as execution `id` reports them.
pub fn reading(run: &str, id: &str, at: i64, input: u64, output: u64) -> EventEnvelope {
    thread_reading(run, "S", id, at, input, output)
}

/// One cumulative Codex reading of `thread`.
pub fn thread_reading(
    run: &str,
    thread: &str,
    id: &str,
    at: i64,
    input: u64,
    output: u64,
) -> EventEnvelope {
    let log = format!(
        "{{\"type\":\"thread.started\",\"thread_id\":\"{thread}\"}}
{{\"timestamp_ms\":{at},\"type\":\"turn.completed\",\"model\":\"m\",\"effort\":\"low\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":{output}}}}}
",
    );
    parse_codex_jsonl(run, Some(id), "prod", None, "1", &log)
        .unwrap()
        .remove(0)
}

/// Declare that dataset `repo` records work items of
/// `gh:illusion-tech/demo`, as [`task`] names them.
pub fn declare(root: &Path, repo: &str) {
    declare_repository(root, repo, "gh:illusion-tech/demo");
}

/// Declare that dataset `repo` records work items of `repository`.
pub fn declare_repository(root: &Path, repo: &str, repository: &str) {
    let path = root.join(DATASETS_FILE);
    let mut file: serde_json::Value = std::fs::read_to_string(&path)
        .map(|text| serde_json::from_str(&text).unwrap())
        .unwrap_or_else(|_| serde_json::json!({"schema_version": 1, "datasets": {}}));
    file["datasets"][repo] = serde_json::json!({ "work_items": repository });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, file.to_string()).unwrap();
}

/// Append `events` to a Run of business repository `repo`, which this
/// declares ([`declare`]) first.
pub fn append(
    root: &Path,
    repo: &str,
    run_id: &str,
    events: &[EventEnvelope],
) -> Result<CommitReport, String> {
    declare(root, repo);
    DataRepo::new(root)
        .append(
            RunRef {
                repo,
                month: "2026-12",
                run_id,
            },
            events,
        )
        .map_err(String::from)
}

/// The Run file of `run_id` in business repository `repo`.
pub fn run_file(root: &Path, repo: &str, run_id: &str) -> PathBuf {
    root.join(format!("data/v1/repos/{repo}/runs/2026-12/{run_id}.jsonl"))
}

/// The directory of business repository `repo`.
pub fn repo_dir(root: &Path, repo: &str) -> PathBuf {
    root.join(format!("data/v1/repos/{repo}"))
}

/// The SQL of the synthetic ZCode session store of
/// `tests/fixtures/zcode-session/`, by file name.
pub fn zcode_sql(name: &str) -> &'static str {
    match name {
        "schema.sql" => include_str!("../fixtures/zcode-session/schema.sql"),
        "rows.sql" => include_str!("../fixtures/zcode-session/rows.sql"),
        "turn-ended.sql" => include_str!("../fixtures/zcode-session/turn-ended.sql"),
        "real-result.sql" => include_str!("../fixtures/zcode-session/real-result.sql"),
        other => panic!("no SQL file `{other}` in the ZCode fixture"),
    }
}

/// Build the synthetic ZCode session store in `dir` from its schema and its
/// rows, run `more` SQL after them, and give its path. The store is closed
/// before the path is returned.
pub fn zcode_store(dir: &Path, more: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("db.sqlite");
    let _ = std::fs::remove_file(&path);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection.execute_batch(zcode_sql("schema.sql")).unwrap();
    connection.execute_batch(zcode_sql("rows.sql")).unwrap();
    if !more.is_empty() {
        connection.execute_batch(more).unwrap();
    }
    path
}

/// The SQL of the synthetic OpenCode session store of
/// `tests/fixtures/opencode-session/`, by file name.
pub fn opencode_sql(name: &str) -> &'static str {
    match name {
        "schema.sql" => include_str!("../fixtures/opencode-session/schema.sql"),
        "rows.sql" => include_str!("../fixtures/opencode-session/rows.sql"),
        "msg-settled.sql" => include_str!("../fixtures/opencode-session/msg-settled.sql"),
        "call-ended.sql" => include_str!("../fixtures/opencode-session/call-ended.sql"),
        "call-streaming.sql" => {
            include_str!("../fixtures/opencode-session/call-streaming.sql")
        }
        other => panic!("no SQL file `{other}` in the OpenCode fixture"),
    }
}

/// Build the synthetic OpenCode session store in `dir` from its schema and
/// its rows, run `more` SQL after them, and give its path. The store is
/// closed before the path is returned.
pub fn opencode_store(dir: &Path, more: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join("opencode.db");
    let _ = std::fs::remove_file(&path);
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(opencode_sql("schema.sql"))
        .unwrap();
    connection.execute_batch(opencode_sql("rows.sql")).unwrap();
    if !more.is_empty() {
        connection.execute_batch(more).unwrap();
    }
    path
}

/// Keeps a file unreadable for every other opener until dropped: a denied
/// permission on Unix, an exclusive share mode on Windows. `effective`
/// tells whether the platform enforces it, which it does not for root.
pub struct Unreadable {
    path: PathBuf,
    pub effective: bool,
    #[cfg(windows)]
    _handle: std::fs::File,
}

impl Unreadable {
    pub fn new(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
            Self {
                path: path.to_path_buf(),
                effective: std::fs::read(path).is_err(),
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let handle = std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(path)
                .unwrap();
            Self {
                path: path.to_path_buf(),
                effective: std::fs::read(path).is_err(),
                _handle: handle,
            }
        }
    }
}

impl Drop for Unreadable {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o644));
        }
        #[cfg(windows)]
        let _ = &self.path;
    }
}

/// Overwrite one page of a SQLite file, keeping its header.
pub fn damage_page(file: &Path, page: u64) {
    let conn = rusqlite::Connection::open(file).unwrap();
    let size: u64 = conn
        .query_row("PRAGMA page_size", [], |row| row.get(0))
        .unwrap();
    drop(conn);
    assert!(page > 1, "page 1 holds the header");
    let mut bytes = std::fs::read(file).unwrap();
    let start = usize::try_from((page - 1) * size).unwrap();
    let end = usize::try_from(page * size).unwrap();
    assert!(bytes.len() >= end, "the file holds page {page}");
    bytes[start..end].fill(0xA5);
    std::fs::write(file, bytes).unwrap();
}

/// Overwrite the schema of a SQLite file, keeping its 100-byte header.
pub fn damage_schema(file: &Path) {
    let mut bytes = std::fs::read(file).unwrap();
    let size = usize::from(u16::from_be_bytes([bytes[16], bytes[17]]));
    bytes[100..size].fill(0xA5);
    std::fs::write(file, bytes).unwrap();
}

/// The root page of a table or index of a SQLite file.
pub fn root_page(file: &Path, name: &str) -> u64 {
    rusqlite::Connection::open(file)
        .unwrap()
        .query_row(
            "SELECT rootpage FROM sqlite_master WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap()
}

/// Synthetic fully covered counter for testing attribution separately from
/// CLI coverage. Use positional IDs. Real Desktop imports emit deltas.
pub fn cover_reading(event: &mut EventEnvelope, ordinal: u64) {
    use agent_run_tracker::identity::{CODEX_DESKTOP, DesktopRecord};

    if let EventPayload::RequestCompleted {
        request_id,
        provenance,
        counter_stream: Some(stream),
        ..
    } = &mut event.payload
    {
        let RecordKey::CodexCli { anchor, .. } = RecordKey::decode(&event.ingest_event_id).unwrap()
        else {
            panic!("expected a CLI reading");
        };
        let key = RecordKey::CodexDesktop {
            anchor,
            record: DesktopRecord::Position(ordinal),
        };
        event.ingest_event_id = key.encode();
        *request_id = key.entity(&event.run_id);
        provenance.source = CODEX_DESKTOP.into();
        stream.source = CODEX_DESKTOP.into();
        stream.desktop_thread = None;
    }
}
