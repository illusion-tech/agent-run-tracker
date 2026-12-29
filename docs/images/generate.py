"""Draw the README images from a real ART report.

Writes the overview, the data flow and the terminal report for each language
beside this script, and checks that the text report in each README is the
complete output of the same query.

    git clone https://github.com/illusion-tech/laneflow-agent-runs.git <DIR>
    git -C <DIR> switch --detach 3ab8b05dc3e64a6ed220f5bfb900636e795d752a8209e7a55d0900a9b0231222
    pip install fonttools
    python docs/images/generate.py --data-repo <DIR> --font <Sarasa-SuperTTC.ttc>

The terminal picture holds glyph outlines of Sarasa Term SC (SIL Open Font
License 1.1, https://github.com/be5invis/Sarasa-Gothic), in which a Chinese
character is exactly two Latin cells wide. It looks the same without the font.
"""

import argparse
import json
import re
import subprocess
import sys
import unicodedata
from pathlib import Path

from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTCollection

HERE = Path(__file__).resolve().parent
ROOT = HERE.parent.parent
REPO = "agent-run-tracker"
TASK = "gh:illusion-tech/agent-run-tracker#135"
# The command of "Try it" in the READMEs, on two lines to keep the picture narrow.
COMMAND = [f"$ art --repo {REPO} --data-repo laneflow-agent-runs \\", f"    report task '{TASK}'"]

# Report colors: b, c and w are bold, as in `paint` of src/report.rs.
COLORS = {"b": "#7aa8ff", "c": "#5fd7d7", "w": "#f0c060", "g": "#7fd98f", None: "#dbe4ea"}
SHARED_RULES = [
    (r"^ART", "c"),
    (r"^!", "w"),
    (r"(?<=/ )partial$", "w"),
    (r"(?<=└─ )\S+$", "w"),
]

LANGS = {
    "en": {
        "readme": "README.md",
        # Lines left out of the picture. The README has the complete text.
        "omit": (
            r"^(Metrics|Member work|Member gaps|Requests|Request results|"
            r"Cost basis|Pricelist|Pricing gaps) |active union$"
        ),
        "rules": [
            (r"(?<=^ART  /  )TASK", "b"),
            (r"^(RUNS|ACTIVITY)(?= ─)", "b"),
            (r"\[UNCERTAIN\]", "w"),
            (r"unknown(?= total$)", "w"),
        ],
        "report_title": "ART work item report in a terminal",
        "report_desc": "The real report of agent-run-tracker issue 135. Both runs succeeded with gaps in their records. Observed: {input:,} input tokens, {output:,} output tokens, an estimated {cost:.7f} USD and {rounds} rework rounds.",
        "title": "ART turns the logs, commits and issue of one work item into a report",
        "desc": "ART combines the logs of two Claude Code runs, {commits} Git commits and issue 135 into a report: at least {millions} million tokens, an estimated cost of at least {cost:.2f} USD, {rounds} rework rounds, and gaps in the logs.",
        "logs": "Agent logs",
        "logs_sub": "Claude Code, {runs} runs",
        "commits_label": "Git commits",
        "commits_sub": "{commits} commits",
        "item": "Work item",
        "report": "Work item report",
        "tokens_label": "Tokens",
        "cost_label": "Estimated cost",
        "rework": "PR rework",
        "rounds": "{rounds} rounds",
        "records": "Log records",
        "gaps": "Gaps",
        "gap_x": 642,
        "flow_title": "What stays on your computer and what you can publish",
        "flow_desc": "On your computer, ART selects and redacts local logs and writes run records as JSONL files, which local reports read. It keeps token counts, models, tool names, times and statuses, and stores no prompts, replies, tool arguments or local paths. Records reach a shared data repository only when you run art publish.",
        "computer": "Your computer",
        "local_logs": "Local logs",
        "local_logs_sub": "never changed",
        "redact": "select, redact",
        "run_records": "Run records",
        "run_records_sub": "JSONL files",
        "local_report": "Local report",
        "local_report_sub": "works offline",
        "kept": "Kept",
        "kept_1": "Token counts, models,",
        "kept_2": "tool names, times, status",
        "dropped": "Not stored",
        "dropped_1": "Prompts, replies,",
        "dropped_2": "tool arguments, local paths",
        "remote_area": "Remote",
        "remote_area_sub": "Publishing is optional",
        "remote": "Shared data repository",
        "remote_sub": "Receives only redacted records",
        "publish_1": "No record is uploaded until",
        "publish_2": "you run this command",
        "tokens": lambda n: f"{n // 10**6} M",
    },
    "zh-CN": {
        "readme": "README.zh-CN.md",
        "omit": r"^(指标完整度|按成员归属|归属缺口|请求|请求结果|费用口径|价格表|定价缺口) |^ +活动区间并集",
        "rules": [
            (r"(?<=^ART  /  )工作项", "b"),
            (r"^(运行|活动)(?= ─)", "b"),
            (r"\[覆盖情况不确定\]", "w"),
            (r"未知$", "w"),
        ],
        "report_title": "终端中的 ART 工作项报告",
        "report_desc": "agent-run-tracker issue #135 的真实报告：两次 Run 均成功但记录有缺口，已观测输入 {input:,} Token、输出 {output:,} Token，估算费用 {cost:.7f} 美元，{rounds} 轮返工。",
        "title": "ART 把一个工作项的日志、提交和 issue 汇成一份报告",
        "desc": "两次 Claude Code 运行的日志、{commits} 次 Git 提交和 issue #135 经 ART 汇成工作项报告：Token 至少 {tokens}，估算费用至少 {cost:.2f} 美元，返工 {rounds} 轮，日志记录有缺口。",
        "logs": "Agent 日志",
        "logs_sub": "Claude Code，{runs} 次",
        "commits_label": "Git 提交",
        "commits_sub": "{commits} 次提交",
        "item": "工作项",
        "report": "工作项报告",
        "tokens_label": "Token",
        "cost_label": "估算费用",
        "rework": "评审返工",
        "rounds": "{rounds} 轮",
        "records": "日志记录",
        "gaps": "有缺口",
        "gap_x": 626,
        "flow_title": "哪些数据留在你的电脑上，哪些可以发布",
        "flow_desc": "在你的电脑上，ART 对本地日志筛选并脱敏，写成 JSONL 运行记录，供本地报告读取。保留 Token 数、模型、工具名称、时间和状态；不写入提示词、回复正文、工具参数和本机路径。只有运行 art publish 时，记录才会推送到共享数据仓。",
        "computer": "你的电脑",
        "local_logs": "本地日志",
        "local_logs_sub": "不会改动",
        "redact": "筛选与脱敏",
        "run_records": "运行记录",
        "run_records_sub": "JSONL 文件",
        "local_report": "本地报告",
        "local_report_sub": "无需联网",
        "kept": "保留",
        "kept_1": "Token 数、模型、",
        "kept_2": "工具名称、时间、状态",
        "dropped": "不写入",
        "dropped_1": "提示词、回复正文、",
        "dropped_2": "工具参数、本机路径",
        "remote_area": "远端",
        "remote_area_sub": "发布是可选的",
        "remote": "共享数据仓",
        "remote_sub": "只接收脱敏后的记录",
        "publish_1": "运行这条命令之前，",
        "publish_2": "不会上传任何记录",
        "tokens": lambda n: f"{n // 10**6 / 100:.2f} 亿",
    },
}

THEMES = {
    "light": dict(bg="#f5f8fa", bd="#bfced6", tick="#90a6b3", ln="#526d7f", ac="#00766b", tx="#192c36", sub="#4d6472", on="#ffffff", card="#ffffff", cbd="#748d9a", rule="#a9c0c9", warn="#8e4b00", panel="#ebf4f3", acbg="#dcefec", warnbg="#fdf3e1"),
    "dark": dict(bg="#14232c", bd="#38515f", tick="#405461", ln="#9cbdc8", ac="#76e2ce", tx="#f5fafc", sub="#a9c0ca", on="#10232d", card="#1d313c", cbd="#47606e", rule="#48616e", warn="#ffcd7e", panel="#182c35", acbg="#1f4a49", warnbg="#2c2b26"),
}

OVERVIEW = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 280" width="760" height="280" role="img" xml:lang="{lang}" aria-labelledby="title desc">
  <title id="title">{title}</title>
  <desc id="desc">{desc}</desc>
  <rect x="1" y="1" width="758" height="278" rx="14" fill="{bg}" stroke="{bd}" stroke-width="2"/>
  <g fill="none" stroke="{tick}" stroke-width="1.4">
    <path d="M16 20h9m-4.5-4.5v9M16 260h9m-4.5-4.5v9M735 20h9m-4.5-4.5v9M735 260h9m-4.5-4.5v9"/>
    <path d="M250 60h14c30 0 14 80 44 80M250 220h14c30 0 14-80 44-80M250 140h60" stroke="{ln}" stroke-width="2"/>
    <path d="M396 140h42m-9-8 9 8-9 8" stroke="{ac}" stroke-width="3"/>
  </g>
  <g fill="none" stroke="{ac}" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round">
    <rect x="36" y="46" width="32" height="28" rx="5"/>
    <path d="m43 55 5 5-5 5m10 0h7"/>
    <circle cx="52" cy="140" r="8"/><path d="M35 140h9m16 0h9"/>
    <circle cx="52" cy="220" r="14"/><circle cx="52" cy="220" r="3" fill="{ac}"/>
  </g>
  <g font-family="Arial,'Microsoft YaHei','PingFang SC','Noto Sans CJK SC',sans-serif" fill="{tx}" font-size="21">
    <text x="86" y="56">{logs}</text>
    <text x="86" y="136">{commits_label}</text>
    <text x="86" y="216">{item}</text>
    <g fill="{sub}" font-size="15">
      <text x="86" y="79">{logs_sub}</text>
      <text x="86" y="159">{commits_sub}</text>
      <text x="86" y="239">issue #135</text>
    </g>
    <circle cx="353" cy="140" r="43" fill="{ac}"/>
    <text x="353" y="149" text-anchor="middle" font-size="26" font-weight="bold" fill="{on}">ART</text>
    <rect x="452" y="28" width="272" height="224" rx="10" fill="{card}" stroke="{cbd}" stroke-width="1.5"/>
    <text x="474" y="64" font-size="22" font-weight="bold">{report}</text>
    <text x="702" y="64" font-size="16" text-anchor="end" fill="{sub}">#135</text>
    <path d="M474 80h228" stroke="{rule}" stroke-width="1.5"/>
    <g font-size="17" fill="{sub}">
      <text x="474" y="112">{tokens_label}</text>
      <text x="474" y="146">{cost_label}</text>
      <text x="474" y="180">{rework}</text>
      <text x="474" y="226">{records}</text>
    </g>
    <g font-size="19" font-weight="bold" text-anchor="end">
      <text x="702" y="112">≥ {tokens}</text>
      <text x="702" y="146">≥ ${cost:.2f}</text>
      <text x="702" y="180">{rounds}</text>
      <text x="702" y="226" fill="{warn}">{gaps}</text>
    </g>
    <path d="M474 198h228" stroke="{rule}" stroke-width="1.5" stroke-dasharray="4 4"/>
    <circle cx="{gap_x}" cy="220" r="8" fill="none" stroke="{warn}" stroke-width="2"/>
    <path d="M{gap_x} 212a8 8 0 0 0 0 16Z" fill="{warn}"/>
  </g>
</svg>
"""

FLOW = """<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 760 418" width="760" height="418" role="img" xml:lang="{lang}" aria-labelledby="title desc">
  <title id="title">{flow_title}</title>
  <desc id="desc">{flow_desc}</desc>
  <rect x="1" y="1" width="758" height="416" rx="14" fill="{bg}" stroke="{bd}" stroke-width="2"/>

  <!-- Areas: the computer and the remote -->
  <rect x="20" y="20" width="720" height="250" rx="12" fill="{panel}" stroke="{ac}" stroke-width="1.5"/>
  <rect x="20" y="302" width="720" height="96" rx="12" fill="{warnbg}" stroke="{warn}" stroke-width="1.5" stroke-dasharray="6 5"/>

  <!-- Cards -->
  <g fill="{card}" stroke="{cbd}" stroke-width="1.2">
    <rect x="36" y="62" width="154" height="62" rx="8"/>
    <rect x="392" y="62" width="154" height="62" rx="8"/>
    <rect x="570" y="62" width="154" height="62" rx="8"/>
    <rect x="392" y="328" width="332" height="58" rx="8" stroke="{warn}"/>
    <path d="M44 148h239l8-8 8 8h127a8 8 0 0 1 8 8v90a8 8 0 0 1-8 8H44a8 8 0 0 1-8-8v-90a8 8 0 0 1 8-8Z"/>
  </g>
  <rect x="214" y="62" width="154" height="62" rx="8" fill="{ac}"/>
  <path d="M235 162v78" stroke="{rule}"/>

  <!-- Icon tiles -->
  <g fill="{acbg}">
    <rect x="46" y="77" width="32" height="32" rx="7"/>
    <rect x="402" y="77" width="32" height="32" rx="7"/>
    <rect x="580" y="77" width="32" height="32" rx="7"/>
  </g>
  <rect x="224" y="77" width="32" height="32" rx="7" fill="{on}" fill-opacity=".18"/>
  <rect x="402" y="341" width="32" height="32" rx="7" fill="{warnbg}"/>

  <!-- Icons, drawn on a 20 unit grid -->
  <g fill="none" stroke="{ac}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
    <path transform="translate(36 32)" d="M3.5 3.5h13v9h-13zM1.5 16h17"/>
    <path transform="translate(52 83)" d="m4 5.5 4.5 4.5L4 14.5M10.5 14.5H16"/>
    <path transform="translate(408 83)" d="M4.5 2.5h7.5l3.5 3.5v11.5h-11zM7.5 9.5h5M7.5 13h5"/>
    <path transform="translate(586 83)" d="M3 17h14M5.5 13.5v-3M10 13.5v-9M14.5 13.5v-6"/>
    <path transform="translate(230 83)" d="M10 2.5 16 4.5v5c0 4-2.5 6.700-6 8-3.5-1.300-6-4-6-8v-5zM7.300 10l2 2 3.5-4" stroke="{on}"/>
    <g stroke="{warn}">
      <path transform="translate(36 340)" d="M6 15.5a4 4 0 0 1-.4-8 5 5 0 0 1 9.5 1.100 3.5 3.5 0 0 1-.6 6.900z"/>
      <path transform="translate(408 347)" d="M3.5 5c0-1.5 3-2.5 6.5-2.5s6.5 1 6.5 2.5-3 2.5-6.5 2.5S3.5 6.5 3.5 5zM3.5 5v10c0 1.5 3 2.5 6.5 2.5s6.5-1 6.5-2.5V5M3.5 10c0 1.5 3 2.5 6.5 2.5s6.5-1 6.5-2.5"/>
    </g>
  </g>

  <!-- Kept and not stored -->
  <circle cx="60" cy="174" r="9" fill="{ac}"/>
  <path d="m56 174.2 2.800 2.800 5.200-5.600" fill="none" stroke="{on}" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/>
  <circle cx="259" cy="174" r="9" fill="{warn}"/>
  <path d="m256 171 6 6m0-6-6 6" fill="none" stroke="{on}" stroke-width="1.8" stroke-linecap="round"/>

  <!-- Flow -->
  <g fill="none" stroke="{ac}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round">
    <path d="M195 93h14m-5-5 5 5-5 5M373 93h14m-5-5 5 5-5 5M551 93h14m-5-5 5 5-5 5"/>
    <path d="M469 130v191m-6-6 6 6 6-6" stroke="{warn}"/>
  </g>
  <rect x="486" y="164" width="122" height="28" rx="6" fill="{warnbg}" stroke="{warn}" stroke-width="1.2"/>

  <g font-family="Arial,'Microsoft YaHei','PingFang SC','Noto Sans CJK SC',sans-serif" fill="{tx}" font-size="13">
    <g font-size="15" font-weight="bold">
      <text x="64" y="47" fill="{ac}">{computer}</text>
      <text x="88" y="90">{local_logs}</text>
      <text x="266" y="90" fill="{on}">ART</text>
      <text x="444" y="90">{run_records}</text>
      <text x="622" y="90">{local_report}</text>
      <text x="76" y="179">{kept}</text>
      <text x="275" y="179">{dropped}</text>
      <text x="64" y="346" fill="{warn}">{remote_area}</text>
      <text x="444" y="354">{remote}</text>
    </g>
    <text x="52" y="207">{kept_1}</text>
    <text x="52" y="229">{kept_2}</text>
    <text x="251" y="207">{dropped_1}</text>
    <text x="251" y="229">{dropped_2}</text>
    <g font-size="12.5" fill="{sub}">
      <text x="88" y="109">{local_logs_sub}</text>
      <text x="266" y="109" fill="{on}">{redact}</text>
      <text x="444" y="109">{run_records_sub}</text>
      <text x="622" y="109">{local_report_sub}</text>
      <text x="486" y="213">{publish_1}</text>
      <text x="486" y="232">{publish_2}</text>
      <text x="64" y="366">{remote_area_sub}</text>
      <text x="444" y="373">{remote_sub}</text>
    </g>
    <text x="547" y="182.5" text-anchor="middle" font-size="14" font-family="Consolas,Menlo,'DejaVu Sans Mono',monospace" fill="{warn}">art publish</text>
  </g>
</svg>
"""

SIZE, CELL, LEADING, PAD, TOP = 15, 7.5, 23, 24, 64


def cells(text):
    return sum(2 if unicodedata.east_asian_width(c) in "WF" else 1 for c in text)


def art(options, *args):
    out = subprocess.run(
        [options.art, "--repo", REPO, "--data-repo", options.data_repo, *args, "report", "task", TASK],
        check=True, capture_output=True, encoding="utf-8",
    )
    return out.stdout.rstrip()


def load_fonts(path):
    names = {"Sarasa Term SC": "r", "Sarasa Term SC Regular": "r", "Sarasa Term SC Bold": "b"}
    fonts = {}
    for font in TTCollection(path, lazy=True).fonts:
        weight = names.get(font["name"].getDebugName(4))
        if weight:
            fonts[weight] = font
    if len(fonts) != 2:
        sys.exit(f"{path} does not hold Sarasa Term SC Regular and Bold")
    return fonts


def draw_report(fonts, lang, text, facts):
    lines = [line for line in text.split("\n") if not re.search(lang["omit"], line)]
    glyphs, body = {}, []

    def glyph(char, weight):
        if (char, weight) not in glyphs:
            font = fonts[weight]
            name = font.getBestCmap()[ord(char)]
            scale = SIZE / font["head"].unitsPerEm
            advance = font["hmtx"][name][0] * scale
            assert abs(advance - cells(char) * CELL) < 0.01, f"{char!r} is not on the cell grid"
            glyph_set = font.getGlyphSet()
            pen = SVGPathPen(glyph_set, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
            glyph_set[name].draw(TransformPen(pen, (scale, 0, 0, -scale, 0, 0)))
            glyphs[char, weight] = (f"{weight}{ord(char):x}", pen.getCommands())
        return glyphs[char, weight][0]

    def put(row, line, colors):
        x, groups = 0, {}
        for char, color in zip(line, colors):
            if char != " ":
                weight = "b" if color in ("b", "c", "w") else "r"
                groups.setdefault(color, []).append((x, glyph(char, weight)))
            x += cells(char)
        for color, uses in groups.items():
            marks = "".join(f'<use href="#{i}" x="{PAD + c * CELL:g}" y="{TOP + row * LEADING}"/>' for c, i in uses)
            body.append(f'  <g fill="{COLORS[color]}">{marks}</g>')

    for row, line in enumerate(COMMAND):
        put(row, line, ["g" if char == "$" else None for char in line])
    for row, line in enumerate(lines, len(COMMAND)):
        colors = [None] * len(line)
        for pattern, color in SHARED_RULES + lang["rules"]:
            for match in re.finditer(pattern, line):
                colors[match.start():match.end()] = [color] * len(match.group())
        put(row, line, colors)

    width = round(max(map(cells, [*COMMAND, *lines])) * CELL + 2 * PAD)
    height = TOP + (len(COMMAND) + len(lines) - 1) * LEADING + 20
    paths = "\n".join(f'    <path id="{i}" d="{d}"/>' for i, d in glyphs.values())
    return f"""<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 {width} {height}" width="{width}" height="{height}" role="img" xml:lang="{facts['lang']}" aria-labelledby="title desc">
  <title id="title">{lang['report_title']}</title>
  <desc id="desc">{lang['report_desc'].format(**facts)}</desc>
  <!-- Glyph outlines: Sarasa Term SC, SIL Open Font License 1.1 -->
  <defs>
{paths}
  </defs>
  <rect x="1" y="1" width="{width - 2}" height="{height - 2}" rx="10" fill="#111b21" stroke="#3b4d58" stroke-width="1.5"/>
  <path d="M1.75 36V11a9.25 9.25 0 0 1 9.25-9.25h{width - 22}a9.25 9.25 0 0 1 9.25 9.25v25Z" fill="#1f2d36"/>
  <circle cx="22" cy="19" r="6" fill="#ff5f57"/><circle cx="42" cy="19" r="6" fill="#febc2e"/><circle cx="62" cy="19" r="6" fill="#28c840"/>
""" + "\n".join(body) + "\n</svg>\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--data-repo", required=True, help="checkout of laneflow-agent-runs")
    parser.add_argument("--font", required=True, help="Sarasa font collection (.ttc)")
    parser.add_argument("--art", default="art", help="art executable")
    options = parser.parse_args()

    fonts = load_fonts(options.font)
    data = json.loads(art(options, "--json"))
    stale = []
    for code, lang in LANGS.items():
        facts = {
            "lang": code,
            "input": data["observed_input_tokens"],
            "output": data["observed_output_tokens"],
            "cost": data["observed_estimated_cost_usd"],
            "rounds": data["pr_rework"]["observed_rounds"],
            "runs": data["total_runs"],
            "commits": sum(run["commit_count"] for run in data["runs"]),
        }
        facts["tokens"] = lang["tokens"](facts["input"] + facts["output"])
        facts["millions"] = (facts["input"] + facts["output"]) // 10**6
        text = art(options, "--lang", code)
        labels = {k: v.format(**facts) for k, v in lang.items() if isinstance(v, str)}
        out = HERE / code
        for theme, colors in THEMES.items():
            values = {**facts, **labels, **colors, "gap_x": lang["gap_x"]}
            for name, template in (("overview", OVERVIEW), ("data-flow", FLOW)):
                svg = template.format(**values)
                (out / f"{name}-{theme}.svg").write_text(svg, encoding="utf-8", newline="\n")
        (out / "report.svg").write_text(draw_report(fonts, lang, text, facts), encoding="utf-8", newline="\n")
        if f"```text\n{text}\n```" not in (ROOT / lang["readme"]).read_text(encoding="utf-8"):
            stale.append(lang["readme"])
    if stale:
        sys.exit(f"Images written. Update the text report and the figures in: {', '.join(stale)}")


if __name__ == "__main__":
    main()
