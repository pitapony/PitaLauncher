//! The Controls screen: the remap UI, and the one writer of `input.toml`.
//!
//! Two levels, both driven by the shared focus graph so a controller can do
//! everything a pointer can:
//!
//! - the **list** picks a device (the keyboard, or a connected pad by its GUID),
//!   shows every action with its current bindings, and offers Reset all / Save /
//!   Discard;
//! - the **detail** edits one action: rebind a binding slot, remove it, add one,
//!   or reset the action to its built-in layout.
//!
//! A rebind does not prompt with a button list. The session goes into *capture*
//! mode and the app's own input pumps hand it the next control pressed — the pad
//! button or the key itself — which is the only way to bind a control the map
//! does not already recognise, and the reason the session lives in the app and
//! not in this component. The pump swallows the action a capture consumes, so a
//! pressed button can never navigate and bind at once (`docs/m2.5-remap.md`).
//!
//! Saving writes `<XDG_CONFIG_HOME>/pitagames/input.toml` through
//! [`InputMaps::save_default`], applies the maps to the hint row, and pushes them
//! into the running gamepad worker so a remap takes effect without a restart.
//!
//! Layout (the approved Penpot "Controls" board): an intro bar with the page
//! title and saved-state pill; a two-column workspace where the left card holds
//! the device switcher and the two-column action list, and the right column
//! holds the edit card (capture callout, binding slots, the Feel tuning) over
//! the bottom Reset all / Save / Discard bar. The list and detail levels and
//! their focus cells are unchanged; the action list stays visible while an
//! action is open so a pointer can switch directly.

use dioxus::prelude::*;
use pitagames_core::i18n::t;
use pitagames_input::{
    Action, Binding, CaptureSlot, Device, InputMaps, PadAccess, RemapSession, RemapTarget,
    action_label, binding_label,
};

use crate::View;
use crate::focus::{self, ActionChannel};
use crate::gamepad::MapReload;

/// Props for the Controls screen.
#[derive(Props, Clone, PartialEq)]
pub struct ControlsViewProps {
    /// The app's one input pump posts this screen's actions here.
    pub actions: ActionChannel,
    /// The one remap session, owned by the app because the input pumps read its
    /// capture state.
    pub remap: Signal<Option<RemapSession>>,
    /// The pads the gamepad worker has named, for the target list.
    pub pads: Signal<Vec<Device>>,
}

/// One focusable cell of the list level, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListCell {
    /// Select the `n`th device (keyboard first, then each pad).
    Target(usize),
    /// Open an action's detail.
    Action(Action),
    /// Restore every built-in binding.
    ResetAll,
    /// Write the file and apply it.
    Save,
    /// Throw away unsaved edits and reload the stored map.
    Discard,
}

/// One focusable cell of an action's detail level, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailCell {
    /// Capture a new control for one slot.
    Rebind { action: Action, index: usize },
    /// Remove one slot.
    Remove { action: Action, index: usize },
    /// Add a binding to the action.
    Add(Action),
    /// Reset the action to its built-in bindings.
    Reset(Action),
    /// Return to the list.
    Back,
}

/// The device targets: the keyboard, then every connected gamepad.
fn targets(pads: &[Device]) -> Vec<RemapTarget> {
    let mut list = vec![RemapTarget::keyboard()];
    for device in pads.iter().filter(|device| device.is_gamepad) {
        list.push(RemapTarget::pad(&device.guid, &device.name));
    }
    list
}

/// The list level's cells.
fn list_cells(pads: &[Device]) -> Vec<ListCell> {
    let mut cells: Vec<ListCell> = (0..targets(pads).len()).map(ListCell::Target).collect();
    cells.extend(Action::ALL.into_iter().map(ListCell::Action));
    cells.push(ListCell::ResetAll);
    cells.push(ListCell::Save);
    cells.push(ListCell::Discard);
    cells
}

/// One action's detail cells, in reading order.
fn detail_cells(session: &RemapSession, action: Action) -> Vec<DetailCell> {
    let mut cells = Vec::new();
    for index in 0..session.bindings(action).len() {
        cells.push(DetailCell::Rebind { action, index });
        cells.push(DetailCell::Remove { action, index });
    }
    cells.push(DetailCell::Add(action));
    cells.push(DetailCell::Reset(action));
    cells.push(DetailCell::Back);
    cells
}

/// Whether a list-level cell (a device chip or a global button) is focused.
/// The detail level's ring indices belong to the edit card, so the list stays
/// unringed while an action is open.
fn list_focused(detail: Option<Action>, focused: Option<usize>, index: usize) -> bool {
    detail.is_none() && focused == Some(index)
}

/// Whether the `row`th action row holds the list-level focus ring.
fn action_row_focused(
    detail: Option<Action>,
    focused: Option<usize>,
    target_count: usize,
    row: usize,
) -> bool {
    list_focused(detail, focused, target_count + row)
}

/// Whether the `row`th action row is the open action or the focused list row.
fn action_row_highlighted(
    detail: Option<Action>,
    action: Action,
    focused: Option<usize>,
    target_count: usize,
    row: usize,
) -> bool {
    detail == Some(action) || action_row_focused(detail, focused, target_count, row)
}

/// Whether either cell of a binding slot (Rebind or Remove) is focused.
fn slot_focused(focused: Option<usize>, index: usize) -> bool {
    focused == Some(index * 2) || focused == Some(index * 2 + 1)
}

/// One binding's short label, or a placeholder for a shape with none.
fn binding_text(binding: &Binding) -> String {
    binding_label(binding).unwrap_or_else(|| t("controls.no_binding").to_string())
}

/// An action's bindings as one comma-separated line, `unbound` when it has none.
fn binding_summary(session: &RemapSession, action: Action) -> String {
    let labels: Vec<String> = session.bindings(action).iter().map(binding_text).collect();
    if labels.is_empty() {
        t("controls.unbound").to_string()
    } else {
        labels.join(", ")
    }
}

/// The one-line pad-permission fix to show, or `None` when there is nothing to
/// say.
///
/// A pad the worker has already named means input is reaching the launcher, so
/// a denied probe is stale or about a node that does not matter — no notice.
/// That is the guard against a false positive when a working pad is present.
fn permission_notice(access: &PadAccess, has_pad: bool) -> Option<String> {
    if has_pad {
        return None;
    }
    access.message().map(str::to_string)
}

/// Switch the session to another device.
fn select_target(
    index: usize,
    pads: Signal<Vec<Device>>,
    maps: Signal<InputMaps>,
    mut remap: Signal<Option<RemapSession>>,
    focus: focus::ScreenFocus,
) {
    let list = targets(&pads.read());
    let Some(target) = list.into_iter().nth(index) else {
        return;
    };
    remap.set(Some(RemapSession::new(target, &maps.read())));
    focus.set(None);
}

/// Throw away unsaved edits and reload the device's stored map.
fn discard(maps: Signal<InputMaps>, mut remap: Signal<Option<RemapSession>>) {
    let Some(target) = remap
        .read()
        .as_ref()
        .map(|session| session.target().clone())
    else {
        return;
    };
    remap.set(Some(RemapSession::new(target, &maps.read())));
}

/// Put a session into capture mode for a slot.
fn begin_capture(mut remap: Signal<Option<RemapSession>>, slot: CaptureSlot) {
    if let Some(session) = remap.write().as_mut() {
        session.begin_capture(slot);
    }
}

/// Write the session into `input.toml`, apply it to the hint row, and push it
/// into the running gamepad worker.
fn save(
    mut maps: Signal<InputMaps>,
    remap: Signal<Option<RemapSession>>,
    reload: MapReload,
    mut status: Signal<String>,
    mut status_error: Signal<bool>,
) {
    let Some(session) = remap.read().clone() else {
        return;
    };
    let mut next = maps.read().clone();
    session.apply(&mut next);
    match next.save_default() {
        Ok(()) => {
            maps.set(next.clone());
            reload.send(next);
            status.set(t("controls.saved").to_string());
            status_error.set(false);
        }
        Err(error) => {
            status.set(t("controls.save_error").replace("{error}", &error.to_string()));
            status_error.set(true);
        }
    }
}

/// The Controls screen.
#[allow(non_snake_case)]
pub fn ControlsView(props: ControlsViewProps) -> Element {
    let nav = crate::context::use_session();
    let actions = props.actions;
    // The persisted maps and the gamepad worker's reload handle come from the
    // session handle (ADR-0027), the same signals the pumps read.
    let maps = nav.read().input_maps();
    let mut remap = props.remap;
    let pads = props.pads;
    let reload = nav.read().map_reload();

    let screen_focus = focus::use_focus();
    // `None` is the list; `Some(action)` is that action's detail.
    let mut editing = use_signal(|| None::<Action>);
    let mut status = use_signal(String::new);
    let status_error = use_signal(|| false);

    // The action drain. The app's pump posts here once a capture (if any) has
    // been resolved, so this only navigates and confirms.
    use_future(move || {
        let channel = actions.clone();
        async move {
            while let Some(action) = channel.next().await {
                if nav.read().view() != View::Controls {
                    continue;
                }
                handle_action(
                    action,
                    screen_focus,
                    editing,
                    remap,
                    maps,
                    pads,
                    reload(),
                    status,
                    status_error,
                    nav,
                );
            }
        }
    });

    let pad_list = pads.read().clone();
    let target_list = targets(&pad_list);
    // A pad the worker named means input is working; otherwise the read-only
    // probe's verdict decides whether the screen shows its fix.
    let has_pad = pad_list.iter().any(|device| device.is_gamepad);
    let pad_access = nav.read().pad_access()();
    let permission_line = permission_notice(&pad_access, has_pad);
    let session = remap.read().clone();
    let list = list_cells(&pad_list);
    let focused = screen_focus.index();
    let detail = *editing.read();
    let target_count = target_list.len();
    let message = session
        .as_ref()
        .and_then(|session| session.message().map(str::to_string));
    let message_error = session.as_ref().is_some_and(|session| session.has_error());
    let capture = session.as_ref().is_some_and(RemapSession::is_capturing);
    let customized = session
        .as_ref()
        .is_some_and(|session| session.is_customized());
    let save_status = status();
    let save_error = status_error();
    let maps_path = pitagames_core::paths::input_maps_file()
        .map(|path| path.display().to_string())
        .unwrap_or_else(|| "input.toml".to_string());
    // The detail level's last cell index, for the Add/Reset/Back buttons. Only
    // meaningful when an action is open, but computed here because RSX children
    // cannot be `let` statements.
    let back_cell = match (session.as_ref(), detail) {
        (Some(session), Some(action)) => detail_cells(session, action).len() - 1,
        _ => 0,
    };
    let device_label = session
        .as_ref()
        .map(|session| session.target().label())
        .unwrap_or_default();
    let actions_caption = t("penpot.controls.actions_caption")
        .replace("{device}", &device_label)
        .replace("{count}", &Action::ALL.len().to_string());
    let saved_label = if customized {
        t("penpot.controls.unsaved")
    } else {
        t("penpot.controls.all_saved")
    };
    let editing_title = detail
        .map(|action| t("penpot.controls.editing").replace("{action}", action_label(action)))
        .unwrap_or_default();
    let detail_caption = match (session.as_ref(), detail) {
        (Some(session), Some(action)) => {
            format!("{} · {}", device_label, binding_summary(session, action))
        }
        _ => device_label.clone(),
    };

    rsx! {
        div {
            style: "display:flex;flex-direction:column;gap:16px;box-sizing:border-box;width:100%;padding:16px calc(64px * var(--ui-scale, 1)) 12px;font-family:var(--font-body);color:var(--text);",

            // Intro bar: page title and description on the left, the saved-state
            // pill on the right, as in the Penpot board.
            div {
                style: "display:flex;align-items:center;justify-content:space-between;gap:32px;flex-wrap:wrap;",
                div {
                    style: "display:flex;flex-direction:column;gap:8px;min-width:0;flex:1 1 480px;",
                    h2 {
                        style: "margin:0;font-family:var(--font-display);font-size:var(--text-title);font-weight:600;line-height:1.1;letter-spacing:-0.6px;color:var(--text);",
                        {t("controls.title")}
                    }
                    p {
                        style: "margin:0;font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);",
                        {t("controls.description")}
                    }
                }
                span {
                    style: "{saved_pill_style(customized)}",
                    "{saved_label}"
                }
            }

            if let Some(message) = permission_line.clone() {
                div {
                    style: "padding:10px 14px;border-radius:8px;border:1px solid var(--warning);background:var(--raised);color:var(--warning);font-size:var(--text-caption);line-height:1.5;",
                    "{message}"
                }
            }

            if let Some(session) = session.as_ref() {
                // Workspace: the action list on the left, the edit card and the
                // global actions on the right. On a narrow window the columns
                // wrap instead of clipping.
                div {
                    style: "display:flex;align-items:flex-start;gap:24px;flex-wrap:wrap;",

                    // Left card: device switcher, actions heading, two-column grid.
                    section {
                        style: "flex:2 1 720px;min-width:0;box-sizing:border-box;min-height:calc(450px * var(--ui-scale, 1));padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);display:flex;flex-direction:column;gap:12px;",
                        div {
                            style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                            span {
                                style: "font-size:var(--text-caption);font-weight:600;color:var(--text-muted);",
                                {t("controls.device")}
                            }
                            for (index, target) in target_list.iter().enumerate() {
                                button {
                                    key: "{target.device()}",
                                    onclick: move |_| select_target(index, pads, maps, remap, screen_focus),
                                    style: "{chip_style(session.target() == target)}{focus::ring_style(list_focused(detail, focused, index))}",
                                    "{target.label()}"
                                }
                            }
                        }

                        div {
                            style: "display:flex;align-items:baseline;justify-content:space-between;gap:16px;flex-wrap:wrap;margin-top:8px;",
                            h3 {
                                style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                {t("penpot.controls.actions")}
                            }
                            span {
                                style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                "{actions_caption}"
                            }
                        }

                        div {
                            style: "display:grid;grid-auto-flow:column;grid-template-rows:repeat(6, auto);grid-auto-columns:minmax(0, 1fr);gap:8px 16px;",
                            for (row, action) in Action::ALL.into_iter().enumerate() {
                                button {
                                    key: "{action.as_str()}",
                                    onclick: move |_| {
                                        if let Some(session) = remap.write().as_mut() {
                                            session.cancel_capture();
                                        }
                                        editing.set(Some(action));
                                        screen_focus.set(None);
                                        status.set(String::new());
                                    },
                                    style: "{action_row_style(action_row_highlighted(detail, action, focused, target_count, row))}{focus::ring_style(action_row_focused(detail, focused, target_count, row))}",
                                    span {
                                        style: "flex:1;min-width:0;text-align:left;font-weight:600;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;",
                                        "{action_label(action)}"
                                    }
                                    span {
                                        style: "display:flex;align-items:center;justify-content:flex-end;gap:8px;flex-wrap:wrap;flex:none;",
                                        if session.bindings(action).is_empty() {
                                            span {
                                                style: "{unbound_chip_style()}",
                                                {t("controls.unbound")}
                                            }
                                        } else {
                                            for (index, binding) in session.bindings(action).iter().enumerate() {
                                                span {
                                                    key: "{index}",
                                                    style: "{key_chip_style()}",
                                                    "{binding_text(binding)}"
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }

                    // Right column: the edit card over the global actions.
                    div {
                        style: "flex:1 1 460px;min-width:0;display:flex;flex-direction:column;gap:16px;",
                        section {
                            style: "box-sizing:border-box;min-height:calc(440px * var(--ui-scale, 1));padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);display:flex;flex-direction:column;gap:12px;",
                            div {
                                style: "display:flex;align-items:baseline;justify-content:space-between;gap:16px;flex-wrap:wrap;",
                                if detail.is_some() {
                                    h3 {
                                        style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                        "{editing_title}"
                                    }
                                    span {
                                        style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                        "{detail_caption}"
                                    }
                                } else {
                                    h3 {
                                        style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                        {t("penpot.controls.bindings")}
                                    }
                                    span {
                                        style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                        "{device_label}"
                                    }
                                }
                            }

                            if capture {
                                div {
                                    style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;padding:8px 16px;border-radius:12px;border:1px solid var(--accent);background:var(--raised);",
                                    span {
                                        style: "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--accent);",
                                        {t("controls.capture_prompt")}
                                    }
                                    span {
                                        style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                        {t("penpot.controls.capture_hint")}
                                    }
                                }
                            }

                            if let Some(message) = message.clone() {
                                div {
                                    style: if message_error { "padding:8px 12px;border-radius:8px;background:var(--raised);color:var(--accent);font-size:var(--text-caption);line-height:1.5;" } else { "padding:8px 12px;border-radius:8px;background:var(--raised);color:var(--text-secondary);font-size:var(--text-caption);line-height:1.5;" },
                                    "{message}"
                                }
                            }

                            if let Some(action) = detail {
                                // The action's detail: one key chip and a
                                // rebind/remove pair per binding.
                                div {
                                    style: "display:flex;flex-direction:column;gap:8px;",
                                    for (index, binding) in session.bindings(action).iter().enumerate() {
                                        div {
                                            key: "{index}",
                                            style: "{binding_slot_style(slot_focused(focused, index))}",
                                            span {
                                                style: "{slot_key_style()}",
                                                "{binding_text(binding)}"
                                            }
                                            div {
                                                style: "display:flex;align-items:center;gap:8px;flex-wrap:wrap;margin-left:auto;",
                                                button {
                                                    "aria-label": format!("{} {}", binding_text(binding), t("penpot.controls.rebind")),
                                                    title: t("controls.press_to_rebind"),
                                                    onclick: move |_| begin_capture(remap, CaptureSlot::Replace { action, index }),
                                                    style: "{cream_pill_style()}{focus::ring_style(focused == Some(index * 2))}",
                                                    {t("penpot.controls.rebind")}
                                                }
                                                button {
                                                    "aria-label": format!("{} {}", t("action.remove"), binding_text(binding)),
                                                    onclick: move |_| {
                                                        if let Some(session) = remap.write().as_mut() {
                                                            session.remove_binding(action, index);
                                                        }
                                                    },
                                                    style: "{outlined_pill_style(false)}{focus::ring_style(focused == Some(index * 2 + 1))}",
                                                    {t("action.remove")}
                                                }
                                            }
                                        }
                                    }

                                    div {
                                        style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                                        button {
                                            onclick: move |_| begin_capture(remap, CaptureSlot::Add { action }),
                                            style: "{outlined_pill_style(false)}{focus::ring_style(focused == Some(back_cell - 2))}",
                                            {t("controls.add_binding")}
                                        }
                                        button {
                                            onclick: move |_| {
                                                if let Some(session) = remap.write().as_mut() {
                                                    session.reset_action(action);
                                                }
                                            },
                                            style: "{outlined_pill_style(false)}{focus::ring_style(focused == Some(back_cell - 1))}",
                                            {t("controls.reset_action")}
                                        }
                                        button {
                                            onclick: move |_| {
                                                editing.set(None);
                                                screen_focus.set(None);
                                            },
                                            style: "{outlined_pill_style(false)}{focus::ring_style(focused == Some(back_cell))}",
                                            {t("action.back")}
                                        }
                                    }
                                }
                            } else {
                                div {
                                    style: "display:flex;flex-direction:column;gap:4px;",
                                    p {
                                        style: "margin:0;font-size:var(--text-body);font-weight:500;line-height:1.5;color:var(--text-muted);",
                                        {t("penpot.controls.select_action")}
                                    }
                                }
                            }

                            // Divider between the bindings and the feel numbers.
                            div {
                                style: "height:1px;background:var(--border);margin:4px 0;",
                            }
                            div {
                                style: "display:flex;align-items:baseline;justify-content:space-between;gap:16px;flex-wrap:wrap;",
                                h3 {
                                    style: "margin:0;font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                                    {t("penpot.controls.feel")}
                                }
                                span {
                                    style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                    {t("penpot.controls.saved_per_device")}
                                }
                            }

                            // The feel numbers. Pointer-only for now: they are free text.
                            TuningField {
                                label: t("controls.deadzone"),
                                hint: t("penpot.controls.deadzone_hint"),
                                unit: "",
                                field: Tuning::Deadzone,
                                value: session.map().deadzone.to_string(),
                                remap,
                                session: nav,
                            }
                            TuningField {
                                label: t("controls.repeat_delay"),
                                hint: t("penpot.controls.repeat_delay_hint"),
                                unit: "ms",
                                field: Tuning::RepeatDelay,
                                value: session.map().repeat_delay_ms.to_string(),
                                remap,
                                session: nav,
                            }
                            TuningField {
                                label: t("controls.repeat_every"),
                                hint: t("penpot.controls.repeat_every_hint"),
                                unit: "ms",
                                field: Tuning::RepeatInterval,
                                value: session.map().repeat_interval_ms.to_string(),
                                remap,
                                session: nav,
                            }
                        }

                        // Bottom bar: global actions, saved note, path hint.
                        div {
                            style: "display:flex;flex-direction:column;gap:4px;",
                            div {
                                style: "display:flex;align-items:center;gap:12px;flex-wrap:wrap;",
                                button {
                                    onclick: move |_| {
                                        if let Some(session) = remap.write().as_mut() {
                                            session.reset_all();
                                        }
                                    },
                                    style: "{outlined_pill_style(false)}{focus::ring_style(list_focused(detail, focused, list.len() - 3))}",
                                    {t("controls.reset_all")}
                                }
                                button {
                                    onclick: move |_| save(maps, remap, reload(), status, status_error),
                                    style: "{primary_pill_style()}{focus::ring_style(list_focused(detail, focused, list.len() - 2))}",
                                    {t("action.save")}
                                }
                                button {
                                    disabled: !customized,
                                    onclick: move |_| {
                                        discard(maps, remap);
                                        status.set(String::new());
                                    },
                                    style: "{outlined_pill_style(!customized)}{focus::ring_style(list_focused(detail, focused, list.len() - 1))}",
                                    {t("controls.discard")}
                                }
                            }
                            if !save_status.is_empty() {
                                div {
                                    style: if save_error { "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--accent);" } else { "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text);" },
                                    "{save_status}"
                                }
                            }
                            span {
                                style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                                {t("controls.save_hint").replace("{path}", &maps_path)}
                            }
                        }
                    }
                }
            } else {
                div {
                    style: "padding:24px;border-radius:24px;border:1px solid var(--border);background:var(--card);color:var(--text-muted);font-size:var(--text-body);",
                    {t("controls.preparing")}
                }
            }

            if !save_status.is_empty() && session.is_none() {
                div {
                    style: if save_error { "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--accent);" } else { "font-size:var(--text-caption);font-weight:600;line-height:1.4;color:var(--text);" },
                    "{save_status}"
                }
            }
        }
    }
}

/// Which feel number a [`TuningField`] edits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tuning {
    Deadzone,
    RepeatDelay,
    RepeatInterval,
}

/// Props for one feel number.
#[derive(Props, Clone, PartialEq)]
struct TuningFieldProps {
    label: &'static str,
    hint: &'static str,
    unit: &'static str,
    field: Tuning,
    value: String,
    remap: Signal<Option<RemapSession>>,
    session: Signal<crate::session::Session>,
}

/// One number field for the feel tuning: label and hint on the left, a dark
/// value box on the right (the Penpot "Feel" row).
///
/// Not a focus-graph cell: a pad cannot type a number, so the tuning stays a
/// pointer affordance until the on-screen keyboard slice lands.
#[allow(non_snake_case)]
fn TuningField(props: TuningFieldProps) -> Element {
    let label = props.label;
    let hint = props.hint;
    let unit = props.unit;
    let field = props.field;
    let value = props.value;
    let mut remap = props.remap;
    let mut session = props.session;
    rsx! {
        div {
            style: "display:flex;align-items:center;justify-content:space-between;gap:12px;flex-wrap:wrap;",
            div {
                style: "display:flex;align-items:baseline;gap:8px;flex-wrap:wrap;min-width:0;flex:1 1 220px;",
                span {
                    style: "font-size:var(--text-body);font-weight:600;line-height:1.3;color:var(--text);",
                    "{label}"
                }
                span {
                    style: "font-size:var(--text-caption);font-weight:500;line-height:1.4;color:var(--text-muted);",
                    "{hint}"
                }
            }
            span {
                style: "display:inline-flex;align-items:center;justify-content:flex-end;gap:4px;box-sizing:border-box;flex:none;width:108px;padding:8px 12px;border-radius:8px;border:1px solid var(--border);background:var(--bg);",
                input {
                    r#type: "number",
                    value: "{value}",
                    "aria-label": "{label}",
                    onfocus: move |_| session.write().set_text_focused(true),
                    onblur: move |_| session.write().set_text_focused(false),
                    oninput: move |event| {
                        if let Ok(parsed) = event.value().parse::<f32>() {
                            let mut guard = remap.write();
                            if let Some(session) = guard.as_mut() {
                                match field {
                                    Tuning::Deadzone => session.set_deadzone(parsed),
                                    Tuning::RepeatDelay => {
                                        session.set_repeat_delay_ms(parsed.max(0.0) as u32)
                                    }
                                    Tuning::RepeatInterval => {
                                        session.set_repeat_interval_ms(parsed.max(0.0) as u32)
                                    }
                                }
                            }
                        }
                    },
                    style: "flex:1 1 48px;width:48px;min-width:0;box-sizing:border-box;padding:0;border:none;background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;outline:none;text-align:right;",
                }
                if !unit.is_empty() {
                    span {
                        style: "font-size:var(--text-caption);font-weight:500;color:var(--text-muted);white-space:nowrap;",
                        "{unit}"
                    }
                }
            }
        }
    }
}

/// Apply one action to the Controls screen's own graph.
#[allow(clippy::too_many_arguments)]
fn handle_action(
    action: Action,
    screen_focus: focus::ScreenFocus,
    mut editing: Signal<Option<Action>>,
    mut remap: Signal<Option<RemapSession>>,
    maps: Signal<InputMaps>,
    pads: Signal<Vec<Device>>,
    reload: MapReload,
    mut status: Signal<String>,
    status_error: Signal<bool>,
    mut session: Signal<crate::session::Session>,
) {
    if action == Action::Back {
        if editing.read().is_some() {
            editing.set(None);
            screen_focus.set(None);
        } else {
            session.write().set_view(View::Library);
        }
        return;
    }

    let Some(session) = remap.read().clone() else {
        return;
    };
    let detail = *editing.read();

    if action.is_navigation() {
        let count = match detail {
            Some(action) => detail_cells(&session, action).len(),
            None => list_cells(&pads.read()).len(),
        };
        screen_focus.move_focus(action, count, 1);
        return;
    }

    if action != Action::Confirm {
        return;
    }
    let Some(index) = screen_focus.index() else {
        return;
    };

    match detail {
        None => {
            let Some(cell) = list_cells(&pads.read()).get(index).copied() else {
                return;
            };
            match cell {
                ListCell::Target(_) => select_target(index, pads, maps, remap, screen_focus),
                ListCell::Action(action) => {
                    editing.set(Some(action));
                    screen_focus.set(None);
                    status.set(String::new());
                }
                ListCell::ResetAll => {
                    if let Some(session) = remap.write().as_mut() {
                        session.reset_all();
                    }
                }
                ListCell::Save => save(maps, remap, reload, status, status_error),
                ListCell::Discard => {
                    discard(maps, remap);
                    if let Some(session) = remap.write().as_mut() {
                        session.cancel_capture();
                    }
                }
            }
        }
        Some(action) => {
            let Some(cell) = detail_cells(&session, action).get(index).copied() else {
                return;
            };
            match cell {
                DetailCell::Rebind { action, index } => {
                    begin_capture(remap, CaptureSlot::Replace { action, index })
                }
                DetailCell::Remove { action, index } => {
                    if let Some(session) = remap.write().as_mut() {
                        session.remove_binding(action, index);
                    }
                    // The list shrank by two cells; the old index may point past
                    // the end, so return the ring to the first cell.
                    screen_focus.set(Some(0));
                }
                DetailCell::Add(action) => begin_capture(remap, CaptureSlot::Add { action }),
                DetailCell::Reset(action) => {
                    if let Some(session) = remap.write().as_mut() {
                        session.reset_action(action);
                    }
                }
                DetailCell::Back => {
                    editing.set(None);
                    screen_focus.set(None);
                }
            }
        }
    }
}

/// The saved-state pill in the intro bar: cream outline when saved, accent
/// outline when the session has unsaved edits.
fn saved_pill_style(unsaved: bool) -> &'static str {
    if unsaved {
        "display:inline-flex;align-items:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--accent);background:var(--card);color:var(--accent);font-size:var(--text-caption);font-weight:600;line-height:1.5;white-space:nowrap;"
    } else {
        "display:inline-flex;align-items:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--border);background:var(--card);color:var(--text);font-size:var(--text-caption);font-weight:600;line-height:1.5;white-space:nowrap;"
    }
}

/// A device-picker pill: the active target wears the cream sticker fill.
fn chip_style(active: bool) -> &'static str {
    if active {
        "padding:8px 16px;border-radius:999px;border:1px solid var(--sticker);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;"
    } else {
        "padding:8px 16px;border-radius:999px;border:1px solid var(--border);background:var(--raised);color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);box-sizing:border-box;"
    }
}

/// One row of the two-column action list. The selected or focused row lifts to
/// the raised surface; the focus ring itself comes from `focus::ring_style`.
fn action_row_style(highlight: bool) -> &'static str {
    if highlight {
        "display:flex;align-items:center;gap:8px;width:100%;box-sizing:border-box;padding:10px 12px;border:none;border-radius:8px;background:var(--raised);color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;text-align:left;cursor:pointer;min-height:var(--hit-min);min-width:0;"
    } else {
        "display:flex;align-items:center;gap:8px;width:100%;box-sizing:border-box;padding:10px 12px;border:none;border-radius:8px;background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.4;text-align:left;cursor:pointer;min-height:var(--hit-min);min-width:0;"
    }
}

/// A compact key chip inside an action row.
fn key_chip_style() -> &'static str {
    "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:4px 8px;border-radius:8px;border:1px solid var(--border);background:var(--bg);color:var(--text);font-family:var(--font-body);font-size:var(--text-micro);font-weight:700;line-height:1.3;white-space:nowrap;"
}

/// The larger key chip inside a binding slot.
fn slot_key_style() -> &'static str {
    "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:4px 16px;border-radius:8px;border:1px solid var(--border);background:var(--card);color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.3;white-space:nowrap;"
}

/// The placeholder chip shown for an action with no bindings.
fn unbound_chip_style() -> &'static str {
    "display:inline-flex;align-items:center;box-sizing:border-box;padding:4px 8px;border-radius:8px;border:1px dashed var(--border);background:transparent;color:var(--text-muted);font-family:var(--font-body);font-size:var(--text-micro);font-weight:600;line-height:1.3;white-space:nowrap;"
}

/// One binding slot row in the detail card: dark by default, raised while one
/// of its two cells holds the screen focus.
fn binding_slot_style(focused: bool) -> &'static str {
    if focused {
        "display:flex;align-items:center;gap:12px;flex-wrap:wrap;box-sizing:border-box;padding:4px 16px;border-radius:8px;border:1px solid var(--border);background:var(--raised);"
    } else {
        "display:flex;align-items:center;gap:12px;flex-wrap:wrap;box-sizing:border-box;padding:4px 16px;border-radius:8px;border:1px solid var(--border);background:var(--bg);"
    }
}

/// An outlined pill button (Add binding, Reset all, Remove, Discard, Back).
fn outlined_pill_style(disabled: bool) -> &'static str {
    if disabled {
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.5;cursor:not-allowed;opacity:0.5;min-height:var(--hit-min);min-width:var(--hit-min);"
    } else {
        "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
    }
}

/// The cream filled Rebind pill in a binding slot.
fn cream_pill_style() -> &'static str {
    "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--sticker);background:var(--sticker);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
}

/// The pink Save pill.
fn primary_pill_style() -> &'static str {
    "display:inline-flex;align-items:center;justify-content:center;box-sizing:border-box;padding:12px 16px;border-radius:999px;border:1px solid var(--accent-strong);background:var(--accent);color:var(--bg);font-family:var(--font-body);font-size:var(--text-body);font-weight:700;line-height:1.5;cursor:pointer;min-height:var(--hit-min);min-width:var(--hit-min);"
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitagames_input::DeviceId;

    fn pad(id: u64) -> Device {
        Device::new(DeviceId(id), format!("Pad {id}"), format!("guid-{id}"))
    }

    #[test]
    fn the_target_list_is_the_keyboard_then_every_gamepad() {
        let pads = vec![pad(1), pad(2)];
        let list = targets(&pads);
        assert_eq!(list.len(), 3);
        assert!(list[0].is_keyboard());
        assert_eq!(list[1].device(), "guid-1");
        assert_eq!(list[2].label(), "Pad 2");
    }

    #[test]
    fn the_list_cells_are_the_targets_the_actions_and_the_globals() {
        let pads = vec![pad(1)];
        let cells = list_cells(&pads);
        // keyboard + one pad + 12 actions + reset/save/discard.
        assert_eq!(cells.len(), 2 + Action::ALL.len() + 3);
        assert_eq!(cells[0], ListCell::Target(0));
        assert_eq!(cells[1], ListCell::Target(1));
        assert_eq!(cells[2], ListCell::Action(Action::NavigateUp));
        assert_eq!(cells[cells.len() - 3], ListCell::ResetAll);
        assert_eq!(cells[cells.len() - 1], ListCell::Discard);
    }

    #[test]
    fn a_detail_lists_a_rebind_and_remove_per_binding_then_the_globals() {
        let maps = InputMaps::new();
        let session = RemapSession::new(RemapTarget::keyboard(), &maps);
        // Confirm is Enter and Space on the keyboard.
        let cells = detail_cells(&session, Action::Confirm);
        assert_eq!(
            cells,
            [
                DetailCell::Rebind {
                    action: Action::Confirm,
                    index: 0
                },
                DetailCell::Remove {
                    action: Action::Confirm,
                    index: 0
                },
                DetailCell::Rebind {
                    action: Action::Confirm,
                    index: 1
                },
                DetailCell::Remove {
                    action: Action::Confirm,
                    index: 1
                },
                DetailCell::Add(Action::Confirm),
                DetailCell::Reset(Action::Confirm),
                DetailCell::Back,
            ]
        );

        // An action with no bindings still offers add/reset/back.
        let mut session = RemapSession::new(RemapTarget::keyboard(), &maps);
        session.remove_binding(Action::Confirm, 0);
        session.remove_binding(Action::Confirm, 0);
        let cells = detail_cells(&session, Action::Confirm);
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0], DetailCell::Add(Action::Confirm));
        assert_eq!(cells[2], DetailCell::Back);
    }

    #[test]
    fn a_row_summarises_an_unbound_action_honestly() {
        let maps = InputMaps::new();
        let mut session = RemapSession::new(RemapTarget::keyboard(), &maps);
        session.remove_binding(Action::Confirm, 0);
        session.remove_binding(Action::Confirm, 0);
        assert_eq!(binding_summary(&session, Action::Confirm), "unbound");
    }

    #[test]
    fn a_denied_pad_shows_the_one_line_fix() {
        let denied = PadAccess::Denied {
            devices: 2,
            group: pitagames_input::GroupState::NotMember,
        };
        let notice = permission_notice(&denied, false).expect("a denial shows a notice");
        assert!(notice.contains("input group"));
        assert!(notice.contains("usermod"));
    }

    #[test]
    fn a_usable_pad_or_an_empty_controller_list_shows_no_notice() {
        assert_eq!(permission_notice(&PadAccess::Usable, false), None);
        assert_eq!(permission_notice(&PadAccess::NoDevices, false), None);
    }

    #[test]
    fn a_denial_is_silenced_once_the_worker_names_a_pad() {
        // The no-false-positive guard: input already reaches the launcher.
        let denied = PadAccess::Denied {
            devices: 1,
            group: pitagames_input::GroupState::Member,
        };
        assert_eq!(permission_notice(&denied, true), None);
    }
}
