//! Library presentation state — framework-free and unit-tested.
//!
//! Keeping this layer free of Dioxus types lets the renderer underneath the
//! grid change without dragging scan logic along, and gives the grid plain
//! data that can be tested headlessly.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pitagames_art::ArtRequest;
use pitagames_core::i18n::t;
use pitagames_core::launch::{steam_install, steam_run, steam_store};
use pitagames_core::storage::StorageConfig;
use pitagames_core::{Game, GameId, OwnedGame};
use pitagames_db::StoredMetadata;
use pitagames_metadata::CachePolicy;
use pitagames_stores::installer::{self, InstallPlan, InstallerError};
use pitagames_stores::status::UPDATE_TAG;
use pitagames_stores::{InstallPhase, scan_steam};
use time::OffsetDateTime;

/// One row of the launcher grid: the scanned game, Steam's install state and
/// whatever the store metadata cache knows about it.
#[derive(Debug, Clone, PartialEq)]
pub struct GameEntry {
    pub game: Game,
    /// `StateFlags` view of the manifest; `Installed` when Steam wrote none.
    pub phase: InstallPhase,
    /// Cached store metadata, including the negative "no data" answer.
    pub metadata: Option<StoredMetadata>,
    /// True for a row that came from the owned-games API rather than a manifest.
    /// The grid behaves the same; only the metadata budget and the subtitle care.
    pub owned: bool,
}

/// The install/update state of a row, as one value.
///
/// The single fact both the badge's *state* word ([`GameEntry::install_status`])
/// and a button's *action* verb ([`GameEntry::install_action`]) derive from, so
/// the two presentations for one game cannot disagree about the fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    /// Files are present and the store is not writing them.
    Installed,
    /// No files on disk.
    NotInstalled,
    /// Files are present but the store has a newer build queued.
    UpdateAvailable,
    /// A download/update/uninstall is in flight; carries the phase for its own
    /// word ("downloading", "updating", …).
    Busy(InstallPhase),
    /// The state could not be read.
    Unknown,
}

impl GameEntry {
    /// The store's own id (Steam appid for now).
    pub fn app_id(&self) -> &str {
        &self.game.id.store_id
    }

    /// The storefront this row belongs to.
    pub fn store(&self) -> pitagames_core::Store {
        self.game.id.store
    }

    /// Whether the row came from the Steam scan, which is the only store whose
    /// launch and config writes are wired so far.
    pub fn is_steam(&self) -> bool {
        self.game.id.store == pitagames_core::Store::Steam
    }

    /// Whether the store's own listing flags these files as needing an update
    /// or a verification ([`UPDATE_TAG`]).
    ///
    /// Steam keeps update state in the manifest (`StateFlags` → [`InstallPhase`]),
    /// not on the game, so a Steam row's answer is its phase; the CLI stores put
    /// the flag in a tag, because nothing else carries it. A store that exposes
    /// no update signal (Amazon, GOG) simply never sets the tag, so this is
    /// `false` and the row honestly offers no Update.
    pub fn update_available(&self) -> bool {
        if !self.game.installed {
            return false;
        }
        if self.is_steam() {
            self.phase == InstallPhase::UpdateAvailable
        } else {
            self.game.tags.iter().any(|tag| tag == UPDATE_TAG)
        }
    }

    /// Whether the Play button can actually start this game.
    ///
    /// Steam goes through its own client (`steam://rungameid/<appid>`). The
    /// other stores go through [`pitagames_platform::launch`] — the umu/Proton
    /// hand-off — which either needs the executable the store's listing named,
    /// or, for a store whose client starts a game by id (GOG's `gogdl`, Amazon's
    /// `nile`), composes the client's argv instead.
    pub fn play_is_wired(&self) -> bool {
        self.is_steam()
            || self.game.exe.is_some()
            || (self.game.installed && pitagames_stores::launch::launches_by_id(self.store()))
    }

    /// Whether the store's installer can fetch this row's files.
    ///
    /// Mirrors [`play_is_wired`]: Steam installs through its own client, the
    /// three CLI stores through [`pitagames_stores::installer`], and a
    /// `Local`/imported row has no installer at all — `installer::plan` rejects
    /// it — so offering Install would only produce an error. `can_install` says
    /// the files are missing; this says the store can fetch them.
    pub fn install_is_wired(&self) -> bool {
        self.is_steam() || pitagames_stores::installer::is_installable(self.store())
    }

    /// Whether an install action is available for this row.
    ///
    /// The files are missing (or an update is queued) *and* the store has an
    /// installer. The game page's primary action and the grid card's Install
    /// button both ask this, so neither offers a button that
    /// [`pitagames_stores::installer::plan`] would reject for a store with no
    /// installer.
    pub fn offers_install(&self) -> bool {
        self.can_install() && self.install_is_wired()
    }

    /// The passive label a grid card shows in its action slot when it has no
    /// button.
    ///
    /// A plain install keeps the plain "installed" word; a row with no action
    /// names its status instead — a `Local`/imported game with no installer shows
    /// "not installed" rather than a button that could only error.
    pub fn card_label(&self) -> &'static str {
        self.status_label().unwrap_or(t("install.installed_lower"))
    }

    /// Why Play is unavailable, as the detail page's sentence.
    ///
    /// `None` means the row is wired; the button can still be disabled for a
    /// transient reason (Steam busy, files missing) and says so itself.
    pub fn play_blocked(&self) -> Option<&'static str> {
        if !self.game.installed {
            return Some(t("library.play_blocked_not_installed"));
        }
        if self.play_is_wired() {
            return None;
        }
        Some(t("library.play_blocked_no_executable"))
    }

    /// The store description and art URLs, when the cache has them.
    pub fn store_metadata(&self) -> Option<&pitagames_core::GameMetadata> {
        self.metadata.as_ref()?.metadata.as_ref()
    }

    /// When the cached store answer was received.
    pub fn metadata_fetched_at(&self) -> Option<OffsetDateTime> {
        self.metadata.as_ref().map(|row| row.fetched_at)
    }

    pub fn title(&self) -> &str {
        &self.game.title
    }

    pub fn size_bytes(&self) -> Option<u64> {
        self.game.size_bytes
    }

    pub fn playtime(&self) -> Duration {
        self.game.playtime
    }

    /// Files are present and Steam is not writing them.
    pub fn can_play(&self) -> bool {
        self.game.installed && !self.phase.is_busy()
    }

    /// The install action applies to both "not installed" and "update waiting".
    ///
    /// Steam installs through its client; the CLI stores install through
    /// [`pitagames_stores::installer`], which is why the grid branches on the
    /// store before offering the button. A CLI row offers *Update* only when the
    /// store flags it ([`update_available`](Self::update_available)) — an
    /// installed row with no flag has nothing to fetch.
    pub fn can_install(&self) -> bool {
        if !self.is_steam() {
            return !self.game.installed || self.update_available();
        }
        matches!(
            self.phase,
            InstallPhase::NotInstalled | InstallPhase::UpdateAvailable
        )
    }

    /// Status shown next to the title; `None` for a plain installed game.
    pub fn status_label(&self) -> Option<&'static str> {
        if self.game.installed && self.update_available() {
            return Some(InstallPhase::UpdateAvailable.as_str());
        }
        match self.phase {
            InstallPhase::Installed => None,
            InstallPhase::Unknown => Some(t("install.state_unknown")),
            other => Some(other.as_str()),
        }
    }

    /// The install/update fact, as one value.
    ///
    /// The one source [`install_status`](Self::install_status) and
    /// [`install_action`](Self::install_action) both map from, so a badge and a
    /// button for one game cannot disagree. A CLI row the store flagged
    /// ([`update_available`](Self::update_available)) reads as an update even
    /// though its manifest phase is a plain `Installed`.
    pub fn install_state(&self) -> InstallState {
        if self.update_available() {
            return InstallState::UpdateAvailable;
        }
        match self.phase {
            InstallPhase::Installed => InstallState::Installed,
            InstallPhase::NotInstalled => InstallState::NotInstalled,
            InstallPhase::UpdateAvailable => InstallState::UpdateAvailable,
            InstallPhase::Unknown => InstallState::Unknown,
            busy => InstallState::Busy(busy),
        }
    }

    /// The install/update *state* word a console tile and the game page's badge
    /// always show.
    ///
    /// The desktop card leaves a plain installed game's status blank; a 10-foot
    /// tile states it instead, so the couch user can read what pressing Play
    /// will do before pressing it. The busy phases keep Steam's own word
    /// ("downloading", "updating", …).
    pub fn install_status(&self) -> &'static str {
        match self.install_state() {
            InstallState::Installed => t("install.installed"),
            InstallState::NotInstalled => t("install.not_installed"),
            InstallState::UpdateAvailable => t("install.update"),
            InstallState::Busy(phase) => phase.as_str(),
            InstallState::Unknown => InstallPhase::Unknown.as_str(),
        }
    }

    /// The install/update *action* verb a button or CTA shows.
    ///
    /// The button's twin of [`install_status`](Self::install_status): the same
    /// [`install_state`](Self::install_state), the verb instead of the noun — a
    /// missing game is "Install", an available update is "Update". A state with
    /// no install action (already installed, or busy) still maps to "Install";
    /// the callers gate on `can_install`/`install_is_wired` before showing a
    /// button at all.
    pub fn install_action(&self) -> &'static str {
        match self.install_state() {
            InstallState::UpdateAvailable => t("install.update"),
            _ => t("action.install"),
        }
    }

    /// Grid meta line: store, id, size, playtime when known.
    pub fn meta_line(&self) -> String {
        let mut parts = vec![self.game.id.store.as_str().to_string()];
        if self.is_steam() {
            parts.push(t("library.meta_appid").replace("{id}", self.app_id()));
        } else {
            parts.push(self.app_id().to_string());
        }

        if let Some(bytes) = self.size_bytes() {
            parts.push(crate::format::human_bytes(bytes));
        }
        if !self.game.playtime.is_zero() {
            parts.push(
                t("library.meta_played")
                    .replace("{time}", &crate::format::playtime(self.playtime())),
            );
        }

        parts.join(t("library.meta_separator"))
    }
}

/// The owned-games side of the library: whether a key is being used, what the
/// last refresh said and what is in flight.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OwnedSummary {
    /// `game_count` from the last API answer; `None` until one arrives.
    pub total: Option<usize>,
    /// When the owned list was last refreshed successfully.
    pub fetched_at: Option<OffsetDateTime>,
    /// True while a refresh is running.
    pub pending: bool,
    /// Non-fatal refresh problems (wrong key, private profile, offline).
    pub warnings: Vec<String>,
}

impl OwnedSummary {
    pub fn fetch_age(&self, now: OffsetDateTime) -> Option<time::Duration> {
        self.fetched_at.map(|fetched_at| now - fetched_at)
    }
}

/// How many owned-but-not-installed games may get a store metadata request in
/// one run.
///
/// The `appdetails` budget (200 requests / 5 minutes) makes refreshing a
/// 1,000-game account in one go impolite. New owned rows are fetched first and
/// then drop out of the candidate list until their answer goes stale, so a
/// large library drains over a few launches instead of hammering Steam. Every
/// installed game is always refreshed; only the owned tail is capped.
pub const OWNED_METADATA_PER_RUN: usize = 100;

/// The install queue entry for a game: a fresh install, or an update of the
/// files already on disk.
///
/// One function so the grid card, the home hero, the game page and the console
/// Updates-filtered grid all queue the same thing. A Steam row is the caller's
/// to hand to Steam (`library::spawn_install`); this is the CLI-store side, and
/// for those stores an **installed** row is an update — `installer::update_plan`
/// installs the existing id and then runs the backend's own verify against the
/// directory the game already occupies, so the Updates chip and the store-status
/// list drive the same queue as a fresh install.
pub fn install_plan(game: &Game) -> Result<InstallPlan, InstallerError> {
    if game.installed {
        installer::update_plan(game)
    } else {
        installer::plan(&game.id, &game.title)
    }
}

/// The library as loaded, plus warnings from the scan.
#[derive(Debug, Clone, Default)]
pub struct Library {
    pub games: Vec<GameEntry>,
    pub warnings: Vec<String>,
    /// Non-fatal problems from the store metadata refresh.
    pub metadata_warnings: Vec<String>,
    /// True while a background metadata fetch is running.
    pub metadata_pending: bool,
    /// The first Steam root that yielded a library, for the header.
    pub steam_root: Option<PathBuf>,
    /// Every library folder scanned; install trackers poll these.
    pub libraries: Vec<PathBuf>,
    /// The Steam account's owned games, when a key is configured.
    pub owned: OwnedSummary,
}

impl Library {
    /// Scan every Steam root this machine exposes, then the local and imported
    /// games the read-only importer knows — its own locations plus any extra
    /// library roots the `[storage]` setting registers — and merge the results.
    pub fn load() -> Self {
        let (config, config_warnings) = pitagames_core::ui::AppConfig::load_default();
        let mut library = Self::load_with(&config.storage);
        library.warnings.extend(config_warnings);
        library
    }

    /// The scan under an explicit [`StorageConfig`].
    ///
    /// The pure half of [`load`](Self::load): the GUI passes the loaded config,
    /// a test can pass the config it built. The importer is the one discovery
    /// path for local/imported games, so an extra library root is scanned
    /// exactly like the launcher's own locations (`Importer::configured`).
    pub fn load_with(storage: &StorageConfig) -> Self {
        let roots: Vec<PathBuf> = pitagames_core::paths::steam_roots()
            .into_iter()
            .filter(|root| root.join("steamapps").is_dir())
            .collect();

        let mut merged = Self::default();
        for root in roots {
            merged.absorb(Self::scan_root(&root));
        }

        // The read-only importer: the launcher's own Heroic/Lutris/Bottles
        // locations and every configured extra library root. A game the Steam
        // scan already knows wins ([`absorb_imported`]).
        let report = pitagames_stores::import::Importer::configured(storage).scan();
        merged.absorb_imported(report.games);
        merged.warnings.extend(report.warnings);

        if merged.steam_root.is_none() {
            merged
                .warnings
                .push(t("library.no_steam_library").to_string());
        }

        merged.sort();

        merged
    }

    /// Scan one Steam root, in presentation order.
    pub fn scan_root(steam_root: &Path) -> Self {
        let report = scan_steam(steam_root, false);
        let games =
            report
                .games
                .into_iter()
                .map(|game| {
                    // A manifest Steam never wrote flags into is an installed app.
                    let phase = report.phases.get(&game.id.store_id).copied().unwrap_or(
                        if game.installed {
                            InstallPhase::Installed
                        } else {
                            InstallPhase::NotInstalled
                        },
                    );
                    GameEntry {
                        game,
                        phase,
                        metadata: None,
                        owned: false,
                    }
                })
                .collect();

        Self {
            games,
            warnings: report.warnings,
            metadata_warnings: Vec::new(),
            metadata_pending: false,
            steam_root: Some(steam_root.to_path_buf()),
            libraries: report.libraries,
            owned: OwnedSummary::default(),
        }
    }

    /// Merge another root's scan in, without duplicating appids.
    fn absorb(&mut self, other: Self) {
        self.warnings.extend(other.warnings);
        self.metadata_warnings.extend(other.metadata_warnings);
        if self.steam_root.is_none() {
            self.steam_root = other.steam_root;
        }
        for library in other.libraries {
            if !self.libraries.contains(&library) {
                self.libraries.push(library);
            }
        }

        for entry in other.games {
            match self
                .games
                .iter_mut()
                .find(|known| known.app_id() == entry.app_id())
            {
                // The same appid can be listed by two roots that share a library
                // folder; keep the copy whose files are actually present.
                Some(known) if !known.game.installed && entry.game.installed => *known = entry,
                Some(_) => {}
                None => self.games.push(entry),
            }
        }
    }

    /// Games Steam is currently installing or updating: the downloads view
    /// starts following these as soon as the scan lands.
    pub fn in_flight(&self) -> Vec<&GameEntry> {
        self.games
            .iter()
            .filter(|entry| entry.phase.is_busy())
            .collect()
    }

    /// The scanned games as plain core values, for persistence.
    pub fn snapshot_games(&self) -> Vec<Game> {
        self.games.iter().map(|entry| entry.game.clone()).collect()
    }

    /// Copy stored playtime onto the scanned games, matched by store and id.
    ///
    /// Rows the scan did not produce are ignored: the library is the source of
    /// truth for what is installed, the database only remembers user data.
    pub fn apply_stored(&mut self, stored: &[Game]) {
        for entry in &mut self.games {
            let Some(row) = stored.iter().find(|row| row.id == entry.game.id) else {
                continue;
            };
            entry.game.playtime = row.playtime;
            entry.game.last_played = row.last_played;
        }
    }

    /// Fold the cached rows of the non-Steam stores into the grid.
    ///
    /// These rows are not scanned: they are what the last library sync wrote
    /// (`stores::sync` + `pitagames_db::GameRepository::replace_store_games`),
    /// so a store that could not be listed keeps whatever the cache holds. A row
    /// replaces a same-id entry in place (an install started in this session
    /// already flipped it) and keeps its stored playtime; a new one becomes an
    /// `Installed`/`NotInstalled` card depending on what the store reported.
    ///
    /// Steam rows in `rows` are ignored: the scan is their source of truth.
    pub fn apply_store_rows(&mut self, rows: &[Game]) {
        for row in rows
            .iter()
            .filter(|row| row.id.store != pitagames_core::Store::Steam)
        {
            let phase = if row.installed {
                InstallPhase::Installed
            } else {
                InstallPhase::NotInstalled
            };
            match self.games.iter_mut().find(|entry| entry.game.id == row.id) {
                Some(entry) => {
                    entry.game = row.clone();
                    entry.phase = phase;
                }
                None => self.games.push(GameEntry {
                    game: row.clone(),
                    phase,
                    metadata: None,
                    owned: false,
                }),
            }
        }

        self.sort();
    }

    /// Fold the local and imported games the read-only importer found into the
    /// grid.
    ///
    /// The one rule is [`pitagames_stores::import::merge`]: a game the scan
    /// already knows (a real install, Steam's playtime, the update flags) wins,
    /// so an imported record never overrides it. A new row becomes an
    /// `Installed`/`NotInstalled` entry — imported rows are read-only and have
    /// no installer, exactly like a `Local` row.
    pub fn absorb_imported(&mut self, imported: Vec<Game>) {
        let mut games = self.snapshot_games();
        let before = games.len();
        pitagames_stores::import::merge(&mut games, imported);
        for game in games.split_off(before) {
            let phase = if game.installed {
                InstallPhase::Installed
            } else {
                InstallPhase::NotInstalled
            };
            self.games.push(GameEntry {
                game,
                phase,
                metadata: None,
                owned: false,
            });
        }
        self.sort();
    }

    /// Mark a store install as finished, in memory.
    ///
    /// The worker already wrote the row to SQLite; this is the grid catching up
    /// without a rescan. An update clears the store's [`UPDATE_TAG`]: the files
    /// were just rewritten **and verified**, so the listing's old flag is stale
    /// and the card must flip off "Update" (the next sync re-adds it only if the
    /// store still flags them). Returns whether the row was found.
    pub fn apply_install(&mut self, id: &GameId, target: &Path) -> bool {
        let Some(entry) = self.games.iter_mut().find(|entry| &entry.game.id == id) else {
            return false;
        };
        entry.game.installed = true;
        entry.game.install_dir = Some(target.to_path_buf());
        entry.game.tags.retain(|tag| tag != UPDATE_TAG);
        entry.phase = InstallPhase::Installed;
        true
    }

    /// The row for `id` as the grid currently holds it.
    ///
    /// The detail page's action drain reads this fresh on every action instead
    /// of capturing the row when it started: an install or a relocate updates
    /// the row in place, and a `Confirm` must act on what the page now shows.
    pub fn entry(&self, id: &GameId) -> Option<&GameEntry> {
        self.games.iter().find(|entry| &entry.game.id == id)
    }

    /// Point one game at the folder it now lives in, in memory.
    ///
    /// The caller has already run the pure model
    /// ([`pitagames_core::relocate::relocate`]), which refuses a path that is
    /// not an existing folder; this only swaps the row so the grid and the open
    /// detail page re-render without a scan. Nothing is queued and no store
    /// re-sync runs: a moved folder is not a new download. Returns whether the
    /// row was found.
    pub fn apply_relocate(&mut self, game: Game) -> bool {
        let Some(entry) = self.games.iter_mut().find(|entry| entry.game.id == game.id) else {
            return false;
        };
        entry.game = game;
        true
    }

    /// Persist a relocate, then swap the row — in that order.
    ///
    /// The order is the whole point: the in-memory row is what the grid and the
    /// open detail page show, and SQLite is the source of truth across restarts.
    /// A write that failed (or an absent database) must leave the in-memory row
    /// exactly as it was, so the two never diverge. `write` is the already-run
    /// persistence result, so this stays synchronous and testable.
    pub fn commit_relocate<E>(&mut self, game: Game, write: Result<(), E>) -> Result<(), E> {
        write?;
        self.apply_relocate(game);
        Ok(())
    }

    /// Copy cached store metadata onto the rows, matched by store and id.
    ///
    /// Negative cache entries are copied too: they carry the fetch timestamp
    /// that keeps a delisted app from being retried on every launch.
    pub fn apply_metadata(&mut self, rows: &[StoredMetadata]) {
        for entry in &mut self.games {
            if let Some(row) = rows.iter().find(|row| row.game == entry.game.id) {
                entry.metadata = Some(row.clone());
            }
        }
    }

    /// Fold the account's owned library into the grid.
    ///
    /// Installed rows win: the scan knows the install state, the path and
    /// Steam's own playtime from `localconfig.vdf`, which is more precise than
    /// the API's whole minutes. An owned game that is not installed becomes a
    /// `NotInstalled` row, so its card offers Install. `total` is the
    /// `game_count` the API reported (it can exceed the rows Steam returned).
    ///
    /// The method is idempotent: startup merges the cached list, a refresh
    /// merges the new answer over the same rows.
    pub fn apply_owned(&mut self, games: &[OwnedGame], total: usize, fetched_at: OffsetDateTime) {
        for owned in games {
            match self
                .games
                .iter_mut()
                .find(|entry| entry.game.id == owned.id)
            {
                Some(entry) => {
                    entry.owned = true;
                    if entry.game.playtime.is_zero() {
                        entry.game.playtime = owned.playtime;
                    }
                    if entry.game.last_played.is_none() {
                        entry.game.last_played = owned.last_played;
                    }
                }
                None => {
                    let mut game = Game::new(owned.id.clone(), owned.title.clone());
                    game.playtime = owned.playtime;
                    game.last_played = owned.last_played;
                    self.games.push(GameEntry {
                        game,
                        phase: InstallPhase::NotInstalled,
                        metadata: None,
                        owned: true,
                    });
                }
            }
        }

        self.owned.total = Some(total);
        self.owned.fetched_at = Some(fetched_at);
        self.sort();
    }

    /// Record a refresh failure without dropping the cached rows.
    pub fn owned_failed(&mut self, message: String) {
        self.owned.warnings.push(message);
        self.owned.pending = false;
    }

    /// Drop every owned-only row, keeping the scanned library.
    ///
    /// Called when the API key is forgotten: the cache is cleared in SQLite in
    /// the same gesture, so the next launch does not resurrect the rows.
    pub fn drop_owned(&mut self) {
        self.games
            .retain(|entry| entry.game.installed || !entry.owned);
        self.owned = OwnedSummary::default();
        self.sort();
    }

    fn sort(&mut self) {
        self.games.sort_by(|left, right| {
            left.title()
                .to_lowercase()
                .cmp(&right.title().to_lowercase())
                .then_with(|| left.app_id().cmp(right.app_id()))
        });
    }

    /// Appids whose cached answer is missing or older than `policy`.
    ///
    /// Installed games come first and are never capped; owned-but-not-installed
    /// games follow, up to `owned_cap` per run (see [`OWNED_METADATA_PER_RUN`]).
    /// Returned in library order, deduplicated; non-numeric ids are skipped
    /// (Steam appids always parse, other stores will get their own path).
    pub fn metadata_candidates(
        &self,
        policy: CachePolicy,
        now: OffsetDateTime,
        owned_cap: usize,
    ) -> Vec<u32> {
        let is_fresh = |entry: &GameEntry| {
            entry
                .metadata
                .as_ref()
                .is_some_and(|row| policy.is_fresh(row.fetched_at, row.metadata.is_some(), now))
        };

        let mut ids = Vec::new();
        let mut owned_queued = 0usize;

        for entry in self.games.iter().filter(|entry| entry.game.installed) {
            if is_fresh(entry) {
                continue;
            }
            let Ok(app_id) = entry.game.id.store_id.parse::<u32>() else {
                continue;
            };
            if !ids.contains(&app_id) {
                ids.push(app_id);
            }
        }

        for entry in self.games.iter().filter(|entry| !entry.game.installed) {
            if owned_queued >= owned_cap {
                break;
            }
            if is_fresh(entry) {
                continue;
            }
            let Ok(app_id) = entry.game.id.store_id.parse::<u32>() else {
                continue;
            };
            if !ids.contains(&app_id) {
                ids.push(app_id);
                owned_queued += 1;
            }
        }

        ids
    }

    /// Every art image the library wants, deduplicated.
    ///
    /// Games without metadata (or with a negative cache row) contribute
    /// nothing; the art warmer skips images that are already on disk.
    pub fn art_requests(&self) -> Vec<ArtRequest> {
        let mut requests: Vec<ArtRequest> = Vec::new();
        for entry in &self.games {
            let Some(metadata) = entry.store_metadata() else {
                continue;
            };
            for request in crate::art::requests_for(metadata) {
                if !requests.contains(&request) {
                    requests.push(request);
                }
            }
        }
        requests
    }
}

/// Ask the running Steam client to start a game.
///
/// Steam then runs the game through its own launch pipeline — including the
/// `pitagames-shim <appid> %command%` options when the user has configured
/// them. Errors are caller-visible: the UI decides how to surface them.
pub fn spawn_steam(app_id: &str) -> std::io::Result<()> {
    spawn(&steam_run(app_id))
}

/// Ask Steam to install or update an app; the caller then follows the manifest.
pub fn spawn_install(app_id: &str) -> std::io::Result<()> {
    spawn(&steam_install(app_id))
}

/// Ask Steam to open an app's store page.
///
/// The console overlay's "Store page" action hands off to Steam the same way a
/// launch does; the launcher never renders the store itself.
pub fn spawn_store_page(app_id: &str) -> std::io::Result<()> {
    spawn(&steam_store(app_id))
}

fn spawn(spec: &pitagames_core::LaunchSpec) -> std::io::Result<()> {
    let child = std::process::Command::new(&spec.program)
        .args(&spec.args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    let _ = child.id(); // `steam` hands off to its daemon; we only needed the ask.
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pitagames_core::{GameId, Store};

    fn entry(app_id: &str, title: &str, phase: InstallPhase, installed: bool) -> GameEntry {
        let mut game = Game::new(GameId::new(Store::Steam, app_id), title);
        game.installed = installed;
        GameEntry {
            game,
            phase,
            metadata: None,
            owned: false,
        }
    }

    fn library() -> Library {
        let mut dota = entry("570", "Dota 2", InstallPhase::Installed, true);
        dota.game.size_bytes = Some(48_318_382_080);
        let mut portal = entry("620", "portal", InstallPhase::Installed, true);
        portal.game.playtime = Duration::from_secs(90 * 60);

        Library {
            games: vec![
                dota,
                portal,
                entry("999", "Uninstalled Demo", InstallPhase::NotInstalled, false),
            ],
            warnings: Vec::new(),
            metadata_warnings: Vec::new(),
            metadata_pending: false,
            steam_root: None,
            libraries: Vec::new(),
            owned: OwnedSummary::default(),
        }
    }

    #[test]
    fn play_and_install_eligibility_follows_the_phase() {
        assert!(entry("620", "Portal 2", InstallPhase::Installed, true).can_play());
        assert!(
            entry("620", "Portal 2", InstallPhase::UpdateAvailable, true).can_play(),
            "an update waiting does not block play"
        );
        assert!(!entry("620", "Portal 2", InstallPhase::Downloading, true).can_play());
        assert!(!entry("620", "Portal 2", InstallPhase::NotInstalled, false).can_play());

        assert!(entry("620", "Portal 2", InstallPhase::UpdateAvailable, true).can_install());
        assert!(entry("620", "Portal 2", InstallPhase::NotInstalled, false).can_install());
        assert!(!entry("620", "Portal 2", InstallPhase::Installed, true).can_install());
        assert!(!entry("620", "Portal 2", InstallPhase::Downloading, true).can_install());
    }

    #[test]
    fn status_labels_skip_a_plain_install() {
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::Installed, true).status_label(),
            None
        );
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::UpdateAvailable, true).status_label(),
            Some("update available")
        );
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::Downloading, true).status_label(),
            Some("downloading")
        );
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::Unknown, true).status_label(),
            Some("state unknown")
        );
    }

    #[test]
    fn the_tile_install_status_always_names_a_state() {
        // A console tile shows this word for every row, including a plain
        // install, so the couch user reads the state without a blank slot.
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::Installed, true).install_status(),
            "Installed"
        );
        assert_eq!(
            entry("999", "Demo", InstallPhase::NotInstalled, false).install_status(),
            "Not installed"
        );
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::UpdateAvailable, true).install_status(),
            "Update"
        );
        assert_eq!(
            entry("620", "Portal 2", InstallPhase::Downloading, true).install_status(),
            "downloading"
        );
    }

    #[test]
    fn the_install_state_maps_to_a_state_word_and_an_action_verb() {
        // One fact, two presentations: the badge reads the state word, a button
        // the action verb. Both map from `install_state`, so they cannot
        // disagree about the fact.
        let cases = [
            (
                InstallPhase::Installed,
                InstallState::Installed,
                "Installed",
                "Install",
            ),
            (
                InstallPhase::NotInstalled,
                InstallState::NotInstalled,
                "Not installed",
                "Install",
            ),
            (
                InstallPhase::UpdateAvailable,
                InstallState::UpdateAvailable,
                "Update",
                "Update",
            ),
            (
                InstallPhase::Downloading,
                InstallState::Busy(InstallPhase::Downloading),
                "downloading",
                "Install",
            ),
            (
                InstallPhase::Updating,
                InstallState::Busy(InstallPhase::Updating),
                "updating",
                "Install",
            ),
            (
                InstallPhase::Unknown,
                InstallState::Unknown,
                "unknown",
                "Install",
            ),
        ];
        for (phase, state, status, action) in cases {
            let entry = entry("620", "Game", phase, phase.is_installed());
            assert_eq!(entry.install_state(), state, "{phase:?} state");
            assert_eq!(entry.install_status(), status, "{phase:?} status");
            assert_eq!(entry.install_action(), action, "{phase:?} action");
        }
    }

    #[test]
    fn in_flight_lists_only_busy_phases() {
        let mut library = library();
        library
            .games
            .push(entry("400", "Half-Life", InstallPhase::Downloading, true));
        library.games[1].phase = InstallPhase::UpdateAvailable;

        let in_flight: Vec<&str> = library
            .in_flight()
            .iter()
            .map(|entry| entry.app_id())
            .collect();
        assert_eq!(in_flight, vec!["400"]);
    }

    #[test]
    fn meta_line_shows_size_and_playtime_only_when_known() {
        let library = library();
        assert_eq!(library.games[0].meta_line(), "steam · appid 570 · 45.0 GiB");
        assert_eq!(
            library.games[1].meta_line(),
            "steam · appid 620 · played 1.5 h"
        );
        assert_eq!(library.games[2].meta_line(), "steam · appid 999");
    }

    #[test]
    fn absorb_keeps_one_row_per_appid_and_prefers_installed() {
        let mut base = Library::default();
        base.absorb(Library {
            games: vec![entry("620", "Portal 2", InstallPhase::NotInstalled, false)],
            warnings: vec!["w1".into()],
            metadata_warnings: vec!["m1".into()],
            metadata_pending: false,
            steam_root: Some(PathBuf::from("/steam")),
            libraries: vec![PathBuf::from("/steam")],
            owned: OwnedSummary::default(),
        });
        base.absorb(Library {
            games: vec![
                entry("620", "Portal 2", InstallPhase::Installed, true),
                entry("570", "Dota 2", InstallPhase::Installed, true),
            ],
            warnings: vec!["w2".into()],
            metadata_warnings: vec!["m2".into()],
            metadata_pending: true,
            steam_root: Some(PathBuf::from("/steam2")),
            libraries: vec![PathBuf::from("/steam"), PathBuf::from("/other")],
            owned: OwnedSummary::default(),
        });

        assert_eq!(base.games.len(), 2);
        assert!(base.games[0].game.installed, "installed copy wins");
        assert_eq!(base.warnings, ["w1", "w2"]);
        assert_eq!(base.metadata_warnings, ["m1", "m2"]);
        assert_eq!(base.steam_root.as_deref(), Some(Path::new("/steam")));
        assert_eq!(
            base.libraries,
            [PathBuf::from("/steam"), PathBuf::from("/other")]
        );
    }

    #[test]
    fn stored_playtime_lands_on_the_scanned_rows() {
        let mut library = library();
        let mut stored_row = Game::new(GameId::new(Store::Steam, "570"), "Dota 2");
        stored_row.playtime = Duration::from_secs(12 * 3600);
        stored_row.last_played = Some(time::OffsetDateTime::UNIX_EPOCH);

        library.apply_stored(&[stored_row]);

        assert_eq!(library.games[0].playtime(), Duration::from_secs(12 * 3600));
        assert!(library.games[0].game.last_played.is_some());
        assert_eq!(
            library.games[1].playtime(),
            Duration::from_secs(90 * 60),
            "rows the database does not know keep the scan value"
        );
    }

    fn stored_metadata(app_id: &str, fetched_at: OffsetDateTime, found: bool) -> StoredMetadata {
        let game = GameId::new(Store::Steam, app_id);
        let metadata = found.then(|| {
            let mut metadata =
                pitagames_core::GameMetadata::new(game.clone(), format!("Game {app_id}"));
            metadata.genres = vec!["Action".into()];
            metadata
        });
        StoredMetadata {
            game,
            metadata,
            fetched_at,
        }
    }

    #[test]
    fn cached_metadata_lands_on_the_scanned_rows() {
        let mut library = library();
        let fetched_at = OffsetDateTime::from_unix_timestamp(1_000_000).unwrap();

        library.apply_metadata(&[
            stored_metadata("620", fetched_at, true),
            stored_metadata("570", fetched_at, false),
        ]);

        let portal = &library.games[1];
        assert_eq!(
            portal
                .store_metadata()
                .map(|metadata| metadata.genres.clone()),
            Some(vec!["Action".to_string()])
        );
        assert_eq!(portal.metadata_fetched_at(), Some(fetched_at));

        assert!(
            library.games[0].store_metadata().is_none(),
            "a negative cache entry shows nothing"
        );
        assert!(library.games[0].metadata.is_some());
        assert!(
            library.games[2].metadata.is_none(),
            "unknown ids are left alone"
        );
    }

    #[test]
    fn every_game_without_cached_metadata_is_a_candidate() {
        let library = library();
        assert_eq!(
            library.metadata_candidates(
                CachePolicy::DEFAULT,
                OffsetDateTime::UNIX_EPOCH,
                usize::MAX
            ),
            vec![570, 620, 999]
        );
    }

    #[test]
    fn metadata_candidates_skip_fresh_rows_and_retry_stale_ones() {
        let mut library = library();
        let now = OffsetDateTime::from_unix_timestamp(1_000_000).unwrap();

        library.games[0].metadata = Some(stored_metadata("570", now, true));
        library.games[1].metadata =
            Some(stored_metadata("620", now - time::Duration::days(8), true));
        library.games[2].metadata = Some(stored_metadata(
            "999",
            now - time::Duration::hours(2),
            false,
        ));

        assert_eq!(
            library.metadata_candidates(CachePolicy::DEFAULT, now, usize::MAX),
            vec![620],
            "fresh positive and fresh negative rows are reused"
        );

        library.games[2].metadata = Some(stored_metadata(
            "999",
            now - time::Duration::hours(25),
            false,
        ));
        assert_eq!(
            library.metadata_candidates(CachePolicy::DEFAULT, now, usize::MAX),
            vec![620, 999],
            "an expired negative answer is retried"
        );
    }

    #[test]
    fn art_requests_cover_capsule_and_hero_and_skip_games_without_metadata() {
        let mut library = library();
        let mut metadata =
            pitagames_core::GameMetadata::new(GameId::new(Store::Steam, "620"), "Portal 2");
        metadata.capsule_image = Some("https://cdn/capsule.jpg".into());
        metadata.header_image = Some("https://cdn/header.jpg".into());
        library.games[1].metadata = Some(StoredMetadata {
            game: metadata.game.clone(),
            metadata: Some(metadata),
            fetched_at: OffsetDateTime::UNIX_EPOCH,
        });

        let requests = library.art_requests();
        assert_eq!(requests.len(), 2);
        assert_eq!(
            requests[0],
            ArtRequest::new("https://cdn/capsule.jpg", pitagames_art::ArtSize::Grid)
        );
        assert_eq!(
            requests[1],
            ArtRequest::new("https://cdn/header.jpg", pitagames_art::ArtSize::Hero)
        );

        // The other games have no cached metadata: no requests, no placeholders
        // pretending an image is coming.
        assert!(
            requests.iter().all(|request| request.url.contains("cdn")),
            "only the game with metadata contributes art"
        );
    }

    fn owned(app_id: &str, title: &str, minutes: u64) -> OwnedGame {
        let mut game = OwnedGame::new(GameId::new(Store::Steam, app_id), title);
        game.playtime = Duration::from_secs(minutes * 60);
        game
    }

    #[test]
    fn owned_games_join_the_grid_without_overwriting_installed_rows() {
        let mut library = library();
        let portal_playtime = library.games[1].playtime();
        let fetched_at = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();

        library.apply_owned(
            &[
                owned("620", "Portal 2", 999),
                owned("440", "Team Fortress 2", 120),
                owned("400", "Half-Life", 0),
            ],
            3,
            fetched_at,
        );

        let portal = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "620")
            .unwrap();
        assert!(portal.owned);
        assert!(portal.game.installed, "the scan row stays installed");
        assert_eq!(
            portal.playtime(),
            portal_playtime,
            "Steam's localconfig playtime beats the API's whole minutes"
        );

        let tf2 = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "440")
            .unwrap();
        assert!(tf2.owned);
        assert!(!tf2.game.installed);
        assert_eq!(tf2.phase, InstallPhase::NotInstalled);
        assert!(tf2.can_install(), "an owned game offers Install");
        assert_eq!(tf2.playtime(), Duration::from_secs(120 * 60));
        assert_eq!(tf2.game.last_played, None);

        assert_eq!(
            library
                .games
                .iter()
                .map(|entry| entry.title())
                .collect::<Vec<_>>(),
            [
                "Dota 2",
                "Half-Life",
                "portal",
                "Team Fortress 2",
                "Uninstalled Demo"
            ],
            "the merged grid is sorted by title"
        );
        assert_eq!(library.owned.total, Some(3));
        assert_eq!(library.owned.fetched_at, Some(fetched_at));
    }

    #[test]
    fn merging_the_same_owned_list_twice_changes_nothing() {
        let mut library = library();
        let fetched_at = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let owned = [owned("440", "Team Fortress 2", 120)];

        library.apply_owned(&owned, 1, fetched_at);
        let once = library.games.clone();
        library.apply_owned(&owned, 1, fetched_at);
        assert_eq!(library.games, once);
    }

    #[test]
    fn only_the_owned_tail_is_capped_for_metadata() {
        let mut library = Library::default();
        library
            .games
            .push(entry("10", "Installed A", InstallPhase::Installed, true));
        library
            .games
            .push(entry("11", "Installed B", InstallPhase::Installed, true));
        library
            .games
            .push(entry("20", "Owned A", InstallPhase::NotInstalled, false));
        library
            .games
            .push(entry("21", "Owned B", InstallPhase::NotInstalled, false));
        library
            .games
            .push(entry("22", "Owned C", InstallPhase::NotInstalled, false));

        assert_eq!(
            library.metadata_candidates(CachePolicy::DEFAULT, OffsetDateTime::UNIX_EPOCH, 2),
            vec![10, 11, 20, 21],
            "installed games are always refreshed; the owned tail is capped"
        );
        assert_eq!(
            library.metadata_candidates(CachePolicy::DEFAULT, OffsetDateTime::UNIX_EPOCH, 0),
            vec![10, 11],
        );
    }

    #[test]
    fn an_owned_refresh_failure_keeps_the_cached_rows() {
        let mut library = library();
        let before = library.games.len();

        library.owned.pending = true;
        library.owned_failed("Steam rejected the API key".into());

        assert_eq!(library.games.len(), before);
        assert!(!library.owned.pending);
        assert_eq!(library.owned.warnings, ["Steam rejected the API key"]);
    }

    fn store_row(store: Store, id: &str, title: &str, installed: bool) -> Game {
        let mut game = Game::new(GameId::new(store, id), title);
        game.installed = installed;
        game
    }

    #[test]
    fn cached_store_rows_join_the_grid_and_leave_steam_alone() {
        let mut library = library();
        let steam_before = library.games[0].clone();

        library.apply_store_rows(&[
            store_row(Store::Epic, "Gizmo", "Gizmo Deluxe", false),
            store_row(Store::Gog, "1207658930", "A Game", true),
            // Steam rows are the scan's business: the cache cannot overrule it.
            store_row(Store::Steam, "570", "Dota 2", false),
        ]);

        let titles: Vec<&str> = library.games.iter().map(|entry| entry.title()).collect();
        assert_eq!(
            titles,
            [
                "A Game",
                "Dota 2",
                "Gizmo Deluxe",
                "portal",
                "Uninstalled Demo"
            ],
            "the merged grid is sorted by title"
        );

        let dota = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "570")
            .unwrap();
        assert_eq!(*dota, steam_before, "the Steam row is untouched");

        let epic = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "Gizmo")
            .unwrap();
        assert_eq!(epic.phase, InstallPhase::NotInstalled);
        assert!(epic.can_install(), "a missing store game offers Install");
        assert!(
            !epic.play_is_wired(),
            "Epic launches through umu, which needs an executable"
        );
        assert!(!epic.is_steam());

        let gog = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "1207658930")
            .unwrap();
        assert_eq!(gog.phase, InstallPhase::Installed);
        assert!(
            !gog.can_install(),
            "an installed store game has nothing to fetch"
        );
        assert!(
            gog.play_is_wired(),
            "GOG's client launches the game by id, so Play works without an exe"
        );
        assert_eq!(gog.play_blocked(), None);
    }

    #[test]
    fn merging_the_same_store_rows_twice_changes_nothing() {
        let mut library = library();
        let rows = [
            store_row(Store::Epic, "Gizmo", "Gizmo Deluxe", false),
            store_row(Store::Amazon, "amzn1", "Sugar", true),
        ];

        library.apply_store_rows(&rows);
        let once = library.games.clone();
        library.apply_store_rows(&rows);
        assert_eq!(library.games, once, "a re-sync replaces rows in place");
    }

    #[test]
    fn imported_games_join_the_grid_and_leave_known_rows_alone() {
        let mut library = library();
        // The same appid an import would carry: the scanned row must win.
        let known = {
            let mut game = Game::new(GameId::new(Store::Steam, "570"), "Dota 2 Imported");
            game.installed = true;
            game
        };
        let mut local = Game::new(GameId::new(Store::Local, "hollow-knight"), "Hollow Knight");
        local.installed = true;
        local.tags.push("imported:lutris".into());

        library.absorb_imported(vec![known, local]);

        let dota = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "570")
            .unwrap();
        assert_eq!(dota.title(), "Dota 2", "the scan row is not overridden");

        let hollow = library
            .games
            .iter()
            .find(|entry| entry.app_id() == "hollow-knight")
            .unwrap();
        assert_eq!(hollow.phase, InstallPhase::Installed);
        assert!(hollow.game.installed);
        assert!(
            !hollow.install_is_wired(),
            "an imported/local row has no installer"
        );
    }

    #[test]
    fn a_store_row_names_its_store_and_its_own_id() {
        let mut library = Library::default();
        library.apply_store_rows(&[store_row(Store::Epic, "Gizmo", "Gizmo", false)]);
        assert_eq!(library.games[0].meta_line(), "epic · Gizmo");

        let mut library = Library::default();
        library.apply_store_rows(&[store_row(Store::Gog, "1207658930", "Game", true)]);
        assert_eq!(library.games[0].meta_line(), "gog · 1207658930");
    }

    #[test]
    fn play_is_wired_per_store_shape() {
        let with_exe = |store: Store, installed: bool, exe: Option<&str>| {
            let mut entry = entry("x", "Game", InstallPhase::NotInstalled, installed);
            entry.game.id = GameId::new(store, "x");
            entry.game.exe = exe.map(PathBuf::from);
            entry
        };

        assert!(
            with_exe(Store::Steam, true, None).play_is_wired(),
            "Steam launches its own games"
        );
        assert!(
            with_exe(Store::Epic, true, Some("/games/epic/Gizmo.exe")).play_is_wired(),
            "a row with an executable goes through the umu hand-off"
        );
        assert!(
            with_exe(Store::Gog, true, None).play_is_wired(),
            "GOG's client launches by id"
        );
        assert!(
            with_exe(Store::Amazon, true, None).play_is_wired(),
            "nile launches by id"
        );

        assert!(
            !with_exe(Store::Epic, true, None).play_is_wired(),
            "Epic needs the listing's executable"
        );
        assert!(
            !with_exe(Store::Epic, false, None).play_is_wired(),
            "an uninstalled row has nothing to launch"
        );
        assert!(
            !with_exe(Store::Gog, false, None).play_is_wired(),
            "an uninstalled GOG row has nothing to launch"
        );

        let blocked = with_exe(Store::Epic, true, None).play_blocked().unwrap();
        assert!(blocked.contains("no launch executable"), "{blocked}");
        assert_eq!(with_exe(Store::Gog, true, None).play_blocked(), None);
    }

    #[test]
    fn install_is_wired_per_store_shape() {
        let entry_for = |store: Store| {
            let mut entry = entry("x", "Game", InstallPhase::NotInstalled, false);
            entry.game.id = GameId::new(store, "x");
            entry
        };

        assert!(
            entry_for(Store::Steam).install_is_wired(),
            "Steam installs through its own client"
        );
        for store in [Store::Epic, Store::Amazon, Store::Gog] {
            assert!(
                entry_for(store).install_is_wired(),
                "{store} has an installer backend"
            );
        }
        assert!(
            !entry_for(Store::Local).install_is_wired(),
            "an imported row has no installer, so Install would only error"
        );
    }

    #[test]
    fn a_card_offers_install_only_when_the_store_has_an_installer() {
        // The grid card's Install button is gated on the same predicate as the
        // game page's primary action (`offers_install`), so a Local/imported row
        // never offers a button `installer::plan` would reject.
        let row = |store: Store, installed: bool| {
            let phase = if installed {
                InstallPhase::Installed
            } else {
                InstallPhase::NotInstalled
            };
            let mut entry = entry("x", "Game", phase, installed);
            entry.game.id = GameId::new(store, "x");
            entry
        };

        assert!(
            row(Store::Epic, false).offers_install(),
            "an Epic missing row still installs"
        );
        assert!(row(Store::Amazon, false).offers_install());
        assert!(row(Store::Gog, false).offers_install());
        assert!(
            row(Store::Steam, false).offers_install(),
            "Steam installs through its own client"
        );
        assert!(
            !row(Store::Local, false).offers_install(),
            "a Local row has no installer, so it shows no Install button"
        );
        assert!(
            !row(Store::Epic, true).offers_install(),
            "an installed row has nothing to fetch"
        );

        // The passive fallback names the status instead of a dead button.
        assert_eq!(row(Store::Local, false).card_label(), "not installed");
        assert_eq!(row(Store::Epic, true).card_label(), "installed");
    }

    #[test]
    fn a_store_flagged_install_offers_an_update_on_the_same_path_as_an_install() {
        // The console Updates chip and the store-status list already drive one
        // queue; this is the GUI's half: an installed CLI row the store flags
        // (`UPDATE_TAG`) offers **Update**, and its action plans an update of
        // the directory the game already occupies.
        use pitagames_stores::queue::JobKind;
        use pitagames_stores::status::UPDATE_TAG;

        let mut game = store_row(Store::Epic, "gizmo", "Gizmo", true);
        game.install_dir = Some(PathBuf::from("/games/epic/Gizmo"));
        game.tags = vec![UPDATE_TAG.to_string()];
        let entry = GameEntry {
            game,
            phase: InstallPhase::Installed,
            metadata: None,
            owned: false,
        };

        assert!(entry.update_available(), "the store flagged the files");
        assert!(entry.offers_install(), "a flagged row offers the update");
        assert_eq!(entry.install_action(), "Update");
        assert_eq!(entry.install_status(), "Update");
        assert_eq!(entry.status_label(), Some("update available"));

        let plan = install_plan(&entry.game).expect("an Epic row plans");
        assert_eq!(plan.kind, JobKind::Update);
        assert_eq!(
            plan.target,
            PathBuf::from("/games/epic/Gizmo"),
            "the update fills the directory the game already occupies"
        );
    }

    #[test]
    fn a_plain_cli_install_offers_nothing() {
        // A store that reports no update (Amazon, GOG — neither prints a
        // latest-version field) leaves an installed row alone: no Update
        // button, no invented flag.
        let mut game = store_row(Store::Gog, "120", "Aardvark", true);
        game.install_dir = Some(PathBuf::from("/games/gog/Aardvark"));
        let entry = GameEntry {
            game,
            phase: InstallPhase::Installed,
            metadata: None,
            owned: false,
        };

        assert!(!entry.update_available());
        assert!(!entry.offers_install());
        assert_eq!(entry.install_action(), "Install");
        assert_eq!(entry.status_label(), None);
    }

    #[test]
    fn a_missing_cli_game_plans_a_fresh_install() {
        use pitagames_stores::queue::JobKind;

        let game = store_row(Store::Epic, "gizmo", "Gizmo Deluxe", false);
        let plan = install_plan(&game).expect("an Epic row plans");
        assert_eq!(plan.kind, JobKind::Install);
    }

    #[test]
    fn applying_an_update_clears_the_stale_store_flag() {
        use pitagames_stores::status::UPDATE_TAG;

        let mut library = Library::default();
        let mut row = store_row(Store::Epic, "Gizmo", "Gizmo", true);
        row.tags = vec![UPDATE_TAG.to_string()];
        library.apply_store_rows(&[row]);
        let id = GameId::new(Store::Epic, "Gizmo");
        assert!(library.games[0].update_available());

        assert!(library.apply_install(&id, Path::new("/games/epic/Gizmo")));

        let entry = &library.games[0];
        assert!(
            !entry.update_available(),
            "the launcher just verified the files, so the store's old flag is stale"
        );
        assert_eq!(entry.install_action(), "Install");
    }

    #[test]
    fn a_finished_store_install_flips_its_row() {
        let mut library = Library::default();
        library.apply_store_rows(&[store_row(Store::Epic, "Gizmo", "Gizmo", false)]);
        let id = GameId::new(Store::Epic, "Gizmo");

        assert!(library.apply_install(&id, Path::new("/games/epic/Gizmo")));

        let entry = &library.games[0];
        assert!(entry.game.installed);
        assert_eq!(entry.phase, InstallPhase::Installed);
        assert_eq!(
            entry.game.install_dir.as_deref(),
            Some(Path::new("/games/epic/Gizmo"))
        );
        assert!(!library.apply_install(&GameId::new(Store::Gog, "1"), Path::new("/games")));
    }

    fn library_with_two_epic_rows() -> (Library, GameId, GameId) {
        let mut library = Library::default();
        library.apply_store_rows(&[
            store_row(Store::Epic, "Gizmo", "Gizmo", false),
            store_row(Store::Epic, "Sugar", "Sugar", false),
        ]);
        let gizmo = GameId::new(Store::Epic, "Gizmo");
        let sugar = GameId::new(Store::Epic, "Sugar");
        assert!(library.apply_install(&gizmo, Path::new("/games/epic/Gizmo")));
        (library, gizmo, sugar)
    }

    fn moved_gizmo(library: &Library, id: &GameId, dir: &str) -> Game {
        let mut moved = library.entry(id).unwrap().game.clone();
        moved.install_dir = Some(PathBuf::from(dir));
        moved
    }

    #[test]
    fn applying_a_relocate_repoints_only_that_row() {
        let (mut library, gizmo, _sugar) = library_with_two_epic_rows();
        let moved = moved_gizmo(&library, &gizmo, "/mnt/big/Gizmo");

        assert!(library.apply_relocate(moved));

        assert_eq!(
            library.entry(&gizmo).unwrap().game.install_dir.as_deref(),
            Some(Path::new("/mnt/big/Gizmo"))
        );
        assert!(
            library.games[1].game.install_dir.is_none(),
            "the other row keeps its own directory: no library-wide replacement"
        );
        // A row that is not in the grid is not added.
        assert!(!library.apply_relocate(Game::new(GameId::new(Store::Gog, "1"), "Ghost")));
        assert_eq!(library.games.len(), 2);
    }

    #[test]
    fn a_failed_relocate_write_leaves_the_in_memory_row_untouched() {
        // The page shows the in-memory row; SQLite is the truth across restarts.
        // A write that failed must not leave the two diverged.
        let (mut library, gizmo, _sugar) = library_with_two_epic_rows();
        let moved = moved_gizmo(&library, &gizmo, "/mnt/big/Gizmo");

        let write = Err::<(), String>("no database".to_string());
        assert!(library.commit_relocate(moved, write).is_err());

        assert_eq!(
            library.entry(&gizmo).unwrap().game.install_dir.as_deref(),
            Some(Path::new("/games/epic/Gizmo")),
            "a failed write must leave the grid and the open page as they were"
        );
    }

    #[test]
    fn an_absent_database_leaves_the_in_memory_row_untouched() {
        // `relocate_game` turns a missing database into this exact refusal, so
        // the absent-DB case flows through the same "only on success" swap.
        let (mut library, gizmo, _sugar) = library_with_two_epic_rows();
        let moved = moved_gizmo(&library, &gizmo, "/mnt/big/Gizmo");

        let write = Err::<(), String>(t("detail.relocate_no_db").to_string());
        assert!(library.commit_relocate(moved, write).is_err());

        assert_eq!(
            library.entry(&gizmo).unwrap().game.install_dir.as_deref(),
            Some(Path::new("/games/epic/Gizmo"))
        );
    }

    #[test]
    fn a_successful_relocate_write_swaps_the_row() {
        let (mut library, gizmo, _sugar) = library_with_two_epic_rows();
        let moved = moved_gizmo(&library, &gizmo, "/mnt/big/Gizmo");

        assert!(library.commit_relocate(moved, Ok::<(), String>(())).is_ok());

        assert_eq!(
            library.entry(&gizmo).unwrap().game.install_dir.as_deref(),
            Some(Path::new("/mnt/big/Gizmo"))
        );
    }
}
