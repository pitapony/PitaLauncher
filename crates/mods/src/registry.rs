//! The shipped-plus-user-override pin registry, shared by every pinned-release
//! surface.
//!
//! Every release PitaGames fetches is pinned in shipped data with a SHA-256 we
//! ship as the trust anchor (ADR-0024), and every one of those surfaces has the
//! same shape: a TOML document of pins, a shipped copy embedded at build time,
//! an optional user override merged over it by identity, and a digest check. The
//! store-tools registry (`stores::tools`), the Proton/GE updates
//! (`platform::proton_update`), HelixSR (`platform::helixsr`) and the DLSSNR
//! backends (`platform::nr`) are four instances of it, so the behaviour lives
//! here once, beside [`PinnedRelease`](crate::release::PinnedRelease).
//!
//! A caller implements two traits — [`Pinned`] for one pin and [`PinRegistry`]
//! for the document that holds them — and gets [`parse`], [`load`], [`effective`],
//! [`merge`], [`get`], [`validate`] and friends for free. A pin's digest is a
//! [`Digest`], so it is validated and normalised to lowercase once, at the
//! boundary (deserialisation): a malformed digest cannot exist in the type
//! system, and [`validate`] is left to check only the site-specific rules.
//!
//! ```text
//!  Registry (shipped + user) ──► [Pinned { key, source, project, tag, asset, sha256 }]
//!          │                                    │
//!          ├─ parse / load / shipped            ├─ Pinned::to_pinned_release() ──► PinnedRelease
//!          └─ effective ─► merge + validate ────┘
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

use crate::release::{Digest, PinnedRelease};

/// One entry in a [`PinRegistry`]: a release pinned to an asset and a SHA-256.
///
/// [`key`](Pinned::key) is the stable identity the registry merges on and
/// resolves by (a tool name, a build name, an `owner/repo`, a backend label),
/// never the tag: a user override moving to a newer release must replace the
/// shipped pin, not add a second one.
pub trait Pinned: Clone {
    /// The stable identity used for lookup, merge and diagnostics.
    fn key(&self) -> &str;

    /// The pinned SHA-256.
    fn sha256(&self) -> &Digest;

    /// The [`PinnedRelease`] this pin resolves to.
    fn to_pinned_release(&self) -> PinnedRelease;
}

/// A document holding a list of [`Pinned`] entries.
///
/// Implementors keep their own serde shape (the field that holds the pins, and
/// any pin-type-specific fields) and hand the shared behaviour this small
/// surface: how to read the pins, the label for diagnostics, and an optional
/// per-pin check of its own required fields.
pub trait PinRegistry {
    /// The pin type this registry holds.
    type Pin: Pinned;

    /// The pins, in file order.
    fn pins(&self) -> &[Self::Pin];

    /// The pins, mutably; [`merge`] writes through this.
    fn pins_mut(&mut self) -> &mut Vec<Self::Pin>;

    /// The label used in diagnostics (`store-tool pin`, `Proton pin`, ...).
    const LABEL: &'static str;

    /// Any site-specific check of a pin's required fields.
    ///
    /// The default accepts every pin; a registry with required text fields of
    /// its own overrides this. A pin's digest is not checked here: it is a
    /// [`Digest`], validated as the document deserialises (see [`parse`]).
    fn validate_pin(&self, _pin: &Self::Pin) -> Result<(), RegistryError> {
        Ok(())
    }
}

/// Parse a registry document.
///
/// A pin's digest is a [`Digest`], so deserialisation validates it and
/// lower-cases it in one step. A malformed digest is therefore refused here, as
/// a label-carrying [`RegistryError::Toml`] (`the <label> registry could not be
/// read: …`), rather than later as [`RegistryError::InvalidPin`]. The deliberate
/// trade: the error no longer names the offending pin's key, so a user-override
/// typo reads as a document-level TOML error instead of "the `x` pin is
/// invalid" — but a digest can no longer exist unvalidated anywhere in the
/// type system. [`validate`] keeps only the site-specific rules.
pub fn parse<R>(text: &str) -> Result<R, RegistryError>
where
    R: PinRegistry + DeserializeOwned,
{
    toml::from_str(text).map_err(|source| RegistryError::Toml {
        label: R::LABEL,
        source,
    })
}

/// Parse, then [`validate`].
pub fn parse_validated<R>(text: &str) -> Result<R, RegistryError>
where
    R: PinRegistry + DeserializeOwned,
{
    let registry = parse(text)?;
    validate(&registry)?;
    Ok(registry)
}

/// Read a registry from a file.
pub fn load<R>(path: &Path) -> Result<R, RegistryError>
where
    R: PinRegistry + DeserializeOwned,
{
    let text = fs::read_to_string(path).map_err(|source| RegistryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse(&text)
}

/// Read a registry from a file, then [`validate`] it.
pub fn load_validated<R>(path: &Path) -> Result<R, RegistryError>
where
    R: PinRegistry + DeserializeOwned,
{
    let text = fs::read_to_string(path).map_err(|source| RegistryError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    parse_validated(&text)
}

/// The shipped registry merged with an optional user override file, validated.
///
/// A user pin whose key matches a shipped one replaces it; a new key is added. A
/// missing user file is not an error. The merged result is validated, so a
/// malformed pin in either document is refused.
pub fn effective<R>(shipped: &str, user_path: Option<&Path>) -> Result<R, RegistryError>
where
    R: PinRegistry + DeserializeOwned,
{
    let mut registry = parse::<R>(shipped)?;
    if let Some(path) = user_path
        && path.is_file()
    {
        registry = merge(registry, load::<R>(path)?);
    }
    validate(&registry)?;
    Ok(registry)
}

/// Fold `other` in, `other`'s pin winning on a [`Pinned::key`] collision.
#[must_use]
pub fn merge<R>(mut base: R, other: R) -> R
where
    R: PinRegistry,
{
    for pin in other.pins().to_vec() {
        let position = base
            .pins()
            .iter()
            .position(|existing| existing.key() == pin.key());
        match position {
            Some(index) => base.pins_mut()[index] = pin,
            None => base.pins_mut().push(pin),
        }
    }
    base
}

/// The pin with this [`Pinned::key`], if any.
pub fn get<'a, R>(registry: &'a R, key: &str) -> Option<&'a R::Pin>
where
    R: PinRegistry,
{
    registry.pins().iter().find(|pin| pin.key() == key)
}

/// Whether the registry holds no pins.
pub fn is_empty<R>(registry: &R) -> bool
where
    R: PinRegistry,
{
    registry.pins().is_empty()
}

/// Check every pin's site-specific rules.
///
/// The digest itself is not re-checked: a pin's `sha256` is a [`Digest`], so it
/// was validated as it deserialised (see [`parse`]) and cannot be malformed by
/// the time a pin exists. This validates the shipped data, not a downloaded
/// artifact (the fetch itself is verified against the pin in
/// [`PinnedRelease::fetch`](crate::release::PinnedRelease::fetch)).
pub fn validate<R>(registry: &R) -> Result<(), RegistryError>
where
    R: PinRegistry,
{
    for pin in registry.pins() {
        registry.validate_pin(pin)?;
    }
    Ok(())
}

/// Why a registry could not be read or is not valid.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// The user override file could not be read.
    #[error("cannot read {path}: {source}")]
    Io {
        /// The path that failed.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: std::io::Error,
    },

    /// A registry document was not the TOML this surface produces.
    #[error("the {label} registry could not be read: {source}")]
    Toml {
        /// The registry's label, so one error type names all four surfaces.
        label: &'static str,
        /// The serde error.
        #[source]
        source: toml::de::Error,
    },

    /// A pin was missing a required field.
    ///
    /// A malformed digest is not this: a pin's `sha256` is a [`Digest`], so it is
    /// refused — as [`Toml`](Self::Toml) — while the document deserialises.
    #[error("the `{key}` pin is invalid: {detail}")]
    InvalidPin {
        /// The pin's [`Pinned::key`].
        key: String,
        /// Why it is invalid.
        detail: String,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal pin, so the shared behaviour can be tested on its own.
    #[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
    struct TestPin {
        id: String,
        sha256: Digest,
    }

    impl Pinned for TestPin {
        fn key(&self) -> &str {
            &self.id
        }

        fn sha256(&self) -> &Digest {
            &self.sha256
        }

        fn to_pinned_release(&self) -> PinnedRelease {
            PinnedRelease {
                source: crate::release::ReleaseSource::GitHub,
                project: self.id.clone(),
                tag: "v1".to_string(),
                asset: format!("{}.zip", self.id),
                sha256: self.sha256.clone(),
            }
        }
    }

    #[derive(Debug, Clone, Default, PartialEq, Eq, serde::Deserialize)]
    struct TestRegistry {
        #[serde(default)]
        pins: Vec<TestPin>,
    }

    impl PinRegistry for TestRegistry {
        type Pin = TestPin;
        const LABEL: &'static str = "test pin";

        fn pins(&self) -> &[TestPin] {
            &self.pins
        }

        fn pins_mut(&mut self) -> &mut Vec<TestPin> {
            &mut self.pins
        }
    }

    fn text(id: &str, digest: &str) -> String {
        format!("[[pins]]\nid = \"{id}\"\nsha256 = \"{digest}\"\n")
    }

    #[test]
    fn parse_normalises_the_digest_to_lowercase() {
        let registry: TestRegistry = parse(&text("a", &"AB".repeat(32))).unwrap();
        assert_eq!(registry.pins[0].sha256.as_str(), "ab".repeat(32));
    }

    #[test]
    fn parse_refuses_a_malformed_digest() {
        // The `Digest` type validates as the document deserialises, so a
        // malformed digest never makes it into a pin.
        let error = parse::<TestRegistry>(&text("a", "not-a-digest")).unwrap_err();
        assert!(matches!(error, RegistryError::Toml { label, .. } if label == "test pin"));
    }

    #[test]
    fn parse_validated_refuses_a_bad_digest() {
        let error = parse_validated::<TestRegistry>(&text("a", "nope")).unwrap_err();
        assert!(matches!(error, RegistryError::Toml { .. }), "{error}");
    }

    #[test]
    fn a_document_that_is_not_toml_is_named() {
        let error = parse::<TestRegistry>("[[pins]").unwrap_err();
        assert!(matches!(error, RegistryError::Toml { label, .. } if label == "test pin"));
    }

    #[test]
    fn validate_accepts_a_64_hex_digest() {
        let registry: TestRegistry = parse(&text("a", &"a".repeat(64))).unwrap();
        validate(&registry).expect("a 64-hex digest is valid");
    }

    #[test]
    fn merge_replaces_by_key_and_adds_a_new_one() {
        let base: TestRegistry = parse(&text("a", &"1".repeat(64))).unwrap();
        let other: TestRegistry = parse(&format!(
            "{}{}",
            text("a", &"2".repeat(64)),
            text("b", &"3".repeat(64)),
        ))
        .unwrap();

        let merged = merge(base, other);
        assert_eq!(merged.pins.len(), 2, "a replaces, b is added");
        assert_eq!(get(&merged, "a").unwrap().sha256.as_str(), "2".repeat(64));
        assert_eq!(get(&merged, "b").unwrap().sha256.as_str(), "3".repeat(64));
    }

    #[test]
    fn effective_merges_the_user_file_over_the_shipped_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");
        fs::write(
            &path,
            format!(
                "{}{}",
                text("a", &"9".repeat(64)),
                text("c", &"4".repeat(64))
            ),
        )
        .unwrap();

        let registry: TestRegistry = effective(&text("a", &"1".repeat(64)), Some(&path)).unwrap();
        assert_eq!(get(&registry, "a").unwrap().sha256.as_str(), "9".repeat(64));
        assert!(get(&registry, "c").is_some(), "a new pin is added");
    }

    #[test]
    fn effective_with_a_missing_user_file_is_the_shipped_registry() {
        let shipped = text("a", &"1".repeat(64));
        let registry: TestRegistry =
            effective(&shipped, Some(Path::new("/nowhere/pins.toml"))).unwrap();
        assert_eq!(registry, parse::<TestRegistry>(&shipped).unwrap());
    }

    #[test]
    fn effective_refuses_a_malformed_user_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");
        fs::write(&path, text("a", "nope")).unwrap();

        let error =
            effective::<TestRegistry>(&text("a", &"1".repeat(64)), Some(&path)).unwrap_err();
        assert!(matches!(error, RegistryError::Toml { .. }), "{error}");
    }

    #[test]
    fn effective_refuses_a_malformed_shipped_digest() {
        let error = effective::<TestRegistry>(&text("a", "nope"), None).unwrap_err();
        assert!(matches!(error, RegistryError::Toml { .. }), "{error}");
    }

    #[test]
    fn load_of_a_missing_file_is_an_io_error() {
        let error = load::<TestRegistry>(Path::new("/nowhere/pins.toml")).unwrap_err();
        assert!(matches!(error, RegistryError::Io { .. }), "{error}");
    }

    #[test]
    fn load_validated_refuses_a_bad_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");

        fs::write(&path, text("a", &"a".repeat(64))).unwrap();
        assert_eq!(load_validated::<TestRegistry>(&path).unwrap().pins.len(), 1);

        fs::write(&path, text("a", "nope")).unwrap();
        assert!(matches!(
            load_validated::<TestRegistry>(&path),
            Err(RegistryError::Toml { .. })
        ));
    }

    #[test]
    fn a_pin_resolves_to_a_pinned_release() {
        let registry: TestRegistry = parse(&text("a", &"a".repeat(64))).unwrap();
        let release = registry.pins[0].to_pinned_release();
        assert_eq!(release.project, "a");
        assert_eq!(release.sha256.as_str(), "a".repeat(64));
    }

    #[test]
    fn is_empty_follows_the_pin_list() {
        let empty = TestRegistry::default();
        assert!(is_empty(&empty));
        let registry: TestRegistry = parse(&text("a", &"a".repeat(64))).unwrap();
        assert!(!is_empty(&registry));
    }
}
