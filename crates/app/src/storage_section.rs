//! The Games storage section's framework-free model.
//!
//! Ticket #67 makes the one configurable games root (ticket #66's
//! [`pitagames_core::storage`]) reachable from the couch: the Settings screen
//! shows the **default destination** and each **per-store override**, lets the
//! user pick a folder with the pointer, the pad or the on-screen keyboard, and
//! reports whether the chosen folder exists, was created, or cannot be written.
//! Ticket #68 adds the **extra library roots**: folders on another drive the
//! launcher scans for local and imported games, addable and removable here.
//!
//! This module is the pure seam — the targets, the cells, the resolution, the
//! commit and the validation — exactly as [`crate::settings`]'s `Control` and
//! [`crate::tools_install`]'s state are pure. The Dioxus screen
//! ([`crate::settings::SettingsView`]) only renders it and drives it through the
//! screen's one `FocusGraph`/`ActionChannel`; the on-screen keyboard supplies
//! the typing. Nothing here touches Dioxus, so all of it is unit-tested without a
//! webview.
//!
//! Steam is deliberately absent: its library folders are Steam's own, read and
//! never written (plan §4; Steam's only writes are the guarded config edits,
//! ADR-0018), so only the default and the three CLI stores (Epic, Amazon, GOG)
//! have a destination here.

use std::path::{Path, PathBuf};

use pitagames_core::Store;
use pitagames_core::i18n::t;
use pitagames_core::paths;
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

    /// The folder actually in effect: this target's own override, else the
    /// default destination (`[storage] games_dir`, or today's XDG games dir).
    ///
    /// This is what an unset row shows, so the user can see where "unset"
    /// actually lands instead of a bare "using the default".
    pub fn resolved(self, config: &StorageConfig) -> Option<PathBuf> {
        self.current(config)
            .map(Path::to_path_buf)
            .or_else(|| config.games_dir.clone().or_else(paths::games_dir))
    }

    /// What the row prints: the configured override, or the resolved default.
    pub fn display_value(self, config: &StorageConfig) -> String {
        match self.current(config) {
            Some(path) => path.display().to_string(),
            None => self
                .resolved(config)
                .map(|path| path.display().to_string())
                .unwrap_or_else(|| t("settings.storage.unset").to_string()),
        }
    }

    /// The seed the on-screen keyboard opens with: the override, or empty.
    pub fn seed(self, config: &StorageConfig) -> String {
        self.current(config)
            .map(|path| path.display().to_string())
            .unwrap_or_default()
    }

    /// The verdict's message for this target, with the folder named.
    pub fn verdict_message(self, validations: &Validations, config: &StorageConfig) -> String {
        let verdict = validations.get(self);
        match self.current(config) {
            Some(path) => verdict.message(Some(path)),
            None => verdict.message(self.resolved(config).as_deref()),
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
    ///
    /// Only the default and the three CLI stores have a row; anything else has
    /// no destination here.
    pub fn label(self) -> &'static str {
        match self {
            Self::Default => t("settings.storage.default"),
            Self::Store(Store::Epic) => t("settings.storage.epic"),
            Self::Store(Store::Amazon) => t("settings.storage.amazon"),
            Self::Store(Store::Gog) => t("settings.storage.gog"),
            // No `StorageTarget` for these is ever built (`StorageTarget::ALL`
            // lists the three CLI stores); Steam's library folders are Steam's
            // own (plan §4) and `Local` games have no store destination.
            Self::Store(Store::Steam | Store::Local) => {
                unreachable!("only the three CLI stores have a games destination")
            }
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
    /// Type a new extra library root on the on-screen keyboard.
    AddRoot,
    /// Drop the extra library root at this index.
    RemoveRoot(usize),
}

/// What the on-screen keyboard is editing: a destination folder, or a new
/// extra library root.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageEdit {
    /// The install destination for a target.
    Destination(StorageTarget),
    /// A new entry for the extra library roots list.
    NewRoot,
}

impl StorageEdit {
    /// The seed the on-screen keyboard opens with: a destination's override, or
    /// empty for a new root.
    pub fn seed(self, config: &StorageConfig) -> String {
        match self {
            Self::Destination(target) => target.seed(config),
            Self::NewRoot => String::new(),
        }
    }

    /// The keyboard's title.
    pub fn title(self) -> &'static str {
        match self {
            Self::Destination(_) => t("settings.storage.osk_title"),
            Self::NewRoot => t("settings.storage.roots_osk_title"),
        }
    }
}

/// The section's cells, in reading order: for every destination, Edit then
/// Clear, then the "Add a library root" cell, then one Remove cell per
/// configured extra root.
///
/// A destination with nothing set still shows Clear (a harmless no-op) and the
/// Add cell sits *before* the roots, so adding or removing a root never shifts
/// the destination cells or the Add cell under the focus ring; only the Remove
/// cells after it renumber.
pub fn cells(config: &StorageConfig) -> Vec<StorageAction> {
    let mut cells: Vec<StorageAction> = StorageTarget::ALL
        .into_iter()
        .flat_map(|target| [StorageAction::Edit(target), StorageAction::Clear(target)])
        .collect();
    cells.push(StorageAction::AddRoot);
    cells.extend((0..config.library_roots().len()).map(StorageAction::RemoveRoot));
    cells
}

/// The target a cell edits, if it is an Edit cell.
pub fn edit_target(action: StorageAction) -> Option<StorageTarget> {
    match action {
        StorageAction::Edit(target) => Some(target),
        _ => None,
    }
}

/// Commit typed text to a target.
///
/// A blank string (or only spaces) clears the target back to "unset"; anything
/// else becomes the folder. The text is trimmed, so a stray space is not a
/// different path. Returns whether the config changed, so the caller writes the
/// file only on a real edit. This does **not** validate — [`commit_checked`] is
/// the surface the screen uses.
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

/// What committing a destination decided, so the view only persists an approved
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Commit {
    /// Whether the stored value changed.
    pub changed: bool,
    /// The verdict for the attempted destination.
    pub verdict: Validation,
}

impl Commit {
    /// Whether the caller should write `config.toml`: the value changed and the
    /// destination is usable.
    pub fn persist(self) -> bool {
        self.changed && !self.verdict.is_error()
    }
}

/// Commit `text` to `target`, validating the destination first.
///
/// A blank clears the target (always allowed). A non-blank destination runs
/// through [`ensure`]; one that cannot be created or written is **refused** —
/// the config is left exactly as it was and [`Commit::verdict`] carries the
/// reason and the path. Only a usable destination is stored.
pub fn commit_checked(config: &mut StorageConfig, target: StorageTarget, text: &str) -> Commit {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Commit {
            changed: commit(config, target, ""),
            verdict: Validation::NotSet,
        };
    }
    let verdict = ensure(Path::new(trimmed));
    if verdict.is_error() {
        return Commit {
            changed: false,
            verdict,
        };
    }
    Commit {
        changed: commit(config, target, trimmed),
        verdict,
    }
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

/// The verdicts the section shows, keyed by destination.
///
/// Built once when the screen opens with [`Validations::checked`], and updated
/// per destination as the user commits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Validations {
    entries: Vec<(StorageTarget, Validation)>,
}

impl Validations {
    /// Check every configured target once, in [`StorageTarget::ALL`] order.
    ///
    /// Unset targets are not checked (there is nothing there yet), so this is
    /// safe to run when the screen opens: [`check`] creates nothing.
    pub fn checked(config: &StorageConfig) -> Self {
        let entries = StorageTarget::ALL
            .into_iter()
            .filter_map(|target| target.current(config).map(|dir| (target, check(dir))))
            .collect();
        Self { entries }
    }

    /// The verdict for `target`; [`Validation::NotSet`] when never stored.
    pub fn get(&self, target: StorageTarget) -> Validation {
        self.entries
            .iter()
            .find(|(checked, _)| *checked == target)
            .map(|(_, verdict)| *verdict)
            .unwrap_or(Validation::NotSet)
    }

    /// Store `target`'s verdict, replacing any earlier one for it.
    pub fn set(&mut self, target: StorageTarget, verdict: Validation) {
        match self
            .entries
            .iter_mut()
            .find(|(checked, _)| *checked == target)
        {
            Some(slot) => slot.1 = verdict,
            None => self.entries.push((target, verdict)),
        }
    }
}

/// Check `dir` **without creating or writing anything**: exists / missing / not
/// writable.
///
/// The non-destructive half of validation, so merely opening the Settings screen
/// never makes a folder **or a probe temp file**. It reads the metadata and the
/// mode's write bits; the honest probe write lives in [`ensure`] and runs only
/// when the user commits a folder. A path that is a file is
/// [`Validation::NotWritable`].
pub fn check(dir: &Path) -> Validation {
    let metadata = match std::fs::metadata(dir) {
        Ok(metadata) => metadata,
        Err(_) => return Validation::Missing,
    };
    if !metadata.is_dir() {
        return Validation::NotWritable;
    }
    if dir_is_writable(&metadata) {
        Validation::Exists
    } else {
        Validation::NotWritable
    }
}

/// Whether a directory carries a write bit (no write is attempted).
#[cfg(unix)]
fn dir_is_writable(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o222 != 0
}

/// Whether a directory is writable, off unix (the app only ships on Linux).
#[cfg(not(unix))]
fn dir_is_writable(metadata: &std::fs::Metadata) -> bool {
    !metadata.permissions().readonly()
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

/// The verdict for an extra library root: a folder the scan can read, or not.
///
/// A root is a **read-only** location, so this never creates or writes
/// anything: a missing path is nothing to scan, a file is not a folder, and an
/// unreadable folder would silently find nothing — all three are refused. A
/// read-only folder is fine; discovery only reads it.
///
/// It is a separate enum from [`Validation`] (the install destinations) because
/// the question differs: a destination is asked "can I create/write it?", a root
/// "can I read it?". The two share one rule for [`RootCommit::persist`] /
/// [`Commit::persist`] — a change is written only when it is not an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RootCheck {
    /// Nothing was entered: a blank adds nothing.
    NotSet,
    /// The folder exists and can be scanned.
    Found,
    /// The path does not exist.
    Missing,
    /// The path is not a directory (a file).
    NotADirectory,
    /// The folder exists but cannot be read, so the scan would find nothing.
    NotReadable,
}

impl RootCheck {
    /// The message the section prints, with the folder named.
    ///
    /// [`RootCheck::NotSet`] is a silent no-op, so it names nothing.
    pub fn message(self, path: &Path) -> String {
        let named = path.display().to_string();
        match self {
            Self::NotSet => String::new(),
            Self::Found => t("settings.storage.roots_found").replace("{path}", &named),
            Self::Missing => t("settings.storage.roots_missing").replace("{path}", &named),
            Self::NotADirectory => t("settings.storage.roots_not_dir").replace("{path}", &named),
            Self::NotReadable => t("settings.storage.roots_not_readable").replace("{path}", &named),
        }
    }

    /// Whether this verdict is a failure worth flagging in red.
    pub fn is_error(self) -> bool {
        matches!(
            self,
            Self::Missing | Self::NotADirectory | Self::NotReadable
        )
    }
}

/// Classify a path from its directory-ness and readability.
///
/// Split out so the "not a folder" and "unreadable folder" answers are
/// testable without a real permission-denied directory (a test running as root
/// cannot create one).
fn classify_root(is_dir: bool, read: std::io::Result<()>) -> RootCheck {
    if !is_dir {
        return RootCheck::NotADirectory;
    }
    match read {
        Ok(()) => RootCheck::Found,
        Err(_) => RootCheck::NotReadable,
    }
}

/// Check an extra library root **without creating or writing anything**.
///
/// A folder that exists but cannot be listed is [`RootCheck::NotReadable`]: it
/// would be saved and then silently find nothing, so it is refused with its
/// path instead.
pub fn check_root(dir: &Path) -> RootCheck {
    let Ok(metadata) = std::fs::metadata(dir) else {
        return RootCheck::Missing;
    };
    let read = std::fs::read_dir(dir).map(|_| ());
    classify_root(metadata.is_dir(), read)
}

/// What adding a typed extra library root decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootCommit {
    /// Whether the list changed.
    pub changed: bool,
    /// The verdict for the attempted root.
    pub verdict: RootCheck,
}

impl RootCommit {
    /// Whether the caller should write `config.toml`: the list changed **and**
    /// the root is usable.
    ///
    /// The same rule as [`Commit::persist`], so an error is never written even
    /// if a caller forgot to clear `changed`.
    pub fn persist(self) -> bool {
        self.changed && !self.verdict.is_error()
    }
}

/// Add `text` as an extra library root, validating the folder first.
///
/// A blank (or only spaces) adds nothing — a silent no-op, not an error. A path
/// that is not a readable existing folder is **refused** with the reason and the
/// path; the list is left exactly as it was. A folder already registered is a
/// no-op ([`StorageConfig::add_library_root`]).
pub fn add_root(config: &mut StorageConfig, text: &str) -> RootCommit {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return RootCommit {
            changed: false,
            verdict: RootCheck::NotSet,
        };
    }
    let path = PathBuf::from(trimmed);
    match check_root(&path) {
        RootCheck::Found => RootCommit {
            changed: config.add_library_root(path),
            verdict: RootCheck::Found,
        },
        other => RootCommit {
            changed: false,
            verdict: other,
        },
    }
}

/// Remove the extra library root at `index`. `true` when one was removed.
pub fn remove_root(config: &mut StorageConfig, index: usize) -> bool {
    config.remove_library_root(index).is_some()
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
        let cells = cells(&StorageConfig::default());
        // Edit + Clear for the default and the three CLI stores, then AddRoot.
        assert_eq!(cells.len(), 9);
        for target in StorageTarget::ALL {
            assert!(cells.contains(&StorageAction::Edit(target)));
            assert!(cells.contains(&StorageAction::Clear(target)));
        }
        assert!(cells.contains(&StorageAction::AddRoot));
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
        assert_eq!(edit_target(StorageAction::AddRoot), None);
    }

    #[test]
    fn the_add_cell_keeps_a_stable_id_when_roots_change() {
        let empty = cells(&StorageConfig::default());
        let add = empty
            .iter()
            .position(|cell| *cell == StorageAction::AddRoot)
            .expect("the Add cell is drawn");
        assert_eq!(add, 8, "Add follows the eight destination cells");

        let mut config = StorageConfig::default();
        config.add_library_root(PathBuf::from("/mnt/games"));
        config.add_library_root(PathBuf::from("/mnt/other"));
        let cells = cells(&config);
        assert_eq!(cells.len(), 11);
        // The Add cell did not move; the roots follow it.
        assert_eq!(cells[add], StorageAction::AddRoot);
        assert_eq!(cells[add + 1], StorageAction::RemoveRoot(0));
        assert_eq!(cells[add + 2], StorageAction::RemoveRoot(1));
    }

    #[test]
    fn a_root_is_added_only_when_it_is_an_existing_folder() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = StorageConfig::default();

        // A missing path is refused with the reason and nothing is added.
        let missing = dir.path().join("nope");
        let outcome = add_root(&mut config, &missing.display().to_string());
        assert_eq!(outcome.verdict, RootCheck::Missing);
        assert!(!outcome.persist());
        assert!(config.library_roots().is_empty());
        assert!(outcome.verdict.message(&missing).contains("nope"));

        // A file is not a folder.
        let file = dir.path().join("a-file");
        std::fs::write(&file, b"x").unwrap();
        let outcome = add_root(&mut config, &file.display().to_string());
        assert_eq!(outcome.verdict, RootCheck::NotADirectory);
        assert!(config.library_roots().is_empty());

        // An existing folder is added, and adding it again changes nothing.
        let outcome = add_root(&mut config, &dir.path().display().to_string());
        assert_eq!(outcome.verdict, RootCheck::Found);
        assert!(outcome.persist());
        assert_eq!(config.library_roots(), [dir.path().to_path_buf()]);
        let again = add_root(&mut config, &dir.path().display().to_string());
        assert_eq!(again.verdict, RootCheck::Found);
        assert!(!again.persist(), "a duplicate root is not a change");
        assert_eq!(config.library_roots().len(), 1);
    }

    #[test]
    fn a_blank_root_is_a_silent_no_op() {
        let mut config = StorageConfig::default();

        for blank in ["", "   ", "\t"] {
            let outcome = add_root(&mut config, blank);
            assert_eq!(outcome.verdict, RootCheck::NotSet, "{blank:?}");
            assert!(!outcome.verdict.is_error(), "{blank:?} is not an error");
            assert!(!outcome.persist(), "{blank:?} writes nothing");
            assert_eq!(outcome.verdict.message(Path::new("")), "");
        }
        assert!(config.library_roots().is_empty());
    }

    #[test]
    fn an_unreadable_folder_is_refused_as_a_root() {
        // The classification seam: a folder that exists but cannot be listed
        // would silently find nothing, so it is an error, not `Found`. Written
        // as a pure check because a real permission-denied folder is readable
        // by a root test runner.
        assert_eq!(classify_root(true, Ok(())), RootCheck::Found);
        assert_eq!(
            classify_root(
                true,
                Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
            ),
            RootCheck::NotReadable
        );
        assert_eq!(classify_root(false, Ok(())), RootCheck::NotADirectory);
        assert_eq!(
            classify_root(
                false,
                Err(std::io::Error::from(std::io::ErrorKind::NotADirectory))
            ),
            RootCheck::NotADirectory,
            "a file is 'not a directory', not 'unreadable'"
        );

        let error = RootCheck::NotReadable;
        assert!(error.is_error());
        assert!(
            error
                .message(Path::new("/mnt/locked"))
                .contains("/mnt/locked")
        );
    }

    #[test]
    fn removing_a_root_drops_it_by_index() {
        let mut config = StorageConfig::default();
        config.add_library_root(PathBuf::from("/mnt/games"));
        config.add_library_root(PathBuf::from("/mnt/other"));

        assert!(remove_root(&mut config, 0));
        assert_eq!(config.library_roots(), [PathBuf::from("/mnt/other")]);
        assert!(!remove_root(&mut config, 9), "no such index");
    }

    #[test]
    fn an_unset_row_shows_the_resolved_default_destination() {
        let mut config = StorageConfig {
            games_dir: Some(PathBuf::from("/mnt/big/games")),
            ..StorageConfig::default()
        };
        // An unset store falls back to the default, named rather than "unset".
        assert_eq!(
            StorageTarget::Store(Store::Epic).display_value(&config),
            "/mnt/big/games"
        );
        assert_eq!(
            StorageTarget::Store(Store::Epic).resolved(&config),
            Some(PathBuf::from("/mnt/big/games"))
        );

        // A configured override still shows itself.
        commit(&mut config, StorageTarget::Store(Store::Epic), "/mnt/epic");
        assert_eq!(
            StorageTarget::Store(Store::Epic).display_value(&config),
            "/mnt/epic"
        );

        // The keyboard seeds from the override, empty when unset.
        assert_eq!(StorageTarget::Store(Store::Epic).seed(&config), "/mnt/epic");
        assert_eq!(StorageTarget::Default.seed(&StorageConfig::default()), "");
    }

    #[test]
    fn checking_a_missing_folder_reports_it_without_creating_it() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("games");

        assert_eq!(check(&target), Validation::Missing);
        assert!(!target.exists(), "check must not create the folder");
    }

    #[test]
    fn checking_an_existing_folder_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let before = std::fs::read_dir(dir.path()).unwrap().count();

        assert_eq!(check(dir.path()), Validation::Exists);

        let after = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(after, before, "check must not write a probe file");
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
    fn validations_report_the_checked_and_unset_targets() {
        let mut config = StorageConfig::default();
        let dir = tempfile::tempdir().unwrap();
        commit(
            &mut config,
            StorageTarget::Default,
            &dir.path().join("shared").display().to_string(),
        );

        let checks = Validations::checked(&config);
        // The child test module sees the private store: one entry, the one set.
        assert_eq!(
            checks.entries.len(),
            1,
            "only the configured target is checked"
        );
        assert_eq!(checks.entries[0].0, StorageTarget::Default);
        assert_eq!(checks.entries[0].1, Validation::Missing);

        // An unset target reads back as `NotSet`.
        assert_eq!(
            checks.get(StorageTarget::Store(Store::Epic)),
            Validation::NotSet
        );
        // Setting a verdict replaces the earlier one.
        let mut checks = checks;
        checks.set(StorageTarget::Default, Validation::Exists);
        assert_eq!(checks.get(StorageTarget::Default), Validation::Exists);
        assert_eq!(checks.entries.len(), 1, "set replaces, never duplicates");
    }

    #[test]
    fn a_usable_destination_is_stored_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("games");
        let mut config = StorageConfig::default();

        let outcome = commit_checked(
            &mut config,
            StorageTarget::Store(Store::Gog),
            &target.display().to_string(),
        );

        assert_eq!(outcome.verdict, Validation::Created);
        assert!(outcome.persist(), "a usable destination is written");
        assert_eq!(config.stores.get(Store::Gog), Some(target.as_path()));
    }

    #[test]
    fn an_invalid_destination_is_refused_and_not_stored() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, b"x").unwrap();

        // A good destination is in effect first.
        let mut config = StorageConfig::default();
        commit(&mut config, StorageTarget::Default, "/mnt/good/games");
        let before = config.clone();

        let outcome = commit_checked(
            &mut config,
            StorageTarget::Default,
            &blocker.display().to_string(),
        );

        assert_eq!(outcome.verdict, Validation::NotWritable);
        assert!(
            !outcome.persist(),
            "an unwritable destination must not be written"
        );
        assert_eq!(config, before, "the previous destination is left in effect");
    }

    #[test]
    fn clearing_a_destination_is_always_allowed() {
        let mut config = StorageConfig::default();
        commit(&mut config, StorageTarget::Store(Store::Epic), "/mnt/epic");

        let outcome = commit_checked(&mut config, StorageTarget::Store(Store::Epic), "   ");
        assert_eq!(outcome.verdict, Validation::NotSet);
        assert!(outcome.persist(), "a clear is a real change");
        assert_eq!(config.stores.get(Store::Epic), None);
    }
}
