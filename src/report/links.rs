use super::Text;
use agent_run_tracker::store::links::{Kind, Report, Source, Totals};

impl Text {
    pub(super) fn linked_rows(&mut self, t: &Totals) {
        if self.pretty {
            self.section("Linked", self.lang.text("subtotals"));
        } else {
            self.row(
                "Linked",
                format!(
                    "rework_retry_evidence={} unmeasured_links={} stale={}",
                    t.state(),
                    t.unmeasured_links,
                    t.stale.len()
                ),
            );
        }
        for (label, part) in [
            ("Repair", &t.repair),
            ("Retry", &t.retry),
            ("Both", &t.both),
            ("Union", &t.union),
        ] {
            let tokens = self.amount("tokens", part.amount.tokens, part.amount.observed_tokens);
            let wall = self.amount("wall_ms", part.wall_ms, part.observed_wall_ms);
            let interval = self.optional(part.union_ms);
            let mut row = if self.pretty {
                msg!(
                    self.lang,
                    "linked-subtotal",
                    tokens = tokens,
                    wall = wall,
                    interval = interval
                )
            } else {
                format!("{tokens} {wall} union_ms={interval}")
            };
            if !part.reasons.is_empty() {
                row.push_str(if self.pretty { "  ·  " } else { " reasons=" });
                row.push_str(&part.reasons.iter().copied().collect::<Vec<_>>().join(","));
            }
            self.row(label, row);
        }
        if self.pretty && (!t.stale.is_empty() || t.unmeasured_links != 0) {
            self.row(
                "Unmeasured",
                msg!(
                    self.lang,
                    "unmeasured",
                    count = t.unmeasured_links,
                    stale = t.stale.len()
                ),
            );
        }
    }
    pub(crate) fn linked_summary(mut self, t: &Totals) -> String {
        self.linked_rows(t);
        self.finish()
    }
    pub(crate) fn links(mut self, r: &Report) -> String {
        if self.pretty {
            self.title("LINKS", &r.task_id);
        } else {
            self.row("Links", format!("task_id={}", r.task_id));
        }
        if let Some(t) = &r.linked {
            self.linked_rows(t);
        } else {
            self.row(
                "Linked",
                if self.pretty {
                    self.lang.text("no-evidence")
                } else {
                    "no_evidence".to_owned()
                },
            );
        }
        for link in &r.links {
            let kind = match link.kind {
                Kind::Repair => "repair",
                Kind::Retry => "retry",
            };
            let source = match &link.source {
                Source::GithubReview { pr, round, id } => {
                    if self.pretty {
                        msg!(self.lang, "link-review", id = id, pr = pr, round = round)
                    } else {
                        format!("github_review:{id} pr={pr} round={round}")
                    }
                }
                Source::IndependentReview { run, id } => {
                    if self.pretty {
                        msg!(self.lang, "link-independent", id = id, run = run)
                    } else {
                        format!("independent_review:{id} review_run={run}")
                    }
                }
                Source::LocalRecord { id } => format!("local_record:{id}"),
                Source::CheckRun { id } => format!("check_run:{id}"),
            };
            let prev = link
                .previous_run
                .as_ref()
                .map(|p| {
                    if self.pretty {
                        format!(" {}", msg!(self.lang, "link-prev", id = p))
                    } else {
                        format!(" previous_run={p}")
                    }
                })
                .unwrap_or_default();
            let cost = link
                .subtotal
                .as_ref()
                .map(|s| {
                    let tokens = self.amount("tokens", s.amount.tokens, s.amount.observed_tokens);
                    let ms = self.amount("wall_ms", s.wall_ms, s.observed_wall_ms);
                    if self.pretty {
                        format!(
                            "  ·  {}",
                            msg!(self.lang, "link-cost", tokens = tokens, wall = ms)
                        )
                    } else {
                        format!(" {tokens} {ms}")
                    }
                })
                .unwrap_or_default();
            if self.pretty {
                self.row(
                    "Link",
                    msg!(
                        self.lang,
                        "link-details",
                        id = link.id,
                        kind = kind,
                        status = link.status,
                        run = link.run,
                        scope = link.scope,
                        requests = link.request_count,
                        source = source,
                        prev = prev,
                        verdict = link.verdict,
                        cost = cost
                    ),
                );
            } else {
                self.row("Link",format!(
                "id={} kind={kind} status={} run={} scope={} requests={} source={source}{prev} verdict={}{cost}",
                link.id,link.status,link.run,link.scope,link.request_count,link.verdict
            ));
            }
            if let Some(refs) = &link.refs {
                self.row("Selected", refs.join(","));
            }
        }
        if let Some(rows) = &r.candidates {
            self.row(
                "Candidates",
                if self.pretty {
                    msg!(self.lang, "candidate-count", count = rows.len())
                } else {
                    format!("records={}", rows.len())
                },
            );
            for item in rows {
                let model = self.data_field(item.model_id.as_deref(), "unknown");
                let tokens = self.amount("tokens", item.amount.tokens, item.amount.observed_tokens);
                let reason = item.reason.unwrap_or("unavailable");
                if self.pretty {
                    let key = match &item.reference {
                        Some(value) => msg!(self.lang, "candidate-ref", value = value),
                        None => msg!(self.lang, "candidate-reason", value = reason),
                    };
                    self.row(
                        "Record",
                        msg!(
                            self.lang,
                            "candidate-record",
                            tokens = tokens,
                            model = model,
                            key = key
                        ),
                    );
                } else {
                    let key = item
                        .reference
                        .as_ref()
                        .map(|v| format!("ref={v}"))
                        .unwrap_or_else(|| format!("reason={reason}"));
                    self.row("Record", format!("{tokens} model={model} {key}"));
                }
            }
        }
        if !r.links.is_empty() {
            self.omitted = true;
        }
        self.finish()
    }
}
