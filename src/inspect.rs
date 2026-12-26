//! A read-only projection of the records the source selected for import.
use std::collections::BTreeMap;

use agent_run_tracker::adapters::{codex, preview::Evidence};
use agent_run_tracker::identity::{
    ANTIGRAVITY, CLAUDE_EVENTS, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, CODEX_DESKTOP, MCODE_SESSION,
    OPENCODE_SESSION, RecordKey, ZCODE_SESSION,
};
use agent_run_tracker::model;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, MetricScope};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Selection, SourceLog, capabilities};

#[derive(Serialize)]
struct Observed<'a> {
    raw_model_id: Option<&'a str>,
    canonical_id: Option<String>,
    registered: bool,
    requests: usize,
    /// Only for a source whose usage records are turns.
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_usage_records: Option<usize>,
}

#[derive(Serialize)]
struct DeclaredContext {
    harness_id: String,
    runtime_id: Option<String>,
    runtime_version: Option<String>,
    runtime_version_reason: Option<&'static str>,
}

#[derive(Serialize)]
pub(super) struct Identity<'a> {
    #[serde(flatten)]
    context: Option<DeclaredContext>,
    source: Option<&'static str>,
    registry_version: &'static str,
    harness_version: Option<String>,
    version_reason: Option<&'static str>,
    observed_models: Vec<Observed<'a>>,
    unattributed_requests: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    unattributed_turn_usage_records: Option<usize>,
}

/// Whether a record states the usage of a turn, not of a request.
pub(super) fn names_turn(event: &EventEnvelope) -> bool {
    RecordKey::decode(&event.ingest_event_id).is_ok_and(|key| key.names_turn())
}

pub(super) struct Report<'a> {
    pub identity: Identity<'a>,
    pub range: Value,
}

impl Report<'_> {
    pub fn bind_context(
        &mut self,
        harness: &str,
        runtime: Option<&str>,
        adapter: crate::CliAdapterKind,
        opts: &crate::GlobalOpts,
    ) -> Result<(), crate::CliError> {
        let id = &mut self.identity;
        let source = id.source.ok_or_else(|| {
            crate::CliError::Validation(
                opts.error_text("source-mismatch", "无法确认输入格式 (source_mismatch)"),
            )
        })?;
        capabilities::check_source(harness, runtime, adapter, Some(source), opts)?;
        let (runtime_version, runtime_version_reason) = if harness == capabilities::T3 {
            (
                id.harness_version.take(),
                id.version_reason.replace("missing"),
            )
        } else {
            (None, Some("missing"))
        };
        id.context = Some(DeclaredContext {
            harness_id: harness.to_owned(),
            runtime_id: runtime.map(str::to_owned),
            runtime_version,
            runtime_version_reason,
        });
        Ok(())
    }

    /// The usage records that the preview counts, by whatever unit.
    pub fn usage_records(&self) -> usize {
        let id = &self.identity;
        let models = id.observed_models.iter();
        id.unattributed_requests
            + id.unattributed_turn_usage_records.unwrap_or(0)
            + models
                .map(|m| m.requests + m.turn_usage_records.unwrap_or(0))
                .sum::<usize>()
    }

    pub fn print(&self, lang: crate::Lang) {
        let id = &self.identity;
        let version = id.harness_version.clone().unwrap_or_else(|| {
            msg!(
                lang,
                "version-unknown",
                reason = id.version_reason.unwrap_or("missing")
            )
        });
        lang.field("harness-version", 16, version);
        if let Some(context) = &id.context {
            lang.field("harness", 16, &context.harness_id);
            if let Some(runtime) = &context.runtime_id {
                lang.field("runtime", 16, runtime);
            }
            if context.harness_id == capabilities::T3 {
                let version = context.runtime_version.clone().unwrap_or_else(|| {
                    msg!(
                        lang,
                        "version-unknown",
                        reason = context.runtime_version_reason.unwrap_or("missing")
                    )
                });
                lang.field("runtime-version", 16, version);
            }
        }
        for model in &id.observed_models {
            let (key, count) = match model.turn_usage_records {
                Some(turns) => ("model-turn-usage", turns),
                None => ("model-usage", model.requests),
            };
            lang.field(
                "model",
                10,
                msg!(
                    lang,
                    key,
                    raw = model.raw_model_id.unwrap_or(&lang.text("withheld")),
                    canonical = model
                        .canonical_id
                        .as_deref()
                        .unwrap_or(&lang.text("unregistered")),
                    count = count
                ),
            );
        }
        match id.unattributed_turn_usage_records {
            Some(turns) => lang.field("unattributed-turn-usage-records", 22, turns),
            None => lang.field("unattributed-requests", 22, id.unattributed_requests),
        }
        lang.field("range", 10, &self.range);
    }
}

pub(super) fn describe<'a>(
    log: &SourceLog<'_>,
    codex: Option<&codex::Diagnostics>,
    events: &'a [EventEnvelope],
    mut evidence: Evidence,
    redaction_passed: bool,
) -> Report<'a> {
    let format = capabilities::preview_format(log.adapter, codex.and_then(|diag| diag.source));
    let source = format.map(|(source, _)| source);
    let unit = format.and_then(|(_, unit)| unit);
    let version = if redaction_passed {
        evidence.version()
    } else {
        Err("redaction")
    };
    let harness_version = version.ok().map(str::to_owned);
    let version_reason = version.err();
    // A source counts requests or turns, never both.
    let by_turn = source == Some(CLAUDE_EVENTS);
    let mut groups = BTreeMap::new();
    let mut unattributed = 0;
    for event in events {
        let EventPayload::RequestCompleted {
            raw_model_id,
            started_at_ms,
            provenance,
            ..
        } = &event.payload
        else {
            continue;
        };
        let origin = provenance.source.as_str();
        // A Desktop usage summary uses the request envelope, but describes
        // the Run. A context model on that envelope is not an observation.
        if origin == CODEX_DESKTOP && provenance.scope == MetricScope::RunSelf {
            continue;
        }
        if matches!(origin, MCODE_SESSION | ANTIGRAVITY) {
            evidence.time(*started_at_ms);
        }
        if origin == ANTIGRAVITY
            && let Ok(RecordKey::Antigravity { step, .. }) =
                RecordKey::decode(&event.ingest_event_id)
        {
            evidence.position(step);
        }
        let raw = raw_model_id.as_str();
        if !redaction_passed
            || raw.trim().is_empty()
            || raw.trim().eq_ignore_ascii_case(model::UNKNOWN)
        {
            unattributed += 1;
            continue;
        }
        let resolved = model::canonical(origin, raw);
        // Free-form unknown names can be prompts or native IDs even when
        // public-event redaction finds no credential or absolute path.
        let visible =
            resolved.registered && raw == raw.trim() && !raw.chars().any(char::is_control);
        let raw_model_id = visible.then_some(raw);
        let canonical_id = resolved.registered.then_some(resolved.id);
        let key = (raw_model_id, canonical_id.clone());
        let observed = groups.entry(key).or_insert(Observed {
            raw_model_id,
            canonical_id,
            registered: resolved.registered,
            requests: 0,
            turn_usage_records: by_turn.then_some(0),
        });
        match &mut observed.turn_usage_records {
            Some(turns) => *turns += 1,
            None => observed.requests += 1,
        }
    }
    Report {
        identity: Identity {
            context: None,
            source,
            registry_version: agent_run_registry::VERSION,
            harness_version,
            version_reason,
            observed_models: groups.into_values().collect(),
            unattributed_requests: if by_turn { 0 } else { unattributed },
            unattributed_turn_usage_records: by_turn.then_some(unattributed),
        },
        range: bounds(&log.selection, source, unit, &evidence),
    }
}

fn bounds(
    selection: &Selection,
    source: Option<&str>,
    unit: Option<&str>,
    evidence: &Evidence,
) -> Value {
    let mut requested = json!({
        "since_ms": selection.since_ms, "until_ms": selection.until_ms,
        "from_ordinal": selection.from_ordinal, "to_ordinal": selection.to_ordinal,
        "from_step": selection.from_step, "to_step": selection.to_step,
        "from_seq": selection.from_seq, "to_seq": selection.to_seq,
    });
    if let Some(fields) = requested.as_object_mut() {
        fields.retain(|_, value| !value.is_null());
    }
    let mut range = json!({
        "unit": unit, "inclusive": unit.map(|_| true), "requested": requested,
    });
    let position = match source {
        Some(CODEX_DESKTOP) => Some("ordinal"),
        Some(OPENCODE_SESSION) => Some("seq"),
        Some(ANTIGRAVITY) => Some("step"),
        _ => None,
    };
    if let Some(key) = position {
        range[format!("first_{key}")] = json!(evidence.positions.map(|(first, _)| first));
        range[format!("last_{key}")] = json!(evidence.positions.map(|(_, last)| last));
    }
    let time = match source {
        Some(MCODE_SESSION | CLAUDE_TRANSCRIPT | CLAUDE_OTLP | ANTIGRAVITY) => Some("request"),
        Some(ZCODE_SESSION | CLAUDE_EVENTS) => Some("turn"),
        _ => None,
    };
    if let Some(key) = time {
        range[format!("first_{key}_at_ms")] = json!(evidence.times.map(|(first, _)| first));
        range[format!("last_{key}_at_ms")] = json!(evidence.times.map(|(_, last)| last));
        range["missing_times"] = json!(evidence.missing_times);
    }
    range
}
