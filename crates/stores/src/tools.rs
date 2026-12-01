//! The store-tool pin registry and the on-disk status of the tools it names.
//!
//! PitaGames can manage three of the store CLIs itself — `legendary`
//! (Epic), `nile` (Amazon) and `gogdl` (GOG) — because each publishes a
//! self-contained Linux x86_64 binary. Rather than ask the user to install them
//! from the AUR, the launcher fetches them on demand from their own pinned
//! GitHub release and runs them from its own data directory.
//!
//! This module is the framework-free foundation, and it is **data plus status
//! only**: it names the tools, where their pins live, and which of them are
//! already on disk. Nothing here downloads or installs anything — that is the
//! install pipeline's job. The premise that the launcher fetches these tools
//! itself, rather than leaving them to the package manager, is [ADR-0033]:
//! on-demand, opt-in, from each project's own pinned GitHub release.
//!
//! ```text
//!  Registry (shipped + user) ──► ToolPin { tool, program, tag, asset, sha256 }
//!          │                                │
//!          ├─ status(dir)                   └─ .pinned() ──► PinnedRelease
//!          └─ available(dir)
//! ```
//!
//! **The pins are shipped data, not code.** A pin is the same "shipped data"
//! [ADR-0024] requires for every release fetch, so a moved tag or a swapped
//! artifact cannot silently become a different program: our SHA-256 is the
//! trust anchor and the host's own digest is advisory. A user file (see
//! [`default_user_path`]) can add a pin or replace a shipped one by `tool` name,
//! which is how a user moves a tool to a newer release without waiting for a
//! PitaGames update.
//!
//! **Storage layout**: `<XDG_DATA_HOME>/pitagames/tools/<tool>/<tag>/<program>`,
//! with a relative symlink at `<...>/tools/bin/<program>` so `PATH` gets one
//! stable entry while versions stay side by side. [`default_dir`] and
//! [`bin_dir`] name those, and [`crate::status`] resolves a managed tool exactly
//! like a system one when `tools/bin` is prepended to `PATH` — no separate
//! resolution path.
//!
//! [ADR-0024]: docs/adr/0024-run-upstream-installers-never-redistribute.md
//! [ADR-0033]: docs/adr/0033-store-tools-fetched-on-demand.md

use std::fs;
use std::path::{Path, PathBuf};

use pitagames_core::paths;
use pitagames_mods::release::{PinnedRelease, ReleaseSource};
use serde::{Deserialize, Serialize};

/// The shipped pin registry, embedded at build time.
///
/// It is data, not code. A malformed shipped file is a build bug, so
/// [`Registry::shipped`] panics on one and a test asserts it parses and
/// validates.
pub const SHIPPED: &str = include_str!("../data/store-tools.toml");

/// One pinned store tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolPin {
    /// The tool's registry name (`legendary`) — what a pin is looked up and
    /// merged by, and the directory it lives under.
    pub tool: String,
    /// The program name the released asset is run as (`legendary`), and the
    /// name of the binary and the `bin/` symlink.
    pub program: String,
    /// The release host.
    pub source: ReleaseSource,
    /// `owner/repo`.
    pub project: String,
    /// The pinned tag (`0.21.1`).
    pub tag: String,
    /// The exact asset file name to fetch.
    pub asset: String,
    /// The pinned SHA-256 of that asset, lowercase hex.
    pub sha256: String,
}

impl ToolPin {
    /// The [`PinnedRelease`] this pin resolves to.
    ///
    /// This is the bridge the install pipeline fetches through; it is a plain
    /// data conversion and does not touch the network or the disk.
    pub fn pinned(&self) -> PinnedRelease {
        PinnedRelease {
            source: self.source,
            project: self.project.clone(),
            tag: self.tag.clone(),
            asset: self.asset.clone(),
            sha256: self.sha256.clone(),
        }
    }
}

/// A set of pinned store tools.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registry {
    #[serde(default)]
    pub tools: Vec<ToolPin>,
}

impl Registry {
    /// Parse a registry document.
    ///
    /// Digests are normalised to lowercase as they load, so the stored value is
    /// canonical (a pin's `sha256` is documented as lowercase hex).
    pub fn parse(text: &str) -> Result<Self, RegistryError> {
        let mut registry: Self = toml::from_str(text)?;
        for pin in &mut registry.tools {
            pin.sha256 = pin.sha256.to_ascii_lowercase();
        }
        Ok(registry)
    }

    /// Read a registry from a file.
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        let text = fs::read_to_string(path).map_err(|source| RegistryError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::parse(&text)
    }

    /// The shipped registry.
    ///
    /// The embedded file is compiled data, so a malformed one is a build bug; a
    /// test asserts it parses and validates.
    pub fn shipped() -> Self {
        Self::parse(SHIPPED).expect("the shipped store-tool registry parses")
    }

    /// The shipped registry with a user file merged over it.
    ///
    /// A user pin whose `tool` matches a shipped one replaces it (so a user can
    /// move a tool to a newer release without waiting for a PitaGames update); a
    /// new `tool` is added. A missing user file is not an error.
    pub fn effective(user_path: Option<&Path>) -> Result<Self, RegistryError> {
        let mut registry = Self::shipped();
        if let Some(path) = user_path
            && path.is_file()
        {
            registry = registry.merge(Self::load(path)?);
        }
        registry.validate()?;
        Ok(registry)
    }

    /// Fold `other` in, `other`'s pin winning on a `tool` collision.
    #[must_use]
    pub fn merge(mut self, other: Self) -> Self {
        for pin in other.tools {
            match self
                .tools
                .iter_mut()
                .find(|existing| existing.tool == pin.tool)
            {
                Some(existing) => *existing = pin,
                None => self.tools.push(pin),
            }
        }
        self
    }

    /// The pin with this `tool` name, if any.
    pub fn get(&self, tool: &str) -> Option<&ToolPin> {
        self.tools.iter().find(|pin| pin.tool == tool)
    }

    pub fn is_empty(&self) -> bool {
        self.tools.is_empty()
    }

    /// Check every pin is well-formed: named, sourced, and carrying a real
    /// 64-hex SHA-256.
    ///
    /// This is the only "verification" this slice does — it validates the shipped
    /// data, not a downloaded artifact.
    pub fn validate(&self) -> Result<(), RegistryError> {
        for pin in &self.tools {
            let missing = [
                ("tool", pin.tool.as_str()),
                ("program", pin.program.as_str()),
                ("project", pin.project.as_str()),
                ("tag", pin.tag.as_str()),
                ("asset", pin.asset.as_str()),
            ]
            .into_iter()
            .find(|(_, value)| value.trim().is_empty())
            .map(|(field, _)| field);
            if let Some(field) = missing {
                return Err(RegistryError::InvalidPin {
                    tool: pin.tool.clone(),
                    detail: format!("`{field}` is empty"),
                });
            }
            if pin.sha256.len() != 64 || !pin.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(RegistryError::InvalidPin {
                    tool: pin.tool.clone(),
                    detail: format!("`sha256` is not a 64-hex digest: {}", pin.sha256),
                });
            }
        }
        Ok(())
    }
}

/// `<XDG_CONFIG_HOME>/pitagames/tools/pins.toml`: the user pin override.
pub fn default_user_path() -> Option<PathBuf> {
    paths::config_dir().map(|dir| dir.join("tools").join("pins.toml"))
}

/// The directory the managed tools live in: `<data>/pitagames/tools`.
///
/// Under it each tool keeps its versions side by side
/// (`<dir>/<tool>/<tag>/<program>`).
pub fn default_dir() -> Option<PathBuf> {
    paths::data_dir().map(|dir| dir.join("tools"))
}

/// The directory the `bin/` symlinks live in: `<default_dir>/bin`.
///
/// A caller prepends this to `PATH` so a managed tool resolves like any other
/// program.
pub fn bin_dir() -> Option<PathBuf> {
    default_dir().map(|dir| dir.join("bin"))
}

/// A pinned tool and whether its exact pinned version is already on disk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolState {
    /// The tool's registry name.
    pub tool: String,
    /// The program name.
    pub program: String,
    /// The pinned tag / version.
    pub tag: String,
    /// Where the pinned version's binary lives:
    /// `<dir>/<tool>/<tag>/<program>`.
    pub path: PathBuf,
    /// That binary exists, so the pin is satisfied on disk.
    pub installed: bool,
}

/// The state of every pinned tool under `dir`, in pin order.
pub fn status(dir: &Path, registry: &Registry) -> Vec<ToolState> {
    registry
        .tools
        .iter()
        .map(|pin| {
            let path = dir.join(&pin.tool).join(&pin.tag).join(&pin.program);
            ToolState {
                tool: pin.tool.clone(),
                program: pin.program.clone(),
                tag: pin.tag.clone(),
                installed: path.is_file(),
                path,
            }
        })
        .collect()
}

/// The pinned tools whose exact version is not installed yet.
///
/// These are the opt-in candidates an install action offers; ticket #61's
/// install pipeline turns each one into a fetch. Kept public and separate from
/// [`status`] so a caller can ask "what is missing" without filtering.
pub fn available(dir: &Path, registry: &Registry) -> Vec<ToolState> {
    status(dir, registry)
        .into_iter()
        .filter(|state| !state.installed)
        .collect()
}

/// Why a registry could not be read or is not valid.
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("the store-tool pin registry could not be read: {source}")]
    Toml {
        #[from]
        source: toml::de::Error,
    },

    #[error("the pin for `{tool}` is invalid: {detail}")]
    InvalidPin { tool: String, detail: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pin for `tool` whose program and tag are distinctive, so a status
    /// assertion can tell which pin a path came from.
    fn pin(tool: &str) -> ToolPin {
        ToolPin {
            tool: tool.to_string(),
            program: format!("{tool}-bin"),
            source: ReleaseSource::GitHub,
            project: format!("example/{tool}"),
            tag: "v9.9.9".to_string(),
            asset: format!("{tool}_linux_x86_64"),
            sha256: "a".repeat(64),
        }
    }

    fn registry(tools: &[&str]) -> Registry {
        Registry {
            tools: tools.iter().map(|tool| pin(tool)).collect(),
        }
    }

    /// Write the pinned version's binary for `tool` under `dir`.
    fn install_script(dir: &Path, tool: &str, tag: &str) {
        let versioned = dir.join(tool).join(tag);
        fs::create_dir_all(&versioned).unwrap();
        fs::write(versioned.join(format!("{tool}-bin")), "#!/bin/sh\n").unwrap();
    }

    #[test]
    fn the_shipped_registry_parses_and_pins_the_three_tools() {
        let registry = Registry::shipped();
        registry.validate().expect("the shipped registry is valid");

        assert_eq!(registry.tools.len(), 3, "legendary, nile and gogdl");

        let legendary = registry.get("legendary").expect("legendary pin");
        assert_eq!(legendary.program, "legendary");
        assert_eq!(legendary.source, ReleaseSource::GitHub);
        assert_eq!(legendary.project, "legendary-gl/legendary");
        assert_eq!(legendary.tag, "0.21.1");
        assert_eq!(legendary.asset, "legendary_linux_x64");

        let nile = registry.get("nile").expect("nile pin");
        assert_eq!(nile.program, "nile");
        assert_eq!(nile.project, "imLinguin/nile");
        assert_eq!(nile.tag, "v1.2.0");
        assert_eq!(nile.asset, "nile_linux_x86_64");

        let gogdl = registry.get("gogdl").expect("gogdl pin");
        assert_eq!(gogdl.program, "gogdl");
        assert_eq!(gogdl.project, "Heroic-Games-Launcher/heroic-gogdl");
        assert_eq!(gogdl.tag, "v1.4.1");
        assert_eq!(gogdl.asset, "gogdl_linux_x86_64");
    }

    #[test]
    fn every_shipped_digest_is_a_64_hex_sha256() {
        for pin in &Registry::shipped().tools {
            assert_eq!(pin.sha256.len(), 64, "{} digest length", pin.tool);
            assert!(
                pin.sha256.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{} digest is hex",
                pin.tool
            );
        }
    }

    #[test]
    fn a_malformed_pin_fails_validation() {
        let mut registry = Registry::shipped();
        registry.tools[0].sha256 = "not-a-digest".to_string();
        let error = registry.validate().unwrap_err();
        assert!(matches!(error, RegistryError::InvalidPin { .. }), "{error}");

        // An empty required field is invalid too.
        let mut registry = Registry::shipped();
        registry.tools[0].program = String::new();
        assert!(registry.validate().is_err());
    }

    #[test]
    fn the_shipped_registry_itself_parses_from_text() {
        // `shipped()` panics on a malformed file; assert the parse half too.
        let parsed = Registry::parse(SHIPPED).expect("shipped text parses");
        assert!(!parsed.is_empty());
    }

    #[test]
    fn status_follows_what_is_on_disk_not_the_pin() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(&["legendary", "nile"]);

        // Nothing on disk yet.
        let states = status(dir.path(), &registry);
        assert_eq!(states.len(), 2);
        assert!(states.iter().all(|state| !state.installed));

        // Install exactly the pin's version of one tool.
        install_script(dir.path(), "legendary", "v9.9.9");
        let states = status(dir.path(), &registry);
        assert!(states[0].installed, "legendary is now on disk");
        assert!(!states[1].installed, "nile is not");
        assert_eq!(
            states[0].path,
            dir.path()
                .join("legendary")
                .join("v9.9.9")
                .join("legendary-bin")
        );

        // A different version of the same tool does not satisfy the pin.
        install_script(dir.path(), "nile", "v1.0.0");
        let states = status(dir.path(), &registry);
        assert!(!states[1].installed, "only the pinned tag counts");
    }

    #[test]
    fn available_is_the_pins_not_installed_yet() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(&["legendary", "nile"]);
        install_script(dir.path(), "legendary", "v9.9.9");

        let available = available(dir.path(), &registry);
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].tool, "nile");
    }

    #[test]
    fn a_user_pin_replaces_a_shipped_one_by_name() {
        let shipped = Registry::shipped();
        let replacement = Registry {
            tools: vec![ToolPin {
                sha256: "b".repeat(64),
                tag: "0.99.0".to_string(),
                ..shipped.get("legendary").unwrap().clone()
            }],
        };

        let merged = Registry::shipped().merge(replacement);
        assert_eq!(merged.get("legendary").unwrap().tag, "0.99.0");
        assert_eq!(merged.get("legendary").unwrap().sha256, "b".repeat(64));
        assert_eq!(
            merged.tools.len(),
            shipped.tools.len(),
            "a replace must not duplicate"
        );
    }

    #[test]
    fn a_user_pin_file_overrides_the_shipped_pins() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");
        fs::write(
            &path,
            r#"
[[tools]]
tool = "legendary"
program = "legendary"
source = "github"
project = "legendary-gl/legendary"
tag = "0.22.0"
asset = "legendary_linux_x64"
sha256 = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc"

[[tools]]
tool = "mycli"
program = "mycli"
source = "github"
project = "example/mycli"
tag = "v1.0.0"
asset = "mycli_linux_x86_64"
sha256 = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
"#,
        )
        .unwrap();

        let registry = Registry::effective(Some(&path)).unwrap();
        assert_eq!(registry.get("legendary").unwrap().tag, "0.22.0");
        assert!(registry.get("mycli").is_some(), "a new tool is added");
        // The untouched shipped pin is still beside them.
        assert!(registry.get("nile").is_some());
        assert_eq!(registry.tools.len(), 4);
    }

    #[test]
    fn a_missing_user_registry_is_not_an_error() {
        let registry = Registry::effective(Some(Path::new("/nowhere/pins.toml"))).unwrap();
        assert_eq!(registry, Registry::shipped());
    }

    #[test]
    fn pinned_release_carries_the_pin_fields() {
        let pin = pin("legendary");
        let release = pin.pinned();
        assert_eq!(release.source, ReleaseSource::GitHub);
        assert_eq!(release.project, pin.project);
        assert_eq!(release.tag, pin.tag);
        assert_eq!(release.asset, pin.asset);
        assert_eq!(release.sha256, pin.sha256);
    }

    #[test]
    fn default_dir_and_bin_dir_live_under_the_data_dir() {
        let base = tempfile::tempdir().unwrap();
        let guard = crate::TEST_ENV_LOCK.lock().unwrap();
        // SAFETY: only the tests under this lock touch the XDG variables.
        unsafe { std::env::set_var("XDG_DATA_HOME", base.path()) };
        let dir = default_dir();
        let bin = bin_dir();
        unsafe { std::env::remove_var("XDG_DATA_HOME") };
        drop(guard);

        let dir = dir.expect("a data dir");
        assert_eq!(dir, base.path().join("pitagames").join("tools"));
        assert_eq!(bin, Some(dir.join("bin")));
    }

    #[test]
    fn a_loaded_digest_is_normalised_to_lowercase() {
        let upper = "AB".repeat(32);
        let text = format!(
            r#"
[[tools]]
tool = "legendary"
program = "legendary"
source = "github"
project = "legendary-gl/legendary"
tag = "0.21.1"
asset = "legendary_linux_x64"
sha256 = "{upper}"
"#
        );

        let registry = Registry::parse(&text).unwrap();
        registry
            .validate()
            .expect("an uppercase digest is accepted");
        assert_eq!(
            registry.get("legendary").unwrap().sha256,
            "ab".repeat(32),
            "the stored digest is canonical lowercase"
        );
    }

    #[test]
    fn a_malformed_registry_document_fails_to_load() {
        // Not TOML at all.
        assert!(Registry::parse("[[tools]").is_err());

        // Valid TOML, but a pin with an empty digest fails validation.
        let empty_digest = r#"
[[tools]]
tool = "legendary"
program = "legendary"
source = "github"
project = "legendary-gl/legendary"
tag = "0.21.1"
asset = "legendary_linux_x64"
sha256 = ""
"#;
        let registry = Registry::parse(empty_digest).expect("valid TOML");
        assert!(
            matches!(registry.validate(), Err(RegistryError::InvalidPin { .. })),
            "an empty digest is refused by validation"
        );

        // A missing required field is a parse failure.
        let missing_field = r#"
[[tools]]
tool = "legendary"
source = "github"
project = "legendary-gl/legendary"
tag = "0.21.1"
asset = "legendary_linux_x64"
sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
"#;
        assert!(
            Registry::parse(missing_field).is_err(),
            "a pin with no program is not parsed"
        );

        // The same empty-digest document fails through the file path `effective`
        // uses (not just an in-memory field mutation).
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.toml");
        fs::write(&path, empty_digest).unwrap();
        assert!(Registry::effective(Some(&path)).is_err());
    }
}
