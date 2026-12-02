//! The Games storage section's framework-free model.
//!
//! Ticket #67 makes the one configurable games root (ticket #66's
//! [`pitagames_core::storage`]) reachable from the couch: the Settings screen
//! shows the **default destination** and each **per-store override**, lets the
//! user pick a folder with the pointer, the pad or the on-screen keyboard, and
//! reports whether the chosen folder exists, was created, or cannot be written.
//!
//! This module is the pure seam — the targets, the cells, the commit and the
//! validation — exactly as [`crate::settings`]'s `Control` and
//! [`crate::tools_install`]'s state are pure. The Dioxus screen
//! ([`crate::settings::SettingsView`]) only renders it and drives it through the
//! screen's one `FocusGraph`/`ActionChannel`; the on-screen keyboard supplies
//! the typing. Nothing here touches Dioxus, so all of it is unit-tested without a
//! webview.
//!
//! Steam is deliberately absent: its library folders are Steam's own, read and
//! never written (ADR-0008), so only the default and the three CLI stores
//! (Epic, Amazon, GOG) have a destination here.

use std::path::{Path, PathBuf};

use pitagames_core::Store;
use pitagames_core::i18n::t;
use pitagames_core::storage::{self, StorageConfig};

/// The destinations the section edits: the default games folder and one
/// override per CLI store.
///
/// A per-store override wins over the default for that store; Steam has none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageTarget {
    /// The folder every store installs into unless it has its own override.
    Default,
    /// One CLI store's override of the default.
    Store(Store),
}

impl StorageTarget {
    /// Every target, in the section's reading order.
    pub const ALL: [Self; 4] = [
        Self::Default,
        Self::Store(Store::Epic),
        Self::Store(Store::Amazon),
        Self::Store(Store::Gog),
    ];

    /// The folder currently configured for this target, if any.
    ///
    /// `None` is "unset": the default folder falls back to the XDG default
    /// ([`pitagames_core::paths::games_dir`]); a store falls back to the default
    /// destination.
    pub fn current(self, config: &StorageConfig) -> Option<&Path> {
        match self {
            Self::Default => config.games_dir.as_deref(),
            Self::Store(store) => config.stores.get(store),
        }
    }

    /// Set, or clear with `None`, this target's folder.
    pub fn set(self, config: &mut StorageConfig, dir: Option<PathBuf>) {
        match self {
            Self::Default => config.games_dir = dir,
            Self::Store(store) => config.stores.set(store, dir),
        }
    }

    /// The label a row prints.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => t("settings.storage.default"),
            Self::Store(Store::Epic) => t("settings.storage.epic"),
            Self::Store(Store::Amazon) => t("settings.storage.amazon"),
            Self::Store(Store::Gog) => t("settings.storage.gog"),
            Self::Store(_) => t("settings.storage.store"),
        }
    }
}

/// One focusable affordance in the section, in reading order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageAction {
    /// Type this target's folder on the on-screen keyboard.
    Edit(StorageTarget),
    /// Clear this target back to "unset".
    Clear(StorageTarget),
}

/// The section's cells, in reading order: for every target, Edit then Clear.
///
/// A target with nothing set still shows Clear (a harmless no-op), so a cell id
/// never shifts under the focus ring when a value is added or removed.
pub fn cells() -> Vec<StorageAction> {
    StorageTarget::ALL
        .into_iter()
        .flat_map(|target| [StorageAction::Edit(target), StorageAction::Clear(target)])
        .collect()
}

/// The target a cell edits, if it is an Edit cell.
pub fn edit_target(action: StorageAction) -> Option<StorageTarget> {
    match action {
        StorageAction::Edit(target) => Some(target),
        StorageAction::Clear(_) => None,
    }
}

/// Commit typed text to a target.
///
/// A blank string (or only spaces) clears the target back to "unset"; anything
/// else becomes the folder. The text is trimmed, so a stray space is not a
/// different path. Returns whether the config changed, so the caller writes the
/// file only on a real edit.
pub fn commit(config: &mut StorageConfig, target: StorageTarget, text: &str) -> bool {
    let trimmed = text.trim();
    let next = if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    };
    if target.current(config) == next.as_deref() {
        return false;
    }
    target.set(config, next);
    true
}

/// The verdict for a destination folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Validation {
    /// No folder is set; the default location is in use.
    NotSet,
    /// The folder exists and is writable.
    Exists,
    /// The folder did not exist and was created.
    Created,
    /// The folder does not exist (and was not created yet).
    Missing,
    /// The folder could not be created, or a write in it failed.
    NotWritable,
}

impl Validation {
    /// The message the section prints, with the folder named.
    pub fn message(self, path: Option<&Path>) -> String {
        let named = path
            .map(|path| path.display().to_string())
            .unwrap_or_default();
        match self {
            Self::NotSet => t("settings.storage.not_set").to_string(),
            Self::Exists => t("settings.storage.exists").replace("{path}", &named),
            Self::Created => t("settings.storage.created").replace("{path}", &named),
            Self::Missing => t("settings.storage.missing").replace("{path}", &named),
            Self::NotWritable => t("settings.storage.not_writable").replace("{path}", &named),
        }
    }

    /// Whether this verdict is a failure worth flagging in red.
    pub fn is_error(self) -> bool {
        matches!(self, Self::NotWritable)
    }
}

/// Check `dir` **without creating anything**: exists / missing / not writable.
///
/// The non-destructive half of validation, so merely opening the Settings screen
/// never makes a folder. A path that is a file, or a directory this process
/// cannot write to, is [`Validation::NotWritable`].
pub fn check(dir: &Path) -> Validation {
    if !dir.exists() {
        return Validation::Missing;
    }
    if !dir.is_dir() {
        return Validation::NotWritable;
    }
    // `create_dir_all`-style existence is not enough: a directory may exist and
    // still refuse a write (mode 0555), and only a probe is honest.
    let probe = dir.join(format!(".pitagames-write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Validation::Exists
        }
        Err(_) => Validation::NotWritable,
    }
}

/// Make sure `dir` exists and is writable, creating it when missing.
///
/// The destructive half: run when the user commits a folder, so a destination
/// that can be created is, and one that cannot is refused with the path. Reuses
/// the install planner's [`storage::ensure_dir`], so the check the Settings
/// screen shows is the same one a fresh install runs.
pub fn ensure(dir: &Path) -> Validation {
    let existed = dir.exists();
    match storage::ensure_dir(dir) {
        Ok(()) if existed => Validation::Exists,
        Ok(()) => Validation::Created,
        Err(_) => Validation::NotWritable,
    }
}

/// Check every configured target, in [`StorageTarget::ALL`] order. Unset targets
/// are skipped (they have nothing to check).
pub fn check_all(config: &StorageConfig) -> Vec<(StorageTarget, Validation)> {
    StorageTarget::ALL
        .into_iter()
        .filter_map(|target| target.current(config).map(|dir| (target, check(dir))))
        .collect()
}

/// Validate `target`'s configured folder, creating it when the user just set it.
pub fn ensure_target(config: &StorageConfig, target: StorageTarget) -> Validation {
    match target.current(config) {
        Some(dir) => ensure(dir),
        None => Validation::NotSet,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn committing_a_path_sets_it_and_a_blank_clears_it() {
        let mut config = StorageConfig::default();
        assert!(StorageTarget::Default.current(&config).is_none());

        assert!(
            commit(&mut config, StorageTarget::Default, "/mnt/big/games"),
            "a new folder is a change"
        );
        assert_eq!(
            config.games_dir.as_deref(),
            Some(Path::new("/mnt/big/games"))
        );

        // Committing the same value again is not a change, so no write.
        assert!(!commit(
            &mut config,
            StorageTarget::Default,
            "/mnt/big/games"
        ));

        // A blank (or only spaces) is "unset", not a path of spaces.
        assert!(commit(&mut config, StorageTarget::Default, "   "));
        assert_eq!(config.games_dir, None);
    }

    #[test]
    fn a_per_store_commit_writes_only_that_store() {
        let mut config = StorageConfig::default();

        assert!(commit(
            &mut config,
            StorageTarget::Store(Store::Gog),
            "/mnt/huge/gog"
        ));
        assert_eq!(
            config.stores.get(Store::Gog),
            Some(Path::new("/mnt/huge/gog"))
        );
        assert_eq!(
            config.games_dir, None,
            "the default is untouched by a store override"
        );
        assert_eq!(config.stores.get(Store::Epic), None);
    }

    #[test]
    fn the_cells_cover_the_default_and_every_cli_store() {
        let cells = cells();
        // Edit + Clear for the default and the three CLI stores.
        assert_eq!(cells.len(), 8);
        for target in StorageTarget::ALL {
            assert!(cells.contains(&StorageAction::Edit(target)));
            assert!(cells.contains(&StorageAction::Clear(target)));
        }
        // Steam has no destination here: its library folders are Steam's own.
        assert!(!StorageTarget::ALL.contains(&StorageTarget::Store(Store::Steam)));
        // Only an Edit cell names a target to type.
        assert_eq!(
            edit_target(StorageAction::Edit(StorageTarget::Default)),
            Some(StorageTarget::Default)
        );
        assert_eq!(
            edit_target(StorageAction::Clear(StorageTarget::Default)),
            None
        );
    }

    #[test]
    fn checking_a_missing_folder_reports_it_without_creating_it() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("games");

        assert_eq!(check(&target), Validation::Missing);
        assert!(!target.exists(), "check must not create the folder");
    }

    #[test]
    fn checking_a_writable_folder_reports_it_exists() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(check(dir.path()), Validation::Exists);
    }

    #[test]
    fn checking_a_file_reports_it_not_writable() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("not-a-dir");
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(check(&file), Validation::NotWritable);
    }

    #[test]
    fn ensuring_a_missing_folder_creates_it_and_reports_created() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("games").join("epic");

        assert_eq!(ensure(&target), Validation::Created);
        assert!(target.is_dir());

        // Running it again finds it already there.
        assert_eq!(ensure(&target), Validation::Exists);
    }

    #[test]
    fn a_destination_that_cannot_be_created_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();

        assert_eq!(ensure(&blocker), Validation::NotWritable);
    }

    #[test]
    fn the_validation_messages_name_the_path() {
        let path = Path::new("/mnt/big/games");
        for verdict in [
            Validation::Exists,
            Validation::Created,
            Validation::Missing,
            Validation::NotWritable,
        ] {
            let message = verdict.message(Some(path));
            assert!(
                message.contains("/mnt/big/games"),
                "{verdict:?} message does not name the path: {message}"
            );
        }
        assert!(Validation::NotWritable.is_error());
        assert!(!Validation::Created.is_error());
        assert!(!Validation::Exists.is_error());
        assert!(!Validation::Missing.is_error());

        // An unset target has nothing to name.
        assert!(!Validation::NotSet.is_error());
    }

    #[test]
    fn checking_every_target_skips_the_unset_ones() {
        let mut config = StorageConfig::default();
        let dir = tempfile::tempdir().unwrap();
        commit(
            &mut config,
            StorageTarget::Default,
            &dir.path().join("shared").display().to_string(),
        );

        let checks = check_all(&config);
        assert_eq!(checks.len(), 1, "only the one configured target is checked");
        assert_eq!(checks[0].0, StorageTarget::Default);
        assert_eq!(checks[0].1, Validation::Missing);

        // The store fallbacks are not themselves configured, so they are absent.
        assert_eq!(
            ensure_target(&config, StorageTarget::Store(Store::Epic)),
            Validation::NotSet
        );
    }
}
