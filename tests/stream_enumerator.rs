//! A generative check of Claude Code stream summaries against the usage
//! that produced them, without any code of `coverage.rs`.
//!
//! A scenario builds the usage of up to three Runs in a chain or a fork,
//! each one session: turns of top-level messages, which the turn's `result`
//! counts, and subagent messages, which it does not. Every `result` states
//! its turn and, mostly, an API duration. The full log of each Run is the
//! truth. What the report sees is a few copies of each log: the full log,
//! a prefix, a subsequence that drops lines, or a log whose results lose
//! their UUIDs (only where lines keep their positions, since a result
//! without a UUID is located by its line). The copies are imported in a
//! random order.
//!
//! The usage is one legal interpretation of every set of copies, so:
//!
//! - an observed token field never exceeds the true total;
//! - an exact token field equals the true total;
//! - the observed API duration never exceeds the sum over sessions of the
//!   largest duration each states, which holds whether a session's
//!   durations are increments or running totals, and an exact one equals
//!   it;
//! - importing each full log once, with no subagent messages, gives exact
//!   tokens: the ambiguity rules never cost precision a single copy has.
//!
//! `STREAM_ENUMERATOR_CASES` sets the number of scenarios (300 by default).
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use support::{run, started_under};

/// Uncached input, cache reads, cache writes, output.
type Usage = [u64; 4];

#[derive(Clone, Debug)]
struct Message {
    id: String,
    usage: Usage,
    subagent: bool,
}

#[derive(Clone, Debug)]
struct Turn {
    messages: Vec<Message>,
    uuid: String,
    second: u32,
    api: Option<u64>,
}

#[derive(Clone, Debug)]
struct Log {
    session: String,
    turns: Vec<Turn>,
}

/// One line of a log, and the result UUID it carries, if it is a result.
#[derive(Clone, Debug)]
struct Line {
    message: Option<Message>,
    result: Option<(Turn, Usage)>,
}

#[derive(Clone, Debug)]
enum Copy {
    Full,
    Prefix(usize),
    /// Keep each line whose bit is set.
    Subsequence(Vec<bool>),
    /// Full or prefix, with the UUIDs of the results whose bit is set
    /// removed.
    Unnamed(usize, Vec<bool>),
}

#[derive(Clone, Debug)]
struct Scenario {
    parents: Vec<Option<usize>>,
    logs: Vec<Log>,
    /// Which copy of which Run, in import order.
    imports: Vec<(usize, Copy)>,
    /// Every line of every log is in some copy. Otherwise the report cannot
    /// know the lines no copy holds, and only lower bounds are checked.
    complete: bool,
}

fn sum(usage: &[Usage]) -> Usage {
    usage.iter().fold([0; 4], |mut acc, u| {
        for i in 0..4 {
            acc[i] += u[i];
        }
        acc
    })
}

fn usage_json(u: &Usage) -> String {
    format!(
        r#""input_tokens":{},"cache_read_input_tokens":{},"cache_creation_input_tokens":{},"output_tokens":{}"#,
        u[0], u[1], u[2], u[3]
    )
}

impl Log {
    fn lines(&self) -> Vec<Line> {
        let mut lines = Vec::new();
        for turn in &self.turns {
            for message in &turn.messages {
                lines.push(Line {
                    message: Some(message.clone()),
                    result: None,
                });
            }
            let counted: Vec<Usage> = turn
                .messages
                .iter()
                .filter(|m| !m.subagent)
                .map(|m| m.usage)
                .collect();
            lines.push(Line {
                message: None,
                result: Some((turn.clone(), sum(&counted))),
            });
        }
        lines
    }

    fn render(&self, line: &Line, named: bool) -> String {
        let session = &self.session;
        if let Some(m) = &line.message {
            let parent = if m.subagent {
                r#","parent_tool_use_id":"toolu_1""#
            } else {
                ""
            };
            return format!(
                r#"{{"type":"assistant","uuid":"U{id}","session_id":"{session}"{parent},"message":{{"id":"{id}","model":"claude","usage":{{{usage}}}}}}}"#,
                id = m.id,
                usage = usage_json(&m.usage),
            );
        }
        let (turn, usage) = line
            .result
            .as_ref()
            .expect("a line is a message or a result");
        let uuid = if named {
            format!(r#""uuid":"{}","#, turn.uuid)
        } else {
            String::new()
        };
        let api = turn
            .api
            .map(|ms| format!(r#","duration_api_ms":{ms}"#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"result",{uuid}"session_id":"{session}","written_at":"2026-12-03T12:{:02}:{:02}.000Z","usage":{{{}}}{api}}}"#,
            turn.second / 60,
            turn.second % 60,
            usage_json(usage),
        )
    }

    fn copy(&self, copy: &Copy) -> String {
        let lines = self.lines();
        let mut out = String::new();
        let mut push = |text: String| {
            out.push_str(&text);
            out.push('\n');
        };
        match copy {
            Copy::Full => lines.iter().for_each(|l| push(self.render(l, true))),
            Copy::Prefix(n) => lines[..*n].iter().for_each(|l| push(self.render(l, true))),
            Copy::Subsequence(keep) => lines
                .iter()
                .zip(keep)
                .filter(|(_, keep)| **keep)
                .for_each(|(l, _)| push(self.render(l, true))),
            Copy::Unnamed(n, strip) => {
                let mut result = 0;
                for l in &lines[..*n] {
                    let named = if l.result.is_some() {
                        result += 1;
                        !strip[result - 1]
                    } else {
                        true
                    };
                    push(self.render(l, named));
                }
            }
        }
        out
    }
}

impl Scenario {
    fn truth(&self) -> (u64, u64) {
        let all: Vec<Usage> = self
            .logs
            .iter()
            .flat_map(|log| log.turns.iter())
            .flat_map(|turn| turn.messages.iter().map(|m| m.usage))
            .collect();
        let total = sum(&all);
        (total[0] + total[1] + total[2], total[3])
    }

    /// The sum over sessions of the largest API duration each states.
    fn api_floor(&self) -> Option<u64> {
        let mut any = false;
        let mut total = 0;
        for log in &self.logs {
            let largest = log.turns.iter().filter_map(|t| t.api).max();
            any |= largest.is_some();
            total += largest.unwrap_or(0);
        }
        any.then_some(total)
    }

    fn report(&self, imports: &[(usize, Copy)]) -> TaskSummary {
        let runs: Vec<String> = (0..self.logs.len()).map(|i| run(120 + i as u8)).collect();
        let head: Vec<EventEnvelope> = self
            .parents
            .iter()
            .enumerate()
            .map(|(i, parent)| started_under(&runs[i], parent.map(|p| runs[p].as_str()), "t"))
            .collect();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&head).unwrap();
        for (run_index, copy) in imports {
            let text = self.logs[*run_index].copy(copy);
            if text.is_empty() {
                continue;
            }
            let events: Vec<EventEnvelope> =
                parse_claude_code_jsonl(&runs[*run_index], "prod", None, true, &text)
                    .unwrap()
                    .into_iter()
                    .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
                    .collect();
            db.ingest_events(&events).unwrap();
        }
        db.task_summary("t").unwrap()
    }
}

fn deviations(scenario: &Scenario) -> Vec<String> {
    let mut found = Vec::new();
    let (input, output) = scenario.truth();
    let s = scenario.report(&scenario.imports);
    for (name, observed, exact, truth) in [
        ("input", s.observed_input_tokens, s.input_tokens, input),
        ("output", s.observed_output_tokens, s.output_tokens, output),
    ] {
        if observed.is_some_and(|o| o > truth) {
            found.push(format!("{name}: observed {observed:?} above {truth}"));
        }
        if scenario.complete && exact.is_some_and(|e| e != truth) {
            found.push(format!("{name}: exact {exact:?} is not {truth}"));
        }
    }
    if let Some(floor) = scenario.api_floor() {
        if s.observed_run_api_duration_ms.is_some_and(|o| o > floor) {
            found.push(format!(
                "api: observed {:?} above {floor}",
                s.observed_run_api_duration_ms
            ));
        }
        if scenario.complete && s.run_api_duration_ms.is_some_and(|e| e != floor) {
            found.push(format!(
                "api: exact {:?} is not {floor}",
                s.run_api_duration_ms
            ));
        }
    }
    let plain = scenario.logs.iter().all(|log| {
        log.turns
            .iter()
            .all(|t| t.messages.iter().all(|m| !m.subagent))
    });
    if plain {
        let once: Vec<(usize, Copy)> = (0..scenario.logs.len()).map(|i| (i, Copy::Full)).collect();
        let s = scenario.report(&once);
        if (s.input_tokens, s.output_tokens) != (Some(input), Some(output)) {
            found.push(format!(
                "full logs: exact {:?} is not {:?}",
                (s.input_tokens, s.output_tokens),
                (input, output)
            ));
        }
    }
    found
}

fn generate(next: &mut impl FnMut(u64) -> u64) -> Scenario {
    let runs = 1 + next(3) as usize;
    let parents: Vec<Option<usize>> = (0..runs)
        .map(|i| (i > 0 && next(2) == 0).then(|| next(i as u64) as usize))
        .collect();
    let mut second = 1;
    let logs: Vec<Log> = (0..runs)
        .map(|r| {
            let turns = (0..1 + next(3))
                .map(|t| {
                    let messages = (0..1 + next(3))
                        .map(|m| Message {
                            id: format!("m{r}_{t}_{m}"),
                            usage: [next(6), next(3), next(3), next(5)],
                            subagent: next(5) == 0,
                        })
                        .collect();
                    second += 1 + next(2) as u32;
                    Turn {
                        messages,
                        uuid: format!("R{r}_{t}"),
                        second,
                        api: (next(5) > 0).then(|| next(20)),
                    }
                })
                .collect();
            Log {
                session: format!("S{r}"),
                turns,
            }
        })
        .collect();
    let mut imports = Vec::new();
    let complete = next(4) > 0;
    for (r, log) in logs.iter().enumerate() {
        let len = log.lines().len();
        let results = log.turns.len();
        if complete {
            let strip = (0..results).map(|_| next(2) == 0).collect();
            imports.push((r, Copy::Unnamed(len, strip)));
        }
        for _ in 0..1 + next(3) {
            let copy = match next(4) {
                0 => Copy::Full,
                1 => Copy::Prefix(1 + next(len as u64) as usize),
                2 => Copy::Subsequence((0..len).map(|_| next(3) > 0).collect()),
                _ => {
                    let n = if next(2) == 0 {
                        len
                    } else {
                        1 + next(len as u64) as usize
                    };
                    Copy::Unnamed(n, (0..results).map(|_| next(2) == 0).collect())
                }
            };
            imports.push((r, copy));
        }
    }
    // A random import order.
    for i in (1..imports.len()).rev() {
        let j = next(i as u64 + 1) as usize;
        imports.swap(i, j);
    }
    Scenario {
        parents,
        logs,
        imports,
        complete,
    }
}

#[test]
fn replayed_copies_never_overstate_what_their_logs_used() {
    let cases: usize = std::env::var("STREAM_ENUMERATOR_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n.max(1)
    };
    let mut failures = Vec::new();
    for case in 0..cases {
        let scenario = generate(&mut next);
        let found = deviations(&scenario);
        if !found.is_empty() {
            failures.push(format!("case {case}: {found:?}\n{scenario:#?}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {cases} cases deviate; first:\n{}",
        failures.len(),
        failures[0]
    );
}
