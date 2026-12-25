#!/usr/bin/env python3
"""Draw the app icon and everything that is made from it.

    python3 assets/generate_icon.py

writes, next to this file:

    AppIcon.icon      the drawing, as Icon Composer opens it
    Assets.car        what macOS 26 and later shows (light, dark, tinted and clear)
    AppIcon.icns      what earlier versions of macOS show
    AppIcon.ico       Windows
    logo_light.png, logo_dark.png    for the app itself

Needs Xcode 26 or later. The results are checked in, so building the app does not.
"""

import json
import math
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
ICTOOL = Path(
    "/Applications/Xcode.app/Contents/Applications/Icon Composer.app/Contents/Executables/ictool"
)

# Light, dark, and for the tinted and clear looks, where only the brightness counts.
PLATE = ("FFFFFF", "1C1C1E", "2C2C2E")
CHEVRON = ("1D1D1F", "F5F5F7", "FFFFFF")
CURSOR = ("FF5A1F", "FF6A33", "C7C7CC")

# On a canvas of 1024 that is all plate. macOS cuts the corners and adds the margin.
WEIGHT = 116  # of the strokes
REACH = 204  # how far the chevron goes up and down from its tip
LEFT, MIDDLE = 262, 512
CURSOR_LEFT, CURSOR_WIDTH, CURSOR_HEIGHT = 556, 246, 100
CORNER = 12


def outline(points: list[tuple[float, float]]) -> str:
    """A closed path through the points with slightly rounded corners."""
    path = ""
    for i, (x, y) in enumerate(points):
        ends = []
        for tx, ty in (points[i - 1], points[(i + 1) % len(points)]):
            length = math.hypot(tx - x, ty - y)
            part = min(CORNER, length / 2) / length
            ends.append((x + (tx - x) * part, y + (ty - y) * part))
        (ax, ay), (bx, by) = ends
        path += f"{'L' if path else 'M'}{ax:.2f} {ay:.2f}Q{x:.2f} {y:.2f} {bx:.2f} {by:.2f}"
    return path + "Z"


def shapes() -> dict[str, str]:
    half = WEIGHT / math.sqrt(2) / 2
    top, bottom = MIDDLE - REACH, MIDDLE + REACH
    chevron = [
        (LEFT, top - half),
        (LEFT + REACH + half, MIDDLE),
        (LEFT, bottom + half),
        (LEFT - half, bottom),
        (LEFT + REACH - half, MIDDLE),
        (LEFT - half, top),
    ]
    # The cursor stands on the line that the chevron ends on.
    right, base = CURSOR_LEFT + CURSOR_WIDTH, bottom + half
    cursor = [
        (CURSOR_LEFT, base - CURSOR_HEIGHT),
        (right, base - CURSOR_HEIGHT),
        (right, base),
        (CURSOR_LEFT, base),
    ]
    return {"chevron": outline(chevron), "cursor": outline(cursor)}


def fills(colors: tuple[str, str, str]) -> list[dict]:
    def fill(color: str) -> dict:
        channels = (int(color[i : i + 2], 16) / 255 for i in (0, 2, 4))
        return {"solid": "srgb:" + ",".join(f"{c:.5f}" for c in channels) + ",1.00000"}

    light, dark, tinted = colors
    return [
        {"value": fill(light)},
        {"appearance": "dark", "value": fill(dark)},
        {"appearance": "tinted", "value": fill(tinted)},
    ]


def write_document(path: Path) -> None:
    (path / "Assets").mkdir(parents=True, exist_ok=True)
    groups = []
    for name, shape in shapes().items():
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" '
            f'viewBox="0 0 1024 1024"><path d="{shape}"/></svg>\n'
        )
        (path / "Assets" / f"{name}.svg").write_text(svg)
        colors = CHEVRON if name == "chevron" else CURSOR
        layer = {
            "name": name,
            "image-name": f"{name}.svg",
            "glass": True,
            "fill-specializations": fills(colors),
        }
        groups.append(
            {
                "layers": [layer],
                "specular": True,
                "shadow": {"kind": "neutral", "opacity": 0.35},
                "translucency": {"enabled": False, "value": 0.5},
            }
        )
    document = {
        "fill-specializations": fills(PLATE),
        "groups": groups,
        "supported-platforms": {"squares": ["macOS"]},
    }
    (path / "icon.json").write_text(json.dumps(document, indent=2) + "\n")


def run(*command: object) -> None:
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{command[0]} failed:\n{done.stdout}{done.stderr}")


def render(icon: Path, out: Path, size: int, rendition: str = "Default") -> None:
    run(
        ICTOOL, icon, "--export-image", "--output-file", out, "--platform", "macOS",
        "--rendition", rendition, "--width", size, "--height", size, "--scale", 1,
    )  # fmt: skip


def write_ico(icon: Path, out: Path, work: Path) -> None:
    images = []
    for size in (16, 24, 32, 48, 64, 128, 256):
        png = work / f"ico-{size}.png"
        render(icon, png, size)
        images.append((size, png.read_bytes()))
    offset = 6 + 16 * len(images)
    directory = struct.pack("<HHH", 0, 1, len(images))
    for size, data in images:
        side = size % 256  # 0 stands for 256
        directory += struct.pack("<BBBBHHII", side, side, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    out.write_bytes(directory + b"".join(data for _, data in images))


def main() -> None:
    if not ICTOOL.exists():
        sys.exit("Icon Composer was not found: this needs Xcode 26 or later.")
    icon = HERE / "AppIcon.icon"
    write_document(icon)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        run(
            "xcrun", "actool", icon, "--compile", work, "--app-icon", "AppIcon",
            "--platform", "macosx", "--target-device", "mac",
            "--minimum-deployment-target", "13.0",
            "--output-partial-info-plist", work / "partial.plist",
        )  # fmt: skip
        for name in ("Assets.car", "AppIcon.icns"):
            shutil.copyfile(work / name, HERE / name)
        write_ico(icon, HERE / "AppIcon.ico", work)
    render(icon, HERE / "logo_light.png", 256)
    render(icon, HERE / "logo_dark.png", 256, "Dark")
    print("Icon written to", HERE)


if __name__ == "__main__":
    main()
