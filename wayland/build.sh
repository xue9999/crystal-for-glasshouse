#!/bin/sh
set -eu
if [ "$#" != 2 ]; then
    echo "Usage: $0 WEBOS_SDK PACKAGE_DIRECTORY" >&2
    exit 2
fi
root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
sdk=$(CDPATH='' cd -- "$1" && pwd)
"$sdk/bin/arm-webos-linux-gnueabi-gcc" --sysroot="$sdk/arm-webos-linux-gnueabi/sysroot" \
    -std=gnu99 -Wall -Werror -fPIC -Os -shared -o "$2/presentation-feedback.so" "$root/feedback.c" "$root/presentation.c" \
    -lwayland-client -lSDL2
"$sdk/bin/arm-webos-linux-gnueabi-gcc" --sysroot="$sdk/arm-webos-linux-gnueabi/sysroot" \
    -std=gnu99 -Wall -Werror -fPIC -Os -shared -o "$2/frame-callback.so" "$root/frame-callback.c" "$root/opaque-surface.c" \
    -lwayland-client -lSDL2 -lEGL
