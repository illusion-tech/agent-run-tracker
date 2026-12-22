"""Draw the README images from a real ART report.

Writes overview-light.svg, overview-dark.svg and report.svg for each language
beside this script, and checks that the text report in each README is the
complete output of the same query.

    git clone --depth 1 https://github.com/illusion-tech/laneflow-agent-runs.git <DIR>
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
COMMAND = f"$ art --repo {REPO} report task '{TASK}'"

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
        "omit": r"^(Requests|Cost basis|Pricelist|Pricing gaps) |active union$",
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
        "tokens": lambda n: f"{n // 10**6} M",
    },
    "zh-CN": {
        "readme": "README.zh-CN.md",
        "omit": r"^(请求|费用口径|价格表|定价缺口) |^ +活动区间并集",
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
        "tokens": lambda n: f"{n // 10**6 / 100:.2f} 亿",
    },
}

THEMES = {
    "light": dict(bg="#f5f8fa", bd="#bfced6", tick="#90a6b3", ln="#526d7f", ac="#00766b", tx="#192c36", sub="#4d6472", on="#ffffff", card="#ffffff", cbd="#748d9a", rule="#a9c0c9", warn="#8e4b00"),
    "dark": dict(bg="#14232c", bd="#38515f", tick="#405461", ln="#9cbdc8", ac="#76e2ce", tx="#f5fafc", sub="#a9c0ca", on="#10232d", card="#1d313c", cbd="#47606e", rule="#48616e", warn="#ffcd7e"),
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

    put(0, COMMAND, ["g"] + [None] * (len(COMMAND) - 1))
    for row, line in enumerate(lines, 1):
        colors = [None] * len(line)
        for pattern, color in SHARED_RULES + lang["rules"]:
            for match in re.finditer(pattern, line):
                colors[match.start():match.end()] = [color] * len(match.group())
        put(row, line, colors)

    width = round(max(map(cells, [COMMAND, *lines])) * CELL + 2 * PAD)
    height = TOP + len(lines) * LEADING + 20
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
            svg = OVERVIEW.format(**{**facts, **labels, **colors, "gap_x": lang["gap_x"]})
            (out / f"overview-{theme}.svg").write_text(svg, encoding="utf-8", newline="\n")
        (out / "report.svg").write_text(draw_report(fonts, lang, text, facts), encoding="utf-8", newline="\n")
        if f"```text\n{text}\n```" not in (ROOT / lang["readme"]).read_text(encoding="utf-8"):
            stale.append(lang["readme"])
    if stale:
        sys.exit(f"Images written. Update the text report and the figures in: {', '.join(stale)}")


if __name__ == "__main__":
    main()
