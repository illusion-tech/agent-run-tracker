//! Backfilled T3 launches have independent native coordinates and owners.
use super::*;
use agent_run_tracker::{
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    store::TelemetryDb,
};
use sha2::{Digest, Sha256};
use std::path::PathBuf;

struct Case {
    w: Workspace,
    id: String,
    month: String,
    file: PathBuf,
}

impl Case {
    fn new(raw: &str, session: &str, first: usize, last: usize) -> Self {
        let w = Workspace::new("hosted-backfill");
        w.declare(&w.tree);
        fs::write(w.tree.join("cx.jsonl"), raw).unwrap();
        let bytes: String = raw
            .split_inclusive('\n')
            .take(last)
            .skip(first - 1)
            .collect();
        let registration = json!({
            "schema_version":1,"dataset":"demo","task_id":work_item("one"),
            "evidence_id":"private-registration",
            "target":{"session_id":session,"harness_id":T3,"harness_version":"unknown","role":"implementation",
                "runtime":{"runtime_id":CX}},
            "source":{"first":first,"last":last,"sha256":format!("{:x}",Sha256::digest(bytes.as_bytes()))}
        });
        fs::write(w.tree.join("registration.json"), registration.to_string()).unwrap();
        let mut args = vec![
            "backfill",
            "--file",
            "cx.jsonl",
            "--evidence-file",
            "registration.json",
        ];
        let preview = success(w.run(&w.tree, &args));
        args.extend(["--expect-selection", preview["selection"].as_str().unwrap()]);
        let registered = success(w.run(&w.tree, &args));
        let id = registered["run_id"].as_str().unwrap().to_owned();
        let month = registered["year_month"].as_str().unwrap().to_owned();
        let file =
            agent_run_tracker::write::resolve_run_file(&w.data, "demo", &month, &id).unwrap();
        Self { w, id, month, file }
    }

    fn guarded(&self, proof: &Value, only: bool, token: Option<&str>) -> Output {
        let codex = proof["runtime_id"] == CX;
        fs::write(self.w.tree.join("proof.json"), proof.to_string()).unwrap();
        let mut args = vec!["ingest"];
        if token.is_none() {
            args.push("inspect");
        }
        let from = proof["from"].to_string();
        let to = proof["to"].to_string();
        if codex {
            args.extend([
                "codex",
                "--file",
                "cx.jsonl",
                "--from-ordinal",
                &from,
                "--to-ordinal",
                &to,
            ]);
        } else {
            args.extend([
                "antigravity",
                "--file",
                "ag.jsonl",
                "--from-step",
                &from,
                "--to-step",
                &to,
                "--source-anchor",
                "private-transcript",
            ]);
        }
        args.extend([
            "--evidence-file",
            "proof.json",
            "--run",
            &self.id,
            "--year-month",
            &self.month,
            "--runtime",
            proof["runtime_id"].as_str().unwrap(),
            "--agent-ref",
            proof["agent_ref"].as_str().unwrap(),
        ]);
        if only {
            args.push("--receipts-only");
        }
        if let Some(s) = token {
            args.extend(["--expect-selection", s]);
        } else {
            args.extend(["--harness", T3]);
        }
        command(&self.w, &args)
    }

    fn import(&self, proof: &Value) -> Value {
        let dry = success(self.guarded(proof, false, None));
        let token = dry["selection"].as_str();
        success(self.guarded(proof, false, token));
        assert_eq!(
            success(self.guarded(proof, false, token))["events_written"],
            0
        );
        dry["binding"]["backfill"].clone()
    }

    fn end(&self) {
        success(self.w.run(
            &self.w.tree,
            &[
                "end",
                "--run",
                &self.id,
                "--year-month",
                &self.month,
                "--status",
                "incomplete",
                "--completeness",
                "partial",
                "--gap-reason",
                "missing_usage",
            ],
        ));
    }

    fn text(&self) -> String {
        fs::read_to_string(&self.file).unwrap()
    }

    // Model a file produced by the old writer. Only the synthetic fixture
    // is rewritten, before any calls to the evidence-only workflow.
    fn legacy(&self) -> String {
        let text: String = self
            .text()
            .split_inclusive('\n')
            .filter(|l| !l.contains("hosted_backfill_import"))
            .collect();
        fs::write(&self.file, &text).unwrap();
        success(command(&self.w, &["sync", "rebuild"]));
        text
    }

    fn detail(&self) -> Value {
        success(command(
            &self.w,
            &["report", "runs", &work_item("one"), "--run", &self.id],
        ))["runs"][0]
            .clone()
    }
}

#[test]
fn receipts_use_original_lines_and_only_independently_selected_requests() {
    let mut proof = cx("");
    let second = CODEX
        .lines()
        .nth(1)
        .unwrap()
        .replace("private-response", "private-second")
        .replace("\"ordinal\":1", "\"ordinal\":2");
    let raw = format!(
        "{}\r\n{second}\r\n",
        CODEX.trim_end().replace('\n', "\r\n\r\n")
    );
    let c = Case::new(&raw, SESSION, 3, 3);
    proof["run_id"] = json!(c.id);
    proof["to"] = json!(2);
    proof["requests"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position":2,"response_id":"private-second"}));
    let review = c.import(&proof);
    assert_eq!(review["eligible_records"], 1);
    assert_eq!(review["reasons"]["backfill_selection_outside_interval"], 1);
    let text = c.text();
    let mut events: Vec<EventEnvelope> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let last = events.pop().unwrap();
    let EventPayload::ExecutionEvidence {
        fact: ExecutionFact::HostedBackfillImport(receipt),
    } = last.payload
    else {
        panic!()
    };
    assert_eq!(receipt.records.len(), 1);
    assert_eq!(receipt.records[0].line, 3);
    assert_eq!(receipt.records[0].position, 1);
    for change in 0..5 {
        let mut bad = receipt.clone();
        match change {
            0 => bad.records[0].line = 2,
            1 => bad.records[0].position = 2,
            2 => bad.records[0].member = bad.registration.clone(),
            3 => bad.interval.source = bad.registration.clone(),
            _ => bad.source_digest = bad.registration.clone(),
        }
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&events).unwrap();
        let fake =
            ExecutionFact::HostedBackfillImport(bad).event(&c.id, last.recorded_at_ms.unwrap());
        assert!(db.ingest_events(&[fake]).is_err());
    }
    reject(c.guarded(&proof, true, None), "missing_hosted_backfill");
    c.end();
    let before = c.legacy();
    let dry = success(c.guarded(&proof, true, None));
    assert_eq!(dry["binding"]["backfill"]["remaining_records"], 1);
    let token = dry["selection"].as_str();
    reject(c.guarded(&proof, false, token), "stale_selection");
    fs::write(c.w.tree.join("cx.jsonl"), raw.replace("\r\n", "\n")).unwrap();
    reject(c.guarded(&proof, true, token), "stale_selection");
    let changed = success(c.guarded(&proof, true, None));
    assert_eq!(
        changed["binding"]["backfill"]["reasons"]["unverified_backfill_source"],
        1
    );
    assert_eq!(c.text(), before);
    fs::write(c.w.tree.join("cx.jsonl"), &raw).unwrap();
    assert_eq!(success(c.guarded(&proof, true, token))["events_written"], 1);
    assert_eq!(success(c.guarded(&proof, true, token))["events_written"], 0);
    assert_eq!(
        c.detail()["timing"]["backfill_coverage"]["unverified_records"],
        1
    );
}

#[test]
fn reconnect_metadata_needs_its_own_physical_evidence_on_import_and_repair() {
    let header = CODEX.lines().next().unwrap();
    let request = CODEX.lines().nth(1).unwrap();
    let first = request.replace("\"model\":\"gpt-5.4\",", "");
    let second = request.replace("\"ordinal\":1", "\"ordinal\":7");
    let repeat = request.replace("\"ordinal\":1", "\"ordinal\":9");
    let state = json!({"ordinal":3,"type":"world_state","payload":{}});
    let raw = format!("{header}\r\n{first}\r\n{state}\r\n{second}\r\n{repeat}\r\n");
    for (last, covered) in [(2, false), (4, true)] {
        let c = Case::new(&raw, SESSION, 1, last);
        let proof = cx(&c.id);
        let check = |review: &Value| {
            assert_eq!(review["eligible_records"], usize::from(covered));
            assert_eq!(review["remaining_records"], usize::from(!covered));
            if !covered {
                assert_eq!(review["reasons"]["backfill_metadata_outside_interval"], 1);
            }
        };
        check(&c.import(&proof));
        let imported = c.text();
        let measurements: Vec<Value> = imported
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap())
            .filter(|v| v["event_type"] == "request_completed")
            .collect();
        assert_eq!(measurements.len(), 1);
        assert_eq!(measurements[0]["raw_model_id"], "gpt-5.4");
        assert_eq!(measurements[0]["usage"]["input_tokens"], 300);
        assert_eq!(imported.contains("hosted_backfill_import"), covered);
        c.end();
        let before = c.legacy();
        let old = c.detail();
        let preview = success(c.guarded(&proof, true, None));
        check(&preview["binding"]["backfill"]);
        let token = preview["selection"].as_str();
        assert_eq!(
            success(c.guarded(&proof, true, token))["events_written"],
            usize::from(covered)
        );
        assert_eq!(success(c.guarded(&proof, true, token))["events_written"], 0);
        let saved = c.text();
        let appended = saved.strip_prefix(&before).unwrap();
        if covered {
            let receipt: Value = serde_json::from_str(appended.trim()).unwrap();
            assert_eq!(
                receipt["fact"]["records"][0]["dependencies"],
                json!([{"line":4,"position":7}])
            );
            let EventEnvelope {
                payload:
                    EventPayload::ExecutionEvidence {
                        fact: ExecutionFact::HostedBackfillImport(receipt),
                    },
                ..
            } = serde_json::from_str(appended.trim()).unwrap()
            else {
                panic!()
            };
            let original: Vec<EventEnvelope> = before
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            for (line, position) in [(5, 7), (2, 7), (4, 1)] {
                let mut bad = receipt.clone();
                bad.records[0].dependencies[0].line = line;
                bad.records[0].dependencies[0].position = position;
                let mut db = TelemetryDb::open_in_memory().unwrap();
                db.ingest_events(&original).unwrap();
                let invalid = ExecutionFact::HostedBackfillImport(bad).event(&c.id, 1);
                assert!(db.ingest_events(&[invalid]).is_err());
            }
        } else {
            assert!(appended.is_empty());
        }
        let after = c.detail();
        assert_eq!(
            after["timing"]["backfill_coverage"]["verified_records"],
            usize::from(covered)
        );
        assert_eq!(
            after["timing"]["backfill_coverage"]["unverified_records"],
            usize::from(!covered)
        );
        assert_eq!(after["metric_coverage"], old["metric_coverage"]);
        success(command(&c.w, &["validate"]));
        success(command(&c.w, &["sync", "rebuild"]));
        assert_eq!(after, c.detail());
        assert_eq!(saved, c.text());
    }
}

#[test]
fn only_contributing_context_and_reconnect_rows_limit_each_request() {
    let mut request: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
    let first = request.clone();
    let context = json!({"ordinal":2,"type":"turn_context","payload":{"turn_id":"private-turn","effort":"high"}});
    request["ordinal"] = json!(3);
    request["payload"]["turn_id"] = json!("private-turn");
    let mut other = first.clone();
    other["ordinal"] = json!(4);
    other["payload"]["response_id"] = json!("private-other");
    let raw = format!("{CODEX}{context}\n{request}\n{other}\n");
    let c = Case::new(&raw, SESSION, 1, 3);
    let proof = cx(&c.id);
    let review = c.import(&proof);
    assert_eq!(review["reasons"]["backfill_metadata_outside_interval"], 1);
    let c = Case::new(&raw, SESSION, 1, 4);
    assert_eq!(c.import(&cx(&c.id))["eligible_records"], 1);
    let saved = c.text();
    let receipt: Value = serde_json::from_str(saved.lines().last().unwrap()).unwrap();
    assert_eq!(
        receipt["fact"]["records"][0]["dependencies"],
        json!([{"line":3,"position":2},{"line":4,"position":3}])
    );

    // A fallback supplied before the registered interval is also evidence.
    // The next explicit turn has no such dependency.
    let mut independent = other.clone();
    independent["ordinal"] = json!(5);
    independent["payload"]["response_id"] = json!("private-independent");
    independent["payload"]["turn_id"] = json!("private-unrelated");
    let raw = format!("{CODEX}{context}\n{other}\n{independent}\n");
    let c = Case::new(&raw, SESSION, 4, 5);
    let mut proof = cx(&c.id);
    proof["from"] = json!(4);
    proof["to"] = json!(5);
    proof["requests"] = json!([{"position":4,"response_id":"private-other"},{"position":5,"response_id":"private-independent"}]);
    let review = c.import(&proof);
    assert_eq!(review["reasons"]["backfill_metadata_outside_interval"], 1);
    assert_eq!(review["eligible_records"], 1);
    assert_eq!(
        c.detail()["timing"]["backfill_coverage"]["unverified_records"],
        1
    );
}

#[test]
fn a_child_can_review_its_own_context_but_never_claim_an_unselected_prefix() {
    let c = Case::new(CODEX, SESSION, 1, 2);
    c.import(&cx(&c.id));
    let (mut rows, mut proof) = child::child(&c.id, "child-2");
    rows.insert(
        8,
        json!({"type":"turn_context","payload":{"turn_id":"private-active","effort":"high"}}),
    );
    rows[9]["payload"]["turn_id"] = json!("private-active");
    rows[12]["payload"]["turn_id"] = json!("private-unrelated");
    proof["from"] = json!(9);
    proof["to"] = json!(12);
    proof["requests"][0]["position"] = json!(9);
    proof["requests"][1]["position"] = json!(12);
    child::put(&c.w, &rows, &proof);
    let narrow = c.import(&proof);
    assert_eq!(narrow["sources"][0]["interval"]["first"], 10);
    assert_eq!(narrow["eligible_records"], 1);
    assert_eq!(narrow["reasons"]["backfill_metadata_outside_interval"], 1);
    c.end();
    let before = c.text();
    proof["from"] = json!(8);
    let review = success(c.guarded(&proof, true, None));
    let source = &review["binding"]["backfill"]["sources"][0];
    assert_eq!(source["interval"]["first"], 9);
    assert_eq!(source["eligible_records"], 1);
    assert_eq!(source["already_covered_records"], 1);
    let token = review["selection"].as_str();
    assert_eq!(success(c.guarded(&proof, true, token))["events_written"], 1);
    assert_eq!(success(c.guarded(&proof, true, token))["events_written"], 0);
    let saved = c.text();
    let receipt: Value = serde_json::from_str(saved.strip_prefix(&before).unwrap().trim()).unwrap();
    assert_eq!(
        receipt["fact"]["records"][0]["dependencies"],
        json!([{"line":9,"position":8}])
    );
    assert_eq!(
        c.detail()["timing"]["backfill_coverage"]["verified_records"],
        3
    );
    success(command(&c.w, &["validate"]));
}

#[test]
fn ended_run_adds_only_receipts_for_independent_sources_in_any_order() {
    let c = Case::new(CODEX, SESSION, 1, 2);
    let root = cx(&c.id);
    c.import(&root);
    let (log, child) = child::child(&c.id, "child-2");
    child::put(&c.w, &log, &child);
    assert_eq!(c.import(&child)["eligible_records"], 2);
    fs::write(c.w.tree.join("ag.jsonl"), ANTI).unwrap();
    let delegate = ag(&c.id);
    assert_eq!(c.import(&delegate)["eligible_records"], 1);
    c.end();
    let before = c.legacy();
    let initial = c.detail();
    assert_eq!(
        initial["timing"]["backfill_coverage"]["unverified_records"],
        4
    );
    let dry = success(c.guarded(&child, true, None));
    let token = dry["selection"].as_str();
    let review = &dry["binding"]["backfill"];
    assert_eq!(review["eligible_records"], 2);
    assert_eq!(review["reasons"]["outside_reviewed_selection"], 2);
    assert_eq!(review["sources"][0]["interval"]["first"], 9);
    let mut wrong = child.clone();
    wrong["thread_id"] = json!("private-wrong");
    reject(c.guarded(&wrong, true, None), "invalid_delegation");
    let mut corrupted = log.clone();
    corrupted[8]["payload"]["usage"]["output_tokens"] = json!(9);
    child::put(&c.w, &corrupted, &child);
    assert!(!c.guarded(&child, true, token).status.success());
    assert_eq!(c.text(), before);
    child::put(&c.w, &log, &child);
    let mut narrower = child.clone();
    narrower["to"] = json!(8);
    narrower["requests"].as_array_mut().unwrap().truncate(1);
    let partial = success(c.guarded(&narrower, true, None));
    assert_eq!(
        success(c.guarded(&narrower, true, partial["selection"].as_str()))["events_written"],
        1
    );
    assert_eq!(success(c.guarded(&child, true, token))["events_written"], 1);
    assert_eq!(success(c.guarded(&child, true, token))["events_written"], 0);
    assert_eq!(
        c.detail()["timing"]["backfill_coverage"]["unverified_records"],
        2
    );
    fs::write(c.w.tree.join("cx.jsonl"), CODEX).unwrap();
    for proof in [&root, &delegate] {
        let p = success(c.guarded(proof, true, None));
        assert_eq!(
            success(c.guarded(proof, true, p["selection"].as_str()))["events_written"],
            1
        );
    }
    let saved = c.text();
    assert!(saved.starts_with(&before));
    assert!(
        saved[before.len()..]
            .lines()
            .all(|s| s.contains("hosted_backfill_import") && !s.contains("private-"))
    );
    let after = c.detail();
    assert_eq!(after["timing"]["backfill_coverage"]["verified_records"], 4);
    assert_eq!(
        after["timing"]["backfill_coverage"]["unverified_records"],
        0
    );
    assert_eq!(
        after["timing"]["backfill_coverage"]["hosted_sources"]
            .as_object()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(after["metric_coverage"], initial["metric_coverage"]);
    assert_eq!(after["status"], initial["status"]);
    success(command(&c.w, &["validate"]));
    success(command(&c.w, &["sync", "rebuild"]));
    assert_eq!(after, c.detail());
    assert_eq!(saved, c.text());
}

#[test]
fn a_compaction_gap_and_late_tool_result_are_never_backfilled_as_measurements() {
    let extra = [
        json!({"ordinal":2,"type":"compacted","payload":{"compaction_response_id":"private-gap"}}),
        json!({"ordinal":3,"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"private-call"}}),
        json!({"ordinal":4,"type":"token_usage_record","payload":{
            "session_id":SESSION,"thread_id":SESSION,"response_id":"private-extra",
            "model":"gpt-5.4","usage":{"input_tokens":4,"output_tokens":1}}}),
        json!({"ordinal":5,"type":"response_item","payload":{"type":"function_call_output","call_id":"private-call","success":true}}),
    ];
    let raw = format!(
        "{CODEX}{}",
        extra.iter().map(|r| format!("{r}\n")).collect::<String>()
    );
    let c = Case::new(&raw, SESSION, 1, 5);
    let mut proof = cx(&c.id);
    c.import(&proof);
    c.end();
    let before = c.legacy();
    proof["to"] = json!(4);
    proof["requests"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position":4,"response_id":"private-extra"}));
    let preview = success(c.guarded(&proof, true, None));
    let review = &preview["binding"]["backfill"];
    assert_eq!(
        review["independent_gaps"],
        json!(["missing_compaction_response"])
    );
    assert_eq!(review["eligible_records"], 1);
    assert_eq!(review["excluded_new_records"], 1);
    assert_eq!(review["new_measurements"], 0);
    assert_eq!(
        success(c.guarded(&proof, true, preview["selection"].as_str()))["events_written"],
        1
    );
    let saved = c.text();
    let appended = saved.strip_prefix(&before).unwrap();
    assert_eq!(appended.lines().count(), 1);
    assert!(appended.contains("hosted_backfill_import"));
    let row = c.detail();
    assert_eq!(row["timing"]["observed_requests"], 1);
    assert_eq!(row["timing"]["backfill_coverage"]["verified_records"], 1);
    assert_eq!(row["status"], "incomplete");
}

#[test]
fn timeline_receipt_never_uses_a_launch_ordinal_as_a_native_position() {
    use super::timeline::{codex_log, host, item};
    let first = codex_log(1);
    let tail = codex_log(2)
        .lines()
        .skip(1)
        .enumerate()
        .map(|(i, s)| {
            let mut v: Value =
                serde_json::from_str(&s.replace("private-session-2", "private-session-1")).unwrap();
            v["ordinal"] = json!(i + 5);
            format!("{v}\n")
        })
        .collect::<String>();
    let c = Case::new(&format!("{first}{tail}"), "private-session-1", 6, 9);
    let evidence = json!({"schema_version":5,"run_id":c.id,"thread":{"threadId":ROOT,"runCount":40},
        "fromOrdinal":40,"toOrdinal":40,
        "recentRuns":[{"runId":host(40),"ordinal":40,"providerInstanceId":"codex","status":"completed","fileIndex":0}],
        "items":[item(40,"codex","assistant_message","msg_private-codex-0002")]});
    fs::write(c.w.tree.join("timeline.json"), evidence.to_string()).unwrap();
    let import = |only: bool, selection: Option<&str>| {
        let mut args = vec![
            "ingest",
            "t3",
            "--run",
            &c.id,
            "--year-month",
            &c.month,
            "--file",
            "cx.jsonl",
            "--evidence-file",
            "timeline.json",
        ];
        if only {
            args.push("--receipts-only");
        }
        if let Some(s) = selection {
            args.extend(["--expect-selection", s]);
        }
        success(command(&c.w, &args))
    };
    let dry = import(false, None);
    assert_eq!(dry["backfill"][0]["review"]["eligible_records"], 1);
    import(false, dry["selection"].as_str());
    assert_eq!(
        import(false, dry["selection"].as_str())["events_written"],
        0
    );
    c.end();
    let before = c.legacy();
    let p = import(true, None);
    assert_eq!(p["turns"][0]["ordinal"], 40);
    assert_eq!(c.text(), before);
    assert_eq!(import(true, p["selection"].as_str())["events_written"], 1);
    assert_eq!(import(true, p["selection"].as_str())["events_written"], 0);
    let saved = c.text();
    let receipt: Value = serde_json::from_str(saved.strip_prefix(&before).unwrap().trim()).unwrap();
    let r = &receipt["fact"]["records"][0];
    assert_eq!(r["line"], 7);
    assert_eq!(r["position"], 6);
    assert_eq!(
        c.detail()["timing"]["backfill_coverage"]["verified_records"],
        1
    );
    success(command(&c.w, &["validate"]));
}
