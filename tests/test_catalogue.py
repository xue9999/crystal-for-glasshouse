"""Contract tests for the host exporter. All HTTP traffic stays on loopback."""

import argparse
import importlib.util
import io
import json
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest

from PIL import Image, PngImagePlugin

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "export-catalogue.py"
spec = importlib.util.spec_from_file_location("catalogue", SCRIPT)
exporter = importlib.util.module_from_spec(spec)
spec.loader.exec_module(exporter)


def sample():
    return {
        "ok": True,
        "apps": [
            {"id": "test.music", "title": "Music", "icon": "/api/home/icon?id=test.music"},
            {"id": "test.hidden", "title": "Hidden"},
            {"id": "io.github.xue9999.crystal.preview", "title": "Crystal"},
            {"id": "page:shortcut", "title": "Page"},
            {"id": "test.video", "title": "Video", "icon": "/api/home/icon?id=test.video"},
            {"id": "test.photos", "title": "Photos", "icon": "https://example.invalid/icon.png"},
            {"id": "test.video", "title": "Duplicate"},
            {"id": "test/other", "title": "Unsupported"},
        ],
        "devices": [
            {"id": "hdmi1", "name": "First", "unused": True},
            {"id": "hdmi2:console", "name": "Console", "port": 2, "via": "private"},
            {"id": "hdmi3", "name": "Third"},
            {"id": "tv", "name": "TV", "tuner": True, "channel": {"name": "private"}},
        ],
        "order": {"app": ["test.hidden", "test.music", "test.video", "test.video"],
                  "dev": ["tv", "hdmi1", "hdmi2:console"]},
        "layout": {"hidden": {"app": ["test.hidden"], "dev": ["hdmi3"]}, "hideUnused": True,
                   "folder": ["test.music"], "weatherPlace": "private"},
    }


class Selection(unittest.TestCase):
    def test_allowed_hosts(self):
        self.assertEqual(exporter.local_address("127.0.0.1"), "127.0.0.1")
        for host in ("example.invalid", "0.0.0.0", "224.0.0.1", "169.254.1.1",
                     "203.0.113.1", "http://127.0.0.1", "127.0.0.1:8080", "127.1"):
            with self.subTest(host=host), self.assertRaises(argparse.ArgumentTypeError):
                exporter.local_address(host)

    def test_order_visibility_folder_limits_and_metadata(self):
        result = exporter.tiles(sample(), 24, 6)
        self.assertEqual([a["id"] for a in result["apps"]], ["test.video", "test.photos", "test.music"])
        self.assertEqual(result["inputs"], [
            {"id": "tv", "title": "TV", "tuner": True},
            {"id": "hdmi2:console", "title": "Console", "unused": False},
        ])
        self.assertNotIn("private", json.dumps(result))
        cat = sample()
        cat["layout"]["hideUnused"] = False
        limited = exporter.tiles(cat, 1, 2)
        self.assertEqual(len(limited["apps"]), 1)
        self.assertTrue(limited["inputs"][1]["unused"])

    def test_signal_is_independent_of_visibility(self):
        cat = sample()
        cat["devices"][1]["noSignal"] = True
        cat["devices"].append({"id": "screenshare", "name": "Share", "kind": "screenshare"})
        entries = exporter.tiles(cat, 6, 3)["inputs"]
        self.assertEqual(entries[1], {"id": "hdmi2:console", "title": "Console", "unused": True})
        self.assertEqual(entries[2], {"id": "screenshare", "title": "Share"})

    def test_malformed_or_hidden_rows_fail(self):
        for changes in ({"ok": False}, {"layout": None}, {"order": {"dev": "oops"}},
                        {"layout": {"hiddenRows": ["app"]}}, {"layout": {"hidden": {"dev": None}}},
                        {"devices": []}, {"apps": ["bad"]}):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                exporter.tiles({**sample(), **changes}, 6, 3)


class LocalExport(unittest.TestCase):
    def test_only_reads_known_paths_and_writes_relative_icons(self):
        seen = []
        png = io.BytesIO()
        meta = PngImagePlugin.PngInfo()
        meta.add_text("secret", "private")
        Image.new("RGBA", (30, 30), "white").save(png, "PNG", pnginfo=meta)

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                seen.append(self.path)
                if self.path == "/api/home/catalogue":
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(json.dumps(sample()).encode())
                elif self.path == "/api/home/icon?id=test.video":
                    self.send_response(200)
                    self.end_headers()
                    self.wfile.write(png.getvalue())
                else:
                    self.send_response(302)
                    self.send_header("Location", "/forbidden")
                    self.end_headers()

        with tempfile.TemporaryDirectory() as work, HTTPServer(("127.0.0.1", 0), Handler) as server:
            worker = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
            worker.start()
            try:
                out = Path(work) / "local.json"
                cmd = [sys.executable, str(SCRIPT), "127.0.0.1", str(out), "--port", str(server.server_port)]
                subprocess.run(cmd, check=True, capture_output=True, timeout=10)
                self.assertEqual(seen, ["/api/home/catalogue", "/api/home/icon?id=test.video",
                                        "/api/home/icon?id=test.music"])
                self.assertNotIn("private", out.read_text())
                apps = json.loads(out.read_text())["apps"]
                self.assertEqual(apps[0]["icon"], "local-icons/app-01.png")
                with Image.open(out.parent / apps[0]["icon"]) as icon:
                    self.assertEqual(icon.size, (30, 30))
                    self.assertNotIn("secret", icon.info)
                self.assertNotIn("icon", apps[1])
                self.assertNotIn("icon", apps[2])
                seen.clear()
                existing = subprocess.run(cmd, capture_output=True, timeout=10)
                self.assertEqual(existing.returncode, 1)
                self.assertEqual(seen, [])
                cmd[3] = str(Path(work) / "text.json")
                subprocess.run(cmd + ["--no-icons"], check=True, capture_output=True, timeout=10)
                self.assertEqual(seen, ["/api/home/catalogue"])
                self.assertNotIn("icon", json.loads(Path(cmd[3]).read_text())["apps"][0])
            finally:
                server.shutdown()
                worker.join()


if __name__ == "__main__":
    unittest.main()
