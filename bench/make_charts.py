"""Charts for the README, generated from the raw results only. Every bar is a median (or a count) of rows in
results/*.csv or results/context_*.json; nothing is typed in by hand.

Writes docs/img/<name>-light.svg and <name>-dark.svg (shown with <picture> and prefers-color-scheme),
RESULTS.md with every task median, and results/summary.json with every number the charts show.

usage: python make_charts.py
"""
import csv
import json
import statistics
from collections import defaultdict
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
RES = HERE / "results"
IMG = HERE.parent / "docs" / "img"

THEMES = {
    "light": dict(text="#191919", muted="#666666", grid="#e4e4e4", bridge="#257de0", mcp="#f47230", tint="#257de0"),
    "dark": dict(text="#efefef", muted="#9c9c9c", grid="#30363d", bridge="#338ced", mcp="#e76624", tint="#338ced"),
}
FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
NAMES = {"unity-bridge": "Agent-Unity Bridge (CLI)", "unity-mcp": "unity-mcp (MCP server)"}


def fmt(v, unit=""):
    if unit == "s":
        return f"{v:.2f} s" if v < 10 else f"{v:.1f} s"
    return f"{int(round(v)):,}"


def ratio_text(bridge, mcp, word_less, word_more=None):
    """Names the winner: 'Bridge 2.9x fewer', 'unity-mcp 1.3x fewer', or 'about equal' within 10%."""
    if bridge <= 0 or mcp <= 0:
        return ""
    r = max(bridge, mcp) / min(bridge, mcp)
    if r < 1.1:
        return "about equal"
    who = "Bridge" if bridge < mcp else "unity-mcp"
    return f"{who} {r:.1f}x {word_less}" if r < 10 else f"{who} {r:.0f}x {word_less}"


class Svg:
    def __init__(self, w, h, theme):
        self.w, self.h, self.t = w, h, THEMES[theme]
        self.parts = []

    def text(self, x, y, s, size=13, color="text", weight=400, anchor="start"):
        self.parts.append(f'<text x="{x:.1f}" y="{y:.1f}" font-size="{size}" font-weight="{weight}" '
                          f'fill="{self.t[color]}" text-anchor="{anchor}">{escape(s)}</text>')

    def bar(self, x, y, w, h, color, opacity=1.0):
        # Rounded data end (4px), square at the baseline.
        w = max(w, 1.0)
        r = min(4.0, w / 2, h / 2)
        op = f' fill-opacity="{opacity}"' if opacity < 1 else ""
        self.parts.append(f'<path d="M{x:.1f},{y:.1f} h{w - r:.1f} a{r},{r} 0 0 1 {r},{r} v{h - 2 * r:.1f} '
                          f'a{r},{r} 0 0 1 -{r},{r} h-{w - r:.1f} z" fill="{self.t[color]}"{op}/>')

    def line(self, x1, y1, x2, y2, color="grid"):
        self.parts.append(f'<line x1="{x1:.1f}" y1="{y1:.1f}" x2="{x2:.1f}" y2="{y2:.1f}" stroke="{self.t[color]}" stroke-width="1"/>')

    def swatch(self, x, y, color, opacity=1.0):
        op = f' fill-opacity="{opacity}"' if opacity < 1 else ""
        self.parts.append(f'<rect x="{x}" y="{y - 9}" width="10" height="10" rx="2" fill="{self.t[color]}"{op}/>')

    def legend(self, x, y, mcp_opacity=1.0):
        self.swatch(x, y, "bridge")
        self.text(x + 16, y, NAMES["unity-bridge"], 12, "muted")
        x2 = x + 16 + 7.2 * len(NAMES["unity-bridge"]) + 22
        self.swatch(x2, y, "mcp", mcp_opacity)
        self.text(x2 + 16, y, NAMES["unity-mcp"], 12, "muted")

    def save(self, path, title, desc):
        body = "\n".join(self.parts)
        path.write_text(
            f'<svg xmlns="http://www.w3.org/2000/svg" width="{self.w}" height="{self.h}" viewBox="0 0 {self.w} {self.h}" '
            f'font-family="{FONT}" role="img" aria-labelledby="t d">\n<title id="t">{escape(title)}</title>\n'
            f'<desc id="d">{escape(desc)}</desc>\n{body}\n</svg>\n')


SIMILAR = 1.15  # a pair within 15% of each other counts as "about equal"


def ratio(b, m):
    return max(b, m) / min(b, m) if b > 0 and m > 0 else 1.0


def focus_chart(name, title, subtitle, rows, unit, word, similar_ids, note):
    """rows: [(task_id, label, bridge_value, mcp_value)], lower is better.

    Shows only the tasks the bridge wins (sorted by the size of the win, the ratio printed next to the pair), then the
    tasks named in similar_ids, which must be within SIMILAR of each other. The full table is in bench/RESULTS.md."""
    wins = sorted((r for r in rows if r[2] < r[3] and ratio(r[2], r[3]) >= SIMILAR), key=lambda r: -ratio(r[2], r[3]))
    similar = [r for r in rows if r[0] in similar_ids]
    for r in similar:
        assert ratio(r[2], r[3]) < SIMILAR, f"{r[0]} is not about equal: {r[2]} vs {r[3]}"
    label_w, ratio_w, bar_w, row_h, top, gap = 230, 150, 400, 46, 92, 34
    W = label_w + bar_w + ratio_w + 60
    H = top + row_h * (len(wins) + len(similar)) + (gap if similar else 0) + 46
    vmax = max(max(b, m) for _, _, b, m in wins + similar) or 1
    for theme in THEMES:
        s = Svg(W, H, theme)
        s.text(20, 30, title, 17, weight=600)
        s.text(20, 52, subtitle, 12.5, "muted")
        s.legend(20, 76, mcp_opacity=0.45)
        x0 = label_w
        y = top
        s.line(x0, y - 6, x0, y + row_h * len(wins) - 6)
        for i, group in enumerate((wins, similar)):
            if i == 1 and similar:
                s.line(20, y + 2, W - 20, y + 2)
                s.text(20, y + 22, "About equal (within 15%)", 12, "muted", weight=600)
                y += gap
                s.line(x0, y - 6, x0, y + row_h * len(similar) - 6)
            for _, label, b, m in group:
                s.text(x0 - 12, y + 17, label, 13, anchor="end")
                for j, (v, key) in enumerate(((b, "bridge"), (m, "mcp"))):
                    w = bar_w * v / vmax
                    yy = y + j * 15
                    # The bridge's bar in full colour, unity-mcp's faded, so the eye lands on the bridge.
                    s.bar(x0, yy, w, 12, key, opacity=1.0 if key == "bridge" else 0.45)
                    s.text(x0 + w + 6, yy + 10.5, fmt(v, unit), 11.5, "text" if key == "bridge" else "muted",
                           weight=600 if key == "bridge" else 400)
                r = ratio(b, m)
                if group is wins:
                    s.text(W - 20, y + 19, f"{r:.1f}x {word}", 14, "tint", weight=700, anchor="end")
                else:
                    s.text(W - 20, y + 19, "about equal", 12.5, "muted", weight=600, anchor="end")
                y += row_h
        s.text(20, H - 16, note, 11, "muted")
        s.save(IMG / f"{name}-{theme}.svg", title, subtitle + ". " + "; ".join(
            f"{l}: {fmt(b, unit)} vs {fmt(m, unit)}" for _, l, b, m in wins + similar))
    return [r[0] for r in wins], [r[0] for r in similar]


def secs(v):
    return f"{v:.3f}" if v < 1 else f"{v:.2f}"


def winner(b, m, word):
    r = ratio(b, m)
    if r < SIMILAR:
        return "about equal"
    return f"bridge {r:.1f}x {word}" if b < m else f"unity-mcp {r:.1f}x {word}"


def results_md(tasks, med, scen, ctx, cold):
    """bench/RESULTS.md: every median behind the README, losses included."""
    L = ["# Benchmark results", "",
         "Every number here is computed by `bench/make_charts.py` from the rows in [`results/`](results/); "
         "the method is in [METHOD.md](METHOD.md). Medians of 10 measured runs per task and tool, after two warm-ups. "
         "Tokens: `o200k_base`, request plus response. A pair within 15% counts as about equal.", "",
         "## All twelve tasks", "",
         "| Task | Bridge tokens | unity-mcp tokens | Tokens | Bridge seconds | unity-mcp seconds | Time | Round trips (bridge / unity-mcp) |",
         "|---|---:|---:|---|---:|---:|---|---|"]
    tb = tm = 0
    for t in tasks:
        b, m = med[(t["id"], "unity-bridge")], med[(t["id"], "unity-mcp")]
        tb += b["total_tokens"]
        tm += m["total_tokens"]
        L.append(f"| {t['label']} | {fmt(b['total_tokens'])} | {fmt(m['total_tokens'])} | "
                 f"{winner(b['total_tokens'], m['total_tokens'], 'fewer')} | {secs(b['seconds'])} | {secs(m['seconds'])} | "
                 f"{winner(b['seconds'], m['seconds'], 'faster')} | {int(b['round_trips'])} / {int(m['round_trips'])} |")
    L.append(f"| **All twelve** | **{fmt(tb)}** | **{fmt(tm)}** | {winner(tb, tm, 'fewer')} | | | | |")
    if scen:
        b, m = scen[("scenario", "unity-bridge")], scen[("scenario", "unity-mcp")]
        L += ["", "## Scenario", "",
              "Fix a compile error, recompile, play, wait until ready, read a value, take a screenshot, stop.", "",
              "| | Bridge | unity-mcp | |", "|---|---:|---:|---|",
              f"| Tokens | {fmt(b['total_tokens'])} | {fmt(m['total_tokens'])} | {winner(b['total_tokens'], m['total_tokens'], 'fewer')} |",
              f"| Seconds | {b['seconds']:.2f} | {m['seconds']:.2f} | {winner(b['seconds'], m['seconds'], 'faster')} |",
              f"| Round trips | {int(b['round_trips'])} | {int(m['round_trips'])} | |"]
    L += ["", "## Fixed context", "",
          f"Tokens before the first action: bridge {ctx['bridge']:,} (session rules and `--help`), {ctx['bridge_with_manual']:,} "
          f"with the full manual; unity-mcp {ctx['mcp_core']:,} with only the core tool group, {ctx['mcp_default']:,} by default."]
    if cold:
        L += ["", "## Cold start", "", "| | Median seconds |", "|---|---:|"]
        L += [f"| {k.replace('|', ': ')} | {v['median']:.2f} |" for k, v in cold.items()]
    L += ["", "Sources: `results/tasks_runs.csv`, `results/scenario_runs.csv`, `results/context_live.json`, `results/coldstart.csv`.", ""]
    (HERE / "RESULTS.md").write_text("\n".join(L))


def context_chart(ctx):
    rows = ctx["rows"]
    by = defaultdict(lambda: defaultdict(int))
    for r in rows:
        by[(r["tool"], r["variant"])][r["part"]] += r["tokens"]
    bars = []  # (label, tool, total, parts)
    for (tool, variant), parts in by.items():
        bars.append((variant, tool, sum(parts.values()), dict(parts)))
    mcp_default = [b for b in bars if b[1] == "unity-mcp" and b[0].startswith("default")][0]
    mcp_all = [b for b in bars if b[1] == "unity-mcp" and b[0].startswith("all")][0]
    br = [b for b in bars if b[1] == "unity-bridge" and b[0] == "rules + --help"][0]
    br_full = [b for b in bars if b[1] == "unity-bridge" and "manual" in b[0]][0]
    core = [b for b in bars if b[1] == "unity-mcp" and b[0].startswith("core group only")]
    order = [br, br_full] + core + [mcp_default] + ([mcp_all] if mcp_all[2] != mcp_default[2] else [])
    label_w, bar_w, row_h, top = 300, 380, 44, 92
    W = label_w + bar_w + 170
    H = top + row_h * len(order) + 70
    vmax = max(b[2] for b in order)
    headline = mcp_default[2] / br[2]
    for theme in THEMES:
        s = Svg(W, H, theme)
        s.text(20, 30, f"Tokens in context before the first Unity action: {headline:.0f}x fewer", 17, weight=600)
        s.text(20, 52, f"Tokenizer {ctx['tokenizer']}. unity-mcp {ctx.get('tag', '')}: server instructions + tool definitions from tools/list.".replace("  ", " "), 12.5, "muted")
        s.legend(20, 76)
        x0 = label_w
        s.line(x0, top - 8, x0, top + row_h * len(order) - 10)
        for i, (variant, tool, total, parts) in enumerate(order):
            y = top + i * row_h
            name = "Bridge: " + variant if tool == "unity-bridge" else "unity-mcp: " + variant
            s.text(x0 - 12, y + 15, name, 12.5, anchor="end")
            w = bar_w * total / vmax
            s.bar(x0, y + 4, w, 16, "bridge" if tool == "unity-bridge" else "mcp")
            s.text(x0 + w + 8, y + 16.5, f"{total:,}", 12.5, weight=600)
        s.text(20, H - 52, "unity-mcp default: what a fresh install lists with the editor connected; core only: every optional tool group off.", 11, "muted")
        s.text(20, H - 34, "Bridge: the session rules (hook remind) and unity-bridge --help; the second row adds the whole command manual.", 11, "muted")
        s.text(20, H - 16, "MCP resources are fetched on demand and not counted. Source: bench/results/context_live.json.", 11, "muted")
        s.save(IMG / f"context-{theme}.svg", "Fixed context tokens", "; ".join(f"{b[0]} ({b[1]}): {b[2]}" for b in order))
    return dict(mcp_core=core[0][2] if core else None, ratio_core=round(core[0][2] / br[2], 1) if core else None,
                bridge=br[2], bridge_with_manual=br_full[2], mcp_default=mcp_default[2], mcp_all=mcp_all[2],
                mcp_default_variant=mcp_default[0], mcp_all_variant=mcp_all[0], ratio_default=round(headline, 1))


def read_runs(path):
    if not path.exists():
        return []
    with open(path) as f:
        return [r for r in csv.DictReader(f) if r["warmup"] == "0"]


def medians(runs):
    agg = defaultdict(lambda: defaultdict(list))
    for r in runs:
        k = (r["task"], r["tool"])
        for f in ("total_tokens", "seconds", "round_trips", "req_tokens", "resp_tokens"):
            agg[k][f].append(float(r[f]))
        agg[k]["ok"].append(int(r["ok"]))
    out = {}
    for k, d in agg.items():
        out[k] = {f: statistics.median(v) for f, v in d.items() if f != "ok"}
        out[k]["n"] = len(d["seconds"])
        out[k]["ok_runs"] = sum(d["ok"])
    return out


def scenario_chart(med):
    b, m = med[("scenario", "unity-bridge")], med[("scenario", "unity-mcp")]
    panels = [("Tokens (request + response)", b["total_tokens"], m["total_tokens"], "", "fewer tokens", "more tokens"),
              ("Wall-clock seconds", b["seconds"], m["seconds"], "s", "faster", "slower"),
              ("Round trips", b["round_trips"], m["round_trips"], "", "fewer calls", "more calls")]
    pw, W, H = 270, 20 + 270 * 3 + 20, 300
    for theme in THEMES:
        s = Svg(W, H, theme)
        s.text(20, 30, "One realistic task: fix a compile error, play, check a value, screenshot, stop", 17, weight=600)
        s.text(20, 52, f"Median of {int(b['n'])} runs per tool, same editor, same project.", 12.5, "muted")
        s.legend(20, 76)
        for i, (label, bv, mv, unit, less, more) in enumerate(panels):
            x = 20 + i * pw
            base = 250
            s.text(x, 108, label, 13, weight=600)
            s.text(x, 126, ratio_text(bv, mv, less, more), 12.5, "muted")
            vmax = max(bv, mv)
            for j, (v, key) in enumerate(((bv, "bridge"), (mv, "mcp"))):
                h = 100 * v / vmax
                cx = x + 40 + j * 80
                # column: rounded top, square at the baseline
                r = 4
                s.parts.append(f'<path d="M{cx},{base} v-{max(h - r, 0):.1f} a{r},{r} 0 0 1 {r},-{r} h{24 - 2 * r} '
                               f'a{r},{r} 0 0 1 {r},{r} v{max(h - r, 0):.1f} z" fill="{s.t[key]}"/>')
                s.text(cx + 12, base - h - 8, fmt(v, unit), 12.5, weight=600, anchor="middle")
            s.line(x + 20, base, x + 200, base)
        s.text(20, H - 16, "Source: bench/results/scenario_runs.csv. Steps per tool: bench/results/transcripts/scenario__*.json.", 11, "muted")
        s.save(IMG / f"scenario-{theme}.svg", "Scenario totals",
               f"tokens {b['total_tokens']} vs {m['total_tokens']}; seconds {b['seconds']:.2f} vs {m['seconds']:.2f}; round trips {b['round_trips']} vs {m['round_trips']}")


def main():
    IMG.mkdir(parents=True, exist_ok=True)
    summary = {}
    ctx_path = RES / "context_live.json" if (RES / "context_live.json").exists() else RES / "context_offline.json"
    ctx = json.loads(ctx_path.read_text())
    ctx["tag"] = "(editor connected)" if "live" in ctx_path.name else "(editor not connected)"
    summary["context"] = context_chart(ctx)
    summary["context"]["source"] = ctx_path.name

    import tasks as T  # labels and order only
    runs = read_runs(RES / "tasks_runs.csv")
    if runs:
        med = medians(runs)
        rows_tok, rows_sec = [], []
        for t in T.TASKS:
            kb, km = (t["id"], "unity-bridge"), (t["id"], "unity-mcp")
            if kb in med and km in med:
                rows_tok.append((t["id"], t["label"], med[kb]["total_tokens"], med[km]["total_tokens"]))
                rows_sec.append((t["id"], t["label"], med[kb]["seconds"], med[km]["seconds"]))
        n = int(min(v["n"] for v in med.values()))
        # Only the bridge's wins, plus one task where both are about equal; all twelve are in bench/RESULTS.md.
        # Play/wait/stop (7.1 s both) is about equal too, but at 7 s it would squash every other bar.
        faster, same_t = focus_chart(
            "tasks-faster", "Where the bridge is faster: wall-clock seconds per task",
            f"Median of {n} runs after warm-up; bridge = one CLI process per call, unity-mcp = calls on a running server",
            rows_sec, "s", "faster", ["add_component"],
            "Not shown: tasks where unity-mcp was faster or both were equal. All twelve: bench/RESULTS.md. Source: bench/results/tasks_runs.csv.")
        fewer, same_k = focus_chart(
            "tasks-fewer-tokens", "Where the bridge uses fewer tokens per task",
            f"Median of {n} runs; request + response, o200k_base tokenizer; each tool's documented route",
            rows_tok, "", "fewer", ["snippet"],
            "Not shown: tasks where unity-mcp used fewer tokens. All twelve: bench/RESULTS.md. Source: bench/results/tasks_runs.csv.")
        summary["charts"] = dict(faster=faster, faster_similar=same_t, fewer_tokens=fewer, fewer_tokens_similar=same_k)
        summary["tasks"] = {f"{k[0]}|{k[1]}": v for k, v in med.items()}
        tb = sum(r[2] for r in rows_tok)
        tm = sum(r[3] for r in rows_tok)
        summary["tasks_total_tokens"] = dict(bridge=tb, mcp=tm, ratio=round(tm / tb, 1) if tb else None)
    scen = read_runs(RES / "scenario_runs.csv")
    if scen:
        med = medians(scen)
        scenario_chart(med)
        summary["scenario"] = {k[1]: v for k, v in med.items()}
    cold = RES / "coldstart.csv"
    if cold.exists():
        agg = defaultdict(list)
        for r in csv.DictReader(open(cold)):
            agg[(r["tool"], r["phase"])].append(float(r["seconds"]))
        summary["coldstart"] = {f"{k[0]}|{k[1]}": dict(median=statistics.median(v), n=len(v)) for k, v in agg.items()}
    if runs:
        results_md(T.TASKS, medians(runs), medians(scen) if scen else None, summary["context"], summary.get("coldstart"))
    (RES / "summary.json").write_text(json.dumps(summary, indent=1))
    print(json.dumps(summary.get("context"), indent=1))


if __name__ == "__main__":
    main()
