//! Public Copilot contract records: identity, claims and rebuild.

mod support;

use std::fs;

use agent_run_tracker::copilot::{
    COPILOT_SESSION, CallAlias, CopilotUnitKey, FieldEvidenceId, FieldEvidenceValue, FieldSemantic,
    KeyScheme, NumericConstraint, PrimaryMeter, PrimaryRegistration, UnitKind,
};
use agent_run_tracker::identity::{CopilotRecord, PublicAnchor, RecordKey};
use agent_run_tracker::redaction::check_public_redaction;
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus,
};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::validate::validate_data_repo;

fn provenance(anchor: &PublicAnchor, scope: MetricScope) -> Provenance {
    Provenance {
        source: COPILOT_SESSION.into(),
        producer_instance_id: "copilot-contract-producer".into(),
        source_anchor: Some(anchor.to_string()),
        metric_mode: MetricMode::Delta,
        scope,
        completeness: Completeness::Complete,
        gap_reason: None,
        adapter_version: "copilot-contract-0.1".into(),
    }
}

fn envelope(run: &str, key: RecordKey, payload: EventPayload) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: key.encode(),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1),
        payload,
    }
}

fn registration() -> PrimaryRegistration {
    PrimaryRegistration::new(
        PublicAnchor::derive(COPILOT_SESSION, "private-session"),
        PrimaryMeter::Otel,
        KeyScheme::OtelResponseIdV1,
    )
    .unwrap()
}

fn primary_event(run: &str, registration: &PrimaryRegistration) -> EventEnvelope {
    let key = RecordKey::Copilot {
        anchor: registration.anchor().clone(),
        record: CopilotRecord::Primary,
    };
    envelope(
        run,
        key,
        EventPayload::CopilotPrimary {
            primary_meter: registration.meter(),
            key_scheme: registration.key_scheme(),
            provenance: provenance(registration.anchor(), MetricScope::SessionTotal),
        },
    )
}

fn public_contract_events(run: &str) -> Vec<EventEnvelope> {
    let registration = registration();
    let call = agent_run_tracker::copilot::CopilotCallKey::otel_response(
        &registration,
        "private-provider-response",
    )
    .unwrap();
    let call_record = RecordKey::Copilot {
        anchor: registration.anchor().clone(),
        record: CopilotRecord::Call {
            call: call.digest().as_str().to_owned(),
        },
    };
    let alias = CallAlias::usage_id(
        registration.anchor(),
        "private-session",
        "private-provider-response",
    )
    .unwrap();
    let unit = CopilotUnitKey::new(
        registration.anchor().clone(),
        UnitKind::Turn,
        "private-turn-start",
    )
    .unwrap();
    let evidence_id = FieldEvidenceId::derive(
        &call,
        "session-journal",
        "private-usage-record",
        FieldSemantic::ReasoningTokens,
    );

    vec![
        primary_event(run, &registration),
        envelope(
            run,
            call_record.clone(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(run),
                native_message_id: None,
                raw_model_id: "microsoft/mai-code-2".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    reasoning_output_tokens: Some(1),
                    ..Default::default()
                },
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: Provenance {
                    completeness: Completeness::Partial,
                    gap_reason: Some("otel_delivery_unconfirmed".into()),
                    ..provenance(registration.anchor(), MetricScope::Request)
                },
            },
        ),
        envelope(
            run,
            RecordKey::Copilot {
                anchor: registration.anchor().clone(),
                record: CopilotRecord::Alias {
                    alias: alias.digest().as_str().to_owned(),
                },
            },
            EventPayload::CopilotCallAlias {
                call_digest: call.digest().as_str().to_owned(),
                alias_namespace: alias.namespace().to_owned(),
                alias_digest: alias.digest().as_str().to_owned(),
                provenance: provenance(registration.anchor(), MetricScope::Request),
            },
        ),
        envelope(
            run,
            RecordKey::Copilot {
                anchor: registration.anchor().clone(),
                record: CopilotRecord::FieldEvidence {
                    call: call.digest().as_str().to_owned(),
                    evidence: evidence_id.as_str().to_owned(),
                },
            },
            EventPayload::CopilotFieldEvidence {
                call_digest: call.digest().as_str().to_owned(),
                evidence_digest: evidence_id.as_str().to_owned(),
                field: FieldSemantic::ReasoningTokens,
                value: FieldEvidenceValue::numeric(NumericConstraint::exact(1)),
                provenance: provenance(registration.anchor(), MetricScope::Request),
            },
        ),
        envelope(
            run,
            RecordKey::Copilot {
                anchor: registration.anchor().clone(),
                record: CopilotRecord::UnitOwnership {
                    unit: unit.digest().as_str().to_owned(),
                },
            },
            EventPayload::CopilotUnitOwnership {
                unit_digest: unit.digest().as_str().to_owned(),
                unit_kind: unit.kind(),
                provenance: provenance(registration.anchor(), MetricScope::RunSelf),
            },
        ),
    ]
}

#[test]
fn public_copilot_contract_writes_valid_redacted_and_rebuildable_records() {
    let root = support::temp("copilot-contract-rebuild");
    let run = support::run(1);
    let events = public_contract_events(&run);
    for event in &events {
        assert!(
            record_violations(event).is_empty(),
            "{:?}",
            record_violations(event)
        );
        check_public_redaction(event).unwrap();
    }

    support::append(&root, "demo", &run, &events).unwrap();
    let public = fs::read_to_string(support::run_file(&root, "demo", &run)).unwrap();
    for private in [
        "private-session",
        "private-provider-response",
        "private-usage-record",
        "private-turn-start",
    ] {
        assert!(!public.contains(private), "public record leaked {private}");
    }

    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let repo_dir = support::repo_dir(&root, "demo");
    let mut first = TelemetryDb::open_in_memory().unwrap();
    assert_eq!(first.load_repo_dir(&repo_dir).unwrap(), events.len());
    let mut rebuilt = TelemetryDb::open_in_memory().unwrap();
    assert_eq!(rebuilt.load_repo_dir(&repo_dir).unwrap(), events.len());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn a_second_primary_or_unit_owner_cannot_claim_one_copilot_session() {
    let root = support::temp("copilot-contract-conflicts");
    let first = support::run(1);
    let second = support::run(2);
    let registration = registration();
    support::append(
        &root,
        "demo",
        &first,
        &[primary_event(&first, &registration)],
    )
    .unwrap();

    let different_registration = PrimaryRegistration::new(
        registration.anchor().clone(),
        PrimaryMeter::SessionJournal,
        KeyScheme::JournalAccountingV1,
    )
    .unwrap();
    let error = support::append(
        &root,
        "demo",
        &second,
        &[primary_event(&second, &different_registration)],
    )
    .unwrap_err();
    assert!(error.contains("record_owned_by_other_run"), "{error}");

    let first_events = public_contract_events(&first);
    let unit = first_events
        .iter()
        .find(|event| matches!(event.payload, EventPayload::CopilotUnitOwnership { .. }))
        .unwrap()
        .clone();
    support::append(&root, "demo", &first, std::slice::from_ref(&unit)).unwrap();
    let conflicting = unit_with_run(&unit, &second);
    let error = support::append(&root, "demo", &second, &[conflicting]).unwrap_err();
    assert!(error.contains("record_owned_by_other_run"), "{error}");
    let _ = fs::remove_dir_all(root);
}

fn unit_with_run(unit: &EventEnvelope, run: &str) -> EventEnvelope {
    let mut event = unit.clone();
    event.run_id = run.to_owned();
    event
}

#[test]
fn one_alias_cannot_point_at_two_canonical_calls() {
    let root = support::temp("copilot-alias-conflict");
    let first = support::run(1);
    let second = support::run(2);
    let mut first_events = public_contract_events(&first);
    let alias = first_events.remove(
        first_events
            .iter()
            .position(|event| matches!(event.payload, EventPayload::CopilotCallAlias { .. }))
            .unwrap(),
    );
    support::append(&root, "demo", &first, std::slice::from_ref(&alias)).unwrap();

    let mut conflicting = alias.clone();
    conflicting.run_id = second.clone();
    let EventPayload::CopilotCallAlias { call_digest, .. } = &mut conflicting.payload else {
        unreachable!();
    };
    *call_digest = "call_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into();
    let error = support::append(&root, "demo", &second, &[conflicting]).unwrap_err();
    assert!(error.contains("record_owned_by_other_run"), "{error}");
    let _ = fs::remove_dir_all(root);
}
