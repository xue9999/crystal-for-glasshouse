# Crystal for Glasshouse

A native Home screen for LG webOS TVs. A circular glass lens follows focus,
magnifying the icon or input beneath it. The wallpaper sets the direction
of the light. The clock, date and two clear trays leave the rest of the
picture visible.

[Watch the nine-second motion preview](docs/motion.mp4) · [Build the demo](docs/build.md) · [Hardware measurements](C6H.md)

![Crystal with a raised lens over the video tile, two clear trays and a mountain lake at dusk](docs/preview.png)

*Desktop replay at 1920 × 1080 with a fixed clock, sample weather and original
demo artwork. The clip contains 60 rendered samples per second. It is an
illustration of the interaction, with no timing claims about your TV.*

## Developer preview 0.16.0

Crystal is an independent project that works with [Glasshouse](https://github.com/rorygallagher2024/glasshouse).
The native app uses Rust, SDL2 and OpenGL ES 3. It runs on the TV.
The existing Glasshouse server handles app and input selection.

| Choose a build | What it does |
| --- | --- |
| **Crystal Demo** | Runs offline with six example icons and three sample inputs. Try moving the lens with the arrow keys or pointer. OK leaves other apps and inputs alone. |
| **Crystal Preview** | Uses your own apps, inputs and wallpapers. OK opens the selected item through Glasshouse. The optional [HTML bridge](bridge/index.html) lets Home open the app. |

The two builds have different application IDs. Start with the demo as an
ordinary app. Leave your Home setting alone until you have tested a personal
build and know how to return to LG Home.

## What works today

- **Focus** follows directional input and pointer motion. It stretches
  during a sweep and settles back into a circle.
- **Wallpapers** rotate in ten-minute slots. Supply up to ten images when
  you build the app. Lighting, label contrast and reflections follow the image.
- **Time and date** come from one local clock reading. The date uses English
  weekday and month names. A personal build follows Glasshouse's 12/24-hour
  preference. The offline demo uses a 24-hour clock.
- **Weather** appears when a personal build receives a current Home Assistant
  reading from Glasshouse. Internet weather is excluded from this preview.
  The compact panel has no provider link. The example in the replay is fictional.

## Before you install

The renderer was developed on a rooted LG C6H with Glasshouse 0.171.0.
The reference installation averaged 60.0 fps in one measured navigation
run. [Read the test conditions and limits](C6H.md) before comparing TVs.
The standalone packaging and bridge still need hardware testing.

The application list, input names and connection labels come from a
**build-time snapshot**. Rebuild to refresh them. Crystal supports up to
24 apps and six inputs, with at least one entry per row. The bundled
Outfit font has limited script coverage. Full localisation and accessibility
testing are still open.

Glasshouse's [community catalog](https://github.com/rorygallagher2024/glasshouse-catalog#custom-launcher-requirements)
accepts web launchers. Crystal requires a separate native installation.
Only the optional HTML bridge goes into the Custom launcher field.

## Get started

1. [Build and launch the offline demo](docs/build.md#offline-demo).
2. [Prepare a personal catalogue](docs/catalogue.md) and [build your own launcher](docs/build.md#personal-build).
3. [Test navigation and recovery](docs/build.md#home-button-and-recovery) before making it your default.
4. [Run the desktop replay and tests](docs/development.md) to work on the renderer.

See the [design guide](DESIGN.md), [rendering notes](docs/renderer.md)
and [contribution guide](CONTRIBUTING.md). Please keep your personal
catalogue, packages, photographs and logs out of public issues and commits.

## Credits

Thanks to Rory Gallagher and the Glasshouse contributors for the launcher
interface and weather artwork, and to lzq20121022-tech for the original
glass shader. Crystal is independent of Glasshouse, LG and Apple.
The source is available under the [MIT licence](LICENSE). See
[third-party notices](THIRD-PARTY.md) for the font, shaders, protocol
bindings and dependencies.
