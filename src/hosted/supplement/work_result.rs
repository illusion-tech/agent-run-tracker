//! The private export names exact records. Persist only opaque references,
//! allow-listed status values, event time, and immutable endpoint digests.
use super::*;
use agent_run_tracker::{
    store::RunFilter,
    work::{self, Claim},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Evidence {
    dataset: String,
    task_id: String,
    output_id: String,
    evidence_id: String,
    occurred_at_ms: i64,
    records: Vec<String>,
    claim: InputClaim,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ref {
    run_id: String,
    record_id: String,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum InputClaim {
    Delivery {
        status: work::Delivery,
    },
    Adoption {
        status: work::Adoption,
    },
    Handoff {
        next: Ref,
    },
    Acceptance {
        reviewer: Ref,
        verdict: work::Verdict,
        independent: Option<bool>,
    },
}

pub(super) fn check(target: &RunTarget, held: &str, raw: &str, input: Evidence) -> Option<Checked> {
    let Evidence {
        dataset,
        task_id,
        output_id,
        evidence_id,
        occurred_at_ms,
        records,
        claim,
    } = input;
    if dataset != target.repo || !usable(&evidence_id) || !usable(&output_id) {
        return None;
    }
    let evidence = PublicAnchor::derive("art-work-evidence-v1", &evidence_id);
    let mut prior = None;
    for line in held.lines().filter(|s| !s.trim().is_empty()) {
        let e: EventEnvelope = serde_json::from_str(line).ok()?;
        if work::fact(&e).is_some_and(|f| f.evidence == evidence) {
            prior = Some(e);
        }
    }
    let mut db = TelemetryDb::open_in_memory().ok()?;
    db.load_repo_dir(&agent_run_tracker::layout::repos_dir(&target.root).join(&dataset))
        .ok()?;
    let scope = std::slice::from_ref(&task_id);
    let before = db.member_work(scope, true, RunFilter::default()).ok()?;
    let resolve = |run: &str, key: &str| {
        if prior.is_none()
            && !before
                .members
                .iter()
                .any(|m| m.included && m.storing_run == run && m.record_id == key)
        {
            return None;
        }
        db.work_endpoint(run, key).ok()?
    };
    let bind = |r: Ref| resolve(&r.run_id, &r.record_id);
    let claim = match claim {
        InputClaim::Delivery { status } => Claim::Delivery { status },
        InputClaim::Adoption { status } => Claim::Adoption { status },
        InputClaim::Acceptance {
            reviewer,
            verdict,
            independent,
        } => Claim::Acceptance {
            reviewer: bind(reviewer)?,
            verdict,
            independent,
        },
        InputClaim::Handoff { next } => Claim::Handoff { next: bind(next)? },
    };
    let records = records
        .iter()
        .map(|id| Some(resolve(&target.id, id)?.member))
        .collect::<Option<Vec<_>>>()?;
    let snapshot = if let Some(e) = &prior {
        work::fact(e)?.snapshot.clone()
    } else {
        let state = serde_json::to_string(&(held, &before, &claim)).ok()?;
        PublicAnchor::derive("art-work-preview-v1", &state)
    };
    let fact = work::Fact {
        dataset,
        task_id: task_id.clone(),
        output: PublicAnchor::derive("art-work-output-v1", &output_id),
        records,
        occurred_at_ms,
        evidence,
        claim,
        snapshot,
    };
    let at = if let Some(e) = &prior {
        if work::fact(e) != Some(&fact) {
            return None;
        }
        e.recorded_at_ms?
    } else {
        crate::now_ms()
    };
    let event = ExecutionFact::WorkResult(Box::new(fact.clone())).event(&target.id, at);
    if !record_violations(&event).is_empty() {
        return None;
    }
    db.ingest_events(std::slice::from_ref(&event)).ok()?;
    let after = db.member_work(scope, false, RunFilter::default()).ok()?;
    let selection = serde_json::to_vec(&(
        "art-work-selection-v1",
        &target.month,
        &target.id,
        crate::content_digest(raw),
        &event.ingest_event_id,
    ))
    .ok()?;
    Some(Checked {
        summary: json!(fact),
        selection: format!("sel_{}", crate::bytes_digest(&selection)),
        member_impact: Some(json!({"replayed":prior.is_some(),"task_id":task_id,
            "before":before.analysis.outputs,"after":after.analysis.outputs,"assigned":after.assigned,
            "unchanged_measurements":true, "publication":{"whole_run":target.id,"requires_run":fact.claim.endpoint().map(|r|&r.run_id)}})),
        events: vec![],
        batch: vec![event],
    })
}
