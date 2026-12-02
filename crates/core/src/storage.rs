//! Storage roots: where new store games are installed.
//!
//! A user with a small boot SSD and a large game drive wants their store
//! downloads to land on the big disk. This module owns the one configurable
//! games root the install planner consults: the `[storage]` section of
//! `config.toml` (a default games folder plus an optional override per store)
//! and the `$PITAGAMES_GAMES_DIR` environment override that lets the CLI and
//! tests point the root at a temp directory without a config file.
//!
//! The same section also carries the **extra library roots**: folders on another
//! drive the launcher scans for local and imported games, read-only, the same
//! way it scans the Heroic/Lutris/Bottles locations it already knows. They do
//! not change where anything installs, and they never make a CLI store adopt an
//! install its own tool did not create.
//!
//! The layering mirrors the prefix root (`platform::prefix`): a
//! [`games_root`] resolver reads the override first, then the config, and falls
//! back to today's [`paths::games_dir()`] so an unset setting changes nothing.
//! Steam's library folders are Steam's own and never come from here.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::store::Store;

/// Replaces the default games root, mirroring `PITAGAMES_PREFIX_DIR`.
///
/// Set and non-empty, it is where every fresh store install goes, so the CLI
/// and a test can aim the root at a temp directory without a config file.
pub use crate::paths::GAMES_DIR_ENV;

/// The `[storage]` section of `config.toml`.
///
/// Every field is optional: absence means today's behaviour, so a hand-written
/// file may name only what it changes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StorageConfig {
    /// The folder new store games install into. `None` is the default games
    /// directory ([`paths::games_dir`]).
    pub games_dir: Option<PathBuf>,
    /// Per-store overrides of [`games_dir`](Self::games_dir), so e.g. Epic and
    /// GOG libraries can live on separate disks.
    pub stores: StoreRoots,
    /// Extra library roots to scan for local/imported games, beyond the
    /// launcher's own locations. Empty means only its own locations are read.
    ///
    /// A root is another location the launcher scans *the same way* it scans
    /// the Heroic/Lutris/Bottles records it already knows, so a user's drive
    /// holding an existing install is discovered. It never makes a CLI store
    /// (`legendary`/`nile`/`gogdl`) adopt an install it did not create.
    pub library_roots: Vec<PathBuf>,
}

impl StorageConfig {
    /// The configured root for `store`: its own override if set, else the
    /// default games folder. `None` means "use today's default".
    #[must_use]
    pub fn root_for(&self, store: Store) -> Option<&Path> {
        self.stores.get(store).or(self.games_dir.as_deref())
    }

    /// The extra library roots, in the order the user registered them.
    #[must_use]
    pub fn library_roots(&self) -> &[PathBuf] {
        &self.library_roots
    }

    /// Register `root` as an extra library root.
    ///
    /// A root already registered is left alone, so adding the same folder twice
    /// is a no-op. Returns whether the list changed.
    pub fn add_library_root(&mut self, root: PathBuf) -> bool {
        if self.library_roots.contains(&root) {
            return false;
        }
        self.library_roots.push(root);
        true
    }

    /// Remove the library root at `index`. Returns the root removed, or `None`
    /// when the index names nothing.
    pub fn remove_library_root(&mut self, index: usize) -> Option<PathBuf> {
        (index < self.library_roots.len()).then(|| self.library_roots.remove(index))
    }
}

/// Optional per-store games roots.
///
/// Only the three CLI stores install through the launcher; Steam's library
/// folders are read, never written, and are deliberately not here.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct StoreRoots {
    pub epic: Option<PathBuf>,
    pub amazon: Option<PathBuf>,
    pub gog: Option<PathBuf>,
}

impl StoreRoots {
    /// The override for `store`, if any (the other stores never have one).
    #[must_use]
    pub fn get(&self, store: Store) -> Option<&Path> {
        match store {
            Store::Epic => self.epic.as_deref(),
            Store::Amazon => self.amazon.as_deref(),
            Store::Gog => self.gog.as_deref(),
            _ => None,
        }
    }

    /// Set (or clear, with `None`) one store's override.
    pub fn set(&mut self, store: Store, dir: Option<PathBuf>) {
        match store {
            Store::Epic => self.epic = dir,
            Store::Amazon => self.amazon = dir,
            Store::Gog => self.gog = dir,
            _ => {}
        }
    }
}

/// The root a fresh install for `store` goes under.
///
/// Precedence, strongest first:
///
/// 1. `$PITAGAMES_GAMES_DIR` — the CLI/test override, no config file needed;
/// 2. the store's own `[storage.stores]` override;
/// 3. the `[storage] games_dir` default;
/// 4. today's [`paths::games_dir()`] (`<XDG_DATA_HOME>/pitagames/games`).
///
/// `None` only when none of those is available (no `HOME`/`XDG_DATA_HOME` and no
/// configuration), which the install planner reports as a missing data dir.
#[must_use]
pub fn games_root(config: &StorageConfig, store: Store) -> Option<PathBuf> {
    if let Some(dir) = paths::games_dir_env() {
        return Some(dir);
    }
    config
        .root_for(store)
        .map(Path::to_path_buf)
        .or_else(paths::games_dir)
}

/// Make sure `dir` exists and is writable, creating it when missing.
///
/// Run **before** the store CLI is invoked, so a destination that cannot be
/// created or written is refused up front with the path named, rather than
/// failing halfway through a download. A nonexistent directory is created; a
/// path that is a file, or a directory this process cannot write to, is an
/// error.
pub fn ensure_dir(dir: &Path) -> Result<(), StorageError> {
    std::fs::create_dir_all(dir).map_err(|source| StorageError::NotWritable {
        path: dir.to_path_buf(),
        source,
    })?;

    // `create_dir_all` succeeds on a directory we cannot actually write to
    // (e.g. mode 0555); a probe file is the honest check.
    let probe = dir.join(format!(".pitagames-write-test-{}", std::process::id()));
    match std::fs::write(&probe, b"") {
        Ok(()) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(source) => Err(StorageError::NotWritable {
            path: dir.to_path_buf(),
            source,
        }),
    }
}

/// A destination that cannot be created or written.
#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The path could not be created, or a probe write in it failed.
    #[error("cannot install into {path}: {source}")]
    NotWritable {
        path: PathBuf,
        source: std::io::Error,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::TEST_ENV_LOCK as ENV_LOCK;

    #[test]
    fn an_unset_storage_config_is_todays_default() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::remove_var(GAMES_DIR_ENV) };
        unsafe { std::env::set_var("XDG_DATA_HOME", "/tmp/storage-default") };

        let root = games_root(&StorageConfig::default(), Store::Epic);

        unsafe { std::env::remove_var("XDG_DATA_HOME") };
        assert_eq!(
            root,
            Some(PathBuf::from("/tmp/storage-default/pitagames/games"))
        );
    }

    #[test]
    fn the_configured_default_games_dir_wins_over_the_default() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::remove_var(GAMES_DIR_ENV) };
        unsafe { std::env::set_var("XDG_DATA_HOME", "/tmp/storage-ignored") };

        let config = StorageConfig {
            games_dir: Some(PathBuf::from("/mnt/big/games")),
            ..StorageConfig::default()
        };
        let root = games_root(&config, Store::Epic);

        unsafe { std::env::remove_var("XDG_DATA_HOME") };
        assert_eq!(root, Some(PathBuf::from("/mnt/big/games")));
    }

    #[test]
    fn a_per_store_override_wins_over_the_default_games_dir() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::remove_var(GAMES_DIR_ENV) };

        let config = StorageConfig {
            games_dir: Some(PathBuf::from("/mnt/big/games")),
            stores: StoreRoots {
                gog: Some(PathBuf::from("/mnt/huge/gog")),
                ..StoreRoots::default()
            },
            ..StorageConfig::default()
        };

        assert_eq!(
            games_root(&config, Store::Gog),
            Some(PathBuf::from("/mnt/huge/gog"))
        );
        // A store without its own override keeps the default.
        assert_eq!(
            games_root(&config, Store::Epic),
            Some(PathBuf::from("/mnt/big/games"))
        );
    }

    #[test]
    fn the_environment_override_wins_over_any_config() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::set_var(GAMES_DIR_ENV, "/tmp/storage-env/games") };

        let config = StorageConfig {
            games_dir: Some(PathBuf::from("/mnt/big/games")),
            stores: StoreRoots {
                epic: Some(PathBuf::from("/mnt/epic")),
                ..StoreRoots::default()
            },
            ..StorageConfig::default()
        };
        let root = games_root(&config, Store::Epic);

        unsafe { std::env::remove_var(GAMES_DIR_ENV) };
        assert_eq!(root, Some(PathBuf::from("/tmp/storage-env/games")));
    }

    #[test]
    fn an_empty_environment_override_is_ignored() {
        let _guard = ENV_LOCK.lock().unwrap();
        unsafe { std::env::set_var(GAMES_DIR_ENV, "") };
        unsafe { std::env::set_var("XDG_DATA_HOME", "/tmp/storage-empty") };

        let root = games_root(&StorageConfig::default(), Store::Epic);

        unsafe { std::env::remove_var(GAMES_DIR_ENV) };
        unsafe { std::env::remove_var("XDG_DATA_HOME") };
        assert_eq!(
            root,
            Some(PathBuf::from("/tmp/storage-empty/pitagames/games"))
        );
    }

    #[test]
    fn a_missing_destination_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("games").join("epic");

        ensure_dir(&target).unwrap();
        assert!(target.is_dir());
    }

    #[test]
    fn a_destination_that_cannot_be_created_is_refused_with_the_path() {
        let dir = tempfile::tempdir().unwrap();
        // A file where the directory should be: `create_dir_all` cannot win.
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();

        let error = ensure_dir(&blocker).unwrap_err();
        let message = error.to_string();
        assert!(message.contains("cannot install into"), "{message}");
        assert!(
            message.contains(&blocker.display().to_string()),
            "{message}"
        );
    }

    #[test]
    fn extra_library_roots_are_added_once_and_removed_by_index() {
        let mut config = StorageConfig::default();
        assert!(config.library_roots().is_empty());

        assert!(config.add_library_root(PathBuf::from("/mnt/games")));
        assert!(
            !config.add_library_root(PathBuf::from("/mnt/games")),
            "the same root twice is a no-op"
        );
        config.add_library_root(PathBuf::from("/mnt/other"));
        assert_eq!(
            config.library_roots(),
            [PathBuf::from("/mnt/games"), PathBuf::from("/mnt/other")]
        );

        assert_eq!(
            config.remove_library_root(0),
            Some(PathBuf::from("/mnt/games"))
        );
        assert_eq!(config.library_roots(), [PathBuf::from("/mnt/other")]);
        assert_eq!(config.remove_library_root(5), None, "no such index");
    }

    #[test]
    fn per_store_roots_are_set_and_read_back() {
        let mut roots = StoreRoots::default();
        roots.set(Store::Amazon, Some(PathBuf::from("/mnt/amazon")));
        assert_eq!(roots.get(Store::Amazon), Some(Path::new("/mnt/amazon")));
        assert_eq!(roots.get(Store::Epic), None);

        // Steam has no override and setting one is a no-op.
        roots.set(Store::Steam, Some(PathBuf::from("/steam")));
        assert_eq!(roots.get(Store::Steam), None);

        roots.set(Store::Amazon, None);
        assert_eq!(roots.get(Store::Amazon), None);
    }
}
