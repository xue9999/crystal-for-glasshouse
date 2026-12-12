"""Generate demo and local scenes using only synthetic colours and identifiers."""
import argparse
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

import numpy as np
from PIL import Image, PngImagePlugin

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "build-fixture.py"
spec = importlib.util.spec_from_file_location("fixture", SCRIPT)
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


def item(n):
    return {"id": f"test.{n}", "title": f"Source {n}"}


class Fixture(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.out = self.root / "scene"
        self.catalogue = self.root / "catalogue.json"
        wall = self.root / "backdrop.png"
        info = PngImagePlugin.PngInfo()
        info.add_text("author", "not for export")
        Image.new("RGB", (160, 90), "#123456").save(wall, pnginfo=info)
        self.args = argparse.Namespace(output=self.out, wallpaper=[wall], catalogue=None, port=8080,
                                       adobe_rgb_profile=self.root / "unused")

    def read_scene(self):
        live = json.loads((self.out / "live.json").read_text())
        self.assertNotIn(str(self.root), json.dumps(live))
        w, h = live["atlasWidth"], live["atlasHeight"]
        self.assertGreaterEqual(w, 1920)
        self.assertLessEqual(h + 312, 4096)
        atlas = np.fromfile(self.out / "atlas.rgba", dtype=np.uint8).reshape((h, w, 4))
        self.assertTrue(np.all(atlas[:, :, :3] <= atlas[:, :, 3:]))
        self.assertTrue(atlas.any())
        for row, layout in zip(live["rows"], live["layout"]["rows"]):
            self.assertEqual([x["id"] for x in row], [x["id"] for x in layout["tiles"]])
            for tile in row:
                for density, entry in [(1, tile), (2, tile["moving"])]:
                    variants = entry["variants"]
                    self.assertEqual(set(variants), {"ll", "ld", "dl", "dd", "fll", "fld", "fdl", "fdd"})
                    for x, y, width, height in variants.values():
                        self.assertEqual([width, height], [240 * density, 136 * density])
                        self.assertTrue(0 <= x <= w - width and 0 <= y <= h - height)
        return live

    def test_demo_clock_lens_and_rotation(self):
        other = self.root / "second.png"
        Image.new("RGB", (50, 90), "red").save(other)
        self.args.wallpaper.append(other)
        fixture.build(self.args)
        live = self.read_scene()
        self.assertTrue(live["demo"])
        self.assertEqual([len(r) for r in live["rows"]], [6, 3])
        self.assertTrue(all(tile["id"].startswith("demo.") for row in live["rows"] for tile in row))
        frame = json.loads((self.out / "scene.json").read_text())["frames"][0]
        self.assertEqual(frame["trays"], live["layout"]["trays"])
        lens = frame["lenses"][0]
        self.assertEqual((lens["x"], lens["w"], lens["bezel"]), (300, 236, 36))
        glyph = np.fromfile(self.out / "glyph.rg", dtype=np.uint8).reshape((336, 744, 2))
        self.assertLess(glyph[:, :, 0].min(), 128)
        self.assertEqual(glyph[0, 0].tolist(), [255, 0])
        self.assertGreater(glyph[:, :, 1].max(), 20)
        for folder, pixel in [(self.out, bytes.fromhex("123456ff")), (self.out / "1", b"\xff\0\0\xff")]:
            self.assertEqual((folder / "wallpaper.rgba").read_bytes(), pixel * (1920 * 1080))
            self.assertEqual((folder / "contrast.rgba").read_bytes(), pixel * (192 * 108))
        with self.assertRaisesRegex(ValueError, "new directory"):
            fixture.build(self.args)

    def test_local_catalogue_and_largest_atlas(self):
        self.args.catalogue = self.catalogue
        self.args.port = 9123
        Image.new("RGBA", (30, 60), "red").save(self.root / "sample.png")
        apps = [item(n) for n in range(24)]
        apps[0]["folder"] = True
        apps[1]["icon"] = "sample.png"
        self_id = json.loads((SCRIPT.parents[1] / "appinfo-live.json").read_text())["id"]
        apps += [dict(item(24), hidden=True), dict(item(25), id=self_id)]
        self.catalogue.write_text(json.dumps({"apps": apps, "inputs": [item(n) for n in range(6)]}))
        fixture.build(self.args)
        live = self.read_scene()
        self.assertFalse(live["demo"])
        self.assertEqual(live["dashboardPort"], 9123)
        row = live["layout"]["rows"][0]
        self.assertEqual(row["visibleSlots"], 6)
        self.assertEqual([x["id"] for x in row["tiles"]], [app["id"] for app in apps[1:24] + apps[:1]])

    def test_invalid_catalogues(self):
        for apps in ([], [item(0)] * 2, [item(n) for n in range(25)], [dict(item(0), title="x" * 513)]):
            self.catalogue.write_text(json.dumps(dict(apps=apps, inputs=[item(0)])))
            with self.assertRaises(ValueError):
                fixture.catalogue(self.catalogue)
        for name in ("https://example.invalid/icon.png", "../outside.png", "/outside.png"):
            with self.assertRaises(ValueError):
                fixture.local_icon(self.root, name)

    def test_failed_wallpaper_leaves_no_partial_output(self):
        self.args.wallpaper.append(self.root / "missing.png")
        with self.assertRaises(FileNotFoundError):
            fixture.build(self.args)
        self.assertFalse(self.out.exists())


if __name__ == "__main__":
    unittest.main()
