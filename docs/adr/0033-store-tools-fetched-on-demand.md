# ADR-0033: Store tools are fetched on demand from pinned GitHub releases

- **Status:** Accepted (supersedes ADR-0030's store-CLI clause only)
- **Date:** 2026-12-01
- **Deciders:** julienpohie
- **Source:** spec #59 (*Download the store CLIs at first use instead of requiring
  the user to install them*), ticket #60; supersedes the store-CLI half of
  ADR-0030; extends ADR-0024 (pinned releases)

## Context

Three of the four store CLIs PitaGames drives — `legendary` (Epic), `nile`
(Amazon) and `gogdl` (GOG) — are AUR-only on Arch/CachyOS, and none are in the
official repositories. Until a user installs them by hand, those stores show a
"CLI missing" row and offer only the read-only importers, and the launcher's only
recourse is to tell the user to run a command in a terminal. For a launcher whose
point is not needing a terminal — and, in console mode, not needing a keyboard —
that is a dead end, and a Steam-only user should not have to think about any of
it at all.

ADR-0030 had already decided the opposite: "Store CLIs are the package manager's
job … never self-updated here." That rule was written for *updates*, beside the
Proton/GE update decision, but read as a blanket ban on the launcher touching
these tools. The pinned-release machinery ADR-0024 established — pin the version,
hash-verify with a digest we ship, never trust the host's own digest — is exactly
what a first-use fetch needs, and by M4 it already existed (`mods::release`,
`platform::proton_update`).

## Decision

- **The launcher fetches the store tools it needs itself, on demand.** A user gets
  a working store without leaving the app and without visiting the AUR. The
  fetch is opt-in and explicit — one **"Install store support"** action, driven
  from a controller in console mode — and never happens on startup, on a
  schedule, or behind the user's back.
- **Each tool comes from its project's own pinned GitHub release.** A pin
  (`tool`, `program`, source, `project`, `tag`, asset, SHA-256) ships as data in
  `crates/stores/data/store-tools.toml`, loaded by `stores::tools::Registry` with
  a user override at `<XDG_CONFIG_HOME>/pitagames/tools/pins.toml`. This is the
  same shipped-data rule ADR-0024 applies to every release fetch: **our hash is
  the trust anchor**, and the host's own API digest is advisory only. A moved tag
  or a swapped artifact is refused, not installed.
- **We never vendor or link the tools.** They are upstream GPL-3.0 binaries
  fetched at the user's request into our own data directory
  (`<data>/pitagames/tools/<tool>/<version>/`) and invoked as separate programs
  via argv. The relationship is mere aggregation: no bundling, no vendored
  source, no linking, and nothing prebuilt ships inside the package.
- **Updates stay opt-in and pinned.** A new tool version needs a new shipped pin
  (or a user override), the same cost ADR-0024 already accepted for Proton; there
  is no "check for the latest".
- **`lgogdownloader` is the exception that stays a package dependency.** It
  publishes no prebuilt Linux binary (source tarball only, linking shared Boost,
  curl and libxml2), and it owns GOG's browser sign-in as well as its library
  listing, so both remain the residual cases that need a package, with the
  read-only Heroic importer as fallback.
- **`gogdl` needs system `python3`.** Its published asset is a zipapp, so it
  needs a system Python interpreter. The launcher does not fetch one and does
  not probe for it; the GOG row's hint tells the user `gogdl` needs `python3`,
  and a missing interpreter surfaces when the tool is actually run.
- **ADR-0030's Proton/GE clause is untouched.** This record supersedes *only*
  ADR-0030's store-CLI sentence ("`legendary`, `nile`, `lgogdownloader` and
  `gogdl` are never self-updated here"). The Proton/GE decision — pinned,
  opt-in, into our own `proton/` dir — stands exactly as written.
- **The plan's non-goal still holds.** "No native store downloaders" remains true:
  we fetch each project's own binary; we do not reimplement any store protocol.

## Consequences

- Positive: a user reaches a working Epic/Amazon/GOG store without a terminal or
  the AUR, which is the whole point of the launcher (and the only path that works
  from the couch).
- Positive: the fetch reuses ADR-0024's one download path
  (`mods::release::PinnedRelease`) and `platform::proton_update`'s exact shape, so
  there is not a second verify/report pipeline to keep honest.
- Positive: a Steam-only install stays lean — nothing is downloaded until the
  user asks.
- Negative: a first-use download is network-dependent and user-visible; a failed
  or interrupted fetch is a real state that must be shown and offered a retry,
  never hidden behind a half-present tool.
- Negative: a new upstream tool release needs a new shipped pin, so tooling can
  lag upstream until PitaGames ships.
- Follow-up: GOG's sign-in and library listing still need `lgogdownloader` from
  the package manager, and `gogdl` still needs `python3`; both are documented
  dependencies, not launcher responsibilities.

## Alternatives considered

- **Leave the tools to the package manager (ADR-0030 as originally read).**
  Rejected — it makes the couch/console path impossible and sends the user to a
  terminal, which this launcher exists to avoid.
- **Bundle prebuilt tool binaries in the package, or host a mirror.** Rejected —
  redistribution of upstream artifacts, and a maintenance burden the launcher
  does not want; the pin + fetch keeps us at arm's length.
- **Build `lgogdownloader` from source at install time.** Rejected — it needs a
  full toolchain and shared libraries at runtime; a package dependency is the
  honest answer, and GOG's own games still run through `gogdl`.
- **Trust the GitHub API's own digest instead of shipping one.** Rejected by
  ADR-0024: a host that contradicts its own published digest is not installed
  from, and a digest fetched alongside the artifact is not an anchor.
- **Download automatically at first launch.** Rejected — an opt-in, explicit
  action is the rule (user story 6); nothing is fetched or executed behind the
  user's back.

## References

- spec #59 (the `docs/m2-store-tools.md` slice doc arrives with ticket #64).
- `docs/adr/0024` (pinned releases; never redistribute), `docs/adr/0030`
  (superseded here for store CLIs only), `docs/adr/0012` (GOG's two CLIs).
- plan §4 *Store layer*, §8 *Storage* (`tools/`), §10 *Packaging* (the
  `lgogdownloader` optdepends note).
- `crates/stores/src/tools.rs`, `crates/stores/data/store-tools.toml`.
