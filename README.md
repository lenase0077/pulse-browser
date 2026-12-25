# Pulse Browser

An experimental Windows-first browser shell written in Rust. It uses the
installed Microsoft Edge WebView2 runtime to render websites; it is not a new
browser engine and is not ready for sensitive or daily browsing. The chrome
uses an original black-steel palette with one restrained red accent; no
third-party logos or proprietary assets.

## Run

Install Rust and the Microsoft Edge WebView2 Runtime, then run:

```powershell
cargo run
```

For debug-only UI live-reload (`src/chrome.html` and `src/start.html` reload on
save without recompiling Rust; release builds remain embedded and unchanged):

```powershell
.\scripts\dev-ui.ps1
```

Enter a web address or search term in the address bar. Automated checks:

```powershell
cargo test --all-targets
cargo clippy --all-targets -- -D warnings
cargo fmt --all -- --check
node tests\panel-exclusivity.cjs
```

`cargo test --all-targets` runs 158 tests. `node tests\panel-exclusivity.cjs`
checks panel exclusivity, IPC transitions, ARIA state, Escape and focus without
launching the app.

## Preview features and limitations

- Create, select, and close tabs. The last tab stays open.
- A local static start page is integrated at `https://pulse-home.localhost/`.
  It is not a search engine: it is compiled into the binary from
  `src/start.html`, has no scripts and no IPC, and makes no network request by
  itself. Searching from the address bar still uses DuckDuckGo and requires
  network access. The exact URL is used for new tabs and session fallback;
  legacy tabs already in a session file are retained unchanged. Raw and
  normalized internal-origin variants (encoded dots, Unicode dots, backslashes,
  explicit default ports, userinfo, paths, queries and lookalikes) are rejected
  unless the input is the exact home URL or its plain ASCII host form.
- The polished original gamer start page is currently delivered in the isolated
  `experiments/rune-shell` local home (`https://rune-home.localhost/`), not in
  production. The experiment's embedded page is static HTML with no scripts/IPC
  and no network of its own; production `src/start.html` is unchanged as of this
  slice. Production adoption is still pending.
- Open tabs and the active tab are restored from
  `%LOCALAPPDATA%\Pulse Browser\session.json`. This file contains browsing
  addresses, including any sensitive information in URL paths or queries.
- WebView2 stores cookies and other site data in
  `%LOCALAPPDATA%\Pulse Browser\WebView2`. Older previews used a profile next
  to the executable. That old profile is not deleted or migrated; sites may
  ask you to sign in again.
- Downloads and new windows are denied for now. New permission requests are
  denied. Startup is fail-closed with a 5s timeout: no remote page loads until
  the permission check completes, on error/timeout the app exits, and saved
  WebView2 ALLOW grants are reset to DENY before navigation (prior choices are
  changed). Independently verified: an isolated profile seeded with a
  notification ALLOW grant is denied before the first page and after restart.
  This is not a complete security guarantee; only notification permission is
  tested, not other permission types.
- Bookmarks: add/remove current `http`/`https` page, open saved item in current
  tab. Saving automatically captures the active page `<title>` (falling back to
  hostname when empty), and clicking the address-bar star opens a compact
  save/edit bar for title and folder. `%LOCALAPPDATA%\Pulse Browser\bookmarks.json`
  (ordered `url`, `title`, optional `folder`; **contains sensitive URLs**).
  Missing file = empty; malformed/invalid/duplicate or read error preserves file
  + disables writes + visible error. Save before commit.
- Right-side slide-in drawer: in Top layout mode, History (`Ctrl+H`), Downloads
  (`Ctrl+J`), and Customize & Performance (`Ctrl+,`) slide in from the right
  edge beside the web page inside a lazy child WebView (`pulse://localhost/drawer`)
  with a draggable left resize handle (`260px`–`640px`, double-click to reset to
  `360px`, persisted as `drawer_width` in `preferences.json`). Sidebar layout
  continues to render panels inline inside the sidebar.
- Local history: consent is session-only and defaults OFF on every launch.
  While enabled, successful `http`/`https` visits are recorded locally at
  `%LOCALAPPDATA%\Pulse Browser\history.json` as a normalized URL **including
  the query string**, with the fragment removed and a timestamp. Queries may
  contain sensitive data. Individual entries and all entries can be deleted
  from the History panel; disabling stops future recording without deleting
  stored entries. This is **not private mode**: WebView2 separately stores
  cookies/cache/site data in `%LOCALAPPDATA%\Pulse Browser\WebView2`. The
  in-app disclosure repeats these points before opt-in.
- Each page tab has a bounded navigation-proof tracker. If its internal safety
  cap is reached, recording for that tab stops safely and a persistent warning
  is shown for the active tab. The tab and its page are not recreated. Opening a
  new tab creates a fresh tracker, so this is not a silent permanent loss.
  Unit tests cover the cap, state and queued-event races; a GUI runtime cutoff
  smoke is still pending.
- The local start page is excluded from new bookmarks and new history records.
  Existing bookmark and history files are not rewritten, so any pre-existing
  entries are preserved rather than silently dropped.
- Bookmarks, History, Customize & Performance, Command Palette (`Ctrl+K`),
  Downloads (`Ctrl+J`), and Find in Page (`Ctrl+F`) share one native chrome
  panel slot, so panels are mutually exclusive. Find in Page uses a compact
  `52px` bar while full panels use `220px`; switching between panels never
  sends a transient `closed` that would shrink the native view.
- Layout & chrome ergonomics:
  - Slim top chrome (`38px` tab strip + `48px` toolbar = `86px` total).
  - Tool buttons (`Bookmarks`, `History`, `Customize`) sit on the right side
    of the address bar; navigation (`Back`, `Forward`, `Reload`) stays on the
    left.
    - Optional **Vertical Sidebar** mode (toggle inside **Customize -> Theme**
    or via Command Palette `Toggle vertical sidebar layout`, persisted in
    `preferences.json`). Uses the same single chrome WebView (0 extra
    WebView2 processes / 0 MB extra RAM).
  - Frameless custom titlebar fused directly into the tab strip (Top mode) or
    sidebar header (Sidebar mode), with native drag, double-click maximize,
    minimize/maximize/close buttons, rounded corners, drop shadow, inline SVG
    Pulse logo on the left of the navigation bar, and a matching procedural
    window/taskbar icon.
- Keyboard shortcuts: `Ctrl+K` Command Palette, `Ctrl+L` address bar, `Ctrl+T`
  new tab, `Ctrl+Shift+T` reopen closed tab, `Ctrl+W` close tab, `Ctrl+1..9`
  jump to tab, `Ctrl+Tab` / `Ctrl+Shift+Tab` cycle tabs, `Ctrl+D` Bookmarks,
  `Ctrl+H` History, `Ctrl+,` Customize & Performance, `Ctrl++`/`Ctrl+-`/`Ctrl+0`
  zoom, `Alt+Home` start page, middle-click tab to close, right-click tab for
  quick actions (duplicate, sleep, close others, close).
- Offline Speed Dial: the local start page renders up to 8 pinned bookmarks as
  zero-JS clickable tiles with HTML escaping (no scripts, no network).
- Search engine selector in **Customize & Performance**: `DuckDuckGo`, `Google`,
  `Brave`, or `Startpage`, persisted in `preferences.json`.
- **Pulse Shield**: powered by Brave's native **`adblock-rust`** (`adblock`
  0.14) engine with full uBlock Origin / EasyList / EasyPrivacy syntax,
  third-party and subframe (`$subdocument`) blocking, and per-site cosmetic CSS
  hiding (`##`). Media streams (e.g. YouTube video chunks), fonts, stylesheets,
  and websockets bypass the UI-thread filter for maximum speed. Click **Update
  uBlock lists** in **Customize -> Shield & RAM** to download official uBlock
  Origin, EasyList, EasyPrivacy, Overlays, and Peter Lowe lists and cache them
  as a binary FlatBuffer snapshot (`shield.dat`). Custom rules can be added in
  `%LOCALAPPDATA%\Pulse Browser\filters.txt`.
- Opt-in **New-tab links** and **Downloads** toggles in **Customize &
  Performance** (both default OFF for safety; enabled downloads save into
  `%USERPROFILE%\Downloads` with sanitized unique filenames).
- Optional **UI Sounds** (lazy Web Audio API micro-sounds, off by default) and
  event-driven GPU animations (respecting `prefers-reduced-motion`).
- One-click **Bookmark Importer** in **Customize & Performance**: auto-detects
  Opera GX, Opera, Chrome, Edge, and Brave bookmark JSON files (cookies and
  passwords are never read).
- Global in-window shortcuts (`src/accelerators.rs`): WebView2
  `AcceleratorKeyPressed` routes `Ctrl+T/W/L/K/F/J/D/H/R/,`, `Ctrl+Shift+T/N`,
  `Ctrl+1..9`, zoom, and `Alt+Left/Right/Home` even when a web page has focus.
- Per-site permissions (`%LOCALAPPDATA%\Pulse Browser\site_permissions.json`):
  default DENY; toggle Microphone, Camera, Location, and Notifications for the
  active origin inside **Customize & Performance**.
- Tab ergonomics: native **Find in Page (`Ctrl+F`)**, **Pinned tabs**,
  **drag-to-reorder tabs**, and **audio indicator / 1-click mute**.
- **Downloads panel (`Ctrl+J`)**: tracks session downloads with **Open**,
  **Folder**, and **Clear** actions.
- **Private tabs (`Ctrl+Shift+N`)**: isolated WebView2 incognito tabs excluded
  from session persistence, history, and reopen-closed-tab.
- **Update Shield**: opt-in button in **Customize & Performance** to download
  an updated EasyList/AdBlockPlus host list into `filters.txt` and reload
  Pulse Shield live.
- Real **Favicons** in tabs and bookmark chips (fetched as capped PNG data
  URIs from WebView2 `FaviconChanged` with monogram fallback).
- **Persistent Bookmarks Bar**, **folders**, and **inline editing**: pin the
  Bookmarks Bar under the toolbar (`Ctrl+Shift+B` or **Customize -> Theme**),
  group bookmarks into folders, and edit title/folder inline.
- **Fullscreen (`F11` & HTML5 video)** via `ContainsFullScreenElementChanged`
  and on-demand **DevTools (`F12` / `Ctrl+Shift+I`)**.
- Live **Address Bar Autocomplete (Omnibox)** searching open tabs, bookmarks,
  and history as you type.
- **Release Packaging**: `build.rs` embeds a procedural 32x32 Pulse `.ico`
  directly into `target\release\pulse-browser.exe`. Run
  `.\scripts\install-shortcut.ps1 -Desktop` to build and create Start Menu and
  Desktop shortcuts.
- Customization (`Ctrl+,`): 6 built-in themes (`pulse-crimson`, `cyber-cyan`,
  `neon-violet`, `toxic-emerald`, `solar-amber`, `frost-minimal`), optional
  custom `#RRGGBB` accent color, static accent glow toggle, and compact mode,
  persisted atomically to `%LOCALAPPDATA%\Pulse Browser\preferences.json`.
  Malformed files are preserved and writes are disabled.
- RAM Saver / Non-destructive Tab Suspension: restored tabs stay lazy until
  first selected, and idle background tabs are soft-suspended via WebView2
  `TrySuspend()` / `Resume()` (`Off` / `5 min` / `15 min` / `30 min`, default
  `15 min`). Suspended tabs drop to 0% CPU and resume instantaneously **without
  reloading** the page; pinned and audible tabs are never suspended.
- Cookies, Tracking Prevention & HTTPS-First (**Customize -> Privacy & Sites**):
  native WebView2 third-party tracking prevention (`Off` / `Balanced` /
  `Strict`, default `Balanced`), 1-click **Clear cookies & site data**,
  opt-in **Clear cookies on exit** (default OFF), and **HTTPS-First**
  (default ON; upgrades remote `http://` navigations to `https://` while
  leaving loopback/`*.localhost` addresses untouched).
- This is a preview, not a hardened browser. No private browsing, download
  manager, or resource limiter. Downloads/new windows are denied. A broader
  origin-variant security audit for the reserved `pulse-home` namespace remains
  pending. Do not rely on this for sensitive browsing.

See [memory.md](memory.md) for current scope and next steps.

## Bookmarks smoke test

On Windows, with Node.js and the WebView2 runtime installed, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\bookmarks-smoke.ps1
```

Isolated profile. Verifies add, persist, restart, open, remove, malformed
preservation + disabled writes + visible error. Does not test every bookmark
feature or security type.

## Local security smoke test

On Windows, with Node.js and the WebView2 runtime installed, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\security-smoke.ps1
```

The test launches an isolated copy of the application and a local fixture on
port 18765. It checks a popup, notification and location requests, and a
download, as well as profile creation and cookie persistence across restart.
It first seeds a preexisting notification ALLOW grant into an isolated profile
and verifies it is denied before the first page and after restart. This is not
a complete security guarantee; only notification permission is seeded, not
other permission types. Test data is left in the temporary directory printed
by the script.

## Local history smoke test

On Windows, with Node.js and the WebView2 runtime installed, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\history-smoke.ps1
```

Isolated profiles on port 18814. Verifies default opt-out, query stored with
fragment stripped, opted-out navigation not recorded, consent reset after
restart, delete/clear in file and UI, blocked/failed navigations ignored,
malformed file preservation, and two consent races (off at start, and changed
during an in-flight navigation). The history smoke test passes. It does not
prove privacy or general security guarantees, and it does not exercise the
bounded tracker cutoff.

## Local start page smoke test

On Windows, with Node.js and the WebView2 runtime installed, run:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\start-page-smoke.ps1
```

Isolated profile. Verifies that a new session and a new tab load the local
start page, that it is not bookmarkable, that it is not recorded even with
history consent enabled, that restart restores it, and that visible controls
fit at the 560px minimum width. The broader origin-variant security audit and
the GUI runtime tracker-cutoff smoke remain pending.

## Verification status

- `cargo test --all-targets`: 158 tests passed.
- `cargo clippy --all-targets -- -D warnings` and `cargo fmt --all -- --check`:
  passed.
- `node tests\panel-exclusivity.cjs`: passed.
- Independently passed UI smokes on Windows: `tests\security-smoke.ps1`,
  `tests\bookmarks-smoke.ps1`, `tests\history-smoke.ps1`, and
  `tests\start-page-smoke.ps1`.
- Pending: GUI runtime smoke for the navigation tracker safety cutoff, and a
  broader origin-variant security audit. No privacy, security, or performance
  guarantee is implied.
- Isolated `experiments/rune-shell` (separate from Pulse production): release build `cargo build --release` PASS (exit 0, 2026-12-03T22:42:33.9676334-03:00 local, `target\release\rune-shell.exe`, 29,378,560 bytes, not locked). Focused isolated Win32 desktop smoke test `cargo test -p rune-shell --test isolated_win32_desktop_smoke -- --nocapture --test-threads=1` PASS (1 passed; new desktop, no SwitchDesktop/SetForegroundWindow/input injection; parent desktop/foreground unchanged; cleanup ok; PrintWindow parent/top-level HWND capture only; **WebView2 page pixels unverified, no page visual claim**; `keyboard_focus_validated=false`). Latest focus hardening is code-present; **no claim Windows Ctrl+W sound/ding is fixed in real runtime** and no real GUI focus/sound validation in this pass. Non-disruptive dev tools: `experiments/rune-shell/scripts/rune-cli.ps1` (Rune CLI `rune check`/`doctor`, pinned rev, no global install) and `scripts/headless-ui-snapshot.ps1` (headless Rune `--tree`/`--snap`, isolated temp env, no foreground window).

## Performance harness

Windows; builds release; isolated `LOCALAPPDATA` under `%LOCALAPPDATA%\Temp\opencode`; raw JSON; `cold-1/cold-4/warm-1/warm-4`:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\perf-baseline.ps1
```

Optional `-Trials N -SampleCount N -SettleMs N -SampleIntervalMs N -ResultsPath <path>`. Single samples / one trial are insufficient; not proof of optimizations. No cross-browser or performance claim.
