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
//! - **At most about a second, dismissed on its own.** [`SPLASH_DURATION`] caps
//!   it; the app dismisses it when the library lands *or* the cap elapses,
//!   whichever comes first. Either way the user never has to press anything.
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

use std::time::Duration;

/// How long the splash may stay on screen before it dismisses itself.
///
/// "At most about a second": under a second so a slow scan never makes the
/// greeting the thing the user is waiting on.
pub const SPLASH_DURATION: Duration = Duration::from_millis(900);

/// The startup splash's on/off state.
///
/// A tiny state machine: it starts visible (unless suppressed), and any one of
/// its events dismisses it for good. It never comes back — a splash is a startup
/// event, not a screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splash {
    /// The run asked for no motion (`--safe-mode` or `reduce_animations`), so
    /// the splash is not drawn at all.
    suppressed: bool,
    /// It has been dismissed (the library loaded, the cap elapsed, or the run
    /// chose to skip it).
    dismissed: bool,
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
        }
    }

    /// Whether the splash should be drawn right now.
    pub fn visible(&self) -> bool {
        !self.suppressed && !self.dismissed
    }

    /// Whether this run suppresses the splash (it will never be visible).
    ///
    /// The app reads this to skip arming its dismissal timer and to say so once
    /// in the log.
    pub fn suppressed(&self) -> bool {
        self.suppressed
    }

    /// Dismiss the splash for good.
    ///
    /// Called when the library's first paint lands, when [`SPLASH_DURATION`]
    /// elapses, or when a run decides to skip it. Idempotent: dismissing an
    /// already-dismissed splash is a no-op, so the two triggers cannot fight.
    pub fn dismiss(&mut self) {
        self.dismissed = true;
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
    fn the_budget_is_at_most_about_a_second() {
        assert!(
            SPLASH_DURATION <= Duration::from_secs(1),
            "the splash must never outstay ~1 s: {SPLASH_DURATION:?}"
        );
        assert!(!SPLASH_DURATION.is_zero(), "it still has to be seen");
    }
}
