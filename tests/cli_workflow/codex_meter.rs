//! #188 A04, A05, A08, A09 and A11. These processes and receipts are synthetic.
use super::{CX, MONTH, SESSION, Workspace, command, reject, reject_other, success, work_item};
use serde_json::{Value, json};
use std::{fs, process::Output};

const CLI: &str = "codex_cli_jsonl";
const NATIVE: &str = "codex_desktop_jsonl";

fn closed(w: &Workspace, task: &str) -> String {
    let run = success(w.start(&w.tree, task))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    run
}

struct Sample {
    run: String,
    proof: Value,
    log: String,
    primary: &'static str,
}

fn sample(run: &str, launch: &str, evidence: Value, log: String) -> Sample {
    Sample {
        run: run.to_owned(),
        log,
        primary: CLI,
        proof: json!({"schema_version":1,"run_id":run,
        "runtime_version":"0.179.0","instance_id":"private-engine","thread_id":SESSION,
        "session_id":SESSION,"launch_id":launch,"evidence":evidence}),
    }
}

fn fresh() -> Value {
    json!({"kind":"fresh"})
}
fn resume() -> Value {
    json!({"kind":"resume","predecessor_launch_id":"private-A","continuous":true,"prefix_included":true})
}

fn exec(run: &str, launch: &str, start: Value, turns: &[(u64, u64)]) -> Sample {
    let mut log = json!({"type":"thread.started","thread_id":SESSION}).to_string();
    for &(i, o) in turns {
        log.push('\n');
        log.push_str(
            &json!({"type":"turn.completed","usage":{"input_tokens":i,"output_tokens":o}})
                .to_string(),
        );
    }
    sample(
        run,
        launch,
        json!({"source":"exec","execution_id":format!("private-execution-{launch}"),"complete":true,"start":start}),
        log,
    )
}

fn rollout(w: &Workspace, run: &str, rows: &[(u64, u64, bool)]) -> Sample {
    let mut log=json!({"type":"session_meta","ordinal":0,"payload":{"id":SESSION,"session_id":SESSION,"cli_version":"0.179.0"}}).to_string();
    let mut requests = vec![];
    let mut ids = vec![];
    for (index, &(i, o, omitted)) in rows.iter().enumerate() {
        let id = format!("private-response-{index}");
        log.push('\n');
        log.push_str(&json!({"type":"token_usage_record","ordinal":index+1,"payload":{"thread_id":SESSION,"session_id":SESSION,"response_id":id,"model":"gpt-5.4","usage":{"input_tokens":i,"output_tokens":o}}}).to_string());
        requests.push(json!({"position":index+1,"response_id":id,"coverage":if omitted{"remote_compaction"}else{"included"}}));
        ids.push(id);
    }
    let text = fs::read_to_string(w.runs().join(format!("{run}.jsonl"))).unwrap();
    let time = |key: &str| {
        text.lines()
            .find_map(|l| serde_json::from_str::<Value>(l).unwrap()[key].as_i64())
            .unwrap()
    };
    sample(
        run,
        "private-A",
        json!({"source":"rollout","from":1,"to":rows.len(),"exhausted":true,"requests":requests,
        "run_inventory":{"started_at_ms":time("started_at_ms"),"ended_at_ms":time("ended_at_ms"),"exhausted":true,"response_ids":ids}}),
        log,
    )
}

impl Sample {
    fn call(&self, w: &Workspace, selection: Option<&str>) -> Output {
        self.collect(w, selection, |args| command(w, args))
    }
    fn collect(
        &self,
        w: &Workspace,
        selection: Option<&str>,
        invoke: impl FnOnce(&[&str]) -> Output,
    ) -> Output {
        let mut args = vec!["ingest"];
        if selection.is_none() {
            args.push("inspect");
        }
        let evidence = &self.proof["evidence"];
        let name = if evidence["source"] == "exec" {
            "exec"
        } else {
            "rollout"
        };
        let file = format!("{name}.jsonl");
        let proof = format!("{name}.json");
        fs::write(w.tree.join(&file), &self.log).unwrap();
        fs::write(w.tree.join(&proof), self.proof.to_string()).unwrap();
        args.extend([
            "codex",
            "--file",
            &file,
            "--run",
            &self.run,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
            "--evidence-file",
            &proof,
            "--primary-source",
            self.primary,
        ]);
        let to = evidence["to"].to_string();
        if let Some(execution) = evidence["execution_id"].as_str() {
            args.extend(["--execution-id", execution]);
        } else {
            args.extend(["--from-ordinal", "1", "--to-ordinal", &to]);
        }
        if let Some(sel) = selection {
            args.extend(["--expect-selection", sel]);
        } else {
            args.extend(["--harness", "openai/codex/cli"]);
        }
        invoke(&args)
    }
    fn append(&self, w: &Workspace) -> Value {
        let path = w.runs().join(format!("{}.jsonl", self.run));
        let before = fs::read(&path).unwrap();
        let preview = success(self.call(w, None));
        assert_eq!(fs::read(&path).unwrap(), before);
        let token = preview["selection"].as_str().unwrap();
        let result = success(self.call(w, Some(token)));
        assert_eq!(result["metering"], preview["metering"]);
        assert!(result["events_written"].as_u64().unwrap() > 0);
        assert_eq!(success(self.call(w, Some(token)))["events_written"], 0);
        let public = fs::read_to_string(path).unwrap();
        assert!(!public.contains("private-") && !public.contains("sel_"));
        result["metering"].clone()
    }
}

fn task(w: &Workspace, key: &str) -> Value {
    success(command(w, &["report", "task", &work_item(key)]))
}
fn amount(w: &Workspace, key: &str, expected: u64) -> Value {
    let report = task(w, key);
    assert_eq!(
        report["observed_input_tokens"].as_u64().unwrap_or(0)
            + report["observed_output_tokens"].as_u64().unwrap_or(0),
        expected,
        "{report}"
    );
    report
}

#[test]
fn a08_resume_uses_one_origin_and_all_later_turns_in_either_order() {
    for (turns, first, second, reverse) in [
        (vec![(300, 100), (225, 75)], 700, (750, 250), false),
        (vec![(525, 175)], 700, (750, 250), true),
        (vec![(300, 100), (300, 100)], 800, (825, 275), true),
    ] {
        let w = Workspace::new("codex-meter-order");
        let a = closed(&w, "one");
        let b = closed(&w, "two");
        let x = exec(&a, "private-A", fresh(), &turns);
        let y = exec(&b, "private-B", resume(), &[second]);
        if reverse {
            y.append(&w);
            amount(&w, "two", 0);
            x.append(&w);
        } else {
            x.append(&w);
            y.append(&w);
        }
        success(command(&w, &["validate"]));
        amount(&w, "one", first);
        let r = amount(&w, "two", 300);
        assert!(r["total_tokens"].is_null());
        assert_eq!(r["request_coverage"]["observed_request_count"], 0);
        assert!(r["request_coverage"]["exact_request_count"].is_null());
    }
}

#[test]
fn a09_unproven_first_turn_never_enters_lower_bound() {
    let w = Workspace::new("codex-meter-origin");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let mut y = exec(
        &b,
        "private-B",
        json!({"kind":"unknown"}),
        &[(525, 175), (30, 10)],
    );
    let p = y.append(&w);
    assert!(
        p["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("missing_initial_baseline"))
    );
    amount(&w, "two", 40);
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    amount(&w, "two", 40);
    y.proof["evidence"]["start"] = resume();
    y.append(&w);
    amount(&w, "two", 340);
    y.proof["evidence"]["start"] = fresh();
    reject(y.call(&w, None), "conflicting_codex_launch");
}

// #188 section 7. Only the private identifiers have been changed.
pub(super) const ROLLOUT: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private-session","cli_version":"0.179.0","session_id":"private-session"}}
{"ordinal":1,"type":"turn_context","payload":{"model":"gpt-6.3-astra","turn_id":"t1"}}
{"ordinal":2,"type":"token_usage_record","timestamp_ms":1797242722799,"payload":{"response_id":"private-response","session_id":"private-session","usage":{"input_tokens":300,"output_tokens":100,"cached_input_tokens":20,"reasoning_output_tokens":30},"model":"gpt-6.3-astra","thread_id":"private-session","turn_id":"t1","root_turn_id":"t1"}}"#;

#[test]
fn r02_one_meter_for_the_native_and_exec_samples() {
    let w = Workspace::new("r02-pair");
    let run = closed(&w, "one");
    let mut cli = exec(&run, "private-A", fresh(), &[(300, 100)]);
    cli.log=r#"{"type":"thread.started","thread_id":"private-session"}
{"type":"turn.started"}
{"type":"turn.completed","usage":{"input_tokens":300,"cached_input_tokens":20,"output_tokens":100,"reasoning_output_tokens":30}}"#.into();
    let mut native = rollout(&w, &run, &[(300, 100, false)]);
    native.log = ROLLOUT.into();
    let steps = &mut native.proof["evidence"];
    steps["to"] = json!(2);
    steps["requests"][0]["position"] = json!(2);
    steps["requests"][0]["response_id"] = json!("private-response");
    steps["run_inventory"]["response_ids"] = json!(["private-response"]);
    cli.append(&w);
    let preview = success(cli.call(&w, None));
    crate::diagnostics::check_receipt(&["ingest", "inspect"], &["primary_source"], &preview);
    let replay = success(cli.call(&w, preview["selection"].as_str()));
    crate::diagnostics::check_receipt(
        &["ingest", "codex"],
        &["primary_source", "expect_selection"],
        &replay,
    );
    assert!(amount(&w, "one", 400)["request_coverage"]["exact_request_count"].is_null());
    native.append(&w);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let result = amount(&w, "one", 400);
    assert_eq!(result["total_tokens"], 400);
    assert_eq!(result["request_coverage"]["exact_request_count"], 1);
}

#[test]
fn late_meter_predecessor_keeps_the_successors_native_requests() {
    use agent_run_tracker::store::TelemetryDb;

    let w = Workspace::new("late-meter-timing");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let mut db = TelemetryDb::open(&w.root.join("incremental.db")).unwrap();
    let import = |db: &mut TelemetryDb, run: &str| {
        let file = fs::read_to_string(w.runs().join(format!("{run}.jsonl"))).unwrap();
        let events: Vec<_> = file
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        db.ingest_events(&events).unwrap();
    };
    // B arrives before A. The late baseline changes B's CLI projection,
    // but B's two native requests still lack source timestamps.
    exec(&b, "private-B", resume(), &[(525, 175)]).append(&w);
    let mut native = rollout(&w, &b, &[(200, 70, false), (25, 5, false)]);
    native.proof["launch_id"] = json!("private-B");
    native.append(&w);
    import(&mut db, &b);
    let before = db.list_runs(None, None).unwrap().remove(0).timing;
    assert_eq!(before.observed_requests, 2);
    assert_eq!(before.timed_requests, 0);
    assert_eq!(before.observation_span_ms, None);

    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    import(&mut db, &a);
    let runs = db.list_runs(None, None).unwrap();
    let timing = |id: &str| &runs.iter().find(|r| r.run_id == id).unwrap().timing;
    assert_eq!(timing(&a).observed_requests, 0);
    assert_eq!(timing(&b), &before);
    success(command(&w, &["sync", "rebuild"]));
    assert_eq!(amount(&w, "two", 300)["runs"][0]["timing"], json!(before));
}

#[test]
fn workflow_replay_separates_the_process_meter_from_direct_cli_imports() {
    let w = Workspace::new("meter-replay");
    let id = closed(&w, "one");
    let mut sample = exec(&id, "private-A", fresh(), &[(300, 100)]);
    for (version, supported) in [("0.179.0", true), ("0.180.0", false)] {
        let routes = crate::registry::workflow(
            &w.tree,
            "openai/codex/cli",
            &["--native-version", version],
            "incremental-replay",
            CLI,
        );
        let direct = routes.iter().find(|r| r["via"] == "direct").unwrap();
        assert_eq!(direct["status"], "check_input");
        assert!(direct["native_version_match"].is_null());
        let meter = routes
            .iter()
            .find(|r| r["via"] == "process_meter")
            .expect("meter replay");
        assert_eq!(meter["schema_version"], sample.proof["schema_version"]);
        assert_eq!(meter["native_version_match"], supported);
        sample.proof["runtime_version"] = json!(version);
        if supported {
            assert_eq!(meter["status"], "requires_evidence");
            let required = meter["requires"].as_array().unwrap();
            for code in [
                "verified_process",
                "same_launch",
                "same_primary_source",
                "fresh_selection",
            ] {
                assert!(required.contains(&json!(code)), "{meter}");
            }
            // Sample::append also replays the selection and checks for zero new events.
            sample.append(&w);
        } else {
            assert_eq!(meter["status"], "unsupported");
            reject(sample.call(&w, None), "unsupported_meter_version");
        }
    }
}

#[test]
fn a04_one_primary_source_in_both_orders() {
    for primary in [CLI, NATIVE] {
        let w = Workspace::new("codex-meter-pair");
        let a = closed(&w, "one");
        let mut x = exec(&a, "private-A", fresh(), &[(300, 100)]);
        let mut n = rollout(&w, &a, &[(300, 100, false)]);
        n.primary = primary;
        x.primary = primary;
        let (first, second) = if primary == CLI { (&x, &n) } else { (&n, &x) };
        reject(second.call(&w, None), "missing_primary_source");
        // Feed the public incremental API the exact batches written by the CLI.
        // A turn summary is not a request. A native rollout names a request
        // without disclosing any source time.
        let mut db =
            agent_run_tracker::store::TelemetryDb::open(&w.root.join("incremental.db")).unwrap();
        let mut offset = 0;
        let mut check = |report: &Value, expected: usize| {
            let file = fs::read_to_string(w.runs().join(format!("{a}.jsonl"))).unwrap();
            let batch: Vec<_> = file[offset..]
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            offset = file.len();
            db.ingest_events(&batch).unwrap();
            let timing = db.list_runs(None, None).unwrap().remove(0).timing;
            assert_eq!(timing.observed_requests, expected);
            assert_eq!(timing.timed_requests, 0);
            assert_eq!(timing.first_observed_at_ms, None);
            assert_eq!(timing.last_observed_at_ms, None);
            assert_eq!(timing.observation_span_ms, None);
            assert_eq!(report["runs"][0]["timing"], json!(timing));
        };
        first.append(&w);
        let r = amount(&w, "one", 400);
        check(&r, usize::from(primary == NATIVE));
        if primary == CLI {
            assert!(r["request_coverage"]["exact_request_count"].is_null());
        }
        second.append(&w);
        success(command(&w, &["validate"]));
        let r = amount(&w, "one", 400);
        assert_eq!(r["total_tokens"], 400, "{r}");
        assert_eq!(r["request_coverage"]["exact_request_count"], 1, "{r}");
        assert_eq!(r["request_coverage"]["observed_request_count"], 1);
        check(&r, 1);
        success(command(&w, &["sync", "rebuild"]));
        assert_eq!(task(&w, "one")["runs"][0]["timing"], r["runs"][0]["timing"]);
        let b = closed(&w, "two");
        let mut other = exec(&b, "private-A", fresh(), &[(300, 100)]);
        other.primary = primary;
        reject(
            other.call(&w, None),
            if other.primary == CLI {
                "conflicting_host_claim"
            } else {
                "missing_primary_source"
            },
        );
        other.primary = if primary == CLI { NATIVE } else { CLI };
        reject(
            other.call(&w, None),
            if other.primary == CLI {
                "conflicting_host_claim"
            } else {
                "missing_primary_source"
            },
        );
    }
}

#[test]
fn a11_remote_extra_and_included_compaction_do_not_move_the_cli_endpoint() {
    for remote in [true, false] {
        let w = Workspace::new("codex-meter-compact");
        let a = closed(&w, "one");
        let b = closed(&w, "two");
        let first = if remote { (28200, 136) } else { (28913, 179) };
        let subsets = |mut sample: Sample, fields: &[(u64, u64)]| {
            let mut lines: Vec<Value> = sample
                .log
                .lines()
                .map(|l| serde_json::from_str(l).unwrap())
                .collect();
            for (line, &(cache, reasoning)) in lines.iter_mut().skip(1).zip(fields) {
                let usage = if line["type"] == "turn.completed" {
                    &mut line["usage"]
                } else {
                    &mut line["payload"]["usage"]
                };
                usage["cached_input_tokens"] = json!(cache);
                usage["reasoning_output_tokens"] = json!(reasoning);
            }
            sample.log = lines
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            sample
        };
        let (cache, reasoning) = if remote { (9000, 16) } else { (9103, 23) };
        subsets(
            exec(&a, "private-A", fresh(), &[first]),
            &[(cache, reasoning)],
        )
        .append(&w);
        let next = subsets(
            exec(&b, "private-B", resume(), &[(first.0 + 3100, first.1 + 25)]),
            &[(cache + 1000, reasoning + 5)],
        )
        .append(&w);
        assert_eq!(next["observed_usage"]["cache_read_input_tokens"], 1000);
        assert_eq!(next["observed_usage"]["reasoning_output_tokens"], 5);
        let details = subsets(
            rollout(
                &w,
                &a,
                &[(25100, 111, false), (713, 43, remote), (3100, 25, false)],
            ),
            &[(8000, 11), (103, 7), (1000, 5)],
        )
        .append(&w);
        assert_eq!(details["endpoint"]["cache_read_input_tokens"], cache);
        assert_eq!(details["observed_usage"]["cache_read_input_tokens"], 9103);
        assert_eq!(details["observed_usage"]["reasoning_output_tokens"], 23);
        assert_eq!(details["endpoint"]["input_tokens"], first.0);
        let total = amount(&w, "one", 29092);
        assert_eq!(
            total["request_coverage"]["exact_request_count"], 3,
            "{total}"
        );
        assert_eq!(total["total_tokens"], 29092);
        let next = amount(&w, "two", 3125);
        assert!(next["total_tokens"].is_null());
        success(command(&w, &["validate"]));
    }
}

#[test]
fn a05_reject_ambiguous_overlap_until_instances_and_launches_are_bound() {
    let w = Workspace::new("codex-meter-instances");
    let a = closed(&w, "one");
    let x = exec(&a, "private-A", fresh(), &[(300, 100)]);
    x.append(&w);
    let mut detail = rollout(&w, &a, &[(300, 100, false)]);
    detail.proof["instance_id"] = json!("");
    reject(detail.call(&w, None), "invalid_provider_instance");
    detail.proof["instance_id"] = json!("private-other");
    reject(detail.call(&w, None), "missing_primary_source");
    amount(&w, "one", 400);
    detail.proof["instance_id"] = json!("private-engine");
    let inventory = detail.proof["evidence"]["run_inventory"].take();
    detail.append(&w);
    let report = amount(&w, "one", 400);
    assert_eq!(report["request_count_known"], false);
    assert!(report["request_coverage"]["exact_request_count"].is_null());
    detail.proof["evidence"]["run_inventory"] = inventory;
    let supplemented = detail.append(&w);
    let report = amount(&w, "one", 400);
    assert_eq!(
        supplemented["run_request_coverage"],
        report["request_coverage"]
    );
    assert_eq!(report["request_coverage"]["exact_request_count"], 1);
    let b = closed(&w, "one");
    // Run B has no inventory yet. Run A's coverage cannot close it.
    assert!(amount(&w, "one", 400)["request_coverage"]["exact_request_count"].is_null());
    let mut y = rollout(&w, &b, &[(300, 100, false)]);
    y.primary = NATIVE;
    reject(y.call(&w, None), "conflicting_host_claim");
    y.proof["instance_id"] = json!("private-other");
    y.append(&w);
    success(command(&w, &["sync", "rebuild"]));
    let report = amount(&w, "one", 800);
    assert_eq!(report["request_coverage"]["exact_request_count"], 2);
    success(command(&w, &["validate"]));
}

#[test]
fn a04_conflicting_previews_preserve_both_files_in_either_commit_order() {
    for cli_first in [true, false] {
        let w = Workspace::new("codex-meter-commit-order");
        let a = closed(&w, "one");
        let b = closed(&w, "two");
        let cli = exec(&a, "private-A", fresh(), &[(300, 100)]);
        let mut native = rollout(&w, &b, &[(300, 100, false)]);
        native.primary = NATIVE;
        let (first, second) = if cli_first {
            (cli, native)
        } else {
            (native, cli)
        };
        let read =
            |sample: &Sample| fs::read(w.runs().join(format!("{}.jsonl", sample.run))).unwrap();
        let original = read(&second);
        let first_preview = success(first.call(&w, None));
        let second_preview = success(second.call(&w, None));
        let result = success(first.call(&w, Some(first_preview["selection"].as_str().unwrap())));
        assert!(result["events_written"].as_u64().unwrap() > 0);
        let committed = read(&first);
        reject(
            second.call(&w, Some(second_preview["selection"].as_str().unwrap())),
            "conflicting_host_claim",
        );
        assert_eq!(read(&first), committed);
        assert_eq!(read(&second), original);
        success(command(&w, &["validate"]));
    }
}

#[test]
fn a04_duplicate_stored_reading_keeps_its_evidence_diagnostic() {
    let w = Workspace::new("codex-meter-damaged-context");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    let next = exec(&b, "private-B", resume(), &[(525, 175)]);
    let preview = success(next.call(&w, None));
    let path = |id: &str| w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(path(&b)).unwrap();

    // Two identical claims within A break its ledger, but neither belongs to B.
    let stored = fs::read_to_string(path(&a)).unwrap();
    let reading = stored
        .lines()
        .find(|line| line.contains("codex_meter"))
        .unwrap();
    let damaged = format!("{}\n{reading}\n", stored.trim_end());
    fs::write(path(&a), &damaged).unwrap();
    reject(
        next.call(&w, Some(preview["selection"].as_str().unwrap())),
        "invalid_stored_evidence",
    );
    assert_eq!(fs::read_to_string(path(&a)).unwrap(), damaged);
    assert_eq!(fs::read(path(&b)).unwrap(), before);
}

#[test]
fn a04_conflicting_first_writers_and_offline_reunion_are_checked() {
    let w = Workspace::new("codex-meter-race");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let path = |id: &str| w.runs().join(format!("{id}.jsonl"));
    let old_a = fs::read(path(&a)).unwrap();
    let old_b = fs::read(path(&b)).unwrap();
    let x = exec(&a, "private-A", fresh(), &[(300, 100)]);
    let mut y = rollout(&w, &b, &[(300, 100, false)]);
    y.primary = NATIVE;
    let px = success(x.call(&w, None));
    let py = success(y.call(&w, None));
    let left = || x.call(&w, px["selection"].as_str());
    let right = || y.call(&w, py["selection"].as_str());
    let (l, r) = std::thread::scope(|scope| {
        let other = scope.spawn(left);
        let r = right();
        (other.join().unwrap(), r)
    });
    let (id, before, other) = if l.status.success() {
        success(l);
        reject(r, "conflicting_host_claim");
        assert_eq!(fs::read(path(&b)).unwrap(), old_b);
        (&a, old_a, &right as &dyn Fn() -> Output)
    } else {
        success(r);
        reject(l, "conflicting_host_claim");
        assert_eq!(fs::read(path(&a)).unwrap(), old_a);
        (&b, old_b, &left as &dyn Fn() -> Output)
    };
    super::super::run_git(&w.data, &["init", "-q", "--initial-branch=main"]);
    let base = super::super::super::validate_base::commit(&w.data, "first meter");
    success(command(&w, &["validate", "--base", &base]));
    let winner = fs::read(path(id)).unwrap();
    fs::write(path(id), before).unwrap();
    success(other());
    success(command(&w, &["validate"]));
    fs::write(path(id), winner).unwrap();
    for args in [&["validate"][..], &["validate", "--base", &base]] {
        let out = command(&w, args);
        assert!(
            String::from_utf8_lossy(&out.stdout).contains("anchor_source_conflict"),
            "{out:?}"
        );
        reject_other(out, "anchor_source_conflict");
    }
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn a09_stale_predecessor_and_unsupported_origins_fail_without_a_write() {
    let w = Workspace::new("codex-meter-check");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let mut y = exec(&b, "private-B", resume(), &[(525, 175)]);
    let p = success(y.call(&w, None));
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    let path = w.runs().join(format!("{b}.jsonl"));
    let held = fs::read(&path).unwrap();
    reject(y.call(&w, p["selection"].as_str()), "stale_selection");
    let original = y.proof.clone();
    for (field, value, reason) in [
        (
            "runtime_version",
            json!("0.178.0"),
            "unsupported_meter_version",
        ),
        (
            "session_id",
            json!("private-fork"),
            "evidence_session_mismatch",
        ),
        ("usage", json!(800), "invalid_evidence_format"),
    ] {
        y.proof[field] = value;
        reject(y.call(&w, None), reason);
        y.proof = original.clone();
    }
    y.proof["evidence"]["start"]["continuous"] = json!(false);
    reject(y.call(&w, None), "invalid_codex_baseline");
    assert_eq!(fs::read(&path).unwrap(), held);
    y.proof = original;
    y.append(&w);
    amount(&w, "two", 300);
}

#[test]
fn a09_rollback_and_missing_fields_are_isolated_from_later_increments() {
    let w = Workspace::new("codex-meter-fields");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let c = closed(&w, "three");
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    let y = exec(&b, "private-B", resume(), &[(200, 145), (25, 12)]);
    let p = y.append(&w);
    assert!(p["endpoint"]["input_tokens"].is_null());
    assert_eq!(p["endpoint"]["output_tokens"], 157);
    let r = amount(&w, "two", 82);
    assert_eq!(r["observed_input_tokens"], 25);
    assert_eq!(r["observed_output_tokens"], 57);
    let mut next = resume();
    next["predecessor_launch_id"] = json!("private-B");
    let mut z = exec(&c, "private-C", next, &[(600, 175), (25, 12)]);
    z.log = z
        .log
        .replace("\"output_tokens\":175", "\"output_tokens\":null");
    z.append(&w);
    amount(&w, "three", 37);
}

#[test]
fn a04_conflicting_breakdown_never_sums_overlapping_totals() {
    let w = Workspace::new("codex-meter-disagree");
    let a = closed(&w, "one");
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    let detail = rollout(&w, &a, &[(280, 100, false)]);
    let p = detail.append(&w);
    assert!(
        p["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("usage_field_conflict"))
    );
    let report = amount(&w, "one", 400);
    assert!(report["total_tokens"].is_null());
    assert_eq!(report["request_coverage"]["exact_request_count"], 1);
}

#[test]
fn a11_a_disputed_omission_does_not_add_the_same_compaction_twice() {
    let w = Workspace::new("codex-meter-disputed");
    let a = closed(&w, "one");
    exec(&a, "private-A", fresh(), &[(28913, 179)]).append(&w);
    let detail = rollout(
        &w,
        &a,
        &[(25100, 111, false), (713, 43, true), (3100, 25, false)],
    );
    let p = detail.append(&w);
    assert!(
        p["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("usage_field_conflict"))
    );
    let report = amount(&w, "one", 29092);
    assert!(report["total_tokens"].is_null());
}

#[test]
fn a08_explicit_delta_resume_carries_the_endpoint_and_cycles_are_rejected() {
    let w = Workspace::new("codex-meter-deltas");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    let c = closed(&w, "three");
    let mut delta = resume();
    delta["prefix_included"] = json!(false);
    exec(&b, "private-B", delta, &[(225, 75)]).append(&w);
    let mut after_b = resume();
    after_b["predecessor_launch_id"] = json!("private-B");
    reject(
        exec(&a, "private-A", after_b.clone(), &[(525, 175)]).call(&w, None),
        "cyclic_codex_predecessor",
    );
    exec(&c, "private-C", after_b, &[(975, 325)]).append(&w);
    amount(&w, "two", 300);
    amount(&w, "three", 0);
    exec(&a, "private-A", fresh(), &[(525, 175)]).append(&w);
    success(command(&w, &["sync", "rebuild"]));
    amount(&w, "one", 700);
    amount(&w, "two", 300);
    amount(&w, "three", 300);
}

#[test]
fn a08_across_datasets_use_only_the_foreign_endpoint() {
    let w = Workspace::new("codex-meter-neighbor");
    let b = closed(&w, "two");
    let y = exec(&b, "private-B", resume(), &[(750, 250)]);
    y.append(&w);
    amount(&w, "two", 0);
    let datasets = json!({"schema_version":1,"datasets":{
        "demo":{"work_items":"gh:example/demo"},"other":{"work_items":"gh:example/other"}
    }});
    fs::write(
        w.data.join(agent_run_tracker::work_item::DATASETS_FILE),
        datasets.to_string(),
    )
    .unwrap();
    let other = |args: &[&str]| {
        w.command(&w.tree)
            .args(["--repo", "other", "--data-repo"])
            .arg(&w.data)
            .args(args)
            .output()
            .unwrap()
    };
    let started = success(other(&[
        "run",
        "start",
        "--year-month",
        MONTH,
        "--harness",
        "openai/codex/cli",
        "--task",
        "gh:example/other#1",
    ]));
    let a = started["run_id"].as_str().unwrap();
    success(other(&["run", "end", "--status", "succeeded"]));
    let x = exec(a, "private-A", fresh(), &[(300, 100), (225, 75)]);
    let preview = success(x.collect(&w, None, other));
    success(x.collect(&w, preview["selection"].as_str(), other));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = amount(&w, "two", 300);
    assert_eq!(report["observed_input_tokens"], 225);
    let predecessor = success(other(&["report", "task", "gh:example/other#1"]));
    assert_eq!(predecessor["observed_input_tokens"], 525);
    assert_eq!(predecessor["observed_output_tokens"], 175);
}

#[test]
fn a04_private_fields_history_and_mutated_public_facts_fail_closed() {
    let w = Workspace::new("codex-meter-redaction");
    let a = closed(&w, "one");
    let mut x = exec(&a, "private-A", fresh(), &[(300, 100)]);
    x.proof["evidence"]["start"]["note"] = json!("private-free-text");
    reject(x.call(&w, None), "invalid_evidence_format");
    x.proof["evidence"]["start"] = fresh();
    x.append(&w);
    let mut n = rollout(&w, &a, &[(300, 100, false)]);
    let original = n.log.clone();
    for (field, value, reason) in [
        (
            "parent_thread_id",
            json!("private-parent"),
            "invalid_delegation",
        ),
        ("history_base", json!({"ordinal":0}), "invalid_native_input"),
        (
            "forked_from_id",
            json!("private-base"),
            "invalid_native_history",
        ),
        ("cli_version", json!("0.178.0"), "unsupported_meter_version"),
    ] {
        let mut meta: Value = serde_json::from_str(original.lines().next().unwrap()).unwrap();
        meta["payload"][field] = value;
        n.log = format!("{}\n{}", meta, original.lines().nth(1).unwrap());
        reject(n.call(&w, None), reason);
    }
    n.log = original;
    n.proof["evidence"]["requests"][0]["response_id"] = json!("private-wrong");
    reject(n.call(&w, None), "evidence_response_mismatch");
    let file = w.runs().join(format!("{a}.jsonl"));
    let text = fs::read_to_string(&file).unwrap();
    let edited = text.replace(
        "\"observation\":\"fresh\"",
        "\"observation\":\"fresh\",\"note\":\"extra\"",
    );
    assert_ne!(text, edited);
    fs::write(&file, edited).unwrap();
    reject_other(command(&w, &["validate"]), "unknown field");
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn only_a_native_bound_response_can_receive_a_direct_outcome() {
    let w = Workspace::new("meter-outcomes");
    let run = closed(&w, "one");
    let receipt = json!({"source":"openai_responses","instance_id":"private-engine","session_id":SESSION,
        "thread_id":SESSION,"response":{"object":"response","id":"private-response-0","status":"failed"}});
    exec(&run, "private-A", fresh(), &[(300, 100)]).append(&w);
    reject(
        super::evidence::evidence(&w, &run, &receipt, None),
        "unbound_request_result",
    );
    rollout(&w, &run, &[(300, 100, false)]).append(&w);
    super::evidence::append(&w, &run, &receipt);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = amount(&w, "one", 400);
    assert_eq!(
        report["outcomes"]["requests"]["failed"]["requests"], 1,
        "{report}"
    );
    assert_eq!(report["outcomes"]["success_rate"]["denominator"], 1);
    assert_eq!(report["outcomes"]["success_rate"]["rate"], 0.0);
}

#[test]
fn late_tool_result_stays_with_the_original_run_across_resume_and_offline_rebuild() {
    let w = Workspace::new("meter-tool-ownership");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    exec(&b, "private-B", resume(), &[(525, 175)]).append(&w);
    let mut call = json!({"source":"codex_tool","instance_id":"private-engine","session_id":SESSION,
        "thread_id":SESSION,"tool":{"call_id":"private-call","attempt_id":"first"}});
    let path = |run: &str| w.runs().join(format!("{run}.jsonl"));
    let untouched = fs::read(path(&a)).unwrap();
    // A second preview can be valid before the first writer commits.
    let preview = success(super::evidence::evidence(&w, &b, &call, None));
    super::evidence::append(&w, &a, &call);
    reject(
        super::evidence::evidence(&w, &b, &call, preview["selection"].as_str()),
        "conflicting_host_claim",
    );
    super::super::run_git(&w.data, &["init", "-q", "--initial-branch=main"]);
    let base = super::super::super::validate_base::commit(&w.data, "tool started");
    call["tool"]["result"] = json!({"status":"cancelled","started_at_ms":400,"ended_at_ms":410});
    super::evidence::append(&w, &a, &call);
    success(command(&w, &["validate", "--base", &base]));
    success(command(&w, &["sync", "rebuild"]));
    let first = amount(&w, "one", 400);
    assert_eq!(
        first["outcomes"]["tools"]["results"],
        json!({"cancelled":1})
    );
    assert_eq!(first["tool_cumulative_time_ms"], 10);
    assert_eq!(first["request_coverage"]["observed_request_count"], 0);
    assert_eq!(amount(&w, "two", 300)["tool_total_attempts"], 0);

    // Reunite offline copies with *different* attempts on the same
    // logical call. No individual record key collides.
    let saved = fs::read(path(&a)).unwrap();
    fs::write(path(&a), untouched).unwrap();
    call["tool"]["attempt_id"] = json!("different");
    let dry = success(super::evidence::evidence(&w, &b, &call, None));
    success(super::evidence::evidence(
        &w,
        &b,
        &call,
        dry["selection"].as_str(),
    ));
    fs::write(path(&a), saved).unwrap();
    reject_other(command(&w, &["validate"]), "record_owned_by_other_run");
    reject_other(
        command(&w, &["validate", "--base", &base]),
        "record_owned_by_other_run",
    );
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn a23_known_codex_work_can_gain_a_root_without_a_provider_model_or_more_usage() {
    let w = Workspace::new("member-meter");
    let run = closed(&w, "one");
    exec(&run, "private-A", fresh(), &[(300, 100)]).append(&w);
    let before = task(&w, "one");
    assert_eq!(before["member_work"]["assigned"]["requests"], 0);
    assert_eq!(before["member_work"]["gaps"]["unmeasured_records"], 1);
    rollout(&w, &run, &[(300, 100, false)]).append(&w);
    let report = || {
        success(command(
            &w,
            &["report", "task", &work_item("one"), "--members"],
        ))
    };
    let initial = report();
    // The rollout labels the sampling choice. The process meter admits
    // outcomes for bound responses, but no provider-model receipts yet.
    let receipt = json!({"source":"openai_responses","instance_id":"private-engine",
        "session_id":SESSION,"thread_id":SESSION,
        "response":{"object":"response","id":"private-response-0","model":"gpt-5.4"}});
    reject(
        super::evidence::evidence(&w, &run, &receipt, None),
        "conflicting_codex_meter",
    );
    let by_model = success(command(
        &w,
        &["report", "breakdown", &work_item("one"), "--by", "model"],
    ));
    assert_eq!(
        by_model["by"]["model"]["unattributed_tokens"], 400,
        "{}",
        by_model["by"]["model"]
    );
    for field in ["estimated_cost_usd", "observed_estimated_cost_usd"] {
        assert_eq!(initial.get(field), Some(&Value::Null), "{field}");
    }
    let member = &initial["member_work"]["members"][0];
    assert_eq!(initial["member_work"]["by_agent"]["unknown"]["tokens"], 400);
    let change = json!({"source":"member_change","dataset":"demo","evidence_id":"private-process","reason":"bind",
        "edits":[{"record_id":member["record_id"],"before":member["agent"],
            "after":{"axis":"agent","agent":format!("{run}:root")}}]});
    let token = success(super::evidence::evidence(&w, &run, &change, None));
    success(super::evidence::evidence(
        &w,
        &run,
        &change,
        token["selection"].as_str(),
    ));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let after = report();
    assert_eq!(
        initial["member_work"]["by_runtime"],
        after["member_work"]["by_runtime"]
    );
    assert_eq!(after["member_work"]["by_runtime"][CX]["tokens"], 400);
    assert_eq!(
        after["member_work"]["by_agent"][format!("{run}:root")]["tokens"],
        400
    );
    assert_eq!(after["total_tokens"], 400);
    assert_eq!(initial["model_evidence"], after["model_evidence"]);
}

#[test]
fn cli_only_subsets_are_not_another_request_or_more_tokens() {
    for reverse in [false, true] {
        let w = Workspace::new("meter-subset-only");
        let a = closed(&w, "one");
        let mut cli = exec(&a, "private-A", fresh(), &[(300, 100)]);
        let header = cli.log.lines().next().unwrap();
        cli.log = format!(
            "{header}\n{}",
            json!({"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":100,"cached_input_tokens":200,"reasoning_output_tokens":60}})
        );
        let mut native = rollout(&w, &a, &[(200, 60, false), (100, 40, false)]);
        if reverse {
            native.primary = NATIVE;
            cli.primary = NATIVE;
        }
        let pair = if reverse {
            [native, cli]
        } else {
            [cli, native]
        };
        for entry in pair {
            entry.append(&w);
        }
        for rebuild in [false, true] {
            if rebuild {
                success(command(&w, &["sync", "rebuild"]));
            }
            let result = amount(&w, "one", 400);
            assert_eq!(result["total_tokens"], 400);
            assert!(!result.to_string().contains("usage_field_conflict"));
            assert_eq!(result["member_work"]["gaps"]["unmeasured_records"], 0);
            assert_eq!(result["member_work"]["exact_request_count"], 2);
            assert_eq!(result["member_work"]["total_tokens"], 400);
        }
    }
}

#[test]
fn codex_subsets_larger_than_their_parent_are_rejected_before_write() {
    let w = Workspace::new("invalid-meter-subsets");
    let run = closed(&w, "one");
    let file = w.runs().join(format!("{run}.jsonl"));
    let original = fs::read(&file).unwrap();
    for (cache, reasoning) in [(301, 60), (200, 101)] {
        let mut s = exec(&run, "private-A", fresh(), &[(300, 100)]);
        let header = s.log.lines().next().unwrap();
        s.log = format!(
            "{header}\n{}",
            json!({"type":"turn.completed","usage":{
                "input_tokens":300,"output_tokens":100,"cached_input_tokens":cache,"reasoning_output_tokens":reasoning
            }})
        );
        assert_eq!(s.call(&w, None).status.code(), Some(2));
        assert_eq!(fs::read(&file).unwrap(), original);
    }
}

fn ordinary_pair(w: &Workspace) -> (String, String) {
    let cli = closed(w, "one");
    let desktop = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "openai/codex/desktop",
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    fs::write(w.tree.join("native.jsonl"), ROLLOUT).unwrap();
    fs::write(
        w.tree.join("exec.jsonl"),
        concat!(
            r#"{"type":"thread.started","thread_id":"private-session"}"#,
            "
",
            r#"{"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":100}}"#,
            "
"
        ),
    )
    .unwrap();
    (cli, desktop)
}

fn ordinary(w: &Workspace, run: &str, cli: bool) -> Output {
    let mut args = vec![
        "ingest",
        "codex",
        "--year-month",
        MONTH,
        "--run",
        run,
        "--file",
        if cli { "exec.jsonl" } else { "native.jsonl" },
    ];
    if cli {
        args.extend(["--execution-id", "private-execution"]);
    }
    command(w, &args)
}

#[test]
fn ordinary_codex_sources_share_a_thread_claim_in_both_orders() {
    for first in [false, true] {
        let w = Workspace::new("direct-thread");
        let (cli, desktop) = ordinary_pair(&w);
        let import = |is_cli: bool| ordinary(&w, if is_cli { &cli } else { &desktop }, is_cli);
        success(import(first));
        reject_other(import(!first), "anchor_source_conflict");
        success(command(&w, &["validate"]));
        success(command(&w, &["sync", "rebuild"]));
        amount(&w, "one", if first { 0 } else { 400 });
    }
}

#[test]
fn historical_cli_without_an_alias_does_not_inflate_desktop_usage() {
    let w = Workspace::new("legacy-thread");
    let prior = closed(&w, "one");
    let (cli, desktop) = ordinary_pair(&w);
    // A second reading gives the CLI a real delta, also covered by
    // Desktop. Withholding just the unknown CLI baseline is insufficient.
    fs::write(
        w.tree.join("exec.jsonl"),
        exec(&cli, "legacy", fresh(), &[(300, 100), (600, 200)]).log,
    )
    .unwrap();
    let file = w.runs().join(format!("{cli}.jsonl"));
    let before = fs::read(&file).unwrap();
    success(ordinary(&w, &cli, true));
    let mut old = String::new();
    for line in fs::read_to_string(&file).unwrap().lines() {
        let mut event: Value = serde_json::from_str(line).unwrap();
        if let Some(key) = event
            .get_mut("counter_stream")
            .and_then(Value::as_object_mut)
        {
            assert!(key.remove("desktop_thread").is_some());
        }
        old += &format!("{event}\n");
    }
    fs::write(&file, &old).unwrap();
    reject_other(ordinary(&w, &desktop, false), "anchor_source_conflict");
    fs::write(&file, before).unwrap();
    success(ordinary(&w, &desktop, false));
    fs::write(&file, &old).unwrap();
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = amount(&w, "one", 400);
    assert!(report["total_tokens"].is_null());
    assert!(
        report.to_string().contains("ambiguous_usage_overlap"),
        "{report}"
    );
    let task = work_item("one");
    let links = json!({"schema_version":1,"repo":"demo","task_id":task,"links":[
        {"id":"101","kind":"retry","run":cli,"previous_run":prior,"source":{"kind":"local_record","id":"91"},"scope":{"kind":"run"}},
        {"id":"102","kind":"retry","run":desktop,"previous_run":prior,"source":{"kind":"local_record","id":"92"},"scope":{"kind":"run"}}
    ]});
    fs::write(w.tree.join("links.json"), links.to_string()).unwrap();
    success(command(&w, &["sync", "links", "--file", "links.json"]));
    success(command(&w, &["sync", "rebuild"]));
    for name in ["links", "breakdown"] {
        let report = success(command(&w, &["report", name, &task]));
        let union = &report["linked"]["union"];
        assert_eq!(union["observed_tokens"], 400, "{union}");
        assert!(union["tokens"].is_null());
    }
    assert_eq!(fs::read_to_string(file).unwrap(), old);
}

fn declared_cli(w: &Workspace) -> String {
    w.declare(&w.tree);
    let run = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "openai/codex/cli",
            "--runtime",
            CX,
            "--runtime-version",
            "0.179.0",
            "--task",
            &work_item("one"),
            "--year-month",
            MONTH,
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    run
}

#[test]
fn matching_root_declaration_allows_a_codex_meter() {
    let w = Workspace::new("declared-meter");
    let run = declared_cli(&w);
    exec(&run, "private-A", fresh(), &[(300, 100)]).append(&w);
    rollout(&w, &run, &[(300, 100, false)]).append(&w);
    success(command(&w, &["sync", "rebuild"]));
    amount(&w, "one", 400);
}

#[test]
fn outcome_selection_accounts_for_a_predecessor_in_another_run() {
    let w = Workspace::new("resumed-receipt");
    let a = closed(&w, "one");
    let b = closed(&w, "two");
    exec(&b, "private-B", resume(), &[(525, 175)]).append(&w);
    let mut native = rollout(&w, &b, &[(200, 75, false)]);
    native.proof["launch_id"] = json!("private-B");
    native.append(&w);
    let fact = json!({"source":"openai_responses","instance_id":"private-engine","session_id":SESSION,
        "thread_id":SESSION,"response":{"object":"response","id":"private-response-0","status":"completed"}});
    let offer = |sel: Option<&str>| super::evidence::evidence(&w, &b, &fact, sel);
    let old = success(offer(None));
    exec(&a, "private-A", fresh(), &[(300, 100)]).append(&w);
    let path = w.runs().join(format!("{b}.jsonl"));
    let before = fs::read(&path).unwrap();
    reject(offer(old["selection"].as_str()), "stale_selection");
    assert_eq!(fs::read(path).unwrap(), before);
    let now = success(offer(None));
    let written = success(offer(now["selection"].as_str()));
    assert_ne!(now["selection"], old["selection"]);
    assert_eq!(written["projected_run"], now["projected_run"]);
    super::evidence::assert_single_run_preview(&w, &b, &now);
    success(command(&w, &["sync", "rebuild"]));
    let r = task(&w, "two");
    assert!(r["total_tokens"].is_null(), "{r}");
}

#[test]
fn meter_inventory_waits_for_the_other_launch() {
    for primary in [CLI, NATIVE] {
        let w = Workspace::new("meter-late-inventory");
        let run = closed(&w, "one");
        for (i, name) in ["private-A", "private-B"].into_iter().enumerate() {
            if primary == CLI {
                if i == 0 {
                    exec(&run, name, fresh(), &[(300, 100)]).append(&w);
                } else {
                    exec(&run, name, resume(), &[(600, 200)]).append(&w);
                }
            }
            let mut native = rollout(&w, &run, &[(300, 100, false)]);
            native.primary = primary;
            native.proof["launch_id"] = json!(name);
            let key = format!("private-response-{i}");
            native.proof["evidence"]["requests"][0]["response_id"] = json!(key);
            native.log = native.log.replace("private-response-0", &key);
            if i > 0 {
                native.proof["evidence"]["to"] = json!(2);
                native.proof["evidence"]["requests"][0]["position"] = json!(2);
                native.log = native.log.replace(r#""ordinal":1"#, r#""ordinal":2"#);
            }
            if i == 0 {
                native.proof["evidence"]["run_inventory"]["response_ids"] =
                    json!(["private-response-0", "private-response-1"]);
            } else {
                native.proof["evidence"]
                    .as_object_mut()
                    .unwrap()
                    .remove("run_inventory");
            }
            native.append(&w);
            success(command(&w, &["sync", "rebuild"]));
            let result = amount(&w, "one", 400 * (i + 1) as u64);
            let timing = &result["runs"][0]["timing"];
            assert_eq!(timing["observed_requests"], i + 1);
            assert_eq!(timing["timed_requests"], 0);
            assert!(timing["observation_span_ms"].is_null());
            for view in [&result, &result["member_work"]] {
                assert_eq!(
                    view["total_tokens"],
                    if i == 0 { Value::Null } else { json!(800) },
                    "{view}"
                );
            }
        }
    }
}

#[test]
fn conflicting_subsets_at_the_parent_ceiling_stay_unknown_after_rebuild() {
    for reverse in [false, true] {
        let w = Workspace::new("meter-disputed-ceiling");
        let run = closed(&w, "one");
        let mut cli = exec(&run, "private-A", fresh(), &[(300, 100)]);
        let mut native = rollout(&w, &run, &[(300, 100, false)]);
        let add = |sample: &mut Sample, cache: u64, reasoning: u64| {
            let mut lines = sample.log.lines();
            let head = lines.next().unwrap();
            let mut row: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
            let usage = if row["type"] == "turn.completed" {
                &mut row["usage"]
            } else {
                &mut row["payload"]["usage"]
            };
            usage["cached_input_tokens"] = json!(cache);
            usage["reasoning_output_tokens"] = json!(reasoning);
            sample.log = format!("{head}\n{row}\n");
        };
        add(&mut cli, 90, 20);
        add(&mut native, 300, 100);
        if reverse {
            cli.primary = NATIVE;
            native.primary = NATIVE;
        }
        for entry in if reverse {
            [native, cli]
        } else {
            [cli, native]
        } {
            entry.append(&w);
        }
        success(command(&w, &["sync", "rebuild"]));
        let r = amount(&w, "one", 400);
        assert_eq!(r["total_tokens"], 400);
        assert!(r.to_string().contains("usage_field_conflict"));
        assert!(
            r["cache_read_input_tokens"].is_null() && r["reasoning_output_tokens"].is_null(),
            "{r}"
        );
    }
}

#[test]
fn a09_ordinary_cli_cannot_attest_to_a_fresh_start() {
    for (marker, declared) in [
        (None, false),
        (None, true),
        (Some(false), false),
        (Some(true), false),
    ] {
        let w = Workspace::new("ordinary-no-origin");
        let run = if declared {
            declared_cli(&w)
        } else {
            closed(&w, "one")
        };
        let mut turn = json!({"type":"turn.completed","timestamp_ms":1796351970000_i64,
            "usage":{"input_tokens":525,"output_tokens":175}});
        if let Some(value) = marker {
            turn["missing_initial_baseline"] = json!(value);
        }
        let header = json!({"type":"thread.started","thread_id":SESSION});
        fs::write(w.tree.join("exec.jsonl"), format!("{header}\n{turn}\n")).unwrap();
        let import = || success(ordinary(&w, &run, true));
        assert_eq!(import()["events_written"], 1);
        let check = || {
            let r = amount(&w, "one", 0);
            assert!(r["total_tokens"].is_null());
            assert!(r.to_string().contains("missing_initial_baseline"), "{r}");
            assert_eq!(r["request_coverage"]["observed_request_count"], 0);
        };
        check();
        assert_eq!(import()["events_written"], 0);
        success(command(&w, &["validate"]));
        success(command(&w, &["sync", "rebuild"]));
        check();
    }
}
