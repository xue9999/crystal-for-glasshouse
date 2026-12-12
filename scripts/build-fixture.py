"""Generate a complete Crystal scene locally from original artwork or a catalogue."""
import argparse
import io
import json
import os
from pathlib import Path
import tempfile

import numpy as np
from PIL import Image, ImageCms, ImageDraw, ImageFilter, ImageFont, ImageOps

ROOT = Path(__file__).resolve().parents[1]
FONT = ROOT / "assets" / "Outfit.ttf"
SIZE = (1920, 1080)
TILE = (240, 136)
PITCH = 264
CLOCK = "10:08"
PLATES = [
    ("video", "#29b4ff", "#1949db"),
    ("music", "#ff687e", "#c2175c"),
    ("photos", "#ffbf44", "#e45520"),
    ("games", "#b477ff", "#5530ce"),
    ("explore", "#1bd7bb", "#00778e"),
    ("library", "#516389", "#19213b"),
]


def font(size, weight):
    face = ImageFont.truetype(str(FONT), size, layout_engine=ImageFont.Layout.BASIC)
    face.set_variation_by_axes([weight])
    return face


def catalogue(path):
    if path is None:
        return ([dict(id="demo." + name, title=name.title()) for name, *_ in PLATES],
                [dict(id="demo.console", title="Game Console", unused=False),
                 dict(id="demo.receiver", title="Audio Receiver", unused=False),
                 dict(id="demo.hdmi", title="HDMI 3", unused=True)])
    if path.stat().st_size > 1024 * 1024:
        raise ValueError("Catalogue exceeds 1 MiB")
    data = json.loads(path.read_text(encoding="utf-8"))
    self_id = json.loads((ROOT / "appinfo-live.json").read_text())["id"]
    rows = []
    for key, limit in (("apps", 24), ("inputs", 6)):
        if not isinstance(data, dict) or not isinstance(data.get(key), list):
            raise ValueError(f"Expected a list of {key}")
        row = []
        seen = set()
        for item in data[key]:
            if not isinstance(item, dict):
                raise ValueError(f"Expected an object for each entry in {key}")
            if item.get("hidden") or (key == "apps" and item.get("id") in (self_id, self_id + ".demo")):
                continue
            for field in ("id", "title"):
                value = item.get(field)
                if (not isinstance(value, str) or not value.strip() or len(value) > 512
                        or not value.isprintable()):
                    raise ValueError(f"Invalid {field} in {key}, expected 1–512 printable characters")
            if item["id"] in seen:
                raise ValueError(f"Duplicate ID in {key}")
            seen.add(item["id"])
            row.append(item)
        if not 1 <= len(row) <= limit:
            raise ValueError(f"Select 1–{limit} visible {key} in the catalogue")
        rows.append(row)
    rows[0].sort(key=lambda item: bool(item.get("folder")))
    return rows


def wallpaper(path, adobe_profile):
    with Image.open(path) as source:
        image = ImageOps.exif_transpose(source)
    profile = image.info.get("icc_profile")
    if profile:
        profile = io.BytesIO(profile)
    elif image.getexif().get_ifd(0xA005).get(1) == "R03":
        if not adobe_profile.is_file():
            raise ValueError("Supply --adobe-rgb-profile for a camera JPEG marked Adobe RGB")
        profile = str(adobe_profile)
    if profile:
        if image.mode in ("L", "RGB", "RGBA"):
            image = image.convert("RGB")
        image = ImageCms.profileToProfile(image, profile, ImageCms.createProfile("sRGB"), outputMode="RGB")
    return ImageOps.fit(image.convert("RGB"), SIZE, method=Image.Resampling.LANCZOS).convert("RGBA")


def pictogram(plate, name):
    """Draw six independent vector marks in a 104-unit square at 4×."""
    d = ImageDraw.Draw(plate)
    white = "white"

    def box(*coords):
        return tuple(round(v * 4) for v in coords)

    def rounded(bounds, radius=5, width=0):
        d.rounded_rectangle(box(*bounds), radius * 4, fill=None if width else white,
                            outline=white, width=width * 4 or 1)

    if name == "video":
        rounded((17, 25, 87, 71), 10, 5)
        rounded((36, 76, 68, 81), 2)
        d.polygon(box(45, 36, 65, 48, 45, 60), fill=white)
    elif name == "music":
        for i, half in enumerate((8, 19, 30, 14, 23, 9)):
            x = 22 + i * 12
            rounded((x - 3.5, 52 - half, x + 3.5, 52 + half), 4)
    elif name == "photos":
        rounded((19, 24, 85, 80), 10, 5)
        d.ellipse(box(31, 35, 44, 48), fill=white)
        d.polygon(box(25, 69, 41, 54, 51, 63, 66, 45, 80, 60, 80, 76, 25, 76), fill=white)
    elif name == "games":
        d.line(box(67, 32, 74, 35, 78, 42, 84, 66, 82, 72, 76, 75, 71, 74,
                   61, 63, 43, 63, 33, 74, 28, 75, 22, 72, 20, 66, 26, 42,
                   30, 35, 37, 32, 67, 32), fill=white, width=20, joint="curve")
        rounded((30, 46, 46, 51), 2)
        rounded((35.5, 40.5, 40.5, 56.5), 2)
        for x, y in ((62, 52), (70, 45)):
            d.ellipse(box(x - 3.5, y - 3.5, x + 3.5, y + 3.5), fill=white)
    elif name == "explore":
        d.ellipse(box(19, 19, 85, 85), outline=white, width=19)
        d.polygon(box(69, 35, 58, 58, 35, 69, 46, 46), fill=white)
        d.ellipse(box(48, 48, 56, 56), fill="#008e92")
    else:
        for x in (23, 39):
            rounded((x, 25, x + 11, 79), 3)
        d.polygon(box(54, 29, 65, 26, 81, 76, 70, 79), fill=white)


def fit_text(face, title, width):
    if face.getlength(title) <= width:
        return title
    lo, hi = 0, len(title)
    while hi - lo > 1:
        mid = (lo + hi) // 2
        if face.getlength(title[:mid] + "…") <= width:
            lo = mid
        else:
            hi = mid
    return title[:lo].rstrip() + "…"


def local_icon(base, name):
    if not isinstance(name, str) or ":" in name or Path(name).is_absolute():
        raise ValueError("App icons must be relative PNG paths")
    path = (base / name).resolve()
    if not path.is_relative_to(base.resolve()) or path.suffix.lower() != ".png":
        raise ValueError("App icons must be PNG files inside the catalogue directory")
    with Image.open(path, formats=["PNG"]) as source:
        if max(source.size) > 2048:
            raise ValueError("PNG app icon exceeds 2048 pixels")
        return source.convert("RGBA")


def app_tile(item, index, base):
    name, top, bottom = PLATES[index % len(PLATES)]
    gradient = Image.linear_gradient("L").resize((416, 416))
    plate = ImageOps.colorize(gradient, top, bottom).convert("RGBA")
    if base is None:
        pictogram(plate, name)
    elif item.get("icon"):
        icon = ImageOps.contain(local_icon(base, item["icon"]), plate.size, Image.Resampling.LANCZOS)
        plate.alpha_composite(icon, ((416 - icon.width) // 2, (416 - icon.height) // 2))
    else:
        face = font(84, 620)
        title = item["title"]
        while face.size > 53 and face.getlength(title) > 360:
            face = font(face.size - 4, 620)
        ImageDraw.Draw(plate).text((208, 206), fit_text(face, title, 360), font=face,
                                   fill="white", anchor="mm")
    # Keep a precisely rounded alpha mask for the package-time rim filter.
    icon = plate.resize((208, 208), Image.Resampling.LANCZOS)
    y, x = np.ogrid[-103.5:104, -103.5:104]
    radius = 104 * 0.47
    distance = np.hypot(np.maximum(abs(x) - 104 + radius, 0), np.maximum(abs(y) - 104 + radius, 0))
    alpha = np.rint(np.clip(0.5 + radius - distance, 0, 1) * 255).astype(np.uint8)
    icon.putalpha(Image.fromarray(alpha))
    tile = Image.new("RGBA", (480, 272))
    tile.paste(icon, (136, 32))
    return tile


def input_tile(item, variant):
    dark_art, dark_type = (part == "d" for part in variant)
    tile = Image.new("RGBA", (480, 272))
    ink = "#101822" if dark_type else "white"
    shadow = (255, 255, 255, 195) if dark_type else (0, 0, 0, 215)
    status = "No signal" if item.get("unused") else "Connected"
    status_ink = ink if item.get("unused") else ("#004337" if dark_type else "#91ffce")
    if item.get("tuner") or "unused" not in item:
        status, status_ink = ("TV tuner" if item.get("tuner") else "Input"), ink
    title_face = font(47, 500)
    lines = [(174, fit_text(title_face, item["title"], 422), title_face, ink),
             (231, status, font(38, 510), status_ink)]
    draw = ImageDraw.Draw(tile)
    for y, label, face, _ in lines:
        draw.text((240, y + 3), label, font=face, anchor="mm", fill=shadow, stroke_width=2)
    tile = tile.filter(ImageFilter.GaussianBlur(2.5))
    draw = ImageDraw.Draw(tile)
    for y, label, face, color in lines:
        draw.text((240, y), label, font=face, anchor="mm", fill=color)
    # The final atlas pass redraws each connector from its distance field.
    draw.rounded_rectangle((202, 62, 278, 102), 6, outline="#101822" if dark_art else "white", width=5)
    return tile


def row(items, index):
    y = (606.75, 830.25)[index]
    visible = min(6, len(items))
    left = 960 - (visible - 1) * PITCH / 2
    dock = dict(x=960, y=y, w=(visible - 1) * PITCH + 292.8, h=181.52, radius=59.84,
                bezel=19, group=index + 1, cornerPower=3.25, finish="clear")
    tiles = [dict(id=item["id"], x=left + n * PITCH, y=y) for n, item in enumerate(items)]
    return dict(dock=dock, pitch=PITCH, tiles=tiles, visibleSlots=visible)


def artwork(apps, inputs, base):
    # Store every state in one atlas, with 1× and 2× regions. Reserve the
    # last 312 rows of the 4096 limit for live date and weather lettering.
    count = len(apps) + 4 * len(inputs)
    cols = 4 if count <= 40 else 5
    width = 480 * cols
    start = ((count + 2 * cols - 1) // (2 * cols)) * 136
    height = start + ((count + cols - 1) // cols) * 272
    atlas = Image.new("RGBA", (width, height))
    rows = [[], []]
    n = 0
    states = ("ll", "ld", "dl", "dd")
    for group, items in enumerate((apps, inputs)):
        for i, item in enumerate(items):
            normal, moving = {}, {}
            for state in states if group else ["ll"]:
                tile = input_tile(item, state) if group else app_tile(item, i, base)
                x, y = n % cols * 480, start + n // cols * 272
                atlas.paste(tile, (x, y))
                small = tile.resize(TILE, Image.Resampling.LANCZOS)
                u, v = n % (cols * 2) * 240, n // (cols * 2) * 136
                atlas.paste(small, (u, v))
                for key in [state] if group else states:
                    normal[key] = normal["f" + key] = [u, v, 240, 136]
                    moving[key] = moving["f" + key] = [x, y, 480, 272]
                n += 1
            entry = dict(id=item["id"], variants=normal, moving=dict(variants=moving))
            if group:
                entry.update(artBounds=[91, 12, 58, 58], labelBounds=[10, 70, 220, 60])
            rows[group].append(entry)
    return atlas.convert("RGBa").tobytes(), dict(atlasWidth=width, atlasHeight=height,
                                                tileWidth=240, tileHeight=136, rows=rows)


def _distance(mask, limit):
    """Euclidean distance to the nearest set texel, truncated at limit."""
    # Find the nearest seed on each scanline in both directions. Beyond
    # the field range the precise distance no longer affects either channel.
    x = np.arange(mask.shape[1], dtype=np.int32)
    left = np.maximum.accumulate(np.where(mask, x, -limit), axis=1)
    right = np.minimum.accumulate(np.where(mask, x, x[-1] + limit)[:, ::-1], axis=1)[:, ::-1]
    row = np.minimum(x - left, right - x) ** 2
    best = row.copy()
    for dy in range(1, limit):
        np.minimum(best[dy:], row[:-dy] + dy * dy, out=best[dy:])
        np.minimum(best[:-dy], row[dy:] + dy * dy, out=best[:-dy])
    return np.sqrt(best)


def clock_field():
    """Build the replay clock's RG8 field. Live Home reads the TV clock."""
    # Same 188 px Outfit face, 1.5x scale and 18 px range as wall_clock.rs.
    face = font(282, 450)
    advances = [face.getlength(c) - 10.5 for c in CLOCK]
    width = max(744, round(sum(advances)) + 48)
    mask = Image.new("L", (width, 336))
    draw = ImageDraw.Draw(mask)
    pen = (width - sum(advances)) / 2
    for char, advance in zip(CLOCK, advances):
        draw.text((pen, 267), char, font=face, anchor="ls", fill=255)
        pen += advance

    # Red stores signed distance. Keep fractional coverage on the contours.
    alpha = np.asarray(mask.resize((744, 336), Image.Resampling.LANCZOS))
    inside = alpha >= 128
    limit = 54
    depth = np.where(alpha == 0, 0.5 - _distance(inside, limit),
                     np.where(alpha == 255, _distance(~inside, limit) - 0.5, alpha / 255 - 0.5))
    field = np.zeros((*alpha.shape, 2), dtype=np.uint8)
    field[:, :, 0] = np.clip(np.rint(128 - depth * 254 / limit), 1, 255)

    # Green records the crest along each inward normal. The shader uses
    # it to adjust the bevel to the local thickness of each stroke.
    y, x = np.nonzero(depth >= -1)
    gy, gx = np.gradient(depth)
    length = np.hypot(gx[y, x], gy[y, x]).clip(min=0.001)
    dx, dy = 0.75 * gx[y, x] / length, 0.75 * gy[y, x] / length
    peak = depth[y, x]
    live = np.arange(len(peak))
    for step in np.arange(1, limit / 0.75):
        if not live.size:
            break
        sx, sy = x[live] + step * dx[live], y[live] + step * dy[live]
        i, j = sx.astype(int), sy.astype(int)
        u, v = sx - i, sy - j
        above = depth[j, i] * (1 - u) + depth[j, i + 1] * u
        below = depth[j + 1, i] * (1 - u) + depth[j + 1, i + 1] * u
        sample = above * (1 - v) + below * v
        rising = sample > peak[live]
        live = live[rising]
        peak[live] = sample[rising]
    field[y, x, 1] = np.clip(np.rint(peak * 255 / limit), 1, 255)
    return field.tobytes()


def build(args):
    if args.output.exists() or args.output.is_symlink():
        raise ValueError("Output must be a new directory")
    if not 1 <= args.port <= 65535:
        raise ValueError("Port must be between 1 and 65535")
    if len(args.wallpaper) > 10:
        raise ValueError("At most ten wallpapers are supported")
    apps, inputs = catalogue(args.catalogue)
    clock = dict(x=960, y=219, w=496, h=224, radius=0, finish="clock",
                 glyph=dict(width=744, height=336, range=18))
    rows = [row(apps, 0), row(inputs, 1)]
    trays = [clock] + [r["dock"] for r in rows]
    atlas, live = artwork(apps, inputs, args.catalogue.parent if args.catalogue else None)
    live.update(layout=dict(trays=trays, rows=rows), demo=args.catalogue is None, dashboardPort=args.port)
    first = rows[0]["tiles"][0]
    lens = dict(x=first["x"], y=first["y"], w=236, h=236, radius=118, bezel=36, finish="lifted")
    scene = dict(width=1920, height=1080, stageWidth=1920, stageHeight=1080, clock=CLOCK,
                 frames=[dict(time=0, trays=trays, lenses=[lens])])
    args.output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=args.output.parent) as tmp:
        root = Path(tmp)
        for name, data in [("scene", scene), ("live", live)]:
            (root / (name + ".json")).write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
        (root / "glyph.rg").write_bytes(clock_field())
        (root / "atlas.rgba").write_bytes(atlas)
        for i, path in enumerate(args.wallpaper):
            image = wallpaper(path, args.adobe_rgb_profile)
            slot = root / str(i) if i else root
            slot.mkdir(exist_ok=True)
            (slot / "wallpaper.rgba").write_bytes(image.tobytes())
            (slot / "contrast.rgba").write_bytes(image.resize((192, 108), Image.Resampling.BOX).tobytes())
        root.rename(args.output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="new directory for generated files")
    parser.add_argument("--wallpaper", type=Path, action="append", required=True, help="repeat up to ten times")
    parser.add_argument("--catalogue", type=Path, help="local Glasshouse catalogue JSON (default: built-in demo)")
    parser.add_argument("--port", type=int, default=8080, help="Glasshouse dashboard port")
    parser.add_argument("--adobe-rgb-profile", type=Path,
                        default=Path("/System/Library/ColorSync/Profiles/AdobeRGB1998.icc"))
    try:
        os.umask(0o077)
        build(parser.parse_args())
    except (ValueError, OSError, RecursionError, ImageCms.PyCMSError, Image.DecompressionBombError) as error:
        parser.error(str(error))
