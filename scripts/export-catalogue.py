#!/usr/bin/env python3
"""Read visible Glasshouse Home tiles for a personal Crystal build."""

import argparse
import http.client
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import sys
from urllib.parse import quote

from PIL import Image

# Only connect to a caller-supplied LAN or loopback address. No DNS, proxies,
# redirects or URLs supplied by a catalogue are involved.
NETWORKS = tuple(map(ipaddress.IPv4Network, (
    "10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8",
)))
SKIP = {"io.github.xue9999.crystal.preview", "io.github.xue9999.crystal.preview.demo", "more-apps", "lg-home"}
ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9._:+@-]{0,511}")
MAX_CATALOGUE = 8 * 1024 * 1024
MAX_ICON = 2 * 1024 * 1024


def local_address(host):
    try:
        address = ipaddress.IPv4Address(host)
    except ValueError:
        address = None
    if not address or not any(address in net for net in NETWORKS):
        raise argparse.ArgumentTypeError("use a literal private or loopback IPv4 address")
    return str(address)


def fetch(host, port, path, limit):
    conn = http.client.HTTPConnection(host, port, timeout=10)
    try:
        conn.request("GET", path, headers={"Connection": "close"})
        with conn.getresponse() as response:
            if response.status != 200:
                raise ValueError(f"Glasshouse returned HTTP {response.status}")
            data = response.read(limit + 1)
            if len(data) > limit:
                raise ValueError("Glasshouse response too large")
            return data
    finally:
        conn.close()


def ids(obj, key):
    value = obj.get(key, [])
    if not isinstance(value, list) or not all(isinstance(s, str) for s in value):
        raise ValueError(f"invalid {key} list in Glasshouse catalogue")
    return value


def tiles(catalogue, apps, inputs):
    """Match home-kit.js ordering and visibility, dropping unrelated fields."""
    if not isinstance(catalogue, dict) or catalogue.get("ok") is not True:
        raise ValueError("expected a successful Glasshouse Home catalogue")
    layout = catalogue.get("layout")
    order = catalogue.get("order", {})
    if not isinstance(layout, dict) or not isinstance(order, dict):
        raise ValueError("invalid or missing Glasshouse layout")
    hidden = layout.get("hidden", {})
    if not isinstance(hidden, dict) or not isinstance(layout.get("hideUnused", False), bool):
        raise ValueError("invalid Glasshouse visibility settings")
    hidden_rows = ids(layout, "hiddenRows")
    folder = set(ids(layout, "folder"))
    output = {}
    for kind, field, target, limit in (
        ("app", "apps", "apps", apps), ("dev", "devices", "inputs", inputs),
    ):
        if kind in hidden_rows:
            raise ValueError(f"the {target} row is hidden in Glasshouse Home")
        row = catalogue.get(field)
        if not isinstance(row, list):
            raise ValueError(f"expected a {field} list in the catalogue")
        excluded = set(ids(hidden, kind)) | SKIP
        visible = {}
        for item in row:
            if not isinstance(item, dict):
                continue
            key = item.get("id")
            if (not isinstance(key, str) or not ID.fullmatch(key) or key in excluded
                    or key in visible or key.startswith(("page:", "demo."))
                    or item.get("hidden", False) is not False):
                continue
            title = item.get("title" if kind == "app" else "name")
            if not isinstance(title, str) or not title.strip() or not title.isprintable():
                continue
            entry = {"id": key, "title": title.strip()[:512]}
            if kind == "app":
                path = "/api/home/icon?id=" + quote(key, safe="")
                if item.get("icon") == path:
                    entry["icon"] = path
            else:
                if item.get("kind") == "dms":
                    continue
                unplugged = item.get("unused") is True
                if unplugged and layout.get("hideUnused"):
                    continue
                if item.get("tuner") is True:
                    entry["tuner"] = True
                elif item.get("port") or item.get("kind") in ("av", "component") or unplugged:
                    # A plugged-in but sleeping HDMI source remains visible.
                    entry["unused"] = unplugged or item.get("noSignal") is True
            visible[key] = entry
        # Keep new tiles missing from the saved order and remove duplicates.
        keys = [k for k in dict.fromkeys(ids(order, kind) + list(visible)) if k in visible]
        if kind == "app":
            keys.sort(key=folder.__contains__)
        if not keys:
            raise ValueError(f"no supported visible {target} in Glasshouse Home")
        output[target] = [visible[k] for k in keys[:limit]]
    return output


def icon_png(data):
    with Image.open(io.BytesIO(data), formats=["PNG", "JPEG", "WEBP"]) as icon:
        if max(icon.size) > 2048:
            raise ValueError("icon dimensions too large")
        icon = icon.convert("RGBA")
        icon.thumbnail((512, 512), Image.Resampling.LANCZOS)
        icon.info.clear()
        buf = io.BytesIO()
        icon.save(buf, format="PNG")
        return buf.getvalue()


def export(args):
    out = args.output
    icons = out.with_name(out.stem + "-icons")
    if out.suffix.lower() != ".json":
        raise ValueError("choose a .json output file")
    if out.exists() or out.is_symlink() or (not args.no_icons and icons.exists()):
        raise ValueError("choose a new output name to preserve the existing export")
    data = fetch(args.host, args.port, "/api/home/catalogue", MAX_CATALOGUE)
    result = tiles(json.loads(data.decode("utf-8")), args.apps, args.inputs)
    out.parent.mkdir(parents=True, exist_ok=True)
    count = 0
    for i, app in enumerate(result["apps"], 1):
        path = app.pop("icon", None)
        if args.no_icons or not path:
            continue
        try:
            png = icon_png(fetch(args.host, args.port, path, MAX_ICON))
        except (ValueError, OSError, http.client.HTTPException, Image.DecompressionBombError):
            print(f"Skipping unavailable or unsupported icon for app {i}", file=sys.stderr)
            continue
        if not count:
            icons.mkdir()
        target = icons / f"app-{i:02}.png"
        with target.open("xb") as f:
            f.write(png)
        app["icon"] = target.relative_to(out.parent).as_posix()
        count += 1
    with out.open("x", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
        f.write("\n")
    print(f"Saved {len(result['apps'])} apps, {len(result['inputs'])} inputs and {count} icons.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host", type=local_address, help="TV's private IPv4 address")
    parser.add_argument("output", type=Path, help="new .json file outside the source tree")
    parser.add_argument("--port", type=int, default=8080, help="Glasshouse HTTP port (8080)")
    parser.add_argument("--apps", type=int, default=6, metavar="N", help="app limit (1–24, default 6)")
    parser.add_argument("--inputs", type=int, default=3, metavar="N", help="input limit (1–6, default 3)")
    parser.add_argument("--no-icons", action="store_true", help="skip downloading app icons")
    args = parser.parse_args()
    if not 1 <= args.port <= 65535 or not 1 <= args.apps <= 24 or not 1 <= args.inputs <= 6:
        parser.error("expected port 1–65535, apps 1–24 and inputs 1–6")
    os.umask(0o077)
    try:
        export(args)
    except (ValueError, OSError, http.client.HTTPException, RecursionError) as exc:
        parser.exit(1, f"Could not export catalogue. {exc}\n")


if __name__ == "__main__":
    main()
