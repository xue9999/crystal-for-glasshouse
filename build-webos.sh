#!/bin/sh
set -eu

if [ "$#" -ne 3 ]; then
    echo "Usage: $0 WEBOS_SDK FIXTURE_DIRECTORY PACKAGE_DIRECTORY" >&2
    exit 2
fi
root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
sdk=$(CDPATH='' cd -- "$1" && pwd)
fixture=$2
output=$3
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT HUP INT TERM

# Explicit sysroot keeps the relocated toolchain from resolving absolute SDK paths against the host.
export LIQUID_GLASS_WEBOS_GCC="$sdk/bin/arm-webos-linux-gnueabi-gcc"
export LIQUID_GLASS_WEBOS_SYSROOT="$sdk/arm-webos-linux-gnueabi/sysroot"
cat > "$work/linker" <<'LINKER'
#!/bin/sh
set -eu
exec "$LIQUID_GLASS_WEBOS_GCC" --sysroot="$LIQUID_GLASS_WEBOS_SYSROOT" "$@"
LINKER
chmod +x "$work/linker"

# The old SDK has no getauxval export. C6H glibc resolves the real function at runtime.
cat > "$work/getauxval.c" <<'SOURCE'
#define _GNU_SOURCE
#include <dlfcn.h>
#include <errno.h>

unsigned long getauxval(unsigned long type)
{
    typedef unsigned long (*read_auxv)(unsigned long);
    read_auxv next = (read_auxv) dlsym(RTLD_NEXT, "getauxval");
    if (next)
        return next(type);
    errno = ENOENT;
    return 0;
}
SOURCE
"$work/linker" -fPIC -c "$work/getauxval.c" -o "$work/getauxval.o"
export CARGO_TARGET_ARMV7_UNKNOWN_LINUX_GNUEABI_LINKER="$work/linker"
# Avoid host usernames in Rust panic locations. Use Cargo's encoded flags to
# preserve spaces in temporary directories, home paths and build roots.
sep=$(printf '\037')
flags=${CARGO_ENCODED_RUSTFLAGS:-}
if [ -z "$flags" ] && [ -n "${RUSTFLAGS:-}" ]; then
    flags=$(printf '%s' "$RUSTFLAGS" | tr ' ' '\037')
fi
flags="${flags:+$flags$sep}-C${sep}link-arg=$work/getauxval.o"
flags="$flags$sep--remap-path-prefix=$root=crystal$sep--remap-path-prefix=$HOME=home"
export CARGO_ENCODED_RUSTFLAGS="$flags$sep--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo"
target_dir=${CARGO_TARGET_DIR:-"$root/target"}
cargo build --manifest-path "$root/Cargo.toml" --target-dir "$target_dir" --release --locked --target armv7-unknown-linux-gnueabi
"$root/package.sh" "$target_dir/armv7-unknown-linux-gnueabi/release/liquid-glass-bench" "$fixture" "$output"

if [ -f "$fixture/live.json" ]; then
    "$root/wayland/build.sh" "$sdk" "$output"
    "$work/linker" -std=gnu99 -Wall -Werror -fPIC -O2 -shared \
        -I"$LIQUID_GLASS_WEBOS_SYSROOT/usr/include/freetype2" \
        -o "$output/live-clock.so" "$root/live-clock.c" -lfreetype
    cp "$root/assets/Outfit.ttf" "$root/assets/OFL-Outfit.txt" "$output/"
fi
# Retain the notices for the exact Rust toolchain linked into this build.
std_notice="$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html"
if [ -f "$std_notice" ]; then
    cp "$std_notice" "$output/licenses/Rust-stdlib.html"
fi
