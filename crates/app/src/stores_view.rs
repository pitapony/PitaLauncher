//! The Stores screen: one row per CLI store, and what each needs.
//!
//! The rows come from `stores::status` (framework-free): whether the store's CLI
//! is on `PATH`, its version, the signed-in account and, on request, the game
//! counts. The probe runs each CLI, so it happens on its own thread and lands
//! back here over a channel; the screen renders whatever the last probe found.
//!
//! A signed-out store can be signed in here: the row's button starts the store's
//! own CLI over [`crate::auth`], which streams what the CLI says into the
//! terminal panel and lets the person paste the one line it asks for. Nothing on
//! this screen types an account password or holds a token — the CLI does that,
//! and this is only the PTY in front of it.
//!
//! The layout follows the Penpot "Stores" board: a full-width intro row (page
//! title and the three workspace actions), then a two-column workspace — the
//! store list on the left and the pinned "Store support" card on the right.
//! The controller/keyboard focus graph keeps its original cell order: the three
//! top actions, the Install store support button (now in the right card), then
//! one cell per store row.

use std::thread;

use dioxus::prelude::*;
use futures_channel::mpsc::UnboundedSender;
use pitagames_core::Store;
use pitagames_core::i18n::t;
use pitagames_net::HttpFetcher;
use pitagames_stores::cli::CliOptions;
use pitagames_stores::status::{self, RowState, SessionState, StoreStatusReport};
use pitagames_stores::sync::{Backends, StoreLibrary};
use pitagames_stores::tools as store_tools;

use crate::View;
use crate::auth;
use crate::channel::Channel;
use crate::copy::CopyButton;
use crate::focus::{self, ActionChannel};
use crate::library::Library;
use crate::store_sync;
use crate::terminal::{
    self, Terminal, TerminalChannel, TerminalEvent, TerminalInputs, TerminalStatus,
};
use crate::tools_install::{self, InstallChannel, InstallStatus, ToolVerdict, ToolsInstall};
use pitagames_input::Action;

/// A finished probe: the rows and the `list` flag they were fetched with.
type ProbeReply = (bool, Vec<StoreStatusReport>);

/// A finished library sync: what each store's CLI reported.
type SyncReply = Vec<(Store, StoreLibrary)>;

/// The CLI options the status probe and the library sync use: transcripts under
/// the data dir, ordinary timeouts, and the managed store tools on `PATH`.
fn cli_options() -> CliOptions {
    CliOptions {
        log_dir: pitagames_core::paths::logs_dir(),
        ..CliOptions::default()
    }
    .with_store_tools()
}

/// The CLI options a sign-in uses: no idle timeout, because the person is in a
/// browser, and the driver's auth hard cap.
fn auth_options() -> CliOptions {
    CliOptions {
        log_dir: pitagames_core::paths::logs_dir(),
        ..CliOptions::interactive()
    }
    .with_store_tools()
}

/// Probe every store on a worker thread. A CLI run can take seconds, so it must
/// never run on the render thread.
fn start_probe(sender: UnboundedSender<ProbeReply>, list: bool) {
    let spawned = thread::Builder::new()
        .name("pitagames-store-status".to_string())
        .spawn(move || {
            let reports = status::stores(&cli_options(), list);
            // A closed receiver only means the screen is gone.
            let _ = sender.unbounded_send((list, reports));
        });

    if let Err(error) = spawned {
        eprintln!("[pitagames] store status probe could not start: {error}");
    }
}

/// Fetch every store's library on a worker thread.
///
/// The merge and the write are async SQLite work, so they stay in the drain
/// future; this half only runs the CLIs, which block.
fn start_sync(sender: UnboundedSender<SyncReply>) {
    let spawned = thread::Builder::new()
        .name("pitagames-store-sync".to_string())
        .spawn(move || {
            let backends = Backends::new();
            let fetched = store_sync::fetch(&backends, &cli_options(), &status::CLI_STORES);
            let _ = sender.unbounded_send(fetched);
        });

    if let Err(error) = spawned {
        eprintln!("[pitagames] store sync could not start: {error}");
    }
}

/// One row in the Store support card: a pinned tool, its role and whether the
/// launcher can run it right now.
#[derive(Clone, PartialEq)]
struct PinnedToolRow {
    /// The registry name (`legendary`, `nile`, `gogdl`).
    tool: String,
    /// The program name and pinned version as the user reads them.
    program: String,
    /// The pinned release tag.
    tag: String,
    /// Either the exact pinned copy is on disk under `tools/`, or the status
    /// probe found the program on `PATH`.
    installed: bool,
    /// The store role line ("Epic's client").
    role: &'static str,
    /// An optional extra note under the role.
    note: Option<&'static str>,
}

/// Snapshot the pinned store tools, in the order the support card shows them
/// (legendary, gogdl, nile, then any user-added pin).
///
/// The registry is the shipped pin file with the user override merged over it;
/// a malformed user override falls back to the shipped pins so the card still
/// lists the tools the Install button manages. A tool counts as installed when
/// its managed copy is on disk or when the latest store probe resolved the
/// program on `PATH`.
fn pinned_tool_rows(reports: Option<&[StoreStatusReport]>) -> Vec<PinnedToolRow> {
    let registry = store_tools::Registry::effective(store_tools::default_user_path().as_deref())
        .unwrap_or_else(|_| store_tools::Registry::shipped());
    let states = store_tools::default_dir()
        .map(|dir| store_tools::status(&dir, &registry))
        .unwrap_or_default();
    let reports = reports.unwrap_or(&[]);
    let mut rows: Vec<PinnedToolRow> = registry
        .tools
        .iter()
        .map(|pin| {
            let managed = states
                .iter()
                .any(|state| state.tool == pin.tool && state.installed);
            let on_path = reports.iter().any(|report| {
                report
                    .tools
                    .iter()
                    .any(|tool| tool.program == pin.program && tool.is_ready())
            });
            let (role, note) = tool_role(&pin.tool);
            PinnedToolRow {
                tool: pin.tool.clone(),
                program: pin.program.clone(),
                tag: pin.tag.clone(),
                installed: managed || on_path,
                role,
                note,
            }
        })
        .collect();
    rows.sort_by_key(|row| match row.tool.as_str() {
        "legendary" => 0,
        "gogdl" => 1,
        "nile" => 2,
        _ => 3,
    });
    rows
}

/// The user-facing role and optional note for a pinned tool.
fn tool_role(tool: &str) -> (&'static str, Option<&'static str>) {
    match tool {
        "legendary" => (t("penpot.stores.tool_legendary"), None),
        "gogdl" => (t("penpot.stores.tool_gogdl"), None),
        "nile" => (
            t("penpot.stores.tool_nile"),
            Some(t("penpot.stores.tool_nile_note")),
        ),
        _ => ("", None),
    }
}

/// Props for the Stores screen.
#[derive(Props, Clone, PartialEq)]
pub struct StoresViewProps {
    /// The grid's library, so a finished sync can add its rows without a restart.
    pub library: Signal<Option<Library>>,
    /// Where the synced rows are written.
    pub db: Signal<Option<pitagames_db::Db>>,
    /// The app's one input pump posts this screen's actions here.
    pub actions: ActionChannel,
}

/// The Stores screen.
#[allow(non_snake_case)]
pub fn StoresView(props: StoresViewProps) -> Element {
    let mut rows = use_signal(|| None::<Vec<StoreStatusReport>>);
    let mut pending = use_signal(|| true);
    let mut counts = use_signal(|| false);
    let mut syncing = use_signal(|| false);
    let mut sync_message = use_signal(String::new);
    let mut sync_problems = use_signal(Vec::<String>::new);
    // The one sign-in terminal: what the running CLI said, and the handle that
    // types back into it. `auth_store` remembers which store started the run, so
    // its row can show `signing in…` while it is live.
    let mut auth_state = use_signal(|| None::<Terminal>);
    let mut auth_inputs = use_signal(|| None::<TerminalInputs>);
    let mut auth_store = use_signal(|| None::<Store>);
    let mut auth_text = use_signal(String::new);
    // The one-click "Install store support" run: its progress, the per-tool
    // verdict and the transcript path. `None` until the user asks.
    let mut tools_state = use_signal(|| None::<ToolsInstall>);
    // Set only when the run cannot even start (no data dir, a bad user pin file).
    let tools_notice = use_signal(String::new);

    let mut session = crate::context::use_session();
    let actions = props.actions;
    let screen_focus = focus::use_focus();

    let probes = use_hook(Channel::<ProbeReply>::new);
    let syncs = use_hook(Channel::<SyncReply>::new);
    let auth_channel = use_hook(TerminalChannel::new);
    let auth_events = use_signal(|| Some(auth_channel.sender()));
    let tools_channel = use_hook(InstallChannel::new);
    let db_state = props.db;
    let mut library_state = props.library;

    // The support card's pinned rows: recomputed when the probe answer changes,
    // so a newly installed tool flips to `Installed` without a restart.
    let tool_rows = use_memo(move || pinned_tool_rows(rows().as_deref()));

    // The drain future starts the first probe, then renders every reply.
    let drain_probes = probes.clone();
    use_future(move || {
        let drain = drain_probes.clone();
        let starter = drain_probes.clone();
        async move {
            start_probe(starter.sender(), false);
            while let Some((list, reports)) = drain.next().await {
                rows.set(Some(reports));
                counts.set(list);
                pending.set(false);
            }
        }
    });

    // The sync drain: the CLIs ran on a thread, so this half merges the answer
    // over the cache, writes it and folds the rows into the grid.
    let drain_syncs = syncs.clone();
    use_future(move || {
        let drain = drain_syncs.clone();
        async move {
            while let Some(fetched) = drain.next().await {
                let Some(db) = (*db_state.read()).clone() else {
                    syncing.set(false);
                    sync_message.set(t("stores.needs_db").to_string());
                    continue;
                };

                let (synced, problems) = store_sync::apply_all(&db, &fetched).await;

                let mut total_rows = 0;
                let mut applied = 0;
                {
                    let mut guard = library_state.write();
                    for store in &synced {
                        total_rows += store.report.rows;
                        if store.report.applied {
                            applied += 1;
                        }
                        if let Some(library) = guard.as_mut() {
                            library.apply_store_rows(&store.rows);
                        }
                    }
                }

                let mut message = t("stores.sync_summary")
                    .replace("{total}", &total_rows.to_string())
                    .replace("{applied}", &applied.to_string())
                    .replace("{stores}", &status::CLI_STORES.len().to_string());
                if !problems.is_empty() {
                    message.push_str(
                        &t("stores.sync_warnings").replace("{count}", &problems.len().to_string()),
                    );
                }
                sync_message.set(message);
                sync_problems.set(problems);
                syncing.set(false);
            }
        }
    });

    // The sign-in drain: every line lands in the terminal, and a stored session
    // re-probes the row so the badge and the counts catch up without a click.
    let drain_auth = auth_channel.clone();
    let reprobe = probes.clone();
    use_future(move || {
        let drain = drain_auth.clone();
        let reprobe = reprobe.clone();
        async move {
            while let Some(event) = drain.next().await {
                let finished = event.is_finished();
                let stored_session = {
                    let mut guard = auth_state.write();
                    match guard.as_mut() {
                        Some(terminal) => terminal.apply(&event),
                        None => false,
                    }
                };

                if stored_session {
                    pending.set(true);
                    start_probe(reprobe.sender(), false);
                }
                if finished {
                    // Drops the input handle, which stops the run's typing
                    // thread; the CLI has already exited.
                    auth_inputs.set(None);
                    auth_store.set(None);
                    auth_text.set(String::new());
                }
            }
        }
    });

    // The install drain: a run that installed something re-probes the rows so
    // the affected store reads `ready` without a restart, keeping the user's
    // current counts setting rather than forcing it off.
    let drain_tools = tools_channel.clone();
    let reprobe_tools = probes.clone();
    use_future(move || {
        let drain = drain_tools.clone();
        let reprobe = reprobe_tools.clone();
        async move {
            while let Some(event) = drain.next().await {
                let reprobe_needed = {
                    let mut guard = tools_state.write();
                    guard.as_mut().is_some_and(|state| state.apply(&event))
                };
                if reprobe_needed {
                    pending.set(true);
                    start_probe(reprobe.sender(), counts());
                }
            }
        }
    });

    let refresh_probes = probes.clone();
    let counts_probes = probes.clone();
    let sync_starter = syncs.clone();

    let loaded = rows();
    let pinned_tools: Vec<PinnedToolRow> = (*tool_rows.read()).clone();
    let is_pending = pending();
    let show_counts = counts();
    let is_syncing = syncing();
    let message = sync_message();
    let problems = sync_problems();
    let terminal = auth_state.read().clone();
    let typed = auth_text();
    let awaiting_input = terminal
        .as_ref()
        .is_some_and(|state| state.prompt().is_some());
    let placeholder = if awaiting_input {
        t("stores.paste_placeholder")
    } else {
        t("stores.waiting_browser")
    };

    // The Stores screen's action drain. The app's one pump posts here; this
    // screen owns its own graph. Without the modal the cells are the four top
    // actions (refresh, counts, sync, install store support) followed by one
    // cell per store row; with the modal open they are its Cancel/Close and Send
    // buttons. Back leaves the screen (or closes the modal when one is open).
    let action_probes = probes.clone();
    let action_syncs = syncs.clone();
    let action_tools = tools_channel.clone();
    use_future(move || {
        let channel = actions.clone();
        let probes = action_probes.clone();
        let syncs = action_syncs.clone();
        let tools = action_tools.clone();
        async move {
            while let Some(action) = channel.next().await {
                if session.read().view() != View::Stores {
                    continue;
                }
                let modal_open = auth_state.read().is_some();
                if modal_open {
                    let running = auth_state.read().as_ref().is_some_and(|t| t.running());
                    let count = if running { 2 } else { 1 };
                    match action {
                        Action::Back => {
                            session.write().set_text_focused(false);
                            cancel_or_close_auth(auth_state, auth_inputs, auth_text);
                        }
                        action if action.is_navigation() => {
                            screen_focus.move_focus(action, count, 1);
                        }
                        Action::Confirm => match screen_focus.index() {
                            Some(0) => {
                                session.write().set_text_focused(false);
                                cancel_or_close_auth(auth_state, auth_inputs, auth_text);
                            }
                            Some(1) if running => submit_auth_line(auth_inputs, auth_text),
                            _ => {}
                        },
                        _ => {}
                    }
                    continue;
                }

                let reports = (*rows.read()).clone().unwrap_or_default();
                let count = 4 + reports.len();
                match action {
                    Action::Back => session.write().set_view(View::Library),
                    action if action.is_navigation() => {
                        screen_focus.move_focus(action, count, 1);
                    }
                    Action::Confirm => match screen_focus.index() {
                        Some(0) => {
                            pending.set(true);
                            start_probe(probes.sender(), counts());
                        }
                        Some(1) => {
                            let next = !counts();
                            pending.set(true);
                            start_probe(probes.sender(), next);
                        }
                        Some(2) => {
                            syncing.set(true);
                            sync_message.set(String::new());
                            sync_problems.set(Vec::new());
                            start_sync(syncs.sender());
                        }
                        Some(3) => {
                            // Guard exactly as the button is guarded: a second
                            // Confirm while a run is in flight must not replace
                            // the state and spawn a second worker.
                            let running = tools_state
                                .read()
                                .as_ref()
                                .is_some_and(ToolsInstall::running);
                            if !running {
                                start_tools_install(tools_state, &tools, tools_notice);
                            }
                        }
                        Some(index) if index >= 4 => {
                            if let Some(report) = reports.get(index - 4) {
                                start_sign_in(
                                    report.store,
                                    auth_state,
                                    auth_inputs,
                                    auth_store,
                                    auth_events,
                                );
                                screen_focus.set(Some(0));
                            }
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
        }
    });

    // Focus rings for the four top actions and the modal's two buttons. The
    // row rings are computed by `StoreRow` from its own cell index. Reading
    // `screen_focus` here subscribes the render to a move, so the ring repaints
    // without a click.
    let refresh_ring = focus::ring_style(screen_focus.index() == Some(0));
    let counts_ring = focus::ring_style(screen_focus.index() == Some(1));
    let sync_ring = focus::ring_style(screen_focus.index() == Some(2));
    let install_ring = focus::ring_style(screen_focus.index() == Some(3));
    let cancel_ring = focus::ring_style(screen_focus.index() == Some(0));
    let send_ring = focus::ring_style(screen_focus.index() == Some(1));
    let install_channel_click = tools_channel.clone();
    // The install run's state, `None` until the user asks — so nothing is
    // fetched or shown on startup. Reading it here subscribes the render.
    let install_state = tools_state.read().clone();
    let install_running = install_state.as_ref().is_some_and(ToolsInstall::running);
    let install_failed = install_state
        .as_ref()
        .is_some_and(|state| state.status() == &InstallStatus::Failed);
    let install_notice = tools_notice();
    let header_status = if is_syncing {
        t("stores.syncing")
    } else if is_pending {
        t("stores.checking")
    } else if loaded.is_some() {
        t("penpot.stores.checked_just_now")
    } else {
        t("stores.checking")
    };

    rsx! {
        div {
            style: "position:relative;display:flex;flex-direction:column;gap:24px;padding:24px calc(64px * var(--ui-scale, 1)) 40px;box-sizing:border-box;width:100%;",

            // Intro row: page title + subtitle on the left, the three
            // workspace actions on the right.
            div {
                style: "display:flex;align-items:flex-end;justify-content:space-between;gap:24px;flex-wrap:wrap;",
                div {
                    style: "display:flex;flex-direction:column;gap:10px;min-width:0;flex:1 1 420px;",
                    h1 {
                        style: "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);",
                        {t("stores.title")}
                    }
                    p {
                        style: "margin:0;font-family:var(--font-body);font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);",
                        "title": t("stores.description"),
                        {t("penpot.stores.description")}
                    }
                }
                div {
                    style: "display:flex;align-items:center;justify-content:flex-end;gap:12px;flex-wrap:wrap;",
                    button {
                        disabled: is_pending,
                        onclick: move |_| {
                            pending.set(true);
                            start_probe(refresh_probes.sender(), show_counts);
                        },
                        style: "{outlined_pill(!is_pending)}{refresh_ring}",
                        {t("action.refresh")}
                    }
                    button {
                        disabled: is_pending,
                        onclick: move |_| {
                            let next = !show_counts;
                            pending.set(true);
                            start_probe(counts_probes.sender(), next);
                        },
                        style: "{outlined_pill(!is_pending)}{counts_ring}",
                        {if show_counts { t("stores.hide_counts") } else { t("stores.show_counts") }}
                    }
                    button {
                        disabled: is_syncing,
                        onclick: move |_| {
                            syncing.set(true);
                            sync_message.set(String::new());
                            sync_problems.set(Vec::new());
                            start_sync(sync_starter.sender());
                        },
                        style: "{cream_pill(!is_syncing)}{sync_ring}",
                        {t("stores.sync")}
                    }
                }
            }

            // Two-column workspace: the store list and the store support card.
            div {
                style: "display:flex;align-items:stretch;gap:32px;flex-wrap:wrap;",

                // Left card: "Your stores".
                div {
                    style: "flex:2.4 1 560px;min-width:0;min-height:clamp(420px, 70vh, 740px);box-sizing:border-box;display:flex;flex-direction:column;gap:16px;padding:24px;border-radius:24px;background:var(--card);border:1px solid var(--border);",
                    div {
                        style: "display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;",
                        h2 {
                            style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                            {t("penpot.stores.your_stores")}
                        }
                        span {
                            style: "font-size:var(--text-caption);font-weight:500;line-height:1.3;color:var(--text-muted);",
                            "{header_status}"
                        }
                    }

                    if !message.is_empty() {
                        div {
                            style: "display:flex;flex-direction:column;gap:4px;padding:12px 16px;border-radius:16px;background:var(--raised);border:1px solid var(--border);color:var(--text-secondary);font-size:var(--text-caption);line-height:1.5;overflow-wrap:anywhere;",
                            span { "{message}" }
                        }
                    }

                    for problem in problems.iter().take(3) {
                        div {
                            key: "{problem}",
                            style: "padding:10px 14px;border-radius:12px;background:#2a2420;border:1px solid #4a3a2a;color:#e0b090;font-size:var(--text-caption);line-height:1.5;overflow-wrap:anywhere;",
                            "{problem}"
                        }
                    }

                    if let Some(reports) = loaded {
                        div {
                            style: "display:flex;flex-direction:column;gap:12px;",
                            for (row_index, report) in reports.iter().enumerate() {
                                StoreRow {
                                    key: "{report.store.as_str()}",
                                    report: report.clone(),
                                    focused: screen_focus.index() == Some(4 + row_index),
                                    focus: screen_focus,
                                    auth: auth_state,
                                    auth_inputs,
                                    auth_store,
                                    auth_events,
                                }
                            }
                        }
                        span {
                            style: "margin-top:auto;padding-top:4px;font-size:var(--text-caption);font-weight:500;line-height:1.5;color:var(--text-muted);",
                            "title": t("stores.auth_hint"),
                            {t("penpot.stores.sync_note")}
                        }
                    } else {
                        div {
                            style: "padding:40px 0;color:var(--text-muted);font-size:var(--text-body);",
                            {t("stores.checking_clients")}
                        }
                    }
                }

                // Right card: "Store support".
                div {
                    style: "flex:1 1 340px;max-width:520px;min-width:0;min-height:clamp(420px, 70vh, 740px);box-sizing:border-box;display:flex;flex-direction:column;justify-content:space-between;gap:24px;padding:24px;border-radius:24px;background:var(--card);border:1px solid var(--border);",
                    div {
                        style: "display:flex;flex-direction:column;gap:16px;min-width:0;",
                        div {
                            style: "display:flex;flex-direction:column;gap:4px;",
                            h2 {
                                style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                {t("stores.tools_title")}
                            }
                            span {
                                style: "font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);",
                                {t("stores.tools_hint")}
                            }
                        }

                        div {
                            style: "display:flex;flex-direction:column;gap:8px;",
                            for (index, tool) in pinned_tools.iter().enumerate() {
                                div {
                                    key: "{index}",
                                    style: "display:flex;align-items:center;justify-content:space-between;gap:12px;padding:12px 16px;border-radius:16px;background:var(--raised);",
                                    div {
                                        style: "display:flex;flex-direction:column;gap:2px;min-width:0;",
                                        span {
                                            style: "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);overflow-wrap:anywhere;",
                                            "{tool.program} {tool.tag}"
                                        }
                                        if !tool.role.is_empty() {
                                            span {
                                                style: "font-size:var(--text-caption);font-weight:500;line-height:1.3;color:var(--text-muted);",
                                                "{tool.role}"
                                            }
                                        }
                                        if let Some(note) = tool.note {
                                            span {
                                                style: "font-size:var(--text-caption);font-weight:500;line-height:1.3;color:var(--text-muted);",
                                                "{note}"
                                            }
                                        }
                                    }
                                    span {
                                        style: if tool.installed { "flex:none;font-size:var(--text-caption);font-weight:600;line-height:1.3;white-space:nowrap;color:var(--text-muted);" } else { "flex:none;font-size:var(--text-caption);font-weight:600;line-height:1.3;white-space:nowrap;color:var(--accent);" },
                                        {if tool.installed { t("penpot.stores.tool_installed") } else { t("penpot.stores.tool_not_installed") }}
                                    }
                                }
                            }
                        }

                        if !install_notice.is_empty() {
                            div {
                                style: "padding:10px 14px;border-radius:12px;background:#2a2420;border:1px solid #4a3a2a;color:#e0b090;font-size:var(--text-caption);line-height:1.5;overflow-wrap:anywhere;",
                                "{install_notice}"
                            }
                        }

                        if let Some(install) = install_state {
                            div {
                                style: "display:flex;flex-direction:column;gap:6px;padding:14px 16px;border-radius:16px;background:var(--bg);border:1px solid var(--border);",
                                div {
                                    style: "display:flex;align-items:center;gap:10px;flex-wrap:wrap;",
                                    span {
                                        style: "font-family:var(--font-display);font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);",
                                        {t("stores.tools_title")}
                                    }
                                    if let Some(tool) = install.current() {
                                        span {
                                            style: "font-size:var(--text-caption);color:var(--accent);",
                                            {t("stores.tools_progress").replace("{tool}", tool)}
                                        }
                                    }
                                }
                                for (index, (line, ok)) in install.verdicts().iter().map(verdict_line).enumerate() {
                                    span {
                                        key: "{index}",
                                        style: if ok { "font-size:var(--text-caption);color:var(--text-secondary);overflow-wrap:anywhere;" } else { "font-size:var(--text-caption);color:var(--warning);overflow-wrap:anywhere;" },
                                        "{line}"
                                    }
                                }
                                if let Some(message) = install.error() {
                                    span {
                                        style: "font-size:var(--text-caption);color:var(--warning);overflow-wrap:anywhere;",
                                        "{message}"
                                    }
                                } else if !install.running() || !install.planned().is_empty() {
                                    span {
                                        style: "font-size:var(--text-caption);color:var(--text-secondary);",
                                        {install_summary(&install)}
                                    }
                                }
                                if install.status() == &InstallStatus::Failed {
                                    span {
                                        style: "font-size:var(--text-caption);color:var(--warning);line-height:1.5;",
                                        {t("stores.tools_failed_summary")}
                                    }
                                }
                                if let Some(log) = install.log() {
                                    span {
                                        style: "font-size:var(--text-micro);color:var(--text-muted);overflow-wrap:anywhere;",
                                        {t("stores.transcript").replace("{path}", &log.display().to_string())}
                                    }
                                }
                            }
                        }
                    }

                    // Footer: safe-to-repeat note, the primary install action
                    // (focus cell 3) and the sign-in privacy note.
                    div {
                        style: "display:flex;flex-direction:column;gap:12px;",
                        span {
                            style: "font-size:var(--text-caption);font-weight:500;line-height:1.45;color:var(--text-muted);",
                            {t("penpot.stores.install_note")}
                        }
                        button {
                            disabled: install_running,
                            onclick: move |_| start_tools_install(tools_state, &install_channel_click, tools_notice),
                            style: "{install_button_style(!install_running)}{install_ring}",
                            {if install_running { t("stores.tools_installing") } else if install_failed { t("stores.tools_retry") } else { t("stores.tools_install") }}
                        }
                        span {
                            style: "font-size:var(--text-caption);font-weight:500;line-height:1.5;color:var(--text-muted);",
                            {t("penpot.stores.privacy_note")}
                        }
                    }
                }
            }

            if let Some(terminal) = terminal {
                div {
                    style: "position:fixed;inset:0;z-index:30;display:flex;align-items:center;justify-content:center;padding:24px;box-sizing:border-box;background:rgba(8,8,12,0.72);",

                    div {
                        style: "width:720px;max-width:92vw;max-height:92vh;overflow:auto;display:flex;flex-direction:column;gap:16px;padding:24px;box-sizing:border-box;border-radius:24px;background:var(--card);border:1px solid var(--border);box-shadow:0 24px 60px rgba(0,0,0,0.5);",

                        div {
                            style: "display:flex;align-items:center;gap:10px;flex-wrap:wrap;",
                            span {
                                style: "font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                {t("stores.sign_in_title").replace("{store}", terminal.title())}
                            }
                            span {
                                style: "padding:4px 12px;border-radius:999px;font-size:var(--text-caption);font-weight:600;line-height:1.3;text-transform:capitalize;white-space:nowrap;background:{status_background(terminal.status())};color:var(--text);",
                                "{status_label(terminal.status())}"
                            }
                            button {
                                onclick: move |_| {
                                    if terminal.running() {
                                        // Ask the CLI to stop; the run then
                                        // reports itself as cancelled and the
                                        // panel switches to Close.
                                        if let Some(inputs) = auth_inputs.read().as_ref() {
                                            inputs.cancel();
                                        }
                                    } else {
                                        session.write().set_text_focused(false);
                                        auth_inputs.set(None);
                                        auth_state.set(None);
                                        auth_text.set(String::new());
                                    }
                                },
                                style: "margin-left:auto;{outlined_pill(true)}{cancel_ring}",
                                {if terminal.running() { t("action.cancel") } else { t("action.close") }}
                            }
                        }

                        div {
                            style: "height:240px;overflow-y:auto;display:flex;flex-direction:column-reverse;gap:3px;padding:12px 14px;box-sizing:border-box;border-radius:16px;background:var(--bg);border:1px solid var(--border);font-family:monospace;font-size:var(--text-micro);line-height:1.5;color:var(--text-secondary);user-select:text;",
                            // Newest first inside a reversed column: the last
                            // line sits at the bottom and stays in view.
                            for (index, line) in terminal.lines().iter().rev().enumerate() {
                                div {
                                    key: "{index}",
                                    style: "white-space:pre-wrap;overflow-wrap:anywhere;",
                                    "{line}"
                                }
                            }
                        }

                        if let Some(hint) = terminal.prompt() {
                            span {
                                style: "font-size:var(--text-caption);color:var(--warning);line-height:1.5;",
                                "{hint}"
                            }
                        }

                        if terminal.running() {
                            div {
                                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                                input {
                                    placeholder: "{placeholder}",
                                    value: "{typed}",
                                    oninput: move |event| auth_text.set(event.value()),
                                    onfocus: move |_| session.write().set_text_focused(true),
                                    onblur: move |_| session.write().set_text_focused(false),
                                    onkeydown: move |event| {
                                        if event.key() != Key::Enter {
                                            return;
                                        }
                                        submit_auth_line(auth_inputs, auth_text);
                                    },
                                    style: "flex:1 1 240px;min-width:0;min-height:var(--hit-min);box-sizing:border-box;padding:8px 14px;border-radius:12px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:monospace;font-size:var(--text-caption);outline:none;",
                                }
                                button {
                                    onclick: move |_| submit_auth_line(auth_inputs, auth_text),
                                    style: "{pink_pill(true)}{send_ring}",
                                    {t("stores.send")}
                                }
                            }
                        }

                        div {
                            style: "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;font-size:var(--text-micro);color:var(--text-muted);",
                            if let Some(log) = terminal.log() {
                                span { {t("stores.transcript").replace("{path}", &log.display().to_string())} }
                            }
                            span {
                                style: "margin-left:auto;",
                                {t("stores.client_stores_session")}
                            }
                        }
                    }
                }
            }
        }
    }
}

/// Send the typed line to the running CLI, if there is one.
///
/// Only called when the terminal is running, so a stale click (the button of a
/// finished run) is a no-op rather than a write into nothing.
fn submit_auth_line(auth_inputs: Signal<Option<TerminalInputs>>, mut auth_text: Signal<String>) {
    let Some(inputs) = (*auth_inputs.read()).clone() else {
        return;
    };
    let text = auth_text.read().trim().to_string();
    if text.is_empty() {
        return;
    }
    if inputs.answer(&text) {
        // The CLI echoes the line itself, so nothing is added here.
        auth_text.set(String::new());
    }
}

/// Cancel a running sign-in, or close a finished one.
///
/// The terminal's Cancel button and the controller's Back/Confirm both land
/// here, so a running CLI is asked to stop and a finished panel is dismissed
/// without leaving a dead handle behind.
fn cancel_or_close_auth(
    mut auth_state: Signal<Option<Terminal>>,
    mut auth_inputs: Signal<Option<TerminalInputs>>,
    mut auth_text: Signal<String>,
) {
    let running = auth_state
        .read()
        .as_ref()
        .is_some_and(|terminal| terminal.running());
    if running {
        if let Some(inputs) = auth_inputs.read().as_ref() {
            inputs.cancel();
        }
    } else {
        auth_inputs.set(None);
        auth_state.set(None);
        auth_text.set(String::new());
    }
}

/// Start a store's sign-in from a controller or keyboard action.
///
/// The row's button does the same steps; this is the one copy the action drain
/// calls so a controller cannot start a run the pointer could not.
fn start_sign_in(
    store: Store,
    mut auth_state: Signal<Option<Terminal>>,
    mut auth_inputs: Signal<Option<TerminalInputs>>,
    mut auth_store: Signal<Option<Store>>,
    auth_events: Signal<Option<UnboundedSender<TerminalEvent>>>,
) {
    let Some(sender) = (*auth_events.read()).clone() else {
        return;
    };
    let run = terminal::next_run();
    let inputs = auth::spawn(run, store, auth_options(), sender);
    auth_inputs.set(Some(inputs));
    auth_store.set(Some(store));
    auth_state.set(Some(Terminal::new(run, store_label(store))));
}

/// Start the one-click store-support install from a controller or keyboard
/// action.
///
/// The top action button does the same steps; this is the one copy the action
/// drain calls, so a controller cannot start a run the pointer could not. The
/// pins are the shipped registry with the user override merged over it, the
/// fetcher is the app's production HTTP client, and the transcript lands beside
/// the other launcher logs. It starts only here — never on startup.
fn start_tools_install(
    mut tools_state: Signal<Option<ToolsInstall>>,
    channel: &InstallChannel,
    mut tools_notice: Signal<String>,
) {
    let Some(dir) = store_tools::default_dir() else {
        tools_notice.set(t("stores.tools_no_data_dir").to_string());
        return;
    };
    let registry =
        match store_tools::Registry::effective(store_tools::default_user_path().as_deref()) {
            Ok(registry) => registry,
            Err(error) => {
                tools_notice.set(error.to_string());
                return;
            }
        };
    tools_notice.set(String::new());
    let run = tools_install::next_run();
    tools_state.set(Some(ToolsInstall::new(run)));
    tools_install::spawn(tools_install::InstallRequest {
        run,
        dir,
        registry,
        fetcher: Box::new(HttpFetcher::new()),
        log_dir: pitagames_core::paths::logs_dir(),
        events: channel.sender(),
    });
}

/// The display line for one tool's verdict, and whether it succeeded.
fn verdict_line(verdict: &ToolVerdict) -> (String, bool) {
    match verdict {
        ToolVerdict::Installed { .. } => (
            t("stores.tools_installed_tool")
                .replace("{tool}", verdict.tool())
                .replace("{tag}", verdict.tag().unwrap_or_default()),
            true,
        ),
        ToolVerdict::AlreadyInstalled { .. } => (
            t("stores.tools_already")
                .replace("{tool}", verdict.tool())
                .replace("{tag}", verdict.tag().unwrap_or_default()),
            true,
        ),
        ToolVerdict::Failed { .. } => (
            t("stores.tools_failed_tool")
                .replace("{tool}", verdict.tool())
                .replace("{message}", verdict.message().unwrap_or_default()),
            false,
        ),
    }
}

/// The one-line summary under the run's verdicts.
///
/// The total is the run's plan of every pinned tool, so while one is still in
/// flight the line already reads `1 of 3` rather than counting up from nothing.
fn install_summary(state: &ToolsInstall) -> String {
    let total = state.planned().len();
    if total == 0 {
        return t("stores.tools_none").to_string();
    }
    let installed = state
        .verdicts()
        .iter()
        .filter(|verdict| verdict.installed())
        .count();
    t("stores.tools_summary")
        .replace("{installed}", &installed.to_string())
        .replace("{total}", &total.to_string())
}

fn status_label(status: &TerminalStatus) -> &'static str {
    match status {
        TerminalStatus::Running => t("stores.running"),
        TerminalStatus::Succeeded => t("stores.signed_in"),
        TerminalStatus::Failed(_) => t("stores.failed"),
        TerminalStatus::Cancelled => t("stores.cancelled"),
    }
}

fn status_background(status: &TerminalStatus) -> &'static str {
    match status {
        TerminalStatus::Running => "#2c3a56",
        TerminalStatus::Succeeded => "#2e4a34",
        TerminalStatus::Failed(_) => "#4a2a2a",
        TerminalStatus::Cancelled => "#2c2c38",
    }
}

fn store_label(store: Store) -> &'static str {
    match store {
        Store::Epic => t("store.epic"),
        Store::Amazon => t("store.amazon"),
        Store::Gog => t("store.gog"),
        Store::Steam => t("store.steam"),
        Store::Local => t("store.local"),
    }
}

/// The store name the Penpot row title shows: the product name where the
/// catalog has one, falling back to the generic store label.
fn store_display_name(store: Store) -> &'static str {
    match store {
        Store::Epic => t("penpot.stores.epic_name"),
        Store::Amazon => t("penpot.stores.amazon_name"),
        other => store_label(other),
    }
}

/// One store's card: tools, session, counts and what it needs.
#[derive(Props, Clone, PartialEq)]
struct StoreRowProps {
    report: StoreStatusReport,
    /// Whether this row's cell is the screen's focused cell.
    focused: bool,
    /// The screen's focus, so the row's own Sign in button can move the ring
    /// into the modal.
    focus: focus::ScreenFocus,
    /// The sign-in terminal, so a row can show that its own run is live.
    auth: Signal<Option<Terminal>>,
    /// The running sign-in's input, which the button starts and the terminal
    /// types into.
    auth_inputs: Signal<Option<TerminalInputs>>,
    /// Which store started the live sign-in, so this row can tell whether the
    /// terminal is *its* run.
    auth_store: Signal<Option<Store>>,
    /// Where a started sign-in reports.
    auth_events: Signal<Option<UnboundedSender<TerminalEvent>>>,
}

#[allow(non_snake_case)]
fn StoreRow(props: StoreRowProps) -> Element {
    let report = props.report;
    let focused = props.focused;
    let focus = props.focus;
    let mut auth = props.auth;
    let mut auth_inputs = props.auth_inputs;
    let mut auth_store = props.auth_store;
    let auth_events = props.auth_events;
    let ring = focus::ring_style(focused);
    let state = report.state();
    let (badge, badge_color) = match state {
        RowState::Ready => (t("stores.ready"), "var(--text)"),
        RowState::CliMissing => (t("stores.not_installed"), "var(--accent)"),
        RowState::SignedOut => (t("stores.sign_in_required"), "var(--accent)"),
        RowState::Unverified => (t("stores.status_unknown"), "var(--text-muted)"),
    };

    let client_lines: Vec<String> = report
        .tools
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let prefix = if index == 0 {
                t("penpot.stores.client_prefix")
            } else {
                ""
            };
            match tool.path() {
                Some(path) => {
                    let version = tool
                        .version
                        .as_deref()
                        .map(|version| format!(" {version}"))
                        .unwrap_or_default();
                    format!("{prefix}{}{version}  ({})", tool.program, path.display())
                }
                None => format!(
                    "{prefix}{}",
                    t("stores.not_in_path").replace("{program}", &tool.program)
                ),
            }
        })
        .collect();

    let session_line = match &report.session {
        SessionState::SignedIn { account } if account.trim().is_empty() => {
            t("stores.signed_in").to_string()
        }
        SessionState::SignedIn { account } => {
            t("stores.signed_in_as").replace("{account}", account)
        }
        SessionState::SignedOut => t("stores.not_signed_in").to_string(),
        SessionState::Unknown => t("stores.session_not_checked").to_string(),
    };

    let counts_line = match (report.owned, report.installed) {
        (Some(owned), Some(installed)) => Some(
            t("stores.counts_owned_installed")
                .replace("{owned}", &owned.to_string())
                .replace("{installed}", &installed.to_string()),
        ),
        (Some(owned), None) => {
            Some(t("stores.counts_owned").replace("{owned}", &owned.to_string()))
        }
        (None, Some(installed)) => {
            Some(t("stores.counts_installed").replace("{installed}", &installed.to_string()))
        }
        (None, None) => None,
    };

    let status_line = match counts_line {
        Some(counts) => format!("{session_line} · {counts}"),
        None => session_line,
    };

    let store = report.store;
    // The CLI that owns the login is the store's first program: `legendary`,
    // `nile`, or `lgogdownloader` (never `gogdl`, which is the game runner).
    let login_cli_ready = report.tools.first().is_some_and(|tool| tool.is_ready());
    let signing_in = auth_store() == Some(store)
        && auth
            .read()
            .as_ref()
            .is_some_and(|terminal| terminal.running());
    let install_hint = (state == RowState::CliMissing).then(|| install_hint(store));

    rsx! {
        div {
            style: "display:flex;align-items:flex-start;justify-content:space-between;gap:16px;flex-wrap:wrap;padding:16px 20px;box-sizing:border-box;border-radius:16px;background:var(--bg);border:1px solid var(--border);{ring}",

            div {
                style: "display:flex;flex-direction:column;gap:8px;flex:1 1 320px;min-width:0;",

                div {
                    style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                    span {
                        style: "font-family:var(--font-display);font-size:calc(var(--text-body) * 1.25);font-weight:600;line-height:1.25;color:var(--text);",
                        "{store_display_name(store)}"
                    }
                    span {
                        style: "padding:4px 12px;border-radius:999px;font-size:var(--text-caption);font-weight:600;line-height:1.3;text-transform:capitalize;white-space:nowrap;background:var(--raised);color:{badge_color};",
                        "{badge}"
                    }
                }

                span {
                    style: "font-size:var(--text-body);font-weight:500;line-height:1.45;color:var(--text);overflow-wrap:anywhere;",
                    "{status_line}"
                }

                if let Some(hint) = install_hint {
                    span {
                        style: "font-size:var(--text-caption);font-weight:500;color:var(--warning);line-height:1.5;overflow-wrap:anywhere;",
                        "{hint}"
                    }
                }

                for (index, line) in client_lines.into_iter().enumerate() {
                    span {
                        key: "{index}",
                        style: "font-size:var(--text-caption);font-weight:500;line-height:1.45;color:var(--text-muted);overflow-wrap:anywhere;",
                        "{line}"
                    }
                }

                if state == RowState::SignedOut && login_cli_ready {
                    div {
                        style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                        code {
                            style: "padding:6px 12px;border-radius:999px;background:var(--card);border:1px solid var(--border);color:var(--text-secondary);font-size:var(--text-micro);overflow-wrap:anywhere;user-select:text;",
                            "pitagames-cli {report.store.as_str()} auth"
                        }
                        CopyButton { text: format!("pitagames-cli {} auth", report.store.as_str()) }
                    }
                }

                for problem in report.problems.clone() {
                    div {
                        key: "{problem}",
                        style: "padding:8px 12px;border-radius:12px;background:#2a2420;border:1px solid #4a3a2a;color:#e0b090;font-size:var(--text-micro);overflow-wrap:anywhere;",
                        "{problem}"
                    }
                }
            }

            if login_cli_ready {
                button {
                    disabled: signing_in,
                    onclick: move |_| {
                        let Some(sender) = (*auth_events.read()).clone() else {
                            return;
                        };
                        let run = terminal::next_run();
                        let inputs = auth::spawn(run, store, auth_options(), sender);
                        auth_inputs.set(Some(inputs));
                        auth_store.set(Some(store));
                        auth.set(Some(Terminal::new(run, store_label(store))));
                        // The modal's cells start at Cancel; the ring
                        // follows so a controller sees where it landed.
                        focus.set(Some(0));
                    },
                    style: "{outlined_pill(!signing_in)}",
                    {if signing_in { t("stores.signing_in") } else { t("stores.sign_in") }}
                }
            }
        }
    }
}

/// What to install for a store whose client is missing.
fn install_hint(store: Store) -> String {
    match store {
        Store::Epic => t("stores.epic_hint").to_string(),
        Store::Amazon => t("stores.amazon_hint").to_string(),
        Store::Gog => t("stores.gog_hint").to_string(),
        other => t("stores.generic_hint").replace("{store}", other.as_str()),
    }
}

/// An outlined pill action (Refresh, Show counts, Sign in, modal Cancel/Close).
fn outlined_pill(enabled: bool) -> &'static str {
    if enabled {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;cursor:pointer;"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;cursor:default;"
    }
}

/// The cream filled pill action (Sync libraries).
fn cream_pill(enabled: bool) -> &'static str {
    if enabled {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid transparent;background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;cursor:pointer;"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;cursor:default;"
    }
}

/// The accent pink pill (the modal's Send action).
fn pink_pill(enabled: bool) -> &'static str {
    if enabled {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid transparent;background:var(--accent);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;cursor:pointer;"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:0 22px;height:44px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;border-radius:999px;border:1px solid var(--border);background:var(--raised);color:var(--text-disabled);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;cursor:default;"
    }
}

/// The full-width pink primary action in the Store support card.
///
/// Penpot gives it a cream 3 px inner ring; disabled while a run is in flight
/// so the label reads `Installing store support…`.
fn install_button_style(enabled: bool) -> String {
    let base = "display:flex;align-items:center;justify-content:center;width:100%;height:48px;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;padding:0 24px;border-radius:999px;font-family:var(--font-body);font-size:var(--text-body);font-weight:700;";
    if enabled {
        format!(
            "{base}border:3px solid var(--sticker);background:var(--accent);color:var(--bg);cursor:pointer;"
        )
    } else {
        format!(
            "{base}border:1px solid var(--border);background:var(--raised);color:var(--text-disabled);cursor:default;"
        )
    }
}
