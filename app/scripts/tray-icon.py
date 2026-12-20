"""Draws the menu bar icon: a tree, black on clear, 44 by 44 pixels.

macOS draws a template image in the menu bar's own color, so only the alpha
counts. Each pixel's alpha is the share of 16 samples inside the shape.

    uv run app/scripts/tray-icon.py
"""

import struct
import zlib
from pathlib import Path

SIZE = 44
SAMPLES = 4
OUT = Path(__file__).resolve().parent.parent / "src-tauri" / "icons" / "tray.png"

# The crown: overlapping circles, as (x, y, radius).
CROWN = [(22, 14, 10), (13.5, 20.5, 8), (30.5, 20.5, 8), (22, 23, 9)]
# The trunk: x from, x to, y from, y to.
TRUNK = (20, 24, 26, 39)


def inside(x: float, y: float) -> bool:
    if any((x - cx) ** 2 + (y - cy) ** 2 <= r * r for cx, cy, r in CROWN):
        return True
    x0, x1, y0, y1 = TRUNK
    return x0 <= x <= x1 and y0 <= y <= y1


def alpha(px: int, py: int) -> int:
    step = 1 / SAMPLES
    hits = sum(
        inside(px + (i + 0.5) * step, py + (j + 0.5) * step)
        for i in range(SAMPLES)
        for j in range(SAMPLES)
    )
    return round(255 * hits / SAMPLES**2)


def chunk(kind: bytes, data: bytes) -> bytes:
    body = kind + data
    return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))


def main() -> None:
    rows = b"".join(
        b"\x00" + b"".join(bytes((0, 0, 0, alpha(x, y))) for x in range(SIZE))
        for y in range(SIZE)
    )
    header = struct.pack(">IIBBBBB", SIZE, SIZE, 8, 6, 0, 0, 0)
    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )
    OUT.write_bytes(png)
    print(f"wrote {OUT.name}: {SIZE}x{SIZE}, {len(png)} bytes")


if __name__ == "__main__":
    main()
