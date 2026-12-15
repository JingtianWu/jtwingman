#!/usr/bin/env python3
"""Draw JT's agent cursor, the ordinary arrow pointer in JT's colours: the dotLottie source of its
cua-driver theme, and the images of Sources/JTWingmanComputerUse/Resources. After a change here, or
of the driver JT pins, build the theme JT.app carries with that driver and the `cua-cursor-theme`
beside it in its release:

    python3 build_jt_cursor.py /tmp/jt.lottie ../../Sources/JTWingmanComputerUse/Resources
    cua-driver cursor-theme build /tmp/jt.lottie --output com.jtwingman.cursor.cua-theme
    cua-driver cursor-theme preview com.jtwingman.cursor.cua-theme --output /tmp/jt-preview
"""

import json
import math
from pathlib import Path
import struct
import sys
from zipfile import ZipFile
from zipfile import ZipInfo
import zlib

THEME_ID = "com.jtwingman.cursor"
CANVAS = 128
FPS = 30
# The images are for a window 126 points wide, and have two pixels to the point.
ARTWORK = 252
# The driver paints the canvas 42 points wide.
UNITS_PER_PIXEL = CANVAS / 42 / 2
# The pointer's tip: in the images' pixels, where `SoftwareCursorGlyphMetrics.tipAnchor` has it,
# and on the canvas, where the pointer is centred.
ARTWORK_TIP = (116, 118)
HOTSPOT = (52, 38)

GOLD = (184, 155, 98)
LIGHT_GOLD = (228, 205, 152)
BODY = (36, 33, 29)
RIM = (30, 26, 18)
ACCENT = (222, 180, 90)

# The arrow's corners along the middle of its gold line, in points from its tip: an upright left
# side, a right side at 45 degrees, and a short tail that leans as the arrow does.
ARROW = [
    (0, 0),
    (9.9, 9.9),
    (5.9, 9.9),
    (8.2, 14.85),
    (5.7, 16.0),
    (3.4, 10.9),
    (0, 13.9),
]
# Which way the tip points: midway between the two sides, in degrees left of upright.
# `SoftwareCursorGlyphMetrics.targetNeutralHeading` is the same angle.
LEAN = 22.5
# The gold line and the dark line outside it, which parts the gold from a light or gold page.
EDGE_WIDTH = 2.7
RIM_WIDTH = 4.1
RIM_OPACITY = 32.0

# The halo: a gold brown, lighter than a dark page and darker than a light one. It fades to
# nothing at its radius, in the images' pixels, around the middle of the pointer.
HALO_RADIUS = 78
HALO_OPACITY = 0.38
HALO_INNER, HALO_OUTER = (138, 113, 62), (84, 70, 42)
HALO_STEPS = 26


def on_artwork(x, y):
    """A point of the arrow in the images' pixels. The gold line is round at the tip, and its
    outside there is the cursor's tip."""
    lean, line = math.radians(LEAN), EDGE_WIDTH / 2
    return (
        ARTWORK_TIP[0] + 2 * x + line * math.sin(lean),
        ARTWORK_TIP[1] + 2 * y + line * math.cos(lean),
    )


def on_canvas(x, y):
    return [
        round(HOTSPOT[0] + (x - ARTWORK_TIP[0]) * UNITS_PER_PIXEL, 3),
        round(HOTSPOT[1] + (y - ARTWORK_TIP[1]) * UNITS_PER_PIXEL, 3),
    ]


MIDDLE = on_artwork(3.3, 8)
OUTLINE = [on_artwork(*corner) for corner in ARROW]


def around_tip(down):
    """The edge on both sides of the tip, as far as `down` points below it."""
    return [on_artwork(0, down), on_artwork(0, 0), on_artwork(down, down)]


# The edge is lighter towards its tip: these lines of light gold lie over it.
LIT = [("Lit edge", around_tip(7), 35.0), ("Lit tip", around_tip(4), 60.0)]


def static(value):
    return {"a": 0, "k": value}


def animated(*keys):
    """A value eased between (frame, value) keys."""
    frames = [{"t": frame, "s": value} for frame, value in keys]
    for frame in frames[:-1]:
        frame["o"] = {"x": [0.3], "y": [0]}
        frame["i"] = {"x": [0.4], "y": [1]}
    return {"a": 1, "k": frames}


def colour(rgb):
    return static([round(channel / 255, 5) for channel in rgb] + [1])


def fill(rgb, opacity=100.0):
    return {"ty": "fl", "c": colour(rgb), "o": static(opacity), "r": 1}


def stroke(rgb, width, opacity=100.0):
    return {
        "ty": "st",
        "c": colour(rgb),
        "o": static(opacity),
        "w": static(width),
        "lc": 2,
        "lj": 2,
        "ml": 4,
    }


def path(corners, closed):
    points = [on_canvas(*corner) for corner in corners]
    straight = [[0, 0] for _ in points]
    return {
        "ty": "sh",
        "ks": static({"v": points, "i": straight, "o": straight, "c": closed}),
    }


def ellipse(centre, diameter):
    return {"ty": "el", "p": static(centre), "s": static([diameter, diameter]), "d": 1}


def layer(name, frames, shapes, scale=None, opacity=None):
    """A layer that scales about the pointer's tip, so the tip stays on the target."""
    identity = {
        "ty": "tr",
        "p": static([0, 0]),
        "a": static([0, 0]),
        "s": static([100, 100]),
        "r": static(0),
        "o": static(100),
        "sk": static(0),
        "sa": static(0),
    }
    return {
        "ddd": 0,
        "ty": 4,
        "nm": name,
        "sr": 1,
        "ao": 0,
        "bm": 0,
        "ip": 0,
        "op": frames,
        "st": 0,
        "ks": {
            "o": opacity or static(100),
            "r": static(0),
            "p": static(list(HOTSPOT)),
            "a": static(list(HOTSPOT)),
            "s": scale or static([100, 100]),
        },
        "shapes": [*shapes, identity],
    }


def halo_at(radius):
    """The halo's opacity and colour at `radius`."""
    along = min(radius / HALO_RADIUS, 1)
    shade = [a + (b - a) * along for a, b in zip(HALO_INNER, HALO_OUTER)]
    return HALO_OPACITY * (1 - along**2) ** 3, shade


def halo(frames):
    """The halo as discs, each adding what its radius has more than the last: the format has no
    gradients. The driver rounds a disc's colour times its opacity to whole levels, so each
    disc's colour also makes up for what rounding took from the ones under it."""
    layers = []
    covered, painted = 0.0, [0.0, 0.0, 0.0]
    for step in range(HALO_STEPS, 0, -1):
        wanted, shade = halo_at(HALO_RADIUS * (step - 0.5) / HALO_STEPS)
        added = 1 - (1 - wanted) / (1 - covered)
        covered = wanted
        under = [level * (1 - added) for level in painted]
        levels = [
            min(max(round(wanted * tone - level), 0), int(added * 255))
            for tone, level in zip(shade, under)
        ]
        painted = [level + more for level, more in zip(under, levels)]
        diameter = 2 * HALO_RADIUS * step / HALO_STEPS * UNITS_PER_PIXEL
        layers.append(
            layer(
                f"Halo {step}",
                frames,
                [
                    ellipse(on_canvas(*MIDDLE), round(diameter, 3)),
                    fill([level / added for level in levels], round(100 * added, 3)),
                ],
            )
        )
    return layers


def pointer(frames, scale=None):
    width = EDGE_WIDTH * UNITS_PER_PIXEL
    outline = path(OUTLINE, True)
    drawn = [
        ("Rim", [outline, stroke(RIM, RIM_WIDTH * UNITS_PER_PIXEL, RIM_OPACITY)]),
        # The driver glows behind the pointer in the drawing's most colourful colour: this one,
        # which the pointer hides.
        ("Accent", [ellipse(on_canvas(*MIDDLE), 6), fill(ACCENT)]),
        ("Pointer", [outline, fill(BODY), stroke(GOLD, width)]),
    ] + [
        (name, [path(line, False), stroke(LIGHT_GOLD, width, opacity)])
        for name, line, opacity in LIT
    ]
    return [layer(name, frames, shapes, scale) for name, shapes in drawn]


def ring(frames, opacity, scale=None):
    """A gold ring around the tip."""
    shapes = [ellipse(list(HOTSPOT), 30), stroke(LIGHT_GOLD, 3)]
    return [layer("Ring", frames, shapes, scale, opacity)]


def glow(frames, opacity):
    """A gold light around the pointer's edge."""
    return [
        layer(
            f"Glow {width}",
            frames,
            [path(OUTLINE, True), stroke(LIGHT_GOLD, width, 16.0)],
            opacity=opacity,
        )
        for width in (18, 13, 9)
    ]


def rest():
    return 1, 0, halo(1) + pointer(1)


def press():
    frames = 10
    pressed = animated((0, [100, 100]), (3, [90, 90]), (9, [100, 100]))
    spreading = animated((0, [40, 40]), (9, [130, 130]))
    fading = animated((0, [90]), (9, [0]))
    return (
        frames,
        3,
        halo(frames) + ring(frames, fading, spreading) + pointer(frames, pressed),
    )


def hold():
    return (
        1,
        0,
        halo(1)
        + glow(1, static(100))
        + ring(1, static(55))
        + pointer(1, static([94, 94])),
    )


def work():
    frames = 48
    breathing = animated((0, [0]), (24, [100]), (47, [0]))
    return frames, 24, halo(frames) + glow(frames, breathing) + pointer(frames)


# The driver's twelve actions; 0.76.3 asks a theme for them all and paints only `idle`.
ACTIONS = {
    "idle": rest,
    "click": press,
    "key": press,
    "navigate": press,
    "app": press,
    "system": press,
    "drag": hold,
    "text": hold,
    "observe": work,
    "scroll": work,
    "transfer": work,
    "record": work,
}


def blank():
    """An image's pixels, each its premultiplied red, green and blue and its opacity."""
    return [[0.0] * 4 for _ in range(ARTWORK**2)]


def paint(image, coverage, rgb, opacity=1.0):
    """Lay `rgb` over `image` where `coverage` has it."""
    for index, covered in coverage.items():
        alpha = covered * opacity
        over = [channel / 255 * alpha for channel in rgb] + [alpha]
        image[index] = [o + u * (1 - alpha) for o, u in zip(over, image[index])]


def paint_halo(image, opacity=1.0, rgb=None):
    """The halo, in `rgb` or else in its own colours."""
    for index in range(ARTWORK**2):
        row, column = divmod(index, ARTWORK)
        radius = math.dist((column + 0.5, row + 0.5), MIDDLE)
        alpha, shade = halo_at(radius)
        if alpha:
            paint(image, {index: alpha * opacity}, rgb or shade)


def distances(line):
    """For the pixels around the pointer: how far each is from `line`, and whether the line, closed,
    goes around it."""
    found = {}
    for row in range(105, 170):
        for column in range(95, 165):
            x, y = column + 0.5, row + 0.5
            nearest, inside = math.inf, False
            for (ax, ay), (bx, by) in zip(line, line[1:]):
                dx, dy = bx - ax, by - ay
                along = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)
                along = min(max(along, 0), 1)
                nearest = min(
                    nearest, math.hypot(ax + along * dx - x, ay + along * dy - y)
                )
                if (ay > y) != (by > y) and x < ax + (y - ay) * dx / dy:
                    inside = not inside
            found[row * ARTWORK + column] = nearest, inside
    return found


def paint_pointer(image):
    def line(found, width):
        return {i: min(max(width / 2 - d + 0.5, 0), 1) for i, (d, _) in found.items()}

    outline = distances([*OUTLINE, OUTLINE[0]])
    paint(image, line(outline, RIM_WIDTH), RIM, RIM_OPACITY / 100)
    body = {
        i: min(max(0.5 + (d if inside else -d), 0), 1)
        for i, (d, inside) in outline.items()
    }
    paint(image, body, BODY)
    paint(image, line(outline, EDGE_WIDTH), GOLD)
    for _, lit, opacity in LIT:
        paint(image, line(distances(lit), EDGE_WIDTH), LIGHT_GOLD, opacity / 100)


def png(image):
    rows = bytearray()
    for index, (*rgb, alpha) in enumerate(image):
        if index % ARTWORK == 0:
            rows.append(0)
        rows += bytes(round(255 * c / alpha) if alpha else 0 for c in rgb)
        rows.append(round(255 * alpha))

    def chunk(kind, data):
        check = struct.pack(">I", zlib.crc32(kind + data))
        return struct.pack(">I", len(data)) + kind + data + check

    header = struct.pack(">IIBBBBB", ARTWORK, ARTWORK, 8, 6, 0, 0, 0)
    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", header)
        + chunk(b"IDAT", zlib.compress(bytes(rows), 9))
        + chunk(b"IEND", b"")
    )


def write_images(folder):
    """The whole cursor, then its parts: the pointer, the dark halo for a light page, and the gold
    one for a dark page."""
    whole, body, dark, light = blank(), blank(), blank(), blank()
    paint_halo(whole)
    paint_pointer(whole)
    paint_pointer(body)
    paint_halo(dark, rgb=HALO_OUTER)
    paint_halo(light, opacity=0.5, rgb=GOLD)
    for name, image in {
        "cursor": whole,
        "cursor-body": body,
        "cursor-halo-dark": dark,
        "cursor-halo-light": light,
    }.items():
        (folder / f"{name}.png").write_bytes(png(image))


def main():
    write_images(Path(sys.argv[2]))
    files, actions = {}, {}
    for action, draw in ACTIONS.items():
        frames, still, layers = draw()
        # Lottie lists its top layer first.
        layers = [
            {**drawn, "ind": index} for index, drawn in enumerate(reversed(layers), 1)
        ]
        files[f"a/{action}.json"] = {
            "v": "5.12.2",
            "fr": FPS,
            "ip": 0,
            "op": frames,
            "w": CANVAS,
            "h": CANVAS,
            "nm": action,
            "ddd": 0,
            "assets": [],
            "layers": layers,
            "markers": [],
        }
        actions[action] = {"animation": action, "still_frame": still}
    files["cua/theme.json"] = {
        "schema": "cua.cursor-theme/2",
        "id": THEME_ID,
        "name": "JT",
        "version": "1.2.0",
        "author": "JT",
        "license": "Proprietary",
        "compatibility": {"profile": "cua-driver-actions-v2", "semantics": 2},
        "canvas": {"width": CANVAS, "height": CANVAS, "fps": FPS},
        "hotspot": {"x": HOTSPOT[0], "y": HOTSPOT[1]},
        "actions": actions,
    }
    files = {
        "manifest.json": {
            "version": "2",
            "generator": "build_jt_cursor.py",
            "animations": [{"id": action} for action in ACTIONS],
        },
        **files,
    }
    with ZipFile(Path(sys.argv[1]), "w") as archive:
        for name, content in files.items():
            # A fixed date, so the same drawing gives the same bytes.
            entry = ZipInfo(name, (1980, 1, 1, 0, 0, 0))
            archive.writestr(entry, json.dumps(content, separators=(",", ":")))


if __name__ == "__main__":
    main()
