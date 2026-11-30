//! The Graphics screen (`View::Graphics`): the M3 per-game graphics profile.
//!
//! The screen is the one place a user picks an upscaler, a frame-gen mode, the
//! injection owner and the diagnostics. It renders both shells from one
//! component (the design tokens scale it), and it is reachable from the console
//! game page and the desktop detail page alike.
//!
//! Every rule it obeys lives in the framework-free [`crate::graphics`] model: the
//! rows are the capability matrix's available options (the rest are listed with
//! their reason), the edit stack owns apply/revert/undo/reset, and the resolved
//! command comes from [`crate::runtime::graphics_preview`] — the same
//! composition a launch uses. This file only draws that model and routes the
//! controller/keyboard actions into it.

use dioxus::prelude::*;

use pitagames_core::AntiCheat;
use pitagames_core::i18n::t;
use pitagames_core::paths;
use pitagames_core::profile::{NeuralRendering, Profile, ProtonRef, Upscaler};
use pitagames_core::ui::Shell;
use pitagames_input::Action;
use pitagames_platform::compat::{CompatDb, CompatEntry};
use pitagames_platform::envc::GraphicsContext;
use pitagames_platform::gpu::{self, GpuProbe, GpuProfile};
use pitagames_platform::proton::DiscoveryReport;

use crate::View;
use crate::copy::CopyButton;
use crate::detail::DbHandle;
use crate::focus::{self, ActionChannel};
use crate::graphics::{self, Control, DurableRevert, GraphicsEditor, OptionRow, Section};
use crate::helixsr_install_view::HelixsrInstallPanel;
use crate::library::GameEntry;
use crate::nr_install_view::NrInstallPanel;
use crate::persist;
use crate::runtime;
use crate::shell;

#[derive(Props, Clone, PartialEq)]
pub struct GraphicsProps {
    /// The game the profile belongs to.
    pub entry: GameEntry,
    /// The profile store.
    pub db: DbHandle,
    /// Proton builds discovered on this machine.
    pub proton: Option<DiscoveryReport>,
    /// The app's one input pump posts this screen's actions here.
    pub actions: ActionChannel,
    /// Which shell the window is in.
    pub shell: Signal<Shell>,
}

/// The graphics screen for one game.
#[allow(non_snake_case)]
pub fn Graphics(props: GraphicsProps) -> Element {
    let entry = props.entry.clone();
    let db = props.db.0.clone();
    let report = props.proton.clone();
    // The channel is cloned up front: two `use_future` closures both need it,
    // and a `move` closure would otherwise move the one `props.actions` twice.
    let actions = props.actions.clone();
    let mut session = crate::context::use_session();
    let screen_focus = focus::use_focus();

    let mut editor = use_signal(|| None::<GraphicsEditor>);
    let mut gpu = use_signal(|| None::<GpuProfile>);
    let mut compat = use_signal(|| None::<CompatEntry>);
    // The effective anti-cheat (detection merged with curation). The entry in
    // `compat` carries the same value, so the capability matrix and the
    // compiler gate read the effective state, not only the curated one. The
    // user's acknowledgement is the profile's own recorded field, so nothing
    // here holds it.
    let mut anticheat = use_signal(|| AntiCheat::Unknown);
    let mut manifest = use_signal(|| None::<DurableRevert>);
    let mut conflicts = use_signal(|| None::<pitagames_mods::ConflictScan>);
    let mut status = use_signal(String::new);
    // The engagement rows (read from the mod's own log) and the support-bundle
    // result. Both are refreshed on demand, never on a timer.
    let mut verify_rows = use_signal(Vec::<pitagames_platform::verify::Row>::new);
    let mut bundle_status = use_signal(String::new);

    // Read-only detection and the game's profile, once per mounted game. The
    // parent keys this component by game, so opening another remounts it.
    let load_db = db.clone();
    let load_id = entry.game.id.clone();
    let load_install = entry.game.install_dir.clone();
    let load_exe = entry.game.exe.clone();
    use_future(move || {
        let db = load_db.clone();
        let id = load_id.clone();
        let install = load_install.clone();
        let exe = load_exe.clone();
        async move {
            gpu.set(Some(gpu::detect(&GpuProbe::host())));
            let db_compat = CompatDb::load();
            let curated = db_compat
                .get(&id)
                .map(|entry| entry.anticheat)
                .unwrap_or(AntiCheat::Unknown);
            // The injection gate reads the effective anti-cheat: a real on-disk
            // marker wins, otherwise the compat DB's curated value. The same
            // value is written onto the entry the capability matrix and the
            // compiler read, so the gate is enforced where the profile is
            // compiled, not only in this screen.
            let scan = install
                .as_deref()
                .map(pitagames_platform::anticheat::detect)
                .unwrap_or_default();
            let effective = pitagames_platform::anticheat::effective(curated, &scan).kind;
            anticheat.set(effective);
            let mut entry = db_compat.get(&id).cloned();
            if let Some(entry) = entry.as_mut() {
                entry.anticheat = effective;
            }
            compat.set(entry);
            match install.as_deref().map(graphics::durable_revert) {
                Some(Ok(Some(summary))) => manifest.set(Some(summary)),
                Some(Ok(None)) | None => manifest.set(None),
                Some(Err(message)) => status.set(message),
            }
            // The pre-flight: the known injection files present in the game
            // directory and their owners.
            conflicts.set(
                install
                    .as_deref()
                    .or(exe.as_deref())
                    .map(graphics::conflicts),
            );
            let profile = match db.as_ref() {
                Some(db) => match persist::profiles(db, &id).await {
                    Ok(rows) => rows.into_iter().next().map(|row| row.profile),
                    Err(message) => {
                        status.set(message);
                        None
                    }
                },
                None => None,
            };
            let profile = profile.unwrap_or_else(|| Profile::new(id.clone(), "Default"));
            let checks = pitagames_platform::verify::checks_for(&profile);
            editor.set(Some(GraphicsEditor::new(profile)));

            // The engagement verdict, read from the mod's own log. The log lives
            // beside the game executable (the installer's working directory), so
            // prefer the exe's directory and fall back to the install root.
            let log_dir = exe
                .as_deref()
                .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
                .or(install.clone());
            if let Some(dir) = log_dir {
                let data = pitagames_platform::verify::MarkerData::shipped();
                verify_rows.set(pitagames_platform::verify::panel(&data, &checks, &dir));
            }
        }
    });

    // The screen's action drain: the app's one pump posts here; this screen owns
    // its own focus graph. The live control list is recomputed on every action,
    // so a press never acts on a stale ring.
    let drain_entry = entry.clone();
    let drain_report = report.clone();
    let drain_db = db.clone();
    use_future(move || {
        let channel = actions.clone();
        let entry = drain_entry.clone();
        let report = drain_report.clone();
        let db = drain_db.clone();
        async move {
            while let Some(action) = channel.next().await {
                if session.read().view() != View::Graphics {
                    continue;
                }
                if action == Action::Back {
                    session.write().set_view(View::Detail);
                    continue;
                }

                let (controls, rows) = {
                    let editor_guard = editor.read();
                    let Some(editor) = editor_guard.as_ref() else {
                        continue;
                    };
                    let gpu_guard = gpu.read();
                    let Some(gpu) = gpu_guard.as_ref() else {
                        continue;
                    };
                    let compat_guard = compat.read();
                    let proton = report
                        .as_ref()
                        .and_then(|report| report.resolve(&editor.draft().proton).ok().flatten());
                    let rows =
                        graphics::rows(editor.draft(), gpu, compat_guard.as_ref(), proton.as_ref());
                    let has_manifest = manifest.read().is_some();
                    let controls = graphics::controls(
                        rows.len(),
                        editor.can_undo(),
                        editor.is_dirty(),
                        has_manifest,
                    );
                    (controls, rows)
                };

                if action.is_navigation() {
                    screen_focus.move_focus(action, controls.len(), 1);
                    continue;
                }
                if action != Action::Confirm {
                    continue;
                }
                let Some(control) = screen_focus
                    .index()
                    .and_then(|index| controls.get(index).copied())
                else {
                    continue;
                };

                match control {
                    Control::Row(index) => {
                        if let Some(choice) = rows
                            .get(index)
                            .filter(|row| row.is_available())
                            .map(|row| row.choice.clone())
                            && let Some(editor) = editor.write().as_mut()
                        {
                            editor.press(&choice);
                            status.set(String::new());
                        }
                    }
                    Control::Apply => {
                        // The injection gate, enforced at the controller seam
                        // too: a protected game cannot be applied unacknowledged.
                        let eac_v2 = compat.read().as_ref().is_some_and(|entry| entry.eac_v2);
                        let allows = {
                            let guard = editor.read();
                            guard.as_ref().is_some_and(|editor| {
                                graphics::injection_gate(editor.draft(), *anticheat.read(), eac_v2)
                                    .allows()
                            })
                        };
                        if !allows {
                            status.set(t("graphics.acknowledge_required").to_string());
                            continue;
                        }
                        // The write guard must be released before the arm reads
                        // the editor back (a live guard makes the read panic), so
                        // the outcome is computed in its own scope first.
                        let applied = { editor.write().as_mut().map(GraphicsEditor::apply) };
                        match applied {
                            Some(Ok(())) => {
                                let profile = editor.read().as_ref().map(|e| e.applied().clone());
                                if let (Some(profile), Some(report), Some(gpu)) =
                                    (profile, report.clone(), gpu.read().clone())
                                {
                                    let compat = compat.read().clone();
                                    let db = db.clone();
                                    let status = status;
                                    spawn(async move {
                                        save_and_write(db, profile, report, gpu, compat, status)
                                            .await;
                                    });
                                }
                            }
                            Some(Err(message)) => status.set(message),
                            None => {}
                        }
                    }
                    Control::Revert => {
                        if let Some(editor) = editor.write().as_mut() {
                            editor.revert();
                        }
                        status.set(String::new());
                    }
                    Control::Undo => {
                        if let Some(editor) = editor.write().as_mut() {
                            editor.undo();
                        }
                        status.set(String::new());
                    }
                    Control::Reset => {
                        if let Some(editor) = editor.write().as_mut() {
                            editor.reset_to_safe_defaults();
                        }
                        status.set(String::new());
                    }
                    Control::Restore => {
                        if let Some(dir) = entry.game.install_dir.clone() {
                            let mut status = status;
                            let mut manifest = manifest;
                            spawn(async move {
                                match pitagames_mods::ModManifest::restore(&dir) {
                                    Ok(report) => {
                                        let tree = if report.tree_hash_ok {
                                            t("graphics.tree_matches")
                                        } else {
                                            ""
                                        };
                                        status.set(
                                            t("graphics.restored_mod")
                                                .replace("{name}", &report.mod_name)
                                                .replace(
                                                    "{files}",
                                                    &report.restored.len().to_string(),
                                                )
                                                .replace("{tree}", tree),
                                        );
                                        manifest.set(None);
                                    }
                                    Err(error) => status.set(error.to_string()),
                                }
                            });
                        }
                    }
                }
            }
        }
    });

    let editor_snapshot = editor.read().clone();
    let Some(editor_state) = editor_snapshot.as_ref() else {
        return rsx! {
            div {
                style: "padding:32px;color:var(--text-muted);",
                {t("graphics.loading")}
            }
        };
    };
    let gpu_snapshot = gpu.read().clone();
    let compat_snapshot = compat.read().clone();

    let (rows, hidden, preview_command, preview_error) =
        match (gpu_snapshot.as_ref(), report.as_ref()) {
            (Some(gpu), Some(report)) => {
                let draft = editor_state.draft();
                let proton = report.resolve(&draft.proton).ok().flatten();
                let rows = graphics::rows(draft, gpu, compat_snapshot.as_ref(), proton.as_ref());
                let hidden =
                    graphics::hidden(draft, gpu, compat_snapshot.as_ref(), proton.as_ref());
                let (command, error) = match runtime::graphics_preview(
                    &entry.game,
                    entry.app_id(),
                    draft,
                    report,
                    GraphicsContext::new(gpu, compat_snapshot.as_ref()),
                ) {
                    Ok(preview) => (preview.command, None),
                    Err(message) => (String::new(), Some(message)),
                };
                (rows, hidden, command, error)
            }
            _ => (
                Vec::new(),
                Vec::new(),
                String::new(),
                Some(t("graphics.waiting_discovery").to_string()),
            ),
        };

    let manifest_snapshot = manifest.read().clone();
    let controls = graphics::controls(
        rows.len(),
        editor_state.can_undo(),
        editor_state.is_dirty(),
        manifest_snapshot.is_some(),
    );
    let focused = screen_focus
        .index()
        .and_then(|index| controls.get(index).copied());

    // The neural-rendering backend verdict, for the install panel. It is the
    // same `platform::nr::plan` the CLI uses, so the panel and the diagnostic
    // cannot disagree about whether NR is offered.
    let nr_plan = match (gpu_snapshot.as_ref(), report.as_ref()) {
        (Some(gpu), Some(report)) => {
            let draft = editor_state.draft();
            let proton = report.resolve(&draft.proton).ok().flatten();
            let registry = pitagames_platform::nr::BackendRegistry::effective(
                pitagames_platform::nr::default_user_path().as_deref(),
            )
            .unwrap_or_default();
            let game_64bit = entry
                .game
                .exe
                .as_deref()
                .and_then(|exe| pitagames_platform::nr::pe_is_64_bit(exe).ok());
            pitagames_platform::nr::plan(pitagames_platform::nr::NrRequest {
                gpu,
                profile: draft,
                registry: &registry,
                compat: compat_snapshot.as_ref(),
                proton: proton.as_ref(),
                game_64bit,
            })
            .plan()
            .cloned()
        }
        _ => None,
    };

    // The HelixSR panel's inputs, when the capability gates allow it: the
    // resolved pin from the shipped + user registry, the modes the game
    // curates, and the mode the entry preselects. The panel is the same one the
    // capability matrix and the compiler consume, so it cannot disagree about
    // whether HelixSR is offered.
    let helixsr = match (gpu_snapshot.as_ref(), report.as_ref()) {
        (Some(gpu), Some(report)) => {
            let draft = editor_state.draft();
            let proton = report.resolve(&draft.proton).ok().flatten();
            if graphics::helixsr_offered(draft, gpu, compat_snapshot.as_ref(), proton.as_ref()) {
                let registry = pitagames_platform::helixsr::HelixsrRegistry::effective(
                    pitagames_platform::helixsr::default_user_path().as_deref(),
                )
                .unwrap_or_default();
                registry.pin().cloned().map(|pin| {
                    (
                        pin,
                        graphics::helixsr_modes(compat_snapshot.as_ref()),
                        graphics::helixsr_default_mode(compat_snapshot.as_ref()),
                    )
                })
            } else {
                None
            }
        }
        _ => None,
    };

    // The engagement rows and the support-bundle actions. The re-check reads the
    // current draft's mode; the bundle collects the allowlisted files beside the
    // game and writes a zip into our own data directory.
    let verify_entry = entry.clone();
    let recheck = move |_| {
        let checks = editor
            .read()
            .as_ref()
            .map(|editor| pitagames_platform::verify::checks_for(editor.draft()))
            .unwrap_or_default();
        let log_dir = verify_entry
            .game
            .exe
            .as_deref()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
            .or_else(|| verify_entry.game.install_dir.clone());
        match log_dir {
            Some(dir) => {
                let data = pitagames_platform::verify::MarkerData::shipped();
                verify_rows.set(pitagames_platform::verify::panel(&data, &checks, &dir));
            }
            None => verify_rows.set(Vec::new()),
        }
    };

    let bundle_entry = entry.clone();
    let write_bundle = move |_| {
        let dir = bundle_entry
            .game
            .exe
            .as_deref()
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
            .or_else(|| bundle_entry.game.install_dir.clone());
        let Some(dir) = dir else {
            bundle_status.set(t("graphics.no_log_dir").to_string());
            return;
        };
        let versions = pitagames_platform::support::versions(gpu.read().as_ref(), None);
        let request = pitagames_platform::support::BundleRequest::new(versions).with_game_dir(&dir);
        let bundle = pitagames_platform::support::collect(&request);
        let out_dir = paths::data_dir().unwrap_or_default().join("support");
        if let Err(error) = std::fs::create_dir_all(&out_dir) {
            bundle_status.set(
                t("graphics.cannot_create_dir")
                    .replace("{dir}", &out_dir.display().to_string())
                    .replace("{error}", &error.to_string()),
            );
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or(0);
        let out = out_dir.join(pitagames_platform::support::suggested_name(
            &stamp.to_string(),
        ));
        match bundle.write_zip(&out) {
            Ok(()) => bundle_status.set(
                t("graphics.bundle_written")
                    .replace("{path}", &out.display().to_string())
                    .replace("{files}", &bundle.items.len().to_string()),
            ),
            Err(error) => bundle_status.set(error.to_string()),
        }
    };

    let verify_snapshot = verify_rows.read().clone();
    let bundle_text = bundle_status.read().clone();

    // Group the rows by section so the screen draws the four headings in order.
    let mut sections: Vec<(Section, Vec<(usize, OptionRow)>)> = Section::ALL
        .iter()
        .map(|section| (*section, Vec::new()))
        .collect();
    for (index, row) in rows.iter().enumerate() {
        if let Some(slot) = sections
            .iter_mut()
            .find(|(section, _)| *section == row.choice.section())
        {
            slot.1.push((index, row.clone()));
        }
    }

    let title = entry.title().to_string();
    let profile_name = editor_state.draft().name.clone();
    let dirty = editor_state.is_dirty();
    let status_text = status.read().clone();
    let console = props.shell.read().is_console();
    let command_hint = if console {
        t("graphics.command_hint_console")
    } else {
        t("graphics.command_hint_desktop")
    };
    // The injection gate: a draft that injects into an anti-cheat-protected
    // game cannot be applied until the risk is acknowledged.
    let eac_v2 = compat_snapshot.as_ref().is_some_and(|entry| entry.eac_v2);
    let gate = graphics::injection_gate(editor_state.draft(), *anticheat.read(), eac_v2);
    let gate_allows = gate.allows();
    // Shown whenever the game is protected and unconfirmed, even before any
    // injection is selected: the rows are hidden until the confirmation is
    // recorded, so this is the only way to unlock them.
    let gate_message = graphics::anticheat_warning(
        *anticheat.read(),
        eac_v2,
        editor_state.draft().injection_confirmed,
    );
    // The single-slot switch: editing the injection owner away from a
    // file-writing mechanism offers to uninstall the previous one.
    let switch_offer = manifest_snapshot
        .as_ref()
        .and_then(|revert| {
            graphics::slot_switch(
                editor_state.applied(),
                editor_state.draft(),
                Some(revert.mod_name.as_str()),
            )
        })
        .and_then(|switch| switch.offer());
    let conflict_lines = conflicts
        .read()
        .as_ref()
        .map(pitagames_mods::ConflictScan::summary)
        .unwrap_or_default();
    // DLSSNR ships its own OptiScaler, so on the NR route the Upscaling section
    // points at DLSSNR's in-game menu rather than offering launcher upscalers.
    let nr_upscaler = graphics::nr_upscaler_note(editor_state.draft());
    // The NR install panel reports its finished value back here; this owns the
    // report so the default-Proton choice is the NR one (GE, then Valve).
    let nr_report = report.clone();
    // The line naming the durable mod manifest, so the copy is looked up by key
    // rather than spelled in the RSX (i18n guard: no literal user-facing copy).
    let installed_mod_line = manifest_snapshot.as_ref().map(|revert| {
        t("graphics.installed_mod")
            .replace("{name}", &revert.mod_name)
            .replace("{files}", &revert.files.to_string())
    });

    rsx! {
        div {
            style: "display:flex;flex-direction:column;gap:16px;padding:0 32px 40px;",

            div {
                style: "display:flex;align-items:baseline;gap:12px;flex-wrap:wrap;",
                h2 {
                    style: "margin:0;font-size:var(--text-title);font-weight:600;color:#ffffff;",
                    {t("graphics.title")}
                }
                span {
                    style: "font-size:var(--text-body);color:var(--text-secondary);",
                    "{title}"
                }
                span {
                    style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--text-muted);",
                    {t("graphics.profile").replace("{name}", &profile_name)}
                }
                if dirty {
                    span {
                        style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--warning);",
                        {t("graphics.unsaved")}
                    }
                }
            }

            for (section, section_rows) in sections {
                div {
                    key: "{section:?}",
                    style: "display:flex;flex-direction:column;gap:8px;padding-top:6px;",
                    div {
                        style: "display:flex;flex-direction:column;gap:2px;",
                        h3 {
                            style: "margin:0;font-size:var(--text-heading);font-weight:600;color:#ffffff;",
                            "{section.label()}"
                        }
                        span {
                            style: "font-size:var(--text-micro);color:var(--text-muted);",
                            "{section.hint()}"
                        }
                    }
                    if section == Section::Upscaling {
                        if let Some(note) = nr_upscaler {
                            div {
                                style: "display:flex;align-items:center;gap:8px;padding:8px 12px;border-radius:8px;background:#1a1e28;border:1px solid #2c3444;",
                                span {
                                    style: "font-size:var(--text-caption);font-weight:600;color:#ffffff;",
                                    {t("graphics.upscaler")}
                                }
                                span {
                                    style: "font-size:var(--text-caption);color:var(--text-secondary);",
                                    "{note}"
                                }
                            }
                        }
                    }
                    div {
                        style: "display:flex;flex-direction:column;gap:6px;",
                        for (index, row) in section_rows {
                            {
                                let focused_row = focused == Some(Control::Row(index));
                                let ring = focus::ring_style(focused_row);
                                let selected = row.selected;
                                let available = row.is_available();
                                let reason = row.reason().map(str::to_string);
                                let label = row.choice.label();
                                let choice = row.choice.clone();
                                let style = option_style(selected, available, ring);
                                rsx! {
                                    button {
                                        key: "row-{index}",
                                        disabled: !available,
                                        onclick: move |_| {
                                            if let Some(editor) = editor.write().as_mut() {
                                                editor.press(&choice);
                                            }
                                            status.set(String::new());
                                        },
                                        style: "{style}",
                                        "{label}"
                                        if selected { "  ✓" }
                                    }
                                    if let Some(reason) = reason {
                                        span {
                                            key: "reason-{index}",
                                            style: "font-size:var(--text-micro);color:var(--warning);",
                                            {t("graphics.not_available").replace("{reason}", &reason)}
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if !hidden.is_empty() {
                div {
                    style: "display:flex;flex-direction:column;gap:4px;padding:12px 14px;border-radius:10px;background:#1a1a22;border:1px solid #26262f;",
                    span {
                        style: "font-size:var(--text-micro);text-transform:uppercase;letter-spacing:0.06em;color:var(--text-muted);",
                        {t("graphics.not_offered")}
                    }
                    for (index, item) in hidden.iter().enumerate() {
                        span {
                            key: "hidden-{index}",
                            style: "font-size:var(--text-caption);color:var(--text-muted);",
                            "{item.label} — {item.reason}"
                        }
                    }
                }
            }

            if let Some(plan) = nr_plan {
                NrInstallPanel {
                    entry: entry.clone(),
                    plan,
                    on_installed: move |nr: NeuralRendering| {
                        let default_proton = nr_report
                            .as_ref()
                            .map(pitagames_platform::nr::default_proton)
                            .unwrap_or(ProtonRef::Auto);
                        if let Some(editor) = editor.write().as_mut() {
                            editor.enable_neural_rendering(nr, default_proton);
                        }
                        status.set(t("graphics.nr_added").to_string());
                    },
                }
            }

            if let Some((pin, modes, default_mode)) = helixsr {
                HelixsrInstallPanel {
                    entry: entry.clone(),
                    pin,
                    modes,
                    default_mode,
                    compat: compat_snapshot.clone(),
                    gpu: gpu_snapshot.clone().unwrap_or_default(),
                    on_installed: move |upscaler: Upscaler| {
                        if let Some(editor) = editor.write().as_mut() {
                            editor.enable_helixsr(upscaler);
                        }
                        status.set(t("helixsr.added").to_string());
                    },
                }
            }

            div {
                style: "display:flex;flex-direction:column;gap:10px;padding:14px 16px;border-radius:12px;background:#1a1e28;border:1px solid #2c3444;",
                div {
                    style: "display:flex;align-items:center;gap:10px;flex-wrap:wrap;",
                    h3 {
                        style: "margin:0;font-size:var(--text-heading);font-weight:600;color:#ffffff;",
                        {t("graphics.verification")}
                    }
                    span {
                        style: "font-size:var(--text-micro);color:var(--text-muted);",
                        {t("graphics.verification_hint")}
                    }
                    button {
                        onclick: recheck,
                        style: "{action_button_style(false, true, \"#2e3a56\", \"#ffffff\")}",
                        {t("graphics.recheck")}
                    }
                    button {
                        onclick: write_bundle,
                        style: "{action_button_style(false, true, \"#2e3a56\", \"#ffffff\")}",
                        {t("graphics.write_bundle")}
                    }
                }
                if verify_snapshot.is_empty() {
                    span {
                        style: "font-size:var(--text-caption);color:var(--text-secondary);",
                        {t("graphics.nothing_to_verify")}
                    }
                } else {
                    for (index, row) in verify_snapshot.iter().enumerate() {
                        div {
                            key: "verify-{index}",
                            style: "display:flex;align-items:center;gap:12px;padding:9px 12px;border-radius:9px;background:#151a22;border:1px solid #262e3c;",
                            span {
                                style: "font-size:var(--text-caption);color:var(--text);min-width:150px;",
                                "{row.check.label()}"
                            }
                            span {
                                style: "font-family:monospace;font-size:var(--text-micro);color:var(--text-muted);",
                                "{row.log}"
                            }
                            span {
                                style: if row.engagement.is_engaged() {
                                    "margin-left:auto;font-size:var(--text-caption);color:var(--success);"
                                } else {
                                    "margin-left:auto;font-size:var(--text-caption);color:#e8c890;"
                                },
                                "{row.engagement.label()}"
                            }
                        }
                    }
                }
                if !bundle_text.is_empty() {
                    span {
                        style: "font-size:var(--text-micro);color:var(--text-secondary);overflow-wrap:anywhere;",
                        "{bundle_text}"
                    }
                }
            }

            div {
                style: "display:flex;flex-direction:column;gap:6px;padding-top:6px;",
                div {
                    style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;",
                    span {
                        style: "font-size:var(--text-caption);font-weight:600;color:var(--text);",
                        {t("graphics.resolved_command")}
                    }
                    CopyButton { text: preview_command.clone() }
                    span {
                        style: "font-size:var(--text-micro);color:var(--text-muted);",
                        "{command_hint}"
                    }
                }
                if let Some(message) = preview_error.clone() {
                    span {
                        style: "padding:8px 12px;border-radius:8px;background:#3a2a1e;color:#e0c090;font-size:var(--text-caption);overflow-wrap:anywhere;",
                        "{message}"
                    }
                } else {
                    code {
                        style: "display:block;padding:10px 12px;border-radius:8px;background:#14141b;border:1px solid #26262f;color:#b8c8e8;font-family:monospace;font-size:var(--text-micro);overflow-wrap:anywhere;white-space:pre-wrap;user-select:text;",
                        "{preview_command}"
                    }
                }
            }

            if let Some(message) = gate_message.clone() {
                div {
                    style: "display:flex;flex-direction:column;gap:8px;padding:12px 14px;border-radius:10px;background:#3a2a1e;color:#e8c890;font-size:var(--text-caption);",
                    span {
                        style: "font-weight:600;",
                        {t("graphics.anticheat_warning")}
                    }
                    span { "{message}" }
                    button {
                        onclick: move |_| {
                            if let Some(editor) = editor.write().as_mut() {
                                editor.set_injection_confirmed(true);
                            }
                        },
                        style: "{action_button_style(false, true, \"#2e3a56\", \"#ffffff\")}",
                        {t("graphics.inject_anyway")}
                    }
                    span {
                        style: "font-size:var(--text-micro);color:var(--text-muted);",
                        {t("graphics.confirm_recorded")}
                    }
                }
            }

            div {
                style: "display:flex;gap:8px;flex-wrap:wrap;align-items:center;",
                button {
                    disabled: !dirty || !gate_allows,
                    onclick: move |_| {
                        if !gate_allows {
                            return;
                        }
                        if let Some(editor) = editor.write().as_mut()
                            && editor.apply().is_err()
                        {
                            return;
                        }
                        let profile = editor.read().as_ref().map(|e| e.applied().clone());
                        if let (Some(profile), Some(report), Some(gpu)) =
                            (profile, report.clone(), gpu.read().clone())
                        {
                            let compat = compat.read().clone();
                            let db = db.clone();
                            let status = status;
                            spawn(async move {
                                save_and_write(db, profile, report, gpu, compat, status).await;
                            });
                        }
                    },
                    style: "{action_button_style(focused == Some(Control::Apply), dirty && gate_allows, \"#2e3a56\", \"#ffffff\")}",
                    {t("graphics.apply_verify")}
                }
                if dirty {
                    button {
                        onclick: move |_| {
                            if let Some(editor) = editor.write().as_mut() {
                                editor.revert();
                            }
                            status.set(String::new());
                        },
                        style: "{action_button_style(focused == Some(Control::Revert), true, \"#2a1e1e\", \"#e0a0a0\")}",
                        {t("graphics.revert")}
                    }
                }
                if editor_state.can_undo() {
                    button {
                        onclick: move |_| {
                            if let Some(editor) = editor.write().as_mut() {
                                editor.undo();
                            }
                            status.set(String::new());
                        },
                        style: "{action_button_style(focused == Some(Control::Undo), true, \"#1e1e28\", \"var(--text-secondary)\")}",
                        {t("graphics.undo")}
                    }
                }
                button {
                    onclick: move |_| {
                        if let Some(editor) = editor.write().as_mut() {
                            editor.reset_to_safe_defaults();
                        }
                        status.set(String::new());
                    },
                    style: "{action_button_style(focused == Some(Control::Reset), true, \"#1e1e28\", \"var(--text-secondary)\")}",
                    {t("graphics.reset_defaults")}
                }
                if manifest_snapshot.is_some() {
                    button {
                        onclick: move |_| {
                            if let Some(dir) = entry.game.install_dir.clone() {
                                let mut status = status;
                                let mut manifest = manifest;
                                spawn(async move {
                                    match pitagames_mods::ModManifest::restore(&dir) {
                                        Ok(report) => {
                                            status.set(
                                                t("graphics.restored_mod")
                                                    .replace("{name}", &report.mod_name)
                                                    .replace(
                                                        "{files}",
                                                        &report.restored.len().to_string(),
                                                    )
                                                    .replace("{tree}", ""),
                                            );
                                            manifest.set(None);
                                        }
                                        Err(error) => status.set(error.to_string()),
                                    }
                                });
                            }
                        },
                        style: "{action_button_style(focused == Some(Control::Restore), true, \"#2a1e1e\", \"#e0a0a0\")}",
                        {t("graphics.restore_files")}
                    }
                }
            }

            if let Some(line) = installed_mod_line {
                div {
                    style: "font-size:var(--text-micro);color:var(--text-muted);",
                    "{line}"
                }
            }

            if let Some(offer) = switch_offer {
                div {
                    style: "padding:10px 14px;border-radius:8px;background:#2a1e1e;color:#e0a0a0;font-size:var(--text-caption);",
                    "{offer}"
                }
            }

            if !conflict_lines.is_empty() {
                div {
                    style: "display:flex;flex-direction:column;gap:4px;padding:10px 14px;border-radius:8px;background:#1e1e28;color:var(--text-secondary);font-size:var(--text-micro);",
                    span {
                        style: "font-weight:600;color:var(--text);",
                        {t("graphics.preflight")}
                    }
                    for line in conflict_lines {
                        span { style: "overflow-wrap:anywhere;", "{line}" }
                    }
                }
            }

            if !status_text.is_empty() {
                div {
                    style: "padding:10px 14px;border-radius:8px;background:#1e2430;color:#9ab0d8;font-size:var(--text-caption);overflow-wrap:anywhere;",
                    "{status_text}"
                }
            }
        }
    }
}

/// Apply the draft, persist the profile and write its shim file.
///
/// The write goes through the graphics-aware path, so a profile that asks for a
/// graphics field compiles against the detected GPU and the game's entry rather
/// than being refused.
async fn save_and_write(
    db: Option<pitagames_db::Db>,
    profile: Profile,
    report: DiscoveryReport,
    gpu: GpuProfile,
    compat: Option<CompatEntry>,
    mut status: Signal<String>,
) {
    if let Some(db) = db
        && let Err(message) = persist::save_profile(&db, &profile).await
    {
        status.set(message);
        return;
    }

    let graphics = GraphicsContext::new(&gpu, compat.as_ref());
    match runtime::write_shim_profile_with_graphics(&profile, &report, graphics) {
        Ok((path, compiled)) => {
            let entries = if compiled.env.len() == 1 { "y" } else { "ies" };
            status.set(
                t("graphics.applied")
                    .replace("{path}", &path.display().to_string())
                    .replace("{count}", &compiled.env.len().to_string())
                    .replace("{entries}", entries),
            );
        }
        Err(message) => status.set(message),
    }
}

/// The option button's inline style: a selected row reads as the accent, an
/// unavailable one is muted, and the focus ring rides on top.
fn option_style(selected: bool, available: bool, ring: &str) -> String {
    let (border, background, color) = if !available {
        ("#26262f", "#1a1a22", "var(--text-disabled)")
    } else if selected {
        ("#3f5c8c", "#243044", "#ffffff")
    } else {
        ("#2c2c38", "#1e1e28", "var(--text)")
    };
    format!(
        "text-align:left;padding:8px 14px;border-radius:8px;border:1px solid {border};background:{background};color:{color};font-size:var(--text-body);cursor:pointer;{} {ring}",
        shell::HIT_FLOOR
    )
}

/// An action button's inline style, with its focus ring.
fn action_button_style(focused: bool, enabled: bool, background: &str, color: &str) -> String {
    let ring = focus::ring_style(focused);
    if !enabled {
        return format!(
            "padding:8px 16px;border-radius:8px;border:1px solid #26262f;background:#1a1a22;color:var(--text-disabled);font-size:var(--text-body);cursor:default;{ring}"
        );
    }
    format!(
        "padding:8px 16px;border-radius:8px;border:1px solid #3a3a4c;background:{background};color:{color};font-size:var(--text-body);cursor:pointer;{} {ring}",
        shell::HIT_FLOOR
    )
}
