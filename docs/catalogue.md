# Personal app and input rows

The public demo builds offline. For a personal build, run the exporter on
your computer while Glasshouse is running on your TV. The exporter takes
a snapshot at build time. Repeat the export and rebuild to refresh icons,
app order, device names or connection labels.

## Read the catalogue

Run from the checkout with the build dependencies installed. Set `TV_IP` to
the TV's private IPv4 address and `WALLPAPER` to a local image file. The
example creates a new working directory outside the checkout.

```sh
work=$(mktemp -d)
python3 scripts/export-catalogue.py "$TV_IP" "$work/home.json"
python3 scripts/build-fixture.py "$work/fixture" \
    --wallpaper "$WALLPAPER" --catalogue "$work/home.json"
```

Use `$work/fixture` as the fixture directory when packaging. If the
dashboard uses a port other than 8080, pass the same `--port` to both
commands. The host address is only used for the export.

By default the first six visible apps and first three visible inputs are
selected in Glasshouse Home order. Apps in **More apps** come last. Set
`--apps` from 1 to 24 and `--inputs` from 1 to 6 to change the limits. The
two rows each need at least one supported visible tile. Review the JSON
before building. You can remove entries or reorder the two lists. Keep
each ID unchanged so the launcher can open the corresponding tile.

## What the exporter reads and saves

The exporter uses the Glasshouse 0.171.0 HTTP routes. It requests
`GET /api/home/catalogue` and, for selected apps with a recognised local
icon path, `GET /api/home/icon?id=…`. These internal routes may change
in later Glasshouse versions. It accepts a literal private or loopback
IPv4 address and does not follow redirects, use a proxy or fetch remote
icons. Pass `--no-icons` to read only the catalogue.

The JSON contains two lists, `apps` and `inputs`. Each entry carries an
ID and a display title. Input entries also record the tuner flag and mark
unused ports or sources without a signal as `unused` for the status label. Supported app icons are saved as PNG files under
`home-icons/` alongside `home.json`, with relative paths in the JSON.
Choose a fresh output name for each export.

The exporter skips hidden entries, saved web pages, network media servers,
Crystal itself, synthetic navigation tiles and IDs with unsupported
characters. It honours the Glasshouse setting for hiding unused inputs.
The raw response, including unrelated Home settings, is discarded.

**Keep personal builds private.** Device names, app choices, artwork and
photos can identify the household. Keep the export, fixture, captures and
resulting IPK outside the source tree and release archives.
