#!/usr/bin/env python3
"""Render a short GIF from the real asciicast output (pyte + Pillow + ffmpeg)."""
import argparse
import json
from pathlib import Path
import subprocess
import tempfile

import pyte
from PIL import Image, ImageDraw, ImageFont
from tour_terminal import TourScreen

PALETTE = {
    "default": "#d9e1e8", "black": "#161b22", "red": "#ff7b72",
    "green": "#7ee787", "brown": "#d29922", "yellow": "#e3b341",
    "blue": "#79c0ff", "magenta": "#d2a8ff", "cyan": "#76e3ea",
    "white": "#d9e1e8", "brightblack": "#8b949e", "brightred": "#ffa198",
    "brightgreen": "#aff5b4", "brightyellow": "#f8e3a1", "brightblue": "#a5d6ff",
    "brightmagenta": "#e2c5ff", "brightcyan": "#b3f0ff", "brightwhite": "#ffffff",
}


def color(value, background=False):
    if value == "default" and background:
        return "#10151c"
    if value in PALETTE:
        return PALETTE[value]
    if len(value) == 6:
        return "#" + value
    raise ValueError(f"Unknown terminal color: {value}")


def render(screen, font, output):
    cw, ch = 9, 18
    image = Image.new("RGB", (screen.columns * cw + 24, screen.lines * ch + 24), "#10151c")
    draw = ImageDraw.Draw(image)
    for y in range(screen.lines):
        for x in range(screen.columns):
            cell = screen.buffer[y][x]
            fg, bg = color(cell.fg), color(cell.bg, True)
            if cell.reverse:
                fg, bg = bg, fg
            xx, yy = 12 + x * cw, 12 + y * ch
            if bg != "#10151c":
                draw.rectangle((xx, yy, xx + cw - 1, yy + ch - 1), fill=bg)
            if cell.data.strip():
                draw.text((xx, yy), cell.data, font=font, fill=fg)
                if cell.underscore:
                    draw.line((xx, yy + ch - 2, xx + cw - 1, yy + ch - 2), fill=fg)
    image.save(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cast", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--start", type=float, required=True)
    parser.add_argument("--duration", type=float, default=20)
    parser.add_argument("--font", default="/System/Library/Fonts/Menlo.ttc")
    args = parser.parse_args()
    values = [json.loads(line) for line in args.cast.read_text().splitlines()]
    header, events = values[0], values[1:]
    screen = TourScreen(header["width"], header["height"])
    stream = pyte.Stream(screen)
    font = ImageFont.truetype(args.font, 14)
    index = 0
    # Full ordered output is replayed before sampling; never fabricate TUI state.
    with tempfile.TemporaryDirectory(prefix="tour-frames-", dir=args.output.parent) as temp:
        for frame in range(round(args.duration * 4)):
            when = args.start + frame / 4
            while index < len(events) and events[index][0] <= when:
                if events[index][1] == "o":
                    stream.feed(events[index][2])
                elif events[index][1] == "r":
                    width, height = map(int, events[index][2].split("x"))
                    screen.resize(lines=height, columns=width)
                index += 1
            render(screen, font, Path(temp) / f"{frame:04d}.png")
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-framerate", "4", "-i",
                        str(Path(temp) / "%04d.png"), "-filter_complex",
                        "split[a][b];[a]palettegen=stats_mode=diff[p];[b][p]paletteuse=dither=none",
                        "-loop", "0", str(args.output)], check=True)
    print(f"Rendered {args.start:.3f}–{args.start + args.duration:.3f}s from {args.cast}")


if __name__ == "__main__":
    main()
