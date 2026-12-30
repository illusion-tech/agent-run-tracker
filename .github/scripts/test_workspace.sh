#!/usr/bin/env bash
# cli_workflow 在独立作业执行。让 Cargo 按工作区默认规则发现测试并编译示例，
# 再把其余目标交回 Cargo 执行，保留各包的工作目录和运行环境。
set -euo pipefail
cd "$(dirname "$0")/../.."

args="$(
  cargo test --locked --workspace --no-run --message-format=json-render-diagnostics |
    jq -ser '
      def cli: .kind == ["test"] and .name == "cli_workflow";
      [ .[] | select(.reason == "compiler-artifact" and .profile.test and .executable) | .target ]
      | if (map(select(cli)) | length) != 1 then error("expected one cli_workflow test target") else . end
      | map(select(cli | not) |
          if .kind == ["lib"] then ["--lib"]
          elif (.kind[0] | IN("bin", "test", "example", "bench")) then ["--" + .kind[0], .name]
          else error("unhandled test target: \(.name) \(.kind)") end)
      | unique | .[][]
    '
)"
mapfile -t targets <<< "$args"
cargo test --locked --workspace "${targets[@]}"
# 显式指定目标时 Cargo 不会自动运行文档测试。
cargo test --locked --workspace --doc
