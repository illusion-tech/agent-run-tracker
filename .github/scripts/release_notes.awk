# 从标准输入的 CHANGELOG.md 取出标题行 `head`（`## <版本>`）之下的一节，标题各升
# 一级，并接起段落的折行：GitHub 在 Release 中把段落里的每个换行都显示为强制
# 换行，在仓库的 .md 文件中则当作空格。
#
# 只合并能确认是同一段落（包括列表项的首段）的相邻行。代码、表格、引用、分隔线、
# 链接定义、显式的强制换行，以及其他不能确认的行都保持原样：最多多显示一个换行，
# 不会改变结构。会使版本节的边界无法确认的写法则报错：HTML 块、没有闭合的代码块、
# 空的列表项。
# 块结构的规则见 https://github.github.com/gfm/。

# `s` 从第 `col` 列开始时，其中第一个非空白字符所在的列。
function indent(s, col,    i, c) {
  for (i = 1; (c = substr(s, i, 1)) == " " || c == "\t"; i++) col += c == " " ? 1 : 4 - col % 4
  return col
}

function fail(where, what) {
  print "::error::CHANGELOG.md " where what > "/dev/stderr"
  failed = 1
  exit 1
}

function emit(s) {
  if (inside) print s
  if (inside && s ~ /[^ \t]/) found = 1
}

# 输出攒下的块；`verbatim` 时逐行原样输出。
function flush(    i, out, text) {
  for (i = 1; i <= n; i++) {
    if (i > 1 && !verbatim && line[i - 1] !~ /(  |\\)$/) {
      text = line[i]
      sub(/^[ \t]+/, "", text)
      out = out " " text
    } else {
      if (i > 1) emit(out)
      out = line[i]
    }
  }
  if (n) emit(out)
  n = verbatim = 0
}

# 结束内容缩进大于 `col` 的列表项，返回结束的个数。
function close_items(col,    closed) {
  for (; depth && offset[depth] > col; depth--) closed++
  return closed + 0
}

# 所在列表项的内容缩进；不在列表项中时为 0。
function base() { return depth ? offset[depth] : 0 }

# 这一行可能不是普通的段落文字。`first` 表示它是段落的第一行。
function special(s, first) {
  return s ~ /^[>|<]/ || s ~ /^[-|:=*_+ \t]+$/ || s ~ /^#+([ \t]|$)/ ||
    s ~ /^([-+*]|[0-9]+[.)])([ \t]|$)/ || s ~ /^(```|~~~|\$\$)/ || s ~ /^\[\^[^\]]*\]:/ ||
    (first && s ~ /^\[/ && (s !~ /\]/ || s ~ /\]:/))
}

function is_item(s) {
  return s ~ /^([-+*]|[0-9]+[.)])([ \t]|$)/ && s !~ /^[-*_]([ \t]*[-*_])+[ \t]*$/
}

function is_fence(s) { return s ~ /^(```+[^`]*|~~~+.*)$/ }

function open_fence(s) {
  match(s, /^(`+|~+)/)
  fence = substr(s, 1, RLENGTH)
  fence_base = base()
  fence_line = NR
}

function unclosed() { fail("第 " fence_line " 行", "的代码块没有闭合") }

function check_html(s) {
  if (s ~ /^<[A-Za-z\/!?]/ && s !~ /^<[A-Za-z][A-Za-z0-9+.-]*:/)
    fail("第 " NR " 行", "以 HTML 开头，发布说明不支持")
}

# 目标一节之后的内容不再处理。
seen && !inside { next }

{
  text = $0
  sub(/^[ \t]+/, "", text)
  col = indent($0, 0)
}

# 代码块由同一字符、长度不小于开头的围栏结束。
fence != "" {
  if (text != "" && col < fence_base) unclosed()
  emit($0)
  sub(/[ \t]+$/, "", text)
  if (col - fence_base < 4 && index(text, fence) == 1 && (text ~ /^`+$/ || text ~ /^~+$/)) fence = ""
  next
}

text == "" { flush(); emit($0); next }

/^##[ \t]/ {
  flush()
  depth = 0
  inside = $0 == head
  if (inside) seen = 1
  next
}

/^#+[ \t]/ {
  flush()
  depth = 0
  sub(/^###/, "##")
  emit($0)
  next
}

{
  # 段落的续行可以任意缩进，不结束列表项。
  closed = !n || verbatim || special(text, 0) ? close_items(col) : 0
  code = col - base() >= 4
}

!code && is_fence(text) {
  flush()
  open_fence(text)
  emit($0)
  next
}

# 列表项，同一行可以有多层。大于 1 的编号与空的列表项不能打断段落。
!code && is_item(text) && (!n || closed || text ~ /^([-+*]|1[.)])[ \t]+[^ \t]/) {
  flush()
  do {
    match(text, /^([-+*]|[0-9]+[.)])/)
    col += RLENGTH
    text = substr(text, RLENGTH + 1)
    if (text ~ /^[ \t]*$/) fail("第 " NR " 行", "是空的列表项，发布说明不支持")
    offset[++depth] = indent(text, col)
    # 标记之后有五个以上的空格时，内容是缩进代码。
    if (offset[depth] - col > 4) {
      offset[depth] = col + 1
      verbatim = 1
    }
    col = offset[depth]
    sub(/^[ \t]+/, "", text)
  } while (!verbatim && is_item(text))
  if (!verbatim && is_fence(text)) {
    open_fence(text)
    emit($0)
    next
  }
  if (!verbatim) {
    check_html(text)
    verbatim = special(text, 1)
  }
  line[++n] = $0
  next
}

{
  if (!code) check_html(text)
  if (n ? special(text, 0) : code || special(text, 1)) verbatim = 1
  line[++n] = $0
}

END {
  if (failed) exit 1
  if (fence != "") unclosed()
  flush()
  if (!found) fail("没有 " head " 一节", "，或该节为空")
}
