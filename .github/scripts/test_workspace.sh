#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."

# 独立作业只负责一个 cli_workflow 集成测试目标，保留同名的其他类型目标。
cargo metadata --locked --no-deps --format-version 1 |
  jq -e '
    [ .packages[].targets[] | select(.kind == ["test"] and .name == "cli_workflow" and .test) ]
    | if length == 1 then true else error("expected one cli_workflow test target") end
  ' >/dev/null

cargo nextest run --locked --workspace -E 'not (kind(test) and binary(=cli_workflow))' \
  --retries 0 --no-tests fail --color never --status-level skip --final-status-level fail

# Nextest 不运行文档测试。
cargo test --locked --workspace --doc
