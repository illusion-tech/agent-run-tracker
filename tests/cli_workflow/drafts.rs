//! Local dispositions preserve the source and all ownership checks.
use super::{ActiveRunLock, MONTH, Workspace, success, work_item};
use serde_json::{Value, json};
use std::{fs, path::PathBuf, process::Output};

fn art(w: &Workspace, args: &[&str]) -> Output {
    w.command(&w.tree)
        .args(["--repo", "demo", "--data-repo"])
        .arg(&w.data)
        .args(args)
        .output()
        .unwrap()
}

fn run(w: &Workspace, args: &[&str]) -> Value {
    success(w.run(&w.tree, args))
}

fn start(w: &Workspace, harness: &str) -> (String, PathBuf) {
    w.declare(&w.tree);
    let a = run(w, &["start", "--harness", harness, "--year-month", MONTH]);
    assert_eq!(a["task_ids"], json!([]));
    (
        a["run_id"].as_str().unwrap().into(),
        a["jsonl_path"].as_str().unwrap().into(),
    )
}

fn selection(w: &Workspace, args: &[&str]) -> String {
    let preview = run(w, args);
    assert_eq!(preview["preview"], true);
    preview["selection"].as_str().unwrap().into()
}

fn confirmed(w: &Workspace, args: &[&str], key: &str) -> Output {
    w.run(&w.tree, &[args, &["--expect-selection", key]].concat())
}

fn apply(w: &Workspace, args: &[&str]) -> Value {
    let result = success(confirmed(w, args, &selection(w, args)));
    assert_eq!(result["preview"], false);
    result
}

fn refused(out: Output, code: &str) {
    assert!(!out.status.success() && out.stdout.is_empty(), "{out:?}");
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(err.contains(code), "{err:?} expected {code}");
    let expected = match code {
        "draft_selection_changed" => "preview",
        "draft_record_changed"
        | "draft_pending_changed"
        | "draft_target_mismatch"
        | "run_is_draft" => "verify_target",
        _ => return,
    };
    let failure: Value = serde_json::from_str(&err).unwrap();
    assert_eq!(failure["code"], code, "{failure}");
    assert_eq!(failure["retry"], expected, "{failure}");
}

fn summary(w: &Workspace) -> Value {
    success(art(w, &["report", "summary"]))
}

const END: &[&str] = &[
    "end",
    "--status",
    "cancelled",
    "--completeness",
    "partial",
    "--gap-reason",
    "missing_usage",
];

#[test]
fn abandon_is_not_an_end_and_a_retry_cannot_touch_the_successor() {
    let w = Workspace::new("draft-abandon");
    let (a, file) = start(&w, "openai/codex/desktop");
    let before = fs::read(&file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let args = ["abandon", "--expect-run", &a];
    let key = selection(&w, &args);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert_eq!(run(&w, &["drafts"])["drafts"], json!([]));
    refused(
        confirmed(&w, &["shelve", "--expect-run", &a], &key),
        "draft_selection_changed",
    );
    refused(w.run(&w.tree, END), "run_without_work_item");
    let result = success(confirmed(&w, &args, &key));
    assert_eq!(result["released"], true);
    assert_eq!(result["disposition"], "abandoned");
    assert_eq!(run(&w, &["status"])["pointer_state"], "idle");
    let row = &run(&w, &["drafts"])["drafts"][0];
    assert_eq!(row["selection"], key);
    assert_eq!(row["records"], 1);
    assert_eq!(summary(&w)["total_runs"], 0);
    assert!(!run(&w, &["list"]).to_string().contains(&a));
    assert_eq!(fs::read(&file).unwrap(), before);
    refused(confirmed(&w, &args, &key), "no_active_run");
    let b = success(w.start(&w.tree, "two"));
    let open = fs::read(b["jsonl_path"].as_str().unwrap()).unwrap();
    let other = fs::read(w.pointer()).unwrap();
    refused(confirmed(&w, &args, &key), "active_run_mismatch");
    refused(
        w.run(
            &w.tree,
            &["resume", "--run", &a, "--task", &work_item("one")],
        ),
        "active_run_mismatch",
    );
    refused(
        w.run(
            &w.tree,
            &[
                "link-task",
                "--run",
                &a,
                "--year-month",
                MONTH,
                "--task",
                &work_item("one"),
            ],
        ),
        "run_is_draft",
    );
    refused(
        w.run(
            &w.tree,
            &[END, &["--run", &a, "--year-month", MONTH]].concat(),
        ),
        "run_is_draft",
    );
    assert_eq!(fs::read(w.pointer()).unwrap(), other);
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(fs::read(b["jsonl_path"].as_str().unwrap()).unwrap(), open);
    assert_eq!(summary(&w)["total_runs"], 1);
    run(&w, END);
    assert_eq!(
        apply(&w, &["resume", "--run", &a, "--task", &work_item("one")])["resumed"],
        true
    );
    refused(confirmed(&w, &args, &key), "draft_not_unlinked");
    assert_eq!(run(&w, &["status"])["active"]["run_id"], a);
    run(&w, END);
}

#[test]
fn shelving_keeps_commit_facts_and_requires_the_reviewed_task_and_worktree() {
    let w = Workspace::new("draft-commit");
    let (a, file) = start(&w, "openai/codex/cli");
    let args = ["shelve", "--expect-run", &a];
    let stale = selection(&w, &args);
    let oid = w.commit();
    run(&w, &["link-commit", "--oid", &oid]);
    let linked = fs::read(&file).unwrap();
    refused(confirmed(&w, &args, &stale), "draft_selection_changed");
    let result = apply(&w, &args);
    assert_eq!(result["commits"], 1);
    assert_eq!(result["disposition"], "shelved");
    assert_eq!(linked, fs::read(&file).unwrap());
    let task = work_item("one");
    let resume = ["resume", "--run", &a, "--task", &task];
    let key = selection(&w, &resume);
    fs::write(
        w.data.join(super::DATASETS_FILE),
        r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:other/demo"}}}"#,
    )
    .unwrap();
    refused(w.run(&w.tree, &["drafts"]), "draft_target_mismatch");
    refused(
        w.run(
            &w.tree,
            &["resume", "--run", &a, "--task", "gh:other/demo#1"],
        ),
        "draft_target_mismatch",
    );
    w.declare(&w.tree);
    refused(
        w.run(&w.tree, &["resume", "--run", &a, "--task", "research"]),
        "invalid_work_item",
    );
    refused(
        w.run(
            &w.tree,
            &["resume", "--run", &a, "--task", "gh:other/demo#1"],
        ),
        "work_item_elsewhere",
    );
    refused(
        confirmed(
            &w,
            &["resume", "--run", &a, "--task", &work_item("two")],
            &key,
        ),
        "draft_selection_changed",
    );
    let second = w.root.join("another");
    super::run_git(
        &w.tree,
        &["worktree", "add", "--detach", second.to_str().unwrap()],
    );
    refused(w.run(&second, &resume), "draft_target_mismatch");
    assert!(!w.pointer().exists());
    assert_eq!(linked, fs::read(&file).unwrap());
    success(confirmed(&w, &resume, &key));
    refused(confirmed(&w, &resume, &key), "draft_not_found");
    assert_eq!(run(&w, &["drafts"])["drafts"], json!([]));
    let restored = run(&w, &["status"]);
    assert_eq!(restored["task_ids"], json!([task]));
    assert_eq!(restored["active"]["year_month"], MONTH);
    assert_eq!(restored["active"]["run_id"], a);
    run(&w, END);
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.as_bytes().starts_with(&linked));
    for kind in ["run_started", "commit_linked", "task_linked", "run_ended"] {
        assert_eq!(
            text.lines()
                .filter(|s| serde_json::from_str::<Value>(s).unwrap()["event_type"] == kind)
                .count(),
            1,
            "{text}"
        );
    }
}

#[test]
fn incremental_replay_cannot_readmit_a_draft_owner() {
    use agent_run_tracker::{schema::EventEnvelope, store::TelemetryDb};
    for action in ["shelve", "abandon"] {
        let w = Workspace::new("draft-incremental");
        let (id, file) = start(&w, "openai/codex/desktop");
        let read = |path: &std::path::Path| {
            fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str::<EventEnvelope>(line).unwrap())
                .collect::<Vec<_>>()
        };
        let draft = read(&file);
        assert_eq!(draft.len(), 1);
        apply(&w, &[action, "--expect-run", &id]);
        let dir = w.data.join("data/v1/repos/demo");
        let cache = w.tree.join("cold.sqlite");
        TelemetryDb::open(&cache)
            .unwrap()
            .rebuild_repo_dir(&dir)
            .unwrap();
        let mut db = TelemetryDb::open(&cache).unwrap();
        let before = db.global_summary().unwrap();
        assert_eq!(before.total_runs, 0);
        let other = success(w.start(&w.tree, "two"));
        run(&w, END);
        let visible = read(std::path::Path::new(other["jsonl_path"].as_str().unwrap()));
        for batch in [
            &draft[..],
            &[visible.as_slice(), &draft].concat(),
            &[&draft[..], &visible].concat(),
        ] {
            let result = db.ingest_events(batch);
            assert_eq!(db.global_summary().unwrap(), before, "{action}: {result:?}");
            assert_eq!(result.unwrap_err(), "run_is_draft");
            assert!(db.list_runs(None, None).unwrap().is_empty());
            assert!(db.member_endpoint(&id).unwrap().is_none());
        }
        assert_eq!(db.ingest_events(&visible).unwrap(), visible.len());
        apply(&w, &["resume", "--run", &id, "--task", &work_item("one")]);
        db.load_repo_dir(&dir).unwrap();
        assert_eq!(db.ingest_events(&draft).unwrap(), 0);
        assert_eq!(db.global_summary().unwrap().total_runs, 2);
        assert!(db.member_endpoint(&id).unwrap().is_some());
    }
}

#[test]
fn draft_keeps_native_positions_across_rebuild_and_incremental_replay() {
    use super::hosted::CODEX;
    use agent_run_tracker::{adapters::codex::parse_codex_jsonl, store::TelemetryDb};

    let w = Workspace::new("draft-native");
    let (a, _) = start(&w, "openai/codex/desktop");
    fs::write(w.tree.join("input.jsonl"), CODEX).unwrap();
    success(art(&w, &["ingest", "codex", "--file", "input.jsonl"]));
    assert_eq!(summary(&w)["total_requests"], 1);
    apply(&w, &["shelve", "--expect-run", &a]);
    let next = run(
        &w,
        &[
            "start",
            "--harness",
            "openai/codex/desktop",
            "--year-month",
            MONTH,
            "--task",
            &work_item("two"),
        ],
    );
    let b = next["run_id"].as_str().unwrap();
    let parse = |source: &str| parse_codex_jsonl(b, None, b, None, "", source).unwrap();
    let replay = parse(CODEX);
    let unrelated = parse(
        &CODEX
            .replace("\"ordinal\":1", "\"ordinal\":3")
            .replace("private-response", "other-response"),
    );
    assert_eq!(replay.len(), 1);
    let dir = w.data.join("data/v1/repos/demo");
    let cache = w.tree.join("draft.sqlite");
    TelemetryDb::open(&cache)
        .unwrap()
        .rebuild_repo_dir(&dir)
        .unwrap();
    let mut db = TelemetryDb::open(&cache).unwrap();
    let before = db.global_summary().unwrap();
    assert_eq!(before.total_runs, 1);
    assert_eq!(before.total_requests, 0);
    // The same native position can arrive with a different revision ID.
    let mut revision = CODEX.to_owned();
    revision.push_str(
        &CODEX
            .lines()
            .nth(1)
            .unwrap()
            .replace("\"ordinal\":1", "\"ordinal\":2"),
    );
    let revised = parse(&revision);
    assert_ne!(replay[0].ingest_event_id, revised[0].ingest_event_id);
    let mixed = [unrelated.as_slice(), &replay].concat();
    let reversed = [replay.as_slice(), &unrelated].concat();
    for batch in [&replay, &revised, &mixed, &reversed] {
        let result = db.ingest_events(batch);
        assert_eq!(db.global_summary().unwrap(), before, "{result:?}");
        assert_eq!(result.unwrap_err(), "conflicting_host_claim");
        assert!(db.member_endpoint(&a).unwrap().is_none());
    }
    assert_eq!(db.ingest_events(&unrelated).unwrap(), 1);
    let admitted = db.global_summary().unwrap();
    assert_eq!(admitted.total_requests, 1);

    // A second writer can supply the conflict as a file instead of a batch.
    let file = next["jsonl_path"].as_str().unwrap();
    let original = fs::read_to_string(file).unwrap();
    let row = serde_json::to_string(&replay[0]).unwrap();
    fs::write(file, format!("{original}{row}\n")).unwrap();
    assert_eq!(
        db.rebuild_repo_dir(&dir).unwrap_err(),
        "conflicting_host_claim"
    );
    assert_eq!(db.global_summary().unwrap(), admitted);
    assert_eq!(db.ingest_events(&unrelated).unwrap(), 0);
    assert_eq!(
        db.ingest_events(&replay).unwrap_err(),
        "conflicting_host_claim"
    );
    fs::write(file, original).unwrap();

    // An older cache may have endpoints but no draft ownership evidence.
    // It can be refreshed from the originals. It cannot admit a new owner.
    drop(db);
    rusqlite::Connection::open(&cache)
        .unwrap()
        .execute("UPDATE projection_state SET value = json_remove(value, '$.draft_owners', '$.draft_claims')
                  WHERE key = 'execution_admission'", [])
        .unwrap();
    let mut db = TelemetryDb::open(&cache).unwrap();
    assert_eq!(
        db.ingest_events(&replay).unwrap_err(),
        "draft_admission_missing"
    );
    assert_eq!(db.global_summary().unwrap(), admitted);
    db.load_repo_dir(&dir).unwrap();
    assert_eq!(
        db.ingest_events(&replay).unwrap_err(),
        "conflicting_host_claim"
    );

    run(&w, END);
    apply(&w, &["resume", "--run", &a, "--task", &work_item("one")]);
    db.load_repo_dir(&dir).unwrap();
    assert_eq!(
        db.ingest_events(&replay).unwrap_err(),
        "conflicting_host_claim"
    );
    assert_eq!(db.global_summary().unwrap().total_requests, 1);
    assert_eq!(db.global_summary().unwrap().total_runs, 2);
}

#[test]
fn a_draft_reserves_non_codex_claims_even_for_a_new_dataset() {
    use crate::support;
    use agent_run_tracker::store::TelemetryDb;

    let w = Workspace::new("draft-other");
    let (a, _) = start(&w, "anthropic/claude-code/desktop");
    let held = support::message("draft-message", 1, 7, 5);
    fs::write(w.tree.join("input.jsonl"), held.lines()).unwrap();
    success(art(&w, &["ingest", "claude-code", "--file", "input.jsonl"]));
    assert_eq!(summary(&w)["total_requests"], 1);
    apply(&w, &["abandon", "--expect-run", &a]);

    // This dataset does not yet have files, so it has neither a local
    // delegation endpoint nor any visible records to reject a duplicate.
    let other = w.data.join("data/v1/repos/other");
    let cache = w.tree.join("other.sqlite");
    let b = support::run(2);
    let mut begin = support::started(&b);
    if let agent_run_tracker::schema::EventPayload::RunStarted { harness_id, .. } =
        &mut begin.payload
    {
        *harness_id = "anthropic/claude-code/desktop".into();
    }
    let mut db = TelemetryDb::open(&cache).unwrap();
    assert_eq!(db.load_repo_dir(&other).unwrap(), 0);
    drop(db);
    let mut db = TelemetryDb::open(&cache).unwrap();
    let replay = held.request(&b);
    let fresh = support::message("fresh-message", 4, 5, 3).request(&b);
    let batch = [begin, fresh, replay];
    assert_eq!(
        db.ingest_events(&batch).unwrap_err(),
        "record_owned_by_other_run"
    );
    assert_eq!(db.global_summary().unwrap().total_runs, 0);
    assert!(db.member_endpoint(&a).unwrap().is_none());
    assert_eq!(db.ingest_events(&batch[..2]).unwrap(), 2);
    assert_eq!(
        db.ingest_events(&batch[2..]).unwrap_err(),
        "record_owned_by_other_run"
    );
    assert_eq!(db.global_summary().unwrap().total_requests, 1);
}

#[test]
fn an_import_is_private_but_still_owned_even_after_catalog_rebuild() {
    let w = Workspace::new("draft-claims");
    let (a, file) = start(&w, "openai/codex/cli");
    let start_only = fs::read(&file).unwrap();
    fs::write(w.tree.join("input.jsonl"), r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"demo/model","usage":{"input_tokens":10,"output_tokens":1}}"#).unwrap();
    let import = [
        "ingest",
        "codex",
        "--file",
        "input.jsonl",
        "--execution-id",
        "first-exec",
        "--source-anchor",
        "draft-thread",
    ];
    assert_eq!(success(art(&w, &import))["events_written"], 1);
    let before = fs::read(&file).unwrap();
    assert_eq!(summary(&w)["total_requests"], 1);
    apply(&w, &["shelve", "--expect-run", &a]);
    let hidden = summary(&w);
    for key in [
        "total_tasks",
        "total_runs",
        "total_requests",
        "total_tool_calls",
    ] {
        assert_eq!(hidden[key], 0, "{key} {hidden}");
    }
    assert!(
        agent_run_tracker::validate::validate_data_repo(&w.data)
            .unwrap()
            .errors
            .is_empty()
    );
    let b = success(w.start(&w.tree, "two"));
    let path = b["jsonl_path"].as_str().unwrap();
    let started = fs::read(path).unwrap();
    // CLI snapshots reserve record keys even though they do not provide
    // a Desktop position or claim individual messages.
    let replay = agent_run_tracker::adapters::codex::parse_codex_jsonl(
        b["run_id"].as_str().unwrap(),
        Some("first-exec"),
        "another-reader",
        Some("draft-thread"),
        "",
        &fs::read_to_string(w.tree.join("input.jsonl")).unwrap(),
    )
    .unwrap();
    let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap();
    assert_eq!(
        db.ingest_events(&replay).unwrap_err(),
        "record_owned_by_other_run"
    );
    assert_eq!(db.global_summary().unwrap().total_requests, 0);
    for cold in [false, true] {
        if cold {
            fs::remove_file(w.data.join(".art/catalog.sqlite")).unwrap();
        }
        // A disconnected file or even a perfectly valid earlier prefix must
        // not cause a catalog refresh to forget the draft's request.
        let away = w.root.join("saved-draft.jsonl");
        fs::rename(&file, &away).unwrap();
        refused(art(&w, &import), "draft_record_changed");
        refused(art(&w, &["report", "summary"]), "draft_record_changed");
        fs::write(&file, &start_only).unwrap();
        refused(art(&w, &import), "draft_record_changed");
        assert_eq!(fs::read(&file).unwrap(), start_only);
        assert_eq!(fs::read(path).unwrap(), started);
        fs::remove_file(&file).unwrap();
        fs::rename(away, &file).unwrap();
        refused(art(&w, &import), "record_owned_by_other_run");
        assert_eq!(fs::read(path).unwrap(), started);
        assert_eq!(fs::read(&file).unwrap(), before);
        assert_eq!(summary(&w)["total_requests"], 0);
    }
    run(&w, END);
    apply(&w, &["resume", "--run", &a, "--task", &work_item("one")]);
    assert_eq!(success(art(&w, &import))["events_written"], 0);
    assert_eq!(summary(&w)["total_requests"], 1);
}

#[test]
fn pending_evidence_survives_and_cannot_change_after_preview() {
    let w = Workspace::new("draft-pending");
    let (a, file) = start(&w, "anthropic/claude-code/desktop");
    let release = ["shelve", "--expect-run", &a];
    let stale = selection(&w, &release);
    fs::write(w.tree.join("input.jsonl"), concat!(r#"{"type":"api-request","sessionId":"T","id":"pending","timestamp":"2026-12-08T10:00:04.000Z","version":"2.1.335","params":{"model":"claude"}}"#, "\n")).unwrap();
    let imported = success(art(&w, &["ingest", "claude-code", "--file", "input.jsonl"]));
    assert_eq!(imported["pending_requests"], 1);
    let path = w.tree.join(format!(".git/art/pending/{a}.json"));
    let pending = fs::read(&path).unwrap();
    let records = fs::read(&file).unwrap();
    refused(confirmed(&w, &release, &stale), "draft_selection_changed");
    let shelved = apply(&w, &release);
    assert_eq!(shelved["pending_requests"], 1);
    assert_eq!(shelved["pending_imports"], 1);
    assert!(!shelved.to_string().contains("input.jsonl"));
    assert_eq!(fs::read(&file).unwrap(), records);
    assert_eq!(fs::read(&path).unwrap(), pending);
    let task = work_item("one");
    let resume = ["resume", "--run", &a, "--task", &task];
    let selection = selection(&w, &resume);
    fs::remove_file(&path).unwrap();
    refused(confirmed(&w, &resume, &selection), "draft_pending_changed");
    assert!(!w.pointer().exists());
    fs::write(&path, &pending).unwrap();
    success(confirmed(&w, &resume, &selection));
    assert_eq!(fs::read(&path).unwrap(), pending);
    refused(w.run(&w.tree, END), "pending_units_at_end");
    run(
        &w,
        &[
            "end",
            "--status",
            "cancelled",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_response_records",
        ],
    );
}

#[test]
fn confirmation_requires_an_explicit_destination_and_the_worktree_lock() {
    let w = Workspace::new("draft-lock");
    let (id, file) = start(&w, "openai/codex/desktop");
    let pointer = fs::read(w.pointer()).unwrap();
    let original = fs::read(&file).unwrap();
    let args = ["shelve", "--expect-run", &id];
    let key = selection(&w, &args);
    for name in ["shelve", "abandon"] {
        let row = run(&w, &[name, "--expect-run", &id]);
        crate::diagnostics::check_receipt(&["run", name], &[], &row);
    }
    refused(
        w.command(&w.tree)
            .env("ART_REPO", "demo")
            .env("ART_DATA_REPO", &w.data)
            .arg("run")
            .args(args)
            .args(["--expect-selection", &key])
            .output()
            .unwrap(),
        "draft_destination_required",
    );
    {
        let _lock = ActiveRunLock::acquire(&w.tree).unwrap();
        refused(confirmed(&w, &args, &key), "lock_held");
        assert_eq!(selection(&w, &args), key);
    }
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert_eq!(run(&w, &["drafts"])["drafts"], json!([]));
    let shelved = success(confirmed(&w, &args, &key));
    crate::diagnostics::check_receipt(&["run", "shelve"], &["expect_selection"], &shelved);
    crate::diagnostics::check_receipt(&["run", "drafts"], &[], &run(&w, &["drafts"]));
    let resumed = apply(&w, &["resume", "--run", &id, "--task", &work_item("one")]);
    crate::diagnostics::check_receipt(&["run", "resume"], &["expect_selection"], &resumed);
}

#[test]
fn reject_changed_identity_an_existing_task_or_a_prepared_handoff() {
    let w = Workspace::new("draft-identity");
    let (a, file) = start(&w, "openai/codex/desktop");
    let release = ["abandon", "--expect-run", &a];
    let key = selection(&w, &release);
    let original = fs::read(w.pointer()).unwrap();
    let mut ptr: Value = serde_json::from_slice(&original).unwrap();
    ptr["harness_id"] = json!("openai/codex/cli");
    fs::write(w.pointer(), ptr.to_string()).unwrap();
    refused(confirmed(&w, &release, &key), "draft_identity_mismatch");
    fs::write(w.pointer(), &original).unwrap();
    run(&w, &["link-task", "--task", &work_item("one")]);
    let linked = fs::read(&file).unwrap();
    refused(confirmed(&w, &release, &key), "draft_not_unlinked");
    assert_eq!(original, fs::read(w.pointer()).unwrap());
    {
        let tree = ActiveRunLock::acquire(&w.tree).unwrap();
        let state = tree.state().unwrap().unwrap();
        let mut next = state.clone();
        next.pending_handoff = Some(json!({"selection":"prepared"}));
        tree.transfer(&state, &next).unwrap();
    }
    let ticket = fs::read(w.pointer()).unwrap();
    refused(confirmed(&w, &release, &key), "handoff_pending");
    assert_eq!(ticket, fs::read(w.pointer()).unwrap());
    assert_eq!(linked, fs::read(file).unwrap());
    assert_eq!(run(&w, &["drafts"])["drafts"], json!([]));
}

fn with_readonly<T>(file: &std::path::Path, f: impl FnOnce() -> T) -> T {
    let saved = fs::metadata(file).unwrap().permissions();
    let mut readonly = saved.clone();
    readonly.set_readonly(true);
    fs::set_permissions(file, readonly).unwrap();
    let result = f();
    fs::set_permissions(file, saved).unwrap();
    result
}

#[test]
fn readonly_run_reports_the_persisted_receipt_before_retry() {
    let w = Workspace::new("draft-readonly");
    let (id, file) = start(&w, "openai/codex/desktop");
    let original = fs::read(&file).unwrap();
    apply(&w, &["shelve", "--expect-run", &id]);
    let task = work_item("one");
    let args = ["resume", "--run", &id, "--task", &task];
    let key = selection(&w, &args);
    let receipt = w.data.join(format!(".art/drafts/{id}.json"));
    let frozen = fs::read(&receipt).unwrap();
    let blocked = with_readonly(&receipt, || confirmed(&w, &args, &key));
    assert_eq!(blocked.status.code(), Some(1));
    let failure: Value = serde_json::from_slice(&blocked.stderr).unwrap();
    assert_eq!(failure["code"], "draft_receipt_failed");
    assert_eq!(failure["outcome"], "failed");
    assert_eq!(failure["steps"]["receipt"], "failed");
    assert_eq!(failure["steps"]["task_link"], "not_started");
    assert_eq!(failure["retry"], "verify_target");
    assert_eq!(fs::read(&receipt).unwrap(), frozen);
    let (first, again) = with_readonly(&file, || {
        (confirmed(&w, &args, &key), confirmed(&w, &args, &key))
    });
    let pending = &run(&w, &["drafts"])["drafts"][0];
    assert_eq!(pending["resume_task"], task);
    assert_eq!(pending["selection"], key);
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(!w.pointer().exists());
    assert_eq!(summary(&w)["total_runs"], 0);
    for (out, receipt) in [(first, "completed"), (again, "already_done")] {
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["outcome"], "partial", "{err}");
        assert_eq!(err["retry"], "verify_target");
        assert_eq!(err["code"], "draft_task_link_failed");
        assert_eq!(err["operation"], "resume");
        assert_eq!(err["run_id"], id);
        assert_eq!(
            err["steps"],
            json!({
                "receipt":receipt, "task_link":"failed", "pointer":"not_started", "receipt_cleanup":"not_started"
            })
        );
        assert!(!err.to_string().contains(&key));
    }
    refused(
        w.run(
            &w.tree,
            &["resume", "--run", &id, "--task", &work_item("two")],
        ),
        "draft_target_mismatch",
    );
    success(confirmed(&w, &args, &key));
    assert_eq!(run(&w, &["status"])["task_ids"], json!([task]));
    assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 2);
    assert_eq!(run(&w, &["drafts"])["drafts"], json!([]));
}

// A Windows handle can allow reads while blocking deletion, including
// retries that find a previously committed prefix on disk.
#[cfg(windows)]
#[test]
fn draft_cleanup_failures_report_each_durable_step() {
    use std::os::windows::fs::OpenOptionsExt;
    let hold = |path: &std::path::Path| {
        fs::File::options()
            .read(true)
            .share_mode(3)
            .open(path)
            .unwrap()
    };
    let w = Workspace::new("draft-cleanup");
    let (id, file) = start(&w, "openai/codex/desktop");
    let release = ["abandon", "--expect-run", &id];
    let key = selection(&w, &release);
    let check = |args: &[&str], key: &str, code: &str, steps: Value| {
        let out = confirmed(&w, args, key);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["outcome"], "partial", "{err}");
        assert_eq!(err["retry"], "verify_target");
        assert_eq!(err["code"], code);
        assert_eq!(err["steps"], steps);
        assert_eq!(err["run_id"], id);
        assert!(!err.to_string().contains(key));
        assert_eq!(run(&w, &["status"])["pointer_state"], "draft_pending");
        assert_eq!(summary(&w)["total_runs"], 0);
    };
    let pointer = hold(&w.pointer());
    for state in ["completed", "already_done"] {
        check(
            &release,
            &key,
            "pointer_cleanup_failed",
            json!({
                "receipt":state, "pointer":"failed"
            }),
        );
    }
    drop(pointer);
    success(confirmed(&w, &release, &key));
    assert!(!w.pointer().exists());

    let task = work_item("one");
    let resume = ["resume", "--run", &id, "--task", &task];
    let next = selection(&w, &resume);
    // Allow the receipt to be replaced, then withhold deletion on retry.
    let partial = with_readonly(&file, || confirmed(&w, &resume, &next));
    assert_eq!(partial.status.code(), Some(1));
    let receipt = w.data.join(format!(".art/drafts/{id}.json"));
    let held = hold(&receipt);
    for state in ["completed", "already_done"] {
        check(
            &resume,
            &next,
            "draft_receipt_cleanup_failed",
            json!({
                "receipt":"already_done", "task_link":state,
                "pointer":state, "receipt_cleanup":"failed"
            }),
        );
    }
    let linked = fs::read(&file).unwrap();
    drop(held);
    success(confirmed(&w, &resume, &next));
    assert_eq!(run(&w, &["status"])["task_ids"], json!([task]));
    assert_eq!(fs::read(&file).unwrap(), linked);
    assert_eq!(fs::read_to_string(&file).unwrap().lines().count(), 2);
    assert!(!receipt.exists());
}

#[test]
fn replay_each_interrupted_prefix_including_a_link_already_appended() {
    let w = Workspace::new("draft-crash");
    let (a, file) = start(&w, "openai/codex/desktop");
    let open = fs::read(&file).unwrap();
    let owner = fs::read(w.pointer()).unwrap();
    let release = ["shelve", "--expect-run", &a];
    let key = selection(&w, &release);
    success(confirmed(&w, &release, &key));
    let receipt = w.data.join(format!(".art/drafts/{a}.json"));
    let frozen = fs::read_to_string(&receipt).unwrap();
    let task = work_item("one");
    let check_pending = || {
        let result = success(art(
            &w,
            &[
                "preflight",
                "--task",
                &task,
                "--harness",
                "openai/codex/desktop",
                "--expect-run",
                &a,
            ],
        ));
        assert_eq!(result["decision"], "stop", "{result}");
        assert_eq!(result["reasons"][0], "draft_pending");
        assert_eq!(result["pointer"]["state"], "draft_pending");
        assert!(result["pointer"]["task_linked"].is_null());
        assert!(!result.to_string().contains(&key));
    };

    // The receipt was published and the process stopped before clear.
    fs::write(w.pointer(), &owner).unwrap();
    assert_eq!(run(&w, &["status"])["pointer_state"], "draft_pending");
    check_pending();
    refused(
        w.run(&w.tree, &["link-task", "--task", &work_item("one")]),
        "run_is_draft",
    );
    let resume = ["resume", "--run", &a, "--task", &task];
    refused(w.run(&w.tree, &resume), "draft_release_pending");
    success(confirmed(&w, &release, &key));
    assert_eq!(fs::read_to_string(&receipt).unwrap(), frozen);
    assert_eq!(fs::read(&file).unwrap(), open);

    let next = selection(&w, &resume);
    let prepared = frozen.replace(&key, &next).replace(
        "\"resume_task\":null",
        &format!("\"resume_task\":\"{task}\""),
    );
    // Save the real, deterministic link and activated pointer for replay.
    success(confirmed(&w, &resume, &next));
    let linked = fs::read(&file).unwrap();
    for (has_link, has_pointer) in [(false, false), (true, false), (true, true)] {
        fs::write(&receipt, &prepared).unwrap();
        fs::write(&file, if has_link { &linked } else { &open }).unwrap();
        if !has_pointer {
            fs::remove_file(w.pointer()).unwrap();
        } else {
            check_pending();
        }
        assert_eq!(summary(&w)["total_runs"], 0);
        assert_eq!(run(&w, &["drafts"])["drafts"][0]["resume_task"], task);
        refused(
            w.run(
                &w.tree,
                &["resume", "--run", &a, "--task", &work_item("two")],
            ),
            "draft_target_mismatch",
        );
        success(confirmed(&w, &resume, &next));
        assert!(!receipt.exists());
        assert_eq!(fs::read(&file).unwrap(), linked);
        assert_eq!(fs::read(w.pointer()).unwrap(), owner);
    }
    run(&w, END);
}

#[test]
fn an_unverified_receipt_cannot_hide_changes_or_enable_writes() {
    let w = Workspace::new("draft-changed");
    let (a, file) = start(&w, "openai/codex/desktop");
    apply(&w, &["abandon", "--expect-run", &a]);
    let receipt = w.data.join(format!(".art/drafts/{a}.json"));
    let saved = fs::read(&receipt).unwrap();
    let before = fs::read(&file).unwrap();
    fs::write(&receipt, b"{}").unwrap();
    refused(w.run(&w.tree, &["drafts"]), "invalid_draft");
    refused(art(&w, &["report", "summary"]), "invalid_draft");
    refused(
        w.run(
            &w.tree,
            &[
                "link-task",
                "--run",
                &a,
                "--year-month",
                MONTH,
                "--task",
                &work_item("one"),
            ],
        ),
        "run_is_draft",
    );
    fs::write(&receipt, &saved).unwrap();
    fs::write(&file, [&before[..], b"\n"].concat()).unwrap();
    refused(
        w.run(
            &w.tree,
            &["resume", "--run", &a, "--task", &work_item("one")],
        ),
        "draft_record_changed",
    );
    refused(art(&w, &["report", "summary"]), "draft_record_changed");
    assert_eq!(fs::read(&receipt).unwrap(), saved);
    assert!(!w.pointer().exists());
}

#[test]
fn a_draft_cannot_supply_another_datasets_counter_baseline() {
    let w = Workspace::new("draft-context");
    let (id, _) = start(&w, "openai/codex/cli");
    fs::write(
        w.data.join(super::DATASETS_FILE),
        json!({"schema_version":1, "datasets":{
            "demo":{"work_items":"gh:example/demo"},
            "other":{"work_items":"gh:example/other"}
        }})
        .to_string(),
    )
    .unwrap();
    let other = |args: &[&str]| {
        success(
            w.command(&w.tree)
                .args(["--repo", "other", "--data-repo"])
                .arg(&w.data)
                .args(args)
                .output()
                .unwrap(),
        )
    };
    let reading = |id: &str, at: u64, input: u64, output: u64| {
        let header = json!({"type":"thread.started","thread_id":"shared"});
        let turn = json!({"type":"turn.completed","timestamp_ms":at,"model":"m",
            "usage":{"input_tokens":input,"output_tokens":output}});
        fs::write(w.tree.join(id), format!("{header}\n{turn}\n")).unwrap();
    };
    reading("first", 100, 10, 1);
    success(art(
        &w,
        &["ingest", "codex", "--file", "first", "--execution-id", "a"],
    ));
    apply(&w, &["shelve", "--expect-run", &id]);
    let task = "gh:example/other#2";
    other(&[
        "run",
        "start",
        "--harness",
        "openai/codex/cli",
        "--task",
        task,
    ]);
    reading("later", 200, 15, 2);
    other(&["ingest", "codex", "--file", "later", "--execution-id", "b"]);
    let report = || other(&["report", "task", task]);
    let hidden = report();
    assert_eq!(hidden["observed_input_tokens"], 0);
    assert_eq!(hidden["observed_output_tokens"], 0);
    assert!(
        hidden["coverage_warnings"]
            .to_string()
            .contains("missing_initial_baseline")
    );
    fs::remove_file(w.data.join(".art/catalog.sqlite")).unwrap();
    assert_eq!(report(), hidden);
    other(&[&["run"][..], END].concat());
    apply(&w, &["resume", "--run", &id, "--task", &work_item("one")]);
    let resumed = report();
    assert_eq!(resumed["observed_input_tokens"], 5);
    assert_eq!(resumed["observed_output_tokens"], 1);
}
