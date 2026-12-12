"""Synthetic archives only. No SDK or device is needed."""
import importlib.util
import io
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "normalize-demo.py"
spec = importlib.util.spec_from_file_location("normalizer", SCRIPT)
demo = importlib.util.module_from_spec(spec)
spec.loader.exec_module(demo)


def tar(files):
    out = io.BytesIO()
    with tarfile.open(fileobj=out, mode="w:gz") as archive:
        for name, payload in files.items():
            entry = tarfile.TarInfo(name)
            entry.uname = entry.gname = "local-builder"
            entry.pax_headers = {"comment": "private"}
            entry.uid = entry.gid = entry.mtime = 1234
            entry.mode = 0o704 if name.endswith("liquid-glass-bench") else 0o666
            if payload is None:
                entry.type = tarfile.DIRTYPE
                archive.addfile(entry)
            else:
                entry.size = len(payload)
                archive.addfile(entry, io.BytesIO(payload))
    return out.getvalue()


def sample(app_id=demo.APP_ID, offline=True):
    return demo.write_ar({
        "debian-binary": b"2.0\n",
        "control.tar.gz": tar({"control": f"Package: {demo.APP_ID}\n".encode()}),
        "data.tar.gz": tar({
            demo.APP.rstrip("/"): None,
            demo.APP + "appinfo.json": json.dumps({"id": app_id, "main": "liquid-glass-bench"}).encode(),
            demo.APP + "liquid-glass-bench": b"\x7fELF\x00",
            demo.APP + "fixture/live.json": json.dumps({"demo": offline}).encode(),
            demo.PACKAGE: json.dumps({"id": demo.APP_ID, "app": demo.APP_ID}).encode(),
        }),
    })


class Normalize(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.source = Path(work.name) / "input.ipk"
        self.output = self.source.with_name("public.ipk")

    def test_public_headers_preserve_payloads_and_no_overwrite(self):
        original = sample()
        self.source.write_bytes(original)
        demo.normalize(self.source, self.output)
        self.assertEqual(self.source.read_bytes(), original)
        result = self.output.read_bytes()
        before, after = [demo.read_ar(io.BytesIO(raw)) for raw in (original, result)]
        for name in demo.MEMBERS[1:]:
            self.assertEqual(demo.entries(before[name]), demo.entries(after[name]))
            self.assertEqual(after[name][4:8], bytes(4))
            with tarfile.open(fileobj=io.BytesIO(after[name]), mode="r:gz") as archive:
                for entry in archive:
                    self.assertEqual((entry.uid, entry.gid, entry.mtime), (0, 0, 0))
                    self.assertEqual((entry.uname, entry.gname), ("root", "root"))
                    self.assertFalse(entry.pax_headers)
                    executable = entry.isdir() or entry.name.endswith("liquid-glass-bench")
                    self.assertEqual(entry.mode, 0o755 if executable else 0o644)
        with self.assertRaises(FileExistsError):
            demo.normalize(self.source, self.output)
        demo.normalize(self.output, self.source.with_name("repeat.ipk"))
        self.assertEqual(self.source.with_name("repeat.ipk").read_bytes(), result)

    def test_rejects_personal_or_malformed_packages_before_writing(self):
        for raw in (sample(app_id="other.app"), sample(offline=False), sample(offline=1),
                    sample()[:-1], sample() + b"extra", b"not an IPK"):
            self.source.write_bytes(raw)
            with self.assertRaises(ValueError):
                demo.normalize(self.source, self.output)
            self.assertFalse(self.output.exists())

    def test_rejects_escaping_paths(self):
        for name in ("../unexpected", "/unexpected"):
            with self.assertRaises(ValueError):
                demo.entries(tar({name: b"content"}))
