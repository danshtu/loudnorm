#!/usr/bin/env python3
"""Where a window appeared between two screenshots (linux-p6-e2e.sh).

Usage: e2e-find-window.py BEFORE.png AFTER.png [IGNORE_X IGNORE_Y IGNORE_W IGNORE_H]
Prints "x y w h": the bounding box of the rows and columns with many
changed pixels (changed by more than 60 in some channel and light in AFTER:
window content, not the dark shadow around it). Isolated changes (the
pointer) are ignored, and so is the optional IGNORE rectangle (a window
already on screen, whose look changes when it loses the focus). Needs
ImageMagick (`magick`).
"""

import subprocess
import sys

MIN_PER_LINE = 40


def rgb(path):
    size = subprocess.run(
        ["magick", "identify", "-format", "%w %h", path],
        check=True, capture_output=True, text=True,
    ).stdout.split()
    w, h = int(size[0]), int(size[1])
    data = subprocess.run(
        ["magick", path, "-depth", "8", "rgb:-"], check=True, capture_output=True
    ).stdout
    return w, h, data


def main():
    w, h, before = rgb(sys.argv[1])
    w2, h2, after = rgb(sys.argv[2])
    assert (w, h) == (w2, h2), "screenshots differ in size"
    ix, iy, iw, ih = (int(v) for v in sys.argv[3:7]) if len(sys.argv) > 6 else (0, 0, 0, 0)
    rows = [0] * h
    cols = [0] * w
    for y in range(h):
        row = y * w * 3
        for x in range(w):
            if ix <= x < ix + iw and iy <= y < iy + ih:
                continue
            i = row + x * 3
            a = after[i:i + 3]
            if min(a) < 150:
                continue
            b = before[i:i + 3]
            if max(abs(a[0] - b[0]), abs(a[1] - b[1]), abs(a[2] - b[2])) <= 60:
                continue
            rows[y] += 1
            cols[x] += 1
    ys = [y for y, n in enumerate(rows) if n >= MIN_PER_LINE]
    xs = [x for x, n in enumerate(cols) if n >= MIN_PER_LINE]
    if not xs or not ys:
        sys.exit("no new window found")
    print(xs[0], ys[0], xs[-1] - xs[0] + 1, ys[-1] - ys[0] + 1)


main()
