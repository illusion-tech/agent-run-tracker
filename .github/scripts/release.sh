# 发布工作流 `release.yml` 的各步骤 `source` 本文件。函数需要 GITHUB_REPOSITORY；
# 列文件的函数还需要 VERSION 与 TARGETS（plan 输出的目标 JSON），查询 GitHub
# 的函数需要 GH_TOKEN。

# 打印标签 $1 的 GitHub Release：`absent`，或 `draft <id>`、`public <id>`。
# 查询失败或同一标签有多个 Release 时返回非零、不打印，调用方须停在外部写入
# 之前。草稿只有可写的令牌看得见，只读令牌把它当作 absent。
release_state() {
  local tag="$1" found
  if ! found="$(gh api "repos/$GITHUB_REPOSITORY/releases?per_page=100" --paginate \
    --jq ".[] | select(.tag_name == \"$tag\") | \"\(if .draft then \"draft\" else \"public\" end) \(.id)\"")"; then
    echo "::error::查询 $tag 的 Release 失败，无法确认它是否存在" >&2
    return 1
  fi
  if [[ -z "$found" ]]; then
    echo absent
  elif [[ "$found" == *$'\n'* ]]; then
    echo "::error::标签 $tag 有多个 Release：$(tr '\n' ',' <<< "$found")" >&2
    return 1
  else
    echo "$found"
  fi
}

# 每个目标一行 `<目标> <目录> <可执行文件>`，按 TARGETS 的顺序，例如
# `x86_64-pc-windows-msvc agent-run-tracker-0.9.0-x86_64-pc-windows-msvc art.exe`。
release_targets() {
  jq -r --arg version "$VERSION" \
    '.[] | "\(.target) agent-run-tracker-\($version)-\(.target) art\(.exe // "")"' <<< "$TARGETS"
}

# 每个目标的两个归档，每行一个：tar.gz（Windows 为 zip）与 tar.zst。
release_archives() {
  local target name exe
  while read -r target name exe; do
    if [[ "$exe" == *.exe ]]; then
      echo "$name.zip"
    else
      echo "$name.tar.gz"
    fi
    echo "$name.tar.zst"
  done < <(release_targets)
}

# 核对 id 为 $1 的 Release：附件恰好是各归档与 SHA256SUMS，都已上传完成，
# 摘要与 dist/ 中的同名文件一致。不符时列出差异（- 应有，+ 实有）并返回
# 非零，不删除任何附件。
release_verify() {
  local id="$1" want have file
  want="$(
    { release_archives; echo SHA256SUMS; } | while read -r file; do
      printf '%s uploaded sha256:%s\n' "$file" "$(sha256sum "dist/$file" | cut -d ' ' -f 1)"
    done | sort
  )"
  have="$(gh api "repos/$GITHUB_REPOSITORY/releases/$1/assets?per_page=100" --paginate \
    --jq '.[] | "\(.name) \(.state) \(.digest // "none")"' | sort)"
  if [[ "$have" != "$want" ]]; then
    echo "::error::Release $id 的附件与本次运行的文件不符"
    diff <(echo "$want") <(echo "$have") | sed -n 's/^< /- /p; s/^> /+ /p'
    return 1
  fi
}
