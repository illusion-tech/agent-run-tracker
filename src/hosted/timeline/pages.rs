//! Project a bounded set of private T3 headers and activity pages into
//! the same timeline used for preview and append. Only CLI arguments grant
//! access to files. A plan cannot acquire a Run or issue a selection.
use super::{
    ANTIGRAVITY_RUNTIME, CLAUDE, CODEX, Delegation, Item, Plan, Reason, Run, Step, Thread,
    antigravity, claude, launch_id, runtime, usable,
};
use crate::{CliError, GlobalOpts, RunTarget, WriteError};
use agent_run_tracker::identity::{PublicAnchor, TranscriptRecord};
use serde::{Deserialize, de::IgnoredAny};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Request {
    #[serde(rename = "schema_version")]
    version: u32,
    from_ordinal: u64,
    to_ordinal: u64,
    pages: Vec<Page>,
    bindings: Vec<Binding>,
    delegation: Option<Delegation>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Page {
    thread: Thread,
    #[serde(default)]
    recent_runs: Vec<Header>,
    #[serde(default)]
    items: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Header {
    run_id: String,
    ordinal: u64,
    provider_instance_id: String,
    status: String,
    // A host model switch has no bearing on the engine or launch identity.
    #[serde(rename = "model")]
    _model: Option<IgnoredAny>,
    #[serde(rename = "executedModel")]
    _executed: Option<IgnoredAny>,
}

// No Run exists yet. Verify native identities with the import readers,
// without constructing events, a mock target or a data repository.
#[derive(Default)]
pub(super) struct Identities {
    codex: HashSet<PublicAnchor>,
    pub(super) codex_commands: super::CodexCommands,
    claude: HashSet<TranscriptRecord>,
    planners: HashSet<(String, u64)>,
    sends: HashSet<PublicAnchor>,
}

impl Identities {
    pub(super) fn check(
        &mut self,
        plan: &Plan,
        run: &Run,
        items: &[&Item],
        file: &Path,
        raw: &str,
        diagnostic: Option<&str>,
    ) -> Result<String, Reason> {
        match run.engine() {
            Some(CODEX) => {
                let launch = plan
                    .codex(run, items, raw, &mut self.codex_commands)?
                    .launch;
                let turn = launch.turn.ok_or(Reason::Turn)?;
                if !self.codex.insert(turn.native_turn) {
                    return Err(Reason::Claim);
                }
                Ok(launch.session_id)
            }
            Some(CLAUDE) => {
                let (session, records) = claude::identities(raw, items, diagnostic)?;
                if records.into_iter().any(|id| !self.claude.insert(id)) {
                    return Err(Reason::Claim);
                }
                Ok(session)
            }
            Some(ANTIGRAVITY_RUNTIME) => {
                let selected = antigravity::resolve(run, file, raw, items, diagnostic)?;
                // Native steps belong to the conversation, even when two
                // provider instances point at the same file.
                if selected.send.is_some_and(|id| !self.sends.insert(id))
                    || selected
                        .steps
                        .iter()
                        .any(|&(step, _)| !self.planners.insert((selected.session.clone(), step)))
                {
                    return Err(Reason::Claim);
                }
                Ok(selected.session)
            }
            _ => Err(Reason::Runtime),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Row {
    run_id: Option<String>,
    item_id: String,
    #[serde(rename = "type")]
    kind: String,
    visibility: Option<String>,
}

impl Row {
    fn local(&self) -> bool {
        self.visibility.as_deref().is_none_or(|v| v == "local")
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Binding {
    ordinal: u64,
    driver_kind: Option<String>,
    source: Option<String>,
    session_id: Option<String>,
    item_id: Option<String>,
    acp_log: Option<String>,
    compaction_log: Option<String>,
    #[serde(default)]
    steps: Vec<Step>,
}

// Only numerical locations may accompany the ordinary redacted diagnostics.
pub(super) fn at(cli: &GlobalOpts, ordinal: u64, error: CliError) -> CliError {
    if let CliError::Detailed(WriteError::Validation(message), mut details) = error {
        details["ordinal"] = json!(ordinal);
        let text = if cli.json {
            message
        } else {
            msg!(
                cli.lang,
                "host-launch-error",
                ordinal = ordinal,
                detail = message
            )
        };
        CliError::Detailed(WriteError::Validation(text), details)
    } else {
        error
    }
}

fn sources(args: Vec<PathBuf>) -> Result<(BTreeMap<String, usize>, Vec<PathBuf>), Reason> {
    let mut named = BTreeMap::new();
    let mut args = args.into_iter();
    while let Some(label) = args.next() {
        let name = label
            .into_os_string()
            .into_string()
            .map_err(|_| Reason::Range)?;
        let path = args.next().ok_or(Reason::Range)?;
        if !(1..=64).contains(&name.len())
            || !name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || named.insert(name, path).is_some()
        {
            return Err(Reason::Range);
        }
    }
    let (mut index, mut files) = (BTreeMap::new(), Vec::new());
    for (name, path) in named {
        index.insert(name, files.len());
        files.push(path);
    }
    Ok((index, files))
}

struct Merged {
    thread: Thread,
    launches: BTreeMap<u64, Header>,
    items: HashMap<String, Vec<Item>>,
}

impl Request {
    fn merge(&mut self, cli: &GlobalOpts) -> Result<Merged, CliError> {
        let current = self
            .pages
            .first()
            .ok_or_else(|| Reason::Thread.error(cli))?
            .thread
            .clone();
        let mut launches = BTreeMap::<u64, Header>::new();
        let mut fresh = HashSet::new();
        let mut items = BTreeMap::<String, Row>::new();
        for (index, page) in self.pages.drain(..).enumerate() {
            let thread = &page.thread;
            if !usable(&thread.thread_id)
                || thread.thread_id != current.thread_id
                || thread.run_count > current.run_count
                || thread
                    .active_run_id
                    .as_ref()
                    .is_some_and(|id| ordinal(thread, id).is_none())
                || thread.run_count == current.run_count
                    && thread.active_run_id != current.active_run_id
            {
                return Err(Reason::Thread.error(cli));
            }
            for header in page.recent_runs {
                let n = header.ordinal;
                if n == 0
                    || n > thread.run_count
                    || header.run_id != launch_id(&thread.thread_id, n)
                    || !usable(&header.provider_instance_id)
                    || !thread.accepts_status(&header.run_id, &header.status)
                {
                    return Err(at(cli, n, Reason::Activity.error(cli)));
                }
                if !(self.from_ordinal..=self.to_ordinal).contains(&n) {
                    continue;
                }
                if index == 0 {
                    fresh.insert(n);
                }
                if let Some(prior) = launches.get(&n) {
                    if prior.provider_instance_id != header.provider_instance_id
                        || prior.status != header.status
                    {
                        return Err(at(cli, n, Reason::Changed.error(cli)));
                    }
                } else {
                    launches.insert(n, header);
                }
            }
            for row in page.items {
                if !row.item_id.starts_with("turn-item:provider:") {
                    continue;
                }
                // Check each local reference against its own snapshot. Keep
                // ineligible copies until we know the overlap is consistent.
                let prior = items.get(&row.item_id);
                if (row.local()
                    && row
                        .run_id
                        .as_deref()
                        .is_some_and(|id| ordinal(thread, id).is_none()))
                    || prior.is_some_and(|old| {
                        old.run_id != row.run_id
                            || old.kind != row.kind
                            || old.local() != row.local()
                    })
                {
                    let run = row.run_id.as_deref().or_else(|| prior?.run_id.as_deref());
                    let err = Reason::Activity.error(cli);
                    return Err(match run.and_then(|id| ordinal(&current, id)) {
                        Some(n) => at(cli, n, err),
                        None => err,
                    });
                }
                if prior.is_none() {
                    items.insert(row.item_id.clone(), row);
                }
            }
        }
        // Check *all* overlaps before dropping stale, nonterminal launches.
        // Otherwise reordering two older pages could hide a contradiction.
        launches.retain(|n, h| {
            fresh.contains(n)
                || matches!(
                    h.status.as_str(),
                    "completed" | "failed" | "interrupted" | "cancelled"
                )
        });
        let mut by_run = HashMap::<String, Vec<Item>>::new();
        for row in items.into_values().filter(Row::local) {
            let Some(run_id) = row.run_id else { continue };
            by_run.entry(run_id.clone()).or_default().push(Item {
                item_id: row.item_id,
                run_id,
                kind: row.kind,
                visibility: None,
            });
        }
        Ok(Merged {
            thread: current,
            launches,
            items: by_run,
        })
    }
}

fn ordinal(thread: &Thread, id: &str) -> Option<u64> {
    let n = id.rsplit_once(':')?.1.parse().ok()?;
    (n > 0 && n <= thread.run_count && id == launch_id(&thread.thread_id, n)).then_some(n)
}

pub(super) fn project(
    input: &str,
    args: Vec<PathBuf>,
    first: Option<&RunTarget>,
    cli: &GlobalOpts,
) -> Result<(Plan, Vec<PathBuf>), CliError> {
    let mut request: Request =
        serde_json::from_str(input.strip_prefix('\u{feff}').unwrap_or(input))
            .map_err(|_| Reason::Format.error(cli))?;
    if request.version != 1 {
        return Err(Reason::Version.error(cli));
    }
    let (index, files) = sources(args).map_err(|r| r.error(cli))?;
    let Merged {
        thread,
        launches,
        items: mut by_run,
    } = request.merge(cli)?;
    let mut bindings = BTreeMap::new();
    for b in request.bindings {
        let n = b.ordinal;
        if !launches.contains_key(&n) || bindings.insert(n, b).is_some() {
            return Err(at(cli, n, Reason::Range.error(cli)));
        }
    }
    let mut recent_runs = Vec::new();
    let mut items = Vec::new();
    let mut drivers = HashMap::new();
    for (ordinal, h) in launches {
        let error = |r: Reason| at(cli, ordinal, r.error(cli));
        let lookup = |name: String| {
            index
                .get(&name)
                .copied()
                .ok_or_else(|| error(Reason::Range))
        };
        let mut run = Run {
            ordinal,
            run_id: h.run_id,
            provider_instance_id: h.provider_instance_id,
            status: h.status,
            driver_kind: None,
            file_index: None,
            acp_log_index: None,
            compaction_file_index: None,
            expected_session: None,
            command_items: HashSet::new(),
            instance_runtime: None,
            steps: Vec::new(),
        };
        if let Some(binding) = bindings.remove(&ordinal) {
            run.driver_kind = binding.driver_kind;
            run.file_index = binding.source.map(lookup).transpose()?;
            run.acp_log_index = binding.acp_log.map(lookup).transpose()?;
            run.compaction_file_index = binding.compaction_log.map(lookup).transpose()?;
            run.steps = binding.steps;
            run.expected_session = binding.session_id;
            let driver = run
                .driver_kind
                .as_deref()
                .unwrap_or(&run.provider_instance_id);
            let engine = runtime(driver).ok_or_else(|| error(Reason::Runtime))?;
            if runtime(&run.provider_instance_id).is_some() && driver != run.provider_instance_id
                || drivers
                    .insert(run.provider_instance_id.clone(), engine)
                    .is_some_and(|old| old != engine)
            {
                return Err(error(Reason::Runtime));
            }
            if run.file_index.is_some() {
                let prefix = format!("turn-item:provider:{driver}:native-item:");
                let rows = by_run.remove(&run.run_id).unwrap_or_default();
                if rows
                    .iter()
                    .any(|i| i.item_id.contains(":native-item:") && !i.item_id.starts_with(&prefix))
                {
                    return Err(error(Reason::Activity));
                }
                if run.engine() == Some(CODEX) {
                    let mut anchor = None;
                    for item in rows.into_iter().filter(|i| i.item_id.starts_with(&prefix)) {
                        if Some(&item.item_id) == binding.item_id.as_ref() {
                            anchor = Some(item);
                        } else if item.kind == "command_execution" {
                            run.command_items
                                .insert(item.item_id[prefix.len()..].to_owned());
                        }
                    }
                    items.push(anchor.ok_or_else(|| error(Reason::Activity))?);
                } else if binding.item_id.is_some() {
                    return Err(error(Reason::Activity));
                } else {
                    items.extend(rows.into_iter().filter(|i| i.item_id.starts_with(&prefix)));
                }
            } else if binding.item_id.is_some() || run.expected_session.is_some() {
                return Err(error(Reason::Range));
            }
        }
        recent_runs.push(run);
    }
    // Bindings can follow unmeasured launches of the same instance.
    for run in &mut recent_runs {
        run.instance_runtime = drivers.get(&run.provider_instance_id).copied();
    }
    Ok((
        Plan {
            schema_version: 5,
            run_id: first.map(|t| t.id.clone()).unwrap_or_default(),
            thread,
            from_ordinal: request.from_ordinal,
            to_ordinal: request.to_ordinal,
            recent_runs,
            items,
            delegation: request.delegation,
            task_interval: [0, 0],
        },
        files,
    ))
}

pub(super) fn describe(segments: &[Plan], result: &mut Value) {
    let mut gaps = Vec::new();
    let mut summary = Vec::new();
    for (index, segment) in segments.iter().enumerate() {
        let mut runs = segment.recent_runs.iter().peekable();
        let runtime = runs.peek().and_then(|r| r.segment_runtime());
        summary.push(json!({
            "index":index, "runtime_id":runtime,
            "from_ordinal":segment.from_ordinal,"to_ordinal":segment.to_ordinal,
            "run_id":(!segment.run_id.is_empty()).then_some(&segment.run_id),
        }));
        for ordinal in segment.from_ordinal..=segment.to_ordinal {
            let reason = match runs.next_if(|r| r.ordinal == ordinal) {
                None => "missing_launch",
                Some(r) if r.file_index.is_none() => "missing_source",
                Some(r) if r.engine() == Some(CODEX) && r.status != "completed" => {
                    "uncollected_tail"
                }
                Some(r) if r.engine() != Some(CODEX) => "partial_t3_turn",
                Some(_) => continue,
            };
            gaps.push(json!({"ordinal":ordinal, "reason":reason}));
        }
    }
    result["required_runs"] = json!(segments.len());
    result["segments"] = json!(summary);
    result["gaps"] = json!(gaps);
}

pub(super) fn print_summary(result: &Value, cli: &GlobalOpts) {
    cli.lang
        .field("host-required-runs", 18, &result["required_runs"]);
    cli.lang.field("host-segments", 18, &result["segments"]);
    cli.lang.field("host-plan-gaps", 18, &result["gaps"]);
}

pub(super) fn show_plan(segments: &[Plan], cli: &GlobalOpts) {
    let mut result = json!({"ok": true, "dry_run": true, "schema_version": 1});
    describe(segments, &mut result);
    if cli.json {
        println!("{result}");
    } else if !cli.quiet {
        print_summary(&result, cli);
    }
}
