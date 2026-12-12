# Crystal design and review guide

The design target is clear, translucent navigation over a wallpaper.
Use Apple Liquid Glass as a benchmark. Judge each change by the realism of
the material, the beauty of the composition and how it feels to navigate.
At viewing distance, the viewer should immediately see which item OK will open.
Preserve the two rows, colour icons, glass clock and moving selector.

## How to apply Apple's guidance

- **Keep the photograph visible.** Use the Clear appearance throughout navigation.
  Leave texture and colour intact through the broad centre of each tray. On busy
  or bright backgrounds, protect the input names and connection status
  locally. Let a bright lamp show through the clock. A milky fill across
  the row costs detail even where contrast is already adequate.
  [Materials](https://developer.apple.com/design/human-interface-guidelines/materials)
- **Give the light a source.** Bend nearby detail progressively through the
  curved edge. Let highlights travel with that curve, brightest where it faces
  the light. Leave quieter stretches of rim and a soft shadow beneath. A uniform
  white stroke, fixed rainbow fringe or bright dot over the wallpaper breaks
  this relationship.
  [Meet Liquid Glass, dynamics and adaptivity](https://developer.apple.com/videos/play/wwdc2025/219/?time=89)
- **Make focus part of the tray.** Apple discourages stacking glass surfaces.
  Crystal uses a nested lens. Treat it as a local lift
  within one navigation layer. Keep the circle centred on its tile even at
  the ends of the tray. Let the rim extend above and below the tray.
  Avoid doubled borders, compounded blur and extra shadows at overlaps.
  Keep the icon colour and let the lens bend its silhouette and central mark.
  [Adopting Liquid Glass](https://developer.apple.com/documentation/TechnologyOverviews/adopting-liquid-glass)
- **Respond to intent.** Let focus lift, contact compress and release settle.
  Couple light to those changes. Keep motion interruptible during reversals,
  scrolling and row transfers. Magic Remote hover and directional input share
  one focus target. A click or OK activates it. A wallpaper change leaves it
  in place.
  [Focus and selection](https://developer.apple.com/design/human-interface-guidelines/focus-and-selection#tvOS)

## Native rendering choices

- Give the **selector** a clear, raised dome. At rest on a 1920 × 1080
  surface, use a 236 px circle with a 36 px curved shoulder. Preserve the
  reflected colour from the far side of the icon and the short second
  highlight inside the rim. Keep both trays thinner and quieter. Leave the
  roughly 15 px gap to the other tray clear of the resting lens.
- Bend the **tray edge** with the nearer artwork. The photograph bends
  farther behind it. Keep the line through the glass thin and continuous,
  with no duplicate reflection at the opposite edge of the dome.
- Reflect the **photograph** across the curved shoulder. Windows, lamps and
  sky should give each scene different highlights. A subtle studio light
  keeps the raised lens polished and easy to find even in a dim room. Let
  the light break into short arcs along the rim.
- Let vivid **artwork light the tray** through the lens, even at rest. The
  colour should move with the glass, grow softer with distance and stop
  at the tray boundary. Check magenta, blue and neutral artwork and the
  small green status line. Keep individual letters out of the cast light.
- Let the lens follow the **pointer** freely inside tiles and across gaps.
  Derive direction, speed and acceleration from timestamped screen positions.
  Carry velocity through a turn. Stretch along travel, compress on braking,
  then rebound into the focused tile when the pointer rests. Keep the
  interaction reproducible for identical inputs. Never add random jitter or
  play a fixed transition between tile centres.
- Give the lens **inertia**. A quiet hand should be able to keep the lens
  centred even if the pointer moves a few pixels. Let a deliberate sweep
  cross gaps freely. As the pointer slows between tiles, favour the nearer
  visible icon with a small neutral zone around the midpoint. Keep the
  actual hit areas unchanged. Test a sideways drift between rows, a noisy
  pause near a boundary and a slow sweep with sparse input. Check for sudden
  departures from the selected tile and backwards steps during forward travel.
- Give the unselected tiles **room inside the glass**. On the 1920 × 1080
  Home surface, aim for apps 88–90 px across at rest and 124–126 px under
  the settled lens. Scale the input art and both lines of type together.
  Keep tile centres, pointer targets, tray dimensions and selector travel
  fixed. Check that the selected logo keeps its proportions, with visible
  glass above and below. Check lettering during the crossing and at rest.
- Place the **complete tile** under the lens. Magnify and bend the app
  logo, input pictogram, name and status together as the lens passes.
  Restore the original artwork as it leaves. Keep the opposing glints
  responsive to travel and the photograph's light. Reject any repeated
  letters in the coloured return.
- Give the **outer edge** a faint prismatic split. Let it pick up colour
  from what passes under the curve. Keep the centre crisp and free of
  colour fringes. A flat patch should never acquire a rainbow outline.
- Antialias the **complete glass edge**, including the reflected light.
  Inspect the top corners of both trays, the outside of light and dark
  icons and the inside of a curved numeral at matching clock times.
  Keep the wallpaper sharp and the centres of logos unaltered.
- Keep the **clock** clear. Let the rounded strokes refract the photograph,
  with directional reflections and locally light and dark edges. Check
  numerals against bright skies and detailed highlights.
- Centre the **date** beneath the clock without a backing plate. Keep the
  weekday, day and month on one line. Choose light or dark lettering from
  the photograph under the date, with a soft opposing edge for texture.
- Keep the **weather** in the upper right, clear of the clock. Use the
  same thin glass and local contrast as the trays. Check the place, symbol,
  temperature and condition against both lamplight and sky. The compact view accepts
  only readings from Home Assistant. Verify that an absent reading leaves the photo
  clear and that a change in text or width leaves no old strokes. Keep
  focus on the two rows.
- Keep **wallpaper** pixels unchanged by the lighting calculation. A photo
  change updates the lighting direction, backdrop and contrast grid together.
- In the live shader, use one transmitted sample on a flat face where all
  wavelengths agree. Keep the spectral ray sampling on the curved parts.

The Crystal shader derives from
[The Best Liquid Glass 1.2.0](https://github.com/lzq20121022-tech/the-best-liquid-glass/tree/6ee84fc6a8c502cb475faae43d58e42e089738d5).
The native clear path adapts its
[opposed highlights and OKLab colour treatment](https://github.com/lzq20121022-tech/the-best-liquid-glass/blob/6ee84fc6a8c502cb475faae43d58e42e089738d5/js/shaders.js#L475-L505)
to each photograph and the moving focus contour. Retain the
[MIT notice](shaders/LICENSE.the-best-liquid-glass) in source and packages.

## Review each revision

1. **Match the comparison.** Record the build, shader revision, resolution,
   wallpaper, clock, focus target and pose. Compare native frames against the
   previous build with those inputs fixed. Check every packaged photo, including
   bright and dark scenes. Inspect both full frames and 1:1 crops.
2. **Check the optics.** Use the generated pale grid and coloured stripes to
   judge where straight lines bend and colour concentrates. Use the dark
   controls to judge restrained highlights. Check both a long stripe and one ending under the lens.
   Compare the curved grid and the position of the colour return, then
   verify them again over real photographs. Step through a high-contrast
   name crossing the rim. Look for a fine colour split and check for
   shimmering strokes. Compare the frames just before and at a direction
   change with motion frozen. The artwork and glints should be identical.
3. **Check usability.** Identify focus at both ends and in the middle of
   each row, at rest and in motion. Read the clock and smallest status line
   from the sofa. Test rapid reversals, pointer drag, release, OK and Home.
   Compare a slow glide and a sudden flick between the same neighbours.
   Reverse before arrival, cross rows diagonally and pause in a gap. Check
   that the glass follows the movement, comes to rest without drift and
   leaves focus unambiguous. Distinguish replay, network pointer input and
   physical Magic Remote tests. Record untested accessibility behaviour.
4. **Check delivery.** Use the [native replay and presentation logs](README.md)
   to compare input results, interval distribution and discarded frames at
   matching refresh rates. Check a minute change and wallpaper rollover for
   stale pixels, flicker or lost focus. Track 50 Hz and 60 Hz separately.

These are project review criteria for webOS. Apple's
[TV guidance](https://developer.apple.com/design/human-interface-guidelines/designing-for-tvos)
informs the viewing conditions. Use a moving replay to judge the material in motion.
