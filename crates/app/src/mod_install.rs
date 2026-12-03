//! The one shared mod-install driver.
//!
//! DLSSNR and HelixSR install the same way: fetch a pinned package through the
//! production HTTP client, SHA-256-verify and unpack it into a per-release cache
//! directory, then run upstream's own unmodified installer on the shared
//! terminal ([`crate::terminal`]). The *phase machine* that stages that —
//! `Start → Download → Installing → Done`, the cache hit that skips the
//! download, the failed-fetch path that surfaces the fetcher's own message, and
//! the cancel that stops a run whose sheet was closed — is identical across both
//! mods, so it lives here once.
//!
//! A mod contributes only what differs: which file marks the package unpacked,
//! what extra preparation the unpacked package needs, the catalog keys its lines
//! use, how upstream's installer is driven (DLSSNR streams the [`InstallRun`]'s
//! steps back through the terminal; HelixSR runs its whole flow, which emits its
//! own lines and derives the launcher's ledger), and how the finished run is
//! judged. That difference is the [`ModInstall`] trait; [`ModDriver`] is the
//! [`TerminalDriver`] that wraps one mod's behaviour around the shared state.
//!
//! Behaviour is deliberately identical to the two drivers this replaces: the
//! fetch is a blocking whole-body read on the reader thread, a fetch failure is
//! an ordinary failed run carrying the fetcher's own message rather than a
//! panic, and a cancelled run never reports itself as a success.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_channel::mpsc::UnboundedSender;
use pitagames_core::paths;
use pitagames_mods::CapturedEnv;
use pitagames_mods::release::{FetchedRelease, Fetcher, PinnedRelease};
use pitagames_stores::cli::CliOptions;
use pitagames_stores::mod_install::{InstallRun, InstallStep};

use crate::terminal::{
    self, TerminalDriver, TerminalEvent, TerminalInputs, TerminalOutcome, TerminalStep,
};

/// Everything a started install hands back to the screen.
pub struct Started {
    /// The window's handle on the run's input, for the Send/Cancel buttons.
    pub inputs: TerminalInputs,
    /// The allowlisted env captured from the installer's printed lines, filled
    /// in when the run finishes.
    pub captured: Arc<Mutex<Option<CapturedEnv>>>,
}

/// Classify one installer step for the shared terminal.
///
/// An ENTER courtesy the relay already answered is an ordinary
/// [`TerminalStep::Line`] here: nothing has to be typed now.
pub(crate) fn terminal_step(step: InstallStep) -> TerminalStep {
    match step {
        InstallStep::Line(text) | InstallStep::Continued(text) => TerminalStep::Line(text),
        InstallStep::Prompt { text, hint } => TerminalStep::Prompt { text, hint },
    }
}

/// How far a fetch-and-install run has got.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Nothing reported yet.
    Start,
    /// The download has been announced; the next step fetches it.
    Download,
    /// The package is on disk; upstream's installer runs.
    Installing,
    /// The run is over.
    Done,
}

/// The state every mod-install run shares: the pin to fetch, where it unpacks,
/// the phase it is in, the running installer, the cancel flag and the captured
/// env slot.
///
/// Interior-mutable because the terminal's reader thread drives the phase
/// machine while its input thread answers and cancels the same run.
pub(crate) struct InstallState {
    pin: PinnedRelease,
    package_dir: PathBuf,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    phase: Mutex<Phase>,
    run: Mutex<Option<Arc<InstallRun>>>,
    cancelled: AtomicBool,
    captured: Arc<Mutex<Option<CapturedEnv>>>,
}

impl InstallState {
    fn new(
        pin: PinnedRelease,
        package_dir: PathBuf,
        fetcher: Box<dyn Fetcher + Send + Sync>,
        captured: Arc<Mutex<Option<CapturedEnv>>>,
    ) -> Self {
        Self {
            pin,
            package_dir,
            fetcher,
            phase: Mutex::new(Phase::Start),
            run: Mutex::new(None),
            cancelled: AtomicBool::new(false),
            captured,
        }
    }

    /// Where the package unpacks: the per-release cache directory.
    pub(crate) fn package_dir(&self) -> &Path {
        &self.package_dir
    }

    /// The pinned asset's file name, for the "downloading" line.
    pub(crate) fn asset(&self) -> &str {
        &self.pin.asset
    }

    pub(crate) fn phase(&self) -> Phase {
        match self.phase.lock() {
            Ok(phase) => *phase,
            // A poisoned lock means a thread panicked holding it; the run is
            // already failing, so stop rather than panic again.
            Err(_) => Phase::Done,
        }
    }

    pub(crate) fn set_phase(&self, phase: Phase) {
        if let Ok(mut slot) = self.phase.lock() {
            *slot = phase;
        }
    }

    /// The installer, once the package is on disk.
    pub(crate) fn shared_run(&self) -> Option<Arc<InstallRun>> {
        match self.run.lock() {
            Ok(slot) => slot.clone(),
            Err(_) => None,
        }
    }

    /// Keep the running installer for the run phase.
    pub(crate) fn set_run(&self, run: Arc<InstallRun>) {
        if let Ok(mut slot) = self.run.lock() {
            *slot = Some(run);
        }
    }

    /// Whether the person stopped the run.
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Stop the run: flag it and, if the installer has started, stop it too.
    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(run) = self.shared_run() {
            run.cancel();
        }
    }

    /// Record the env captured from the installer's printed lines.
    pub(crate) fn store_captured(&self, captured: CapturedEnv) {
        if let Ok(mut slot) = self.captured.lock() {
            *slot = Some(captured);
        }
    }

    /// Fetch, SHA-256-verify and unpack the pinned package into the cache dir.
    pub(crate) fn acquire(&self) -> Result<FetchedRelease, String> {
        self.pin
            .fetch_and_unpack(self.fetcher.as_ref(), &self.package_dir)
            .map_err(|error| error.to_string())
    }
}

/// What one mod contributes to the shared driver.
///
/// Everything the phase machine needs that is *not* common: the unpacked-package
/// marker, the extra preparation the package needs, the catalog keys its lines
/// use, how upstream's installer is driven, and how the finished run is judged.
pub(crate) trait ModInstall: Send + Sync + 'static {
    /// The file whose presence in the package directory marks it as unpacked, so
    /// a retry or an earlier run is reused rather than downloaded again.
    fn ready_marker(&self) -> &'static str;

    /// Fetch, SHA-256-verify and unpack the pinned package (plus any
    /// post-processing the unpacked tree needs).
    fn acquire(&self, state: &InstallState) -> Result<FetchedRelease, String>;

    /// A cache hit: prepare the unpacked package before the run (chmod a bare
    /// setup script, or start the installer).
    fn prepare_cached(&self, state: &InstallState) -> Result<(), String>;

    /// A successful download: prepare the package before the installer streams.
    fn prepare_after_acquire(&self, state: &InstallState) -> Result<(), String>;

    /// A failed download: report it. `Err` fails the run now (the message is the
    /// terminal's); `Ok(None)` defers the message to
    /// [`verdict`](Self::verdict).
    fn acquire_failed(&self, message: String) -> Result<Option<TerminalStep>, String>;

    /// The "downloading …" line.
    fn downloading_line(&self, state: &InstallState) -> String;

    /// The "cached at …" line.
    fn cached_line(&self, state: &InstallState) -> String;

    /// The "verified … unpacked … files" line.
    fn downloaded_line(&self, state: &InstallState, report: &FetchedRelease) -> String;

    /// The installing phase's next step; `None` ends the stream.
    fn install_step(&self, state: &InstallState) -> Result<Option<TerminalStep>, String>;

    /// The run's verdict, once the stream ended or a fetch failed.
    fn verdict(&self, state: &InstallState) -> Result<TerminalOutcome, String>;
}

/// The shared phase machine: download the pinned package (unless it is already
/// cached), then run upstream's installer — both on the one terminal — wrapping
/// one mod's [`ModInstall`].
struct ModDriver<M: ModInstall> {
    state: InstallState,
    part: M,
}

impl<M: ModInstall> TerminalDriver for ModDriver<M> {
    fn next_step(&self) -> Result<Option<TerminalStep>, String> {
        match self.state.phase() {
            Phase::Start => {
                // A package already on disk (a retry, or an earlier run) is
                // reused rather than downloaded again.
                if self
                    .state
                    .package_dir()
                    .join(self.part.ready_marker())
                    .is_file()
                {
                    self.part.prepare_cached(&self.state)?;
                    self.state.set_phase(Phase::Installing);
                    return Ok(Some(TerminalStep::Line(self.part.cached_line(&self.state))));
                }
                self.state.set_phase(Phase::Download);
                Ok(Some(TerminalStep::Line(
                    self.part.downloading_line(&self.state),
                )))
            }
            Phase::Download => {
                let report = match self.part.acquire(&self.state) {
                    Ok(report) => report,
                    // The fetcher's own message, surfaced — never a panic.
                    Err(message) => {
                        self.state.set_phase(Phase::Done);
                        return self.part.acquire_failed(message);
                    }
                };
                if self.state.is_cancelled() {
                    self.state.set_phase(Phase::Done);
                    return Ok(None);
                }
                self.part.prepare_after_acquire(&self.state)?;
                self.state.set_phase(Phase::Installing);
                Ok(Some(TerminalStep::Line(
                    self.part.downloaded_line(&self.state, &report),
                )))
            }
            Phase::Installing => self.part.install_step(&self.state),
            Phase::Done => Ok(None),
        }
    }

    fn answer(&self, line: &str) -> Result<(), String> {
        match self.state.shared_run() {
            Some(run) => run.answer(line).map_err(|error| error.to_string()),
            // Nothing has asked a question yet (the download is still running).
            None => Ok(()),
        }
    }

    fn cancel(&self) {
        self.state.cancel();
    }

    fn finish(&self) -> Result<TerminalOutcome, String> {
        self.part.verdict(&self.state)
    }
}

/// Start a mod fetch-and-install on the shared terminal, reporting to `events`.
///
/// The pinned package is fetched, SHA-256-verified and unpacked through the
/// production HTTP client; then upstream's installer runs — all on the one
/// sheet. Everything is spawned **inside the worker thread** (via
/// [`terminal::spawn`]), so a network failure or a missing `bash` is a failed
/// run rather than blocking the click, and a closed sheet stops the installer.
pub(crate) fn spawn_mod<M: ModInstall>(
    run: u64,
    thread_name: &str,
    pin: PinnedRelease,
    package_dir: PathBuf,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    part: M,
    events: UnboundedSender<TerminalEvent>,
) -> Started {
    let captured = Arc::new(Mutex::new(None));
    let driver_captured = Arc::clone(&captured);
    let inputs = terminal::spawn(
        run,
        thread_name.to_string(),
        move || {
            let driver: Box<dyn TerminalDriver> = Box::new(ModDriver {
                state: InstallState::new(pin, package_dir, fetcher, driver_captured),
                part,
            });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// One started program, as the shared terminal's driver.
///
/// Used by the uninstall routes: upstream's own `remove` on the same PTY relay
/// and sheet as the install. The `captured` slot is optional because only the
/// install paths read the installer's printed lines.
pub(crate) struct SingleRunDriver {
    run: InstallRun,
    captured: Option<Arc<Mutex<Option<CapturedEnv>>>>,
}

impl TerminalDriver for SingleRunDriver {
    fn next_step(&self) -> Result<Option<TerminalStep>, String> {
        self.run
            .next()
            .map(|step| step.map(terminal_step))
            .map_err(|error| error.to_string())
    }

    fn answer(&self, line: &str) -> Result<(), String> {
        self.run.answer(line).map_err(|error| error.to_string())
    }

    fn cancel(&self) {
        self.run.cancel();
    }

    fn finish(&self) -> Result<TerminalOutcome, String> {
        let outcome = self.run.finish().map_err(|error| error.to_string())?;
        if let Some(slot) = &self.captured
            && let Ok(mut slot) = slot.lock()
        {
            *slot = Some(outcome.captured.clone());
        }
        Ok(TerminalOutcome {
            succeeded: outcome.success,
            cancelled: outcome.cancelled,
            message: outcome.failure_message(),
            log: outcome.transcript,
        })
    }
}

/// Start one program on the shared terminal with an [`InstallRun`] behind it.
pub(crate) fn spawn_command(
    run: u64,
    thread_name: &str,
    program: String,
    args: Vec<String>,
    options: CliOptions,
    capture: bool,
    events: UnboundedSender<TerminalEvent>,
) -> Started {
    let captured = Arc::new(Mutex::new(None));
    let driver_captured = capture.then(|| Arc::clone(&captured));
    let inputs = terminal::spawn(
        run,
        thread_name.to_string(),
        move || {
            let run =
                InstallRun::start(&program, &args, &options).map_err(|error| error.to_string())?;
            let driver: Box<dyn TerminalDriver> = Box::new(SingleRunDriver {
                run,
                captured: driver_captured,
            });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// The CLI options a mod installer runs under.
///
/// An installer waits for a person (and HelixSR may build for minutes), so only
/// the hard cap applies — an idle timeout would kill a run whose user is reading
/// a prompt — and the transcript lands in the launcher's own log directory.
/// `env` carries any environment override the plan needs (HelixSR's `PATH`, so a
/// bare `helixsr-setup.sh` resolves to the package's own script); DLSSNR passes
/// an empty map.
pub fn install_options(cwd: PathBuf, env: BTreeMap<String, String>) -> CliOptions {
    CliOptions {
        log_dir: paths::logs_dir(),
        env,
        cwd: Some(cwd),
        ..CliOptions::interactive()
    }
}
