use serde::{Deserialize, Serialize};

use crate::fixture::{Finish, Frame, Press, Shape};
use crate::platform::ControlKey;

const TILE_WIDTH: f64 = 240.0;
const TILE_HEIGHT: f64 = 136.0;
pub(super) const FOCUS_SCALE: f64 = 1.07;
const DOCK_PADDING: f64 = 18.0;
// The dome overhangs the shelf. Input and scroll limits still use the tile.
const LENS_DIAMETER: f64 = 236.0;
const LENS_BEVEL: f64 = 36.0;
// Rates are in seconds. Position rebounds on landing, while artwork and dock
// scroll use critical damping so labels and card boundaries settle cleanly.
const LENS_RATE: f64 = 22.0;
const ART: Response = Response::new(31.0, 1.0);
const SCROLL: Response = Response::new(23.0, 1.0);
const MAX_ELAPSED: f64 = 0.1;
const STRAIN: Response = Response::new(42.0, 0.59);
const TILT_TIME: f64 = 0.029;
const MAX_STRETCH: f64 = 0.34;

const CONTACT: Response = Response::new(37.0, 0.68);

// Half-width of the neutral zone either side of a tile bisector, in stage pixels.
const HOVER_BUFFER: f64 = 7.0;
const GAP_DWELL_MS: f64 = 55.0;
const POINTER_DECAY: f64 = 0.024;

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tile {
    pub id: String,
    pub x: f64,
    pub y: f64,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Row {
    pub dock: Option<Shape>,
    pub tiles: Vec<Tile>,
    pub pitch: f64,
    pub visible_slots: usize,
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Layout {
    pub rows: [Row; 2],
    pub trays: Vec<Shape>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Pose {
    pub frame: Frame,
    pub focus: Option<(usize, usize)>,
    pub scroll: [f64; 2],
    pub artwork_scale: [Vec<f64>; 2],
    pub animating: bool,
}

#[derive(Clone, Copy, Default)]
struct Point {
    x: f64,
    y: f64,
}

impl Point {
    fn length(self) -> f64 {
        self.x.hypot(self.y)
    }

    fn dot(self, other: Self) -> f64 {
        self.x * other.x + self.y * other.y
    }

    fn limited(self, limit: f64) -> Self {
        let scale = limit / self.length().max(limit);
        Self {
            x: self.x * scale,
            y: self.y * scale,
        }
    }

    fn ease(&mut self, to: Self, gain: f64) {
        self.x += gain * (to.x - self.x);
        self.y += gain * (to.y - self.y);
    }

    // The deformation axis is unoriented. Double-angle coordinates make
    // leftward and rightward stretch the same axis through a reversal.
    fn strain(self, weight: f64) -> Self {
        let factor = weight / self.dot(self).max(1e-8);
        Self {
            x: (self.x * self.x - self.y * self.y) * factor,
            y: 2.0 * self.x * self.y * factor,
        }
    }
}

#[derive(Clone, Copy)]
struct Response {
    frequency: f64,
    damping: f64,
}

impl Response {
    const fn new(frequency: f64, damping_ratio: f64) -> Self {
        Self {
            frequency,
            damping: frequency * damping_ratio,
        }
    }

    // For a step of length d, first overshoot is d * exp(-πζ / √(1-ζ²)).
    // Aim for 12 stage pixels on a dock with 18 px padding. Long jumps
    // need more damping than single steps. Retargeting keeps momentum.
    fn for_travel(distance: f64) -> Self {
        let decay = (distance.max(12.0) / 12.0).ln().max(2.6);
        Self::new(LENS_RATE, decay / decay.hypot(std::f64::consts::PI))
    }

    fn acceleration(self, spring: Spring) -> f64 {
        (spring.target - spring.position) * self.frequency.powi(2)
            - 2.0 * self.damping * spring.velocity
    }
}

#[derive(Clone, Copy)]
struct Spring {
    position: f64,
    velocity: f64,
    target: f64,
}

impl Spring {
    fn resting(position: f64) -> Self {
        Self {
            position,
            velocity: 0.0,
            target: position,
        }
    }

    fn moving(self) -> bool {
        self.position != self.target || self.velocity != 0.0
    }

    fn after(mut self, response: Response, elapsed: f64) -> Self {
        if elapsed == 0.0 || !self.moving() {
            return self;
        }
        let displacement = self.position - self.target;
        let angular = (response.frequency.powi(2) - response.damping.powi(2)).sqrt();
        let (cosine, sine_over_angular) = if angular > 0.0 {
            let (sine, cosine) = (angular * elapsed).sin_cos();
            (cosine, sine / angular)
        } else {
            (1.0, elapsed)
        };
        // Closed-form response to a held target. Updating a target preserves
        // both the current displacement and velocity.
        let decay = (-response.damping * elapsed).exp();
        self.position = self.target
            + decay
                * (displacement * cosine
                    + (self.velocity + response.damping * displacement) * sine_over_angular);
        self.velocity = decay
            * (self.velocity * cosine
                - (response.frequency.powi(2) * displacement + response.damping * self.velocity)
                    * sine_over_angular);
        self
    }

    fn settle(&mut self, tolerance: f64) {
        if (self.position - self.target).abs() <= tolerance
            && self.velocity.abs() <= 12.0 * tolerance
        {
            *self = Self::resting(self.target);
        }
    }

    fn bounded(mut self, low: f64, high: f64) -> Self {
        let bounded = self.position.clamp(low, high);
        if bounded != self.position {
            self.position = bounded;
            self.velocity = 0.0;
        }
        self
    }
}

// Position, velocity and acceleration are expressed in stage pixels and
// seconds. Keep measured derivatives independent of the display frame clock.
#[derive(Default)]
struct PointerDrive {
    position: Point,
    velocity: Point,
    acceleration: Point,
    pull: f64,
    trend_velocity: Point,
    path_speed: f64,
    hold: f64,
    grip: Point,
    x_limits: [f64; 2],
    sampling: bool,
}

impl PointerDrive {
    fn observe(&mut self, position: Point, delta: [f64; 2], dt: f64) {
        let measured = Point {
            x: delta[0] / dt,
            y: delta[1] / dt,
        }
        .limited(5200.0);
        let old = self.velocity;
        self.velocity.ease(measured, 1.0 - (-dt / 0.034).exp());

        if self.sampling {
            let change = Point {
                x: (self.velocity.x - old.x) / dt,
                y: (self.velocity.y - old.y) / dt,
            }
            .limited(100_000.0);
            self.acceleration.ease(change, 1.0 - (-dt / 0.042).exp());
        }
        self.sampling = true;
        self.position = position;
        // Alternating reports have high path speed but little net motion.
        // Measure the coherent part before allowing a resting lens to detach.
        let trend = 1.0 - (-dt / 0.060).exp();
        self.trend_velocity.ease(measured, trend);
        self.path_speed += trend * (measured.length() - self.path_speed);
        let speed = self.trend_velocity.length();
        let coherence = speed / self.path_speed.max(1.0);
        let decay = (-dt / 0.027).exp();
        // A sideways drift between rows should not unlock vertical travel.
        // On a deliberate sweep both axes follow the direction of the hand.
        // Blend the axes between 180 and 480 stage px/s. At low speed
        // reject drift up to 48 px/s, with half pull at 105 px/s.
        let sweep = ((speed * coherence - 180.0) / 300.0).clamp(0.0, 1.0);
        let engagement = |v: f64, previous: f64| {
            let component = v.abs() + sweep * (speed - v.abs());
            let intent = (component * coherence - 48.0).max(0.0);
            let weight = intent.powi(2) / (intent.powi(2) + 57.0_f64.powi(2));
            weight + (previous - weight).max(0.0) * decay
        };
        self.grip.x = engagement(self.trend_velocity.x, self.grip.x);
        self.grip.y = engagement(self.trend_velocity.y, self.grip.y);
        // Let quiet input stay idle once the remaining pull is subpixel.
        if self.grip.x.max(self.grip.y) < 0.0001 {
            self.grip = Point::default();
        }
        self.hold = (dt * 0.9).clamp(0.025, 0.068);
        self.pull = 1.0;
    }

    fn steering(&self) -> bool {
        self.grip.x > 0.0 || self.grip.y > 0.0
    }

    fn advance(&mut self, center: &mut [Spring; 2], travel: Response, step: f64) -> (Point, Point) {
        // The target tile stays authoritative for selection. While a gesture
        // is live the pointer acts as a second spring, including in the gaps.
        let envelope = self.pull * (2.0 - self.pull);
        let fx = self.grip.x * envelope;
        let fy = self.grip.y * envelope;
        // A lower natural frequency gives the moving lens more inertia.
        // Remain underdamped on arrival, without changing key navigation.
        let response = if self.sampling {
            Response::new(34.0, 0.82 + 0.05 * fx.max(fy))
        } else {
            travel
        };
        // A short, bounded prediction reduces latency. Deceleration shortens
        // the lead while a turn moves it towards the new heading.
        let lead = Point {
            x: 0.033 * self.velocity.x + 0.00019 * self.acceleration.x,
            y: 0.033 * self.velocity.y + 0.00019 * self.acceleration.y,
        }
        .limited(76.0);
        let [x, y] = center;
        let drive = |axis: &mut Spring, pointer: f64, follow: f64| {
            let anchor = axis.target;
            axis.target += follow * (pointer - anchor);
            *axis = axis.after(response, step);
            let acceleration = response.acceleration(*axis);
            axis.target = anchor;
            acceleration
        };
        // Ease the predicted point into the end slot. Hard clamping at the
        // bezel would leave the stretched leading edge outside the tray.
        let room = if lead.x < 0.0 {
            self.position.x - self.x_limits[0]
        } else {
            self.x_limits[1] - self.position.x
        };
        let predicted_x = self.position.x + lead.x * room / (room + lead.x.abs()).max(0.001);
        let acceleration = Point {
            x: drive(x, predicted_x, fx) + 0.40 * fx * self.acceleration.x,
            y: drive(y, self.position.y + lead.y, fy) + 0.40 * fy * self.acceleration.y,
        };
        let velocity = Point {
            x: x.velocity + 0.36 * fx * self.velocity.x,
            y: y.velocity + 0.36 * fy * self.velocity.y,
        };
        // Preserve the force between reports, even with a sparse pointer.
        // After a pause, release promptly into the same damped spring.
        let fade = (step - self.hold).max(0.0);
        self.hold = (self.hold - step).max(0.0);
        self.pull *= (-fade / POINTER_DECAY).exp();
        if self.pull < 0.002 {
            *self = Self::default();
        }
        (velocity, acceleration)
    }
}

pub struct Motion {
    layout: Layout,
    focus: Option<(usize, usize)>,
    positions: [usize; 2],
    first_slots: [usize; 2],
    artwork: [Vec<Spring>; 2],
    scroll: [Spring; 2],
    center: [Spring; 2],
    travel: Response,
    strain: [Spring; 2],
    tilt: Point,
    pointer: PointerDrive,
    pending_hover: Option<((usize, usize), f64)>,
    contact: Spring,
    contact_at: [f64; 2],
    sampled_ms: f64,
}

impl Motion {
    pub fn new(layout: Layout, now_ms: f64) -> Self {
        let focus = layout
            .rows
            .iter()
            .position(|row| row.dock.is_some() && !row.tiles.is_empty())
            .map(|row| (row, 0));
        let artwork = std::array::from_fn(|row| {
            (0..layout.rows[row].tiles.len())
                .map(|index| {
                    Spring::resting(if focus == Some((row, index)) {
                        FOCUS_SCALE
                    } else {
                        1.0
                    })
                })
                .collect()
        });
        let center = focus.map_or([0.0; 2], |(row, index)| {
            let tile = &layout.rows[row].tiles[index];
            [tile.x, tile.y]
        });
        Self {
            layout,
            focus,
            positions: [0; 2],
            first_slots: [0; 2],
            artwork,
            scroll: [Spring::resting(0.0); 2],
            center: center.map(Spring::resting),
            travel: Response::for_travel(0.0),
            strain: [Spring::resting(0.0); 2],
            tilt: Point::default(),
            pointer: PointerDrive::default(),
            pending_hover: None,
            contact: Spring::resting(0.0),
            contact_at: [0.0; 2],
            sampled_ms: now_ms,
        }
    }

    fn elapsed(&self, now_ms: f64) -> f64 {
        ((now_ms - self.sampled_ms) / 1000.0).clamp(0.0, MAX_ELAPSED)
    }

    fn scroll_range(row: &Row) -> [f64; 2] {
        let end = row.tiles.len().saturating_sub(row.visible_slots.max(1)) as f64 * row.pitch;
        [end.min(0.0), end.max(0.0)]
    }

    // Treat the gap between adjacent tiles and between the two docks as
    // continuous glass. Empty space outside the docks never acquires focus.
    pub(super) fn pointer_in_docks(&self, [x, y]: [f64; 2]) -> bool {
        let mut above = false;
        let mut below = false;
        for row in &self.layout.rows {
            let Some(dock) = &row.dock else { continue };
            if row.tiles.is_empty() || (x - dock.x).abs() > 0.5 * dock.w {
                continue;
            }
            if (y - dock.y).abs() <= 0.5 * dock.h {
                return true;
            }
            above |= dock.y < y;
            below |= dock.y > y;
        }
        above && below
    }

    pub(super) fn steer_pointer(
        &mut self,
        position: [f64; 2],
        delta: [f64; 2],
        dt: f64,
        now_ms: f64,
    ) {
        self.advance(now_ms);
        let Some((row, _)) = self.focus else { return };
        let Some(dock) = &self.layout.rows[row].dock else {
            return;
        };
        // Resist the outer ends. Retain free travel across the internal gaps.
        let span = ((dock.w - TILE_WIDTH * FOCUS_SCALE) * 0.5 - DOCK_PADDING).max(0.0);
        let align = |v: f64, anchor: f64| if (v - anchor).abs() < 0.51 { anchor } else { v };
        let point = Point {
            x: align(
                position[0].clamp(dock.x - span, dock.x + span),
                self.center[0].target,
            ),
            y: align(position[1], self.center[1].target),
        };
        self.pointer.x_limits = [dock.x - span, dock.x + span];
        self.pointer.observe(point, delta, dt);
    }

    pub(super) fn stop_pointer(&mut self, now_ms: f64) {
        self.pending_hover = None;
        if self.pointer.sampling || self.contact.moving() || self.contact.target != 0.0 {
            self.advance(now_ms);
            self.pointer = PointerDrive::default();
            self.contact.target = 0.0;
        }
    }

    pub(super) fn press_pointer(&mut self, position: [f64; 2], now_ms: f64) -> bool {
        self.advance(now_ms);
        self.pending_hover = None;
        let moved = self.contact_at != position;
        self.contact_at = position;
        self.contact.target = 1.0;
        moved
    }

    pub(super) fn release_pointer(&mut self, tap: bool, now_ms: f64) {
        self.advance(now_ms);
        // A down/up pair can arrive in one poll. An impulse still lets that
        // tap compress the lens before it rebounds, without jumping its size.
        if tap && self.contact.target > 0.0 && self.contact.position < 0.22 {
            self.contact.velocity = self.contact.velocity.max(21.0);
        }
        self.contact.target = 0.0;
    }

    pub(super) fn pointer_animating(&self) -> bool {
        self.pending_hover.is_some() || self.pointer.steering() || self.contact.moving()
    }

    pub(super) fn pointer_rebounded(&self) -> bool {
        self.contact.target == 0.0 && self.contact.position <= 0.0 && self.contact.velocity <= 0.0
    }

    fn advance(&mut self, now_ms: f64) {
        let elapsed = self.elapsed(now_ms);
        if elapsed == 0.0 {
            return;
        }
        self.sampled_ms = now_ms;
        self.contact = self.contact.after(CONTACT, elapsed);
        self.contact.settle(0.0015);
        for item in self.artwork.iter_mut().flatten() {
            *item = item.after(ART, elapsed).bounded(1.0, FOCUS_SCALE);
            item.settle(0.0001);
        }

        // Integrate centre, deformation and reflected light on the same substeps.
        let steps = (elapsed * 120.0).ceil() as usize;
        let step = elapsed / steps as f64;
        let blend = 1.0 - (-step / TILT_TIME).exp();
        let scroll_limits = self.layout.rows.each_ref().map(Self::scroll_range);
        let focus_row = self.focus.map(|(row, _)| row);
        for _ in 0..steps {
            for (scroll, [low, high]) in self.scroll.iter_mut().zip(scroll_limits) {
                *scroll = scroll.after(SCROLL, step).bounded(low, high);
            }
            let (mut velocity, mut acceleration) =
                self.pointer.advance(&mut self.center, self.travel, step);
            let under = focus_row.map_or(Spring::resting(0.0), |row| self.scroll[row]);
            velocity.x -= 0.30 * under.velocity;
            acceleration.x -= 0.25 * SCROLL.acceleration(under);
            // The doubled strain angle is the same in both directions. Keep a
            // signed, low-pass velocity for the light and for braking load.
            let speed = velocity.length();
            self.tilt.x += (velocity.x / (speed + 1300.0) - self.tilt.x) * blend;
            self.tilt.y += (velocity.y / (speed + 1300.0) - self.tilt.y) * blend;
            let load = acceleration.length();
            let alignment = velocity.dot(acceleration) / ((speed + 350.0) * (load + 1.0));
            let motion =
                velocity.strain(0.294 * speed.powi(2) / (speed.powi(2) + 1150.0_f64.powi(2)));
            let pull = 0.08 * load / (load + 27_000.0) * (0.50 + 0.50 * alignment);
            // After a hard stop, a negative load compresses the travel axis
            // and briefly widens the transverse one before the lens relaxes.
            let brake = 0.58 * (-self.tilt.dot(acceleration)).max(0.0) / (load + 6500.0)
                * (1200.0 / (speed + 1200.0));
            let force = acceleration.strain(pull - brake);
            for (axis, target) in self
                .strain
                .iter_mut()
                .zip([motion.x + force.x, motion.y + force.y])
            {
                axis.target = target;
                *axis = axis.after(STRAIN, step);
            }
        }
        for scroll in &mut self.scroll {
            scroll.settle(0.04);
        }
        for axis in &mut self.center {
            axis.settle(0.10);
        }
        let dock_moving = focus_row.is_some_and(|row| self.scroll[row].moving());
        if !dock_moving && !self.center.iter().any(|axis| axis.moving()) && !self.pointer.steering()
        {
            if self.tilt.length() < 0.001 {
                self.tilt = Point::default();
            }
            for axis in &mut self.strain {
                axis.target = 0.0;
                axis.settle(0.0005);
            }
        }
    }

    pub fn layout(&self) -> &Layout {
        &self.layout
    }

    pub fn focus(&self) -> Option<(usize, usize)> {
        self.focus
    }

    fn scroll_at(&self, row: usize, now_ms: f64) -> f64 {
        let [low, high] = Self::scroll_range(&self.layout.rows[row]);
        let mut scroll = self.scroll[row]
            .after(SCROLL, self.elapsed(now_ms))
            .bounded(low, high);
        scroll.settle(0.04);
        scroll.position
    }

    // A hover may cross the space between neighbouring tiles. Clicks still
    // require the real rounded tile hit test on both press and release.
    pub(super) fn hover(&mut self, position: [f64; 2], now_ms: f64) -> bool {
        if let Some(tile) = self.tile_at(position, now_ms) {
            self.pending_hover = None;
            return self.select_tile(tile, now_ms);
        }
        // Pass through a gap without flashing each intermediate icon. A
        // quiet pointer can still choose a neighbour after its last report.
        let candidate = self
            .nearest_tile(position, now_ms)
            .filter(|&tile| Some(tile) != self.focus);
        if self.pending_hover.map(|(tile, _)| tile) != candidate {
            self.pending_hover = candidate.map(|tile| (tile, now_ms + GAP_DWELL_MS));
        }
        false
    }

    fn nearest_tile(&self, [x, y]: [f64; 2], now_ms: f64) -> Option<(usize, usize)> {
        let mut nearest = None;
        let mut current = None;
        let mut best = f64::INFINITY;
        let mut winner = [0.0; 2];
        for (row_index, row) in self.layout.rows.iter().enumerate() {
            let Some(dock) = &row.dock else { continue };
            let scroll = self.scroll_at(row_index, now_ms);
            for (index, tile) in row.tiles.iter().enumerate() {
                let px = tile.x - scroll;
                if (px - dock.x).abs() > 0.5 * dock.w {
                    continue;
                }
                let id = (row_index, index);
                let d2 = (px - x).powi(2) + (tile.y - y).powi(2);
                if Some(id) == self.focus {
                    current = Some((px, tile.y, d2));
                }
                if d2 < best {
                    nearest = Some(id);
                    best = d2;
                    winner = [px, tile.y];
                }
            }
        }
        // The difference in squared distances divided by twice the
        // centre separation is the signed distance past the midpoint.
        if let Some((cx, cy, old)) = current {
            let span = (cx - winner[0]).hypot(cy - winner[1]);
            if old - best <= 2.0 * HOVER_BUFFER * span {
                return self.focus;
            }
        }
        nearest
    }

    pub fn tile_at(&self, [x, y]: [f64; 2], now_ms: f64) -> Option<(usize, usize)> {
        for (row_index, row) in self.layout.rows.iter().enumerate() {
            let Some(dock) = &row.dock else { continue };
            if !inside_round_rect(x - dock.x, y - dock.y, dock.w, dock.h, dock.radius) {
                continue;
            }
            let elapsed = self.elapsed(now_ms);
            let scroll = self.scroll_at(row_index, now_ms);
            for (index, tile) in row.tiles.iter().enumerate() {
                let mut art = self.artwork[row_index][index]
                    .after(ART, elapsed)
                    .bounded(1.0, FOCUS_SCALE);
                art.settle(0.0001);
                let scale = art.position;
                let radius = (dock.radius - DOCK_PADDING).max(0.0) * scale / FOCUS_SCALE;
                if inside_round_rect(
                    x - (tile.x - scroll),
                    y - tile.y,
                    TILE_WIDTH * scale,
                    TILE_HEIGHT * scale,
                    radius,
                ) {
                    return Some((row_index, index));
                }
            }
        }
        None
    }

    pub fn move_focus(&mut self, key: ControlKey, now_ms: f64) -> bool {
        let Some((row, index)) = self.focus else {
            return false;
        };
        let (next_row, next) = match key {
            ControlKey::Left => (row, index.saturating_sub(1)),
            ControlKey::Right => (row, (index + 1).min(self.layout.rows[row].tiles.len() - 1)),
            ControlKey::Up | ControlKey::Down => {
                let other = usize::from(key == ControlKey::Down);
                let dest = &self.layout.rows[other];
                if other == row || dest.dock.is_none() {
                    return false;
                }
                // Compare the focused slot and visible destination slots at
                // their resting positions, even mid-scroll or mid-rebound.
                let first = self.first_slots[other];
                let end = (first + dest.visible_slots.max(1)).min(dest.tiles.len());
                let x = self.center[0].target;
                let distance = |i: usize| (dest.tiles[i].x - self.scroll[other].target - x).abs();
                let mut closest = first;
                if first >= end {
                    return false;
                }
                // Ignore subpixel differences from layout rounding. Prefer
                // the previous selection only among equally close neighbours.
                for candidate in first + 1..end {
                    let delta = distance(candidate) - distance(closest);
                    if delta < -0.01 || (delta.abs() <= 0.01 && candidate == self.positions[other])
                    {
                        closest = candidate;
                    }
                }
                (other, closest)
            }
            _ => return false,
        };
        self.select_tile((next_row, next), now_ms)
    }

    pub fn select_tile(&mut self, (next_row, next): (usize, usize), now_ms: f64) -> bool {
        if self.focus == Some((next_row, next)) {
            return false;
        }
        self.advance(now_ms);
        if let Some((row, index)) = self.focus {
            self.artwork[row][index].target = 1.0;
        }
        self.focus = Some((next_row, next));
        self.positions[next_row] = next;
        let first = &mut self.first_slots[next_row];
        let row = &self.layout.rows[next_row];
        let visible = row.visible_slots.max(1);
        *first = (*first).clamp((next + 1).saturating_sub(visible), next);
        self.scroll[next_row].target = *first as f64 * row.pitch;
        self.artwork[next_row][next].target = FOCUS_SCALE;
        // The lens targets the tile's destination slot. When a clipped card
        // enters, the slot waits inside the dock as the artwork slides in.
        let tile = &row.tiles[next];
        self.center[0].target = tile.x - self.scroll[next_row].target;
        self.center[1].target = tile.y;
        let [x, y] = self.center;
        let distance = (x.target - x.position).hypot(y.target - y.position);
        let momentum = x.velocity.hypot(y.velocity) / LENS_RATE;
        self.travel = Response::for_travel(distance.hypot(momentum));
        true
    }

    pub fn sample(&mut self, now_ms: f64) -> Pose {
        if let Some((tile, _)) = self
            .pending_hover
            .take_if(|(_, deadline)| now_ms >= *deadline)
        {
            self.select_tile(tile, now_ms);
        }
        self.advance(now_ms);
        let scroll = self.scroll.map(|axis| axis.position);
        let scrolling = self.scroll.map(Spring::moving);
        let [x, y] = self.center;
        let strain = Point {
            x: self.strain[0].position,
            y: self.strain[1].position,
        };
        // Stay within the renderer's conservative bounds for a stretched lens.
        let stretch = strain.length().min(MAX_STRETCH);
        let compression = self.contact.position.clamp(-0.15, 1.1);
        let lens = self.focus.map(|_| {
            let scale = 1.0 - 0.09 * compression;
            let diameter = LENS_DIAMETER * scale;
            Shape {
                x: x.position,
                y: y.position,
                w: diameter,
                h: diameter,
                radius: 0.5 * diameter,
                angle: if stretch > 0.0 {
                    0.5 * strain.y.atan2(strain.x)
                } else {
                    0.0
                },
                stretch,
                tilt: [self.tilt.x as f32, self.tilt.y as f32],
                group: 0,
                bezel: LENS_BEVEL * scale,
                corner_power: Some(2.0),
                finish: Some(Finish::Lifted),
                glyph: None,
            }
        });
        let animating = x.moving()
            || y.moving()
            || self.strain.iter().any(|axis| axis.moving())
            || self.tilt.length() != 0.0
            || self.pointer_animating()
            || scrolling.contains(&true)
            || self.artwork.iter().flatten().any(|art| art.moving());
        let artwork_scale =
            std::array::from_fn(|row| self.artwork[row].iter().map(|art| art.position).collect());
        Pose {
            frame: Frame {
                time: now_ms,
                trays: self.layout.trays.clone(),
                lenses: lens.into_iter().collect(),
                merge: 0.0,
                press: if compression > 0.0 {
                    Press {
                        x: self.contact_at[0] as f32,
                        y: self.contact_at[1] as f32,
                        amount: (0.28 * compression) as f32,
                    }
                } else {
                    Press::default()
                },
                validate: false,
                foreground_patches: Vec::new(),
            },
            focus: self.focus,
            scroll,
            artwork_scale,
            animating,
        }
    }
}

fn inside_round_rect(x: f64, y: f64, width: f64, height: f64, radius: f64) -> bool {
    let (half_width, half_height) = (width * 0.5, height * 0.5);
    if x.abs() >= half_width || y.abs() >= half_height {
        return false;
    }
    let radius = radius.clamp(0.0, half_width.min(half_height));
    let dx = (x.abs() - half_width + radius).max(0.0);
    let dy = (y.abs() - half_height + radius).max(0.0);
    dx * dx + dy * dy <= radius * radius
}

#[cfg(test)]
mod tests {
    use super::*;

    fn production_layout() -> Layout {
        let rows = std::array::from_fn(|row| {
            let dock_y = [606.7578125, 830.2734375][row];
            let tile_y = [606.75, 830.265625][row];
            let dock = Shape {
                x: 959.9921875,
                y: dock_y,
                w: 1612.796875,
                h: 181.515625,
                radius: 59.840315934065934,
                angle: 0.0,
                stretch: 0.0,
                tilt: [0.0; 2],
                group: row as u8 + 1,
                bezel: 19.0,
                corner_power: Some(3.25),
                finish: Some(Finish::Clear),
                glyph: None,
            };
            Row {
                dock: Some(dock),
                tiles: (0..8)
                    .map(|column| Tile {
                        id: format!("{row}-{column}"),
                        x: 299.98439025878906 + 264.0 * column as f64,
                        y: tile_y,
                    })
                    .collect(),
                pitch: 264.0,
                visible_slots: 6,
            }
        });
        let trays = rows.iter().filter_map(|row| row.dock.clone()).collect();
        Layout { rows, trays }
    }

    fn near(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "expected {expected}, got {actual}"
        );
    }

    #[test]
    fn dome_overhangs_either_shelf_without_changing_the_hit_area() {
        for row in 0..2 {
            let mut motion = Motion::new(production_layout(), 0.0);
            motion.select_tile((row, 2), 0.0);
            let mut pose = motion.sample(0.0);
            for tick in 1..=60 {
                pose = motion.sample(f64::from(tick) * 1000.0 / 60.0);
            }
            assert!(!pose.animating);
            let lens = &pose.frame.lenses[0];
            assert_eq!((lens.w, lens.h, lens.radius), (236.0, 236.0, 118.0));
            assert_eq!(
                (lens.corner_power(), lens.bezel, lens.stretch),
                (2.0, 36.0, 0.0)
            );
            let dock = &pose.frame.trays[row];
            let other = &pose.frame.trays[1 - row];
            near(lens.radius - dock.h * 0.5, 27.24, 0.01);
            near(
                (lens.y - other.y).abs() - other.h * 0.5 - lens.radius,
                14.76,
                0.02,
            );
            let gap = lens.y + if row == 0 { 105.0 } else { -105.0 };
            assert_eq!(motion.tile_at([lens.x, gap], 1000.0), None);
            assert_eq!(motion.tile_at([lens.x, lens.y], 1000.0), Some((row, 2)));
        }
    }

    #[test]
    fn pointer_hits_visible_tiles_at_the_current_scroll_offset() {
        let mut motion = Motion::new(production_layout(), 0.0);
        assert_eq!(motion.tile_at([564.0, 607.0], 10.0), Some((0, 1)));
        assert_eq!(motion.tile_at([564.0, 830.0], 10.0), Some((1, 1)));
        assert_eq!(motion.tile_at([432.0, 607.0], 10.0), None);
        assert_eq!(motion.tile_at([449.0, 541.0], 10.0), None);
        assert_eq!(motion.tile_at([1884.0, 607.0], 10.0), None);
        assert!(motion.select_tile((0, 7), 20.0));
        let moving = motion.sample(86.0);
        let x = motion.layout().rows[0].tiles[1].x - moving.scroll[0];
        assert!((0.0..528.0).contains(&moving.scroll[0]));
        assert_eq!(motion.tile_at([x, 607.0], 86.0), Some((0, 1)));
        for frame in 6..=60 {
            motion.sample(frame as f64 * 1000.0 / 60.0);
        }
        assert_eq!(motion.tile_at([300.0, 607.0], 1000.0), Some((0, 2)));
        assert_eq!(motion.tile_at([1620.0, 607.0], 1000.0), Some((0, 7)));
        assert!(!motion.select_tile((0, 7), 1000.0));
    }

    #[test]
    fn pointer_only_activates_a_complete_primary_click() {
        use crate::live::input::Pointer;

        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((960, 540), [1920.0, 1080.0]);
        let tile = [282, 304];
        assert!(pointer.moved(&mut motion, tile, false, 1, 1.0));
        assert_eq!(motion.focus(), Some((0, 1)));
        assert!(!pointer.moved(&mut motion, tile, false, 2, 2.0));
        pointer.released(&mut motion, tile, 3.0);
        assert_eq!(pointer.pending_open, None);
        pointer.pressed(&mut motion, tile, 4.0);
        pointer.released(&mut motion, [284, 304], 5.0);
        assert_eq!(pointer.pending_open, Some((0, 1)));

        pointer.pressed(&mut motion, tile, 6.0);
        assert!(pointer.moved(&mut motion, [302, 304], true, 7, 7.0));
        assert_eq!(motion.focus(), Some((0, 1)));
        pointer.released(&mut motion, tile, 8.0);
        assert_eq!(pointer.pending_open, None);

        pointer.pressed(&mut motion, tile, 9.0);
        pointer.leave(&mut motion, 9.5);
        pointer.released(&mut motion, tile, 10.0);
        assert_eq!(pointer.pending_open, None);
    }

    #[test]
    fn hover_during_rebound_changes_focus_and_opens_the_original_tile_once() {
        use crate::live::input::Pointer;
        use crate::platform::LiveInput;

        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        let start = [300, 607];
        let other = [564, 607];
        for pressed in [true, false] {
            pointer.handle_input(
                &mut motion,
                LiveInput::PointerButton {
                    position: start,
                    pressed,
                },
                0.0,
            );
        }
        let hover = LiveInput::PointerMove {
            position: other,
            held: false,
            timestamp_ms: 10,
        };
        assert_eq!(pointer.handle_input(&mut motion, hover, 10.0), (true, None));
        assert_eq!(motion.focus(), Some((0, 1)));
        assert_eq!(pointer.take_rebounded(&motion), None);
        pointer.handle_input(
            &mut motion,
            LiveInput::PointerButton {
                position: other,
                pressed: false,
            },
            12.0,
        );
        let mut launches = Vec::new();
        for frame in 1..=30 {
            let pose = motion.sample(frame as f64 * 1000.0 / 60.0);
            if let Some(tile) = pointer.take_rebounded(&motion) {
                assert!(pose.frame.lenses[0].h > LENS_DIAMETER);
                launches.push(tile);
            }
        }
        assert_eq!(launches, [(0, 0)]);
    }

    #[test]
    fn ok_and_directional_keys_resolve_pending_clicks_against_current_focus() {
        use crate::live::input::Pointer;
        use crate::platform::LiveInput;

        let clicked = Some((0, 0));
        let other = Some((0, 1));
        for (hover_other, key, redraw, focus, immediate, deferred) in [
            (false, ControlKey::Select, false, clicked, None, clicked),
            (true, ControlKey::Select, false, other, other, None),
            (false, ControlKey::Right, true, other, None, None),
            (false, ControlKey::Left, false, clicked, None, clicked),
        ] {
            let mut motion = Motion::new(production_layout(), 0.0);
            let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
            pointer.pressed(&mut motion, [300, 607], 0.0);
            pointer.released(&mut motion, [300, 607], 0.0);
            if hover_other {
                pointer.moved(&mut motion, [564, 607], false, 5, 5.0);
            }
            assert_eq!(pointer.pending_open, clicked);
            assert_eq!(
                pointer.handle_input(&mut motion, LiveInput::Key(key), 10.0),
                (redraw, immediate)
            );
            assert_eq!(motion.focus(), focus);
            assert_eq!(pointer.pending_open, deferred);
            let mut launches = Vec::new();
            for frame in 1..=30 {
                motion.sample(frame as f64 * 1000.0 / 60.0);
                launches.extend(pointer.take_rebounded(&motion));
            }
            assert_eq!(launches, deferred.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn fresh_press_supersedes_a_pending_click_even_if_the_next_gesture_cancels() {
        use crate::live::input::Pointer;
        use crate::platform::LiveInput;

        let first = [300, 607];
        let other = [564, 607];
        let gap = [432, 607];
        let button = |position, pressed| LiveInput::PointerButton { position, pressed };
        for (next, drag, expected) in [
            (first, false, Some((0, 0))),
            (other, false, Some((0, 1))),
            (other, true, None),
            (gap, false, None),
        ] {
            let mut motion = Motion::new(production_layout(), 0.0);
            let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
            pointer.handle_input(&mut motion, button(first, true), 0.0);
            pointer.handle_input(&mut motion, button(first, false), 0.0);
            pointer.handle_input(&mut motion, button(next, true), 20.0);
            assert_eq!(pointer.pending_open, None);
            if drag {
                let move_back = LiveInput::PointerMove {
                    position: first,
                    held: true,
                    timestamp_ms: 24,
                };
                pointer.handle_input(&mut motion, move_back, 24.0);
            }
            pointer.handle_input(&mut motion, button(next, false), 30.0);
            assert_eq!(pointer.take_rebounded(&motion), None);
            let mut launches = Vec::new();
            for frame in 2..=30 {
                motion.sample(frame as f64 * 1000.0 / 60.0);
                launches.extend(pointer.take_rebounded(&motion));
            }
            assert_eq!(launches, expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn captured_drag_keeps_pressure_across_tiles_and_rebounds_only_on_release() {
        use crate::live::input::Pointer;

        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        let start = [300, 607];
        let rest = motion.sample(0.0).frame.lenses[0].h;
        pointer.pressed(&mut motion, start, 0.0);
        // Beyond click slop, across the adjacent tile, into the gap, then back to the start.
        let mut time = 0;
        for position in [[324, 607], [564, 607], [432, 607], start] {
            time += 20;
            assert!(pointer.moved(&mut motion, position, true, time, f64::from(time)));
            for _ in 0..30 {
                time += 20;
                motion.sample(f64::from(time));
            }
            let held = motion.sample(f64::from(time));
            assert_eq!(held.focus, Some((0, 0)));
            assert!(!held.animating);
            let lens = &held.frame.lenses[0];
            assert!(lens.h < rest * 0.92);
            assert_eq!(lens.w, lens.h);
            assert_eq!(2.0 * lens.radius, lens.w);
            near(lens.bezel / lens.w, LENS_BEVEL / LENS_DIAMETER, 1e-12);
            assert!(held.frame.press.amount > 0.27);
            assert_eq!(held.frame.press.x, position[0] as f32);
            assert_eq!(held.frame.press.y, position[1] as f32);
        }

        pointer.released(&mut motion, start, f64::from(time));
        assert_eq!(pointer.pending_open, None);
        let mut peak = 0.0_f64;
        for _ in 0..30 {
            time += 20;
            peak = peak.max(motion.sample(f64::from(time)).frame.lenses[0].h);
        }
        let settled = motion.sample(f64::from(time));
        assert!(peak > rest + 0.2);
        near(settled.frame.lenses[0].h, rest, f64::EPSILON);
        assert_eq!(settled.frame.press.amount, 0.0);
        assert!(!settled.animating);
    }

    #[test]
    fn cancelled_contact_stays_disarmed_until_a_fresh_press() {
        use crate::live::input::Pointer;

        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        let tile = [300, 607];
        let other = [564, 607];
        pointer.pressed(&mut motion, tile, 0.0);
        pointer.leave(&mut motion, 50.0);
        pointer.moved(&mut motion, other, true, 55, 55.0);
        pointer.moved(&mut motion, tile, true, 60, 60.0);
        assert_eq!(motion.contact.target, 0.0);
        pointer.released(&mut motion, tile, 70.0);
        assert_eq!(pointer.pending_open, None);

        // A missing up edge still cancels when SDL reports the button is no longer down.
        pointer.pressed(&mut motion, tile, 100.0);
        pointer.moved(&mut motion, other, false, 150, 150.0);
        assert_eq!(motion.contact.target, 0.0);
        assert_eq!(motion.focus(), Some((0, 1)));
        pointer.released(&mut motion, tile, 170.0);
        assert_eq!(pointer.pending_open, None);

        // A held-state-only sample can provide pressure without launching anything.
        pointer.pressed(&mut motion, other, 175.0);
        pointer.released(&mut motion, other, 180.0);
        assert!(pointer.pending_open.is_some());
        pointer.moved(&mut motion, other, true, 200, 200.0);
        assert!(pointer.pending_open.is_none());
        assert_eq!(motion.contact.target, 1.0);
        pointer.released(&mut motion, other, 220.0);
        assert_eq!(pointer.pending_open, None);
        pointer.pressed(&mut motion, tile, 240.0);
        pointer.released(&mut motion, tile, 270.0);
        assert_eq!(pointer.pending_open, Some((0, 0)));
    }

    #[test]
    fn small_alternating_moves_stay_at_rest_even_off_centre() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        for i in 0..=80 {
            let time = 20 * i;
            let position = [
                360 + [0, 3, 0, -3][i as usize % 4],
                607 + (i % 3) as i32 - 1,
            ];
            pointer.moved(&mut motion, position, false, time, f64::from(time));
            let pose = motion.sample(f64::from(time));
            if i > 40 {
                let lens = &pose.frame.lenses[0];
                near(lens.x, 300.0, 0.2);
                near(lens.y, 606.75, 0.2);
                assert!(!pose.animating);
            }
        }
        assert!(pointer.pending_open.is_none());
    }

    #[test]
    fn gap_attracts_the_closer_tile_after_dwell_without_extending_click_area() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        let gap = [441, 607];
        assert_eq!(motion.tile_at([441.0, 607.0], 0.0), None);
        pointer.moved(&mut motion, gap, false, 0, 0.0);
        assert!(motion.pointer_animating());
        assert_eq!(motion.sample(40.0).focus, Some((0, 0)));
        assert_eq!(motion.sample(65.0).focus, Some((0, 1)));
        for (i, x) in [429, 435, 427, 437].into_iter().enumerate() {
            let time = 80 + i as u32 * 80;
            pointer.moved(&mut motion, [x, 607], false, time, f64::from(time));
            assert_eq!(motion.sample(f64::from(time + 70)).focus, Some((0, 1)));
        }
        // The lens can land on the adjacent icon without a subsequent event.
        pointer.moved(&mut motion, [423, 607], false, 400, 400.0);
        assert_eq!(motion.sample(470.0).focus, Some((0, 0)));
        pointer.pressed(&mut motion, [432, 607], 485.0);
        pointer.released(&mut motion, [432, 607], 496.0);
        assert!(pointer.pending_open.is_none());
    }

    #[test]
    fn leaving_pressing_or_passing_through_a_gap_cancels_pending_hover() {
        use crate::live::input::Pointer;
        for action in 0..4 {
            let mut motion = Motion::new(production_layout(), 0.0);
            let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
            pointer.moved(&mut motion, [441, 607], false, 0, 0.0);
            match action {
                0 => pointer.leave(&mut motion, 25.0),
                1 => {
                    pointer.moved(&mut motion, [441, 607], true, 25, 25.0);
                }
                2 => {
                    pointer.moved(&mut motion, [375, 607], false, 25, 25.0);
                }
                _ => {
                    pointer.pressed(&mut motion, [300, 607], 25.0);
                }
            }
            assert_eq!(motion.sample(120.0).focus, Some((0, 0)));
            assert!(pointer.pending_open.is_none());
        }
    }

    #[test]
    fn consistent_sparse_motion_does_not_reverse_between_reports() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        let mut last_x = 300.0;
        let mut report = 0;
        for frame in 0..=81 {
            let now = frame as f64 * 1000.0 / 60.0;
            while f64::from(report * 75) <= now {
                pointer.moved(
                    &mut motion,
                    [300 + 41 * report as i32, 607],
                    false,
                    report * 75,
                    now,
                );
                report += 1;
            }
            let x = motion.sample(now).frame.lenses[0].x;
            assert!(x >= last_x - 0.05, "backtracked from {last_x} to {x}");
            last_x = x;
        }
        assert!(last_x > 980.0);
    }

    #[test]
    fn slow_horizontal_motion_in_a_row_gap_does_not_pull_the_lens_down() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        for i in 0..=36 {
            let time = i * 20;
            pointer.moved(
                &mut motion,
                [300 + 3 * i as i32, 715],
                false,
                time,
                f64::from(time),
            );
            let pose = motion.sample(f64::from(time));
            near(pose.frame.lenses[0].y, 606.75, 0.5);
            assert_eq!(pose.focus, Some((0, 0)));
        }
    }

    #[test]
    fn release_from_midpoint_recaptures_an_icon_promptly() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        for i in 0..=15 {
            let x = 300 + (132.0 * i as f64 / 15.0).round() as i32;
            pointer.moved(&mut motion, [x, 607], false, 20 * i, 20.0 * i as f64);
            motion.sample(20.0 * i as f64);
        }
        assert!(motion.sample(300.0).frame.lenses[0].x > 390.0);
        for i in 1..=42 {
            let pose = motion.sample(300.0 + i as f64 * 1000.0 / 60.0);
            if i >= 13 {
                near(pose.frame.lenses[0].x, 300.0, 8.0);
            }
        }
    }

    #[test]
    fn pointer_speed_changes_strain_and_direction_sets_its_axis() {
        use crate::live::input::Pointer;

        let stroke = |delta: [i32; 2], device_interval: u32| {
            let mut motion = Motion::new(production_layout(), 0.0);
            let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
            let tile = [300, 607];
            assert!(!pointer.moved(&mut motion, tile, false, u32::MAX - 3, 0.0));
            assert!(!pointer.moved(
                &mut motion,
                [tile[0] + delta[0], tile[1] + delta[1]],
                false,
                (u32::MAX - 3).wrapping_add(device_interval),
                0.0,
            ));
            let mut poses = Vec::new();
            for frame in 1..=90 {
                poses.push(motion.sample(frame as f64 * 1000.0 / 60.0));
            }
            assert!(!poses.last().unwrap().animating);
            poses
        };
        let slow = stroke([72, 0], 95);
        let fast = stroke([72, 0], 15);
        let vertical = stroke([0, 44], 15);
        assert!(fast[3].frame.lenses[0].stretch > slow[3].frame.lenses[0].stretch);
        assert!(fast[3].frame.lenses[0].x > slow[3].frame.lenses[0].x);
        near(fast[3].frame.lenses[0].angle, 0.0, f64::EPSILON);
        near(
            vertical[3].frame.lenses[0].angle,
            std::f64::consts::FRAC_PI_2,
            f64::EPSILON,
        );
        assert!(vertical[3].frame.lenses[0].y > fast[3].frame.lenses[0].y);
    }

    #[test]
    fn same_endpoint_and_speed_carry_different_acceleration_through_a_turn() {
        let run = |entry| {
            let mut motion = Motion::new(production_layout(), 0.0);
            motion.steer_pointer([318.0, 607.0], entry, 0.02, 0.0);
            motion.steer_pointer([342.0, 607.0], [24.0, 0.0], 0.02, 20.0);
            let acceleration = motion.pointer.acceleration;
            let lens = motion.sample(62.0).frame.lenses.remove(0);
            (acceleration, lens)
        };
        let (accelerating, quickening) = run([4.0, 0.0]);
        let (braking, slowing) = run([56.0, 0.0]);
        assert!(accelerating.x > 0.0 && braking.x < 0.0);
        assert!((quickening.stretch - slowing.stretch).abs() > 0.005);
        let (_, rising) = run([0.0, -40.0]);
        let (_, falling) = run([0.0, 40.0]);
        assert!(rising.tilt[1] < 0.0 && falling.tilt[1] > 0.0);
        assert!(rising.angle * falling.angle < 0.0);
    }

    #[test]
    fn hover_crosses_gaps_without_arming_or_changing_focus_early() {
        use crate::live::input::Pointer;
        let mut motion = Motion::new(production_layout(), 0.0);
        let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
        for i in 0..=12 {
            pointer.moved(
                &mut motion,
                [300 + 11 * i, 607],
                false,
                16 * i as u32,
                16.0 * i as f64,
            );
        }
        let gap = motion.sample(206.0);
        assert_eq!(gap.focus, Some((0, 0)));
        assert!(gap.frame.lenses[0].x > 406.0);
        for i in 13..=24 {
            pointer.moved(
                &mut motion,
                [300 + 11 * i, 607],
                false,
                16 * i as u32,
                16.0 * i as f64,
            );
        }
        for i in 25..=95 {
            motion.sample(16.0 * i as f64);
        }
        let rest = motion.sample(1540.0);
        assert_eq!(rest.focus, Some((0, 1)));
        assert!(pointer.pending_open.is_none() && !rest.animating);
        assert_eq!(rest.frame.lenses[0].tilt, [0.0; 2]);
        assert_eq!(rest.frame.lenses[0].x, motion.layout().rows[0].tiles[1].x);
    }

    #[test]
    fn coalesced_pointer_reports_preserve_distance_and_do_not_create_velocity_spikes() {
        use crate::live::input::Pointer;
        let run = |batched| {
            let mut motion = Motion::new(production_layout(), 0.0);
            let mut pointer = Pointer::new((1920, 1080), [1920.0, 1080.0]);
            pointer.moved(&mut motion, [300, 607], false, 0, 0.0);
            if batched {
                pointer.moved(&mut motion, [311, 607], false, 0, 0.0);
                pointer.moved(&mut motion, [319, 607], false, 2, 0.0);
            }
            pointer.moved(&mut motion, [333, 607], false, 16, 16.0);
            serde_json::to_value(motion.sample(64.0)).unwrap()
        };
        assert_eq!(run(true), run(false));
    }

    #[test]
    fn short_and_long_jumps_rebound_inside_the_end_padding() {
        for index in [1, 5] {
            let mut motion = Motion::new(production_layout(), 0.0);
            motion.select_tile((0, index), 0.0);
            let goal = motion.center[0].target;
            let mut rebound = 0.0_f64;
            let mut stretch = 0.0_f64;
            for step in 1..=120 {
                let lens = motion
                    .sample(step as f64 * 1000.0 / 120.0)
                    .frame
                    .lenses
                    .remove(0);
                rebound = rebound.max(lens.x - goal);
                stretch = stretch.max(lens.stretch);
                let half_width = 0.5 * lens.w * (1.0 + lens.stretch * lens.angle.cos().powi(2));
                assert!(lens.x + half_width < goal + 0.5 * lens.w + DOCK_PADDING);
            }
            assert!((9.0..14.0).contains(&rebound));
            assert!((0.225..=MAX_STRETCH).contains(&stretch));
        }
    }

    #[test]
    fn contact_compresses_on_hold_and_overshoots_on_release() {
        let mut motion = Motion::new(production_layout(), 0.0);
        let resting = motion.sample(0.0).frame.lenses.remove(0);
        motion.press_pointer([300.0, 607.0], 0.0);
        for frame in 1..=30 {
            motion.sample(frame as f64 * 1000.0 / 60.0);
        }
        let held = motion.sample(500.0);
        assert!(!held.animating);
        assert!(held.frame.lenses[0].h < resting.h * 0.92);
        assert!(held.frame.press.amount > 0.27);
        motion.release_pointer(true, 500.0);
        assert!(!motion.pointer_rebounded());
        let mut overshoot = false;
        for frame in 31..=60 {
            let pose = motion.sample(frame as f64 * 1000.0 / 60.0);
            overshoot |= pose.frame.lenses[0].h > resting.h + 0.2;
        }
        assert!(overshoot && motion.pointer_rebounded());
        let settled = motion.sample(1000.0);
        assert!(!settled.animating);
        near(settled.frame.lenses[0].h, resting.h, f64::EPSILON);
        assert_eq!(settled.frame.press.amount, 0.0);
    }

    #[test]
    fn same_slot_button_edges_still_render_a_tap_before_the_rebound() {
        let mut motion = Motion::new(production_layout(), 0.0);
        motion.press_pointer([300.0, 607.0], 0.0);
        motion.release_pointer(true, 0.0);
        let uncompressed = motion.sample(0.0);
        // The position is still zero, but the compressive impulse is underway.
        assert!(uncompressed.animating);
        assert!(!motion.pointer_rebounded());
        let tap = motion.sample(33.3);
        assert!(tap.frame.press.amount > 0.05);
        assert!(tap.frame.lenses[0].h + 2.0 < uncompressed.frame.lenses[0].h);
        assert!(!motion.pointer_rebounded());
        motion.sample(140.0);
        assert!(motion.pointer_rebounded());
    }

    #[test]
    fn driver_queue_fill_and_reversal_match_regular_display_time_poses() {
        use crate::live::clock::{MotionClock, TICK_MS};
        let mut clock = MotionClock::after(0.0);
        let mut queued = Motion::new(production_layout(), 0.0);
        let mut reference = Motion::new(production_layout(), 0.0);
        queued.sample(0.0);
        reference.sample(0.0);
        let mut reference_ms = 1000.0;
        // The C6H sweep accepts the first three swaps less than four ms apart.
        for (frame, elapsed) in [0.0, 0.729, 3.316, 22.608, 38.253, 55.033, 71.489, 88.135]
            .into_iter()
            .enumerate()
        {
            let wall_ms = 1000.0 + elapsed;
            let tick = clock.slot(wall_ms, frame != 0);
            let key = match frame {
                0 | 2 => Some(ControlKey::Right),
                4 => Some(ControlKey::Left),
                6 => Some(ControlKey::Down),
                _ => None,
            };
            if let Some(key) = key {
                assert!(queued.move_focus(key, tick));
                assert!(reference.move_focus(key, reference_ms));
            }
            assert_eq!(
                serde_json::to_value(queued.sample(tick)).unwrap(),
                serde_json::to_value(reference.sample(reference_ms)).unwrap()
            );
            reference_ms += TICK_MS;
            clock.submitted();
        }
        let resume_ms = 1700.0;
        assert_eq!(
            serde_json::to_value(queued.sample(clock.slot(resume_ms, true))).unwrap(),
            serde_json::to_value(reference.sample(resume_ms)).unwrap()
        );
    }

    #[test]
    fn reversal_preserves_position_velocity_and_strain_at_the_input_timestamp() {
        let mut motion = Motion::new(production_layout(), 0.0);
        assert!(motion.move_focus(ControlKey::Right, 100.0));
        let before = motion.sample(160.0);
        let velocity = motion.center[0].velocity;
        let art_velocity = motion.artwork[0][1].velocity;
        assert!(velocity > 0.0 && art_velocity > 0.0);
        assert!(motion.move_focus(ControlKey::Left, 160.0));
        let at_reversal = motion.sample(160.0);
        let old_lens = &before.frame.lenses[0];
        let new_lens = &at_reversal.frame.lenses[0];
        near(new_lens.x, old_lens.x, f64::EPSILON);
        near(new_lens.stretch, old_lens.stretch, f64::EPSILON);
        assert_eq!(new_lens.tilt, old_lens.tilt);
        assert!(new_lens.tilt[0] > 0.0);
        near(motion.center[0].velocity, velocity, f64::EPSILON);
        near(motion.artwork[0][1].velocity, art_velocity, f64::EPSILON);
        let braking = motion.sample(164.0);
        assert!(braking.frame.lenses[0].x > new_lens.x);
        assert!(braking.artwork_scale[0][1] > at_reversal.artwork_scale[0][1]);
        assert!(motion.center[0].velocity < velocity);
        assert!(motion.artwork[0][1].velocity < art_velocity);
        assert!(braking.frame.lenses[0].tilt[0] > 0.0);
        for frame in 11..=60 {
            let pose = motion.sample(frame as f64 * 1000.0 / 60.0);
            if frame == 15 {
                assert!(pose.frame.lenses[0].tilt[0] < 0.0);
            }
        }
        let settled = motion.sample(1000.0);
        assert!(!settled.animating);
        assert_eq!(settled.frame.lenses[0].stretch, 0.0);
        assert_eq!(settled.frame.lenses[0].tilt, [0.0; 2]);
        assert_eq!(
            settled.frame.lenses[0].x,
            motion.layout().rows[0].tiles[0].x
        );
        assert_eq!(&settled.artwork_scale[0][..2], &[FOCUS_SCALE, 1.0]);
    }

    #[test]
    fn starts_accelerating_from_rest_on_the_first_remote_key() {
        let mut motion = Motion::new(production_layout(), 1000.0);
        let initial = motion.sample(1000.0);
        assert!(!initial.animating);
        assert!(motion.move_focus(ControlKey::Right, 1020.0));
        assert!(motion.sample(1020.0).animating);
        let first = motion.sample(1036.0);
        let second = motion.sample(1052.0);
        let first_distance = first.frame.lenses[0].x - initial.frame.lenses[0].x;
        assert!(first_distance > 0.0);
        assert!(second.frame.lenses[0].x - first.frame.lenses[0].x > first_distance);
        assert!(second.frame.lenses[0].stretch > first.frame.lenses[0].stretch);
    }

    fn staggered_layout() -> Layout {
        let mut layout = production_layout();
        let inputs = &mut layout.rows[1];
        inputs.tiles.truncate(3);
        inputs.visible_slots = 3;
        inputs.dock.as_mut().unwrap().w = 820.796875;
        for tile in &mut inputs.tiles {
            tile.x += 396.0;
        }
        layout
    }

    #[test]
    fn vertical_keys_prefer_the_closest_slot_over_row_history() {
        for (app, expected) in [(0, 0), (1, 0), (4, 2), (5, 2)] {
            let mut motion = Motion::new(staggered_layout(), 0.0);
            motion.select_tile((1, 1), 0.0);
            motion.select_tile((0, app), 5.0);
            assert!(!motion.move_focus(ControlKey::Up, 6.0));
            assert!(motion.move_focus(ControlKey::Down, 7.0));
            assert_eq!(motion.focus(), Some((1, expected)));
            assert!(!motion.move_focus(ControlKey::Down, 8.0));
            assert!(motion.move_focus(ControlKey::Up, 9.0));
            let (row, index) = motion.focus().unwrap();
            assert_eq!(row, 0);
            assert!((index == expected + 1) || (index == expected + 2));
        }
    }

    #[test]
    fn staggered_rows_break_ties_by_history_then_leftmost() {
        for app in 0..6 {
            for input in 0..3 {
                let mut motion = Motion::new(staggered_layout(), 0.0);
                motion.select_tile((0, app), 1.0);
                motion.select_tile((1, input), 2.0);
                assert!(motion.move_focus(ControlKey::Up, 3.0));
                let left = input + 1;
                let expected = if app == left + 1 { app } else { left };
                assert_eq!(motion.focus(), Some((0, expected)));

                motion.select_tile((1, input), 4.0);
                motion.select_tile((0, app), 5.0);
                assert!(motion.move_focus(ControlKey::Down, 6.0));
                let expected_input = match app {
                    0 | 1 => 0,
                    2 if input == 1 => 1,
                    2 => 0,
                    3 if input == 2 => 2,
                    3 => 1,
                    _ => 2,
                };
                assert_eq!(motion.focus(), Some((1, expected_input)));
            }
        }
    }

    #[test]
    fn dock_glides_to_whole_card_boundaries_and_uses_visible_slots() {
        let mut motion = Motion::new(production_layout(), 0.0);
        for frame in 1..=7 {
            let now = frame as f64 * 16.0;
            assert!(motion.move_focus(ControlKey::Right, now));
            assert_eq!(motion.sample(now).focus, Some((0, frame)));
        }
        assert!(!motion.move_focus(ControlKey::Right, 119.0));
        assert!(motion.move_focus(ControlKey::Down, 120.0));
        let pose = motion.sample(120.0);
        assert_eq!(pose.focus, Some((1, 5)));
        assert!(motion.scroll[0].moving() && (0.0..264.0).contains(&pose.scroll[0]));
        assert!(motion.move_focus(ControlKey::Left, 122.0));
        assert!(motion.move_focus(ControlKey::Up, 124.0));
        assert_eq!(motion.sample(124.0).focus, Some((0, 6)));
        let mut previous = 0.0;
        for frame in 8..=60 {
            let offset = motion.sample(frame as f64 * 16.0).scroll[0];
            assert!((previous..=528.0).contains(&offset));
            previous = offset;
        }
        let settled = motion.sample(960.0);
        assert_eq!(settled.scroll, [528.0, 0.0]);
        assert!(!motion.scroll[0].moving());
        assert!(motion.move_focus(ControlKey::Down, 980.0));
        assert_eq!(motion.sample(980.0).focus, Some((1, 4)));
    }

    #[test]
    fn cancelling_at_start_discards_the_in_flight_target() {
        let mut motion = Motion::new(production_layout(), 0.0);
        assert!(motion.move_focus(ControlKey::Right, 100.0));
        assert!(motion.move_focus(ControlKey::Left, 100.0));
        assert!(!motion.sample(150.0).animating);
    }
}
