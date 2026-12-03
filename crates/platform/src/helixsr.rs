//! The HelixSR pin registry.
//!
//! HelixSR is the upscaler intended for the RX 5700 XT (RDNA 1) and offered as
//! `experimental` on RDNA 4 (ADR-0004). It is a **single** upstream project
//! (`lonewolf0622/HelixSR`) whose zip carries both modes — HelixSR Scaler and the
//! FSR 3.1 drop-in. The launcher never reimplements upstream's installer; what it
//! pins here is the **release zip** it downloads and SHA-256-verifies before a
//! byte lands (ADR-0024).
//!
//! Three things live in this module, all framework-free:
//!
//! - [`HelixsrPin`] — one pinned release. [`HelixsrPin::pinned`] resolves it to
//!   the [`PinnedRelease`](pitagames_mods::release::PinnedRelease) the shared
//!   fetcher verifies, so a digest that is not the pin is refused before
//!   anything is unpacked.
//! - [`HelixsrRegistry`] — the shipped + user pin file. The shipped pins are
//!   **data** (`crates/platform/data/helixsr-pins.toml`, embedded at build time),
//!   mirroring the DLSSNR backend pins (`crate::nr`); a user file can replace a
//!   pin by project.
//! - the shipped default and user-override paths, beside the DLSSNR ones.

use std::path::{Path, PathBuf};

use pitagames_mods::registry::{self, PinRegistry, Pinned};
use pitagames_mods::release::{
    FetchedRelease, Fetcher, PinnedRelease, ReleaseError, ReleaseSource,
};
use serde::{Deserialize, Serialize};

pub use pitagames_mods::registry::RegistryError;

/// The shipped pin file, embedded at build time.
///
/// It is data, not code: the pins are the "shipped data" ADR-0024 requires for
/// every release fetch, so an upstream tag moving cannot silently become a
/// different install. A user file (see [`default_user_path`]) can replace a pin.
pub const SHIPPED: &str = include_str!("../data/helixsr-pins.toml");

/// One pinned HelixSR release.
///
/// `project` is the stable identity (an `owner/repo`), not the tag, so a user
/// override moving to a newer release replaces the shipped pin rather than
/// adding a second one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelixsrPin {
    /// The release host (GitHub).
    pub source: ReleaseSource,
    /// `owner/repo`.
    pub project: String,
    /// The pinned tag.
    pub tag: String,
    /// The exact asset file name to fetch.
    pub asset: String,
    /// The pinned SHA-256 of that asset, lowercase hex.
    pub sha256: String,
}

impl Pinned for HelixsrPin {
    fn key(&self) -> &str {
        &self.project
    }

    fn sha256(&self) -> &str {
        &self.sha256
    }

    fn set_sha256(&mut self, sha256: String) {
        self.sha256 = sha256;
    }

    fn to_pinned_release(&self) -> PinnedRelease {
        PinnedRelease {
            source: self.source,
            project: self.project.clone(),
            tag: self.tag.clone(),
            asset: self.asset.clone(),
            sha256: self.sha256.clone(),
        }
    }
}

impl HelixsrPin {
    /// The [`PinnedRelease`] this pin resolves to.
    pub fn pinned(&self) -> PinnedRelease {
        self.to_pinned_release()
    }

    /// Fetch, SHA-256-verify and unpack this pin into `dest`.
    ///
    /// The convenience the CLI and the installer both use; a digest that is not
    /// the pin is refused by [`PinnedRelease::fetch_and_unpack`] **before**
    /// anything is written, so a refused fetch leaves `dest` untouched.
    pub fn fetch_and_unpack(
        &self,
        fetcher: &dyn Fetcher,
        dest: &Path,
    ) -> Result<FetchedRelease, ReleaseError> {
        self.pinned().fetch_and_unpack(fetcher, dest)
    }
}

/// A set of pinned HelixSR releases.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelixsrRegistry {
    /// The pins, in file order.
    #[serde(default)]
    pub pins: Vec<HelixsrPin>,
}

impl HelixsrRegistry {
    /// Parse a registry document.
    pub fn parse(text: &str) -> Result<Self, RegistryError> {
        registry::parse_validated(text)
    }

    /// Read a registry from a file.
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        registry::load_validated(path)
    }

    /// The shipped registry.
    ///
    /// The embedded file is compiled data, so a malformed one is a build bug; a
    /// test asserts it parses.
    pub fn shipped() -> Self {
        Self::parse(SHIPPED).expect("the shipped HelixSR pin registry parses")
    }

    /// The shipped registry with a user file merged over it.
    ///
    /// A user pin for a project replaces the shipped one (so a user can move to
    /// a newer release without waiting for a PitaGames update); a new project is
    /// added. A missing user file is not an error.
    pub fn effective(user_path: Option<&Path>) -> Result<Self, RegistryError> {
        registry::effective(SHIPPED, user_path)
    }

    /// Fold `other` in, `other`'s pin winning on a project collision.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        registry::merge(self, other)
    }

    /// The pin for this project, if any.
    pub fn get(&self, project: &str) -> Option<&HelixsrPin> {
        registry::get(self, project)
    }

    /// The HelixSR pin: HelixSR is one project, so this is the first pin.
    pub fn pin(&self) -> Option<&HelixsrPin> {
        self.pins.first()
    }
}

impl PinRegistry for HelixsrRegistry {
    type Pin = HelixsrPin;
    const LABEL: &'static str = "HelixSR pin";

    fn pins(&self) -> &[HelixsrPin] {
        &self.pins
    }

    fn pins_mut(&mut self) -> &mut Vec<HelixsrPin> {
        &mut self.pins
    }
}

/// `<XDG_CONFIG_HOME>/pitagames/helixsr/pins.toml`: the user pin override.
pub fn default_user_path() -> Option<PathBuf> {
    pitagames_core::paths::config_dir().map(|dir| dir.join("helixsr").join("pins.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitagames_mods::release::{MapFetcher, sha256_hex};
    use std::fs;
    use std::io::Write as _;

    #[test]
    fn the_shipped_registry_pins_helixsr() {
        let registry = HelixsrRegistry::shipped();
        let pin = registry.pin().expect("a shipped HelixSR pin");
        assert_eq!(pin.source, ReleaseSource::GitHub);
        assert_eq!(pin.project, "lonewolf0622/HelixSR");
        assert_eq!(pin.tag, "v3.4.1");
        assert_eq!(pin.asset, "HelixSR-3.4.1.zip");
        assert_eq!(
            pin.sha256,
            "31ab3fcee0aa385712c123c6717dc579c60aeaeff40f705dbe91753f96ac46da"
        );
        assert_eq!(registry.get("lonewolf0622/HelixSR"), Some(pin));
    }

    #[test]
    fn a_bad_digest_is_refused_at_load() {
        let text = r#"
[[pins]]
source = "github"
project = "lonewolf0622/HelixSR"
tag = "v3.4.1"
asset = "HelixSR-3.4.1.zip"
sha256 = "not-a-digest"
"#;
        let error = HelixsrRegistry::parse(text).unwrap_err();
        assert!(matches!(error, RegistryError::InvalidPin { .. }), "{error}");
    }

    #[test]
    fn a_missing_user_registry_is_not_an_error() {
        let registry = HelixsrRegistry::effective(Some(Path::new("/nowhere/pins.toml"))).unwrap();
        assert_eq!(registry, HelixsrRegistry::shipped());
    }

    #[test]
    fn a_user_pin_replaces_a_shipped_one_by_project() {
        let shipped = HelixsrRegistry::shipped();
        let replacement = HelixsrRegistry {
            pins: vec![HelixsrPin {
                tag: "v3.5.0".to_string(),
                sha256: "a".repeat(64),
                ..shipped.pin().unwrap().clone()
            }],
        };

        let merged = HelixsrRegistry::shipped().merge(replacement);
        assert_eq!(merged.pin().unwrap().tag, "v3.5.0");
        assert_eq!(merged.pin().unwrap().sha256, "a".repeat(64));
        assert_eq!(merged.pins.len(), 1, "no duplicate project");
    }

    #[test]
    fn a_user_registry_file_overrides_the_shipped_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");
        fs::write(
            &path,
            r#"
[[pins]]
source = "github"
project = "lonewolf0622/HelixSR"
tag = "v3.5.0"
asset = "HelixSR-3.5.0.zip"
sha256 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"
"#,
        )
        .unwrap();

        let registry = HelixsrRegistry::effective(Some(&path)).unwrap();
        let pin = registry.pin().unwrap();
        assert_eq!(pin.tag, "v3.5.0");
        assert_eq!(pin.asset, "HelixSR-3.5.0.zip");
    }

    #[test]
    fn the_pin_resolves_to_a_pinned_release() {
        let pin = HelixsrRegistry::shipped().pin().unwrap().clone();
        let release = pin.pinned();
        assert_eq!(release.source, ReleaseSource::GitHub);
        assert_eq!(release.project, pin.project);
        assert_eq!(release.tag, pin.tag);
        assert_eq!(release.asset, pin.asset);
        assert_eq!(release.sha256, pin.sha256);
    }

    /// A zip holding the two files an upstream HelixSR package ships.
    fn zip_bytes(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, data) in files {
                writer
                    .start_file(*name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    /// A fixture archive plus the pin and fetcher that resolve it offline.
    fn fixture() -> (HelixsrPin, MapFetcher) {
        let archive = zip_bytes(&[
            ("HelixSR-Scaler/helixsr.dll", b"the scaler"),
            ("helixsr-setup.sh", b"#!/bin/sh\n"),
        ]);
        let digest = sha256_hex(&archive);
        let pin = HelixsrPin {
            source: ReleaseSource::GitHub,
            project: "lonewolf0622/HelixSR".to_string(),
            tag: "v9.9.9".to_string(),
            asset: "HelixSR-9.9.9.zip".to_string(),
            sha256: digest,
        };
        let url = "https://dl.test/HelixSR-9.9.9.zip";
        let body = serde_json::json!({
            "tag_name": pin.tag,
            "assets": [{ "name": pin.asset, "browser_download_url": url }],
        })
        .to_string();
        let fetcher = MapFetcher::new()
            .with(pin.source.release_url(&pin.project, &pin.tag), body)
            .with(url, archive);
        (pin, fetcher)
    }

    #[test]
    fn fetches_verifies_and_unpacks_the_pinned_zip() {
        let (pin, fetcher) = fixture();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pkg");

        let report = pin.fetch_and_unpack(&fetcher, &dest).unwrap();
        assert_eq!(report.sha256, pin.sha256);
        assert_eq!(report.asset, pin.asset);
        assert_eq!(report.kind, pitagames_mods::release::ArchiveKind::Zip);
        assert_eq!(
            report.files,
            ["HelixSR-Scaler/helixsr.dll", "helixsr-setup.sh"]
        );
        assert_eq!(
            fs::read(dest.join("HelixSR-Scaler/helixsr.dll")).unwrap(),
            b"the scaler"
        );
    }

    #[test]
    fn a_pin_that_does_not_match_is_refused_before_anything_lands() {
        let (mut pin, fetcher) = fixture();
        pin.sha256 = "0".repeat(64);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("pkg");

        let error = pin.fetch_and_unpack(&fetcher, &dest).unwrap_err();
        assert!(
            matches!(error, ReleaseError::DigestMismatch { .. }),
            "{error}"
        );
        assert!(
            !dest.exists(),
            "a refused fetch must not create the destination"
        );
    }
}
