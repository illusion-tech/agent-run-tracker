mod support;

use std::fs;
use std::process::Command;

use agent_run_tracker::identity::{
    AntigravityPart, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, MCODE_SESSION, McodePart, OtlpRecord,
    PublicAnchor, RecordKey, TranscriptRecord,
};
use agent_run_tracker::pricing::{CostBasisKey, PriceCategory, ReportedCostBasis};
use agent_run_tracker::schema::{
    Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RemovedRunEndedFields, RunStatus,
};
use agent_run_tracker::store::{RunFilter, TelemetryDb, breakdown::By, compare::Cohort};
use serde_json::{Value, json};
use support::{
    append, linked, reading, repo_dir, run, run_file, started, started_under, task, temp,
};

const ANTIGRAVITY_TRANSCRIPT: &str = "antigravity_transcript";
const DEC_03_2026_MS: i64 = DEC_02_2026_MS + 86_400_000; // 2026-12-03T00:00:00.000Z
const JAN_11_2027_MS: i64 = 1_799_711_999_999; // 2027-01-11T23:59:59.999Z
const JAN_12_2027_MS: i64 = 1_799_712_000_000; // 2027-01-12T00:00:00.000Z
const DEC_02_2026_MS: i64 = 1_796_169_600_000; // 2026-12-02T00:00:00.000Z

/// The version of the bundled pricelist that reports recompute from.
fn pricelist_version() -> &'static str {
    agent_run_registry::pricelist()
        .expect("the bundled pricelist loads")
        .pricelist_version()
}

fn req_event(
    run_id: &str,
    seq: u32,
    source: &str,
    model: &str,
    recorded_at_ms: Option<i64>,
    usage: NormalizedUsage,
    cost: Option<(f64, CostBasis)>,
) -> EventEnvelope {
    req_event_with_mode(
        run_id,
        seq,
        source,
        model,
        recorded_at_ms,
        usage,
        cost,
        MetricMode::Delta,
        MetricScope::RunSelf,
    )
}

#[allow(clippy::too_many_arguments)]
fn req_event_with_mode(
    run_id: &str,
    seq: u32,
    source: &str,
    model: &str,
    recorded_at_ms: Option<i64>,
    usage: NormalizedUsage,
    cost: Option<(f64, CostBasis)>,
    metric_mode: MetricMode,
    scope: MetricScope,
) -> EventEnvelope {
    let raw_id = format!("{run_id}_{seq}");
    let (key, native_event_id, native_message_id) = match source {
        CLAUDE_TRANSCRIPT => (
            RecordKey::ClaudeTranscript(TranscriptRecord::Message(raw_id.clone())),
            None,
            Some(raw_id),
        ),
        CLAUDE_OTLP => (
            RecordKey::ClaudeOtlp(OtlpRecord::Request(raw_id.clone())),
            Some(raw_id),
            None,
        ),
        MCODE_SESSION => (
            RecordKey::Mcode {
                native_id: raw_id.clone(),
                part: McodePart::Request,
            },
            Some(raw_id),
            None,
        ),
        ANTIGRAVITY_TRANSCRIPT => (
            RecordKey::Antigravity {
                anchor: PublicAnchor::derive(source, run_id),
                step: u64::from(seq),
                part: AntigravityPart::Request,
            },
            None,
            None,
        ),
        other => panic!("unsupported test source {other}"),
    };
    let ingest_event_id = key.encode();
    let req_id = key.entity(run_id);
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id,
        native_event_id,
        run_id: run_id.to_owned(),
        recorded_at_ms,
        payload: EventPayload::RequestCompleted {
            request_id: req_id,
            native_message_id,
            raw_model_id: model.to_owned(),
            effort: EffortTriple::default(),
            status: RunStatus::Succeeded,
            started_at_ms: None,
            ended_at_ms: None,
            request_latency_ms: Some(10),
            run_api_duration_ms: None,
            run_duration_ms: None,
            usage,
            observed_usage: None,
            raw_usage: None,
            cost_usd: cost.map(|(v, _)| v),
            cost_basis: cost.map(|(_, b)| b),
            counter_stream: None,
            provenance: Provenance {
                source: source.to_owned(),
                producer_instance_id: run_id.to_owned(),
                source_anchor: (source == ANTIGRAVITY_TRANSCRIPT)
                    .then(|| PublicAnchor::derive(source, run_id).to_string()),
                metric_mode,
                scope,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
        },
    }
}

fn art_bin() -> &'static str {
    env!("CARGO_BIN_EXE_art")
}

#[test]
fn partition_claude_and_minimax_recompute_with_exact_and_lower_bound() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_claude = run(1);
    let t_claude = task(101);
    let r_minimax = run(2);
    let t_minimax = task(102);

    db.ingest_events(&[
        started(&r_claude),
        linked(&r_claude, &t_claude),
        req_event(
            &r_claude,
            1,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(10_000),
                cache_write_input_tokens: Some(2_000),
                output_tokens: Some(500),
                reasoning_output_tokens: Some(100),
            },
            None,
        ),
        started(&r_minimax),
        linked(&r_minimax, &t_minimax),
        req_event(
            &r_minimax,
            1,
            MCODE_SESSION,
            "MiniMax-M4",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(4_000),
                cache_write_input_tokens: None,
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
            None,
        ),
    ])
    .unwrap();

    let s_claude = db.task_summary(&t_claude).unwrap();
    let expected_claude = (1_000.0 * 4.0 + 10_000.0 * 0.2 + 2_000.0 * 5.0 + 500.0 * 20.0) / 1e6;
    assert_eq!(
        s_claude.cost_basis,
        Some(ReportedCostBasis::PricelistRecomputed)
    );
    assert_eq!(s_claude.pricelist_versions, vec![pricelist_version()]);
    // claude_code_transcript declares unrecorded-calls Run coverage gaps, so task-level exact is None
    // while observed_estimated_cost_usd preserves the proven request sum lower bound.
    assert_eq!(s_claude.estimated_cost_usd, None);
    assert!((s_claude.observed_estimated_cost_usd.unwrap() - expected_claude).abs() < 1e-12);
    assert_eq!(
        s_claude.pricelist.as_ref().unwrap().models[0].canonical_model,
        "anthropic/claude-opus-5-5"
    );

    let s_minimax = db.task_summary(&t_minimax).unwrap();
    let expected_minimax_lo = (1_000.0 * 0.8 + 4_000.0 * 0.05 + 500.0 * 3.1) / 1e6;
    assert_eq!(
        s_minimax.cost_basis,
        Some(ReportedCostBasis::PricelistRecomputed)
    );
    assert_eq!(s_minimax.estimated_cost_usd, None);
    assert!((s_minimax.observed_estimated_cost_usd.unwrap() - expected_minimax_lo).abs() < 1e-12);
}

#[test]
fn subsets_gemini_effective_date_switch_and_conservative_bounds() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_before = run(3);
    let r_after = run(4);
    let t_gemini = task(103);

    let usage_with_cw = NormalizedUsage {
        input_tokens: Some(2_000),
        uncached_input_tokens: None,
        cache_read_input_tokens: Some(200),
        cache_write_input_tokens: Some(1_000),
        output_tokens: Some(100),
        reasoning_output_tokens: Some(20),
    };

    db.ingest_events(&[
        started(&r_before),
        linked(&r_before, &t_gemini),
        req_event(
            &r_before,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon-medium",
            Some(JAN_11_2027_MS),
            usage_with_cw.clone(),
            None,
        ),
        started(&r_after),
        linked(&r_after, &t_gemini),
        req_event(
            &r_after,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon-medium",
            Some(JAN_12_2027_MS),
            usage_with_cw,
            None,
        ),
    ])
    .unwrap();

    // Note `r_before` cache_write rate is $3.00 and `r_after` is $3.75. Both have unknown uncached_input_tokens.
    let details = db
        .filtered_run_details(&t_gemini, RunFilter::default())
        .unwrap();
    assert_eq!(details.runs.len(), 2);
    let pl_before = details.runs[0].direct.cost.pricelist.as_ref().unwrap();
    let pl_after = details.runs[1].direct.cost.pricelist.as_ref().unwrap();
    assert_eq!(pl_before.models[0].effective_date, "2026-12-03");
    assert_eq!(pl_after.models[0].effective_date, "2027-01-12");

    let lo_before = details.runs[0]
        .direct
        .cost
        .observed_estimated_cost_usd
        .unwrap();
    let lo_after = details.runs[1]
        .direct
        .cost
        .observed_estimated_cost_usd
        .unwrap();
    // Both have exact = None under Subsets when uncached is unknown.
    assert_eq!(details.runs[0].direct.cost.estimated_cost_usd, None);
    assert_eq!(details.runs[1].direct.cost.estimated_cost_usd, None);
    // 200*0.15 + 1800*3.0 + 100*15.0 = 6930/1e6 for both on input=2000, but compare single-bucket max on cache_write=1000:
    // min_other is 3.0 on Jan 11 -> (200*0.15 + 1800*3.0)/1e6 = 0.00543;
    // on Jan 12 cache_write_lo = 1000*3.75/1e6 = 0.00375 < 0.00543, so both prove 0.00693 with out!
    let expected_lo = (200.0 * 0.15 + 1_800.0 * 3.0 + 100.0 * 15.0) / 1e6;
    assert!((lo_before - expected_lo).abs() < 1e-12);
    assert!((lo_after - expected_lo).abs() < 1e-12);
}

#[test]
fn native_cost_preserved_snapshot_ignored_and_mixed_bases_isolated() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_sdk = run(5);
    let r_pl = run(6);
    let r_snap = run(7);
    let t_mixed = task(104);

    let mut snap = reading(&r_snap, "exec1", JAN_12_2027_MS, 100, 50);
    if let EventPayload::RequestCompleted { raw_model_id, .. } = &mut snap.payload {
        *raw_model_id = "claude-opus-5-5".to_owned();
    }

    db.ingest_events(&[
        started(&r_sdk),
        linked(&r_sdk, &t_mixed),
        req_event(
            &r_sdk,
            1,
            CLAUDE_OTLP,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
            Some((0.42, CostBasis::SdkEstimated)),
        ),
        started(&r_pl),
        linked(&r_pl, &t_mixed),
        req_event(
            &r_pl,
            1,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
            None,
        ),
        started(&r_snap),
        linked(&r_snap, &t_mixed),
        snap,
    ])
    .unwrap();

    let summary = db.task_summary(&t_mixed).unwrap();
    assert_eq!(summary.cost_basis, Some(ReportedCostBasis::Mixed));
    // Strict isolation: top-level exact and observed MUST be None when bases mix.
    assert_eq!(summary.estimated_cost_usd, None);
    assert_eq!(summary.observed_estimated_cost_usd, None);
    assert_eq!(summary.pricelist_versions, vec![pricelist_version()]);
    let sdk = summary
        .cost_by_basis
        .get(&CostBasisKey::SdkEstimated)
        .unwrap();
    // Snapshot row has UNPRICED so exactness across the task is withdrawn while lo stays intact!
    assert_eq!(sdk.estimated_cost_usd, None);
    assert!((sdk.observed_estimated_cost_usd.unwrap() - 0.42).abs() < 1e-12);
    let recomputed = summary
        .cost_by_basis
        .get(&CostBasisKey::PricelistRecomputed)
        .unwrap();
    assert_eq!(recomputed.estimated_cost_usd, None);
    let expected_pl_lo = (1_000.0 * 4.0 + 500.0 * 20.0) / 1e6;
    assert!((recomputed.observed_estimated_cost_usd.unwrap() - expected_pl_lo).abs() < 1e-12);
}

#[test]
fn doctor_reports_unpriced_diagnostics() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r = run(8);
    let t = task(105);

    db.ingest_events(&[
        started(&r),
        linked(&r, &t),
        // Registered in model-registry? Use an unregistered/absent model + missing ts + pre-effective date.
        req_event(
            &r,
            1,
            CLAUDE_TRANSCRIPT,
            "openai/gpt-5.4",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(10),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(5),
                ..NormalizedUsage::default()
            },
            None,
        ),
        req_event(
            &r,
            2,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon",
            None,
            NormalizedUsage {
                input_tokens: Some(10),
                output_tokens: Some(5),
                ..NormalizedUsage::default()
            },
            None,
        ),
        req_event(
            &r,
            3,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(DEC_02_2026_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(10),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(5),
                ..NormalizedUsage::default()
            },
            None,
        ),
    ])
    .unwrap();

    let doctor = db.doctor_report().unwrap();
    assert_eq!(
        doctor.pricelist_version.as_deref(),
        Some(pricelist_version())
    );
    assert_eq!(doctor.unpriced_models, vec!["openai/gpt-5.4"]);
    assert_eq!(doctor.unpriced_missing_timestamp_requests, 1);
    assert_eq!(doctor.unpriced_before_pricelist_requests, 1);
}

#[test]
fn cli_pricelist_reports_compare_and_binding_invariance() {
    let root = temp("pricelist-cli");
    fs::create_dir_all(root.join(".git")).unwrap();

    let r1 = run(9);
    let t1 = task(106);
    let r2 = run(10);
    let t2 = task(107);

    let evs1 = vec![
        started(&r1),
        linked(&r1, &t1),
        req_event(
            &r1,
            1,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
        ),
    ];
    let evs2 = vec![
        started(&r2),
        linked(&r2, &t2),
        req_event(
            &r2,
            1,
            CLAUDE_OTLP,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            Some((0.25, CostBasis::SdkEstimated)),
        ),
    ];
    append(&root, "demo", &r1, &evs1).unwrap();
    append(&root, "demo", &r2, &evs2).unwrap();

    let r1_path = run_file(&root, "demo", &r1);
    let r1_jsonl_before = fs::read_to_string(&r1_path).unwrap();

    // 1. CLI `art --json registry pricelist`
    let pl_out = Command::new(art_bin())
        .args([
            "--json",
            "registry",
            "pricelist",
            "--model",
            "google/gemini-4-neon",
            "--date",
            "2027-01-12",
        ])
        .output()
        .unwrap();
    assert!(pl_out.status.success());
    let pl_json: Value = serde_json::from_slice(&pl_out.stdout).unwrap();
    assert_eq!(pl_json["pricelist_version"], pricelist_version());
    assert_eq!(pl_json["entry"]["cache_write"], 3.75);

    // Invalid date exits with validation code 2
    let bad_date = Command::new(art_bin())
        .args(["--json", "registry", "pricelist", "--date", "2027-02-30"])
        .output()
        .unwrap();
    assert_eq!(bad_date.status.code(), Some(2));

    // 2. CLI `report task`, `report runs`, `report breakdown`, `report doctor`
    for args in [
        vec![
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "task",
            &t1,
        ],
        vec![
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "runs",
            &t1,
            "--run",
            &r1,
        ],
        vec![
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "breakdown",
            &t1,
            "--by",
            "model",
        ],
        vec![
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "doctor",
        ],
    ] {
        let out = Command::new(art_bin()).args(&args).output().unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let val: Value = serde_json::from_slice(&out.stdout).unwrap();
        if args.contains(&"task") || args.contains(&"breakdown") {
            assert_eq!(val["cost_basis"], "pricelist_recomputed");
            assert_eq!(val["pricelist_versions"], json!([pricelist_version()]));
            assert!(val["observed_estimated_cost_usd"].as_f64().is_some());
        } else if args.contains(&"doctor") {
            assert_eq!(val["pricelist_version"], pricelist_version());
        }
    }

    // 3. JSONL files remain byte-for-byte untouched after reporting.
    let r1_jsonl_after = fs::read_to_string(&r1_path).unwrap();
    assert_eq!(r1_jsonl_before, r1_jsonl_after);

    // 4. Compare report removes `"price_comparison"` and detects `cost_basis_mismatch`.
    let cohort_json = json!({
        "schema_version": 1,
        "scope": {
            "dataset": "demo",
            "study": "s",
            "snapshot": "s1",
            "task_family": "demo",
            "difficulty": "standard",
            "clock": "utc",
            "start_ms": 0,
            "end_exclusive_ms": 2_000_000_000_000_i64,
            "cutoff_ms": 2_000_000_000_000_i64
        },
        "groups": [
            {
                "id": "g_pl",
                "token_basis": "tokens-v1",
                "acceptance_rule": "pr_merged",
                "strategy": [{"role": "implementation"}]
            },
            {
                "id": "g_sdk",
                "token_basis": "tokens-v1",
                "acceptance_rule": "pr_merged",
                "strategy": [{"role": "implementation"}]
            }
        ],
        "members": [
            {
                "task_id": t1,
                "group": "g_pl",
                "entry_ms": 1,
                "start_ms": 1,
                "outcome": "accepted",
                "outcome_ms": 100,
                "decision_ref": "d1",
                "first": "pass",
                "first_at_ms": 100,
                "first_ref": "f1"
            },
            {
                "task_id": t2,
                "group": "g_sdk",
                "entry_ms": 1,
                "start_ms": 1,
                "outcome": "accepted",
                "outcome_ms": 100,
                "decision_ref": "d2",
                "first": "pass",
                "first_at_ms": 100,
                "first_ref": "f2"
            }
        ]
    });
    let cohort = Cohort::parse(
        cohort_json.to_string().as_bytes(),
        "demo",
        "gh:illusion-tech/demo",
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let dir = repo_dir(&root, "demo");
    let cmp = db.compare_repo_dir(&dir, cohort).unwrap();
    assert!(!cmp.unavailable.contains(&"price_comparison"));
    assert_eq!(
        cmp.unavailable,
        ["repair_time", "retry_time", "human_intervention"]
    );
    assert!(cmp.warnings.contains("cost_basis_mismatch"));
    assert_eq!(
        cmp.all.included.cost.cost_basis,
        Some(ReportedCostBasis::Mixed)
    );
    let cost_rate = cmp.groups[0].row.per_accepted_cost.as_ref().unwrap();
    assert_eq!(cost_rate.denominator, 1);
    assert!(cost_rate.numerator_usd > 0.0);
    assert!(cost_rate.lower_bound);

    // 5. Breakdown `by` & link candidates keep working identically without pricing in Amount.
    let bd = db.task_breakdown(&t1, By::Model, true).unwrap();
    assert_eq!(
        bd.cost.cost_basis,
        Some(ReportedCostBasis::PricelistRecomputed)
    );
    let links_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "links",
            &t1,
        ])
        .output()
        .unwrap();
    assert!(links_out.status.success());
    fs::remove_dir_all(root).unwrap();
}

#[allow(clippy::too_many_arguments)]
fn req_with_times(
    run_id: &str,
    seq: u32,
    source: &str,
    model: &str,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    recorded_at_ms: Option<i64>,
    usage: NormalizedUsage,
    cost: Option<(f64, CostBasis)>,
) -> EventEnvelope {
    let mut ev = req_event(run_id, seq, source, model, recorded_at_ms, usage, cost);
    if let EventPayload::RequestCompleted {
        started_at_ms: ref mut s,
        ended_at_ms: ref mut e,
        ..
    } = ev.payload
    {
        *s = started_at_ms;
        *e = ended_at_ms;
    }
    ev
}

fn ended_event(run_id: &str, status: RunStatus, ended_at_ms: i64) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run_id}:run_ended"),
        native_event_id: None,
        run_id: run_id.to_owned(),
        recorded_at_ms: Some(ended_at_ms),
        payload: EventPayload::RunEnded {
            status,
            ended_at_ms,
            run_wall_time_ms: 100,
            known_wait_time_ms: None,
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run_id.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
            tool_gaps: Vec::new(),
            removed: RemovedRunEndedFields::default(),
        },
    }
}

#[test]
fn legacy_v3_cost_without_basis_projects_as_unknown_while_writes_reject() {
    let root = temp("p1_legacy_cost");
    let r_legacy = run(30);
    let r_pl = run(31);
    let t_legacy = task(301);
    let t_mixed = task(302);

    // 1. Seed valid shell run first so repo layout exists, then write legacy JSONL row
    //    containing `cost_usd: 0.25, cost_basis: null` directly (simulating historical v3 repo).
    let legacy_req = req_event(
        &r_legacy,
        1,
        CLAUDE_OTLP,
        "claude-opus-5-5",
        Some(JAN_12_2027_MS),
        NormalizedUsage {
            uncached_input_tokens: Some(1_000),
            cache_read_input_tokens: Some(0),
            cache_write_input_tokens: Some(0),
            output_tokens: Some(500),
            ..NormalizedUsage::default()
        },
        Some((0.25, CostBasis::SdkEstimated)),
    );
    // Write-time append without `cost_basis` fails.
    let mut bad_val = serde_json::to_value(&legacy_req).unwrap();
    bad_val["cost_basis"] = Value::Null;
    let unpaired: EventEnvelope = serde_json::from_value(bad_val.clone()).unwrap();
    assert!(
        append(&root, "demo", &run(29), &[started(&run(29)), unpaired]).is_err(),
        "new writes with unpaired cost_usd must still be rejected"
    );

    append(
        &root,
        "demo",
        &r_legacy,
        &[
            started(&r_legacy),
            linked(&r_legacy, &t_legacy),
            linked(&r_legacy, &t_mixed),
        ],
    )
    .unwrap();
    let legacy_path = run_file(&root, "demo", &r_legacy);
    let mut content = fs::read_to_string(&legacy_path).unwrap();
    content.push_str(&serde_json::to_string(&bad_val).unwrap());
    content.push('\n');
    fs::write(&legacy_path, &content).unwrap();
    let bytes_before = fs::read(&legacy_path).unwrap();

    // Add a pricelist-recomputed run linked to `t_mixed`.
    append(
        &root,
        "demo",
        &r_pl,
        &[
            started(&r_pl),
            linked(&r_pl, &t_mixed),
            req_event(
                &r_pl,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();

    // `art validate` still rejects the unpaired historical write record.
    let val_out = Command::new(art_bin())
        .args(["--data-repo", root.to_str().unwrap(), "validate"])
        .output()
        .unwrap();
    assert!(
        !val_out.status.success(),
        "art validate should still reject unpaired cost_usd"
    );

    // Cold read-only projection succeeds for `report doctor` and `report task`!
    let doc_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "doctor",
        ])
        .output()
        .unwrap();
    assert!(
        doc_out.status.success(),
        "{}",
        String::from_utf8_lossy(&doc_out.stderr)
    );

    let legacy_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "task",
            &t_legacy,
        ])
        .output()
        .unwrap();
    assert!(
        legacy_out.status.success(),
        "{}",
        String::from_utf8_lossy(&legacy_out.stderr)
    );
    let legacy_json: Value = serde_json::from_slice(&legacy_out.stdout).unwrap();
    assert_eq!(legacy_json["cost_basis"], "unknown");
    assert!(legacy_json["estimated_cost_usd"].is_null());
    assert!((legacy_json["observed_estimated_cost_usd"].as_f64().unwrap() - 0.25).abs() < 1e-12);

    let mixed_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "task",
            &t_mixed,
        ])
        .output()
        .unwrap();
    assert!(mixed_out.status.success());
    let mixed_json: Value = serde_json::from_slice(&mixed_out.stdout).unwrap();
    assert_eq!(mixed_json["cost_basis"], "mixed");
    assert!(
        (mixed_json["cost_by_basis"]["unknown"]["observed_estimated_cost_usd"]
            .as_f64()
            .unwrap()
            - 0.25)
            .abs()
            < 1e-12
    );
    assert!(
        mixed_json["cost_by_basis"]["pricelist_recomputed"]["observed_estimated_cost_usd"]
            .as_f64()
            .unwrap()
            > 0.0
    );

    assert_eq!(bytes_before, fs::read(&legacy_path).unwrap());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn request_timestamp_priority_uses_started_then_ended_then_recorded() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    // 1. Cross-UTC-midnight on 2026-12-03: started 2026-12-02 23:59:59Z, ended/recorded 2026-12-03 00:00:00Z
    let r_pre = run(32);
    let t_pre = task(303);
    // 2. Cross-price-change on 2027-01-12: started 2027-01-11 23:59:59.999Z, ended/recorded 2027-01-12 00:00:00Z
    let r_span = run(33);
    let t_span = task(304);
    // 3. No `started_at_ms`, falls back to `ended_at_ms` (2027-01-11) over `recorded_at_ms` (2027-01-12)
    let r_end = run(34);
    let t_end = task(305);

    db.ingest_events(&[
        started(&r_pre),
        linked(&r_pre, &t_pre),
        req_with_times(
            &r_pre,
            1,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(DEC_03_2026_MS - 1_000),
            Some(DEC_03_2026_MS),
            Some(DEC_03_2026_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
        ),
        started(&r_span),
        linked(&r_span, &t_span),
        req_with_times(
            &r_span,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon-medium",
            Some(JAN_11_2027_MS),
            Some(JAN_12_2027_MS),
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: Some(1_000_000),
                cache_write_input_tokens: Some(1_000_000),
                output_tokens: Some(0),
                ..NormalizedUsage::default()
            },
            None,
        ),
        started(&r_end),
        linked(&r_end, &t_end),
        req_with_times(
            &r_end,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon-medium",
            None,
            Some(JAN_11_2027_MS),
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: Some(1_000_000),
                cache_write_input_tokens: Some(1_000_000),
                output_tokens: Some(0),
                ..NormalizedUsage::default()
            },
            None,
        ),
    ])
    .unwrap();

    let s_pre = db.task_summary(&t_pre).unwrap();
    assert_eq!(s_pre.observed_estimated_cost_usd, None);
    assert!(
        s_pre
            .pricing_gaps
            .iter()
            .any(|g| g == "before_pricelist_effective_date"),
        "{:?}",
        s_pre.pricing_gaps
    );

    let doctor = db.doctor_report().unwrap();
    assert_eq!(doctor.unpriced_before_pricelist_requests, 1);

    // 2026-12-03 gemini-4-neon cache_write = 3.00 (vs 3.75 on 2027-01-12); input = 2.00; cache_read = 0.20
    let s_span = db.task_summary(&t_span).unwrap();
    let models_span = &s_span.pricelist.as_ref().unwrap().models;
    assert_eq!(models_span[0].effective_date, "2026-12-03");
    assert!((s_span.observed_estimated_cost_usd.unwrap() - 3.0).abs() < 1e-12);

    let s_end = db.task_summary(&t_end).unwrap();
    assert_eq!(
        s_end.pricelist.as_ref().unwrap().models[0].effective_date,
        "2026-12-03"
    );
    assert!((s_end.observed_estimated_cost_usd.unwrap() - 3.0).abs() < 1e-12);
}

#[test]
fn minimax_unpriced_only_category_never_fabricates_zero_or_pollutes_otlp() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_mcode = run(35);
    let t_only = task(306);
    let r_otlp = run(36);
    let t_combined = task(307);

    db.ingest_events(&[
        started(&r_mcode),
        linked(&r_mcode, &t_only),
        linked(&r_mcode, &t_combined),
        req_event(
            &r_mcode,
            1,
            MCODE_SESSION,
            "MiniMax-M4",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                cache_write_input_tokens: Some(80),
                ..NormalizedUsage::default()
            },
            None,
        ),
        started(&r_otlp),
        linked(&r_otlp, &t_combined),
        req_event(
            &r_otlp,
            1,
            CLAUDE_OTLP,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            Some((0.011_116_44, CostBasis::SdkEstimated)),
        ),
    ])
    .unwrap();

    let s_only = db.task_summary(&t_only).unwrap();
    assert_eq!(s_only.cost_basis, None);
    assert_eq!(s_only.estimated_cost_usd, None);
    assert_eq!(s_only.observed_estimated_cost_usd, None);
    assert!(
        s_only
            .pricing_gaps
            .iter()
            .any(|g| g == "missing_rate:minimax/MiniMax-M4@2026-12-03:cache_write"),
        "{:?}",
        s_only.pricing_gaps
    );

    let s_comb = db.task_summary(&t_combined).unwrap();
    assert_eq!(s_comb.cost_basis, Some(ReportedCostBasis::SdkEstimated));
    assert_eq!(s_comb.estimated_cost_usd, None);
    assert!((s_comb.observed_estimated_cost_usd.unwrap() - 0.011_116_44).abs() < 1e-12);
    assert!(
        s_comb
            .pricing_gaps
            .iter()
            .any(|g| g == "missing_rate:minimax/MiniMax-M4@2026-12-03:cache_write")
    );
}

#[test]
fn partial_minimax_preserves_missing_rate_gap_in_task_and_doctor() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_gap = run(37);
    let t_gap = task(308);
    let r_zero = run(38);
    let t_zero = task(309);

    db.ingest_events(&[
        started(&r_gap),
        linked(&r_gap, &t_gap),
        req_event(
            &r_gap,
            1,
            MCODE_SESSION,
            "MiniMax-M4",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(80),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
        ),
        started(&r_zero),
        linked(&r_zero, &t_zero),
        req_event(
            &r_zero,
            1,
            MCODE_SESSION,
            "MiniMax-M4",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
        ),
    ])
    .unwrap();

    let s_gap = db.task_summary(&t_gap).unwrap();
    assert_eq!(s_gap.estimated_cost_usd, None);
    assert!(s_gap.observed_estimated_cost_usd.unwrap() > 0.0);
    assert!(
        s_gap
            .pricing_gaps
            .iter()
            .any(|g| g == "missing_rate:minimax/MiniMax-M4@2026-12-03:cache_write"),
        "{:?}",
        s_gap.pricing_gaps
    );

    let s_zero = db.task_summary(&t_zero).unwrap();
    let expected_zero = (1_000.0 * 0.8 + 500.0 * 3.1) / 1e6;
    assert!(
        (s_zero.observed_estimated_cost_usd.unwrap() - expected_zero).abs() < 1e-12,
        "{s_zero:?}"
    );
    assert!(s_zero.pricing_gaps.is_empty());
    let zero_runs = db
        .filtered_run_details(&t_zero, RunFilter::default())
        .unwrap();
    assert!(
        zero_runs.runs[0].direct.cost.pricing_gaps.is_empty(),
        "request should have no pricing gaps when cache_write=0"
    );

    let doc = db.doctor_report().unwrap();
    assert_eq!(doc.unpriced_missing_rate_requests, 1);
    assert_eq!(doc.unpriced_missing_rates.len(), 1);
    assert_eq!(
        doc.unpriced_missing_rates[0].canonical_model,
        "minimax/MiniMax-M4"
    );
    assert_eq!(
        doc.unpriced_missing_rates[0].category,
        PriceCategory::CacheWrite
    );
}

#[test]
fn compare_preserves_cost_and_mixed_bases_across_different_token_bases() {
    let root = temp("p2_compare_token_basis");
    let r1 = run(39);
    let r2 = run(40);
    let r_cross = run(41);
    let t1 = task(310);
    let t2 = task(311);

    append(
        &root,
        "demo",
        &r1,
        &[
            started(&r1),
            linked(&r1, &t1),
            ended_event(&r1, RunStatus::Succeeded, 100),
            req_event(
                &r1,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r2,
        &[
            started(&r2),
            linked(&r2, &t2),
            ended_event(&r2, RunStatus::Succeeded, 100),
            req_event(
                &r2,
                1,
                CLAUDE_OTLP,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.20, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_cross,
        &[
            started(&r_cross),
            linked(&r_cross, &t1),
            linked(&r_cross, &t2),
            ended_event(&r_cross, RunStatus::Succeeded, 100),
            req_event(
                &r_cross,
                1,
                CLAUDE_OTLP,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(500),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(100),
                    ..NormalizedUsage::default()
                },
                Some((0.05, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();

    let cohort_json = json!({
        "schema_version": 1,
        "scope": {
            "dataset": "demo",
            "study": "s",
            "snapshot": "s1",
            "task_family": "demo",
            "difficulty": "standard",
            "clock": "utc",
            "start_ms": 0,
            "end_exclusive_ms": 2_000_000_000_000_i64,
            "cutoff_ms": 2_000_000_000_000_i64
        },
        "groups": [
            {
                "id": "g_v1",
                "token_basis": "tokens-v1",
                "acceptance_rule": "pr_merged",
                "strategy": [{"role": "implementation"}]
            },
            {
                "id": "g_v2",
                "token_basis": "tokens-v2",
                "acceptance_rule": "pr_merged",
                "strategy": [{"role": "implementation"}]
            }
        ],
        "members": [
            {
                "task_id": t1,
                "group": "g_v1",
                "entry_ms": 1,
                "start_ms": 1,
                "outcome": "accepted",
                "outcome_ms": 100,
                "decision_ref": "d1",
                "first": "pass",
                "first_at_ms": 100,
                "first_ref": "f1"
            },
            {
                "task_id": t2,
                "group": "g_v2",
                "entry_ms": 1,
                "start_ms": 1,
                "outcome": "accepted",
                "outcome_ms": 100,
                "decision_ref": "d2",
                "first": "pass",
                "first_at_ms": 100,
                "first_ref": "f2"
            }
        ]
    });
    let cohort = Cohort::parse(
        cohort_json.to_string().as_bytes(),
        "demo",
        "gh:illusion-tech/demo",
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let cmp = db
        .compare_repo_dir(&repo_dir(&root, "demo"), cohort)
        .unwrap();

    assert!(cmp.warnings.contains("token_basis_mismatch"));
    assert!(cmp.warnings.contains("cost_basis_mismatch"));
    assert_eq!(cmp.all.included.amount.tokens, None);
    assert_eq!(
        cmp.all.included.cost.cost_basis,
        Some(ReportedCostBasis::Mixed)
    );
    assert!(
        cmp.all
            .included
            .cost
            .cost_by_basis
            .contains_key(&CostBasisKey::PricelistRecomputed)
    );
    assert!(
        cmp.all
            .included
            .cost
            .cost_by_basis
            .contains_key(&CostBasisKey::SdkEstimated)
    );
    assert_eq!(
        cmp.cross_group.cost.cost_basis,
        Some(ReportedCostBasis::SdkEstimated)
    );
    assert!((cmp.cross_group.cost.observed_estimated_cost_usd.unwrap() - 0.05).abs() < 1e-12);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compare_detects_same_model_pricelist_entry_mismatch_and_skips_distinct_models() {
    let build_and_compare = |label: &str, model_b: &str, ts_a: i64, ts_b: i64| {
        let root = temp(label);
        let r1 = run(42);
        let r2 = run(43);
        let t1 = task(312);
        let t2 = task(313);
        append(
            &root,
            "demo",
            &r1,
            &[
                started(&r1),
                linked(&r1, &t1),
                ended_event(&r1, RunStatus::Succeeded, 100),
                req_event(
                    &r1,
                    1,
                    ANTIGRAVITY_TRANSCRIPT,
                    "gemini-4-neon-medium",
                    Some(ts_a),
                    NormalizedUsage {
                        input_tokens: Some(1_000),
                        cache_write_input_tokens: Some(1_000),
                        output_tokens: Some(50),
                        ..NormalizedUsage::default()
                    },
                    None,
                ),
            ],
        )
        .unwrap();
        append(
            &root,
            "demo",
            &r2,
            &[
                started(&r2),
                linked(&r2, &t2),
                ended_event(&r2, RunStatus::Succeeded, 100),
                req_event(
                    &r2,
                    1,
                    if model_b.starts_with("claude") {
                        CLAUDE_TRANSCRIPT
                    } else {
                        ANTIGRAVITY_TRANSCRIPT
                    },
                    model_b,
                    Some(ts_b),
                    NormalizedUsage {
                        uncached_input_tokens: model_b.starts_with("claude").then_some(1_000),
                        input_tokens: (!model_b.starts_with("claude")).then_some(1_000),
                        cache_read_input_tokens: Some(0),
                        cache_write_input_tokens: Some(1_000),
                        output_tokens: Some(50),
                        ..NormalizedUsage::default()
                    },
                    None,
                ),
            ],
        )
        .unwrap();
        let cohort_json = json!({
            "schema_version": 1,
            "scope": {
                "dataset": "demo",
                "study": "s",
                "snapshot": "s1",
                "task_family": "demo",
                "difficulty": "standard",
                "clock": "utc",
                "start_ms": 0,
                "end_exclusive_ms": 2_000_000_000_000_i64,
                "cutoff_ms": 2_000_000_000_000_i64
            },
            "groups": [
                {"id": "plan_a", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]},
                {"id": "plan_b", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
            ],
            "members": [
                {"task_id": t1, "group": "plan_a", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"},
                {"task_id": t2, "group": "plan_b", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d2", "first": "pass", "first_at_ms": 100, "first_ref": "f2"}
            ]
        });
        let cohort = Cohort::parse(
            cohort_json.to_string().as_bytes(),
            "demo",
            "gh:illusion-tech/demo",
        )
        .unwrap();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        let cmp = db
            .compare_repo_dir(&repo_dir(&root, "demo"), cohort)
            .unwrap();
        fs::remove_dir_all(root).unwrap();
        cmp
    };

    let mismatched = build_and_compare(
        "p2_entry_mismatch",
        "gemini-4-neon-medium",
        JAN_11_2027_MS,
        JAN_12_2027_MS,
    );
    assert!(mismatched.warnings.contains("pricelist_entry_mismatch"));
    assert!(mismatched.all.warnings.contains("pricelist_entry_mismatch"));
    assert_eq!(mismatched.pricelist_mismatches.len(), 1);
    assert_eq!(
        mismatched.pricelist_mismatches[0].canonical_model,
        "google/gemini-4-neon"
    );

    let negative_control = build_and_compare(
        "p2_distinct_models",
        "claude-opus-5-5",
        JAN_12_2027_MS,
        JAN_12_2027_MS,
    );
    assert!(
        !negative_control
            .warnings
            .contains("pricelist_entry_mismatch")
    );
    assert!(negative_control.pricelist_mismatches.is_empty());
}

#[test]
fn compare_compact_reports_explicit_total_and_observed_usd_and_slices() {
    let root = temp("p2_compare_compact");
    let r_open = run(44);
    let r_failed = run(45);
    let t1 = task(314);
    let t2 = task(315);

    append(
        &root,
        "demo",
        &r_open,
        &[
            started(&r_open),
            linked(&r_open, &t1),
            req_event(
                &r_open,
                1,
                CLAUDE_OTLP,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.011_116_44, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_failed,
        &[
            started(&r_failed),
            linked(&r_failed, &t2),
            ended_event(&r_failed, RunStatus::Failed, 100),
            req_event(
                &r_failed,
                1,
                CLAUDE_OTLP,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(500),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(200),
                    ..NormalizedUsage::default()
                },
                Some((0.02, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();

    let cohort_path = root.join("cohort.json");
    fs::write(
        &cohort_path,
        json!({
            "schema_version": 1,
            "scope": {
                "dataset": "demo",
                "study": "s",
                "snapshot": "s1",
                "task_family": "demo",
                "difficulty": "standard",
                "clock": "utc",
                "start_ms": 0,
                "end_exclusive_ms": 2_000_000_000_000_i64,
                "cutoff_ms": 2_000_000_000_000_i64
            },
            "groups": [
                {"id": "plan_a", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
            ],
            "members": [
                {"task_id": t1, "group": "plan_a", "entry_ms": 1, "start_ms": 1, "outcome": "open", "outcome_ms": null, "decision_ref": "d1", "first": "unknown", "first_at_ms": null, "first_ref": null},
                {"task_id": t2, "group": "plan_a", "entry_ms": 1, "start_ms": 1, "outcome": "abandoned", "outcome_ms": 100, "decision_ref": "d2", "first": "changes", "first_at_ms": 100, "first_ref": "f2"}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "report",
            "compare",
            "--cohort",
            cohort_path.to_str().unwrap(),
            "--compact",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        text.contains("total_usd=unknown observed_usd=0.03111644"),
        "{text}"
    );
    assert!(!text.contains("cost_usd="), "{text}");
    assert!(
        text.contains("Slice cost | id=plan_a slice=failed_or_cancelled"),
        "{text}"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn breakdown_exposes_attributed_unattributed_and_group_mixed_costs() {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r_parent = run(46);
    let r_child = run(47);
    let t = task(316);

    db.ingest_events(&[
        started(&r_parent),
        linked(&r_parent, &t),
        ended_event(&r_parent, RunStatus::Succeeded, 100),
        req_event(
            &r_parent,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            Some((0.12, CostBasis::SdkEstimated)),
        ),
        started_under(&r_child, Some(&r_parent)),
        linked(&r_child, &t),
        ended_event(&r_child, RunStatus::Succeeded, 100),
        req_event(
            &r_child,
            1,
            ANTIGRAVITY_TRANSCRIPT,
            "gemini-4-neon",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                input_tokens: Some(500),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(100),
                ..NormalizedUsage::default()
            },
            Some((0.03, CostBasis::SdkEstimated)),
        ),
    ])
    .unwrap();

    let bd = db.task_breakdown(&t, By::All, true).unwrap();
    let by_role = bd.by.get("role").unwrap();
    let attr = by_role.attributed_cost.as_ref().unwrap();
    let unattr = by_role.unattributed_cost.as_ref().unwrap();
    assert!((attr.estimated_cost_usd.unwrap() - 0.15).abs() < 1e-12);
    assert!((unattr.estimated_cost_usd.unwrap() - 0.0).abs() < 1e-12);

    // Partial / subagent tree case: never subtract lower bounds, keep disjoint unattributed bound.
    let r_tree = run(48);
    let t_sub = task(317);
    db.ingest_events(&[
        started(&r_tree),
        linked(&r_tree, &t_sub),
        req_event(
            &r_tree,
            1,
            CLAUDE_OTLP,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            Some((0.10, CostBasis::SdkEstimated)),
        ),
        req_event_with_mode(
            &r_tree,
            2,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
            MetricMode::Delta,
            MetricScope::RunTree,
        ),
    ])
    .unwrap();

    let bd_sub = db.task_breakdown(&t_sub, By::All, true).unwrap();
    let by_model = bd_sub.by.get("model").unwrap();
    let m_attr = by_model.attributed_cost.as_ref().unwrap();
    assert_eq!(m_attr.cost_basis, Some(ReportedCostBasis::SdkEstimated));
    assert!((m_attr.observed_estimated_cost_usd.unwrap() - 0.10).abs() < 1e-12);
    // Unassigned `run_tree` request delta preserves its own recomputed lower bound.
    let m_unattr = by_model.unattributed_cost.as_ref().unwrap();
    assert_eq!(
        m_unattr.cost_basis,
        Some(ReportedCostBasis::PricelistRecomputed)
    );
    assert!(m_unattr.observed_estimated_cost_usd.unwrap() > 0.0);
}

#[test]
fn registry_and_doctor_expose_registry_version_and_checked_at() {
    let pl_json_out = Command::new(art_bin())
        .args([
            "--json",
            "registry",
            "pricelist",
            "--model",
            "google/gemini-4-neon",
            "--date",
            "2027-01-12",
        ])
        .output()
        .unwrap();
    assert!(pl_json_out.status.success());
    let pl_json: Value = serde_json::from_slice(&pl_json_out.stdout).unwrap();
    assert!(pl_json["entry"]["checked_at"].as_str().is_some());

    let pl_compact_out = Command::new(art_bin())
        .args([
            "registry",
            "pricelist",
            "--model",
            "google/gemini-4-neon",
            "--date",
            "2027-01-12",
        ])
        .output()
        .unwrap();
    assert!(pl_compact_out.status.success());
    let pl_compact = String::from_utf8_lossy(&pl_compact_out.stdout);
    assert!(pl_compact.contains("checked_at="), "{pl_compact}");

    let mut db = TelemetryDb::open_in_memory().unwrap();
    let r = run(49);
    let t = task(318);
    db.ingest_events(&[
        started(&r),
        linked(&r, &t),
        req_event(
            &r,
            1,
            CLAUDE_TRANSCRIPT,
            "claude-opus-5-5",
            Some(JAN_12_2027_MS),
            NormalizedUsage {
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(0),
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                ..NormalizedUsage::default()
            },
            None,
        ),
    ])
    .unwrap();
    let doc = db.doctor_report().unwrap();
    assert_eq!(doc.registry_version, agent_run_registry::VERSION);
    let sum = db.task_summary(&t).unwrap();
    let pl = sum.pricelist.unwrap();
    assert_eq!(pl.registry_version, agent_run_registry::VERSION);
    assert!(!pl.models[0].checked_at.is_empty());
}

#[test]
fn mixed_cost_json_emits_explicit_null_top_level_amounts_across_reports() {
    let root = temp("p3_mixed_explicit_null");
    let r1 = run(50);
    let t_mix = task(319);

    append(
        &root,
        "demo",
        &r1,
        &[
            started(&r1),
            linked(&r1, &t_mix),
            ended_event(&r1, RunStatus::Succeeded, 100),
            req_event(
                &r1,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
            req_event(
                &r1,
                2,
                CLAUDE_OTLP,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.25, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();

    let cohort_path = root.join("cohort.json");
    fs::write(
        &cohort_path,
        json!({
            "schema_version": 1,
            "scope": {
                "dataset": "demo",
                "study": "s",
                "snapshot": "s1",
                "task_family": "demo",
                "difficulty": "standard",
                "clock": "utc",
                "start_ms": 0,
                "end_exclusive_ms": 2_000_000_000_000_i64,
                "cutoff_ms": 2_000_000_000_000_i64
            },
            "groups": [
                {"id": "plan_a", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
            ],
            "members": [
                {"task_id": t_mix, "group": "plan_a", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let run_cli_json = |args: &[&str]| -> Value {
        let out = Command::new(art_bin())
            .args(
                [
                    &[
                        "--data-repo",
                        root.to_str().unwrap(),
                        "--repo",
                        "demo",
                        "--json",
                    ],
                    args,
                ]
                .concat(),
            )
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    };

    let task_val = run_cli_json(&["report", "task", &t_mix]);
    let runs_val = run_cli_json(&["report", "runs", &t_mix, "--run", &r1]);
    let bd_val = run_cli_json(&["report", "breakdown", &t_mix, "--by", "role"]);
    let cmp_val = run_cli_json(&[
        "report",
        "compare",
        "--cohort",
        cohort_path.to_str().unwrap(),
    ]);

    let doctor = run_cli_json(&["report", "doctor"]);
    let metrics = &task_val["metric_coverage"];
    for report in [
        &runs_val["runs"][0],
        &bd_val,
        &cmp_val["all"]["included"],
        &doctor,
    ] {
        assert_eq!(&report["metric_coverage"], metrics);
    }
    assert_eq!(metrics["cost_basis"]["value"], "mixed");
    assert_eq!(metrics["estimated_cost_usd"]["state"], "unknown");
    assert_eq!(
        metrics["estimated_cost_usd"]["reasons"]["mixed_cost_bases"],
        1
    );
    assert!(metrics["estimated_cost_usd"].get("value").is_none());
    assert_eq!(metrics["cost_by_basis"].as_object().unwrap().len(), 2);

    for (label, obj) in [
        ("report task", &task_val),
        ("report runs direct", &runs_val["runs"][0]["direct"]),
        ("report breakdown", &bd_val),
        (
            "report breakdown attributed",
            &bd_val["by"]["role"]["attributed_cost"],
        ),
        ("report compare all", &cmp_val["all"]["included"]),
        ("report compare group", &cmp_val["groups"][0]["included"]),
    ] {
        assert_eq!(obj["cost_basis"], "mixed", "{label}: {obj}");
        assert_eq!(
            obj.as_object().and_then(|m| m.get("estimated_cost_usd")),
            Some(&Value::Null),
            "{label} missing explicit null estimated_cost_usd: {obj}"
        );
        assert_eq!(
            obj.as_object()
                .and_then(|m| m.get("observed_estimated_cost_usd")),
            Some(&Value::Null),
            "{label} missing explicit null observed_estimated_cost_usd: {obj}"
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn historical_unversioned_pricelist_recomputed_isolates_from_current_pricelist() {
    let root = temp("p2_hist_unversioned_pl");
    let r_hist = run(52);
    let r_curr = run(53);
    let r_hist_cmp = run(59);
    let r_curr_cmp = run(60);
    let t_same = task(320);
    let t_a = task(321);
    let t_b = task(322);

    append(
        &root,
        "demo",
        &r_hist,
        &[
            started(&r_hist),
            linked(&r_hist, &t_same),
            ended_event(&r_hist, RunStatus::Succeeded, 100),
            req_event(
                &r_hist,
                1,
                ANTIGRAVITY_TRANSCRIPT,
                "gemini-4-neon",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.25, CostBasis::PricelistRecomputed)),
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_curr,
        &[
            started(&r_curr),
            linked(&r_curr, &t_same),
            ended_event(&r_curr, RunStatus::Succeeded, 100),
            req_event(
                &r_curr,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_hist_cmp,
        &[
            started(&r_hist_cmp),
            linked(&r_hist_cmp, &t_a),
            ended_event(&r_hist_cmp, RunStatus::Succeeded, 100),
            req_event(
                &r_hist_cmp,
                1,
                ANTIGRAVITY_TRANSCRIPT,
                "gemini-4-neon",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.25, CostBasis::PricelistRecomputed)),
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_curr_cmp,
        &[
            started(&r_curr_cmp),
            linked(&r_curr_cmp, &t_b),
            ended_event(&r_curr_cmp, RunStatus::Succeeded, 100),
            req_event(
                &r_curr_cmp,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();

    let mut db = TelemetryDb::open_in_memory().unwrap();
    let dir = repo_dir(&root, "demo");
    let cohort_json = json!({
        "schema_version": 1,
        "scope": {
            "dataset": "demo",
            "study": "s",
            "snapshot": "s1",
            "task_family": "demo",
            "difficulty": "standard",
            "clock": "utc",
            "start_ms": 0,
            "end_exclusive_ms": 2_000_000_000_000_i64,
            "cutoff_ms": 2_000_000_000_000_i64
        },
        "groups": [
            {"id": "g_hist", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]},
            {"id": "g_curr", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
        ],
        "members": [
            {"task_id": t_a, "group": "g_hist", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"},
            {"task_id": t_b, "group": "g_curr", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d2", "first": "pass", "first_at_ms": 100, "first_ref": "f2"}
        ]
    });
    let cohort = Cohort::parse(
        cohort_json.to_string().as_bytes(),
        "demo",
        "gh:illusion-tech/demo",
    )
    .unwrap();
    let cmp = db.compare_repo_dir(&dir, cohort).unwrap();

    let sum = db.task_summary(&t_same).unwrap();
    assert_eq!(sum.cost_basis, Some(ReportedCostBasis::Mixed));
    assert_eq!(sum.pricelist_versions, vec![pricelist_version()]);
    assert!(
        sum.pricing_gaps
            .contains(&"historical_pricelist_version_unknown".to_owned()),
        "{:?}",
        sum.pricing_gaps
    );
    assert!(
        (sum.cost_by_basis[&CostBasisKey::Unknown]
            .observed_estimated_cost_usd
            .unwrap()
            - 0.25)
            .abs()
            < 1e-12
    );
    assert!(
        (sum.cost_by_basis[&CostBasisKey::PricelistRecomputed]
            .observed_estimated_cost_usd
            .unwrap()
            - 0.014)
            .abs()
            < 1e-12
    );
    assert!(cmp.warnings.contains("cost_basis_mismatch"));
    assert_eq!(
        cmp.all.included.cost.cost_basis,
        Some(ReportedCostBasis::Mixed)
    );
    assert!(
        cmp.all
            .included
            .cost
            .pricing_gaps
            .contains(&"historical_pricelist_version_unknown".to_owned()),
        "{:?}",
        cmp.all.included.cost.pricing_gaps
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compare_preserves_cost_coverage_warnings_across_different_token_bases() {
    let root = temp("p2_compare_cost_warnings");
    let r_parent = run(54);
    let r_child = run(55);
    let r_other = run(56);
    let t_a = task(323);
    let t_b = task(324);

    let mut tree_ev = reading(&r_parent, "tree", 10, 500, 100);
    if let EventPayload::RequestCompleted {
        ref mut cost_usd,
        ref mut cost_basis,
        ref mut provenance,
        ..
    } = tree_ev.payload
    {
        provenance.scope = MetricScope::RunTree;
        *cost_usd = Some(0.10);
        *cost_basis = Some(CostBasis::SdkEstimated);
    }

    append(
        &root,
        "demo",
        &r_parent,
        &[
            started(&r_parent),
            linked(&r_parent, &t_a),
            ended_event(&r_parent, RunStatus::Succeeded, 100),
            tree_ev,
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_child,
        &[
            started_under(&r_child, Some(&r_parent)),
            linked(&r_child, &t_a),
            ended_event(&r_child, RunStatus::Succeeded, 100),
            req_event(
                &r_child,
                1,
                ANTIGRAVITY_TRANSCRIPT,
                "gemini-4-neon",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.04, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_other,
        &[
            started(&r_other),
            linked(&r_other, &t_b),
            ended_event(&r_other, RunStatus::Succeeded, 100),
            req_event(
                &r_other,
                1,
                ANTIGRAVITY_TRANSCRIPT,
                "gemini-4-neon",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.02, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();

    let cohort_json = json!({
        "schema_version": 1,
        "scope": {
            "dataset": "demo",
            "study": "s",
            "snapshot": "s1",
            "task_family": "demo",
            "difficulty": "standard",
            "clock": "utc",
            "start_ms": 0,
            "end_exclusive_ms": 2_000_000_000_000_i64,
            "cutoff_ms": 2_000_000_000_000_i64
        },
        "groups": [
            {"id": "g_v1", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]},
            {"id": "g_v2", "token_basis": "tokens-v2", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
        ],
        "members": [
            {"task_id": t_a, "group": "g_v1", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"},
            {"task_id": t_b, "group": "g_v2", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d2", "first": "pass", "first_at_ms": 100, "first_ref": "f2"}
        ]
    });
    let check = |expected: f64| {
        let cohort = Cohort::parse(
            cohort_json.to_string().as_bytes(),
            "demo",
            "gh:illusion-tech/demo",
        )
        .unwrap();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        let cmp = db
            .compare_repo_dir(&repo_dir(&root, "demo"), cohort)
            .unwrap();

        assert!(cmp.warnings.contains("token_basis_mismatch"));
        assert!(
            cmp.all.warnings.contains("partial_subtree_coverage"),
            "{:?}",
            cmp.all.warnings
        );
        assert!(!cmp.all.warnings.contains("usage_incomplete"));
        assert_eq!(cmp.all.included.cost.estimated_cost_usd, None);
        let obs = cmp.all.included.cost.observed_estimated_cost_usd.unwrap();
        assert!(
            (obs - expected).abs() < 1e-8,
            "observed={obs}, expected={expected}"
        );
    };
    // With no opening value, only the child ($0.04) and the other task
    // ($0.02) establish a cost. A zero predecessor proves the larger tree
    // amount ($0.10), which already includes the child.
    check(0.06);
    let mut origin = reading(&r_parent, "origin", 5, 0, 0);
    if let EventPayload::RequestCompleted {
        cost_usd,
        cost_basis,
        provenance,
        ..
    } = &mut origin.payload
    {
        provenance.scope = MetricScope::RunTree;
        *cost_usd = Some(0.0);
        *cost_basis = Some(CostBasis::SdkEstimated);
    }
    append(&root, "demo", &r_parent, &[origin]).unwrap();
    check(0.12);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn report_runs_text_renders_pricing_gaps_and_pricelist_details() {
    let root = temp("p2_report_runs_text");
    let r_minimax = run(57);
    let r_claude = run(58);
    let t = task(325);

    append(
        &root,
        "demo",
        &r_minimax,
        &[
            started(&r_minimax),
            linked(&r_minimax, &t),
            ended_event(&r_minimax, RunStatus::Succeeded, 100),
            req_event(
                &r_minimax,
                1,
                MCODE_SESSION,
                "MiniMax-M4",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    cache_write_input_tokens: Some(80),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_claude,
        &[
            started(&r_claude),
            linked(&r_claude, &t),
            ended_event(&r_claude, RunStatus::Succeeded, 100),
            req_event(
                &r_claude,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();

    for mode_flag in ["--pretty", "--compact"] {
        let gap_out = Command::new(art_bin())
            .args([
                "--data-repo",
                root.to_str().unwrap(),
                "--repo",
                "demo",
                "report",
                "runs",
                &t,
                "--run",
                &r_minimax,
                mode_flag,
            ])
            .output()
            .unwrap();
        assert!(
            gap_out.status.success(),
            "{}",
            String::from_utf8_lossy(&gap_out.stderr)
        );
        let gap_text = String::from_utf8_lossy(&gap_out.stdout);
        assert!(
            gap_text.contains("missing_rate:minimax/MiniMax-M4@2026-12-03:cache_write"),
            "{mode_flag}: {gap_text}"
        );

        let pl_out = Command::new(art_bin())
            .args([
                "--data-repo",
                root.to_str().unwrap(),
                "--repo",
                "demo",
                "report",
                "runs",
                &t,
                "--run",
                &r_claude,
                mode_flag,
            ])
            .output()
            .unwrap();
        assert!(
            pl_out.status.success(),
            "{}",
            String::from_utf8_lossy(&pl_out.stderr)
        );
        let pl_text = String::from_utf8_lossy(&pl_out.stdout);
        assert!(
            pl_text.contains("2026-12-03")
                && pl_text.contains(pricelist_version())
                && pl_text.contains(agent_run_registry::VERSION),
            "{mode_flag}: {pl_text}"
        );
    }

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn compare_warns_partial_subtree_coverage_when_both_parent_and_child_costs_are_lower_bounds() {
    let root = temp("p2_lower_bound_cost_overlap");
    let r_parent = run(61);
    let r_child = run(62);
    let r_other = run(63);
    let t_a = task(326);
    let t_b = task(327);

    // Parent has an SDK `run_tree` summary ($0.10); child uses Claude transcript
    // (which carries `transcript_unrecorded_calls` -> `missing_usage = true` and a
    // `pricelist_recomputed` lower bound $0.014). Before our fix, `Cost::at_least`
    // stripped `exact` before checking `weigh`, silently dropping `partial_subtree_coverage`.
    let mut tree_ev = reading(&r_parent, "tree", 10, 500, 100);
    if let EventPayload::RequestCompleted {
        ref mut cost_usd,
        ref mut cost_basis,
        ref mut provenance,
        ..
    } = tree_ev.payload
    {
        provenance.scope = MetricScope::RunTree;
        *cost_usd = Some(0.10);
        *cost_basis = Some(CostBasis::SdkEstimated);
    }

    append(
        &root,
        "demo",
        &r_parent,
        &[
            started(&r_parent),
            linked(&r_parent, &t_a),
            ended_event(&r_parent, RunStatus::Succeeded, 100),
            tree_ev,
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_child,
        &[
            started_under(&r_child, Some(&r_parent)),
            linked(&r_child, &t_a),
            ended_event(&r_child, RunStatus::Succeeded, 100),
            req_event(
                &r_child,
                1,
                CLAUDE_TRANSCRIPT,
                "claude-opus-5-5",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    uncached_input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &r_other,
        &[
            started(&r_other),
            linked(&r_other, &t_b),
            ended_event(&r_other, RunStatus::Succeeded, 100),
            req_event(
                &r_other,
                1,
                ANTIGRAVITY_TRANSCRIPT,
                "gemini-4-neon",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    input_tokens: Some(1_000),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    output_tokens: Some(500),
                    ..NormalizedUsage::default()
                },
                Some((0.02, CostBasis::SdkEstimated)),
            ),
        ],
    )
    .unwrap();

    let cohort_json = json!({
        "schema_version": 1,
        "scope": {
            "dataset": "demo",
            "study": "s",
            "snapshot": "s1",
            "task_family": "demo",
            "difficulty": "standard",
            "clock": "utc",
            "start_ms": 0,
            "end_exclusive_ms": 2_000_000_000_000_i64,
            "cutoff_ms": 2_000_000_000_000_i64
        },
        "groups": [
            {"id": "g_v1", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]},
            {"id": "g_v2", "token_basis": "tokens-v2", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
        ],
        "members": [
            {"task_id": t_a, "group": "g_v1", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"},
            {"task_id": t_b, "group": "g_v2", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d2", "first": "pass", "first_at_ms": 100, "first_ref": "f2"}
        ]
    });
    let cohort = Cohort::parse(
        cohort_json.to_string().as_bytes(),
        "demo",
        "gh:illusion-tech/demo",
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let cmp = db
        .compare_repo_dir(&repo_dir(&root, "demo"), cohort)
        .unwrap();

    assert!(cmp.warnings.contains("token_basis_mismatch"));
    assert!(
        cmp.all.warnings.contains("partial_subtree_coverage"),
        "{:?}",
        cmp.all.warnings
    );
    assert!(
        cmp.groups[0]
            .row
            .warnings
            .contains("partial_subtree_coverage"),
        "{:?}",
        cmp.groups[0].row.warnings
    );
    assert_eq!(
        cmp.all.included.cost.cost_basis,
        Some(ReportedCostBasis::Mixed)
    );
    assert!(!cmp.all.warnings.contains("usage_incomplete"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fully_unpriced_selection_preserves_pricing_gaps_in_breakdown_and_compare() {
    let root = temp("p2_unpriced_gaps_bd_cmp");
    let r_unpriced = run(64);
    let t = task(328);

    append(
        &root,
        "demo",
        &r_unpriced,
        &[
            started(&r_unpriced),
            linked(&r_unpriced, &t),
            ended_event(&r_unpriced, RunStatus::Succeeded, 100),
            req_event(
                &r_unpriced,
                1,
                MCODE_SESSION,
                "MiniMax-M4",
                Some(JAN_12_2027_MS),
                NormalizedUsage {
                    cache_write_input_tokens: Some(80),
                    ..NormalizedUsage::default()
                },
                None,
            ),
        ],
    )
    .unwrap();

    let cohort_path = root.join("cohort.json");
    fs::write(
        &cohort_path,
        json!({
            "schema_version": 1,
            "scope": {
                "dataset": "demo",
                "study": "s",
                "snapshot": "s1",
                "task_family": "demo",
                "difficulty": "standard",
                "clock": "utc",
                "start_ms": 0,
                "end_exclusive_ms": 2_000_000_000_000_i64,
                "cutoff_ms": 2_000_000_000_000_i64
            },
            "groups": [
                {"id": "plan_a", "token_basis": "tokens-v1", "acceptance_rule": "pr_merged", "strategy": [{"role": "implementation"}]}
            ],
            "members": [
                {"task_id": t, "group": "plan_a", "entry_ms": 1, "start_ms": 1, "outcome": "accepted", "outcome_ms": 100, "decision_ref": "d1", "first": "pass", "first_at_ms": 100, "first_ref": "f1"}
            ]
        })
        .to_string(),
    )
    .unwrap();

    let expected_gap = "missing_rate:minimax/MiniMax-M4@2026-12-03:cache_write";

    let bd_json_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "breakdown",
            &t,
            "--by",
            "role",
        ])
        .output()
        .unwrap();
    assert!(
        bd_json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&bd_json_out.stderr)
    );
    let bd_json: Value = serde_json::from_slice(&bd_json_out.stdout).unwrap();
    assert_eq!(
        bd_json["pricing_gaps"],
        json!(["incomplete_usage", expected_gap])
    );
    assert!(bd_json.get("cost_basis").is_none());
    assert!(bd_json.get("estimated_cost_usd").is_none());
    assert!(bd_json.get("observed_estimated_cost_usd").is_none());

    let cmp_json_out = Command::new(art_bin())
        .args([
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "report",
            "compare",
            "--cohort",
            cohort_path.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        cmp_json_out.status.success(),
        "{}",
        String::from_utf8_lossy(&cmp_json_out.stderr)
    );
    let cmp_json: Value = serde_json::from_slice(&cmp_json_out.stdout).unwrap();
    for slice in [
        &cmp_json["all"]["included"],
        &cmp_json["groups"][0]["included"],
    ] {
        assert_eq!(
            slice["pricing_gaps"],
            json!(["incomplete_usage", expected_gap])
        );
        assert!(slice.get("cost_basis").is_none());
        assert!(slice.get("estimated_cost_usd").is_none());
        assert!(slice.get("observed_estimated_cost_usd").is_none());
    }

    for mode_flag in ["--pretty", "--compact"] {
        let bd_text_out = Command::new(art_bin())
            .args([
                "--data-repo",
                root.to_str().unwrap(),
                "--repo",
                "demo",
                "report",
                "breakdown",
                &t,
                "--by",
                "role",
                mode_flag,
            ])
            .output()
            .unwrap();
        assert!(bd_text_out.status.success());
        let bd_text = String::from_utf8_lossy(&bd_text_out.stdout);
        assert!(
            bd_text.contains(expected_gap),
            "breakdown {mode_flag}: {bd_text}"
        );

        let cmp_text_out = Command::new(art_bin())
            .args([
                "--data-repo",
                root.to_str().unwrap(),
                "--repo",
                "demo",
                "report",
                "compare",
                "--cohort",
                cohort_path.to_str().unwrap(),
                mode_flag,
            ])
            .output()
            .unwrap();
        assert!(cmp_text_out.status.success());
        let cmp_text = String::from_utf8_lossy(&cmp_text_out.stdout);
        assert!(
            cmp_text.contains(expected_gap),
            "compare {mode_flag}: {cmp_text}"
        );
    }

    fs::remove_dir_all(root).unwrap();
}
