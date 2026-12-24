## 2026-12-07 - downloads-gate consent binding model (pure, isolated; no wiring)

- **What**: Added a separately testable consent binding model to `experiments/rune-shell/downloads-gate/src/lib.rs` (`OpaqueNativeIdentity`, `ConsentBindingInput`, `ConsentBinding`, mismatch/error types). The model binds consent to an exact validated source URL, exact validated output name (`sanitize_windows_filename`; no auto-rename, no fallback), and opaque destination/request identities supplied by the native layer.
- **Invalidation**: Any destination/name/source/identity change invalidates the binding (`matches`/`first_mismatch`).
- **Limits (explicit)**: Pure logic only. No IO/COM/filesystem/path canonicalization/OS-handle identity verification. No claim of verified identities or OS-level guarantees. No browser wiring, no download enabling, no GUI/release. Existing destination-gate quarantine/blockers remain untouched.
- **Verification**: `cargo test` in `experiments/rune-shell/downloads-gate` PASS (36 passed, 0 failed; includes 10 new consent-binding tests).

## 2026-12-07 - downloads-gate consent binding narrow audit fix (pure, isolated)

- **What**: Narrow correction in `experiments/rune-shell/downloads-gate/src/lib.rs` + README/tests/memory. `ConsentBindingInput::new` now rejects changed exact output names when `sanitize_windows_filename` would normalize them (`sanitized != raw` => `FilenameError::NotExact`), preventing silent trim of a contrary exact destination name. `validate_source_url` now also rejects canonicalized URLs whose output exceeds `MAX_SOURCE_URL_BYTES` (policy bound applies to raw and canonical form).
- **Docs**: Consent binding documented as advisory equality only (not actual consent, not authority to write, not revocation/invalidation of external consent state, not OS/handle/path identity verification). Docs clarify raw-vs-canonical URL comparison (stored canonical string) and that `Clone`/`Eq` reuse is not fresh consent/verified identity. Fixed misleading "ASCII whitespace" trim wording (actual behavior is Unicode `str::trim()`).
- **Limits (explicit)**: Pure logic only. No IO/COM/filesystem/path canonicalization/OS-handle identity verification. No download enabling, no browser wiring.
- **Verification**: `cargo test` in `experiments/rune-shell/downloads-gate` PASS (39 passed, 0 failed).

## 2026-12-07 - Rune-shell history opt-in resets OFF across real enable -> quit -> relaunch (isolated, PASS)

- **What**: Added focused two-process history selftest cases in `experiments/rune-shell/src/main.rs` (`RUNE_SHELL_HISTORY_SELFTEST_CASE=enable_record_quit` and `relaunch_verify_off`) and a new isolated harness test in `experiments/rune-shell/tests/isolated_history_selftest.rs` (`isolated_history_enable_quit_relaunch_resets_off_no_focus_change`). Reused the existing isolated-desktop harness pattern (separate Win32 desktop per launch, SW_SHOWNOACTIVATE, CREATE_SUSPENDED + kill-on-close Job Object, no SwitchDesktop/SetForegroundWindow/global input). No release overwrite; debug build only.
- **Real evidence (bounded, 2026-12-07)**: `cargo test --test isolated_history_selftest isolated_history_enable_quit_relaunch_resets_off_no_focus_change -- --nocapture --test-threads=1` PASS (1 passed). Phase 1 (separate desktop `RuneShellHistoryEnable-*`, scratch profile): default_off=true, enabled history, real WebView2 navigation to loopback `http://127.0.0.1:57107/?q=relaunch#fragment`, server saw request, history recorded query/no fragment (`http://127.0.0.1:57107/?q=relaunch`), count 0->1, ok=true, clean quit. Phase 2 (separate desktop `RuneShellHistoryRelaunch-*`, SAME scratch profile/history/session/bookmarks paths): history startup `entries=1 writable=true error=false enabled=false`, default_off=true, preexisting relaunch entry present, navigated while off to `/?q=after-relaunch#frag`, server saw request, no_new_record=true, count stayed 1, ok=true, clean quit. Foreground unchanged (test reported Default desktop unchanged, same HWND before/after; outer GetForegroundWindow check also unchanged True). Spawned processes cleaned (job kill + handle close + webviews_remaining=0 shared_context_dropped=true).
- **Limits**: Proves opt-in history state resets OFF on relaunch and that no record is written while off after relaunch (real WebView2 nav, isolated scratch profile, separate desktop, clean process exit/relaunch). Does NOT prove a human clicked the history UI toggle; it exercises the same in-app enable path (`set_history_enabled`). Does NOT prove private mode / no WebView2 disk artifacts / OS-level privacy. Loopback fixture only (no public web). No pixel/screenshot claim. No release build.

## 2026-12-05 - Download-gate test instrumentation hardening (no GUI/release)

- **What**: Gated new download-gate test instrumentation behind explicit non-default Cargo features so normal release builds cannot enable it via env vars. `downloads-native-gate` feature `download-gate-test-log` (default off) compiles the env-controlled structured outcome log / arbitrary file append; without it, no test-log env vars are read and no file is appended. `rune-shell` feature `download-gate-test-hooks` (default off, propagates `download-gate-test-log`) compiles the selftest download-probe hooks (`RUNE_SHELL_SELFTEST_DOWNLOAD_URL` fast path + safeguards probe); without it, normal release cannot enable the new probe via env. Existing selftests unchanged.
- **Focused checks (this patch)**: `cargo test -p downloads-native-gate` PASS (8). `cargo check -p downloads-native-gate --features download-gate-test-log` PASS. `cargo check -p rune-shell` (default, no feature) PASS (warnings-only, pre-existing dead_code). `cargo check -p rune-shell --features download-gate-test-hooks` PASS (warnings-only, pre-existing dead_code). No GUI run, no release overwrite.
- **Prior real isolated WebView2 evidence (recorded in session, not reproduced by this patch)**: prior run reported `deferral_acquired`, `cancel_confirmed`, `complete_confirmed`, foreground unchanged, and no probe download file found in checked locations. Report was recorded in session only; not a full OS/filesystem/download-manager guarantee and not re-verified in this pass.

## 2026-12-05 - Rune-shell download deny groundwork (isolated, no enablement)

- **What**: Audited local Wry 0.58.2 download path (allow-all default handler; in vendor/wry-0.58.2/src/webview2/mod.rs, `attach_handlers` is called at line 522 and initial navigation occurs later at line 641, so DownloadStarting registration happens inside `attach_handlers` before initial navigation; no opt-out). Vendored minimal patched copy at `experiments/rune-shell/vendor/wry-0.58.2/` (licenses preserved) adding `download_starting_registration_suppressed` (default false, behavior unchanged), wired via rune-shell workspace patch only (no Cargo registry change).
- **Native gate**: Added `experiments/rune-shell/downloads-native-gate/` (COM-isolated; allows unsafe COM; rune-shell keeps `#![deny(unsafe_code)]`, downloads-gate keeps `#![forbid(unsafe_code)]`) that registers a single-owner DownloadStarting handler which always attempts to cancel (no file writes/UI/allow). Optional rune-shell env `RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL=1` builds with no initial URL, registers native cancel before first explicit nav, then loads `about:blank`; fail closed on errors. Default path unchanged (explicit Wry deny handler).
- **Verification**: `cargo test` downloads-gate PASS (26). `cargo check` downloads-native-gate PASS. `cargo check` rune-shell PASS (dev). No GUI/runtime verification, no release build, no download enablement.

## 2026-12-05 - Rune-shell blocked-action native status feedback

- **What**: In `experiments/rune-shell/src/main.rs`, download/popup/permission deny handlers now marshal concise active-tab status feedback to the UI thread (`Download blocked`, `Pop-up blocked`, `Permission blocked`) with no URL/path/permission details. Late closed-tab events are ignored; blocked-status text is cleared on navigation start/completion to avoid stale/misleading status. Deny policies unchanged.
- **Priority/verification**: Existing `clean_status_text` priority keeps session/permission/bookmark/load/history-safety warnings above blocked-action status. Focused headless test added: `blocked_action_status_is_concise_and_respects_priority` (passes in debug test run). No release overwrite; no GUI/global-input automation.

## 2026-12-04 - Rune history WebView2 consent+redirect races (isolated selftest evidence)

- **What**: Added opt-in `RUNE_SHELL_HISTORY_SELFTEST=1` in `experiments/rune-shell/src/main.rs` + isolated Win32 desktop harness test `experiments/rune-shell/tests/isolated_history_selftest.rs` (new desktop, scratch profile, job cleanup, no SwitchDesktop/SetForegroundWindow/global input, local loopback delayed-redirect fixture, no injected page scripts).
- **Evidence (debug, 2 bounded runs)**: default case ok=true - default_off_no_record, on record query/no fragment (recorded `http://127.0.0.1:59416/?q=secret`, no fragment), off->on during navigation no record, on->off->on while in flight no record; on-disk history contained only that entry. Corrupt case ok=true - corrupt file preserved byte-for-byte, writes disabled, error visible.
- **Restart off**: verified as default-off-on-launch in both runs; consent not persisted by design. No two-process enable-then-restart run.

# Project memory

## Objective

Build a Windows-first gaming-oriented browser with a Rust application shell.
The referenced “RUST GAMING BROWSER” specification was not present in the
initial repository. Treat all scope below as provisional, not as a substitute
for that missing document.

## Architecture

- Rust, Wry, and the Windows WebView2 runtime provide the application shell.
  WebView2 is the web engine; this project does not implement a new engine.
- Browser controls and remote web pages use separate webviews. Only the local
  controls receive an IPC handler. Never grant web pages native commands.
- The trusted chrome uses an original black-steel palette with one restrained
  red accent and no copied logos or proprietary assets. Tab strip, toolbar and
  panel heights are native-owned. Bookmarks and History share one native panel
  slot and are mutually exclusive; switching panels emits no transient close.
- A local static start page is integrated at `https://pulse-home.localhost/`.
  It is compiled into the binary from `src/start.html`, served only to page
  WebViews through a `pulse-home` custom protocol with Wry's HTTPS workaround,
  and has no IPC, no scripts, and no network requests of its own. Search from
  the address bar still uses DuckDuckGo and requires network access. The exact
  URL is the default new-tab and session fallback; legacy session tabs are
  retained unchanged.
- Internal-origin hardening rejects raw and normalized variants: encoded dots,
  Unicode dots, backslashes, explicit default ports, userinfo, paths, queries,
  fragments, case variants and lookalikes cannot become the trusted home unless
  the raw input is the exact home URL or its plain ASCII host form.
- The start page is excluded from new bookmarks and new history records.
  Existing bookmark/history files are not rewritten, so pre-existing entries
  are preserved rather than silently dropped.
- Each tab has its own WebView and native history stack; restored background
  tabs are created lazily. Session URLs are stored under `%LOCALAPPDATA%`.
- Bookmarks: `%LOCALAPPDATA%\Pulse Browser\bookmarks.json` ordered
  `url`+`title`, **contains sensitive URLs**. Missing=empty; invalid/duplicate/
  malformed/read error preserves file + disables writes + visible error; no
  initial save; clone+save before commit. Only add/remove/open current tab;
  no title editing.
- Local history is opt-in and session-only, default OFF every launch.
  Successful `http`/`https` visits store a normalized URL including the query
  string, with fragments removed, plus a timestamp under
  `%LOCALAPPDATA%\Pulse Browser\history.json`. Delete entry/all is supported.
  This is not private mode; WebView2 separately stores cookies/cache/site data.
- Each page tab owns a bounded navigation-proof tracker. When its internal
  safety cap is reached, recording for that tab stops safely; the app tracks
  the state per tab, rejects queued completions for that tab, and pushes a
  persistent active-tab warning independent of history on/off. The tab and its
  page are not recreated. Opening a new tab yields a fresh tracker, so the
  failure is not silently permanent. Consent toggles do not clear the state.
- WebView2 uses `%LOCALAPPDATA%\Pulse Browser\WebView2`. The older
  executable-adjacent profile is left in place, not silently migrated.
- On Windows, Wry maps the trusted chrome protocol `pulse://localhost/` to
  `http://pulse.localhost/`. The toolbar only permits its own exact origin.
- The application is a multi-tab preview, not a complete browser. Do not claim
  performance, privacy, or security improvements without measurement.

## Current limitations

- Bookmarks UI is minimal (add/remove/open; no title editing); there is no
  download manager or private browsing. Downloads, new windows, and new
  permission requests are denied. This is not a complete security guarantee.
- A GUI runtime smoke for the navigation tracker safety cutoff is pending.
  Unit tests confirm the bounded cutoff and app state handling only.
- A broader origin-variant security audit for the reserved `pulse-home`
  namespace remains pending.
- Popup windows, broader browser-permission coverage, and hardening require
  further work before use as a daily browser.
- Wry documents that persisted WebView2 permission choices bypass the
  permission handler. Startup is fail-closed with a 5s timeout: no remote page
  loads until the check completes, on error/timeout the app exits, and saved
  ALLOW grants are reset to DENY before navigation (prior choices are changed).
  Independently verified via an isolated seeded notification ALLOW grant that
  it is denied before the first page and after restart. Only notification
  permission is tested, not other permission types.
- No resource limiter, ad blocker, gaming integrations, or measured performance
  claims. `tests\perf-baseline.ps1` harness exists; single samples/one trial
  do not prove optimizations.
- The OpenCode provider key initially expired. The user refreshed it and the
  DeepSeek V4.1 Flash Free subagent subsequently worked.
- The OpenRouter free router was usable as an alternative for an investigation
  subagent. Model availability, quotas, and the selected model may change.

## Next steps

1. Run a GUI runtime smoke for the bounded tracker cutoff and warning.
2. Complete the broader origin-variant security audit for reserved `pulse-home` URLs.
3. Broaden saved-permission tests beyond seeded notification ALLOW.
4. Evaluate privacy and download features without claiming they exist yet.
5. Establish measured performance baselines (single samples don't prove it).

## Verified

- Windows UI Automation found the toolbar controls and initial address after
  replacing the blocked `data:` toolbar navigation with the custom protocol.
- Entering `https://example.com/` and invoking Go displayed Example Domain;
  invoking Back returned to the previous page and updated the address.
- Windows UI Automation verified restored tabs, selecting a tab, creating and
  closing one, restarting, and closing an active tab whose next restored tab
  had not yet been opened. Session files contain sensitive browsing URLs.
- `cargo test --all-targets` passed 158 tests;
  `cargo clippy --all-targets -- -D warnings` passed. Formatting checks passed.
- `node tests\panel-exclusivity.cjs` verified panel exclusivity, IPC
  transitions, ARIA state, Escape, and focus without launching the app.
- Unit tests cover the bounded navigation tracker cutoff, per-tab disabled
  state, queued-event rejection, consent-toggle persistence, close clearing,
  late-notice handling, and the one-shot safety notification. No runtime
  cutoff smoke has been run.
- Independently passed UI smokes on Windows: `tests\security-smoke.ps1`,
  `tests\bookmarks-smoke.ps1`, `tests\history-smoke.ps1`, and
  `tests\start-page-smoke.ps1`. The start-page smoke covers local page load on
  a new session and new tab, no bookmark, no history record with consent on,
  restart restore, and the 560px minimum width.
- The isolated Windows security smoke test checks new notification and
  location requests, a popup, and one download. It also seeds a preexisting
  notification ALLOW grant into an isolated profile and verifies it is denied
  before the first page and after restart. Not a complete security guarantee;
  only notification permission is seeded, not other permission types.
- The security smoke also verifies the configured WebView2 directory and cookie
  persistence across application restarts.
- `tests\bookmarks-smoke.ps1` verifies isolated add/open/remove/restart and
  malformed-file preservation + disabled writes + visible error; run
  `powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\bookmarks-smoke.ps1`.
- Security smoke:
  `powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\security-smoke.ps1`.
- History smoke:
  `powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\history-smoke.ps1`.
- Start page smoke:
  `powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\start-page-smoke.ps1`.
- Performance: `powershell -NoProfile -ExecutionPolicy Bypass -File .\tests\perf-baseline.ps1`
  raw JSON; single samples don't prove optimizations.

## rune-shell prototype (experiments/rune-shell; isolated; Pulse untouched; no remote IPC)

- Isolated Rune + Wry 0.58.2 / WebView2-child prototype in its own [workspace], pinned Rune rev 72250ec391bf3d2528b84f2c4616f36e9ffcf9a4, Rust 1.99.1, #![forbid(unsafe_code)], no with_ipc_handler, no init scripts, no page->native. Pulse at repo root is NOT modified. cargo build exit 0. See experiments/rune-shell/README.md + check.out.
- **Safeguards implemented BEFORE remote web (all fail-closed; match Pulse production where feasible; Wry 0.58.2):**
  - NAVIGATION VETO via with_navigation_handler + is_allowed_navigation. Only http:// + https:// (non-empty authority) + narrowly-scoped internal about:blank; embedded local page on https://rune-home.localhost/ (custom protocol rune-home + Windows with_https_scheme(true), NOT NavigateToString). Reject file:, data:, javascript:, vbscript:, blob:, filesystem:, mailto:, tel:, about:!=blank (about:config->edge://config blocked), unknown schemes, scheme-less, empty, control/whitespace, missing scheme://, and ANY userinfo credentials (user@, user:pass@, @host, backslash @); same check on our own load_url + engine re-check; normalize_address dangerous-scheme reject (not search); plain-text->https search only; printed URLs redact_userinfo. Address bar safe. NOTE javascript: rejected as target + never emitted + no remote IPC, but Wry does NOT emit NavigationStarting for javascript: (WebView2 executes in-page JS w/o navigating); not adding with_javascript_disabled.
  - DOWNLOADS BLOCKED with_download_started_handler(.. false); nothing written; Wry still fires with_download_completed_handler success=false path=None (honest). No download UI.
  - POPUPS/NEW WINDOWS BLOCKED with_new_window_req_handler(.. NewWindowResponse::Deny). No 2nd webview; no tab creation; no IPC. (Per-tab isolation does NOT change this: pages can never create webviews; only Rune-native controls create tabs.)
  - PERMISSIONS BLOCKED with_permission_handler(.. PermissionResponse::Deny) (never Allow/Default); kind logged. Wry caveat: only NEW requests; WebView2-saved persistent grant bypasses handler. Mitigation fresh EPHEMERAL WebView2 profile per launch (unique temp dir; wry::WebContext::new(Some(dir)) + safe Box::leak &'static mut; no persisted grant; matches no-persistent-profile; Pulse instead resets saved ALLOW->DENY on persistent profile). Temp dir not auto-deleted. NOT production security parity.
- WebView2 honest nuances: cancelled nav still emits NavigationCompleted (page_load finished); honest check = no new finished to DIFFERENT allowed URL + url unchanged; page_load/Source can be empty; can_go_back/can_go_forward authoritative.
- **STALE-URL FIX:** current_url re-resolved on every page_load finished, fail-closed, priority page_load event URL -> captured NavigationStarting.args.Uri nav target (real history incl back/forward; allowed-only) -> live webview.url(); must pass is_allowed_navigation; CLEARED to UNKNOWN (url_known=false) if none reliable; never keep stale; no hand-rolled history; can't invent URL; history flags real. Verified go_back -> https://rune-home.localhost/ not stale https://example.com/.
- **MULTIPLE TABS (native Rune UI; per-tab isolated Wry child webviews; NOT production parity):** Rune-native tab strip add/select/close; >=1 tab always; stable u64 tab ids never reused; late events for closed tab dropped. Each tab = OWN wry::WebView child HWND + OWN nav/download/popup/permission handlers (all fail-closed; deny popups/downloads/permissions; safe nav every tab; NO remote IPC) + OWN wry::WebContext + FRESH EPHEMERAL profile per tab per launch + per-tab current-URL resolution + own history. Correct ACTIVE state: address bar + back/forward + can_go_* per tab; back/forward/reload/navigate act on active tab only; per-tab preserved across switch; resize/DPI re-applies same physical bounds to EVERY tab + shows only active. Popup blocking != native tabs. Page cannot create tab; no tab IPC.
- **UI thread + teardown:** single UI thread; all wry::WebView create/mutate/DROP on UI thread (thread_local keyed by tab id; no unsafe; no Box::leak); Wry callbacks schedule AppHandle::update; ordered drop webview-then-context (Wry controller.Close + DestroyWindow child); close-tab drops one; app on_close + on_quit + post-run teardown drains all; idempotent; no use-after-free; nothing applied after tab closed. **WebView lifetime integration PROVEN SAFE (no blocker).**
- **Verified (this session):** cargo build exit 0 + cargo check --tests (no unsafe; no broad test run); ONE bounded RUNE_SHELL_SELFTEST=1 real multi-tab WebView2 + remote https://example.com + empirical probes, clean self-quit app_exit=0: **TWO TABS + add + SWITCH + CLOSE + INDEPENDENT NAVIGATION** (tab1->example.com while tab2 unaffected; tab2_unchanged=true; per-tab can_go_back; tab1 preserved; tab1 history intact after closing tab2; closed_webview_removed=true; webviews_remaining=1->teardown dropped=1 webviews_remaining=0); local https://rune-home.localhost/ (no data:); per-tab nav BLOCKED file/data/vbscript/credentials/about->edge + url_unchanged; popup blocked; download blocked (nothing written; completed success=false); permission kind=notifications response=deny; resize/DPI active+hidden re-laid-out (CHROME_TOP=146); output saved experiments/rune-shell/check.out. NOT verified: no pixel screenshot; permission saved-grant caveat not exhaustively proven per kind; javascript: no-NavigationStarting; cancelled-finished; download-completed-success=false; unknown-URL honesty; no cross-monitor DPI; no broad tests; no drag-reorder/title/scroll tabs; not production security parity.
- **Bookmarks (this slice; user-visible, isolated; Pulse untouched):** Rune-native bookmarks row under the address bar: native **Bookmark / Bookmarked** toggle reflects the active tab's real current-page state (add when not bookmarked, remove when bookmarked; no duplicates) with real disabled semantics for unwritable/unknown/non-bookmarkable URLs. Chips open in the active tab, per-chip `x` removes; all saved bookmarks accessible via native horizontal scroll. Reuses production `src/bookmarks.rs` DIRECTLY via `#[path = \"../../../src/bookmarks.rs\"] mod bookmarks` (same URL validation/normalization/de-dup + atomic, no-overwrite save; NOT a copy and NOT the whole production crate). Isolated file: `RUNE_SHELL_BOOKMARKS` override, else `%TEMP%\\rune-shell-bookmarks.json` -- never Pulse's `%LOCALAPPDATA%\\Pulse Browser\\bookmarks.json`; file contains user URLs (sensitive). Startup is READ-ONLY: missing=empty+writable; malformed/invalid/duplicate/oversized/unreadable=empty + writes DISABLED + visible bar error + file left byte-identical. add/remove/toggle clone -> save -> commit only after success. Internal `https://rune-home.localhost/` page and normalized host lookalikes are not bookmarkable; open revalidates with the shared validator AND `is_allowed_navigation`, then reuses `navigate_to`. No `with_ipc_handler`; no page->native. Focused verification this slice: `cargo build` (debug) PASS; `bookmark_toggle_marks_current_page_and_removes_without_duplicates` PASS; `cargo test` PASS (60 passed, 0 failed). No real GUI run; no production parity.
- **Focused verification (this slice; no broad suite):** `cargo build` exit 0 before AND after the change (final rebuild clean, no warnings); ONE focused two-launch `RUNE_SHELL_BOOKMARK_SELFTEST=1` check with a throwaway `RUNE_SHELL_BOOKMARKS` path, captured in `experiments/rune-shell/check-bookmarks.out`: clean add `count=1 persisted=true`, open `ok=true url=https://example.com/`, remove `count=0 file_cleared=true`; malformed startup `writable=false error_visible=true`, add/remove `SKIPPED committed=false`, `malformed_preserved=true`, file byte-identical. Both launches self-quit within the 120 s wait (numeric exit code not captured by the harness). Full `RUNE_SHELL_SELFTEST` NOT re-run after the layout change; no pixel screenshot; no production parity claim; no other models invoked in this slice.
- **Native keyboard shortcuts (this slice; Rune chrome focus ONLY; Pulse untouched):** Ctrl+L focus+select active address, Ctrl+T new tab, Ctrl+W close active tab (last tab refuses), Ctrl+R reload, Alt+Left back, Alt+Right forward. Wired via Rune's `App::on_key_capture` (native, UI-thread, capture-phase before the focused control incl. the address TextEdit); skip during IME composition, ignore key auto-repeat, only exact modifier sets (plain typing / AltGr / Ctrl+Alt / Shift / system chords pass through). All six call the SAME handlers as the visible buttons; no scripts, no IPC, no unsafe. Discoverability: labels `+ New tab (Ctrl+T)`, `Back (Alt+←)`, `Forward (Alt+→)`, `Reload (Ctrl+R)`, tab `x` accessible label includes Ctrl+W, new `Address (Ctrl+L)` native button (`on_press_tx` -> `tx.focus("address", true)` + `tx.select_all_text`), address input label includes Ctrl+L; CHROME_TOP stays 190 (no new row).
- **Page-focus scope limit (honest):** shortcuts fire only for keys reaching Rune's winit window; a focused WebView2 child HWND receives the keydown, so Rune never sees it. Wry 0.58.2 exposes NO accelerator-key event handler (only `with_browser_accelerator_keys(bool)` toggling WebView2 built-ins); the WebView2 `AcceleratorKeyPressed` COM event is not exposed and reaching it would need `unsafe` COM or injected page scripts (both forbidden). Rune global `register_shortcut` uses Win32 `RegisterHotKey` (system-wide, steals combos from other apps) so deliberately NOT used. Visible native buttons are the reliable fallback in page focus. This is an API/architecture finding, NOT GUI keyboard automation.
- **Verification (this slice; no broad suite):** `cargo build` exit 0 (clean, no warnings) and ONE bounded `cargo test` in experiments/rune-shell: 20 passed, 0 failed, incl. new pure `keyboard_shortcuts_map_to_native_actions` and the existing full-tree render test; no GUI/keyboard automation, no new runtime output file changed.
- **Persistent session restore (this slice; Pulse untouched, no remote IPC):** compiles production `src/session.rs` DIRECTLY via `#[path = "../../../src/session.rs"] mod session` (same `{tabs, active_index}` JSON, bounded 1 MiB/100 tabs, load+save URL validation, temp+rename save preserving old file on failure; NOT a copy and NOT the production crate). Isolated file: `RUNE_SHELL_SESSION` override, else `%TEMP%\rune-shell-session.json` -- NEVER Pulse's `%LOCALAPPDATA%\Pulse Browser\session.json`; contains sensitive URLs. Bookmarks use a separate file, untouched. Clean startup/missing file = one offline tab at `https://rune-home.localhost/`, NOTHING written at startup. Restore builds each URL into its OWN native tab + OWN isolated Wry child webview (own HWND/handlers/WebContext/ephemeral profile) and selects the persisted active tab (only it visible, same path as native select). Every restored/saved URL is re-validated with the experiment's REAL `is_allowed_navigation` (same predicate as the per-tab Wry nav veto) and reserved aliases dropped: exact `https://rune-home.localhost/` is the only accepted local form; `rune-home.`/`pulse-home.` host lookalikes (paths/queries/explicit ports/encoded+Unicode dots/userinfo), `javascript:`, `data:`, `file:`, other schemes, `about:blank`, credentials are never restored/saved. Production session.rs alone only guards `pulse-home` and allows any http(s), so this extra layer is required. Malformed/oversized/unreadable JSON at startup: one offline tab, writes DISABLED, visible status error, file byte-identical; all later persist attempts skipped. JSON that parses with unsafe URLs is SANITIZED (unsafe entries dropped) and rewritten on the next meaningful change -- that is cleaning, not a malformed overwrite. Persist triggers: add/close/select tab + real page-load URL change; failed save logged + previous file preserved (no in-memory UI rollback). ONLY URLs + active index stored: WebView2 profile is still a fresh ephemeral per-tab dir per launch, so cookies/cache/**logins are NOT restored** (not a persistent profile, not production parity), no IPC/scripts.
- **Focused verification (this slice; ONE bounded check, no full suite):** `cargo build` exit 0 (fresh compile, no warnings); ONE two-launch `RUNE_SHELL_SESSION_SELFTEST=1` run with throwaway `RUNE_SHELL_SESSION` paths, both self-quit (`timed_out=false`; harness did not capture numeric exit codes), output saved `experiments/rune-shell/check-session.out`. Restore case seeded 2 good URLs + `javascript:` + `data:` + `rune-home.localhost.evil.example` lookalike: `restored ok=true tabs=2 active=2 ... webviews=2 sanitized=true`, `persist ok=true active_index_0=true both_urls=true aliases_dropped=true`, teardown `dropped=2 webviews_remaining=0`; resulting file had only the 2 good URLs + active_index 0. Malformed case: `writable=false error_visible=true`, `session persist SKIPPED reason=disabled`, `malformed preserved=true ... error_visible=true`, `MALFORMED_FILE_UNCHANGED=True`. Full `RUNE_SHELL_SELFTEST` NOT re-run after this slice; no pixel screenshot, no broad suite, no login persistence, no production parity, no paid model.
- **Page titles + loading state + tab overflow (this slice; Rune chrome focus ONLY; Pulse untouched; no remote IPC):** Wry 0.58.2 PROVIDES the safe callback (`WebViewBuilder::with_document_title_changed_handler(impl Fn(String) + 'static)`; Windows backend wires it to WebView2 `DocumentTitleChanged`) — verified in wry 0.58.2 source. Per-tab handler -> `sanitize_title` (control/whitespace collapse, cap 40 chars + ellipsis, empty -> None) -> per-tab `title` -> `Tab::label()` (real title else host else `Tab N`; appends `…` while per-tab `loading`) + Snapshot now carries `title`/`loading`. Horizontal tab overflow: `El::scroll_x` scroller key `tabstrip/scroll`, `+ New tab` fixed, active revealed via `Tx::scroll_into_view`. NO injected scripts/init/IPC (title path native event only); safeguards untouched; no production changes.
- **Focused verification (this slice; no broad suite):** `cargo build` in experiments/rune-shell exit 0; focused `cargo test` there -> **41 passed / 0 failed** (incl. `untrusted_page_titles_are_bounded_and_sanitized`, `tab_label_uses_real_title_then_host_then_id_and_real_loading`, `many_tabs_render_in_a_horizontal_scroller`); ONE bounded `RUNE_SHELL_SELFTEST=1` real multi-tab WebView2 + remote `https://example.com` run: `RUNE_SHELL title tab=1 title=Example Domain`, `RUNE_SHELL_SELFTEST tabs title tab=1 ok=true title=Example Domain loading=false`, clean self-quit; captured check.out (CHROME_TOP=190 with bookmarks; resize numbers refreshed).
- Preserve existing changes; no Pulse modifications; no remote IPC; no unsafe; no paid model. Only experiments/rune-shell/{Cargo.toml,src/main.rs,README.md,check-session.out} + root memory.md changed in this slice; production Pulse untouched; per-tab separate ephemeral WebView2 profiles (vs Pulse shared persistent + saved-grant reset); NOT production security parity.

- **Settings/menu discoverability polish (this slice; rune-shell, isolated, Pulse untouched):** Improved the right-side actions menu with clear section labels (Zoom/Tabs/Settings) and renamed "Privacy & data" to **Settings & privacy** for clearer discoverability. Reorganized the Settings & privacy side panel into clean sections (Privacy status, Data locations, Notes) while preserving all existing honest claims, actual data-path disclosure, and non-destructive open-folder buttons. No new features, no remote IPC, no injected scripts, no unsafe, no security gate changes; side-panel WebView2 geometry/focus/accessibility semantics preserved. Focused headless verification: `cargo test privacy_panel_toggle_renders_and_toggles_state`, `privacy_panel_copy_is_honest_and_complete`, `privacy_panel_discloses_actual_paths_and_open_folder_is_safe`, `privacy_panel_renders_open_folder_buttons`, `actions_menu_is_side_panel_without_vertical_pushdown`, `chrome_accessibility_semantics_and_hit_targets`, `escape_closes_side_panel_without_stealing_when_closed` — all passed (debug, no GUI, no release overwrite).

## rune-shell privacy panel slice (native; isolated; Pulse untouched) — 2026-12-02

- Delivered a **native privacy/status panel** for the isolated rune-shell
  experiment (experiments/rune-shell/src/main.rs): native **Privacy** toolbar
  toggle (`toolbar/privacy`) + native panel row (`privacy`) that expands **in
  place** below the bookmarks bar / above the status line; **collapsed by default**.
- Collapsed => 0 chrome height, `CHROME_TOP` stays **190** (validated bounds
  `pos=0,190 ...` unchanged); expanded => reserves `PRIVACY_HEIGHT` (120 logical
  px) and re-lays out WebView2 children via effective chrome top
  (`CHROME_TOP + if privacy_open { PRIVACY_HEIGHT } else { 0 }`).
- Honest panel copy (no private-mode claim): per-tab fresh temporary WebView2
  profile (own ephemeral temp dir per tab per launch; nothing shared; not
  auto-deleted); cookies/logins do not persist across tabs and are not restored
  after restart; temp profile files may remain on disk; downloads/popups/
  permissions blocked (fail-closed); bookmarks + session URLs persist separately
  (session stores URLs only, no cookies/logins).
- Native toggle state in `State.privacy_open`; `Snapshot` carries it; safeguards,
  IPC-free, fail-closed, no unsafe, no production changes, no remote IPC, no new
  fake features.
- **Focused validation (this slice; no broad suite):** `cargo build` in
  experiments/rune-shell -> `Finished dev profile`, exit 0, clean (no warnings);
  ONE focused test `privacy_panel_toggle_renders_and_toggles_state` (headless
  Rune runtime render + toggle) -> 1 passed, 0 failed, exit 0. Panel starts
  collapsed so previously validated `CHROME_TOP=190` bounds unchanged. No real
  GUI run in this slice; no broad suite; no production parity; no paid model.

## Gamer start page slice (isolated rune-shell local home; production Pulse untouched) — 2026-12-02

- Delivered the original polished gamer start page as the embedded local home of the isolated rune-shell experiment (URL https://rune-home.localhost/, content in the LOCAL_PAGE const of experiments/rune-shell/src/main.rs). Production Pulse at repo root untouched; no production file changed.
- Design: original "PULSE" wordmark hero + restrained red accent bar, black-steel panels, same brand tokens/radius/typography as the offline-home pattern (hero + guidance rail). Responsive + a11y media queries carried over from the offline-home pattern.
- Constraints honored: no external assets (no img/external font/CSS/JS; system stack + inline CSS), no scripts (strict CSP default-src 'none' + script-src 'none' + connect-src 'none'), no IPC, no network of its own, no fabricated metrics (no counters/scores/player counts; honest status copy only).
- Practical guidance + functionality via Rune controls: the page points at controls that already exist (address bar + Go, Ctrl+L/T/W/R, Alt+left/right, * Bookmark, Local/Remote buttons, tab strip); functionality stays native (no scripts, no IPC).
- Offline by construction; remote pages still pass the fail-closed navigation policy; search fallback DuckDuckGo (network).

## Verification (this slice; no broad suite)

- cargo build in experiments/rune-shell: exit 0, clean compile of the new LOCAL_PAGE content (no warnings).
- ONE bounded RUNE_SHELL_SELFTEST=1 real WebView2 run: RUNE_SHELL title tab=1 title=Pulse // Local start, RUNE_SHELL_SELFTEST local_page_loaded=true, initial tab at https://rune-home.localhost/ (known=true), tab2 local same title, two-tabs add/switch/close + independent nav green, safeguards, resize, RUNE_SHELL_SELFTEST done, teardown dropped=1 webviews_remaining=0, exit code 0.
- No broad tests; no pixel screenshot; no production parity; no production file changed; no paid model.


## rune-shell privacy/status panel — honest copy completed + no-overlap + focused test — 2026-12-02

- Continued isolated experiments/rune-shell (production Pulse untouched; no production file changed; no remote IPC; #![forbid(unsafe_code)]; no paid model — free model only).
- Native Rune **privacy/status panel** (experiments/rune-shell/src/main.rs): native **Privacy** toggle (`toolbar/privacy`) + panel (`privacy`) expanding **in place**; **collapsed by default**; structurally **no overlapping webview** — expanded reserves `PRIVACY_HEIGHT` and `relayout` re-applies bounds to EVERY tab's WebView2 child below `effective_chrome_top = CHROME_TOP + if privacy_open { PRIVACY_HEIGHT }`, shows only active; collapsed => `CHROME_TOP`=190 unchanged. **PRIVACY_HEIGHT raised 120 -> 140.**
- Honest copy via pure helpers `privacy_panel_title()` + `privacy_panel_lines(&State)` (keys `privacy/title`, `privacy/line/N`); no fake features; safeguards untouched. Panel honestly states:
  1. current per-tab **temporary WebView2 profile** per tab per launch; nothing shared across tabs;
  2. **cookies/logins not shared or persisted**; not restored after restart;
  3. **temporary profile files may remain on disk**; not auto-deleted;
  4. **downloads, popups/new windows, permission prompts blocked** (fail-closed per tab);
  5. **bookmarks + session URLs persist separately** (isolated files; URLs only; no cookies/logins);
  6. **no private-mode claim** (not private mode; not incognito);
  7. **no remote IPC** (no `with_ipc_handler`; pages cannot invoke native code; no scripts added);
  8. **no overlapping webview**.
- Verified against code: per-tab `wry::WebContext::new(Some(temp/rune-shell-webview2-<pid>-tab<id>))` fresh ephemeral dir per tab per launch; nothing removes temp dirs; no `with_ipc_handler`; `evaluate_script` only in bounded self-test native->page probes; downloads/popups/permissions deny handlers per tab. Bookmarks/session are separate isolated files (`RUNE_SHELL_BOOKMARKS`/`RUNE_SHELL_SESSION` or %TEMP%), URLs only.
- **Verification (this slice; no broad suite; no production parity):** `cargo build` in experiments/rune-shell -> exit 0, clean (no warnings); focused `cargo test privacy` -> **2 passed / 0 failed** incl. new `privacy_panel_copy_is_honest_and_complete` + strengthened `privacy_panel_toggle_renders_and_toggles_state`; full bounded `cargo test` -> **43 passed / 0 failed**. No real-GUI run in this slice.
- **README + memory updated; work preserved; production untouched.**


## rune-shell shared persistent profile + fail-closed startup permission revocation -- 2026-12-02

- Continued isolated experiments/rune-shell (production Pulse UNTOUCHED; nothing outside experiments/rune-shell edited; no paid model - free model only). Supersedes earlier rune-shell notes claiming per-tab fresh ephemeral profiles / no persisted logins / no persistent profile FOR THIS EXPERIMENT; production Pulse notes are unaffected.
- ASSESSED production Pulse src/permissions.rs + src/main.rs (and wry 0.58.2 source): production shares ONE wry::WebContext + persistent profile at %LOCALAPPDATA%\Pulse Browser\WebView2; on Windows builds only trusted chrome first; BEFORE any remote page runs permissions::start -> ICoreWebView2_13::Profile -> ICoreWebView2Profile4::GetNonDefaultPermissionSettings, reads every COREWEBVIEW2_PERMISSION_STATE_ALLOW, resets each to COREWEBVIEW2_PERMISSION_STATE_DENY via SetPermissionState, chained; done(Err) on any COM error; PERMISSION_CHECK_TIMEOUT=5s + permission_completion fail-closed; app exits on error/timeout; only then ensure_page; every page has with_permission_handler(Deny)+download-deny+new-window-deny+no remote IPC; navigation http(s)-only no userinfo; safe drop ordering. wry 0.58.2 creates a NEW ICoreWebView2Environment per webview unless WebViewBuilderExtWindows::with_environment is given; WebContext is shareable; webview()->ICoreWebView2 safe; WebViewExtWindows::environment() safe.
- IMPLEMENTED (Windows/WebView2; matching production, NOT a security/privacy guarantee): ONE shared persistent WebView2 profile isolated from production. Single shared wry::WebContext + ONE shared ICoreWebView2Environment + ONE persistent dir %LOCALAPPDATA%\RuneShell\WebView2 (RuneShell namespace; NEVER %LOCALAPPDATA%\Pulse Browser; never per-tab temp; LOCALAPPDATA required; create_dir_all; nothing deleted/wiped; rejects production profile). All tabs share it; cookies/logins shared across tabs + persisted across restarts; separate isolated bookmarks + session URL files unchanged + malformed-preserved + writes-disabled.
- FAIL-CLOSED STARTUP REVOCATION BEFORE ANY REMOTE NAVIGATION (matches production): build ONLY first webview on about:blank on shared profile; revoke; on Ok restore remaining tabs + navigate; on ANY error or 5s timeout fail_closed (permissions_ready=false, app quit, no remote); navigation_to/add_tab/on_local/on_remote/on_open_bookmark/on_back/on_forward/on_reload gated on permissions_ready; no remote before revocation; restored URLs re-validated is_allowed_navigation.
- Per-request deny preserved; popup/new-window deny; download deny; NO remote IPC; no injected scripts; nav veto unchanged.
- SAFE CONTEXT LIFETIME: UI-thread only create/mutate/drop; per-tab webview dropped first; single shared WebContext dropped LAST in teardown (on_close + on_quit + after app.run); nothing leaked; rune-shell #![forbid(unsafe_code)]; production permission COM unsafe ISOLATED in new tiny workspace member experiments/rune-shell/permissions-gate which REUSES production src/permissions.rs UNMODIFIED via #[path] (not copied; production untouched); permissions-gate edition 2024 (production permissions.rs uses Rust-2024 let-chains); rune-shell stays edition 2021.
- PROFILE SHARING MECHANISM (verified vs wry source): shared WebContext::new(Some(dir)); first webview builds env on dir; remaining tabs .with_environment(first.environment()) (safe); shared single env + single profile.
- UX change + honest copy updated; privacy panel reworked honestly (shared persistent, not private mode, no security guarantee); NOTHING fake added. transient build-time about:blank added before first real nav then settles; sanitize/filter excludes it from session; NOTE can_go_back can include a transient initial blank like production Pulse; not claimed parity.
- Preserved user files: nothing deleted; malformed session/bookmarks preserved + writes disabled; production Pulse files + Pulse profile untouched; scratch runs used temp LOCALAPPDATA + temp bookmarks/session.
- FOCUSED TESTS (no broad suite): full bounded cargo test -> 46 passed/0 failed (was 43); added navigation_is_blocked_until_permissions_ready, add_tab_requires_permissions_ready, shared_profile_dir_is_isolated_from_production_pulse; privacy_panel_copy_is_honest_and_complete reworked. production cargo check green; Pulse untouched.
- ONE BOUNDED REAL RUN (scratch LOCALAPPDATA + scratch bookmarks/session; no production data): cargo build exit0; RUNE_SHELL_SELFTEST=1 real WebView2: profile shared=true persistent=true dir=<scratch>\RuneShell\WebView2 isolated_from_production=true; webview2_child created shared_profile=true; permission_gate ready saved_allow_revoked=true no_remote_before=this no_privacy_or_security_guarantee=true; permissions_ready=true; local_page_loaded=true; initial tab https://rune-home.localhost/; two-tabs add/switch/close + independent nav; safeguards (nav blocked scheme/credentials, popup blocked, download blocked + completed success=false nothing written, permission kind=notifications deny); resize/DPI; teardown dropped webviews_remaining=0 shared_context_dropped=true; artifact experiments/rune-shell/check-shared-profile.out.
- NOT CLAIMED / honest blockers: no privacy or security guarantee; no production parity; revocation matching production != proof no permission can ever be saved; only what code shows + one run + tests; NOT exhaustively proven for every permission kind; NOT independently seeded-saved-ALLOW restart test in rune-shell (production Pulse memory notes its own verification, not re-run here); NOT private/incognito; no remote IPC; no claims. The fail-closed revocation code path + ordering is implemented + real-run shown; a seeded-ALLOW adversarial run was NOT performed.
- README + memory.md updated; work preserved; production untouched; no paid model.

## rune-shell shared persistent profile: TARGETED bounded real WebView2 verification (CHECK1 + CHECK2) -- 2026-12-02

- Continued isolated experiments/rune-shell shared persistent profile work; ONE targeted bounded REAL WebView2 verification, no broad tests, free model only. Production Pulse at repo root UNTOUCHED; no production file changed; production examples/seed_permission.rs reused UNMODIFIED; no remote IPC; no injected page scripts; no unsafe; rune-shell forbid(unsafe_code).
- Isolation: throwaway LOCALAPPDATA under approved temp %TEMP%/opencode/rune-shared-profile-<guid>; scratch RUNE_SHELL_SESSION + RUNE_SHELL_BOOKMARKS; loopback http://127.0.0.1:18766 fixture (no scripts; no server-set cookies; minimal HTML); no real user data; nothing real read/written; production profile never touched; LOCALAPPDATA restored after. Real WebView2 runtime 158.0.4370.45.
- Added (within experiment): new bounded self-test RUNE_SHELL_SHARED_PROFILE_SELFTEST=1 shared_profile_selftest_main (+ RUNE_SHELL_PROBE_PHASE=fresh|restart, RUNE_SHELL_PROBE_ORIGIN, helpers eval_string, eval_permissions_query_state, nav_tab, json_string_*, sanitize_log); driver tests/shared-profile-smoke.ps1; fixture tests/shared-profile-fixture.cjs; captured check-shared-profile-verification.out. Native->page evaluate_script_with_callback in bounded self-test only; no page->native IPC; no with_ipc_handler.
- CHECK 1 cookie in one tab visible in another + persists after restart: PASS. On probe origin, tab1 writes persistent cookie document.cookie rune_shared_profile_probe=present; Path=/; SameSite=Lax; Max-Age=3600. tab1_cookie_written=true. tab2 (different tab, different page /other, same origin, same shared wry::WebContext + ONE shared profile) reads document.cookie -> rune_shared_profile_probe=present; CHECK1_cookie_written_in_tab1_visible_in_tab2=true. After clean restart (same isolated profile; new process; session restored; tab on probe origin), document.cookie still rune_shared_profile_probe=present; CHECK1_persists_after_restart=true; persisted in <isolated>/RuneShell/WebView2. fresh_exit=0 restart_exit=0.
- CHECK 2 saved notification ALLOW seeded before startup revoked before first remote navigation: PASS. Before start, production seed_permission.exe seeds COREWEBVIEW2_PERMISSION_KIND_NOTIFICATIONS=COREWEBVIEW2_PERMISSION_STATE_ALLOW for http://127.0.0.1:18766 into SAME isolated shared profile; verified persisted notifications[http://127.0.0.1:18766,*].setting=1 (ALLOW) in EBWebView/Default/Preferences. Startup ordering observed: only blank first webview; fail-closed revocation every preexisting saved ALLOW->DENY on shared profile; RUNE_SHELL permission_gate ready saved_allow_revoked=true no_remote_before=this printed BEFORE any remote nav allowed http://127.0.0.1; no remote before ready; restored nav only after ready; 5s timeout/any error fail closed; selftest asserts permissions_ready before navigating. After ready on probe origin sync Notification.permission===denied AND navigator.permissions.query({name:notifications}).state===denied; CHECK2_revoked_before_remote=true notification=denied fresh + restart; notification=denied after restart; seeded ALLOW not preserved; per-request Deny + popup/download deny remain. Only notifications kind seeded; not a proof no permission can ever be saved; not a security guarantee.
- Supersedes prior note: earlier memory said NOT independently seeded-saved-ALLOW restart test in rune-shell... a seeded-ALLOW adversarial run was NOT performed. That adversarial run is now performed (above) in this isolated experiment; still no claim for other permission kinds / no production parity.
- Concrete defects found + fixed (within experiment only):
  1. Our probe initially wrote a session cookie (no Max-Age/Expires): cross-tab OK but NOT persisted across restart (CHECK1_persists_after_restart=false); correct browser behavior; fixed probe to persistent Max-Age=3600. No rune-shell cookie loss.
  2. wry 0.58.2 Windows evaluate_script_with_callback does NOT await promises (ICoreWebView2_21::ExecuteScriptWithResult returns unresolved Promise as {}); async navigator.permissions.query printed {}. Fixed our probe with two-step kick + bounded poll of window.__rq. Sync Notification.permission primary. No rune-shell change.
  3. Stale rune-shell README line claiming saved-WebView2-permission caveat mitigated by fresh per-tab ephemeral profile contradicting shared persistent profile; corrected.
  4. New driver robustness: Rune stderr line + PowerShell ErrorActionPreference=Stop could abort; set RUNE_PERF_WARN=0, not merging 2>&1, Continue around app launch. No rune-shell behavior change. No rune-shell production-logic defect found by this check.
- Verification discipline: NOT claimed beyond evidence; async probe honest; session-vs-persistent cookie honest; seeded setting=1 + denied-after + ordering prints; captured .out. No pixel check; no broad suite; no production claim; no paid model.
- README + memory updated; work preserved; production untouched.

## rune-shell native per-tab zoom controls (safe Wry API; NOT find-in-page) -- 2026-12-02

- Continued isolated experiments/rune-shell (production Pulse UNTOUCHED; nothing outside experiments/rune-shell + root memory.md edited; no production file changed; no remote IPC; #![forbid(unsafe_code)]; no paid model / free model only; no new files created; nothing deleted).
- ASSESSED find-in-page feasibility in the PINNED stack and chose the task's explicit fallback. Finding: Wry 0.58.2 exposes NO find-in-page API (only WebView::zoom, WebViewBuilder::with_hotkeys_zoom, with_browser_accelerator_keys). Pinned webview2-com-sys 0.39.1 DOES contain ICoreWebView2Find + ICoreWebView2FindOptions + ICoreWebView2FindStartCompletedHandler + ICoreWebView2FindMatchCountChangedEventHandler + ICoreWebView2FindActiveMatchIndexChangedEventHandler + MatchCount/ActiveMatchIndex/Start/FindNext/FindPrevious/Stop + ICoreWebView2Environment15::CreateFindOptions, BUT every method is `unsafe`, there is NO safe/binding way to obtain an ICoreWebView2Find instance (no ICoreWebView2::get_Find binding; would require unsafe QueryInterface + a COM callback object + runtime-version probing), and find would need injected page scripts (forbidden) or unsafe COM in a helper crate. rune-shell is #![forbid(unsafe_code)]. WebView2 built-in accelerators (AreBrowserAcceleratorKeysEnabled, Ctrl+F) are a separate page-focus path, not a native control, not claimed/verified; left at Wry existing default; with_browser_accelerator_keys unchanged; IsZoomControlEnabled untouched. NOT IMPLEMENTED: find-in-page. Reasoning documented in README.
- IMPLEMENTED (this slice; minimal + targeted; nothing else changed): user-visible NATIVE per-tab browser zoom controls for the ACTIVE tab using ONLY Wry's SAFE `wry::WebView::zoom(f64) -> Result<()>` (Windows backend `ICoreWebView2Controller::SetZoomFactor`; unsafe is inside Wry, not our crate). Native Rune toolbar buttons `toolbar/zoom-out` (Zoom out), `toolbar/zoom-reset` (reset + `Zoom NN%` indicator -> reset 100%), `toolbar/zoom-in` (Zoom in); same handler shape; no page-focus keyboard claim; no new chrome row (CHROME_TOP unchanged; child bounds unaffected; no overlap).
- Bounded per-tab state `Tab.zoom_percent: u32` whole percent; default ZOOM_DEFAULT_PERCENT=100; step ZOOM_STEP_PERCENT=10; clamped ZOOM_MIN_PERCENT=25..ZOOM_MAX_PERCENT=500 via total `clamp_zoom_percent`; integer (no NaN/float drift); `zoom_factor=percent/100.0`. `apply_tab_zoom` applies to the REAL webview FIRST via safe `zoom()` on UI thread; per-tab state committed ONLY on Ok; honest error/log on Err; nothing fabricated. Independent per tab; preserved across tab switch; re-applied on every relayout (resize/DPI/privacy/tab changes); NOT reset by navigation; new/restored tabs start 100%; closed-tab state dropped. `zoom_active(ZoomDir::{In,Out,Reset})` + `on_zoom_in/out/reset`. Log `RUNE_SHELL zoom tab=N percent=NN factor=1.10 applied=... ipc=none`. Snapshot carries `zoom_percent`.
- SECURITY PRESERVED (all gates untouched; nothing weakened): navigation veto is_allowed_navigation (http/https non-empty authority + exact about:blank + https://rune-home.localhost; reject file/data/javascript/vbscript/blob/filesystem/mailto/tel/about-other/unknown/scheme-less/credentials/userinfo); downloads deny; popups/new-window deny; permissions Deny per request; fail-closed startup saved-ALLOW->DENY revocation before remote nav (5s, error/timeout quits; `permissions_ready` gating intact; zoom adds NO navigation and is NOT gated on permissions since it has no navigation/permission surface; harmless on blank); NO remote IPC (`with_ipc_handler` never called); NO injected scripts; NO `evaluate_script` added (existing bounded selftest-only native->page probes unchanged); NO `unsafe` in rune-shell; production `src/permissions.rs` reused unmodified via `permissions-gate`; shared ONE persistent isolated profile `%LOCALAPPDATA%\RuneShell\WebView2`; malformed session/bookmarks preserved + writes disabled; nothing deleted; production Pulse untouched.
- Added bounded focused unit test `native_zoom_controls_are_bounded_per_tab_and_render`; added bounded real-WebView2 `RUNE_SHELL_ZOOM_SELFTEST=1` `zoom_selftest_main` (local page only, no remote, no GUI automation, no injected scripts, no IPC, all waits bounded, self-quit; checks ready+loaded, 100->in->in->out->110, applied_all, clamp, reset->100, permissions_ready, no_nav_change, find_in_page=not_used, safe_wry_zoom=true); NOT a broad suite.
## 2026-12-05 - downloads-destination-gate quarantined (UNSAFE FOR INTEGRATION)

- Independent review found `experiments/rune-shell/downloads-destination-gate/` unsafe for integration (logical security; no Rust unsafe keyword).
- Blockers (not fixed, not wired): predictable unowned temp path; hardlink source provenance/inode sharing; junction/symlink/reparse swaps; partial-commit misleading outcome (hard_link success + remove-temp failure returns Err but final exists/temp remains); auto-rename without exact user consent; Windows filename validation gaps (must rely on downloads-gate + integration checks); TOCTOU; no atomic no-overwrite guarantee.
- Action taken: prototype quarantined (docs/API marked UNSAFE FOR INTEGRATION, misleading safety claims removed), regression tests added for auto-rename-without-consent and partial-commit outcome (deterministic seam), root/rune-shell/crate memory updated. No wiring, no GUI.
- Focused tests: `cargo test` in `experiments/rune-shell/downloads-destination-gate` => 14 passed, 0 failed.
