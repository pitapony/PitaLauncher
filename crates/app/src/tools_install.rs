//! The one-click "Install store support" flow, off the render thread.
//!
//! The Stores screen used to answer a missing CLI with a package name and a
//! sentence about the AUR. [ADR-0033] replaces that with one opt-in action: the
//! launcher fetches the pinned store tools it needs from each project's own
//! GitHub release, verifies every byte against the SHA-256 we ship, and lands
//! them in its own `tools/` directory.
//!
//! This module is the framework-free seam between that action and the window —
//! the exact shape [`crate::store_installs`] uses for game installs and the
//! shared terminal uses for sign-in. One worker thread drives
//! [`pitagames_stores::tools::install`] for each pinned tool that is not on disk
//! yet, reporting progress, a per-tool verdict and the run's transcript path;
//! [`ToolsInstall`] is the state the screen renders, and [`InstallChannel`] is
//! the receiver the screen drains in one future.
//!
//! ```text
//!  Install store support ──spawn──► worker thread ──► stores::tools::install
//!                                      │  per pinned tool
//!                          InstallEvent ◄── progress / verdict / finished
//!                                      ▼
//!                                InstallChannel ──► ToolsInstall::apply
//! ```
//!
//! **Nothing here fetches on its own.** [`spawn`] runs only when the user asks;
//! there is no startup check, no schedule and no silent download. A failure is a
//! real state that stays visible and is offered a retry, never hidden behind a
//! half-present tool.
//!
//! [ADR-0033]: docs/adr/0033-store-tools-fetched-on-demand.md

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use futures_channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures_util::StreamExt as _;
use futures_util::lock::Mutex as AsyncMutex;
use pitagames_core::i18n::t;
use pitagames_mods::release::Fetcher;
use pitagames_stores::tools::{self, Registry, ToolReport};

/// Which run the next [`spawn`] starts.
///
/// A run's id rides on every event, so a report from a run the user finished
/// before starting another cannot colour the one they are watching now.
static NEXT_RUN: AtomicU64 = AtomicU64::new(1);

/// The id [`spawn`] will hand to the next run.
pub fn next_run() -> u64 {
    NEXT_RUN.fetch_add(1, Ordering::SeqCst)
}

/// One report from a running store-support worker.
#[derive(Debug, Clone, PartialEq)]
pub enum InstallEvent {
    /// The run began; it will report on every pinned tool, in this order.
    Started { run: u64, tools: Vec<String> },
    /// A tool is being fetched and installed now.
    Installing { run: u64, tool: String },
    /// A tool landed, with its version, path and link.
    Installed { run: u64, report: ToolReport },
    /// A pinned tool was already on disk, so nothing was fetched for it.
    AlreadyInstalled { run: u64, tool: String, tag: String },
    /// A tool failed; the message is display-ready (the fetch or digest error).
    Failed {
        run: u64,
        tool: String,
        message: String,
    },
    /// The run itself could not start (its worker thread failed); the message
    /// is display-ready. A failure, never a silent no-op.
    Errored { run: u64, message: String },
    /// The run is over; `failed` names the tools that did not install and
    /// `log` is the transcript, when one was written.
    Finished {
        run: u64,
        failed: Vec<String>,
        log: Option<PathBuf>,
    },
}

impl InstallEvent {
    /// The run this report belongs to.
    pub const fn run(&self) -> u64 {
        match self {
            Self::Started { run, .. }
            | Self::Installing { run, .. }
            | Self::Installed { run, .. }
            | Self::AlreadyInstalled { run, .. }
            | Self::Failed { run, .. }
            | Self::Errored { run, .. }
            | Self::Finished { run, .. } => *run,
        }
    }
}

/// One tool's final verdict in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolVerdict {
    /// The tool installed; the pinned tag that landed.
    Installed { tool: String, tag: String },
    /// The pinned tool was already on disk, so the run left it alone.
    AlreadyInstalled { tool: String, tag: String },
    /// The tool could not be installed; the reason is display-ready.
    Failed { tool: String, message: String },
}

impl ToolVerdict {
    /// The tool's registry name.
    pub fn tool(&self) -> &str {
        match self {
            Self::Installed { tool, .. }
            | Self::AlreadyInstalled { tool, .. }
            | Self::Failed { tool, .. } => tool,
        }
    }

    /// Whether the tool is present after this run — freshly installed or
    /// already on disk.
    pub const fn installed(&self) -> bool {
        matches!(self, Self::Installed { .. } | Self::AlreadyInstalled { .. })
    }

    /// Whether this run fetched and installed the tool (as opposed to finding
    /// it already present).
    pub const fn newly_installed(&self) -> bool {
        matches!(self, Self::Installed { .. })
    }

    /// The pinned tag, for a tool that is installed.
    pub fn tag(&self) -> Option<&str> {
        match self {
            Self::Installed { tag, .. } | Self::AlreadyInstalled { tag, .. } => Some(tag),
            Self::Failed { .. } => None,
        }
    }

    /// The failure message, when there is one.
    pub fn message(&self) -> Option<&str> {
        match self {
            Self::Failed { message, .. } => Some(message),
            Self::Installed { .. } | Self::AlreadyInstalled { .. } => None,
        }
    }
}

/// Where a run stands, for the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InstallStatus {
    /// The worker is still fetching and installing.
    #[default]
    Running,
    /// Every attempted tool installed.
    Succeeded,
    /// At least one tool did not install; the verdicts carry the reasons.
    Failed,
}

/// The state the Stores screen renders for one install run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolsInstall {
    run: u64,
    /// The tools the run planned, in attempt order (from `Started`).
    planned: Vec<String>,
    /// The tool being fetched and installed now, if any.
    current: Option<String>,
    verdicts: Vec<ToolVerdict>,
    status: InstallStatus,
    log: Option<PathBuf>,
    /// A run-level failure (the worker could not start); display-ready.
    error: Option<String>,
}

impl ToolsInstall {
    /// The state for a run that has just been spawned.
    pub fn new(run: u64) -> Self {
        Self {
            run,
            planned: Vec::new(),
            current: None,
            verdicts: Vec::new(),
            status: InstallStatus::Running,
            log: None,
            error: None,
        }
    }

    /// The every-tool verdict, in attempt order.
    pub fn verdicts(&self) -> &[ToolVerdict] {
        &self.verdicts
    }

    /// The tool being installed now, if any (the progress line).
    pub fn current(&self) -> Option<&str> {
        self.current.as_deref()
    }

    /// The tools the run planned to report on, in order (empty before `Started`).
    pub fn planned(&self) -> &[String] {
        &self.planned
    }

    pub const fn status(&self) -> &InstallStatus {
        &self.status
    }

    /// Whether the worker is still running (the action stays disabled).
    pub const fn running(&self) -> bool {
        matches!(self.status, InstallStatus::Running)
    }

    /// The transcript of the run, once the worker wrote one.
    pub fn log(&self) -> Option<&Path> {
        self.log.as_deref()
    }

    /// A run-level failure that no single tool can carry (the worker could not
    /// start). Distinct from a tool's [`ToolVerdict::Failed`].
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// Fold one worker report in.
    ///
    /// Returns whether this report completed the run with **something newly
    /// installed** — the caller's cue to re-probe the store rows so the ones the
    /// run fixed read `ready` without a restart. A partial success still
    /// re-probes: the tools that landed are usable even when another failed. A
    /// run where every tool was already present does not re-probe, because
    /// nothing changed. A report for another run is ignored, so a finished run
    /// cannot colour a later one.
    pub fn apply(&mut self, event: &InstallEvent) -> bool {
        if event.run() != self.run {
            return false;
        }

        match event {
            InstallEvent::Started { tools, .. } => {
                self.planned = tools.clone();
                false
            }
            InstallEvent::Installing { tool, .. } => {
                self.current = Some(tool.clone());
                false
            }
            InstallEvent::Installed { report, .. } => {
                self.current = None;
                self.verdicts.push(ToolVerdict::Installed {
                    tool: report.tool.clone(),
                    tag: report.tag.clone(),
                });
                false
            }
            InstallEvent::AlreadyInstalled { tool, tag, .. } => {
                self.current = None;
                self.verdicts.push(ToolVerdict::AlreadyInstalled {
                    tool: tool.clone(),
                    tag: tag.clone(),
                });
                false
            }
            InstallEvent::Failed { tool, message, .. } => {
                self.current = None;
                self.verdicts.push(ToolVerdict::Failed {
                    tool: tool.clone(),
                    message: message.clone(),
                });
                false
            }
            InstallEvent::Errored { message, .. } => {
                self.current = None;
                self.error = Some(message.clone());
                self.status = InstallStatus::Failed;
                false
            }
            InstallEvent::Finished { failed, log, .. } => {
                self.current = None;
                self.log = log.clone();
                // A run-level error already failed the run; `Finished` must not
                // wash it back to success.
                self.status = if failed.is_empty() && self.error.is_none() {
                    InstallStatus::Succeeded
                } else {
                    InstallStatus::Failed
                };
                self.verdicts.iter().any(ToolVerdict::newly_installed)
            }
        }
    }
}

/// The window's end of the store-support event channel.
///
/// The same shape as [`crate::store_installs::InstallChannel`] and
/// [`crate::terminal::TerminalChannel`]: one drain future owns the receiver,
/// behind an async mutex because `use_hook` needs a `Clone` value and an
/// `UnboundedReceiver` is not one.
#[derive(Clone)]
pub struct InstallChannel {
    sender: UnboundedSender<InstallEvent>,
    receiver: Rc<AsyncMutex<Option<UnboundedReceiver<InstallEvent>>>>,
}

impl InstallChannel {
    pub fn new() -> Self {
        let (sender, receiver) = unbounded();
        Self {
            sender,
            receiver: Rc::new(AsyncMutex::new(Some(receiver))),
        }
    }

    /// A sender for the starter; [`spawn`] takes one per run.
    pub fn sender(&self) -> UnboundedSender<InstallEvent> {
        self.sender.clone()
    }

    /// Wait for the next worker report; `None` once the channel closes.
    pub async fn next(&self) -> Option<InstallEvent> {
        let mut slot = self.receiver.lock().await;
        let receiver = slot.as_mut()?;
        receiver.next().await
    }
}

impl Default for InstallChannel {
    fn default() -> Self {
        Self::new()
    }
}

/// Fetch, verify and install every pinned tool that is not on disk yet.
///
/// Runs the whole opt-in flow on a `pitagames-store-tools` worker thread: the
/// tools still missing under `dir` are attempted in pin order, each reporting a
/// progress event and then a verdict, and the run always ends with a `Finished`
/// event so the screen cannot stick on `installing…`. The fetcher is the
/// production HTTP client in the app; tests inject a fixture.
pub fn spawn(
    run: u64,
    dir: PathBuf,
    registry: Registry,
    fetcher: Box<dyn Fetcher + Send + Sync>,
    log_dir: Option<PathBuf>,
    events: UnboundedSender<InstallEvent>,
) {
    let reporter = events.clone();
    let spawned = thread::Builder::new()
        .name("pitagames-store-tools".to_string())
        .spawn(move || {
            run_install(
                run,
                &dir,
                &registry,
                fetcher.as_ref(),
                log_dir.as_deref(),
                &events,
            );
        });

    if let Err(error) = spawned {
        // A thread that cannot start is a visible failed run — with the reason
        // and the retry the screen offers — never a silent no-op success
        // (ADR-0033: a failed fetch is shown, not hidden).
        let message = format!("{}: {error}", t("stores.tools_worker_failed"));
        let _ = reporter.unbounded_send(InstallEvent::Errored { run, message });
        let _ = reporter.unbounded_send(InstallEvent::Finished {
            run,
            failed: Vec::new(),
            log: None,
        });
    }
}

/// The worker body, with the fetcher borrowed so it is testable in-process.
fn run_install(
    run: u64,
    dir: &Path,
    registry: &Registry,
    fetcher: &dyn Fetcher,
    log_dir: Option<&Path>,
    events: &UnboundedSender<InstallEvent>,
) {
    // Every pinned tool is reported on, so the verdict list reads "per tool";
    // the ones already on disk are summarised without a fetch.
    let states = tools::status(dir, registry);
    let planned: Vec<String> = states.iter().map(|state| state.tool.clone()).collect();
    let _ = events.unbounded_send(InstallEvent::Started {
        run,
        tools: planned,
    });

    let mut lines: Vec<String> = Vec::new();
    let mut failed: Vec<String> = Vec::new();

    for state in states {
        if state.installed {
            lines.push(format!("already installed {} {}", state.program, state.tag));
            let _ = events.unbounded_send(InstallEvent::AlreadyInstalled {
                run,
                tool: state.tool,
                tag: state.tag,
            });
            continue;
        }

        // A missing state always has a pin in the registry it was built from.
        let Some(pin) = registry.get(&state.tool) else {
            continue;
        };
        let _ = events.unbounded_send(InstallEvent::Installing {
            run,
            tool: state.tool.clone(),
        });
        lines.push(format!("installing {} {}", pin.program, pin.tag));

        match tools::install(pin, dir, fetcher) {
            Ok(report) => {
                lines.push(format!(
                    "installed {} {} -> {}",
                    report.program,
                    report.tag,
                    report.path.display()
                ));
                let _ = events.unbounded_send(InstallEvent::Installed { run, report });
            }
            Err(error) => {
                let message = error.to_string();
                lines.push(format!("failed {}: {message}", state.tool));
                failed.push(state.tool.clone());
                let _ = events.unbounded_send(InstallEvent::Failed {
                    run,
                    tool: state.tool.clone(),
                    message,
                });
            }
        }
    }

    let log = log_dir.and_then(|dir| write_transcript(dir, run, &lines));
    let _ = events.unbounded_send(InstallEvent::Finished { run, failed, log });
}

/// Write the run's transcript beside the other launcher logs.
///
/// A run with nothing to do writes no file and reports no path. A write failure
/// is not fatal: the verdicts are already shown, so the transcript is only a
/// diagnostic extra.
fn write_transcript(dir: &Path, run: u64, lines: &[String]) -> Option<PathBuf> {
    if lines.is_empty() {
        return None;
    }
    std::fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("store-tools-{run}.log"));
    let mut body = lines.join("\n");
    body.push('\n');
    std::fs::write(&path, body).ok().map(|()| path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_channel::mpsc::{TryRecvError, UnboundedReceiver};
    use pitagames_mods::release::{MapFetcher, ReleaseSource, sha256_hex};
    use std::time::{Duration, Instant};

    const RUN: u64 = 7;

    fn installed(tool: &str, tag: &str) -> InstallEvent {
        InstallEvent::Installed {
            run: RUN,
            report: ToolReport {
                tool: tool.to_string(),
                program: tool.to_string(),
                tag: tag.to_string(),
                asset: format!("{tool}_linux_x86_64"),
                sha256: "a".repeat(64),
                path: PathBuf::from(format!("/tools/{tool}/{tag}/{tool}")),
                link: PathBuf::from(format!("/tools/bin/{tool}")),
            },
        }
    }

    #[test]
    fn a_successful_run_reports_each_tool_and_success() {
        let mut state = ToolsInstall::new(RUN);
        assert!(state.running());

        assert!(!state.apply(&InstallEvent::Started {
            run: RUN,
            tools: vec!["legendary".into(), "nile".into()],
        }));
        assert_eq!(state.planned(), ["legendary", "nile"]);

        assert!(!state.apply(&InstallEvent::Installing {
            run: RUN,
            tool: "legendary".into(),
        }));
        assert_eq!(state.current(), Some("legendary"));

        assert!(!state.apply(&installed("legendary", "0.21.1")));
        assert_eq!(
            state.current(),
            None,
            "the progress line clears on a verdict"
        );
        assert!(!state.apply(&installed("nile", "v1.2.0")));

        let reprobe = state.apply(&InstallEvent::Finished {
            run: RUN,
            failed: Vec::new(),
            log: Some(PathBuf::from("/logs/store-tools-7.log")),
        });
        assert!(reprobe, "a run that installed something asks to re-probe");
        assert_eq!(state.status(), &InstallStatus::Succeeded);
        assert!(!state.running());
        assert_eq!(state.verdicts().len(), 2);
        assert!(state.verdicts().iter().all(ToolVerdict::installed));
        assert_eq!(state.log(), Some(Path::new("/logs/store-tools-7.log")));
    }

    #[test]
    fn a_failure_is_kept_per_tool_and_still_reprobes_what_landed() {
        let mut state = ToolsInstall::new(RUN);
        state.apply(&InstallEvent::Started {
            run: RUN,
            tools: vec!["legendary".into(), "nile".into()],
        });
        state.apply(&installed("legendary", "0.21.1"));
        state.apply(&InstallEvent::Failed {
            run: RUN,
            tool: "nile".into(),
            message: "digest mismatch for nile_linux_x86_64".into(),
        });

        let reprobe = state.apply(&InstallEvent::Finished {
            run: RUN,
            failed: vec!["nile".into()],
            log: None,
        });

        assert_eq!(state.status(), &InstallStatus::Failed);
        assert_eq!(state.verdicts()[1].tool(), "nile");
        assert_eq!(
            state.verdicts()[1].message(),
            Some("digest mismatch for nile_linux_x86_64"),
            "the failing tool keeps its reason"
        );
        assert!(
            reprobe,
            "a partial success still re-probes the row it fixed, without a restart"
        );
    }

    #[test]
    fn a_run_with_nothing_to_do_is_a_quiet_success_and_does_not_reprobe() {
        let mut state = ToolsInstall::new(RUN);
        state.apply(&InstallEvent::Started {
            run: RUN,
            tools: Vec::new(),
        });
        let reprobe = state.apply(&InstallEvent::Finished {
            run: RUN,
            failed: Vec::new(),
            log: None,
        });

        assert!(!reprobe, "nothing was installed, so nothing to re-probe");
        assert_eq!(state.status(), &InstallStatus::Succeeded);
        assert!(state.verdicts().is_empty());
        assert!(state.log().is_none());
    }

    #[test]
    fn an_already_installed_tool_still_gets_a_verdict() {
        let mut state = ToolsInstall::new(RUN);
        state.apply(&InstallEvent::Started {
            run: RUN,
            tools: vec!["legendary".into()],
        });
        state.apply(&InstallEvent::AlreadyInstalled {
            run: RUN,
            tool: "legendary".into(),
            tag: "0.21.1".into(),
        });

        let reprobe = state.apply(&InstallEvent::Finished {
            run: RUN,
            failed: Vec::new(),
            log: None,
        });

        assert_eq!(state.status(), &InstallStatus::Succeeded);
        assert!(state.verdicts()[0].installed(), "it is present");
        assert!(
            !state.verdicts()[0].newly_installed(),
            "but this run fetched nothing"
        );
        assert_eq!(state.verdicts()[0].tag(), Some("0.21.1"));
        assert!(!reprobe, "nothing changed, so no re-probe");
    }

    #[test]
    fn a_worker_that_cannot_start_is_a_visible_failure() {
        let mut state = ToolsInstall::new(RUN);
        state.apply(&InstallEvent::Errored {
            run: RUN,
            message: "the worker could not start: resource unavailable".into(),
        });
        let reprobe = state.apply(&InstallEvent::Finished {
            run: RUN,
            failed: Vec::new(),
            log: None,
        });

        assert_eq!(
            state.status(),
            &InstallStatus::Failed,
            "a start failure is a failure, not a no-op success"
        );
        assert_eq!(
            state.error(),
            Some("the worker could not start: resource unavailable")
        );
        assert!(!state.running());
        assert!(!reprobe);
    }

    #[test]
    fn a_late_report_from_another_run_is_ignored() {
        let mut state = ToolsInstall::new(RUN);
        assert!(!state.apply(&InstallEvent::Installing {
            run: 99,
            tool: "legendary".into(),
        }));
        assert!(!state.apply(&InstallEvent::Finished {
            run: 99,
            failed: vec!["nile".into()],
            log: None,
        }));

        assert_eq!(state.current(), None, "another run's progress is not ours");
        assert!(
            state.running(),
            "another run's verdict must not finish ours"
        );
        assert!(state.verdicts().is_empty());
    }

    #[test]
    fn the_run_id_rides_on_every_event() {
        assert_eq!(
            InstallEvent::Started {
                run: 3,
                tools: Vec::new()
            }
            .run(),
            3
        );
        assert_eq!(
            InstallEvent::Finished {
                run: 4,
                failed: Vec::new(),
                log: None
            }
            .run(),
            4
        );
    }

    #[tokio::test]
    async fn the_channel_delivers_reports_in_order() {
        let channel = InstallChannel::new();
        let sender = channel.sender();
        sender
            .unbounded_send(InstallEvent::Installing {
                run: RUN,
                tool: "legendary".into(),
            })
            .unwrap();
        sender
            .unbounded_send(InstallEvent::Finished {
                run: RUN,
                failed: Vec::new(),
                log: None,
            })
            .unwrap();

        assert!(matches!(
            channel.next().await,
            Some(InstallEvent::Installing { .. })
        ));
        assert!(matches!(
            channel.next().await,
            Some(InstallEvent::Finished { .. })
        ));
    }

    // -- the worker, end to end with a fixture fetcher ----------------------

    /// A pin for `tool` whose SHA-256 is the one `bytes` hash to, so a fixture
    /// fetch verifies. Distinctive program and asset names.
    fn pin_for(tool: &str, tag: &str, bytes: &[u8]) -> tools::ToolPin {
        tools::ToolPin {
            tool: tool.to_string(),
            program: format!("{tool}-bin"),
            source: ReleaseSource::GitHub,
            project: format!("example/{tool}"),
            tag: tag.to_string(),
            asset: format!("{tool}_linux_x86_64"),
            sha256: sha256_hex(bytes),
        }
    }

    /// A [`MapFetcher`] answering one pin's release JSON and asset bytes.
    fn fetcher_for(pin: &tools::ToolPin, bytes: Vec<u8>) -> MapFetcher {
        let body = serde_json::json!({
            "tag_name": pin.tag,
            "assets": [{
                "name": pin.asset,
                "browser_download_url": format!("https://dl.test/{}", pin.asset),
            }],
        })
        .to_string();
        MapFetcher::new()
            .with(pin.source.release_url(&pin.project, &pin.tag), body)
            .with(format!("https://dl.test/{}", pin.asset), bytes)
    }

    /// Drive a started run to its verdict, folding every report into a state.
    fn drive(run: u64, receiver: &mut UnboundedReceiver<InstallEvent>) -> ToolsInstall {
        let mut state = ToolsInstall::new(run);
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "the run never finished");
            match receiver.try_recv() {
                Ok(event) => {
                    let finished = matches!(event, InstallEvent::Finished { .. });
                    state.apply(&event);
                    if finished {
                        return state;
                    }
                }
                Err(TryRecvError::Empty) => thread::sleep(Duration::from_millis(5)),
                Err(TryRecvError::Closed) => panic!("the channel closed before the verdict"),
            }
        }
    }

    #[test]
    fn the_worker_installs_every_missing_tool_and_writes_a_transcript() {
        let dir = tempfile::tempdir().unwrap();
        let logs = tempfile::tempdir().unwrap();
        let legendary = b"#!/bin/sh\necho legendary\n".to_vec();
        let nile = b"#!/bin/sh\necho nile\n".to_vec();
        let legendary_pin = pin_for("legendary", "0.21.1", &legendary);
        let nile_pin = pin_for("nile", "v1.2.0", &nile);

        let fetcher = fetcher_for(&legendary_pin, legendary.clone()).with(
            nile_pin
                .source
                .release_url(&nile_pin.project, &nile_pin.tag),
            serde_json::json!({
                "tag_name": nile_pin.tag,
                "assets": [{
                    "name": nile_pin.asset,
                    "browser_download_url": format!("https://dl.test/{}", nile_pin.asset),
                }],
            })
            .to_string(),
        );
        let fetcher = fetcher.with(format!("https://dl.test/{}", nile_pin.asset), nile.clone());

        let registry = Registry {
            tools: vec![legendary_pin.clone(), nile_pin.clone()],
        };
        let run = next_run();
        let (events, mut receiver) = unbounded();
        spawn(
            run,
            dir.path().to_path_buf(),
            registry,
            Box::new(fetcher),
            Some(logs.path().to_path_buf()),
            events,
        );
        let state = drive(run, &mut receiver);

        assert_eq!(state.status(), &InstallStatus::Succeeded);
        assert_eq!(state.verdicts().len(), 2);
        for (pin, bytes) in [(&legendary_pin, &legendary), (&nile_pin, &nile)] {
            let versioned = dir.path().join(&pin.tool).join(&pin.tag).join(&pin.program);
            assert_eq!(std::fs::read(&versioned).unwrap(), *bytes);
        }

        let log = state.log().expect("a transcript path");
        assert_eq!(log, logs.path().join(format!("store-tools-{run}.log")));
        let text = std::fs::read_to_string(log).unwrap();
        assert!(text.contains("installing legendary-bin 0.21.1"), "{text}");
        assert!(text.contains("installed nile-bin v1.2.0"), "{text}");
    }

    /// Write the pinned version's binary for `tool` under `dir`, executable.
    fn install_script(dir: &Path, tool: &str, tag: &str) {
        use std::os::unix::fs::PermissionsExt;

        let versioned = dir.join(tool).join(tag);
        std::fs::create_dir_all(&versioned).unwrap();
        let path = versioned.join(format!("{tool}-bin"));
        std::fs::write(&path, "#!/bin/sh\n").unwrap();
        let mut permissions = std::fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&path, permissions).unwrap();
    }

    #[test]
    fn the_worker_reports_a_line_for_every_pinned_tool() {
        let dir = tempfile::tempdir().unwrap();
        let legendary = b"#!/bin/sh\necho legendary\n".to_vec();
        let nile = b"#!/bin/sh\necho nile\n".to_vec();
        let legendary_pin = pin_for("legendary", "0.21.1", &legendary);
        let nile_pin = pin_for("nile", "v1.2.0", &nile);

        // The pinned legendary is already on disk, so only nile is fetched.
        install_script(dir.path(), "legendary", "0.21.1");

        // A fetcher with no entry for legendary's release: if the run consulted
        // it for an already-present tool, this test would fail.
        let fetcher = fetcher_for(&nile_pin, nile.clone());

        let registry = Registry {
            tools: vec![legendary_pin.clone(), nile_pin.clone()],
        };
        let run = next_run();
        let (events, mut receiver) = unbounded();
        spawn(
            run,
            dir.path().to_path_buf(),
            registry,
            Box::new(fetcher),
            None,
            events,
        );
        let state = drive(run, &mut receiver);

        assert_eq!(state.status(), &InstallStatus::Succeeded);
        assert_eq!(state.verdicts().len(), 2, "a verdict per pinned tool");
        assert_eq!(state.verdicts()[0].tool(), "legendary");
        assert!(
            !state.verdicts()[0].newly_installed(),
            "legendary was already present and left alone"
        );
        assert!(state.verdicts()[1].newly_installed(), "nile was fetched");
    }

    #[test]
    fn a_failed_fetch_leaves_nothing_and_reports_the_failing_tool() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"#!/bin/sh\n".to_vec();
        let mut pin = pin_for("nile", "v1.2.0", &bytes);
        pin.sha256 = "0".repeat(64);
        let fetcher = fetcher_for(&pin, bytes);

        let registry = Registry {
            tools: vec![pin.clone()],
        };
        let run = next_run();
        let (events, mut receiver) = unbounded();
        spawn(
            run,
            dir.path().to_path_buf(),
            registry,
            Box::new(fetcher),
            None,
            events,
        );
        let state = drive(run, &mut receiver);

        assert_eq!(state.status(), &InstallStatus::Failed);
        assert_eq!(state.verdicts()[0].tool(), "nile");
        assert!(
            state.verdicts()[0]
                .message()
                .unwrap()
                .contains("digest mismatch"),
            "{:?}",
            state.verdicts()[0]
        );
        assert!(
            !dir.path().join("nile").exists(),
            "a refused fetch leaves no tool behind"
        );
        assert!(state.log().is_none(), "a no-log run reports no path");
    }
}
