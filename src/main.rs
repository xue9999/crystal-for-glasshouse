mod fixture;
mod interactive;
mod live;
mod platform;
mod program_cache;
mod renderer;
mod wallpaper_light;

use std::env;
use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use fixture::Fixture;
use glow::HasContext;
use platform::Window;
use renderer::{Presentation, Renderer};
use serde::Serialize;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Serialize)]
struct Timing {
    run: usize,
    frame: usize,
    scene_frame: usize,
    fixture_ms: f64,
    elapsed_ms: f64,
    interval_ms: Option<f64>,
    scheduled_ms: Option<f64>,
    draw_ms: f64,
    present_ms: f64,
    #[serde(flatten)]
    presentation: Presentation,
    swap_ms: f64,
    swap_begin_ns: Option<u64>,
    swap_end_ns: Option<u64>,
}

fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

#[cfg(target_os = "linux")]
fn monotonic_ns() -> Option<u64> {
    use std::ffi::{c_int, c_long};

    #[repr(C)]
    struct Timespec {
        seconds: c_long,
        nanoseconds: c_long,
    }

    unsafe extern "C" {
        fn clock_gettime(clock: c_int, time: *mut Timespec) -> c_int;
    }

    const CLOCK_MONOTONIC: c_int = 1;
    let mut time = Timespec {
        seconds: 0,
        nanoseconds: 0,
    };
    if unsafe { clock_gettime(CLOCK_MONOTONIC, &mut time) } == 0 {
        Some((time.seconds as u64) * 1_000_000_000 + time.nanoseconds as u64)
    } else {
        None
    }
}

#[cfg(not(target_os = "linux"))]
fn monotonic_ns() -> Option<u64> {
    None
}

struct Options {
    manifest: PathBuf,
    fixture: PathBuf,
    shaders: PathBuf,
    output: PathBuf,
    frames: Option<Vec<usize>>,
    runs: usize,
    hold: bool,
    hold_frame: Option<usize>,
    warmup_frames: Option<usize>,
    live_timeline: Option<PathBuf>,
    live_gpu_timing: bool,
}

impl Options {
    fn parse() -> Result<Self> {
        let executable = env::current_exe()?;
        let directory = executable
            .parent()
            .ok_or("application directory is unknown")?;
        let mut options = Self {
            manifest: directory.join("appinfo.json"),
            fixture: directory.join("fixture"),
            shaders: directory.join("shaders"),
            output: PathBuf::new(),
            frames: None,
            runs: 3,
            hold: false,
            hold_frame: None,
            warmup_frames: None,
            live_timeline: None,
            live_gpu_timing: false,
        };
        let mut args = env::args().skip(1);
        while let Some(argument) = args.next() {
            if argument.starts_with('{') {
                // webOS passes the native app its launch metadata as the first argument.
                options.hold = true;
                let metadata: serde_json::Value = serde_json::from_str(&argument)?;
                options.hold_frame = metadata
                    .get("holdFrame")
                    .or_else(|| {
                        metadata
                            .get("params")
                            .and_then(|params| params.get("holdFrame"))
                    })
                    .and_then(serde_json::Value::as_u64)
                    .map(usize::try_from)
                    .transpose()?;
                options.warmup_frames = metadata
                    .get("warmupFrames")
                    .or_else(|| {
                        metadata
                            .get("params")
                            .and_then(|params| params.get("warmupFrames"))
                    })
                    .and_then(serde_json::Value::as_u64)
                    .map(usize::try_from)
                    .transpose()?;
                continue;
            }
            if argument == "--hold" {
                options.hold = true;
                continue;
            }
            if argument == "--live-gpu-timing" {
                options.live_gpu_timing = true;
                continue;
            }
            let value = args
                .next()
                .ok_or_else(|| format!("{argument} requires a value"))?;
            match argument.as_str() {
                "--fixture" => options.fixture = PathBuf::from(value),
                "--shaders" => options.shaders = PathBuf::from(value),
                "--output" => options.output = PathBuf::from(value),
                "--runs" => options.runs = value.parse()?,
                "--warmup-frames" => options.warmup_frames = Some(value.parse()?),
                "--live-timeline" => options.live_timeline = Some(PathBuf::from(value)),
                "--hold-frame" => {
                    options.hold = true;
                    options.hold_frame = Some(value.parse()?);
                }
                "--captures" => {
                    options.frames = Some(
                        value
                            .split(',')
                            .map(str::parse)
                            .collect::<std::result::Result<_, _>>()?,
                    )
                }
                _ => return Err(format!("unknown benchmark option {argument}").into()),
            }
        }
        if !(1..=12).contains(&options.runs) {
            return Err("--runs must be between 1 and 12".into());
        }
        if options.output.as_os_str().is_empty() {
            options.output = PathBuf::from(if options.fixture.join("live.json").is_file() {
                "/tmp/crystal-preview-live"
            } else if options.fixture.join("foreground-deltas.rgba").is_file() {
                "/tmp/crystal-preview-motion"
            } else {
                "/tmp/crystal-preview-bench"
            });
        }
        Ok(options)
    }
}

fn mark_startup(log: &mut File, start: Instant, stage: &str) -> Result<()> {
    writeln!(
        log,
        "{}",
        serde_json::json!({
            "stage": stage,
            "elapsed_ms": milliseconds(start.elapsed())
        })
    )?;
    Ok(())
}

fn benchmark(options: &Options, log: &mut File) -> Result<()> {
    let application_start = Instant::now();
    let fixture = Fixture::read(&options.fixture)?;
    let scene = &fixture.scene;
    let animated = fixture.foreground_deltas.is_some();
    // Reversal fixtures start with ten settled samples. Include the first actual
    // foreground uploads and deformed optical poses in the preflight.
    let warmup_frames = options
        .warmup_frames
        .unwrap_or(if animated { 16 } else { 0 })
        .min(scene.frames.len());
    let captures = options.frames.clone().unwrap_or_else(|| {
        if scene.capture_indices.is_empty() {
            vec![0, scene.frames.len() / 3, scene.frames.len() * 5 / 6]
        } else {
            scene.capture_indices.clone()
        }
    });
    let held = options.hold_frame.unwrap_or(0);
    if held >= scene.frames.len() || captures.iter().any(|&index| index >= scene.frames.len()) {
        return Err("a selected capture or hold frame falls outside the fixture".into());
    }
    let schedule = animated
        .then(|| {
            scene
                .frames
                .iter()
                .map(|frame| {
                    Duration::try_from_secs_f64((frame.time - scene.frames[0].time) / 1000.0)
                })
                .collect::<std::result::Result<Vec<_>, _>>()
        })
        .transpose()?;
    let window = Window::new(scene.width as u32, scene.height as u32, &options.manifest)?;
    let dimensions = window.drawable_size();
    if dimensions.0 == 0 || dimensions.1 == 0 {
        return Err("SDL returned an empty drawable".into());
    }
    if animated && dimensions != (scene.width as u32, scene.height as u32) {
        return Err(
            "animated replay requires the drawable to match the reference pixel size".into(),
        );
    }
    let gl = unsafe { glow::Context::from_loader_function(|name| window.get_proc_address(name)) };
    unsafe {
        let graphics = serde_json::json!({
            "version": gl.get_parameter_string(glow::VERSION),
            "glsl": gl.get_parameter_string(glow::SHADING_LANGUAGE_VERSION),
            "renderer": gl.get_parameter_string(glow::RENDERER),
            "vendor": gl.get_parameter_string(glow::VENDOR),
            "video_driver": window.video_driver(),
            "lifecycle": window.lifecycle_status(),
            "refresh_swap_interval": window.swap_interval(),
            "swap_interval_request_accepted": window.swap_interval_request_accepted(),
            "drawable": dimensions,
            "render_target": [scene.width, scene.height],
            "animated_foreground": animated,
            "warmup_frames": warmup_frames,
            "foreground_premultiplied": scene.foreground_premultiplied,
            "foreground_delta_bytes": fixture.foreground_deltas.as_ref().map(Vec::len),
            "first_context_ms": milliseconds(application_start.elapsed())
        });
        writeln!(log, "{graphics}")?;
        if !graphics["version"]
            .as_str()
            .is_some_and(|version| version.starts_with("OpenGL ES 3."))
        {
            return Err("an OpenGL ES 3 context is required to run the existing shaders".into());
        }
    }

    let mut renderer = Renderer::new(gl, &options.shaders, &fixture, None, |stage| {
        mark_startup(log, application_start, stage)
    })?;
    if warmup_frames > 0 {
        mark_startup(log, application_start, "begin_back_buffer_warmup")?;
        let started = Instant::now();
        let start_ns = monotonic_ns();
        let mut changing_foreground_frames = 0;
        for (index, frame) in scene.frames.iter().take(warmup_frames).enumerate() {
            renderer.draw(frame, frame.time)?;
            renderer.present(dimensions.0, dimensions.1, index, &fixture)?;
            changing_foreground_frames += usize::from(!frame.foreground_patches.is_empty());
        }
        let commands_issued = Instant::now();
        renderer.finish_warmup()?;
        writeln!(
            log,
            "{}",
            serde_json::json!({
                "stage": "back_buffer_warmup_complete",
                "scene_frames": warmup_frames,
                "changing_foreground_frames": changing_foreground_frames,
                "command_issue_ms": milliseconds(commands_issued.duration_since(started)),
                "gpu_completion_wait_ms": milliseconds(commands_issued.elapsed()),
                "warmup_ms": milliseconds(started.elapsed()),
                "elapsed_ms": milliseconds(application_start.elapsed()),
                "warmup_begin_ns": start_ns,
                "warmup_end_ns": monotonic_ns(),
                "intermediate_swaps": 0
            })
        )?;
    }
    mark_startup(log, application_start, "draw_first_frame")?;
    renderer.draw(&scene.frames[0], 0.0)?;
    mark_startup(log, application_start, "submit_first_frame")?;
    renderer.present(dimensions.0, dimensions.1, 0, &fixture)?;
    mark_startup(log, application_start, "swap_first_frame")?;
    window.swap();
    writeln!(
        log,
        "{{\"first_complete_swap_ms\":{:.3}}}",
        milliseconds(application_start.elapsed())
    )?;

    let mut timings = Vec::with_capacity(options.runs * scene.frames.len());
    for run in 0..options.runs {
        let mut last_start = None;
        let began = Instant::now();
        for (frame_number, frame) in scene.frames.iter().enumerate() {
            if window.quit_requested() {
                return Err("benchmark ended before all frames were drawn".into());
            }
            let scheduled = schedule.as_ref().map(|times| times[frame_number]);
            if let Some(target) = scheduled {
                let delay = target.saturating_sub(began.elapsed());
                if !delay.is_zero() {
                    thread::sleep(delay);
                }
            }
            let start = Instant::now();
            let elapsed_ms = milliseconds(start.duration_since(began));
            renderer.draw(frame, elapsed_ms)?;
            let drawn = Instant::now();
            let presentation =
                renderer.present(dimensions.0, dimensions.1, frame_number, &fixture)?;
            let submitted = Instant::now();
            let swap_begin_ns = monotonic_ns();
            window.swap();
            let swap_end_ns = monotonic_ns();
            let swapped = Instant::now();
            timings.push(Timing {
                run,
                frame: frame_number,
                scene_frame: frame_number,
                fixture_ms: frame.time,
                elapsed_ms,
                interval_ms: last_start.map(|last| milliseconds(start.duration_since(last))),
                scheduled_ms: scheduled.map(milliseconds),
                draw_ms: milliseconds(drawn.duration_since(start)),
                present_ms: milliseconds(submitted.duration_since(drawn)),
                presentation,
                swap_ms: milliseconds(swapped.duration_since(submitted)),
                swap_begin_ns,
                swap_end_ns,
            });
            last_start = Some(start);
        }
    }
    save_timings(&options.output, &timings)?;

    for index in captures {
        let frame = scene
            .frames
            .get(index)
            .ok_or_else(|| format!("capture frame {index} is outside the fixture"))?;
        renderer.draw(frame, 0.0)?;
        fs::write(
            options.output.join(format!("capture-{index}.rgba")),
            renderer.pixels()?,
        )?;
        renderer.present(dimensions.0, dimensions.1, index, &fixture)?;
        fs::write(
            options.output.join(format!("composite-{index}.rgba")),
            renderer.composite_pixels(dimensions.0, dimensions.1)?,
        )?;
    }
    renderer.draw(&scene.frames[held], 0.0)?;
    renderer.present(dimensions.0, dimensions.1, held, &fixture)?;
    window.swap();
    writeln!(
        log,
        "{}",
        serde_json::json!({
            "complete": true,
            "frames": timings.len(),
            "held_scene_frame": held,
        })
    )?;
    if options.hold {
        if options.hold_frame.is_some() {
            while !window.quit_requested() {
                thread::sleep(Duration::from_millis(50));
            }
        } else {
            interactive::hold(
                &window,
                &options.fixture,
                scene,
                log,
                |index, elapsed_ms| {
                    renderer.draw(&scene.frames[index], elapsed_ms)?;
                    renderer.present(dimensions.0, dimensions.1, index, &fixture)?;
                    window.swap();
                    Ok(())
                },
            )?;
        }
    }
    Ok(())
}

fn save_timings(directory: &Path, timings: &[Timing]) -> Result<()> {
    let mut output = BufWriter::new(File::create(directory.join("frames.jsonl"))?);
    for timing in timings {
        serde_json::to_writer(&mut output, timing)?;
        writeln!(output)?;
    }
    output.flush()?;
    Ok(())
}

fn run() -> Result<()> {
    let options = Options::parse()?;
    fs::create_dir_all(&options.output)?;
    let mut log = File::create(options.output.join("runtime.jsonl"))?;
    let result = if options.fixture.join("live.json").is_file() {
        live::run(&options, &mut log)
    } else {
        benchmark(&options, &mut log)
    };
    if let Err(error) = result {
        writeln!(log, "{}", serde_json::json!({ "error": error.to_string() }))?;
        return Err(error);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Crystal Preview: {error}");
        std::process::exit(1);
    }
}
