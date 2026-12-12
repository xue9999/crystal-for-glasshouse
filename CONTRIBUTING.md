# Trying Crystal on another TV

The most useful first report is a run of the [offline demo](docs/build.md#offline-demo)
on a different model. You can leave your Home configuration alone.

- Which TV family, firmware, webOS version and Crystal revision did you try?
- Did the first launch and the second launch both work?
- How did the lens respond to quick reversals and moving between rows?
- Did you use the arrow keys, a physical Magic Remote or simulated input?
- What happened when you pressed OK, Back and Home?

If you tested a personal build, include the Glasshouse version and say
whether you launched directly or used the bridge. For timing results,
describe the measurement method and display refresh rate.

Keep serial numbers, IP addresses, personal wallpapers, catalogues,
full traces and device logs private. Please reproduce issues with the
demo art whenever possible. A short sequence of actions, the outcome you
expected and what you saw are usually enough.

## Code changes

Use a focused change with a regression test when possible. Run the
[host checks](docs/development.md#test-the-code) and describe the systems
you tried. For visual changes, compare a still frame and a fast reversal
with the same demo artwork. See the [design guide](DESIGN.md).

Only include assets with permission to redistribute them. Update the
[notices](THIRD-PARTY.md) when changing dependencies or artwork.
