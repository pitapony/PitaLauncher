//! The in-app on-screen keyboard's bottom sheet.
//!
//! The rules live in [`pitagames_input::OnScreenKeyboard`] — the layout, shift,
//! the symbol layer, the character caret and the text. This module is only the
//! Dioxus seam: it draws the sheet, rings the focused key and turns a click into
//! `press_at`, so the pointer and the d-pad walk the same model.
//!
//! The sheet is an overlay, not a route. A screen opens it when the pad's
//! `Search` button arrives (or a pointer clicks the keyboard button) and keeps
//! draining its own [`ActionChannel`](crate::focus::ActionChannel); while it is
//! open the screen hands each action to [`OnScreenKeyboard::handle`], so `Back`
//! cancels the typing without leaving the screen behind it.
//!
//! `Done` does not write anything itself: the screen learns the text through
//! `on_done` and decides what it means (a filter, a profile name). A cancel
//! discards the edit and leaves the screen's previous text untouched, which is
//! why the model is seeded with a copy on open.
//!
//! The sheet follows the "On-screen keyboard" Penpot board: a `--surface` sheet
//! with a Fredoka title and muted caption, a dark `--bg` input box with a cream
//! border and pink caret, centred rows of dark keys, the editing row's pink
//! `Done` pill, and a footer with the outlined Cancel pill on the left and the
//! pad hint on the right. The focused key wears the board's cream `--sticker`
//! 2px inner ring (the same no-layout-shift `border-color` + `box-shadow`
//! technique as [`crate::focus::ring_style`], in the redesign's cream rather
//! than the old blue).

use dioxus::prelude::*;
use pitagames_core::i18n::t;
use pitagames_input::{OnScreenKeyboard, OskKey, OskPress};

/// The focused key's cream ring, drawn inside the existing 1px border.
///
/// A 1px `--sticker` border plus a 1px inset shadow reads as the board's 2px
/// inner stroke without changing the key's layout box.
const KEY_FOCUS: &str = "border-color:var(--sticker);box-shadow:inset 0 0 0 1px var(--sticker);";

/// The unfocused counterpart; names the same properties so Dioxus clears the
/// ring when focus moves away.
const KEY_RING_OFF: &str = "border-color:var(--border);box-shadow:none;";

/// Inline style fragment for a key's focus ring.
fn key_ring(focused: bool) -> &'static str {
    if focused { KEY_FOCUS } else { KEY_RING_OFF }
}

/// Props for the sheet.
#[derive(Props, Clone, PartialEq)]
pub struct OskSheetProps {
    /// What the text is for, printed above it ("Search your library").
    pub title: String,
    /// The keyboard model the screen owns.
    pub keyboard: Signal<OnScreenKeyboard>,
    /// `Done`: the committed text.
    pub on_done: EventHandler<String>,
    /// `Back`, or the Cancel button: the sheet closes and nothing is applied.
    pub on_cancel: EventHandler<()>,
}

/// One key of the grid, already resolved for the visible layer.
struct Cell {
    index: usize,
    key: OskKey,
    caption: String,
}

/// The bottom sheet.
#[allow(non_snake_case)]
pub fn OskSheet(props: OskSheetProps) -> Element {
    let mut keyboard = props.keyboard;
    let on_done = props.on_done;
    let on_cancel = props.on_cancel;
    let title = props.title.clone();

    // Resolve the visible layout before the RSX so the handlers below do not
    // hold a read guard while they write.
    let rows: Vec<Vec<Cell>> = {
        let snapshot = keyboard.read();
        let shift = snapshot.shift();
        let layer = snapshot.layer();
        let mut index = 0usize;
        snapshot
            .rows()
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|key| {
                        let cell = Cell {
                            index,
                            key,
                            caption: key.caption(shift, layer),
                        };
                        index += 1;
                        cell
                    })
                    .collect()
            })
            .collect()
    };
    let (focus, shift) = {
        let snapshot = keyboard.read();
        (snapshot.focus_index(), snapshot.shift())
    };
    let (before, after) = {
        let snapshot = keyboard.read();
        let (before, after) = snapshot.split_at_caret();
        (before.to_string(), after.to_string())
    };
    let pointer_hint = t("osk.hint_pointer");

    rsx! {
        div {
            style: "position:fixed;inset:0;z-index:60;display:flex;align-items:flex-end;justify-content:center;background:rgba(11,11,16,0.66);",

            div {
                style: "width:100%;max-width:1490px;margin:0 20px 28px;padding:24px;box-sizing:border-box;border-radius:24px;background:var(--surface);border:1px solid var(--border);box-shadow:0 18px 48px rgba(0,0,0,0.55);display:flex;flex-direction:column;gap:16px;",

                div {
                    style: "display:flex;align-items:baseline;justify-content:space-between;gap:12px;",
                    span {
                        style: "font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                        "{title}"
                    }
                    span {
                        style: "font-size:var(--text-caption);font-weight:500;color:var(--text-muted);",
                        {t("penpot.osk.caption")}
                    }
                }

                div {
                    style: "box-sizing:border-box;min-height:46px;padding:10px 16px;border-radius:12px;background:var(--bg);border:2px solid var(--sticker);color:var(--text);font-size:var(--text-body);font-weight:600;line-height:1.4;white-space:pre-wrap;word-break:break-word;",
                    span { "{before}" }
                    span {
                        style: "color:var(--accent);",
                        "▏"
                    }
                    span { "{after}" }
                }

                for (row_index, row) in rows.into_iter().enumerate() {
                    div {
                        key: "osk-row-{row_index}",
                        style: "display:flex;align-items:center;justify-content:center;gap:8px;",
                        for cell in row {
                            {
                                let index = cell.index;
                                let key = cell.key;
                                let caption = cell.caption.clone();
                                let focused = focus == Some(index);
                                let ring = key_ring(focused);
                                // Character keys grow to a uniform 100px cap and
                                // centre; the editing row's keys keep the board's
                                // fixed widths and let Space take the rest.
                                let width = match key {
                                    OskKey::Space => "flex:1 1 0;",
                                    OskKey::Shift | OskKey::Backspace => "flex:0 0 120px;",
                                    OskKey::Layer => "flex:0 0 84px;",
                                    OskKey::CaretLeft | OskKey::CaretRight => "flex:0 0 56px;",
                                    OskKey::Clear | OskKey::Done => "flex:0 0 88px;",
                                    OskKey::Char { .. } => "flex:1 1 0;max-width:100px;",
                                };
                                let accent = if key == OskKey::Done {
                                    "background:var(--accent);color:var(--bg);font-weight:700;border-radius:999px;"
                                } else if key == OskKey::Shift && shift {
                                    "background:var(--accent);color:var(--bg);"
                                } else if focused {
                                    "background:var(--raised);color:var(--text);"
                                } else {
                                    "background:var(--bg);color:var(--text);"
                                };
                                rsx! {
                                    button {
                                        key: "osk-key-{index}",
                                        onclick: move |_| {
                                            let press = keyboard.write().press_at(index);
                                            match press {
                                                OskPress::Submit => {
                                                    let text = keyboard.read().text().to_string();
                                                    on_done.call(text);
                                                }
                                                OskPress::Cancel => on_cancel.call(()),
                                                OskPress::Idle | OskPress::Edited => {}
                                            }
                                        },
                                        style: "box-sizing:border-box;{width}min-width:var(--hit-min);min-height:var(--hit-min);height:56px;border-radius:8px;border:1px solid var(--border);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;line-height:1;cursor:pointer;{accent}{ring}",
                                        "{caption}"
                                    }
                                }
                            }
                        }
                    }
                }

                div {
                    style: "display:flex;align-items:center;gap:12px;",
                    button {
                        onclick: move |_| on_cancel.call(()),
                        style: "box-sizing:border-box;height:46px;min-height:var(--hit-min);min-width:var(--hit-min);padding:0 20px;border-radius:999px;border:1px solid var(--border);background:transparent;color:var(--text);font-family:var(--font-body);font-size:var(--text-body);font-weight:600;cursor:pointer;",
                        {t("osk.cancel")}
                    }
                    span {
                        style: "margin-left:auto;font-size:var(--text-caption);font-weight:500;color:var(--text-muted);",
                        title: "{pointer_hint}",
                        {t("osk.hint_pad")}
                    }
                }
            }
        }
    }
}
