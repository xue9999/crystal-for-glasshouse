// The C6H presents one native surface commit per 60 Hz display slot.
// Several swaps can be accepted immediately while that queue fills.
pub(super) const TICK_MS: f64 = 1000.0 / 60.0;
const STALL_MS: f64 = 2.0 * TICK_MS;
const MAX_LEAD_MS: f64 = 3.0 * TICK_MS;

pub(super) struct MotionClock {
    next_ms: f64,
}

impl MotionClock {
    pub(super) fn after(initial_ms: f64) -> Self {
        Self {
            next_ms: initial_ms + TICK_MS,
        }
    }

    pub(super) fn slot(&mut self, wall_ms: f64, active: bool) -> f64 {
        // After idle, anchor to the new input. A suspended renderer resumes
        // at real elapsed time, preserving the original spring's dt clamp.
        if !active || wall_ms - self.next_ms >= STALL_MS {
            self.next_ms = self.next_ms.max(wall_ms);
        }
        self.next_ms
    }

    pub(super) fn wait_ms(&self, wall_ms: f64, driver_paced: bool) -> f64 {
        // Only a managed C6H Wayland swapchain can fill several future slots.
        // On other backends, issue one new sample per real 60 Hz timer period.
        let max_lead = if driver_paced { MAX_LEAD_MS } else { 0.0 };
        (self.next_ms - wall_ms - max_lead).max(0.0)
    }

    pub(super) fn submitted(&mut self) {
        self.next_ms += TICK_MS;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-8, "{a} vs {b}");
    }

    #[test]
    fn queue_fill_and_interruption_share_regular_display_slots() {
        let mut clock = MotionClock::after(0.0);
        near(clock.slot(500.0, false), 500.0);
        for (frame, elapsed) in [0.0, 0.73, 3.32, 22.61, 38.25, 55.0]
            .into_iter()
            .enumerate()
        {
            let slot_ms = 500.0 + frame as f64 * TICK_MS;
            // Each polled key, including a reversal, has the time of the
            // next unsent pose even if the driver accepts it immediately.
            near(clock.slot(500.0 + elapsed, true), slot_ms);
            near(clock.slot(500.1 + elapsed, true), slot_ms);
            clock.submitted();
        }
    }

    #[test]
    fn resyncs_after_stall_or_idle_without_rewinding_or_catching_up() {
        let mut clock = MotionClock::after(0.0);
        near(clock.slot(1200.0, false), 1200.0);
        clock.submitted();
        near(clock.wait_ms(1201.0, true), 0.0);
        near(clock.wait_ms(1201.0, false), TICK_MS - 1.0);
        near(clock.slot(1500.0, true), 1500.0);
        clock.submitted();
        near(clock.slot(1501.0, false), 1500.0 + TICK_MS);
        near(clock.slot(60_000.0, false), 60_000.0);
        for _ in 0..4 {
            clock.submitted();
        }
        near(clock.wait_ms(60_000.0, true), TICK_MS);
        near(clock.wait_ms(60_020.0, true), 0.0);
    }
}
