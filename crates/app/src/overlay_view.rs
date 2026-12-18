//! The console overlay's Dioxus seam.
//!
//! The rows and focus live in the framework-free [`crate::overlay`]; this module
//! only draws them. It is a fixed, full-window backdrop with a centred panel, so
//! it covers whatever screen the launcher is showing without becoming a route
//! (the shell beneath keeps its scroll position and focus).
//!
//! A click is wired the same way the d-pad is: a row calls `on_choose` with its
//! [`OverlayChoice`] (a disabled row calls nothing), and the backdrop closes the
//! menu. `App` owns both handlers, so a pointer and a controller take the same
//! path.
//!
//! The panel follows the "Console overlay" Penpot board: a `--surface` card on
//! the dimmed backdrop, a Fredoka title and clock, stacked `--bg` rows, a divider
//! before the power group, and the muted controller/close-hint footer. The
//! focused row wears the board's cream `--sticker` 2px inner ring (the same
//! no-layout-shift `border-color` + `box-shadow` technique as
//! [`crate::focus::ring_style`], in the redesign's cream rather than the old
//! blue).

use dioxus::prelude::*;

use pitagames_core::i18n::t;

use crate::overlay::OverlayChoice;

/// Props for [`OverlayView`].
#[derive(Props, Clone, PartialEq)]
pub struct OverlayViewProps {
    /// The open model: its rows and focus.
    pub entries: Vec<crate::overlay::OverlayEntry>,
    /// The focused row index.
    pub focused: Option<usize>,
    /// The controller + battery line.
    pub status: String,
    /// The wall clock, as `HH:MM`.
    pub clock: String,
    /// A row was chosen (a pointer click).
    pub on_choose: EventHandler<OverlayChoice>,
    /// The backdrop was clicked.
    pub on_close: EventHandler<()>,
}

/// The focused row's cream ring, drawn inside the existing 1px border.
///
/// A 1px `--sticker` border plus a 1px inset shadow reads as the board's 2px
/// inner stroke without changing the row's layout box.
const ROW_FOCUS: &str = "border-color:var(--sticker);box-shadow:inset 0 0 0 1px var(--sticker);";

/// The unfocused counterpart; names the same properties so Dioxus clears the
/// ring when focus moves away.
const ROW_RING_OFF: &str = "border-color:var(--border);box-shadow:none;";

/// Inline style fragment for a menu row's focus ring.
fn row_ring(focused: bool) -> &'static str {
    if focused { ROW_FOCUS } else { ROW_RING_OFF }
}

#[allow(non_snake_case)]
pub fn OverlayView(props: OverlayViewProps) -> Element {
    let entries = props.entries;
    let focused = props.focused;
    let status = props.status;
    let clock = props.clock;
    let on_choose = props.on_choose;
    let on_close = props.on_close;
    let controller_line = t("overlay.controller").replace("{status}", &status);
    // The board separates the shell actions from the power group with a 1px
    // rule. The power rows are the `OverlayChoice::Power` entries; the session's
    // trailing "Exit to desktop" is also a `Power` choice but sits after the
    // group, so only the first power entry opens the divider.
    let divider_before = entries
        .iter()
        .position(|entry| matches!(entry.choice, Some(OverlayChoice::Power(_))));

    rsx! {
        div {
            style: "position:fixed;inset:0;z-index:100;display:flex;align-items:center;justify-content:center;background:rgba(11,11,16,0.67);",
            onclick: move |_| on_close.call(()),
            div {
                style: "width:min(560px,90vw);max-height:82vh;overflow-y:auto;box-sizing:border-box;display:flex;flex-direction:column;gap:12px;padding:20px 24px;border-radius:16px;background:var(--surface);border:1px solid var(--border);box-shadow:0 18px 60px rgba(0,0,0,0.55);",
                onclick: move |event| event.stop_propagation(),

                div {
                    style: "display:flex;align-items:baseline;justify-content:space-between;gap:12px;",
                    span {
                        style: "font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                        {t("overlay.menu")}
                    }
                    span {
                        style: "font-family:var(--font-display);font-size:var(--text-heading);font-weight:600;line-height:1.2;color:var(--text);",
                        "{clock}"
                    }
                }

                div {
                    style: "display:flex;flex-direction:column;gap:8px;",

                    for (index, entry) in entries.iter().enumerate() {
                        {
                            let enabled = entry.is_enabled();
                            let is_focused = focused == Some(index);
                            let ring = row_ring(is_focused);
                            let label = entry.label.clone();
                            let detail = entry.detail.clone();
                            let choice = entry.choice;
                            let background = if is_focused { "var(--raised)" } else { "var(--bg)" };
                            let label_color = if enabled { "var(--text)" } else { "var(--text-disabled)" };
                            let detail_color = if enabled { "var(--text-muted)" } else { "var(--text-disabled)" };
                            let cursor = if enabled { "pointer" } else { "default" };
                            rsx! {
                                if divider_before == Some(index) && index > 0 {
                                    div {
                                        style: "height:1px;background:var(--border);",
                                    }
                                }
                                div {
                                    onclick: move |_| {
                                        if let Some(choice) = choice {
                                            on_choose.call(choice);
                                        }
                                    },
                                    style: "box-sizing:border-box;display:flex;flex-direction:column;justify-content:center;gap:2px;min-height:var(--hit-min);padding:10px 16px;border-radius:12px;background:{background};border:1px solid var(--border);cursor:{cursor};{ring}",
                                    span {
                                        style: "font-size:var(--text-body);font-weight:600;line-height:1.3;color:{label_color};",
                                        "{label}"
                                    }
                                    span {
                                        style: "font-size:var(--text-caption);line-height:1.3;color:{detail_color};",
                                        "{detail}"
                                    }
                                }
                            }
                        }
                    }
                }

                div {
                    style: "display:flex;align-items:center;gap:10px;font-size:var(--text-caption);font-weight:500;color:var(--text-muted);",
                    span { "{controller_line}" }
                    span {
                        style: "margin-left:auto;",
                        {t("overlay.close_hint")}
                    }
                }
            }
        }
    }
}
