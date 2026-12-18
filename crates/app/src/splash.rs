//! The startup splash: the brand greeting shown over the library while it loads.
//!
//! The launcher paints its window before the Steam scan and the database read
//! finish, so for the first fraction of a second there is nothing to browse. The
//! splash fills that gap with the mascot and the wordmark and then gets out of
//! the way — it is a *greeting*, never a gate.
//!
//! This module is framework-free and unit-tested, like [`crate::handoff`],
//! [`crate::overlay`] and [`crate::home`]. [`crate::App`] owns the clock, the
//! signal and the RSX; the model answers only *is the splash on screen*.
//!
//! Three rules the acceptance criteria fix:
//!
//! - **Seen, then dismissed on its own.** [`SPLASH_MIN_DURATION`] keeps the
//!   greeting up long enough to be seen even when the library lands instantly;
//!   [`SPLASH_DURATION`] caps it so a slow scan never makes it the thing the
//!   user is waiting on. The app dismisses when the library has landed *and*
//!   the minimum has elapsed, or at the cap, whichever comes first. Either way
//!   the user never has to press anything.
//! - **Never in safe mode, never with reduced animations.** `--safe-mode` and a
//!   `reduce_animations` preference both suppress it: safe mode is the escape
//!   hatch for a broken GPU, and a startup surface is exactly the kind of motion
//!   a user who asked for less of it is asking to skip.
//! - **Adds no latency.** The splash is an overlay over the first painted
//!   library, so the cold-start budget (`crate::perf`) is untouched: the grid is
//!   behind the splash the moment it is ready. The model only decides visibility.
//!
//! There is no motion to switch off: the splash is drawn once, still, and never
//! animates (the `no_screen_ships_motion` guard in [`crate::shell`] keeps it
//! that way), so `reduce_animations` collapses to the same suppression as safe
//! mode.
//!
//! The geometry below is the approved 1920×1080 Penpot design (`Splash screen`,
//! 4px grid, tokens `spacing.gap.*`, `radius.badge`, `border.width.ring`).

use std::time::Duration;

/// How long the splash stays up at minimum, even when the library is ready.
///
/// The earlier 900 ms cap dismissed the splash the moment a fast scan landed,
/// which made it a flash nobody could see. 1.5 s is long enough to read the
/// mascot sticker and the wordmark.
pub const SPLASH_MIN_DURATION: Duration = Duration::from_millis(1500);

/// How long the splash may stay on screen before it dismisses itself.
///
/// The cap: a slow scan never makes the greeting the thing the user is waiting
/// on, and the grid is already painted underneath.
pub const SPLASH_DURATION: Duration = Duration::from_millis(2500);

/// The sticker badge's square outer size, in design pixels (1080p).
pub const BADGE_SIZE: u32 = 384;
/// Sticker corner radius (`radius.badge`).
pub const BADGE_RADIUS: u32 = 80;
/// Sticker ring width (`border.width.ring`).
pub const BADGE_RING: u32 = 4;
/// The full-body mascot's box inside the badge (the design's 277×336 plate).
pub const MASCOT_WIDTH: u32 = 277;
/// The full-body mascot's box height.
pub const MASCOT_HEIGHT: u32 = 336;
/// The outlined Fredoka wordmark's box.
pub const WORDMARK_WIDTH: u32 = 442;
/// The outlined Fredoka wordmark's box height (72 px × 1.1 line-height).
pub const WORDMARK_HEIGHT: u32 = 79;
/// The loading progress track's width.
pub const TRACK_WIDTH: u32 = 320;
/// The loading progress track's height.
pub const TRACK_HEIGHT: u32 = 8;
/// The progress fill at the design's 40%.
pub const TRACK_FILL_PERCENT: u32 = 40;
/// The heart knob's square size, centred on the fill's right end.
pub const KNOB_SIZE: u32 = 32;
/// The outer lockup's gap (`spacing.gap.lg`).
pub const STACK_GAP: u32 = 48;
/// The hero's badge-to-wordmark gap (`spacing.gap.md`).
pub const HERO_GAP: u32 = 32;
/// The loading stack's label-to-track gap (`spacing.gap.sm`).
pub const LOADING_GAP: u32 = 16;

/// The progress fill's width in pixels at the design's 40%.
pub const fn track_fill_width() -> u32 {
    TRACK_WIDTH * TRACK_FILL_PERCENT / 100
}

/// The heart knob's left offset inside the progress row (centred on the fill's
/// right end).
pub const fn knob_left() -> u32 {
    track_fill_width() - KNOB_SIZE / 2
}

/// The startup splash's on/off state.
///
/// A tiny state machine: it starts visible (unless suppressed), and settles
/// once the minimum has elapsed *and* the library has landed, or when the cap
/// force-dismisses it. It never comes back — a splash is a startup event, not a
/// screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splash {
    /// The run asked for no motion (`--safe-mode` or `reduce_animations`), so
    /// the splash is not drawn at all.
    suppressed: bool,
    /// It has been dismissed (the library loaded after the minimum elapsed, the
    /// cap elapsed, or the run chose to skip it).
    dismissed: bool,
    /// The library's first paint has landed.
    library_landed: bool,
    /// The minimum visible time has elapsed.
    min_elapsed: bool,
}

impl Splash {
    /// Build the splash for a run.
    ///
    /// `safe_mode` and `reduce_animations` are ORed: either one suppresses the
    /// splash. Safe mode already forces `reduce_animations` in `main`, but the
    /// model does not rely on that coupling — it honours the flag directly, so a
    /// test of the safe-mode rule does not depend on the shell's own defaults.
    pub fn new(safe_mode: bool, reduce_animations: bool) -> Self {
        Self {
            suppressed: safe_mode || reduce_animations,
            dismissed: false,
            library_landed: false,
            min_elapsed: false,
        }
    }

    /// Whether the splash should be drawn right now.
    pub fn visible(&self) -> bool {
        !self.suppressed && !self.dismissed
    }

    /// Whether this run suppresses the splash (it will never be visible).
    ///
    /// The app reads this to skip arming its dismissal timers and to say so once
    /// in the log.
    pub fn suppressed(&self) -> bool {
        self.suppressed
    }

    /// Whether the library's first paint has already been noted.
    ///
    /// The app's effect reads this so it does not write the signal again while
    /// the minimum visible time is still holding the splash up.
    pub fn library_landed(&self) -> bool {
        self.library_landed
    }

    /// Note that the library's first paint landed.
    ///
    /// A fast scan does not hide the splash before [`SPLASH_MIN_DURATION`] has
    /// elapsed; it dismisses the moment both conditions hold.
    pub fn note_library_ready(&mut self) {
        self.library_landed = true;
        self.settle();
    }

    /// Note that [`SPLASH_MIN_DURATION`] has elapsed.
    ///
    /// If the library landed while the splash was still in its minimum, this is
    /// the event that lets it dismiss. A slow scan keeps the splash until it
    /// lands or [`SPLASH_DURATION`] dismisses it.
    pub fn note_min_elapsed(&mut self) {
        self.min_elapsed = true;
        self.settle();
    }

    /// Dismiss the splash for good.
    ///
    /// Called when the cap [`SPLASH_DURATION`] elapses or when a run decides to
    /// skip it. Idempotent: dismissing an already-dismissed splash is a no-op,
    /// so the triggers cannot fight.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
    }

    fn settle(&mut self) {
        if self.library_landed && self.min_elapsed {
            self.dismiss();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_run_shows_the_splash() {
        let splash = Splash::new(false, false);
        assert!(splash.visible());
        assert!(!splash.suppressed());
    }

    #[test]
    fn safe_mode_suppresses_the_splash() {
        let splash = Splash::new(true, false);
        assert!(
            !splash.visible(),
            "safe mode is the escape hatch; no splash"
        );
        assert!(splash.suppressed());
    }

    #[test]
    fn reduced_animations_suppresses_the_splash() {
        let splash = Splash::new(false, true);
        assert!(!splash.visible());
        assert!(splash.suppressed());
    }

    #[test]
    fn dismissing_the_splash_hides_it() {
        let mut splash = Splash::new(false, false);
        splash.dismiss();
        assert!(!splash.visible());
    }

    #[test]
    fn a_dismissed_splash_stays_dismissed() {
        // The library and the timer can both fire; the second is a no-op.
        let mut splash = Splash::new(false, false);
        splash.dismiss();
        splash.dismiss();
        assert!(
            !splash.visible(),
            "the splash is a startup event, not a screen"
        );
    }

    #[test]
    fn a_suppressed_splash_is_never_visible_even_when_dismissed() {
        let mut splash = Splash::new(true, true);
        assert!(!splash.visible());
        splash.dismiss();
        assert!(!splash.visible());
    }

    #[test]
    fn a_fast_library_landing_waits_for_the_minimum() {
        // The complaint that started this: the splash was gone before anyone
        // saw it because a fast scan landed in a few milliseconds.
        let mut splash = Splash::new(false, false);
        splash.note_library_ready();
        assert!(
            splash.visible(),
            "a fast scan must not flash the splash away"
        );
        assert!(splash.library_landed());
        splash.note_min_elapsed();
        assert!(
            !splash.visible(),
            "once the minimum has elapsed the splash gets out of the way"
        );
    }

    #[test]
    fn a_landing_after_the_minimum_dismisses_immediately() {
        let mut splash = Splash::new(false, false);
        splash.note_min_elapsed();
        assert!(splash.visible(), "the scan is still running");
        splash.note_library_ready();
        assert!(!splash.visible());
    }

    #[test]
    fn a_slow_scan_is_capped_by_the_budget() {
        let mut splash = Splash::new(false, false);
        splash.note_min_elapsed();
        assert!(splash.visible(), "a slow scan keeps the greeting up");
        splash.dismiss();
        assert!(!splash.visible());
    }

    #[test]
    fn the_greeting_is_seen_but_never_outstays_three_seconds() {
        assert!(
            SPLASH_MIN_DURATION >= Duration::from_millis(1200),
            "long enough to actually see the mascot: {SPLASH_MIN_DURATION:?}"
        );
        assert!(
            SPLASH_DURATION > SPLASH_MIN_DURATION,
            "the cap must leave room for the minimum: {SPLASH_DURATION:?}"
        );
        assert!(
            SPLASH_DURATION <= Duration::from_secs(3),
            "never block the library for long: {SPLASH_DURATION:?}"
        );
    }

    #[test]
    fn the_progress_knob_sits_on_the_fill_end() {
        assert_eq!(track_fill_width(), 128);
        assert_eq!(knob_left(), 112);
        assert_eq!(TRACK_FILL_PERCENT, 40);
        assert_eq!(BADGE_SIZE % 4, 0);
        assert_eq!(BADGE_RING, 4);
    }
}
