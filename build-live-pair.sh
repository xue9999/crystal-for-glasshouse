#!/bin/sh
set -eu
if [ "$#" != 4 ]; then
    echo "Usage: $0 WEBOS_SDK LIVE_FIXTURE DIAGNOSTIC_TIMELINE NEW_OUTPUT_DIRECTORY" >&2
    exit 2
fi
root=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd)
sdk=$1
fixture=$2
timeline=$3
output=$4
test -f "$fixture/live.json"
test ! -e "$fixture/timeline.json"
test -f "$timeline"
if [ -e "$output" ]; then
    echo "The output directory must be new: $output" >&2
    exit 2
fi
mkdir -p "$output"
output=$(CDPATH='' cd -- "$output" && pwd)
"$root/build-webos.sh" "$sdk" "$fixture" "$output/live"
cp -R "$output/live" "$output/audit"
node --input-type=module - "$output/audit" <<'JS'
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';

const directory = process.argv[2];
for (const name of ['appinfo.json', 'fixture/live.json']) {
    const file = join(directory, name);
    const record = JSON.parse(readFileSync(file, 'utf8'));
    if (name === 'appinfo.json') record.id += '.audit';
    else record.completionAudit = true;
    writeFileSync(file, JSON.stringify(record, null, 2) + '\n');
}
JS
cp "$timeline" "$output/audit/fixture/timeline.json"
mkdir "$output/ipks"
ares-package "$output/live" --outdir "$output/ipks"
ares-package "$output/audit" --outdir "$output/ipks"
