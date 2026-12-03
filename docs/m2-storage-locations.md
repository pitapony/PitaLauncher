# M2 — storage locations (`core::storage`, `core::relocate`, `stores::installer`, `stores::import`, `app::storage_section`)

Status: implemented and merged (slices #66–#69). The framework-free models
(`core::storage`, `core::relocate`, `stores::installer`, `stores::import`,
`app::storage_section`) are verified on macOS and in `archlinux:latest`; the
Settings section and the detail page's relocate field are built, linted and
tested in the container. **No store CLI has been driven against a real account,
and no target machine has run the GUI against a real drive**, so every path below
is exercised with temp directories and fixture trees, not a host. Not
hardware-validated and not tested on a TV (ADR-0004).

## Why this slice exists

A user who installs games through the store backends had no say in *where* those
games went. Every Epic/Amazon/GOG install landed under the launcher's own data
directory — `~/.local/share/pitagames/games/` on whatever disk holds `$HOME`
(plan §8) — and the CLI stores' install planners joined that fixed root. On a
machine with a small boot SSD and a large game drive, the biggest downloads were
forced onto the smallest disk, and a game that already lived on the big drive was
invisible to the launcher.

This slice gives the user a choice, in three parts:

1. **Where a fresh install goes** — one configurable games root in `[storage]`
   (`games_dir`), with an optional override per CLI store;
2. **Where existing games are found** — extra **library roots** the launcher
   scans the same way it scans its own Heroic/Lutris/Bottles records;
3. **Where one moved game now lives** — a per-game **relocate** on the detail
   page.

Leaving the setting unset behaves exactly as before. Steam's library folders are
read, never written, and are deliberately not part of any of it.

```text
 [storage] games_dir / stores.{epic,amazon,gog} / library_roots
        │                                   │
        │ storage::games_root               │ Importer::configured
        ▼                                   ▼
 installer::configured_install_dir     stores::import scan (read-only)
        │                                   │
        ▼                                   ▼
 a fresh install's target             local + imported game rows
        │
        │ (once a game is installed, Game::install_dir wins)
        ▼
 core::relocate ◄── the detail page's "Install folder" field
```

## The one games root (`core::storage`)

`core::storage` is the whole model — pure and framework-free like every other
`core` module.

| Item | Role |
|---|---|
| `storage::StorageConfig` | the `[storage]` section: `games_dir`, `stores`, `library_roots` |
| `storage::StoreRoots` | the per-store overrides: `epic`, `amazon`, `gog` (and nothing else) |
| `storage::games_root(config, store)` | the one resolver a fresh install's target comes from |
| `storage::games_root` precedence | `$PITAGAMES_GAMES_DIR` → the store's own override → `games_dir` → `paths::games_dir()` |
| `storage::ensure_dir(dir)` | create-or-refuse validation, with the path named on failure |
| `storage::GAMES_DIR_ENV` | `PITAGAMES_GAMES_DIR`, the test/CLI override |

The `[storage]` section of `<config>/pitagames/config.toml` (the same
`AppConfig` file the shell and display preferences live in, ADR-0008) looks like
this; every field is optional, so a hand-written file may name only what it
changes:

```toml
[storage]
games_dir = "/mnt/big/games"          # new store games install here
library_roots = ["/mnt/games/heroic"] # extra folders to scan for local/imported games

[storage.stores]
epic = "/mnt/big/epic"                # this store's own override
gog  = "/mnt/huge/gog"                # separate disks per store, if you like
```

- **Unset is today's behaviour.** With no `games_dir` and no override,
  `games_root` falls back to `paths::games_dir()` —
  `<XDG_DATA_HOME>/pitagames/games`. It returns `None` only when none of the four
  sources is available (no `HOME`/`XDG_DATA_HOME` and no configuration), which the
  install planner reports as a missing data dir rather than guessing one.
- **`games_dir` is the default; a store override wins over it.** `root_for`
  returns a store's own override when set, else the default. So Epic can live on
  the SSD and GOG on the big drive without repeating the default.
- **Only the three CLI stores have an override.** `StoreRoots` carries
  `epic`/`amazon`/`gog`; `get`/`set` for Steam (or a `Local` row) return `None`
  and do nothing. Steam's library folders are Steam's own (see below).
- **`$PITAGAMES_GAMES_DIR` wins over all of it**, mirroring
  `PITAGAMES_PREFIX_DIR`. Set and non-empty, it is the root every fresh install
  uses, so the CLI and a test can aim the root at a temp directory with no config
  file at all; an empty value is ignored.
- **The environment override beats a store override too.** Precedence is the
  environment first, then the store, then the default, then the XDG fallback — so
  a one-run override cannot be silently defeated by a per-store setting.
- **An empty value is "unset", not a path of spaces.** The config's sanitizer
  turns a truly empty `games_dir` (or override) into `None`, drops an empty
  `library_roots` entry, and collapses duplicates (keeping the user's order).
  A whitespace-only value in a hand-edited file is **not** trimmed by the loader
  and survives; only the Settings screen and the CLI commit path trim before
  writing, so a path of spaces can only arrive by hand.

The store's own layout is unchanged: the target is the resolved root plus the
store's namespace and the game's title (e.g. `games/epic/<app name>`), decided by
`epic::install_dir_in` / `amazon::install_dir_in` / `gog::install_dir_in`. A
hostile title still cannot escape the root — the component is sanitised by
`paths::safe_component`.

## Destination validation: create-or-refuse, before the store CLI

`storage::ensure_dir(dir)` makes sure a chosen destination exists and is
writable, **before** the store CLI is invoked:

1. `create_dir_all(dir)` — a nonexistent folder is created.
2. A **probe write** (`.pitagames-write-test-<pid>`, removed on success) — because
   `create_dir_all` happily succeeds on a directory mode `0555` that the process
   cannot actually write to.

A path that cannot be created (a file where the directory should be, a read-only
parent) comes back as `StorageError::NotWritable { path, source }`, whose message
**names the path**: `cannot install into <path>: <io error>`. The install planner
(`stores::installer::run`) runs the check for a **fresh install** (`JobKind::Install`)
before it calls the backend, so a bad folder is refused up front rather than
after a half-finished download.

**An update is never blocked by this probe.** An update fills the directory the
game already occupies (`JobKind::Update`), which exists and is the store's to
write; probing its writability here would refuse an update the CLI would have
handled. `run` therefore skips `ensure_dir` for an update, and `pitagames-cli`'s
`check_install_dir` skips it for a `--dry-run` too, so a dry run touches nothing.

**The row's recorded directory wins.** `installer::update_plan` and
`installer::verify_plan` use `game.install_dir` when the row knows it, falling
back to `plan`'s configured target only when it does not — so a configured root
decides where a *fresh* install goes and never silently relocates an existing
game.

## The CLI `games` surface

```bash
pitagames-cli games [--store <store>] [--set <dir> | --unset] [--json]
```

- With no action, `games` shows the configured default (or `(unset — built-in
  <path>)`), one line per CLI store (`(default)` when it has no override),
  the registered **library folders**, and — when `--store` names one — the
  *resolved* root for that store. This is the headless read path for a script or
  a bug report.
- `--set <dir>` writes the default, or `--store <store>`'s own override. The
  destination is validated with the **same** `storage::ensure_dir` the install
  path uses (created if missing, refused with the path if not), so a scripted set
  cannot store a folder an install would later fail on.
- `--unset` clears the default, or the named store's override. A store then
  falls back to the configured default `games_dir` — and only to the built-in
  XDG root when that default is unset too. `--set` and `--unset` are mutually
  exclusive.
- `--store` accepts `epic`, `amazon` or `gog` only. `steam` is rejected with
  *"has no CLI store backend; Steam's library folders are Steam's own"*, and an
  unknown name is rejected as unknown.
- `--json` prints `{ default, builtin, stores, library_roots, store, resolved }`
  for the current settings.
- Both actions (`--set`/`--unset`) write `AppConfig::save_default` atomically, so
  the choice survives a restart.

The CLI **reads** `library_roots` but does not add or remove them: the persisted
list is edited on the Settings screen, and `import --library-root <dir>` registers
one for a single scan only (see below).

## The Settings "Games storage" section (`app::storage_section`)

`app::storage_section` is the section's framework-free model — the targets, the
cells, the commit and the validation — and `app::settings` merely renders it. The
detail lives in `docs/m3-settings.md`; in brief:

- Four destinations: the **default** folder, plus an override for Epic, Amazon and
  GOG. Steam has no row (its library folders are Steam's own).
- Each destination is one focusable **Band** with a **Change** and a **Clear**
  cell, then **Add a folder** and one **Remove** per library root. The d-pad
  walks the ragged graph; **Confirm** opens the on-screen keyboard seeded with the
  current path; **Clear** unsets it; the pad's **Search** also types for the
  focused row; the pointer clicks the same cells. Typing goes through `app::osk`,
  so the couch and desktop share one editor.
- **Opening the screen creates nothing.** `check` reads metadata and write bits
  only (no probe file, no folder). The destructive `ensure` runs **only when the
  user commits** a folder, and reuses `storage::ensure_dir`, so the check the
  screen shows is the check a fresh install runs.
- The verdict is shown **in the row**, never only logged: *Ready*, *Created*,
  *Does not exist yet*, or *Cannot write to <path>*. A refused commit leaves the
  previous destination in effect and writes nothing; only an approved change goes
  to `config.toml`. An unset row shows the **resolved** destination, not a bare
  "using the default".
- **Extra library roots** are added and removed here too. A root is read-only, so
  it has its own verdict (`RootCheck`): a root that is missing, is a file, or is a
  folder that **cannot be listed** is refused with its path (an unreadable root
  would be saved and then silently find nothing). A readable folder — read-only
  included — is accepted. The section prints the honest limitation directly under
  the list (see below).

## Additional library roots and the importer contract

`stores::import` is the launcher's one discovery path for local and imported
games (ADR-0013), and library roots extend it:

- `Importer::configured(config)` seeds the launcher's own locations
  (`default_roots`) and then `add_library_roots(config)` — the one seeding loop
  the GUI (`app::library::load_with`) and the headless CLI
  (`import_importer`) both call, so the two cannot drift.
- `add_library_root(root)` offers the root to **every** launcher at once: the
  caller registers a *folder*, not a launcher, and whichever records live under
  it (`legendaryConfig/legendary/installed.json`, `pga.db`, `library.yml`, …) are
  read. A root already in a default list, or added twice, is not scanned twice, so
  rows do not double.
- `pitagames-cli import --library-root <dir>` composes the persisted roots with a
  one-off folder for that scan only; the two are additive, not either/or.

**This extends the importer contract ADR-0013 recorded.** ADR-0013 fixed the
importers as read-only, installed-only, and scoped to the launcher's *own* known
Heroic/Lutris/Bottles roots. A library root adds user-chosen roots to that set,
scanned **the same way** — still read-only, still installed-only, still per-source
failure handling. It changes *which* directories are read, never *what an importer
does with them*: nothing is written into another launcher's data, and the
`imported:<launcher>` tag / `merge` dedup by `GameId` are unchanged.

**The honest limitation**, printed in full on the Settings section and worth
repeating: registering a root **does not make a CLI store adopt an install it did
not create**. `legendary`, `nile` and `gogdl` each report only what *their own*
tool recorded — the launcher can only show what each store's listing knows. A
registered root helps the launcher's **own** scan of local and imported games; a
game a CLI store installed somewhere foreign is not adopted by pointing at it.
Per-game relocate is the tool for a folder that moved.

## Per-game relocate (`core::relocate`, `app::relocate`, `app::detail`)

When a user moves one game's folder, the detail page's **Install folder** field
re-points that one game — no reinstall, no full library re-sync. The model is
pure and shared, so the detail page and the store planner's tests drive the same
code.

| Item | Role |
|---|---|
| `relocate::offers_relocate(game)` | the one gate: installed **and** not a Steam row |
| `relocate::relocate(game, text)` | validate the typed folder and point the row at it, marking it [`install_dir_user_set`](../crates/core/src/store.rs) |
| `relocate::Relocated` | `{ path, changed }` — `changed: false` when it already pointed there |
| `relocate::RelocateError` | `NotInstalled`, `SteamManaged`, `Empty`, `Missing(path)`, `NotADirectory(path)` |

- **Only an existing directory is accepted.** A path that is missing, is a file,
  or was left blank is **refused, naming the path**, and the row is left
  untouched — pointing a game at a folder that is not there would only make its
  launch fail with a worse message.
- **A recorded executable follows the game.** If `game.exe` lived under the old
  directory, it moves to the same relative place under the new one, so a
  moved-and-re-pointed game launches again instead of failing on the stale path
  the store's own listing recorded.
- **SQLite is written before the in-memory row is swapped** (`app::detail` →
  `persist::relocate_game`, then `Library::commit_relocate`): a failed or absent
  write leaves the grid and the open page exactly as they were, so the two never
  diverge.
- **Launch and verify already prefer the recorded directory.** `update_plan`,
  `verify_plan` and the launch hand-off read `game.install_dir`, so once a game is
  relocated they use the new folder without any further wiring.

## Steam is excluded

Steam's library folders are Steam's own:

- The launcher **reads** them (`libraryfolders.vdf` — plan §4) to find installed
  Steam games and never writes them. The only Steam writes the project makes are
  the guarded `localconfig.vdf`/`config.vdf` edits (ADR-0018), and those touch one
  app's launch options or compat mapping, never the library list.
- The `[storage]` setting does **not** apply to Steam: there is no `StorageTarget`
  for it, `StoreRoots` has no Steam slot, `games_root` ignores it, and
  `pitagames-cli games --store steam` is refused.
- Relocate refuses a Steam row (`RelocateError::SteamManaged`).
- A Steam install still goes through `steam://install/<appid>` and lands where
  **Steam** decides; the UI says so rather than offering a control that cannot
  work.

## Known limits

- **A store sync no longer rewrites a relocated (user-set) directory** (fixed in
  **#81**). `relocate` marks the row (`Game::install_dir_user_set`), and
  `stores::sync::merge` keeps that folder while it still exists on disk — so a
  later `stores sync` (Stores screen or `pitagames-cli stores sync`) cannot
  revert a relocate. A store's own update still applies to a row the user never
  re-pointed, and if the user's folder is gone the store's path takes over
  again. (The relocate itself is safe: the write is persist-first and scoped to
  the one installed, non-Steam row.)
- **Not hardware- or TV-validated** (ADR-0004). No real `legendary`/`nile`/
  `gogdl` has installed into a configured root; the destination, discovery and
  relocate paths are proven with temp directories and fixture trees. The Settings
  section is built and linted in `archlinux:latest`, but no TV is attached to
  either target machine, so the 10-foot/overscan/focus-return behaviour of the
  new section ships **"not tested on a TV"**.
- **The CLI cannot add or remove a library root.** `games` reads the list;
  `import --library-root` is a single-scan flag. Persisting a root is a Settings
  action today.
- **No folder picker beyond the on-screen keyboard.** A path is typed (or seeded)
  rather than chosen from a native dialog: the webview has no filesystem picker
  the project can rely on, and the couch shell needs the on-screen keyboard
  anyway.

## Deliberately not in this slice

- Moving already-installed games between drives automatically (relocate re-points
  a game; it does not copy its files).
- Writing or changing Steam's library folders.
- Remote/cloud storage or network mounts beyond "a path the user can write".
- Per-game save/prefix relocation.
- Making a CLI store adopt an install its own tool did not create.
- Windows, macOS and Flatpak.

## Verification

Pure crates, on macOS:

```bash
CARGO_HTTP_MULTIPLEXING=false cargo test \
  -p pitagames-core -p pitagames-db -p pitagames-art -p pitagames-metadata \
  -p pitagames-platform -p pitagames-stores -p pitagames-mods -p pitagames-net \
  -p pitagames-repair -p pitagames-secrets -p pitagames-input -p pitagames-shim \
  -p pitagames-cli
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
```

- `core::storage` (9 tests): an unset config is today's default; the configured
  `games_dir` wins over it; a per-store override wins over `games_dir` (and a
  store without one keeps the default); `$PITAGAMES_GAMES_DIR` wins over any
  config; an empty environment value is ignored; a missing destination is created;
  a destination that cannot be created is refused with the path in the message;
  extra roots are added once and removed by index; per-store roots round-trip (and
  Steam has none).
- `core::relocate` (12 tests): only an installed non-Steam row is offered; a
  not-installed row and a Steam row are refused and left untouched; a new folder
  is applied and marks the row `install_dir_user_set`, while a refusal marks
  nothing; the same folder is a no-op; a missing folder and a file are refused,
  naming the path; a blank is refused; a recorded executable under the old folder
  moves with the game, and one outside it is left alone.
- `stores::sync` (#81): a user-set install directory survives a sync that still
  reports the store's own path (and one that drops the install listing); a
  store-reported directory still updates a row the user never re-pointed; a
  user-set directory that is gone yields to the store's; a failed install listing
  keeps the folder and its mark.
- `stores::installer` (`a_plan_uses_the_configured_games_root`,
  `the_environment_override_points_the_planner_at_a_temp_dir`,
  `a_relocated_install_dir_is_what_an_update_and_a_verify_use`): the planner
  resolves the configured root and the environment override, and an update/verify
  use the row's recorded directory.
- `stores::import`
  (`an_extra_library_root_is_scanned_like_the_launchers_own_locations`,
  `an_extra_root_holding_a_lutris_database_is_found_too`): a fixture tree under an
  extra root is discovered with the `imported:<launcher>` tag and without
  duplicating rows; the same root added twice is scanned once.
- `pitagames-cli` (`parses_games_read_and_set_actions`,
  `games_set_refuses_a_destination_it_cannot_create`,
  `a_dry_run_is_not_refused_by_the_install_dir_check`,
  `import_scans_the_persisted_library_roots_and_the_flags`): the `games` flags
  parse (and `--set`/`--unset` conflict, Steam is refused), a bad destination is
  refused with its path before the config is written, a `--dry-run` touches
  nothing, and `import` scans the persisted roots composed with the flags.
- `app::storage_section` (19 tests): the targets' current/resolved/display/seed
  values, the cell order, a blank commit clears, `commit_checked` refuses an
  unwritable folder and persists nothing, the non-destructive `check` vs the
  destructive `ensure`, the root `RootCheck` and `add_root`/`remove_root`.
  `app::relocate` (2 tests) renders a refusal with the path; `app` also covers the
  persist-first `relocate_game` path.

In `archlinux:latest` (`CARGO_TARGET_DIR=/target`):

```bash
cargo test -p pitagames
cargo clippy -p pitagames --all-targets
```

## References

- `crates/core/src/storage.rs`, `crates/core/src/relocate.rs`,
  `crates/stores/src/installer.rs`, `crates/stores/src/import.rs`,
  `crates/app/src/storage_section.rs`, `crates/app/src/relocate.rs`,
  `crates/app/src/settings.rs`, `crates/app/src/detail.rs`,
  `crates/app/src/library.rs`.
- `docs/m3-settings.md` — the Games storage section in the Settings screen.
- `docs/m2-store-installs.md` — the install planner and the GUI install flow.
- `docs/m2-importers.md` — the read-only Heroic/Lutris/Bottles importers.
- ADR-0008 (the config file), ADR-0013 (read-only, installed-only importers),
  ADR-0018 (Steam config write guard rails), ADR-0004 (hardware claims).
- plan §4 (Steam library roots; store install targets), §7 (the Settings screen),
  §8 (Storage).
- Issue **#81** — a store sync can rewrite a store-listed `install_dir`.
