use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::motion::Motion;
use crate::platform::{ControlKey, LiveInput};

const DRAG_THRESHOLD: f64 = 8.0;
const STALE_MS: u32 = 120;
const OPEN_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) type TileIndex = (usize, usize);

enum Contact {
    Up,
    // A press that began outside a tile or was cancelled stays unarmed until release.
    Uncaptured,
    Captured {
        click: Option<(TileIndex, [f64; 2])>,
    },
}

fn inside_click_slop(start: [f64; 2], end: [f64; 2]) -> bool {
    (end[0] - start[0]).powi(2) + (end[1] - start[1]).powi(2) < DRAG_THRESHOLD.powi(2)
}

pub(super) struct Pointer {
    scale: [f64; 2],
    last: Option<([i32; 2], u32)>,
    contact: Contact,
    // Snapshot the released tile until its rebound has been submitted. Hover can move focus.
    pub(super) pending_open: Option<TileIndex>,
}

impl Pointer {
    pub fn new((width, height): (u32, u32), stage: [f64; 2]) -> Self {
        Self {
            scale: [
                stage[0] / f64::from(width.max(1)),
                stage[1] / f64::from(height.max(1)),
            ],
            last: None,
            contact: Contact::Up,
            pending_open: None,
        }
    }

    // Returns a repaint request and any tile that can open immediately.
    pub fn handle_input(
        &mut self,
        motion: &mut Motion,
        input: LiveInput,
        now_ms: f64,
    ) -> (bool, Option<TileIndex>) {
        let redraw = match input {
            LiveInput::Key(ControlKey::Select) => {
                self.leave(motion, now_ms);
                let tile = motion.focus();
                if tile != self.pending_open {
                    self.pending_open = None;
                    return (false, tile);
                }
                false
            }
            LiveInput::Key(key) | LiveInput::PointerWheel(key) => {
                self.leave(motion, now_ms);
                let moved = motion.move_focus(key, now_ms);
                if moved {
                    self.pending_open = None;
                }
                moved
            }
            LiveInput::PointerMove {
                position,
                held,
                timestamp_ms,
            } => self.moved(motion, position, held, timestamp_ms, now_ms),
            LiveInput::PointerButton {
                position,
                pressed: true,
            } => self.pressed(motion, position, now_ms),
            LiveInput::PointerButton {
                position,
                pressed: false,
            } => {
                self.released(motion, position, now_ms);
                false
            }
            LiveInput::PointerLeave => {
                self.leave(motion, now_ms);
                false
            }
        };
        (redraw, None)
    }

    fn stage_position(&self, [x, y]: [i32; 2]) -> [f64; 2] {
        [f64::from(x) * self.scale[0], f64::from(y) * self.scale[1]]
    }

    // Returns whether the focus or contact point needs repainting.
    pub fn moved(
        &mut self,
        motion: &mut Motion,
        position: [i32; 2],
        held: bool,
        timestamp_ms: u32,
        now_ms: f64,
    ) -> bool {
        let stage = self.stage_position(position);
        if held && matches!(self.contact, Contact::Up) {
            self.pending_open = None;
            // A held motion without a down edge can supply pressure, but cannot arm a click.
            let hit = motion.tile_at(stage, now_ms);
            self.contact = if hit.is_some() && hit == motion.focus() {
                Contact::Captured { click: None }
            } else {
                Contact::Uncaptured
            };
        } else if !held && !matches!(self.contact, Contact::Up) {
            self.contact = Contact::Up;
            self.last = None;
            motion.release_pointer(false, now_ms);
        }
        let captured = matches!(self.contact, Contact::Captured { .. });
        let mut redraw = false;
        if let Contact::Captured { click } = &mut self.contact {
            if click.is_some_and(|(_, start)| !inside_click_slop(start, stage)) {
                *click = None;
            }
            // Crossing the click threshold disarms the launch while pressure remains.
            redraw = motion.press_pointer(stage, now_ms);
        }
        if held && !captured {
            motion.stop_pointer(now_ms);
            self.last = None;
            return redraw;
        }
        if self.last.is_some_and(|(previous, _)| previous == position) {
            return redraw;
        }
        let previous = self
            .last
            .map(|(point, before)| (point, timestamp_ms.wrapping_sub(before)));
        if !motion.pointer_in_docks(stage) {
            self.last = None;
            if !captured {
                motion.stop_pointer(now_ms);
            }
            return redraw;
        }
        if previous.is_some_and(|(_, elapsed)| elapsed > STALE_MS) && !captured {
            motion.stop_pointer(now_ms);
        }
        if !held && motion.hover(stage, now_ms) {
            redraw = true;
        }
        if let Some((previous, elapsed)) = previous {
            // Coalesce sub-4 ms motion reports. Preserve distance and device
            // time instead of inventing a speed for a zero-duration event.
            if elapsed < 4 {
                return redraw;
            }
            if elapsed <= STALE_MS {
                let origin = self.stage_position(previous);
                motion.steer_pointer(
                    stage,
                    [stage[0] - origin[0], stage[1] - origin[1]],
                    f64::from(elapsed) / 1000.0,
                    now_ms,
                );
            }
        }
        self.last = Some((position, timestamp_ms));
        redraw
    }

    pub fn pressed(&mut self, motion: &mut Motion, position: [i32; 2], now_ms: f64) -> bool {
        // A new gesture supersedes the older click, even if this one becomes a drag.
        self.pending_open = None;
        self.last = None;
        let stage = self.stage_position(position);
        if let Some(tile) = motion.tile_at(stage, now_ms) {
            self.contact = Contact::Captured {
                click: Some((tile, stage)),
            };
            let changed = motion.select_tile(tile, now_ms);
            motion.press_pointer(stage, now_ms);
            changed
        } else {
            self.contact = Contact::Uncaptured;
            motion.stop_pointer(now_ms);
            false
        }
    }

    pub fn released(&mut self, motion: &mut Motion, position: [i32; 2], now_ms: f64) {
        self.last = None;
        let stage = self.stage_position(position);
        let tile = match std::mem::replace(&mut self.contact, Contact::Up) {
            Contact::Captured {
                click: Some((tile, start)),
            } if inside_click_slop(start, stage) && motion.tile_at(stage, now_ms) == Some(tile) => {
                Some(tile)
            }
            _ => None,
        };
        motion.release_pointer(tile.is_some(), now_ms);
        // An orphan up leaves an earlier completed click intact.
        self.pending_open = tile.or(self.pending_open);
    }

    pub fn take_rebounded(&mut self, motion: &Motion) -> Option<TileIndex> {
        self.pending_open.take_if(|_| motion.pointer_rebounded())
    }

    pub fn leave(&mut self, motion: &mut Motion, now_ms: f64) {
        self.last = None;
        if !matches!(self.contact, Contact::Up) {
            self.contact = Contact::Uncaptured;
        }
        motion.stop_pointer(now_ms);
    }
}

pub(super) struct OpenTile {
    port: Option<u16>,
    pending: Option<JoinHandle<(String, Result<(), String>)>>,
}

impl OpenTile {
    pub fn new(port: Option<u16>) -> Self {
        Self {
            port,
            pending: None,
        }
    }

    pub fn start(&mut self, row: usize, id: &str) -> bool {
        let Some(port) = self.port else { return false };
        if self.pending.is_some()
            || id == "more-apps"
            || id.starts_with("demo.")
            || id == "io.github.xue9999.crystal.preview"
            || id == "io.github.xue9999.crystal.preview.demo"
        {
            return false;
        }
        let kind = if row == 0 { "app" } else { "dev" };
        let id = id.to_owned();
        self.pending = Some(thread::spawn(move || {
            let result = open(port, kind, &id).map_err(|error| error.to_string());
            (id, result)
        }));
        true
    }

    pub fn completed(&mut self) -> Option<(String, Result<(), String>)> {
        if self.pending.as_ref().is_some_and(JoinHandle::is_finished) {
            return self.pending.take()?.join().ok();
        }
        None
    }
}

fn open(port: u16, kind: &str, id: &str) -> crate::Result<()> {
    let body = serde_json::to_string(&json!({"kind": kind, "id": id}))?;
    let response = local_request(port, "POST", "/api/home/open", &body, OPEN_TIMEOUT)?;
    #[derive(Deserialize)]
    struct Reply {
        ok: bool,
        error: Option<String>,
    }
    let reply: Reply = serde_json::from_str(&response)?;
    if reply.ok {
        Ok(())
    } else {
        Err(reply
            .error
            .unwrap_or_else(|| "Glasshouse did not open the tile".into())
            .into())
    }
}

pub(super) fn local_request(
    port: u16,
    method: &str,
    path: &str,
    body: &str,
    timeout: Duration,
) -> crate::Result<String> {
    let address = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port);
    let mut stream = TcpStream::connect_timeout(&address.into(), timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    // The local Glasshouse API sends an unchunked response to HTTP/1.0.
    write!(
        stream,
        "{method} {path} HTTP/1.0\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )?;
    let mut response = String::new();
    stream.take(16 * 1024).read_to_string(&mut response)?;
    let (headers, body) = response
        .split_once("\r\n\r\n")
        .ok_or("invalid Glasshouse response")?;
    if headers.split_ascii_whitespace().nth(1) != Some("200") {
        return Err("Glasshouse refused the request".into());
    }
    Ok(body.to_owned())
}

#[cfg(test)]
mod tests {
    #[test]
    fn demo_and_self_references_never_launch() {
        let mut offline = super::OpenTile::new(None);
        assert!(!offline.start(0, "any.app"));
        assert!(!offline.start(1, "hdmi1"));
        assert!(offline.pending.is_none());
        let mut connected = super::OpenTile::new(Some(8080));
        assert!(!connected.start(0, "demo.video"));
        assert!(!connected.start(0, "io.github.xue9999.crystal.preview"));
        assert!(connected.pending.is_none());
    }
}
