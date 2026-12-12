#!/bin/sh
set -eu

if [ "$#" -ne 3 ]; then
    echo "Usage: $0 BINARY FIXTURE_DIRECTORY PACKAGE_DIRECTORY" >&2
    exit 2
fi
source_dir=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
binary=$1
fixture=$2
output=$3
if [ -e "$output" ]; then
    echo "Package directory must be new: $output" >&2
    exit 2
fi

mkdir -p "$output"
cp "$binary" "$output/liquid-glass-bench"
# webOS runs the installed app under a different UID. A private build
# directory can leave the binary executable only by its build owner.
chmod 755 "$output/liquid-glass-bench"
if [ -f "$fixture/live.json" ]; then
    # Keep the offline demo separate from both a personal build and its bridge.
    node --input-type=module - "$source_dir" "$fixture" "$output" <<'JS'
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
const [root, fixture, output] = process.argv.slice(2);
const info = JSON.parse(readFileSync(join(root, 'appinfo-live.json'), 'utf8'));
const live = JSON.parse(readFileSync(join(fixture, 'live.json'), 'utf8'));
if (live.demo !== false) {
  info.id += '.demo';
  info.title = 'Crystal Demo';
  info.appDescription = 'Offline navigation demo with illustrated tiles';
}
writeFileSync(join(output,'appinfo.json'), JSON.stringify(info, null, 2) + '\n');
JS
elif [ -f "$fixture/foreground-deltas.rgba" ]; then
    cp "$source_dir/appinfo-motion.json" "$output/appinfo.json"
else
    cp "$source_dir/appinfo.json" "$output/"
fi
cp "$source_dir/assets/icon.png" "$output/icon.png"
cp "$source_dir/LICENSE" "$source_dir/THIRD-PARTY.md" "$output/"
cp -R "$source_dir/licenses" "$output/licenses"
if [ -f "$fixture/live.json" ]; then
    node "$source_dir/extract-shaders.mjs" "$output/shaders" --live
else
    node "$source_dir/extract-shaders.mjs" "$output/shaders"
fi
cp "$source_dir/shaders/LICENSE.the-best-liquid-glass" "$output/"
mkdir "$output/fixture"
for file in scene.json wallpaper.rgba glyph.rg; do
    cp "$fixture/$file" "$output/fixture/$file"
done
for file in foreground.rgba foreground-deltas.rgba interaction.json live.json atlas.rgba contrast.rgba timeline.json; do
    if [ -f "$fixture/$file" ]; then
        cp "$fixture/$file" "$output/fixture/"
    fi
done

if [ -f "$fixture/live.json" ]; then
    node "$source_dir/finish-live-atlas.mjs" "$output/fixture"
fi
# The first photo is in the root. Keep the remaining slots contiguous.
i=1
while [ -d "$fixture/$i" ]; do
    mkdir "$output/fixture/$i"
    cp "$fixture/$i/wallpaper.rgba" "$fixture/$i/contrast.rgba" "$output/fixture/$i/"
    i=$((i + 1))
done
