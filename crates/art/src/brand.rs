//! The splash's brand mascot, embedded and served like game art.
//!
//! The full-body mascot (`assets/branding/pita-launcher-mascot-full.png`) is a
//! raster with no vector source, and the renderer boundary forbids `file://`
//! and base64-inlined art. So it takes the same path as game art: decode the
//! embedded PNG, encode it lossless WebP, write it to the art cache under a
//! reserved source key, and let the token-guarded loopback server hand the
//! webview a `http://127.0.0.1:<port>/<token>/<sha256>-brand.webp` URL.
//!
//! Preparing it synchronously at startup — before the window exists — means
//! the splash's first frame already has the URL, so there is no placeholder
//! and no pop-in on the one surface whose job is to appear instantly.

use crate::cache::ArtCache;
use crate::fetch::encode_webp;
use crate::{ArtServer, ArtSize, Result};

/// The reserved source URL the splash mascot's cache key is derived from.
///
/// It never reaches the network: the bytes come from [`SPLASH_MASCOT_PNG`].
pub const SPLASH_MASCOT_SOURCE: &str = "brand://pita-launcher/splash-mascot";

/// The full-body mascot (ears, hoodie and controller), transparent background.
pub const SPLASH_MASCOT_PNG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../assets/branding/pita-launcher-mascot-full.png"
));

/// Decode the embedded mascot and write its lossless WebP to the cache.
///
/// Idempotent: re-encoding overwrites the same key, so a code update cannot
/// leave a stale mascot behind.
pub fn prepare_splash_mascot(cache: &ArtCache) -> Result<()> {
    let image = image::load_from_memory(SPLASH_MASCOT_PNG)?;
    let webp = encode_webp(&image)?;
    cache.write(SPLASH_MASCOT_SOURCE, ArtSize::Brand, &webp)?;
    Ok(())
}

/// The loopback URL the webview loads the mascot from.
pub fn splash_mascot_url(server: &ArtServer, cache: &ArtCache) -> String {
    server.image_url(cache, SPLASH_MASCOT_SOURCE, ArtSize::Brand)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::header;

    #[test]
    fn the_embedded_mascot_is_the_full_body_portrait() {
        let image = image::load_from_memory(SPLASH_MASCOT_PNG).unwrap();
        assert_eq!(
            (image.width(), image.height()),
            (578, 700),
            "the full-body mascot keeps its ears, hoodie and controller"
        );
        assert!(image.color().has_alpha(), "the corners are transparent");
    }

    #[test]
    fn preparing_writes_a_decodable_webp_to_the_brand_key() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(dir.path().to_path_buf());
        cache.ensure_dir().unwrap();

        prepare_splash_mascot(&cache).unwrap();
        assert!(cache.exists(SPLASH_MASCOT_SOURCE, ArtSize::Brand));

        let bytes = cache.read(SPLASH_MASCOT_SOURCE, ArtSize::Brand).unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (578, 700));
        assert!(decoded.color().has_alpha());
    }

    #[tokio::test]
    async fn the_loopback_server_serves_the_mascot_under_its_token() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ArtCache::new(dir.path().to_path_buf());
        cache.ensure_dir().unwrap();
        prepare_splash_mascot(&cache).unwrap();
        let server = ArtServer::start(cache.clone()).await.unwrap();

        let url = splash_mascot_url(&server, &cache);
        assert!(url.ends_with("-brand.webp"), "{url}");
        let response = reqwest::get(&url).await.unwrap();
        assert_eq!(response.status(), 200);
        assert_eq!(
            response.headers().get(header::CONTENT_TYPE).unwrap(),
            "image/webp"
        );
        let bytes = response.bytes().await.unwrap();
        assert!(!bytes.is_empty());
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (578, 700));

        // The random token still guards the brand asset.
        let forged = url.replace(&server.token, "wrong-token");
        assert_eq!(reqwest::get(&forged).await.unwrap().status(), 404);
    }
}
