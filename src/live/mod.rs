mod art;
mod buffer_age;
mod caption;
mod clock;
mod gpu;
mod input;
mod motion;
mod swap_damage;
mod trace;
mod wall_clock;
mod weather;

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use crate::fixture::Fixture;
use crate::platform::{
    feedback::SurfaceAudit, frame_callback::FrameCallback, ControlKey, LiveInput, Window,
};
use crate::program_cache::ProgramCache;
use crate::renderer::{LiveSprite, Renderer};
use crate::{mark_startup, milliseconds, monotonic_ns, Options, Result};

use self::art::{Artwork, Contrast};
use self::gpu::{GpuTimer, GpuTiming};
use self::input::{OpenTile, Pointer, TileIndex};
use self::motion::{Layout, Motion, Pose};

const INPUT_POLL: Duration = Duration::from_millis(2);
const TIMELINE_ORIGIN_MS: f64 = 1000.0;

fn offline_demo() -> bool {
    true
}

#[derive(Deserialize)]
struct LiveBundle {
    // Network integration is explicit. Old or incomplete fixtures are offline.
    #[serde(default = "offline_demo")]
    demo: bool,
    layout: Layout,
    #[serde(rename = "programCache")]
    program_cache: Option<bool>,
    #[serde(rename = "gpuTiming", default)]
    gpu_timing: bool,
    #[serde(rename = "completionAudit", default)]
    completion_audit: bool,
    #[serde(rename = "dashboardPort")]
    dashboard_port: Option<u16>,
    #[serde(flatten)]
    artwork: Artwork,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KeyAt {
    at_ms: f64,
    key: ControlKey,
}

// Diagnostics only. A pointer sample is a hover in stage coordinates.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PointerAt {
    at_ms: f64,
    x: f64,
    y: f64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timeline {
    #[serde(default)]
    keys: Vec<KeyAt>,
    weather: Option<weather::Reading>,
    date: Option<String>,
    #[serde(default)]
    pointer: Vec<PointerAt>,
    samples: Vec<f64>,
    #[serde(default)]
    captures: Vec<usize>,
    #[serde(default)]
    origin_ms: Option<f64>,
}

impl Timeline {
    fn read(path: &Path) -> Result<Self> {
        Self::parse(&fs::read(path)?)
    }

    fn parse(bytes: &[u8]) -> Result<Self> {
        let timeline: Self = serde_json::from_slice(bytes)?;
        let valid_time = |time: f64| time.is_finite() && (0.0..=180_000.0).contains(&time);
        if timeline.samples.is_empty()
            || timeline.samples.len() > 10_000
            || !timeline.samples.iter().copied().all(valid_time)
            || !timeline.samples.windows(2).all(|pair| pair[0] < pair[1])
            || !timeline.keys.iter().all(|key| valid_time(key.at_ms))
            || !timeline
                .keys
                .windows(2)
                .all(|pair| pair[0].at_ms <= pair[1].at_ms)
            || !timeline.pointer.iter().all(|p| valid_time(p.at_ms))
            || !timeline
                .pointer
                .windows(2)
                .all(|pair| pair[0].at_ms <= pair[1].at_ms)
            || timeline
                .captures
                .iter()
                .any(|&index| index >= timeline.samples.len())
            || timeline.origin_ms.is_some_and(|origin| !origin.is_finite())
        {
            return Err("invalid live motion timeline".into());
        }
        Ok(timeline)
    }

    fn origin(&self) -> f64 {
        self.origin_ms.unwrap_or(TIMELINE_ORIGIN_MS)
    }

    fn inputs(&self, logical: (u32, u32), stage: [f64; 2]) -> Result<Vec<(f64, LiveInput)>> {
        let mut events: Vec<_> = self
            .keys
            .iter()
            .map(|k| (k.at_ms, LiveInput::Key(k.key)))
            .collect();
        // Quantize at the SDL boundary, keeping the simulation time submillisecond.
        let pixel = |v: f64, extent: f64, size: u32| -> Result<i32> {
            if size == 0 || !(0.0..extent).contains(&v) {
                return Err("pointer outside live timeline stage".into());
            }
            Ok((v * f64::from(size) / extent)
                .round()
                .min(f64::from(size - 1)) as i32)
        };
        for p in &self.pointer {
            let input = LiveInput::PointerMove {
                position: [
                    pixel(p.x, stage[0], logical.0)?,
                    pixel(p.y, stage[1], logical.1)?,
                ],
                held: false,
                timestamp_ms: p.at_ms.round() as u32,
            };
            events.push((p.at_ms, input));
        }
        // Stable order within each stream. Keys precede hover at the same instant.
        events.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(events)
    }
}

#[test]
fn timeline_interleaves_keys_and_hover_at_logical_pixel_resolution() {
    let timeline = Timeline::parse(
        br#"{
        "samples":[0,20], "keys":[{"atMs":17,"key":"right"}],
        "pointer":[{"atMs":8.6,"x":300,"y":608},{"atMs":17,"x":564,"y":608}]
    }"#,
    )
    .unwrap();
    let events = timeline.inputs((960, 540), [1920.0, 1080.0]).unwrap();
    let hover = |x, timestamp_ms| LiveInput::PointerMove {
        position: [x, 304],
        held: false,
        timestamp_ms,
    };
    assert_eq!(events[0], (8.6, hover(150, 9)));
    assert_eq!(events[1], (17.0, LiveInput::Key(ControlKey::Right)));
    assert_eq!(events[2], (17.0, hover(282, 17)));
    assert!(timeline.inputs((320, 240), [320.0, 240.0]).is_err());
}

#[test]
fn timeline_rejects_unsorted_moves_and_clicks() {
    assert!(Timeline::parse(
        br#"{"samples":[20],"pointer":[
        {"atMs":12,"x":2,"y":3},{"atMs":8,"x":1,"y":3}
    ]}"#
    )
    .is_err());
    assert!(Timeline::parse(
        br#"{"samples":[5],"pointer":[
        {"atMs":5,"x":1,"y":3,"pressed":true}
    ]}"#
    )
    .is_err());
}

struct Presentation<'a> {
    fixture: &'a Fixture,
    artwork: &'a Artwork,
    contrast: Contrast,
    photos: Option<(&'a Path, usize)>,
    photo: usize,
    renderer: Renderer,
    window: Window,
    sprites: Vec<LiveSprite>,
    directory: &'a Path,
    date: Option<wall_clock::Date>,
    weather_row: u32,
    weather: Option<weather::Weather>,
    weather_width: Option<u32>,
    damage_swap: swap_damage::DamageSwap,
}

impl Presentation<'_> {
    fn set_date(&mut self, text: &str) -> Result<()> {
        if self.weather_row == self.artwork.atlas_height
            || self.date.as_ref().is_some_and(|date| date.text == text)
        {
            return Ok(());
        }
        self.date = Some(wall_clock::Date::upload(
            self.directory,
            &mut self.renderer,
            self.artwork.atlas_height,
            text,
        )?);
        Ok(())
    }

    fn set_weather(&mut self, badge: Option<weather::Badge>) -> Result<()> {
        self.weather_width = badge
            .map(|badge| badge.upload(&mut self.renderer, self.weather_row))
            .transpose()?;
        Ok(())
    }

    fn sample(&self, motion: &mut Motion, time: f64) -> Pose {
        let mut pose = motion.sample(time);
        if let Some(width) = self.weather_width {
            pose.frame
                .trays
                .push(weather::tray(width, &self.fixture.scene));
        }
        pose
    }

    fn draw(&mut self, motion: &Motion, pose: &Pose) -> Result<crate::renderer::Presentation> {
        let scene = &self.fixture.scene;
        self.artwork.sprites(
            motion.layout(),
            pose,
            scene,
            &self.contrast,
            &mut self.sprites,
        );
        if let Some(width) = self.weather_width {
            // Keep the static sprite at a stable index when scrolling changes
            // the number of visible apps. Otherwise its bounds join the repair.
            self.sprites.insert(
                0,
                weather::sprite(width, self.weather_row, scene, &self.contrast),
            );
        }
        if let Some(date) = &self.date {
            if let Some(clock) = pose.frame.trays.iter().find(|shape| shape.glyph.is_some()) {
                self.sprites
                    .insert(0, date.sprite(clock, scene, &self.contrast));
            }
        }
        let stages = self.renderer.present_live(
            scene.width as u32,
            scene.height as u32,
            &self.sprites,
            &pose.frame,
        )?;
        if let Some(bounds) = stages.dirty_bounds_gl {
            self.damage_swap.changed(bounds);
        }
        Ok(stages)
    }

    fn swap(&mut self) -> swap_damage::Report {
        let scene = &self.fixture.scene;
        self.damage_swap
            .swap(scene.width, scene.height, || self.window.swap())
    }
}

fn photo_count(root: &Path) -> usize {
    let mut count = 1;
    while root.join(count.to_string()).is_dir() {
        count += 1;
    }
    count
}

fn slot(seconds: u64, count: usize) -> usize {
    // Keep the original three-step order unless it would skip part of the gallery.
    let stride = if count.is_multiple_of(3) { 1 } else { 3 };
    (seconds / 600 * stride % count as u64) as usize
}

fn current_photo(count: usize) -> usize {
    slot(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        count,
    )
}

#[test]
fn photo_rotation() {
    let cycle = |count| {
        (0..=count)
            .map(|i| slot(i as u64 * 600, count))
            .collect::<Vec<_>>()
    };
    assert_eq!(cycle(1), [0, 0]);
    assert_eq!(cycle(5), [0, 3, 1, 4, 2, 0]);
    assert_eq!(cycle(6), [0, 1, 2, 3, 4, 5, 0]);
    assert_eq!(cycle(8), [0, 3, 6, 1, 4, 7, 2, 5, 0]);
    assert_eq!(cycle(10), [0, 3, 6, 9, 2, 5, 8, 1, 4, 7, 0]);
    assert_eq!(slot(599, 8), 0);
    assert_eq!(slot(600, 8), 3);
}

#[test]
fn gallery_stops_at_first_missing_directory() -> Result<()> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "liquid-glass-gallery-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir(&root)?;
    assert_eq!(photo_count(&root), 1);
    for i in [1, 2, 3, 4, 5, 7] {
        fs::create_dir(photo_path(&root, i))?;
    }
    assert_eq!(photo_count(&root), 6);
    fs::create_dir(photo_path(&root, 6))?;
    assert_eq!(photo_count(&root), 8);
    fs::remove_dir_all(&root)?;
    Ok(())
}

fn photo_path(root: &Path, index: usize) -> std::path::PathBuf {
    if index == 0 {
        root.to_owned()
    } else {
        root.join(index.to_string())
    }
}

pub(super) fn run(options: &Options, log: &mut File) -> Result<()> {
    let start = Instant::now();
    let mut fixture = Fixture::read(&options.fixture)?;
    let replay = options.live_timeline.is_some() || options.fixture.join("timeline.json").exists();
    let count = if replay {
        1
    } else {
        photo_count(&options.fixture)
    };
    let photos = (count > 1).then_some((options.fixture.as_path(), count));
    let photo = if count > 1 { current_photo(count) } else { 0 };
    let path = photo_path(&options.fixture, photo);
    if photo != 0 {
        let pixels = fs::read(path.join("wallpaper.rgba"))?;
        if pixels.len() != fixture.wallpaper.len() {
            return Err("invalid rotated wallpaper".into());
        }
        fixture.wallpaper = pixels;
    }
    let bundle: LiveBundle = serde_json::from_slice(&fs::read(options.fixture.join("live.json"))?)?;
    bundle.artwork.validate(&bundle.layout)?;
    let mut atlas = fs::read(options.fixture.join("atlas.rgba"))?;
    let (width, height) = (bundle.artwork.atlas_width, bundle.artwork.atlas_height);
    if atlas.len() != (width * height * 4) as usize {
        return Err("bad live atlas length".into());
    }
    let executable = std::env::current_exe()?;
    let directory = executable
        .parent()
        .ok_or("application directory is unknown")?;
    let port = (!bundle.demo).then_some(bundle.dashboard_port.unwrap_or(8080));
    let weather_row = wall_clock::reserve_date(width, height).unwrap_or(height);
    let room = weather::reserve(width, weather_row).filter(|_| bundle.layout.trays.len() < 8);
    // Start the local cache lookup in parallel with GL setup. Replays always
    // use an explicit reading, never whatever happens to be live on the TV.
    let start_weather = || {
        room.zip(port).and_then(|(_, port)| {
            weather::Weather::start(directory, port)
                .map_err(|error| {
                    eprintln!("Weather unavailable: {error}");
                })
                .ok()
        })
    };
    let weather = if !replay { start_weather() } else { None };
    let texture_height = room.unwrap_or(weather_row);
    atlas.resize((width * texture_height * 4) as usize, 0);
    let contrast = Contrast::read(&path)?;
    let size = (fixture.scene.width as u32, fixture.scene.height as u32);
    let window = Window::new(size.0, size.1, &options.manifest)?;
    if window.drawable_size() != size {
        return Err("the native drawable must match the captured Home resolution".into());
    }
    let damage_swap = swap_damage::DamageSwap::new();
    let gl = unsafe { glow::Context::from_loader_function(|name| window.get_proc_address(name)) };
    writeln!(
        log,
        "{}",
        json!({
            "event": "live_start",
            "photo_count": count,
            "photo": photo,
            "opaque_surface": window.declare_opaque(),
            "drawable": size,
            "lifecycle": window.lifecycle_status(),
            "video_driver": window.video_driver(),
            "swap_damage": damage_swap.support,
            "swap_interval": window.swap_interval(),
            "swap_interval_accepted": window.swap_interval_request_accepted()
        })
    )?;
    let mut cache = unsafe {
        ProgramCache::new(bundle.program_cache.unwrap_or(true), &gl, |name| {
            window.get_proc_address(name)
        })
    };
    let renderer = Renderer::new(gl, &options.shaders, &fixture, Some(&mut cache), |stage| {
        mark_startup(log, start, stage)
    });
    writeln!(log, "{}", serde_json::to_string(cache.report())?)?;
    let mut renderer = renderer?;
    renderer.set_live_artwork(width, texture_height, &atlas)?;
    drop(atlas);
    let mut presentation = Presentation {
        fixture: &fixture,
        artwork: &bundle.artwork,
        contrast,
        photos,
        photo,
        renderer,
        window,
        sprites: Vec::with_capacity(16),
        directory,
        date: None,
        weather_row,
        weather,
        weather_width: None,
        damage_swap,
    };

    mark_startup(log, start, "warm_live_back_buffer")?;
    let mut warm = Motion::new(bundle.layout.clone(), TIMELINE_ORIGIN_MS);
    let mut warm_ms = TIMELINE_ORIGIN_MS;
    for key in [
        ControlKey::Right,
        ControlKey::Left,
        ControlKey::Down,
        ControlKey::Up,
    ] {
        let _ = warm.sample(warm_ms);
        if warm.move_focus(key, warm_ms) {
            for _ in 0..4 {
                warm_ms += 1000.0 / 60.0;
                let pose = warm.sample(warm_ms);
                presentation.draw(&warm, &pose)?;
            }
        }
    }
    presentation.renderer.finish_warmup()?;

    let default_timeline = options.fixture.join("timeline.json");
    if let Some(path) = options.live_timeline.as_deref().or_else(|| {
        default_timeline
            .is_file()
            .then_some(default_timeline.as_path())
    }) {
        let mut timeline = Timeline::read(path)?;
        if let Some(text) = timeline.date.as_deref() {
            presentation.set_date(text)?;
        }
        if let Some(reading) = timeline.weather.take() {
            presentation.set_weather(Some(weather::Badge::preview(directory, reading)?))?;
        }
        run_timeline(
            &mut presentation,
            &bundle.layout,
            &timeline,
            &options.output,
            bundle.completion_audit,
        )?;
        mark_startup(log, start, "live_reference_captured")?;
        if !options.hold {
            return Ok(());
        }
    }

    if replay {
        presentation.date = None;
        presentation.set_weather(None)?;
        presentation.weather = start_weather();
    }
    let timer_requested = bundle.gpu_timing || options.live_gpu_timing;
    let timer = if timer_requested {
        GpuTimer::new(&presentation.window)?
    } else {
        None
    };
    writeln!(
        log,
        "{}",
        json!({
            "event": "gpu_timer",
            "requested": timer_requested,
            "available": timer.is_some()
        })
    )?;
    let mut wall_clock = None;
    let mut clock_face = None;
    if let Some(shape) = bundle
        .layout
        .trays
        .iter()
        .find(|shape| shape.glyph.is_some())
    {
        if let Some((clock, face)) = wall_clock::WallClock::open(directory, shape, port)? {
            presentation
                .renderer
                .update_clock_glyph(&clock.glyph, &face.field, None)?;
            presentation.set_date(&face.date)?;
            clock_face = Some((face.text, face.date));
            wall_clock = Some(clock);
        }
    }
    let mut motion = Motion::new(bundle.layout, TIMELINE_ORIGIN_MS);
    if let Some(update) = presentation
        .weather
        .as_ref()
        .and_then(weather::Weather::poll)
    {
        presentation.set_weather(update)?;
    }
    let initial = presentation.sample(&mut motion, TIMELINE_ORIGIN_MS);
    let callback = FrameCallback::open(&presentation.window, &options.output);
    let audit = SurfaceAudit::open(&presentation.window, &options.output);
    presentation.draw(&motion, &initial)?;
    if let Some(callback) = &callback {
        callback.request(u64::MAX);
    }
    if let Some(audit) = &audit {
        audit.request(u64::MAX);
    }
    let initial_swap = presentation.swap();
    writeln!(
        log,
        "{}",
        json!({"event": "weather_displayed", "visible": presentation.weather_width.is_some()})
    )?;
    if let Some((value, date)) = clock_face {
        writeln!(
            log,
            "{}",
            json!({"event": "clock_displayed", "local_time": value, "local_date": date})
        )?;
    }
    writeln!(
        log,
        "{}",
        json!({"event": "interactive_first_swap", "swap_damage": initial_swap})
    )?;
    mark_startup(log, start, "live_ready")?;
    run_input(
        &mut presentation,
        motion,
        &options.output,
        timer,
        initial.animating,
        audit,
        callback,
        bundle.completion_audit,
        wall_clock,
        OpenTile::new(port),
    )
}

fn run_timeline(
    presentation: &mut Presentation<'_>,
    layout: &Layout,
    timeline: &Timeline,
    output: &Path,
    completion_audit: bool,
) -> Result<()> {
    let mut evidence = BufWriter::new(File::create(output.join("poses.jsonl"))?);
    let mut completion = completion_audit
        .then(|| File::create(output.join("completion.jsonl")).map(BufWriter::new))
        .transpose()?;
    let scene = &presentation.fixture.scene;
    let stage = [scene.stage_width, scene.stage_height];
    let logical = presentation.window.logical_size();
    let mut events = timeline.inputs(logical, stage)?.into_iter().peekable();
    let mut pointer = Pointer::new(logical, stage);
    let mut last_move = None;
    let buffer_age = buffer_age::BufferAge::new();
    let origin = timeline.origin();
    let mut motion = Motion::new(layout.clone(), origin);
    for (index, &at_ms) in timeline.samples.iter().enumerate() {
        while let Some((time, input)) = events.next_if(|(time, _)| *time <= at_ms) {
            // Use the live gesture path, but never dispatch a launch during replay.
            let _ = pointer.handle_input(&mut motion, input, origin + time);
            last_move = match input {
                LiveInput::PointerMove {
                    position: [x, y], ..
                } => Some(json!({
                    "atMs": time,
                    "x": f64::from(x) * stage[0] / f64::from(logical.0),
                    "y": f64::from(y) * stage[1] / f64::from(logical.1)
                })),
                _ => None,
            };
        }
        let pose = presentation.sample(&mut motion, origin + at_ms);
        let mut record = json!({ "index": index, "atMs": at_ms, "pose": pose });
        if let Some(position) = &last_move {
            record["pointer"] = position.clone();
        }
        serde_json::to_writer(&mut evidence, &record)?;
        writeln!(evidence)?;
        let capture = timeline.captures.contains(&index);
        let mut measurement = None;
        if capture || completion.is_some() {
            let age = buffer_age.as_ref().map(buffer_age::BufferAge::read);
            let started = Instant::now();
            let stages = presentation.draw(&motion, &pose)?;
            if completion.is_some() {
                presentation.renderer.finish_warmup()?;
                measurement = Some((started.elapsed().as_nanos(), age, stages));
            }
        }
        if capture {
            let size = presentation.window.drawable_size();
            fs::write(
                output.join(format!("optical-{index}.rgba")),
                presentation.renderer.optical_pixels(&pose.frame)?,
            )?;
            fs::write(
                output.join(format!("composite-{index}.rgba")),
                presentation.renderer.composite_pixels(size.0, size.1)?,
            )?;
        }
        if capture || completion.is_some() {
            let swap = presentation.swap();
            if let (Some(report), Some((wall_ns, age, stages))) = (&mut completion, measurement) {
                writeln!(
                    report,
                    "{}",
                    json!({"frame":index,"atMs":at_ms,"draw_to_gl_finish_ns":wall_ns,
                            "age":age,"stages":stages,"swap_damage":swap})
                )?;
            }
        }
    }
    evidence.flush()?;
    if let Some(report) = &mut completion {
        report.flush()?;
    }
    Ok(())
}

fn focus_id(motion: &Motion) -> Option<String> {
    motion
        .focus()
        .map(|(row, index)| motion.layout().rows[row].tiles[index].id.clone())
}

// Hash the moving lens uniforms and the actual submitted sprite quads. This
// identifies equal geometry within a run without reading back or stalling GLES.
fn scene_signature(pose: &Pose, sprites: &[LiveSprite]) -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    let mut hash = DefaultHasher::new();
    pose.frame.lenses.len().hash(&mut hash);
    for lens in &pose.frame.lenses {
        let half_width = lens.w * 0.5;
        let half_height = lens.h * 0.5;
        for value in [
            lens.x,
            lens.y,
            half_width,
            half_height,
            lens.radius.min(half_width).min(half_height),
            lens.angle,
            lens.stretch,
            f64::from(lens.tilt[0]),
            f64::from(lens.tilt[1]),
        ] {
            (value as f32).to_bits().hash(&mut hash);
        }
    }
    for value in [
        pose.frame.press.x,
        pose.frame.press.y,
        pose.frame.press.amount,
    ] {
        value.to_bits().hash(&mut hash);
    }
    sprites.len().hash(&mut hash);
    for sprite in sprites {
        sprite.source.hash(&mut hash);
        sprite
            .blend
            .map(|(origin, weight)| (origin, weight.to_bits()))
            .hash(&mut hash);
        sprite.destination.map(f32::to_bits).hash(&mut hash);
        sprite.clip.map(f32::to_bits).hash(&mut hash);
        sprite.radius.to_bits().hash(&mut hash);
        sprite.light.map(f32::to_bits).hash(&mut hash);
    }
    hash.finish()
}

fn open_selection(
    motion: &Motion,
    launcher: &mut OpenTile,
    events: &mut trace::TraceLog<File>,
    (row, index): TileIndex,
) -> Result<()> {
    let id = &motion.layout().rows[row].tiles[index].id;
    let started = launcher.start(row, id);
    events.record(|| {
        json!({
            "event": "open_tile", "at_ns": monotonic_ns(), "row": row, "id": id, "started": started
        })
    })?;
    Ok(())
}

fn run_input(
    presentation: &mut Presentation<'_>,
    mut motion: Motion,
    output: &Path,
    mut timer: Option<GpuTimer>,
    mut active: bool,
    audit: Option<SurfaceAudit>,
    callback: Option<FrameCallback>,
    completion_audit: bool,
    wall_clock: Option<wall_clock::WallClock>,
    mut open_tile: OpenTile,
) -> Result<()> {
    let mut events = trace::TraceLog::new(File::create(output.join("events.jsonl"))?);
    events.record(|| json!({ "event": "ready", "focus": focus_id(&motion) }))?;
    let driver_paced = cfg!(all(target_os = "linux", target_arch = "arm"))
        && presentation.window.lifecycle_status() == "acknowledged"
        && presentation.window.video_driver() == "wayland"
        && presentation.window.swap_interval_request_accepted()
        && presentation.window.swap_interval() == 1;
    events.record(|| json!({ "event": "animation_clock", "driver_paced": driver_paced, "frame_callback": callback.is_some() }))?;
    let buffer_age = buffer_age::BufferAge::new();
    let epoch = Instant::now();
    let mut clock = clock::MotionClock::after(TIMELINE_ORIGIN_MS);
    let mut motion_id = 0_u64;
    let mut frame = 0_u64;
    let mut gpu_samples: Vec<GpuTiming> = Vec::with_capacity(16);
    let mut pending_clock = None;
    let mut next_photo_check = Instant::now();
    let scene = &presentation.fixture.scene;
    let mut pointer = Pointer::new(
        presentation.window.logical_size(),
        [scene.stage_width, scene.stage_height],
    );
    loop {
        if let Some(audit) = &audit {
            audit.poll();
        }
        if let Some(timer) = timer.as_mut() {
            timer.poll(&mut gpu_samples);
            for sample in gpu_samples.drain(..) {
                events.record(|| {
                    json!({
                        "event": "gpu", "frame": sample.frame, "gpu_elapsed_ns": sample.elapsed_ns
                    })
                })?;
            }
        }
        if let Some((id, result)) = open_tile.completed() {
            events.record(|| json!({
                "event": "open_tile_result", "id": id, "ok": result.is_ok(), "error": result.err()
            }))?;
        }
        for input in presentation.window.poll_live_input() {
            if input == LiveInput::Key(ControlKey::Quit) {
                return Ok(());
            }
            let at_ns = monotonic_ns();
            let wall_ms = TIMELINE_ORIGIN_MS + milliseconds(epoch.elapsed());
            let elapsed = clock.slot(wall_ms, active);
            let focus_before = motion.focus();
            let (redraw, immediate_open) = pointer.handle_input(&mut motion, input, elapsed);
            if let Some(tile) = immediate_open {
                open_selection(&motion, &mut open_tile, &mut events, tile)?;
            }
            let changed = focus_before != motion.focus();
            let interrupted = active && changed;
            if !active && (redraw || motion.pointer_animating() || pointer.pending_open.is_some()) {
                active = true;
                motion_id += 1;
            }
            events.record(|| {
                let mut record = json!({
                    "at_ns": at_ns, "simulation_ms": elapsed, "changed": changed,
                    "focus_before": focus_before.map(|(row, index)| &motion.layout().rows[row].tiles[index].id),
                    "focus_after": focus_id(&motion), "interrupted": interrupted, "motion_id": motion_id
                });
                match input {
                    LiveInput::Key(key) => {
                        record["event"] = json!("key");
                        record["key"] = json!(key);
                    }
                    LiveInput::PointerMove { position, held, timestamp_ms } => {
                        record["event"] = json!("pointer_move");
                        record["position"] = json!(position);
                        record["held"] = json!(held);
                        record["device_ms"] = json!(timestamp_ms);
                    }
                    LiveInput::PointerButton { position, pressed } => {
                        record["event"] = json!("pointer_button");
                        record["position"] = json!(position);
                        record["pressed"] = json!(pressed);
                    }
                    LiveInput::PointerWheel(key) => {
                        record["event"] = json!("pointer_wheel");
                        record["key"] = json!(key);
                    }
                    LiveInput::PointerLeave => record["event"] = json!("pointer_leave"),
                }
                record
            })?;
        }

        if let Some(clock) = &wall_clock {
            while let Ok(update) = clock.updates.try_recv() {
                match update {
                    Ok(mut face) => {
                        // A skipped face breaks the chain of incremental updates.
                        if pending_clock.is_some() {
                            face.damage = None;
                        }
                        pending_clock = Some((&clock.glyph, face));
                    }
                    Err(error) => {
                        events.record(|| json!({ "event": "clock_error", "error": error }))?
                    }
                }
            }
        }
        let granted = callback.as_ref().and_then(FrameCallback::ready);
        // A newly visible or resized badge changes the glass geometry. Wait
        // until motion settles before rebuilding that retained surface.
        if !active && granted != Some(false) {
            if let Some(update) = presentation
                .weather
                .as_ref()
                .and_then(weather::Weather::poll)
            {
                presentation.set_weather(update)?;
                active = true;
                events.record(|| json!({"event":"weather_displayed", "visible":presentation.weather_width.is_some(), "frame":frame}))?;
            }
        }
        // Change backgrounds only between gestures, once the last frame has been released.
        if let Some((root, count)) = presentation.photos {
            if !active && granted != Some(false) && Instant::now() >= next_photo_check {
                next_photo_check = Instant::now() + Duration::from_secs(1);
                let index = current_photo(count);
                if index != presentation.photo {
                    let path = photo_path(root, index);
                    let result = (|| -> Result<()> {
                        let contrast = Contrast::read(&path)?;
                        let pixels = fs::read(path.join("wallpaper.rgba"))?;
                        presentation.renderer.replace_wallpaper(pixels)?;
                        presentation.contrast = contrast;
                        presentation.photo = index;
                        active = true;
                        Ok(())
                    })();
                    if result.is_err() {
                        next_photo_check += Duration::from_secs(30);
                    }
                    events.record(
                        || json!({"event":"wallpaper","index":index,"ok":result.is_ok()}),
                    )?;
                }
            }
        }
        if active || pending_clock.is_some() {
            // Poll remote input above while the compositor owns the last submitted frame.
            if granted == Some(false) {
                thread::sleep(Duration::from_micros(450));
                continue;
            }
            let wall_ms = TIMELINE_ORIGIN_MS + milliseconds(epoch.elapsed());
            let wait_ms = clock.wait_ms(wall_ms, driver_paced);
            if wait_ms > 0.0 {
                thread::sleep(Duration::from_secs_f64(wait_ms / 1000.0).min(INPUT_POLL));
                continue;
            }
            let acquire_begin_ns = monotonic_ns();
            let age = buffer_age.as_ref().map(buffer_age::BufferAge::read);
            let draw_begin_ns = monotonic_ns();
            let wall_ms = TIMELINE_ORIGIN_MS + milliseconds(epoch.elapsed());
            let elapsed = clock.slot(wall_ms, active);
            let pointer_motion = motion.pointer_animating();
            let pose = presentation.sample(&mut motion, elapsed);
            let query = events.enabled && timer.as_mut().is_some_and(|timer| timer.begin(frame));
            let clock_face = pending_clock.take();
            if let Some((glyph, face)) = &clock_face {
                presentation.set_date(&face.date)?;
                presentation
                    .renderer
                    .update_clock_glyph(glyph, &face.field, face.damage)?;
            }
            let result = presentation.draw(&motion, &pose);
            if let Some(timer) = timer.as_mut().filter(|_| query) {
                timer.end();
            }
            let stages = result?;
            let submit_end_ns = monotonic_ns();
            let gl_finish_ns = if completion_audit {
                presentation.renderer.finish_warmup()?;
                monotonic_ns()
            } else {
                None
            };
            let swap_begin_ns = monotonic_ns();
            if let Some(callback) = &callback {
                callback.request(frame);
            }
            if events.enabled {
                if let Some(audit) = &audit {
                    audit.request(frame);
                }
            }
            let swap = presentation.swap();
            let swap_end_ns = monotonic_ns();
            if let Some((_, face)) = clock_face {
                events.record(
                    || json!({"event": "clock_displayed", "local_time": face.text, "local_date": face.date, "frame": frame}),
                )?;
            }
            events.record(|| json!({
                    "event": "frame", "frame": frame, "motion_id": motion_id,
                    "age": age, "acquire_begin_ns": acquire_begin_ns, "stages": stages, "gl_finish_ns": gl_finish_ns,
                    "simulation_ms": elapsed, "sample_wall_ms": wall_ms,
                    "scene_signature": scene_signature(&pose, &presentation.sprites),
                    "focus": focus_id(&motion), "active": pose.animating,
                    "draw_begin_ns": draw_begin_ns, "draw_end_ns": submit_end_ns,
                    "submit_end_ns": submit_end_ns, "swap_begin_ns": swap_begin_ns,
                    "swap_end_ns": swap_end_ns, "swap_damage": swap
                }))?;
            if pointer_motion {
                if let Some(lens) = pose.frame.lenses.first() {
                    events.record(|| json!({
                        "event": "pointer_pose", "frame": frame, "at_ns": swap_end_ns, "simulation_ms": elapsed,
                        "center": [lens.x, lens.y], "size": [lens.w, lens.h],
                        "angle": lens.angle, "stretch": lens.stretch, "tilt": lens.tilt, "press": pose.frame.press.amount
                    }))?;
                }
            }
            // Let the first returning pose commit before a valid click can take Home offscreen.
            if let Some(tile) = pointer.take_rebounded(&motion) {
                open_selection(&motion, &mut open_tile, &mut events, tile)?;
            }
            events.frame_complete()?;
            clock.submitted();
            frame += 1;
            active = pose.animating || pointer.pending_open.is_some();
            continue;
        }
        thread::sleep(INPUT_POLL);
    }
}
