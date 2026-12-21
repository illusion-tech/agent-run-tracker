#!/usr/bin/env bash
# 测试 release.sh 的 `release_notes`，并生成当前版本的发布说明。只读，不访问网络，
# 每个 PR 都运行：发布任务只在发布新版本时才用到这个函数。
set -euo pipefail
cd "$(dirname "$0")/../.."
source .github/scripts/release.sh
failures=0

# 标准输入是版本节的正文，`=>` 一行之后是应有的输出。
expect() {
  local name="$1" input want have
  input="$(cat)"
  want="${input#*$'\n=>\n'}"
  input="${input%%$'\n=>\n'*}"
  if ! have="$(VERSION=1.0.0 release_notes <<< $'# Changelog\n\n## 1.0.0\n'"$input"$'\n\n## 0.9.0\n\nolder')"; then
    have="（失败）"
  fi
  if [[ "$have" != "$want" ]]; then
    echo "::error::release_notes：$name"
    diff <(echo "$want") <(echo "$have") | sed -n 's/^< /- /p; s/^> /+ /p' || true
    failures=$((failures + 1))
  fi
}

# 标准输入是整份更新日志，生成须失败，且错误含 $2。
refuse() {
  local name="$1" error
  if error="$(VERSION=1.0.0 release_notes 2>&1 > /dev/null)" || [[ "$error" != *"$2"* ]]; then
    echo "::error::release_notes 应拒绝：$name；实际输出：$error"
    failures=$((failures + 1))
  fi
}

expect "接起段落与列表项的折行，标题升一级" <<'E'
Text that
wraps.
### Highlights
- **One** (#1,
  #2). See `art
  report`.
  - nested
    item

  second
  paragraph
- See the [link
  text](https://example.com).
#### Details
1. first
   item
2. second
=>
Text that wraps.
## Highlights
- **One** (#1, #2). See `art report`.
  - nested item

  second paragraph
- See the [link text](https://example.com).
### Details
1. first item
2. second
E

expect "四个反引号的代码块含三个反引号与二级标题" <<'E'
````markdown
```
## Migration
```
````

### Upgrading

Do
this.
=>
````markdown
```
## Migration
```
````

## Upgrading

Do this.
E

expect "围栏须同一字符、长度足够才闭合" <<'E'
~~~
```
## 0.9.0
~~
~~~~
after
it
=>
~~~
```
## 0.9.0
~~
~~~~
after it
E

expect "列表项中的代码块" <<'E'
- ```sh
  one

  two
  three
  ```
- text
  wraps

  ```sh
  art \
    report
  ```
  after
  it
=>
- ```sh
  one

  two
  three
  ```
- text wraps

  ```sh
  art \
    report
  ```
  after it
E

expect "首尾没有竖线的表格" <<'E'
a | b
--- | ---
1 | 2

- c | d
  :-: | -
  3 | 4
=>
a | b
--- | ---
1 | 2

- c | d
  :-: | -
  3 | 4
E

expect "缩进代码" <<'E'
para

    one
    two

- item

      three
      four

  para
  wraps
=>
para

    one
    two

- item

      three
      four

  para wraps
E

expect "引用、链接定义、分隔线与下划线标题" <<'E'
> quote
> more

[may be
a definition]: https://example.com

[a]: https://example.com
[b]: https://example.org

text
***

- Title
  ===
=>
> quote
> more

[may be
a definition]: https://example.com

[a]: https://example.com
[b]: https://example.org

text
***

- Title
  ===
E

expect "显式的强制换行" <<'E'
two spaces  
backslash\
end
wraps
=>
two spaces  
backslash\
end wraps
E

expect "列表项、引用与代码中的 ## 不是版本标题" <<'E'
- item
  ## 0.9.0

  text
  - ## 0.9.0
    text
10. item

    ## 0.9.0
    ```
    ## 0.9.0
    ```

> ## 0.9.0

    ## 0.9.0

text
wraps
=>
- item
  ## 0.9.0

  text
  - ## 0.9.0
    text
10. item

    ## 0.9.0
    ```
    ## 0.9.0
    ```

> ## 0.9.0

    ## 0.9.0

text wraps
E

expect "没有缩进的续行不结束列表项，脚注定义则结束" <<'E'
- item
wraps
  ## 0.9.0
- item
===
  ```
  ## 0.9.0
  ```
- item
[^1]: note
   ```
    ```
   ```
=>
- item wraps
  ## 0.9.0
- item
===
  ```
  ## 0.9.0
  ```
- item
[^1]: note
   ```
    ```
   ```
E

expect "行首像标记的续行" <<'E'
Fixed in
#95 and
0.9.1 with
--session and
**both**.
=>
Fixed in #95 and 0.9.1 with --session and **both**.
E

refuse "没有这一节" "没有 ## 1.0.0 一节" <<< $'## 1.0.1\n\ntext'
refuse "空的一节" "没有 ## 1.0.0 一节" <<< $'## 1.0.0\n\n## 0.9.0\n\ntext'
# 顶层的一、二级标题只能写成行首的 `## <版本>`，否则一节的边界不明。
refuse "目标标题前有空格" "第 1 行的 ## 标题前有空格" <<< $'  ## 1.0.0\n\ntext\n\n## 0.9.0'
for indent in ' ' '  ' '   '; do
  for text in text '- item' $'text\n2. text' $'- item\n\ntext'; do
    [[ "$text$indent" == '- item  '* ]] && continue # 在列表项中
    refuse "${#indent} 个空格的下一版本标题，在 ${text@Q} 之后" "的 ## 标题前有空格" \
      <<< "## 1.0.0"$'\n'"$text"$'\n'"$indent## 0.9.0"$'\n\nolder\n\n## 0.8.0'
  done
done
refuse "下划线标题" "第 3 行使上一行成为标题" <<< $'## 1.0.0\ntext\n---\n## 0.9.0'
refuse "一级标题" "第 3 行是一级标题" <<< $'## 1.0.0\ntext\n# 0.9.0\n## 0.8.0'
refuse "空标题之后不属于这一节" "没有 ## 1.0.0 一节" <<< $'## 1.0.0\n##\nolder'
refuse "列表项随 ## 标题结束，其中的代码块没有闭合" "第 4 行的代码块没有闭合" \
  <<< $'## 1.0.0\n- item\n===\n  ```\n## 0.9.0\n  ```\nolder\n## 0.8.0'
refuse "不能确认是否属于上面的列表项" "第 4 行可能属于上一行的块" <<< $'## 1.0.0\n- item\n  > quote\ntext'
refuse "没有闭合的代码块" "第 2 行的代码块没有闭合" <<< $'## 1.0.0\n```\ntext\n## 0.9.0'
refuse "列表项中没有闭合的代码块" "第 3 行的代码块没有闭合" <<< $'## 1.0.0\n- item\n  ```\n## 0.9.0\n```'
refuse "HTML 块" "第 2 行以 HTML 开头" <<< $'## 1.0.0\n<!--\n## 0.9.0\n-->'
for text in - '- -' '1. *'; do
  refuse "空的列表项 $text" "第 2 行是空的列表项" <<< $'## 1.0.0\n'"$text"$'\n  text'
done

# CRLF，以及超过管道缓冲区的更新日志。
long="$(printf '## 1.0.0\r\nText\r\nwraps.\r\n## 0.9.0\r\n'; yes 'older text' | head -n 20000 || true)"
if [[ "$(VERSION=1.0.0 release_notes <<< "$long")" != "Text wraps." ]]; then
  echo "::error::release_notes：CRLF 或很长的更新日志"
  failures=$((failures + 1))
fi

# 当前版本的说明须能生成，不等到发布时才发现。
VERSION="$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version = "\(.*\)"\r\{0,1\}$/\1/p' Cargo.toml)"
if ! release_notes < CHANGELOG.md > /dev/null; then
  failures=$((failures + 1))
fi

if ((failures)); then
  echo "$failures 项失败"
  exit 1
fi
echo "release_notes：全部通过；$VERSION 的发布说明可以生成"
