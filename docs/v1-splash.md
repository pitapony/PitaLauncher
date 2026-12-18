# v1-closeout — the startup splash (`crates/app/src/splash.rs` + `crates/app/src/splash_view.rs`)

Status: implemented; `crates/app` builds, lints and tests in the container and
the Xvfb smoke run renders the splash over the library and suppresses it under
`--safe-mode`. Not yet seen on a real machine (`ADR-0004`).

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

> a small framework-free model plus a thin RSX view, shown briefly as an
> **overlay while the library loads**, animation-free, suppressed under
> `--safe-mode` / `reduce_animations`, and never adding latency to the first
> painted library.

The approved design is the Penpot `Splash screen` file (project `PitaLauncher`,
1920×1080 board): a cream squircle sticker badge with the full-body mascot
cut-out and a 4 px pink ring, the Fredoka SemiBold wordmark "Pita Launcher",
the muted status line "Scanning libraries…", and a 320 px progress track with a
40 % pink fill and a heart knob at the fill's end. Flat surfaces, no motion.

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
- `note_library_ready()` — marks the library's first paint as landed; dismisses
  only when the minimum visible time has also elapsed.
- `note_min_elapsed()` — marks `SPLASH_MIN_DURATION` as elapsed; dismisses only
  when the library has also landed.
- `dismiss()` — idempotent; the cap and the conditional dismissal can both fire
  and neither wins a race.
- `SPLASH_MIN_DURATION` — **1.5 s**. A fast scan cannot flash the greeting away
  before it can be read.
- `SPLASH_DURATION` — **2.5 s**. The cap: a slow scan never makes the greeting
  the thing the user is waiting on, and the grid is already painted underneath.
- The design geometry (badge 384² radius 80 ring 4, mascot 277×336, wordmark
  442×79, track 320×8 at 40 %, knob 32², gaps 48/32/16) lives here as constants
  with a test fixing the knob on the fill end.

Ten unit tests cover: a plain run shows it; safe mode suppresses it; reduced
animations suppress it; dismissing hides it; a dismissed splash stays dismissed;
a suppressed splash is never visible; a fast landing waits for the minimum; a
landing after the minimum dismisses immediately; a slow scan is capped; the
budget is seen (≥ 1.2 s) and capped (≤ 3 s).

### `crates/app/src/splash_view.rs` — the overlay

A fixed, full-window backdrop drawn as the **last child** of the app root, so it
covers the library while the scan finishes and uncovers it the instant it is
dismissed. The grid is already painted underneath, so the splash adds **no
latency** to the cold-start budget (`crate::perf`): `mark_first_paint` fires from
the grid regardless of what is on top.

The overlay is the approved Penpot layout: outer column gap 48, hero gap 32,
loading column gap 16 and width 320, vertical padding scaled from the design's
96 px inset. Colours come from `pitagames_core::design` (`SPLASH_BACKGROUND`,
`BRAND_STICKER`, `SPLASH_ACCENT`, `SPLASH_TEXT_MUTED`, `RAISED`, `TEXT`) and
are contrast-tested next to the rest of the palette. The status line is the
catalog's `library.scanning` text in the body font stack (Nunito with a system
sans fallback). There is **no motion** — the `no_screen_ships_motion` guard in
`shell.rs` keeps it static — so a run that asked for less motion loses nothing
by suppressing it.

### The mascot: served through the loopback server, pre-started before the window

The full-body mascot is a raster with no vector source
(`assets/branding/pita-launcher-mascot-full.png`, the cut-out of the designer's
illustration with transparent background). The renderer boundary forbids
`file://` and base64-inlined art, so it takes the same path as game art:

- `pitagames_art::brand` embeds the PNG, decodes it, encodes it lossless WebP
  and writes it to the art cache under the reserved source key
  `brand://pita-launcher/splash-mascot` and `ArtSize::Brand` (578×700, suffix
  `-brand`). The loopback server serves it at the usual token-guarded
  `http://127.0.0.1:<port>/<token>/<sha256>-brand.webp` URL; the random token
  still guards it and a forged token gets 404.
- The art pipeline used to start asynchronously in `pumps::bootstrap`, after
  the first frame, which would have made the mascot pop in behind a placeholder
  on the one surface whose job is to appear instantly. `main::run_gui` now
  builds a one-worker tokio runtime and starts `ArtContext` (cache, server,
  mascot encode, HTTP client) **before** `LaunchBuilder::launch`, handing it to
  the app as `art::BootArt` through Dioxus context. The window's splash reads
  the mascot URL from that context on its first render; the async bootstrap
  reuses the same context instead of binding a second server. If art startup
  failed, the error is still recorded as a library metadata warning, and the
  badge falls back to the heart motif instead of looking broken.

### The wordmark: outlined Fredoka, not a webfont

No webfont can load in this build: a `<style>` element in RSX is ignored and
the renderer boundary rules out injecting CSS from JavaScript, so `@font-face`
is unavailable. The wordmark is a fixed brand mark, so "Pita Launcher" travels
as an inline SVG outline generated from Fredoka SemiBold at 72 px with the
design's letter-spacing (−1 px) and baseline, in the exact 442×79 box
(`crates/app/src/splash_wordmark.rs`). The SVG carries `role="img"` and
`aria-label` from the catalog's `app.name`, so assistive technology announces
the name. The live status line remains real, translated text.

### The wiring (`crates/app/src/main.rs`)

- The `Splash` signal is seeded from `ShellStart`'s `safe_mode` and
  `display.reduce_animations`.
- One `use_future` sleeps `SPLASH_MIN_DURATION` and calls `note_min_elapsed()`;
  another sleeps `SPLASH_DURATION` and calls `dismiss()`. A suppressed run arms
  neither timer and logs `splash suppressed (safe mode / reduced animations)`
  once.
- A `use_effect` calls `note_library_ready()` the moment `library_state` becomes
  `Some`; a fast scan then dismisses at the minimum, a slow scan at the cap.
  The `library_landed` guard keeps the write from re-triggering the effect.
- The overlay is rendered last, only while `splash.read().visible()`, with the
  mascot URL prepared before launch.

## Verification

- **Host** (macOS): pure-crate tests (`pitagames-core`, `pitagames-art`, …)
  pass, including the new brand-asset tests (embedded portrait is 578×700 RGBA,
  preparation writes a decodable WebP to the `-brand` key, the server serves it
  under the token and rejects a forged token) and the palette contrast tests.
  `cargo clippy` and `cargo fmt --all -- --check` are clean.
- **Container** (`archlinux:latest` / `pitagames-arch-dev`,
  `CARGO_TARGET_DIR=/work/target-arch`): `cargo test -p pitagames` passes;
  `cargo clippy -p pitagames --all-targets -- -D warnings` and `cargo fmt --all
  -- --check` are clean.
- **Xvfb smoke** (`Xvfb :99`, `dbus-run-session`,
  `WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1`): a frame shows the splash over
  the library — the cream sticker badge with the full-body mascot and pink ring,
  the outlined wordmark and "Scanning libraries…" over the track and heart knob
  — and a later frame shows the library. A safe-mode run logs
  `[pitagames] splash suppressed (safe mode / reduced animations)` and shows the
  library directly with no splash frame.

## Known limits

- **A slow first composite can compress the visible window.** The Xvfb container
  takes on the order of a second to composite the webview's first frame, while
  the minimum timer is counted from the first render; on hardware the
  render-to-paint gap is a few milliseconds. The minimum was raised from 900 ms
  (which made the splash a flash) to 1.5 s and the cap to 2.5 s so the greeting
  is actually seen without gating the library.
- **The status line uses a fallback face unless Nunito is installed.** The
  wordmark is outlined and exact; the live, translated status text cannot be
  outlined and no @font-face is possible, so it requests Nunito and falls back
  to the system sans.
- **Not validated on hardware / a TV.** `ADR-0004`: the splash and its 10-foot
  scale are only proven in the container so far.
