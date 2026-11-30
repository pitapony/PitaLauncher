//! The in-app HelixSR install and uninstall, on the shared terminal.
//!
//! The plan (which program, which argv, which working directory), the prompt
//! policy and the ledger derived from upstream's own record come from
//! [`pitagames_platform::helixsr_install`]; the PTY relay that runs it comes
//! from [`pitagames_stores::mod_install`]; the upstream engine `remove` argv
//! comes from [`pitagames_platform::helixsr_uninstall`]. This module is only the
//! adapter between them and the one terminal ([`crate::terminal`]) — exactly as
//! [`crate::nr_install`] is for DLSSNR — so the same sheet streams upstream's
//! setup, auto-answers its routine prompts and its mode prompt, and stops it
//! when it is closed.
//!
//! Three things are structural:
//!
//! - **The package is downloaded here too.** The pinned zip is fetched,
//!   SHA-256-verified and unpacked through the production HTTP client
//!   ([`pitagames_net`]) into its per-release cache directory, and only then does
//!   upstream's `helixsr-setup.sh` run. A fetch failure is an ordinary failed run
//!   carrying the fetcher's own message, never a panic.
//! - **The flow drives [`helixsr_install::install`] through the app's
//!   [`InstallRelay`].** Ticket #53 left the [`Relay`] seam for the app to
//!   adapt: `platform` never sees `stores` (or SQLite). The flow owns the prompt
//!   policy (the mode pick is answered at the installer's own prompt; the
//!   routine prompts get the installer's default), and the relay owns the
//!   process.
//! - **The unpacked package is retained.** Uninstall prefers upstream's engine
//!   `remove`, which lives in the unpacked package; the manifest restore is the
//!   fallback (see [`crate::helixsr_install_view`]).
//!
//! A zip carries no Unix mode and the release unpacker does not restore one, so
//! [`make_setup_executable`] sets the bit on `helixsr-setup.sh` before the plan
//! runs it as a bare program resolved through `PATH`.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use futures_channel::mpsc::UnboundedSender;
use pitagames_core::i18n::t;
use pitagames_core::paths;
use pitagames_mods::CapturedEnv;
use pitagames_mods::release::{FetchedRelease, Fetcher};
use pitagames_net::HttpFetcher;
use pitagames_platform::helixsr::HelixsrPin;
use pitagames_platform::helixsr_install::{
    self, InstallError, InstallForm, Relay, RelayFinished, RelayLine, SETUP_SCRIPT,
};
use pitagames_platform::helixsr_uninstall::RemovePlan;
use pitagames_stores::cli::CliOptions;
use pitagames_stores::mod_install::{InstallRun, InstallStep};

use crate::terminal::{
    self, TerminalDriver, TerminalEvent, TerminalInputs, TerminalOutcome, TerminalStep,
};

/// Everything a started install hands back to the screen.
pub struct Started {
    /// The window's handle on the run's input, for the Cancel button.
    pub inputs: TerminalInputs,
    /// The allowlisted env captured from the installer's printed lines, filled
    /// in when the run finishes.
    pub captured: Arc<Mutex<Option<CapturedEnv>>>,
}

/// Everything a HelixSR fetch-and-install run needs.
pub struct InstallRequest {
    /// The pinned HelixSR release zip to fetch (its SHA-256 is the gate).
    pub pin: HelixsrPin,
    /// Where the package unpacks: the per-release cache directory.
    pub package_dir: PathBuf,
    /// The pre-flight form: the mode, the package and the game directory.
    pub form: InstallForm,
}

/// The app's adapter from `stores::mod_install::InstallRun` to the
/// [`Relay`] the HelixSR flow drives.
///
/// The flow owns the prompt policy; the relay owns the process and `InstallRun`
/// owns the PTY. Every line the installer prints is streamed on the shared
/// terminal as it arrives, so the person watches the run live.
struct InstallRelay {
    run: Arc<InstallRun>,
    events: UnboundedSender<TerminalEvent>,
    run_id: u64,
}

impl Relay for InstallRelay {
    fn next_line(&self) -> Result<Option<RelayLine>, String> {
        let Some(step) = self.run.next().map_err(|error| error.to_string())? else {
            return Ok(None);
        };
        let (text, question) = match step {
            InstallStep::Line(text) | InstallStep::Continued(text) => (text, false),
            InstallStep::Prompt { text, .. } => (text, true),
        };
        let _ = self.events.unbounded_send(TerminalEvent::Line {
            run: self.run_id,
            text: text.clone(),
        });
        Ok(Some(RelayLine { text, question }))
    }

    fn answer(&self, line: &str) -> Result<(), String> {
        self.run.answer(line).map_err(|error| error.to_string())
    }

    fn finish(&self) -> Result<RelayFinished, String> {
        let outcome = self.run.finish().map_err(|error| error.to_string())?;
        Ok(RelayFinished {
            success: outcome.success,
            captured: outcome.captured,
        })
    }
}

/// Classify one installer step for the shared terminal.
///
/// An ENTER courtesy the relay already answered is an ordinary
/// [`TerminalStep::Line`] here: nothing has to be typed now.
fn terminal_step(step: InstallStep) -> TerminalStep {
    match step {
        InstallStep::Line(text) | InstallStep::Continued(text) => TerminalStep::Line(text),
        InstallStep::Prompt { text, hint } => TerminalStep::Prompt { text, hint },
    }
}

/// Upstream's engine `remove`, as the shared terminal's driver.
struct RemoveDriver {
    run: InstallRun,
}

impl TerminalDriver for RemoveDriver {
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
        Ok(TerminalOutcome {
            succeeded: outcome.success,
            cancelled: outcome.cancelled,
            message: outcome.failure_message(),
            log: outcome.transcript,
        })
    }
}

/// How far a fetch-and-install run has got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing reported yet.
    Start,
    /// The download has been announced; the next step fetches it.
    Download,
    /// The package is on disk; upstream's setup runs.
    Installing,
    /// The run is over.
    Done,
}

/// The fetch-and-install driver: download the pinned zip (unless it is already
/// cached), then drive upstream's setup — both on the one terminal.
///
/// The fetch is a blocking whole-body read and the flow drives the installer to
/// the end of its stream, so both run on the reader thread inside
/// [`TerminalDriver::next_step`]; the install streams its own lines directly to
/// the terminal via the [`InstallRelay`], and a failure ends the run with the
/// fetcher's or the flow's own message.
struct InstallDriver {
    pin: HelixsrPin,
    package_dir: PathBuf,
    form: InstallForm,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    /// The inherited `PATH` the plan prepends the package directory to.
    path: String,
    events: UnboundedSender<TerminalEvent>,
    run_id: u64,
    phase: Mutex<Phase>,
    run: Mutex<Option<Arc<InstallRun>>>,
    cancelled: AtomicBool,
    installed: AtomicBool,
    message: Mutex<Option<String>>,
    captured: Arc<Mutex<Option<CapturedEnv>>>,
}

impl InstallDriver {
    fn phase(&self) -> Phase {
        match self.phase.lock() {
            Ok(phase) => *phase,
            // A poisoned lock means a thread panicked holding it; the run is
            // already failing, so stop rather than panic again.
            Err(_) => Phase::Done,
        }
    }

    fn set_phase(&self, phase: Phase) {
        if let Ok(mut slot) = self.phase.lock() {
            *slot = phase;
        }
    }

    fn set_message(&self, message: impl Into<String>) {
        if let Ok(mut slot) = self.message.lock() {
            *slot = Some(message.into());
        }
    }

    fn shared_run(&self) -> Option<Arc<InstallRun>> {
        match self.run.lock() {
            Ok(slot) => slot.clone(),
            Err(_) => None,
        }
    }

    /// Whether the package is already unpacked, so nothing has to be fetched.
    fn package_ready(&self) -> bool {
        self.package_dir.join(SETUP_SCRIPT).is_file()
    }

    /// Fetch, SHA-256-verify and unpack the pinned zip into the cache dir.
    fn acquire(&self) -> Result<FetchedRelease, String> {
        let report = self
            .pin
            .fetch_and_unpack(self.fetcher.as_ref(), &self.package_dir)
            .map_err(|error| error.to_string())?;
        make_setup_executable(&self.package_dir);
        Ok(report)
    }

    /// Run upstream's setup through the HelixSR flow, streaming its lines.
    ///
    /// The flow takes the pre-install tree hash, starts the relay, answers the
    /// installer's prompts (the mode prompt with the pick, the rest with the
    /// installer's default) and — on a clean exit — derives and writes the
    /// launcher manifest from upstream's own record.
    fn run_install(&self) {
        let _ = self.events.unbounded_send(TerminalEvent::Line {
            run: self.run_id,
            text: t("helixsr.installing").replace("{mode}", self.form.mode.label()),
        });

        let plan = match helixsr_install::plan(&self.form) {
            Ok(plan) => plan,
            Err(error) => {
                self.set_message(error.to_string());
                return;
            }
        };
        let options = install_options(plan.cwd.clone(), plan.path_env(&self.path));
        // Bind the argv by value so the `move` closure captures them rather
        // than moving them out of `plan`, which `install` still borrows.
        let program = plan.program.clone();
        let args = plan.args.clone();
        let run_slot = &self.run;
        let events = self.events.clone();
        let run_id = self.run_id;

        let outcome = helixsr_install::install(&plan, move || {
            let run = InstallRun::start(&program, &args, &options)
                .map_err(|error| InstallError::Relay(error.to_string()))?;
            let run = Arc::new(run);
            if let Ok(mut slot) = run_slot.lock() {
                *slot = Some(Arc::clone(&run));
            }
            Ok(InstallRelay {
                run,
                events,
                run_id,
            })
        });

        match outcome {
            Ok(outcome) => {
                if let Ok(mut slot) = self.captured.lock() {
                    *slot = Some(outcome.captured);
                }
                if outcome.installed {
                    self.installed.store(true, Ordering::SeqCst);
                } else if !self.cancelled.load(Ordering::SeqCst) {
                    self.set_message(t("helixsr.not_installed").to_string());
                }
            }
            Err(error) => self.set_message(error.to_string()),
        }
    }
}

impl TerminalDriver for InstallDriver {
    fn next_step(&self) -> Result<Option<TerminalStep>, String> {
        match self.phase() {
            Phase::Start => {
                // A package already on disk (a retry, or an earlier run) is
                // reused rather than downloaded again.
                if self.package_ready() {
                    make_setup_executable(&self.package_dir);
                    self.set_phase(Phase::Installing);
                    return Ok(Some(TerminalStep::Line(
                        t("helixsr.cached")
                            .replace("{path}", &self.package_dir.display().to_string()),
                    )));
                }
                self.set_phase(Phase::Download);
                Ok(Some(TerminalStep::Line(
                    t("helixsr.downloading").replace("{asset}", &self.pin.asset),
                )))
            }
            Phase::Download => {
                let report = match self.acquire() {
                    Ok(report) => report,
                    // The fetcher's own message, surfaced — never a panic.
                    Err(message) => {
                        self.set_message(message);
                        self.set_phase(Phase::Done);
                        return Ok(None);
                    }
                };
                if self.cancelled.load(Ordering::SeqCst) {
                    self.set_phase(Phase::Done);
                    return Ok(None);
                }
                self.set_phase(Phase::Installing);
                Ok(Some(TerminalStep::Line(
                    t("helixsr.downloaded")
                        .replace("{sha256}", &report.sha256)
                        .replace("{files}", &report.files.len().to_string()),
                )))
            }
            Phase::Installing => {
                self.run_install();
                self.set_phase(Phase::Done);
                Ok(None)
            }
            Phase::Done => Ok(None),
        }
    }

    fn answer(&self, line: &str) -> Result<(), String> {
        match self.shared_run() {
            Some(run) => run.answer(line).map_err(|error| error.to_string()),
            // Nothing has asked a question yet (the download is still running).
            None => Ok(()),
        }
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Some(run) = self.shared_run() {
            run.cancel();
        }
    }

    fn finish(&self) -> Result<TerminalOutcome, String> {
        let cancelled = self.cancelled.load(Ordering::SeqCst);
        let installed = self.installed.load(Ordering::SeqCst);
        let message = self.message.lock().ok().and_then(|slot| slot.clone());
        Ok(TerminalOutcome {
            succeeded: installed && !cancelled,
            cancelled,
            message: if installed && !cancelled {
                String::new()
            } else if cancelled {
                t("helixsr.cancelled").to_string()
            } else {
                message.unwrap_or_else(|| t("helixsr.not_installed").to_string())
            },
            log: None,
        })
    }
}

/// The CLI options an install runs under.
///
/// An installer waits for a person and may build for minutes, so only the hard
/// cap applies (an idle timeout would kill a run whose user is reading a
/// prompt). `PATH` is the plan's — the package directory first — so the bare
/// `helixsr-setup.sh` resolves to the package's own script, and the transcript
/// lands in the launcher's own log directory.
pub fn install_options(cwd: PathBuf, path: String) -> CliOptions {
    let mut env = std::collections::BTreeMap::new();
    env.insert("PATH".to_string(), path);
    CliOptions {
        log_dir: paths::logs_dir(),
        env,
        cwd: Some(cwd),
        ..CliOptions::interactive()
    }
}

/// Make the unpacked setup script executable, so the plan can run it by name.
///
/// A zip carries no Unix mode and the release unpacker does not restore one, so
/// upstream's `helixsr-setup.sh` arrives non-executable — and `install` runs it
/// as a bare program resolved through `PATH`, which needs the executable bit.
/// The app owns the unpacked package, so it sets the bit before the run.
fn make_setup_executable(package_dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = package_dir.join(SETUP_SCRIPT);
        if let Ok(metadata) = fs::metadata(&script) {
            let mut permissions = metadata.permissions();
            permissions.set_mode(0o755);
            let _ = fs::set_permissions(&script, permissions);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = package_dir;
    }
}

/// Start a HelixSR fetch-and-install on the shared terminal.
///
/// The pinned zip is fetched, SHA-256-verified and unpacked through the
/// production HTTP client ([`pitagames_net::HttpFetcher`]); then upstream's
/// `helixsr-setup.sh` runs — all on the one sheet, so the person sees the
/// download and the installer together. Everything is spawned **inside the
/// worker thread**, so a network failure or a missing package is a failed run
/// rather than blocking the click, and a closed sheet stops the installer.
pub fn spawn_install(
    run: u64,
    request: InstallRequest,
    events: UnboundedSender<TerminalEvent>,
) -> Started {
    spawn_with(run, request, Box::new(HttpFetcher::new()), events)
}

/// The body of [`spawn_install`], with the fetcher injected.
///
/// The seam the tests use: a fixture
/// [`MapFetcher`](pitagames_mods::release::MapFetcher) drives the whole
/// fetch → verify → unpack → install flow with no network.
fn spawn_with(
    run: u64,
    request: InstallRequest,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    events: UnboundedSender<TerminalEvent>,
) -> Started {
    let captured = Arc::new(Mutex::new(None));
    let driver_captured = Arc::clone(&captured);
    let driver_events = events.clone();
    let path = std::env::var("PATH").unwrap_or_default();
    let inputs = terminal::spawn(
        run,
        "pitagames-helixsr-install".to_string(),
        move || {
            let driver: Box<dyn TerminalDriver> = Box::new(InstallDriver {
                pin: request.pin,
                package_dir: request.package_dir,
                form: request.form,
                fetcher,
                path,
                events: driver_events,
                run_id: run,
                phase: Mutex::new(Phase::Start),
                run: Mutex::new(None),
                cancelled: AtomicBool::new(false),
                installed: AtomicBool::new(false),
                message: Mutex::new(None),
                captured: driver_captured,
            });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// Start upstream's engine `remove` on the shared terminal, reporting to
/// `events`.
///
/// The uninstall runs on the same PTY relay and sheet as the install: it can ask
/// for an answer and it can be cancelled.
pub fn spawn_remove(run: u64, plan: RemovePlan, events: UnboundedSender<TerminalEvent>) -> Started {
    let captured = Arc::new(Mutex::new(None));
    let inputs = terminal::spawn(
        run,
        "pitagames-helixsr-uninstall".to_string(),
        move || {
            let path = std::env::var("PATH").unwrap_or_default();
            let options = install_options(plan.cwd.clone(), path);
            let run = InstallRun::start(&plan.program, &plan.args, &options)
                .map_err(|error| error.to_string())?;
            let driver: Box<dyn TerminalDriver> = Box::new(RemoveDriver { run });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// The default label for an install's terminal sheet.
pub fn title(game: &str) -> String {
    t("helixsr.install_title").replace("{game}", game)
}

/// The default label for an uninstall's terminal sheet.
pub fn uninstall_title(game: &str) -> String {
    t("helixsr.uninstall_title").replace("{game}", game)
}

/// The per-release package directory, retained after an install.
///
/// Upstream's engine `remove` only lives in the unpacked package, so the
/// directory is kept after the install for the uninstall path to use.
pub fn default_package_path(pin: &HelixsrPin) -> PathBuf {
    let root = paths::data_dir().unwrap_or_default().join("mods");
    root.join("helixsr").join(&pin.tag)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Terminal, TerminalStatus};
    use futures_channel::mpsc::{TryRecvError, UnboundedReceiver};
    use pitagames_mods::release::{MapFetcher, ReleaseSource, sha256_hex};
    use pitagames_platform::compat::HelixsrMode;
    use std::io::Write as _;
    use std::thread;
    use std::time::{Duration, Instant};

    /// The fixture `helixsr-setup.sh` upstream's package ships: it asks the mode
    /// prompt, echoes the answer, drops upstream's own record into the game
    /// directory (its `$1`) and prints a launch-option line. POSIX `sh` only.
    fn setup_script(mode: HelixsrMode) -> String {
        let record = match mode {
            HelixsrMode::Scaler => {
                "touch \"$1/helixsr.dll\"\necho 'helixsr.dll' > \"$1/HelixSR-Scaler.files\"\n"
            }
            HelixsrMode::Fsr31Dropin => {
                "touch \"$1/amd_fidelityfx_dx12.dll\"\n\
                 echo '{\"files\": [\"amd_fidelityfx_dx12.dll\"]}' > \"$1/helixsr-install.json\"\n"
            }
        };
        format!(
            "#!/bin/sh\n\
             printf 'Install HelixSR? [s/f/r/n]: '\n\
             read mode\n\
             echo \"chose=$mode\"\n\
             {record}\
             echo 'WINEDLLOVERRIDES=\"dxgi=n,b\" %command%'\n"
        )
    }

    /// A zip holding one file at the archive root.
    fn zip_bytes(name: &str, data: &[u8]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            writer
                .start_file(name, zip::write::SimpleFileOptions::default())
                .unwrap();
            writer.write_all(data).unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    /// A HelixSR package fixture: a `helixsr-setup.sh` zip, its pin, the game
    /// directory and a [`MapFetcher`] that serves the release API and the asset.
    fn package_fixture(dir: &Path, mode: HelixsrMode) -> (InstallRequest, MapFetcher) {
        let archive = zip_bytes("helixsr-setup.sh", setup_script(mode).as_bytes());
        let digest = sha256_hex(&archive);
        let asset = "HelixSR-3.4.1.zip";
        let pin = HelixsrPin {
            source: ReleaseSource::GitHub,
            project: "lonewolf0622/HelixSR".to_string(),
            tag: "v9.9.9".to_string(),
            asset: asset.to_string(),
            sha256: digest,
        };

        let game_dir = dir.join("Game");
        fs::create_dir_all(&game_dir).unwrap();
        fs::write(game_dir.join("game.exe"), b"MZ").unwrap();

        let package_dir = dir.join("pkg");
        let form = InstallForm::new(mode, &package_dir, &game_dir);
        let request = InstallRequest {
            pin: pin.clone(),
            package_dir,
            form,
        };

        let url = "https://dl.test/HelixSR-3.4.1.zip";
        let body = serde_json::json!({
            "tag_name": pin.tag,
            "assets": [{ "name": pin.asset, "browser_download_url": url }],
        })
        .to_string();
        let fetcher = MapFetcher::new()
            .with(pin.source.release_url(&pin.project, &pin.tag), body)
            .with(url, archive);
        (request, fetcher)
    }

    /// Drive a started run to its verdict, keeping the input handle alive.
    fn drive(run: u64, receiver: &mut UnboundedReceiver<TerminalEvent>) -> Terminal {
        let mut terminal = Terminal::new(run, "HelixSR install — Test");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "the run never finished");
            match receiver.try_recv() {
                Ok(event) => {
                    let finished = event.is_finished();
                    terminal.apply(&event);
                    if finished {
                        return terminal;
                    }
                }
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(TryRecvError::Closed) => panic!("closed before the verdict"),
            }
        }
    }

    #[test]
    fn a_pinned_package_is_downloaded_verified_unpacked_and_installed() {
        let dir = tempfile::tempdir().unwrap();
        let (request, fetcher) = package_fixture(dir.path(), HelixsrMode::Scaler);
        let package_dir = request.package_dir.clone();
        let game_dir = request.form.game_dir.clone();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let started = spawn_with(run, request, Box::new(fetcher), events);
        let terminal = drive(run, &mut receiver);

        assert_eq!(terminal.status(), &TerminalStatus::Succeeded);
        let lines = terminal.lines().join("\n");
        assert!(
            lines.contains("Downloading"),
            "the download streamed: {lines}"
        );
        assert!(
            lines.contains("Verified"),
            "the verify/unpack streamed: {lines}"
        );
        // The mode prompt was answered with the Scaler pick.
        assert!(
            lines.contains("chose=s"),
            "the mode answer reached it: {lines}"
        );
        // Upstream ran in the package dir and left its record in the game dir.
        assert!(game_dir.join("helixsr.dll").is_file());
        assert!(game_dir.join("HelixSR-Scaler.files").is_file());
        // The derived launcher manifest is installed and restorable.
        assert!(pitagames_mods::ModManifest::is_installed(&game_dir));
        // The package landed only because the digest matched the pin, and the
        // bare setup script was made runnable.
        assert!(package_dir.join(SETUP_SCRIPT).is_file());
        // The installer's printed %command% line fed mods::capture.
        let captured = started
            .captured
            .lock()
            .unwrap()
            .clone()
            .expect("the capture was recorded");
        assert_eq!(
            captured.env.get("WINEDLLOVERRIDES").map(String::as_str),
            Some("dxgi=n,b")
        );
    }

    #[test]
    fn the_drop_in_mode_is_answered_at_the_installers_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let (request, fetcher) = package_fixture(dir.path(), HelixsrMode::Fsr31Dropin);
        let game_dir = request.form.game_dir.clone();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let _started = spawn_with(run, request, Box::new(fetcher), events);
        let terminal = drive(run, &mut receiver);

        assert_eq!(terminal.status(), &TerminalStatus::Succeeded);
        let lines = terminal.lines().join("\n");
        assert!(lines.contains("chose=f"), "the drop-in pick: {lines}");
        // The drop-in's JSON record drew the derived manifest.
        assert!(game_dir.join("helixsr-install.json").is_file());
        assert!(pitagames_mods::ModManifest::is_installed(&game_dir));
    }

    #[test]
    fn a_cached_package_is_reused_without_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let (request, _real) = package_fixture(dir.path(), HelixsrMode::Scaler);
        fs::create_dir_all(&request.package_dir).unwrap();
        fs::write(
            request.package_dir.join(SETUP_SCRIPT),
            setup_script(HelixsrMode::Scaler),
        )
        .unwrap();
        let game_dir = request.form.game_dir.clone();
        // A fetcher with nothing in it: if it were consulted this would fail.
        let empty = MapFetcher::new();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let _started = spawn_with(run, request, Box::new(empty), events);
        let terminal = drive(run, &mut receiver);

        assert_eq!(terminal.status(), &TerminalStatus::Succeeded);
        assert!(
            terminal.lines().iter().any(|line| line.contains("cached")),
            "the cache hit was reported: {:?}",
            terminal.lines()
        );
        assert!(game_dir.join("helixsr.dll").is_file());
        assert!(pitagames_mods::ModManifest::is_installed(&game_dir));
    }

    #[test]
    fn a_failed_download_reports_the_fetchers_message_and_never_panics() {
        let dir = tempfile::tempdir().unwrap();
        let (request, _real) = package_fixture(dir.path(), HelixsrMode::Scaler);
        // No entry for the release API: the driver must surface MapFetcher's own
        // message rather than crash.
        let empty = MapFetcher::new();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let _started = spawn_with(run, request, Box::new(empty), events);
        let terminal = drive(run, &mut receiver);

        match terminal.status() {
            TerminalStatus::Failed(message) => {
                assert!(
                    message.contains("no fixture for this URL"),
                    "the fetcher's message surfaced: {message}"
                );
            }
            other => panic!("expected a failed run, got {other:?}"),
        }
    }

    #[test]
    fn an_upstream_remove_runs_on_the_shared_terminal() {
        let dir = tempfile::tempdir().unwrap();
        // A fixture package carrying upstream's engine, whose `remove` deletes
        // the game's record. The argv is
        // `<package> remove --folder <game> --yes`, as `remove_plan` composes it.
        let package = dir.path().join("pkg");
        fs::create_dir_all(package.join("setup")).unwrap();
        fs::write(
            package.join("setup/helixsr_install.py"),
            "import os, sys\n\
             folder = sys.argv[sys.argv.index('--folder') + 1]\n\
             os.remove(os.path.join(folder, 'HelixSR-Scaler.files'))\n\
             print('Removed HelixSR from', folder)\n",
        )
        .unwrap();
        let game = dir.path().join("Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("HelixSR-Scaler.files"), b"dxgi.dll\n").unwrap();

        let plan = pitagames_platform::helixsr_uninstall::remove_plan(&package, &game).unwrap();
        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let _started = spawn_remove(run, plan, events);

        let mut terminal = Terminal::new(run, "HelixSR uninstall — Test");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "the remove never finished");
            match receiver.try_recv() {
                Ok(event) => {
                    let finished = event.is_finished();
                    terminal.apply(&event);
                    if finished {
                        break;
                    }
                }
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(TryRecvError::Closed) => panic!("closed before the verdict"),
            }
        }

        assert_eq!(terminal.status(), &TerminalStatus::Succeeded);
        assert!(
            !game.join("HelixSR-Scaler.files").exists(),
            "upstream's own engine deleted by its record"
        );
        assert!(
            terminal
                .lines()
                .iter()
                .any(|line| line.contains("Removed HelixSR")),
            "the engine's own line streamed through: {:?}",
            terminal.lines()
        );
    }

    #[test]
    fn the_titles_route_through_the_catalog() {
        assert!(title("Cyberpunk 2077").contains("Cyberpunk 2077"));
        assert!(uninstall_title("Cyberpunk 2077").contains("Cyberpunk 2077"));
    }
}
