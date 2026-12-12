"""Replay a two-row Crystal scene. Keep personal output outside the checkout."""
import argparse
import colorsys
import hashlib
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from PIL import Image, ImageChops, ImageDraw, ImageStat

SIZE = (1920, 1080)


def target(light, lens=None):
    """Straight lines show refraction. A stripe catches the opposite reflection."""
    photo = Image.new("RGBA", SIZE, "#e0e1e6" if light else "#23262e")
    pen = ImageDraw.Draw(photo)
    for i in range(0, SIZE[0], 60):
        for line in [(i, 0, i, SIZE[1]), (0, i, SIZE[0], i)]:
            pen.line(line, fill="#bec3cf" if light else "#3a3b46", width=2)
    if lens:
        # Leave both caps visible beside the opaque first icon. The rolls
        # should return the colour of the stripe and the neutral space beyond.
        x, y = round(lens["x"]), round(lens["y"])
        pen.rounded_rectangle((x-235, y-56, x+94, y-22), radius=17, fill="#2364c9")
        pen.rounded_rectangle((x-94, y+17, x+365, y+57), radius=20, fill="#36bd57")
        return photo
    for y in (618, 841):
        pen.rounded_rectangle((63, y, 1860, y + 48), radius=24, fill="#205fce")
        for x in range(160, 1700):
            rgb = colorsys.hsv_to_rgb((0.52 + 0.66 * (x - 160) / 1540) % 1, 0.88, 0.94)
            pen.line((x, y, x, y + 48), fill=tuple(round(c * 255) for c in rgb))
    return photo


def check_exterior(photo, optics, frame):
    # Exclude every optical surface and a guard for shadows and filtering.
    diff = ImageChops.difference(photo.convert("RGB"), optics)
    for box in frame["trays"] + frame["lenses"]:
        x, y = box["x"], box["y"]
        w, h = box["w"] / 2 + 64, box["h"] / 2 + 64
        diff.paste(0, tuple(map(round, (x-w, y-h, x+w, y+h))))
    return diff.getbbox()


def readback(dest, layer, index, keep=False):
    path = dest / f"{layer}-{index}.rgba"
    image = Image.frombytes("RGBA", SIZE, path.read_bytes()).convert("RGB")
    if not keep:
        path.unlink()
    return image


def glyph_shift(rest, moving, x, y):
    """Track the first mark inside its opaque tile, clear of the icon glint."""
    template = rest.crop((x-16, y-24, x+16, y+24)).convert("L")
    search = moving.crop((x-40, y-24, x+40, y+24)).convert("L")
    errors = {}
    for dx in range(-24, 25):
        diff = ImageChops.difference(template, search.crop((24+dx, 0, 56+dx, 48)))
        errors[dx] = round(ImageStat.Stat(diff).mean[0], 3)
    best = min(errors, key=lambda dx: (errors[dx], abs(dx)))
    return dict(dx_px=best, stationary_mae=errors[0], aligned_mae=errors[best])


def sweep(binary, root, shaders, output, photo):
    layout = json.loads((root / "live.json").read_text())["layout"]
    if len(layout["rows"][0]["tiles"]) < 2:
        raise ValueError("A sweep needs at least two apps")
    first, second = layout["rows"][0]["tiles"][:2]
    x, y = round(first["x"]), round(first["y"])
    # Sample through the pause too. Motion caps each integration at 100 ms.
    samples = [i * 1000 / 60 for i in range(91)]
    pointer = [dict(atMs=t, x=x + (second["x"] - x) * i / 30, y=y)
               for i, t in enumerate(samples[:31])]
    captures = [0, 9, 13, 18, 23, 90]
    timeline = output / "sweep.json"
    timeline.write_text(json.dumps(dict(pointer=pointer, samples=samples, captures=captures)))
    dest = output / "sweep"
    subprocess.run([binary, "--fixture", root, "--shaders", shaders,
                    "--output", dest, "--live-timeline", timeline], check=True)
    records = [json.loads(row) for row in (dest / "poses.jsonl").read_text().splitlines()]
    start = records[0]["pose"]
    crop = (x-192, y-132, round(second["x"])+192, y+132)
    results = []
    for i in captures:
        pose = records[i]["pose"]
        frame = pose["frame"]
        row = dict(index=i, focus=pose["focus"], lens_x=frame["lenses"][0]["x"],
                   artwork_scale=pose["artworkScale"][0][0])
        for layer in ("optical", "composite"):
            image = readback(dest, layer, i)
            image.crop(crop).save(dest / f"{layer}-{i}.png")
            if check_exterior(photo, image, frame):
                raise ValueError(f"{layer} changed outside the glass at sweep frame {i}")
            if layer == "composite":
                if i == 0:
                    rest = image
                elif (pose["focus"] == start["focus"] and pose["scroll"] == start["scroll"]
                      and pose["artworkScale"][0][0] == start["artworkScale"][0][0]):
                    # Measure against the same atlas variant and scale. The
                    # old foreground overlay should give zero displacement.
                    row["first_mark"] = glyph_shift(rest, image, x, y)
        results.append(row)
    end = records[-1]["pose"]
    if start["focus"] != [0, 0] or end["focus"] != [0, 1] or end["animating"]:
        raise ValueError("Pointer sweep did not settle on the second app")
    return dict(target="caps-dark", crop=crop, frames=results)


def render(binary, package, output, run_sweep=False, weather=None, date=None):
    fixture = package / "fixture"
    shaders = package / "shaders"
    scene = json.loads((fixture / "scene.json").read_text())
    if (scene["width"], scene["height"]) != SIZE:
        raise ValueError("This review needs the 1920 × 1080 fixture")
    output.mkdir(mode=0o700)
    timeline = output / "still.json"
    timeline.write_text(json.dumps(dict(keys=[], samples=[0], captures=[0], weather=weather, date=date)))
    failures = []
    summary = dict(version=json.loads((package / "appinfo.json").read_text())["version"],
                   clock=scene["clock"], cases={})
    for path in (binary, shaders / "crystal.frag"):
        summary[path.name] = hashlib.sha256(path.read_bytes()).hexdigest()
    with TemporaryDirectory() as work:
        root = Path(work)
        for name in ("live.json", "scene.json", "glyph.rg", "atlas.rgba"):
            (root / name).symlink_to(fixture / name)
        photos = ["0"]
        while (fixture / str(len(photos))).is_dir():
            photos.append(str(len(photos)))
        for case in (*photos, "grid", "dark", "caps-light", "caps-dark"):
            caps = case.startswith("caps-")
            if case.isdigit():
                folder = fixture if case == "0" else fixture / case
                pixels = (folder / "wallpaper.rgba").read_bytes()
                photo = Image.frombytes("RGBA", SIZE, pixels)
                contrast = (folder / "contrast.rgba").read_bytes()
            else:
                lens = scene["frames"][0]["lenses"][0] if caps else None
                photo = target(case in ("grid", "caps-light"), lens)
                pixels = photo.tobytes()
                contrast = photo.resize((192, 108)).tobytes()
            (root / "wallpaper.rgba").write_bytes(pixels)
            (root / "contrast.rgba").write_bytes(contrast)
            dest = output / case
            subprocess.run([binary, "--fixture", root, "--shaders", shaders,
                            "--output", dest, "--live-timeline", timeline], check=True)
            if caps:
                photo.save(dest / "source.png")
            # Include the optional weather glass in the exterior check.
            frame = json.loads((dest / "poses.jsonl").read_text())["pose"]["frame"]
            changed = None
            for layer in ("optical", "composite"):
                image = readback(dest, layer, 0, keep=not caps)
                image.save(dest / f"{layer}.png")
                changed = check_exterior(photo, image, frame) or changed
            summary["cases"][case] = dict(wallpaper=hashlib.sha256(pixels).hexdigest(),
                                          exterior_difference=changed)
            if changed:
                failures.append(case)
            if run_sweep and case == "caps-dark":
                summary["sweep"] = sweep(binary, root, shaders, output, photo)
    (output / "review.json").write_text(json.dumps(summary, indent=2) + "\n")
    if failures:
        raise SystemExit(f"Wallpaper changed outside the glass in {failures}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="host build of liquid-glass-bench")
    parser.add_argument("package", type=Path, help="prepared live package directory")
    parser.add_argument("output", type=Path, help="new private directory")
    parser.add_argument("--sweep", action="store_true", help="track the first icon under a moving lens")
    parser.add_argument("--weather", type=Path, help="local Glasshouse weather JSON for the stills")
    parser.add_argument("--date", help="fixed date text beneath the clock in stills")
    args = parser.parse_args()
    render(args.binary.resolve(), args.package.resolve(), args.output.resolve(), args.sweep,
           json.loads(args.weather.read_text()) if args.weather else None, args.date)
