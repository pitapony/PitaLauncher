//! The startup splash's Dioxus seam.
//!
//! The visibility state lives in the framework-free [`crate::splash`]; this
//! module only draws it. It is a fixed, full-window backdrop drawn as the last
//! child of the app root, so it covers the library while the scan finishes and
//! uncovers it the instant it is dismissed — the grid is already painted
//! underneath, so the splash never delays the cold start.
//!
//! ## The mark
//!
//! The brand asset is a **raster** (`assets/branding/pita-launcher-mascot-*.png`,
//! ADR-0032): the designer's mascot, an ornate sticker of a dog with headphones
//! and a controller, with no vector source. Drawn *inline* (the renderer
//! boundary forbids `file://` and base64-inlined art), a faithful copy of that
//! illustration is not a "small mark" — it is dozens of bezier paths, and it
//! would either be an unfaithful imitation or a second copy of the art to keep
//! in sync. The two faithful options for a raster are (1) serve it through the
//! token-guarded loopback server `crates/art` owns — the "art is served, not
//! inlined" path — or (2) draw a small inline SVG mark plus the wordmark in the
//! design tokens' type.
//!
//! This surface takes **(2)**. A splash lives for at most ~1 s, is dismissed on
//! its own, and must add no latency; serving the raster would make it depend on
//! the art pipeline being up (the art server starts in the *asynchronous*
//! bootstrap, which may land after the first frame), so the mascot would pop in
//! behind a placeholder — a visible flicker on the one surface whose whole job is
//! to appear instantly. An inline mark paints on the first frame with no
//! dependency, no cache write and no round trip. The mark is the mascot's own
//! motif — the accent-pink heart it holds on its controller — inside a card
//! ring, drawn with the same design tokens the rest of the UI uses
//! (`pitagames_core::design::ACCENT` / `CARD`), so the splash and the app cannot
//! drift apart.
//!
//! The wordmark reads `--text-title` and the "Scanning…" line reuses the library
//! screen's own copy, so the 10-foot console shell's scale and the wording both
//! come from the tokens and the catalog rather than a second table. There is no
//! motion: the `no_screen_ships_motion` guard in [`crate::shell`] keeps the mark
//! static, so a run that asked for reduced motion loses nothing by suppressing it.
//!
//! [`crate::splash`]: crate::splash

use dioxus::prelude::*;

use pitagames_core::design;
use pitagames_core::i18n::t;

/// The brand mark, inline.
///
/// A card ring in the accent pink around the mascot's heart motif. Decorative:
/// the wordmark beside it carries the name, so a screen reader skips the glyph.
#[allow(non_snake_case)]
fn SplashMark() -> Element {
    let accent = design::ACCENT.hex();
    let card = design::CARD.hex();
    rsx! {
        svg {
            width: "120",
            height: "120",
            view_box: "0 0 96 96",
            "aria-hidden": "true",
            circle {
                cx: "48",
                cy: "48",
                r: "43",
                fill: "{card}",
                stroke: "{accent}",
                stroke_width: "4",
            }
            // The mascot holds a heart on its controller; that motif, centred in
            // the ring, is the whole mark.
            path {
                transform: "translate(24,26) scale(2)",
                fill: "{accent}",
                d: "M12 21.35l-1.45-1.32C5.4 15.36 2 12.28 2 8.5 2 5.42 4.42 3 7.5 3c1.74 0 3.41.81 4.5 2.09C13.09 3.81 14.76 3 16.5 3 19.58 3 22 5.42 22 8.5c0 3.78-3.4 6.86-8.55 11.54L12 21.35z",
            }
        }
    }
}

/// The startup splash overlay: the mark, the wordmark and what it is waiting on.
#[allow(non_snake_case)]
pub fn SplashView() -> Element {
    rsx! {
        div {
            style: "position:fixed;inset:0;z-index:200;display:flex;flex-direction:column;align-items:center;justify-content:center;gap:20px;background:var(--bg);",
            SplashMark {}
            span {
                style: "font-size:var(--text-title);font-weight:700;color:#ffffff;",
                {t("app.name")}
            }
            span {
                style: "font-size:var(--text-caption);color:var(--text-muted);",
                {t("library.scanning")}
            }
        }
    }
}
