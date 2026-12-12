"""Repack only Crystal's offline demo IPK with reproducible public headers."""
import argparse
import gzip
import io
import json
from pathlib import Path, PurePosixPath
import tarfile
import zlib

APP_ID = "io.github.xue9999.crystal.preview.demo"
APP = f"usr/palm/applications/{APP_ID}/"
PACKAGE = f"usr/palm/packages/{APP_ID}/packageinfo.json"
MEMBERS = ("debian-binary", "control.tar.gz", "data.tar.gz")
MAGIC = b"!<arch>\n"
LIMIT = 64 * 1024 * 1024


def read_ar(stream):
    """Read the three short-name ar members produced by ares-package."""
    if stream.read(8) != MAGIC:
        raise ValueError("Invalid IPK header")
    parts = {}
    for name in MEMBERS:
        header = stream.read(60)
        if (header[58:] != b"`\n" or header[:16].rstrip().removesuffix(b"/") != name.encode()
                or not header[48:58].strip().isdigit()):
            raise ValueError(f"Expected IPK member {name}")
        size = int(header[48:58])
        if size > LIMIT:
            raise ValueError("Oversized demo archive")
        parts[name] = stream.read(size)
        if len(parts[name]) != size or (size % 2 and stream.read(1) != b"\n"):
            raise ValueError(f"Truncated or misaligned {name}")
    if stream.read(1) or parts["debian-binary"] != b"2.0\n":
        raise ValueError("Unexpected IPK contents")
    return parts


def write_ar(parts):
    out = io.BytesIO(MAGIC)
    out.seek(0, io.SEEK_END)
    for name in MEMBERS:
        data = parts[name]
        out.write(f"{name:<16}{0:<12}{0:<6}{0:<6}{'100644':<8}{len(data):<10}`\n".encode("ascii"))
        out.write(data)
        if len(data) % 2:
            out.write(b"\n")
    return out.getvalue()


def entries(blob):
    # No filesystem extraction, links, special files, PAX attributes or duplicate paths.
    with gzip.GzipFile(fileobj=io.BytesIO(blob)) as stream:
        raw = stream.read(LIMIT + 1)
    if len(raw) > LIMIT:
        raise ValueError("Oversized demo tar")
    files = {}
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as archive:
        for member in archive:
            path = PurePosixPath(member.name)
            name = str(path)
            if (not path.parts or path.is_absolute() or ".." in path.parts or "\\" in name
                    or name in files or member.type not in (tarfile.DIRTYPE, tarfile.REGTYPE, tarfile.AREGTYPE)
                    or member.sparse is not None or not 0 <= member.size <= LIMIT
                    or (member.isdir() and member.size)):
                raise ValueError("Invalid demo tar entry")
            data = None if member.isdir() else archive.extractfile(member).read()
            files[name] = (0o755 if member.isdir() or member.mode & 0o111 else 0o644, data)
    return files


def repack(files):
    out = io.BytesIO()
    with gzip.GzipFile(fileobj=out, mode="wb", filename="", mtime=0) as compressed:
        with tarfile.open(fileobj=compressed, mode="w", format=tarfile.USTAR_FORMAT) as archive:
            for name, (mode, data) in files.items():
                member = tarfile.TarInfo(name)
                member.uid = member.gid = member.mtime = 0
                member.uname = member.gname = "root"
                member.mode = mode
                if data is None:
                    member.type = tarfile.DIRTYPE
                    archive.addfile(member)
                else:
                    member.size = len(data)
                    archive.addfile(member, io.BytesIO(data))
    return out.getvalue()


def check_demo(control, data):
    def manifest(name):
        obj = json.loads(data[name][1])
        if not isinstance(obj, dict):
            raise ValueError("Invalid demo manifest")
        return obj

    package = manifest(PACKAGE)
    app = manifest(APP + "appinfo.json")
    live = manifest(APP + "fixture/live.json")
    if (set(control) != {"control"}
            or f"Package: {APP_ID}".encode() not in control["control"][1].splitlines()
            or package.get("id") != APP_ID or package.get("app") != APP_ID
            or app.get("id") != APP_ID or app.get("main") != "liquid-glass-bench"
            or data[APP + "liquid-glass-bench"][0] != 0o755
            or live.get("demo") is not True
            or any(payload is not None and name != PACKAGE and not name.startswith(APP)
                   for name, (_, payload) in data.items())):
        raise ValueError("Only the offline Crystal demo is supported")


def normalize(source, destination):
    with source.open("rb") as stream:
        parts = read_ar(stream)
    archives = {name: entries(parts[name]) for name in MEMBERS[1:]}
    check_demo(*archives.values())
    for name, files in archives.items():
        parts[name] = repack(files)
    output = write_ar(parts)
    verified = read_ar(io.BytesIO(output))
    for name, files in archives.items():
        if entries(verified[name]) != files:
            raise ValueError(f"Payload mismatch in {name}")
    with destination.open("xb") as stream:
        stream.write(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path, metavar="INPUT.ipk")
    parser.add_argument("destination", type=Path, metavar="OUTPUT.ipk")
    args = parser.parse_args()
    try:
        normalize(args.source, args.destination)
    except (ValueError, KeyError, TypeError, OSError, EOFError, tarfile.TarError, zlib.error) as error:
        parser.exit(1, f"Could not normalize demo IPK. {error}\n")
