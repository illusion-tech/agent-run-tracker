//! Black-box discovery and handoff. No config, data repository or live sessions.
use super::{art_bin, temp_dir};
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const ID: &str = "private-session-84";
const SECRET: &str = "no-private-body";
const MCODE: &str = include_str!("../fixtures/mcode-session/messages.jsonl");
const CODEX: &str = r#"{"type":"session_meta","payload":{"id":"private-session-84","cli_version":"0.151.2"}}
{"type":"turn_context","payload":{"model":"gpt-5.4"}}
{"type":"token_usage_record","payload":{"response_id":"r1","usage":{"input_tokens":10,"output_tokens":2}}}
"#;
const CLAUDE: &str = r#"{"type":"user","sessionId":"private-session-84","uuid":"u","parentUuid":null,"timestamp":"2026-12-08T10:00:00Z","message":{"content":"no-private-body"}}
{"type":"assistant","sessionId":"private-session-84","uuid":"a","parentUuid":"u","timestamp":"2026-12-08T10:00:01Z","version":"2.1.335","message":{"id":"msg1","model":"claude","stop_reason":"end_turn","content":[],"usage":{"input_tokens":7,"output_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0}}}
{"type":"user","sessionId":"private-session-84","uuid":"u2","parentUuid":"a","timestamp":"2026-12-08T10:00:02Z","message":{"content":"next"}}
"#;

#[derive(Clone, Copy)]
struct Source {
    harness: &'static str,
    source: &'static str,
    adapter: &'static str,
    relative: &'static str,
    content: &'static str,
    bounds: [&'static str; 4],
}
const MM: Source = Source {
    harness: "minimax/minimax-code/desktop",
    source: "minimax_code_session_jsonl",
    adapter: "mcode",
    relative: "2026/01/03/22-session_%2Fdemo/messages.jsonl",
    content: MCODE,
    bounds: ["--since-ms", "1767225601000", "--until-ms", "1767225621000"],
};
const CX: Source = Source {
    harness: "openai/codex/desktop",
    source: "codex_desktop_jsonl",
    adapter: "codex",
    relative: "2026/01/04/rollout-private.jsonl",
    content: CODEX,
    bounds: ["--from-ordinal", "2", "--to-ordinal", "2"],
};
const CC: Source = Source {
    harness: "anthropic/claude-code/desktop",
    source: "claude_code_transcript",
    adapter: "claude-code",
    relative: "-workspace-%2Fa/main.jsonl",
    content: CLAUDE,
    bounds: ["--since-ms", "1796724000000", "--until-ms", "1796724001000"],
};

struct Lab {
    root: PathBuf,
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
impl Lab {
    fn new() -> Self {
        let root = temp_dir("private-locate-84");
        #[cfg(unix)]
        let root = fs::canonicalize(root).unwrap();
        Self { root }
    }
    fn write(&self, s: Source, relative: &str, id: &str) -> PathBuf {
        let file = self.root.join(relative);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        if s.source == MM.source {
            fs::write(
                file.with_file_name("manifest.json"),
                json!({"sessionId":id,"paths":{"messages":"../../outside"}}).to_string(),
            )
            .unwrap();
        }
        fs::write(&file, s.content.replace(ID, id)).unwrap();
        file
    }
    fn call(&self, args: &[&str], input: Option<&Value>, code: i32) -> Value {
        let mut child = Command::new(art_bin())
            .current_dir(&self.root)
            .env("ART_CONFIG", &self.root)
            .args(["--json", "ingest"])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        if let Some(v) = input {
            serde_json::to_writer(child.stdin.take().unwrap(), v).unwrap();
        }
        let out = child.wait_with_output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let bytes = if code == 0 {
            assert!(out.stderr.is_empty());
            out.stdout
        } else {
            assert!(out.stdout.is_empty());
            out.stderr
        };
        let text = String::from_utf8(bytes).unwrap();
        assert!(!text.contains(ID) && !text.contains(SECRET), "{text}");
        if code != 0 || !args.contains(&"--local") {
            assert!(
                !text.contains("private-locate-84") && !text.contains("rollout-private"),
                "{text}"
            );
        }
        serde_json::from_str(&text).unwrap()
    }
    fn locate(&self, s: Source, local: bool, code: i32) -> Value {
        let mut args = vec![
            "locate",
            "--harness",
            s.harness,
            "--source",
            s.source,
            "--sessions-root",
            self.root.to_str().unwrap(),
            "--source-anchor",
            ID,
        ];
        if local {
            args.push("--local");
        }
        self.call(&args, None, code)
    }
    fn inspect(&self, s: Source, selection: &Value, code: i32) -> Value {
        let mut args = vec![
            "inspect",
            s.adapter,
            "--located-stdin",
            "--harness",
            s.harness,
            "--source-anchor",
            ID,
            "--sessions-root",
            self.root.to_str().unwrap(),
        ];
        args.extend(s.bounds);
        self.call(&args, Some(selection), code)
    }
    fn manual(&self, s: Source, path: &Path, code: i32) -> Value {
        let mut args = vec![
            "inspect",
            s.adapter,
            "--file",
            path.to_str().unwrap(),
            "--source-anchor",
            ID,
        ];
        args.extend(s.bounds);
        self.call(&args, None, code)
    }
}

#[test]
fn all_three_surfaces_match_manual_previews_even_when_a_different_session_is_newest() {
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        let path = lab.write(s, s.relative, ID);
        let other = lab.write(
            s,
            &s.relative.replace("2026", "2025").replace("%2Fa", "%2Fb"),
            "another-session",
        );
        if s.adapter == MM.adapter {
            fs::write(&other, b"unreadable as JSON").unwrap();
        }
        let public = lab.locate(s, false, 0);
        assert_eq!(public["status"], "unique");
        assert!(public.get("local").is_none());
        let hit = lab.locate(s, true, 0);
        assert_eq!(Path::new(hit["local"]["file"].as_str().unwrap()), path);
        assert_eq!(hit["match_count"], 1);
        let located = lab.inspect(s, &hit, 0);
        let manual = lab.manual(s, &path, 0);
        assert_eq!(located, manual);
        assert_eq!(located["identity"]["source"], s.source);
        assert!(
            located["requests"].as_u64().unwrap() > 0,
            "{}: {located}",
            s.source
        );
        assert_eq!(fs::read_to_string(path).unwrap(), s.content);
        assert!(!lab.root.join(".art").exists());
    }
}

#[test]
fn multiple_copies_never_win_by_date_or_path_and_invalidate_prior_selection() {
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        assert_eq!(lab.locate(s, true, 0)["status"], "not_found");
        lab.write(s, s.relative, ID);
        let hit = lab.locate(s, true, 0);
        lab.write(
            s,
            &s.relative.replace("2026", "2025").replace("%2Fa", "%2Fb"),
            ID,
        );
        let result = lab.locate(s, true, 0);
        assert_eq!(result["status"], "ambiguous");
        assert_eq!(result["match_count"], 2);
        assert!(result.get("local").is_none());
        assert_eq!(lab.inspect(s, &hit, 2)["status"], "stale_selection");
    }
}

#[test]
fn changed_prefix_replaced_object_and_tampered_path_invalidate_the_private_result() {
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        let path = lab.write(s, s.relative, ID);
        let hit = lab.locate(s, true, 0);
        let different_root = Lab::new();
        different_root.write(s, s.relative, ID);
        assert_eq!(
            different_root.inspect(s, &hit, 2)["status"],
            "stale_selection"
        );
        let mut bad = hit.clone();
        bad["local"]["file"] = json!("../../forged.jsonl");
        assert_eq!(lab.inspect(s, &bad, 2)["status"], "stale_selection");
        fs::write(&path, format!(" {}", s.content)).unwrap();
        assert_eq!(lab.inspect(s, &hit, 2)["status"], "stale_selection");
        fs::rename(&path, path.with_extension("saved")).unwrap();
        fs::write(&path, s.content).unwrap();
        assert_eq!(lab.inspect(s, &hit, 2)["status"], "stale_selection");
    }
}

#[test]
fn minimax_requires_a_real_sibling_manifest_and_rechecks_its_identity() {
    let lab = Lab::new();
    let path = lab.write(MM, MM.relative, ID);
    let hit = lab.locate(MM, true, 0);
    let manifest = path.with_file_name("manifest.json");
    fs::write(&manifest, r#"{"sessionId":"changed"}"#).unwrap();
    assert_eq!(lab.inspect(MM, &hit, 2)["status"], "stale_selection");
    assert_eq!(lab.locate(MM, true, 0)["status"], "not_found");
    fs::write(&manifest, "not JSON no-private-body").unwrap();
    assert_eq!(lab.locate(MM, true, 2)["status"], "invalid_manifest");
    fs::remove_file(manifest).unwrap();
    assert_eq!(lab.locate(MM, true, 2)["status"], "missing_manifest");
    // Explicit selection still works for an authorized standalone export.
    assert_eq!(
        lab.call(
            &[
                "inspect",
                "mcode",
                "--file",
                path.to_str().unwrap(),
                "--source-anchor",
                ID
            ],
            None,
            0
        )["ok"],
        true
    );
}

#[test]
fn codex_modern_lookup_uses_the_metadata_thread_within_a_shared_session() {
    let lab = Lab::new();
    let path = lab.write(CX, CX.relative, ID);
    let lines = |thread: &str, root: &str| {
        let meta = json!({"type":"session_meta","payload":{"id":thread,"session_id":root}});
        let response = json!({"type":"token_usage_record","payload":{"session_id":root,"thread_id":thread,"response_id":"r","usage":{"input_tokens":2,"output_tokens":1}}});
        format!("{meta}\n{response}\n")
    };
    fs::write(&path, lines(ID, "other-root")).unwrap();
    assert_eq!(lab.locate(CX, false, 0)["status"], "unique");
    fs::write(&path, lines("sibling", ID)).unwrap();
    assert_eq!(lab.locate(CX, false, 0)["status"], "not_found");
}

#[test]
fn codex_accepts_response_identity_or_late_metadata_but_never_a_thread_id() {
    let lab = Lab::new();
    let path = lab.write(CX, CX.relative, ID);
    let response = json!({"type":"token_usage_record","payload":{"session_id":ID,"response_id":"r","thread_id":"other","usage":{"input_tokens":1,"output_tokens":1}}});
    fs::write(&path, format!("{response}\n")).unwrap();
    assert_eq!(lab.locate(CX, false, 0)["status"], "unique");
    let late = json!({"type":"session_meta","payload":{"id":ID}});
    let thread = json!({"type":"thread.started","thread_id":ID});
    fs::write(&path, format!("{late}\n{thread}\n")).unwrap();
    assert_eq!(lab.locate(CX, true, 2)["status"], "invalid_log");
    fs::write(&path, format!("{response}\n{late}\n")).unwrap();
    assert_eq!(lab.locate(CX, false, 0)["status"], "unique");
    fs::write(
        &path,
        format!(
            "{response}\n{}\n",
            late.to_string().replace(ID, "different")
        ),
    )
    .unwrap();
    assert_eq!(lab.locate(CX, true, 2)["status"], "identity_conflict");
    for line in [
        json!({"type":"token_usage_record","payload":{"thread_id":ID}}),
        json!({"type":"thread.started","thread_id":ID}),
    ] {
        fs::write(&path, line.to_string()).unwrap();
        assert_eq!(lab.locate(CX, true, 2)["status"], "insufficient_evidence");
    }
}

#[test]
fn codex_tool_range_survives_appended_usage_ambiguity_outside_the_selection() {
    let lab = Lab::new();
    let tools = Source {
        content: r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private-session-84"}}
{"ordinal":1,"type":"response_item","payload":{"type":"function_call","call_id":"x","name":"lookup"}}
{"ordinal":2,"type":"response_item","payload":{"type":"function_call_output","call_id":"x","success":true}}
"#,
        bounds: ["--from-ordinal", "1", "--to-ordinal", "2"],
        ..CX
    };
    let path = lab.write(tools, tools.relative, ID);
    let original = lab.locate(tools, true, 0);
    let before = lab.inspect(tools, &original, 0);
    assert_eq!(before["tools"], 1);
    assert_eq!(before["requests"], 0);

    fs::OpenOptions::new().append(true).open(&path).unwrap().write_all(
        br#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":4,"type":"token_usage_record","payload":{"session_id":"private-session-84","response_id":"r","usage":{"input_tokens":12,"output_tokens":3}}}
"#
    ).unwrap();
    let manual = lab.manual(tools, &path, 0);
    assert_eq!(manual["tools"], 1);
    assert_eq!(manual["events"], 1);
    assert_eq!(manual["range"], before["range"]);
    let fresh = lab.locate(tools, true, 0);
    assert_eq!(fresh["status"], "unique");
    for selection in [&original, &fresh] {
        assert_eq!(lab.inspect(tools, selection, 0), manual);
    }
    // Selecting the disputed response still requires the regular usage checks.
    let response = Source {
        bounds: ["--from-ordinal", "4", "--to-ordinal", "4"],
        ..tools
    };
    assert!(
        lab.manual(response, &path, 2)["error"]
            .as_str()
            .unwrap()
            .contains("ambiguous_usage_overlap")
    );
    assert_eq!(lab.inspect(response, &fresh, 2)["status"], "invalid_log");
}

#[test]
fn completed_tail_and_append_are_allowed_with_fixed_bounds() {
    let lab = Lab::new();
    let path = lab.write(CX, CX.relative, ID);
    let append = |s: &str| {
        fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(s.as_bytes())
            .unwrap()
    };
    append(r#"{"type":"turn_con"#);
    let hit = lab.locate(CX, true, 0);
    assert_eq!(lab.inspect(CX, &hit, 0)["incomplete_tail"], true);
    append("text\",\"payload\":{\"model\":\"gpt-5.4\"}}\n");
    let after = lab.inspect(CX, &hit, 0);
    assert_eq!(after["incomplete_tail"], false);
    assert_eq!(after["requests"], 1);
    assert_eq!(after["range"]["last_ordinal"], 2);
    append("{\"type\":\"session_meta\",\"payload\":{\"id\":\"new-session\"}}\n");
    assert_eq!(lab.inspect(CX, &hit, 2)["status"], "stale_selection");
}

#[test]
fn claude_requires_primary_evidence_and_never_selects_inherited_ids() {
    let lab = Lab::new();
    let path = lab.write(CC, CC.relative, ID);
    lab.write(CC, "-workspace-%2Fa/main/subagents/agent-12.jsonl", ID);
    assert_eq!(lab.locate(CC, true, 0)["match_count"], 1);
    fs::write(&path, format!("{}{}", CLAUDE, CLAUDE.replace(ID, "fork"))).unwrap();
    assert_eq!(lab.locate(CC, true, 2)["status"], "mixed_session_ids");
    for text in [
        CLAUDE.replace("\"uuid\":", "\"isSidechain\":true,\"uuid\":"),
        r#"{"type":"file-history-snapshot"}"#.to_owned(),
        "{\"type\":\"api-request\",\"sessionId\":\"private-session-84\"}".to_owned(),
    ] {
        fs::write(&path, text).unwrap();
        assert_eq!(lab.locate(CC, true, 2)["status"], "insufficient_evidence");
    }
}

#[test]
fn claude_continuation_checks_engine_but_defers_inherited_usage_to_the_range() {
    let lab = Lab::new();
    let path = lab.write(CC, CC.relative, ID);
    // Rewritten history with the same native ID. A contradictory inherited
    // usage must stay outside the new Run, as in a bounded --file preview.
    let inherited = CLAUDE
        .replace("2026-12-08", "2026-12-07")
        .replace("msg1", "inherited")
        .replace(
            "\"output_tokens\":5",
            "\"output_tokens\":5,\"output_tokens_details\":{\"thinking_tokens\":10}",
        );
    fs::write(&path, format!("{inherited}{CLAUDE}")).unwrap();
    let hit = lab.locate(CC, true, 0);
    assert_eq!(lab.inspect(CC, &hit, 0)["requests"], 1);
    let include_history = Source {
        bounds: ["--since-ms", "0", "--until-ms", "1796724001000"],
        ..CC
    };
    assert_eq!(
        lab.inspect(include_history, &hit, 2)["status"],
        "invalid_log"
    );
    fs::write(&path, CLAUDE.replace("2.1.335", "1.0.0")).unwrap();
    assert_eq!(lab.locate(CC, true, 2)["status"], "invalid_log");
}

#[test]
fn minimax_does_not_open_messages_until_manifest_is_unique() {
    let lab = Lab::new();
    let file = lab.write(MM, MM.relative, ID);
    fs::remove_file(&file).unwrap();
    assert_eq!(lab.locate(MM, true, 1)["status"], "missing_log");
    lab.write(MM, &MM.relative.replace("2026", "2025"), ID);
    assert_eq!(lab.locate(MM, true, 0)["status"], "ambiguous");
}

#[test]
fn read_only_files_support_bounded_handoffs_and_reject_truncation() {
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        let file = lab.write(s, s.relative, ID);
        let saved = file.metadata().unwrap().permissions();
        let mut ro = saved.clone();
        ro.set_readonly(true);
        fs::set_permissions(&file, ro).unwrap();
        let hit = lab.locate(s, true, 0);
        let before = lab.inspect(s, &hit, 0);
        fs::set_permissions(&file, saved).unwrap();
        let appended = match s.adapter {
            "mcode" => {
                r#"{"message_id":"later","message":{"role":"user","timestamp":1780000000000}}"#
            }
            "codex" => r#"{"type":"turn_context","payload":{"model":"later"}}"#,
            _ => {
                r#"{"type":"progress","sessionId":"private-session-84","timestamp":"2026-12-08T10:00:05Z"}"#
            }
        };
        fs::write(&file, format!("{}\n{appended}\n", s.content)).unwrap();
        let after = lab.inspect(s, &hit, 0);
        assert_eq!(after["requests"], before["requests"]);
        assert_eq!(after["range"], before["range"]);
        fs::write(&file, s.content.lines().next().unwrap()).unwrap();
        assert_eq!(lab.inspect(s, &hit, 2)["status"], "stale_selection");
    }
}

#[test]
fn discovery_is_per_surface_and_unsupported_formats_do_not_touch_the_root() {
    let lab = Lab::new();
    for s in [
        MM,
        CX,
        CC,
        Source {
            harness: "anthropic/claude-code/cli",
            ..CC
        },
        Source {
            source: "claude_code_otlp",
            ..CC
        },
        Source {
            source: "codex_cli_jsonl",
            harness: "openai/codex/cli",
            ..CX
        },
    ] {
        let caps = lab.call(&["capabilities", "--harness", s.harness], None, 0);
        let entry = caps["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|v| v["source"] == s.source)
            .unwrap();
        let supported = [MM, CX, CC]
            .iter()
            .any(|v| s.harness == v.harness && s.source == v.source);
        assert_eq!(entry["locate"]["supported"], supported);
        if !supported {
            let out = lab.call(
                &[
                    "locate",
                    "--harness",
                    s.harness,
                    "--source",
                    s.source,
                    "--sessions-root",
                    "nonexistent",
                    "--source-anchor",
                    ID,
                    "--local",
                ],
                None,
                0,
            );
            assert_eq!(out["status"], "unsupported_source");
            assert!(out.get("local").is_none());
        }
    }
    assert_eq!(
        lab.locate(
            Source {
                harness: CX.harness,
                ..MM
            },
            true,
            2
        )["status"],
        "invalid_source"
    );
    assert_eq!(
        lab.locate(
            Source {
                source: SECRET,
                ..CX
            },
            true,
            2
        )["status"],
        "invalid_source"
    );
    let outside = lab.root.join("..").join("private-locate-84");
    assert_eq!(
        lab.call(
            &[
                "locate",
                "--harness",
                CX.harness,
                "--source",
                CX.source,
                "--sessions-root",
                outside.to_str().unwrap(),
                "--source-anchor",
                ID
            ],
            None,
            2
        )["status"],
        "unsafe_path"
    );
    assert_eq!(fs::read_dir(&lab.root).unwrap().count(), 0);
}

#[test]
fn malformed_inputs_and_cli_errors_are_redacted() {
    let lab = Lab::new();
    let path = lab.write(CX, CX.relative, ID);
    fs::write(&path, "no-private-body\n").unwrap();
    assert_eq!(lab.locate(CX, true, 2)["status"], "invalid_log");
    assert_eq!(
        lab.call(&["locate", "--source-anchor", ID, SECRET], None, 2)["status"],
        "invalid_arguments"
    );
    let mut invalid = json!({"local":{"file":SECRET}});
    assert_eq!(lab.inspect(CX, &invalid, 2)["status"], "invalid_arguments");
    fs::write(&path, CODEX).unwrap();
    invalid = lab.locate(CX, false, 0);
    assert_eq!(lab.inspect(CX, &invalid, 2)["status"], "invalid_arguments");
    let hit = lab.locate(CX, true, 0);
    assert_eq!(lab.inspect(CC, &hit, 2)["status"], "invalid_source");
    for extra in [["--run", ID], ["--file", SECRET]] {
        let mut args = vec![
            "inspect",
            "codex",
            "--located-stdin",
            "--harness",
            CX.harness,
            "--sessions-root",
            lab.root.to_str().unwrap(),
            "--source-anchor",
            ID,
        ];
        args.extend(extra);
        assert_eq!(lab.call(&args, None, 2)["status"], "invalid_arguments");
    }
}

#[test]
fn plain_output_and_invalid_options_do_not_echo_private_data() {
    let lab = Lab::new();
    lab.write(CC, CC.relative, ID);
    for (extra, code) in [(&[][..], 0), (&["--unknown", SECRET][..], 2)] {
        let out = Command::new(art_bin())
            .current_dir(&lab.root)
            .args([
                "ingest",
                "locate",
                "--harness",
                CC.harness,
                "--source",
                CC.source,
                "--sessions-root",
                lab.root.to_str().unwrap(),
                "--source-anchor",
                ID,
            ])
            .args(extra)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code));
        let text = String::from_utf8([out.stdout, out.stderr].concat()).unwrap();
        assert!(text.contains(if code == 0 {
            "unique"
        } else {
            "invalid_arguments"
        }));
        for marker in [SECRET, ID, "private-locate-84", "main.jsonl", "binding"] {
            assert!(!text.contains(marker));
        }
    }
}

#[cfg(unix)]
#[test]
fn unix_lookup_traverses_search_only_ancestors_but_needs_a_readable_root() {
    use std::os::unix::fs::PermissionsExt;
    let outer = Lab::new();
    let parent = outer.root.join("parent");
    let lab = Lab {
        root: parent.join("sessions"),
    };
    let path = lab.write(CX, CX.relative, ID);
    fs::set_permissions(&lab.root, fs::Permissions::from_mode(0o755)).unwrap();
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o111)).unwrap();
    let manual = lab.manual(CX, &path, 0);
    let hit = lab.locate(CX, true, 0);
    assert_eq!(hit["status"], "unique");
    assert_eq!(lab.inspect(CX, &hit, 0), manual);
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();

    fs::set_permissions(&lab.root, fs::Permissions::from_mode(0o111)).unwrap();
    if fs::read_dir(&lab.root).is_err() {
        assert_eq!(lab.locate(CX, true, 1)["status"], "access_failed");
        assert_eq!(lab.inspect(CX, &hit, 1)["status"], "access_failed");
    }
    fs::set_permissions(&lab.root, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn directory_and_leaf_links_do_not_leave_the_authorized_root() {
    use std::os::unix::fs::symlink;
    let base = Lab::new();
    let link = base.root.join("linked-parent");
    symlink(&base.root, &link).unwrap();
    fs::create_dir(base.root.join("sessions")).unwrap();
    let via_link = link.join("sessions");
    assert_eq!(
        base.call(
            &[
                "locate",
                "--harness",
                CX.harness,
                "--source",
                CX.source,
                "--sessions-root",
                via_link.to_str().unwrap(),
                "--source-anchor",
                ID
            ],
            None,
            2
        )["status"],
        "unsafe_path"
    );
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        let other = Lab::new();
        let foreign = other.write(s, s.relative, ID);
        let first = s.relative.split('/').next().unwrap();
        symlink(other.root.join(first), lab.root.join(first)).unwrap();
        assert_eq!(lab.locate(s, true, 2)["status"], "unsafe_path");
        fs::remove_file(lab.root.join(first)).unwrap();
        let path = lab.write(s, s.relative, ID);
        fs::remove_file(&path).unwrap();
        symlink(foreign, path).unwrap();
        assert_eq!(lab.locate(s, true, 2)["status"], "unsafe_path");
    }
}

#[test]
fn unreadable_session_prevents_a_partial_search_from_reporting_unique() {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    #[cfg(windows)]
    use std::os::windows::fs::OpenOptionsExt;
    for s in [MM, CX, CC] {
        let lab = Lab::new();
        lab.write(s, s.relative, ID);
        let other = lab.write(
            s,
            &s.relative.replace("2026", "2025").replace("%2Fa", "%2Fb"),
            "other-session",
        );
        let other = if s.adapter == MM.adapter {
            other.with_file_name("manifest.json")
        } else {
            other
        };
        #[cfg(unix)]
        {
            fs::set_permissions(&other, fs::Permissions::from_mode(0o000)).unwrap();
            // A privileged test user may still be able to read the file.
            if fs::File::open(&other).is_ok() {
                continue;
            }
        }
        #[cfg(windows)]
        let _lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(other)
            .unwrap();
        assert_eq!(lab.locate(s, true, 1)["status"], "access_failed");
    }
}
