mod support;

use std::fs;
use std::process::Command;

use agent_run_tracker::identity::{
    AntigravityPart, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, MCODE_SESSION, McodePart, OtlpRecord,
    PublicAnchor, RecordKey, TranscriptRecord,
};
use agent_run_tracker::pricing::{CostBasisKey, ReportedCostBasis};
use agent_run_tracker::schema::{
    Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus,
};
use agent_run_tracker::store::{RunFilter, TelemetryDb, breakdown::By, compare::Cohort};
use serde_json::{Value, json};
use support::{append, linked, reading, repo_dir, run, run_file, started, task, temp};

const ANTIGRAVITY_TRANSCRIPT: &str = "antigravity_transcript";
const JAN_11_2027_MS: i64 = 1_799_711_999_999; // 2027-01-11T23:59:59.999Z
const JAN_12_2027_MS: i64 = 1_799_712_000_000; // 2027-01-12T00:00:00.000Z
const DEC_02_2026_MS: i64 = 1_796_169_600_000; // 2026-12-02T00:00:00.000Z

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
    assert_eq!(s_claude.pricelist_versions, vec!["2026-12-18"]);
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
    assert_eq!(summary.pricelist_versions, vec!["2026-12-18"]);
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
    assert_eq!(doctor.pricelist_version.as_deref(), Some("2026-12-18"));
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
    assert_eq!(pl_json["pricelist_version"], "2026-12-18");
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
            assert_eq!(val["pricelist_versions"], json!(["2026-12-18"]));
            assert!(val["observed_estimated_cost_usd"].as_f64().is_some());
        } else if args.contains(&"doctor") {
            assert_eq!(val["pricelist_version"], "2026-12-18");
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
