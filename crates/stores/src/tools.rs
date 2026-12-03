//! The store-tool pin registry and the on-disk status of the tools it names.
//!
//! PitaGames can manage three of the store CLIs itself — `legendary`
//! (Epic), `nile` (Amazon) and `gogdl` (GOG) — because each publishes a
//! ready-to-run Linux x86_64 artifact: `legendary` and `nile` as self-contained
//! binaries, `gogdl` as a zipapp that needs the system `python3`. Rather than ask
//! the user to install them from the AUR, the launcher fetches them on demand
//! from their own pinned GitHub release and runs them from its own data directory.
//!
//! This module is framework-free. It names the tools, where their pins live,
//! which of them are already on disk, and it carries the opt-in install pipeline
//! ([`install`]) that fetches a pin, verifies it against the SHA-256 we ship and
//! lands it in the `tools/` directory. Nothing here runs on its own: a caller
//! asks for [`available`] and installs only when the user opts in. The premise
//! that the launcher fetches these tools itself, rather than leaving them to the
//! package manager, is [ADR-0033]: on-demand, opt-in, from each project's own
//! pinned GitHub release.
//!
//! ```text
//!  Registry (shipped + user) ──► ToolPin { tool, program, tag, asset, sha256 }
//!          │                                │
//!          ├─ status(dir)                   ├─ .pinned() ──► PinnedRelease
//!          └─ available(dir) ──► opt-in ────┴─ install(pin, dir, fetcher)
//!                                                   │ fetch → verify → write
//!                                                   ▼
//!                                    <dir>/<tool>/<tag>/<program>  +  bin/<program>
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
use std::io;
use std::path::{Path, PathBuf};
use std::process;

use pitagames_core::paths;
use pitagames_mods::registry::{self, PinRegistry, Pinned};
use pitagames_mods::release::{Digest, Fetcher, PinnedRelease, ReleaseError, ReleaseSource};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

pub use pitagames_mods::registry::RegistryError;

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
    /// The pinned SHA-256 of that asset.
    pub sha256: Digest,
}

impl Pinned for ToolPin {
    fn key(&self) -> &str {
        &self.tool
    }

    fn sha256(&self) -> &Digest {
        &self.sha256
    }

    fn set_sha256(&mut self, sha256: Digest) {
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

impl ToolPin {
    /// The [`PinnedRelease`] this pin resolves to.
    ///
    /// This is the bridge the install pipeline fetches through; it is a plain
    /// data conversion and does not touch the network or the disk.
    pub fn pinned(&self) -> PinnedRelease {
        self.to_pinned_release()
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
    /// A pin's digest is a `Digest`, so it is validated and normalised to
    /// lowercase as it loads; a malformed digest is refused here. This registry
    /// still exposes its site-specific `validate_pin` rule (the
    /// empty-required-field check) through a separate public
    /// [`validate`](Self::validate), and the production entry point
    /// [`effective`](Self::effective) validates at the boundary.
    pub fn parse(text: &str) -> Result<Self, RegistryError> {
        registry::parse(text)
    }

    /// Read a registry from a file (non-validating, like [`parse`](Self::parse)).
    pub fn load(path: &Path) -> Result<Self, RegistryError> {
        registry::load(path)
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
        registry::effective(SHIPPED, user_path)
    }

    /// Fold `other` in, `other`'s pin winning on a `tool` collision.
    #[must_use]
    pub fn merge(self, other: Self) -> Self {
        registry::merge(self, other)
    }

    /// The pin with this `tool` name, if any.
    pub fn get(&self, tool: &str) -> Option<&ToolPin> {
        registry::get(self, tool)
    }

    pub fn is_empty(&self) -> bool {
        registry::is_empty(self)
    }

    /// Check every pin names its required fields.
    ///
    /// The digest is not re-checked: it is a `Digest`, validated as it
    /// deserialises. This is the only "verification" this slice does — it
    /// validates the shipped data, not a downloaded artifact.
    pub fn validate(&self) -> Result<(), RegistryError> {
        registry::validate(self)
    }
}

impl PinRegistry for Registry {
    type Pin = ToolPin;
    const LABEL: &'static str = "store-tool pin";

    fn pins(&self) -> &[ToolPin] {
        &self.tools
    }

    fn pins_mut(&mut self) -> &mut Vec<ToolPin> {
        &mut self.tools
    }

    /// A store-tool pin must also name its tool, program, project, tag and
    /// asset; the shared check only covers the digest.
    fn validate_pin(&self, pin: &ToolPin) -> Result<(), RegistryError> {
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
                key: pin.tool.clone(),
                detail: format!("`{field}` is empty"),
            });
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
        .map(|pin| state_for(pin, dir))
        .collect()
}

/// The [`ToolState`] a single pin resolves to under `dir`.
///
/// "Installed" means the versioned entry is a **regular executable file**, not
/// merely that something exists at the path: an interrupted install (a truncated
/// or non-executable leftover) is *not* installed, so the tool stays available
/// for a retry rather than being hidden behind a half-present file.
fn state_for(pin: &ToolPin, dir: &Path) -> ToolState {
    let path = dir.join(&pin.tool).join(&pin.tag).join(&pin.program);
    ToolState {
        tool: pin.tool.clone(),
        program: pin.program.clone(),
        tag: pin.tag.clone(),
        installed: is_regular_executable(&path),
        path,
    }
}

/// The pinned tools whose exact version is not installed yet, each with its pin.
///
/// These are the opt-in candidates an install action offers; ticket #61's
/// install pipeline turns each one into a fetch. The pin travels with its state
/// so a caller never has to look it back up by name.
pub fn available<'a>(dir: &Path, registry: &'a Registry) -> Vec<(ToolState, &'a ToolPin)> {
    registry
        .tools
        .iter()
        .filter_map(|pin| {
            let state = state_for(pin, dir);
            (!state.installed).then_some((state, pin))
        })
        .collect()
}

/// What an install did, for a log line or a JSON payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ToolReport {
    /// The tool's registry name.
    pub tool: String,
    /// The program name (the binary and the `bin/` symlink).
    pub program: String,
    /// The pinned tag / version that was installed.
    pub tag: String,
    /// The asset that was fetched.
    pub asset: String,
    /// The SHA-256 the bytes actually had (equal to the pin on success).
    pub sha256: String,
    /// Where the versioned executable landed: `<dir>/<tool>/<tag>/<program>`.
    pub path: PathBuf,
    /// The stable symlink that points at it: `<dir>/bin/<program>`.
    pub link: PathBuf,
}

/// Why a tool could not be installed.
#[derive(Debug, thiserror::Error)]
pub enum ToolInstallError {
    /// The fetch or the digest check failed.
    #[error(transparent)]
    Release(#[from] ReleaseError),

    /// The bytes written are not a regular executable file, so the tool must
    /// not be reported as installed (the analogue of `proton_update`'s
    /// `NotAProtonBuild` guard).
    #[error("`{program}` did not install as a regular executable file at {path}")]
    NotExecutable { program: String, path: PathBuf },

    /// A filesystem operation failed.
    #[error("cannot {action} {}: {source}", path.display())]
    Io {
        /// The operation.
        action: &'static str,
        /// The path.
        path: PathBuf,
        /// The underlying error.
        #[source]
        source: io::Error,
    },
}

/// Fetch, verify and install one pinned tool under `dir`.
///
/// Opt-in: nothing calls this on its own. The asset is fetched through the
/// pinned-release seam, which verifies its SHA-256 **before** a byte is written,
/// so a digest mismatch leaves nothing behind. On success the executable lands
/// at `<dir>/<tool>/<tag>/<program>` with mode `0o755` and is exposed via a
/// relative symlink at `<dir>/bin/<program>` — a single stable `PATH` entry
/// while versions stay side by side. Re-running with a newer pin repoints that
/// symlink without disturbing the older version's directory.
///
/// The bytes are written to a sibling temp file and `rename`d into place, so an
/// interrupted install never leaves a half-written file at the final path (see
/// [`status`], which only counts a regular executable as installed). Only after
/// the rename is the `bin/` symlink created or repointed.
pub fn install(
    pin: &ToolPin,
    dir: &Path,
    fetcher: &dyn Fetcher,
) -> Result<ToolReport, ToolInstallError> {
    // Fetch + verify first: a digest mismatch returns before anything is written.
    let fetched = pin.pinned().fetch(fetcher)?;

    let path = dir.join(&pin.tool).join(&pin.tag).join(&pin.program);
    atomic_write_executable(&path, &fetched.bytes)?;

    // Confirm what we are about to report: the atomic rename produced a regular
    // executable file (not a truncation, a directory, or a plain data file).
    if !is_regular_executable(&path) {
        return Err(ToolInstallError::NotExecutable {
            program: pin.program.clone(),
            path,
        });
    }

    let link = link_tool(dir, pin)?;

    Ok(ToolReport {
        tool: pin.tool.clone(),
        program: pin.program.clone(),
        tag: pin.tag.clone(),
        asset: fetched.asset,
        sha256: fetched.sha256,
        path,
        link,
    })
}

/// Write `bytes` to `path` atomically, as a `0o755` executable.
///
/// The bytes go to a sibling temp file, get their mode and an `fsync`, and are
/// then `rename`d into place, so a reader never observes a truncated file: the
/// final path is either absent or a complete executable. This is the same
/// temp-file-beside-the-target shape `core::profile_file` and the store writers
/// use. On any failure the temp file is removed and the destination is left
/// untouched.
fn atomic_write_executable(path: &Path, bytes: &[u8]) -> Result<(), ToolInstallError> {
    use std::io::Write as _;
    use std::os::unix::fs::PermissionsExt;

    let directory = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    fs::create_dir_all(&directory).map_err(|source| ToolInstallError::Io {
        action: "create",
        path: directory.clone(),
        source,
    })?;

    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "tool".to_string());
    let stamp = OffsetDateTime::now_utc().unix_timestamp_nanos();
    let temp = directory.join(format!(".{name}.tmp-{}-{stamp}", process::id()));

    let result = (|| -> io::Result<()> {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.set_permissions(fs::Permissions::from_mode(0o755))?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        // Best-effort durability of the rename itself.
        if let Ok(dir) = fs::File::open(&directory) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();

    if let Err(source) = result {
        let _ = fs::remove_file(&temp);
        return Err(ToolInstallError::Io {
            action: "write",
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

/// Whether `path` is a regular file with at least one executable bit set.
///
/// This is the install confirmation: a missing path, a directory, or a plain
/// data file is not a tool we may report as installed.
fn is_regular_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    match fs::metadata(path) {
        Ok(metadata) => metadata.is_file() && metadata.permissions().mode() & 0o111 != 0,
        Err(_) => false,
    }
}

/// Point the stable `<dir>/bin/<program>` symlink at the pinned version.
///
/// The target is relative (`../<tool>/<tag>/<program>`) so the whole `tools/`
/// directory can move as one. An existing entry at the stable path is replaced,
/// so a newer pin repoints it rather than failing.
fn link_tool(dir: &Path, pin: &ToolPin) -> Result<PathBuf, ToolInstallError> {
    let bin = dir.join("bin");
    fs::create_dir_all(&bin).map_err(|source| ToolInstallError::Io {
        action: "create",
        path: bin.clone(),
        source,
    })?;
    let link = bin.join(&pin.program);
    if link.symlink_metadata().is_ok() {
        fs::remove_file(&link).map_err(|source| ToolInstallError::Io {
            action: "remove",
            path: link.clone(),
            source,
        })?;
    }
    let target = Path::new("..")
        .join(&pin.tool)
        .join(&pin.tag)
        .join(&pin.program);
    std::os::unix::fs::symlink(&target, &link).map_err(|source| ToolInstallError::Io {
        action: "symlink",
        path: link.clone(),
        source,
    })?;
    Ok(link)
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
            sha256: "a".repeat(64).parse().unwrap(),
        }
    }

    fn registry(tools: &[&str]) -> Registry {
        Registry {
            tools: tools.iter().map(|tool| pin(tool)).collect(),
        }
    }

    /// Write the pinned version's binary for `tool` under `dir`, executable.
    fn install_script(dir: &Path, tool: &str, tag: &str) {
        use std::os::unix::fs::PermissionsExt;

        let versioned = dir.join(tool).join(tag);
        fs::create_dir_all(&versioned).unwrap();
        let path = versioned.join(format!("{tool}-bin"));
        fs::write(&path, "#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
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
            assert_eq!(pin.sha256.as_str().len(), 64, "{} digest length", pin.tool);
            assert!(
                pin.sha256.as_str().bytes().all(|b| b.is_ascii_hexdigit()),
                "{} digest is hex",
                pin.tool
            );
        }
    }

    #[test]
    fn a_pin_with_an_empty_required_field_fails_validation() {
        let mut registry = Registry::shipped();
        registry.tools[0].program = String::new();
        let error = registry.validate().unwrap_err();
        assert!(matches!(error, RegistryError::InvalidPin { .. }), "{error}");
    }

    #[test]
    fn a_malformed_digest_is_refused_when_the_document_loads() {
        // The `Digest` type validates as it deserialises, so a malformed digest
        // never reaches validation.
        let text = r#"
[[tools]]
tool = "legendary"
program = "legendary"
source = "github"
project = "legendary-gl/legendary"
tag = "0.21.1"
asset = "legendary_linux_x64"
sha256 = "not-a-digest"
"#;
        let error = Registry::parse(text).unwrap_err();
        assert!(matches!(error, RegistryError::Toml { .. }), "{error}");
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
        assert_eq!(available[0].0.tool, "nile");
        // The pin travels with the state, so a caller need not look it up.
        assert_eq!(available[0].1.tool, "nile");
    }

    #[test]
    fn a_non_executable_leftover_is_not_installed_and_is_offered_again() {
        let dir = tempfile::tempdir().unwrap();
        let registry = registry(&["legendary"]);

        // An interrupted install's tail: a regular file at the final path, but
        // not executable (the atomic rename never happened).
        let versioned = dir.path().join("legendary").join("v9.9.9");
        fs::create_dir_all(&versioned).unwrap();
        fs::write(versioned.join("legendary-bin"), b"truncated").unwrap();

        let states = status(dir.path(), &registry);
        assert!(
            !states[0].installed,
            "a non-executable leftover must not count as installed"
        );
        // So a re-install is still offered.
        assert_eq!(available(dir.path(), &registry).len(), 1);
    }

    #[test]
    fn a_user_pin_replaces_a_shipped_one_by_name() {
        let shipped = Registry::shipped();
        let replacement = Registry {
            tools: vec![ToolPin {
                sha256: "b".repeat(64).parse().unwrap(),
                tag: "0.99.0".to_string(),
                ..shipped.get("legendary").unwrap().clone()
            }],
        };

        let merged = Registry::shipped().merge(replacement);
        assert_eq!(merged.get("legendary").unwrap().tag, "0.99.0");
        assert_eq!(
            merged.get("legendary").unwrap().sha256.as_str(),
            "b".repeat(64)
        );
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
            registry.get("legendary").unwrap().sha256.as_str(),
            "ab".repeat(32),
            "the stored digest is canonical lowercase"
        );
    }

    #[test]
    fn a_malformed_registry_document_fails_to_load() {
        // Not TOML at all.
        assert!(Registry::parse("[[tools]").is_err());

        // Valid TOML, but a pin with an empty digest is refused as it parses:
        // the `Digest` type will not accept it.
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
        assert!(
            matches!(
                Registry::parse(empty_digest),
                Err(RegistryError::Toml { .. })
            ),
            "an empty digest is refused at parse"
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

    // -- the install pipeline ----------------------------------------------

    use pitagames_mods::release::{MapFetcher, ReleaseError, sha256_hex};

    /// A pin for `tool` at `tag` whose SHA-256 is the one `bytes` actually hash
    /// to, so a fixture fetch verifies. The program and asset are distinctive.
    fn pin_for(tool: &str, tag: &str, bytes: &[u8]) -> ToolPin {
        ToolPin {
            tool: tool.to_string(),
            program: format!("{tool}-bin"),
            source: ReleaseSource::GitHub,
            project: format!("example/{tool}"),
            tag: tag.to_string(),
            asset: format!("{tool}_linux_x86_64"),
            sha256: sha256_hex(bytes).parse().unwrap(),
        }
    }

    /// A [`MapFetcher`] answering one pin's release JSON and asset bytes.
    fn fetcher_for(pin: &ToolPin, bytes: Vec<u8>) -> MapFetcher {
        let body = serde_json::json!({
            "tag_name": pin.tag,
            "assets": [{
                "name": pin.asset,
                "browser_download_url": format!("https://dl.test/{}", pin.asset),
            }],
        })
        .to_string();
        MapFetcher::new()
            .with(pin.source.release_url(&pin.project, &pin.tag), body)
            .with(format!("https://dl.test/{}", pin.asset), bytes)
    }

    fn is_executable(path: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path)
            .map(|meta| meta.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }

    #[test]
    fn install_writes_the_executable_and_a_stable_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"#!/bin/sh\necho legendary\n".to_vec();
        let pin = pin_for("legendary", "0.21.1", &bytes);
        let fetcher = fetcher_for(&pin, bytes.clone());

        let report = install(&pin, dir.path(), &fetcher).unwrap();

        // The versioned executable landed with the pinned bytes and mode 0o755.
        let versioned = dir
            .path()
            .join("legendary")
            .join("0.21.1")
            .join("legendary-bin");
        assert_eq!(report.path, versioned);
        assert_eq!(report.asset, pin.asset);
        assert_eq!(report.sha256, pin.sha256.as_str());
        assert_eq!(fs::read(&versioned).unwrap(), bytes);
        assert!(is_executable(&versioned), "the executable is chmod 0o755");

        // The stable bin/ symlink is relative and resolves to the executable.
        let link = dir.path().join("bin").join("legendary-bin");
        assert_eq!(report.link, link);
        assert!(
            link.symlink_metadata().unwrap().file_type().is_symlink(),
            "the stable path is a symlink"
        );
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("../legendary/0.21.1/legendary-bin")
        );
        assert_eq!(fs::read(&link).unwrap(), bytes);
    }

    #[test]
    fn install_leaves_no_temp_file_beside_the_executable() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"#!/bin/sh\necho legendary\n".to_vec();
        let pin = pin_for("legendary", "0.21.1", &bytes);
        install(&pin, dir.path(), &fetcher_for(&pin, bytes)).unwrap();

        // The atomic write renames its temp file into place, so only the
        // executable remains in the version directory.
        let names: Vec<String> = fs::read_dir(dir.path().join("legendary").join("0.21.1"))
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["legendary-bin"]);
    }

    #[test]
    fn a_digest_mismatch_is_refused_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let bytes = b"#!/bin/sh\n".to_vec();
        let mut pin = pin_for("legendary", "0.21.1", &bytes);
        pin.sha256 = "0".repeat(64).parse().unwrap();
        let fetcher = fetcher_for(&pin, bytes);

        let error = install(&pin, dir.path(), &fetcher).unwrap_err();
        assert!(
            matches!(
                error,
                ToolInstallError::Release(ReleaseError::DigestMismatch { .. })
            ),
            "{error}"
        );
        assert!(
            !dir.path().join("legendary").exists(),
            "a refused fetch must not leave a tool behind"
        );
        assert!(
            !dir.path().join("bin").exists(),
            "a refused fetch must not leave a symlink behind"
        );
    }

    #[test]
    fn the_executable_confirmation_rejects_what_is_not_one() {
        let dir = tempfile::tempdir().unwrap();

        // A missing path is not an executable.
        assert!(!is_regular_executable(&dir.path().join("nope")));

        // A regular file with no executable bit is not one either.
        let plain = dir.path().join("plain");
        fs::write(&plain, b"data").unwrap();
        assert!(!is_regular_executable(&plain));

        // A directory is not a regular executable file.
        assert!(!is_regular_executable(dir.path()));

        // A regular file with an executable bit is.
        let script = dir.path().join("script");
        fs::write(&script, b"#!/bin/sh\n").unwrap();
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        assert!(is_regular_executable(&script));
    }

    #[test]
    fn reinstalling_a_newer_pin_repoints_the_stable_symlink() {
        let dir = tempfile::tempdir().unwrap();

        let old = b"#!/bin/sh\necho old\n".to_vec();
        let old_pin = pin_for("legendary", "0.21.1", &old);
        install(&old_pin, dir.path(), &fetcher_for(&old_pin, old)).unwrap();

        let new = b"#!/bin/sh\necho new\n".to_vec();
        let new_pin = pin_for("legendary", "0.22.0", &new);
        install(&new_pin, dir.path(), &fetcher_for(&new_pin, new.clone())).unwrap();

        // The stable path points at the newer version, and only there.
        let link = dir.path().join("bin").join("legendary-bin");
        assert_eq!(
            fs::read_link(&link).unwrap(),
            PathBuf::from("../legendary/0.22.0/legendary-bin")
        );
        assert_eq!(fs::read(&link).unwrap(), new);

        // The older version stays side by side, untouched.
        assert!(
            dir.path()
                .join("legendary")
                .join("0.21.1")
                .join("legendary-bin")
                .is_file()
        );
    }
}
