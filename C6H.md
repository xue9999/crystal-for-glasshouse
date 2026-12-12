# Hardware notes from the LG C6H

These measurements come from the reference launcher that preceded the
standalone preview. The public demo has different artwork and packaging.
Its desktop replay cannot establish the refresh rate of a physical TV.

## Test environment

| Component | Reference configuration |
| --- | --- |
| Display | LG OLED77C6ELB, 77-inch C6H |
| Firmware | 43.22.38, webOS SDK 11.2.0 |
| Server | Glasshouse 0.171.0 |
| Renderer | Rust, SDL2, OpenGL ES 3, Wayland |
| Framebuffer | 1920 × 1080 at 60 Hz |
| Last reference run | 12 December 2026 |

## Navigation

The launcher requested Wayland presentation feedback. Consecutive presented
frames during active motion supplied the intervals. Idle time was excluded.
The mean frame rate is the reciprocal of the mean interval. A missed time
budget and a discarded presentation are different events.

| Reference version | Ready after startup | Active intervals | Mean fps | Longest interval | Discards |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.13.0 | 1.195 s | 4,273 | 60.0 | 16.714 ms | 0 |
| 0.14.0 | 1.224 s | 1,664 | 60.0 | 16.695 ms | 0 |
| 0.15.0 | 1.305 s | 4,065 | 59.993 | 24.989 ms | 0 |
| 0.16.0 | 1.406 s | 1,665 | 60.0 | 16.736 ms | 0 |

All 80 timed directions changed focus on 0.16.0. The app received 82
pointer movements. The local clock advanced during the run, the date
stayed centred and Home returned from the Glasshouse dashboard. Input
was sent over the network. The reference package had a validated
device-specific shader cache. The standalone preview compiles the shaders
on the target and its first launch may take longer.

## Why the renderer targets 1080p

Five configurations produced a 3840 × 2160 application framebuffer on this
TV. Across 18 samples including the 1080p control, the active graphics
plane remained 1920 × 1080 at 60 Hz. A one-pixel UHD stripe pattern lost
its contrast on the display path. Two-pixel UHD stripes matched one-pixel
1080p stripes. The resolution of the app buffer alone was misleading.

On the same GPU, a separate offscreen test of the 0.14.0 renderer measured
a median 7.185 ms through GPU completion at 1080p and 23.817 ms for full
4K. Full 4K exceeded the 16.67 ms budget in all 448 moving frames tested.
Those measurements exclude buffer swaps and display composition. Crystal
keeps a 1080p output and spends extra samples on the clock, curved edges
and moving artwork.

## Help verify another TV

Start with the offline demo. Report the model family, firmware, webOS
version, Crystal build, input method, refresh rate and what happened. Check
the first launch, fast reversals, movement between rows, Back and a second
launch. A successful launch on another model is useful even without timing
data. Avoid sharing serial numbers, network details or full trace files.

Open questions include cold boot, physical Magic Remote behaviour,
accessibility, low-memory recovery, other graphics drivers and 50 Hz
displays. The new bridge, new package IDs and host-side catalogue export
also need an end-to-end test on a TV.
