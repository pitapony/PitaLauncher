//! Game detail view.
//!
//! Playtime, install state and profiles come from the scan and the database;
//! the About block comes from the cached store metadata. The Runtime panel adds
//! the per-game launch configuration: the Proton choice, the compiled shim
//! profile and the Steam launch options that route the game through it.
//!
//! Layout follows the Penpot "Game detail" board: a two-column hero (16:9 art
//! plus back link, title, meta, description, actions and status hint), then a
//! Game status card beside a Recent sessions card, with the remaining panels
//! below as matching `#1e1e28` cards (24 px radius, hairline border) holding
//! nested `#110f16` rows. The console shell keeps its full-bleed hero and the
//! same panels carry on below the fold.

use std::path::PathBuf;

use dioxus::prelude::*;
use futures_channel::mpsc::UnboundedSender;

use pitagames_core::i18n::t;
use pitagames_core::ui::{AppConfig, Shell};
use pitagames_core::{AntiCheat, Game, GameId, Profile, ProtonRef};
use pitagames_db::{Db, HistoryRepository, StoredLaunch, StoredProfile};
use pitagames_platform::proton::{DiscoveryReport, ProtonInstall};
use pitagames_stores::compat_tool::CompatTool;

use crate::View;
use crate::anticheat::AnticheatView;
use crate::copy::CopyButton;
use crate::diagnostics::DiagnosticsEditor;
use crate::eac::EacView;
use crate::focus::{self, ActionChannel};
use crate::format;
use crate::game_page::{self, Badge, BadgeKind, BadgeTone, Primary};
use crate::home::store_label;
use crate::library::{GameEntry, Library};
use crate::persist;
use crate::play::{Play, PlayEvent};
use crate::relocate::{self, RelocateForm};
use crate::runtime::{self, DiagnosticsDraft, WrapperDraft};
use crate::shell;
use crate::wrappers::WrapperEditor;
use pitagames_input::Action;

/// Sessions the detail page's history card shows.
const HISTORY_ROWS: usize = 5;

/// `Db` wraps a SQLite pool and is not `PartialEq`; props only need to know
/// whether a handle exists, which is what this wrapper compares.
#[derive(Clone)]
pub struct DbHandle(pub Option<Db>);

impl PartialEq for DbHandle {
    fn eq(&self, other: &Self) -> bool {
        self.0.is_some() == other.0.is_some()
    }
}

#[derive(Props, Clone, PartialEq)]
pub struct DetailProps {
    pub entry: GameEntry,
    pub db: DbHandle,
    /// The app's one input pump posts this screen's actions here.
    pub actions: ActionChannel,
    /// Loopback URL for the header art, once it is on disk.
    pub hero: Option<String>,
    /// The Steam root the game came from; `None` disables the routing panel.
    pub steam_root: Option<PathBuf>,
    /// Proton builds discovered on this machine.
    pub proton: Option<DiscoveryReport>,
    /// Which shell the window is in: the console shell opens on a full-bleed
    /// hero, the desktop shell on the page's original chrome.
    pub shell: Signal<Shell>,
    /// Library folders a Steam install's tracker polls.
    pub libraries: Vec<PathBuf>,
    /// The whole library, so a relocate can update this game's row in memory
    /// without a re-scan (the grid and this page then re-render).
    pub library: Signal<Option<Library>>,
}

/// Which text the on-screen keyboard is editing on this page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OskField {
    /// A new launch profile's name.
    ProfileName,
    /// The game's install folder (the per-game relocate).
    InstallDir,
}

/// The detail screen for one game.
#[allow(non_snake_case)]
pub fn Detail(props: DetailProps) -> Element {
    let entry = props.entry;
    let db = props.db.0;
    let actions = props.actions;
    // The library handle, so a relocate swaps this game's row in memory (the
    // grid and this page re-render) instead of forcing a re-scan.
    let library = props.library;
    // The session handle reaches every concern handle (ADR-0027): this page
    // reads the play slot, the install queue, the Downloads board and the
    // history revision through the one seam instead of eight props fields.
    let mut session = crate::context::use_session();
    let play_signal = session.read().play();
    let play_events = session.read().play_events();
    let installs = session.read().installs();
    let install_events = session.read().install_events();
    let download_events = session.read().download_events();
    let board = session.read().downloads();
    let history_revision = session.read().history_revision();
    let screen_focus = focus::use_focus();
    let game_id = entry.game.id.clone();

    let rows = use_signal(Vec::<StoredProfile>::new);
    let mut selected = use_signal(|| None::<String>);
    let mut new_name = use_signal(String::new);
    let mut error = use_signal(String::new);
    // Per-game relocate: the field's draft, its last verdict and whether that
    // verdict is a refusal, bundled in one signal (seeded from the recorded
    // install directory).
    let mut relocate_form = use_signal(|| {
        RelocateForm::new(
            entry
                .game
                .install_dir
                .as_ref()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
        )
    });
    // The on-screen keyboard: opened by the pad's Search button while this page
    // shows, seeded from the name field, and submitted through the same
    // `create_profile` the pointer's Save button calls. The relocate field opens
    // it too, so which text is being typed is tracked here.
    let mut osk_open = use_signal(|| false);
    let mut osk = use_signal(pitagames_input::OnScreenKeyboard::new);
    let mut osk_field = use_signal(|| OskField::ProfileName);

    // Runtime panel: the profile's Proton choice and wrapper chain, the routing
    // state and the last action's message.
    let mut proton_choice = use_signal(|| ProtonRef::Auto);
    let mut wrapper_draft = use_signal(WrapperDraft::default);
    let mut diagnostics_draft = use_signal(DiagnosticsDraft::default);
    let mut runtime_message = use_signal(String::new);
    let mut routing = use_signal(|| None::<runtime::RoutingStatus>);
    // The compatibility tool Steam is (or is not) forced to use for this game.
    let mut compat = use_signal(|| None::<CompatTool>);
    // The detected/curated anti-cheat summary and its injection warning.
    let mut anticheat = use_signal(AnticheatView::pending);
    // The EAC Linux v2 readiness verdict, and the consent-gated reboot action.
    let mut eac_view = use_signal(EacView::hidden);
    let mut reboot_confirm = use_signal(|| false);
    let mut eac_message = use_signal(String::new);
    // The game's curated compat entry, for the in-game hint card's note override.
    let mut compat_entry = use_signal(|| None::<pitagames_platform::compat::CompatEntry>);
    // The host GPU detected once for the Game status card's Graphics fact.
    let mut gpu = use_signal(|| None::<pitagames_platform::gpu::GpuProfile>);

    // Load the profiles once per mounted game; the parent keys this component
    // by appid so opening another game remounts it.
    let db_future = db.clone();
    let game_future = game_id.clone();
    use_future(move || {
        let db = db_future.clone();
        let game_id = game_future.clone();
        async move {
            load_profiles(
                db,
                game_id,
                rows,
                selected,
                proton_choice,
                wrapper_draft,
                diagnostics_draft,
                error,
            )
            .await;
        }
    });

    // Read the current launch options once; the Apply buttons refresh this.
    let root_future = props.steam_root.clone();
    let app_future = entry.app_id().to_string();
    use_future(move || {
        let root = root_future.clone();
        let app_id = app_future.clone();
        async move {
            if let Some(root) = root.as_deref() {
                routing.set(Some(runtime::routing_status(root, &app_id)));
                if let Ok(tool) = runtime::read_compat(root, &app_id) {
                    compat.set(tool);
                }
            }
        }
    });

    // Anti-cheat: walk the install directory and merge the compat DB's curated
    // value. Read-only, and cheap enough to run once per game open.
    let ac_dir = entry.game.install_dir.clone();
    let ac_game = game_id.clone();
    use_future(move || {
        let dir = ac_dir.clone();
        let id = ac_game.clone();
        async move {
            let db = pitagames_platform::compat::CompatDb::load();
            let entry = db.get(&id);
            compat_entry.set(entry.cloned());
            let curated = entry
                .map(|entry| entry.anticheat)
                .unwrap_or(AntiCheat::Unknown);
            let eac_v2 = entry.is_some_and(|entry| entry.eac_v2);
            let view = crate::anticheat::summarize(dir.as_deref(), curated);
            let effective = view.kind;
            anticheat.set(view);

            // The EAC Linux v2 verdict: the curated v2 claim folded with this
            // boot's readiness. Read-only, and it never runs `eac-setup`.
            let readiness =
                pitagames_platform::eac::probe(&pitagames_platform::eac::EacProbe::host());
            eac_view.set(crate::eac::summarize(effective, eac_v2, &readiness));

            // The host GPU, read once for the status card's Graphics fact.
            // Read-only, and the same detection the Graphics screen runs.
            gpu.set(Some(pitagames_platform::gpu::detect(
                &pitagames_platform::gpu::GpuProbe::host(),
            )));
        }
    });

    // The sessions PitaGames started for this game. Reloaded on mount, and
    // whenever a session ends: reading the revision subscribes this future to
    // it, so a game played from this page fills its card in without a reload.
    let history_rows = use_signal(Vec::<StoredLaunch>::new);
    let history_db = db.clone();
    let history_game = game_id.clone();
    use_future(move || {
        let db = history_db.clone();
        let id = history_game.clone();
        async move {
            let _ = history_revision();
            load_history(db, id, history_rows).await;
        }
    });

    let title = entry.title().to_string();
    let status = entry.status_label();
    let install_status = entry.install_status();
    let install_warning = status.is_some();
    let store_fact = store_label(entry.store()).to_string();
    let playtime = format::playtime(entry.playtime());
    let now = time::OffsetDateTime::now_utc();
    let last_played = entry
        .game
        .last_played
        .map(|at| format::last_played(at, now))
        .unwrap_or_else(|| t("detail.never").to_string());
    let size = entry
        .size_bytes()
        .map(format::human_bytes)
        .unwrap_or_else(|| t("detail.unknown").to_string());
    let install_path = entry
        .game
        .install_dir
        .as_ref()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| t("detail.unknown").to_string());
    let version = entry
        .game
        .version
        .clone()
        .unwrap_or_else(|| t("detail.unknown").to_string());

    let anticheat_view = anticheat();
    let anticheat_label = anticheat_view.label.clone();
    let anticheat_warning = anticheat_view.warning.clone();
    let anticheat_evidence = anticheat_view.evidence.clone();

    // The EAC Linux v2 card: shown only for a protected game.
    let eac = eac_view();
    let eac_show = eac.show;
    let eac_label = eac.label.clone();
    let eac_message_text = eac.message.clone();
    let eac_notice = eac.notice.clone();
    let eac_missing = eac.missing.clone();
    let eac_needs_entry = eac.needs_entry;
    let eac_command = eac.command_line.clone();
    let eac_reboot = eac.reboot.clone();
    let eac_report = eac_message.read().clone();
    let reboot_confirming = reboot_confirm();

    // The Game status card's Graphics fact: the marketing name when
    // vulkaninfo reported one, paired with the detected architecture; a
    // missing detection shows no fact rather than an invented one.
    let gpu_label = gpu.read().as_ref().map(|profile| {
        let arch = profile.arch;
        if arch == pitagames_platform::gpu::GpuArch::Unknown {
            profile
                .name
                .clone()
                .unwrap_or_else(|| profile.vendor.label().to_string())
        } else {
            match &profile.name {
                Some(name) => format!("{name} · {}", arch.label()),
                None => arch.label().to_string(),
            }
        }
    });

    // Store metadata is a cache: the page renders fine without it, and the
    // grid's background refresh fills this in without a reload. The short
    // description moves to the hero's right column; the About card keeps the
    // genres and the structured facts.
    let store_metadata = entry.store_metadata().cloned();
    let hero_description = store_metadata
        .as_ref()
        .and_then(|metadata| metadata.short_description.clone());
    let metadata_age = entry
        .metadata_fetched_at()
        .map(|fetched_at| format::last_played(fetched_at, now));
    let app_kind = store_metadata
        .as_ref()
        .map(|metadata| metadata.kind.as_str().to_string())
        .filter(|kind| kind != "game");
    let hero_meta = {
        let mut parts = vec![store_fact.clone(), install_status.to_string()];
        if let Some(bytes) = entry.size_bytes() {
            parts.push(format::human_bytes(bytes));
        }
        if let Some(date) = store_metadata
            .as_ref()
            .and_then(|metadata| metadata.release_date.as_deref())
        {
            parts.push(format!("{} {date}", t("detail.released")));
        }
        parts.join(t("library.meta_separator"))
    };

    let about_body = match store_metadata {
        Some(metadata) => {
            let genres = metadata.genres.clone();
            let mut facts: Vec<(&'static str, String)> = Vec::new();
            if !metadata.developers.is_empty() {
                facts.push((t("detail.developers"), metadata.developers.join(", ")));
            }
            if !metadata.publishers.is_empty() {
                facts.push((t("detail.publishers"), metadata.publishers.join(", ")));
            }
            if let Some(date) = &metadata.release_date {
                let value = if metadata.coming_soon {
                    t("detail.coming_soon").replace("{date}", date)
                } else {
                    date.clone()
                };
                facts.push((t("detail.released"), value));
            }
            if let Some(score) = metadata.metacritic {
                facts.push((
                    t("detail.metacritic"),
                    t("detail.metacritic_score").replace("{score}", &score.to_string()),
                ));
            }
            facts.push((t("detail.platforms"), platforms_label(metadata.platforms)));
            if metadata.is_free {
                facts.push((t("detail.price"), t("detail.free_to_play").to_string()));
            }

            rsx! {
                if !genres.is_empty() {
                    div {
                        style: "display:flex;flex-wrap:wrap;gap:8px;",
                        for genre in genres {
                            span {
                                key: "{genre}",
                                style: "padding:4px 12px;border-radius:999px;border:1px solid var(--border);background:var(--bg);color:var(--text-secondary);font-size:var(--text-caption);font-weight:500;",
                                "{genre}"
                            }
                        }
                    }
                }

                div {
                    style: "display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px;",
                    for (label, value) in facts {
                        {info_card(label, value)}
                    }
                }
            }
        }
        None => {
            let message = if entry.is_steam() {
                t("detail.no_metadata")
            } else {
                t("detail.no_description")
            };
            rsx! {
                p {
                    style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                    "{message}"
                }
            }
        }
    };

    let profile_rows = rows.read().clone();
    let has_profiles = !profile_rows.is_empty();
    let selected_name = selected.read().clone();
    let name = new_name.read().clone();
    let error_text = error.read().clone();
    let can_play = entry.can_play();
    // Steam launches through its own client; the other stores go through the
    // umu/Proton hand-off, which needs the store listing's executable.
    let play_wired = entry.play_is_wired();
    let play_blocked = entry.play_blocked();
    let playing = play_signal.read().label(&game_id);
    let is_steam = entry.is_steam();
    // The relocate field's live values, read here so the RSX holds no guard.
    let relocate_state = relocate_form.read().clone();
    let relocate_draft = relocate_state.draft.clone();
    let relocate_note = relocate_state.message.clone();
    let relocate_failed = relocate_state.error;
    // The on-screen keyboard's title depends on which field opened it.
    let osk_visible = osk_open();
    let osk_title = match osk_field() {
        OskField::ProfileName => t("detail.new_profile_placeholder").to_string(),
        OskField::InstallDir => t("detail.relocate_osk_title").to_string(),
    };

    // The history card's rows: one line per session, newest first, with the
    // transcript path so a failure can be read without leaving the page.
    let sessions: Vec<LaunchRow> = history_rows
        .read()
        .iter()
        .map(|stored| {
            let record = &stored.record;
            LaunchRow {
                key: stored.id,
                when: format::log_time(record.started_at, now),
                mode: record
                    .mode
                    .clone()
                    .unwrap_or_else(|| t("history.not_started").to_string()),
                verdict: record
                    .detail
                    .clone()
                    .unwrap_or_else(|| t("history.no_verdict").to_string()),
                ok: record.succeeded,
                log: record
                    .log_path
                    .as_ref()
                    .map(|path| path.display().to_string()),
            }
        })
        .collect();

    // The selected profile, resolved from the live rows so the Runtime panel
    // edits exactly the profile the "active" badge marks.
    let selected_profile = selected_name
        .as_deref()
        .and_then(|name| profile_rows.iter().find(|row| row.profile.name == name))
        .map(|row| row.profile.clone());

    // The in-game key hints for the selected profile's injection mode, with the
    // game's curated `[ingame] notes` as the note override. Pure and cheap, so
    // it recomputes with the profile; the shipped key data is parsed once.
    let hint_data = use_hook(pitagames_platform::hints::HintData::shipped);
    let in_game_hints = selected_profile.as_ref().and_then(|profile| {
        pitagames_platform::hints::set_for(
            &hint_data,
            profile,
            compat_entry
                .read()
                .as_ref()
                .and_then(|entry| entry.ingame.notes.as_deref()),
        )
    });

    let proton_options = proton_choices(props.proton.as_ref());
    let current_choice = proton_choice();
    // The Steam compatibility-tool name for the selected choice, when it can be
    // forced without guessing (compatibilitytools.d builds only).
    let current_tool = proton_options
        .iter()
        .find(|option| option.reference == current_choice)
        .and_then(|option| option.tool_name.clone());
    // The Game status card's Compatibility fact: the label of the selected
    // Proton choice (Automatic, Steam default, or a discovered build).
    let compat_value = proton_options
        .iter()
        .find(|option| option.reference == current_choice)
        .map(|option| option.label.clone())
        .unwrap_or_else(|| t("detail.proton_steam_default").to_string());
    let routing_status = routing.read().clone();
    let compat_status = compat.read().clone();
    let runtime_note = runtime_message.read().clone();
    let compat_label = match &compat_status {
        Some(tool) => t("detail.steam_forces").replace("{tool}", &tool.name),
        None => t("detail.steam_compat_decides").to_string(),
    };
    let steam_root = props.steam_root.clone();

    // The console game page's model: only true badges, and the one primary
    // action. The desktop page keeps its original chrome, so the two shells read
    // the same facts without the desktop layout changing.
    let console = props.shell.read().is_console();
    // The page's own padding: the console hero is full-bleed at the top, while
    // the desktop page sits under the shared header with the Penpot board's
    // 64 px gutters and 32 px top gap.
    let page_style = if console {
        "display:flex;flex-direction:column;gap:24px;padding:0 calc(64px * var(--ui-scale, 1)) 48px;box-sizing:border-box;"
    } else {
        "display:flex;flex-direction:column;gap:24px;padding:32px calc(64px * var(--ui-scale, 1)) 48px;box-sizing:border-box;"
    };
    let forced_tool = compat_status.as_ref().map(|tool| tool.name.clone());
    let badges = game_page::badges(&entry, anticheat_view.kind, forced_tool.as_deref());
    let primary = game_page::primary_action(&entry);
    // The relocate cell comes from the one shared rule the action drain also
    // uses, so the ring and the keypad's `Confirm` can never disagree.
    let relocate_at = relocate_cell(&entry.game, primary, playing.is_some());
    let relocate_offered = relocate_at.is_some();
    let relocate_ring =
        focus::ring_style(relocate_at.is_some_and(|cell| screen_focus.index() == Some(cell)));
    let install_ready = (*install_events.read()).is_some();
    // The hero button and the hero badge read one source
    // (`GameEntry::install_status`), so they can never disagree.
    let install_label = game_page::primary_label(&entry, primary);
    // The hero's muted status hint: the install state and, when discovery
    // found one, the best available Proton build.
    let hero_helper = match props.proton.as_ref().and_then(|report| report.best()) {
        Some(best) => format!(
            "{} · {}",
            install_status,
            t("penpot.detail.hero_proton").replace("{name}", &best.name)
        ),
        None => install_status.to_string(),
    };
    let initial = title
        .chars()
        .next()
        .map(|first| first.to_uppercase().to_string())
        .unwrap_or_default();
    // The hero URL is needed by both shells' chrome; the desktop branch used to
    // move it out of `props`, so keep a clone for the console hero.
    let hero_url = props.hero.clone();
    // The console hero's Install action needs the same channels the grid uses.
    let action_installs = installs;
    let action_install_events = install_events;
    let action_events = download_events;
    let action_board = board;
    let action_libraries = props.libraries.clone();

    // The resolved command mirrors what will actually run: `pitagames-shim` for
    // a Steam game, the umu/Proton (or store-client) hand-off for every other
    // store. Both recompute on every render from the selected profile plus the
    // live drafts, so toggling a diagnostic or a wrapper shows up immediately.
    let preview_app = entry.app_id().to_string();
    let draft_preview: Result<Profile, String> = match selected_profile.as_ref() {
        Some(profile) => {
            let mut preview = profile.clone();
            preview.proton = current_choice.clone();
            // Apply the two drafts in order; a refused wrapper draft stops
            // before the diagnostics are touched.
            let applied = wrapper_draft().apply_to(&mut preview);
            match applied {
                Ok(()) => diagnostics_draft().apply_to(&mut preview).map(|()| preview),
                Err(message) => Err(message),
            }
        }
        None => Err(t("detail.no_command_profile").to_string()),
    };

    let mut handoff_note: Option<String> = None;
    let command_preview: Result<String, String> = match (draft_preview, props.proton.as_ref()) {
        (Ok(preview), Some(report)) if is_steam => {
            runtime::resolved_preview(&preview_app, &preview, report)
        }
        (Ok(preview), Some(report)) => {
            runtime::handoff_preview(&entry.game, &preview, report).map(|handoff| {
                handoff_note = Some(match &handoff.prefix {
                    Some(prefix) => t("detail.handoff_prefix")
                        .replace("{mode}", handoff.mode)
                        .replace("{prefix}", prefix),
                    None => t("detail.handoff_no_prefix").replace("{mode}", handoff.mode),
                });
                handoff.command
            })
        }
        (Ok(_), None) => Err(t("detail.proton_not_ready").to_string()),
        (Err(message), _) => Err(message),
    };
    let (command_text, command_error) = match command_preview {
        Ok(command) => (command, None),
        Err(message) => (String::new(), Some(message)),
    };

    let play_entry = entry.clone();
    let play_db = db.clone();
    let create_db = db.clone();
    let create_game = game_id.clone();

    // Runtime panel handler captures.
    let save_db = db.clone();
    let save_report = props.proton.clone();
    let save_target = selected_profile.clone();
    let save_game = game_id.clone();
    let route_root = steam_root.clone();
    let route_app = entry.app_id().to_string();
    // Computed before `save_report` is moved into the button's closure.
    let save_available = selected_profile.is_some() && save_report.is_some();
    // The sheet's submit path needs its own copies: `db` and `game_id` are
    // moved into other closures below.
    let osk_db = db.clone();
    let osk_game = game_id.clone();
    let relocate_entry = entry.clone();
    let relocate_db = db.clone();
    let osk_entry = entry.clone();
    // The console hero's own button captures: the desktop branch below already
    // owns `play_entry`/`play_db`, so the hero needs its own copies.
    let hero_play_entry = entry.clone();
    let hero_play_db = db.clone();
    let hero_install_db = db.clone();
    let hero_install_game = entry.game.clone();
    let hero_libraries = props.libraries.clone();
    // The Graphics screen's own captures (the desktop button and the pad's
    // `Context` action both open it).
    let graphics_game = game_id.clone();

    // The detail screen's action drain. The app's one pump posts here; this
    // screen owns its own graph. The cells are the two primary actions the page
    // always offers: Back, then Play or Install when the game can be started.
    // The runtime panels keep their pointer controls; a controller can reach
    // Back and the primary action without a pointer.
    let action_db = play_db.clone();
    let action_game = game_id.clone();
    use_future(move || {
        let channel = actions.clone();
        let db = action_db.clone();
        let game = action_game.clone();
        let libraries = action_libraries.clone();
        async move {
            while let Some(action) = channel.next().await {
                if session.read().view() != View::Detail {
                    continue;
                }
                // Read the row fresh: an install or a per-game relocate updates
                // it in place, and a Confirm must act on what the page now shows
                // (a relocate moves where launch and install point).
                let Some(entry) = library
                    .read()
                    .as_ref()
                    .and_then(|library| library.entry(&game).cloned())
                else {
                    continue;
                };
                // While the on-screen keyboard is open it owns the keys: a
                // direction walks its key grid, `Back` cancels the edit, and
                // `Done` submits whichever field opened it (a profile name, or
                // the install folder).
                if osk_open() {
                    let press = osk.write().handle(action);
                    match press {
                        pitagames_input::OskPress::Submit => {
                            let text = osk.read().text().to_string();
                            osk_open.set(false);
                            submit_osk(
                                text,
                                osk_field(),
                                entry.clone(),
                                db.clone(),
                                library,
                                relocate_form,
                                game.clone(),
                                new_name,
                                rows,
                                selected,
                                proton_choice,
                                wrapper_draft,
                                diagnostics_draft,
                                error,
                            );
                        }
                        pitagames_input::OskPress::Cancel => osk_open.set(false),
                        pitagames_input::OskPress::Idle | pitagames_input::OskPress::Edited => {}
                    }
                    continue;
                }
                // The pad's `Context` button (West) opens the graphics screen
                // for this game, in either shell — the console game page's route
                // to the M3 profile.
                if action == Action::Context {
                    session.write().open_graphics(game.clone());
                    continue;
                }
                // The pad's Search button is the page's text entry, and it opens
                // the new-profile field; the relocate cell below opens the same
                // keyboard seeded with the install folder.
                if action == Action::Search {
                    osk_field.set(OskField::ProfileName);
                    osk.set(pitagames_input::OnScreenKeyboard::with_text(
                        new_name.read().clone(),
                    ));
                    osk_open.set(true);
                    continue;
                }
                let playing = play_signal.read().label(&game).is_some();
                // The page offers one primary action under Back: Play when the
                // game is wired, Install when its files are missing or waiting;
                // both come from the fresh row.
                let primary = game_page::primary_action(&entry);
                let primary_shown = matches!(primary, Primary::Play | Primary::Install) && !playing;
                // The same cell rule the component renders: `None` unless the
                // row is an installed, non-Steam game.
                let relocate_at = relocate_cell(&entry.game, primary, playing);
                let count = 1 + usize::from(primary_shown) + usize::from(relocate_at.is_some());
                match action {
                    Action::Back => {
                        let to = session.read().back();
                        session.write().set_view(to);
                    }
                    action if action.is_navigation() => {
                        screen_focus.move_focus(action, count, 1);
                    }
                    Action::Confirm => {
                        let focused = screen_focus.index();
                        if focused == Some(0) {
                            let to = session.read().back();
                            session.write().set_view(to);
                        } else if primary_shown && focused == Some(1) {
                            match primary {
                                Primary::Play => {
                                    start_play(
                                        error,
                                        play_signal,
                                        play_events,
                                        entry.clone(),
                                        db.clone(),
                                    );
                                }
                                Primary::Install => crate::launch_start::start_install(
                                    &entry.game,
                                    action_installs,
                                    action_install_events,
                                    action_events,
                                    action_board,
                                    &libraries,
                                    error,
                                    session,
                                    db.clone(),
                                ),
                                Primary::Open => {}
                            }
                        } else if relocate_at.is_some() && focused == relocate_at {
                            // Open the keyboard on the install folder; `Done`
                            // runs the same relocate the pointer's button does.
                            osk_field.set(OskField::InstallDir);
                            osk.set(pitagames_input::OnScreenKeyboard::with_text(
                                relocate_form.read().draft.clone(),
                            ));
                            osk_open.set(true);
                        }
                    }
                    _ => {}
                }
            }
        }
    });

    rsx! {
        div {
            style: page_style,

            if console {
                // The console game page's full-bleed hero: the game's art behind
                // its true badges, its title and its one primary action. Back is
                // overlaid top-left (the cheat-sheet footer also names it), and
                // the restyled panels carry on below the fold.
                div {
                    style: "position:relative;margin:0 calc(-64px * var(--ui-scale, 1));height:44vh;min-height:280px;overflow:hidden;background:var(--card);border-bottom:1px solid var(--border);",

                    if let Some(url) = hero_url.clone() {
                        img {
                            src: "{url}",
                            alt: "",
                            style: "position:absolute;inset:0;width:100%;height:100%;object-fit:cover;display:block;",
                        }
                    } else {
                        div {
                            style: "position:absolute;inset:0;display:flex;align-items:center;justify-content:center;background:linear-gradient(135deg,var(--raised),var(--card));color:var(--text-disabled);font-family:var(--font-display);font-size:96px;font-weight:600;",
                            "{initial}"
                        }
                    }

                    div {
                        style: "position:absolute;inset:0;background:linear-gradient(90deg, rgba(17,15,22,0.94) 0%, rgba(17,15,22,0.55) 55%, rgba(17,15,22,0.10) 100%);",
                    }

                    {
                        let focused = screen_focus.index() == Some(0);
                        let ring = focus::ring_style(focused);
                        let label = back_label(session.read().back());
                        rsx! {
                            button {
                                onclick: move |_| {
                                    let to = session.read().back();
                                    session.write().set_view(to);
                                },
                                style: "position:absolute;top:16px;left:calc(24px * var(--ui-scale, 1));padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:rgba(17,15,22,0.82);color:var(--text);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);{ring}",
                                "{label}"
                            }
                        }
                    }

                    div {
                        style: "position:absolute;left:0;right:0;bottom:0;display:flex;flex-direction:column;gap:12px;padding:28px calc(40px * var(--ui-scale, 1));",

                        // Only true badges: the store, the install/update state,
                        // a loud anti-cheat chip when protected, and a forced
                        // build when Steam is pinned to one.
                        div {
                            style: "display:flex;flex-wrap:wrap;gap:8px;",
                            for (index, badge) in badges.iter().enumerate() {
                                {
                                    let style = badge_style(badge);
                                    let label = badge.label.clone();
                                    rsx! {
                                        span {
                                            key: "badge-{index}",
                                            style: "{style}",
                                            "{label}"
                                        }
                                    }
                                }
                            }
                        }

                        h2 {
                            style: "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.05;letter-spacing:-1px;color:var(--text);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;",
                            "{title}"
                        }

                        div {
                            style: "display:flex;align-items:baseline;gap:12px;flex-wrap:wrap;font-size:var(--text-body);font-weight:500;color:var(--text-muted);",
                            span { "{hero_meta}" }
                            if let Some(status) = status {
                                span {
                                    style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--warning);",
                                    "{status}"
                                }
                            }
                        }

                        div {
                            style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-top:4px;max-width:640px;",

                            if let Some(label) = playing {
                                span {
                                    style: "display:inline-flex;align-items:center;padding:12px 24px;border-radius:999px;border:1px solid #3a5a48;background:#243a2e;color:var(--success);font-size:var(--text-heading);font-weight:600;",
                                    "{label}"
                                }
                            } else if primary == Primary::Play {
                                {
                                    let focused = screen_focus.index() == Some(1);
                                    let ring = focus::ring_style(focused);
                                    rsx! {
                                        button {
                                            disabled: !can_play,
                                            onclick: move |_| {
                                                start_play(
                                                    error,
                                                    play_signal,
                                                    play_events,
                                                    hero_play_entry.clone(),
                                                    hero_play_db.clone(),
                                                );
                                            },
                                            style: "{hero_action_style(can_play)}{ring}",
                                            {t("action.play")}
                                        }
                                    }
                                }
                            } else if primary == Primary::Install {
                                {
                                    let focused = screen_focus.index() == Some(1);
                                    let ring = focus::ring_style(focused);
                                    rsx! {
                                        button {
                                            disabled: !install_ready,
                                            onclick: move |_| {
                                                crate::launch_start::start_install(
                                                    &hero_install_game,
                                                    action_installs,
                                                    action_install_events,
                                                    action_events,
                                                    action_board,
                                                    &hero_libraries,
                                                    error,
                                                    session,
                                                    hero_install_db.clone(),
                                                );
                                            },
                                            style: "{hero_install_style(install_ready)}{ring}",
                                            "{install_label}"
                                        }
                                    }
                                }
                            } else if let Some(reason) = play_blocked {
                                // A button that cannot launch is worse than a
                                // sentence that says so.
                                span {
                                    style: "padding:12px 20px;border-radius:16px;border:1px solid var(--border);background:var(--card);color:var(--text-muted);font-size:var(--text-caption);",
                                    "{reason}"
                                }
                            }
                        }
                    }
                }
            } else {
                // The desktop hero, matching the Penpot "Game detail" board:
                // the 16:9 art on the left, and the back link, title, meta line,
                // description, primary/outline actions and status hint on the
                // right.
                div {
                    style: "display:flex;flex-wrap:wrap;gap:calc(48px * var(--ui-scale, 1));align-items:stretch;",

                    div {
                        style: "position:relative;flex:2 1 520px;min-width:0;min-height:300px;aspect-ratio:16/9;border-radius:24px;overflow:hidden;background:var(--card);border:1px solid var(--border);",
                        if let Some(hero) = hero_url.clone() {
                            img {
                                src: "{hero}",
                                alt: "",
                                style: "position:absolute;inset:0;width:100%;height:100%;object-fit:cover;display:block;",
                            }
                        } else {
                            div {
                                style: "position:absolute;inset:0;display:flex;align-items:center;justify-content:center;background:linear-gradient(135deg,var(--raised),var(--card));color:var(--text-disabled);font-family:var(--font-display);font-size:96px;font-weight:600;",
                                "{initial}"
                            }
                        }
                    }

                    div {
                        style: "display:flex;flex-direction:column;gap:12px;flex:1 1 320px;min-width:0;justify-content:center;",

                        {
                            let focused = screen_focus.index() == Some(0);
                            let ring = focus::ring_style(focused);
                            let label = back_label(session.read().back());
                            rsx! {
                                button {
                                    onclick: move |_| {
                                        let to = session.read().back();
                                        session.write().set_view(to);
                                    },
                                    style: "align-self:flex-start;display:inline-flex;align-items:center;padding:4px 0;border:0;background:transparent;color:var(--text-muted);font-size:var(--text-caption);font-weight:500;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);{ring}",
                                    "{label}"
                                }
                            }
                        }

                        div {
                            style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                            h2 {
                                style: "margin:0;font-family:var(--font-display);font-size:calc(var(--text-title) * 1.15);font-weight:600;line-height:1.05;letter-spacing:-1px;color:var(--text);overflow-wrap:anywhere;",
                                "{title}"
                            }
                            if let Some(kind) = app_kind.clone() {
                                span {
                                    style: "display:inline-flex;align-items:center;padding:4px 12px;border-radius:999px;border:1px solid var(--border);background:var(--card);color:var(--text-secondary);font-size:var(--text-micro);font-weight:600;text-transform:uppercase;letter-spacing:0.06em;",
                                    "{kind}"
                                }
                            }
                        }

                        div {
                            style: "font-size:var(--text-body);font-weight:500;line-height:1.4;color:var(--text-muted);",
                            "{hero_meta}"
                        }

                        if let Some(description) = hero_description.clone() {
                            p {
                                style: "margin:0;font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);max-width:64ch;",
                                "{description}"
                            }
                        }

                        div {
                            style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;margin-top:8px;",
                            if let Some(label) = playing {
                                span {
                                    style: "display:inline-flex;align-items:center;padding:12px 24px;border-radius:999px;border:1px solid #3a5a48;background:#243a2e;color:var(--success);font-size:var(--text-heading);font-weight:600;",
                                    "{label}"
                                }
                            } else if play_wired {
                                {
                                    let focused = screen_focus.index() == Some(1);
                                    let ring = focus::ring_style(focused);
                                    rsx! {
                                        button {
                                            disabled: !can_play,
                                            onclick: move |_| {
                                                start_play(
                                                    error,
                                                    play_signal,
                                                    play_events,
                                                    play_entry.clone(),
                                                    play_db.clone(),
                                                );
                                            },
                                            style: "{play_style(can_play)}{ring}",
                                            {t("action.play")}
                                        }
                                    }
                                }
                            } else if let Some(reason) = play_blocked {
                                // A button that cannot launch is worse than a sentence that
                                // says so; the grid's Install action is the way forward here.
                                span {
                                    style: "padding:12px 18px;border-radius:16px;border:1px solid var(--border);background:var(--card);color:var(--text-muted);font-size:var(--text-caption);",
                                    "{reason}"
                                }
                            }

                            button {
                                onclick: move |_| session.write().open_graphics(graphics_game.clone()),
                                style: outline_button(true),
                                {t("nav.graphics")}
                            }

                            if let Some(status) = status {
                                span {
                                    style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--warning);",
                                    "{status}"
                                }
                            }
                        }

                        div {
                            style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                            "{hero_helper}"
                        }
                    }
                }
            }

            if !error_text.is_empty() {
                div {
                    style: "padding:12px 16px;border-radius:16px;border:1px solid #5a2e2e;background:#3a1e1e;color:var(--danger);font-size:var(--text-caption);",
                    "{error_text}"
                }
            }

            // Penpot's two lower panels: the Game status card (left, two thirds)
            // and Recent sessions (right, one third). They wrap on narrow
            // windows; the remaining detail sections follow below as cards.
            div {
                style: "display:flex;flex-wrap:wrap;gap:24px;align-items:stretch;",

                div {
                    style: card_style("flex:2 1 560px;min-width:0;"),
                    div {
                        style: "display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;",
                        h3 {
                            style: SECTION_TITLE,
                            {t("penpot.detail.game_status")}
                        }
                        span {
                            style: state_pill_style(install_warning),
                            "{install_status}"
                        }
                    }

                    div {
                        style: "display:grid;grid-template-columns:repeat(auto-fit,minmax(180px,1fr));gap:12px;",
                        {info_card(t("penpot.detail.compatibility"), compat_value.clone())}
                        if let Some(label) = gpu_label.clone() {
                            {info_card(t("penpot.detail.graphics"), label)}
                        }
                        {info_card(t("detail.anticheat"), anticheat_label)}
                        {info_card(t("detail.size"), size)}
                        {info_card(t("detail.last_played"), last_played)}
                        {info_card(t("detail.playtime"), playtime)}
                        {info_card(t("penpot.detail.store"), store_fact.clone())}
                        {info_card(t("detail.install_path"), install_path)}
                        {info_card(t("detail.version"), version)}
                        if eac_show {
                            {info_card(t("detail.eac_linux_v2"), eac_label.clone())}
                        }
                    }

                    // Per-game relocate: point this one game at the folder it now lives
                    // in. Offered only for an installed, non-Steam row (`offers_relocate`)
                    // — a not-installed row has no files to move and Steam's library
                    // folders are Steam's own (plan §4; the only Steam writes are the
                    // guarded config edits, ADR-0018). The field, the button and the
                    // pad's cell all funnel through the one model (`relocate::relocate`).
                    if relocate_offered {
                        div {
                            style: "height:1px;background:var(--border);",
                        }
                        div {
                            style: "display:flex;flex-direction:column;gap:10px;",
                            h4 {
                                style: "margin:0;font-family:var(--font-display);font-size:var(--text-body);font-weight:600;color:var(--text);",
                                {t("detail.relocate")}
                            }
                            p {
                                style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                                {t("detail.relocate_hint")}
                            }
                            div {
                                style: "display:flex;gap:8px;flex-wrap:wrap;",
                                input {
                                    value: "{relocate_draft}",
                                    placeholder: t("detail.relocate_placeholder"),
                                    oninput: move |event| relocate_form.write().draft = event.value(),
                                    onfocus: move |_| session.write().set_text_focused(true),
                                    onblur: move |_| session.write().set_text_focused(false),
                                    style: "flex:1;min-width:240px;padding:10px 14px;border-radius:16px;border:1px solid var(--border);background:var(--bg);color:var(--text);outline:none;font-size:var(--text-body);box-sizing:border-box;",
                                }
                                button {
                                    onclick: move |_| relocate_game(
                                        relocate_draft.clone(),
                                        relocate_entry.clone(),
                                        library,
                                        relocate_db.clone(),
                                        relocate_form,
                                    ),
                                    style: "padding:10px 18px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);{relocate_ring}",
                                    {t("detail.relocate_use")}
                                }
                            }
                            if !relocate_note.is_empty() {
                                div {
                                    style: if relocate_failed {
                                        "padding:10px 14px;border-radius:16px;background:#3a1e1e;color:var(--danger);font-size:var(--text-caption);overflow-wrap:anywhere;"
                                    } else {
                                        "padding:10px 14px;border-radius:16px;background:var(--raised);color:var(--text-secondary);font-size:var(--text-caption);overflow-wrap:anywhere;"
                                    },
                                    "{relocate_note}"
                                }
                            }
                        }
                    }
                }

                div {
                    style: card_style("flex:1 1 300px;min-width:0;"),
                    role: "region",
                    "aria-label": t("detail.recent_launches"),
                    div {
                        style: "display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;",
                        div {
                            style: "display:flex;flex-direction:column;gap:2px;min-width:0;",
                            h3 {
                                style: SECTION_TITLE,
                                {t("penpot.detail.recent_sessions")}
                            }
                            span {
                                style: "font-size:var(--text-caption);color:var(--text-muted);",
                                {t("detail.recent_launches_hint")}
                            }
                        }
                        button {
                            onclick: move |_| session.write().set_view(View::History),
                            style: "padding:4px 10px;border:0;background:transparent;color:var(--text-muted);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                            {t("penpot.detail.view_all")}
                        }
                    }
                    if is_steam {
                        p {
                            style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                            {t("detail.steam_sessions_hint")}
                        }
                    } else if sessions.is_empty() {
                        p {
                            style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                            {t("detail.no_sessions")}
                        }
                    } else {
                        div {
                            style: "display:flex;flex-direction:column;gap:8px;",
                            for row in sessions {
                                div {
                                    key: "{row.key}",
                                    style: "display:flex;flex-direction:column;gap:8px;padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);",
                                    div {
                                        style: "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;",
                                        span {
                                            style: "font-size:var(--text-body);font-weight:600;color:var(--text);",
                                            "{row.when}"
                                        }
                                        span {
                                            style: "font-family:monospace;font-size:var(--text-micro);color:var(--accent);",
                                            "{row.mode}"
                                        }
                                        span {
                                            style: if row.ok {
                                                "margin-left:auto;font-size:var(--text-caption);font-weight:500;color:var(--text-muted);"
                                            } else {
                                                "margin-left:auto;font-size:var(--text-caption);font-weight:500;color:var(--warning);"
                                            },
                                            "{row.verdict}"
                                        }
                                    }
                                    if let Some(log) = row.log.clone() {
                                        div {
                                            style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                                            span {
                                                style: "flex:1;min-width:0;font-family:monospace;font-size:var(--text-micro);color:var(--text-muted);overflow:hidden;text-overflow:ellipsis;white-space:nowrap;",
                                                "{log}"
                                            }
                                            CopyButton { text: log, label: t("history.copy_log_path").to_string() }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    p {
                        style: "margin:0;font-size:var(--text-caption);line-height:1.35;color:var(--text-muted);",
                        {t("penpot.detail.sessions_footnote")}
                    }
                }
            }

            if let Some(warning) = anticheat_warning.clone() {
                div {
                    style: card_style("border-color:#5a4a2a;"),
                    span {
                        style: "font-size:var(--text-body);font-weight:600;color:var(--warning);",
                        {t("detail.anticheat_warning")}
                    }
                    span {
                        style: "font-size:var(--text-caption);color:#e8c890;",
                        "{warning}"
                    }
                    for item in anticheat_evidence {
                        span {
                            style: "font-family:monospace;font-size:var(--text-micro);color:#c8a870;overflow-wrap:anywhere;",
                            "{item}"
                        }
                    }
                }
            }

            if eac_show {
                div {
                    style: card_style(""),
                    div {
                        style: "display:flex;align-items:baseline;gap:10px;flex-wrap:wrap;",
                        h3 {
                            style: SECTION_TITLE,
                            {t("detail.eac_linux_v2")}
                        }
                        span {
                            style: "font-size:var(--text-caption);color:var(--text-muted);",
                            "{eac_label}"
                        }
                    }
                    if let Some(message) = eac_message_text.clone() {
                        span {
                            style: "font-size:var(--text-caption);color:var(--text-secondary);",
                            "{message}"
                        }
                    }
                    if !eac_missing.is_empty() {
                        div {
                            style: "display:flex;flex-direction:column;gap:4px;padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);",
                            for item in eac_missing.clone() {
                                span {
                                    style: "font-size:var(--text-micro);color:var(--text-muted);",
                                    "• {item}"
                                }
                            }
                        }
                    }
                    if let Some(notice) = eac_notice.clone() {
                        span {
                            style: "font-size:var(--text-micro);color:var(--warning);",
                            "{notice}"
                        }
                    }
                    if let Some(argv) = eac_reboot.clone() {
                        if reboot_confirming {
                            div {
                                style: "display:flex;gap:8px;flex-wrap:wrap;",
                                button {
                                    onclick: move |_| {
                                        let mut command = std::process::Command::new(&argv[0]);
                                        command.args(&argv[1..]);
                                        match command.spawn() {
                                            Ok(_) => eac_message.set(
                                                t("detail.eac_rebooting").to_string(),
                                            ),
                                            Err(error) => eac_message.set(
                                                t("detail.eac_reboot_error")
                                                    .replace("{command}", &argv.join(" "))
                                                    .replace("{error}", &error.to_string()),
                                            ),
                                        }
                                    },
                                    style: "padding:8px 16px;border-radius:999px;border:0;background:var(--accent);color:var(--bg);font-size:var(--text-caption);font-weight:700;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                                    {t("detail.eac_reboot_now")}
                                }
                                button {
                                    onclick: move |_| reboot_confirm.set(false),
                                    style: "padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text-secondary);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                                    {t("action.cancel")}
                                }
                            }
                        } else {
                            button {
                                onclick: move |_| reboot_confirm.set(true),
                                style: "align-self:flex-start;padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                                {t("detail.eac_reboot_play")}
                            }
                        }
                    } else if eac_needs_entry {
                        span {
                            style: "font-family:monospace;font-size:var(--text-micro);color:var(--text-muted);overflow-wrap:anywhere;",
                            {t("detail.eac_run").replace("{command}", &eac_command)}
                        }
                    }
                    if !eac_report.is_empty() {
                        span {
                            style: "font-size:var(--text-micro);color:var(--text-muted);",
                            "{eac_report}"
                        }
                    }
                }
            }

            div {
                style: card_style(""),
                div {
                    style: "display:flex;align-items:baseline;gap:12px;flex-wrap:wrap;",
                    h3 {
                        style: SECTION_TITLE,
                        {t("detail.about")}
                    }
                    if let Some(age) = metadata_age.clone() {
                        span {
                            style: "font-size:var(--text-caption);color:var(--text-muted);",
                            {t("detail.metadata_updated").replace("{age}", &age)}
                        }
                    }
                }
                {about_body}
            }

            if let Some(hints) = in_game_hints.clone() {
                div {
                    style: card_style(""),
                    div {
                        style: "display:flex;align-items:baseline;gap:12px;flex-wrap:wrap;",
                        h3 {
                            style: SECTION_TITLE,
                            {t("detail.in_game_keys")}
                        }
                        span {
                            style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--text-muted);",
                            "{hints.mode.label()}"
                        }
                    }
                    if let Some(note) = hints.note.clone() {
                        p {
                            style: "margin:0;font-size:var(--text-caption);color:var(--text-secondary);",
                            "{note}"
                        }
                    }
                    for hint in hints.hints.iter() {
                        div {
                            key: "{hint.keys}",
                            style: "display:flex;align-items:center;gap:12px;padding:10px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);",
                            span {
                                style: "display:inline-flex;justify-content:center;padding:4px 10px;border-radius:8px;background:var(--raised);border:1px solid var(--border);font-family:monospace;font-size:var(--text-caption);color:var(--accent);min-width:88px;box-sizing:border-box;",
                                "{hint.keys}"
                            }
                            span {
                                style: "font-size:var(--text-caption);color:var(--text-secondary);",
                                "{hint.action}"
                            }
                        }
                    }
                }
            }

            div {
                style: card_style(""),
                h3 {
                    style: SECTION_TITLE,
                    {t("detail.profiles")}
                }
                p {
                    style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                    {t("detail.profiles_hint")}
                }

                if !has_profiles {
                    div {
                        style: "padding:16px;border-radius:16px;background:var(--bg);border:1px solid var(--border);color:var(--text-muted);font-size:var(--text-caption);",
                        {t("detail.no_profiles")}
                    }
                }

                for row in profile_rows {
                    {
                        let profile_name = row.profile.name.clone();
                        let is_active = selected_name.as_deref() == Some(profile_name.as_str());
                        let pick_name = profile_name.clone();
                        let pick_proton = row.profile.proton.clone();
                        let pick_wrappers = row.profile.wrappers.clone();
                        let pick_diagnostics = row.profile.diagnostics;
                        let delete_name = profile_name.clone();
                        let delete_db = db.clone();
                        let delete_game = game_id.clone();

                        rsx! {
                            div {
                                key: "{profile_name}",
                                style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);",
                                span {
                                    style: "font-size:var(--text-body);font-weight:600;color:var(--text);",
                                    "{profile_name}"
                                }
                                if is_active {
                                    span {
                                        style: "display:inline-flex;align-items:center;padding:2px 10px;border-radius:999px;background:var(--sticker);color:var(--bg);font-size:var(--text-micro);font-weight:600;text-transform:uppercase;letter-spacing:0.06em;",
                                        {t("detail.active")}
                                    }
                                }
                                button {
                                    onclick: move |_| {
                                        selected.set(Some(pick_name.clone()));
                                        proton_choice.set(pick_proton.clone());
                                        wrapper_draft.set(WrapperDraft::from_chain(&pick_wrappers));
                                        diagnostics_draft
                                            .set(DiagnosticsDraft::from_diagnostics(&pick_diagnostics));
                                    },
                                    style: "margin-left:auto;padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                                    {t("detail.use")}
                                }
                                button {
                                    onclick: move |_| {
                                        let db = delete_db.clone();
                                        let game_id = delete_game.clone();
                                        let name = delete_name.clone();
                                        spawn(async move {
                                            let Some(db) = db else {
                                                error.set(t("detail.profiles_unavailable").to_string());
                                                return;
                                            };
                                            match persist::delete_profile(&db, &game_id, &name).await {
                                                Ok(_) => load_profiles(Some(db), game_id, rows, selected, proton_choice, wrapper_draft, diagnostics_draft, error).await,
                                                Err(message) => error.set(message),
                                            }
                                        });
                                    },
                                    style: "padding:8px 16px;border-radius:999px;border:1px solid #4a2c2c;background:#2a1e1e;color:var(--danger);font-size:var(--text-caption);font-weight:600;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);",
                                    {t("detail.delete")}
                                }
                            }
                        }
                    }
                }

                div {
                    style: "display:flex;gap:8px;padding-top:4px;flex-wrap:wrap;",
                    input {
                        placeholder: t("detail.new_profile_placeholder"),
                        value: "{name}",
                        oninput: move |event| new_name.set(event.value()),
                        onfocus: move |_| session.write().set_text_focused(true),
                        onblur: move |_| session.write().set_text_focused(false),
                        style: "flex:1;min-width:200px;padding:10px 14px;border-radius:16px;border:1px solid var(--border);background:var(--bg);color:var(--text);outline:none;font-size:var(--text-body);box-sizing:border-box;",
                    }
                    button {
                        disabled: name.trim().is_empty(),
                        onclick: move |_| {
                            let name = new_name.read().trim().to_string();
                            if name.is_empty() {
                                return;
                            }
                            spawn(create_profile(
                                create_db.clone(),
                                create_game.clone(),
                                name,
                                new_name,
                                rows,
                                selected,
                                proton_choice,
                                wrapper_draft,
                                diagnostics_draft,
                                error,
                            ));
                        },
                        style: create_style(name.trim().is_empty()),
                        {t("detail.save_profile")}
                    }
                }
            }

            div {
                style: card_style(""),
                h3 {
                    style: SECTION_TITLE,
                    {t("detail.runtime")}
                }
                p {
                    style: "margin:0;font-size:var(--text-caption);color:var(--text-muted);",
                    if is_steam {
                        {t("detail.runtime_hint_steam")}
                    } else {
                        {t("detail.runtime_hint_other")}
                    }
                }

                if let Some(profile) = selected_profile.clone() {
                    div {
                        style: "font-size:var(--text-caption);color:var(--text-muted);",
                        {t("detail.editing_active")}
                        span { style: "color:var(--text-secondary);font-weight:600;", "{profile.name}" }
                        {t("detail.editing_active_suffix")}
                    }
                } else {
                    div {
                        style: "padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);color:var(--text-muted);font-size:var(--text-caption);",
                        {t("detail.no_profile_proton")}
                    }
                }

                div {
                    style: "display:flex;flex-direction:column;gap:8px;",
                    for (index, option) in proton_options.into_iter().enumerate() {
                        {
                            let reference = option.reference.clone();
                            let chosen = reference == current_choice;
                            let label = option.label.clone();
                            let detail = option.detail.clone();
                            rsx! {
                                button {
                                    key: "{index}",
                                    onclick: move |_| proton_choice.set(reference.clone()),
                                    style: choice_style(chosen),
                                    span {
                                        style: "font-size:var(--text-body);font-weight:600;color:var(--text);",
                                        "{label}"
                                    }
                                    span {
                                        style: "font-size:var(--text-micro);color:var(--text-muted);overflow-wrap:anywhere;",
                                        "{detail}"
                                    }
                                }
                            }
                        }
                    }
                }

                WrapperEditor { draft: wrapper_draft }

                DiagnosticsEditor { draft: diagnostics_draft }

                div {
                    style: "display:flex;gap:8px;flex-wrap:wrap;",
                    button {
                        disabled: !save_available,
                        onclick: move |_| {
                            runtime_message.set(String::new());
                            let Some(profile) = save_target.clone() else {
                                runtime_message.set(t("detail.create_profile_first").to_string());
                                return;
                            };
                            let Some(report) = save_report.clone() else {
                                runtime_message.set(t("detail.proton_not_ready").to_string());
                                return;
                            };
                            let Some(db) = save_db.clone() else {
                                runtime_message.set(t("detail.profiles_unavailable").to_string());
                                return;
                            };
                            let game = save_game.clone();
                            let choice = proton_choice();
                            let draft = wrapper_draft();
                            let diagnostics = diagnostics_draft();
                            spawn(async move {
                                let mut profile = profile;
                                profile.proton = choice;
                                if let Err(message) = draft.apply_to(&mut profile) {
                                    runtime_message.set(message);
                                    return;
                                }
                                if let Err(message) = diagnostics.apply_to(&mut profile) {
                                    runtime_message.set(message);
                                    return;
                                }
                                if let Err(message) = persist::save_profile(&db, &profile).await {
                                    runtime_message.set(message);
                                    return;
                                }
                                match runtime::write_shim_profile(&profile, &report) {
                                    Ok((path, compiled)) => {
                                        runtime_message.set(
                                            t("detail.wrote_profile")
                                                .replace("{path}", &path.display().to_string())
                                                .replace("{count}", &compiled.env.len().to_string())
                                                .replace(
                                                    "{entries}",
                                                    if compiled.env.len() == 1 { "y" } else { "ies" },
                                                ),
                                        );
                                        load_profiles(Some(db), game, rows, selected, proton_choice, wrapper_draft, diagnostics_draft, error).await;
                                    }
                                    Err(message) => runtime_message.set(message),
                                }
                            });
                        },
                        style: action_style(save_available),
                        {t("detail.save_write_profile")}
                    }

                    if let Some(root) = route_root.clone().filter(|_| is_steam) {
                        button {
                            onclick: {
                                let root = root.clone();
                                let app_id = route_app.clone();
                                move |_| {
                                    runtime_message.set(String::new());
                                    let root = root.clone();
                                    let app_id = app_id.clone();
                                    spawn(async move {
                                        match runtime::apply(&root, &app_id, false) {
                                            Ok(report) => {
                                                runtime_message.set(
                                                    t("detail.routed_shim").replace(
                                                        "{options}",
                                                        &report.applied.unwrap_or_default(),
                                                    ),
                                                );
                                                routing.set(Some(runtime::routing_status(&root, &app_id)));
                                            }
                                            Err(message) => runtime_message.set(message),
                                        }
                                    });
                                }
                            },
                            style: action_style(true),
                            {t("detail.route_through")}
                        }
                        button {
                            onclick: {
                                let root = root.clone();
                                let app_id = route_app.clone();
                                move |_| {
                                    runtime_message.set(String::new());
                                    let root = root.clone();
                                    let app_id = app_id.clone();
                                    spawn(async move {
                                        match runtime::restore(&root, &app_id, false) {
                                            Ok(report) => {
                                                runtime_message.set(
                                                    t("detail.restored_original").replace(
                                                        "{options}",
                                                        &report.restored.unwrap_or_else(|| {
                                                            t("detail.not_set").to_string()
                                                        }),
                                                    ),
                                                );
                                                routing.set(Some(runtime::routing_status(&root, &app_id)));
                                            }
                                            Err(message) => runtime_message.set(message),
                                        }
                                    });
                                }
                            },
                            style: action_style(true),
                            {t("detail.restore_original")}
                        }
                        button {
                            disabled: current_tool.is_none(),
                            onclick: {
                                let root = root.clone();
                                let app_id = route_app.clone();
                                let tool_name = current_tool.clone();
                                move |_| {
                                    runtime_message.set(String::new());
                                    let Some(name) = tool_name.clone() else {
                                        runtime_message
                                            .set(t("detail.pick_ct_build").to_string());
                                        return;
                                    };
                                    let root = root.clone();
                                    let app_id = app_id.clone();
                                    spawn(async move {
                                        let tool = CompatTool::new(name);
                                        match runtime::apply_compat(&root, &app_id, &tool, false) {
                                            Ok(report) => {
                                                let applied = report
                                                    .applied
                                                    .map(|tool| tool.name)
                                                    .unwrap_or_default();
                                                runtime_message.set(
                                                    t("detail.steam_now_forces")
                                                        .replace("{tool}", &applied),
                                                );
                                                compat.set(runtime::read_compat(&root, &app_id).ok().flatten());
                                            }
                                            Err(message) => runtime_message.set(message),
                                        }
                                    });
                                }
                            },
                            style: action_style(current_tool.is_some()),
                            {t("detail.force_in_steam")}
                        }
                        button {
                            disabled: compat_status.is_none(),
                            onclick: {
                                let root = root.clone();
                                let app_id = route_app.clone();
                                move |_| {
                                    runtime_message.set(String::new());
                                    let root = root.clone();
                                    let app_id = app_id.clone();
                                    spawn(async move {
                                        match runtime::clear_compat(&root, &app_id, false) {
                                            Ok(_) => {
                                                runtime_message
                                                    .set(t("detail.cleared_forced").to_string());
                                                compat.set(runtime::read_compat(&root, &app_id).ok().flatten());
                                            }
                                            Err(message) => runtime_message.set(message),
                                        }
                                    });
                                }
                            },
                            style: action_style(compat_status.is_some()),
                            {t("detail.clear_forced")}
                        }
                        button {
                            onclick: {
                                let root = root.clone();
                                let app_id = route_app.clone();
                                move |_| {
                                    runtime_message.set(String::new());
                                    let root = root.clone();
                                    let app_id = app_id.clone();
                                    spawn(async move {
                                        match runtime::restore_compat(&root, &app_id, false) {
                                            Ok(report) => {
                                                let restored = report
                                                    .restored
                                                    .map(|tool| tool.name)
                                                    .unwrap_or_else(|| {
                                                        t("detail.steam_decides_short").to_string()
                                                    });
                                                runtime_message.set(
                                                    t("detail.restored_compat")
                                                        .replace("{tool}", &restored),
                                                );
                                                compat.set(runtime::read_compat(&root, &app_id).ok().flatten());
                                            }
                                            Err(message) => runtime_message.set(message),
                                        }
                                    });
                                }
                            },
                            style: action_style(true),
                            {t("detail.restore_forced")}
                        }
                    }
                }

                if let Some(status) = routing_status.clone().filter(|_| is_steam) {
                    div {
                        style: "display:flex;flex-direction:column;gap:4px;padding:14px 16px;border-radius:16px;background:var(--bg);border:1px solid var(--border);font-size:var(--text-caption);color:var(--text-muted);",
                        span { {t("detail.steam_status").replace("{status}", &status.steam.describe())} }
                        if let Some(value) = status.launch_options.clone() {
                            span { {t("detail.launch_options").replace("{value}", &value)} }
                        } else {
                            span { {t("detail.launch_options_not_set")} }
                        }
                        if status.shim_installed {
                            span { style: "color:var(--accent);", {t("detail.routed_through_shim")} }
                        }
                        span { "{compat_label}" }
                        if let Some(warning) = status.warning.clone() {
                            span { style: "color:var(--warning);", "{warning}" }
                        }
                    }
                }

                div {
                    style: "display:flex;flex-direction:column;gap:8px;padding-top:4px;",
                    div {
                        style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                        span {
                            style: "font-size:var(--text-caption);font-weight:600;color:var(--text);",
                            {t("detail.command")}
                        }
                        CopyButton { text: command_text.clone() }
                        span {
                            style: "font-size:var(--text-micro);color:var(--text-muted);",
                            if is_steam {
                                {t("detail.command_hint_steam")}
                            } else {
                                {t("detail.command_hint_other")}
                            }
                        }
                    }
                    if let Some(message) = command_error.clone() {
                        span {
                            style: "padding:10px 14px;border-radius:16px;background:#3a2a1e;color:#e0c090;font-size:var(--text-caption);overflow-wrap:anywhere;",
                            "{message}"
                        }
                    } else {
                        code {
                            style: "display:block;padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);color:#b8c8e8;font-family:monospace;font-size:var(--text-micro);overflow-wrap:anywhere;white-space:pre-wrap;user-select:text;",
                            "{command_text}"
                        }
                    }
                    if let Some(note) = handoff_note.clone() {
                        span {
                            style: "font-size:var(--text-micro);color:var(--text-muted);",
                            {t("detail.launch_shape").replace("{note}", &note)}
                        }
                    }
                }

                if !runtime_note.is_empty() {
                    div {
                        style: "padding:10px 14px;border-radius:16px;background:var(--raised);color:var(--text-secondary);font-size:var(--text-caption);overflow-wrap:anywhere;",
                        "{runtime_note}"
                    }
                }
            }

            // The on-screen keyboard serves both text fields on this page: a new
            // profile's name and the install folder. `Done` submits whichever field that
            // opened it, exactly as the pointer's button does.
            if osk_visible {
                crate::osk::OskSheet {
                    title: osk_title,
                    keyboard: osk,
                    on_done: move |text| {
                        osk_open.set(false);
                        submit_osk(
                            text,
                            osk_field(),
                            osk_entry.clone(),
                            osk_db.clone(),
                            library,
                            relocate_form,
                            osk_game.clone(),
                            new_name,
                            rows,
                            selected,
                            proton_choice,
                            wrapper_draft,
                            diagnostics_draft,
                            error,
                        );
                    },
                    on_cancel: move |_| osk_open.set(false),
                }
            }
        }
    }
}

/// One row of the detail page's history card.
struct LaunchRow {
    /// The database row id, used as the rsx key.
    key: i64,
    when: String,
    mode: String,
    verdict: String,
    ok: bool,
    log: Option<String>,
}

/// Load the newest sessions for one game into the card.
///
/// A missing database or a read failure is a warning, not an error: the page
/// must render even when persistence is unavailable.
async fn load_history(db: Option<Db>, id: GameId, mut rows: Signal<Vec<StoredLaunch>>) {
    let Some(db) = db else {
        rows.set(Vec::new());
        return;
    };
    match db.launches_for(&id, HISTORY_ROWS).await {
        Ok(stored) => rows.set(stored),
        Err(error) => {
            eprintln!("[pitagames] could not read the launch history: {error}");
            rows.set(Vec::new());
        }
    }
}

/// Load (or reload) the profile list, keeping the current choice when it still
/// exists and otherwise selecting the first row.
#[allow(clippy::too_many_arguments)]
async fn load_profiles(
    db: Option<Db>,
    game_id: GameId,
    mut rows: Signal<Vec<StoredProfile>>,
    mut selected: Signal<Option<String>>,
    mut proton_choice: Signal<ProtonRef>,
    mut wrapper_draft: Signal<WrapperDraft>,
    mut diagnostics_draft: Signal<DiagnosticsDraft>,
    mut error: Signal<String>,
) {
    let Some(db) = db else {
        error.set(t("detail.profiles_unavailable").to_string());
        return;
    };

    match persist::profiles(&db, &game_id).await {
        Ok(profiles) => {
            let keep = selected.read().clone();
            let next = keep
                .filter(|name| profiles.iter().any(|row| &row.profile.name == name))
                .or_else(|| profiles.first().map(|row| row.profile.name.clone()));
            match next
                .as_deref()
                .and_then(|name| profiles.iter().find(|row| row.profile.name == name))
            {
                Some(row) => {
                    proton_choice.set(row.profile.proton.clone());
                    wrapper_draft.set(WrapperDraft::from_chain(&row.profile.wrappers));
                    diagnostics_draft
                        .set(DiagnosticsDraft::from_diagnostics(&row.profile.diagnostics));
                }
                None => {
                    wrapper_draft.set(WrapperDraft::default());
                    diagnostics_draft.set(DiagnosticsDraft::default());
                }
            }
            selected.set(next);
            rows.set(profiles);
            error.set(String::new());
        }
        Err(message) => error.set(message),
    }
}

/// The focus cell the relocate action occupies, when the row offers it.
///
/// Reading order: Back (0), the primary action when it is shown (1), then
/// relocate. `None` when the row does not offer a relocate
/// ([`relocate::offers_relocate`]: installed and non-Steam), so the renderer and
/// the action drain both ask this one function and can never disagree about the
/// cell.
fn relocate_cell(game: &Game, primary: Primary, playing: bool) -> Option<usize> {
    relocate::offers_relocate(game)
        .then(|| 1 + usize::from(matches!(primary, Primary::Play | Primary::Install) && !playing))
}

/// Submit whatever text the on-screen keyboard collected for `field`.
///
/// The action drain's `Done` and the sheet's own `Done` both call this, so a
/// keypad submission cannot diverge from a click: a profile name creates a
/// profile, an install folder runs the per-game relocate.
#[allow(clippy::too_many_arguments)]
fn submit_osk(
    text: String,
    field: OskField,
    entry: GameEntry,
    db: Option<Db>,
    library: Signal<Option<Library>>,
    form: Signal<RelocateForm>,
    game: GameId,
    mut new_name: Signal<String>,
    rows: Signal<Vec<StoredProfile>>,
    selected: Signal<Option<String>>,
    proton_choice: Signal<ProtonRef>,
    wrapper_draft: Signal<WrapperDraft>,
    diagnostics_draft: Signal<DiagnosticsDraft>,
    error: Signal<String>,
) {
    match field {
        OskField::ProfileName => {
            new_name.set(String::new());
            spawn(create_profile(
                db,
                game,
                text,
                new_name,
                rows,
                selected,
                proton_choice,
                wrapper_draft,
                diagnostics_draft,
                error,
            ));
        }
        OskField::InstallDir => relocate_game(text, entry, library, db, form),
    }
}

/// Re-point one installed game at the folder it now lives in.
///
/// The pointer's field, the button and the on-screen keyboard's `Done` all call
/// this, so a controller cannot relocate a game differently from a mouse. Only
/// an installed, non-Steam row is accepted
/// ([`relocate::offers_relocate`]). The pure model
/// ([`relocate::relocate`]) validates the folder and refuses one that is not an
/// existing directory, naming it.
///
/// SQLite is written **before** the in-memory row is swapped: a failed or absent
/// write leaves the grid and the open page exactly as they were, so the two
/// never diverge. No install is queued and no library re-sync runs.
fn relocate_game(
    text: String,
    entry: GameEntry,
    mut library: Signal<Option<Library>>,
    db: Option<Db>,
    mut form: Signal<RelocateForm>,
) {
    if !relocate::offers_relocate(&entry.game) {
        // Defensive: the page only shows the action for an offered row, so this
        // is the same rule restated for whichever way the caller got here.
        let refusal = if entry.game.id.store == pitagames_core::Store::Steam {
            relocate::RelocateError::SteamManaged
        } else {
            relocate::RelocateError::NotInstalled
        };
        form.write().refused(relocate::error_message(&refusal));
        return;
    }
    let mut game = entry.game.clone();
    let relocated = match relocate::relocate(&mut game, &text) {
        Ok(relocated) => relocated,
        Err(error) => {
            form.write().refused(relocate::error_message(&error));
            return;
        }
    };
    let path = relocated.path.display().to_string();

    if !relocated.changed {
        form.write()
            .applied(t("detail.relocate_same").replace("{path}", &path));
        return;
    }

    // Persist that one row first, then swap the in-memory row — never the other
    // way round: a failed or absent write must leave the two in step.
    spawn(async move {
        let write = match db {
            Some(db) => persist::relocate_game(&db, &game).await,
            None => Err(t("detail.relocate_no_db").to_string()),
        };
        let outcome = match library.write().as_mut() {
            Some(library) => library.commit_relocate(game, write),
            None => write,
        };
        match outcome {
            Ok(()) => form
                .write()
                .applied(t("detail.relocate_ok").replace("{path}", &path)),
            Err(error) => form.write().refused(error),
        }
    });
}

/// Create (or overwrite) one profile from a name.
///
/// The pointer's Save button and the on-screen keyboard's `Done` both call this,
/// so a controller cannot create a differently-shaped profile than a mouse. The
/// name is trimmed here because both callers pass raw field text; an empty name
/// (or one only of spaces) is ignored rather than stored.
#[allow(clippy::too_many_arguments)]
async fn create_profile(
    db: Option<Db>,
    game_id: GameId,
    name: String,
    mut new_name: Signal<String>,
    rows: Signal<Vec<StoredProfile>>,
    selected: Signal<Option<String>>,
    proton_choice: Signal<ProtonRef>,
    wrapper_draft: Signal<WrapperDraft>,
    diagnostics_draft: Signal<DiagnosticsDraft>,
    mut error: Signal<String>,
) {
    let name = name.trim().to_string();
    if name.is_empty() {
        return;
    }
    let Some(db) = db else {
        error.set(t("detail.profiles_unavailable").to_string());
        return;
    };
    // A new profile starts from the Settings screen's default wrapper chain (the
    // same `[wrapper]` in `config.toml`), never a hard-coded second default. A
    // chain a hand-edited file made invalid is ignored rather than blocking the
    // profile; its own Runtime panel is where it gets set anyway.
    let profile = runtime::new_profile(game_id.clone(), name, &AppConfig::load_default().0.wrapper);
    match persist::save_profile(&db, &profile).await {
        Ok(_) => {
            new_name.set(String::new());
            load_profiles(
                Some(db),
                game_id,
                rows,
                selected,
                proton_choice,
                wrapper_draft,
                diagnostics_draft,
                error,
            )
            .await;
        }
        Err(message) => error.set(message),
    }
}

/// The Fredoka heading of a section card, matching the Penpot board's
/// section/card title (24 px, weight 600, 1.2 line height).
const SECTION_TITLE: &str = "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;letter-spacing:-0.2px;color:var(--text);";

/// A detail-page panel: `#1e1e28` surface, 24 px radius, hairline `#262632`
/// border and 24 px padding. `extra` appends the panel's flex sizing.
fn card_style(extra: &str) -> String {
    format!(
        "display:flex;flex-direction:column;gap:16px;padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);{extra}"
    )
}

/// A pill-shaped outlined button (the Penpot secondary action): transparent
/// fill, hairline border, cream text; disabled uses the shared grey via
/// [`shell::action_style`].
fn outline_button(enabled: bool) -> String {
    shell::action_style(
        "display:inline-flex;align-items:center;justify-content:center;gap:8px;padding:10px 18px;border-radius:999px;font-size:var(--text-caption);font-weight:600;",
        "border:1px solid var(--border);background:transparent;color:var(--text);",
        enabled,
    )
}

/// The pink primary CTA pill: accent fill, dark ink from `--bg`, weight 700.
fn primary_pill(layout: &str, enabled: bool) -> String {
    shell::action_style(
        layout,
        "border:0;background:var(--accent);color:var(--bg);",
        enabled,
    )
}

/// The state pill beside a card's title (e.g. "Installed"). A warning state
/// (update waiting, unknown or busy) reads in the warning tone.
fn state_pill_style(warning: bool) -> &'static str {
    if warning {
        "display:inline-flex;align-items:center;padding:4px 12px;border-radius:999px;background:#3a2e1e;color:var(--warning);font-size:var(--text-caption);font-weight:600;white-space:nowrap;"
    } else {
        "display:inline-flex;align-items:center;padding:4px 12px;border-radius:999px;background:var(--raised);color:var(--text);font-size:var(--text-caption);font-weight:600;white-space:nowrap;"
    }
}

fn info_card(label: &str, value: String) -> Element {
    rsx! {
        div {
            style: "display:flex;flex-direction:column;gap:4px;padding:12px 14px;border-radius:16px;background:var(--bg);border:1px solid var(--border);min-width:0;",
            span {
                style: "font-size:var(--text-caption);font-weight:500;color:var(--text-muted);",
                "{label}"
            }
            span {
                style: "font-size:var(--text-body);font-weight:600;color:var(--text);overflow-wrap:anywhere;",
                "{value}"
            }
        }
    }
}

fn platforms_label(platforms: pitagames_core::Platforms) -> String {
    let mut names = Vec::new();
    if platforms.windows {
        names.push(t("detail.platform_windows"));
    }
    if platforms.mac {
        names.push(t("detail.platform_macos"));
    }
    if platforms.linux {
        names.push(t("detail.platform_linux"));
    }
    if names.is_empty() {
        t("detail.platforms_none").to_string()
    } else {
        names.join(", ")
    }
}

/// The Back button's label for the screen it returns to.
///
/// A page opened from the console home says "Home"; one opened from the grid
/// says "Library". Any other origin keeps the grid's wording, since the grid is
/// the desktop shell's start screen.
fn back_label(back: View) -> &'static str {
    match back {
        View::Home => t("detail.back_home"),
        _ => t("detail.back_library"),
    }
}

/// Start the game from the detail page.
///
/// The Play button and the focus graph's `Confirm` both call this, so a
/// controller press and a pointer click cannot drift. The actual launch is
/// [`crate::launch_start::start_play`], shared with the library grid and the home hero, so the
/// three surfaces always agree on how a Steam row and a store row start.
fn start_play(
    error: Signal<String>,
    play_signal: Signal<Play>,
    play_events: Signal<Option<UnboundedSender<PlayEvent>>>,
    entry: GameEntry,
    db: Option<Db>,
) {
    crate::launch_start::start_play(
        &entry.game,
        entry.playtime(),
        play_signal,
        play_events,
        error,
        db,
    );
}

fn play_style(enabled: bool) -> String {
    primary_pill(
        "display:inline-flex;align-items:center;justify-content:center;min-width:calc(140px * var(--ui-scale, 1));padding:16px 32px;border-radius:999px;font-size:var(--text-body);font-weight:700;letter-spacing:0.01em;",
        enabled,
    )
}

/// The console hero's primary Play button.
fn hero_action_style(enabled: bool) -> String {
    primary_pill(
        "display:inline-flex;align-items:center;justify-content:center;padding:12px 28px;border-radius:999px;font-size:var(--text-heading);font-weight:700;",
        enabled,
    )
}

/// The console hero's Install/Update button.
fn hero_install_style(enabled: bool) -> String {
    primary_pill(
        "display:inline-flex;align-items:center;justify-content:center;padding:12px 28px;border-radius:999px;font-size:var(--text-heading);font-weight:700;",
        enabled,
    )
}

/// The console badge chip's inline style, by kind and tone.
///
/// The store chip reads as identity, the install chip is a raised neutral pill
/// unless it warns, the anti-cheat chip is danger-red, and the forced-build
/// chip is neutral. Every chip reads `--text-caption` so it scales with the
/// shell.
fn badge_style(badge: &Badge) -> String {
    let (border, background, color) = match badge.kind {
        BadgeKind::Store => ("var(--border)", "var(--card)", "var(--text-secondary)"),
        BadgeKind::Install => match badge.tone {
            BadgeTone::Warning => ("#5a4a2a", "#3a2e1e", "var(--warning)"),
            _ => ("transparent", "var(--raised)", "var(--text)"),
        },
        BadgeKind::AntiCheat => ("#6a2a2a", "#3a1e1e", "var(--danger)"),
        BadgeKind::CompatTool => ("var(--border)", "var(--card)", "var(--text-secondary)"),
    };
    format!(
        "display:inline-flex;align-items:center;padding:5px 12px;border-radius:999px;border:1px solid {border};background:{background};color:{color};font-size:var(--text-caption);font-weight:600;white-space:nowrap;"
    )
}

fn create_style(disabled: bool) -> String {
    primary_pill(
        "display:inline-flex;align-items:center;justify-content:center;padding:10px 20px;border-radius:999px;font-size:var(--text-caption);font-weight:700;",
        !disabled,
    )
}

/// One selectable Proton runtime in the detail page.
struct ProtonChoice {
    reference: ProtonRef,
    label: String,
    detail: String,
    /// The Steam compatibility-tool name, when Steam can be forced to use this
    /// build (compatibilitytools.d entries only).
    tool_name: Option<String>,
}

/// Automatic, Steam default, then every build discovery found.
fn proton_choices(report: Option<&DiscoveryReport>) -> Vec<ProtonChoice> {
    let mut choices = vec![
        ProtonChoice {
            reference: ProtonRef::Auto,
            label: t("detail.proton_auto").to_string(),
            detail: match report.and_then(|report| report.best()) {
                Some(best) => t("detail.proton_best")
                    .replace("{name}", &best.name)
                    .replace("{source}", best.source.label()),
                None => t("detail.proton_none").to_string(),
            },
            tool_name: None,
        },
        ProtonChoice {
            reference: ProtonRef::SteamDefault,
            label: t("detail.proton_steam_default").to_string(),
            detail: t("detail.proton_steam_default_detail").to_string(),
            tool_name: None,
        },
    ];

    if let Some(report) = report {
        for install in &report.installs {
            choices.push(ProtonChoice {
                reference: ProtonRef::Path {
                    path: install.path.clone(),
                },
                label: install.name.clone(),
                detail: install_detail(install),
                tool_name: install.compat_tool_name().map(str::to_string),
            });
        }
    }

    choices
}

fn install_detail(install: &ProtonInstall) -> String {
    let mut parts = vec![
        install.kind.label().to_string(),
        install.source.label().to_string(),
    ];
    if let Some(version) = install.distinct_version() {
        parts.push(version.to_string());
    }
    parts.join(" · ")
}

fn choice_style(chosen: bool) -> &'static str {
    if chosen {
        "display:flex;flex-direction:column;gap:2px;align-items:flex-start;text-align:left;width:100%;padding:12px 16px;border-radius:16px;border:1px solid var(--accent);background:var(--raised);cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    } else {
        "display:flex;flex-direction:column;gap:2px;align-items:flex-start;text-align:left;width:100%;padding:12px 16px;border-radius:16px;border:1px solid var(--border);background:var(--bg);cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    }
}

fn action_style(enabled: bool) -> String {
    outline_button(enabled)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitagames_core::Store;

    #[test]
    fn the_back_label_names_the_screen_the_page_returns_to() {
        assert_eq!(back_label(View::Home), "← Home");
        assert_eq!(back_label(View::Library), "← Library");
        // Any other origin keeps the grid's wording; the grid is the desktop
        // shell's start screen, so that is the safe default.
        assert_eq!(back_label(View::Downloads), "← Library");
        assert_eq!(back_label(View::Detail), "← Library");
    }

    #[test]
    fn relocate_is_offered_only_for_an_installed_non_steam_row() {
        let mut epic = Game::new(GameId::new(Store::Epic, "Gizmo"), "Gizmo");
        epic.installed = true;
        // Back is cell 0, the primary action cell 1 when shown, relocate cell 2.
        assert_eq!(relocate_cell(&epic, Primary::Install, false), Some(2));
        // With no primary action shown, relocate moves up to cell 1.
        assert_eq!(relocate_cell(&epic, Primary::Open, false), Some(1));

        // A not-installed row has no files to move.
        let owned = Game::new(GameId::new(Store::Epic, "Gizmo"), "Gizmo");
        assert_eq!(relocate_cell(&owned, Primary::Install, false), None);

        // Steam owns its library folders.
        let mut steam = Game::new(GameId::new(Store::Steam, "620"), "Portal 2");
        steam.installed = true;
        assert_eq!(relocate_cell(&steam, Primary::Play, false), None);
    }
}
