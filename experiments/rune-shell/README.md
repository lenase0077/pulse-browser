# rune-shell — Rune + Wry/WebView2 prototype (multi-tab)

Isolated, minimal proof that a [Rune](https://github.com/anomalyco/rune) native
app can host **multiple isolated Wry child webviews (Microsoft Edge WebView2)**
as children of Rune's own native window. Nothing here replaces or modifies
**Pulse Browser**; this lives entirely under `experiments/rune-shell`.
Production Pulse at repo root is untouched. **No production security parity is
claimed** (see "Honest status").

**Real product progress in this prototype, with safeguards FIRST before remote
web:** a **native Rune tab strip** (add / select / close; ≥1 tab always;
stable tab ids; late events for closed tabs dropped), **per-tab isolated Wry
child webviews** (own child HWND; own navigation/download/popup/permission
handlers; shared `wry::WebContext` + **ONE shared persistent WebView2 profile** (isolated from production Pulse; not private mode; no security guarantee); own
current-URL resolution + history; no remote IPC for any tab), a fail-closed
navigation policy, download blocking, popup/new-window blocking, permission
blocking, no remote IPC, an offline embedded local page, correct resize/DPI
layout for the active tab, history back/forward, a **stale-URL fix**, correct
address/back-forward/resize **active-tab** state, **UI-thread + teardown**
guarantees, a **bookmark star inside the address bar** (current-page toggle with real bookmarked state) and a **persisted bookmarks bar** (open/remove chips,
isolated file), a **real page title** in the native tab strip (Wry
DocumentTitleChanged -> bounded/sanitized label), a **real per-tab loading
flag** (`…`), a **native privacy/status panel** (toggled; honest
shared-profile status), and a **horizontal tab scroller** for many tabs, and
bounded runtime checks. Production Pulse is untouched.

## Download deny groundwork (default deny preserved)

- **Default path (unchanged):** every tab registers Wry's
  `with_download_started_handler` returning `false` (deny) and keeps the
  existing "Download blocked" status/log behavior. No downloads are enabled.
- **Wry 0.58.2 audit (local source):** default Wry registers an allow-all
  DownloadStarting handler; in `vendor/wry-0.58.2/src/webview2/mod.rs`,
  `attach_handlers` is called at line 522 and initial navigation occurs later
  at line 641, so DownloadStarting registration happens inside
  `attach_handlers` before initial navigation. No upstream opt-out exists.
- **Isolated local patch:** `vendor/wry-0.58.2/` (licenses preserved) adds
  `with_download_starting_registration_suppressed(bool)` (default `false`,
  behavior unchanged). Rune-shell workspace patches `wry` to this local copy;
  Cargo registry is not modified. See `vendor/wry-0.58.2/PATCH.md`.
- **Experimental native single-owner cancel gate (optional, not default):**
  `downloads-native-gate/` registers one WebView2 DownloadStarting handler that
  always cancels (no file writes, no UI). Rune-shell wires it only when
  `RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL=1` is set: build with no
  initial URL, suppress Wry DownloadStarting registration, register native
  cancel handler, then navigate to `about:blank`. Fail closed on registration
  or initial-nav error. This path has no Wry-callback "Download blocked" status
  text and is **not GUI/runtime-verified** here.
- **Download-gate test instrumentation (non-default feature only):** structured
  download-gate outcome logging/file append and selftest download probes are
  compiled only with `--features download-gate-test-hooks` (propagates
  `downloads-native-gate/download-gate-test-log`). Normal release builds do
  not compile env-controlled test-log file append or selftest download-probe
  hooks.
- **Destination prototype (QUARANTINED — UNSAFE FOR INTEGRATION, not wired):** `downloads-destination-gate/` is an isolated prototype only. Independent review found logical-security blockers: predictable unowned temp path, hardlink source provenance/inode sharing, junction/symlink/reparse swaps, partial-commit misleading outcome (hard_link success + temp-remove failure returns Err but final exists/temp remains), auto-rename without exact user consent, Windows filename validation gaps, TOCTOU, and no atomic no-overwrite guarantee. Do not wire. No download enablement, no UI, no WebView2 wiring.
- **Not done:** no download UI, no save flow, no enablement, no release build.

## Shared persistent profile + fail-closed permission revocation (Windows / WebView2)

- **ONE shared, persistent, isolated WebView2 profile.** Every tab shares one
  `wry::WebContext` + one WebView2 environment + one persistent profile
  directory at `%LOCALAPPDATA%\RuneShell\WebView2` (Windows; `LOCALAPPDATA`
  required). **Isolated from production Pulse** `%LOCALAPPDATA%\Pulse Browser\WebView2`
  and from any per-tab temp dir; production Pulse files are untouched.
- **Cookies/logins shared across tabs + persisted across restarts** in that one
  profile; nothing is wiped or auto-deleted. This is **not** private/incognito
  mode and **not** a privacy or security guarantee.
- **Fail-closed startup revocation BEFORE any remote navigation**, matching
  Pulse production (`src/permissions.rs` + `main.rs`, reused UNMODIFIED):
  build only a blank first webview on the shared profile; reset **every**
  preexisting `COREWEBVIEW2_PERMISSION_STATE_ALLOW` -> `DENY` on the shared
  profile via `ICoreWebView2Profile4`; only then create remaining tabs +
  navigate. On **any** error or a **5s** timeout, fail closed (no remote
  navigation; app quits). No remote page can navigate before this completes;
  native controls are gated too.
- **Still per-tab + per-request deny:** every tab keeps its own nav veto +
  download/popup/permission handlers; per-request permissions always
  `PermissionResponse::Deny`; downloads denied; popups/new-window denied;
  **no remote IPC**; no injected scripts; saved-ALLOW reset is startup defense
  in depth, not proof no permission can ever be saved.
- **Safe context lifetime:** all webviews + the single shared `wry::WebContext`
  created/mutated/dropped on Rune's UI thread; each webview dropped before the
  shared context is dropped last; nothing leaked; `#![deny(unsafe_code)]`
  in rune-shell. The production permission gate's `unsafe` COM is isolated in
  the tiny `permissions-gate` helper crate; production `src/permissions.rs`
  is reused unmodified. Nothing is deleted; malformed session/bookmarks
  preserved + writes disabled.
- **Scope/honesty:** a shared persistent profile changes the previous
  per-tab-ephemeral model; it does NOT add trusted IPC, permission granting,
  download/popup support, or any private-mode/security guarantee. Production
  parity is not claimed beyond the reused startup revocation pattern.

## Runnable Windows preview (release binary; no test-only probes)

**One clear identified binary path** — this single file is the runnable Windows
preview; nothing else needs to be launched:

```text
experiments\rune-shell\target\release\rune-shell.exe
```

### Requirements (Windows)

- 64-bit Windows (MSVC toolchain, `x86_64-pc-windows-msvc`).
- Rust **1.99.1** MSVC; `rust-toolchain.toml` pins `1.99.1` (rustup can fetch it).
  A system Rust 1.94 default does **not** satisfy the pin; rustup selects 1.99.1
  inside this directory automatically.
- Microsoft Edge **WebView2 Runtime** installed (Evergreen;
  `158.0.4370.45` verified here). See
  <https://developer.microsoft.com/microsoft-edge/webview2/>.
- `%LOCALAPPDATA%` set (normal Windows accounts have it; **required**,
  fail-closed otherwise). **`LOCALAPPDATA` must not point at production
  Pulse's profile; this app refuses any production `Pulse Browser` path.**
- Node.js is **not** required to run the app; it is only used by optional
  developer checks under `tests\`. **No broad test suite is needed.**

### Build + run (straightforward)

```powershell
cd experiments\rune-shell
cargo build --release                 # produces the single binary above; exit 0
.\target\release\rune-shell.exe      # no arguments, no env vars required
```

From the repo root you can also run the absolute path directly:

```powershell
& ".\experiments\rune-shell\target\release\rune-shell.exe"
```

### Current startup UX (honest, checked against code + one bounded run)

- A native **Rune** window titled **"Pulse Browser"**, ~900x(592+chrome) logical
  px. Chrome above the page: **tab strip** (`+ New tab`, active tab `●`, `x`
  close, **Reopen closed tab (Ctrl+Shift+T)**, horizontal scroll), **toolbar**
  (**TWO deterministic rows** — nothing removed, every control keeps its key
  + accessible label; row 1 "toolbar/primary": **Back (Alt+←)**,
  **Forward (Alt+→)**, **Reload (Ctrl+R)**, **Home**, **Privacy**; row 2
  "toolbar/secondary": **Zoom out**, **Zoom N%**, **Zoom in**, **Local page**,
  **Duplicate tab**, **Remote (no IPC)**, **Rune clicks: N** + horizontal
  scroll safety; see "Crowded 560px toolbar — FIXED"), **address bar** +
  **address bar** (flexible input with a separate clickable bookmark star inside the right edge of the field) + **Go** + **Address (Ctrl+L)**, **bookmarks bar** (clickable chips, `x`, all saved bookmarks accessible via native horizontal scroll), optional **privacy panel**, **status line**.
- One **local, offline embedded home** tab at **`https://rune-home.localhost/`**
  (title `Pulse`; static HTML; **no scripts**; **no IPC**; **no
  network of its own**; no external assets; no fabricated metrics). Concise local start with address/search and bookmark hints. Offline by construction.
- **Visible progress, honestly:** a real per-tab **loading `…`** indicator
  (from Wry page-load events; **no timer/guessed progress**), real sanitized
  **page titles**, a **status line**, and plain-text stdout logs
  (`RUNE_SHELL ...`, e.g. `page_load`, `current_url`, `title`,
  `nav allowed/BLOCKED`, `session ...`, `permission_gate ...`). Remote
  pages require network and still pass the fail-closed navigation policy.
- **Fail-closed startup:** the app first builds a blank webview on the shared
  profile, **resets every saved `ALLOW` permission to `DENY`** (5s timeout;
  **any error/timeout quits with no remote navigation**; matching production
  Pulse), and only then restores tabs/navigates. No remote page can run before
  this; native navigation is gated too. No privacy or security guarantee.
- **Session restore:** open tabs + active tab are restored from the isolated
  session file; each becomes its own native tab + WebView2 child; unsafe URLs
  are dropped; **malformed/oversized/unreadable session file => one offline
  tab, writes disabled, visible error, file left byte-identical**. Clean start
  with no file => one offline tab at `https://rune-home.localhost/`; nothing
  is written at startup beyond normal session persistence on your own actions.

### No test-only probes run by default

A normal run **starts no self-test thread**, **injects no scripts**, **adds no
initialization scripts**, and **runs no `evaluate_script` probes**; **remote
pages get no IPC** (no `with_ipc_handler`, no page->native path). Honest
stdout logging of real events is not a probe. Page-load records used by the
bounded self-tests are retained in memory only while a probe/self-test mode is
enabled (`RUNE_SHELL_*SELFTEST=1`); normal runs still emit
`RUNE_SHELL page_load ...` stdout logs, but do not retain those records in the
in-memory probe list, preventing unbounded growth. The test-only modes below are
**strictly opt-in** — they run **only** when you explicitly set the env var for
that process, are bounded, and self-quit; **with none set, none run**:

- `RUNE_SHELL_SELFTEST=1` — one bounded multi-tab + safeguards + resize run;
- `RUNE_SHELL_BOOKMARK_SELFTEST=1`, `RUNE_SHELL_SESSION_SELFTEST=1`,
  `RUNE_SHELL_SHARED_PROFILE_SELFTEST=1`, `RUNE_SHELL_ZOOM_SELFTEST=1`,
  `RUNE_SHELL_HISTORY_SELFTEST=1` —
  focused bounded checks (see "Quick path" / "Bounded self-test").

### History selftest (isolated Win32 desktop, real WebView2)

- Opt-in: `RUNE_SHELL_HISTORY_SELFTEST=1` (default off). Optional `RUNE_SHELL_HISTORY_SELFTEST_CASE=corrupt` pre-seeded corrupt-file check. Uses local loopback delayed-redirect fixture; no injected page scripts; no global input/focus stealing.
- Harness: `tests/isolated_history_selftest.rs` launches debug exe on a new Win32 desktop with scratch profile/LOCALAPPDATA/TEMP and job-object cleanup; no SwitchDesktop/SetForegroundWindow.
- Real evidence (2026-12-04, debug, 2 bounded runs): default case ok=true — default off/no record, on recorded query/no fragment (`http://127.0.0.1:59416/?q=secret`), off->on during navigation no record, on->off->on while in flight no record; on-disk history matched. Corrupt case ok=true — corrupt file preserved, writes disabled, error visible. Restart off verified as default-off-on-launch (consent not persisted by design); no two-process restart run.


**My release verification did NOT set any of these** (see "Runnable preview
verification" below): no test-only probes ran.

### User data / isolation (nothing existing is read-modified; nothing is deleted)

- **ONE shared persistent isolated WebView2 profile:**
  `%LOCALAPPDATA%\RuneShell\WebView2` (**not** production Pulse
  `%LOCALAPPDATA%\Pulse Browser\WebView2`; production refused; created,
  **never wiped/deleted**; cookies/logins shared across tabs + persisted;
  **not private/incognito mode; no security guarantee**). Saved `ALLOW`
  permissions are reset to `DENY` at startup; per-request permissions always
  denied; downloads/popups blocked.
- **Session (URLs only):** `%TEMP%\rune-shell-session.json` (override
  `RUNE_SHELL_SESSION`); **bookmarks (URLs + host titles):**
  `%TEMP%\rune-shell-bookmarks.json` (override `RUNE_SHELL_BOOKMARKS`).
  Separate isolated files; **never Pulse's**; malformed preserved + writes
  disabled; URLs may be sensitive; no cookies/logins in these files.
- **This app never reads or modifies production Pulse data or any existing
  user file except its own isolated files above; it commits/pushes nothing.**

### Run against a throwaway profile (no touching real user data)

```powershell
$s = "$env:TEMP\rune-preview"; New-Item -ItemType Directory -Force -Path $s | Out-Null
$env:LOCALAPPDATA = "$s\localappdata"
$env:RUNE_SHELL_SESSION   = "$s\session.json"
$env:RUNE_SHELL_BOOKMARKS = "$s\bookmarks.json"
.\target\release\rune-shell.exe
# these env overrides affect only this process; nothing real is touched
```

### Runnable preview verification (ONE bounded, isolated-profile run; honest)

- `cargo build --release` in `experiments/rune-shell` -> **`Finished release
  profile [optimized]`, exit 0**; binary
  `target\release\rune-shell.exe` (~29.3 MB), no warnings.
- **ONE bounded run, NO test-only env vars**, scratch isolated
  `LOCALAPPDATA`/`TEMP`/`TMP` + scratch `RUNE_SHELL_SESSION`/
  `RUNE_SHELL_BOOKMARKS`, nothing real read/written, 25s cap + kill, only
  scratch-isolated WebView2 children killed: **startup OK**; shared profile
  dir printed `isolated_from_production=true`; `permission_gate ready
  saved_allow_revoked=true no_remote_before=this`; `page_load event=finished
  url=https://rune-home.localhost/`; `title=Pulse`;
  `current_url resolved=https://rune-home.localhost/ known=true`;
  `can_go_back=false can_go_forward=false`; session persisted to scratch;
  **no `SELFTEST`/`evaluate_script` output**; **no `Pulse Browser`
  profile touched**; empty stderr. Evidence:
  `check-release-startup.out`. A transient `about:blank` load is shown
  honestly before home; it is not persisted to session. **Home page not
  pixel-screenshotted**; **no broad test suite**; **no production parity**.
  Scratch was removed afterward; no user data was modified; nothing committed
  or pushed.

## Quick path

```powershell
# Windows + MSVC Rust + Microsoft Edge WebView2 Runtime installed
cd experiments\rune-shell
cargo build                      # one build; uses pinned Rune rev + workspace patches
cargo run                        # Rune-native tab strip + toolbar + address bar + per-tab WebView2 child
# bounded, no-click runtime validation (see "Verification performed"):
$env:RUNE_SHELL_SELFTEST=1; cargo run
# focused bookmark check (isolated file; see "Persistent bookmarks"):
$env:RUNE_SHELL_BOOKMARKS="$env:TEMP\rune-shell-bookmarks-check.json"
$env:RUNE_SHELL_BOOKMARK_SELFTEST=1; .\target\debug\rune-shell.exe
# focused session check (isolated file; see "Persistent session restore"):
$env:RUNE_SHELL_SESSION="$env:TEMP\rune-shell-session-check.json"
# seed that path with a 2-tab JSON file first, then:
$env:RUNE_SHELL_SESSION_SELFTEST=1; $env:RUNE_SHELL_SESSION_CASE="restore"; .\target\debug\rune-shell.exe
# replace it with invalid JSON, then (must stay byte-identical):
$env:RUNE_SHELL_SESSION_SELFTEST=1; $env:RUNE_SHELL_SESSION_CASE="malformed"; .\target\debug\rune-shell.exe
```

## Multiple tabs (native Rune UI; per-tab isolated Wry child webviews)

- **Rune-native tab strip** above the toolbar. **"+ New tab"** (`tabs/new`)
  adds; clicking a tab (`tab/{id}`) **selects**; **"x"** (`tab/{id}/close`)
  **closes**. The active tab is marked. Tab chips are bounded (200px max) so a
  single tab does not expand across the full strip; the title uses flex
  shrink/truncate and the close button is anchored to the right edge of the tab
  (hit target >=24x20, accessible label/keyboard semantics).
- **Add**: builds a NEW isolated per-tab webview (see below) and selects it.
  Fail-closed: if the webview can't be built, **no tab is added**. No tab IPC.
- **Select**: shows only the selected tab's webview (Wry `set_visible(true)`),
  hides all others (`set_visible(false)`), re-applies layout, and syncs
  address + back/forward to that tab. Per-tab state is preserved across
  switches.
- **Close**: drops that tab's webview + context **on the UI thread**, removes
  it from state + registry, then re-lays-out + syncs. Closing the active tab
  selects the right-hand neighbour (or last). **The last remaining tab cannot
  be closed.** Late events for a closed tab are dropped, never applied to
  another tab. Stable `u64` tab ids, never reused.
- **Reopen last closed tab**: a native **Reopen closed tab (Ctrl+Shift+T)**
  button (`tabs/reopen-closed`, disabled honestly when nothing was closed)
  and the **Ctrl+Shift+T** chord reopen the most recently closed tab. See
  "Reopen last closed tab".
- **Correct active state**:
  - **address bar** reflects + edits the **active** tab only (per-tab
    `TextEdit`); uncommitted user typing is preserved across async
    background navigation updates and tab switches (the bar is synced only
    on submit/programmatic navigation, or when it has no user edit); the
    stale-URL fix runs per tab;
  - **back / forward / reload** act on the **active** tab only; `can_go_back`/
    `can_go_forward` are read from that tab's real webview and shown per tab;
  - **resize / DPI** (`App::on_window_geometry`, physical px, sanitized
    scale) re-applies the **same** child bounds to **every** tab and re-shows
    only the active; hidden tabs are re-sized so a re-shown tab is correct;
    switching tabs re-applies layout for the active tab.
- **Isolation per tab**: each tab owns its own `wry::WebView` child, its own
  navigation veto + download + popup + permission handlers (all fail-closed;
  deny popups/downloads/permissions; safe navigation **for every tab**), its
  shared `wry::WebContext` + **ONE shared persistent WebView2 profile directory**
   (`%LOCALAPPDATA%\RuneShell\WebView2`; shared across tabs; persisted; isolated from production Pulse;
   nothing wiped; no remote IPC; not private mode; no security guarantee), its own per-tab nav-target + URL resolution + history
  stack. **No remote IPC for any tab.**

## Page titles + loading state (native tab strip)

- **Wry provides the safe callback** (verified against the pinned Wry 0.58.2
  source): `wry::WebViewBuilder::with_document_title_changed_handler(
  impl Fn(String) + 'static)` — the Windows backend wires it to the WebView2
  `DocumentTitleChanged` event. This is a **native** event path: no injected
  page script, no init script, no IPC, no native->page `evaluate_script`, and
  no fabricated title. The callback receives the untrusted document title,
  sanitizes it, and schedules the per-tab state update through
  `AppHandle::update`.
- **Bounded + sanitized untrusted title:** `sanitize_title` collapses control
  chars and whitespace runs to single spaces, caps content at 40 chars + one
  `…`, and returns `None` for empty results. The per-tab `title` is therefore
  only ever a sanitized string; nothing untrusted reaches native chrome or logs
  unsanitized (the log prints `<empty>` when `None`).
- **Native tab label:** real title when reported, else the honest URL-host
  fallback (truncated to 18 chars + `~`), else `Tab N`. While the per-tab real
  load state is `loading` (Wry page-load `Started`..`Finished`), the label
  appends ` …`. No invented titles.
- **Loading state:** per-tab `loading` flag maintained from the real Wry
  page-load events; surfaced in the tab label and in the check snapshot.
- **Horizontal tab overflow:** the tab strip uses a Rune horizontal scroll
  viewport (`El::scroll_x`, element key `tabstrip/scroll`); `+ New tab` stays
  fixed and the active tab is revealed with `Tx::scroll_into_view` after
  add/select/close. Overflow for many tabs is supported (element keys resolve;
  no runtime pixel proof was run).
- **Safeguards preserved:** title handling is additive and fail-safe (sanitize
  before state/log, late events for closed tabs dropped); nav/download/popup/
  permission veto untouched; **no remote IPC**; **no injected scripts**;
  **no production changes**.

## Honest page-load error status (WebView2 NavigationCompleted; narrow audit fixes)

- **Problem:** Wry 0.58.2 `PageLoadEvent::Finished` does not expose `IsSuccess`, so it cannot honestly distinguish a successful navigation from a main-frame navigation error. Fabricating success/error from Wry Finished is not allowed.
- **Implementation (safe, focused):** the small `navigation-gate` helper crate (unsafe COM isolated; rune-shell keeps `#![deny(unsafe_code)]`) registers WebView2 `NavigationStarting` and `NavigationCompleted` handlers on the per-tab core webview. It tracks the latest started navigation id per registration and reports completion **only** when `NavigationId == latest_started` (stale/late completions ignored; fail closed). No navigation interception/cancel.
- **Honest read-failure handling (this audit):** if `IsSuccess` cannot be read, the gate reports an unknown outcome (never a confirmed failure); rune-shell surfaces an honest "Page load outcome unknown" status instead of fabricating success/failure or leaving loading stuck. If `WebErrorStatus` cannot be read, the status is reported as unknown (`None`) and formatted by `webview_load_error_message(Option<i32>)` as "Page failed to load (unknown WebView2 error status)"; error `0` is **not** fabricated. Known error codes are formatted as "Page failed to load (WebView2 error N)"; human reason labels are not guessed.
- **Canceled/blocked navigations (if determinable):** if a completed navigation is `IsSuccess=false` and its captured starting URI is known and **not** allowed by the same `is_allowed_navigation` policy, rune-shell treats it as a policy-blocked/canceled navigation and does **not** claim a page-load error. If this cannot be determined, it reports the proven failure honestly.
- **Synchronous command failures:** `load_url` / back / forward / reload synchronous failures set a truthful visible error ("Navigation command failed" / "Back navigation failed" / "Forward navigation failed" / "Reload failed"), clear loading/awaiting state, and do **not** claim loading/success. UI error strings do not expose URL secrets; logs use `redact_userinfo`.
- **No fabrication from Wry Finished:** when the navigation-gate is active, Wry `Finished` still performs stale-URL resolution/address persistence, but it does **not** set loading/error/success status. The gate's proven NavigationCompleted outcome sets final loading/error state. If gate registration fails, rune-shell logs the failure and falls back to the previous Wry Finished loading behavior (no crash; less honest than gate path).
- **Isolation/safety preserved:** per-tab registration; late events for closed tabs dropped; no navigation interception/cancel; no remote IPC; no injected scripts; no downloads/popups/permissions behavior changed; address authenticity and stale-URL fix preserved. Not a full navigation/history tracker and not production security parity.
- **Verification (this audit):** `cargo test` in `experiments/rune-shell` (debug, headless, no GUI/global input, no release overwrite): **58 passed, 0 failed**, including `load_error_status_is_honest_and_not_fabricated` and `sync_navigation_command_failures_set_truthful_error`.
- **Remaining WebView2 runtime ordering caveats (not solved here):** WebView2 event ordering/availability is runtime-dependent; this slice does not prove all NavigationStarting/NavigationCompleted ordering across redirects, subframes, process restarts, or canceled navigations beyond the policy-determinable case. `IsSuccess`/status read failures are ignored/unknown by design (no fabrication), which is honest but means some outcomes may remain unreported. The gate does not intercept/cancel navigation and does not replace a full navigation/history tracker; production parity is not claimed.

## UI thread & teardown

- Rune is single-threaded; **all `wry::WebView` creation, mutation, and DROP
  happen on Rune's UI thread.** Webviews live in a UI-thread `thread_local`
  registry keyed by tab id (no `unsafe`, no `Box::leak`). Wry callbacks do
  not touch webviews directly on other threads; they only schedule state
  updates via `AppHandle::update`, which run on the UI thread.
- Building a per-tab webview uses `WindowHandle::with_raw_handle` +
  `build_as_child` inside the callback while the borrowed handle is valid
  (safe `ChildWindow` adapter); **additional tabs are built on the UI thread
  later** using the saved native `WindowHandle`.
- **Teardown ordering** (`drop_entry`): drop the tab's `wry::WebView` first
  (Wry revokes drop targets, `controller.Close()`, `DestroyWindow(child)`).
  **Close tab** does this for one tab. Per-tab webviews are dropped first; the
  **ONE shared `wry::WebContext` + shared persistent profile is dropped LAST**
  and nothing on disk is deleted (not ephemeral; nothing wiped).
  **App close + app quit + `app.run()` return** call `teardown_all_tabs()`
  on the UI thread, draining **all** remaining webviews, then the shared
  context; idempotent; nothing is used after drop; no tab events applied after
  close; `RUNE_SHELL_TABS teardown dropped=N webviews_remaining=0
  shared_context_dropped=true`. rune-shell uses `#![deny(unsafe_code)]` (COM unsafe isolated in helper crates).

## Safeguards (implemented BEFORE any remote web; all fail-closed; **PER TAB**)

Everything below is applied to **every** per-tab WebView2 child. **No remote
IPC.** **Not production security parity.**

### 1. Navigation veto — restrict navigation to http/https + narrowly-scoped internal

Wired to Wry `WebViewBuilder::with_navigation_handler` per tab (Wry 0.58.2 ->
WebView2 `NavigationStarting`; `args.SetCancel(!allow)`). Fail-closed
`is_allowed_navigation(url)`. Applied to **every** navigation on every tab:
address-bar input, page-initiated links/redirects, history back/forward,
reload, `load_url`, embedded local page. Allowed **only**:

- `http://` **and** `https://` with a **non-empty authority**, or
- the **single narrowly-needed internal `about:blank`** (exact; scheme
  case-insensitive; no extra path/query/fragment), or
- the embedded local page on **`https://rune-home.localhost/`** (custom
  protocol `rune-home` + Wry Windows `with_https_scheme(true)`; registered
  per tab; **not** `NavigateToString`; no IPC, no scripts; matches Pulse's
  offline-home pattern).

**Rejected (not navigated, not turned into a search):** `file:`, `data:`,
`javascript:`, `vbscript:`, `blob:`, `filesystem:`, `mailto:`,
`tel:`, `about:` other than exact `about:blank`, **unknown schemes**,
scheme-less, **empty**, raw whitespace/control, anything missing `scheme://`,
and **credentials / userinfo** (any `@` in authority incl.
`https://user@host`, `https://user:pass@host`, `https://@host`, backslash
`@`). Printed URLs are **redacted** (`redact_userinfo`). **Our address bar
applies the SAME check before `load_url`, plus re-check, plus engine
re-check** (`normalize_address`; dangerous scheme reject not search;
plain-text -> https DuckDuckGo search only; produced URL re-checked; search
needs network; no IPC).

**Honest Wry/WebView2 nuances (not overclaimed):**
- **`javascript:`.** Rejected as target + never emitted + no remote IPC, and
  nav handler blocks it where reported; **but** Wry's Windows backend does
  **not** emit `NavigationStarting` for `javascript:`; WebView2 executes
  in-page JS without navigating; **cannot navigate to a `javascript:`
  location, cannot reach native, cannot trigger blocked download/popup/
  permission via this hook**. We are not adding `with_javascript_disabled`.
- **Cancelled navigations** still emit `NavigationCompleted`/`page_load
  finished`; honest check = *no new finished entry to a DIFFERENT allowed
  URL* + *url unchanged*.
- **`page_load`/`Source` can be empty**; stale-URL fix; `can_go_*`
  authoritative.
- **Downloads** blocked at start; nothing written; `download_completed`
  fires `success=false`, `path=None`; logged honestly.
- **Permissions** handler returns `Deny`; Wry documents it **only fires for
  NEW requests; a WebView2-saved persistent grant would bypass it**; mitigated
  by **shared persistent profile**: Wry documents a WebView2-saved persistent grant would bypass the per-request handler, so rune-shell matches production Pulse: **fail-closed startup revocation resets every saved ALLOW->DENY on the shared profile before any remote navigation**, with per-request deny as defense-in-depth. **Not
  exhaustively proven for every permission kind.**

### 2. Downloads blocked (per tab)

`with_download_started_handler` **always returns `false`**; never writes a
file. `with_download_completed_handler` logs (`success=false`,`path=None`).

### 3. Popups / new windows blocked (per tab)

`with_new_window_req_handler` **always returns `wry::NewWindowResponse::Deny`**
(WebView2 `NewWindowRequested`; matches Pulse). No `window.open`, no
`target=_blank`, **no second webview/window**. (Popup blocking does **not**
mean no native tabs: native tabs are created only by Rune-native controls, not
by pages. **No page->native IPC.**)

### 4. Permission requests blocked (per tab)

`with_permission_handler` **always returns `wry::PermissionResponse::Deny`**
(never `Allow`/`Default`). See startup revocation + shared persistent profile (saved ALLOW reset to DENY before remote nav).

### Preserved: no remote IPC

`with_ipc_handler` is **never** called on any tab; no native command bridge;
no initialization scripts; no script-message bridge; **remote pages cannot
invoke native code; no page->native.** Only Rune-native controls call public
Wry methods. No `evaluate_script` in the product; the bounded self-test only
uses **native->page** `evaluate_script` to trigger harmless
popup/download/permission probes; never page->native. `RUNE_SHELL ... ipc=none
remote_no_ipc=true`. **Pulse untouched; nothing outside
`experiments/rune-shell`.**

### Production patterns matched (Pulse Browser, Wry 0.58.2) — not parity

Same Wry version Pulse uses. Patterns matched **where feasible**: fail-closed
nav; downloads deny; permissions deny; new-window deny; **no page IPC**;
embedded offline page custom protocol + `with_https_scheme`; explicit
`WebContext`; reject `data:`/`javascript:`/`file:`; sanitized logging;
honest cancelled-nav; **per-tab webviews + per-tab handlers**. Differences
(not parity): here **ONE shared persistent profile** (matches Pulse's shared persistent profile; shared across tabs; isolated from production at `%LOCALAPPDATA%\RuneShell\WebView2`) + **fail-closed startup saved-ALLOW->DENY revocation**; **no IPC at all** vs Pulse trusted-chrome IPC. **No claim
of production security parity.**

## Stale URL after history back — FIXED (per tab; real event info)

On every per-tab `page_load finished`, current URL is re-resolved fail-closed
from REAL event data, must pass `is_allowed_navigation`, priority:
1. page_load event URL, 2. per-tab captured `NavigationStarting.args.Uri`
   (allowed only; blocked don't overwrite; **not shared across tabs**), 3.
   live `webview.url()` (`Source`). If none reliable -> **cleared to
UNKNOWN** (`url_known=false`, address cleared); nothing stale retained; no
hand-rolled history; `can_go_*` real. Verified per tab + across tab switch.
(Late events for a closed tab dropped.)

## What you get

- **Native privacy/status panel** (toggled; honest shared-profile status):
  **Privacy** toolbar toggle (`toolbar/privacy`) + native panel (`privacy`)
  that expands **in place** below the bookmarks bar (above the status line) - never overlapping the WebView2 child, which re-lays out via the effective
  chrome top. Collapsed (default) => `CHROME_TOP` stays **226**; expanded =>
  reserves `PRIVACY_HEIGHT` and re-lays out. Honest copy: ONE shared persistent WebView2 profile isolated from production; cookies/logins shared across tabs + persisted; nothing wiped; startup saved-ALLOW->DENY + per-request deny; downloads/popups/permissions
  blocked; bookmarks/session URLs persist separately (URLs only); no private-mode
  claim; no remote IPC; no overlapping webview. The panel clearly discloses the
  actual persistent profile folder, session file, and bookmarks file paths for
  this run. Non-destructive "Open profile/session/bookmarks folder" buttons
  (Windows Explorer, known app-owned paths only, no shell interpolation, no
  deletion/clearing) are provided only when safely supported; failures are
  reported as honest status, never as fake actions.
- **Rune-native chrome** (GPU; no webview for chrome): compact dark-steel/red Pulse UI with **tab strip** (**+ New tab**, select, **x** close, red active accent, real titles + loading indicator, horizontal scroll), **primary nav row** (Back/Forward/Reload/Home, flexible address with a bookmark star inside the right edge of the address field, Go, actions menu), **bookmarks bar** (compact scrollable bookmark chips, open/remove; bookmark toggle lives in the address bar), and a **clean status line** (honest loading/ready/error; no debug metrics). The actions menu is sectioned (Zoom/Tabs/Settings) and keeps zoom, duplicate, close other tabs, close tabs to the right, reopen, History, and Settings & privacy discoverable. The menu, History, and Settings & privacy open as compact **right-side panels** (WebView2 width reduced; page stays visible on left; no full-width vertical band; never hidden under the child HWND). **No remote IPC.**
- **Accessibility semantics (native Rune chrome):** disabled controls expose real disabled semantics (`El::disabled`, not focusable, a11y disabled) rather than visual-only dimming; the actions menu and privacy toggles expose real `expanded` state; tab and bookmark remove hit targets are enlarged where layout permits. Tabs keep honest `button` role/labels (no unrealistic tab/selection role; Rune API does not model tab selection semantics here).
- **Persistent session** (isolated file): restored tabs open in separate Wry
  children with the selected tab active; add/close/select/navigation persist
  the new state. URLs only in the session file - the WebView2 profile (cookies/logins) is a SEPARATE shared persistent store.
- **Back/forward** public Wry `go_back`/`go_forward`; **Reload**; **Local
  page** `https://rune-home.localhost/`; **Remote** `https://example.com/`.
  `page_load started/finished` per tab.
- **Correct child resize + DPI + active state.** `CHROME_TOP`=**138** logical
  (tab strip 36 + nav 44 + bookmarks 36 + status 22); optional panels reserve
  right-side panel width is reserved from WebView2 when open (compact side panel; page stays visible left; no vertical pushdown).
  Physical px; scale sanitized; Wry `set_bounds` for every tab; only active
  shown. The older `check.out` was captured before the
  bookmarks row existed and still shows 146; it is historical evidence, not
  the current layout. Scale=1.0 verified previously; **cross-monitor DPI
  change not tested** (single display).
- **WebView2 child per tab** via Wry `build_as_child`, below chrome;
  embedded offline page; ONE shared persistent profile; remote http/https
  needs network.

## Gamer start page (local embedded home)

- The embedded local home served at `https://rune-home.localhost/` is now the
  **original polished gamer start page** (this slice; isolated experiment only).
  Content lives in the experiment's `LOCAL_PAGE` const in `src/main.rs`;
  production Pulse files are untouched.
- **Original copy + Pulse brand:** `PULSE` wordmark hero with the restrained red
  accent bar, black-steel panels and the same radius/typography tokens used by
  the brand. Layout mirrors the offline-home pattern (hero + guidance rail).
- **No external assets:** no `img`, no external font, no external CSS/JS; system
  font stack + inline CSS only.
- **No scripts:** strict CSP (`default-src 'none'`, `script-src 'none'`, ...)
  mirrors the offline-home pattern; no init scripts, no IPC, no page->native.
- **No network of its own:** `connect-src 'none'`; the page is local content.
- **No fabricated metrics:** no counters/scores/player counts anywhere; honest
  status copy only.
- **Practical guidance via Rune controls:** the page points at controls that
  already exist (address bar + Go, address-bar bookmark star, Ctrl+L/T/W/R, Ctrl+Tab/Ctrl+Shift+Tab, Alt+left/right,
  Local/Remote buttons, tab strip) instead of faking controls; functionality
  stays native (no scripts, no IPC).
- **Offline:** local page content; remote pages still pass the fail-closed
  navigation policy and need network for search.

## Reopen last closed tab (native Rune UI; Ctrl+Shift+T)

Practical user-visible feature. Closing a tab records its SANITIZED URL on a
**bounded in-memory stack** (`closed_tabs`, `MAX_REOPEN_CLOSED_TABS`=10,
oldest dropped first); a **Reopen closed tab (Ctrl+Shift+T)** native button
(`tabs/reopen-closed`, disabled when the stack is empty) and the
**Ctrl+Shift+T** chord reopen the most recently closed tab. Honest no-op when
nothing was closed; nothing fabricated.

- **Preserves every security/consent gate.** Reopen reuses the EXISTING
  fail-closed tab-creation path: shared-profile startup
  permission revocation must be ready (`permissions_ready`, else no-op);
  recorded URLs are re-validated with the SAME policy
  (`sanitize_rune_url` + `is_allowed_navigation`; reserved `rune-home.*`/
  `pulse-home.*` aliases dropped; `about:blank`, `javascript:`, `data:`,
  `file:`, credentials, unknown schemes rejected); a **brand-new ISOLATED
  per-tab WebView2 child** is built and navigates directly to the validated
  desired URL (no redundant local-home navigation/persist before the target;
  a closed webview is never resurrected; still no remote IPC, no injected
  scripts, no downloads/popups, permissions always Deny, no `unsafe`); the
  per-tab Wry navigation veto still applies.
- **Unknown/unsafe closed URL -> embedded local home**
  `https://rune-home.localhost/` (never a fabricated remote URL).
- **Close other tabs** (actions menu, disabled when only one tab exists) closes
  every non-active tab, keeps the active tab selected, drops closed webviews on
  the UI thread, and records each closed URL on the same bounded fail-closed
  reopen stack in tab-strip order. Session is persisted once after the batch.
- **Close tabs to the right** (actions menu, disabled when the active tab is the
  rightmost tab) closes only tabs to the right of the active tab in tab-strip
  order, keeps the active tab and left tabs selected/alive, drops closed
  webviews on the UI thread, and records each closed URL on the same bounded
  fail-closed reopen stack in tab-strip order. Session is persisted once after
  the batch. No new shortcut; no security/consent gate changes.
- **Session behavior preserved.** No session-schema change; the reopened tab
  + URL persist via the existing meaningful-change `persist_session`
  (malformed session file still disables writes; `sanitize_rune_url` still
  re-validates; session restore unchanged). Closed-tab stack itself is
  in-memory only, NOT persisted across restart.
- **Per-tab state.** Reopened tab starts fresh (no inherited history/title);
  zoom defaults to 100%; late events for the closed id are dropped.
- **Keyboard scope.** Shortcuts work in Rune chrome focus and in WebView2
  page focus via a narrowly-scoped AcceleratorKeyPressed COM handler (see
  below); auto-repeat/IME/AltGr/system chords still ignored.
- **Minimal change.** Production Pulse untouched; experiment changes are isolated
  under `experiments/rune-shell`.

## Close tabs to the right (native Rune actions menu)

- **Actions menu button** `tabs/close-right`, label **"Close tabs to the right"**,
  disabled when the active tab is the rightmost tab. Closes only tabs to the
  right of the active tab in tab-strip order; keeps active and left tabs alive;
  drops closed webviews on the UI thread; records closed URLs on the same bounded
  fail-closed reopen stack (`record_closed_tab` / `sanitize_rune_url`, same
  sanitization as single-tab close/reopen) in tab-strip order so Reopen restores
  them one by one; persists session once after the batch. No new shortcut; no
  new IPC/scripts; no security/consent gate changes.

## Per-tab mute/unmute (not implemented in this slice; safe API limit)

- **Not implemented.** Wry 0.58.2 exposes no safe direct per-tab audio mute/unmute
  API, and the pinned `webview2-com-sys` 0.39.1 bindings used by this stack do
  not expose `IsMuted` / `SetIsMuted` / `IsDocumentPlayingAudioChanged`.
  Implementing mute here would require unsafe COM outside rune-shell's
  rune-shell's `#![deny(unsafe_code)]` boundary or a new helper crate, so it is not a
  "directly supported safe Wry/WebView2 API" in the current pinned stack.
  **Fallback chosen:** close tabs to the right (native, fail-closed, no fake
  state, no scripts/IPC).

## Native keyboard shortcuts (Rune chrome + WebView2 page focus)

Twelve browser-style shortcuts call the **same handlers as the buttons** (tab cycling has no dedicated button; it uses the existing tab strip/select path; zoom uses the existing safe WebView::zoom path):

| Shortcut | Action | Native button |
| --- | --- | --- |
| Ctrl+L | Focus + select the active tab's address bar; when WebView2 has Win32 focus, explicit address intent hands focus to Rune parent via Wry `focus_parent()` (best-effort) | **Address (Ctrl+L)** (new) |
| Ctrl+T | New isolated tab | **+ New tab (Ctrl+T)** |
| Ctrl+W | Close the active tab (last tab refuses) | tab **x** |
| Ctrl+Shift+T | Reopen the most recently closed tab (no-op when none) | **Reopen closed tab (Ctrl+Shift+T)** |
| Ctrl+Tab | Next tab, wrapping around (no-op when one tab) | tab strip (keyboard cycle) |
| Ctrl+Shift+Tab | Previous tab, wrapping around (no-op when one tab) | tab strip (keyboard cycle) |
| Ctrl+R | Reload the active tab | **Reload (Ctrl+R)** |
| Alt+Left | Back on the active tab | **Back (Alt+←)** |
| Alt+Right | Forward on the active tab | **Forward (Alt+→)** |
| Ctrl+= / Ctrl++ / numpad + | Zoom in the active tab (bounded, per-tab) | **Zoom in (Ctrl+=)** (actions panel) |
| Ctrl+- / numpad - | Zoom out the active tab (bounded, per-tab) | **Zoom out (Ctrl+-)** (actions panel) |
| Ctrl+0 / numpad 0 | Reset active-tab zoom to 100% | **Zoom NN% (Ctrl+0)** (actions panel) |

**Two focus paths, same handlers:**
- **Rune chrome focus:** `App::on_key_capture` on the UI thread, before the
  focused control (including the address text field). Skips IME composition
  (Rune hook behavior), ignores auto-repeat, plain typing, AltGr/Ctrl+Alt,
  extra modifiers and system chords; only the app chords above are consumed.
- **WebView2 page focus:** a narrowly-scoped per-tab
  `ICoreWebView2Controller::add_AcceleratorKeyPressed` handler, registered in
  the isolated `accelerator-gate` helper crate (unsafe COM isolated there;
  rune-shell keeps `#![deny(unsafe_code)]`). It matches chords before
  deciding repeat: matched repeats are consumed (no dispatch) so WebView2/page
  does not see them; first press dispatches. Only matched chords are marked
  handled, and only after `SetHandled` succeeds; dispatch happens only after
  handled-success (prevents duplicate app+WebView2 handling). COM arg read
  errors are ignored safely; the FFI callback catches unwind. No
  `RegisterHotKey` (would steal system-wide), no injected scripts, no remote
  IPC, no input stolen from other apps.

**Focus after tab close (evidence-backed, best-effort):** when a tab is
closed, Win32 focus can fall back to the Rune parent if the destroyed
WebView2 child had focus. For child webviews, Wry does not install the
parent WM_SETFOCUS forwarding subclass, so `MoveFocus` alone may not
restore Win32 keyboard focus. `accelerator_gate::focus_webview()` now
does best-effort `SetFocus` on the controller parent HWND (Wry container;
its WM_SETFOCUS forwards to the WebView2 child) plus `MoveFocus`
fallback. Tab add/select and active-tab close use this helper. Close is
focus-safe: mouse/X close from Rune chrome does not steal focus to webview;
keyboard shortcut close restores webview focus only when dispatched from the
WebView2 accelerator path (`from_webview=true`), not from Rune
`on_key_capture`. **Real Windows focus behavior and Ctrl+W system sound
are not GUI-verified in this environment; no system sound change was made
and no runtime sound fix is claimed.**

**Address-bar focus handoff (Windows, narrow scope):** when WebView2 child has
Win32 focus, explicit address focus intent transfers focus to the Rune parent
via Wry's safe `WebView::focus_parent()` (WebView2 `SetFocus(parent HWND)`).
Wired only on: (1) Ctrl+L/`FocusAddress` shortcut path (Rune capture or
WebView2 accelerator dispatch) calls handoff before `tx.focus("address")` +
`select_all_text`; (2) Rune `text_input.on_focus_change` on the address
element fires on focus gain only (`focused == true`). Never on page focus,
other-app focus, or window deactivation (Rune on_focus_change is silent on
deactivation). No focus loop / no reentrant RefCell borrow (immutable WEBVIEWS
borrow, best-effort). Preserves cursor selection and address user edit
handling (no TextEdit mutation). If a hook cannot distinguish app focus and
transfer safely, that is a blocker - current wiring is limited to Rune element
focus gain and explicit Ctrl+L action. **Real Windows focus behavior is not
GUI-verified in this environment; headless tests cover triggering conditions
only.**

**Lifetime/safety:** the accelerator token is removed on `TabEntry` drop
before the WebView is dropped (controller still alive); best-effort removal is
non-panicking. If registration fails, the tab still works and Rune-chrome-focus
shortcuts still work; the failure is logged.

**Tradeoffs/limits:** this fixes the focus-loss gap for these known app
shortcuts. It is not a general keyboard-routing framework. IME/international
keyboard safety is **not proven**: the handler is designed to avoid IME
interference by matching only exact Ctrl/Alt app chords and leaving all other
input untouched, but it has not been validated across all IME/international
layouts. WebView2 browser accelerators remain governed by Wry defaults
(`with_browser_accelerator_keys` unchanged). The gate holds an STA COM
controller token in a UI-thread `thread_local` (no `unsafe impl Send`).
Real-GUI automation in this agent environment could not obtain a discoverable
window handle; a bounded smoke script is provided at
`tests/shortcut-focus-smoke.ps1`, but it is **disruptive by default**: it
creates a visible window, brings it to foreground, moves/clicks the mouse, and
sends global SendKeys. It now **refuses to run** unless explicitly opted in with
`-AllowFocusStealing` or `RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE=1`. Run it only
on an isolated desktop/session, never from an agent while a user is working.
Ctrl+Tab/Ctrl+Shift+Tab are wired through the same Rune capture +
per-tab WebView2 AcceleratorKeyPressed paths as the other shortcuts; this slice
did **not** run real WebView2/page-focus GUI validation. Verification here is
limited to focused headless unit tests (pure chord matcher + wrap-around cycle
math) and a debug build. Auto-repeat is ignored/consumed (preserved behavior),
so holding a chord does not repeat the action.
Unit tests cover the pure chord matcher; see "Non-disruptive testing (agents)"
below for preferred coverage and limitations.

## Persistent bookmarks (native Rune UI; isolated file)

- **Bookmark star in the address bar (familiar browser ergonomics):** a compact native star toggle (`bookmarks/add`, star/filled-star) is placed visually inside the right edge of the address field container (same row as the URL input, not a separate row). It is a separate clickable 24px+ hit target with accessible bookmark/unbookmark labels, real disabled semantics when unwritable/not bookmarkable, and pressed/selected toggle state. The address input keeps focus behavior and text does not overlap the star (flex input + fixed star inside the field container), at 560px and desktop widths. When the current remote `http`/`https` page is not bookmarked, pressing it adds it (hostname title, no duplicate). When already bookmarked, pressing it removes it.
- **Bookmarks bar:** saved bookmarks remain compact, unobtrusive chips below the address bar (no heavy outlines, no invented favicons/remote assets): clicking a chip **opens** it in the active tab, and a compact borderless remove control (`bookmark/{index}/remove`, keyboard-focusable, labeled) removes it. Title is the hostname (no title editing). **All saved bookmarks are accessible:** chips live in a native horizontal scroll viewport (`El::scroll_x`) inside the fixed-height bar, so no bookmark is hidden behind a `+N more` cap and the WebView2 child below chrome is never overlaid. Errors/status appear in the bar and status line.
- **Corruption-safe, no-duplicate semantics:** bookmark mutations use clone -> validate/mutate -> save -> commit only after a successful save. Duplicate add is prevented by the shared bookmark store's normalized URL check; the toggle also checks current-page membership before mutating. A failed write leaves the previous file and in-memory store alone.
- **Shared implementation, isolated build:** the experiment compiles Pulse's
  existing `src/bookmarks.rs` **directly** via `#[path = "../../../src/bookmarks.rs"]`
  (same validation, normalization, de-duplication and atomic save; not a copy,
  not the production crate). Only experiment files under `experiments/rune-shell`
  changed in this slice; **no production file was edited**. `serde`, `serde_json` and `url`
  are direct deps here but were already locked transitively.
- **Isolated path:** `RUNE_SHELL_BOOKMARKS` overrides the file; default is
  `%TEMP%\rune-shell-bookmarks.json`. This is **never** Pulse's
  `%LOCALAPPDATA%\Pulse Browser\bookmarks.json`. The file contains the URLs
  the user bookmarked (possibly sensitive).
- **No overwrite on malformed files:** startup only reads. Missing file =>
  empty + writable. Invalid/duplicate/malformed/oversized/unreadable file =>
  empty, writes **disabled**, visible error in the bar, and the file left
  byte-for-byte untouched. Add/remove/toggle do not overwrite the malformed file.
- **Wry remote safety preserved:** the embedded local page (and normalized
  host lookalikes) cannot be bookmarked; opening a bookmark re-validates with
  the shared URL validator **and** the experiment's fail-closed navigation
  policy, then goes through the normal `navigate_to` path (address
  normalization + per-tab Wry navigation veto). No `with_ipc_handler`, no page
  to native path, no init scripts. Unknown/non-bookmarkable current URLs report
  an honest status and do not create bookmarks.
- **Focused verification (this slice):** `cargo build` (debug) in `experiments/rune-shell` PASS; focused headless unit test `bookmark_toggle_marks_current_page_and_removes_without_duplicates` PASS; full `cargo test` in `experiments/rune-shell` PASS (**60 passed, 0 failed**). No real GUI/WebView2 run in this slice; no broad suite; no production parity claim.

## Persistent session restore (isolated file; tabs + active tab)

- **Restart restore:** open tabs and the selected tab are restored from a plain
  JSON `{ "tabs": [urls...], "active_index": n }` file. On a clean startup each
  persisted URL becomes its **own native tab and its own isolated Wry child
  webview** (separate child HWND, handlers; shared `WebContext` + ONE shared persistent profile;
  profile); the restored active tab is selected and is the only visible one.
  With no file, startup is one offline tab at `https://rune-home.localhost/`.
- **Shared implementation, isolated build:** the experiment compiles Pulse's
  existing `src/session.rs` **directly** via
  `#[path = "../../../src/session.rs"] mod session` (same schema, bounded to
  1 MiB / 100 tabs, URL validation on load and save, temp-file-then-rename
  write that preserves the previous file on failure). It is not a copy and not
  the production crate; **no production file was edited**.
- **Isolated path:** `RUNE_SHELL_SESSION` overrides the file; default is
  `%TEMP%\rune-shell-session.json`. It is **never** Pulse's
  `%LOCALAPPDATA%\Pulse Browser\session.json`. The file contains browsing
  addresses, which may be sensitive. Bookmarks use a separate file and are
  untouched by this feature.
- **Sanitized against the REAL Rune policy:** production `session.rs` allows
  any `http`/`https` URL and only guards its own `pulse-home` namespace. Every
  restored or saved URL is therefore re-checked with this experiment's
  fail-closed `is_allowed_navigation` (the same predicate the per-tab Wry
  navigation veto uses) and reserved internal aliases are dropped. The exact
  offline page `https://rune-home.localhost/` is the only accepted local form;
  `rune-home.*` / `pulse-home.*` host lookalikes (paths, queries, explicit
  ports, encoded/Unicode dots, userinfo), `javascript:`, `data:`, `file:`,
  other schemes, `about:blank` and credentials are never restored or saved.
- **Malformed files are never silently overwritten:** startup only reads.
  Missing file = clean + writable. Malformed JSON / oversized / unreadable
  file = one offline tab, writes **disabled**, visible error in the status
  line, and the file left byte-for-byte untouched; all later persist attempts
  are skipped. JSON that parses but contains unsafe URLs is **sanitized** —
  the unsafe entries are dropped and the cleaned file is written on the next
  meaningful change (this is cleaning, not a malformed-file overwrite).
- **Meaningful changes only:** adding/closing/selecting a tab, and a tab's
  real page-load URL changing, trigger a save. A failed save is logged and the
  previous file is preserved (`save_session` writes a sibling temp file and
  renames); the in-memory UI action is not rolled back.
- **Login persistence (shared persistent profile):** only URLs + active index are stored in the session file; the WebView2 profile is a SEPARATE shared persistent store at `%LOCALAPPDATA%\RuneShell\WebView2`, so cookies/cache/sign-ins are shared across tabs + restored across restarts. Saved ALLOW permissions are reset to DENY at startup. Not private mode; no security guarantee. This is not a
  persistent browser profile and not production parity. No `with_ipc_handler`,
  no page-to-native path, no scripts.

## Pulse chrome redesign (this slice) — compact, product-facing UI

**Goal:** replace the debug-looking prototype chrome with a compact, attractive, original dark-steel/red Pulse browser chrome while preserving WebView geometry, input/keyboard functionality, profile, and all security behavior.

**What changed (user-facing):**
- **Compact Pulse layout:** `CHROME_TOP` is **138** logical px (tab strip 36 + nav 44 + bookmarks 36 + status 22). Actions/privacy are **mutually exclusive right-side panels** (not simultaneous): when open, the WebView2 child width is reduced so the page remains visible on the left. No full-width blank band and no vertical pushdown; panels are never hidden under the child HWND.
- **Tab strip:** dark steel strip with Pulse brand, scrollable tabs, active red accent, compact close/+ controls. Close controls are borderless/subtle (no heavy rectangular border) while keeping accessible labels and hit targets. No debug/demo controls.
- **Primary nav row:** one coherent row at 560/900 widths: Back, Forward, Reload, Home, flexible address field, Go, and a `⋯` actions menu. Address grows with `grow(1).min_w(0)` so it stays usable without pushing controls off-screen.
- **Actions menu (compact right-side panel):** the menu opens as a compact **right-side Rune panel** beside the WebView2 child. WebView2 width is reduced (page stays visible left); panel width is clamped on small windows so a minimum WebView width remains. It is organized into clear sections (Zoom, Tabs, Settings) with zoom controls, duplicate tab, close other/right, reopen closed tab, and **Settings & privacy**. Scrollable; Escape closes it; focus/click stays in Rune chrome (no overlay hidden under child HWND).
- **Settings & privacy panel (replacement):** selecting Settings & privacy opens a clean settings/privacy replacement panel (same reserved-band model, mutually exclusive with actions) with keyboard-accessible **Back to menu** and **Close** controls. Content is grouped into clear sections (Privacy status, Data locations, Notes), vertically scrollable, and height-bounded to preserve minimum WebView2 height.
- **Bookmarks bar:** compact scrollable bookmark chips (add/open/remove), same isolated file and fail-closed URL validation. Bookmark chips and remove controls are cleaned up (pill chips, subtle borderless remove X) while preserving accessible labels and hit targets.
- **Clean status line:** honest status only (loading/ready/error). Removed debug metrics (`tab N | tabs N | loading ... | url_known | scale | WxH | child [...]`). Actual download, pop-up/new-window, and permission blocks also surface concise native status feedback ("Download blocked" / "Pop-up blocked" / "Permission blocked") with no URL/path/permission details; callbacks are marshaled to the UI thread, late closed-tab events are ignored, status is shown only for the active tab, and session/permission/bookmark/load/history-safety warnings keep priority.
- **Removed from user-facing UI:** `Rune clicks`, `Remote (no IPC)`, `Local page` button, and debug status metrics. **Core functionality kept:** Home still navigates to the embedded local page through the same safe path; navigation/address/back/forward/reload/zoom/duplicate/reopen/close-other/privacy still work.
- **Discoverability:** zoom, duplicate tab, close other tabs, close tabs to the right, reopen closed tab, and Settings & privacy are in the accessible sectioned `...` actions menu (keyboard/focusable buttons, right-side panel). Keyboard shortcuts include Ctrl+L/T/W/Shift+T/R, Ctrl+Tab/Ctrl+Shift+Tab, Alt+Left/Right, Ctrl+=/-/0 zoom, and Escape to close an open panel (see Native keyboard shortcuts).

**Security/integrity preserved:** no new unsafe or remote IPC, no injected page scripts, no `with_ipc_handler`, fail-closed nav/download/popup/permission behavior unchanged, startup shared-profile permission revocation unchanged, session/bookmarks isolated files unchanged, malformed-file protections unchanged, WebView2 child layout still uses effective chrome top.

**Evidence (2026-12-03 UI menu/tabs/bookmarks polish + 560x424 clipping fix):**
- `cargo check` in `experiments/rune-shell`: **Finished dev profile**, exit 0.
- Focused headless validation passed: `native_zoom_controls_are_bounded_per_tab_and_render`, `privacy_panel_toggle_renders_and_toggles_state`, `privacy_panel_copy_is_honest_and_complete`, `privacy_panel_renders_open_folder_buttons`, `chrome_accessibility_semantics_and_hit_targets`, `tab_strip_single_tab_is_bounded_and_address_is_focusable`, `address_bar_click_focuses_and_allows_editing_headless` (all passed in focused runs).
- Additional headless Rune layout probe (temp copy, no source edits in probe run; real fix in main.rs) at 560x424 and 1600x900 with actions/privacy/both states: **PROBE_BAD count=0** for all cases after fix. Bounded heights preserve `MIN_WEBVIEW_HEIGHT` (120px) at 560x424; panels scroll vertically when bounded.
- White-flash/startup hardening (code-evidenced, not GUI-verified): new WebView2 children are created hidden/unfocused with actual geometry when available and shown by `relayout()` only when active/correctly laid out. `relayout()` uses safe fallback bounds when geometry is unknown and keeps webviews hidden until `permissions_ready`. Restore-active creation failure falls back to another valid tab webview or fails closed with explicit error. Best-effort focus is applied on explicit user-intent tab add/close (no startup SetFocus). Matched shortcut repeats are consumed in Rune `on_key_capture`; WebView built-in accelerators were **not** disabled (tradeoff documented).
- No real GUI/WebView2 window launched; no release build overwrite; no visible-window/global-input smoke tests run. Real Windows rendering/focus/beep still needs manual confirmation.

## Rune Kit integration (this slice) — real rune-kit controls, Pulse-themed

**Goal:** integrate Rune Kit directly into `experiments/rune-shell` to improve Pulse interface consistency and speed UI development, while preserving all security/keyboard/session/bookmarks behavior and keeping the Rune+Wry/WebView2 architecture.

**What changed:**
- **Real dependency:** added `rune-kit` to `experiments/rune-shell/Cargo.toml` from the same pinned Rune checkout/rev (`72250ec391bf3d2528b84f2c4616f36e9ffcf9a4`, `default-features = false`). No broad dependency churn outside rune-shell.
- **Pulse-themed Kit (not defaults):** `pulse_kit()` builds a `Kit` from `PaletteSeed` and overrides palette/metrics for the dark steel + restrained red Pulse look (steel surfaces, red focus/accent, compact chrome button/icon metrics, flat switch look). This keeps rune-kit controls visually aligned with Pulse instead of using neutral defaults.
- **Replaced suitable buttons with rune-kit controls:** `chrome_icon_button`/text button helpers now build real `rune_kit::IconButton`/`rune_kit::Button` controls with preserved keys, labels, handlers, disabled states, active state, and bounded layout. Toolbar nav/home/actions, address Go, bookmark toggle, privacy panel actions, and actions-menu items now go through rune-kit. Tab new/close and bookmark remove also use rune-kit icon buttons.
- **Side menu/components:** actions and privacy remain native Rune right-side panels (mutually exclusive, WebView2 width reserved, no vertical pushdown, no overlay behind the WebView2 child HWND). Menu items/buttons inside those panels use rune-kit controls for consistent styling/a11y/focus/disabled behavior.
- **No overlay behind WebView2:** Rune-kit overlay components (Menu/Popover/Dialog/Tooltip/Select/etc.) are intentionally **not** used because Rune-rendered overlays would sit behind the native WebView2 child HWND. In-flow panels/layout reservation are used instead.

**Preserved:** no remote IPC, no injected page scripts, no `with_ipc_handler`, fail-closed nav/download/popup/permission behavior, startup shared-profile permission revocation, session/bookmarks isolated files + malformed-preserve semantics, keyboard shortcuts, WebView2 bounds/layout, and no foreground stealing/global keys.

**Evidence (this slice; focused, no broad suite):**
- `cargo check` in `experiments/rune-shell`: **Finished dev profile**, exit 0 (warnings pre-existing/known).
- Headless Rune tree captures (no visible window/global input): `--tree --size 560x720 --settle` and `--tree --size 900x720 --settle` both completed; the 560 tree includes rendered keys for rune-kit-integrated controls: `tabs/new`, `toolbar/back`, `address/go`, `toolbar/actions`, `bookmarks/add`.
- Not run: full cargo test suite, real GUI smoke, release build overwrite, pixel screenshot review.

**Caveats:** rune-kit icon glyphs are limited; nav/home/menu icons are small custom `rune::Icon` SVGs defined in rune-shell. Rune-kit Button/IconButton styling is themed via Kit metrics/palette, but final real-GUI look should be visually confirmed on Windows. No security/privacy/production-parity claims.

## Persistent bookmarks (native Rune UI; isolated file)

- **Bookmark star in address bar:** the star inside the right edge of the address field adds/removes the **active
tab's** remote page; each saved URL is a clickable chip that **opens** in the
active tab, with its own `x` to **remove** it. Title is the hostname (no title
editing). **All saved bookmarks are accessible:** the bookmark star lives in the address bar; saved bookmark chips live in a native horizontal scroll viewport (`El::scroll_x`) inside the fixed-height bookmarks bar below, so no bookmark is hidden behind a `+N more` cap and the WebView2 child below chrome is never overlaid. Errors/status appear in the bar and status line. Focused narrow 560px verification (isolated, headless Rune `--tree --size 560x720 --settle`, 8 bookmarks): all 8 chips/remove controls present in tree (`bookmark/0..7`, `bookmark/0/remove..7/remove`, focusable buttons); off-viewport items inside `scroll_x`. Headless `--script` scroll+click reached remove handler for `bookmark/7` (committed, file count 7) and invoked open handler for `bookmark/6` (logged; navigation blocked by `permissions_not_ready` in that headless run, no real WebView2). Not pixel/GUI automation; not production parity.
- **Shared implementation, isolated build:** the experiment compiles Pulse's
  existing `src/bookmarks.rs` **directly** via `#[path = "../../../src/bookmarks.rs"]`
  (same validation, normalization, de-duplication and atomic save; not a copy,
  not the production crate). Only `experiments/rune-shell/{Cargo.toml,src/main.rs,...}`
  changed; **no production file was edited**. `serde`, `serde_json` and `url`
  are direct deps here but were already locked transitively.
- **Isolated path:** `RUNE_SHELL_BOOKMARKS` overrides the file; default is
  `%TEMP%\rune-shell-bookmarks.json`. This is **never** Pulse's
  `%LOCALAPPDATA%\Pulse Browser\bookmarks.json`. The file contains the URLs
  the user bookmarked (possibly sensitive).
- **No overwrite on malformed files:** startup only reads. Missing file =>
  empty + writable. Invalid/duplicate/malformed/oversized/unreadable file =>
  empty, writes **disabled**, visible error in the bar, and the file left
  byte-for-byte untouched. Add/remove clone the store, save the clone, and
  commit in-memory state **only after a successful save**; a failed write
  changes nothing.
- **Wry remote safety preserved:** the embedded local page (and normalized
  host lookalikes) cannot be bookmarked; opening a bookmark re-validates with
  the shared URL validator **and** the experiment's fail-closed navigation
  policy, then goes through the normal `navigate_to` path (address
  normalization + per-tab Wry navigation veto). No `with_ipc_handler`, no page
  to native path, no init scripts. Adding a bookmark needs a known current URL;
  offline/missing URL simply reports that it cannot bookmark.

## Persistent session restore (isolated file; tabs + active tab)

- **Restart restore:** open tabs and the selected tab are restored from a plain
  JSON `{ "tabs": [urls...], "active_index": n }` file. On a clean startup each
  persisted URL becomes its **own native tab and its own isolated Wry child
  webview** (separate child HWND, handlers; shared `WebContext` + ONE shared persistent profile;
  profile); the restored active tab is selected and is the only visible one.
  With no file, startup is one offline tab at `https://rune-home.localhost/`.
- **Shared implementation, isolated build:** the experiment compiles Pulse's
  existing `src/session.rs` **directly** via
  `#[path = "../../../src/session.rs"] mod session` (same schema, bounded to
  1 MiB / 100 tabs, URL validation on load and save, temp-file-then-rename
  write that preserves the previous file on failure). It is not a copy and not
  the production crate; **no production file was edited**.
- **Isolated path:** `RUNE_SHELL_SESSION` overrides the file; default is
  `%TEMP%\rune-shell-session.json`. It is **never** Pulse's
  `%LOCALAPPDATA%\Pulse Browser\session.json`. The file contains browsing
  addresses, which may be sensitive. Bookmarks use a separate file and are
  untouched by this feature.
- **Sanitized against the REAL Rune policy:** production `session.rs` allows
  any `http`/`https` URL and only guards its own `pulse-home` namespace. Every
  restored or saved URL is therefore re-checked with this experiment's
  fail-closed `is_allowed_navigation` (the same predicate the per-tab Wry
  navigation veto uses) and reserved internal aliases are dropped. The exact
  offline page `https://rune-home.localhost/` is the only accepted local form;
  `rune-home.*` / `pulse-home.*` host lookalikes (paths, queries, explicit
  ports, encoded/Unicode dots, userinfo), `javascript:`, `data:`, `file:`,
  other schemes, `about:blank` and credentials are never restored or saved.
- **Malformed files are never silently overwritten:** startup only reads.
  Missing file = clean + writable. Malformed JSON / oversized / unreadable
  file = one offline tab, writes **disabled**, visible error in the status
  line, and the file left byte-for-byte untouched; all later persist attempts
  are skipped. JSON that parses but contains unsafe URLs is **sanitized** —
  the unsafe entries are dropped and the cleaned file is written on the next
  meaningful change (this is cleaning, not a malformed-file overwrite).
- **Meaningful changes only:** adding/closing/selecting a tab, and a tab's
  real page-load URL changing, trigger a save. A failed save is logged and the
  previous file is preserved (`save_session` writes a sibling temp file and
  renames); the in-memory UI action is not rolled back.
- **Login persistence (shared persistent profile):** only URLs + active index are stored in the session file; the WebView2 profile is a SEPARATE shared persistent store at `%LOCALAPPDATA%\RuneShell\WebView2`, so cookies/cache/sign-ins are shared across tabs + restored across restarts. Saved ALLOW permissions are reset to DENY at startup. Not private mode; no security guarantee. This is not a
  persistent browser profile and not production parity. No `with_ipc_handler`,
  no page-to-native path, no scripts.

## Crowded 560px toolbar — FIXED (one substantial usability/design issue)

**Problem (measured, not guessed).** The native chrome used to put **all 12
toolbar controls in ONE 48px row** with no wrapping and no horizontal scroll.
At a narrow **560px** window width the row's content (~900px) overflowed the
window. Rune's headless tooling (`rune-shell --tree out.json --size 560x720
--settle`, same `view` the native app renders) measured, BEFORE the fix,
on the `toolbar` row (bounds `[0,32,560,48]`, 12 children):

- **6 of 12 controls outside the 560px window bounds**;
- **Back (Alt+←) at x=-280.5**, **Forward (Alt+→) at x=-179.7**,
  **Reload (Ctrl+R) at x=-58.7** pushed off the LEFT edge;
- **Remote (no IPC) at x=542.2 (right=654.4)**, **Rune clicks at x=662.4**,
  **Privacy at x=768.2** pushed off the RIGHT edge;
- no wrapping, no scroll, no overflow affordance → those controls were
  **unreachable**; **functional navigation (Back/Forward/Reload) broke at
  560px**. Row was also horizontally centered (`.center()`), which pushed
  left-edge controls to negative x as content exceeded the row.

**Fix (this slice; minimal, additive; NOTHING removed).** The single
`toolbar` **row** became a fixed-height `toolbar` **column** with **two
deterministic rows**; total toolbar height went **48 -> 84** logical px
(`TOOLBAR_PRIMARY_HEIGHT`=**44** + `TOOLBAR_SECONDARY_HEIGHT`=**40**;
`TOOLBAR_HEIGHT`=**84**), and `CHROME_TOP` **190 -> 226** (tab 32 +
toolbar 84 + address 44 + bookmarks 44 + status 22). **Every control keeps
its element key, accessible label, handler, enabled state and order.**
WebView2 children re-lay-out below the taller chrome via the existing
`effective_chrome_top`/`child_bounds` path (no overlap; **page layout
preserved**). Centering removed on the toolbar; no removal of any feature.

- **Row 1 `toolbar/primary`** (always visible at 560px): **Back (Alt+←)**,
  **Forward (Alt+→)**, **Reload (Ctrl+R)**, **Home** + **Privacy** pinned
  right (`.justify_between`).
- **Row 2 `toolbar/secondary`**: **Zoom out**, **Zoom N%**, **Zoom in**,
  **Local page**, **Duplicate tab**, **Remote (no IPC)**, **Rune clicks** +
  **`.scroll_x()` + `.min_w(0)`** safety so nothing is ever lost off-edge
  (same horizontal-scroll pattern as the tab strip; reachable via
  scroll-left/right; no key/label change).

**Accessibility preserved.** Unchanged keys: `toolbar/back`,
`toolbar/forward`, `toolbar/reload`, `toolbar/home`, `toolbar/zoom-out`,
`toolbar/zoom-reset`, `toolbar/zoom-in`, `toolbar/local`,
`tabs/duplicate`, `toolbar/remote`, `toolbar/click`, `toolbar/privacy`;
unchanged accessible names (e.g. "Back (Alt+←)", "Reload (Ctrl+R)",
"Remote (no IPC)", "Privacy ▸/▾", "Zoom N%"). Native keyboard chords
unchanged. **Security unchanged:** no feature removed, no gate touched, no
IPC added, no new network/permission surface; fail-closed nav/download/
popup/permission + startup revocation intact.

**Evidence (this slice; honest).**

- **Headless Rune render + accessibility tree** at **560x720**, scale 1,
  same `view`; `--settle`; `rune-shell --tree ... --size 560x720`:
  `toolbar` **[0,32,560,84]**; `toolbar/primary` **[0,32,560,44]**,
  **5 kids, 0 overflow** (Back [6,…,92.8], Forward, Reload, Home,
  Privacy [481.7,…,72.3, right=554]); `toolbar/secondary`
  **[0,76,560,40]**, **7 kids**; all **12 keys present with exact labels**;
  secondary advertises **scroll-left/scroll-right/scroll-up/scroll-down/
  set-scroll-offset**. No residual horizontal offsets on the toolbar at
  560px; the separate address-row overflow was fixed in its own slice
  (see "Address-row overflow — FIXED (this slice)" below).
- **Screenshot capture (PNG)** via Rune's `--snap ... --size 560x720
  --settle` (and `--size 900x720`) produced valid PNGs
  (PNG magic `89504e470d0a1a0a`; ~78 KB @560 / ~88 KB @900). **NOTE: this
  model cannot view images**; evidence is the programmatic accessibility
  tree above + valid-PNG check, not a visual pixel review. No pixel
  screenshot was attached.
- **Real native app, isolated scratch profile** (`LOCALAPPDATA`+`TEMP`/
  `TMP`+`RUNE_SHELL_SESSION`/`RUNE_SHELL_BOOKMARKS` -> scratch; nothing
  real read/written; production Pulse untouched): **12s bounded run**,
  app started, WebView2 child created, **`permission_gate ready
  saved_allow_revoked=true no_remote_before=this`**, **`ipc=none
  remote_no_ipc=true`**, **`isolated_from_production=true`**, offline
  home **`https://rune-home.localhost/`** loaded, title **"Pulse //
  Local start"**, session persisted to scratch, killed after 12s; no
  security weakening.
- **Applied WebView2 child bounds, real app** (bounded
  `RUNE_SHELL_SELFTEST=1`, isolated scratch profile; self-quit;
  `RUNE_SHELL_SELFTEST done`): initial **`child=pos=0,226 size=900x616
  physical scale=1.000 window=900x842`**, **`webview_bounds=Some((0, 226,
  900, 616))`**; resize -> **`pre_child=Some((0, 226, 900, 616))` ->
  `post_child=Some((0, 226, 1100, 534)) applied=[pos=0,226 size=1100x534
  ...]`**; active/hidden re-laid out; base `CHROME_TOP`=**226**;
  **`pos=0,round(226*scale)`**. **Safeguards intact:**
  `nav_allowed=6 nav_blocked=6 new_window_blocked=1 download_blocked=1
  download_completed=1 permission_requests=1 permission_denied=1`;
  blocked-nav/popup/download/permission probes all pass; window initial
  height now **842** (=592+226+24; was 806 at CHROME_TOP=190).
- **`cargo build`** exit 0; **`cargo test`** -> **51 passed, 0 failed**
  (incl. `rune_native_click_button_updates_state`,
  `native_zoom_controls_are_bounded_per_tab_and_render`,
  `privacy_panel_toggle_renders_and_toggles_state`, keyboard,
  `home_button...`, `many_tabs_render_in_a_horizontal_scroller`); no new
  tests added; **no production Pulse file touched**; no release build
  claimed for this slice (debug used).
- **Focused runtime scope; NOT proven:** no GUI automation / keypress
  replay; no pixel screenshot *visual* review (no image input); no real
  page load through address bar in headless; privacy panel + zoom re-layout
  covered by unit tests; **no production parity**; no security guarantee.

**Known limits (honest).**

- **Horizontal scroll on row 2** is a safety net; at 560px
  **Rune clicks** sits just past the right edge and is reached by scrolling
  (or it fits at wider widths); it remains keyboard/focus reachable; no
  feature removed.
- Window can be made very narrow; row 1 (~250px + Privacy) is designed to
  fit ≥560px; narrower than that row 1 may clip (not measured).
- No pixel screenshot visual review (no image input for this model);
  evidence is the accessibility tree + valid PNG + real-run logs.
- **Windows close sound (unresolved, not GUI-verified):** closing tabs/windows was reported to produce a Windows sound. Investigated code paths: Rune `on_key_capture` consumes matched shortcuts; WebView2 `AcceleratorKeyPressed` sets handled before dispatch; last-tab close is disabled/non-focusable. No Rust/Wry code path found that explicitly emits `MessageBeep`. Real Windows GUI reproduction not verified in this headless environment; not globally silenced.
- **White rectangle flash on open (code-evidenced mitigation, not GUI-verified):** `WebViewBuilder::with_background_color((8,9,11,255))` is set for tab webviews; in Wry 0.58.2 this maps to WebView2 `DefaultBackgroundColor` on Windows. Visual flash reduction not confirmed by real GUI capture in this environment.
- **Address focus handoff (Windows, not GUI-verified):** explicit address focus intent (Ctrl+L and address `text_input.on_focus_change` focus gain) calls Wry `WebView::focus_parent()` to hand Win32 focus from the WebView2 child to the Rune parent. Wired narrowly (no page/other-app focus, no window-deactivation trigger, no focus loop, no reentrant RefCell borrow, no TextEdit mutation; preserves cursor selection/user edit handling). Headless tests cover triggering conditions/debug build only; **real Windows focus behavior is unverified** in this environment.

## Address-row overflow — FIXED (this slice)

**Confirmed bug (measured BEFORE, real `view`, headless Rune).** The
`addressbar` row is `.w_full()` + padding 8 + gap 8 with trailing
**Go** + **Address (Ctrl+L)** (`address/focus`) siblings, but the
address `text_input` was forced `.w_full()` (width:100%). Rune's base
element style is **flex-shrink: 0**, so 100% + siblings + padding + gap
overflowed the row. At **560px**: addressbar **[0,116,560,44]**, address
**x=-71.734375, w=544**, **`address/focus`** past the right edge. Same
at **900px** (address x negative / `address/focus` past right).

**Fix (minimal, additive; NOTHING removed).** Replace `.w_full()` on
the address field with **`.grow(1.0).min_w(0.0)`**: the field flexes
into the space left by Go + `address/focus` (CSS `flex: 1 1 0`;
shrink allowed; no content-based min-width floor) instead of forcing
100%. **No element key, accessible label, role, handler, enabled state,
order, padding, gap, height, radius, font or any geometry constant
changed.** Row itself (`.w_full` + padding 8 + gap 8 + center +
`ADDRESS_BAR_HEIGHT`=**44** + input height **32**) unchanged;
**`CHROME_TOP`=226** unchanged; **WebView2 child bounds unchanged**
(re-layout path untouched).

**Preserved (verified).** Usable width: address field w=**384.53 @560**
/ **724.53 @900** (was x-negative + w=544 overflowing); **Go** kept;
**focus control kept**; **focus accessibility kept**: `address`
focusable **role textbox** label "Address (Ctrl+L)", `address/go`
focusable **role button** "Go", `address/focus` focusable **role
button** "Focus address bar (Ctrl+L)" + `tx.focus`/`select_all_text`
unchanged; **Ctrl+L** path unchanged.

**Security unchanged:** no feature removed; no gate touched; no IPC
added; no new network/permission surface; `normalize_address` +
`is_allowed_navigation` + Wry nav veto + fail-closed startup
revocation + per-request deny + no remote IPC intact (see focused
runtime evidence).

**Evidence (this slice; honest; actual tree bounds, not eyeballed).**
Focused regression test
`address_row_controls_stay_within_window_at_560_and_900` builds the
**real `view`** in a headless `rune::Runtime`, runs one frame, reads
**`ElementInfo.rect`** (`[x,y,w,h]`, points, scale 1), height 640,
`State::default()`; asserts for **560 AND 900**: every control present;
`x >= 0`; `x + w <= width`; `w,h > 0`; child inside `addressbar`;
`addressbar` inside window; address usable width `>= 32`; focusability
+ role + label preserved. **Measured output:**

- **width=560** addressbar `[0,116,560,44]`;
  address `[8,122,384.53125,32]`;
  address/go `[400.53125,123.875,29.5,28.25]`;
  address/focus `[438.03125,123.875,113.96875,28.25]`
  (right edge **552 <= 560**).
- **width=900** addressbar `[0,116,900,44]`;
  address `[8,122,724.53125,32]`;
  address/go `[740.53125,123.875,29.5,28.25]`;
  address/focus `[778.03125,123.875,113.96875,28.25]`
  (right edge **892 <= 900**).

**Before (failing) recorded:** width=560 address `[-71.734375,122,544,32]`
-> `address x -71.734375 is negative`; address/focus past right; the
same overflow at width=900 was already recorded in this README and by
the prior measurement slice. **After: test passes** (`1 passed`; focused
`cargo test address` -> **2 passed, 0 failed**; not the broad suite).

**`cargo build`** exit 0 (dev); **`cargo build --release`** exit 0,
**no warnings**; rebuilt shared release binary
**`experiments/rune-shell/target/release/rune-shell.exe`**
(**29,341,696 bytes**); previously shared path is current. **`cargo
test` count note:** one new focused test added; no other tests touched.

**Focused runtime (bounded, isolated scratch; NOT broad suite).** Real
native app, debug build, **`RUNE_SHELL_SELFTEST=1`**, scratch
`LOCALAPPDATA`+`TEMP`/`TMP`+`RUNE_SHELL_SESSION`/
`RUNE_SHELL_BOOKMARKS`, 25s cap; **self-quit
`RUNE_SHELL_SELFTEST done`**; **applied WebView2 child
`pos=0,226 size=900x616` -> resize `pos=0,226 size=1100x534`;
`CHROME_TOP=226` unchanged**; **safeguards intact**
`nav_allowed=6 nav_blocked=6 new_window_blocked=1 download_blocked=1
download_completed=1 permission_requests=1 permission_denied=1`;
**fail-closed `permission_gate ready saved_allow_revoked=true`**;
**`ipc=none remote_no_ipc=true`**; **no production profile touched**;
scratch removed/isolated. **Still NOT proven:** no GUI automation /
keypress replay; no pixel screenshot *visual* review; **no production
parity**; no security guarantee; width-560 **native-window** visual
check not separately run (560 bounds verified headlessly on the real
`view` tree).

## Settings & privacy panel (native Rune UI; toggled; honest shared-profile status)

- **Native, user-visible, honest:** a **Settings & privacy** toggle button (`toolbar/privacy`, native Rune button) and a **History** panel (`toolbar/history`) open as compact right-side Rune panels (mutually exclusive with other side panels). They reserve right-side width so the WebView2 child is never covered.
- **Collapsed (default):** no side panel inset; WebView2 uses full available width below chrome. **Expanded:** the panel reserves right-side width (clamped on small windows to preserve minimum WebView width), and every tab's WebView2 child is re-laid out to the left of it. **No overlapping webview:** the child HWND never covers the Rune panel.
- **Clean sectioned layout (honest copy; no private-mode claim; no remote IPC; no security guarantee):** the panel is organized into **Privacy status**, **Data locations**, and **Notes** sections. It states: ONE shared persistent WebView2 profile (`%LOCALAPPDATA%\RuneShell\WebView2`; isolated from production Pulse; nothing shared with production; nothing wiped; not auto-deleted); **cookies/logins shared across tabs + persisted; restored across restart**; **startup fail-closed saved ALLOW->DENY revocation before remote nav + per-request deny**; profile files left on disk; **downloads, popups/new windows and permission prompts are blocked** (fail-closed, per tab); **bookmarks and session URLs persist separately** (isolated files; session stores URLs only; no cookies/logins in session; malformed preserved + writes disabled). **History is opt-in, OFF every launch, not private**: recorded only from proven `NavigationStarting` -> `NavigationCompleted` success with original consent generation snapshot per navigation ID (including redirects); query retained, fragment removed; no Wry Finished/source trust; on unsafe/unprovable mapping it fails closed and surfaces a safety cutoff to the user. Actual persistent profile/session/bookmarks/history paths are **disclosed clearly**; non-destructive **Open profile/session/bookmarks/history folder** buttons (Windows Explorer, known app-owned paths only, no shell interpolation, no deletion/clearing) are available. **No remote IPC** - pages cannot invoke native code; no scripts added; **not a private-mode claim**; **no security guarantee**; **no overlapping webview**.
- **History panel (native Rune side panel):** opt-in OFF by default each launch. When enabled, records only proven successful main-frame navigations (NavigationStarting->NavigationCompleted, original consent generation snapshot, no Wry Finished/source trust). Query retained, fragment removed. Not private. Separate RuneShell user data path (`%LOCALAPPDATA%\RuneShell\UserData\history.json` by default, `RUNE_SHELL_HISTORY` override). Corrupt/unreadable files are preserved byte-for-byte and writes disabled; no automatic migration/delete. The panel provides open/delete/clear with navigation membership revalidation; clear preserves the history ID watermark. Safety cutoff and navigation history attach failure are fail-closed, surfaced clearly in the UI/status, and block recording for the affected live tab (no false "tracked" claim; existing history safety-disabled semantics). Late safety-cutoff callbacks for closed tabs are ignored.
- **No new fake features:** panels are status/controls with real handlers; no new IPC, no scripts, no injected state, no page->native path, no remote IPC; safeguards untouched; production Pulse untouched.

## Non-disruptive testing (agents / do not steal focus)

**Problem:** real WebView2/rune-shell GUI runs create visible windows and can
steal focus, interrupting the user's desktop. Agents must not launch visible
windows or send global keys during normal work.

**Preferred (non-disruptive, headless):**
- **Rune tree/unit tests (no WebView2 window):** run `cargo test` in
  `experiments/rune-shell`. These use `rune::Runtime` headless for layout,
  state, shortcut mapping, and rendering assertions where covered. Prefer this
  path for UI chrome/logic regressions.
- **Static checks:** `cargo check`, `cargo clippy` (scoped as needed), and
  targeted `cargo test <name>`.

**Real WebView2 UI (disruptive; opt-in only, isolated desktop/session):**
- The env-gated selftests (`RUNE_SHELL_SELFTEST=1`,
  `RUNE_SHELL_BOOKMARK_SELFTEST=1`, `RUNE_SHELL_SESSION_SELFTEST=1`,
  `RUNE_SHELL_SHARED_PROFILE_SELFTEST=1`, `RUNE_SHELL_ZOOM_SELFTEST=1`)
  launch real rune-shell/WebView2 windows. They are bounded and opt-in, but
  **visible**; run them only on an isolated desktop/session, never while a user
  is working.
- `tests/shared-profile-smoke.ps1` launches visible WebView2 windows. It
  **refuses by default**; opt in with `-AllowVisibleWindow` or
  `RUNE_SHELL_ALLOW_VISIBLE_SMOKE=1` only on an isolated desktop/session.
- `tests/shortcut-focus-smoke.ps1` is **focus-stealing by design**
  (SetForegroundWindow + mouse click + global SendKeys). It **refuses by
  default**; opt in with `-AllowFocusStealing` or
  `RUNE_SHELL_ALLOW_FOCUS_STEALING_SMOKE=1` only on an isolated desktop/session.

**Windows options evaluated (honest limitations):**
- **Separate Windows desktop (isolated smoke test implemented; bounded):**
  `tests/isolated_win32_desktop_smoke.rs` creates a NEW Win32 desktop
  (`CreateDesktopW`), launches a child with `STARTUPINFOW.lpDesktop` +
  `CREATE_SUSPENDED` + kill-on-close Job Object, captures a PrintWindow BMP to
  temp, and cleans up only created handles/job/desktop/scratch. It uses **no**
  SwitchDesktop/OpenDesktop/SetForegroundWindow/SetActiveWindow/SetFocus/
  SetThreadDesktop/input injection and does not touch unrelated processes.
  Default mode runs a minimal Win32 child (not full rune-shell). It is
  non-disruptive by design and passed in this pass (1 passed;
  `keyboard_focus_validated=false`, `parent_desktop_unchanged=true`,
  `parent_foreground_unchanged=true`). This does **not** prove
  focus-dependent WebView2 shortcut behavior; real focus behavior still requires
  explicit, opt-in, isolated desktop validation with clear limits.
- **Hidden/minimized/non-foreground window:** may avoid some disruption, but
  WebView2 visibility/focus behavior differs; minimized/hidden windows cannot
  reliably prove focus-dependent shortcuts. Not claimed as proof.
- **Headless WebView2:** not a drop-in for real focus/keyboard routing; focus-
  dependent shortcuts (Ctrl+T/Ctrl+W while WebView2 page has focus) **cannot be
  proven headlessly**. Unit tests cover pure chord mapping; real focus behavior
  requires an explicit, opt-in, isolated desktop smoke run.

**Agent rules:** do not launch visible rune-shell/WebView2 windows; do not send
global keys; do not kill unrelated processes; check for existing rune-shell
processes before building release; prefer `cargo test` and headless Rune
Runtime checks.

## Bounded self-test

`RUNE_SHELL_SELFTEST=1` spawns a **bounded** scenario on a side thread (all
waits timeout; no unbounded waits; no GUI automation; **no unsafe**), then
`AppHandle::quit`. **One** bounded practical runtime check; **not** a broad
test suite. Real WebView2 + remote `https://example.com`, no clicking, **no
remote IPC**. Output `check.out`. Machine-readable `RUNE_SHELL_SELFTEST
...` + `RUNE_SHELL_TABS ...`. This full multi-tab check was re-run after the page-title slice; `check.out`
now also carries the fresh `RUNE_SHELL title` / `RUNE_SHELL_SELFTEST tabs title`
evidence.

A separate, **focused** bookmarks check uses `RUNE_SHELL_BOOKMARK_SELFTEST=1`
with `RUNE_SHELL_BOOKMARKS` pointing at a throwaway file. It runs two bounded
launches (clean file, then a deliberately malformed file) and self-quits.
Output `check-bookmarks.out`. It does not replace the full check and is not a
broad test suite.

**Exactly the requested two-tab check + safeguards + resize + teardown:**

1. wait initial local `page_load finished` (tab1 `https://rune-home.localhost/`);
2. **ADD** tab2 (`add_tab`); wait tab2 local finished; report `tab_count=2`,
   `active`, tab1 URL preserved, `webviews=2`, `RUNE_SHELL_TABS add`;
3. **INDEPENDENT NAVIGATION**: **select** tab1; navigate **only** tab1 to
   `example.com` (real address+submit); wait tab1 `https://example.com/`
   finished; report tab1 url + `can_go_back`, **tab2_unchanged=true**,
   tab2 `can_go_back=false`, active address; (navigating one tab never
   affects the other; per-tab history);
4. **SWITCH** to tab2; report active, tab2 url + address, tab2 `can_go_back`,
   **tab1_preserved=true**, active webview bounds; per-tab state preserved;
5. **CLOSE** active tab2; report `closed_webview_removed=true`,
   `tab_count=1`, active tab1, `webviews_remaining=1`, tab1 url +
   `can_go_back` preserved; then tab1 **go_back** still works
   (`tab1_back_after_close`, can_go_forward=true); no late event applied to
   tab1;
6. **safeguard probes on the active tab** (empirical, bounded, non-fatal):
   blocked nav (`file`,`data`,`javascript`,`vbscript`,credentials,
   `about:config`; url_unchanged + no new finished-to-different-allowed +
   nav_blocked; honest `javascript:` note); popup blocked; harmless blob
   download blocked (nothing written; completed success=false); notification
   permission denied; totals;
7. **resize/DPI**: `WindowHandle::resize_instant((1100,760))`; active +
   hidden re-laid-out physical; `webview.bounds()`; pre/post;
   cross-monitor DPI note;
8. `RUNE_SHELL_SELFTEST done`; `RUNE_SHELL_TABS teardown dropped=N
   webviews_remaining=0`; clean `AppHandle::quit`; app_exit=0.

## How it integrates

Rune exposes its host native window. Build each tab's Wry child inside
`WindowHandle::with_raw_handle` (borrowed handle valid) via `build_as_child`;
safe `ChildWindow` adapter; both Rune + Wry use `raw-window-handle 0.6`.
**`App::on_window`** builds tab1; **Rune-native tab actions** build/close
tabs later on the UI thread using the saved `WindowHandle`; `app_handle.update`.
per-tab `wry::WebView` + **one shared `wry::WebContext`** (shared persistent profile, dropped last) in a UI-thread
`thread_local` map keyed by stable id; ordered drop; **no `unsafe`**;
**`app.on_close` + `app.on_quit` + post-`run` teardown**. `App::on_window_geometry`.
**No remote IPC.** ONE shared persistent profile; single shared `WebContext`. No `unsafe` in rune-shell.

## Pinning & workspace patches

- Rune (official `github.com/anomalyco/rune`, branch `dev`, **not** `rune-rs`)
  pinned rev `72250ec391bf3d2528b84f2c4616f36e9ffcf9a4`.
- **Rust 1.99.1**; pinned. **Wry pinned `0.58.2`** (same as Pulse).
- Own `[workspace]`; **`[patch.crates-io]`** copies Rune's patched crates
  (same git URL+rev). **Windows MSVC + WebView2 Runtime**; no Pulse changes;
  no `unsafe`.

## Verification performed

**`cargo build`** (toolchain 1.99.1, Windows MSVC) -> `Finished dev profile`,
**exit 0**, both before and after the bookmarks changes and again after the
keyboard-shortcut slice (final rebuild clean, **no warnings**). An earlier
**`cargo check --tests`** exit 0 (test cfg compiles). **No broad test suite was
run.** **No `unsafe` in rune-shell. No remote IPC. Production Pulse untouched.**

**Focused privacy-panel validation (this slice):** `cargo build` in
`experiments/rune-shell` -> `Finished dev profile`, **exit 0**, clean compile
(no warnings); focused `cargo test privacy` -> **2 passed, 0 failed**, exit 0:
`privacy_panel_toggle_renders_and_toggles_state` (headless Rune runtime render
+ toggle + effective-chrome-top no-overlap check) and
`privacy_panel_copy_is_honest_and_complete` (every honest claim present:
ONE shared persistent profile, cookies/logins shared + persisted, saved ALLOW reset to DENY,
temp files may remain, downloads/popups/permissions blocked, bookmarks/session
URLs separate, no private-mode claim, no remote IPC, no overlapping webview;
bounded line count); the panel starts collapsed (default) so the previously
validated `CHROME_TOP=190` bounds are unchanged; expanded reserves
`PRIVACY_HEIGHT`=230 and re-lays out the child below it. Full bounded
`cargo test` -> **43 passed, 0 failed**. No broad suite; no real-GUI run in
this slice; no production parity.

**One bounded validation for the keyboard slice** -- `cargo test` in
`experiments/rune-shell` (20 tests: 17 from the reused `src/bookmarks.rs`, 2
pre-existing experiment tests, and the new
`keyboard_shortcuts_map_to_native_actions`): **20 passed, 0 failed**, exit 0.
The pre-existing `rune_native_click_button_updates_state` renders the full tree
(including the new labels/button) through Rune's headless `Runtime` without
panic. This is a bounded check, **not** a GUI/keyboard automation run;
page-focus key delivery was **not** measured (see the scope limit above).

**Focused validation (page-title slice):** `cargo build` in `experiments/rune-shell`
-> `Finished dev profile`, **exit 0** (clean compile of the new snapshot wiring);
focused `cargo test` in `experiments/rune-shell` -> **41 passed, 0 failed**, exit 0
(incl. `untrusted_page_titles_are_bounded_and_sanitized`,
`tab_label_uses_real_title_then_host_then_id_and_real_loading`,
`many_tabs_render_in_a_horizontal_scroller`). **ONE bounded `RUNE_SHELL_SELFTEST=1`**
real multi-tab WebView2 + remote `https://example.com` run captured in
**`check.out`**: `RUNE_SHELL title tab=1 title=Example Domain`,
`RUNE_SHELL_SELFTEST tabs title tab=1 ok=true title=Example Domain loading=false`,
clean self-quit path; teardown `dropped=1 webviews_remaining=0`. No broad
suite; no GUI automation; no production parity.

**Focused bookmarks check (this slice)** -- `RUNE_SHELL_BOOKMARK_SELFTEST=1`
plus a throwaway `RUNE_SHELL_BOOKMARKS` path, two bounded launches captured in
`check-bookmarks.out` (both self-quit within the 120 s wait; the harness did
not capture a numeric exit code):

```text
RUNE_SHELL_BOOKMARK_SELFTEST startup writable=true error_visible=false bookmarks=0 ...
RUNE_SHELL_BOOKMARK_SELFTEST local_page_loaded=true remote_loaded=true
RUNE_SHELL bookmarks add url=https://example.com/ count=1 committed=true
RUNE_SHELL_BOOKMARK_SELFTEST add ok=true persisted=true count=1 ipc=none
RUNE_SHELL bookmarks open url=https://example.com/ tab=1 ipc=none
RUNE_SHELL_BOOKMARK_SELFTEST open ok=true back_to_local=true reopened=true url=https://example.com/ ipc=none
RUNE_SHELL bookmarks remove url=https://example.com/ count=0 committed=true
RUNE_SHELL_BOOKMARK_SELFTEST remove ok=true file_cleared=true count=0 ipc=none
RUNE_SHELL_BOOKMARK_SELFTEST done
RUNE_SHELL_BOOKMARK_SELFTEST startup writable=false error_visible=true bookmarks=0 ...
RUNE_SHELL bookmarks add SKIPPED reason=disabled committed=false
RUNE_SHELL bookmarks remove SKIPPED reason=disabled committed=false
RUNE_SHELL_BOOKMARK_SELFTEST malformed_preserved=true writes_disabled=true error_visible=true bookmarks=0 ipc=none
FILE_UNCHANGED=True AFTER={ "bookmarks": [ this is not JSON
```

This proves add -> persisted file -> open in active tab -> remove -> cleared
file, and that a malformed file is left byte-identical with writes disabled
and an error visible. It does **not** prove the full multi-tab navigation
check again after the layout change, nor any production parity.

**Focused session check (this slice)** -- `RUNE_SHELL_SESSION_SELFTEST=1` plus
a throwaway `RUNE_SHELL_SESSION` path, two bounded self-quitting launches
(`timed_out=false`; the harness did not capture a numeric exit code), captured
in `experiments/rune-shell/check-session.out`:

```text
RUNE_SHELL session startup ... tabs=2 active=1 writable=true error=false   (restore case)
RUNE_SHELL_SESSION_SELFTEST startup case=restore writable=true error_visible=false tabs=2 active=2 url=https://example.com/ ...
RUNE_SHELL_SESSION_SELFTEST restored ok=true tabs=2 active=2 urls=[https://rune-home.localhost/, https://example.com/] webviews=2 sanitized=true ipc=none
RUNE_SHELL session persist ... tabs=2 active=0 ipc=none
RUNE_SHELL_SESSION_SELFTEST persist ok=true active_index_0=true both_urls=true aliases_dropped=true ipc=none
RUNE_SHELL_SESSION_SELFTEST done
RUNE_SHELL_TABS teardown dropped=2 webviews_remaining=0
RUNE_SHELL session startup ... tabs=1 active=0 writable=false error=true      (malformed case)
RUNE_SHELL_SESSION_SELFTEST startup case=malformed writable=false error_visible=true tabs=1 ...
RUNE_SHELL session persist SKIPPED reason=disabled ipc=none
RUNE_SHELL_SESSION_SELFTEST malformed preserved=true writes_disabled=true error_visible=true tabs=2 ipc=none
RUNE_SHELL_TABS teardown dropped=2 webviews_remaining=0
RUNE_SHELL session load FAILED; writes disabled: session JSON error: expected ident ...   (stderr)
MALFORMED_FILE_UNCHANGED=True
```

The seeded file had two good URLs **plus** `javascript:`, `data:` and a
`rune-home.localhost.evil.example` lookalike; only the two good URLs were
restored and persisted, with the selected tab's index updated. The malformed
file stayed byte-identical after explicit persist attempts, with writes
disabled and a visible error. This is one bounded check, **not** a broad test
suite; the full multi-tab `RUNE_SHELL_SELFTEST` was **re-run** after the
page-title slice, and no production parity or login persistence is claimed.

**Gamer start page slice (this slice):** `cargo build` in `experiments/rune-shell`
-> `Finished dev profile`, **exit 0**, clean compile of the new `LOCAL_PAGE`
content. **ONE bounded `RUNE_SHELL_SELFTEST=1`** real WebView2 run (full
scenario): `RUNE_SHELL title tab=1 title=Pulse`,
`RUNE_SHELL_SELFTEST local_page_loaded=true`, initial tab at
`https://rune-home.localhost/` (`known=true`), tab2 local title equal, two-tabs
add/switch/close + independent nav green, safeguards, resize, `RUNE_SHELL_SELFTEST
done`, teardown `dropped=1 webviews_remaining=0`, exit code 0. The new gamer start
page served through the `rune-home` custom protocol and the real Wry
`DocumentTitleChanged` path reported its title. **No broad test suite** was run;
no pixel screenshot; no production parity; no production file changed; the page
carries no scripts/IPC/network of its own and no fabricated metrics.

**ONE bounded practical runtime check** (Windows, real **multiple** per-tab
WebView2 + remote `https://example.com`, no clicking, no GUI automation,
bounded, clean exit app_exit=0): `RUNE_SHELL_SELFTEST=1
target\debug\rune-shell.exe`. Captured output **`check.out`**. Key lines
(this session):

```text
RUNE_SHELL webview2_child=created tab=1 url=about:blank ipc=none remote_no_ipc=true
RUNE_SHELL webview2_child=created tab=2 url=about:blank ipc=none remote_no_ipc=true shared_profile=true
RUNE_SHELL_SELFTEST initial tab=1 url=https://rune-home.localhost/ ... tabs=1 webview_bounds=Some((0, 190, 900, 616))
RUNE_SHELL_TABS add id=2 tabs=2 active=2 ipc=none
RUNE_SHELL_SELFTEST tabs add ok=true tab1=1 tab2=2 tab_count=2 active=2 tab1_url_kept=true webviews=2 ipc=none
RUNE_SHELL_SELFTEST tabs two_tabs=true active_is_new=true
RUNE_SHELL_TABS select id=1 tabs=2 active=1 ipc=none
RUNE_SHELL title tab=1 title=Example Domain
RUNE_SHELL_SELFTEST tabs title tab=1 ok=true title=Example Domain loading=false ipc=none
RUNE_SHELL_SELFTEST tabs independent_nav ok=true tab1=1 tab1_url=https://example.com/ tab2=2 tab2_unchanged=true tab1_can_go_back=true tab2_can_go_back=false active_address=https://example.com/ ipc=none remote_no_ipc=true
RUNE_SHELL_TABS select id=2 tabs=2 active=2 ipc=none
RUNE_SHELL_SELFTEST tabs switch ok=true active=2 tab2_url=https://rune-home.localhost/ address=https://rune-home.localhost/ tab2_can_go_back=false tab1_preserved=true active_webview_bounds=Some((0, 190, 900, 616))
RUNE_SHELL_TABS close id=2 removed_webview=true tabs=1 active=1 ipc=none
RUNE_SHELL_SELFTEST tabs close ok=true closed=2 closed_webview_removed=true tab_count=1 active=1 webviews_remaining=1 tab1_url=https://example.com/ tab1_can_go_back=true
RUNE_SHELL_SELFTEST tabs tab1_back_after_close ok=true url=https://rune-home.localhost/ can_go_forward=true
RUNE_SHELL nav BLOCKED tab=1 url=file:///C:/... reason=scheme
RUNE_SHELL nav BLOCKED tab=1 url=data:text/html,<h1>x</h1> reason=scheme
RUNE_SHELL nav BLOCKED tab=1 url=vbscript:msgbox(1) reason=scheme
RUNE_SHELL nav BLOCKED tab=1 url=https://***@example.com/ reason=credentials
RUNE_SHELL nav BLOCKED tab=1 url=edge://config/ reason=scheme
RUNE_SHELL_SELFTEST safeguards nav probes=8 nav_blocked_added=6 blocked_scheme=4 blocked_credentials=2 url_unchanged=true no_new_finished=true
RUNE_SHELL_SELFTEST safeguards new_window_blocked_added=1
RUNE_SHELL_SELFTEST safeguards download_blocked_added=1 download_completed_added=1 (completed fires success=false; nothing written)
RUNE_SHELL permission BLOCKED tab=1 kind=notifications response=deny
RUNE_SHELL_SELFTEST safeguards permission_requests_added=1 permission_denied_added=1
RUNE_SHELL_SELFTEST safeguards totals nav_allowed=4 nav_blocked=6 new_window_blocked=1 download_blocked=1 download_completed=1 permission_requests=1 permission_denied=1
RUNE_SHELL_SELFTEST resize ok=true pre_phys=900x806 pre_scale=1.000 pre_child=Some((0, 190, 900, 616)) post_phys=1100x760 post_scale=1.000 post_child=Some((0, 190, 1100, 570)) applied=[pos=0,190 size=1100x570 physical scale=1.000 window=1100x760]
RUNE_SHELL_SELFTEST dpi note=child_relaid_out_in_physical_px scale_factor_reported=1.000 cross_monitor_dpi_change_not_tested_in_this_env
RUNE_SHELL_SELFTEST done
RUNE_SHELL_TABS teardown dropped=1 webviews_remaining=0
```

**Evidence established:** `cargo build` exit 0; **no unsafe in rune-shell**; **no remote
IPC**; Pulse untouched; **multiple per-tab WebView2 children on ONE shared persistent profile**; **two tabs + add + switch + close + independent navigation** verified on real WebView2; per-tab address/back-forward/resize active state; safeguards per tab; fail-closed startup permission revocation; teardown (`webviews_remaining=0 shared_context_dropped=true`); blocked URLs redacted.

**WebView lifetime integration is SAFE (not a blocker):** per-tab owned
`wry::WebView` + **one shared `wry::WebContext` dropped last**; UI-thread only; ordered drop;
idempotent teardown; no leaks; no use-after-free; rune-shell uses `#![deny(unsafe_code)]`.

**NOT verified / honest limits:** not a full browser; **no pixel screenshot**;
**no production security parity**; no CSP; no `javascript:` hard disable;
saved-WebView2-permission caveat mitigated by fail-closed startup saved-ALLOW->DENY revocation on the ONE shared persistent profile (plus per-request deny)
but **not exhaustively proven for every permission kind**; **ONE shared persistent profile** (matches production Pulse shared profile; isolated from production at `%LOCALAPPDATA%\RuneShell\WebView2`; **not an exhaustive security/privacy proof**); no remote IPC; no remote-page
trusting; `javascript:` no-`NavigationStarting` nuance; cancelled-nav
finished; `download_completed` success=false; unknown-URL honesty;
can't invent URL Wry/WebView2 doesn't provide; can't fake history; shared persistent profile
per-tab temp dirs not auto-deleted; no pixel/visual assertion; the gamer
start page content itself is not pixel-verified (bounded load check only);
**no broad test suite**; Windows-first; cross-monitor DPI not tested; tab strip minimal
(no tab drag-reorder; per-page titles + horizontal scroller implemented via the
Wry title event / native scroll viewport, but no runtime pixel proof of overflow
scrolling; no page-focus keyboard shortcuts -- see "Native keyboard shortcuts");
**bookmarks bar shows only the first 6 entries
(no title editing, no keyboard shortcuts, no reorder, no folders/import/export,
no per-bookmark favicon, no encryption; file is plain JSON and may hold
sensitive URLs)**; the full multi-tab check was re-run after the page-title
slice; `about:blank` narrow; custom
`https://rune-home.localhost`; search fallback DuckDuckGo (network); offline
remote nav fails; local page needs no network; headless Rune `--snap` creates
no native window -> no WebView2 children (self-test needs real native window);
**no remote IPC preserved in all paths; production Pulse untouched.**

## Native browser zoom controls (per-tab; Wry safe API; NOT find-in-page)

**This slice adds a user-visible native zoom control** that was previously missing
(README previously listed "No find/print/zoom"). Active-tab, **per-tab**, bounded:

- **Three native Rune toolbar buttons** acting on the **active** tab only:
  **Zoom out** (`toolbar/zoom-out`), a **reset/indicator** button showing
  `Zoom NN%` (`toolbar/zoom-reset`, resets to 100%), **Zoom in**
  (`toolbar/zoom-in`). Calls the **same** handler shape as other native
  controls; no page can trigger it; **no page-focus keyboard claim** (the
  existing seven-chord page-focus limitation is unchanged; only Rune chrome
  controls are used).
- **Wry SAFE API only.** `wry::WebView::zoom(f64) -> Result<()>` on the active
  tab's real WebView2 child (Windows backend: `ICoreWebView2Controller::SetZoomFactor`).
  No raw COM, no `unsafe` (`#![deny(unsafe_code)]` unchanged in rune-shell; only the
  `permissions-gate` helper crate has `unsafe`, untouched); **no injected page
  script, no init script, no `evaluate_script` added; no remote IPC; no
  page->native; no navigation**; **no security gate is added or weakened**
  (navigation veto / downloads-deny / popups-deny / permissions-deny /
  fail-closed startup saved-ALLOW->DENY revocation / no remote IPC all
  unchanged).
- **Bounded + honest per-tab state.** Per-tab `zoom_percent` in whole percents;
  default **100**; step **10**; clamped to **25..=500** (`clamp_zoom_percent`,
  total; no NaN/float drift since it is an integer); `zoom_factor = percent/100`.
  **Applied to the real engine FIRST; per-tab state is committed only on a
  successful safe `zoom()` call; on engine error nothing is fabricated** and an
  honest status/log is shown. Per-tab value is **independent across tabs**,
  **preserved across tab switch** (re-applied on every relayout; also
  re-applied on resize/DPI/privacy-panel relayout), **not reset by navigation**
  (WebView2 keeps zoom; state not cleared), default for new/restored tabs is
  100%; closed-tab state is dropped with the tab.
- **Layout:** zoom adds no chrome; `CHROME_TOP` is not changed *by zoom*;
  WebView2 child bounds unaffected by zoom; no overlap. (Current
  `CHROME_TOP`=**226** reflects the two-row toolbar slice; see below.)
- **Log:** `RUNE_SHELL zoom tab=N percent=NN factor=1.10 applied=true|false
  ipc=none` (no secrets; no untrusted content).

### Find-in-page vs. zoom (honest; NOT overclaimed)

The task prefers **find-in-page** if it can be done with **safe WebView2
supported native APIs** without remote IPC / injected page scripts; otherwise
**zoom via Wry safe APIs**. Honest finding in this pinned stack:

- **Wry 0.58.2 exposes NO find-in-page API.** (Only `WebView::zoom`,
  `WebViewBuilder::with_hotkeys_zoom`, `with_browser_accelerator_keys`.)
- The pinned **`webview2-com-sys 0.39.1` does contain `ICoreWebView2Find`**
  (+ `ICoreWebView2FindOptions`, `ICoreWebView2FindStartCompletedHandler`,
  `ICoreWebView2FindMatchCountChangedEventHandler`,
  `ICoreWebView2FindActiveMatchIndexChangedEventHandler`,
  `MatchCount`, `ActiveMatchIndex`, `Start`, `FindNext`, `FindPrevious`, `Stop`,
  `ICoreWebView2Environment15::CreateFindOptions`) — **but every method is
  `unsafe`, and this binding exposes NO safe way to obtain an
  `ICoreWebView2Find` instance** (no `ICoreWebView2::get_Find` binding; would
  require `unsafe` `QueryInterface`, a COM callback object, and support probing
  on the installed runtime). rune-shell is **`#![deny(unsafe_code)]`**.
- Using WebView2's **built-in** accelerator keys (Ctrl+F find, etc.) is a
  separate `AreBrowserAcceleratorKeysEnabled` path that only fires for keys
  reaching a focused WebView2 child, is **not** exposed as a native Rune
  control, and is **not** claimed/verified here; we left it at Wry's existing
  default (we did **not** enable extra accelerators or change
  `with_browser_accelerator_keys`); `IsZoomControlEnabled` unchanged.
- Find-in-page would also require either injected page scripts (forbidden) or
  **unsafe COM** in a helper crate + runtime version probing (not practical
  under current `#![deny(unsafe_code)]` + no-IPC + no-injected-scripts scope, and
  not verifiable offline). **Therefore, per the task's explicit fallback, this
  slice implements native zoom via Wry's safe API instead of find-in-page.**
  No injected page scripts were added; no remote IPC; no `unsafe`.

### Focused verification (this slice; no broad suite; no pixel proof)

`cargo build` exit 0 (clean, no warnings). **ONE bounded focused verification:**
`cargo test zoom` in `experiments/rune-shell` -> **1 passed, 0 failed**
(`native_zoom_controls_are_bounded_per_tab_and_render`: pure clamp + factor +
full test-cfg compile; visible native controls render + resolve; bounded
independent per-tab state; **honest no-fabrication**: in headless with no real
webview the safe apply returns Err and per-tab zoom is NOT committed). The
Wry->WebView2 `SetZoomFactor` `Result` signature was verified against pinned Wry
0.58.2 source; **real-engine `zoom()` returning `Ok`, real-engine rendering
effect, and pixel rendering are NOT claimed in this slice; no real-GUI/pixel
run; no production parity.** A bounded real-WebView2 selftest `RUNE_SHELL_ZOOM_SELFTEST=1`
(`zoom_selftest_main`, local page only, no remote, all waits bounded,
self-quit; checks ready+loaded, 100->in->in->out->110, `applied_all`, pure
clamp, reset->100, `permissions_ready`, `no_nav_change`, `find_in_page=not_used`,
`safe_wry_zoom=true`) is provided; not part of the single verification above.

## Home button + stop-loading availability + duplicate-tab fallback

**User-visible Home button** (native Rune; `toolbar/home`, `on_home`):
navigates the **active** tab to the embedded local home
`https://rune-home.localhost/`. It reuses the SAME safe `navigate_to` path as
the address bar and every other navigation: `normalize_address` +
`is_allowed_navigation` re-check + per-tab Wry `with_navigation_handler`
veto; **fail-closed `permissions_ready`** gating; honest disabled state when
the startup permission revocation has not completed; address bar + real
per-tab `loading` state updated honestly; **no remote IPC**; **no injected
scripts**; **no `evaluate_script` added**; **no navigation/download/permission
security change**; session persistence + bookmarks preserved (no schema
change). Existing `Local page` (`toolbar/local`, `on_local`) is untouched.

**Stop-loading control: honestly NOT available.** Verified against the
pinned **Wry 0.58.2** source: `wry::WebView` exposes safe `load_url`,
`reload`, `go_back`, `go_forward`, `zoom`, `focus`, `set_bounds`,
`set_visible`, `url`, `can_go_back`, `can_go_forward`, etc., but **NO safe
stop-loading method** (no `stop`, `stop_loading`, `cancel`; `focus`,
`focus_parent`, `print`, `load_html`, `load_url_with_headers`,
`with_browser_accelerator_keys`, `evaluate_script*` are not stop-loading;
`webview2-com-sys` underneath has unsafe `Stop` but it is **not** a safe Wry
method and reaching it would need `unsafe` COM, which rune-shell's `#![deny(unsafe_code)]`
forbids). WebView2 built-in accelerators (e.g. `Escape`) are NOT exposed as a
native control and are NOT claimed/verified. **No fake Stop button is added.**
Honest **availability + loading state**: the native status line shows the
active tab `loading …`/`idle`, `url_known yes/no`, and Home/Duplicate are
honestly disabled until `permissions_ready`; the real per-tab `loading` flag
is maintained from actual Wry page-load `Started`/`Finished` events.

**Per the explicit fallback, another meaningful navigation UX current code
lacks is implemented:** **Duplicate tab** (native `tabs/duplicate`,
`on_duplicate_tab` -> `duplicate_tab`): open the active page in a **NEW
ISOLATED per-tab webview**. Fail-closed `permissions_ready`; creates the tab
with its validated desired URL directly via `add_tab_with_url` (brand-new
isolated `wry::WebView` child; no tab on build error; nothing resurrected;
UI-thread only; no redundant local-home navigation/persist before the target).
The recorded URL is re-validated with `sanitize_rune_url` (same fail-closed
navigation policy); unknown/unsafe -> embedded local home (never a fabricated
remote URL); no popups/downloads/permissions changes; no remote IPC; no
injected scripts; **session persistence preserved** (existing
`persist_session`, no schema change; new tab starts at 100% zoom);
`Tx::scroll_into_view` reveals the new tab; no security gate is added or
weakened.

**Verification (this slice; no broad suite; no pixel proof):** `cargo build`
in `experiments/rune-shell` exit 0, clean no warnings; ONE bounded focused
validation `cargo test home_button_and_duplicate_tab_are_fail_closed_and_honest`
-> **1 passed, 0 failed** (fail-closed Home + Duplicate before
`permissions_ready`; no tab added; Home routes through safe `navigate_to`;
honest `loading`; no-safe-Wry-stop documented). NOT verified: real-GUI click
automation; pixel rendering; real-engine Wry stop (none exists); production
parity. **Production Pulse untouched; no remote IPC; no injected scripts; no
unsafe; nothing outside `experiments/rune-shell` + memory.md changed.**

## Limitations / honest status

- Windows-first; not macOS/Linux. **No Pulse changes. No `unsafe` in rune-shell** (`#![deny(unsafe_code)]`); production permission-gate COM `unsafe` isolated in `permissions-gate`. **No remote IPC.**
- **Not a full browser.** Per-tab safeguards (nav veto + downloads + popups + permissions + no IPC) + ONE shared persistent profile + fail-closed startup saved-ALLOW->DENY revocation are implemented + verified in the bounded check but **not a complete security/privacy guarantee** (no CSP, no `javascript:` hard disable, not an exhaustive permission-kind proof, **not production parity**).
- **Not production parity with Pulse**: Pulse shares one persistent WebView2
  profile across tabs + resets saved grants + trusted-chrome IPC + own
  navigation tracker; this experiment is strictly stricter on profile/IPC but
  is a minimal prototype. No claim otherwise.
- **No find-in-page, no print** (see "Find-in-page vs. zoom" honest note in the native zoom section);
  **no stop-loading control** (Wry 0.58.2 has NO safe stop-loading method; honest fallback =
  user-visible **Home** + **Duplicate tab**; see "Home button + stop-loading availability + duplicate-tab fallback");
  **native per-tab zoom controls ARE implemented** (see "Native browser zoom controls"); no
  production-grade cookie mgmt, no downloads UI, no permission management UI, no remote IPC,
  no tab reorder; per-page titles + horizontal tab scroller are implemented (see "Page titles + loading state"),
  but no runtime pixel proof of overflow scrolling; last tab can't be closed.
- Bookmarks are a **prototype**: one flat list, first 6 clickable, plain JSON
  in a temp-dir file (sensitive URLs), no encryption, no folders/import/export,
  no title editing; opening reuses the normal safe navigation path, and a
  malformed file disables writes until replaced by a valid file. Not a
  production bookmarks UI and not production security parity.
- The single shared persistent WebView2 profile at `%LOCALAPPDATA%\RuneShell\WebView2` is left on disk; nothing is auto-deleted.
- Session restore stores only tab URLs + active index in a plain JSON file (sensitive addresses); the WebView2 profile is a SEPARATE shared persistent store, so cookies/cache/sign-ins ARE restored (and saved ALLOW permissions reset to DENY at startup).
  Malformed session files disable writes until replaced by a valid file;
  valid JSON with unsafe URLs is sanitized on the next meaningful change.
  The full multi-tab check was not re-run after this session slice; no broad
  suite, no production parity.


## Targeted shared-profile verification (ONE bounded real WebView2 check; not a broad suite)

A single bounded run on **real WebView2** (Microsoft Edge WebView2 Runtime
158.0.4370.45; Windows) using an **isolated throwaway LOCALAPPDATA** under the
approved temp root (`%TEMP%\opencode\rune-shared-profile-<guid>`); **no real
user data**; production Pulse untouched; no remote IPC; no injected page
scripts; no unsafe. Reuses **production `examples/seed_permission.rs`
UNMODIFIED** to seed a saved notification ALLOW before startup. Driver:
`tests/shared-profile-smoke.ps1`; local loopback fixture (no scripts, no
server-set cookies): `tests/shared-profile-fixture.cjs`; new bounded self-test
mode `RUNE_SHELL_SHARED_PROFILE_SELFTEST=1`
(`RUNE_SHELL_PROBE_PHASE=fresh|restart`, `RUNE_SHELL_PROBE_ORIGIN=...`).
Captured output: `check-shared-profile-verification.out`. `fresh_exit=0`
`restart_exit=0`. NOT a broad suite; NOT a security/privacy guarantee; only
notification permission kind seeded; no other permission kinds tested.

### CHECK 1 -- cookie written in one tab visible in another + persists after restart

- On probe origin `http://127.0.0.1:18766`, in **tab1** a **persistent**
  cookie is written via `document.cookie`:
  `rune_shared_profile_probe=present; Path=/; SameSite=Lax; Max-Age=3600`.
  `tab1_cookie_written=true`; raw read back `"rune_shared_profile_probe=present"`.
- **tab2** (a DIFFERENT tab, DIFFERENT page `/other`, same origin, same shared
  profile) reads `document.cookie` -> `"rune_shared_profile_probe=present"`;
  `CHECK1_cookie_written_in_tab1_visible_in_tab2=true`. (Cross-tab sharing via
  the single shared `wry::WebContext` + one WebView2 profile.)
- **After a clean restart** (same isolated profile; new process; session
  restored), in a fresh/restored tab on the probe origin `document.cookie`
  still contains `rune_shared_profile_probe=present`;
  `restart_cookie_raw="rune_shared_profile_probe=present"`;
  `CHECK1_persists_after_restart=true`. WebView2 persisted it in
  `<isolated>\RuneShell\WebView2`.
- Honest scope note: this verifies a **persistent** cookie (`Max-Age`). A
  **session cookie** (no `Max-Age`/`Expires`) is intentionally NOT persisted
  across restart by WebView2 in any browser; rune-shell does not change that.
  Cross-tab + restart persistence are NOT a privacy/security guarantee; nothing
  is wiped; not private mode.

### CHECK 2 -- saved notification ALLOW seeded before startup revoked before first remote navigation

- **Before** starting rune-shell, production `seed_permission.exe` seeds a real
  persisted `COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS =
  COREWEBVIEW2_PERMISSION_STATE_ALLOW` for `http://127.0.0.1:18766` into the
  SAME isolated shared profile (`<isolated>\RuneShell\WebView2`); verified
  persisted `profile.content_settings.exceptions.notifications["http://127.0.0.1:18766,*"].setting = 1`
  (ALLOW) in `EBWebView\Default\Preferences` before start
  (`persisted_ALLOW_setting=1`).
- Startup ordering observed: only a blank first webview is built; fail-closed
  revocation of EVERY preexisting saved ALLOW->DENY on the shared profile runs;
  `RUNE_SHELL permission_gate ready saved_allow_revoked=true no_remote_before=this`
  is printed **before** any remote `nav allowed ... http://127.0.0.1`; no remote
  navigation happens before it; restored tabs navigate only after ready; a 5s
  timeout / any error would fail closed (no remote; quit). The selftest asserts
  `permissions_ready` (and snapshot) BEFORE navigating to the probe origin.
- On the probe origin, AFTER ready, **sync** `Notification.permission` ===
  `"denied"` AND `navigator.permissions.query({name:'notifications'}).state`
  === `"denied"`; `CHECK2_revoked_before_remote=true notification=denied`
  in BOTH fresh and restart phases; seeded ALLOW did NOT survive; still
  `notification=denied` after restart. Per-request permission handler still
  always Deny; popups/downloads denied; not a proof no permission can ever be
  saved; only notification kind seeded.

### Concrete defects found + fixed (within this experiment only)

1. **Probe honesty (our added check, not rune-shell):** an initial probe wrote
   a **session cookie** (no `Max-Age`/`Expires`); cross-tab worked but it did
   NOT persist across restart (`CHECK1_persists_after_restart=false`). Correct
   browser behavior; fixed the probe to write a **persistent** cookie
   (`Max-Age=3600`). rune-shell itself was NOT losing cookies.
2. **Async JS capture (wry, hit by our probe):** wry 0.58.2 on Windows
   (`ICoreWebView2_21::ExecuteScriptWithResult`) returns an unresolved Promise
   as `{}` for async JS; it does NOT await promises. Our probe first printed
   `{}`. Fixed our check (no rune-shell change) to capture
   `navigator.permissions.query` honestly with a two-step kick + bounded poll
   of a `window` flag. **Sync `Notification.permission` is the primary proof.**
3. **Stale doc (this experiment's README):** a leftover line said the
   saved-WebView2-permission caveat is mitigated by "fresh per-tab ephemeral
   profile", contradicting the shared persistent profile; corrected to
   fail-closed startup saved-ALLOW->DENY revocation on the shared profile.
4. **Driver robustness (our new script):** a stray stderr line from Rune
   (`rune: first frame took...`) combined with `$ErrorActionPreference='Stop'`
   could abort; set `RUNE_PERF_WARN=0`, did not merge `2>&1`, used
   `Continue` around app launch. No rune-shell behavior change.
No rune-shell production logic defect was found by this check; no production
Pulse file changed.

### Reproduce (isolated; no real data; no broad tests)

> **DISRUPTIVE:** launches visible real WebView2 windows. Run only on an
> isolated desktop/session, never while a user is working. The script refuses
> by default; opt in explicitly.

```powershell
cargo build                                                    # rune-shell (own workspace)
cargo build --example seed_permission                          # production Pulse example (repo root); UNMODIFIED
# Opt-in required (visible windows may interrupt/steal focus):
powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\shared-profile-smoke.ps1 -AllowVisibleWindow
# or: $env:RUNE_SHELL_ALLOW_VISIBLE_SMOKE='1'
```

### Honest limits of THIS check

Bounded + targeted; ONE real WebView2 runtime; loopback origin; only
`notifications` kind seeded; persistent cookie only; session cookies not
persisted (by design); no real user data; no pixel check; no broad suite; no
production parity; no security/privacy guarantee. Cross-tab + restart sharing
shown for the shared profile; saved-ALLOW revocation shown for notification
kind matching production. Findings apply to this experiment only.



## Rune dev tools (non-disruptive; alongside Rune Kit)

Practical developer workflow scripts/docs for this isolated experiment (pinned Rune rev `72250ec391bf3d2528b84f2c4616f36e9ffcf9a4`; same as Rune/Rune Kit deps). No global install, no autorestart, no foreground GUI windows, no `src/main.rs` changes.

- **Docs:** `docs/dev-tools.md`
- **Rune CLI (`rune check` / `rune doctor`, if available):** `scripts/rune-cli.ps1`
  - Resolves pinned rev from `Cargo.toml`; uses `RUNE_CLI_BIN`, `rune` on PATH, pinned cargo-git checkout, or `cargo run --git --rev <pinned> -p rune-cli` (no global install).
  - Example: `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\rune-cli.ps1 doctor -DryRun`
- **Headless UI snapshots (Rune tooling, offscreen):** `scripts/headless-ui-snapshot.ps1`
  - Supports `-Mode tree` (structural JSON) and `-Mode snap` (offscreen PNG) with `--size/--at/--settle`.
  - Runs with isolated temp `LOCALAPPDATA`/session/bookmarks; no production Pulse data touched.
  - **Honesty:** `--tree` is structural, not pixel render. `--snap` is Rune offscreen rendering; WebView2 child composition/page pixels may be unverified/unavailable in that capture path - do not claim it proves page visuals.
  - **Verified (2026-12-04, this session; real run, no dry-run):** inspected both scripts for destructive cleanup/unsafe writes - no user-file deletion, no global install, isolated temp env, env restored in finally, `CARGO_TARGET_DIR` temp for rune-cli. Fixed two narrow script bugs found during verification: (1) `headless-ui-snapshot.ps1` native stderr under `$ErrorActionPreference=Stop` caused false exit 1 despite successful artifact; wrapped native call with EAP Continue/restore. (2) `rune-cli.ps1` mixed command stdout with function return/exit pattern causing lost stdout; Invoke-Checked now exits with the command's exit code after preserving EAP. Real headless tree snapshot: `powershell -NoProfile -ExecutionPolicy Bypass -File .\scripts\headless-ui-snapshot.ps1 -Mode tree -OutFile C:\Users\leand\AppData\Local\Temp\opencode\rune-shell-verify\ui-tree.json -Exe .\target\debug\rune-shell.exe` -> **exit 0**, artifact `ui-tree.json` **28354 bytes**, valid JSON, bounds `0,0,900,720`, 6 top-level accessibility children; isolated profile under `%TEMP%\opencode\rune-shell-headless-*`; no visible window/global input/release overwrite. Rune CLI: `rune-cli.ps1 check --pins-only` -> **exit 0**, output `rune check: Rune pins agree` (resolved pinned rev `72250ec391bf3d2528b84f2c4616f36e9ffcf9a4`, cargo-git checkout, temp `CARGO_TARGET_DIR`, no global install); `rune-cli.ps1 version` -> **exit 0**, `rune 0.0.1 (72250ec391bf)`. Not a GUI/WebView2 page-pixel proof; no src/main.rs changes; no release overwrite.

## Follow-up redesign verification (2026-12-02, focused)

- **Scope:** window title + embedded local home only (`src/main.rs` LOCAL_PAGE/title), README/memory updates. No security/navigation/permission/download/popup/IPC changes.
- **Build:** `cargo build --release` in `experiments/rune-shell` -> exit 0 (`Finished release profile`).
- **Bounded real run (isolated profile; no selftest env vars):** home loaded at `https://rune-home.localhost/`, `page_load finished`, `title tab=1 title=Pulse`, `current_url ... known=true`, permission gate ready before remote nav. Log captured during run; no `SELFTEST`/`evaluate_script` output.
- **Real screenshot:** `experiments/rune-shell/artifacts/pulse-browser-home.png` (actual PrintWindow capture of the running "Pulse Browser" window). Not pixel-reviewed by the model (no image input); file produced for parent review.
