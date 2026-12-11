"""The social-preview banner (1280x640): docs/img/banner.svg and, if cairosvg is installed, banner.png.
The numbers come from results/summary.json and the terminal lines from a recorded transcript; nothing typed in.

usage: python make_banner.py
"""
import json
from pathlib import Path
from xml.sax.saxutils import escape

HERE = Path(__file__).resolve().parent
RES = HERE / "results"
IMG = HERE.parent / "docs" / "img"
FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', Helvetica, Arial, sans-serif"
MONO = "'SFMono-Regular', Menlo, Consolas, 'DejaVu Sans Mono', 'Liberation Mono', monospace"


def main():
    s = json.loads((RES / "summary.json").read_text())
    ctx = s["context"]
    stats = [(f"{ctx['ratio_default']:.0f}x", "fewer tokens in context", "than unity-mcp's tool list")]
    if "tasks_total_tokens" in s and s["tasks_total_tokens"]["ratio"]:
        stats.append((f"{s['tasks_total_tokens']['ratio']:.1f}x", "fewer tokens", f"over {len(set(k.split('|')[0] for k in s['tasks']))} common tasks"))
    if "scenario" in s:
        b, m = s["scenario"]["unity-bridge"], s["scenario"]["unity-mcp"]
        stats.append((f"{m['total_tokens'] / b['total_tokens']:.1f}x", "fewer tokens", "for a fix, play, check, screenshot job"))
    steps = json.loads((RES / "transcripts" / "scenario__unity-bridge.json").read_text())
    term = []
    for st in steps[1:]:
        term.append("$ " + st["request"].replace("/path/to/BenchProject/Captures/", ""))
        lines = st["response"].splitlines()
        term.append(lines[-1].strip() if st["request"].startswith("unity-bridge get") else lines[0])
    term = term[:12]
    p = []
    p.append('<rect width="1280" height="640" fill="#0d1117"/>')
    p.append('<rect x="0" y="0" width="1280" height="6" fill="#338ced"/>')
    p.append(f'<text x="72" y="140" font-size="64" font-weight="700" fill="#f0f6fc">Agent-Unity Bridge</text>')
    p.append(f'<text x="72" y="192" font-size="28" fill="#9da7b3">The Unity editor, driven from the shell by AI agents.</text>')
    p.append(f'<text x="72" y="230" font-size="28" fill="#9da7b3">One small CLI. No schema in context. Compact text out.</text>')
    y = 330
    for big, line1, line2 in stats:
        p.append(f'<text x="72" y="{y}" font-size="44" font-weight="700" fill="#58a6ff">{escape(big)}</text>')
        p.append(f'<text x="250" y="{y - 16}" font-size="22" fill="#f0f6fc">{escape(line1)}</text>')
        p.append(f'<text x="250" y="{y + 12}" font-size="20" fill="#9da7b3">{escape(line2)}</text>')
        y += 92
    # terminal with a recorded command and its real output
    x0, y0, w, h = 640, 280, 590, 300
    p.append(f'<rect x="{x0}" y="{y0}" width="{w}" height="{h}" rx="12" fill="#161b22" stroke="#30363d"/>')
    for i, c in enumerate(("#ff5f56", "#ffbd2e", "#27c93f")):
        p.append(f'<circle cx="{x0 + 22 + i * 20}" cy="{y0 + 20}" r="6" fill="{c}"/>')
    for i, line in enumerate(term):
        color = "#f0f6fc" if line.startswith("$") else "#8b949e"
        line = line if len(line) <= 62 else line[:61] + "…"
        p.append(f'<text x="{x0 + 20}" y="{y0 + 52 + i * 20.5}" font-family="{MONO}" font-size="14" fill="{color}" xml:space="preserve">{escape(line)}</text>')
    p.append(f'<text x="72" y="600" font-size="18" fill="#6e7681">Measured against unity-mcp v10.3.0, Unity 6000.3. Method and raw data in bench/.</text>')
    svg = (f'<svg xmlns="http://www.w3.org/2000/svg" width="1280" height="640" viewBox="0 0 1280 640" font-family="{FONT}">\n'
           + "\n".join(p) + "\n</svg>\n")
    IMG.mkdir(parents=True, exist_ok=True)
    (IMG / "banner.svg").write_text(svg)
    try:
        import cairosvg
        cairosvg.svg2png(bytestring=svg.encode(), write_to=str(IMG / "banner.png"))
    except ImportError:
        print("cairosvg not installed: banner.png not written")
    print("wrote", IMG / "banner.svg")


if __name__ == "__main__":
    main()
