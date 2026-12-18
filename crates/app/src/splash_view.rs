//! The startup splash's Dioxus seam.
//!
//! The visibility state lives in the framework-free [`crate::splash`]; this
//! module only draws it. It is a fixed, full-window backdrop drawn as the last
//! child of the app root, so it covers the library while the scan finishes and
//! uncovers it the instant it is dismissed — the grid is already painted
//! underneath, so the splash never delays the cold start.
//!
//! The layout is the approved 1920×1080 design: a cream sticker badge with the
//! full-body mascot cut-out and a 4 px accent ring, the outlined Fredoka
//! wordmark, the muted "Scanning libraries…" status line, and a 320 px progress
//! track with a pink 40 % fill and the heart knob at its end.
//!
//! - **Mascot:** the full-body illustration is a raster with no vector source
//!   (`assets/branding/pita-launcher-mascot-full.png`). The renderer boundary
//!   forbids `file://` and base64-inlined art, so it is served through the same
//!   token-guarded loopback server as game art (`pitagames_art::brand`). `main`
//!   starts the art pipeline before the window exists, so the URL is present on
//!   the first frame and the splash never shows a placeholder or a pop-in. If
//!   preparing the asset failed, the badge falls back to the heart motif.
//! - **Wordmark:** no webfont can load here (this build ignores a `<style>`
//!   element and the boundary forbids CSS injection from JavaScript), so "Pita
//!   Launcher" travels as the exact Fredoka SemiBold outline in
//!   [`crate::splash_wordmark`]. It is exposed to assistive tech as an image
//!   labelled with the catalog's `app.name`.
//! - **Status line:** real, translated text from the catalog, in the body font
//!   stack (Nunito with a system sans fallback).
//!
//! Every colour comes from `pitagames_core::design` and every size from
//! [`crate::splash`]. There is no motion: the `no_screen_ships_motion` guard in
//! [`crate::shell`] keeps it still, so a run that asked for reduced motion loses
//! nothing by suppressing it.

use dioxus::prelude::*;

use pitagames_core::design;
use pitagames_core::i18n::t;

use crate::splash::{
    BADGE_RADIUS, BADGE_RING, BADGE_SIZE, HERO_GAP, KNOB_SIZE, LOADING_GAP, MASCOT_HEIGHT,
    MASCOT_WIDTH, STACK_GAP, TRACK_HEIGHT, TRACK_WIDTH, WORDMARK_HEIGHT, WORDMARK_WIDTH, knob_left,
    track_fill_width,
};
use crate::splash_wordmark::WORDMARK_PATH;

/// The mascot's heart glyph, in the Penpot path's own 32×32 box (origin
/// 912, 820.733). Reused for the progress knob and the badge fallback.
const HEART_VIEW_BOX: &str = "912 820.733 32 32";
const HEART_PATH: &str = "M928.0001831054688,848.9667358398438L926.0669555664062,847.206787109375C919.2002563476562,840.9801025390625,914.6669311523438,836.8734741210938,914.6669311523438,831.8334350585938C914.6669311523438,827.7267456054688,917.8936157226562,824.5001220703125,922.0001831054688,824.5001220703125C924.3202514648438,824.5001220703125,926.5469360351562,825.580078125,928.0001831054688,827.2868041992188C929.4535522460938,825.580078125,931.6802368164062,824.5001220703125,934.0001831054688,824.5001220703125C938.1068725585938,824.5001220703125,941.3335571289062,827.7267456054688,941.3335571289062,831.8334350585938C941.3335571289062,836.8734741210938,936.8002319335938,840.9801025390625,929.9335327148438,847.2200927734375L928.0001831054688,848.9667358398438Z";

/// Properties for [`SplashView`].
#[derive(Props, Clone, PartialEq)]
pub struct SplashViewProps {
    /// Loopback URL for the full-body mascot, prepared before launch. `None`
    /// falls back to the heart motif inside the badge.
    pub mascot_url: Option<String>,
}

/// The startup splash overlay: the mascot sticker, the wordmark and what it is
/// waiting on.
#[allow(non_snake_case)]
pub fn SplashView(props: SplashViewProps) -> Element {
    let SplashViewProps { mascot_url } = props;
    let background = design::SPLASH_BACKGROUND.hex();
    let sticker = design::BRAND_STICKER.hex();
    let accent = design::SPLASH_ACCENT.hex();
    let track = design::RAISED.hex();
    let text = design::TEXT.hex();
    let muted = design::SPLASH_TEXT_MUTED.hex();

    let overlay_style = format!(
        "position:fixed;inset:0;z-index:200;display:flex;flex-direction:column;\
         align-items:center;justify-content:center;gap:{STACK_GAP}px;\
         padding:clamp(24px,8.8vh,96px) clamp(24px,5vw,96px);box-sizing:border-box;\
         background:{background};color:{text};\
         font-family:'Nunito','DejaVu Sans',sans-serif;overflow:hidden;"
    );
    let hero_style =
        format!("display:flex;flex-direction:column;align-items:center;gap:{HERO_GAP}px;");
    let badge_style = format!(
        "box-sizing:border-box;flex:none;width:{BADGE_SIZE}px;height:{BADGE_SIZE}px;\
         display:flex;align-items:center;justify-content:center;\
         background:{sticker};border:{BADGE_RING}px solid {accent};\
         border-radius:{BADGE_RADIUS}px;overflow:hidden;"
    );
    let mascot_style = format!(
        "flex:none;width:{MASCOT_WIDTH}px;height:{MASCOT_HEIGHT}px;\
         object-fit:contain;display:block;pointer-events:none;user-select:none;"
    );
    let wordmark_style = "display:block;max-width:100%;height:auto;flex:none;";
    let loading_style = format!(
        "display:flex;flex-direction:column;align-items:center;gap:{LOADING_GAP}px;\
         width:{TRACK_WIDTH}px;max-width:100%;"
    );
    let status_style = format!(
        "font-family:'Nunito','DejaVu Sans',sans-serif;font-size:24px;font-weight:500;\
         line-height:1.4;color:{muted};text-align:center;"
    );
    let progress_style =
        format!("position:relative;flex:none;width:{TRACK_WIDTH}px;height:{KNOB_SIZE}px;");
    let track_style = format!(
        "position:absolute;left:0;top:{}px;width:{TRACK_WIDTH}px;height:{TRACK_HEIGHT}px;\
         border-radius:999px;background:{track};",
        (KNOB_SIZE - TRACK_HEIGHT) / 2
    );
    let fill_style = format!(
        "position:absolute;left:0;top:{}px;width:{}px;height:{TRACK_HEIGHT}px;\
         border-radius:999px;background:{accent};",
        (KNOB_SIZE - TRACK_HEIGHT) / 2,
        track_fill_width()
    );
    let knob_style = format!(
        "position:absolute;left:{}px;top:0;width:{KNOB_SIZE}px;height:{KNOB_SIZE}px;display:block;",
        knob_left()
    );

    rsx! {
        div {
            style: "{overlay_style}",
            div {
                style: "{hero_style}",
                div {
                    style: "{badge_style}",
                    if let Some(url) = mascot_url {
                        img {
                            src: "{url}",
                            alt: "",
                            draggable: "false",
                            style: "{mascot_style}",
                        }
                    } else {
                        // Only when the embedded mascot could not be prepared:
                        // the mascot's own heart motif keeps the badge from
                        // looking broken.
                        svg {
                            width: "128",
                            height: "128",
                            view_box: HEART_VIEW_BOX,
                            "aria-hidden": "true",
                            style: "display:block;",
                            path {
                                fill: "{accent}",
                                d: HEART_PATH,
                            }
                        }
                    }
                }
                svg {
                    width: "{WORDMARK_WIDTH}",
                    height: "{WORDMARK_HEIGHT}",
                    view_box: "0 0 {WORDMARK_WIDTH} {WORDMARK_HEIGHT}",
                    role: "img",
                    "aria-label": t("app.name"),
                    style: "{wordmark_style}",
                    path {
                        fill: "{text}",
                        d: WORDMARK_PATH,
                    }
                }
            }
            div {
                style: "{loading_style}",
                span {
                    style: "{status_style}",
                    {t("library.scanning")}
                }
                div {
                    style: "{progress_style}",
                    "aria-hidden": "true",
                    div { style: "{track_style}" }
                    div { style: "{fill_style}" }
                    svg {
                        width: "{KNOB_SIZE}",
                        height: "{KNOB_SIZE}",
                        view_box: HEART_VIEW_BOX,
                        style: "{knob_style}",
                        path {
                            fill: "{accent}",
                            d: HEART_PATH,
                        }
                    }
                }
            }
        }
    }
}
