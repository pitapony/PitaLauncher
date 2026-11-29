//! The in-app DLSSNR install, on the shared terminal.
//!
//! The plan (which program, which argv, which working directory) comes from
//! [`pitagames_platform::nr_install`]; the PTY relay that runs it and captures
//! its printed `%command%` lines comes from
//! [`pitagames_stores::mod_install`]. This module is only the adapter between
//! them and the one terminal ([`crate::terminal`]), exactly as [`crate::auth`]
//! is for store sign-in — so the same sheet streams the installer, takes the one
//! line it asks for, and stops it when it is closed.
//!
//! The **package itself is downloaded here too**: the pinned release is fetched,
//! SHA-256-verified and unpacked through the production HTTP client
//! ([`pitagames_net`]) into its per-release cache directory, and only then does
//! upstream's `install.sh` run. Both phases stream on the one terminal, so the
//! person never has to fetch an archive by hand — and a fetch failure is an
//! ordinary failed run carrying the fetcher's own message, never a panic.
//!
//! The installer's own prompt policy is never re-implemented here: the relay
//! already answers an ENTER courtesy and surfaces every real question.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use std::path::PathBuf;

use futures_channel::mpsc::UnboundedSender;
use pitagames_core::i18n::t;
use pitagames_core::paths;
use pitagames_mods::CapturedEnv;
use pitagames_mods::release::{FetchedRelease, Fetcher};
use pitagames_net::HttpFetcher;
use pitagames_platform::nr::BackendPin;
use pitagames_platform::nr_install::{self, InstallForm};
use pitagames_platform::nr_uninstall::RemovePlan;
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
fn terminal_step(step: InstallStep) -> TerminalStep {
    match step {
        InstallStep::Line(text) | InstallStep::Continued(text) => TerminalStep::Line(text),
        InstallStep::Prompt { text, hint } => TerminalStep::Prompt { text, hint },
    }
}

/// The installer, as the shared terminal's driver.
///
/// Used by the uninstall route; the install route uses [`PackageInstallDriver`]
/// so the package can be downloaded first.
struct InstallDriver {
    run: InstallRun,
    captured: Arc<Mutex<Option<CapturedEnv>>>,
}

impl TerminalDriver for InstallDriver {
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
        self.run
            .finish()
            .map(|outcome| {
                if let Ok(mut slot) = self.captured.lock() {
                    *slot = Some(outcome.captured.clone());
                }
                TerminalOutcome {
                    succeeded: outcome.success,
                    cancelled: outcome.cancelled,
                    message: outcome.failure_message(),
                    log: outcome.transcript,
                }
            })
            .map_err(|error| error.to_string())
    }
}

/// Everything a fetch-and-install run needs.
pub struct InstallRequest {
    /// The pinned DLSSNR package to fetch (its SHA-256 is the gate).
    pub pin: BackendPin,
    /// Where the package unpacks: the per-release cache directory.
    pub package_dir: PathBuf,
    /// The pre-flight form (route, network, processing, model, scale).
    pub form: InstallForm,
    /// The game executable the installer targets (its directory is the cwd).
    pub exe: PathBuf,
}

/// How far a fetch-and-install run has got.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Nothing reported yet.
    Start,
    /// The download has been announced; the next step fetches it.
    Download,
    /// The package is on disk; the installer is running.
    Installing,
    /// The run is over.
    Done,
}

/// The fetch-and-install driver: download the pinned package (unless it is
/// already cached), then run upstream's installer — both on the one terminal.
///
/// The fetch is a blocking whole-body read (the trait is sync), so it runs on
/// the reader thread inside [`TerminalDriver::next_step`]: the person sees a
/// "Downloading …" line, then a verified/unpacked line, then the installer's own
/// stream. A fetch failure ends the run with the fetcher's own message and the
/// stage before it is never reported as done.
struct PackageInstallDriver {
    pin: BackendPin,
    package_dir: PathBuf,
    form: InstallForm,
    exe: PathBuf,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    phase: Mutex<Phase>,
    run: Mutex<Option<Arc<InstallRun>>>,
    cancelled: AtomicBool,
    captured: Arc<Mutex<Option<CapturedEnv>>>,
}

impl PackageInstallDriver {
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

    /// The installer, once the package is on disk.
    fn shared_run(&self) -> Option<Arc<InstallRun>> {
        match self.run.lock() {
            Ok(slot) => slot.clone(),
            Err(_) => None,
        }
    }

    /// Whether the package is already unpacked, so nothing has to be fetched.
    fn package_ready(&self) -> bool {
        self.package_dir
            .join(nr_install::INSTALLER_SCRIPT)
            .is_file()
    }

    /// Fetch, SHA-256-verify and unpack the pinned package into the cache dir.
    fn acquire(&self) -> Result<FetchedRelease, String> {
        self.pin
            .fetch_and_unpack(self.fetcher.as_ref(), &self.package_dir)
            .map_err(|error| error.to_string())
    }

    /// Compose the installer plan (the package is on disk now), start it, and
    /// keep it for the run phase.
    fn start_installer(&self) -> Result<(), String> {
        let plan = nr_install::plan(&self.form, &self.package_dir, &self.exe)
            .map_err(|error| error.to_string())?;
        let options = install_options(plan.cwd.clone());
        let run = InstallRun::start(&plan.program, &plan.args, &options)
            .map_err(|error| error.to_string())?;
        if let Ok(mut slot) = self.run.lock() {
            *slot = Some(Arc::new(run));
        }
        Ok(())
    }
}

impl TerminalDriver for PackageInstallDriver {
    fn next_step(&self) -> Result<Option<TerminalStep>, String> {
        match self.phase() {
            Phase::Start => {
                // A package already on disk (a retry, or an earlier run) is
                // reused rather than downloaded again.
                if self.package_ready() {
                    self.start_installer()?;
                    self.set_phase(Phase::Installing);
                    return Ok(Some(TerminalStep::Line(
                        t("nr.cached").replace("{path}", &self.package_dir.display().to_string()),
                    )));
                }
                self.set_phase(Phase::Download);
                Ok(Some(TerminalStep::Line(
                    t("nr.downloading").replace("{asset}", &self.pin.asset),
                )))
            }
            Phase::Download => {
                let report = match self.acquire() {
                    Ok(report) => report,
                    // The fetcher's own message, surfaced — never a panic.
                    Err(message) => {
                        self.set_phase(Phase::Done);
                        return Err(message);
                    }
                };
                if self.cancelled.load(Ordering::SeqCst) {
                    self.set_phase(Phase::Done);
                    return Ok(None);
                }
                self.start_installer()?;
                self.set_phase(Phase::Installing);
                Ok(Some(TerminalStep::Line(
                    t("nr.downloaded")
                        .replace("{sha256}", &report.sha256)
                        .replace("{files}", &report.files.len().to_string()),
                )))
            }
            Phase::Installing => {
                let Some(run) = self.shared_run() else {
                    self.set_phase(Phase::Done);
                    return Ok(None);
                };
                run.next()
                    .map(|step| step.map(terminal_step))
                    .map_err(|error| error.to_string())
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
        let Some(run) = self.shared_run() else {
            return Ok(TerminalOutcome {
                succeeded: false,
                cancelled,
                message: if cancelled {
                    t("nr.cancelled").to_string()
                } else {
                    t("nr.not_installed").to_string()
                },
                log: None,
            });
        };
        let outcome = run.finish().map_err(|error| error.to_string())?;
        if let Ok(mut slot) = self.captured.lock() {
            *slot = Some(outcome.captured.clone());
        }
        Ok(TerminalOutcome {
            succeeded: outcome.success && !cancelled,
            cancelled: outcome.cancelled || cancelled,
            message: outcome.failure_message(),
            log: outcome.transcript,
        })
    }
}

/// The CLI options an install runs under.
///
/// An installer waits for a person, so only the hard cap applies (an idle
/// timeout would kill a run whose user is reading a prompt), and the transcript
/// lands in the launcher's own log directory.
pub fn install_options(cwd: std::path::PathBuf) -> CliOptions {
    CliOptions {
        log_dir: paths::logs_dir(),
        cwd: Some(cwd),
        ..CliOptions::interactive()
    }
}

/// Start a DLSSNR fetch-and-install on the shared terminal.
///
/// The pinned package is fetched, SHA-256-verified and unpacked into its cache
/// directory through the production HTTP client ([`pitagames_net::HttpFetcher`]);
/// then upstream's `install.sh` runs — all on the one sheet, so the person sees
/// the download and the installer together and answers the installer's own
/// prompts. Everything is spawned **inside the worker thread** (via
/// [`terminal::spawn`]), so a network failure or a missing `bash` is a failed
/// run rather than blocking the click, and a closed sheet stops the installer
/// instead of leaving it waiting for an answer nobody can type.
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
    let inputs = terminal::spawn(
        run,
        "pitagames-nr-install".to_string(),
        move || {
            let driver: Box<dyn TerminalDriver> = Box::new(PackageInstallDriver {
                pin: request.pin,
                package_dir: request.package_dir,
                form: request.form,
                exe: request.exe,
                fetcher,
                phase: Mutex::new(Phase::Start),
                run: Mutex::new(None),
                cancelled: AtomicBool::new(false),
                captured: driver_captured,
            });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// Start upstream's `remove` route on the shared terminal, reporting to `events`.
///
/// The uninstall runs on the same PTY relay and sheet as the install: it can ask
/// for an answer and it can be cancelled, exactly like `bash install.sh … remove`
/// would in a shell.
pub fn spawn_remove(run: u64, plan: RemovePlan, events: UnboundedSender<TerminalEvent>) -> Started {
    spawn_command(
        run,
        "pitagames-nr-uninstall",
        plan.program,
        plan.args,
        plan.cwd,
        events,
    )
}

/// Start one program on the shared terminal with an [`InstallRun`] behind it.
fn spawn_command(
    run: u64,
    thread: &str,
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
    events: UnboundedSender<TerminalEvent>,
) -> Started {
    let captured = Arc::new(Mutex::new(None));
    let driver_captured = Arc::clone(&captured);
    let inputs = terminal::spawn(
        run,
        thread.to_string(),
        move || {
            let options = install_options(cwd);
            let run =
                InstallRun::start(&program, &args, &options).map_err(|error| error.to_string())?;
            let driver: Box<dyn TerminalDriver> = Box::new(InstallDriver {
                run,
                captured: driver_captured,
            });
            Ok(driver)
        },
        events,
    );
    Started { inputs, captured }
}

/// The default label for an install's terminal sheet.
pub fn title(game: &str) -> String {
    format!("DLSSNR install — {game}")
}

/// The default label for an uninstall's terminal sheet.
pub fn uninstall_title(game: &str) -> String {
    format!("DLSSNR uninstall — {game}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{Terminal, TerminalStatus};
    use futures_channel::mpsc::{TryRecvError, UnboundedReceiver};
    use pitagames_core::profile::{ModelSource, NrBackend};
    use pitagames_mods::release::{MapFetcher, ReleaseSource, sha256_hex};
    use pitagames_platform::compat::Version;
    use std::fs;
    use std::io::Write as _;
    use std::path::Path;
    use std::thread;
    use std::time::{Duration, Instant};

    /// The fake `install.sh` the package ships: it prints a launch-option line,
    /// asks one question, and drops a marker in the game directory (its cwd) so
    /// a test can prove it ran. POSIX `sh` only.
    const INSTALL_SCRIPT: &str = "#!/bin/sh\n\
        printf 'Enter the starting network: '\n\
        read network\n\
        echo \"network=$network\"\n\
        echo 'WINEDLLOVERRIDES=\"dxgi=n,b\" %command%'\n\
        touch \"$1/installed-marker\"\n";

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

    /// A DLSSNR package fixture: an `install.sh` zip, its pin, the game exe and
    /// a [`MapFetcher`] that serves the release API and the asset — no network.
    fn package_fixture(dir: &Path) -> (InstallRequest, MapFetcher) {
        let archive = zip_bytes("install.sh", INSTALL_SCRIPT.as_bytes());
        let digest = sha256_hex(&archive);
        let asset = "DLSSNR-AMD-Vulkan-Linux-9.9.9-x86_64.zip";
        let pin = BackendPin {
            backend: NrBackend::Rdna4Upstream,
            source: ReleaseSource::GitHub,
            project: "mochizuki0323/DLSSNR-AMD".to_string(),
            tag: "v9.9.9".to_string(),
            version: Version::parse("9.9.9").unwrap(),
            asset: asset.to_string(),
            sha256: digest,
        };

        let exe = dir.join("Game/Game.exe");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, b"MZ").unwrap();

        let form = InstallForm::new(NrBackend::Rdna4Upstream, 100, ModelSource::CachedInPackage);
        let request = InstallRequest {
            pin: pin.clone(),
            package_dir: dir.join("pkg"),
            form,
            exe,
        };

        let url = "https://dl.test/dlssnr.zip";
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

    /// Drive a started run to its verdict, answering the one prompt it asks.
    fn drive(
        started: &Started,
        run: u64,
        receiver: &mut UnboundedReceiver<TerminalEvent>,
        answer: &str,
    ) -> Terminal {
        let mut terminal = Terminal::new(run, "DLSSNR install — Test");
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "the run never finished");
            match receiver.try_recv() {
                Ok(event) => {
                    let finished = event.is_finished();
                    if let TerminalEvent::Prompt { .. } = &event {
                        assert!(started.inputs.answer(answer));
                    }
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
        let (request, fetcher) = package_fixture(dir.path());
        let package_dir = request.package_dir.clone();
        let exe_dir = request.exe.parent().unwrap().to_path_buf();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let started = spawn_with(run, request, Box::new(fetcher), events);
        let terminal = drive(&started, run, &mut receiver, "cc_small_fp8");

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
        // The installer really ran, in the game directory.
        assert!(exe_dir.join("installed-marker").is_file());
        // The package landed only because the digest matched the pin.
        assert!(package_dir.join("install.sh").is_file());
        let captured = started
            .captured
            .lock()
            .unwrap()
            .clone()
            .expect("the capture was recorded");
        assert_eq!(
            captured.env.get("WINEDLLOVERRIDES").map(String::as_str),
            Some("dxgi=n,b"),
            "the installer's %command% line fed mods::capture"
        );
    }

    #[test]
    fn a_cached_package_is_reused_without_a_download() {
        let dir = tempfile::tempdir().unwrap();
        let (request, _real) = package_fixture(dir.path());
        fs::create_dir_all(&request.package_dir).unwrap();
        fs::write(request.package_dir.join("install.sh"), INSTALL_SCRIPT).unwrap();
        let exe_dir = request.exe.parent().unwrap().to_path_buf();
        // A fetcher with nothing in it: if it were consulted this would fail.
        let empty = MapFetcher::new();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let started = spawn_with(run, request, Box::new(empty), events);
        let terminal = drive(&started, run, &mut receiver, "cc_small_fp8");

        assert_eq!(terminal.status(), &TerminalStatus::Succeeded);
        assert!(
            terminal.lines().iter().any(|line| line.contains("cached")),
            "the cache hit was reported: {:?}",
            terminal.lines()
        );
        assert!(exe_dir.join("installed-marker").is_file());
    }

    #[test]
    fn a_failed_download_reports_the_fetchers_message_and_never_panics() {
        let dir = tempfile::tempdir().unwrap();
        let (request, _real) = package_fixture(dir.path());
        // No entry for the release API: the driver must surface MapFetcher's own
        // message rather than crash.
        let empty = MapFetcher::new();

        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let started = spawn_with(run, request, Box::new(empty), events);
        let terminal = drive(&started, run, &mut receiver, "cc_small_fp8");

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
        // A fake upstream `install.sh` whose `remove` route deletes the ledger
        // `$1` is the game directory, as the real one's argv has it.
        let package = dir.path().join("pkg");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("install.sh"),
            "#!/bin/sh\nrm -f \"$1/dlssnr-amd-install.txt\"\necho \"Uninstalled from $1.\"\n",
        )
        .unwrap();
        let game = dir.path().join("Game");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("dlssnr-amd-install.txt"), b"dxgi.dll\n").unwrap();

        let plan = pitagames_platform::nr_uninstall::remove_plan(&package, &game).unwrap();
        let (events, mut receiver) = futures_channel::mpsc::unbounded();
        let run = terminal::next_run();
        let _started = spawn_remove(run, plan, events);

        let mut terminal = Terminal::new(run, "DLSSNR uninstall — Test");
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
            !game.join("dlssnr-amd-install.txt").exists(),
            "upstream's own remove deleted by its ledger"
        );
        assert!(
            terminal
                .lines()
                .iter()
                .any(|line| line.contains("Uninstalled")),
            "the installer's own line streamed through: {:?}",
            terminal.lines()
        );
    }
}
