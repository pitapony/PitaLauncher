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
//! file only draws them and routes clicks. The panel wears the Graphics board's
//! inline-styled card and pill system, so it matches the section cards it sits
//! beside.

use dioxus::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use pitagames_core::i18n::t;
use pitagames_core::profile::Upscaler;
use pitagames_mods::CapturedEnv;
use pitagames_platform::compat::{CompatEntry, HelixsrMode};
use pitagames_platform::gpu::GpuProfile;
use pitagames_platform::helixsr::HelixsrPin;
use pitagames_platform::helixsr_install::InstallForm;
use pitagames_platform::helixsr_uninstall::{self, Strategy};

use crate::graphics;
use crate::helixsr_install as runner;
use crate::library::GameEntry;
use crate::terminal::{self, Terminal, TerminalChannel, TerminalInputs, TerminalStatus};

// The install panel sits in the Graphics screen's left column, so it wears the
// same card system as the section cards: surface #1e1e28, hairline border,
// radius 16, cream selected pills and outlined secondary actions.
const CARD_STYLE: &str = "display:flex;flex-direction:column;gap:12px;padding:16px 24px;border-radius:16px;border:1px solid var(--border);background:var(--card);box-sizing:border-box;min-width:0;";
const HEAD_STYLE: &str = "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;min-width:0;";
const CARD_TITLE_STYLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);";
const CARD_HINT_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);";
const EXPERIMENTAL_BADGE_STYLE: &str = "display:inline-flex;align-items:center;padding:4px 10px;border-radius:999px;border:1px solid var(--accent);background:transparent;color:var(--accent);font-family:var(--font-body);font-size:var(--text-micro);font-weight:600;line-height:1.4;";
const HINT_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.5;color:var(--text-muted);";
const CHIP_ROW_STYLE: &str = "display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;";
const ROW_LABEL_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text-muted);";
const ACTION_ROW_STYLE: &str =
    "display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;";
const PRIMARY_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:10px 16px;border-radius:999px;border:1px solid var(--accent-strong);background:var(--accent);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";
const SECONDARY_BUTTON_STYLE: &str = "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:10px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);";
const MUTED_NOTE_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-micro);font-weight:500;line-height:1.4;color:var(--text-muted);";
const STATUS_STYLE: &str = "padding:8px 12px;border-radius:8px;border:1px solid var(--border);background:var(--raised);color:var(--text-secondary);font-family:var(--font-body);font-size:var(--text-caption);line-height:1.5;overflow-wrap:anywhere;";
const SHEET_BACKDROP_STYLE: &str = "position:fixed;inset:0;z-index:30;display:flex;align-items:center;justify-content:center;background:rgba(8,8,12,0.72);";
const SHEET_STYLE: &str = "width:680px;max-width:92vw;display:flex;flex-direction:column;gap:12px;padding:18px 24px;border-radius:16px;border:1px solid var(--border);background:var(--card);box-shadow:0 24px 60px rgba(0,0,0,0.5);box-sizing:border-box;";
const SHEET_HEAD_STYLE: &str = "display:flex;align-items:center;gap:10px;flex-wrap:wrap;";
const SHEET_TITLE_STYLE: &str = "font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);";
const SHEET_STATUS_STYLE: &str = "display:inline-flex;align-items:center;padding:4px 10px;border-radius:999px;border:1px solid var(--border);background:var(--raised);color:var(--text);font-family:var(--font-body);font-size:var(--text-micro);font-weight:600;line-height:1.4;";
const SHEET_LOG_STYLE: &str = "height:240px;overflow-y:auto;display:flex;flex-direction:column-reverse;gap:3px;padding:12px 16px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text-secondary);font-family:monospace;font-size:var(--text-micro);line-height:1.5;user-select:text;box-sizing:border-box;";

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
        let package_dir = runner::default_package_path(&install_pin);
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
        let package_dir = runner::default_package_path(&uninstall_pin);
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
            style: "{CARD_STYLE}",

            div {
                style: "{HEAD_STYLE}",
                h3 {
                    style: "{CARD_TITLE_STYLE}",
                    {t("helixsr.title")}
                }
                span {
                    style: "{CARD_HINT_STYLE}",
                    "{pin_line}"
                }
                span {
                    style: "{EXPERIMENTAL_BADGE_STYLE}",
                    {t("helixsr.not_tested")}
                }
            }

            span {
                style: "{HINT_STYLE}",
                {t("helixsr.hint")}
            }

            div {
                style: "{CHIP_ROW_STYLE}",
                span {
                    style: "{ROW_LABEL_STYLE}",
                    {t("helixsr.mode")}
                }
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
                style: "{HINT_STYLE}",
                {t("helixsr.mode_hint")}
            }

            div {
                style: "{ACTION_ROW_STYLE}",
                button {
                    onclick: install,
                    style: "{PRIMARY_BUTTON_STYLE}",
                    {t("helixsr.install")}
                }
                span {
                    style: "{MUTED_NOTE_STYLE}",
                    {t("helixsr.install_hint")}
                }
            }

            div {
                style: "{ACTION_ROW_STYLE}",
                button {
                    onclick: uninstall,
                    style: "{SECONDARY_BUTTON_STYLE}",
                    {t("helixsr.uninstall")}
                }
                span {
                    style: "{MUTED_NOTE_STYLE}",
                    {t("helixsr.uninstall_hint")}
                }
            }

            if !status_text.is_empty() {
                div {
                    style: "{STATUS_STYLE}",
                    "{status_text}"
                }
            }

            if let Some(sheet) = sheet {
                div {
                    style: "{SHEET_BACKDROP_STYLE}",

                    div {
                        style: "{SHEET_STYLE}",

                        div {
                            style: "{SHEET_HEAD_STYLE}",
                            span {
                                style: "{SHEET_TITLE_STYLE}",
                                "{sheet.title()}"
                            }
                            span {
                                style: "{SHEET_STATUS_STYLE}",
                                "{sheet_status(sheet.status())}"
                            }
                            button {
                                onclick: move |_| close_sheet(terminal, inputs),
                                style: "{SECONDARY_BUTTON_STYLE}",
                                "{sheet_close_label}"
                            }
                        }

                        div {
                            style: "{SHEET_LOG_STYLE}",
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
                                style: "{MUTED_NOTE_STYLE}",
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
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:6px 12px;border-radius:999px;border:1px solid var(--sticker);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-caption);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:6px 12px;border-radius:999px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    }
}
