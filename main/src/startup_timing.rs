//! Startup timings use fixed stage names; no settings or credentials are logged.
use std::time::Instant;

pub(crate) struct StartupTiming {
    started: Instant,
    previous: Instant,
}

impl StartupTiming {
    pub(crate) fn new() -> Self {
        let now = Instant::now();
        Self {
            started: now,
            previous: now,
        }
    }

    pub(crate) fn stage(&mut self, stage: &'static str) {
        let now = Instant::now();
        let (stage_ms, total_ms) = elapsed_ms(self.started, self.previous, now);
        tracing::info!(target: "startup_timing", stage, stage_ms, total_ms, "Startup stage completed");
        self.previous = now;
    }

    pub(crate) fn started_at(&self) -> Instant {
        self.started
    }
}

pub(crate) fn main_view_rendered(started: Instant) {
    tracing::info!(
        target: "startup_timing",
        stage = "main_view_first_render",
        total_ms = started.elapsed().as_secs_f64() * 1000.0,
        "Main view render completed"
    );
}

fn elapsed_ms(started: Instant, previous: Instant, now: Instant) -> (f64, f64) {
    (
        now.duration_since(previous).as_secs_f64() * 1000.0,
        now.duration_since(started).as_secs_f64() * 1000.0,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    #[test]
    fn reports_individual_stage_and_total_elapsed() {
        let start = Instant::now();
        let (stage, total) = elapsed_ms(
            start,
            start + Duration::from_millis(10),
            start + Duration::from_millis(25),
        );
        assert_eq!((stage, total), (15.0, 25.0));
    }
}
