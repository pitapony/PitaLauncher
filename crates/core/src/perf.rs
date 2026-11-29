//! Performance budgets and the measurement format.
//!
//! The plan makes three numbers acceptance criteria for the launcher: a cold
//! start to first paint under **2 s** with a 500-game library, a **60 fps**
//! grid scroll, and a resident-memory ceiling with the WebKit webview of about
//! **300 MB**. Those numbers are hardware claims, so the harness that measures
//! them runs on the two target machines; the container measures the same three
//! numbers as a proxy and asserts the two it can.
//!
//! This module is the framework-free half: the budgets, the measurement format
//! the harness writes, and the pure verdict. The renderer (`crates/app`) and
//! the CLI both consume it, so the number the container prints and the number
//! the hardware records cannot drift.

use serde::{Deserialize, Serialize};
use thiserror::Error;

use std::time::Instant;

/// Cold start to first paint with a full library, in milliseconds.
pub const COLD_START_BUDGET_MS: f64 = 2000.0;

/// One 60 Hz frame, in milliseconds.
pub const FRAME_TIME_BUDGET_MS: f64 = 1000.0 / 60.0;

/// Resident memory ceiling with the webview, in bytes (300 MiB).
///
/// This is the **hardware** budget: the number the plan accepts on the two
/// target machines. It is asserted on hardware, not in CI.
pub const MEMORY_CEILING_BYTES: u64 = 300 * 1024 * 1024;

/// The container's resident-memory ceiling, in bytes (1 GiB).
///
/// This is a **container regression guard**, *not* the hardware budget
/// ([`MEMORY_CEILING_BYTES`], 300 MiB). The CI `gui` job runs the launcher under
/// Xvfb in `archlinux:latest`, where WebKitGTK's process model has a floor the
/// 300 MiB budget cannot meet: with **zero** games seeded the process group
/// still measures ~562 MiB RSS (the sum the harness takes) and ~382 MiB PSS
/// (shared pages counted once). 1 GiB is roughly 1.6–1.8× that floor, so it
/// catches a launcher regression — the whole 500-game library costs only
/// ~76 MiB — without asserting a number the container cannot reach. A hardware
/// run keeps asserting [`MEMORY_CEILING_BYTES`] (ADR-0004).
pub const CONTAINER_MEMORY_CEILING_BYTES: u64 = 1024 * 1024 * 1024;

/// The library size the cold-start budget is measured against.
pub const LIBRARY_GAMES: usize = 500;

/// One metric a budget can enforce.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Metric {
    /// Process start to the library's first painted grid.
    ColdStart,
    /// The 95th-percentile scroll frame interval.
    FrameTime,
    /// Peak resident memory of the launcher's process group.
    Memory,
}

impl Metric {
    /// Every metric, in the order a report prints them.
    pub const ALL: [Metric; 3] = [Metric::ColdStart, Metric::FrameTime, Metric::Memory];

    /// The stable name used on the command line and in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Metric::ColdStart => "cold-start",
            Metric::FrameTime => "frame-time",
            Metric::Memory => "memory",
        }
    }

    /// Parse a metric from its [`Metric::as_str`] name.
    pub fn parse(value: &str) -> Option<Metric> {
        Metric::ALL.into_iter().find(|m| m.as_str() == value)
    }

    /// The unit the metric is measured in, for a report.
    pub fn unit(self) -> &'static str {
        match self {
            Metric::ColdStart | Metric::FrameTime => "ms",
            Metric::Memory => "bytes",
        }
    }
}

/// A percentile summary of the sampled scroll frame intervals.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FrameStats {
    /// How many frame intervals were sampled.
    pub frames: usize,
    /// Median frame interval, in milliseconds.
    pub p50_ms: f64,
    /// 95th-percentile frame interval, in milliseconds.
    pub p95_ms: f64,
    /// Slowest frame interval, in milliseconds.
    pub max_ms: f64,
}

impl FrameStats {
    /// Summarise raw frame intervals. Non-finite samples are dropped; an empty
    /// list has no summary. The percentile is the linear-interpolation method
    /// (the same one `numpy.percentile` defaults to), so the value is stable.
    pub fn from_samples(samples: &[f64]) -> Option<FrameStats> {
        let mut sorted: Vec<f64> = samples.iter().copied().filter(|v| v.is_finite()).collect();
        if sorted.is_empty() {
            return None;
        }
        sorted.sort_by(|a, b| a.partial_cmp(b).expect("finite values are ordered"));
        let max_ms = *sorted.last().expect("non-empty");
        Some(FrameStats {
            frames: sorted.len(),
            p50_ms: percentile(&sorted, 50.0),
            p95_ms: percentile(&sorted, 95.0),
            max_ms,
        })
    }
}

/// The linear-interpolation percentile of an ascending list.
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.len() == 1 {
        return sorted[0];
    }
    let rank = (p / 100.0) * (sorted.len() - 1) as f64;
    let lower = rank.floor() as usize;
    let upper = rank.ceil() as usize;
    if lower == upper {
        return sorted[lower];
    }
    let fraction = rank - lower as f64;
    sorted[lower] + (sorted[upper] - sorted[lower]) * fraction
}

/// One run of the harness: the numbers the script collected.
///
/// `frame_ms` carries the raw per-frame samples rather than a summary so the
/// percentile method lives in one place ([`FrameStats`]); the harness does not
/// have to know what "60 fps" means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Measurement {
    /// How many games the library held. The cold-start budget is only
    /// meaningful at [`LIBRARY_GAMES`].
    pub games: usize,
    /// Process start to the first painted grid, in milliseconds.
    #[serde(default)]
    pub cold_start_ms: Option<f64>,
    /// Raw scroll frame intervals, in milliseconds.
    #[serde(default)]
    pub frame_ms: Vec<f64>,
    /// Peak resident memory of the launcher's process group, in bytes.
    #[serde(default)]
    pub memory_bytes: Option<u64>,
}

impl Measurement {
    /// Parse the harness JSON.
    pub fn from_json(input: &str) -> Result<Measurement, PerfError> {
        Ok(serde_json::from_str(input)?)
    }

    /// Render the harness JSON.
    pub fn to_json(&self) -> Result<String, PerfError> {
        Ok(serde_json::to_string(self)?)
    }

    /// The scroll frame summary, when any samples were collected.
    pub fn frame_stats(&self) -> Option<FrameStats> {
        FrameStats::from_samples(&self.frame_ms)
    }

    /// The measured value of a metric, or `None` when it was not collected.
    pub fn value(&self, metric: Metric) -> Option<f64> {
        match metric {
            Metric::ColdStart => self.cold_start_ms,
            Metric::FrameTime => self.frame_stats().map(|stats| stats.p95_ms),
            Metric::Memory => self.memory_bytes.map(|bytes| bytes as f64),
        }
    }
}

/// A metric outside its budget.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Violation {
    /// Which budget was broken.
    pub metric: Metric,
    /// What the run measured.
    pub measured: f64,
    /// The budget it exceeded.
    pub limit: f64,
}

/// The result of checking a measurement against a budget.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Every required metric was measured and inside its budget.
    Pass,
    /// At least one required metric was measured and outside its budget.
    Fail(Vec<Violation>),
    /// A required metric was not measured, so the run cannot be judged.
    Incomplete(Vec<Metric>),
}

impl Verdict {
    /// Whether the run passed.
    pub fn is_pass(&self) -> bool {
        matches!(self, Verdict::Pass)
    }
}

/// The numbers a run is checked against.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Budget {
    /// Cold-start ceiling, in milliseconds.
    pub cold_start_ms: f64,
    /// Frame-time ceiling (the 95th percentile), in milliseconds.
    pub frame_time_ms: f64,
    /// Resident-memory ceiling, in bytes.
    pub memory_bytes: u64,
    /// The library size the run should have used.
    pub games: usize,
}

impl Default for Budget {
    fn default() -> Self {
        Budget {
            cold_start_ms: COLD_START_BUDGET_MS,
            frame_time_ms: FRAME_TIME_BUDGET_MS,
            memory_bytes: MEMORY_CEILING_BYTES,
            games: LIBRARY_GAMES,
        }
    }
}

impl Budget {
    /// The same budget with a different resident-memory ceiling.
    ///
    /// The container asserts [`CONTAINER_MEMORY_CEILING_BYTES`] because WebKit's
    /// process floor there exceeds the hardware budget; a hardware run keeps
    /// [`MEMORY_CEILING_BYTES`]. Every other ceiling is unchanged, so a run
    /// still judges cold start and frame time the same way.
    pub fn with_memory_ceiling(mut self, bytes: u64) -> Self {
        self.memory_bytes = bytes;
        self
    }

    /// The ceiling for one metric.
    pub fn limit(&self, metric: Metric) -> f64 {
        match metric {
            Metric::ColdStart => self.cold_start_ms,
            Metric::FrameTime => self.frame_time_ms,
            Metric::Memory => self.memory_bytes as f64,
        }
    }

    /// Check the required metrics.
    ///
    /// A required metric that was measured and is over budget is a [`Violation`];
    /// one that was not measured makes the run [`Verdict::Incomplete`]. Metrics
    /// not in `required` are not checked, so the container can enforce the two
    /// budgets it can and merely record the third.
    pub fn check(&self, measurement: &Measurement, required: &[Metric]) -> Verdict {
        let mut violations = Vec::new();
        let mut missing = Vec::new();
        for metric in required {
            match measurement.value(*metric) {
                None => missing.push(*metric),
                Some(measured) => {
                    let limit = self.limit(*metric);
                    if measured > limit {
                        violations.push(Violation {
                            metric: *metric,
                            measured,
                            limit,
                        });
                    }
                }
            }
        }
        if !violations.is_empty() {
            Verdict::Fail(violations)
        } else if !missing.is_empty() {
            Verdict::Incomplete(missing)
        } else {
            Verdict::Pass
        }
    }
}

/// A pause longer than this between two scroll steps starts a new burst, so the
/// gap between the cold-start paint and the first scroll is never counted as a
/// frame.
pub const BURST_GAP_MS: f64 = 500.0;

/// Most frame samples the recorder keeps. A scroll burst is a few hundred
/// steps; the cap only stops a runaway from growing the buffer forever.
pub const MAX_FRAME_SAMPLES: usize = 600;

/// How long the launcher waits between writes of the measurement file while it
/// scrolls. Small enough that a killed run still leaves a usable file.
pub const FLUSH_INTERVAL_MS: f64 = 250.0;

/// Collects the launcher's own half of a [`Measurement`] — the cold-start paint
/// and the scroll frame intervals — with an injected clock, so the rules are
/// tested without sleeping.
///
/// The launcher's process start is `started`; [`mark_first_paint`] records how
/// long the first painted grid took, and [`mark_frame`] records the wall time
/// between two scroll steps. The harness owns resident memory (an OS question),
/// so [`measurement`] leaves it `None`.
///
/// [`mark_first_paint`]: PerfRecorder::mark_first_paint
/// [`mark_frame`]: PerfRecorder::mark_frame
/// [`measurement`]: PerfRecorder::measurement
#[derive(Debug, Clone)]
pub struct PerfRecorder {
    started: Instant,
    cold_start_ms: Option<f64>,
    games: usize,
    last_frame: Option<Instant>,
    frames: Vec<f64>,
    last_flush: Option<Instant>,
}

impl PerfRecorder {
    /// A recorder anchored at the process start.
    pub fn new(started: Instant) -> Self {
        PerfRecorder {
            started,
            cold_start_ms: None,
            games: 0,
            last_frame: None,
            frames: Vec::new(),
            last_flush: None,
        }
    }

    /// Record the first painted grid. Returns the elapsed milliseconds, or
    /// `None` when a paint was already recorded (cold start is the first one).
    pub fn mark_first_paint(&mut self, now: Instant) -> Option<f64> {
        if self.cold_start_ms.is_some() {
            return None;
        }
        let elapsed = now.saturating_duration_since(self.started).as_secs_f64() * 1000.0;
        self.cold_start_ms = Some(elapsed);
        Some(elapsed)
    }

    /// How many games the painted library held.
    pub fn set_games(&mut self, games: usize) {
        self.games = games;
    }

    /// The library size the recorder last saw.
    pub fn games(&self) -> usize {
        self.games
    }

    /// Record one scroll step.
    ///
    /// The first step only anchors the burst; each later step contributes the
    /// interval since the previous one, unless that gap is longer than
    /// [`BURST_GAP_MS`] (a pause, not a frame).
    pub fn mark_frame(&mut self, now: Instant) {
        if let Some(previous) = self.last_frame {
            let interval = now.saturating_duration_since(previous).as_secs_f64() * 1000.0;
            if interval <= BURST_GAP_MS && self.frames.len() < MAX_FRAME_SAMPLES {
                self.frames.push(interval);
            }
        }
        self.last_frame = Some(now);
    }

    /// The cold-start time, once the first paint was recorded.
    pub fn cold_start_ms(&self) -> Option<f64> {
        self.cold_start_ms
    }

    /// The raw scroll frame intervals collected so far.
    pub fn frames(&self) -> &[f64] {
        &self.frames
    }

    /// The percentile summary of the collected frames.
    pub fn frame_stats(&self) -> Option<FrameStats> {
        FrameStats::from_samples(&self.frames)
    }

    /// The launcher's half of a measurement, with memory left for the harness.
    pub fn measurement(&self) -> Measurement {
        Measurement {
            games: self.games,
            cold_start_ms: self.cold_start_ms,
            frame_ms: self.frames.clone(),
            memory_bytes: None,
        }
    }

    /// Whether enough time has passed to write the measurement again, and
    /// whether that write just happened. Throttles the file to
    /// [`FLUSH_INTERVAL_MS`] so a scroll burst does not write per frame.
    pub fn should_flush(&mut self, now: Instant) -> bool {
        let due = self.last_flush.is_none_or(|last| {
            now.saturating_duration_since(last).as_secs_f64() * 1000.0 >= FLUSH_INTERVAL_MS
        });
        if due {
            self.last_flush = Some(now);
        }
        due
    }
}

/// Why a measurement could not be parsed or rendered.
#[derive(Debug, Error)]
pub enum PerfError {
    /// The harness JSON was malformed.
    #[error("invalid performance measurement: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    /// Ten frames, one millisecond apart — a worked example with known
    /// percentiles (linear interpolation: p50 = 5.5, p95 = 9.55, max = 10).
    fn ten_frames() -> Vec<f64> {
        (1..=10).map(|n| n as f64).collect()
    }

    #[test]
    fn the_hardware_budget_matches_the_plan() {
        let budget = Budget::default();
        assert_eq!(budget.cold_start_ms, 2000.0);
        assert_eq!(budget.frame_time_ms, 1000.0 / 60.0);
        assert_eq!(budget.memory_bytes, 300 * 1024 * 1024);
        assert_eq!(budget.games, 500);
    }

    #[test]
    fn the_container_ceiling_exceeds_the_hardware_one() {
        // A compile-time invariant: the container guard has to sit above the
        // hardware budget, or it would re-introduce the assertion WebKit's
        // process floor cannot meet there.
        const { assert!(CONTAINER_MEMORY_CEILING_BYTES > MEMORY_CEILING_BYTES) };
        let guard = Budget::default().with_memory_ceiling(CONTAINER_MEMORY_CEILING_BYTES);
        assert_eq!(guard.memory_bytes, 1024 * 1024 * 1024);
    }

    #[test]
    fn with_memory_ceiling_changes_the_limit_and_the_verdict() {
        // 727 MiB: over the 300 MiB hardware budget, under the 1 GiB guard.
        let measurement = Measurement {
            games: 500,
            cold_start_ms: None,
            frame_ms: Vec::new(),
            memory_bytes: Some(727 * 1024 * 1024),
        };
        let hardware = Budget::default();
        assert_eq!(hardware.limit(Metric::Memory), MEMORY_CEILING_BYTES as f64);
        assert!(matches!(
            hardware.check(&measurement, &[Metric::Memory]),
            Verdict::Fail(_)
        ));

        let container = hardware.with_memory_ceiling(CONTAINER_MEMORY_CEILING_BYTES);
        assert_eq!(
            container.limit(Metric::Memory),
            CONTAINER_MEMORY_CEILING_BYTES as f64
        );
        assert_eq!(
            container.check(&measurement, &[Metric::Memory]),
            Verdict::Pass
        );
        // Nothing but the memory ceiling moved.
        assert_eq!(container.cold_start_ms, hardware.cold_start_ms);
        assert_eq!(container.frame_time_ms, hardware.frame_time_ms);
        assert_eq!(container.games, hardware.games);
    }

    #[test]
    fn a_metric_round_trips_through_its_name() {
        for metric in Metric::ALL {
            assert_eq!(Metric::parse(metric.as_str()), Some(metric));
        }
        assert_eq!(Metric::parse("nonsense"), None);
        assert_eq!(Metric::ColdStart.as_str(), "cold-start");
        assert_eq!(Metric::Memory.unit(), "bytes");
    }

    #[test]
    fn frame_stats_are_computed_with_linear_interpolation() {
        let stats = FrameStats::from_samples(&ten_frames()).unwrap();
        assert_eq!(stats.frames, 10);
        assert_eq!(stats.p50_ms, 5.5);
        assert!((stats.p95_ms - 9.55).abs() < 1e-9, "{}", stats.p95_ms);
        assert_eq!(stats.max_ms, 10.0);
    }

    #[test]
    fn frame_stats_do_not_depend_on_sample_order() {
        let mut shuffled = ten_frames();
        shuffled.reverse();
        assert_eq!(
            FrameStats::from_samples(&shuffled),
            FrameStats::from_samples(&ten_frames())
        );
    }

    #[test]
    fn frame_stats_drop_non_finite_samples() {
        let stats = FrameStats::from_samples(&[1.0, f64::NAN, 3.0, f64::INFINITY]).unwrap();
        assert_eq!(stats.frames, 2);
        assert_eq!(stats.max_ms, 3.0);
    }

    #[test]
    fn an_empty_sample_list_has_no_stats() {
        assert!(FrameStats::from_samples(&[]).is_none());
        assert!(FrameStats::from_samples(&[f64::NAN]).is_none());
    }

    #[test]
    fn a_measurement_round_trips_through_json() {
        let measurement = Measurement {
            games: 500,
            cold_start_ms: Some(1234.5),
            frame_ms: ten_frames(),
            memory_bytes: Some(123_456_789),
        };
        let json = measurement.to_json().unwrap();
        assert_eq!(Measurement::from_json(&json).unwrap(), measurement);
    }

    #[test]
    fn a_measurement_tolerates_a_missing_metric() {
        let parsed = Measurement::from_json(r#"{ "games": 500 }"#).unwrap();
        assert_eq!(parsed.games, 500);
        assert_eq!(parsed.cold_start_ms, None);
        assert!(parsed.frame_ms.is_empty());
        assert_eq!(parsed.memory_bytes, None);
        assert!(parsed.frame_stats().is_none());
    }

    #[test]
    fn malformed_json_is_an_error() {
        assert!(Measurement::from_json("not json").is_err());
        assert!(Measurement::from_json(r#"{ "games": "five" }"#).is_err());
    }

    #[test]
    fn a_within_budget_run_passes() {
        let measurement = Measurement {
            games: 500,
            cold_start_ms: Some(1500.0),
            frame_ms: vec![8.0, 9.0, 10.0, 11.0],
            memory_bytes: Some(250 * 1024 * 1024),
        };
        assert_eq!(
            Budget::default().check(&measurement, &Metric::ALL),
            Verdict::Pass
        );
    }

    #[test]
    fn each_over_budget_metric_is_a_violation() {
        let measurement = Measurement {
            games: 500,
            cold_start_ms: Some(2500.0),
            frame_ms: vec![20.0, 20.0, 20.0, 20.0],
            memory_bytes: Some(400 * 1024 * 1024),
        };
        let verdict = Budget::default().check(&measurement, &Metric::ALL);
        let Verdict::Fail(violations) = verdict else {
            panic!("expected a failure");
        };
        let metrics: Vec<Metric> = violations.iter().map(|v| v.metric).collect();
        assert!(metrics.contains(&Metric::ColdStart));
        assert!(metrics.contains(&Metric::FrameTime));
        assert!(metrics.contains(&Metric::Memory));
    }

    #[test]
    fn frame_time_is_judged_at_the_95th_percentile() {
        // A steady 60 fps with a few long frames: p50 is fine, p95 is not.
        let mut samples = vec![16.0; 90];
        samples.extend(std::iter::repeat_n(40.0, 10));
        let measurement = Measurement {
            games: 500,
            cold_start_ms: None,
            frame_ms: samples,
            memory_bytes: None,
        };
        assert!(matches!(
            Budget::default().check(&measurement, &[Metric::FrameTime]),
            Verdict::Fail(_)
        ));
    }

    #[test]
    fn a_required_metric_that_was_not_measured_is_incomplete() {
        let measurement = Measurement {
            games: 500,
            cold_start_ms: None,
            frame_ms: vec![8.0, 9.0],
            memory_bytes: Some(100),
        };
        assert_eq!(
            Budget::default().check(&measurement, &Metric::ALL),
            Verdict::Incomplete(vec![Metric::ColdStart])
        );
    }

    #[test]
    fn an_unrequired_metric_is_not_checked() {
        // Over budget on every metric, but only memory is required and fine.
        let measurement = Measurement {
            games: 500,
            cold_start_ms: Some(9000.0),
            frame_ms: vec![500.0],
            memory_bytes: Some(200 * 1024 * 1024),
        };
        assert_eq!(
            Budget::default().check(&measurement, &[Metric::Memory]),
            Verdict::Pass
        );
    }

    #[test]
    fn a_failure_beats_a_missing_metric() {
        let measurement = Measurement {
            games: 500,
            cold_start_ms: Some(9000.0),
            frame_ms: Vec::new(),
            memory_bytes: None,
        };
        // Cold start fails; frame time and memory are missing.
        assert!(matches!(
            Budget::default().check(&measurement, &Metric::ALL),
            Verdict::Fail(_)
        ));
    }

    #[test]
    fn the_default_verdict_is_not_a_pass_until_checked() {
        assert!(!Verdict::Incomplete(Vec::new()).is_pass());
        assert!(Verdict::Pass.is_pass());
    }

    #[test]
    fn the_recorder_measures_cold_start_once() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        assert_eq!(
            recorder.mark_first_paint(start + Duration::from_millis(1500)),
            Some(1500.0)
        );
        // A later paint is ignored: cold start is the first one.
        assert_eq!(
            recorder.mark_first_paint(start + Duration::from_millis(9000)),
            None
        );
        assert_eq!(recorder.cold_start_ms(), Some(1500.0));
    }

    #[test]
    fn a_frame_is_the_interval_between_two_scroll_steps() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        // The first step only anchors the burst; there is no interval yet.
        recorder.mark_frame(start + Duration::from_millis(100));
        recorder.mark_frame(start + Duration::from_millis(116));
        recorder.mark_frame(start + Duration::from_millis(132));
        assert_eq!(recorder.frames(), &[16.0, 16.0]);
        assert_eq!(recorder.frame_stats().unwrap().frames, 2);
    }

    #[test]
    fn a_pause_between_scrolls_starts_a_new_burst() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        recorder.mark_frame(start);
        recorder.mark_frame(start + Duration::from_millis(16));
        // Two seconds later the user scrolls again: that gap is not a frame.
        recorder.mark_frame(start + Duration::from_millis(2016));
        recorder.mark_frame(start + Duration::from_millis(2032));
        assert_eq!(recorder.frames(), &[16.0, 16.0]);
    }

    #[test]
    fn frame_samples_are_capped() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        for step in 0..(MAX_FRAME_SAMPLES + 50) {
            recorder.mark_frame(start + Duration::from_millis(step as u64));
        }
        assert_eq!(recorder.frames().len(), MAX_FRAME_SAMPLES);
    }

    #[test]
    fn the_measurement_carries_the_cold_start_the_games_and_the_frames() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        recorder.set_games(500);
        recorder.mark_first_paint(start + Duration::from_millis(1234));
        recorder.mark_frame(start);
        recorder.mark_frame(start + Duration::from_millis(20));
        let measurement = recorder.measurement();
        assert_eq!(measurement.games, 500);
        assert_eq!(measurement.cold_start_ms, Some(1234.0));
        assert_eq!(measurement.frame_ms, vec![20.0]);
        // Memory is measured by the harness, not the launcher.
        assert_eq!(measurement.memory_bytes, None);
    }

    #[test]
    fn the_flush_is_throttled_to_the_interval() {
        let start = Instant::now();
        let mut recorder = PerfRecorder::new(start);
        // The first write is immediate; the next waits out the interval.
        assert!(recorder.should_flush(start));
        assert!(!recorder.should_flush(start + Duration::from_millis(10)));
        assert!(recorder.should_flush(start + Duration::from_millis(FLUSH_INTERVAL_MS as u64)));
    }
}
