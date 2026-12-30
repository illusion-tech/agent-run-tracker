use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use unicode_width::UnicodeWidthStr;
const TASK: &str = "gh:example/widget#42";
const FAKE: &str = "synthetic-private-id-no-echo";

fn run(lang: &str, args: &[&str]) -> Output {
    let sample = super::reports::sample_repo();
    let out = Command::new(super::art_bin())
        .env("ART_LANG", lang)
        .env("ART_CONFIG", sample.join("config.json"))
        .env("ART_REPO", "demo")
        .env("ART_DATA_REPO", &sample)
        .env("NO_COLOR", "1")
        .args(args)
        .output()
        .expect("launch art");
    std::fs::remove_dir_all(sample).unwrap();
    out
}
fn success(lang: &str, args: &[&str]) -> String {
    let result = run(lang, args);
    assert!(
        result.status.success() && result.stderr.is_empty(),
        "{args:?} {result:?}"
    );
    String::from_utf8(result.stdout).unwrap()
}
#[test]
fn help_is_local_before_config_or_execution() {
    for lang in ["en", "zh-CN"] {
        let inspect = success(lang, &["ingest", "inspect", "--help"]);
        assert!(
            inspect.contains("--expect-selection") && inspect.contains("--session"),
            "{inspect}"
        );
        let ingest = success(lang, &["ingest", "mcode", "--help"]);
        let publish = success(lang, &["publish", "--help"]);
        let (review, required) = if lang == "zh-CN" {
            ("选区变化", "有变化时必填")
        } else {
            ("Review again", "Required for every change")
        };
        assert!(
            ingest.contains("--expect-selection") && ingest.contains(review),
            "{ingest}"
        );
        assert!(
            publish.contains("--expect-scope") && publish.contains(required),
            "{publish}"
        );
        for action in ["shelve", "abandon", "drafts", "resume"] {
            let help = success(lang, &["run", action, "--help"]);
            assert!(help.contains("--repo") && help.contains("--data-repo"));
            if action != "drafts" {
                assert!(help.contains("--expect-selection"), "{help}");
            }
            if matches!(action, "shelve" | "abandon") {
                let retry = if lang == "zh-CN" {
                    "沿用原 ID"
                } else {
                    "same ID"
                };
                assert!(
                    help.contains(retry) && !help.contains("--year-month"),
                    "{help}"
                );
            }
        }
        let end = success(lang, &["run", "end", "--help"]);
        assert!(
            end.contains("--expect-run <RUN_ID>") && end.contains("clear-ended"),
            "{end}"
        );
        for command in [
            ["run", "link-commit"],
            ["run", "link-task"],
            ["run", "defer"],
            ["ingest", "codex"],
        ] {
            let help = success(lang, &[command[0], command[1], "--help"]);
            assert!(help.contains("--expect-run <RUN_ID>"), "{help}");
        }
        for gap in [
            "pending_tool_result",
            "unresolved_tool_results",
            "missing_response_records",
        ] {
            assert!(end.contains(gap), "{end}");
        }
        let finalize = success(lang, &["run", "finalize", "--help"]);
        assert!(
            finalize.contains("missing_tool_result")
                && finalize.contains("missing_response_records"),
            "{finalize}"
        );
        let task = success(lang, &["report", "task", "--help"]);
        for name in [
            "--fields",
            "metric_coverage.total_tokens",
            "--limit",
            "--offset",
            "page.next_offset",
        ] {
            assert!(task.contains(name), "{task}");
        }
    }
    let mirror = success("zh-CN", &["help", "help"]);
    assert!(
        mirror.contains("用法:") && mirror.contains("命令:") && !mirror.contains("help-"),
        "{mirror}"
    );
    let zh = success("zh-CN", &["report", "task", "--help"]);
    assert!(zh.contains("用法:") && zh.contains("显示帮助") && zh.contains("--lang <LANG>"));
    assert_eq!(
        success("en", &["--lang", "zh-CN", "help", "report", "task"]),
        zh
    );
    assert_eq!(
        success("en", &["report", "task", "--lang=zh-CN", "--help"]),
        zh
    );
    let en = success("en", &["report", "task", "--help"]);
    assert!(
        en.contains("Usage:") && en.contains("for one work item") && en.contains("--lang <LANG>")
    );
    let group_help = success("zh-CN", &["--json", "report", "--lang=en", "--help"]);
    assert!(group_help.contains("Show matching Runs") && group_help.contains("--lang <LANG>"));
    assert!(!group_help.contains("读取工作项"), "{group_help}");
    assert_eq!(
        success("zh-CN", &["report", "--lang", "en", "task", "--help"]),
        en
    );
}
#[test]
fn localized_summary_retains_unknown_versus_observed_and_columns() {
    let args = ["report", "task", TASK];
    let zh = success("zh-CN", &args);
    let en = success("en", &args);
    assert!(
        zh.contains("指标完整度") && zh.contains("工具结果") && zh.contains("模型归属"),
        "{zh}"
    );
    assert!(
        en.contains("Metrics") && en.contains("Observed coverage for tool results"),
        "{en}"
    );
    for (out, values) in [
        (
            zh,
            [
                "2 次 Run 中有 0 次记录完整",
                "总量 未知",
                "输入 0 Token  ·  输出 0 Token",
            ],
        ),
        (
            en,
            [
                "0 / 2 runs",
                "unknown total",
                "0 input tokens  ·  0 output tokens",
            ],
        ),
    ] {
        for (line, v) in out.lines().skip(1).zip(values) {
            let (label, _) = line.split_once(v).expect("content matches");
            assert_eq!(label.width(), 16, "{label}");
        }
    }
}
#[test]
fn machine_output_is_byte_identical_on_this_sample() {
    for args in [
        &["report", "task", TASK, "--compact"][..],
        &["--json", "report", "task", TASK],
        &["--json", "--minify", "report", "task", TASK],
        &[
            "--json",
            "--minify",
            "report",
            "task",
            TASK,
            "--fields",
            "metric_coverage.total_tokens,coverage_warnings",
            "--limit",
            "1",
        ],
        &[
            "--json",
            "ingest",
            "capabilities",
            "--harness",
            "openai/codex/desktop",
        ],
        &[
            "--json",
            "registry",
            "lookup",
            "--harness",
            "openai/codex/desktop",
        ],
        &["--json", "registry", "lookup", "--model", "g"],
        &["--json", "run", "list"],
    ] {
        let mut explicit = vec!["--lang", "zh-CN"];
        explicit.extend_from_slice(args);
        let expected = success("en", args);
        assert_eq!(expected, success("zh-CN", args), "{args:?}");
        assert_eq!(expected, success("en", &explicit), "{explicit:?}");
    }
}
#[test]
fn protected_errors_remain_redacted() {
    for args in [
        &["report", "runs", FAKE][..],
        &["report", "breakdown", FAKE],
        &["report", "links", FAKE],
        &["report", "compare", "--unknown", FAKE],
        &["ingest", "locate", "--source-anchor", FAKE],
        &["run", "handoff", "--unknown", FAKE],
        &["run", "shelve", "--expect-selection", FAKE],
        &["run", "resume", "--unknown", FAKE],
        &["run", "backfill", "--file", FAKE, "--unknown"],
        &["sync", "links", "--unknown", FAKE],
        &[
            "ingest",
            "inspect",
            "codex",
            "--located-stdin",
            "--source-anchor",
            FAKE,
        ],
    ] {
        for mode in ["en", "zh-CN"] {
            for json in [false, true] {
                let mut a = vec!["--lang", mode];
                if json {
                    a.push("--json");
                }
                a.extend_from_slice(args);
                let o = run("en", &a);
                assert_eq!(o.status.code(), Some(2), "{a:?} {o:?}");
                assert!(o.stdout.is_empty());
                let stderr = String::from_utf8(o.stderr).unwrap();
                assert!(
                    !stderr.contains(FAKE) && stderr.contains("invalid_arguments"),
                    "{a:?} {stderr}"
                );
                if json {
                    let v: serde_json::Value = serde_json::from_str(&stderr).unwrap();
                    assert_eq!(v["kind"], "validation");
                    assert_eq!(v["error"], "invalid_arguments");
                }
            }
        }
    }
}

/// Subcommands added after v0.7.0, each placed after the line it follows.
const ADDED_SINCE_V070: &[(&str, &str, &str)] = &[
    (
        "ingest",
        "Commands:\n",
        "  evidence  只读预览独立的请求清单或提供方回执。使用 --expect-selection 后才写入。
  t3  按连续引擎段核对同一 T3 任务的原生用量。复核后使用 --expect-selection 导入。",
    ),
    (
        "run",
        "  status       ",
        "  shelve       暂存未关联的 Run，保留记录并释放当前指针。
  abandon      在本地取消未关联的 Run，保留可恢复的记录。
  drafts       查看并核实当前工作树的本地草稿。
  resume       关联真实工作项，在原工作树恢复草稿。
  handoff      预览或确认已释放工作树的交接，保留原 Run 的待收尾证据。
  backfill     预览或确认历史漏记工作的追溯登记，保留活动指针。",
    ),
    (
        "run",
        "  end          ",
        "  readiness    只读预检当前（或指定）Run 的收尾条件、可声明的完整度和实际测量覆盖。
  checkpoints  只读列出本地采集检查点，不打开来源文件。
  defer        推迟结束当前工作树的活动 Run：写下待收尾记录并释放指针，待会话停止写入后用 run finalize 收尾。
  finalize     按待收尾记录以 --finalize 重新导入各文件与区间，再结束 Run。
  deferred     列出本仓库的待收尾记录。",
    ),
    (
        "ingest",
        "  claude-code-otel  ",
        "  claude-code-events  导入 Claude Code 云端会话（Claude 项目线程）的会话事件页（`list_events` 的返回结果，一页或多页拼成的文件）并幂等追加到对应 Run 文件。",
    ),
];

/// The list of subcommands in `help` with its descriptions in one column, two
/// spaces after the longest name: a longer name moves the whole column.
fn align_subcommands(help: &str) -> String {
    let start = help.find("Commands:\n").unwrap() + "Commands:\n".len();
    let end = start + help[start..].find("\n\n").unwrap();
    let rows: Vec<(&str, &str)> = help[start..end]
        .lines()
        .map(|line| {
            let (name, about) = line.trim_start().split_once(' ').unwrap();
            (name, about.trim_start())
        })
        .collect();
    let width = rows.iter().map(|(name, _)| name.len()).max().unwrap();
    let rows: Vec<String> = rows
        .iter()
        .map(|(name, about)| format!("  {name:width$}  {about}"))
        .collect();
    format!("{}{}{}", &help[..start], rows.join("\n"), &help[end..])
}

// Captured from v0.7.0 (aeb3a9a) with `art --json <group>`. Only the
// executable name in Usage varies between Windows and Unix, and the
// subcommands added since (`ADDED_SINCE_V070`) join the list. Comparing the
// current locales to each other would miss a shared loss of help text.
#[test]
fn missing_subcommand_json_matches_v070() {
    let bin = std::path::Path::new(super::art_bin())
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    for (group, baseline) in [
        ("report", include_str!("../fixtures/cli-v0.7.0/report.txt")),
        ("run", include_str!("../fixtures/cli-v0.7.0/run.txt")),
        ("sync", include_str!("../fixtures/cli-v0.7.0/sync.txt")),
        ("ingest", include_str!("../fixtures/cli-v0.7.0/ingest.txt")),
        (
            "registry",
            include_str!("../fixtures/cli-v0.7.0/registry.txt"),
        ),
    ] {
        let mut message = baseline
            .replace("\r\n", "\n")
            .replace("Usage: art ", &format!("Usage: {bin} "));
        for (_, after, added) in ADDED_SINCE_V070.iter().filter(|(g, ..)| *g == group) {
            let start = message.find(after).unwrap();
            let end = start + message[start..].find('\n').unwrap() + 1;
            message.insert_str(end, &format!("{added}\n"));
        }
        let message = align_subcommands(&message);
        let expected = serde_json::json!({
            "ok":false, "kind":"validation", "error":message, "diagnostic_version":1,
            "phase":"parse","code":"missing_subcommand","outcome":"failed",
            "steps":{},"retry":"never"
        });
        let expected = format!("{expected}\n");
        for lang in ["en", "zh-CN"] {
            let inline = format!("--lang={lang}");
            // Exercise ART_LANG alone, plus both flag forms on each side of the group.
            for args in [
                &["--json", group][..],
                &["--lang", lang, "--json", group],
                &[&inline, "--json", group],
                &["--json", group, "--lang", lang],
                &["--json", group, &inline],
            ] {
                let out = run(lang, args);
                assert_eq!(out.status.code(), Some(2), "{lang} {args:?}");
                assert!(out.stdout.is_empty(), "{lang} {args:?}");
                assert_eq!(
                    String::from_utf8(out.stderr).unwrap(),
                    expected,
                    "{lang} {args:?}"
                );
            }
        }
    }
}

#[test]
fn regular_parse_errors_json_do_not_change_with_language() {
    let args = ["--json", "report", "task", "--oops"];
    let a = run("zh-CN", &args);
    let b = run("en", &args);
    assert_eq!(a.status.code(), Some(2));
    assert_eq!(a, b);
}
#[test]
fn version_and_language_validation() {
    let opt = run("zh-CN", &["run", "end", "--status", "no-such-value"]);
    assert_eq!(opt.status.code(), Some(2));
    let hint = String::from_utf8_lossy(&opt.stderr);
    assert!(
        hint.contains("--status") && hint.contains("succeeded") && hint.contains("可选值"),
        "{hint}"
    );
    let conflict = run("en", &["report", "--minify", "task", TASK]);
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("--minify requires --json"));
    assert_eq!(
        success("zh-CN", &["--version"]),
        success("en", &["--version"])
    );
    let invalid = run("en", &["--lang=bogus", "report", "task", TASK]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());
}

#[test]
fn reports_keep_machine_formats_across_locales() {
    for action in [
        &["summary"][..],
        &["doctor"],
        &["breakdown", TASK, "--by", "all"],
        &["runs", TASK, "--incomplete"],
        &["links", TASK],
        &["compare", "--cohort", "examples/cohort.json"],
    ] {
        let args = [&["report"][..], action].concat();
        let zh = success("zh-CN", &args);
        assert_ne!(success("en", &args), zh);
        assert!(
            !zh.contains('\x1b') && !zh.contains("label-") && !zh.contains("qty-"),
            "{zh}"
        );
        for flags in [&["--compact"][..], &["--json"], &["--json", "--minify"]] {
            let args = [args.as_slice(), flags].concat();
            assert_eq!(success("en", &args), success("zh-CN", &args), "{args:?}");
        }
    }
}

#[test]
fn malformed_arguments_and_runtime_failures_preserve_json_and_exit_codes() {
    for (args, code) in [
        (
            &[
                "--json",
                "ingest",
                "inspect",
                "codex",
                "--file",
                "examples/first-report/no-log.jsonl",
            ][..],
            1,
        ),
        (&["--json", "report", "task", "--bad"], 2),
        (&["--json", "report", "--pretty", "task", TASK], 2),
        (
            &[
                "--json",
                "ingest",
                "inspect",
                "codex",
                "--from-seq",
                "1",
                "--file",
                "no-log",
            ],
            2,
        ),
    ] {
        let en = run("en", args);
        assert_eq!(en.status.code(), Some(code), "{en:?}");
        assert!(en.stdout.is_empty());
        assert_eq!(en, run("zh-CN", args));
        let err: serde_json::Value = serde_json::from_slice(&en.stderr).unwrap();
        assert_eq!(err["ok"], false);
    }
    for args in [
        &["--lang", "en", "report", "--lang=zh-CN", "--help"][..],
        &["--lang"],
        &["--lang=no", "--help"],
    ] {
        let out = run("zh-CN", args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert!(String::from_utf8_lossy(&out.stderr).contains("--lang"));
    }
}

/// Put the binary in `dir` without opening it for writing.
///
/// Linux refuses to execute a file that any process holds open for writing
/// (`ETXTBSY`), and the other tests spawn children from parallel threads: a
/// child forked while `fs::copy` held the destination open inherits that
/// descriptor until its own exec closes it. Renaming a temporary copy into
/// place or closing the handle explicitly does not help, because the inherited
/// descriptor refers to the same file. A hard link opens no descriptor, so no
/// child can inherit one. Linking fails across filesystems; there the binary
/// is copied, and [`output_retry`] covers the race.
///
/// A file already at the destination fails the test instead of being copied
/// over: it may be a leftover link to the binary itself, which the copy would
/// truncate.
fn place_binary(dir: &Path) -> PathBuf {
    let art = Path::new(super::art_bin());
    let exe = dir.join(art.file_name().unwrap());
    match std::fs::hard_link(art, &exe) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            panic!("{} already exists: {err}", exe.display())
        }
        Err(_) => {
            std::fs::copy(art, &exe).unwrap();
        }
    }
    exe
}

/// Run a command, retrying the transient `ExecutableFileBusy` error that a
/// copied binary can report (see [`place_binary`]).
///
/// The copy's descriptor is closed by now, so no later child can inherit it,
/// and the error clears once the children already forked exec: a bounded
/// retry is enough.
fn output_retry(command: &mut Command) -> Output {
    let mut attempt = 0u32;
    loop {
        match command.output() {
            Ok(output) => return output,
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 8 => {
                attempt += 1;
                std::thread::sleep(std::time::Duration::from_millis(u64::from(attempt) * 25));
            }
            Err(err) => panic!("launch art: {err}"),
        }
    }
}

#[test]
fn offline_binary_handles_help_preflight_and_broken_config() {
    let dir = super::temp_dir("i18n");
    let exe = place_binary(&dir);
    let config = dir.join("broken.json");
    std::fs::write(&config, "{").unwrap();
    for (lang, heading) in [("zh-CN", "用法:"), ("en", "Usage:")] {
        let local = |args: &[&str]| {
            let mut command = Command::new(&exe);
            command
                .current_dir(&dir)
                .env("ART_CONFIG", &config)
                .env("ART_LANG", lang)
                .args(args);
            output_retry(&mut command)
        };
        for args in [
            &["-h"][..],
            &["--json", "--help"],
            &["report", "task", "-h"],
            &["help", "ingest", "inspect"],
        ] {
            let out = local(args);
            assert!(out.status.success() && out.stderr.is_empty());
            assert!(
                String::from_utf8_lossy(&out.stdout).contains(heading),
                "{out:?}"
            );
        }
        let out = local(&["run", "status"]);
        let reason = String::from_utf8_lossy(&out.stderr);
        assert!(
            reason.contains(if lang == "en" {
                "Cannot parse configuration"
            } else {
                "解析配置"
            }),
            "{reason}"
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let out = local(&["registry", "lookup", "--harness", "openai/codex/desktop"]);
        assert!(out.status.success() && out.stderr.is_empty());
        let out = local(&[
            "ingest",
            "capabilities",
            "--harness",
            "openai/codex/desktop",
        ]);
        assert!(out.status.success() && out.stderr.is_empty());
        let out = local(&["report", "task"]);
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains(heading));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn bare_identifier_and_quiet_output_stay_language_neutral() {
    for lang in ["en", "zh-CN"] {
        let id = success(lang, &["new-id"]);
        agent_run_tracker::run_id::validate_run_id(id.trim_end()).unwrap();
        assert_eq!(
            success(lang, &["--quiet", "report", "task", TASK]),
            success(lang, &["report", "task", TASK])
        );
        assert_eq!(
            success(
                lang,
                &[
                    "-q",
                    "ingest",
                    "capabilities",
                    "--harness",
                    "openai/codex/desktop"
                ]
            ),
            ""
        );
    }
}

#[test]
fn protected_failures_after_parsing_have_identical_machine_diagnostics() {
    let impossible_db = format!("examples/first-report/data/v1/datasets.json/{FAKE}");
    for args in [
        &[
            "ingest",
            "inspect",
            "codex",
            "--located-stdin",
            "--harness",
            "openai/codex/desktop",
            "--sessions-root",
            FAKE,
            "--source-anchor",
            FAKE,
        ][..],
        &[
            "ingest",
            "locate",
            "--harness",
            "openai/codex/desktop",
            "--source",
            "codex_desktop_jsonl",
            "--sessions-root",
            FAKE,
            "--source-anchor",
            FAKE,
        ],
        &["sync", "links", "--file", FAKE, "--dry-run"],
        &["report", "compare", "--cohort", FAKE],
        &[
            "report",
            "runs",
            TASK,
            "--incomplete",
            "--db",
            &impossible_db,
        ],
    ] {
        let mut expected = None;
        for lang in ["zh-CN", "en"] {
            for json in [false, true] {
                let mut argv = vec![];
                if json {
                    argv.push("--json");
                }
                argv.extend_from_slice(args);
                let out = run(lang, &argv);
                assert!(
                    !out.status.success() && out.stdout.is_empty(),
                    "{argv:?} {out:?}"
                );
                assert!(
                    !String::from_utf8_lossy(&out.stderr).contains(FAKE),
                    "{argv:?} {out:?}"
                );
                if json {
                    assert_eq!(out, *expected.get_or_insert_with(|| out.clone()));
                }
            }
        }
    }
}

#[test]
fn language_is_not_persisted_in_run_records() {
    use std::fs;
    let task = "gh:illusion-tech/demo#42";
    for lang in ["en", "zh-CN"] {
        let root = super::temp_dir("language-records");
        super::init_empty_repo(&root);
        let data = root.join("records");
        super::declare_datasets(&data);
        let invoke = |args: &[&str]| {
            let out = Command::new(super::art_bin())
                .current_dir(&root)
                .env("ART_CONFIG", root.join("unused.json"))
                .env("ART_DATA_REPO", &data)
                .env("ART_REPO", "demo")
                .env("ART_LANG", lang)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?} {out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        let harness = "openai/codex/desktop";
        let started = invoke(&[
            "run",
            "start",
            "--harness",
            harness,
            "--task",
            task,
            "--year-month",
            "2026-12",
        ]);
        assert!(
            started.contains(if lang == "en" { "Started" } else { "已开始" }),
            "{started}"
        );
        let status: serde_json::Value =
            serde_json::from_str(&invoke(&["--json", "run", "status"])).unwrap();
        let run = status["active"]["run_id"].as_str().unwrap();
        assert_eq!(status["active"]["harness_id"], harness);
        assert_eq!(status["task_ids"][0], task);
        let clear = Command::new(super::art_bin())
            .current_dir(&root)
            .env("ART_CONFIG", root.join("unused.json"))
            .env("ART_LANG", lang)
            .args(["run", "clear-ended", run])
            .output()
            .unwrap();
        assert_eq!(clear.status.code(), Some(1), "{clear:?}");
        assert!(clear.stdout.is_empty());
        let note = String::from_utf8_lossy(&clear.stderr);
        assert!(
            note.contains(if lang == "en" {
                "pointer was kept"
            } else {
                "保留活动指针"
            }),
            "{note}"
        );
        let ended = invoke(&["run", "end", "--status", "succeeded"]);
        assert!(ended.contains(run));
        let raw = fs::read_to_string(
            data.join("data/v1/repos/demo/runs/2026-12")
                .join(format!("{run}.jsonl")),
        )
        .unwrap();
        assert!(!raw.contains("zh-CN") && !raw.contains("\"lang\"") && !raw.contains("\"locale\""));
        assert!(
            raw.contains(run)
                && raw.contains(task)
                && raw.contains("succeeded")
                && raw.contains(harness)
        );
        fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn posix_locale_overrides_language_list_in_auto_mode() {
    let out = Command::new(super::art_bin())
        .env("LC_ALL", "C")
        .env("LANGUAGE", "zh_CN")
        .env("ART_LANG", "zh-CN")
        .args(["--lang=auto", "--help"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Usage:"));
}

#[cfg(target_os = "linux")]
#[test]
fn linux_language_preferences_skip_unknown_locales() {
    let out = Command::new(super::art_bin())
        .env("LC_ALL", "de_DE.UTF-8")
        .env("LANGUAGE", "fr:zh_CN:en")
        .env("ART_LANG", "bogus")
        .arg("--help")
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("用法:"));
}

#[test]
fn source_and_argument_errors_offer_localized_next_steps() {
    for (locale, open, bounds) in [
        ("en", "Cannot open Codex log", "Message sequence ranges"),
        ("zh-CN", "无法打开 Codex 日志", "消息序号筛选"),
    ] {
        let args = [
            "ingest",
            "inspect",
            "codex",
            "--file",
            "examples/first-report/no-log.jsonl",
        ];
        let out = run(locale, &args);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains(open), "{text}");
        let out = run(locale, &[&args[..], &["--from-seq", "1"]].concat());
        assert_eq!(out.status.code(), Some(2));
        let text = String::from_utf8_lossy(&out.stderr);
        assert!(text.contains(bounds), "{text}");
    }
}
