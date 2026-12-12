#!/bin/sh
# Build the public offline demo only. A personal catalogue is never consumed.
set -eu
if [ "$#" -ne 2 ]; then
    echo "Usage: $0 WEBOS_SDK NEW_WORK_DIRECTORY" >&2
    exit 2
fi
root=$(CDPATH='' cd -- "$(dirname -- "$0")/.." && pwd)
sdk=$(CDPATH='' cd -- "$1" && pwd)
mkdir "$2"
work=$(CDPATH='' cd -- "$2" && pwd)
cd "$root"
"${PYTHON:-python3}" scripts/build-fixture.py "$work/fixture" --wallpaper assets/dusk.png
./build-webos.sh "$sdk" "$work/fixture" "$work/app"
mkdir "$work/ipks" "$work/staging"
# ares-package may put the local account name in the inner tar headers.
ares-package "$work/app" -o "$work/staging"
set -- "$work/staging/"*.ipk
[ "$#" = 1 ] && [ -f "$1" ] || exit 1
"${PYTHON:-python3}" scripts/normalize-demo.py "$1" "$work/ipks/${1##*/}"
rm "$1"
rmdir "$work/staging"
printf 'Offline demo ready in %s/ipks/\n' "$work"
