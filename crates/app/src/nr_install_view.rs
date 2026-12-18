//! The in-app DLSSNR install panel on the Graphics screen.
//!
//! It is the pre-flight form the plan asks for: the route is shown and fixed to
//! OptiScaler, the network and processing are chosen, and the one file that is
//! not in the package — the NR model — is sourced by scanning the game and its
//! Wine prefix for a verified `nvngx_dlssnr.dll`, falling back to a picked file.
//! **Install** then runs upstream's `install.sh` in the shared terminal
//! ([`crate::terminal`]) through [`crate::nr_install`], so the installer's own
//! prompts are answered by the person, never guessed.
//!
//! All the rules live in [`pitagames_platform::nr_install`] (the form, the scan,
//! the PE version check, the argv) and [`pitagames_stores::mod_install`] (the
//! relay); this file only draws them and routes clicks. The panel wears the
//! Graphics board's inline-styled card and pill system, so it matches the
//! section cards it sits beside.

use dioxus::prelude::*;
use std::sync::{Arc, Mutex};

use pitagames_core::i18n::t;
use pitagames_core::paths;
use pitagames_core::profile::{ModelSource, NeuralRendering, NrModel, NrProcessing};
use pitagames_mods::CapturedEnv;
use pitagames_platform::nr::NrPlan;
use pitagames_platform::nr_install::{self, DO_NOT_SHARE, InstallForm, ModelScan};
use pitagames_platform::nr_uninstall::{self, Strategy};

use crate::library::GameEntry;
use crate::nr_install as runner;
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
const ROUTE_PILL_STYLE: &str = "display:inline-flex;align-items:center;padding:4px 12px;border-radius:999px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;";
const WARNING_TEXT_STYLE: &str = "font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.5;color:var(--warning);";
const INPUT_STYLE: &str = "flex:1;min-width:0;box-sizing:border-box;min-height:var(--hit-min);padding:8px 12px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:monospace;font-size:var(--text-micro);outline:none;";
const WARNING_STRIP_STYLE: &str = "padding:10px 12px;border-radius:8px;border:1px solid var(--warning);background:var(--raised);color:var(--warning);font-family:var(--font-body);font-size:var(--text-caption);font-weight:500;line-height:1.5;box-sizing:border-box;";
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
const SHEET_INPUT_STYLE: &str = "flex:1;min-width:0;box-sizing:border-box;min-height:var(--hit-min);padding:8px 12px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:monospace;font-size:var(--text-caption);outline:none;";

#[derive(Props, Clone, PartialEq)]
pub struct NrInstallProps {
    /// The game the installer targets (its executable directory is the cwd).
    pub entry: GameEntry,
    /// The resolved backend and pinned release, from `platform::nr::plan`.
    pub plan: NrPlan,
    /// Called when the installer finishes successfully: the neural-rendering
    /// value to write into the game's profile, carrying the launch options the
    /// installer printed (`captured_env`). The Graphics screen folds it into its
    /// draft; nothing is persisted until the user applies.
    pub on_installed: EventHandler<NeuralRendering>,
}

/// The NR install panel.
#[allow(non_snake_case)]
pub fn NrInstallPanel(props: NrInstallProps) -> Element {
    let entry = props.entry.clone();
    let plan = props.plan.clone();
    let on_installed = props.on_installed;

    let plan_for_form = plan.clone();
    let mut form = use_signal(move || {
        InstallForm::new(plan_for_form.backend, 100, ModelSource::CachedInPackage)
    });
    let mut scanned = use_signal(|| None::<ModelScan>);
    let mut picked = use_signal(String::new);
    let mut status = use_signal(String::new);

    let mut terminal = use_signal(|| None::<Terminal>);
    let mut inputs = use_signal(|| None::<TerminalInputs>);
    let mut typed = use_signal(String::new);
    // The allowlisted env the installer printed, filled when the run ends. #30
    // is what writes it into the profile; here it is surfaced so the user sees
    // the capture happened without a copy-and-paste step.
    let mut captured = use_signal(|| None::<Arc<Mutex<Option<CapturedEnv>>>>);
    let channel = use_hook(TerminalChannel::new);
    let events = use_signal(|| Some(channel.sender()));

    // The terminal drain: fold every report into the sheet, and clear the input
    // handle when the run ends so a stale Send does nothing.
    let drain = channel.clone();
    let drain_plan = plan.clone();
    use_future(move || {
        let drain = drain.clone();
        let plan = drain_plan.clone();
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
                        status.set(t("nr.finished").to_string());
                    } else {
                        let names = captured_env
                            .env
                            .keys()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ");
                        status.set(t("nr.finished_captured").replace("{names}", &names));
                    }
                    // Hand the chosen network, scale and the installer's printed
                    // launch options to the Graphics screen's draft. Nothing is
                    // written until the user applies.
                    let nr = form.read().neural_rendering_with_env(
                        plan.pin.version.to_string(),
                        captured_env.env.clone(),
                    );
                    on_installed.call(nr);
                }
                if finished {
                    inputs.set(None);
                    typed.set(String::new());
                }
            }
        }
    });

    // -- actions -----------------------------------------------------------

    let scan_entry = entry.clone();
    let scan = move |_| {
        let prefix = pitagames_platform::prefix::dir(&scan_entry.game.id);
        let roots =
            nr_install::scan_roots(scan_entry.game.install_dir.as_deref(), prefix.as_deref());
        let found = nr_install::scan(&roots);
        status.set(if found.is_empty() {
            t("nr.no_model").to_string()
        } else {
            t("nr.found_models").replace("{count}", &found.found.len().to_string())
        });
        scanned.set(Some(found));
    };

    let pick = move |_| {
        let path = std::path::PathBuf::from(picked.read().as_str());
        match nr_install::inspect_model(&path) {
            Ok(model) => {
                form.write().source = model.source();
                status.set(
                    t("nr.using_file")
                        .replace("{path}", &model.path.display().to_string())
                        .replace("{version}", &model.version),
                );
            }
            Err(error) => status.set(error.to_string()),
        }
    };

    let install_entry = entry.clone();
    let install_plan = plan.clone();
    let install = move |_| {
        let Some(exe) = install_entry.game.exe.clone() else {
            status.set(t("nr.no_exe_install").to_string());
            return;
        };
        let form_value = form.read().clone();
        // The package is downloaded into its per-release cache directory; the
        // installer is composed and started only once it is on disk, so the
        // download and the install stream on the one sheet. No package
        // directory to point at: it fetches and verifies the pin itself.
        let request = runner::InstallRequest {
            pin: install_plan.pin.clone(),
            package_dir: default_package_path(&install_plan),
            form: form_value,
            exe,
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

    // Uninstall prefers upstream's own `remove` route (it knows files our
    // manifest cannot); when that is not on disk, the launcher's manifest
    // restores the tree. The check and the report are `platform::nr_uninstall`'s.
    let uninstall_entry = entry.clone();
    let uninstall_plan = plan.clone();
    let uninstall = move |_| {
        let Some(exe) = uninstall_entry.game.exe.clone() else {
            status.set(t("nr.no_exe_uninstall").to_string());
            return;
        };
        let game_dir = exe
            .parent()
            .map(std::path::Path::to_path_buf)
            .unwrap_or_else(|| exe.clone());
        let package_dir = default_package_path(&uninstall_plan);
        match nr_uninstall::strategy(&package_dir, &game_dir) {
            Strategy::UpstreamRemove => match nr_uninstall::remove_plan(&package_dir, &game_dir) {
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
            },
            Strategy::Manifest => {
                let mut status = status;
                spawn(async move {
                    match nr_uninstall::restore_manifest(&game_dir) {
                        Ok(report) => status.set(report.summary()),
                        Err(error) => status.set(error.to_string()),
                    }
                });
            }
            Strategy::Nothing => {
                status.set(t("nr.nothing_to_uninstall").to_string());
            }
        }
    };

    // -- render ------------------------------------------------------------

    let current = form.read().clone();
    let scan_snapshot = scanned.read().clone();
    let status_text = status.read().clone();
    let picked_text = picked.read().clone();
    let sheet = terminal.read().clone();
    let sheet_close_label = sheet.as_ref().map_or("", |sheet| {
        if sheet.running() {
            t("action.cancel")
        } else {
            t("action.close")
        }
    });
    let typed_text = typed.read().clone();

    let backend = pitagames_platform::nr::backend_label(plan.backend);
    let version = plan.pin.version.to_string();
    let experimental = plan.experimental;

    rsx! {
        div {
            style: "{CARD_STYLE}",

            div {
                style: "{HEAD_STYLE}",
                h3 {
                    style: "{CARD_TITLE_STYLE}",
                    {t("nr.title")}
                }
                span {
                    style: "{CARD_HINT_STYLE}",
                    {t("nr.backend").replace("{backend}", backend).replace("{version}", &version)}
                }
                if experimental {
                    span {
                        style: "{EXPERIMENTAL_BADGE_STYLE}",
                        {t("nr.not_tested")}
                    }
                }
            }

            span {
                style: "{HINT_STYLE}",
                {t("nr.route_hint")}
            }

            div {
                style: "{CHIP_ROW_STYLE}",
                span {
                    style: "{ROW_LABEL_STYLE}",
                    {t("nr.route")}
                }
                span {
                    style: "{ROUTE_PILL_STYLE}",
                    "OptiScaler"
                }
            }

            div {
                style: "{CHIP_ROW_STYLE}",
                span {
                    style: "{ROW_LABEL_STYLE}",
                    {t("nr.network")}
                }
                for (model, label) in model_choices() {
                    button {
                        key: "model-{label}",
                        onclick: move |_| form.write().model = model,
                        style: "{chip_style(current.model == model)}",
                        "{label}"
                    }
                }
            }

            div {
                style: "{CHIP_ROW_STYLE}",
                span {
                    style: "{ROW_LABEL_STYLE}",
                    {t("nr.processing")}
                }
                for (processing, label) in processing_choices() {
                    button {
                        key: "proc-{label}",
                        onclick: move |_| form.write().processing = processing,
                        style: "{chip_style(current.processing == processing)}",
                        "{label}"
                    }
                }
            }

            div {
                style: "{CHIP_ROW_STYLE}",
                span {
                    style: "{ROW_LABEL_STYLE}",
                    {t("nr.model")}
                }
                button {
                    onclick: scan,
                    style: "{SECONDARY_BUTTON_STYLE}",
                    {t("nr.scan")}
                }
                if let Some(found) = scan_snapshot {
                    for (index, model) in found.found.iter().enumerate() {
                        {
                            let source = ModelSource::ScannedDll { path: model.path.clone() };
                            let selected = current.source == source;
                            let label = model.label();
                            rsx! {
                                button {
                                    key: "found-{index}",
                                    onclick: move |_| form.write().source = source.clone(),
                                    style: "{chip_style(selected)}",
                                    "{label}"
                                }
                            }
                        }
                    }
                    if found.offers_picker() {
                        span {
                            style: "{WARNING_TEXT_STYLE}",
                            {t("nr.no_verified")}
                        }
                    }
                }
            }

            div {
                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;min-width:0;",
                input {
                    placeholder: "/path/to/nvngx_dlssnr.dll",
                    value: "{picked_text}",
                    oninput: move |event| picked.set(event.value()),
                    style: "{INPUT_STYLE}",
                }
                button {
                    onclick: pick,
                    style: "{SECONDARY_BUTTON_STYLE}",
                    {t("nr.use_file")}
                }
            }

            span {
                style: "{WARNING_STRIP_STYLE}",
                "{DO_NOT_SHARE}"
            }

            div {
                style: "{ACTION_ROW_STYLE}",
                button {
                    onclick: install,
                    style: "{PRIMARY_BUTTON_STYLE}",
                    {t("nr.install")}
                }
                span {
                    style: "{MUTED_NOTE_STYLE}",
                    {t("nr.download_hint")}
                }
            }

            div {
                style: "{ACTION_ROW_STYLE}",
                button {
                    onclick: uninstall,
                    style: "{SECONDARY_BUTTON_STYLE}",
                    {t("nr.uninstall")}
                }
                span {
                    style: "{MUTED_NOTE_STYLE}",
                    {t("nr.uninstall_hint")}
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
                                onclick: move |_| close_sheet(terminal, inputs, typed),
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

                        if let Some(hint) = sheet.prompt() {
                            span {
                                style: "{WARNING_TEXT_STYLE}",
                                "{hint}"
                            }
                        }

                        if sheet.running() {
                            div {
                                style: "display:flex;align-items:center;gap:8px;",
                                input {
                                    value: "{typed_text}",
                                    oninput: move |event| typed.set(event.value()),
                                    onkeydown: move |event| {
                                        if event.key() == Key::Enter {
                                            submit_line(inputs, typed);
                                        }
                                    },
                                    style: "{SHEET_INPUT_STYLE}",
                                }
                                button {
                                    onclick: move |_| submit_line(inputs, typed),
                                    style: "{SECONDARY_BUTTON_STYLE}",
                                    {t("nr.send")}
                                }
                            }
                        }

                        if let Some(log) = sheet.log() {
                            span {
                                style: "{MUTED_NOTE_STYLE}",
                                {t("nr.transcript").replace("{path}", &log.display().to_string())}
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Send the typed line to the running installer, if there is one.
fn submit_line(inputs: Signal<Option<TerminalInputs>>, mut typed: Signal<String>) {
    let Some(handle) = (*inputs.read()).clone() else {
        return;
    };
    let text = typed.read().trim().to_string();
    if text.is_empty() {
        return;
    }
    if handle.answer(&text) {
        typed.set(String::new());
    }
}

/// Cancel a running install, or close a finished sheet.
fn close_sheet(
    mut terminal: Signal<Option<Terminal>>,
    mut inputs: Signal<Option<TerminalInputs>>,
    mut typed: Signal<String>,
) {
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
        typed.set(String::new());
    }
}

/// The default package directory for a resolved plan.
fn default_package_path(plan: &NrPlan) -> std::path::PathBuf {
    let root = paths::data_dir().unwrap_or_default().join("mods");
    nr_install::package_dir(&root, plan.backend, &plan.pin.version.to_string())
}

const fn model_choices() -> [(NrModel, &'static str); 4] {
    [
        (NrModel::CcSmallFp8, "CC small FP8"),
        (NrModel::CcSilverAardwold, "CC Silver Aardwold"),
        (NrModel::Int4Mixed, "int4 mixed"),
        (NrModel::SmallFp8Experimental, "small FP8 (experimental)"),
    ]
}

const fn processing_choices() -> [(NrProcessing, &'static str); 2] {
    [
        (NrProcessing::RenoDx, "RenoDX"),
        (NrProcessing::Wilsjo2, "wilsjo2"),
    ]
}

fn sheet_status(status: &TerminalStatus) -> &'static str {
    match status {
        TerminalStatus::Running => t("nr.status_running"),
        TerminalStatus::Succeeded => t("nr.status_installed"),
        TerminalStatus::Failed(_) => t("nr.status_failed"),
        TerminalStatus::Cancelled => t("nr.status_cancelled"),
    }
}

fn chip_style(selected: bool) -> &'static str {
    if selected {
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:6px 12px;border-radius:999px;border:1px solid var(--sticker);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-caption);font-weight:700;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:6px 12px;border-radius:999px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-caption);font-weight:600;line-height:1.4;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    }
}
