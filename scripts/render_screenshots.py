#!/usr/bin/env python3
"""Render captured `asp` terminal output (scripts/screenshots.sh) as SVG windows.

    python3 scripts/render_screenshots.py <captures dir> <out dir> <cli HOME>

Each capture is the raw pty output of one command, rendered verbatim: carriage
returns resolved as a terminal would, ANSI escapes dropped (asp prints plain
text), long lines soft-wrapped at the capture width as the terminal did, and
the isolated HOME the CLI ran under shown as `~`. Nothing is cut.

Plain SVG text with xml:space="preserve" and no clip paths: GitHub serves the
images through <img>, so no web fonts load and the system monospace font is
used; clip paths sized to a line would cut off underscores and descenders.
Standard library only.
"""
import html
import re
import sys
from pathlib import Path

ANSI = re.compile(r"\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07]*\x07")

FONT = 14            # px
CHAR_W = FONT * 0.6  # monospace advance
LINE_H = 20
PAD_X, PAD_TOP, PAD_BOTTOM = 18, 46, 16
TERM_COLS = 92      # the pty width scripts/screenshots.sh captures at (COLS)

BG, FG = "#1e1f29", "#e6e6e6"
PROMPT, TITLE = "#8be9fd", "#c9cbd8"
DOTS = ("#ff5f57", "#febc2e", "#28c840")
# Both spellings: browsers honour the CSS property, older renderers xml:space.
PRE = 'xml:space="preserve" style="white-space:pre"'


def terminal_lines(raw: str) -> list[str]:
    """Resolve CR the way a terminal does and drop ANSI escapes."""
    out = []
    for line in ANSI.sub("", raw).replace("\r\n", "\n").split("\n"):
        if "\r" in line:
            line = line.split("\r")[-1]
        out.append(line.rstrip())
    while out and not out[-1]:
        out.pop()
    while out and not out[0]:
        out.pop(0)
    return out


def soft_wrap(lines: list[str]) -> list[str]:
    """Wrap at TERM_COLS cells, as the terminal the output was captured on did."""
    out = []
    for line in lines:
        while display_width(line) > TERM_COLS:
            cut, w = 0, 0
            for i, c in enumerate(line):
                w += display_width(c)
                if w > TERM_COLS:
                    break
                cut = i + 1
            out.append(line[:cut])
            line = line[cut:]
        out.append(line)
    return out


def display_width(s: str) -> int:
    # Emoji in the scan report take two terminal cells.
    return sum(2 if ord(c) >= 0x1F000 or 0x2600 <= ord(c) < 0x2800 else 1 for c in s)


def render(title: str, cmdline: str, lines: list[str]) -> str:
    # A terminal window is one fixed width; lines are already wrapped to it.
    cols = max([TERM_COLS, display_width(cmdline) + 2] + [display_width(l) for l in lines])
    width = int(PAD_X * 2 + cols * CHAR_W)
    height = PAD_TOP + (1 + len(lines)) * LINE_H + PAD_BOTTOM
    e = html.escape
    mono = "ui-monospace,SFMono-Regular,Menlo,Consolas,'DejaVu Sans Mono','Liberation Mono',monospace"
    sans = "-apple-system,'Segoe UI',Helvetica,Arial,sans-serif"
    parts = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" '
        f'viewBox="0 0 {width} {height}" role="img" aria-label="{e(title)}: $ {e(cmdline)}">',
        f'<rect width="{width}" height="{height}" rx="10" fill="{BG}"/>',
        *(f'<circle cx="{20 + i * 20}" cy="18" r="6" fill="{c}"/>' for i, c in enumerate(DOTS)),
        f'<text x="{width / 2}" y="23" text-anchor="middle" fill="{TITLE}" font-family="{e(sans)}" '
        f'font-size="13" font-weight="600">{e(title)}</text>',
        f'<g font-family="{e(mono)}" font-size="{FONT}">',
        f'<text x="{PAD_X}" y="{PAD_TOP + FONT}" {PRE}><tspan fill="{PROMPT}" font-weight="bold">$ </tspan>'
        f'<tspan fill="{FG}" font-weight="bold">{e(cmdline)}</tspan></text>',
    ]
    for i, line in enumerate(lines, start=1):
        if line:
            parts.append(f'<text x="{PAD_X}" y="{PAD_TOP + FONT + i * LINE_H}" fill="{FG}" {PRE}>{e(line)}</text>')
    parts += ["</g>", "</svg>"]
    return "\n".join(parts) + "\n"


def main() -> int:
    cap, out_dir, home = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    out_dir.mkdir(parents=True, exist_ok=True)
    for row in (cap / "manifest.tsv").read_text().splitlines():
        name, title, cmdline, rc = row.split("\t")
        raw = (cap / f"{name}.out").read_text(encoding="utf-8", errors="replace").replace(home, "~")
        svg = render(f"asp · {title}", cmdline, soft_wrap(terminal_lines(raw)))
        (out_dir / f"{name}.svg").write_text(svg, encoding="utf-8")
        print(f"  {name}.svg  ({title}; exit {rc})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
