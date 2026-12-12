use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use crate::fixture::{Frame, Scene};
use crate::platform::{ControlKey, Window};
use crate::Result;

const INPUT_POLL: Duration = Duration::from_millis(4);

#[derive(Deserialize)]
struct Transition {
    from: String,
    key: ControlKey,
    to: String,
    start: usize,
    end: usize,
}

#[derive(Deserialize)]
struct Interaction {
    initial: String,
    states: BTreeMap<String, usize>,
    transitions: Vec<Transition>,
}

fn same_optical_pose(left: &Frame, right: &Frame) -> bool {
    left.trays == right.trays
        && left.lenses == right.lenses
        && left.merge == right.merge
        && left.press == right.press
}

impl Interaction {
    fn read(path: &Path, frames: &[Frame]) -> Result<Option<Self>> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let interaction: Self = serde_json::from_slice(&bytes)?;
        interaction.validate(frames)?;
        Ok(Some(interaction))
    }

    fn validate(&self, frames: &[Frame]) -> Result<()> {
        if self.states.get(&self.initial) != Some(&0)
            || self.states.values().any(|&index| index >= frames.len())
            || self.transitions.is_empty()
        {
            return Err(
                "interactive replay requires valid idle states starting at frame zero".into(),
            );
        }
        let mut keys = HashSet::new();
        for transition in &self.transitions {
            let from = self
                .states
                .get(&transition.from)
                .ok_or("unknown clip start state")?;
            let to = self
                .states
                .get(&transition.to)
                .ok_or("unknown clip end state")?;
            if transition.key == ControlKey::Quit
                || !keys.insert((&transition.from, transition.key))
                || transition.start == 0
                || transition.start > transition.end
                || transition.end >= frames.len()
            {
                return Err("invalid or duplicate interactive transition".into());
            }
            if !same_optical_pose(&frames[*from], &frames[transition.start - 1])
                || !same_optical_pose(&frames[*to], &frames[transition.end])
            {
                return Err("interactive transition would jump between optical poses".into());
            }
            let samples = &frames[transition.start..=transition.end];
            if samples.windows(2).any(|pair| pair[0].time >= pair[1].time)
                || samples.iter().any(|sample| !sample.time.is_finite())
            {
                return Err("interactive transition has invalid sample timestamps".into());
            }
        }
        Ok(())
    }

    fn transition(&self, state: &str, key: ControlKey) -> Option<&Transition> {
        self.transitions
            .iter()
            .find(|candidate| candidate.from == state && candidate.key == key)
    }

    fn available_keys(&self, state: &str) -> Vec<ControlKey> {
        self.transitions
            .iter()
            .filter(|candidate| candidate.from == state)
            .map(|candidate| candidate.key)
            .collect()
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

/// Drive recorded, settled-to-settled production transitions using real SDL
/// input. Every sample is presented in order, even when a swap is late.
pub fn hold(
    window: &Window,
    directory: &Path,
    scene: &Scene,
    log: &mut File,
    mut present: impl FnMut(usize, f64) -> Result<()>,
) -> Result<()> {
    let Some(interaction) = Interaction::read(&directory.join("interaction.json"), &scene.frames)?
    else {
        while !window.quit_requested() {
            thread::sleep(Duration::from_millis(50));
        }
        return Ok(());
    };

    let origin = Instant::now();
    let mut state = interaction.initial.as_str();
    writeln!(
        log,
        "{}",
        json!({
            "interactive_ready": true,
            "state": state,
            "available_keys": interaction.available_keys(state)
        })
    )?;

    loop {
        let controls = window.poll_controls();
        if controls.contains(&ControlKey::Quit) {
            return Ok(());
        }
        let Some(clip) = controls
            .iter()
            .find_map(|&key| interaction.transition(state, key))
        else {
            thread::sleep(INPUT_POLL);
            continue;
        };
        let accepted = Instant::now();
        let initial_ms = scene.frames[clip.start].time;
        let mut swap_times = Vec::with_capacity(clip.end - clip.start + 1);
        let mut ignored = controls.len() - 1;
        for index in clip.start..=clip.end {
            let offset =
                Duration::try_from_secs_f64((scene.frames[index].time - initial_ms) / 1000.0)?;
            let deadline = accepted
                .checked_add(offset)
                .ok_or("invalid clip deadline")?;
            loop {
                let during_clip = window.poll_controls();
                if during_clip.contains(&ControlKey::Quit) {
                    return Ok(());
                }
                ignored += during_clip.len();
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break;
                }
                thread::sleep(remaining.min(INPUT_POLL));
            }
            present(index, ms(origin.elapsed()))?;
            swap_times.push(ms(accepted.elapsed()));
        }
        state = &clip.to;
        writeln!(
            log,
            "{}",
            json!({
                "interactive_key": clip.key,
                "from_state": clip.from,
                "to_state": clip.to,
                "first_frame": clip.start,
                "last_frame": clip.end,
                "samples_presented": swap_times.len(),
                "fixture_clip_ms": scene.frames[clip.end].time - initial_ms,
                "first_swap_return_after_sdl_ms": swap_times.first(),
                "last_swap_return_after_sdl_ms": swap_times.last(),
                "per_frame_swap_return_after_sdl_ms": swap_times,
                "other_keys_consumed_during_clip": ignored,
                "available_keys": interaction.available_keys(state)
            })
        )?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> Scene {
        serde_json::from_value(json!({
            "width": 1920, "height": 1080,
            "stageWidth": 1920, "stageHeight": 1080,
            "frames": [
                {"time":0, "trays":[], "lenses":[]},
                {"time":17, "trays":[], "lenses":[]},
                {"time":33, "trays":[], "lenses":[]},
                {"time":50, "trays":[], "lenses":[]},
                {"time":67, "trays":[], "lenses":[]}
            ]
        }))
        .unwrap()
    }

    fn clips() -> Interaction {
        serde_json::from_value(json!({
            "initial":"first",
            "states":{"first":0, "second":2},
            "transitions":[
                {"from":"first", "to":"second", "key":"right", "start":1, "end":2},
                {"from":"second", "to":"first", "key":"left", "start":3, "end":4}
            ]
        }))
        .unwrap()
    }

    #[test]
    fn only_a_captured_key_selects_a_clip_from_the_current_state() {
        let interaction = clips();
        assert!(interaction.validate(&scene().frames).is_ok());
        assert_eq!(
            interaction
                .transition("first", ControlKey::Right)
                .unwrap()
                .end,
            2
        );
        assert!(interaction.transition("first", ControlKey::Left).is_none());
        assert!(interaction
            .transition("second", ControlKey::Right)
            .is_none());
        assert_eq!(
            interaction
                .transition("second", ControlKey::Left)
                .unwrap()
                .end,
            4
        );
    }

    #[test]
    fn returning_to_an_idle_state_requires_its_exact_optical_pose() {
        let mut scene = scene();
        scene.frames[4].press.amount = 0.1;
        assert!(clips().validate(&scene.frames).is_err());
    }
}
