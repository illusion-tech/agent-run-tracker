//! What an end of a Run may declare, decided once for `art run readiness`
//! and for the end itself, which checks it again under the Run file lock.
//!
//! Three questions stay apart: whether the Run can end, whether its evidence
//! supports `complete`, and what was measured. `art run end` keeps accepting
//! an unmeasured `complete`; only `--require-ready` refuses it.

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use agent_run_tracker::config::{UserConfig, current_git_dir};
use agent_run_tracker::deferred;
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::layout::repos_dir;
use agent_run_tracker::outcomes::{ToolGap, ToolGapState, tool_gap_counts};
use agent_run_tracker::pending_state::{self, Evidence, ImportPending, TailCheck};
use agent_run_tracker::schema::{Completeness, has_declared_usage_gap};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::store::metrics::Estimate;
use agent_run_tracker::store::run_state::{Measurement, RunState};
use agent_run_tracker::write::resolve_run_file;
use serde::Serialize;
use serde_json::{Value, json};

use super::run_end::{self, Outcome};
use super::{CliError, GlobalOpts, RunSelection, now_ms};

const MISSING_USAGE: &str = "missing_usage";
const INCOMPLETE_USAGE: &str = "incomplete_usage";

/// What the Run file and the local records say about unfinished work.
pub(super) struct Facts<'a> {
    pub checkpoint: Option<&'a crate::checkpoint::Check>,
    pub tools: &'a [ToolGap],
    pub imports: &'a [ImportPending],
    /// Only `art run finalize` can end the Run as complete.
    pub deferred: bool,
}

impl Facts<'_> {
    fn open_imports(&self) -> usize {
        self.imports.iter().filter(|import| import.open()).count()
    }

    fn models_open(&self) -> bool {
        self.imports
            .iter()
            .any(|import| import.evidence != Evidence::Confirmed || import.pending_requests > 0)
    }

    fn tools_open(&self) -> bool {
        self.imports
            .iter()
            .any(|import| import.evidence == Evidence::Confirmed && import.pending_tools > 0)
    }

    /// The rules every new end obeys. Returns the outcome as it is recorded.
    pub fn admit(&self, cli: &GlobalOpts, id: &str, outcome: Outcome) -> Result<Outcome, CliError> {
        if self.deferred && outcome.completeness == Completeness::Complete {
            return Err(CliError::Validation(format!(
                "Run `{id}` 已推迟收尾，只有 art run finalize 能以 complete 结束它；请用 art run finalize --run {id}，或以 partial 或 unknown 结束 (deferred_run_needs_finalize)"
            )));
        }
        outcome.check_tools(cli, self.tools)?;
        self.check_pending(id, outcome)
    }

    /// Check a declared end against what the imports of this worktree left
    /// pending (`pending_state`), under the Run's file lock and the lock of
    /// its record. Pending model units or unconfirmed selections need an
    /// explicit missing-response declaration. A confirmed tool-only gap is
    /// separate. `uncollected_tail` needs everything pending to be the tail
    /// of its file, and brings `missing_response_records` with it, which
    /// releases that do not know the tail read as missing usage.
    fn check_pending(&self, run_id: &str, mut outcome: Outcome) -> Result<Outcome, CliError> {
        let reasons = outcome.gap_reason.as_deref();
        if pending_state::names_uncollected_tail(reasons) {
            match TailCheck::of(self.imports) {
                TailCheck::Tail => {}
                TailCheck::Unrecorded => {
                    return Err(CliError::Validation(format!(
                        "本工作树没有导入 Run `{run_id}` 的记录，无法核对 uncollected_tail (uncollected_tail_unrecorded)"
                    )));
                }
                TailCheck::Unconfirmed(n) => {
                    return Err(CliError::Validation(format!(
                        "Run `{run_id}` 有 `{n}` 个文件或区间的未完成记录未经确认或已过时，请重新导入这些区间后再核对 uncollected_tail (uncollected_tail_unconfirmed)"
                    )));
                }
                TailCheck::NothingPending => {
                    return Err(CliError::Validation(format!(
                        "Run `{run_id}` 最近一次导入的各文件与区间都没有未完成项，不必声明 uncollected_tail (uncollected_tail_nothing_pending)"
                    )));
                }
                TailCheck::NotTail(n) => {
                    return Err(CliError::Validation(format!(
                        "Run `{run_id}` 有 `{n}` 个区间的未完成项不只属于末条请求。仅工具待定时用 pending_tool_result，缺请求时用 missing_response_records (uncollected_tail_not_tail)"
                    )));
                }
            }
            if !pending_state::names(reasons, pending_state::MISSING_RESPONSE_RECORDS) {
                outcome.gap_reason = Some(match reasons {
                    Some(declared) => {
                        format!("{},{declared}", pending_state::MISSING_RESPONSE_RECORDS)
                    }
                    None => pending_state::MISSING_RESPONSE_RECORDS.to_owned(),
                });
            }
        }
        // A confirmed tail can contain a pending request and a pending tool.
        // Keep both declarations even when no tool event is publishable yet.
        let reasons = outcome.gap_reason.as_deref();
        let missing = pending_state::names(reasons, pending_state::MISSING_RESPONSE_RECORDS);
        let open = self.open_imports();
        let declared_tool = pending_state::names(reasons, pending_state::PENDING_TOOL_RESULT);
        let unresolved = pending_state::names(reasons, pending_state::UNRESOLVED_TOOL_RESULTS);
        if open > 0
            && (outcome.completeness != Completeness::Partial
                || (!missing && (self.models_open() || !(declared_tool || unresolved))))
        {
            return Err(CliError::Validation(format!(
                "Run `{run_id}` 最近一次导入在 `{open}` 个文件或区间留有未完成项或未经确认的记录。请重新导入，或以 --completeness partial 结束。仅工具待定时用 --gap-reason pending_tool_result，缺请求或证据未经确认时用 missing_response_records (pending_units_at_end)"
            )));
        }
        // Keep this separate even if the same Run also has a scoped snapshot.
        if self.tools_open() && !declared_tool {
            outcome.gap_reason = Some(format!(
                "{},{}",
                reasons.unwrap_or_default(),
                pending_state::PENDING_TOOL_RESULT
            ));
        }
        Ok(outcome)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Prevents {
    End,
    Complete,
}

#[derive(Debug, Serialize)]
struct Blocker {
    code: &'static str,
    prevents: Prevents,
    /// Whether `art run end` refuses it without `--require-ready`.
    enforced: bool,
}

/// The answer for one Run at one moment. It never changes a record.
pub(super) struct Readiness {
    blockers: Vec<Blocker>,
    /// Gap reasons a truthful partial end names, empty when none is known.
    reasons: Vec<String>,
    unmeasured: bool,
    deferred: bool,
    ended: bool,
    report: Value,
}

impl Readiness {
    pub fn new(id: &str, facts: &Facts<'_>, state: &RunState, started_at_ms: i64) -> Self {
        let run = &state.run;
        let ended = run.end_declaration.is_some();
        let unmeasured = state.measurement == Measurement::Unmeasured;
        let inexact = state.measurement == Measurement::Measured
            && !matches!(
                state.metric_coverage.total_tokens.estimate,
                Estimate::Exact(_)
            );
        // The attempts themselves are counted in `tool_gaps`.
        let tool_codes = [
            ToolGapState::Pending,
            ToolGapState::Unknown,
            ToolGapState::Conflict,
        ]
        .map(ToolGapState::code);
        let derived: Vec<&str> = run
            .gap_reason
            .iter()
            .flat_map(|codes| codes.split(','))
            .map(str::trim)
            .filter(|code| {
                // Desktop never records latency. It remains unknown even
                // when the verified interval covers every request.
                !code.is_empty()
                    && (facts.tools.is_empty() || !tool_codes.contains(code))
                    && !(facts.checkpoint.is_some() && *code == "missing_request_latency")
            })
            .collect();

        let mut blockers = Vec::new();
        let mut block = |present: bool, code, prevents, enforced| {
            if present {
                blockers.push(Blocker {
                    code,
                    prevents,
                    enforced,
                });
            }
        };
        block(ended, "run_already_ended", Prevents::End, true);
        block(
            !ended && run.task_ids.is_empty(),
            "run_without_work_item",
            Prevents::End,
            true,
        );
        block(
            !ended && now_ms() < started_at_ms,
            "run_clock",
            Prevents::End,
            true,
        );
        block(
            facts.deferred && !ended,
            "deferred_run_needs_finalize",
            Prevents::Complete,
            true,
        );
        block(
            !facts.tools.is_empty(),
            "unresolved_tools_at_end",
            Prevents::Complete,
            true,
        );
        block(
            facts.open_imports() > 0,
            "pending_units_at_end",
            Prevents::Complete,
            true,
        );
        let guarded = facts.checkpoint.is_some();
        block(unmeasured, "unmeasured_run", Prevents::Complete, guarded);
        let checkpoint_blocker = facts.checkpoint.and_then(|c| {
            if c.tasks != run.task_ids.iter().cloned().collect() {
                Some("checkpoint_scope_changed")
            } else {
                c.blocker
            }
        });
        if let Some(code) = checkpoint_blocker {
            block(true, code, Prevents::Complete, true);
        }
        block(inexact, INCOMPLETE_USAGE, Prevents::Complete, guarded);
        block(
            !derived.is_empty(),
            "coverage_gaps",
            Prevents::Complete,
            guarded,
        );

        let mut reasons: Vec<String> = Vec::new();
        let mut name = |present: bool, code: &str| {
            if present && !reasons.iter().any(|known| known == code) {
                reasons.push(code.to_owned());
            }
        };
        name(
            facts.models_open() || facts.deferred,
            pending_state::MISSING_RESPONSE_RECORDS,
        );
        // A tail of tools alone leaves every token count proven, and naming
        // a missing response would withdraw them.
        name(
            facts.models_open() && TailCheck::of(facts.imports) == TailCheck::Tail,
            pending_state::UNCOLLECTED_TAIL,
        );
        name(facts.tools_open(), pending_state::PENDING_TOOL_RESULT);
        name(
            !facts.tools.is_empty(),
            pending_state::UNRESOLVED_TOOL_RESULTS,
        );
        if let Some(code) = checkpoint_blocker {
            name(true, code);
        }
        if unmeasured && !has_declared_usage_gap(Some(&reasons.join(","))) {
            reasons.push(MISSING_USAGE.to_owned());
        }
        // Reports derive these gaps from the records and drop them once a late
        // import closes them, while a declared reason stays. Name them only
        // when the end has no other reason to give. A tail that the records
        // derive, as for a hosted turn still running, is not the local proof
        // that an end needs to declare one (`check_pending`). With that proof
        // there would be a reason above, so name the missing responses.
        if reasons.is_empty() {
            for &code in &derived {
                let code = if code == pending_state::UNCOLLECTED_TAIL {
                    pending_state::MISSING_RESPONSE_RECORDS
                } else {
                    code
                };
                if !reasons.iter().any(|known| known == code) {
                    reasons.push(code.to_owned());
                }
            }
        }
        if inexact && reasons.is_empty() {
            reasons.push(INCOMPLETE_USAGE.to_owned());
        }

        let can_end = !blockers.iter().any(|b| b.prevents == Prevents::End);
        let can_declare_complete = blockers.is_empty();
        let imports: Vec<Value> = facts
            .imports
            .iter()
            .map(|import| {
                // The recorded file is a local path and stays out.
                json!({
                    "adapter": import.selection.adapter,
                    "since_ms": import.selection.since_ms,
                    "until_ms": import.selection.until_ms,
                    "evidence": import.evidence,
                    "pending_requests": import.pending_requests,
                    "pending_tools": import.pending_tools,
                    "tail_only": import.tail_only,
                })
            })
            .collect();
        let mut confirm = Vec::new();
        if !ended {
            confirm.extend(["outcome_status", "all_work_imported"]);
            if state.measurement == Measurement::Measured
                && facts.imports.is_empty()
                && facts.checkpoint.is_none()
            {
                confirm.push("pending_units_unrecorded");
            }
            if matches!(state.measurement, Measurement::CoveredByAncestor { .. }) {
                confirm.push("ancestor_summary_scope");
            }
        }
        let suggested = can_end.then(|| {
            if can_declare_complete {
                json!({"completeness": Completeness::Complete, "gap_reason": null})
            } else {
                json!({"completeness": Completeness::Partial, "gap_reason": reasons.join(",")})
            }
        });
        let mut report = json!({
            "ok": true,
            "run_id": id,
            "task_ids": run.task_ids,
            "parent_run_id": state.parent_run_id,
            "state": if ended { "ended" } else if facts.deferred { "deferred" } else { "open" },
            "can_end": can_end,
            "can_declare_complete": can_declare_complete,
            "blockers": blockers,
            "suggested_declaration": suggested,
            "needs_confirmation": confirm,
            "pending": {
                "recorded": !facts.imports.is_empty(),
                "requests": facts.imports.iter().map(|i| i.pending_requests).sum::<usize>(),
                "tools": facts.imports.iter().map(|i| i.pending_tools).sum::<usize>(),
                "unconfirmed": evidence(facts.imports, Evidence::Unconfirmed),
                "stale": evidence(facts.imports, Evidence::Stale),
                "imports": imports,
            },
            "tool_gaps": tool_gap_counts(facts.tools),
            "end_declaration": run.end_declaration.as_ref().map(|end| json!({
                "status": run.status,
                "ended_at_ms": end.ended_at_ms,
                "completeness": end.completeness,
                "gap_reason": end.gap_reason,
                "tool_gaps": end.tool_gaps,
            })),
            "coverage": coverage(state),
            "metric_coverage": state.metric_coverage,
        });
        if let Some(check) = facts.checkpoint {
            report["checkpoint"] = check.summary.clone();
            report["checkpoint"]["verification"] = json!(checkpoint_blocker.unwrap_or("verified"));
        }
        Self {
            blockers,
            reasons,
            unmeasured,
            deferred: facts.deferred,
            ended,
            report,
        }
    }

    /// `--require-ready`: the declaration must not hide a gap ART knows.
    /// `unknown` hides none.
    pub fn require(self, id: &str, outcome: &Outcome) -> Result<(), CliError> {
        let reason = outcome.gap_reason.as_deref();
        let honest = match outcome.completeness {
            Completeness::Complete => self.blockers.is_empty(),
            Completeness::Partial => {
                reason.is_some_and(|text| !text.trim().is_empty())
                    && (!(self.unmeasured || self.deferred) || has_declared_usage_gap(reason))
            }
            Completeness::Unknown => true,
        };
        if honest {
            return Ok(());
        }
        let reasons = if self.reasons.is_empty() {
            "specific_gap".to_owned()
        } else {
            self.reasons.join(",")
        };
        Err(CliError::Validation(format!(
                "Run `{id}` 的声明与已知证据不符，未写入终态。请补导用量，或以 --completeness partial --gap-reason `{reasons}` 结束 (run_not_ready)"
            ))
            .details(self.report)
            .coded("run_not_ready"))
    }

    fn print(&self, cli: &GlobalOpts) {
        if cli.json {
            println!("{}", self.report);
            return;
        }
        if cli.quiet {
            return;
        }
        let lang = cli.lang;
        let answer = |yes: bool| lang.text(if yes { "answer-yes" } else { "answer-no" });
        let field = |key: &str, value: &dyn std::fmt::Display| lang.field(key, 22, value);
        println!(
            "{}",
            msg!(
                lang,
                "readiness-title",
                run = self.report["run_id"].as_str().unwrap_or_default()
            )
        );
        let blocked = |by| self.blockers.iter().any(|b| b.prevents == by);
        field("readiness-can-end", &answer(!blocked(Prevents::End)));
        field("readiness-complete", &answer(self.blockers.is_empty()));
        let coverage = &self.report["coverage"];
        field(
            "readiness-measurement",
            &measurement_text(cli, &coverage["measurement"]),
        );
        for (key, state) in [
            ("readiness-exact", "exact"),
            ("readiness-lower-bound", "lower_bound"),
            ("readiness-unknown", "unknown"),
        ] {
            field(key, &list(&coverage["metrics"][state]));
        }
        let pending = &self.report["pending"];
        field(
            "readiness-pending",
            &msg!(
                lang,
                "readiness-pending-counts",
                requests = pending["requests"].as_u64().unwrap_or_default(),
                tools = pending["tools"].as_u64().unwrap_or_default(),
                stale = pending["stale"].as_u64().unwrap_or_default()
                    + pending["unconfirmed"].as_u64().unwrap_or_default()
            ),
        );
        if !self.blockers.is_empty() {
            let codes: Vec<_> = self.blockers.iter().map(|b| b.code).collect();
            field("readiness-blockers", &codes.join(", "));
        }
        if !self.ended {
            field(
                "readiness-confirm",
                &list(&self.report["needs_confirmation"]),
            );
        }
        let suggested = &self.report["suggested_declaration"];
        if let Some(completeness) = suggested["completeness"].as_str() {
            let reason = suggested["gap_reason"]
                .as_str()
                .map(|codes| format!(" --gap-reason {codes}"))
                .unwrap_or_default();
            field(
                "readiness-suggested",
                &format!("--completeness {completeness}{reason}"),
            );
        }
    }
}

fn evidence(imports: &[ImportPending], kind: Evidence) -> usize {
    imports.iter().filter(|i| i.evidence == kind).count()
}

fn list(codes: &Value) -> String {
    let codes: Vec<_> = codes
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if codes.is_empty() {
        "-".to_owned()
    } else {
        codes.join(", ")
    }
}

pub(super) fn measurement_text(cli: &GlobalOpts, measurement: &Value) -> String {
    match measurement["state"].as_str() {
        Some("measured") => cli.lang.text("measured-run"),
        Some("covered_by_ancestor") => msg!(
            cli.lang,
            "covered-by-ancestor",
            run = measurement["run_id"].as_str().unwrap_or_default()
        ),
        _ => cli.lang.text("unmeasured-run"),
    }
}

/// What the records prove now, apart from what the end declared.
pub(super) fn coverage(state: &RunState) -> Value {
    let mut names = json!({"exact": [], "lower_bound": [], "unknown": [], "not_applicable": []});
    let metrics = json!(state.metric_coverage);
    for (name, metric) in metrics.as_object().into_iter().flatten() {
        // `cost_by_basis` maps to further metrics and has no state itself.
        if let Some(found) = metric["state"].as_str()
            && let Some(names) = names[found].as_array_mut()
        {
            names.push(json!(name));
        }
    }
    // The coverage of a Run without an end is what its start declared.
    let ended = state.run.end_declaration.is_some();
    json!({
        "completeness": state.run.completeness.as_ref().filter(|_| ended),
        "gap_reason": state.run.gap_reason,
        "measurement": state.measurement,
        "total_tokens": metrics["total_tokens"],
        "metrics": names,
    })
}

/// Project the dataset in memory. The configured cache is left alone.
pub(super) fn project(root: &Path, repo: &str, id: &str) -> Result<RunState, CliError> {
    let mut db = TelemetryDb::open_in_memory()?;
    db.load_repo_dir(&repos_dir(root).join(repo))
        .map_err(CliError::projection)?;
    db.run_state(id)?
        .ok_or_else(|| CliError::Runtime(format!("数据集中没有 Run `{id}`")).coded("run_not_found"))
}

/// `art run readiness`. It takes no lock and writes nothing.
pub(super) fn show(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    run: Option<String>,
    month: Option<String>,
    files: &[std::path::PathBuf],
) -> Result<(), CliError> {
    const ATTEMPTS: usize = 3;
    let target = RunSelection {
        run,
        expect_run: None,
        year_month: month,
    }
    .resolve(cwd, cfg, cli)?;
    let active = target.active.as_ref().map(|active| &active.run);
    let id = target.id.as_str();
    let path = resolve_run_file(&target.root, &target.repo, &target.month, id)?;
    let read = || {
        fs::read_to_string(&path).map_err(|err| match err.kind() {
            ErrorKind::NotFound => CliError::Runtime(format!(
                "找不到 Run `{id}` 在 `{}` 的记录，请核对 --run、--repo 与 --year-month (run_not_found)",
                target.month
            )).coded("run_not_found"),
            _ => CliError::Runtime(format!("读取 {} 失败: {err}", path.display())),
        })
    };
    let git_dir = current_git_dir(cwd).ok();
    let common = git_dir.as_deref().and_then(|dir| common_git_dir(dir).ok());
    let local = || -> Result<_, CliError> {
        let imports = match git_dir.as_deref() {
            Some(dir) => pending_state::load(dir, id)?,
            None => Vec::new(),
        };
        let deferred = match common.as_deref() {
            Some(common) => deferred::exists(common, id)?,
            None => false,
        };
        let checkpoint = crate::checkpoint::check(&target.root, &target.repo, id, files, cli)?;
        Ok((imports, deferred, checkpoint))
    };
    // Without a lock, an answer counts only if nothing moved meanwhile.
    for _ in 0..ATTEMPTS {
        let contents = read()?;
        let before = local()?;
        let state = project(&target.root, &target.repo, id)?;
        if read()? != contents || local()? != before {
            continue;
        }
        let (started_at_ms, tools) = run_end::recorded_start(&path, &contents, id, active)?;
        let facts = Facts {
            checkpoint: before.2.as_ref(),
            tools: &tools,
            imports: &before.0,
            deferred: before.1,
        };
        Readiness::new(id, &facts, &state, started_at_ms).print(cli);
        return Ok(());
    }
    Err(CliError::Runtime(format!(
        "Run `{id}` 在预检期间持续变化，请在写入停止后重试 (run_changed_during_check)"
    ))
    .coded("run_changed_during_check"))
}
