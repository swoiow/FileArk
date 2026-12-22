"""Draws rexplorer's icon (a neutral flat folder: amber tab, blue body) into crates/app/app.ico.

    python -I scripts/make-icon.py [dest.ico]

Standard library only. From 32 px up the shapes are outlines on a 256-unit grid, filled by even-odd scan lines with a
vertical colour ramp and averaged down, so every size is drawn directly. 16, 20 and 24 px (the title bar and taskbar
at 100 to 150 % display scale) are hand-placed pixel maps that keep the R's counter and gaps open by at least one
pixel. Sizes 16-64 are 32-bit BMP entries, 256 is PNG.
"""

import struct
import sys
import zlib
from math import ceil, cos, pi, sin


SIZES = (16, 20, 24, 32, 40, 48, 64, 256)


def shape(*nodes):
    """Move, lines and cubic curves on a 256 unit grid."""
    pts = [nodes[0]]
    for p in nodes[1:]:
        if len(p) == 2:
            pts.append(p)
        else:
            a, b = pts[-1]
            c, d, e, f, g, h = p
            for k in range(1, 25):
                v = k / 24
                u = 1 - v
                pts.append(
                    (
                        a * u**3 + 3 * c * u * u * v + 3 * e * u * v * v + g * v**3,
                        b * u**3 + 3 * d * u * u * v + 3 * f * u * v * v + h * v**3,
                    )
                )
    return pts


def box(x, y, w, h, r):
    return [
        (cx + r * cos(k * pi / 32), cy + r * sin(k * pi / 32))
        for cx, cy, start in [
            (x + w - r, y + h - r, 0),
            (x + r, y + h - r, 16),
            (x + r, y + r, 32),
            (x + w - r, y + r, 48),
        ]
        for k in range(start, start + 17)
    ]


def render(n):
    # Even-odd scan conversion with vertical colour ramps, then area-average RGBA.
    samples = 8 if n < 64 else 4
    side = n * samples
    scale = side / 256
    canvas = [[None] * side for _ in range(side)]

    def ink(colors, *paths):
        rgb = [bytes.fromhex(c) for c in colors.split()]
        edges = [[] for _ in range(side)]
        for path in paths:
            for (x, y), (xx, yy) in zip(path, path[1:] + path[:1], strict=False):
                if y == yy:
                    continue
                start, stop = sorted((ceil(y * scale - 0.5), ceil(yy * scale - 0.5)))
                for j in range(max(start, 0), min(side, stop)):
                    cross = x * scale + (xx - x) * (j + 0.5 - y * scale) / (yy - y)
                    edges[j].append(max(0, min(side, ceil(cross - 0.5))))
        active = [j for j, row in enumerate(edges) if row]
        if not active:
            return
        for j in active:
            t = (j - active[0]) / max(1, active[-1] - active[0]) * (len(rgb) - 1)
            lo = min(int(t), len(rgb) - 2)
            color = (
                rgb[0]
                if len(rgb) == 1
                else bytes(round(a + (b - a) * (t - lo)) for a, b in zip(rgb[lo], rgb[lo + 1], strict=False))
            )
            xs = sorted(edges[j])
            for left, right in zip(xs[::2], xs[1::2], strict=False):
                canvas[j][left:right] = [color] * (right - left)

    paint(ink, n)
    rows = []
    for y in range(0, side, samples):
        row = []
        for x in range(0, side, samples):
            block = [p for line in canvas[y : y + samples] for p in line[x : x + samples] if p]
            count = len(block)
            row.append(
                tuple(round(sum(c) / count) for c in zip(*block, strict=False)) + (round(255 * count / samples**2),)
                if count
                else (0, 0, 0, 0)
            )
        rows.append(row)
    return rows


def png(n, rows):
    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body))

    raw = b"".join(b"\0" + bytes(v for p in row for v in p) for row in rows)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", n, n, 8, 6, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 9))
        + chunk(b"IEND", b"")
    )


def dib(n, rows):
    head = struct.pack("<IiiHHIIiiII", 40, n, n * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    bits = b"".join(bytes((b, g, r, a)) for line in reversed(rows) for r, g, b, a in line)
    mask = b"".join(
        sum((a == 0) << (32 * ((n + 31) // 32) - 1 - x) for x, (_, _, _, a) in enumerate(line)).to_bytes(
            4 * ((n + 31) // 32), "big"
        )
        for line in reversed(rows)
    )
    return head + bits + mask


def main(dst):
    table = bytearray(struct.pack("<HHH", 0, 1, len(SIZES)))
    data = bytearray()
    for n in SIZES:
        rows = small(n) if n in GRIDS else render(n)
        entry = png(n, rows) if n == 256 else dib(n, rows)
        table.extend(
            struct.pack("<BBBBHHII", n % 256, n % 256, 0, 0, 1, 32, len(entry), 6 + 16 * len(SIZES) + len(data))
        )
        data.extend(entry)
    with open(dst, "wb") as f:
        f.write(table + data)
    print(f"{dst}: sizes {list(SIZES)}, {len(table) + len(data)} bytes")


def paint(ink, n):
    # A flat folder, no letterform: amber tab behind, blue body, lighter top edge where the folder opens.
    ink("F7C948", box(28, 60, 116, 56, 13))
    ink("245B9C", box(28, 88, 200, 112, 16))
    ink(
        "2E7CD6",
        shape((28, 108), (28, 104), (28, 95, 35, 88, 44, 88), (212, 88), (221, 88, 228, 95, 228, 104), (228, 108)),
    )


# Hand-placed grids: y the amber tab, s the folder's top edge, u the blue body.
GRIDS = {
    16: """................
................
..yyyyyy........
..yyyyyy........
..yyyyyy........
..sssssssssss...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
..uuuuuuuuuuu...
................
................
................""",
    20: """....................
....................
...yyyyyyyy.........
...yyyyyyyy.........
...yyyyyyyy.........
...yyyyyyyy.........
...ssssssssssssss...
...ssssssssssssss...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
...uuuuuuuuuuuuuu...
....................
....................
....................
....................""",
    24: """........................
........................
....yyyyyyyyyy..........
....yyyyyyyyyy..........
....yyyyyyyyyy..........
....yyyyyyyyyy..........
....yyyyyyyyyy..........
....ssssssssssssssss....
....ssssssssssssssss....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
....uuuuuuuuuuuuuuuu....
........................
........................
........................
........................
........................
........................""",
}


def small(n):
    lines = GRIDS[n].splitlines()
    assert len(lines) == n and all(len(line) == n for line in lines), f"{n} px grid is not {n} by {n}"
    colors = {"y": "F7C948", "s": "2E7CD6", "u": "245B9C"}
    return [[(*bytes.fromhex(colors[c]), 255) if c != "." else (0, 0, 0, 0) for c in line] for line in lines]


if __name__ == "__main__":
    main(sys.argv[1] if len(sys.argv) > 1 else "crates/app/app.ico")
