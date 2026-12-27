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

pub(super) fn check(
    target: &RunTarget,
    held: &str,
    raw: &str,
    input: Evidence,
) -> Result<Checked, Reason> {
    let Evidence {
        dataset,
        task_id,
        output_id,
        evidence_id,
        occurred_at_ms,
        records,
        claim,
    } = input;
    if dataset != target.repo {
        return Err(Reason::Dataset);
    }
    if !usable(&evidence_id) || !usable(&output_id) {
        return Err(Reason::Identity);
    }
    let evidence = PublicAnchor::derive("art-work-evidence-v1", &evidence_id);
    let mut prior = None;
    for line in held.lines().filter(|s| !s.trim().is_empty()) {
        let e: EventEnvelope = serde_json::from_str(line).map_err(|_| Reason::Held)?;
        if work::fact(&e).is_some_and(|f| f.evidence == evidence) {
            prior = Some(e);
        }
    }
    let mut db = TelemetryDb::open_in_memory().map_err(|_| Reason::Projection)?;
    db.load_repo_dir(&agent_run_tracker::layout::repos_dir(&target.root).join(&dataset))
        .map_err(|_| Reason::Held)?;
    let scope = std::slice::from_ref(&task_id);
    let before = db
        .member_work(scope, true, RunFilter::default())
        .map_err(|_| Reason::Projection)?;
    let resolve = |run: &str, key: &str| {
        if prior.is_none()
            && !before
                .members
                .iter()
                .any(|m| m.included && m.storing_run == run && m.record_id == key)
        {
            return Err(Reason::Endpoint);
        }
        db.work_endpoint(run, key)
            .map_err(|_| Reason::Projection)?
            .ok_or(Reason::Endpoint)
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
        .map(|id| resolve(&target.id, id).map(|endpoint| endpoint.member))
        .collect::<Result<Vec<_>, _>>()?;
    let snapshot = if let Some(e) = &prior {
        work::fact(e).ok_or(Reason::Held)?.snapshot.clone()
    } else {
        let state =
            serde_json::to_string(&(held, &before, &claim)).map_err(|_| Reason::Projection)?;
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
            return Err(Reason::Changed);
        }
        e.recorded_at_ms.ok_or(Reason::Held)?
    } else {
        crate::now_ms()
    };
    let event = ExecutionFact::WorkResult(Box::new(fact.clone())).event(&target.id, at);
    check_record(&event)?;
    db.ingest_events(std::slice::from_ref(&event))
        .map_err(Reason::projection)?;
    let after = db
        .member_work(scope, false, RunFilter::default())
        .map_err(|_| Reason::Projection)?;
    let selection = serde_json::to_vec(&(
        "art-work-selection-v2",
        &after.analysis.outputs,
        &after.assigned,
        &target.month,
        &target.id,
        crate::content_digest(raw),
        &event.ingest_event_id,
    ))
    .map_err(|_| Reason::Projection)?;
    Ok(Checked {
        summary: json!(fact),
        selection: format!("sel_{}", crate::bytes_digest(&selection)),
        member_impact: Some(json!({"replayed":prior.is_some(),"task_id":task_id,
            "before":before.analysis.outputs,"after":after.analysis.outputs,"assigned":after.assigned,
            "unchanged_measurements":true, "publication":{"whole_run":target.id,"requires_run":fact.claim.endpoint().map(|r|&r.run_id)}})),
        events: vec![],
        batch: vec![event],
    })
}
