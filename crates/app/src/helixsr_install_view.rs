//! The in-app HelixSR install panel on the Graphics screen.
//!
//! It is the pre-flight form #55 asks for: the mode — **HelixSR Scaler** or the
//! **FSR 3.1 drop-in** — is chosen with the game's curated preference preselected,
//! and **Install** runs upstream's `helixsr-setup.sh` on the shared terminal
//! ([`crate::terminal`]) through [`crate::helixsr_install`]. The installer's
//! routine prompts are answered for the person and its mode prompt is answered
//! with the pick, so the flow never stalls; **Uninstall** prefers upstream's
//! engine `remove` and falls back to the launcher's manifest.
//!
//! All the rules live in [`pitagames_platform::helixsr_install`] (the form, the
//! prompt policy, the derived ledger) and
//! [`pitagames_platform::helixsr_uninstall`] (the strategy and the restore); this
//! file only draws them and routes clicks.

use dioxus::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pitagames_core::i18n::t;
use pitagames_core::profile::Upscaler;
use pitagames_mods::CapturedEnv;
use pitagames_platform::compat::{CompatEntry, HelixsrMode};
use pitagames_platform::gpu::GpuProfile;
use pitagames_platform::helixsr::HelixsrPin;
use pitagames_platform::helixsr_install::{self, InstallForm, MODE_HINT};
use pitagames_platform::helixsr_uninstall::{self, Strategy};

use crate::graphics;
use crate::helixsr_install as runner;
use crate::library::GameEntry;
use crate::terminal::{self, Terminal, TerminalChannel, TerminalInputs, TerminalStatus};

#[derive(Props, Clone, PartialEq)]
pub struct HelixsrInstallProps {
    /// The game the installer targets.
    pub entry: GameEntry,
    /// The resolved pinned HelixSR release.
    pub pin: HelixsrPin,
    /// The modes the game curates, in [`HelixsrMode::ALL`] order.
    pub modes: Vec<HelixsrMode>,
    /// The mode preselected: the game's `helixsr.preferred`, else `Scaler`.
    pub default_mode: HelixsrMode,
    /// The game's curated entry, for the mode's upscaler.
    pub compat: Option<CompatEntry>,
    /// The detected card, for the mode's upscaler.
    pub gpu: GpuProfile,
    /// Called when the installer finishes: the upscaler to write into the
    /// game's profile. The Graphics screen folds it into its draft; nothing is
    /// persisted until the user applies.
    pub on_installed: EventHandler<Upscaler>,
}

/// The HelixSR install panel.
#[allow(non_snake_case)]
pub fn HelixsrInstallPanel(props: HelixsrInstallProps) -> Element {
    let entry = props.entry.clone();
    let pin = props.pin.clone();
    let on_installed = props.on_installed;
    let compat = props.compat.clone();
    let gpu = props.gpu.clone();

    let mut mode = use_signal(|| props.default_mode);
    let mut status = use_signal(String::new);

    let mut terminal = use_signal(|| None::<Terminal>);
    let mut inputs = use_signal(|| None::<TerminalInputs>);
    // The allowlisted env the installer printed, filled when the run ends.
    let mut captured = use_signal(|| None::<Arc<Mutex<Option<CapturedEnv>>>>);
    let channel = use_hook(TerminalChannel::new);
    let events = use_signal(|| Some(channel.sender()));

    // The terminal drain: fold every report into the sheet, clear the input
    // handle when the run ends, and hand the finished mode's upscaler back to
    // the Graphics screen on success.
    let drain = channel.clone();
    let drain_compat = compat.clone();
    let drain_gpu = gpu.clone();
    use_future(move || {
        let drain = drain.clone();
        let compat = drain_compat.clone();
        let gpu = drain_gpu.clone();
        async move {
            while let Some(event) = drain.next().await {
                let finished = event.is_finished();
                let succeeded = {
                    let mut guard = terminal.write();
                    guard.as_mut().is_some_and(|sheet| sheet.apply(&event))
                };
                if succeeded {
                    let captured_env = captured
                        .read()
                        .as_ref()
                        .and_then(|slot| slot.lock().ok().and_then(|guard| guard.clone()))
                        .unwrap_or_default();
                    if captured_env.is_empty() {
                        status.set(t("helixsr.finished").to_string());
                    } else {
                        let names = captured_env
                            .env
                            .keys()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ");
                        status.set(t("helixsr.finished_captured").replace("{names}", &names));
                    }
                    // The chosen mode's upscaler; the screen folds it into the
                    // draft, and nothing is written until the user applies.
                    let upscaler = graphics::helixsr_upscaler(*mode.read(), compat.as_ref(), &gpu);
                    on_installed.call(upscaler);
                }
                if finished {
                    inputs.set(None);
                }
            }
        }
    });

    // -- actions -----------------------------------------------------------

    let install_entry = entry.clone();
    let install_pin = pin.clone();
    let install = move |_| {
        let Some(game_dir) = game_dir(&install_entry) else {
            status.set(t("helixsr.no_game_dir").to_string());
            return;
        };
        let package_dir = default_package_path(&install_pin);
        let form = InstallForm::new(*mode.read(), &package_dir, &game_dir);
        let request = runner::InstallRequest {
            pin: install_pin.clone(),
            package_dir,
            form,
        };
        let Some(sender) = (*events.read()).clone() else {
            return;
        };
        let label = runner::title(install_entry.title());
        let run = terminal::next_run();
        let started = runner::spawn_install(run, request, sender);
        captured.set(Some(Arc::clone(&started.captured)));
        inputs.set(Some(started.inputs));
        terminal.set(Some(Terminal::new(run, label)));
        status.set(String::new());
    };

    // Uninstall prefers upstream's own engine `remove` (it knows files our
    // manifest cannot and only lives in the retained package); when that is not
    // on disk, the launcher's manifest restores the tree.
    let uninstall_entry = entry.clone();
    let uninstall_pin = pin.clone();
    let uninstall = move |_| {
        let Some(game_dir) = game_dir(&uninstall_entry) else {
            status.set(t("helixsr.no_game_dir").to_string());
            return;
        };
        let package_dir = default_package_path(&uninstall_pin);
        match helixsr_uninstall::strategy(&package_dir, &game_dir) {
            Strategy::UpstreamRemove => {
                match helixsr_uninstall::remove_plan(&package_dir, &game_dir) {
                    Ok(plan) => {
                        let Some(sender) = (*events.read()).clone() else {
                            return;
                        };
                        let label = runner::uninstall_title(uninstall_entry.title());
                        let run = terminal::next_run();
                        let started = runner::spawn_remove(run, plan, sender);
                        inputs.set(Some(started.inputs));
                        terminal.set(Some(Terminal::new(run, label)));
                        status.set(String::new());
                    }
                    Err(error) => status.set(error.to_string()),
                }
            }
            Strategy::Manifest => {
                let mut status = status;
                spawn(async move {
                    match helixsr_uninstall::restore_manifest(&game_dir) {
                        Ok(report) => status.set(report.summary()),
                        Err(error) => status.set(error.to_string()),
                    }
                });
            }
            Strategy::Nothing => status.set(t("helixsr.nothing_to_uninstall").to_string()),
        }
    };

    // -- render ------------------------------------------------------------

    let current_mode = *mode.read();
    let status_text = status.read().clone();
    let sheet = terminal.read().clone();
    let sheet_close_label = sheet.as_ref().map_or("", |sheet| {
        if sheet.running() {
            t("action.cancel")
        } else {
            t("action.close")
        }
    });
    let modes = props.modes.clone();
    let pin_line = t("helixsr.pinned")
        .replace("{tag}", &pin.tag)
        .replace("{asset}", &pin.asset);

    rsx! {
        div {
            style: "display:flex;flex-direction:column;gap:10px;padding:14px 16px;border-radius:12px;background:#1a1e28;border:1px solid #2c3444;",

            div {
                style: "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;",
                h3 {
                    style: "margin:0;font-size:var(--text-heading);font-weight:600;color:#ffffff;",
                    {t("helixsr.title")}
                }
                span {
                    style: "font-size:var(--text-micro);color:var(--text-muted);",
                    "{pin_line}"
                }
                span {
                    style: "padding:2px 8px;border-radius:999px;font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;background:#3a2a1e;color:#e0c090;",
                    {t("helixsr.not_tested")}
                }
            }

            span {
                style: "font-size:var(--text-caption);color:var(--text-secondary);line-height:1.5;",
                {t("helixsr.hint")}
            }

            div {
                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                span { style: "font-size:var(--text-caption);color:var(--text-muted);", {t("helixsr.mode")} }
                for option in modes {
                    button {
                        key: "mode-{option.as_str()}",
                        onclick: move |_| mode.set(option),
                        style: "{chip_style(current_mode == option)}",
                        "{option.label()}"
                    }
                }
            }

            span {
                style: "font-size:var(--text-caption);color:var(--text-muted);line-height:1.5;",
                "{MODE_HINT}"
            }

            div {
                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                button {
                    onclick: install,
                    style: "{button_style(true)}",
                    {t("helixsr.install")}
                }
                span {
                    style: "font-size:var(--text-micro);color:var(--text-muted);",
                    {t("helixsr.install_hint")}
                }
            }

            div {
                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                button {
                    onclick: uninstall,
                    style: "{button_style(true)}",
                    {t("helixsr.uninstall")}
                }
                span {
                    style: "font-size:var(--text-micro);color:var(--text-muted);",
                    {t("helixsr.uninstall_hint")}
                }
            }

            if !status_text.is_empty() {
                div {
                    style: "padding:8px 12px;border-radius:8px;background:#1e2430;color:#9ab0d8;font-size:var(--text-micro);overflow-wrap:anywhere;",
                    "{status_text}"
                }
            }

            if let Some(sheet) = sheet {
                div {
                    style: "position:fixed;inset:0;z-index:30;display:flex;align-items:center;justify-content:center;background:rgba(8,8,12,0.72);",

                    div {
                        style: "width:680px;max-width:92vw;display:flex;flex-direction:column;gap:12px;padding:18px 20px;border-radius:14px;background:#16161e;border:1px solid #2c2c38;box-shadow:0 24px 60px rgba(0,0,0,0.5);",

                        div {
                            style: "display:flex;align-items:center;gap:10px;",
                            span {
                                style: "font-size:var(--text-heading);font-weight:600;color:#ffffff;",
                                "{sheet.title()}"
                            }
                            span {
                                style: "padding:2px 8px;border-radius:999px;font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;background:#2c3a56;color:var(--text);",
                                "{sheet_status(sheet.status())}"
                            }
                            button {
                                onclick: move |_| close_sheet(terminal, inputs),
                                style: "{button_style(true)}",
                                "{sheet_close_label}"
                            }
                        }

                        div {
                            style: "height:240px;overflow-y:auto;display:flex;flex-direction:column-reverse;gap:3px;padding:10px 12px;border-radius:8px;background:#0d0d13;border:1px solid #26262f;font-family:monospace;font-size:var(--text-micro);line-height:1.5;color:var(--text-secondary);user-select:text;",
                            for (index, line) in sheet.lines().iter().rev().enumerate() {
                                div {
                                    key: "{index}",
                                    style: "white-space:pre-wrap;overflow-wrap:anywhere;",
                                    "{line}"
                                }
                            }
                        }

                        if let Some(log) = sheet.log() {
                            span {
                                style: "font-size:var(--text-micro);color:var(--text-muted);overflow-wrap:anywhere;",
                                {t("helixsr.transcript").replace("{path}", &log.display().to_string())}
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Cancel a running install, or close a finished sheet.
fn close_sheet(mut terminal: Signal<Option<Terminal>>, mut inputs: Signal<Option<TerminalInputs>>) {
    let running = terminal
        .read()
        .as_ref()
        .is_some_and(|sheet| sheet.running());
    if running {
        if let Some(handle) = inputs.read().as_ref() {
            handle.cancel();
        }
    } else {
        inputs.set(None);
        terminal.set(None);
    }
}

/// The directory the installer writes into: the game executable's directory,
/// falling back to the install root.
fn game_dir(entry: &GameEntry) -> Option<PathBuf> {
    entry
        .game
        .exe
        .as_deref()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .or_else(|| entry.game.install_dir.clone())
}

/// The per-release package directory, retained after an install so upstream's
/// engine `remove` can still run.
fn default_package_path(pin: &HelixsrPin) -> PathBuf {
    runner::default_package_path(pin)
}

fn sheet_status(status: &TerminalStatus) -> &'static str {
    match status {
        TerminalStatus::Running => t("helixsr.status_running"),
        TerminalStatus::Succeeded => t("helixsr.status_installed"),
        TerminalStatus::Failed(_) => t("helixsr.status_failed"),
        TerminalStatus::Cancelled => t("helixsr.status_cancelled"),
    }
}

fn chip_style(selected: bool) -> &'static str {
    if selected {
        "padding:4px 10px;border-radius:7px;border:1px solid #3f5c8c;background:#243044;color:#ffffff;font-size:var(--text-micro);cursor:pointer;min-height:var(--hit-min);"
    } else {
        "padding:4px 10px;border-radius:7px;border:1px solid #2c2c38;background:#1e1e28;color:var(--text-secondary);font-size:var(--text-micro);cursor:pointer;min-height:var(--hit-min);"
    }
}

fn button_style(enabled: bool) -> &'static str {
    if enabled {
        "padding:6px 12px;border-radius:8px;border:1px solid #3a3a4c;background:#2e3a56;color:#ffffff;font-size:var(--text-micro);cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    } else {
        "padding:6px 12px;border-radius:8px;border:1px solid #26262f;background:#1a1a22;color:var(--text-disabled);font-size:var(--text-micro);cursor:default;"
    }
}
