# ADR-0032: The display name is "Pita Launcher"; identifiers stay `pitagames`

- **Status:** Accepted (extends ADR-0002)
- **Date:** 2026-11-28
- **Deciders:** julienpohie
- **Source:** spec #46 (branding), ticket #49; `AGENTS.md`; ADR-0002

## Context

ADR-0002 fixed one name for the product: **PitaGames**, with every identifier —
the binaries, the XDG directory, the package and the AppStream ID — derived from
it. The UI, the window title and the menu entry consequently read "PitaGames".

A designer then produced a **Pita Launcher** mascot, and "Pita Launcher" is the
name the product should show a user. Changing every identifier to match would be
breaking churn: `pitagames` is in the XDG directory, the three binary names,
Steam launch options, the package (`pitagames-git`), the desktop file
(`pitagames.desktop`) and the AppStream ID (`io.github.pitapony.PitaGames`).

The mark itself is a **raster** (the designer's mascot; no vector exists), which
also decides how the packaged theme icon has to work.

## Decision

**Split the display name from the identifiers.**

- The **display name** is **Pita Launcher**. Every string a user reads says
  "Pita Launcher":
  - the UI copy (`crates/core/data/i18n/en.toml`, `app.name` and friends),
  - the window title and the tray tooltip (both `t("app.name")`),
  - the generated `.desktop` `Name=` (`crates/core/src/desktop.rs`), and the
    console session's `Name=`/`Comment=`/unit `Description=` (`session.rs`),
  - the AppStream `<name>` (and the prose in `<description>`).
- **Every identifier stays `pitagames`.** Unchanged: the XDG directory
  `pitagames`, the binaries `pitagames` / `pitagames-cli` / `pitagames-shim`,
  the package `pitagames` and the AUR package `pitagames-git`, the desktop file
  `pitagames.desktop`, and the AppStream `<id>` `io.github.pitapony.PitaGames`.
  `GenericName=Game launcher` is unchanged.
- **The mark is one raster, referenced three ways.** The shipped PNG
  (`assets/branding/pita-launcher-mascot-256.png`) is (a) embedded into
  `packaging/pitagames.svg` as a data URL so `Icon=pitagames` still resolves
  under `hicolor/scalable/apps/pitagames.svg`, and (b) embedded in
  `crates/app` (`include_bytes!`) and decoded to RGBA for the window and tray
  icons. The paint-in-code icon (`app::icon`'s old tile-and-triangle) is gone.
- **The accent token becomes the logo pink.** `design::ACCENT` is `#f78f9f`
  (was a steel blue), and it still clears the 4.5:1 AA gate on the card.

## Consequences

- Positive: one user-visible name, no identifier churn, and a single icon source
  for the menu, the window and the tray.
- The project/`crates/`/docs still say "PitaGames" where they name the *project*
  rather than the *product shown to a user*; a doc that quotes generated output
  (a `.desktop` body, the login-session label) must use "Pita Launcher".
- `crates/app` gains an `image` (PNG) dependency to decode the embedded raster.
  The decode is cached in a `OnceLock`, and a test pins the embedded PNG's size.
- The theme icon is a raster-in-SVG; an icon theme that cannot render a data URL
  would show the missing-icon placeholder. `packaging/embed-icon.sh` regenerates
  the SVG from the PNG so the two cannot drift.

## Alternatives considered

- **Rename the identifiers to `pita-launcher`.** Rejected — breaking churn
  across paths, launch options, the package and the AppStream ID, for a name a
  user only reads.
- **Keep the display name "PitaGames".** Rejected — the mascot is a Pita
  Launcher, and the spec asks for the branded name in the UI.
- **Ship the PNG into `hicolor/<n>x<n>/apps/` and drop the SVG.** Viable, but
  the release contract pins `/usr/share/icons/hicolor/scalable/apps/pitagames.svg`
  (`core::release::INSTALL_PATHS`), so the data-URL wrapper keeps the install
  layout and both PKGBUILDs unchanged.
- **Paint the mascot in code.** There is no vector to paint from.

## References

- ADR-0002 — product name and identifiers (the decision this extends).
- `AGENTS.md` — the identifier rule and the renderer boundary.
- `crates/core/src/design.rs` — the palette and the AA contrast gate.
- `crates/app/src/icon.rs`, `packaging/pitagames.svg`, `packaging/embed-icon.sh`.
- `docs/m1-desktop-integration.md`, `docs/m1-packaging.md` — the entry/icon docs.
