//! Localize at the last human-output boundary. Library errors are also part
//! of the existing JSON protocol. Preserve unrecognized diagnostics verbatim.
use super::Lang;

impl Lang {
    pub(crate) fn diagnostic(self, raw: &str) -> String {
        if let Some(code @ ("publication_scope_changed" | "member_scope_changed")) =
            raw.strip_suffix(": --dry-run / --expect-scope")
        {
            return msg!(
                self,
                "operation-failed",
                code = code,
                hint = self.text("publish-review")
            );
        }
        let hint = match raw {
            "invalid_run_record" => Some("direct-invalid-run-record"),
            "member_destination_mismatch" | "missing_member_destination" => {
                Some("publish-destination")
            }
            "unit_branch_tree_mismatch" => Some("publish-tree-mismatch"),
            "links_failed" | "invalid_links" | "invalid_links_path" => Some("links-failed"),
            "run_query_failed" | "compare_query_failed" | "breakdown_query_failed" => {
                Some("query-failed")
            }
            "invalid_arguments" => Some("parse-invalid"),
            "invalid_expected_run" => Some("invalid-expected-run"),
            "no_active_run" => Some("no-current-run"),
            "active_run_mismatch" => Some("active-run-mismatch"),
            "active_run_ended" => Some("active-run-ended"),
            "handoff_pending" => Some("resume-pending-handoff"),
            "run_is_draft" | "draft_release_pending" => Some("draft-pending"),
            "draft_selection_changed" => Some("draft-review"),
            "draft_not_unlinked" | "draft_deferred" => Some("draft-ineligible"),
            "draft_not_found"
            | "draft_target_mismatch"
            | "draft_identity_mismatch"
            | "draft_destination_required" => Some("draft-target"),
            "invalid_draft"
            | "invalid_draft_directory"
            | "draft_pending_changed"
            | "draft_record_changed" => Some("draft-unverified"),
            "invalid_cohort" => Some("invalid-cohort"),
            "undeclared_dataset" | "invalid_dataset" => Some("undeclared-dataset"),
            "write_conflict" => Some("write-conflict"),
            "lock_held" => Some("links-lock-held"),
            "lock_unverified" => Some("links-lock-unverified"),
            "read_failed" => Some("read-failed"),
            _ => None,
        };
        if let Some(key) = hint {
            return msg!(self, "operation-failed", code = raw, hint = self.text(key));
        }
        self.rule_message(raw)
            .or_else(|| self.library_message(raw))
            .unwrap_or_else(|| raw.to_owned())
    }

    fn rule_message(self, raw: &str) -> Option<String> {
        // Use the library's stable rule codes and quoted identifiers when
        // available. Do not infer or translate user IDs, paths or OS errors.
        let (message, code) = raw.strip_suffix(')')?.rsplit_once(" (")?;
        let mut fields = message.split('`').skip(1).step_by(2);
        let detail = match code {
            "anchor_source_conflict" => self.text("anchor-source-conflict"),
            "unverified_desktop_tool" => self.text("unverified-desktop-tool"),
            "conflicting_desktop_tool" => self.text("conflicting-desktop-tool"),
            "invalid_desktop_tool" | "missing_desktop_tool_identity" | "missing_desktop_tool" => {
                self.text("invalid-desktop-tool")
            }
            "dataset_undeclared" => msg!(self, "missing-data-config", dataset = fields.next()?),
            "work_item_elsewhere" => msg!(
                self,
                "work-item-elsewhere",
                task = fields.next()?,
                dataset = fields.next()?,
                repo = fields.next()?
            ),
            "unregistered_harness" => {
                let mut hint = msg!(self, "check-harness", id = fields.next()?);
                if let Some((_, values)) = message.split_once("候选（不会自动接受或改写）：")
                {
                    hint.push(' ');
                    hint.push_str(&msg!(self, "candidates", values = values));
                }
                hint
            }
            "data_repo_unavailable" => msg!(
                self,
                "data-repo-unavailable",
                path = fields.next()?,
                dataset = fields.next()?
            ),
            "lock_held" => msg!(self, "lock-held", path = fields.next()?),
            "lock_unverified" => msg!(self, "lock-unverified", path = fields.next()?),
            "run_without_work_item" => self.text("missing-work-item"),
            "run_not_ready" => msg!(
                self,
                "run-not-ready",
                run = fields.next()?,
                reasons = fields.next()?
            ),
            "run_not_found" => msg!(
                self,
                "run-not-found",
                run = fields.next()?,
                month = fields.next()?
            ),
            "run_changed_during_check" => msg!(self, "run-changed", run = fields.next()?),
            "uncollected_tail_not_partial" => self.text("uncollected-tail-not-partial"),
            "deferred_uncollected_tail" => self.text("deferred-uncollected-tail"),
            "deferred_run_ended" => msg!(self, "deferred-run-ended", run = fields.next()?),
            "deferred_unsupported_source" => msg!(
                self,
                "deferred-unsupported-source",
                run = fields.next()?,
                source = fields.next()?
            ),
            "deferred_without_imports" => {
                msg!(self, "deferred-without-imports", run = fields.next()?)
            }
            "inverted_range" => msg!(
                self,
                "inverted-range",
                since = fields.next()?,
                until = fields.next()?
            ),
            "deferred_until_before_since" => msg!(
                self,
                "deferred-until-before-since",
                until = fields.next()?,
                since = fields.next()?
            ),
            "deferred_record_invalid" => msg!(
                self,
                "deferred-record-invalid",
                run = fields.next()?,
                reason = fields.next()?
            ),
            "deferred_record_missing" => {
                msg!(self, "deferred-record-missing", run = fields.next()?)
            }
            "deferred_data_repo_mismatch" => msg!(
                self,
                "deferred-data-repo-mismatch",
                data_repo = fields.next()?,
                recorded = fields.next()?
            ),
            "deferred_repo_mismatch" => msg!(
                self,
                "deferred-repo-mismatch",
                repo = fields.next()?,
                recorded = fields.next()?
            ),
            "finalize_unstable" => msg!(
                self,
                "finalize-unstable",
                run = fields.next()?,
                n = fields.next()?
            ),
            "deferred_run_outside_cutoff" => msg!(
                self,
                "deferred-run-outside-cutoff",
                run = fields.next()?,
                until = fields.next()?
            ),
            "copilot_retired_key_scheme" => self.text("copilot-retired-key-scheme"),
            "deferred_run_import" => msg!(self, "deferred-run-import", run = fields.next()?),
            "deferred_record_conflict" => {
                msg!(self, "deferred-record-conflict", run = fields.next()?)
            }
            "deferred_until_before_written" => {
                msg!(
                    self,
                    "deferred-until-before-written",
                    until = fields.next()?
                )
            }
            "deferred_import_unbound" => msg!(
                self,
                "deferred-import-unbound",
                run = fields.next()?,
                file = fields.next()?
            ),
            "deferred_source_unidentified" => msg!(
                self,
                "deferred-source-unidentified",
                run = fields.next()?,
                file = fields.next()?
            ),
            "deferred_source_changed" => msg!(
                self,
                "deferred-source-changed",
                file = fields.next()?,
                len = fields.next()?
            ),
            "deferred_run_needs_finalize" => {
                msg!(self, "deferred-run-needs-finalize", run = fields.next()?)
            }
            "finalize_incomplete" => msg!(
                self,
                "finalize-incomplete",
                run = fields.next()?,
                n = fields.next()?
            ),
            "uncollected_tail_unrecorded" => {
                msg!(self, "uncollected-tail-unrecorded", run = fields.next()?)
            }
            "uncollected_tail_nothing_pending" => {
                msg!(
                    self,
                    "uncollected-tail-nothing-pending",
                    run = fields.next()?
                )
            }
            "uncollected_tail_unconfirmed" => msg!(
                self,
                "uncollected-tail-unconfirmed",
                run = fields.next()?,
                n = fields.next()?
            ),
            "pending_units_at_end" => msg!(
                self,
                "pending-units-at-end",
                run = fields.next()?,
                n = fields.next()?
            ),
            "uncollected_tail_not_tail" => msg!(
                self,
                "uncollected-tail-not-tail",
                run = fields.next()?,
                n = fields.next()?
            ),
            "unsupported_session_events" => self.text("unsupported-session-events"),
            "invalid_session_event" => {
                msg!(self, "invalid-session-event", field = fields.nth(1)?)
            }
            "missing_turn_baseline" => self.text("missing-turn-baseline"),
            "unconnected_pages" => self.text("unconnected-pages"),
            "turn_usage_conflict" => msg!(self, "turn-usage-conflict", turn = fields.next()?),
            "turn_usage_mismatch" => self.text("turn-usage-mismatch"),
            "invalid_model_call" => msg!(
                self,
                "invalid-model-call",
                offset = fields.next()?,
                field = fields.next()?
            ),
            "unsupported_model_call_source" => msg!(
                self,
                "unsupported-model-call-source",
                offset = fields.next()?
            ),
            "unpaired_model_call" => msg!(self, "unpaired-model-call", offset = fields.next()?),
            "invalid_oid" => msg!(self, "invalid-oid", oid = fields.next()?),
            "unknown_commit" => msg!(self, "unknown-commit", oid = fields.next()?),
            "ambiguous_oid" => msg!(self, "ambiguous-oid", oid = fields.next()?),
            "abbreviated_oid_unconfirmed_repository" => msg!(
                self,
                "abbreviated-oid-unconfirmed-repository",
                oid = fields.next()?,
                run = fields.next()?
            ),
            "abbreviated_oid_outside_repository" => msg!(
                self,
                "abbreviated-oid-outside-repository",
                oid = fields.next()?
            ),
            "oid_resolution_failed" => msg!(
                self,
                "oid-resolution-failed",
                oid = fields.next()?,
                reason = fields.next()?
            ),
            _ => return None,
        };
        Some(format!("{detail} ({code})"))
    }

    fn library_message(self, raw: &str) -> Option<String> {
        // Older errors have no code. Only recognize the specific wire
        // templates below. Keep the original cause for diagnostic use.
        if let Some(reason) = raw.strip_prefix("无法获取当前工作目录: ") {
            return Some(msg!(self, "bad-cwd", reason = reason));
        }
        if let Some(path) = raw.strip_prefix("找不到数据仓所在目录 ") {
            return Some(msg!(self, "missing-root", path = path));
        }
        if let Some(remote) = raw
            .strip_prefix("远端 `")
            .and_then(|s| s.strip_suffix("` 没有默认分支，请用 --base-branch 指定基线分支"))
        {
            return Some(msg!(self, "missing-branch", remote = remote));
        }
        if let Some(remote) = raw.strip_prefix("远端 ").and_then(|s| {
            s.strip_suffix(" 不是 GitHub 仓库；--via pr 只支持 GitHub，可改用 --via push")
        }) {
            return Some(msg!(self, "bad-remote", remote = remote));
        }
        if let Some((branch, blocked)) = raw.strip_prefix("未更新已有分支 ").and_then(|s| {
            s.split_once(
                "：它的打开的 PR 会自行合并或无法确认。--auto-merge 只授权合入本次基线分支的那个 PR，不授权合入其他分支的 PR，也不能代替读不到的合并队列。请先在 GitHub 上关闭自动合并或移出合并队列；新记录可以随本次基线的 PR 合并时再加 --auto-merge；读不到合并队列时请在能用 GraphQL 的环境中发布：\n",
            )
        }) {
            return Some(format!(
                "{}\n{blocked}",
                msg!(self, "open-pr-merges", branch = branch)
            ));
        }
        if let Some((branch, reason)) = raw
            .strip_prefix("无法核对分支 ")
            .and_then(|s| s.split_once(" 的打开的 PR，未更新该分支: "))
        {
            let reason = self.diagnostic(reason);
            return Some(msg!(
                self,
                "open-pr-unchecked",
                branch = branch,
                reason = reason
            ));
        }
        if let Some(((remote, url), targets)) = raw
            .strip_prefix("远端 `")
            .and_then(|s| s.split_once("` 推送到的仓库与它的地址 "))
            .and_then(|(remote, rest)| {
                let rest = rest.strip_suffix(
                    "）；--via pr 只向同一个仓库推送并开 PR，请让推送地址与地址指向同一仓库；给出非默认端口时协议和端口也须相同",
                )?;
                let (url, targets) = rest.split_once(" 不同（")?;
                Some(((remote, url), targets))
            })
        {
            return Some(msg!(
                self,
                "push-target-differs",
                remote = remote,
                url = url,
                targets = targets
            ));
        }
        if let Some((repo, current)) = raw
            .strip_prefix("远端 ")
            .and_then(|s| s.strip_suffix("；请先把远端改为它现在的地址"))
            .and_then(|s| s.split_once(" 在 GitHub 上现为 "))
        {
            return Some(msg!(self, "gh-repo-moved", repo = repo, current = current));
        }
        if let Some((repo, reason)) = raw
            .strip_prefix("gh 无法经 REST API 读取 ")
            .and_then(|s| s.split_once(": "))
        {
            let reason = self.diagnostic(reason);
            return Some(msg!(self, "gh-rest-failed", repo = repo, reason = reason));
        }
        if let Some(repo) = raw
            .strip_prefix("当前登录没有 ")
            .and_then(|s| s.strip_suffix(" 的推送权限；--via pr 不支持从 fork 发布"))
        {
            return Some(msg!(self, "gh-no-push", repo = repo));
        }
        if let Some(url) = raw.strip_prefix("远端地址 ").and_then(|s| {
            s.strip_suffix(
                " 不是默认端口的 HTTPS 地址或 SSH 地址；gh 只经该主机默认的 HTTPS 端点读取仓库和 PR，无法证明与 Git 连接的是同一服务；--via pr 只支持默认端口的 HTTPS 远端或 SSH 远端",
            )
        }) {
            return Some(msg!(self, "endpoint-unsupported", url = url));
        }
        if let Some(repo) = raw.strip_suffix(
            " 是 fork，或 GitHub 没有说明它不是 fork：fork 分支的 PR 可以开在其他仓库，它的 PR 列表看不到，所以只在不是 fork 的仓库中更新已有分支",
        ) {
            return Some(msg!(self, "gh-fork-unchecked", repo = repo));
        }
        if let Some((host, reason)) = raw.strip_prefix("--auto-merge 需要 ").and_then(|s| {
            s.split_once(
                " 的 GraphQL API，它不可用，未推送任何内容；GitHub 只经 GraphQL 打开自动合并，请在能用 GraphQL 的环境中发布，或去掉 --auto-merge: ",
            )
        }) {
            return Some(msg!(
                self,
                "auto-merge-needs-graphql",
                host = host,
                reason = reason
            ));
        }
        let key = match raw {
            "未找到 gh：--via pr 需要已安装并登录的 GitHub CLI" => Some("missing-gh"),
            "未指定数据仓路径：请传入 --data-repo，或先运行 `art init --data-repo <PATH>`" => {
                Some("missing-destination")
            }
            "仓库键须为相对名称，例如 demo 或 org/demo，不能含空段、.、..、反斜杠或盘符" => {
                Some("bad-repo")
            }
            "数据仓不能使用盘符相对路径。请指定绝对路径或不带盘符的相对路径" => {
                Some("bad-path")
            }
            _ if raw.starts_with("非法 Run 年月 ") => Some("bad-month"),
            _ => None,
        };
        if let Some(key) = key {
            return Some(self.text(key));
        }
        for (prefix, key) in [
            ("创建数据仓目录 ", "create-root"),
            ("读取配置 ", "read-config"),
            ("解析配置 ", "parse-config"),
            ("读取 ", "read-file"),
        ] {
            if let Some((path, reason)) = raw
                .strip_prefix(prefix)
                .and_then(|s| s.split_once(" 失败: "))
            {
                return Some(msg!(self, key, path = path, reason = reason));
            }
        }
        if let Some(path) = raw.strip_suffix(" 不是 ART 创建的投影缓存，未作改动") {
            return Some(msg!(self, "wrong-cache", path = path));
        }
        for (prefix, key) in [
            ("无法访问 ", "failed-path"),
            ("无法核对数据仓目录 ", "unavailable-root"),
        ] {
            if let Some((path, reason)) = raw.strip_prefix(prefix).and_then(|s| s.split_once(": "))
            {
                return Some(msg!(self, key, path = path, reason = reason));
            }
        }
        for (prefix, key) in [
            ("无法打开 Codex 日志 (", "source-codex"),
            ("无法打开 ZCode 会话库 (", "source-zcode"),
            ("无法打开 OpenCode 会话库 (", "source-opencode"),
        ] {
            if let Some(reason) = raw.strip_prefix(prefix).and_then(|s| s.strip_suffix(')')) {
                return Some(msg!(
                    self,
                    "open-source",
                    source = self.text(key),
                    reason = reason
                ));
            }
        }
        if let Some((id, _)) = raw
            .strip_prefix("工作项 `")
            .and_then(|s| s.split_once("` 不符合 gh:"))
        {
            return Some(msg!(self, "bad-task", id = id));
        }
        if let Some((id, reason)) = raw.strip_prefix('`').and_then(|s| s.split_once("` "))
            && (reason.starts_with("必须以 `run_`")
                || reason.starts_with("主体")
                || reason.contains("主体字符"))
        {
            return Some(msg!(self, "bad-run", id = id));
        }
        if let Some((run, _)) = raw
            .strip_prefix("当前工作树已有活动运行 ")
            .and_then(|s| s.split_once('。'))
        {
            return Some(msg!(self, "already-active", run = run));
        }
        if let Some((option, id)) = raw
            .strip_suffix(" 的活动指针不匹配")
            .and_then(|s| s.split_once(" 与 "))
        {
            return Some(msg!(self, "wrong-active", option = option, id = id));
        }
        if let Some((dataset, task)) = raw
            .strip_prefix("数据集 `")
            .and_then(|s| s.strip_suffix('`'))
            .and_then(|s| s.split_once("` 中没有关联工作项 `"))
        {
            return Some(msg!(
                self,
                "missing-publish-record",
                dataset = dataset,
                task = task
            ));
        }
        None
    }
}
