use std::ffi::{c_char, c_int, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use libloading::Library;
use serde::Deserialize;

use super::art::Contrast;
use super::caption::{self, Font};
use crate::fixture::{Glyph, Scene, Shape};
use crate::renderer::{LiveSprite, Renderer};
use crate::Result;

// Matches struct local_clock. As in struct tm, weekday starts at Sunday
// and month at January, both numbered from zero.
#[repr(C)]
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct LocalClock {
    minute: c_int,
    weekday: c_int,
    day: c_int,
    month: c_int,
}

impl LocalClock {
    fn valid(self) -> bool {
        (0..1440).contains(&self.minute)
            && (0..7).contains(&self.weekday)
            && (1..=31).contains(&self.day)
            && (0..12).contains(&self.month)
    }

    fn date(self) -> String {
        const WEEKDAYS: [&str; 7] = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        const MONTHS: [&str; 12] = [
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ];
        format!(
            "{}, {} {}",
            WEEKDAYS[self.weekday as usize], self.day, MONTHS[self.month as usize]
        )
    }
}

type ReadClock = unsafe extern "C" fn(*mut LocalClock) -> c_int;
type Raster = unsafe extern "C" fn(
    *const c_char,
    *const c_char,
    c_int,
    c_int,
    c_int,
    c_int,
    *mut u8,
) -> c_int;
const PREFERENCES_POLL: Duration = Duration::from_secs(30);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClockPreference {
    clock_hour12: bool,
}

fn preferred_hour12(port: u16) -> Option<bool> {
    let response =
        super::input::local_request(port, "GET", "/api/caps", "", Duration::from_millis(100))
            .ok()?;
    Some(
        serde_json::from_str::<ClockPreference>(&response)
            .ok()?
            .clock_hour12,
    )
}

pub(super) struct Face {
    pub(super) text: String,
    pub(super) date: String,
    pub(super) field: Arc<Vec<u8>>,
    // Top-down, half-open texels relative to the preceding face. None means full upload.
    pub(super) damage: Option<[i32; 4]>,
}

// A separate strip keeps minute updates independent of the date. Both
// colour variants stay resident so changing photographs needs no raster.
const DATE_WIDTH: usize = 960;
const DATE_HEIGHT: usize = 120;

pub(super) fn reserve_date(width: u32, height: u32) -> Option<u32> {
    let end = height.checked_add(DATE_HEIGHT as u32)?;
    (width >= 2 * DATE_WIDTH as u32 && end <= 4096).then_some(end)
}

pub(super) struct Date {
    pub(super) text: String,
    row: u32,
    width: u32,
}

impl Date {
    pub(super) fn upload(
        directory: &Path,
        renderer: &mut Renderer,
        row: u32,
        text: &str,
    ) -> Result<Self> {
        const PAD: usize = 12;
        let line = Font::open(directory)?.raster(text, 72, 510, 255, DATE_WIDTH - 2 * PAD)?;
        let mut mask = vec![0; DATE_WIDTH * DATE_HEIGHT];
        line.paint(&mut mask, DATE_WIDTH, PAD, 83);
        // Keep the centred origin on a whole display pixel at 2x.
        let width = (line.advance + 2 * PAD).next_multiple_of(4);
        renderer.update_artwork_strip(
            row,
            2 * width as u32,
            DATE_HEIGHT as u32,
            &caption::colourways(&mask, DATE_WIDTH, width),
        )?;
        Ok(Self {
            text: text.to_owned(),
            row,
            width: width as u32,
        })
    }

    pub(super) fn sprite(&self, clock: &Shape, scene: &Scene, contrast: &Contrast) -> LiveSprite {
        let x = clock.x - f64::from(self.width) / 4.0;
        let y = clock.y + clock.h / 2.0 - 4.0 - DATE_HEIGHT as f64 / 4.0;
        caption::sprite(
            [self.width, DATE_HEIGHT as u32],
            self.row,
            [x, y],
            scene,
            contrast,
        )
    }
}

// Compare the finished RG field on the clock worker. Bearings and centering can
// move more than one digit, and stem widths can change beyond the ink itself.
fn changed_texels(previous: &[u8], next: &[u8], width: usize) -> Option<[i32; 4]> {
    let rows = previous
        .chunks_exact(2 * width)
        .zip(next.chunks_exact(2 * width));
    let (mut left, mut top, mut right, mut bottom) = (width, usize::MAX, 0, 0);
    for (y, (a, b)) in rows.enumerate() {
        if a == b {
            continue;
        }
        let mut changes = a
            .iter()
            .zip(b)
            .enumerate()
            .filter_map(|(i, (x, y))| (x != y).then_some(i / 2));
        if let Some(first) = changes.next() {
            left = left.min(first);
            right = right.max(changes.next_back().unwrap_or(first) + 1);
            top = top.min(y);
            bottom = y + 1;
        }
    }
    (left < right).then_some([left as i32, top as i32, right as i32, bottom as i32])
}

pub(super) struct WallClock {
    pub(super) glyph: Glyph,
    pub(super) updates: Receiver<std::result::Result<Face, String>>,
    _stop: Sender<()>,
}

struct Source {
    read_clock: ReadClock,
    raster: Raster,
    font: CString,
    font_size: c_int,
    letter_spacing: c_int,
    glyph: Glyph,
    scale: f32,
    _library: Library,
}

impl Source {
    fn new(library: &Path, font: &Path, shape: &Shape) -> Result<Self> {
        let glyph = shape.glyph.as_ref().ok_or("clock has no glyph metadata")?;
        let scale = glyph.height as f32 / shape.h as f32;
        // The CSS clock has one line at 188px, padded when its glass field is made.
        let font_size = (shape.h as f32 - 2.0 * glyph.range) * scale;
        if glyph.width < 3
            || glyph.height < 3
            || glyph.range <= 0.0
            || !scale.is_finite()
            || scale <= 0.0
            || font_size <= 0.0
        {
            return Err("invalid live clock dimensions".into());
        }
        let library = unsafe { Library::new(library)? };
        Ok(Self {
            read_clock: unsafe { *library.get(b"liquid_clock_read\0")? },
            raster: unsafe { *library.get(b"liquid_clock_raster\0")? },
            font: CString::new(font.as_os_str().as_bytes())?,
            font_size: (font_size * 64.0).round() as c_int,
            letter_spacing: (-7.0 * scale * 64.0).round() as c_int,
            glyph: glyph.clone(),
            scale,
            _library: library,
        })
    }

    fn read(&self) -> Result<LocalClock> {
        let mut local = LocalClock::default();
        if unsafe { (self.read_clock)(&mut local) } != 0 || !local.valid() {
            return Err("can't read the TV's local date and time".into());
        }
        Ok(local)
    }

    fn face(&self, local: LocalClock, hour12: bool) -> Result<Face> {
        let text = minute_text(local.minute, hour12);
        let c_text = CString::new(text.as_str())?;
        let width = self.glyph.width;
        let height = self.glyph.height;
        let mut coverage = vec![0; width as usize * height as usize];
        let result = unsafe {
            (self.raster)(
                self.font.as_ptr(),
                c_text.as_ptr(),
                width,
                height,
                self.font_size,
                self.letter_spacing,
                coverage.as_mut_ptr(),
            )
        };
        if result != 0 {
            return Err("can't rasterize the Outfit clock".into());
        }
        Ok(Face {
            text,
            date: local.date(),
            field: Arc::new(field(
                &coverage,
                width as usize,
                self.scale,
                self.glyph.range,
            )),
            damage: None,
        })
    }
}

impl WallClock {
    pub(super) fn open(
        directory: &Path,
        shape: &Shape,
        port: Option<u16>,
    ) -> Result<Option<(Self, Face)>> {
        let library = directory.join("live-clock.so");
        let font = directory.join("Outfit.ttf");
        if !library.is_file() && !font.is_file() {
            return Ok(None);
        }
        let source = Source::new(&library, &font, shape)?;
        let preference = port.and_then(preferred_hour12);
        let mut hour12 = preference.unwrap_or(false);
        let initial_time = source.read()?;
        let initial = source.face(initial_time, hour12)?;
        let mut previous = Arc::clone(&initial.field);
        let glyph = source.glyph.clone();
        let (send, updates) = mpsc::channel();
        let (stop, shutdown) = mpsc::channel();
        thread::Builder::new()
            .name("liquid-clock".into())
            .spawn(move || {
                let mut shown = (initial_time, hour12);
                let mut next_preference = Instant::now()
                    + if preference.is_some() {
                        PREFERENCES_POLL
                    } else {
                        Duration::from_secs(5)
                    };
                while shutdown.recv_timeout(Duration::from_secs(1))
                    == Err(RecvTimeoutError::Timeout)
                {
                    if Instant::now() >= next_preference {
                        hour12 = port.and_then(preferred_hour12).unwrap_or(hour12);
                        next_preference = Instant::now() + PREFERENCES_POLL;
                    }
                    let new_face = source.read().and_then(|local| {
                        if (local, hour12) == shown {
                            return Ok(None);
                        }
                        let mut face = source.face(local, hour12)?;
                        face.damage =
                            changed_texels(&previous, &face.field, source.glyph.width as usize);
                        previous = Arc::clone(&face.field);
                        shown = (local, hour12);
                        Ok(Some(face))
                    });
                    if let Some(result) = new_face.transpose() {
                        if send
                            .send(result.map_err(|error| error.to_string()))
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            })?;
        Ok(Some((
            Self {
                glyph,
                updates,
                _stop: stop,
            },
            initial,
        )))
    }
}

fn minute_text(minute: c_int, hour12: bool) -> String {
    let (hour, minute) = (minute / 60, minute % 60);
    if hour12 {
        let hour_on_face = (hour + 11) % 12 + 1;
        let meridiem = if hour < 12 { "AM" } else { "PM" };
        format!("{hour_on_face}:{minute:02} {meridiem}")
    } else {
        format!("{hour:02}:{minute:02}")
    }
}

// Match the browser's two-channel contour field: signed distance and the
// width of the adjacent stem or counter wall, measured along the edge normal.
fn field(coverage: &[u8], width: usize, scale: f32, range: f32) -> Vec<u8> {
    let mut depth = squared_distance(coverage, width, true);
    let paper = squared_distance(coverage, width, false);
    let mut field = vec![0; coverage.len() * 2];
    for (i, &alpha) in coverage.iter().enumerate() {
        let distance = match alpha {
            0 => depth[i].sqrt() - 0.5,
            255 => 0.5 - paper[i].sqrt(),
            _ => 0.5 - f32::from(alpha) / 255.0,
        };
        depth[i] = -distance;
        field[2 * i] = (128.0 + distance * 127.0 / (scale * range))
            .round()
            .clamp(1.0, 255.0) as u8;
    }
    let limit = 2.0 * range * scale;
    let height = coverage.len() / width;
    for y in 1..height - 1 {
        for x in 1..width - 1 {
            let i = y * width + x;
            if depth[i] < -1.0 {
                continue;
            }
            let gx = depth[i + 1] - depth[i - 1];
            let gy = depth[i + width] - depth[i - width];
            let length = (gx * gx + gy * gy).sqrt();
            let mut crest = depth[i];
            if length > 0.001 {
                let (dx, dy) = (gx / length * 0.75, gy / length * 0.75);
                let (mut sx, mut sy) = (x as f32 + dx, y as f32 + dy);
                let mut step = 0.75;
                while step < limit
                    && sx >= 0.0
                    && sy >= 0.0
                    && sx < (width - 1) as f32
                    && sy < (height - 1) as f32
                {
                    let next = sample(&depth, width, sx, sy);
                    if next <= crest {
                        break;
                    }
                    crest = next;
                    sx += dx;
                    sy += dy;
                    step += 0.75;
                }
            }
            field[2 * i + 1] = (crest * 255.0 / limit).round().clamp(1.0, 255.0) as u8;
        }
    }
    field
}

fn sample(depth: &[f32], width: usize, x: f32, y: f32) -> f32 {
    let (left, top) = (x as usize, y as usize);
    let (sx, sy) = (x - left as f32, y - top as f32);
    let i = top * width + left;
    (depth[i] * (1.0 - sx) + depth[i + 1] * sx) * (1.0 - sy)
        + (depth[i + width] * (1.0 - sx) + depth[i + width + 1] * sx) * sy
}

fn squared_distance(coverage: &[u8], width: usize, inside: bool) -> Vec<f32> {
    let height = coverage.len() / width;
    let size = width.max(height);
    let far = (width * width + height * height + 1) as f32;
    let mut field = vec![0.0; coverage.len()];
    let mut line = vec![0.0; size];
    let mut result = vec![0.0; size];
    let mut sites = vec![0; size];
    let mut cuts = vec![0.0; size + 1];
    for (row, alpha) in coverage.chunks_exact(width).enumerate() {
        for (sample, &value) in line.iter_mut().zip(alpha) {
            *sample = if (value >= 128) == inside { 0.0 } else { far };
        }
        transform(&line[..width], &mut result, &mut sites, &mut cuts);
        field[row * width..(row + 1) * width].copy_from_slice(&result[..width]);
    }
    for column in 0..width {
        for (row, sample) in line.iter_mut().take(height).enumerate() {
            *sample = field[row * width + column];
        }
        transform(&line[..height], &mut result, &mut sites, &mut cuts);
        for (row, &distance) in result.iter().take(height).enumerate() {
            field[row * width + column] = distance;
        }
    }
    field
}

// An exact Euclidean distance transform is separable. Each 1D pass keeps the
// lower envelope of parabolas centered on the preceding pass's samples.
fn transform(line: &[f32], result: &mut [f32], sites: &mut [usize], cuts: &mut [f32]) {
    let mut last = 0;
    sites[0] = 0;
    cuts[0] = f32::NEG_INFINITY;
    cuts[1] = f32::INFINITY;
    for (i, &value) in line.iter().enumerate().skip(1) {
        let crossing = loop {
            let site = sites[last];
            let crossing =
                (value - line[site] + (i * i - site * site) as f32) / (2 * (i - site)) as f32;
            if crossing > cuts[last] {
                break crossing;
            }
            last -= 1;
        };
        last += 1;
        sites[last] = i;
        cuts[last] = crossing;
        cuts[last + 1] = f32::INFINITY;
    }
    last = 0;
    for (x, distance) in result.iter_mut().take(line.len()).enumerate() {
        while cuts[last + 1] < x as f32 {
            last += 1;
        }
        let diff = x.abs_diff(sites[last]);
        *distance = (diff * diff) as f32 + line[sites[last]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_and_weather_have_disjoint_atlas_rows() {
        let end = reserve_date(1920, 2240).unwrap();
        assert_eq!(end, 2360);
        assert_eq!(crate::live::weather::reserve(1920, end), Some(2552));
        assert_eq!(reserve_date(1919, 2240), None);
        assert_eq!(reserve_date(1920, 4000), None);
    }

    #[test]
    fn damage_includes_erased_ink_stem_changes_and_the_last_texel() {
        let mut old = [0; 2 * 8 * 4];
        let mut new = old;
        old[2 * (8 + 4)] = 50;
        new[2 * (8 + 5)] = 70;
        new[2 * (16 + 3) + 1] = 90;
        assert_eq!(changed_texels(&old, &new, 8), Some([3, 1, 6, 3]));
        new[63] = 1;
        assert_eq!(changed_texels(&old, &new, 8), Some([3, 1, 8, 4]));
        assert_eq!(changed_texels(&new, &new, 8), None);
    }

    #[test]
    fn date_advances_at_midnight_and_stays_on_the_same_day_at_noon() {
        let evening = LocalClock {
            minute: 1439,
            weekday: 4,
            day: 31,
            month: 11,
        };
        let midnight = LocalClock {
            minute: 0,
            weekday: 5,
            day: 1,
            month: 0,
        };
        let noon = LocalClock {
            minute: 720,
            ..midnight
        };
        assert_eq!(evening.date(), "Thursday, 31 December");
        assert_eq!(midnight.date(), "Friday, 1 January");
        assert_eq!(minute_text(midnight.minute, true), "12:00 AM");
        assert_eq!(noon.date(), midnight.date());
        assert_eq!(minute_text(noon.minute, true), "12:00 PM");
    }

    #[test]
    fn resuming_at_the_same_minute_on_another_day_changes_the_clock() {
        let today = LocalClock {
            minute: 947,
            weekday: 6,
            day: 12,
            month: 11,
        };
        let tomorrow = LocalClock {
            weekday: 0,
            day: 13,
            ..today
        };
        assert_eq!(today.date(), "Saturday, 12 December");
        assert_eq!(tomorrow.date(), "Sunday, 13 December");
        assert_ne!((today, true), (tomorrow, true));
        assert!(today.valid() && tomorrow.valid());
        assert!(!LocalClock { month: 12, ..today }.valid());
        assert!(!LocalClock {
            weekday: -1,
            ..today
        }
        .valid());
        assert!(!LocalClock { day: 0, ..today }.valid());
    }

    #[test]
    fn formats_local_midnight_noon_and_evening_using_the_tv_preference() {
        assert_eq!(minute_text(0, false), "00:00");
        assert_eq!(minute_text(367, false), "06:07");
        assert_eq!(minute_text(720, false), "12:00");
        assert_eq!(minute_text(1439, false), "23:59");
        assert_eq!(minute_text(0, true), "12:00 AM");
        assert_eq!(minute_text(367, true), "6:07 AM");
        assert_eq!(minute_text(720, true), "12:00 PM");
        assert_eq!(minute_text(1439, true), "11:59 PM");
    }

    #[test]
    fn uses_exact_squared_distance_and_signed_ink() {
        let mut alpha = [0; 7 * 7];
        alpha[24] = 255;
        let distance = squared_distance(&alpha, 7, true);
        assert_eq!(distance[24], 0.0);
        assert_eq!(distance[25], 1.0);
        assert_eq!(distance[0], 18.0);
        let glyph = field(&alpha, 7, 1.5, 18.0);
        assert!(glyph[48] < 128 && glyph[49] > 0);
        assert!(glyph[50] > 128);
    }
}
