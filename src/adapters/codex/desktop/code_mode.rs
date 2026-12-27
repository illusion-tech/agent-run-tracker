//! Codex 0.180.0 Code Mode inserts a standalone status header before the
//! script's output. Never search the user-controlled body for a status.
use super::{Call, Item, Position, ToolKey, ToolResult, ToolStatus, hosted::Results};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    #[serde(rename = "type")]
    kind: String,
    text: String,
}
#[derive(Deserialize)]
struct Wait {
    cell_id: String,
}

enum Header {
    Running(String),
    Done(ToolStatus),
}

fn decimal(s: &str, precision: usize) -> bool {
    s.split_once('.').is_some_and(|(whole, part)| {
        !whole.is_empty()
            && whole.bytes().all(|v| v.is_ascii_digit())
            && part.len() == precision
            && part.bytes().all(|v| v.is_ascii_digit())
    })
}

fn timing(s: &str) -> bool {
    let Some(t) = s.strip_prefix("Wall time ") else {
        return false;
    };
    if let Some(seconds) = t.strip_suffix(" seconds") {
        return decimal(seconds, 1);
    }
    let Some((total, detail)) = t.split_once(" seconds (code-mode ") else {
        return false;
    };
    let Some((host, overhead)) = detail.split_once(" seconds; overhead ") else {
        return false;
    };
    decimal(total, 3)
        && decimal(host, 3)
        && overhead
            .strip_suffix(" seconds)")
            .is_some_and(|v| decimal(v.strip_prefix('-').unwrap_or(v), 3))
}

fn cell(id: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.len() <= 20 && s.bytes().all(|v| v.is_ascii_digit());
    number(id)
        || id
            .strip_prefix('g')
            .and_then(|v| v.split_once(':'))
            .is_some_and(|(g, n)| number(g) && number(n))
}

fn header(output: &RawValue) -> Option<Header> {
    let raw = output.get();
    let text = if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).ok()?
    } else {
        let parts: Vec<&RawValue> = serde_json::from_str(raw).ok()?;
        let first: Text = serde_json::from_str(parts.first()?.get()).ok()?;
        if first.kind != "input_text" {
            return None;
        }
        first.text
    };
    let (status, wall) = text.strip_suffix("\nOutput:\n")?.split_once('\n')?;
    if !timing(wall) {
        return None;
    }
    match status {
        "Script completed" => Some(Header::Done(ToolStatus::Succeeded)),
        "Script failed" => Some(Header::Done(ToolStatus::Failed)),
        "Script terminated" => Some(Header::Done(ToolStatus::Cancelled)),
        _ => status
            .strip_prefix("Script running with cell ID ")
            .filter(|id| cell(id))
            .map(|id| Header::Running(id.to_owned())),
    }
}

enum Invocation {
    Exec,
    Wait(String),
}
#[derive(Default)]
pub(super) struct Cells {
    pub turn: u64,
    calls: HashMap<String, (u64, Invocation)>,
    outputs: HashMap<u64, (u64, Header)>,
}

impl Cells {
    pub fn observe(&mut self, ordinal: u64, item: &Item<'_>) {
        if self.turn == 0 {
            return;
        }
        let Some(call) = item
            .call_id
            .as_ref()
            .filter(|s| s.starts_with("call_") && s.len() > 5)
        else {
            return;
        };
        let Some(id) = item.id.as_deref() else { return };
        if item.namespace.is_some()
            || (matches!(item.kind.as_str(), "custom_tool_call" | "function_call")
                && item.status.as_deref() != Some("completed"))
        {
            return;
        }
        if item.kind.ends_with("_output") && !self.calls.contains_key(call) {
            return;
        }
        let kind = match (item.kind.as_str(), item.name.as_deref()) {
            ("custom_tool_call", Some("exec")) if id.starts_with("ctc_") => Invocation::Exec,
            ("function_call", Some("wait")) if id.starts_with("fc_") => {
                let Some(arg) = item
                    .arguments
                    .and_then(|a| serde_json::from_str::<String>(a.get()).ok())
                    .and_then(|s| serde_json::from_str::<Wait>(&s).ok())
                    .filter(|w| cell(&w.cell_id))
                else {
                    return;
                };
                Invocation::Wait(arg.cell_id)
            }
            ("custom_tool_call_output", _) if id.starts_with("ctco_") => {
                return self.output(ordinal, item);
            }
            ("function_call_output", _) if id.starts_with("fco_") => {
                return self.output(ordinal, item);
            }
            _ => return,
        };
        self.calls.insert(call.clone(), (self.turn, kind));
    }

    fn output(&mut self, ordinal: u64, item: &Item<'_>) {
        if let Some(h) = item.output.and_then(header) {
            self.outputs.insert(ordinal, (self.turn, h));
        }
    }

    pub fn settle(
        &self,
        calls: &BTreeMap<ToolKey, Call>,
        results: &mut [ToolResult],
        observed: &mut Results,
    ) -> Result<(), String> {
        let mut owners = HashMap::new();
        let mut terminals = vec![];
        for r in results {
            let Some((turn, invocation)) = self.calls.get(&r.call_id) else {
                continue;
            };
            let Some((out_turn, h)) = self.outputs.get(&r.at.ordinal) else {
                continue;
            };
            let Some(call) = calls.get(&ToolKey::Call(r.call_id.clone())) else {
                continue;
            };
            if turn != out_turn || r.at.ordinal <= call.at.ordinal {
                continue;
            }
            match h {
                Header::Running(cell) => {
                    if r.status != ToolStatus::Unknown {
                        return Err("Codex Code Mode 工具结果状态冲突".into());
                    }
                    match invocation {
                        Invocation::Exec => {
                            let owner = (*turn, cell);
                            if owners.insert(owner, (call, r.at.ordinal)).is_some() {
                                return Err("Codex Code Mode 执行标识冲突".into());
                            }
                            r.pending = true;
                        }
                        Invocation::Wait(target) if target == cell => {
                            // The wait returned, with no terminal for its cell.
                            observed.poll(call);
                            r.poll = true;
                        }
                        _ => return Err("Codex Code Mode 等待标识冲突".into()),
                    }
                }
                Header::Done(status) => {
                    if r.pending || (r.status != ToolStatus::Unknown && r.status != *status) {
                        return Err("Codex Code Mode 工具结果状态冲突".into());
                    }
                    r.status = *status;
                    if let Invocation::Wait(cell) = invocation {
                        terminals.push(((*turn, cell), call.at.ordinal, r.at, *status));
                    }
                }
            }
        }
        for (cell, start, end, status) in terminals {
            if let Some(&(owner, yielded)) = owners.get(&cell)
                && yielded < start
            {
                // A later wait proves the result, not when the script finished.
                observed.add(owner, Position { ms: None, ..end }, status, false);
            }
        }
        Ok(())
    }
}
