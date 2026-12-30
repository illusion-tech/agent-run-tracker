//! Workflow selection, without opening an import source or taking a lock.
//! The pointer may veto a destination. It never supplies a destination.
mod snapshot;

use super::*;
use agent_run_tracker::pin::PinStatus;
use serde_json::Value;

#[derive(clap::Args)]
pub(super) struct Query {
    #[arg(long, value_name = "TASK_ID")]
    task: String,
    #[arg(long)]
    harness: String,
    #[arg(long, required_if_eq("harness", capabilities::T3))]
    runtime: Option<String>,
    #[arg(long)]
    expect_run: Option<String>,
    #[arg(long, needs = &["expect_run"])]
    year_month: Option<String>,
}

type Code = &'static str;

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Check {
    #[default]
    NotChecked,
    Passed,
    Failed,
    Unavailable,
    NotApplicable,
}

use Check::*;

impl Check {
    fn tested(ok: bool) -> Self {
        if ok { Passed } else { Failed }
    }
}

#[derive(Clone, Default, Serialize, PartialEq)]
struct Checks {
    worktree: Check,
    pointer_binding: Check,
    config: Check,
    dataset: Check,
    work_item: Check,
    record: Check,
    pin: Check,
    harness: Check,
    runtime: Check,
    capabilities: Check,
    deferred: Check,
}

#[derive(Clone, Serialize, PartialEq)]
struct Pointer {
    state: Code,
    run_id: Option<String>,
    year_month: Option<String>,
    task_linked: Option<bool>,
    expected_match: Option<bool>,
}

#[derive(Clone, Default, Serialize, PartialEq)]
struct Deferred {
    matches: Vec<Value>,
    unverified: usize,
}

#[derive(Clone, PartialEq)]
struct Report {
    checks: Checks,
    pointer: Pointer,
    dataset: String,
    declared: Option<String>,
    capabilities: Value,
    art_pin: Option<Value>,
    deferred: Option<Deferred>,
    issues: Vec<Code>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Start,
    VerifyOwner,
    ResumeCandidate,
    Occupied,
    ReviewCleanup,
    ReviewHandoff,
    ReviewDeferred,
    Stop,
}

use Decision::*;

impl Decision {
    fn action(self, reason: Code) -> Value {
        let (kind, requires): (&str, &[&str]) = match self {
            Start => ("start_run", &["tracking_authorized", "recheck_on_write"]),
            ResumeCandidate => (
                "verify_session",
                &[
                    "original_receipt",
                    "independent_continuity_evidence",
                    "recheck_on_write",
                ],
            ),
            VerifyOwner => (
                "verify_owner",
                &["original_receipt", "independent_continuity_evidence"],
            ),
            Occupied => ("use_separate_worktree", &["independent_work"]),
            ReviewCleanup => (
                "verify_before_clear_ended",
                &["owner_confirmed", "terminal_rechecked", "expected_run_id"],
            ),
            ReviewHandoff => (
                "review_handoff",
                &["original_evidence", "release_confirmed", "recheck_on_write"],
            ),
            ReviewDeferred => (
                "review_deferred",
                &["owner_confirmed", "source_authorized", "recheck_on_write"],
            ),
            Stop => match reason {
                "lock_observed" | "run_changed_during_check" => ("wait_and_recheck", &[]),
                "pin_review_required" => ("verify_build", &[]),
                "unregistered_harness" | "unregistered_runtime" | "collection_unsupported" => {
                    ("check_capabilities", &[])
                }
                "config_unavailable" => ("verify_config", &[]),
                _ => ("verify_target", &[]),
            },
        };
        json!({"kind":kind,"requires":requires})
    }
}

impl Report {
    fn new(repo: &str, q: &Query) -> Result<Self, CliError> {
        let mut checks = Checks::default();
        let mut issues = Vec::new();
        let harness = agent_run_registry::harnesses()
            .map_err(|_| CliError::Runtime("registry_unavailable".into()))?;
        checks.harness = Check::tested(harness.check(&q.harness).is_ok());
        if checks.harness == Failed {
            issues.push("unregistered_harness");
        }
        if let Some(id) = &q.runtime {
            let runtimes = agent_run_registry::runtimes()
                .map_err(|_| CliError::Runtime("registry_unavailable".into()))?;
            checks.runtime = Check::tested(runtimes.check(id).is_ok());
            if checks.runtime == Failed {
                issues.push("unregistered_runtime");
            }
        }
        let mut capabilities = json!({
            "harness_id":(checks.harness==Passed).then_some(&q.harness),
            "runtime_id":q.runtime.as_ref().filter(|_|checks.runtime==Passed),
            "input_checked":false,"supported":null,"sources":null
        });
        if issues.is_empty() {
            let readers = capabilities::readers(&q.harness, q.runtime.as_deref());
            checks.capabilities = Check::tested(!readers.is_empty());
            if readers.is_empty() {
                issues.push("collection_unsupported");
            }
            capabilities["supported"] = json!(!readers.is_empty());
            capabilities["sources"] = Value::Array(readers);
        }
        Ok(Self {
            checks,
            issues,
            capabilities,
            dataset: repo.to_owned(),
            declared: None,
            art_pin: None,
            deferred: None,
            pointer: Pointer {
                state: "not_checked",
                run_id: None,
                year_month: None,
                task_linked: None,
                expected_match: None,
            },
        })
    }

    fn pin(&mut self, root: &Path) {
        let pin = pin::check_remote_head_local(root, &version::build().local());
        self.checks.pin = match pin.status {
            PinStatus::Matched => Passed,
            PinStatus::Absent => NotApplicable,
            PinStatus::Unconfirmed => Unavailable,
            PinStatus::Mismatched | PinStatus::Invalid => Failed,
        };
        if pin.needs_notice() {
            self.issues.push("pin_review_required");
        }
        // Invalid pin diagnostics can include private file contents.
        let reason = if pin.status == PinStatus::Invalid {
            Some("invalid_pin")
        } else {
            pin.reason.as_deref()
        };
        self.art_pin = Some(json!({
            "status":pin.status,"reason":reason,
            "version_match":pin.pinned.as_ref().map(|p|p.version==pin.local.version),
            "local":pin.local,"pinned":pin.pinned,"remote":pin.remote,"revision":pin.revision
        }));
    }

    fn print(self, opts: &GlobalOpts, q: &Query, (decision, reason): (Decision, Code)) {
        let mut reasons = vec![reason];
        reasons.extend(self.issues.into_iter().filter(|issue| *issue != reason));
        if opts.json {
            let output = json!({
                "ok":true,"preflight_schema_version":1,
                "art_version":env!("CARGO_PKG_VERSION"), "registry_version":agent_run_registry::VERSION,
                "decision":decision, "reasons":reasons,"actions":[decision.action(reason)],
                "target":{"data_repo_source":"explicit","repo_source":"explicit","repo":self.dataset,
                    "task":q.task,"declared_repository":self.declared},
                "pointer":self.pointer, "checks":self.checks, "art_pin":self.art_pin,
                "capabilities":self.capabilities,"deferred":self.deferred
            });
            println!("{output}");
        } else if !opts.quiet {
            let lang = opts.lang;
            let key = match decision {
                Start => "preflight-start",
                ResumeCandidate => "preflight-resume",
                VerifyOwner => "preflight-owner",
                Occupied => "preflight-occupied",
                ReviewCleanup => "preflight-cleanup",
                ReviewHandoff => "preflight-handoff",
                ReviewDeferred => "preflight-deferred",
                Stop => "preflight-stop",
            };
            println!("{}", lang.text(key));
            println!("{}  {}  {}", self.dataset, q.task, reasons.join(", "));
            if let (Some(id), Some(month)) = (self.pointer.run_id, self.pointer.year_month) {
                println!("{}  {id}  {month}", self.pointer.state);
            }
            if let Some(pin) = self.art_pin {
                println!(
                    "art {}  {}  {}",
                    env!("CARGO_PKG_VERSION"),
                    pin["status"].as_str().unwrap_or_default(),
                    pin["reason"].as_str().unwrap_or_default()
                );
            }
            if let Some(rows) = self.deferred {
                for row in rows.matches {
                    println!(
                        "{}  {}  {}",
                        lang.text("preflight-earlier"),
                        row["run_id"],
                        row["year_month"]
                    );
                }
            }
            println!("{}", lang.text("preflight-advisory"));
        }
    }
}

pub(super) fn execute(cwd: &Path, opts: &GlobalOpts, q: Query) -> Result<(), CliError> {
    let invalid = |code: Code| CliError::Validation(code.into()).coded(code);
    let (Some(path), Some(repo)) = (opts.data_repo.as_deref(), opts.repo.as_deref()) else {
        return Err(invalid("explicit_target_required"));
    };
    validate_repo_key(repo).map_err(|_| invalid("invalid_repo_key"))?;
    parse_work_item(&q.task).map_err(|_| invalid("invalid_work_item"))?;
    if let Some(id) = &q.expect_run {
        validate_run_id(id).map_err(|_| invalid("invalid_expected_run"))?;
    }
    if let Some(month) = &q.year_month {
        validate_year_month(month).map_err(|_| invalid("invalid_year_month"))?;
    }
    let initial = Report::new(repo, &q)?;
    let (report, outcome) = snapshot::assess(cwd, path, &q, initial);
    report.print(opts, &q, outcome);
    Ok(())
}
