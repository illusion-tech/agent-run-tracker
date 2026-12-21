# 从标准输入的 CHANGELOG.md 取出标题行 `head`（`## <版本>`）之下的一节，标题各升
# 一级，并接起段落的折行：GitHub 在 Release 中把段落里的每个换行都显示为强制
# 换行，在仓库的 .md 文件中则当作空格。
#
# 只合并能确认是同一段落（包括列表项的首段）的相邻行。代码、表格、引用、分隔线、
# 链接定义、显式的强制换行，以及其他不能确认的行都保持原样：最多多显示一个换行，
# 不会改变结构。
#
# 一节到下一个从行首开始的 `## ` 标题为止；列表项、引用与代码中的同形文本不算。
# 会使一节的边界有歧义或无法确认的写法都报错，不猜测：
# - 不在列表项中、前面有空格的二级标题，以及节内的一级标题与下划线标题；
# - HTML 块、没有闭合的代码块、空的列表项；
# - 紧接在引用、表格等之后，又不能确认是否属于上面的块的行。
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
  n = verbatim = para = 0
}

# 单独成块的一行：标题或分隔线。
function emit_line() {
  flush()
  emit($0)
}

# 所在列表项的内容缩进；不在列表项中时为 0。
function base() { return depth ? offset[depth] : 0 }

# 这一行可能不是普通的段落文字。`first` 表示它是段落的第一行。
function special(s, first) {
  return s ~ /^[>|<]/ || s ~ /^[-|:=*_+ \t]+$/ || s ~ /^#+([ \t]|$)/ ||
    s ~ /^([-+*]|[0-9]+[.)])([ \t]|$)/ || s ~ /^(```|~~~|\$\$)/ || s ~ /^\[\^[^\]]*\]:/ ||
    (first && s ~ /^\[/ && (s !~ /\]/ || s ~ /\]:/))
}

# 标题的级别；不是标题时为 0。
function heading(s) {
  return match(s, /^#+/) && RLENGTH <= 6 && substr(s, RLENGTH + 1) ~ /^([ \t]|$)/ ? RLENGTH : 0
}

function is_rule(s) {
  gsub(/[ \t]/, "", s)
  return s ~ /^(---+|\*\*\*+|___+)$/
}

# 列表标记的长度；不是列表项时为 0。编号最多九位。
function marker(s) {
  return !is_rule(s) && match(s, /^([-+*]|[0-9]+[.)])/) && RLENGTH <= 10 &&
    substr(s, RLENGTH + 1) ~ /^([ \t]|$)/ ? RLENGTH : 0
}

function is_fence(s) { return s ~ /^(```+[^`]*|~~~+.*)$/ }

function open_fence(s) {
  match(s, /^(`+|~+)/)
  fence = substr(s, 1, RLENGTH)
  fence_base = base()
  fence_line = NR
}

function unclosed() { fail("第 " fence_line " 行", "的代码块没有闭合") }

function unsure() { fail("第 " NR " 行", "可能属于上一行的块，也可能另起一块；请在前面空一行") }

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

# 所属的列表项、是否另起一块。`para` 表示攒下的块可以确认是没有结束的段落，只有
# 它能确认有续行：续行可以任意缩进，不结束列表项。
{
  for (outer = depth; outer && offset[outer] > col; outer--);
  code = col - (outer ? offset[outer] : 0) >= 4
  underline = !code && n && outer == depth && text ~ /^(-+|=+)[ \t]*$/
  level = code ? 0 : heading(text)
  item = code ? 0 : marker(text)
  # 空的列表项与大于 1 的编号不能打断段落。
  if (item && n && outer == depth && text !~ /^([-+*]|0*1[.)])[ \t]+[^ \t]/) {
    if (!para) unsure()
    item = 0
  }
  start = !code && (level || item || is_rule(text) || is_fence(text) ||
    text ~ /^(>|\[\^[^] \t]+\]:)/)
  if (n && !para && (underline || !start && outer < depth)) unsure()
  if (!n || start) depth = outer
}

underline {
  if (inside && !depth) fail("第 " NR " 行", "使上一行成为标题；版本节中请用 ### 标题，分隔线前请空一行")
  verbatim = 1
  line[++n] = $0
  flush()
  next
}

level && !depth {
  if (level == 1 && inside) fail("第 " NR " 行", "是一级标题；版本节中请用 ### 或更低级的标题")
  if (level == 2 && col) fail("第 " NR " 行", "的 ## 标题前有空格；版本标题须从行首开始")
  if (level == 2) {
    flush()
    inside = $0 == head
    if (inside) seen = 1
    next
  }
  sub(/###/, "##")
}

level || start && !item && is_rule(text) { emit_line(); next }

start && is_fence(text) {
  flush()
  open_fence(text)
  emit($0)
  next
}

# 列表项，同一行可以有多层。
item {
  flush()
  do {
    col += item
    text = substr(text, item + 1)
    if (text ~ /^[ \t]*$/) fail("第 " NR " 行", "是空的列表项，发布说明不支持")
    offset[++depth] = indent(text, col)
    # 标记之后有五个以上的空格时，内容是缩进代码。
    if (offset[depth] - col > 4) {
      offset[depth] = col + 1
      verbatim = 1
    }
    col = offset[depth]
    sub(/^[ \t]+/, "", text)
  } while (!verbatim && (item = marker(text)))
  if (!verbatim && is_fence(text)) {
    open_fence(text)
    emit($0)
    next
  }
  if (!verbatim && (heading(text) || is_rule(text))) { emit_line(); next }
  if (!verbatim) {
    check_html(text)
    verbatim = special(text, 1)
  }
  para = !verbatim
  line[++n] = $0
  next
}

{
  if (!code) check_html(text)
  if (start) flush()
  if (!n) {
    verbatim = code || special(text, 1)
    para = !verbatim
  } else if (special(text, 0)) {
    verbatim = 1
    # 可能是表格的分隔行，段落到此结束。
    if (text ~ /^[-|: \t]+$/) para = 0
  }
  line[++n] = $0
}

END {
  if (failed) exit 1
  if (fence != "") unclosed()
  flush()
  if (!found) fail("没有 " head " 一节", "，或该节为空")
}
