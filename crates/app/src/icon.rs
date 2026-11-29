//! The launcher's icon: the mascot raster, decoded to RGBA at runtime.
//!
//! The brand mark is a raster — `assets/branding/pita-launcher-mascot-256.png`,
//! derived from the designer's mascot — and no vector exists. The packaged theme
//! icon (`packaging/pitagames.svg`) embeds the same PNG as a data URL, so the
//! menu entry, the window and the tray all show one mark.
//!
//! The window (`tao::window::Icon`) and the tray (`trayicon::Icon`) need RGBA
//! pixels and there is no SVG rasteriser in the dependency set, so [`rgba`]
//! decodes the embedded PNG once and resizes it to whatever size is asked for.

use std::sync::OnceLock;

/// The mascot PNG, embedded so the shipped binary carries its own icon.
const MASCOT_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/branding/pita-launcher-mascot-256.png"
));

/// The size used for the window and tray icons.
pub const DEFAULT_SIZE: u32 = 64;

/// The decoded mascot, parsed once and reused for every size.
fn mascot() -> &'static image::DynamicImage {
    static MASCOT: OnceLock<image::DynamicImage> = OnceLock::new();
    MASCOT.get_or_init(|| {
        image::load_from_memory(MASCOT_PNG).expect("the embedded mascot PNG decodes")
    })
}

/// RGBA8 pixels, row-major, `size × size`.
///
/// A request for the source's own size returns its pixels unchanged; any other
/// size is resampled with a Lanczos filter, so the rounded, transparent mark
/// stays crisp at 16 px and 256 px alike.
pub fn rgba(size: u32) -> Vec<u8> {
    let source = mascot();
    if source.width() == size && source.height() == size {
        return source.to_rgba8().into_raw();
    }
    source
        .resize_exact(size, size, image::imageops::FilterType::Lanczos3)
        .to_rgba8()
        .into_raw()
}

/// The icon as tao's window icon, or `None` if the buffer is refused.
pub fn window_icon(size: u32) -> Option<dioxus::desktop::tao::window::Icon> {
    dioxus::desktop::tao::window::Icon::from_rgba(rgba(size), size, size).ok()
}

/// The icon as the tray's icon type.
pub fn tray_icon(size: u32) -> Option<dioxus::desktop::trayicon::Icon> {
    dioxus::desktop::trayicon::Icon::from_rgba(rgba(size), size, size).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_embedded_mascot_decodes_to_the_shipped_square() {
        let source = mascot();
        assert_eq!((source.width(), source.height()), (256, 256));
        assert!(
            source.color().has_alpha(),
            "the mascot has transparent corners"
        );
    }

    #[test]
    fn the_buffer_is_square_rgba() {
        for size in [16, 32, 64, 256] {
            assert_eq!(rgba(size).len(), (size * size * 4) as usize);
        }
    }

    #[test]
    fn the_source_size_is_returned_without_resampling() {
        assert_eq!(rgba(256), mascot().to_rgba8().into_raw());
    }

    #[test]
    fn the_mark_carries_transparency() {
        // The corners of the 256 px source are transparent, so the icon is not
        // a solid tile the way a placeholder would be.
        let pixels = rgba(256);
        assert!(
            pixels.as_chunks::<4>().0.iter().any(|px| px[3] == 0),
            "at least one pixel is fully transparent"
        );
    }

    #[test]
    fn the_resized_icon_keeps_a_drawn_centre() {
        // The mascot's body sits at the centre; a resize keeps it visible
        // rather than dropping the mark.
        let size = 32;
        let pixels = rgba(size);
        let centre_alpha = pixels[((16 * size + 16) * 4 + 3) as usize];
        assert!(centre_alpha > 0, "the centre pixel is drawn");
    }
}
