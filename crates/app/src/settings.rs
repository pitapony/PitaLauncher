//! The Settings screen (`View::Settings`): the launcher's preferences, composed
//! from the pieces that already own them.
//!
//! There is deliberately **no second store** here. Every control reads and
//! writes the same `config.toml` the shell, the supervisor and the CLI read
//! (`pitagames_core::ui::AppConfig`), the same compat database
//! (`platform::compat`), the same Steam writer (`runtime::restore`) and the same
//! input maps (the Controls screen, linked to rather than copied). The screen is
//! a composition, not a reimplementation.
//!
//! The model is framework-free: [`Control`] is the closed set of focusable
//! controls, [`apply`] turns one into a mutation of [`AppConfig`] plus an
//! [`Intent`] the component carries out (switch the live shell, run a sync,
//! restore Steam, open Controls). A headless test asserts every control writes
//! the field it names and that the built [`FocusGraph`] is trap-free.
//!
//! The visual layer follows the Penpot "Settings" board: an intro bar with the
//! title, description and saved-state pill, then a two-column workspace of
//! cards (Look & feel and Behaviour on the left; Compatibility & Steam and
//! Storage & maintenance on the right) with the read-only Runtime paths in a
//! full-width card below. Every control keeps its own row, segmented option,
//! toggle, stepper or pill so the focus graph still reaches every action.

use dioxus::prelude::*;
use pitagames_core::GameId;
use pitagames_core::i18n::t;
use pitagames_core::paths;
use pitagames_core::profile::GamescopeOptions;
use pitagames_core::ui::{
    AppConfig, MAX_SAFE_AREA_PCT, MAX_UI_SCALE, MIN_UI_SCALE, Shell, StartMode,
};
use pitagames_input::{Action, Band, FocusGraph, OnScreenKeyboard, OskPress};
use pitagames_platform::proton::DiscoveryReport;

use crate::View;
use crate::copy::CopyButton;
use crate::focus::{self, ActionChannel};
use crate::library::Library;
use crate::session::Session;
use crate::shell;
use crate::storage_section::{
    self, StorageAction, StorageEdit, StorageTarget, Validation, Validations,
};

/// The step a `−`/`+` press applies to the UI scale.
pub const UI_SCALE_STEP: f32 = 0.25;
/// The step a `−`/`+` press applies to the console overscan margin.
pub const SAFE_AREA_STEP: f32 = 0.5;
/// The pointer-hide delays a `−`/`+` press cycles, in milliseconds; `0` never
/// hides the pointer.
pub const CURSOR_OPTIONS_MS: [u64; 4] = [0, 1_500, 3_000, 5_000];

/// One focusable Settings control, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    /// Pick the live shell: the two themes are the two shells' palettes.
    Shell(Shell),
    /// Pick the shell that opens at startup.
    StartMode(StartMode),
    /// Step the UI scale by `direction * UI_SCALE_STEP`.
    UiScale(i32),
    /// Step the overscan margin by `direction * SAFE_AREA_STEP`.
    SafeArea(i32),
    /// Cycle the pointer-hide delay.
    Cursor(i32),
    /// Toggle reduced motion (the accessibility switch).
    ReduceAnimations,
    /// Toggle fullscreen for the console shell.
    ConsoleFullscreen,
    /// Toggle safe mode.
    SafeMode,
    /// Toggle the default `gamemoderun` wrapper for new profiles.
    WrapperGamemode,
    /// Toggle the default `mangohud` wrapper for new profiles.
    WrapperMangohud,
    /// Toggle the default `gamescope` wrapper for new profiles.
    WrapperGamescope,
    /// Toggle the compat-DB sync.
    CompatSync,
    /// Copy the shipped compat database into the data directory now.
    CompatSyncNow,
    /// Restore the launcher's Steam configuration changes.
    RestoreSteam,
    /// Leave to the Controls screen for remapping.
    OpenControls,
    /// Run one repair: mod trees, Steam config and the database.
    RunRepair,
    /// Render the local settings export and show it for copying.
    ExportSettings,
    /// Save the rendered export into the data directory.
    SaveExport,
    /// A Games-storage cell: type a destination, or clear one.
    Storage(StorageAction),
}

/// What the component must do after a control mutated the config.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Intent {
    /// The config changed and must be persisted.
    Save,
    /// The config changed; persist it and run the compat sync now.
    SaveAndSync,
    /// The config did not change; run the compat sync now.
    Sync,
    /// Switch the live shell (the shell state persists `last_shell` itself).
    SwitchShell(Shell),
    /// Restore the launcher's Steam changes now.
    RestoreSteam,
    /// Leave to the Controls screen.
    OpenControls,
    /// Run one repair now.
    RunRepair,
    /// Render the local settings export now.
    Export,
    /// Save the rendered settings export now.
    SaveExport,
    /// Open the on-screen keyboard to type this Games-storage destination.
    EditStorage(StorageEdit),
}

/// The controls, grouped into the rows the screen draws.
///
/// One row per visual line; each row becomes one [`Band`] so Left/Right walk a
/// row and Up/Down walk the sections. The grouping is the single source of the
/// cell order, so [`cells`] and [`bands`] cannot disagree.
fn rows(storage: &pitagames_core::storage::StorageConfig) -> Vec<Vec<Control>> {
    // Reading order follows the two-column Penpot workspace: the left cards
    // first (Look & feel, then Behaviour), then the right cards (Compatibility
    // & Steam, then Storage & maintenance). Each row is still one band, so the
    // d-pad walks the same controls in the same grouping, just without jumping
    // back up to a control in the card above.
    let mut rows = vec![
        vec![
            Control::Shell(Shell::Desktop),
            Control::Shell(Shell::Console),
        ],
        vec![Control::UiScale(-1), Control::UiScale(1)],
        vec![Control::SafeArea(-1), Control::SafeArea(1)],
        vec![Control::Cursor(-1), Control::Cursor(1)],
        vec![
            Control::StartMode(StartMode::Desktop),
            Control::StartMode(StartMode::Console),
            Control::StartMode(StartMode::Remember),
        ],
        vec![
            Control::ReduceAnimations,
            Control::ConsoleFullscreen,
            Control::SafeMode,
        ],
        vec![
            Control::WrapperGamemode,
            Control::WrapperMangohud,
            Control::WrapperGamescope,
        ],
        vec![Control::CompatSync, Control::CompatSyncNow],
    ];
    // Games storage, right after the compat section: one row per destination —
    // the default folder and each CLI store — each with Choose and Clear, then
    // the Add cell and one row per extra library root (its Remove). The rows
    // are the section model's own cells, so the two cannot drift; the extra-root
    // cells each get their own band, exactly like the rows the screen draws (Add
    // above the list, so its focus id is stable as roots come and go).
    let section_cells = storage_section::cells(storage);
    let (destinations, roots) = section_cells.split_at(StorageTarget::ALL.len() * 2);
    for pair in destinations.chunks(2) {
        rows.push(pair.iter().copied().map(Control::Storage).collect());
    }
    for cell in roots {
        rows.push(vec![Control::Storage(*cell)]);
    }
    rows.extend([
        vec![Control::RestoreSteam],
        vec![Control::OpenControls],
        // Maintenance is the repair + export section at the foot of the screen.
        vec![Control::RunRepair],
        vec![Control::ExportSettings, Control::SaveExport],
    ]);
    rows
}

/// Every focusable control, in reading order (the flat cell ids).
pub fn cells(storage: &pitagames_core::storage::StorageConfig) -> Vec<Control> {
    rows(storage).into_iter().flatten().collect()
}

/// The focus graph's bands, one per row.
pub fn bands(storage: &pitagames_core::storage::StorageConfig) -> Vec<Band> {
    rows(storage)
        .iter()
        .map(|row| Band::new(row.len(), row.len()))
        .collect()
}

/// The trap-free focus graph the screen walks.
pub fn graph(storage: &pitagames_core::storage::StorageConfig) -> FocusGraph {
    FocusGraph::ragged(&bands(storage))
}

/// The cell id of one control: its position in [`cells`].
fn index_of(storage: &pitagames_core::storage::StorageConfig, control: Control) -> usize {
    cells(storage)
        .iter()
        .position(|cell| *cell == control)
        .unwrap_or(0)
}

/// Whether a chip is the currently selected one.
pub fn selected(control: Control, config: &AppConfig, live_shell: Shell) -> bool {
    match control {
        Control::Shell(shell) => shell == live_shell,
        Control::StartMode(mode) => config.ui.start_mode == mode,
        _ => false,
    }
}

/// A toggle's current state, or `None` when the control is not a toggle.
pub fn toggle_on(control: Control, config: &AppConfig) -> Option<bool> {
    match control {
        Control::ReduceAnimations => Some(config.ui.display.reduce_animations),
        Control::ConsoleFullscreen => Some(config.ui.display.console_fullscreen),
        Control::SafeMode => Some(config.ui.safe_mode),
        Control::WrapperGamemode => Some(config.wrapper.gamemode),
        Control::WrapperMangohud => Some(config.wrapper.mangohud),
        Control::WrapperGamescope => Some(config.wrapper.gamescope.is_some()),
        Control::CompatSync => Some(config.compat.sync),
        _ => None,
    }
}

/// A toggle's state for the screen, reading through [`toggle_on`] so the drawn
/// state and the tested state are the same one rule.
fn is_on(control: Control, config: &AppConfig) -> bool {
    toggle_on(control, config).unwrap_or(false)
}

/// Apply one control to the config, returning what the component must do next.
pub fn apply(control: Control, config: &mut AppConfig) -> Intent {
    match control {
        // The live shell is not a config field; the shell state remembers it.
        Control::Shell(shell) => Intent::SwitchShell(shell),
        Control::StartMode(mode) => {
            config.ui.start_mode = mode;
            Intent::Save
        }
        Control::UiScale(direction) => {
            step_ui_scale(config, direction);
            Intent::Save
        }
        Control::SafeArea(direction) => {
            step_safe_area(config, direction);
            Intent::Save
        }
        Control::Cursor(direction) => {
            cycle_cursor(config, direction);
            Intent::Save
        }
        Control::ReduceAnimations => {
            config.ui.display.reduce_animations = !config.ui.display.reduce_animations;
            Intent::Save
        }
        Control::ConsoleFullscreen => {
            config.ui.display.console_fullscreen = !config.ui.display.console_fullscreen;
            Intent::Save
        }
        Control::SafeMode => {
            config.ui.safe_mode = !config.ui.safe_mode;
            Intent::Save
        }
        Control::WrapperGamemode => {
            config.wrapper.gamemode = !config.wrapper.gamemode;
            Intent::Save
        }
        Control::WrapperMangohud => {
            config.wrapper.mangohud = !config.wrapper.mangohud;
            Intent::Save
        }
        Control::WrapperGamescope => {
            config.wrapper.gamescope = if config.wrapper.gamescope.is_some() {
                None
            } else {
                // The editor's own default: an empty chain that turns gamescope
                // on starts fullscreen.
                Some(GamescopeOptions::default())
            };
            Intent::Save
        }
        Control::CompatSync => {
            config.compat.sync = !config.compat.sync;
            // Turning the sync on copies the database right away; turning it
            // off only stops future copies, so the config write is enough.
            if config.compat.sync {
                Intent::SaveAndSync
            } else {
                Intent::Save
            }
        }
        Control::CompatSyncNow => Intent::Sync,
        Control::RestoreSteam => Intent::RestoreSteam,
        Control::OpenControls => Intent::OpenControls,
        // Maintenance controls change no config field: repair and export act on
        // the machine, not on the preference file.
        Control::RunRepair => Intent::RunRepair,
        Control::ExportSettings => Intent::Export,
        Control::SaveExport => Intent::SaveExport,
        Control::Storage(action) => match action {
            StorageAction::Edit(target) => Intent::EditStorage(StorageEdit::Destination(target)),
            StorageAction::Clear(target) => {
                storage_section::commit(&mut config.storage, target, "");
                Intent::Save
            }
            StorageAction::AddRoot => Intent::EditStorage(StorageEdit::NewRoot),
            StorageAction::RemoveRoot(index) => {
                storage_section::remove_root(&mut config.storage, index);
                Intent::Save
            }
        },
    }
}

/// Step the UI scale, clamped to the accepted range.
fn step_ui_scale(config: &mut AppConfig, direction: i32) {
    let next = config.ui.display.ui_scale + direction as f32 * UI_SCALE_STEP;
    config.ui.display.ui_scale = next.clamp(MIN_UI_SCALE, MAX_UI_SCALE);
}

/// Step the overscan margin, clamped to the accepted range.
fn step_safe_area(config: &mut AppConfig, direction: i32) {
    let next = config.ui.display.safe_area_pct + direction as f32 * SAFE_AREA_STEP;
    config.ui.display.safe_area_pct = next.clamp(0.0, MAX_SAFE_AREA_PCT);
}

/// Cycle the pointer-hide delay through the offered options.
fn cycle_cursor(config: &mut AppConfig, direction: i32) {
    let current = config.ui.display.hide_cursor_ms;
    // A value a hand-edited file set that is not one of ours starts from the
    // default's position, so `+` always advances to a defined option.
    let index = CURSOR_OPTIONS_MS
        .iter()
        .position(|option| *option == current)
        .unwrap_or(2);
    let len = CURSOR_OPTIONS_MS.len() as i32;
    let next = (index as i32 + direction).rem_euclid(len) as usize;
    config.ui.display.hide_cursor_ms = CURSOR_OPTIONS_MS[next];
}

/// The cursor-hide delay as a short label.
fn cursor_label(ms: u64) -> String {
    if ms == 0 {
        t("settings.cursor_never").to_string()
    } else {
        format!("{:.1}s", ms as f32 / 1000.0)
    }
}

/// `On`/`Off` for a toggle chip.
fn on_off(on: bool) -> &'static str {
    if on {
        t("settings.on")
    } else {
        t("settings.off")
    }
}

// ---------------------------------------------------------------------------
// The Dioxus seam
// ---------------------------------------------------------------------------

/// Props for the Settings screen.
///
/// The live shell is a read signal plus its switch handler: the handler is the
/// shell state's `set`, so the settings screen persists `last_shell` exactly the
/// way the shell toggle does, instead of owning a second writer.
#[derive(Props, Clone, PartialEq)]
pub struct SettingsProps {
    /// The app's one input pump posts this screen's actions here.
    pub actions: ActionChannel,
    /// The live shell, so a chip reads the current one.
    pub shell: Signal<Shell>,
    /// Switch the live shell (and remember it).
    pub on_shell: EventHandler<Shell>,
    /// The library, for the Steam restore and the runtime paths.
    pub library: Signal<Option<Library>>,
    /// The Proton builds discovery found, shown read-only.
    pub proton: Option<DiscoveryReport>,
}

/// A read-only label/path line inside a card.
#[derive(Props, Clone, PartialEq)]
struct PathLineProps {
    label: &'static str,
    path: String,
}

#[allow(non_snake_case)]
fn PathLine(props: PathLineProps) -> Element {
    rsx! {
        div {
            style: "display:flex;gap:4px 12px;flex-wrap:wrap;font-size:var(--text-caption);min-width:0;",
            span {
                style: "min-width:8rem;color:var(--text-muted);font-weight:600;",
                "{props.label}"
            }
            span {
                style: "color:var(--text-secondary);overflow-wrap:anywhere;font-family:monospace;flex:1;min-width:0;",
                "{props.path}"
            }
        }
    }
}

/// The Settings screen.
#[allow(non_snake_case)]
pub fn SettingsView(props: SettingsProps) -> Element {
    let actions = props.actions.clone();
    let shell_signal = props.shell;
    let on_shell = props.on_shell;
    let library = props.library;
    let proton = props.proton;
    let session = crate::context::use_session();
    let screen_focus = focus::use_focus();

    // The one config this screen reads and writes. It is the same file the
    // shell, the supervisor and the CLI read; loading it here cannot drift.
    let config = use_signal(|| AppConfig::load_default().0);
    let status = use_signal(String::new);
    let status_error = use_signal(|| false);
    // The rendered settings export, shown in a selectable box and copied or
    // saved from the same text. `None` until the user asks for one.
    let export = use_signal(|| None::<String>);
    // The Games-storage on-screen keyboard: `Confirm` on a Choose cell (or the
    // pad's `Search`) opens it seeded with that target's current folder.
    let mut osk_open = use_signal(|| false);
    let mut osk = use_signal(OnScreenKeyboard::new);
    let storage_edit = use_signal(|| None::<StorageEdit>);
    // The verdicts are read once when the screen opens. `check` creates nothing
    // (it reads the mode, no probe file), and this initializer runs only on the
    // first render, so a d-pad move never re-reads the filesystem.
    let validations = use_signal(|| Validations::checked(&config.read().storage));

    use_future(move || {
        let channel = actions.clone();
        async move {
            while let Some(action) = channel.next().await {
                if session.read().view() != View::Settings {
                    continue;
                }
                // While the sheet is open it owns the keys: a direction walks the
                // keyboard grid and `Back` cancels the edit before it leaves.
                if osk_open() {
                    let press = osk.write().handle(action);
                    if press == OskPress::Submit {
                        let text = osk.read().text().to_string();
                        commit_edit(
                            storage_edit(),
                            text,
                            config,
                            validations,
                            status,
                            status_error,
                        );
                        osk_open.set(false);
                    } else if press == OskPress::Cancel {
                        osk_open.set(false);
                    }
                    continue;
                }
                // `Search` types a folder for the focused storage cell, when the
                // focus is on one.
                if action == Action::Search
                    && let Some(edit) = focused_storage_edit(screen_focus, &config.read().storage)
                {
                    let seed = edit.seed(&config.read().storage);
                    open_storage_osk(edit, seed, storage_edit, osk, osk_open);
                    continue;
                }
                handle_action(
                    action,
                    screen_focus,
                    config,
                    on_shell,
                    library,
                    session,
                    status,
                    status_error,
                    export,
                    validations,
                    storage_edit,
                    osk,
                    osk_open,
                );
            }
        }
    });

    let live_shell = (shell_signal)();
    let current = config.read().clone();
    let focused = screen_focus.index();
    let status_text = status();
    let status_bad = status_error();
    let export_snapshot = export.read().clone();
    let runtime = runtime_lines(proton.as_ref(), library.read().as_ref());
    let compat_target = paths::data_dir().map(|dir| dir.join("compat"));
    let backup_dir = paths::steam_backup_dir();
    let validations_snapshot = validations();

    // The rendered cell ids are the section model's cells for the *current*
    // storage config, so an added or removed library root shifts them exactly
    // the way the focus graph does. Shading the free `index_of` here keeps every
    // render call site below reading the same list the action drain walks.
    let index_of = |control: Control| index_of(&current.storage, control);

    let saved_label = if status_text.is_empty() {
        t("penpot.settings.all_saved").to_string()
    } else {
        status_text.clone()
    };

    rsx! {
        div {
            style: "display:flex;flex-direction:column;gap:24px;box-sizing:border-box;width:100%;padding:24px calc(64px * var(--ui-scale, 1)) 40px;font-family:var(--font-body);color:var(--text);",

            // Intro bar: page title and description on the left, the saved-state
            // pill on the right, as in the Penpot board.
            div {
                style: "display:flex;align-items:center;justify-content:space-between;gap:32px;flex-wrap:wrap;",
                div {
                    style: "display:flex;flex-direction:column;gap:8px;min-width:0;flex:1 1 480px;",
                    h2 {
                        style: "{page_title_style()}",
                        {t("settings.title")}
                    }
                    p {
                        style: "{page_description_style()}",
                        {t("settings.description")}
                    }
                }
                span {
                    role: "status",
                    "aria-live": "polite",
                    style: "{status_pill_style(status_bad)}",
                    "{saved_label}"
                }
            }

            // Two-column workspace: Look & feel over Behaviour on the left,
            // Compatibility & Steam over Storage & maintenance on the right.
            div {
                style: "display:flex;align-items:flex-start;gap:24px;flex-wrap:wrap;",

                // -- Left column ------------------------------------------
                div {
                    style: "flex:2.14 1 720px;min-width:0;display:flex;flex-direction:column;gap:16px;",

                    // Look & feel
                    section {
                        style: "{card_style()}",
                        h3 {
                            style: "{card_title_style()}",
                            {t("penpot.settings.look_feel")}
                        }

                        // Theme (the live shell)
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.theme")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("settings.theme_hint")}
                                }
                            }
                            div {
                                style: "{segment_style()}",
                                for shell_choice in [Shell::Desktop, Shell::Console] {
                                    button {
                                        key: "theme-{shell_choice.as_str()}",
                                        "aria-pressed": format!("{}", selected(Control::Shell(shell_choice), &current, live_shell)),
                                        onclick: move |_| activate(Control::Shell(shell_choice), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{segment_option_style(selected(Control::Shell(shell_choice), &current, live_shell))}{focus::ring_style(focused == Some(index_of(Control::Shell(shell_choice))))}",
                                        "{shell_choice.label()}"
                                    }
                                }
                            }
                        }

                        // Display numbers
                        div {
                            role: "group",
                            "aria-label": t("settings.display"),
                            style: "display:flex;flex-direction:column;gap:12px;min-width:0;",

                            // UI scale
                            div {
                                style: "{row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "{row_label_style()}",
                                        {t("settings.ui_scale")}
                                    }
                                    span {
                                        style: "{row_hint_style()}",
                                        {t("penpot.settings.ui_scale_hint")}
                                    }
                                }
                                div {
                                    style: "{stepper_style()}",
                                    button {
                                        "aria-label": t("settings.ui_scale_down"),
                                        onclick: move |_| activate(Control::UiScale(-1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::UiScale(-1))))}",
                                        "−"
                                    }
                                    span {
                                        style: "{stepper_value_style()}",
                                        "{current.ui.display.ui_scale:.2}×"
                                    }
                                    button {
                                        "aria-label": t("settings.ui_scale_up"),
                                        onclick: move |_| activate(Control::UiScale(1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::UiScale(1))))}",
                                        "+"
                                    }
                                }
                            }

                            // Overscan margin
                            div {
                                style: "{row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "{row_label_style()}",
                                        {t("settings.safe_area")}
                                    }
                                    span {
                                        style: "{row_hint_style()}",
                                        {t("penpot.settings.overscan_hint")}
                                    }
                                }
                                div {
                                    style: "{stepper_style()}",
                                    button {
                                        "aria-label": t("settings.safe_area_down"),
                                        onclick: move |_| activate(Control::SafeArea(-1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::SafeArea(-1))))}",
                                        "−"
                                    }
                                    span {
                                        style: "{stepper_value_style()}",
                                        "{current.ui.display.safe_area_pct}%"
                                    }
                                    button {
                                        "aria-label": t("settings.safe_area_up"),
                                        onclick: move |_| activate(Control::SafeArea(1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::SafeArea(1))))}",
                                        "+"
                                    }
                                }
                            }

                            // Cursor hide delay
                            div {
                                style: "{row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "{row_label_style()}",
                                        {t("settings.cursor")}
                                    }
                                    span {
                                        style: "{row_hint_style()}",
                                        {t("penpot.settings.cursor_hint")}
                                    }
                                }
                                div {
                                    style: "{stepper_style()}",
                                    button {
                                        "aria-label": t("settings.cursor_down"),
                                        onclick: move |_| activate(Control::Cursor(-1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::Cursor(-1))))}",
                                        "−"
                                    }
                                    span {
                                        style: "{stepper_value_style()}",
                                        "{cursor_label(current.ui.display.hide_cursor_ms)}"
                                    }
                                    button {
                                        "aria-label": t("settings.cursor_up"),
                                        onclick: move |_| activate(Control::Cursor(1), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{step_style()}{focus::ring_style(focused == Some(index_of(Control::Cursor(1))))}",
                                        "+"
                                    }
                                }
                            }
                        }
                    }

                    // Behaviour
                    section {
                        style: "{card_style()}",
                        h3 {
                            style: "{card_title_style()}",
                            {t("settings.behaviour")}
                        }

                        // Start mode
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.start_mode")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("penpot.settings.start_mode_hint")}
                                }
                            }
                            div {
                                style: "{segment_style()}",
                                for mode in [StartMode::Desktop, StartMode::Console, StartMode::Remember] {
                                    button {
                                        key: "start-{mode.as_str()}",
                                        "aria-pressed": format!("{}", selected(Control::StartMode(mode), &current, live_shell)),
                                        onclick: move |_| activate(Control::StartMode(mode), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{segment_option_style(selected(Control::StartMode(mode), &current, live_shell))}{focus::ring_style(focused == Some(index_of(Control::StartMode(mode))))}",
                                        "{mode.label()}"
                                    }
                                }
                            }
                        }

                        // Motion
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.reduce_animations")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("penpot.settings.reduce_motion_hint")}
                                }
                            }
                            button {
                                "aria-label": format!("{}: {}", t("settings.reduce_animations"), on_off(is_on(Control::ReduceAnimations, &current))),
                                "aria-pressed": format!("{}", is_on(Control::ReduceAnimations, &current)),
                                onclick: move |_| activate(Control::ReduceAnimations, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                style: "{toggle_track_style(is_on(Control::ReduceAnimations, &current))}{focus::ring_style(focused == Some(index_of(Control::ReduceAnimations)))}",
                                span { style: "{toggle_knob_style(is_on(Control::ReduceAnimations, &current))}" }
                            }
                        }

                        // Console fullscreen
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.console_fullscreen")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("penpot.settings.console_fullscreen_hint")}
                                }
                            }
                            button {
                                "aria-label": format!("{}: {}", t("settings.console_fullscreen"), on_off(is_on(Control::ConsoleFullscreen, &current))),
                                "aria-pressed": format!("{}", is_on(Control::ConsoleFullscreen, &current)),
                                onclick: move |_| activate(Control::ConsoleFullscreen, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                style: "{toggle_track_style(is_on(Control::ConsoleFullscreen, &current))}{focus::ring_style(focused == Some(index_of(Control::ConsoleFullscreen)))}",
                                span { style: "{toggle_knob_style(is_on(Control::ConsoleFullscreen, &current))}" }
                            }
                        }

                        // Safe mode
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.safe_mode")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("settings.safe_mode_hint")}
                                }
                            }
                            button {
                                "aria-label": format!("{}: {}", t("settings.safe_mode"), on_off(is_on(Control::SafeMode, &current))),
                                "aria-pressed": format!("{}", is_on(Control::SafeMode, &current)),
                                onclick: move |_| activate(Control::SafeMode, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                style: "{toggle_track_style(is_on(Control::SafeMode, &current))}{focus::ring_style(focused == Some(index_of(Control::SafeMode)))}",
                                span { style: "{toggle_knob_style(is_on(Control::SafeMode, &current))}" }
                            }
                        }

                        // Wrapper defaults
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.wrappers")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("settings.wrappers_hint")}
                                }
                            }
                            div {
                                style: "display:flex;align-items:center;justify-content:flex-end;gap:8px;flex-wrap:wrap;",
                                button {
                                    "aria-pressed": format!("{}", is_on(Control::WrapperGamemode, &current)),
                                    onclick: move |_| activate(Control::WrapperGamemode, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{wrapper_chip_style(is_on(Control::WrapperGamemode, &current))}{focus::ring_style(focused == Some(index_of(Control::WrapperGamemode)))}",
                                    {format!("{} {}", t("settings.wrapper_gamemode"), on_off(is_on(Control::WrapperGamemode, &current)))}
                                }
                                button {
                                    "aria-pressed": format!("{}", is_on(Control::WrapperMangohud, &current)),
                                    onclick: move |_| activate(Control::WrapperMangohud, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{wrapper_chip_style(is_on(Control::WrapperMangohud, &current))}{focus::ring_style(focused == Some(index_of(Control::WrapperMangohud)))}",
                                    {format!("{} {}", t("settings.wrapper_mangohud"), on_off(is_on(Control::WrapperMangohud, &current)))}
                                }
                                button {
                                    "aria-pressed": format!("{}", is_on(Control::WrapperGamescope, &current)),
                                    onclick: move |_| activate(Control::WrapperGamescope, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{wrapper_chip_style(is_on(Control::WrapperGamescope, &current))}{focus::ring_style(focused == Some(index_of(Control::WrapperGamescope)))}",
                                    {format!("{} {}", t("settings.wrapper_gamescope"), on_off(is_on(Control::WrapperGamescope, &current)))}
                                }
                            }
                        }
                    }
                }

                // -- Right column -----------------------------------------
                div {
                    style: "flex:1 1 360px;min-width:0;display:flex;flex-direction:column;gap:16px;",

                    // Compatibility & Steam
                    section {
                        style: "{card_style()}",
                        h3 {
                            style: "{card_title_style()}",
                            {t("penpot.settings.compatibility_steam")}
                        }

                        // Compatibility database
                        div {
                            role: "group",
                            "aria-label": t("settings.compat"),
                            style: "display:flex;flex-direction:column;gap:12px;min-width:0;",
                            div {
                                style: "{row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "{row_label_style()}",
                                        {t("settings.compat_sync")}
                                    }
                                    span {
                                        style: "{row_hint_style()}",
                                        {t("settings.compat_sync_hint")}
                                    }
                                }
                                button {
                                    "aria-label": format!("{}: {}", t("settings.compat_sync"), on_off(is_on(Control::CompatSync, &current))),
                                    "aria-pressed": format!("{}", is_on(Control::CompatSync, &current)),
                                    onclick: move |_| activate(Control::CompatSync, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{toggle_track_style(is_on(Control::CompatSync, &current))}{focus::ring_style(focused == Some(index_of(Control::CompatSync)))}",
                                    span { style: "{toggle_knob_style(is_on(Control::CompatSync, &current))}" }
                                }
                            }
                            div {
                                style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                                button {
                                    onclick: move |_| activate(Control::CompatSyncNow, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{primary_button_style()}{focus::ring_style(focused == Some(index_of(Control::CompatSyncNow)))}",
                                    {t("settings.sync_now")}
                                }
                            }
                            if let Some(target) = compat_target.clone() {
                                PathLine {
                                    label: t("settings.compat_target"),
                                    path: target.display().to_string(),
                                }
                            }
                        }

                        // Steam configuration
                        div {
                            role: "group",
                            "aria-label": t("settings.steam"),
                            style: "display:flex;flex-direction:column;gap:12px;min-width:0;",
                            div {
                                style: "{row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "{row_label_style()}",
                                        {t("settings.restore_steam")}
                                    }
                                    span {
                                        style: "{row_hint_style()}",
                                        {t("settings.restore_steam_hint")}
                                    }
                                }
                                button {
                                    onclick: move |_| activate(Control::RestoreSteam, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::RestoreSteam)))}",
                                    {t("penpot.settings.restore")}
                                }
                            }
                            if let Some(dir) = backup_dir.clone() {
                                PathLine {
                                    label: t("settings.backup_dir"),
                                    path: dir.display().to_string(),
                                }
                            }
                        }
                    }

                    // Storage & maintenance
                    section {
                        style: "{card_style()}",
                        h3 {
                            style: "{card_title_style()}",
                            {t("penpot.settings.storage_maintenance")}
                        }

                        // Games storage
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.storage")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("settings.storage_hint")}
                                }
                            }
                        }
                        for target in StorageTarget::ALL {
                            div {
                                key: "storage-{target.label()}",
                                style: "{storage_row_style()}",
                                div {
                                    style: "{row_label_col_style()}",
                                    span {
                                        style: "font-size:var(--text-caption);font-weight:600;color:var(--text-secondary);",
                                        {target.label()}
                                    }
                                    span {
                                        style: "font-family:monospace;font-size:var(--text-caption);color:var(--text);overflow-wrap:anywhere;",
                                        {target.display_value(&current.storage)}
                                    }
                                    span {
                                        style: "{verdict_style(validations_snapshot.get(target))}",
                                        {target.verdict_message(&validations_snapshot, &current.storage)}
                                    }
                                }
                                div {
                                    style: "display:flex;gap:8px;flex-wrap:wrap;flex-shrink:0;",
                                    button {
                                        onclick: move |_| activate(Control::Storage(StorageAction::Edit(target)), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::Storage(StorageAction::Edit(target)))))}",
                                        {t("settings.storage.choose")}
                                    }
                                    button {
                                        onclick: move |_| activate(Control::Storage(StorageAction::Clear(target)), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::Storage(StorageAction::Clear(target)))))}",
                                        {t("settings.storage.clear")}
                                    }
                                }
                            }
                        }

                        // Extra library roots: folders the launcher scans for local and
                        // imported games, the same way it scans its own locations.
                        div {
                            style: "display:flex;flex-direction:column;gap:12px;min-width:0;",
                            span {
                                style: "{row_label_style()}",
                                {t("settings.storage.roots")}
                            }
                            // Add sits above the list so its focus cell id is stable
                            // as roots come and go; each root then gets its Remove row.
                            div {
                                style: "display:flex;flex-wrap:wrap;gap:8px;",
                                button {
                                    onclick: move |_| activate(Control::Storage(StorageAction::AddRoot), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::Storage(StorageAction::AddRoot))))}",
                                    {t("settings.storage.add_root")}
                                }
                            }
                            for (index, root) in current.storage.library_roots().iter().enumerate() {
                                div {
                                    key: "root-{index}",
                                    style: "{storage_row_style()}",
                                    span {
                                        style: "font-family:monospace;font-size:var(--text-caption);color:var(--text);overflow-wrap:anywhere;flex:1;min-width:0;",
                                        {root.display().to_string()}
                                    }
                                    button {
                                        onclick: move |_| activate(Control::Storage(StorageAction::RemoveRoot(index)), config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                        style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::Storage(StorageAction::RemoveRoot(index)))))}",
                                        {t("settings.storage.remove")}
                                    }
                                }
                            }
                            span {
                                style: "{hint_style()}",
                                {t("settings.storage.roots_hint")}
                            }
                            span {
                                style: "{hint_style()}",
                                {t("settings.storage.roots_limitation")}
                            }
                        }

                        // Controls (the link, not a copy)
                        div {
                            style: "{row_style()}",
                            div {
                                style: "{row_label_col_style()}",
                                span {
                                    style: "{row_label_style()}",
                                    {t("settings.controls")}
                                }
                                span {
                                    style: "{row_hint_style()}",
                                    {t("settings.controls_hint")}
                                }
                            }
                            button {
                                onclick: move |_| activate(Control::OpenControls, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::OpenControls)))}",
                                {t("settings.open_controls")}
                            }
                        }

                        // Maintenance (repair + the local settings export)
                        div {
                            style: "display:flex;flex-direction:column;gap:12px;min-width:0;",
                            span {
                                style: "{row_label_style()}",
                                {t("settings.maintenance")}
                            }
                            span {
                                style: "{row_hint_style()}",
                                {t("settings.maintenance_hint")}
                            }
                            div {
                                style: "display:flex;flex-wrap:wrap;gap:8px;",
                                button {
                                    onclick: move |_| activate(Control::RunRepair, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::RunRepair)))}",
                                    {t("settings.run_repair")}
                                }
                                button {
                                    onclick: move |_| activate(Control::ExportSettings, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::ExportSettings)))}",
                                    {t("settings.export_settings")}
                                }
                                button {
                                    onclick: move |_| activate(Control::SaveExport, config, on_shell, library, session, status, status_error, export, validations, storage_edit, osk, osk_open),
                                    style: "{action_style()}{focus::ring_style(focused == Some(index_of(Control::SaveExport)))}",
                                    {t("settings.save_export")}
                                }
                            }
                            if let Some(text) = export_snapshot.clone() {
                                div {
                                    style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                                    span {
                                        style: "{hint_style()}",
                                        {t("settings.export_preview")}
                                    }
                                    CopyButton { text: text.clone() }
                                }
                                pre {
                                    style: "margin:0;padding:12px;border-radius:12px;background:var(--bg);border:1px solid var(--border);color:var(--text-secondary);font-family:monospace;font-size:var(--text-micro);white-space:pre-wrap;overflow-wrap:anywhere;user-select:text;max-height:320px;overflow-y:auto;box-sizing:border-box;",
                                    "{text}"
                                }
                            }
                        }
                    }
                }
            }

            // Runtime paths: read-only facts about this machine, in the same
            // card language below the two-column workspace.
            section {
                style: "{card_style()}",
                h3 {
                    style: "{card_title_style()}",
                    {t("settings.runtime")}
                }
                for (label, value) in runtime {
                    div {
                        style: "display:flex;gap:4px 12px;flex-wrap:wrap;font-size:var(--text-caption);min-width:0;",
                        span {
                            style: "min-width:9rem;color:var(--text-muted);font-weight:600;",
                            "{label}"
                        }
                        span {
                            style: "color:var(--text-secondary);overflow-wrap:anywhere;font-family:monospace;flex:1;min-width:0;",
                            "{value}"
                        }
                    }
                }
            }

            // The Games-storage keyboard, an overlay rather than a route: while
            // it is open the action drain hands it every key.
            if osk_open() {
                crate::osk::OskSheet {
                    title: storage_edit()
                        .map(StorageEdit::title)
                        .unwrap_or_else(|| t("settings.storage.osk_title"))
                        .to_string(),
                    keyboard: osk,
                    on_done: move |text| {
                        commit_edit(storage_edit(), text, config, validations, status, status_error);
                        osk_open.set(false);
                    },
                    on_cancel: move |_| osk_open.set(false),
                }
            }
        }
    }
}

/// Carry out one control: mutate the config, persist it, and run any extra
/// intent (switch the shell, sync the database, restore Steam, open Controls).
///
/// The config is re-read from disk before the write, so this screen cannot
/// clobber a field another writer (the shell's remembered `last_shell`) changed
/// since the screen opened: the file is the one source of truth.
#[allow(clippy::too_many_arguments)]
fn activate(
    control: Control,
    mut config: Signal<AppConfig>,
    on_shell: EventHandler<Shell>,
    library: Signal<Option<Library>>,
    mut session: Signal<Session>,
    status: Signal<String>,
    status_error: Signal<bool>,
    export: Signal<Option<String>>,
    mut validations: Signal<Validations>,
    storage_edit: Signal<Option<StorageEdit>>,
    osk: Signal<OnScreenKeyboard>,
    osk_open: Signal<bool>,
) {
    let (mut next, _warnings) = AppConfig::load_default();
    let intent = apply(control, &mut next);
    // Clearing a destination drops its verdict to "unset" right away.
    if let Control::Storage(StorageAction::Clear(target)) = control {
        validations.write().set(target, Validation::NotSet);
    }
    match intent {
        Intent::Save => {
            config.set(next.clone());
            save(&next, status, status_error);
        }
        Intent::SaveAndSync => {
            config.set(next.clone());
            save(&next, status, status_error);
            sync_compat(status, status_error);
        }
        Intent::Sync => sync_compat(status, status_error),
        Intent::SwitchShell(choice) => on_shell.call(choice),
        Intent::RestoreSteam => restore_steam(library, status, status_error),
        Intent::OpenControls => session.write().go(View::Controls),
        Intent::RunRepair => run_repair(status, status_error),
        Intent::Export => {
            let selected = session.read().selected();
            render_export(selected, export, status, status_error);
        }
        Intent::SaveExport => {
            let selected = session.read().selected();
            save_export(selected, export, status, status_error);
        }
        Intent::EditStorage(edit) => {
            let seed = edit.seed(&next.storage);
            open_storage_osk(edit, seed, storage_edit, osk, osk_open);
        }
    }
}

/// Apply one action to the Settings screen's own graph.
#[allow(clippy::too_many_arguments)]
fn handle_action(
    action: Action,
    screen_focus: focus::ScreenFocus,
    config: Signal<AppConfig>,
    on_shell: EventHandler<Shell>,
    library: Signal<Option<Library>>,
    mut session: Signal<Session>,
    status: Signal<String>,
    status_error: Signal<bool>,
    export: Signal<Option<String>>,
    validations: Signal<Validations>,
    storage_edit: Signal<Option<StorageEdit>>,
    osk: Signal<OnScreenKeyboard>,
    osk_open: Signal<bool>,
) {
    if action == Action::Back {
        session.write().go(View::Library);
        return;
    }
    if action.is_navigation() {
        let storage = config.read().storage.clone();
        screen_focus.move_in(&graph(&storage), action);
        return;
    }
    if action != Action::Confirm {
        return;
    }
    let Some(index) = screen_focus.index() else {
        return;
    };
    let storage = config.read().storage.clone();
    let Some(control) = cells(&storage).get(index).copied() else {
        return;
    };
    activate(
        control,
        config,
        on_shell,
        library,
        session,
        status,
        status_error,
        export,
        validations,
        storage_edit,
        osk,
        osk_open,
    );
}

/// Persist the config to the same file the shell and the CLI read.
fn save(config: &AppConfig, mut status: Signal<String>, mut status_error: Signal<bool>) {
    match config.save_default() {
        Ok(()) => {
            status.set(t("settings.saved").to_string());
            status_error.set(false);
        }
        Err(error) => {
            status.set(t("settings.save_error").replace("{error}", &error.to_string()));
            status_error.set(true);
        }
    }
}

/// Copy the shipped compat database into the data directory (the sync).
///
/// The one sync both the Settings screen and the startup read through, so the
/// toggle cannot mean two different things. The source is the packaged
/// database, never the copy being written: a stale copy would otherwise win the
/// loader's later-source merge.
pub fn run_sync() -> Result<pitagames_platform::compat::SyncReport, String> {
    let target = paths::data_dir()
        .map(|dir| dir.join("compat"))
        .ok_or_else(|| t("settings.no_data_dir").to_string())?;
    let sources = pitagames_platform::compat::sync_sources(&target);
    Ok(pitagames_platform::compat::sync_shipped(&sources, &target))
}

/// Run the sync and turn its report into the screen's status line.
fn sync_compat(mut status: Signal<String>, mut status_error: Signal<bool>) {
    match run_sync() {
        Ok(report) if report.is_ok() => {
            status.set(t("settings.synced").replace("{count}", &report.synced().to_string()));
            status_error.set(false);
        }
        Ok(report) => {
            status.set(report.summary());
            status_error.set(true);
        }
        Err(message) => {
            status.set(message);
            status_error.set(true);
        }
    }
}

/// Run one repair and turn its report into the status line.
///
/// The repair is the same `pitagames_repair::run` the CLI's `repair` command
/// runs, so the button and `pitagames-cli repair` cannot drift. It is `async`
/// (it opens the database), so it runs on a worker; the status line never
/// blocks the click.
fn run_repair(mut status: Signal<String>, mut status_error: Signal<bool>) {
    status.set(t("settings.repair_running").to_string());
    status_error.set(false);
    spawn(async move {
        let request = pitagames_repair::RepairRequest::for_this_machine(true);
        match pitagames_repair::run(&request).await {
            Ok(report) if report.is_clean() => {
                status.set(t("settings.repair_clean").to_string());
                status_error.set(false);
            }
            Ok(report) => {
                let db = report.db.as_ref().map_or_else(
                    || t("settings.repair_db_not_checked"),
                    |db| {
                        if db.integrity.ok {
                            t("settings.repair_ok")
                        } else {
                            t("settings.repair_failed")
                        }
                    },
                );
                status.set(
                    t("settings.repair_summary")
                        .replace("{mods}", &report.tampered_mods().count().to_string())
                        .replace("{steam}", &report.steam.count().to_string())
                        .replace("{db}", db),
                );
                status_error.set(true);
            }
            Err(error) => {
                status.set(t("settings.repair_error").replace("{error}", &error.to_string()));
                status_error.set(true);
            }
        }
    });
}

/// The rendered settings export, reusing the one already shown on screen.
///
/// Rendering probes the GPU and the Proton builds, so it happens once per
/// export; a second Copy or Save reuses the same text.
fn rendered_export(selected: Option<GameId>, mut export: Signal<Option<String>>) -> String {
    if let Some(text) = export.read().clone() {
        return text;
    }
    let text = pitagames_repair::export::for_machine(selected.as_ref(), None)
        .text()
        .to_string();
    export.set(Some(text.clone()));
    text
}

/// Render the export and put it on screen for copying.
fn render_export(
    selected: Option<GameId>,
    export: Signal<Option<String>>,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let text = rendered_export(selected, export);
    status.set(t("settings.export_ready").replace("{count}", &text.len().to_string()));
    status_error.set(false);
}

/// Write the rendered export into the data directory's `support` folder.
///
/// No upload, no endpoint: the user gets a path they can attach to a report.
fn save_export(
    selected: Option<GameId>,
    export: Signal<Option<String>>,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let text = rendered_export(selected, export);
    let Some(dir) = paths::data_dir().map(|dir| dir.join("support")) else {
        status.set(t("settings.no_data_dir").to_string());
        status_error.set(true);
        return;
    };
    if let Err(error) = std::fs::create_dir_all(&dir) {
        status.set(t("settings.export_error").replace("{error}", &error.to_string()));
        status_error.set(true);
        return;
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let path = dir.join(format!("pitagames-settings-{stamp}.txt"));
    match std::fs::write(&path, text) {
        Ok(()) => {
            status.set(t("settings.export_saved").replace("{path}", &path.display().to_string()));
            status_error.set(false);
        }
        Err(error) => {
            status.set(t("settings.export_error").replace("{error}", &error.to_string()));
            status_error.set(true);
        }
    }
}

/// Restore the launcher's Steam changes for every Steam row, through the same
/// writer the detail page's Runtime panel uses.
fn restore_steam(
    library: Signal<Option<Library>>,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let snapshot = library.read().clone();
    let Some(steam_root) = snapshot
        .as_ref()
        .and_then(|library| library.steam_root.clone())
    else {
        status.set(t("settings.no_steam_root").to_string());
        status_error.set(true);
        return;
    };
    let ids: Vec<String> = snapshot
        .as_ref()
        .map(|library| {
            library
                .games
                .iter()
                .filter(|entry| entry.is_steam())
                .map(|entry| entry.app_id().to_string())
                .collect()
        })
        .unwrap_or_default();
    if ids.is_empty() {
        status.set(t("settings.no_steam_games").to_string());
        status_error.set(false);
        return;
    }
    let mut restored = 0usize;
    let mut first_error: Option<String> = None;
    for app_id in &ids {
        match crate::runtime::restore(&steam_root, app_id, false) {
            Ok(_) => restored += 1,
            Err(message) => {
                first_error.get_or_insert(message);
            }
        }
    }
    if let Some(error) = first_error {
        status.set(
            t("settings.restore_steam_error")
                .replace("{restored}", &restored.to_string())
                .replace("{error}", &error),
        );
        status_error.set(true);
    } else {
        status.set(t("settings.restored").replace("{count}", &restored.to_string()));
        status_error.set(false);
    }
}

/// The read-only runtime lines: the discovered Proton builds and the paths.
fn runtime_lines(
    proton: Option<&DiscoveryReport>,
    library: Option<&Library>,
) -> Vec<(String, String)> {
    let mut lines = Vec::new();
    match proton {
        Some(report) if !report.installs.is_empty() => {
            for install in &report.installs {
                lines.push((
                    t("settings.proton_builds").to_string(),
                    install.path.display().to_string(),
                ));
            }
        }
        _ => lines.push((
            t("settings.proton_builds").to_string(),
            t("settings.no_proton").to_string(),
        )),
    }
    if let Some(root) = library.and_then(|library| library.steam_root.clone()) {
        lines.push((
            t("settings.steam_root").to_string(),
            root.display().to_string(),
        ));
    }
    for (label, path) in [
        (t("settings.prefixes_dir"), paths::prefixes_dir()),
        (t("settings.games_dir"), paths::games_dir()),
        (t("settings.logs_dir"), paths::logs_dir()),
    ] {
        if let Some(path) = path {
            lines.push((label.to_string(), path.display().to_string()));
        }
    }
    lines
}

/// The storage row's inner panel: the label/path/verdict on the left, buttons
/// on the right, in the same dark pill language as the rest of the screen.
///
/// The surface is the palette background token inside the card, so the text on
/// it is contrast-gated like every other card (ADR-0028).
fn storage_row_style() -> &'static str {
    "display:flex;align-items:center;justify-content:space-between;gap:12px 16px;flex-wrap:wrap;min-width:0;box-sizing:border-box;padding:12px 16px;border-radius:16px;background:var(--bg);border:1px solid var(--border);"
}

/// The verdict line's colour: red for a failure, muted otherwise.
fn verdict_style(verdict: Validation) -> String {
    let base = "font-size:var(--text-micro);line-height:1.5;";
    if verdict.is_error() {
        format!("{base}color:var(--danger);")
    } else {
        format!("{base}color:var(--text-muted);")
    }
}

/// Open the on-screen keyboard for `edit`, seeded with its current value.
fn open_storage_osk(
    edit: StorageEdit,
    seed: String,
    mut storage_edit: Signal<Option<StorageEdit>>,
    mut osk: Signal<OnScreenKeyboard>,
    mut osk_open: Signal<bool>,
) {
    storage_edit.set(Some(edit));
    osk.set(OnScreenKeyboard::with_text(seed));
    osk_open.set(true);
}

/// The edit the focus is on, when it is a storage cell that types something.
fn focused_storage_edit(
    screen_focus: focus::ScreenFocus,
    storage: &pitagames_core::storage::StorageConfig,
) -> Option<StorageEdit> {
    storage_edit_at(screen_focus.index()?, storage)
}

/// The edit a cell index names, when it is an Edit or AddRoot cell.
fn storage_edit_at(
    index: usize,
    storage: &pitagames_core::storage::StorageConfig,
) -> Option<StorageEdit> {
    match cells(storage).get(index).copied()? {
        Control::Storage(action) => storage_section::edit_target(action)
            .map(StorageEdit::Destination)
            .or_else(|| (action == StorageAction::AddRoot).then_some(StorageEdit::NewRoot)),
        _ => None,
    }
}

/// Commit typed text to a destination, persist only when the model approves.
///
/// The model ([`storage_section::commit_checked`]) validates the destination
/// and refuses an unwritable one; the view then writes `config.toml` only for an
/// approved change and surfaces a refusal (with the path) on the status line,
/// leaving the previous destination in effect.
fn commit_storage(
    target: StorageTarget,
    text: String,
    mut config: Signal<AppConfig>,
    mut validations: Signal<Validations>,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let (mut next, _warnings) = AppConfig::load_default();
    let outcome = storage_section::commit_checked(&mut next.storage, target, &text);
    validations.write().set(target, outcome.verdict);
    if outcome.persist() {
        config.set(next.clone());
        save(&next, status, status_error);
    } else if outcome.verdict.is_error() {
        // Refused: keep the previous configuration and say why, with the path.
        let stored = config.read();
        status.set(outcome.verdict.message(target.current(&stored.storage)));
        status_error.set(true);
    }
}

/// Commit one on-screen-keyboard submission for whatever the sheet is editing.
///
/// The one dispatch the action drain and the sheet's `on_done` both use, so the
/// two cannot disagree about what a typed path does.
fn commit_edit(
    edit: Option<StorageEdit>,
    text: String,
    config: Signal<AppConfig>,
    validations: Signal<Validations>,
    status: Signal<String>,
    status_error: Signal<bool>,
) {
    match edit.unwrap_or(StorageEdit::NewRoot) {
        StorageEdit::Destination(target) => {
            commit_storage(target, text, config, validations, status, status_error);
        }
        StorageEdit::NewRoot => commit_root(text, config, status, status_error),
    }
}

/// Register a typed extra library root, persist only when the model approves.
///
/// The model ([`storage_section::add_root`]) refuses a path that is not a
/// readable existing folder, naming it; only a real folder is added and written.
/// A blank or an already-registered root is a silent no-op: nothing is written
/// and nothing is reported.
fn commit_root(
    text: String,
    mut config: Signal<AppConfig>,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let (mut next, _warnings) = AppConfig::load_default();
    let outcome = storage_section::add_root(&mut next.storage, &text);
    if outcome.persist() {
        config.set(next.clone());
        save(&next, status, status_error);
    } else if outcome.verdict.is_error() {
        status.set(outcome.verdict.message(std::path::Path::new(text.trim())));
        status_error.set(true);
    }
}

/// The page title (Fredoka 48/600, 1.1 line-height) in the intro bar.
fn page_title_style() -> &'static str {
    "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);"
}

/// The page subtitle under the title.
fn page_description_style() -> &'static str {
    "margin:0;font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);"
}

/// The saved-state pill in the intro bar: the error form wears the danger
/// border, the resting form joins the card language.
fn status_pill_style(error: bool) -> &'static str {
    if error {
        "display:inline-flex;align-items:center;box-sizing:border-box;max-width:100%;padding:10px 16px;border-radius:999px;border:1px solid var(--danger);background:var(--card);color:var(--danger);font-size:var(--text-caption);font-weight:600;line-height:1.5;overflow-wrap:anywhere;"
    } else {
        "display:inline-flex;align-items:center;box-sizing:border-box;max-width:100%;padding:10px 16px;border-radius:999px;border:1px solid var(--border);background:var(--card);color:var(--text);font-size:var(--text-caption);font-weight:600;line-height:1.5;overflow-wrap:anywhere;"
    }
}

/// A card surface: `--card` fill, hairline border, 24px radius and padding.
fn card_style() -> &'static str {
    "display:flex;flex-direction:column;gap:12px;box-sizing:border-box;min-width:0;padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);"
}

/// A card title (Fredoka 24/600, 1.2 line-height).
fn card_title_style() -> &'static str {
    "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);"
}

/// One label/description plus control row inside a card.
fn row_style() -> &'static str {
    "display:flex;align-items:center;justify-content:space-between;gap:8px 16px;flex-wrap:wrap;min-width:0;"
}

/// The left column of a row: the label over its description.
fn row_label_col_style() -> &'static str {
    "display:flex;flex-direction:column;gap:2px;min-width:0;flex:1 1 180px;"
}

/// A row label (Nunito 16/600).
fn row_label_style() -> &'static str {
    "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);"
}

/// A row description (Nunito 14/500 muted).
fn row_hint_style() -> &'static str {
    "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);"
}

/// The dark segmented-control track (radius 999, 4px padding).
fn segment_style() -> &'static str {
    "display:inline-flex;align-items:center;flex-wrap:wrap;padding:4px;border-radius:999px;border:1px solid var(--border);background:var(--bg);box-sizing:border-box;"
}

/// One option in a segmented control: the active pill is cream with dark ink.
fn segment_option_style(active: bool) -> String {
    let state = if active {
        "border:1px solid transparent;background:var(--sticker);color:var(--bg);font-weight:700;"
    } else {
        "border:1px solid transparent;background:transparent;color:var(--text-muted);font-weight:600;"
    };
    format!(
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:6px 16px;border-radius:999px;font-family:var(--font-body);font-size:var(--text-body);line-height:1.3;white-space:nowrap;cursor:pointer;{state}{}",
        shell::HIT_FLOOR
    )
}

/// A toggle track: cream with the ink knob on the right when on, dark with a
/// muted knob on the left when off.
fn toggle_track_style(on: bool) -> String {
    let (background, justify) = if on {
        ("var(--sticker)", "flex-end")
    } else {
        ("var(--bg)", "flex-start")
    };
    format!(
        "display:inline-flex;align-items:center;justify-content:{justify};box-sizing:border-box;width:56px;height:32px;padding:4px;border-radius:999px;border:1px solid var(--border);background:{background};cursor:pointer;{}",
        shell::HIT_FLOOR
    )
}

/// The circular knob inside a toggle track.
fn toggle_knob_style(on: bool) -> &'static str {
    if on {
        "display:block;flex:none;width:24px;height:24px;border-radius:999px;background:var(--bg);"
    } else {
        "display:block;flex:none;width:24px;height:24px;border-radius:999px;background:var(--text-muted);"
    }
}

/// A wrapper-default chip: cream when on, dark outline when off.
fn wrapper_chip_style(on: bool) -> String {
    let state = if on {
        "border:1px solid transparent;background:var(--sticker);color:var(--bg);font-weight:700;"
    } else {
        "border:1px solid var(--border);background:var(--bg);color:var(--text-muted);font-weight:600;"
    };
    format!(
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:8px 12px;border-radius:999px;font-family:var(--font-body);font-size:var(--text-caption);line-height:1.3;white-space:nowrap;cursor:pointer;{state}{}",
        shell::HIT_FLOOR
    )
}

/// The pink primary action pill ("Sync now").
fn primary_button_style() -> String {
    format!(
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 24px;border-radius:999px;border:1px solid var(--sticker);background:var(--accent);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.5;white-space:nowrap;cursor:pointer;{}",
        shell::HIT_FLOOR
    )
}

/// The outlined action pill (Change, Clear, Restore, Open Controls, repair/export).
fn action_style() -> String {
    format!(
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 24px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.5;white-space:nowrap;cursor:pointer;{}",
        shell::HIT_FLOOR
    )
}

/// One stepper button (the minus/plus glyph inside the pill).
fn step_style() -> String {
    format!(
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:4px 12px;border-radius:999px;border:1px solid transparent;background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.2;cursor:pointer;{}",
        shell::HIT_FLOOR
    )
}

/// The dark stepper container: `− value +` in one pill.
fn stepper_style() -> &'static str {
    "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:4px;border-radius:999px;border:1px solid var(--border);background:var(--bg);"
}

/// The stepper's centred, tabular value label.
fn stepper_value_style() -> &'static str {
    "display:inline-block;min-width:64px;padding:0 4px;text-align:center;color:var(--text);font-size:var(--text-body);font-weight:600;line-height:1.3;font-variant-numeric:tabular-nums;"
}

/// A small muted note inside a card.
fn hint_style() -> &'static str {
    "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use pitagames_core::Store;

    #[test]
    fn the_safe_mode_toggle_writes_the_one_config_file() {
        let mut config = AppConfig::default();
        assert!(!config.ui.safe_mode);

        // The control flips the same `[ui] safe_mode` the supervisor reads.
        assert_eq!(apply(Control::SafeMode, &mut config), Intent::Save);
        assert!(config.ui.safe_mode);

        // And it survives the file the CLI and the shell read.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        config.save(&path).unwrap();
        let (loaded, _) = AppConfig::load(&path);
        assert!(loaded.ui.safe_mode);
    }

    #[test]
    fn the_compat_sync_toggle_turns_the_sync_on_and_asks_for_a_copy() {
        let mut config = AppConfig::default();
        assert!(!config.compat.sync);

        // Turning it on mutates the shared config *and* runs the sync.
        assert_eq!(apply(Control::CompatSync, &mut config), Intent::SaveAndSync);
        assert!(config.compat.sync);

        // Turning it off only writes the config.
        assert_eq!(apply(Control::CompatSync, &mut config), Intent::Save);
        assert!(!config.compat.sync);
    }

    #[test]
    fn the_start_mode_chip_sets_the_start_mode() {
        let mut config = AppConfig::default();
        assert_eq!(config.ui.start_mode, StartMode::Remember);
        assert_eq!(
            apply(Control::StartMode(StartMode::Console), &mut config),
            Intent::Save
        );
        assert_eq!(config.ui.start_mode, StartMode::Console);
        assert!(selected(
            Control::StartMode(StartMode::Console),
            &config,
            Shell::Desktop
        ));
    }

    #[test]
    fn the_shell_chip_switches_the_live_shell_without_touching_the_config() {
        let mut config = AppConfig::default();
        let before = config.clone();
        assert_eq!(
            apply(Control::Shell(Shell::Console), &mut config),
            Intent::SwitchShell(Shell::Console)
        );
        // The live shell is the shell state's business, not a config write.
        assert_eq!(config, before);
        assert!(selected(
            Control::Shell(Shell::Console),
            &config,
            Shell::Console
        ));
        assert!(!selected(
            Control::Shell(Shell::Console),
            &config,
            Shell::Desktop
        ));
    }

    #[test]
    fn the_number_steps_clamp_to_the_accepted_range() {
        let mut config = AppConfig::default();
        for _ in 0..50 {
            apply(Control::UiScale(1), &mut config);
            apply(Control::SafeArea(1), &mut config);
        }
        assert_eq!(config.ui.display.ui_scale, MAX_UI_SCALE);
        assert_eq!(config.ui.display.safe_area_pct, MAX_SAFE_AREA_PCT);

        for _ in 0..50 {
            apply(Control::UiScale(-1), &mut config);
            apply(Control::SafeArea(-1), &mut config);
        }
        assert_eq!(config.ui.display.ui_scale, MIN_UI_SCALE);
        assert_eq!(config.ui.display.safe_area_pct, 0.0);
    }

    #[test]
    fn the_cursor_step_cycles_through_the_offered_options() {
        let mut config = AppConfig::default();
        let default = config.ui.display.hide_cursor_ms;
        assert!(CURSOR_OPTIONS_MS.contains(&default));

        let mut seen = BTreeSet::new();
        seen.insert(config.ui.display.hide_cursor_ms);
        for _ in 0..CURSOR_OPTIONS_MS.len() {
            apply(Control::Cursor(1), &mut config);
            seen.insert(config.ui.display.hide_cursor_ms);
        }
        // One full cycle visits every option and returns to the start.
        assert_eq!(seen.len(), CURSOR_OPTIONS_MS.len());
        assert_eq!(config.ui.display.hide_cursor_ms, default);

        // Stepping back is the inverse.
        apply(Control::Cursor(-1), &mut config);
        assert_ne!(config.ui.display.hide_cursor_ms, default);
    }

    #[test]
    fn every_toggle_maps_to_a_real_config_field() {
        // Each toggle control is readable back from the config, so the screen
        // and the file cannot disagree.
        let mut config = AppConfig::default();
        for control in [
            Control::ReduceAnimations,
            Control::ConsoleFullscreen,
            Control::SafeMode,
            Control::WrapperGamemode,
            Control::WrapperMangohud,
            Control::WrapperGamescope,
            Control::CompatSync,
        ] {
            let before = toggle_on(control, &config).expect("a toggle has a state");
            apply(control, &mut config);
            let after = toggle_on(control, &config).expect("a toggle has a state");
            assert_ne!(before, after, "{control:?} did not flip a field");
        }
    }

    #[test]
    fn every_control_has_a_stable_cell_id() {
        // `index_of` is what the screen and the action drain both use; a
        // duplicate control would fold two cells onto one id.
        let config = AppConfig::default();
        let cells = cells(&config.storage);
        for (position, control) in cells.iter().enumerate() {
            assert_eq!(index_of(&config.storage, *control), position, "{control:?}");
        }
    }

    #[test]
    fn the_cells_and_bands_are_the_same_layout() {
        let config = AppConfig::default();
        let cells = cells(&config.storage);
        let bands = bands(&config.storage);
        assert_eq!(
            cells.len(),
            bands.iter().map(|band| band.count).sum::<usize>(),
            "the flat cell ids and the bands describe one layout"
        );
        // Every band lays its cells on one row.
        for band in &bands {
            assert_eq!(band.count, band.columns);
        }
        // Every control appears exactly once.
        let unique: BTreeSet<String> = cells.iter().map(|c| format!("{c:?}")).collect();
        assert_eq!(unique.len(), cells.len());
    }

    #[test]
    fn the_focus_graph_reaches_every_cell_from_every_cell() {
        // The one property the shared graph must hold: no control is stranded.
        let config = AppConfig::default();
        let graph = graph(&config.storage);
        let count = graph.len();
        assert_eq!(count, cells(&config.storage).len());
        let directions = [
            Action::NavigateUp,
            Action::NavigateDown,
            Action::NavigateLeft,
            Action::NavigateRight,
        ];
        for start in 0..count {
            let mut reached = BTreeSet::new();
            reached.insert(start);
            let mut frontier = vec![start];
            while let Some(current) = frontier.pop() {
                for direction in directions {
                    let mut walk = graph.clone();
                    walk.focus_index(Some(current));
                    if let Some(next) = walk.move_focus(direction)
                        && reached.insert(next.get() as usize)
                    {
                        frontier.push(next.get() as usize);
                    }
                }
            }
            assert_eq!(reached.len(), count, "cell {start} cannot reach every cell");
        }
    }

    #[test]
    fn the_focus_graph_stays_trap_free_with_extra_library_roots() {
        // Adding roots grows the storage tail with one-cell bands; the shared
        // graph must still reach every cell, so a couch user is never stranded.
        let mut config = AppConfig::default();
        config.storage.add_library_root(PathBuf::from("/mnt/games"));
        config.storage.add_library_root(PathBuf::from("/mnt/other"));
        let graph = graph(&config.storage);
        let count = graph.len();
        assert_eq!(count, cells(&config.storage).len());
        let directions = [
            Action::NavigateUp,
            Action::NavigateDown,
            Action::NavigateLeft,
            Action::NavigateRight,
        ];
        for start in 0..count {
            let mut reached = BTreeSet::new();
            reached.insert(start);
            let mut frontier = vec![start];
            while let Some(current) = frontier.pop() {
                for direction in directions {
                    let mut walk = graph.clone();
                    walk.focus_index(Some(current));
                    if let Some(next) = walk.move_focus(direction)
                        && reached.insert(next.get() as usize)
                    {
                        frontier.push(next.get() as usize);
                    }
                }
            }
            assert_eq!(reached.len(), count, "cell {start} cannot reach every cell");
        }
    }

    #[test]
    fn the_wrapper_toggles_write_the_default_chain_the_profiles_start_from() {
        let mut config = AppConfig::default();
        assert!(config.wrapper.is_empty());

        // GameMode and MangoHud are plain booleans on the chain.
        apply(Control::WrapperGamemode, &mut config);
        apply(Control::WrapperMangohud, &mut config);
        assert!(config.wrapper.gamemode);
        assert!(config.wrapper.mangohud);

        // Gamescope turns on with the editor's own fullscreen default...
        apply(Control::WrapperGamescope, &mut config);
        let gamescope = config.wrapper.gamescope.clone().expect("gamescope is on");
        assert!(gamescope.fullscreen);
        assert_eq!(gamescope.width, None);

        // ...and turns back off to `None`.
        apply(Control::WrapperGamescope, &mut config);
        assert!(config.wrapper.gamescope.is_none());

        // The chain survives the file the profile creation reads.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        config.save(&path).unwrap();
        let (loaded, _) = AppConfig::load(&path);
        assert!(loaded.wrapper.gamemode);
        assert!(loaded.wrapper.mangohud);
    }

    #[test]
    fn the_cursor_label_reads_never_or_seconds() {
        assert_eq!(cursor_label(0), t("settings.cursor_never"));
        assert_eq!(cursor_label(3_000), "3.0s");
    }

    #[test]
    fn the_maintenance_controls_change_no_config_field() {
        // Repair and the settings export act on the machine, not on the
        // preference file: `apply` names the intent but mutates nothing.
        for (control, intent) in [
            (Control::RunRepair, Intent::RunRepair),
            (Control::ExportSettings, Intent::Export),
            (Control::SaveExport, Intent::SaveExport),
        ] {
            let mut config = AppConfig::default();
            let before = config.clone();
            assert_eq!(apply(control, &mut config), intent);
            assert_eq!(config, before, "{control:?} changed the config");
        }
    }

    #[test]
    fn the_maintenance_rows_join_the_trap_free_graph() {
        let config = AppConfig::default();
        for control in [
            Control::RunRepair,
            Control::ExportSettings,
            Control::SaveExport,
        ] {
            assert!(
                cells(&config.storage).contains(&control),
                "{control:?} is not drawn"
            );
        }
        // Each maintenance cell reaches every other through the public moves,
        // so adding the two rows cannot strand a control.
        let graph = graph(&config.storage);
        let count = graph.len();
        let directions = [
            Action::NavigateUp,
            Action::NavigateDown,
            Action::NavigateLeft,
            Action::NavigateRight,
        ];
        for start in [
            index_of(&config.storage, Control::RunRepair),
            index_of(&config.storage, Control::ExportSettings),
            index_of(&config.storage, Control::SaveExport),
        ] {
            let mut reached = BTreeSet::new();
            reached.insert(start);
            let mut frontier = vec![start];
            while let Some(current) = frontier.pop() {
                for direction in directions {
                    let mut walk = graph.clone();
                    walk.focus_index(Some(current));
                    if let Some(next) = walk.move_focus(direction)
                        && reached.insert(next.get() as usize)
                    {
                        frontier.push(next.get() as usize);
                    }
                }
            }
            assert_eq!(
                reached.len(),
                count,
                "maintenance cell {start} cannot reach every cell"
            );
        }
    }

    // -- Games storage -------------------------------------------------------

    #[test]
    fn the_storage_clear_control_clears_its_target_and_saves() {
        let mut config = AppConfig::default();
        config.storage.stores.epic = Some(PathBuf::from("/mnt/epic"));
        assert_eq!(
            apply(
                Control::Storage(StorageAction::Clear(StorageTarget::Store(Store::Epic))),
                &mut config,
            ),
            Intent::Save
        );
        assert_eq!(config.storage.stores.get(Store::Epic), None);
    }

    #[test]
    fn the_storage_edit_control_asks_for_the_keyboard_without_changing_the_config() {
        let mut config = AppConfig::default();
        let before = config.clone();
        assert_eq!(
            apply(
                Control::Storage(StorageAction::Edit(StorageTarget::Default)),
                &mut config,
            ),
            Intent::EditStorage(StorageEdit::Destination(StorageTarget::Default))
        );
        assert_eq!(config, before, "opening the keyboard changes nothing yet");

        // The Add cell asks for the keyboard too, in "new root" mode.
        assert_eq!(
            apply(Control::Storage(StorageAction::AddRoot), &mut config),
            Intent::EditStorage(StorageEdit::NewRoot)
        );
        assert_eq!(config, before);
    }

    #[test]
    fn the_storage_remove_control_drops_a_root_and_saves() {
        let mut config = AppConfig::default();
        config.storage.add_library_root(PathBuf::from("/mnt/games"));
        config.storage.add_library_root(PathBuf::from("/mnt/other"));

        assert_eq!(
            apply(Control::Storage(StorageAction::RemoveRoot(0)), &mut config),
            Intent::Save
        );
        assert_eq!(
            config.storage.library_roots(),
            [PathBuf::from("/mnt/other")]
        );
    }

    #[test]
    fn every_storage_cell_joins_the_trap_free_graph() {
        // The section's own cells and the screen's cells are one list: every
        // storage action is drawn and reachable, including the extra-root
        // cells once a root is registered.
        let mut config = AppConfig::default();
        config.storage.add_library_root(PathBuf::from("/mnt/games"));
        let cells_snapshot = cells(&config.storage);

        for target in StorageTarget::ALL {
            for cell in [
                Control::Storage(StorageAction::Edit(target)),
                Control::Storage(StorageAction::Clear(target)),
            ] {
                assert!(cells_snapshot.contains(&cell), "{cell:?} is not drawn");
                assert!(index_of(&config.storage, cell) < cells_snapshot.len());
            }
        }
        for cell in [
            Control::Storage(StorageAction::AddRoot),
            Control::Storage(StorageAction::RemoveRoot(0)),
        ] {
            assert!(cells_snapshot.contains(&cell), "{cell:?} is not drawn");
        }

        let storage_cells: Vec<Control> = cells_snapshot
            .into_iter()
            .filter(|control| matches!(control, Control::Storage(_)))
            .collect();
        assert_eq!(
            storage_cells.len(),
            storage_section::cells(&config.storage).len(),
            "the screen and the section describe the same cells"
        );
    }

    #[test]
    fn a_removed_root_shrinks_the_focus_graph_by_one_cell() {
        let mut config = AppConfig::default();
        config.storage.add_library_root(PathBuf::from("/mnt/games"));
        config.storage.add_library_root(PathBuf::from("/mnt/other"));
        let before = cells(&config.storage).len();

        apply(Control::Storage(StorageAction::RemoveRoot(0)), &mut config);

        assert_eq!(
            cells(&config.storage).len(),
            before - 1,
            "the focus graph follows the roots, so a removed root leaves no dead cell"
        );
    }

    #[test]
    fn a_committed_destination_survives_the_config_file() {
        let mut config = AppConfig::default();
        storage_section::commit(
            &mut config.storage,
            StorageTarget::Store(Store::Gog),
            "/mnt/huge/gog",
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        config.save(&path).unwrap();
        let (loaded, _) = AppConfig::load(&path);

        assert_eq!(
            loaded.storage.stores.get(Store::Gog),
            Some(Path::new("/mnt/huge/gog")),
            "a restart reads the destination back"
        );
    }

    #[test]
    fn the_focused_storage_row_resolves_to_its_target() {
        // The pad's `Search` types a folder only when the focus is on a storage
        // cell that types something; this is the lookup it uses.
        let config = AppConfig::default();
        let edit = index_of(
            &config.storage,
            Control::Storage(StorageAction::Edit(StorageTarget::Store(Store::Epic))),
        );
        assert_eq!(
            storage_edit_at(edit, &config.storage),
            Some(StorageEdit::Destination(StorageTarget::Store(Store::Epic)))
        );
        let clear = index_of(
            &config.storage,
            Control::Storage(StorageAction::Clear(StorageTarget::Store(Store::Amazon))),
        );
        assert_eq!(
            storage_edit_at(clear, &config.storage),
            None,
            "a Clear cell is not a typing target"
        );
        // The Add cell types a new root.
        let add = index_of(&config.storage, Control::Storage(StorageAction::AddRoot));
        assert_eq!(
            storage_edit_at(add, &config.storage),
            Some(StorageEdit::NewRoot)
        );
        let theme = index_of(&config.storage, Control::Shell(Shell::Desktop));
        assert_eq!(storage_edit_at(theme, &config.storage), None);
    }
}
