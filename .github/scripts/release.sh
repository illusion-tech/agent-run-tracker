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

# 打印 CHANGELOG.md 中 `## <版本>` 一节，标题各升一级；没有这一节时不打印。
# GitHub 在 Release 中把段落里的每个换行都显示为强制换行，在仓库的 .md 文件中
# 则当作空格，所以把段落与列表项的折行接成一行。代码块、标题、表格、引用、列表
# 的分项与显式的强制换行（行尾两个空格或反斜杠）保持原样。
release_notes() {
  tr -d '\r' < CHANGELOG.md \
    | awk -v head="## $VERSION" '
      function flush() { if (have) print buf; have = 0; buf = "" }
      !found || done { if ($0 == head) found = 1; next }
      /^[ \t]*(```|~~~)/ { flush(); print; code = !code; next }
      code { print; next }
      /^## / { done = 1; next }
      /^#+[ \t]/ { flush(); sub(/^###/, "##"); print; next }
      /^[ \t]*$/ || /^[ \t]*[|>]/ { flush(); print; next }
      /^[ \t]*([-*+]|[0-9]+[.)])[ \t]/ { flush() }
      { if (have) sub(/^[ \t]+/, ""); buf = have ? buf " " $0 : $0; have = 1 }
      /(  |\\)$/ { flush() }
      END { flush() }
    '
}

# 打包并编译两个 crate，核对将要上传的内容：只含 Git 跟踪的文件与 Cargo 生成的
# 文件，大小在 crates.io 的上限之内。Cargo 读不了 SHA-256 格式的 Git 仓库，会
# 收入目录里的所有文件，不看 .gitignore，也不检查未提交的改动，只有 Cargo.toml
# 的 exclude 有效；所以要在放好全部产物的工作区里运行。不符时返回非零。
release_packages() {
  local crate root file files extra size status=0
  # 上限 10 MiB 按整个上传请求计算，给元数据留出余量。
  local limit=$((9 * 1024 * 1024))
  cargo package --locked --workspace || return 1
  while read -r crate root; do
    file="target/package/$crate-$VERSION.crate"
    files="$(tar -tzf "$file" | sed "s|^$crate-$VERSION/||")" || return 1
    size="$(wc -c < "$file")" || return 1
    extra="$(
      LC_ALL=C comm -23 \
        <(grep -vxE '\.cargo_vcs_info\.json|Cargo\.toml\.orig|Cargo\.lock' <<< "$files" | LC_ALL=C sort) \
        <(git -C "$root" -c core.quotePath=false ls-files | LC_ALL=C sort)
    )" || return 1
    if [[ -n "$extra" ]]; then
      echo "::error::$crate 的包含有 Git 没有跟踪的文件：$(tr '\n' ' ' <<< "$extra")" >&2
      status=1
    fi
    if ((size > limit)); then
      echo "::error::$crate 的包有 $size 字节，超过 $limit" >&2
      status=1
    fi
    echo "$crate $VERSION: $(wc -l <<< "$files") files, $size bytes"
  done <<< $'agent-run-registry registry\nagent-run-tracker .'
  return "$status"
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
