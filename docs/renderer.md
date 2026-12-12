# Rendering and input

## Artwork and lens

Crystal draws each tile at 85% of its original size around the same
centre, independently of the focus spring and hit area. The 236 px dome
extends 27 px past each horizontal edge of the tray. The curved shoulder
occupies the outer 36 px. The dome compresses evenly on press and returns
to a circle when travel and rebound settle. The combined lift and
magnification take a typical 88 px icon to 126 px on the 1080p surface.
The logo, input symbol, name and status all follow the same rays.

The clock and trays use four samples per pixel on a 3840 × 2160 grid.
The renderer draws tiles into the existing mipmap scratch buffer and
averages each 2 × 2 block into the 1920 × 1080 base layer. All samples
share the original photo texel outside the glass. On the clock, the
edge filter follows the subpixel spacing so the four samples preserve
the thin highlights of the glyph field. Clock changes update only the
affected area. The moving lens reuses the filtered base and
applies a wider coverage ramp to its own edge.

The atlas packer integrates the rim and coverage over a 4 × 4 grid
along rounded app edges. It checks the source alpha mask before fitting
a plate, so irregular silhouettes and cutouts keep their shape. The
artwork shader filters the outer band of minified icons. At pack time,
a local contrast adjustment restores fine strokes inside each logo.
The two input label lines gain about 0.09 display pixels on either side
of a solid stroke at rest. The pictogram and label positions stay fixed.

The tray sits closer to the lens than the photograph. To keep the two
depths distinct, the shader subtracts the original photo from the tray
image at the projected artwork position. It filters this difference
where the rim compresses the tray edge, then adds the light and shade
back over the refracted photograph. Colour from a vivid icon stays on
the supporting tray when the lens rests near the other row.

The lens projects four subpixel positions through the curved face
before combining the sharpened artwork. At the outer edge, one display
pixel can cover more than eight artwork texels. Two parallel strips
sample that footprint. Nine reads per strip supply seven samples per
colour, with red and blue offset in opposite directions by up to one
seventh of a display pixel each. The offset includes coverage, so thin
letters split where they cross the rim. Two separate rays set the
filter width for the photograph.

A direction changes the destination immediately. The outgoing and incoming
artwork and highlights follow the actual lift of each tile. Scrolling
preserves the fractional position of the artwork from the first frame.

The renderer keeps a transparent full-screen layer for unselected tiles,
rim reflections and colour spill. A window follows the lens in 16 px steps.
The same 768 × 704 RGBA8 texture (about 2.06 MiB) covers 384 × 352 stage
units in both modes. Each output pixel spans two detail texels per axis
at 1080p and one at 2160p. This preserves the extra
detail in input glyphs and avoids enlarging a downscaled icon. A moving
window includes unchanged neighbours, even when only one tile needs repair.
Rays outside the window fall back to the full layer. Scrolling and changes
to artwork invalidate both the old and new rectangles.

The raised surface uses the same normal for reflection and transmission.
The front reflection samples the photograph along the reflected direction.
A soft studio light gives a second cue on dark backgrounds. Four coarser
levels of the artwork texture supply the colour cast onto the tray. They
are updated only where the artwork changes. Level zero supplies the surrounding
artwork at screen resolution.

## Pointer behaviour

In live use, the lens follows the Magic Remote inside a tile and through the
gaps. The speed and acceleration of the on-screen pointer come from timed SDL
positions. Steering changes the direction of the stretch and the reflected
light. Stopping lets the lens spring back to the tile that has focus.
Home compares net velocity to speed along the travelled path over a 60 ms
time constant. Small changes of direction lose influence, even if the pointer
keeps sending events. At low speed, movement on one axis can leave the other
centred on the icon. The input spring carries force between reports, then
releases it when movement stops.

Hovering directly over a tile selects it immediately. In a gap, Home considers
the nearest visible centre. A 7 px margin on each side of the midpoint
prevents focus alternating over small movements. A new candidate must remain
the best choice for 55 ms. The next frame can complete that choice even if the
remote sends no more events. Clicks still require press and release on the
same rounded tile. Hover alone never opens an app.

For a diagnostic replay, include an optional `pointer` array of hover samples
in time order. Give `x` and `y` in stage pixels and `atMs` in milliseconds.
At equal timestamps the renderer processes keys first. It
feeds both through the live event handler. For example, this short trace
moves within the first tile, crosses the gap and settles on the second.

```json
{
  "pointer": [
    {"atMs": 0, "x": 300, "y": 607},
    {"atMs": 20, "x": 332, "y": 607},
    {"atMs": 40, "x": 405, "y": 606},
    {"atMs": 60, "x": 482, "y": 601},
    {"atMs": 80, "x": 556, "y": 607}
  ],
  "samples": [0, 20, 40, 60, 80, 120, 160, 240, 400, 800]
}
```

Keep `fixture/timeline.json` out of the interactive package. The diagnostic
trace supplies input only. Motion is computed in the renderer on every run.

For repeatable image comparisons, pass `--live-timeline /path/to/timeline.json` on a manual launch or include `timeline.json` in the fixture. The app writes `poses.jsonl` and the selected optical and composite RGBA readbacks. Set `completionAudit` in a separate diagnostic fixture to measure through `glFinish` before swapping. The diagnostic measures wall time including GLES completion. For driver-supported GPU timer queries, set `gpuTiming` or pass `--live-gpu-timing`.
