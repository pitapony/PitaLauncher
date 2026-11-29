# v1-closeout — the startup splash (`crates/app/src/splash.rs` + `crates/app/src/splash_view.rs`)

Status: implemented; `crates/app` builds, lints and tests in `archlinux:latest`
(**350** tests) and an Xvfb smoke run rendered the splash over the library and
suppressed it under `--safe-mode`. Not yet seen on a real machine (`ADR-0004`).

## Why this slice exists

The branding pass (`ADR-0032`, #49) gave the app the **Pita Launcher** display
name, the mascot icon and the accent-pink palette, but nothing *greets* the user:
the window opens straight onto the library, which for the first fraction of a
second is still the "Scanning Steam libraries…" placeholder while the scan and
the SQLite sync run. The splash fills that gap with the brand and then gets out
of the way.

It is the fourth and last piece of the branding/splash work in spec #46 (the
parent of this ticket): the name, the icon, the accent, and the greeting.

The plan and the acceptance criteria fix three things:

> a small framework-free model plus a thin RSX view, shown briefly (≤ ~1 s) as an
> **overlay while the library loads**, animation-free, suppressed under
> `--safe-mode` / `reduce_animations`, and never adding latency to the first
> painted library.

## What ships

### `crates/app/src/splash.rs` — the model, framework-free

The same shape as `app::handoff` / `app::overlay`: the model answers only *is the
splash on screen*, and `App` owns the clock, the signal and the RSX.

- `Splash::new(safe_mode, reduce_animations)` — either flag **suppresses** the
  splash. Safe mode already forces `reduce_animations` in `main`, but the model
  honours both directly so the safe-mode rule has its own test rather than
  depending on the shell's default.
- `visible()` — the one question the view asks. Visible until dismissed, never in
  a suppressed run.
- `dismiss()` — idempotent; the library landing and the cap can both fire and
  neither wins a race.
- `SPLASH_DURATION` — **900 ms**. The app dismisses the splash when the library's
  first paint lands *or* the cap elapses, whichever is first, so the user is
  never blocked and the greeting never outstays ~1 s.

Seven unit tests cover: a plain run shows it; safe mode suppresses it; reduced
animations suppress it; dismissing hides it; a dismissed splash stays dismissed;
a suppressed splash is never visible; the budget is non-zero and ≤ 1 s.

### `crates/app/src/splash_view.rs` — the overlay

A fixed, full-window backdrop drawn as the **last child** of the app root, so it
covers the library while the scan finishes and uncovers it the instant it is
dismissed. The grid is already painted underneath, so the splash adds **no
latency** to the cold-start budget (`crate::perf`): `mark_first_paint` fires from
the grid regardless of what is on top.

The wordmark reads `--text-title` and the "Scanning libraries…" line reuses the
library screen's own copy (`library.scanning`), so the 10-foot console shell's
scale and the wording both come from the design tokens and the i18n catalog
rather than a second table. There is **no motion** — the `no_screen_ships_motion`
guard in `shell.rs` keeps it static — so a run that asked for less motion loses
nothing by suppressing it.

### The brand mark: drawn inline, and why not the raster

The brand asset is a **raster** (`assets/branding/pita-launcher-mascot-*.png`,
supplied in #49): the designer's mascot, an ornate sticker of a dog with
headphones and a controller, with no vector source. Drawn *inline* (the renderer
boundary forbids `file://` and base64-inlined art), a faithful copy of that
illustration is not a "small mark" — it is dozens of bezier paths, and it would
either be an unfaithful imitation or a second copy of the art to keep in sync.

The two faithful options for a raster are:

1. **Serve it** through the token-guarded loopback server `crates/art` owns — the
   "art is served, not inlined" path; or
2. **Draw a small inline SVG mark** plus the wordmark in the design tokens' type.

This surface takes **(2)**. A splash lives for at most ~1 s, is dismissed on its
own, and must add no latency; serving the raster would make it depend on the art
pipeline being up (the art server starts in the *asynchronous* bootstrap, which
may land after the first frame), so the mascot would pop in behind a placeholder
— a visible flicker on the one surface whose whole job is to appear instantly. An
inline mark paints on the first frame with no dependency, no cache write and no
round trip.

The mark is the mascot's own motif — the accent-pink heart it holds on its
controller — inside a card ring, drawn with the same tokens the rest of the UI
uses (`pitagames_core::design::ACCENT` / `CARD`, and `--bg` from the root style).
The SVG is decorative (`aria-hidden`); the wordmark beside it carries the name.

### The wiring (`crates/app/src/main.rs`)

- The `Splash` signal is seeded from `ShellStart`'s `safe_mode` and
  `display.reduce_animations`.
- A `use_future` sleeps `SPLASH_DURATION` and dismisses; a suppressed run arms no
  timer and logs `splash suppressed (safe mode / reduced animations)` once.
- A `use_effect` dismisses the moment `library_state` becomes `Some`, so a fast
  scan skips the greeting early instead of pinning it to the cap. The `visible`
  guard keeps the write from re-triggering the effect.
- The overlay is rendered last, only while `splash.read().visible()`.

## Verification

- **Host** (macOS): `cargo test -p pitagames-core` (**177** passed — including the
  i18n source scan, which reads the new `crates/app/src/splash_view.rs` `t("…")`
  calls and proves they exist in the catalog and add no unused entries);
  `cargo clippy -p pitagames-core --all-targets -- -D warnings` and
  `cargo fmt --all -- --check` are clean.
- **Container** (`archlinux:latest`, `CARGO_TARGET_DIR=/work/target-arch`):
  `cargo test -p pitagames` → **350** passed / 0 failed (7 new in `splash`);
  `cargo clippy -p pitagames --all-targets -- -D warnings` clean;
  `cargo fmt --all -- --check` clean.
- **Xvfb smoke** (`target-arch/splash-smoke.sh`, in the same image): a 4000-game
  fixture, `Xvfb :99`, `dbus-run-session`,
  `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`, then a screenshot burst. A frame
  shows the splash over the library (`target-arch/splash.png`): the accent ring,
  the heart, the wordmark and "Scanning libraries…". A later frame shows the
  library (`target-arch/splash-library.png`).
- **Safe-mode smoke** (`target-arch/splash-safe-smoke.sh`): `pitagames --safe-mode`
  logs `[pitagames] splash suppressed (safe mode / reduced animations)` and the
  burst shows the library directly with **no** splash frame
  (`target-arch/splash-safe-mode.png`).

## Known limits

- **The mascot itself is not shown.** Only a raster of it exists, so the splash
  draws the inline mark described above (decision 2). If a vector mascot is ever
  produced, the mark can be replaced with it directly.
- **A slow first composite can compress the visible window.** The Xvfb container
  takes on the order of a second to composite the webview's first frame, while
  `SPLASH_DURATION` is counted from the first render; the splash is therefore
  photographed on a single frame there. On hardware the render-to-paint gap is a
  few milliseconds and the splash shows for its full budget or until the library
  lands, whichever is first.
- **Not validated on hardware / a TV.** `ADR-0004`: the splash and its 10-foot
  scale are only proven in the container so far.
