# PitaGames console mode — the couch reference

> **Not tested on a TV.** No TV is attached to either in-house machine (ADR-0004).
> Everything here is verified on 1080p/4K **monitor proxies** and with a keyboard
> standing in for a pad; overscan, 10-foot readability and couch-distance focus
> return ship marked *not tested on a TV* until a community tester runs the
> checklist at the end of this document.

Console mode is the controller-first shell. It is the **same data and the same
routes** as the windowed desktop shell — `View::Library`, `View::Detail`,
`View::Home` and the rest — with 10-foot chrome: an undecorated fullscreen
window, larger type and hit areas, a passive destination strip instead of a
pointer nav, a d-pad-driven filter chip row, a full-bleed game page and an
auto-hidden cursor. It is built to be operable **with a pad alone, no pointer**.

The implementation is documented per slice under `docs/m2.5-*.md`; the
console-library slice is `docs/m2.5-console-library.md`.

## Entering and leaving

| Way in / out | How |
|---|---|
| Command line | `pitagames --console` (the desktop shell is `--desktop`) |
| Persisted start mode | `[ui] start_mode = "console"` in `<config>/pitagames/config.toml` |
| Pad | the `Guide` button (`Mode`) toggles the shell from anywhere |
| Keyboard | `F11` toggles the shell from anywhere |

The switch reconfigures the live window (`set_fullscreen`, `set_decorations`,
`set_maximized`) and remembers the shell; it never restarts the process. Entering
the console shell lands on the couch **Home**; leaving it returns to the Library
grid (a screen other than Home is left alone, so a pointer user is not thrown out
of it). `Esc` is **Back** — it clears a filter or leaves a screen, it does not
leave console mode. The windowed shell is still decorated; frameless desktop
chrome needs custom close/minimize controls and is deferred.

## Controls (the built-in layouts)

Every screen reacts to the closed 12-value `Action` set, never to a raw glyph, so
a remap changes the control without touching a screen. The two built-in layouts:

| Action | Gamepad | Keyboard | What it does |
|---|---|---|---|
| Navigate | d-pad **or** left stick | arrows **or** `W`/`A`/`S`/`D` | move focus one cell |
| Confirm | `A` (south) | `Enter` / `Space` | activate the focused item |
| Back | `B` (east) | `Esc` | clear a filter / leave the screen |
| Search | `Y` (north) | `F` | open the on-screen keyboard |
| Menu | `Start` | `M` | open the console overlay |
| Guide | `Mode` | `F11` | toggle the desktop/console shell |
| Tab next | `RB` | `Tab` / `E` | cycle to the next destination |
| Tab prev | `LB` | `Q` | cycle to the previous destination |
| Context | `X` (west) | — | reserved; no screen consumes it yet |

Only navigation and tab switching repeat while held (400 ms delay, then 80 ms
interval); `Confirm`/`Back` stay one action so a stuck button cannot walk through
a stack of screens. A stick uses a radial deadzone and resolves to a single
dominant direction, so a diagonal pushes one cell.

The footer **hint row** names the actions the current screen offers, using the
glyphs of the **device used last** — the pad's `A`/`B`/`Y`/`Start`/`Guide` while a
pad is active, `Enter`/`Esc`/`F`/`M`/`F11` otherwise — and the pointer is hidden
after two seconds of pad-only input. A remap changes the row with no second
table. The console **game page** narrows the row to its own words: `Play`,
`Overlay`, `Back`.

## Remapping

A controller-only launcher cannot ask the user to edit a TOML file, so every
binding is changeable from the couch on the **Controls** screen (`Tab` to it, or
the desktop nav pill):

- The list picks a device (the keyboard, then each connected pad by name) and
  shows every `Action` with its current bindings, then **Reset all**, **Save**
  and **Discard**.
- Opening an action shows a rebind and a remove per binding slot, plus **Add
  binding** and **Reset action**.
- A rebind **asks for the next control you press** rather than offering a list of
  buttons, because the map may not know a button yet. A control of the wrong kind
  (a key while editing a pad, a button while editing the keyboard) is refused
  with a message. An accepted control is stolen from every other action, so one
  control never drives two actions.
- **Save** writes `input.toml` (`<config>/pitagames/input.toml`) and applies the
  new maps to the running pumps immediately; **Discard** reloads the stored map.

Pads are keyed by their SDL GUID, so a remap survives a replug. Only overrides
are stored: a device that matches its built-in layout writes nothing. The feel
numbers (deadzone, repeat delay/interval) are pointer-only number fields today —
a pad cannot type a number, so tuning them waits on a couch-numeric surface.
`Back` cancels a pending capture, which is why `Back` itself cannot be captured
into another action by pressing it (it can still be rebound, removed and reset).

## Controller permissions

Pad access normally comes from logind's `uaccess` tag on `/dev/input/event*`.
When the platform does not hand the node to the user — the user is not in the
`input` group, or the ACL was never applied — the Controls screen shows one line
naming the fix, instead of the pad silently doing nothing:

> A controller is present but the launcher may not read it. Add your user to the
> input group: `sudo usermod -aG input $USER` — then log out and back in.

The probe only ever opens a node read-only, so a running game keeps receiving
input; the launcher never `EVIOCGRAB`s. It stays quiet when a node is readable or
when there is no controller at all, so a working pad never trips it. Details in
`docs/m2.5-pad-permission.md`.

## The console top bar and `Tab`

The console shell mounts **no text field**. Where the desktop header has a search
box, the console header draws a **passive destination strip** — every top-level
destination (`Home`, `Library`, `Downloads`, `History`, `Stores`, `Account`,
`Controls`, `Logs`) in the desktop pill order, with the current one highlighted.
The strip is an indicator, not a control: it is not focusable, has no hover rule
and never enters a focus graph, so it cannot become a focus trap.

`Tab` (`E` is a second binding) and `Q` cycle the view through the destinations
directly and wrap at the ends; the strip and the ring read **one** list
(`navigation::DESTINATIONS`), so a `Tab` step can never land on a screen the
strip does not show. Every destination stays reachable — nothing is stranded in
console mode. The detail page is not a destination: a `Tab` step off it lands on
the first (forward) or last (backward) destination.

## The Library: the filter chip row

The Library is a full-screen **10-foot tile grid** (larger tiles than the desktop
grid — `320 px` vs `220 px` minimum, so fewer, bigger cards at 1080p). Above the
grid sits a **d-pad-driven chip row**:

```
[Installed] [Updates] [Steam] [Epic] [Amazon] [GOG] [Local] [Sort: Title]
```

- **Installed** keeps only games whose files are on disk.
- **Updates** keeps only games that need an update or verification — the *same*
  list the store-status screen reports (`stores::status::updates`). This is the
  chip that used to be called "verified"; see the vocabulary note below.
- **Store chips** are shown only for stores that actually have a game, in product
  order (Steam, Epic, Amazon, GOG, Local). They **multi-select**: pick Epic and
  GOG together. Selecting none means every store.
- **Sort** cycles `Title` (A–Z), `Playtime` (most first), `Recent` (newest
  first); its label always names the current mode, and it reorders rather than
  narrows.

The chips and the tiles are **one ragged focus space**: the chips are the top row
(wrapping onto more lines when the window is narrow) and the tiles begin on the
row after the last chip row, so `Up` from the top tile reaches the chips and
`Down` from the chips reaches the tiles — with no trap and no unreachable chip.
`Confirm` on a focused chip toggles it; `Confirm` on a tile opens its game page.

- **Back clears before it leaves.** A couch player who filtered down and pressed
  `Back` means "undo the filter", so a narrowing filter (query, store subset,
  Installed, Updates) is cleared first; a second `Back` leaves to the Home. A
  `Sort` on its own is not a narrowing filter, so `Back` leaves without
  disturbing the order.
- **The filtered-empty state teaches the way out**: "Nothing matches the current
  filters. Press Back to clear them." (naming the query when there is one).
- **Search** opens the on-screen keyboard (bottom sheet) on the Library *and* the
  Home. A search started on the Home commits the query and lands on the Library
  so the matches are shown immediately. The sheet is walked by the same focus
  graph: a direction moves the key ring, `Confirm` types, and `Back` cancels.

The **same chip row and sort** are drawn in the windowed Library, over the same
`LibraryFilter` model, so filtering behaves identically in both shells. The
desktop shell additionally keeps its text `<input>`; the console shell does not.
Filters live in memory only: they survive a view switch and a shell toggle within
a session and reset on restart.

## The game page

Opening a game shows a **full-bleed hero** — the game's art behind a legibility
gradient, its title, its meta line and its one primary action. The page shows
**only true badges**; a fact it does not have is an absent badge, not a
placeholder:

| Badge | When | Tone |
|---|---|---|
| Store | always | neutral |
| Install / Update / Not installed | always (the install state word) | neutral for a plain install, amber otherwise |
| Easy Anti-Cheat / BattlEye | only when the game is actually protected (a marker on disk or the compat DB) | **danger-red**, loud |
| Forced Proton build | only for a Steam row Steam is pinned to a `CompatToolMapping` | amber |

The **primary action** is one press: **Play** when the game can play and its
store can launch it, **Install** when its files are missing and its store has an
installer (Steam or one of the CLI stores), else a sentence explaining why it
cannot start. An **update waiting does not block play** — an installed game still
shows Play, and the amber **Update** badge is what says an update exists. A button
wears the **action** verb (`Install` / `Update`) while the badge wears the
**state** word (`Not installed` / `Update` / `Installed`) — two presentations of
one fact, so they cannot disagree. The **existing detail panels** (Profiles,
Runtime, Diagnostics, resolved Command, Recent launches) are kept **below the
fold**, so nothing becomes unreachable from a controller.

The footer cheat-sheet on the game page names the page's own actions —
`Play`, `Overlay`, `Back` — in the last device's glyphs.

## The overlay

`Menu` (`Start` / `M`) opens the **console overlay** from any screen: **Resume**,
the running/open game's **Game details** and (Steam) **Store page**, **Exit
console mode** / **Enter console mode**, and the power rows (**Suspend**,
**Restart**, **Shut down**) — enabled in the console session
(`PITAGAMES_SESSION=1`, over logind) and disabled off it. In the session a fourth
row, **Exit to desktop**, ends the gamescope session (`loginctl
terminate-session`), so the next login returns to it. It also carries the
connected controller and its battery and the local clock. It is a modal: the pumps
route every action into it while it is open, `Back`/`Menu`/`Guide` closes it, and
the screen beneath keeps its focus and scroll. See `docs/m2.5-overlay.md`,
`docs/v1.1-power.md` and `docs/v1.1-session.md`.

## The launch hand-off

Starting a supervised (non-Steam) game from the console shell **hides the
window** and pauses the input pumps while the game runs; when the game exits the
window is shown again and focus is requested. If the compositor refuses focus, a
"game ended — press Guide" badge appears on the next focus, and the first `Guide`
press dismisses it rather than switching shells. This is what makes "launch it,
quit it and land back in console mode" true. See `docs/m2.5-handoff.md`.

## Safe mode

If the GPU cannot composite WebKitGTK's fast path, the window can come up black —
a window the user cannot see is a window they cannot close. Safe mode is the way
in that does not need the GPU:

- **Three ways in, ORed together**: `--safe-mode` (this run),
  `[ui] safe_mode = true` in `config.toml` (sticks), and
  `PITAGAMES_SAFE_MODE=1` (what the supervisor sets when it retries).
- It sets `WEBKIT_DISABLE_DMABUF_RENDERER=1` before WebKit starts and shows a
  `Safe mode` chip in the header explaining how to leave it.
- **Auto-retry**: the launcher is a supervisor process plus a GUI child; a child
  that dies *before* its first render (the DMABUF failure) is retried once in
  safe mode, and a crash *after* it is restarted up to three times. A black screen
  with no keyboard is not acceptable, so there is always a way back.
- Safe mode's "animations and blur off" holds **by construction**: there is no
  live `animation`, `transition`, `backdrop-filter` or `scroll-behavior` anywhere
  in `crates/app/src`, enforced by a source test rather than a stylesheet this
  Dioxus build would ignore.

See `docs/m2.5-safe-mode.md` and ADR-0007.

## Vocabulary: "Updates" vs "verified"

The chip word **Updates** is *not* the compat-DB claim **verified**, and neither
is the store `verify` command. They are three different things:

- **Updates** (the chip) — *this game needs attention*: an update is available
  (a Steam `InstallPhase::UpdateAvailable`) or the store tagged it
  `needs-verification`. Backed by `stores::status::updates`.
- **verified** (compat DB) — the *anti-cheat / compatibility claim* curated in
  `compat/*.toml`.
- **verify** (store command) — the store CLI's own file-integrity **repair**
  (`legendary verify`, `nile verify`, `gogdl repair`).

## The plan's names

The plan's **"console library grid"** is `View::Library` and its **"console game
page"** is `View::Detail` — there is no separate console screen set (ADR-0022: a
second set "duplicates every screen and drifts"). A `Shell` branch renders the
console chrome over the same routes.

## TV checklist (not yet run)

Hand this to a tester with a TV. Every line is unverified until it is checked
here; record the result beside it. The full beta walk — clean install to a
launched game, including this console path — is [`docs/beta-testing.md`](beta-testing.md).

The checklist has two halves. The first is **in-app console mode**
(`pitagames --console`, or `F11`/`Guide`): the couch shell on an ordinary
desktop session. The second is the **console session** — `Pita Launcher (console)`
picked at the login screen, `gamescope` owning the output (`docs/v1.1-session.md`).
The session is the TV path proper; run both, then the **EAC entry** block if a
protected game is installed.

**Setup — in-app console mode**

- [ ] `pitagames --console` on the target machine, a pad connected by USB or
      Bluetooth, no mouse or keyboard attached.
- [ ] The window is fullscreen and undecorated; nothing is cut off at the edges
      (overscan). If it is, raise `[ui.display] safe_area_pct` in
      `~/.config/pitagames/config.toml`.

**Reading at couch distance (≈ 2–3 m)**

- [ ] Titles, captions and badges are legible without leaning in.
- [ ] The focus ring on the focused tile/chip/row is obvious at a glance.
- [ ] A protected game's anti-cheat badge is noticed **before** anyone enables
      injection.
- [ ] Contrast holds in a bright room and a dark room.

**Pad-only walk**

- [ ] On the Home: `Down` enters the shelves, `Left`/`Right` walk a shelf and it
      scrolls; `Confirm` on the hero and on a tile both open the game page.
- [ ] `Tab`/`Q` (or `LB`/`RB`) cycles every destination and wraps; the strip's
      highlight follows; nothing is stranded.
- [ ] On the Library: `Down` from the top tile row reaches the chip row; `Up`
      from the chips returns; every chip is reachable even when the row wraps.
- [ ] Toggling **Installed**, a store chip and **Sort** narrows/reorders the grid;
      `Back` clears the filter before it leaves.
- [ ] A query that matches nothing shows the "press Back to clear" message and
      `Back` recovers.
- [ ] `Search` opens the on-screen keyboard; a direction walks the key ring and
      `Confirm` types.
- [ ] On the game page: the footer names the controls; `Confirm` plays/installs.
- [ ] Launch a game: the window hides; on exit it comes back and focus returns.
      If the compositor refuses focus, the "game ended — press Guide" badge
      appears and `Guide` dismisses it.
- [ ] The cursor is hidden while only the pad is used, and returns on pointer
      motion.

**Overlay, remap and recovery**

- [ ] `Start` opens the overlay; `Resume` closes it; the controller and clock are
      correct; the power rows read as enabled in the console session and as
      "available in the console session" off it. **Do not press a power row unless
      you mean to suspend, restart or power off the machine.**
- [ ] On Controls, rebind one action by pressing the new control; `Save` applies
      it live and the footer hint updates; `Discard` reverts.
- [ ] Start once with `--safe-mode`: the window renders and the `Safe mode` chip
      shows.

**The console session (the login-screen path, `docs/v1.1-session.md`)**

- [ ] Pick **Pita Launcher (console)** in the display manager's session list. One
      `gamescope` takes the output fullscreen and starts the launcher's systemd
      unit (`pitagames --console --session`); a launched game renders in that one
      compositor — **no nested gamescope**.
- [ ] `pitagames-cli session` reports both generated files present and current;
      `pitagames-cli session --print` shows the exact `gamescope` argv the entry
      will run, built from `[ui.display.session]` in `config.toml`.
- [ ] **If the session comes up black or does not start**, these are the first
      checks:
  - [ ] `journalctl --user -u pitagames-session` — the unit's own log. It restarts
        on failure (`Restart=on-failure`), so an early crash shows here.
  - [ ] The unit must see gamescope's **`WAYLAND_DISPLAY`**. The entry starts the
        unit with `systemctl --user` *inside* gamescope, so the socket should be
        inherited; if the launcher cannot open a Wayland connection, confirm
        `WAYLAND_DISPLAY` and `XDG_RUNTIME_DIR` reached the unit
        (`systemctl --user show-environment`).
  - [ ] If the unit was written this boot and the display manager did not list it,
        run `systemctl --user daemon-reload` (newer systemd watches
        `~/.config/systemd/user`; older versions need the reload).
- [ ] **Resolution switching.** With `[ui.display.session]` unset (the default),
      gamescope uses the TV's **preferred mode** and nothing is pinned: change
      the TV's resolution or refresh and the session follows on the next login.
      Set `resolution = { width, height, refresh_hz }` to pin a mode and confirm
      the TV reports it; remove it to return to the preferred mode. A zero
      width/height is dropped with a warning rather than asked of gamescope.
- [ ] **HDR.** `[ui.display.session] hdr = true` adds `--hdr-enabled`. The TV's
      own HDR indicator should light and highlights should not look washed out;
      toggle it off to compare. A TV or cable mode without HDR shows none — that
      is not an error.
- [ ] **VRR / adaptive-sync.** `[ui.display.session] vrr = true` adds
      `--adaptive-sync`. With a VRR-capable TV and connection the TV's VRR
      indicator lights and panning shows no tearing; compare with it off. Without
      VRR hardware nothing changes — that is not an error.
- [ ] **Overscan and safe area.** The session's fullscreen has no desktop title
      bars; confirm nothing is cut off at the edges and that the launcher's own
      `[ui.display] safe_area_pct` margin is right. Raise `safe_area_pct` if the
      TV overscans.
- [ ] **Focus return in the session.** Launch a supervised game and exit it: the
      launcher returns **focused inside the same gamescope instance**, with no
      compositor restart and no second gamescope. The "game ended — press Guide"
      badge covers a compositor that refuses focus.
- [ ] **Monitor pick.** With two displays, `[ui.display] monitor = "HDMI-A-1"`
      (the connector name) makes the session prefer that output
      (`--prefer-output`).
- [ ] **Exit to desktop.** The overlay's *Exit to desktop* row ends the session
      (`loginctl terminate-session`); the next login returns to it.

**The EAC entry and the session**

Some games are protected by **Easy Anti-Cheat Linux v2**, which runs only from
the CachyOS **EAC entry** (the `linux-cachyos-eac` kernel plus the CachyOS-signed
systemd-boot) — see [`docs/eac-v2.md`](eac-v2.md) and ADR-0031.

- [ ] The console session boots into a **normal** entry by default, so an EAC v2
      game started from the session still needs the EAC entry: its game page shows
      the same "reboot into the EAC entry and play" guidance as the desktop shell.
      Rebooting ends the session (and the next login returns to it); relaunch the
      game once you are in the EAC entry.
- [ ] **PitaGames's own processes are user-space** — the launcher, WebKitGTK/GTK,
      Mesa and gamescope — so the launcher and the session run on the EAC entry;
      nothing in the session needs a kernel module, and `PITAGAMES_SESSION=1`
      still suppresses a per-game gamescope wrapper, so there is **no nested
      gamescope** there either.
- [ ] **DKMS modules do not load in the EAC entry.** The EAC kernel loads only
      modules signed when it was built, so NVIDIA, ZFS and r8125 must come from
      `linux-cachyos-eac-*` packages, and other DKMS modules (for example
      `virtualbox-host-dkms`) will not load there. The two validated in-house
      paths are AMD/Mesa and need no DKMS module; a machine that depends on a
      DKMS GPU driver (NVIDIA) may have no working display in the EAC entry.
- [ ] **Overlays.** The user-space overlays — gamescope itself and MangoHud —
      still work in the EAC entry; kernel-level overlays and mods do not.
- [ ] Run `pitagames-cli eac`: off the entry a protected game reads *EAC v2 &
      needs the EAC entry*; on the entry it reads *EAC v2 & ready*. Reproduce the
      game page's guidance from inside the session.

Report the results (pass/fail and any photo) back to the project so this document
can lose its "not tested on a TV" marker.
