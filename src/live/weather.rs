use std::path::Path;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use serde::Deserialize;

use super::art::Contrast;
use super::caption::{self, Font};
use crate::fixture::{Finish, Scene, Shape};
use crate::renderer::{LiveSprite, Renderer};
use crate::Result;

// Two colourways share one strip below the tile atlas. The artwork shader
// resolves each 2 × 2 block into a display pixel.
const MAX_WIDTH: usize = 880;
const HEIGHT: usize = 192;
const ICON: usize = 112;
const ICONS: &[u8; ICON * ICON * 16] = include_bytes!("weather-icons.a8");
const CONDITIONS: [(&str, &str); 16] = [
    ("clear-night", "Clear night"),
    ("sunny", "Sunny"),
    ("partlycloudy", "Partly cloudy"),
    ("cloudy", "Cloudy"),
    ("fog", "Fog"),
    ("rainy", "Rainy"),
    ("pouring", "Heavy rain"),
    ("snowy", "Snowy"),
    ("snowy-rainy", "Snow and rain"),
    ("hail", "Hail"),
    ("lightning", "Lightning"),
    ("lightning-rainy", "Thunderstorms"),
    ("windy", "Windy"),
    ("windy-variant", "Windy"),
    ("exceptional", "Severe weather"),
    ("other", ""),
];

#[derive(Deserialize)]
pub(super) struct Reading {
    ok: bool,
    source: String,
    temp: f64,
    city: Option<String>,
    condition: Option<String>,
}

#[derive(PartialEq, Debug)]
struct Label {
    degrees: i32,
    city: String,
    condition: usize,
}

impl Reading {
    fn label(self) -> Option<Label> {
        // This compact layout has no provider link. Accept only readings
        // supplied via the user's Home Assistant integration.
        if self.source != "ha" || !self.ok || !(-200.0..=250.0).contains(&self.temp) {
            return None;
        }
        let condition = CONDITIONS
            .iter()
            .position(|&(id, _)| Some(id) == self.condition.as_deref())
            .unwrap_or(CONDITIONS.len() - 1);
        Some(Label {
            // Glasshouse already chooses the unit. Match Math.round, including negative halves.
            degrees: (self.temp + 0.5).floor() as i32,
            city: self
                .city
                .unwrap_or_default()
                .trim()
                .chars()
                .filter(|c| !c.is_control())
                .take(80)
                .collect(),
            condition,
        })
    }
}

fn current(port: u16) -> Option<Label> {
    let json =
        super::input::local_request(port, "GET", "/api/home/weather", "", Duration::from_secs(1))
            .ok()?;
    serde_json::from_str::<Reading>(&json).ok()?.label()
}

pub(super) struct Badge {
    width: usize,
    pixels: Vec<u8>,
}

impl Badge {
    pub(super) fn preview(directory: &Path, reading: Reading) -> Result<Self> {
        let label = reading.label().ok_or("invalid weather fixture")?;
        Self::render(&Font::open(directory)?, &label)
    }

    fn render(font: &Font, label: &Label) -> Result<Self> {
        let mut mask = vec![0; MAX_WIDTH * HEIGHT];
        let icon = &ICONS[label.condition * ICON * ICON..][..ICON * ICON];
        for (row, src) in icon.as_chunks::<ICON>().0.iter().enumerate() {
            let at = ((HEIGHT - ICON) / 2 + row) * MAX_WIDTH + 40;
            mask[at..at + ICON].copy_from_slice(src);
        }

        let temp = font.raster(&format!("{}°", label.degrees), 104, 495, 255, 308)?;
        temp.paint(&mut mask, MAX_WIDTH, 166, 133);
        let x = 166 + temp.advance + 34;
        let room = MAX_WIDTH - x - 48;
        let mut lines = Vec::new();
        // An unsupported place name should not hide the temperature.
        if !label.city.is_empty() {
            if let Ok(city) = font.raster(&label.city, 52, 580, 255, room) {
                lines.push(city);
            }
        }
        let condition = CONDITIONS[label.condition].1;
        if !condition.is_empty() {
            lines.push(font.raster(condition, 41, 500, 247, room)?);
        }
        let mut width = x + 12;
        let baselines = if lines.len() == 2 {
            [88, 141]
        } else {
            [112, 0]
        };
        for (line, baseline) in lines.iter().zip(baselines) {
            width = width.max(x + line.advance + 48);
            line.paint(&mut mask, MAX_WIDTH, x, baseline);
        }
        let width = width.next_multiple_of(2);
        Ok(Self {
            width,
            pixels: caption::colourways(&mask, MAX_WIDTH, width),
        })
    }

    pub(super) fn upload(self, renderer: &mut Renderer, row: u32) -> Result<u32> {
        renderer.update_artwork_strip(row, 2 * self.width as u32, HEIGHT as u32, &self.pixels)?;
        Ok(self.width as u32)
    }
}

pub(super) fn reserve(width: u32, height: u32) -> Option<u32> {
    (width >= 2 * MAX_WIDTH as u32 && height + HEIGHT as u32 <= 4096)
        .then_some(height + HEIGHT as u32)
}

pub(super) fn tray(width: u32, scene: &Scene) -> Shape {
    let w = f64::from(width) * 0.5;
    let h = HEIGHT as f64 * 0.5;
    Shape {
        x: scene.stage_width - 96.0 - w * 0.5,
        y: 62.0 + h * 0.5,
        w,
        h,
        radius: 35.0,
        corner_power: Some(3.0),
        angle: 0.0,
        stretch: 0.0,
        tilt: [0.0; 2],
        group: 3,
        bezel: 12.0,
        finish: Some(Finish::Clear),
        glyph: None,
    }
}

pub(super) fn sprite(width: u32, row: u32, scene: &Scene, contrast: &Contrast) -> LiveSprite {
    let rect = tray(width, scene);
    let x = rect.x - rect.w / 2.0;
    let y = rect.y - rect.h / 2.0;
    caption::sprite([width, HEIGHT as u32], row, [x, y], scene, contrast)
}

pub(super) struct Weather {
    updates: Receiver<Option<Badge>>,
    _stop: Sender<()>,
}

impl Weather {
    pub(super) fn start(directory: &Path, port: u16) -> Result<Self> {
        let font = Font::open(directory)?;
        let (send, updates) = mpsc::sync_channel(1);
        let (stop, shutdown) = mpsc::channel();
        thread::Builder::new()
            .name("liquid-weather".into())
            .spawn(move || {
                let mut shown = None;
                let mut first = true;
                loop {
                    // A missing reading includes disabled, stale and not-yet-warm caches.
                    let label = current(port);
                    if shown != label {
                        let badge = label
                            .as_ref()
                            .map(|value| Badge::render(&font, value))
                            .transpose();
                        if let Ok(badge) = badge {
                            if send.send(badge).is_err() {
                                break;
                            }
                            shown = label;
                        }
                    }
                    let interval = if first {
                        3
                    } else if shown.is_none() {
                        10
                    } else {
                        30
                    };
                    first = false;
                    if shutdown.recv_timeout(Duration::from_secs(interval))
                        != Err(RecvTimeoutError::Timeout)
                    {
                        break;
                    }
                }
            })?;
        Ok(Self {
            updates,
            _stop: stop,
        })
    }

    pub(super) fn poll(&self) -> Option<Option<Badge>> {
        self.updates.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn label(json: &str) -> Option<Label> {
        serde_json::from_str::<Reading>(json).ok()?.label()
    }
    #[test]
    fn home_assistant_readings_keep_the_city_and_round_like_glasshouse() {
        let value = label(r#"{"ok":true,"temp":-2.5,"condition":"snowy-rainy","city":" São Luís ","source":"ha"}"#).unwrap();
        assert_eq!(value.degrees, -2);
        assert_eq!(value.condition, 8);
        assert_eq!(value.city, "São Luís");
        assert!(label(r#"{"ok":true,"temp":3,"source":"internet"}"#).is_none());
        assert!(label(r#"{"ok":true,"temp":3}"#).is_none());
        let ha = label(r#"{"ok":true,"temp":0.5,"condition":"unknown","source":"ha"}"#).unwrap();
        assert_eq!((ha.degrees, ha.condition, ha.city.as_str()), (1, 15, ""));
    }
    #[test]
    fn hides_disabled_stale_or_invalid_readings() {
        for value in [
            r#"{"ok":false}"#,
            r#"{"ok":false,"temp":0,"source":"ha"}"#,
            r#"{"ok":true,"temp":null,"source":"internet"}"#,
            r#"{"ok":true,"temp":999,"source":"ha"}"#,
            "not json",
        ] {
            assert!(label(value).is_none());
        }
    }
    #[test]
    fn checks_space_for_the_pair_and_keeps_each_icon_padded() {
        assert_eq!(reserve(1920, 2240), Some(2432));
        assert_eq!(reserve(1920, 4000), None);
        assert_eq!(reserve(1200, 2000), None);
        for tile in ICONS.as_chunks::<{ ICON * ICON }>().0 {
            assert!(tile.contains(&255));
            for row in tile.as_chunks::<ICON>().0 {
                assert_eq!((row[0], row[ICON - 1]), (0, 0));
            }
        }
    }
}
