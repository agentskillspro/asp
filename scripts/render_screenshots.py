# /// script
# requires-python = ">=3.10"
# dependencies = ["rich>=13"]
# ///
"""Render captured `asp` terminal output (scripts/screenshots.sh) as SVG windows.

    uv run --script scripts/render_screenshots.py <captures dir> <out dir> <cli HOME>

Each capture is the raw pty output of one command. It is rendered verbatim:
ANSI styling kept, carriage returns resolved as a terminal would, and the
isolated HOME the CLI ran under shown as `~`.
"""
import sys
from pathlib import Path

from rich.console import Console
from rich.text import Text

WIDTH = 92


def terminal_lines(raw: str) -> str:
    """Resolve \\r the way a terminal does: a bare \\r rewinds the line."""
    out = []
    for line in raw.replace("\r\n", "\n").split("\n"):
        if "\r" in line:
            line = line.split("\r")[-1]
        out.append(line)
    return "\n".join(out).rstrip("\n")


def main() -> int:
    cap, out_dir, home = Path(sys.argv[1]), Path(sys.argv[2]), sys.argv[3]
    out_dir.mkdir(parents=True, exist_ok=True)
    for row in (cap / "manifest.tsv").read_text().splitlines():
        name, title, cmdline, rc = row.split("\t")
        raw = (cap / f"{name}.out").read_text(encoding="utf-8", errors="replace")
        body = terminal_lines(raw).replace(home, "~")
        console = Console(record=True, width=WIDTH, force_terminal=True, color_system="truecolor",
                          file=open("/dev/null", "w"))
        prompt = Text()
        prompt.append("$ ", style="bold #7aa2f7")
        prompt.append(cmdline, style="bold")
        console.print(prompt)
        console.print(Text.from_ansi(body), overflow="fold")
        svg = console.export_svg(title=f"asp · {title}", font_aspect_ratio=0.6)
        (out_dir / f"{name}.svg").write_text(svg, encoding="utf-8")
        print(f"  {name}.svg  ({title}; exit {rc})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
