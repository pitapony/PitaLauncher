# M2 — managed store tools (`stores::tools`, `app::tools_install`)

Status: implemented. `stores::tools` and the `pitagames-cli stores tools` diagnostic
are verified against fixture fetchers on macOS and in `archlinux:latest`;
`app::tools_install` is tested framework-free and the Stores-screen action is built,
linted and tested in the container. **No real asset has been fetched from GitHub by
this code** — the live download is a network smoke test that has not been run on
either target machine, so every end-to-end path below is exercised through a
`MapFetcher` fixture, not a host.

## Why this slice exists

A user who wanted to play an Epic, Amazon or GOG game had to discover and install up
to four command-line tools first — `legendary`, `nile`, `lgogdownloader` and `gogdl`
— none of which are in the Arch official repos (all are AUR-only). Until then those
stores read "CLI missing" and offered only the read-only importers, and the
launcher's only recourse was to tell the user to run a command in a terminal. For a
launcher whose point is not needing a terminal — and, in console mode, not needing a
keyboard — that is a dead end, and a Steam-only user should not have to think about
any of it at all.

Three of the four tools publish ready-to-run Linux x86_64 artifacts — `legendary` and
`nile` as self-contained binaries, `gogdl` as a zipapp that needs the system
`python3` — so the launcher fetches them itself, on demand, from each project's own
pinned GitHub release, and runs them from its own data directory. ADR-0033 records the decision (it supersedes
only ADR-0030's store-CLI clause; the Proton/GE update rule is untouched), and
ADR-0024 supplies the pinned-release rule this reuses.

```text
 Registry (shipped + user) ──► ToolPin { tool, program, source, project, tag, asset, sha256 }
          │                                │
          ├─ status(dir)                   ├─ pinned() ──► PinnedRelease
          └─ available(dir) ──► opt-in ────┴─ install(pin, dir, fetcher)
                                                   │ fetch → verify → write
                                                   ▼
                            <data>/pitagames/tools/<tool>/<tag>/<program>
                            <data>/pitagames/tools/bin/<program>  (relative symlink)
                                                   │
                       PATH (prepended) ───────────┴──► stores::status / store launch
```

## The pin registry (`stores::tools`)

`stores::tools` is framework-free, like the rest of `pitagames-stores`; it owns the
whole model and touches Dioxus nowhere. It mirrors `platform::proton_update`'s shape
exactly.

| Item | Role |
|---|---|
| `tools::ToolPin` | `{ tool, program, source, project, tag, asset, sha256 }` — one pinned release |
| `ToolPin::pinned()` | the `PinnedRelease` it resolves to; a plain data conversion, no I/O |
| `tools::Registry` | a set of pins; `parse`/`load`/`shipped`/`effective`/`merge`/`get`/`validate` |
| `tools::SHIPPED` | the embedded `crates/stores/data/store-tools.toml` (`include_str!`) |
| `tools::ToolState` | one pending pin's on-disk state: `{ tool, program, tag, path, installed }` |
| `tools::status(dir, registry)` | the state of every pin, in pin order |
| `tools::available(dir, registry)` | the pins that are **not** installed yet, each carrying its pin |
| `tools::default_dir()` / `bin_dir()` | `<data>/pitagames/tools` and its `bin/` |
| `tools::default_user_path()` | `<config>/pitagames/tools/pins.toml`, the user override |

**The pins are shipped data, not code.** Rotating a tool or a version is an edit to
`store-tools.toml`, not a program change. The file documents the same layout the code
implements. A pin's digest is a validated type (`mods::release::Digest`), so a malformed one
is refused as the registry parses; `Registry::validate` is the only other
"verification" the registry does, checking every pin is named and sourced — and a
test asserts the shipped file parses, validates, pins exactly the three tools, and
holds one 64-hex digest per pin.

**A user can move a tool ahead of us.** `Registry::effective(Some(pins.toml))` merges
the shipped registry and a user file by `tool` name: a matching pin **replaces** the
shipped one (so a user can move to a newer upstream release without waiting for a
PitaGames update), a new `tool` is **added**, and a missing user file is not an error.
Digests are normalised to lowercase as they load, so an uppercase pin is accepted and
stored canonically.

### The shipped pins

| Tool | Project | Tag | Asset |
|---|---|---|---|
| `legendary` (Epic) | `legendary-gl/legendary` | `0.21.1` | `legendary_linux_x64` |
| `nile` (Amazon) | `imLinguin/nile` | `v1.2.0` | `nile_linux_x86_64` |
| `gogdl` (GOG) | `Heroic-Games-Launcher/heroic-gogdl` | `v1.4.1` | `gogdl_linux_x86_64` |

## Our hash is the anchor

Each pin carries the SHA-256 **we** computed from the exact asset bytes, and that is
the trust anchor (ADR-0024). GitHub's own API digest is advisory only. The fetch goes
through `mods::release::PinnedRelease::fetch`, which verifies the digest **before a
byte is written**: a moved tag or a swapped artifact is refused, not installed, and a
digest mismatch leaves nothing behind — no versioned directory, no `bin/` symlink.

## The managed layout

```text
<XDG_DATA_HOME>/pitagames/tools/
  <tool>/<tag>/<program>     # the versioned executable, mode 0o755
  bin/<program>              # relative symlink: ../<tool>/<tag>/<program>
```

Versions sit side by side so a new pin can be installed without disturbing the old
one, while `bin/` gives `PATH` one stable entry. The symlink target is **relative**
(`../<tool>/<tag>/<program>`) so the whole `tools/` directory can move as one. An
existing symlink at the stable path is replaced, so a newer pin repoints it rather
than failing.

The user override lives separately at `<XDG_CONFIG_HOME>/pitagames/tools/pins.toml`,
so config and data stay on their XDG sides.

## The atomic install

`tools::install(pin, dir, fetcher) -> ToolReport`:

1. **Fetch and verify** through the pinned-release seam (above). A digest mismatch
   returns here, before anything is written.
2. **Write atomically.** The bytes go to a sibling temp file
   (`.<name>.tmp-<pid>-<stamp>`), get mode `0o755` and an `fsync`, and are then
   `rename`d into place — so a reader never observes a truncated file, and an
   interrupted install leaves no half-written file at the final path. On any failure
   the temp file is removed and the destination is untouched.
3. **Confirm what we are about to report.** The versioned entry must be a **regular
   executable file**; a missing path, a directory or a plain data file is a
   `ToolInstallError::NotExecutable`, the analogue of `proton_update`'s
   `NotAProtonBuild` guard.
4. **Point the stable symlink** at the new version.

"Installed" is *derived from what is on disk*, not from the pin: `status`/`available`
call `is_regular_executable`, so an interrupted install's non-executable leftover is
**not** installed and the tool stays available for a retry rather than being hidden
behind a half-present file. `ToolReport` carries the tool, program, tag, asset,
actual digest, versioned path and link — enough for a log line or a JSON payload.

## The resolution seam

There is no separate resolution path for a managed tool. `stores::status` already
resolves a program name through a `PATH` value, and the caller prepends the managed
`bin/` to it:

- `CliOptions::with_store_tools()` sets `PATH` to `effective_path(inherited)` —
  `<data>/pitagames/tools/bin` first, then the inherited (or already-set) `PATH`. It
  is `#[must_use]` and used by the store status probe, the library sync, the auth
  flow, the install runner, the GUI and the CLI.
- `stores::cli::store_path()` is the same string for a **store-client launch**:
  `stores::launch` puts it in the launch `env` as `PATH`, so a fetched `gogdl`/`nile`
  resolves when the launcher starts a game by id, not only when a backend probes.
- The inherited `PATH` is kept **behind** the managed dir, so a system/AUR copy the
  user already has still works when no managed copy exists. When both exist, the
  managed copy wins by `PATH` order.

No change was needed in `stores::status`; the tests inject fake CLIs through the same
`PATH` mechanism the whole project already uses.

## CLI surface

```bash
pitagames-cli stores tools [--dir <path>] [--install] [--json]
```

- `stores tools` lists each pinned tool: tool, program, pinned version, state and the
  path the versioned binary would live at, plus a hint to run `--install` for the
  ones missing.
- `stores tools --install` fetches, verifies and installs every pin not on disk yet.
  One tool's failure does not hide the others: every missing tool is attempted, each
  result is reported, and the command exits non-zero if any failed, naming each
  `tool: reason` pair. Nothing already installed is re-fetched.
- `--dir` overrides the tools root (default `tools::default_dir()`). `--json` prints
  the status model (`{ dir, tools }`) for a plain `stores tools`, but for `--install`
  it prints `{ dir, installed, failed }` — the run's result, not the status rows.
- The CLI is the only **command-line** network boundary here; the GUI's Install store
  support action fetches too. It drives `pitagames_net::HttpFetcher`, the same
  production `Fetcher` the NR/HelixSR panels use, while the module's tests drive
  `MapFetcher`.

## "Install store support" (the GUI action)

The Stores screen gained one opt-in action. Nothing fetches on startup, on a
schedule, or behind the user's back — the run starts only when the action is pressed,
and works from a controller in console mode.

`app::tools_install` is the framework-free seam between the action and the window,
the exact shape `app::store_installs` uses for game installs:

| Item | Role |
|---|---|
| `tools_install::InstallEvent` | `Started` / `Installing` / `Installed` / `AlreadyInstalled` / `Failed` / `Errored` / `Finished`, each carrying the run id |
| `tools_install::ToolVerdict` | one tool's final `Installed { tag }` / `AlreadyInstalled { tag }` / `Failed { message }` |
| `tools_install::ToolsInstall` | the state the screen renders; `apply(event)` folds one report in and returns whether the run installed something new |
| `tools_install::InstallChannel` | the app's `sender()` + `async next()` pair, behind an `Rc<AsyncMutex<..>>` |
| `tools_install::spawn(run, dir, registry, fetcher, log_dir, events)` | one `pitagames-store-tools` worker thread driving `tools::install` per pending pin |

Every report carries the run id, so a finished run cannot colour a later one. The run
always ends with a `Finished` event, so the screen cannot stick on `installing…`; a
worker thread that cannot start is a visible `Errored` failure, never a silent no-op
success. On success the screen re-probes the store rows so the ones the run fixed read
`ready` without a restart; a partial success re-probes too (the tools that landed are
usable), a run where every tool was already present does not (nothing changed). The
run writes a transcript beside the other launcher logs (`store-tools-<run>.log`), and
a write failure is only a missing diagnostic extra.

The action's button reads **Install store support**, becomes *Installing store
support…* while it runs and *Retry install* after a failure. A missing data directory
or a malformed user pin file is a notice, not a crash.

## `gogdl` and `python3`

`gogdl`'s published asset is a **zipapp**, so it needs the system `python3` to run.
The launcher does not fetch a Python interpreter. This is surfaced to the user in the
GOG row's hint copy, which says plainly that GOG's library listing needs
`lgogdownloader` from the package manager and that installs need `gogdl` — *which
needs system `python3`*. `python3` is not a pinned tool and is not checked by the
fetch pipeline; it is a documented runtime dependency of one tool.

## `lgogdownloader` — the package exception, and GOG's residual

`lgogdownloader` is the fourth store CLI and the one tool this pipeline does **not**
manage: it publishes no prebuilt Linux binary (a source tarball only, linking shared
Boost, curl and libxml2), so it stays a **package dependency**. GOG is split by
capability between two CLIs (ADR-0012): `lgogdownloader` is the only one that lists
owned games with titles and owns the browser login (so GOG **sign-in** needs it),
while `gogdl` installs a launchable directory, repairs it and launches it.

The consequence is honest and narrow: **GOG sign-in and library listing are the parts
that still need a package**, with the read-only Heroic importer as the fallback when
it is absent. `gogdl` — the runner — is fetched like the other two, so once it is
present the launcher can install and launch GOG games from the couch;
authentication (`lgogdownloader --browser-login`) and listing owned games predate the
fetch and still need the package.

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

- `stores::tools` (19 tests): the shipped registry parses and pins exactly the three
  tools; every shipped digest is 64-hex; a malformed pin and a malformed document are
  refused; a user pin replaces a shipped one by name and can add a new tool; a missing
  user file is not an error; an uppercase digest is stored lowercase; `default_dir`/
  `bin_dir` live under the data dir. The install pipeline: an install writes the
  pinned bytes, mode `0o755`, and a relative `bin/` symlink that resolves; the atomic
  write leaves no temp file; a digest mismatch is refused and leaves neither a tool
  nor a symlink; a non-executable leftover is not installed and is offered again;
  re-installing a newer pin repoints the symlink and leaves the older version in
  place. `status` follows the disk (a different version does not satisfy the pin),
  and `available` is the pins not installed yet.
- Resolution: `stores::cli` asserts `with_store_tools` prepends the managed `bin/` to
  both the inherited `PATH` and a `PATH` already in the options;
  `stores::status` asserts a managed-only copy makes a store `ready`, and that when
  both a managed and a system copy exist the managed one wins by `PATH` order while a
  system copy alone still reports `ready`.
- `pitagames-cli` (`stores_tools_install_*`): `--install` writes every missing tool
  and reports each; a failing tool is named with its reason and writes nothing; the
  shipped registry is the one the command runs.
- `app::tools_install` (11 tests): a successful run reports each tool and ends
  `Succeeded`; a per-tool failure is kept with its reason and the run still re-probes
  what landed; a run with nothing to do is a quiet success and does not re-probe; an
  already-installed tool still gets a verdict; a worker that cannot start is a visible
  failure; a late report from another run is ignored; the channel delivers reports in
  order; and the worker, end to end with a fixture fetcher, installs every missing
  tool, writes a transcript, reports a line per pinned tool, and leaves nothing behind
  on a failed fetch.

## Known limits

- **Not network-validated.** No real asset has been fetched from GitHub by this code.
  Every install path above runs against a `MapFetcher` fixture; the first machine with
  a network and a real release is the closing check. (The repo's `#[ignore]`d live
  smoke convention, `docs/v1-fetcher.md`, applies to this pipeline too.)
- **No cancellation.** A fetch runs to completion on its worker thread; there is no
  cancel handle, unlike a game install (`docs/m2-cancel-install.md`). A stuck download
  is bounded only by the fetcher's own timeout.
- **A new upstream release needs a new shipped pin** (or a user override). There is no
  "check for the latest", so tooling can lag upstream until PitaGames ships — the same
  cost ADR-0024 accepted for Proton.
- **`python3` is not checked.** The requirement is explained in the GOG hint, but the
  fetch pipeline does not probe for an interpreter; a `gogdl` that needs `python3`
  reports its failure when the store CLI is run, not when the tool is installed.
- **GOG listing still needs a package.** `lgogdownloader` is deliberately not
  downloadable, so owned-GOG-game listing remains a documented package dependency with
  the Heroic importer as fallback.
- **No removal UI.** A managed tool is inspectable and removable by deleting its
  directory under `<data>/pitagames/tools/`, but the launcher offers no uninstall
  action.

## Deliberately not in this slice

- Native Rust implementations of any store protocol (still M5, post-v1) — the plan's
  "no native store downloaders" non-goal holds.
- Bundling prebuilt tool binaries in the package, or hosting a mirror.
- Building `lgogdownloader` from source at install time.
- Making `lgogdownloader` downloadable.
- Automatic or scheduled tool updates, or any startup check.
- Windows, macOS and Flatpak.
