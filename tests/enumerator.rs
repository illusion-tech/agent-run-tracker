//! An independent check of report coverage: every legal interpretation of a
//! small scenario is enumerated, without any code of `coverage.rs`.
//!
//! A scenario holds flat Claude Code OTel records of up to three Runs in a
//! chain or a fork. Each record is one indivisible piece of usage that ended
//! at its time. A tree record (`includes_subagents`) is usage that may
//! include other records: own records of its Run in its session, and any
//! record of a descendant Run, if they ended no later than it. An
//! interpretation chooses, for every record without a session, its session
//! (one of those named, or a new one); for every record without a time, its
//! time; and for every record, the tree record it is directly inside, if
//! any. Records without a session are partitioned into sessions: each joins
//! a named session, an earlier group of unnamed records, or a new group. It
//! is legal when every tree record states at least what is directly inside
//! it, field by field.
//!
//! Two contracts are checked:
//!
//! - **Weak**: a tree record may leave out any record. A lower bound must
//!   hold for every weakly legal interpretation.
//! - **Strong**: a tree record includes every record in its scope that ended
//!   no later than it, as reports assume for an exact value: a record must
//!   be inside some tree record of each Run whose tree records have it in
//!   scope and end no earlier. An exact value must be the total of every
//!   strongly legal interpretation. When the records admit none, the
//!   scenario contradicts the contract; a field is contradicted only when
//!   its own capacities admit none, and otherwise an exact value must be
//!   the total of every weakly legal interpretation.
//!
//! The total of an interpretation adds the records that are inside no tree
//! record.
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::EventEnvelope;
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use support::{run, started, started_under};

const FIELDS: usize = 2;

#[derive(Clone, Debug)]
struct Rec {
    run: usize,
    /// The session, if the record names one.
    session: Option<u8>,
    tree: bool,
    usage: [u64; FIELDS],
    end: Option<i64>,
}

#[derive(Clone, Debug)]
struct Scenario {
    /// The parent of each Run.
    parents: Vec<Option<usize>>,
    recs: Vec<Rec>,
}

/// Times a record without one may have: every known time, and a time
/// before, between and after them.
const TIMES: [i64; 7] = [5, 10, 15, 20, 25, 30, 35];

/// The totals of every legal interpretation, per contract.
#[derive(Debug, Default)]
struct Totals {
    /// Totals of the interpretations whose tree records hold what is
    /// inside them in every field.
    weak: Vec<[u64; FIELDS]>,
    /// The weakly legal ones that also meet the strong contract.
    strong: Vec<[u64; FIELDS]>,
    /// Per field, whether some interpretation meets the strong contract
    /// with the capacities of that field alone.
    strong_field: [bool; FIELDS],
}

impl Scenario {
    fn is_descendant(&self, run: usize, of: usize) -> bool {
        let mut at = self.parents[run];
        while let Some(parent) = at {
            if parent == of {
                return true;
            }
            at = self.parents[parent];
        }
        false
    }

    /// Whether `x` may be inside tree record `t`, ignoring time.
    fn in_scope(&self, x: usize, t: usize, sessions: &[u8]) -> bool {
        let (rx, rt) = (&self.recs[x], &self.recs[t]);
        if x == t || !rt.tree {
            return false;
        }
        if rx.run == rt.run {
            !rx.tree && sessions[x] == sessions[t]
        } else {
            self.is_descendant(rx.run, rt.run)
        }
    }

    /// Every assignment of sessions: a named record keeps its session; an
    /// unnamed one joins a named session, an earlier group of unnamed
    /// records, or the next new group, so each partition appears once.
    fn session_assignments(&self) -> Vec<Vec<u8>> {
        let mut out: Vec<(Vec<u8>, u8)> = vec![(Vec::new(), 0)];
        for r in &self.recs {
            out = out
                .into_iter()
                .flat_map(|(prefix, groups)| {
                    let choices: Vec<(u8, u8)> = match r.session {
                        Some(s) => vec![(s, groups)],
                        None => [0, 1]
                            .into_iter()
                            .map(|s| (s, groups))
                            .chain((0..=groups).map(|g| (100 + g, groups.max(g + 1))))
                            .collect(),
                    };
                    choices.into_iter().map(move |(s, groups)| {
                        let mut next = prefix.clone();
                        next.push(s);
                        (next, groups)
                    })
                })
                .collect();
        }
        out.into_iter().map(|(sessions, _)| sessions).collect()
    }

    fn totals(&self) -> Totals {
        let mut out = Totals::default();
        let n = self.recs.len();
        let time_choices: Vec<Vec<i64>> = self
            .recs
            .iter()
            .map(|r| match r.end {
                Some(t) => vec![t],
                None => TIMES.to_vec(),
            })
            .collect();
        for sessions in self.session_assignments() {
            for times in product(&time_choices) {
                // Each record's possible containers.
                let choices: Vec<Vec<Option<usize>>> = (0..n)
                    .map(|x| {
                        let mut c = vec![None];
                        c.extend(
                            (0..n)
                                .filter(|&t| self.in_scope(x, t, &sessions) && times[x] <= times[t])
                                .map(Some),
                        );
                        c
                    })
                    .collect();
                for inside in product(&choices) {
                    let fits: [bool; FIELDS] = std::array::from_fn(|f| self.fits(&inside, f));
                    if !fits.contains(&true) {
                        continue;
                    }
                    let mut total = [0u64; FIELDS];
                    for (x, container) in inside.iter().enumerate() {
                        if container.is_none() {
                            for f in 0..FIELDS {
                                total[f] += self.recs[x].usage[f];
                            }
                        }
                    }
                    let strong = self.strong(&inside, &sessions, &times);
                    if !fits.contains(&false) {
                        out.weak.push(total);
                        if strong {
                            out.strong.push(total);
                        }
                    }
                    if strong {
                        for f in (0..FIELDS).filter(|&f| fits[f]) {
                            out.strong_field[f] = true;
                        }
                    }
                }
            }
        }
        out
    }

    /// Every tree record states at least what is directly inside it in
    /// field `f`.
    fn fits(&self, inside: &[Option<usize>], f: usize) -> bool {
        let mut held = vec![0u64; self.recs.len()];
        for (x, container) in inside.iter().enumerate() {
            if let Some(t) = container {
                held[*t] += self.recs[x].usage[f];
            }
        }
        held.iter().zip(&self.recs).all(|(h, r)| *h <= r.usage[f])
    }

    /// Every record is inside some tree record of each Run whose tree
    /// records have it in scope and end no earlier.
    fn strong(&self, inside: &[Option<usize>], sessions: &[u8], times: &[i64]) -> bool {
        (0..self.recs.len()).all(|x| {
            (0..self.parents.len()).all(|run| {
                let due = (0..self.recs.len()).any(|t| {
                    self.recs[t].run == run && self.in_scope(x, t, sessions) && times[x] <= times[t]
                });
                if !due {
                    return true;
                }
                // Walk up the containers.
                let mut at = inside[x];
                while let Some(t) = at {
                    if self.recs[t].run == run {
                        return true;
                    }
                    at = inside[t];
                }
                false
            })
        })
    }

    fn report(&self) -> TaskSummary {
        let runs: Vec<String> = (0..self.parents.len())
            .map(|i| run(200 + i as u8))
            .collect();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        let head: Vec<EventEnvelope> = self
            .parents
            .iter()
            .enumerate()
            .map(|(i, parent)| match parent {
                None => started(&runs[i], "t"),
                Some(p) => started_under(&runs[i], Some(&runs[*p]), "t"),
            })
            .collect();
        db.ingest_events(&head).unwrap();
        for (i, r) in self.recs.iter().enumerate() {
            let end = r
                .end
                .map_or(String::new(), |t| format!(r#","ended_at_ms":{t}"#));
            let line = format!(
                r#"{{"event_id":"E{i}","message_id":"M{i}","model":"claude","uncached_input_tokens":{},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{},"includes_subagents":{},"is_cumulative":false{end}}}"#,
                r.usage[0], r.usage[1], r.tree
            );
            let anchor = r.session.map(|s| format!("s{s}"));
            let events = parse_claude_code_jsonl(
                &runs[r.run],
                "prod",
                anchor.as_deref(),
                true,
                &format!("{line}\n"),
            )
            .unwrap();
            db.ingest_events(&events).unwrap();
        }
        db.task_summary("t").unwrap()
    }
}

/// Every combination of one choice per slot.
fn product<T: Clone>(slots: &[Vec<T>]) -> Vec<Vec<T>> {
    let mut out: Vec<Vec<T>> = vec![Vec::new()];
    for slot in slots {
        out = out
            .into_iter()
            .flat_map(|prefix| {
                slot.iter().map(move |choice| {
                    let mut next = prefix.clone();
                    next.push(choice.clone());
                    next
                })
            })
            .collect();
    }
    out
}

fn min(totals: &[[u64; FIELDS]]) -> [u64; FIELDS] {
    std::array::from_fn(|f| totals.iter().map(|t| t[f]).min().unwrap_or(0))
}

/// What the oracle says of one field: the smallest total of every weakly
/// legal interpretation, and the total an exact value must have, if any:
/// the one every strongly legal interpretation shares, or, when the records
/// admit none but the field's own capacities do, the one every weakly legal
/// interpretation shares.
fn verdict(totals: &Totals, f: usize) -> (u64, Option<u64>) {
    let lower = min(&totals.weak)[f];
    let pool = if totals.strong.is_empty() {
        &totals.weak
    } else {
        &totals.strong
    };
    let mut values = pool.iter().map(|t| t[f]);
    let first = values.next();
    let unique = first
        .filter(|v| values.all(|w| w == *v))
        .filter(|_| !contradicted(totals, f));
    (lower, unique)
}

/// Whether field `f` itself contradicts the strong contract.
fn contradicted(totals: &Totals, f: usize) -> bool {
    totals.strong.is_empty() && !totals.strong_field[f]
}

/// How the report deviates from the oracle, if it does.
fn deviations(scenario: &Scenario) -> Vec<String> {
    let totals = scenario.totals();
    let report = scenario.report();
    let observed = [report.observed_input_tokens, report.observed_output_tokens];
    let exact = [report.input_tokens, report.output_tokens];
    let mut out = Vec::new();
    for f in 0..FIELDS {
        let (lower, unique) = verdict(&totals, f);
        let seen = observed[f].unwrap_or(0);
        if seen > lower {
            out.push(format!(
                "field {f}: observed {seen} above the smallest legal total {lower}"
            ));
        }
        if let Some(value) = exact[f] {
            if contradicted(&totals, f) {
                out.push(format!(
                    "field {f}: exact {value} though no interpretation meets the strong contract"
                ));
            } else if unique != Some(value) {
                out.push(format!("field {f}: exact {value}, legal totals {unique:?}"));
            }
        }
    }
    out
}

fn rec(run: usize, session: Option<u8>, tree: bool, usage: [u64; FIELDS], end: Option<i64>) -> Rec {
    Rec {
        run,
        session,
        tree,
        usage,
        end,
    }
}

#[test]
fn the_oracle_reproduces_the_cases_computed_by_hand() {
    let chain = vec![None, Some(0), Some(1)];
    // A root summary of 10 at 10 ms and a leaf request of 10 at 20 ms are
    // apart: at least 20. A middle summary of unknown time changes nothing.
    let apart = Scenario {
        parents: chain.clone(),
        recs: vec![
            rec(0, Some(0), true, [10, 0], Some(10)),
            rec(2, Some(1), false, [10, 0], Some(20)),
        ],
    };
    assert_eq!(verdict(&apart.totals(), 0).0, 20);
    let mut with_middle = apart.clone();
    with_middle.recs.push(rec(1, Some(1), true, [10, 0], None));
    assert_eq!(verdict(&with_middle.totals(), 0).0, 20);

    // Two disjoint summaries (6, 0) and (0, 6) cannot hold one indivisible
    // request of (6, 6): it adds beside them.
    let split = Scenario {
        parents: vec![None, Some(0)],
        recs: vec![
            rec(0, Some(0), true, [6, 0], Some(30)),
            rec(0, Some(0), true, [0, 6], Some(30)),
            rec(1, Some(0), false, [6, 6], Some(10)),
        ],
    };
    let totals = split.totals();
    assert!(totals.strong.is_empty());
    assert_eq!(min(&totals.weak), [12, 12]);
    assert_eq!(verdict(&totals, 0), (12, Some(12)));

    // An early request of 6/0 and a later summary of its session of 3/0:
    // the input contradicts the strong contract, the output never does.
    let early = Scenario {
        parents: vec![None],
        recs: vec![
            rec(0, Some(0), false, [6, 0], Some(10)),
            rec(0, Some(0), true, [3, 0], Some(20)),
        ],
    };
    let totals = early.totals();
    assert!(contradicted(&totals, 0));
    assert_eq!(verdict(&totals, 1), (0, Some(0)));

    // A summary of session A of 6 at 30 ms, a request of A of 3 at 10 ms and
    // an unnamed request of 6 at 20 ms: the summary may hold the unnamed
    // request and leave out A's, so the total may be 9.
    let weak = Scenario {
        parents: vec![None],
        recs: vec![
            rec(0, Some(0), true, [6, 0], Some(30)),
            rec(0, Some(0), false, [3, 0], Some(10)),
            rec(0, None, false, [6, 0], Some(20)),
        ],
    };
    assert_eq!(verdict(&weak.totals(), 0).0, 9);

    // Requests of 6 in sessions A and B, an unnamed summary of 3 at 30 ms
    // and an unnamed request of 3 at 20 ms: in one new session the summary
    // holds the request (15), in two they add up (18).
    let unnamed_pair = Scenario {
        parents: vec![None],
        recs: vec![
            rec(0, Some(0), false, [6, 0], Some(10)),
            rec(0, Some(1), false, [6, 0], Some(10)),
            rec(0, None, true, [3, 0], Some(30)),
            rec(0, None, false, [3, 0], Some(20)),
        ],
    };
    let totals = unnamed_pair.totals();
    let inputs: Vec<u64> = totals.strong.iter().map(|t| t[0]).collect();
    assert!(inputs.contains(&15) && inputs.contains(&18), "{inputs:?}");
    assert_eq!(verdict(&totals, 0), (15, None));

    // An unnamed tree record of 10 at 100 ms may include a request of 7 of
    // session S at 20 ms, not a child request of 3 at 200 ms: at least 13.
    let unnamed = Scenario {
        parents: vec![None, Some(0)],
        recs: vec![
            rec(0, None, true, [10, 0], Some(30)),
            rec(0, Some(0), false, [7, 0], Some(10)),
            rec(1, Some(0), false, [3, 0], Some(35)),
        ],
    };
    assert_eq!(verdict(&unnamed.totals(), 0).0, 13);

    // A summary of session A at 100 ms, a request of session B at 50 ms and
    // an unnamed request at 150 ms add up: 21.
    let sessions = Scenario {
        parents: vec![None],
        recs: vec![
            rec(0, Some(0), true, [10, 0], Some(20)),
            rec(0, Some(1), false, [8, 0], Some(10)),
            rec(0, None, false, [3, 0], Some(30)),
        ],
    };
    assert_eq!(verdict(&sessions.totals(), 0).0, 21);
}

/// A small random scenario.
fn generate(next: &mut impl FnMut(u64) -> u64) -> Scenario {
    let parents = match next(3) {
        0 => vec![None, Some(0)],
        1 => vec![None, Some(0), Some(1)],
        _ => vec![None, Some(0), Some(0)],
    };
    let count = 2 + next(3) as usize;
    let mut unknown = 0;
    let recs = (0..count)
        .map(|_| {
            let end = if unknown < 1 && next(5) == 0 {
                unknown += 1;
                None
            } else {
                Some(10 * (1 + next(3) as i64))
            };
            rec(
                next(parents.len() as u64) as usize,
                match next(3) {
                    0 => None,
                    s => Some(s as u8 - 1),
                },
                next(2) == 0,
                [next(4) * 3, next(3) * 2],
                end,
            )
        })
        .collect();
    Scenario { parents, recs }
}

/// Run by hand: compares the report with the oracle on random scenarios and
/// prints every deviation.
#[test]
#[ignore = "evaluation, run by hand"]
fn the_report_against_every_legal_interpretation() {
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let cases: usize = std::env::var("ENUMERATOR_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let (mut too_high, mut contradicted, mut wrong_exact, mut missed_exact, mut too_low) =
        (0, 0, 0, 0, 0);
    for case in 0..cases {
        let scenario = generate(&mut next);
        let found = deviations(&scenario);
        let totals = scenario.totals();
        let report = scenario.report();
        let exact = [report.input_tokens, report.output_tokens];
        let observed = [report.observed_input_tokens, report.observed_output_tokens];
        too_low += observed
            .iter()
            .enumerate()
            .filter(|(f, value)| value.unwrap_or(0) < verdict(&totals, *f).0)
            .count();
        missed_exact += exact
            .iter()
            .enumerate()
            .filter(|(f, value)| value.is_none() && verdict(&totals, *f).1.is_some())
            .count();
        if found.is_empty() {
            continue;
        }
        too_high += found.iter().filter(|d| d.contains("above")).count();
        contradicted += found
            .iter()
            .filter(|d| d.contains("strong contract"))
            .count();
        wrong_exact += found.iter().filter(|d| d.contains("legal totals")).count();
        eprintln!("case {case}: {found:?}\n  {scenario:?}");
    }
    eprintln!(
        "{cases} cases: {too_high} lower bounds above a legal total; {contradicted} exact values of contradicted fields; {wrong_exact} exact values not shared by every legal interpretation; {missed_exact} fields left unknown though every interpretation agrees; {too_low} lower bounds below what every interpretation proves"
    );
}
