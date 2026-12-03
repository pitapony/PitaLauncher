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
//! upstream's `install.sh` run. Both phases stream on the one terminal.
//!
//! The phase machine, the fetch → verify → unpack step and the terminal bridge
//! are the shared [`crate::mod_install`] driver; this module is only the data
//! that driver runs — the unpacked-package marker, DLSSNR's catalog keys, and how
//! upstream's `install.sh` is composed and driven. The installer's own prompt
//! policy is never re-implemented here: the relay already answers an ENTER
//! courtesy and surfaces every real question.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use futures_channel::mpsc::UnboundedSender;
use pitagames_core::i18n::t;
use pitagames_mods::release::{FetchedRelease, Fetcher};
use pitagames_net::HttpFetcher;
use pitagames_platform::nr::BackendPin;
use pitagames_platform::nr_install::{self, InstallForm};
use pitagames_platform::nr_uninstall::RemovePlan;
use pitagames_stores::mod_install::InstallRun;

use crate::mod_install::{self, InstallState, ModInstall, Started};
use crate::terminal::{TerminalEvent, TerminalOutcome, TerminalStep};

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

/// DLSSNR's contribution to the shared driver.
///
/// The plan (which program, which argv, which cwd) is composed here from the
/// pre-flight form and the game executable, and driven as a streaming
/// [`InstallRun`]: the shared driver pulls its steps back through the terminal,
/// so the person answers the installer's own prompts.
struct NrInstall {
    form: InstallForm,
    exe: PathBuf,
}

impl NrInstall {
    /// Compose the installer plan (the package is on disk now), start it, and
    /// keep it for the run phase.
    fn start_installer(&self, state: &InstallState) -> Result<(), String> {
        let plan = nr_install::plan(&self.form, state.package_dir(), &self.exe)
            .map_err(|error| error.to_string())?;
        let options = mod_install::install_options(plan.cwd.clone(), BTreeMap::new());
        let run = InstallRun::start(&plan.program, &plan.args, &options)
            .map_err(|error| error.to_string())?;
        state.set_run(Arc::new(run));
        Ok(())
    }
}

impl ModInstall for NrInstall {
    fn ready_marker(&self) -> &'static str {
        nr_install::INSTALLER_SCRIPT
    }

    fn acquire(&self, state: &InstallState) -> Result<FetchedRelease, String> {
        state.acquire()
    }

    fn prepare_cached(&self, state: &InstallState) -> Result<(), String> {
        self.start_installer(state)
    }

    fn prepare_after_acquire(&self, state: &InstallState) -> Result<(), String> {
        self.start_installer(state)
    }

    fn acquire_failed(&self, message: String) -> Result<Option<TerminalStep>, String> {
        Err(message)
    }

    fn downloading_line(&self, state: &InstallState) -> String {
        t("nr.downloading").replace("{asset}", state.asset())
    }

    fn cached_line(&self, state: &InstallState) -> String {
        t("nr.cached").replace("{path}", &state.package_dir().display().to_string())
    }

    fn downloaded_line(&self, _state: &InstallState, report: &FetchedRelease) -> String {
        t("nr.downloaded")
            .replace("{sha256}", &report.sha256)
            .replace("{files}", &report.files.len().to_string())
    }

    fn install_step(&self, state: &InstallState) -> Result<Option<TerminalStep>, String> {
        let Some(run) = state.shared_run() else {
            state.set_phase(mod_install::Phase::Done);
            return Ok(None);
        };
        run.next()
            .map(|step| step.map(mod_install::terminal_step))
            .map_err(|error| error.to_string())
    }

    fn verdict(&self, state: &InstallState) -> Result<TerminalOutcome, String> {
        let cancelled = state.is_cancelled();
        let Some(run) = state.shared_run() else {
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
        state.store_captured(outcome.captured.clone());
        Ok(TerminalOutcome {
            succeeded: outcome.success && !cancelled,
            cancelled: outcome.cancelled || cancelled,
            message: outcome.failure_message(),
            log: outcome.transcript,
        })
    }
}

/// Start a DLSSNR fetch-and-install on the shared terminal.
///
/// The pinned package is fetched, SHA-256-verified and unpacked into its cache
/// directory through the production HTTP client ([`pitagames_net::HttpFetcher`]);
/// then upstream's `install.sh` runs — all on the one sheet.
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
    mod_install::spawn_mod(
        run,
        "pitagames-nr-install",
        request.pin.pinned(),
        request.package_dir,
        fetcher,
        NrInstall {
            form: request.form,
            exe: request.exe,
        },
        events,
    )
}

/// Start upstream's `remove` route on the shared terminal, reporting to `events`.
///
/// The uninstall runs on the same PTY relay and sheet as the install: it can ask
/// for an answer and it can be cancelled, exactly like `bash install.sh … remove`
/// would in a shell.
pub fn spawn_remove(run: u64, plan: RemovePlan, events: UnboundedSender<TerminalEvent>) -> Started {
    mod_install::spawn_command(
        run,
        "pitagames-nr-uninstall",
        plan.program,
        plan.args,
        mod_install::install_options(plan.cwd, BTreeMap::new()),
        true,
        events,
    )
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
    use crate::terminal::{self, Terminal, TerminalStatus};
    use futures_channel::mpsc::{TryRecvError, UnboundedReceiver};
    use pitagames_core::profile::{ModelSource, NrBackend};
    use pitagames_mods::release::{MapFetcher, ReleaseSource, sha256_hex};
    use pitagames_platform::compat::Version;
    use pitagames_testkit::zip_bytes;
    use std::fs;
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

    /// A DLSSNR package fixture: an `install.sh` zip, its pin, the game exe and
    /// a [`MapFetcher`] that serves the release API and the asset — no network.
    fn package_fixture(dir: &Path) -> (InstallRequest, MapFetcher) {
        let archive = zip_bytes(&[("install.sh", INSTALL_SCRIPT.as_bytes())]);
        let digest = sha256_hex(&archive);
        let asset = "DLSSNR-AMD-Vulkan-Linux-9.9.9-x86_64.zip";
        let pin = BackendPin {
            backend: NrBackend::Rdna4Upstream,
            source: ReleaseSource::GitHub,
            project: "mochizuki0323/DLSSNR-AMD".to_string(),
            tag: "v9.9.9".to_string(),
            version: Version::parse("9.9.9").unwrap(),
            asset: asset.to_string(),
            sha256: digest.parse().unwrap(),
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
