# Build and try Crystal

Start with the demo. It needs no TV address, personal catalogue or
Glasshouse server at runtime. Both builds require a webOS TV capable of
running third-party native ARM applications with SDL2, Wayland and OpenGL
ES 3. The [reference TV](../C6H.md) runs a rooted installation. The
standalone packages still need a physical TV test.

## Build tools

Use a POSIX shell in the source directory. Install Git, a C compiler,
Rust stable with rustup, Python 3.12, Node.js 22 or 24, and the webOS
CLI with `ares-package`, `ares-install` and `ares-launch`. The preview
was packaged using CLI 3.2.6. For installation, configure a device in
the CLI and check its name with `ares-setup-device --list`.

Get the [webOS Homebrew native toolchain](https://github.com/webosbrew/native-toolchain/releases)
for your build machine. Follow the [environment guide](https://www.webosbrew.org/develop/guides/env-setup/)
to unpack and relocate it. Run `relocate-sdk.sh` from the extracted SDK
once if needed. Set `SDK` to that directory. The script expects
`bin/arm-webos-linux-gnueabi-gcc` and `arm-webos-linux-gnueabi/sysroot`
under it. The SDK stays outside the repository.

```sh
SDK=/absolute/path/to/arm-webos-linux-gnueabi_sdk-buildroot
test -x "$SDK/bin/arm-webos-linux-gnueabi-gcc"
rustup target add armv7-unknown-linux-gnueabi
python3 -m venv .venv
. .venv/bin/activate
python3 -m pip install -r requirements.txt
```

The first build downloads the locked Rust dependencies. The scripts use
new output directories to avoid mixing fixtures from different builds.

## Offline demo

```sh
work=$(mktemp -d)
./scripts/build-demo.sh "$SDK" "$work/demo"
ls "$work/demo/ipks/"
```

The script generates the example tiles, compiles the native app, packages
it and removes local account names from the IPK archive headers. It checks
that each payload survived repacking. Use the resulting file in `ipks/`.

To try the demo as an ordinary app, replace `my-tv` with the configured
device name. Leave the Home setting unchanged.

```sh
TV_DEVICE=my-tv
ares-install --device "$TV_DEVICE" "$work/demo/ipks/"*.ipk
ares-launch --device "$TV_DEVICE" io.github.xue9999.crystal.preview.demo
```

Try moving across both rows, reversing direction quickly and pointing at
the end tiles. OK should animate the lens without opening anything.
The demo uses the TV clock and date. The sample weather in the [desktop
replay](development.md) is supplied only during rendering of that example.
Check Back and relaunch. Remove the demo when you are done.

```sh
ares-install --device "$TV_DEVICE" --remove io.github.xue9999.crystal.preview.demo
```

## Personal build

Use Glasshouse 0.171.0 with the dashboard reachable from your computer
on the local network. Set `TV_IP` to the TV's private IPv4 address and
`TV_DEVICE` to the CLI device name. These examples use port 8080.
Follow the [catalogue guide](catalogue.md) if you use a different port
or want to change the order or number of tiles.

```sh
work=$(mktemp -d)
python3 scripts/export-catalogue.py "$TV_IP" "$work/home.json"
python3 scripts/build-fixture.py "$work/fixture" \
    --wallpaper assets/dusk.png --catalogue "$work/home.json"
./build-webos.sh "$SDK" "$work/fixture" "$work/app"
mkdir "$work/ipks"
ares-package "$work/app" -o "$work/ipks"
ares-install --device "$TV_DEVICE" "$work/ipks/"*.ipk
ares-launch --device "$TV_DEVICE" io.github.xue9999.crystal.preview
```

To use your own wallpaper, replace `assets/dusk.png` with a local image
path. Repeat `--wallpaper` for each additional picture, up to ten in
total. Use sRGB images for predictable colour. Keep this entire working
directory private, including the package. It contains artwork, app
choices, device names and potentially the build account name.

The running app contacts Glasshouse on the TV's loopback interface.
It reads the time format and optional Home Assistant weather. OK sends
the selected app or input ID to Glasshouse. Confirm both actions with
ordinary launches first. Refresh the snapshot and rebuild after changing
the app list, order, labels or connection states.

## Home button and recovery

This step is optional. Before changing Home, keep a separate browser
open on the Glasshouse dashboard and save your current custom launcher
file or URL. Glasshouse keeps one custom launcher. Uploading another one
can replace it and take effect immediately.

1. Launch **Crystal Preview** directly. Verify navigation, opening an
   app, switching inputs, Back and a second launch. Leave Home unchanged
   if any of these fail.
2. On the dashboard, choose **Home → Custom** and upload
   [bridge/index.html](../bridge/index.html). Only the HTML file belongs
   in that field. Keep the native package installed separately.
3. Press Home and check that Crystal opens. The bridge provides
   **Open Crystal** and **LG Home** controls if the launch stalls.
   Holding Home for one second is Glasshouse's shortcut to LG Home.
4. To undo the change, choose **LG Home** on the dashboard's **Home**
   tab. Verify that Home works again before uninstalling Crystal. You
   can also return to **Glasshouse Home** or restore your previous file.

```sh
ares-install --device "$TV_DEVICE" --remove io.github.xue9999.crystal.preview
```

See [Glasshouse launcher settings and recovery](https://github.com/rorygallagher2024/glasshouse/blob/v0.171.0/docs/dashboard/launchers.md)
for version-specific behaviour, particularly if LG Home is hidden at startup.
