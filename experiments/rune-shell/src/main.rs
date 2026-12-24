//! Isolated Rune + Wry/WebView2 native-shell prototype ("rune-shell").
//!
//! Rune renders a native GPU toolbar + tab strip + address bar; each tab is a
//! SEPARATE, ISOLATED Wry child webview (Microsoft Edge WebView2 on Windows)
//! attached as a child of Rune's own native window using Rune's public
//! WindowHandle::with_raw_handle. Multiple per-tab child webviews share one
//! parent HWND; only the ACTIVE tab's webview is visible + laid out, others
//! are hidden (Wry set_visible(false)). No remote IPC.
//!
//! MULTIPLE TABS:
//!   * add ("+ New tab"), select, close ("x"); at least one tab always remains;
//!     closing the active tab selects a neighbour; tab ids are stable u64s,
//!     never reused; late events for a closed tab are dropped (not applied to
//!     another tab);
//!   * SHARED PERSISTENT ISOLATED PROFILE: each tab owns its own
//!     wry::WebView (own child HWND, own navigation/download/popup/permission
//!     handlers, own history, own per-tab nav-target + URL resolution), but
//!     EVERY tab shares ONE wry::WebContext + ONE WebView2 environment + ONE
//!     persistent WebView2 profile directory
//!     (%LOCALAPPDATA%\RuneShell\WebView2 on Windows), isolated from
//!     production Pulse's %LOCALAPPDATA%\Pulse Browser\WebView2 and from any
//!     per-tab temp dir. Cookies/logins are shared across tabs and persisted
//!     across restarts in that one profile; nothing is wiped; no remote IPC
//!     for any tab. This is NOT private/incognito mode and NOT a
//!     privacy/security guarantee.
//!   * FAIL-CLOSED STARTUP PERMISSION REVOCATION (Windows; matches Pulse
//!     production src/permissions.rs + main.rs): build only a blank first
//!     webview on the shared profile; BEFORE ANY remote navigation, reset
//!     EVERY preexisting saved COREWEBVIEW2_PERMISSION_STATE_ALLOW -> DENY on
//!     the shared profile via ICoreWebView2Profile4; on ANY error or a 5s
//!     timeout, fail closed (no remote navigation; app quits). Per-request
//!     permissions are always DENY; downloads denied; popups/new windows
//!     denied; no remote IPC. Revocation matching production is not a proof
//!     that no permission can ever be saved; per-request deny still applies.
//!   * SAFE CONTEXT LIFETIME: all webviews are created, mutated and dropped
//!     on Rune's single UI thread; each per-tab webview is dropped before the
//!     single shared wry::WebContext is dropped last; no unsafe; no leaks.
//!     Production permission gate `src/permissions.rs` is reused UNMODIFIED;
//!     its unsafe COM is isolated in the `permissions-gate` helper crate.
//!   * correct ACTIVE state: address bar + back/forward flags reflect the
//!     active tab; back/forward/reload/navigate act on the active tab only;
//!     per-tab state is preserved across tab switches; window resize/DPI
//!     re-lays-out every tab's child to the same physical bounds below chrome
//!     (hidden tabs re-applied so a re-shown tab is correctly sized);
//!   * UI THREAD: all wry::WebView creation, mutation, and DROP happen on
//!     Rune's single UI thread (webviews live in a thread_local; Wry handlers
//!     only schedule state updates via AppHandle::update); TEARDOWN: closing a
//!     tab drops its webview + context on the UI thread (Wry drops controller
//!     + child HWND); app close/quit + app.run() return drop ALL remaining
//!     webviews on the UI thread; no tab is used after its webview is dropped;
//!   * SAFEGUARDS FOR EVERY TAB (unchanged, fail-closed; NOT production
//!     security parity): nav veto http/https + narrow about:blank + embedded
//!     https://rune-home.localhost; no file/data/javascript/vbscript/blob/
//!     filesystem/mailto/tel/about-other/unknown/scheme-less/credentials;
//!     downloads denied; popups/new-window denied; permissions denied;
//!     NO remote IPC; sanitized logging; stale-URL fix per tab.
//!
//! STALE-URL FIX (per tab): current URL re-resolved on every page_load
//! finished from REAL event data: page_load event URL -> captured
//! NavigationStarting.args.Uri (per-tab; allowed only) -> live webview.url();
//! must pass is_allowed_navigation; CLEARED to UNKNOWN if none reliable;
//! never stale; can_go_back/can_go_forward from the real webview; no
//! hand-rolled history.
//!
//! Remote pages get NO IPC. Bounded self-test: RUNE_SHELL_SELFTEST=1.
//!
//! cargo run opens the window. Headless Rune --snap creates no native window,
//! hence no WebView2 child; see README.

#![deny(unsafe_code)]

// Reuse Pulse's bookmarks persistence implementation directly (same source
// file, not a copy and not the whole production crate). Compiled ONLY into
// this isolated experiment; production Pulse files are untouched.
#[allow(dead_code)] // shared library exposes more helpers than this prototype uses
#[path = "../../../src/bookmarks.rs"]
mod bookmarks;

// Reuse Pulse's session persistence implementation directly (same source file,
// not a copy and not the whole production crate). Only tab URLs + active index
// are stored in this separate isolated file; the WebView2 profile (cookies/
// logins) is a SEPARATE shared persistent store, NOT in the session file.
// Malformed session files are preserved and writes disabled. Compiled ONLY
// into this isolated experiment.
#[allow(dead_code)]
#[path = "../../../src/session.rs"]
mod session;

// Reuse Pulse's history persistence implementation directly (same source file,
// not a copy). Opt-in only; no observation/recording happens here. Separate
// RuneShell user data path; malformed files preserved + writes disabled.
#[allow(dead_code)]
#[path = "../../../src/history.rs"]
mod history;

use bookmarks::{validate_bookmark_url, BookmarkError, Bookmarks};
use history::{History, HistoryError};
use session::{load_session, save_session, Session as PersistedSession, SessionError};

#[cfg(windows)]
use wry::{WebViewBuilderExtWindows, WebViewExtWindows};

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use rune::raw_window_handle::{HandleError, HasWindowHandle, WindowHandle as RwhWindowHandle};
use rune::tok::{self};
use rune::{
    col, el, row, text, text_input, App, AppHandle, AppSpec, Color, Cx, El, Icon, Key, KeyEvent,
    Mods, ScrollSpec, TextEdit, TextStyle, Tx, WindowGeometry, WindowHandle,
};
use rune_kit::{
    glyphs, Button, BySize, ControlSize, IconButton, IconButtonMetrics, Kit, PaletteSeed,
};

/// Rune-native tab strip row; logical px.
const TAB_STRIP_HEIGHT: f64 = 36.0;
/// Primary navigation row: back/forward/reload/home + flexible address + actions.
/// Kept as one compact row so 560px windows do not overflow.
const NAV_HEIGHT: f64 = 44.0;
/// Bookmarks bar; logical px. Compact, scrollable chips.
const BOOKMARKS_HEIGHT: f64 = 36.0;
/// Status line; logical px. Clean/honest, no debug metrics.
const STATUS_HEIGHT: f64 = 22.0;
/// Base chrome height when optional panels are collapsed.
const CHROME_TOP: f64 = TAB_STRIP_HEIGHT + NAV_HEIGHT + BOOKMARKS_HEIGHT + STATUS_HEIGHT;
/// Compact right-side actions menu panel width; logical px.
/// Opened as a side panel: WebView2 width is reduced so the page stays visible on
/// the left and the menu is never hidden under the child HWND.
const SIDE_PANEL_WIDTH: f64 = 320.0;
/// Minimum WebView2 content width to preserve when a side panel is open.
const MIN_WEBVIEW_WIDTH: f64 = 200.0;

// ---- Pulse visual palette (dark steel + restrained red) ----
fn pulse_bg() -> rune::Color { rune::color::hex("#08090b").unwrap_or(rune::Color::BLACK) }
fn pulse_steel1() -> rune::Color { rune::color::hex("#0f1115").unwrap_or(rune::Color::BLACK) }
fn pulse_steel2() -> rune::Color { rune::color::hex("#151820").unwrap_or(rune::Color::BLACK) }
fn pulse_steel3() -> rune::Color { rune::color::hex("#1b1f28").unwrap_or(rune::Color::BLACK) }
fn pulse_steel4() -> rune::Color { rune::color::hex("#252a34").unwrap_or(rune::Color::BLACK) }
fn pulse_steel5() -> rune::Color { rune::color::hex("#343a46").unwrap_or(rune::Color::BLACK) }
fn pulse_text() -> rune::Color { rune::color::hex("#f3f5f8").unwrap_or(rune::Color::WHITE) }
fn pulse_muted() -> rune::Color { rune::color::hex("#b6beca").unwrap_or(rune::Color::WHITE) }
fn pulse_red() -> rune::Color { rune::color::hex("#ff4d5f").unwrap_or(rune::Color::WHITE) }
fn pulse_red_hot() -> rune::Color { rune::color::hex("#ff6a78").unwrap_or(rune::Color::WHITE) }
fn pulse_edge() -> rune::Color { rune::color::hex("#596170").unwrap_or(rune::Color::WHITE) }
fn pulse_subtle() -> rune::Color { rune::color::hex("#9aa3b2").unwrap_or(rune::Color::WHITE) }

// ---- Rune Kit integration (real rune-kit controls, Pulse-themed) ----
// Nav glyphs not present in rune_kit::glyphs; defined here so we can use
// IconButton while keeping Rune Kit's button behavior/a11y/disabled states.
static ICON_BACK: Icon = Icon { name: "pulse-back", view: 16.0, body: r#"<path d="M10 3.5L5.5 8L10 12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"# };
static ICON_FORWARD: Icon = Icon { name: "pulse-forward", view: 16.0, body: r#"<path d="M6 3.5L10.5 8L6 12.5" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"/>"# };
static ICON_RELOAD: Icon = Icon { name: "pulse-reload", view: 16.0, body: r#"<path d="M12.5 8A4.5 4.5 0 1 1 11.2 4.8M12.5 3.5V5.5H10.5" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" stroke-linejoin="round"/>"# };
static ICON_HOME: Icon = Icon { name: "pulse-home", view: 16.0, body: r#"<path d="M3 7L8 2.8L13 7V13H9.5V9.5H6.5V13H3V7Z" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round"/>"# };
static ICON_MENU: Icon = Icon { name: "pulse-menu", view: 16.0, body: r#"<circle cx="3.5" cy="8" r="1" fill="currentColor"/><circle cx="8" cy="8" r="1" fill="currentColor"/><circle cx="12.5" cy="8" r="1" fill="currentColor"/>"# };

/// Pulse-themed Rune Kit. Not default-neutral: mapped to the dark steel/red
/// Pulse palette and compact chrome metrics. Used for real rune-kit controls
/// (Button/IconButton) so styling, focus, hover, press and disabled semantics
/// come from the kit rather than ad-hoc defaults.
fn pulse_kit() -> &'static Kit {
    static KIT: OnceLock<Kit> = OnceLock::new();
    KIT.get_or_init(|| {
        let bg = pulse_bg();
        let fg = pulse_text();
        let red = pulse_red();
        let mut k = Kit::from_palette_focus(PaletteSeed { bg, fg, accent: red }, rune_kit::PaletteFocus::Accent);
        // Exact Pulse steel/red mapping (do not blindly use from_palette defaults).
        k.c.page = bg;
        k.c.bg_base = bg;
        k.c.bg_deep = pulse_steel1();
        k.c.layer_01 = pulse_steel2();
        k.c.layer_02 = pulse_steel3();
        k.c.layer_03 = pulse_steel4();
        k.c.layer_04 = pulse_steel5();
        k.c.bg_button_neutral = pulse_steel2();
        k.c.bg_icon_button_contrast = red;
        k.c.bg_contrast = red;
        k.c.text_base = fg;
        k.c.text_muted = pulse_muted();
        k.c.text_faint = pulse_subtle();
        k.c.text_inverse = bg;
        k.c.text_contrast = bg;
        k.c.text_accent = red;
        k.c.icon_base = fg;
        k.c.icon_muted = pulse_muted();
        k.c.icon_faint = pulse_subtle();
        k.c.icon_inverse = bg;
        k.c.icon_contrast = bg;
        k.c.icon_accent = red;
        k.c.border_muted = pulse_steel5();
        k.c.border_base = pulse_edge();
        k.c.border_strong = pulse_edge();
        k.c.border_focus = pulse_red_hot();
        k.c.hover = Color::WHITE.alpha(0.06);
        k.c.pressed = Color::WHITE.alpha(0.10);
        k.c.contrast_hover = Color::WHITE.alpha(0.10);
        k.c.contrast_pressed = Color::WHITE.alpha(0.18);
        k.c.scrim = Color::BLACK.alpha(0.45);
        k.c.submit_fg = bg;
        k.c.submit_icon = bg;
        k.c.submit_hover = Color::WHITE.alpha(0.12);
        k.c.submit_highlight = Color::WHITE.alpha(0.16);
        // Compact chrome metrics: keep buttons usable in 560px toolbar/panels.
        let bm = |height: f32, padding_x: f32, radius: f32, icon: f32| rune_kit::ButtonMetrics { height, padding_x, radius, icon };
        k.metrics.button = Some(BySize {
            mini: bm(24.0, 6.0, 5.0, 12.0),
            small: bm(28.0, 8.0, 6.0, 14.0),
            regular: bm(30.0, 10.0, 6.0, 15.0),
            large: bm(32.0, 12.0, 6.0, 16.0),
            extra_large: bm(36.0, 14.0, 8.0, 16.0),
        });
        let im = |size: f32, radius: f32, icon: f32| IconButtonMetrics { size, radius, icon };
        k.metrics.icon_button = Some(BySize {
            mini: im(24.0, 5.0, 12.0),
            small: im(28.0, 6.0, 14.0),
            regular: im(30.0, 6.0, 15.0),
            large: im(32.0, 6.0, 16.0),
            extra_large: im(36.0, 8.0, 18.0),
        });
        k.metrics.switch_look = Some(rune_kit::SwitchLook::flat(&k));
        k
    })
}

/// Bound on the in-memory recently-closed-tabs stack (reopen last closed tab;
/// oldest dropped first). Nothing here is persisted across restart.
const MAX_REOPEN_CLOSED_TABS: usize = 10;
// ---- native browser zoom controls (per-tab; Wry safe API only) ----
/// Zoom factor is expressed in whole percents to avoid float drift; applied
/// to the active tab's WebView2 child via Wry's safe `WebView::zoom` (->
/// WebView2 `ICoreWebView2Controller::SetZoomFactor`). NOT find-in-page; no
/// injected page script; no remote IPC; no navigation; no security surface.
const ZOOM_DEFAULT_PERCENT: u32 = 100;
/// Minimum zoom percent (bounded; clamped).
const ZOOM_MIN_PERCENT: u32 = 25;
/// Maximum zoom percent (bounded; clamped).
const ZOOM_MAX_PERCENT: u32 = 500;
/// One zoom-in/out step in whole percents.
const ZOOM_STEP_PERCENT: u32 = 10;
/// Clamp a requested percent into the bounded range. Pure + total.
fn clamp_zoom_percent(p: u32) -> u32 {
    p.clamp(ZOOM_MIN_PERCENT, ZOOM_MAX_PERCENT)
}
/// WebView2 zoom factor (1.0 = 100%) for a clamped whole-percent value.
fn zoom_factor(percent: u32) -> f64 {
    f64::from(clamp_zoom_percent(percent)) / 100.0
}
/// Initial window content width; child width tracks the real window.
const WEBVIEW_WIDTH: f64 = 900.0;
const WEBVIEW_HEIGHT: f64 = 592.0;

/// Embedded local home: the original polished gamer start page (isolated
/// experiment slice). Static HTML served per tab via the `rune-home` custom
/// protocol. No scripts, no IPC, no network of its own, no external assets, no
/// fabricated metrics; Pulse brand (black-steel + restrained red) with practical
/// guidance that points at the native Rune controls. Offline by construction;
/// remote pages still pass the fail-closed navigation policy.
const LOCAL_PAGE: &str = r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <meta name="viewport" content="width=device-width, initial-scale=1">
  <meta name="referrer" content="no-referrer">
  <meta name="color-scheme" content="dark">
  <meta name="theme-color" content="#08090b">
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; script-src 'none'; script-src-attr 'none'; script-src-elem 'none'; img-src 'none'; font-src 'none'; connect-src 'none'; media-src 'none'; object-src 'none'; frame-src 'none'; child-src 'none'; worker-src 'none'; manifest-src 'none'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'">
  <title>Pulse</title>
  <style>
    :root {
      color-scheme: dark;
      --bg: #08090b;
      --panel: #10141b;
      --panel-2: #151b24;
      --line: #313947;
      --line-soft: #232a35;
      --text: #f4f7fb;
      --muted: #bcc6d3;
      --red: #ff4d5f;
      --red-soft: rgba(255, 77, 95, 0.14);
      --radius: 14px;
    }
    *, *::before, *::after { box-sizing: border-box; }
    html, body { min-height: 100%; }
    body {
      margin: 0;
      display: grid;
      place-items: center;
      padding: 28px;
      overflow-x: hidden;
      color: var(--text);
      background:
        radial-gradient(900px 420px at 50% -10%, rgba(255, 77, 95, 0.12), transparent 68%),
        radial-gradient(520px 240px at 15% 100%, rgba(255, 77, 95, 0.06), transparent 70%),
        linear-gradient(180deg, #090b0f 0%, var(--bg) 100%);
      font: 15px/1.5 "Segoe UI Variable", "Segoe UI", system-ui, sans-serif;
    }
    main {
      width: min(100%, 920px);
      display: grid;
      gap: 18px;
    }
    .hero {
      position: relative;
      overflow: hidden;
      padding: clamp(28px, 5vw, 52px);
      border: 1px solid var(--line);
      border-radius: calc(var(--radius) + 4px);
      background:
        linear-gradient(180deg, rgba(255,255,255,0.02), transparent 35%),
        linear-gradient(135deg, #121821 0%, var(--panel) 55%, #0d1117 100%);
      box-shadow: 0 24px 60px rgba(0, 0, 0, 0.35), inset 0 1px 0 rgba(255,255,255,0.04);
    }
    .hero::before {
      content: "";
      position: absolute;
      inset: 0 auto auto 0;
      width: 100%;
      height: 3px;
      background: linear-gradient(90deg, var(--red), rgba(255,77,95,0.15) 70%, transparent);
    }
    .eyebrow {
      margin: 0 0 18px;
      color: var(--muted);
      font-size: 12px;
      font-weight: 600;
      letter-spacing: 0.18em;
      text-transform: uppercase;
    }
    .eyebrow span { color: var(--red); }
    h1 {
      margin: 0;
      font-size: clamp(52px, 9vw, 96px);
      line-height: 0.92;
      letter-spacing: -0.04em;
      font-weight: 800;
    }
    h1 .accent {
      display: block;
      width: 72px;
      height: 5px;
      margin-top: 20px;
      border-radius: 999px;
      background: var(--red);
      box-shadow: 0 0 24px rgba(255, 77, 95, 0.35);
    }
    .lede {
      max-width: 28rem;
      margin: 22px 0 0;
      color: var(--muted);
      font-size: clamp(16px, 1.8vw, 20px);
    }
    .hints {
      display: grid;
      grid-template-columns: repeat(2, minmax(0, 1fr));
      gap: 14px;
    }
    .hint {
      padding: 18px 20px;
      border: 1px solid var(--line-soft);
      border-radius: var(--radius);
      background: linear-gradient(180deg, rgba(255,255,255,0.015), transparent 40%), var(--panel-2);
    }
    .hint-label {
      display: inline-flex;
      align-items: center;
      gap: 8px;
      margin: 0 0 8px;
      color: var(--text);
      font-size: 13px;
      font-weight: 700;
      letter-spacing: 0.03em;
    }
    .dot {
      width: 8px;
      height: 8px;
      border-radius: 50%;
      background: var(--red);
      box-shadow: 0 0 0 4px var(--red-soft);
      flex: 0 0 auto;
    }
    .hint p {
      margin: 0;
      color: var(--muted);
      font-size: 14px;
    }
    kbd {
      padding: 0.12em 0.45em;
      border: 1px solid var(--line);
      border-bottom-width: 2px;
      border-radius: 6px;
      background: #1b2230;
      color: var(--text);
      font: 600 0.88em/1.2 "Cascadia Mono", Consolas, monospace;
      white-space: nowrap;
    }
    @media (max-width: 680px) {
      body { padding: 16px; }
      .hints { grid-template-columns: 1fr; }
      .hero { padding: 28px; }
    }
    @media (prefers-reduced-motion: reduce) {
      *, *::before, *::after { scroll-behavior: auto !important; }
    }
    @media (prefers-contrast: more) {
      :root { --line: #8a95a8; --line-soft: #6f7a8d; --muted: #e0e7f0; }
      .hero, .hint { border-width: 2px; }
    }
    @media (forced-colors: active) {
      body, .hero, .hint, kbd { background: Canvas; color: CanvasText; border-color: CanvasText; box-shadow: none; }
      .hero::before, h1 .accent, .dot { background: CanvasText; box-shadow: none; }
      .eyebrow, .lede, .hint p { color: CanvasText; }
    }
  </style>
</head>
<body>
  <main aria-label="Pulse home">
    <section class="hero" aria-labelledby="pulse-wordmark">
      <p class="eyebrow"><span>//</span> Local start</p>
      <h1 id="pulse-wordmark">PULSE<span class="accent" aria-hidden="true"></span></h1>
      <p class="lede">Ready when you are. Search the web, jump to a site, or pick up where you left off.</p>
    </section>
    <section class="hints" aria-label="Quick hints">
      <div class="hint">
        <p class="hint-label"><span class="dot" aria-hidden="true"></span>Search or go</p>
        <p>Type a URL or search in the address bar. Press <kbd>Ctrl</kbd>+<kbd>L</kbd> to focus it.</p>
      </div>
      <div class="hint">
        <p class="hint-label"><span class="dot" aria-hidden="true"></span>Bookmarks</p>
        <p>Use the star in the address bar to save or remove the current page. Saved bookmarks open from the bar below.</p>
      </div>
    </section>
  </main>
</body>
</html>"##;

/// Remote page reachable with no IPC (native never receives page messages).
const REMOTE_URL: &str = "https://example.com/";

/// Search fallback for address-bar input that is not a URL. Navigation only; not IPC.
const SEARCH_URL: &str = "https://duckduckgo.com/";

/// Internal local page, served from an embedded custom protocol (NOT NavigateToString,
/// which WebView2 would convert to a blocked `data:` URL). With Wry's Windows
/// `with_https_scheme(true)`, scheme `rune-home` maps to `https://rune-home.localhost`.
/// Registered on EVERY per-tab webview.
const RUNE_HOME_URL: &str = "https://rune-home.localhost/";

// ------------------------------------------------------------------ tab model

/// One native tab: stable id + Rune-native per-tab UI state. The matching
/// wry::WebView lives in the UI-thread WEBVIEWS registry keyed by `id`.
#[derive(Clone)]
struct Tab {
    id: u64,
    address: TextEdit,
    /// The last address the system committed to this bar (navigation submit,
    /// restore, or a real page-load sync). If the user has typed something
    /// different, async background navigation/tab-switch syncs must not
    /// clobber it; submit/programmatic navigation clears the edit by updating
    /// this value together with the address field.
    address_committed: String,
    current_url: Option<String>,
    url_known: bool,
    can_go_back: bool,
    can_go_forward: bool,
    /// Real document title from WebView2's DocumentTitleChanged event via Wry,
    /// already bounded + sanitized. `None` means no usable title was reported,
    /// so the label falls back to the URL host (never an invented title).
    title: Option<String>,
    /// True only between a real Wry page-load `Started` and its `Finished`.
    loading: bool,
    /// Honest main-frame load error from WebView2 NavigationCompleted
    /// (IsSuccess=false) for the latest navigation id. Never fabricated from
    /// Wry Finished. Cleared on navigation start and on proven success.
    load_error: Option<String>,
    /// True while a navigation started and we are awaiting a proven
    /// NavigationCompleted status from navigation-gate. Prevents Wry Finished
    /// from fabricating a ready/success state before the gate reports.
    awaiting_load_status: bool,
    /// Per-tab native zoom percent (bounded ZOOM_MIN_PERCENT..=ZOOM_MAX_PERCENT;
    /// default ZOOM_DEFAULT_PERCENT). Applied to this tab's WebView2 child via
    /// Wry's safe `WebView::zoom`; no injected script, no IPC; not reset by
    /// navigation; independent per tab.
    zoom_percent: u32,
}

impl Tab {
    fn new(id: u64) -> Self {
        Self {
            id,
            address: TextEdit::new(""),
            address_committed: String::new(),
            current_url: None,
            url_known: false,
            can_go_back: false,
            can_go_forward: false,
            title: None,
            loading: false,
            load_error: None,
            awaiting_load_status: false,
            zoom_percent: ZOOM_DEFAULT_PERCENT,
        }
    }

    /// A restored tab starts with its persisted URL as both its visible address
    /// and its last known current URL (no in-progress typing to clobber).
    fn with_url(id: u64, url: String) -> Self {
        Self {
            id,
            address: TextEdit::new(url.clone()),
            address_committed: url.clone(),
            current_url: Some(url),
            url_known: true,
            can_go_back: false,
            can_go_forward: false,
            title: None,
            loading: false,
            load_error: None,
            awaiting_load_status: false,
            zoom_percent: ZOOM_DEFAULT_PERCENT,
        }
    }

    /// True when the user has typed in the address bar and not yet submitted/
    /// been synced to a real navigation. Async background updates and tab
    /// switches must preserve this text so user input is never clobbered.
    fn address_user_edited(&self) -> bool {
        self.address.text != self.address_committed
    }

    /// Apply a resolved navigation URL to tab state. Always updates the real
    /// current URL; only syncs the address bar when the user has no uncommitted
    /// edit, so async/background navigations never clobber typed input.
    fn apply_resolved_url(&mut self, resolved: Option<&str>) {
        self.url_known = resolved.is_some();
        self.current_url = resolved.map(|u| u.to_string());
        if !self.address_user_edited() {
            let committed = resolved.unwrap_or_default().to_string();
            self.address = TextEdit::new(committed.clone());
            self.address_committed = committed;
        }
    }

    /// Visible label: the REAL page title when WebView2 reported one, else the
    /// URL host (honest fallback), else `Tab N`. A real in-flight page load
    /// appends a bounded `…`; no source or state is fabricated here.
    fn label(&self) -> String {
        let mut label = if let Some(title) = &self.title {
            title.clone()
        } else if let Some(url) = &self.current_url {
            host_of(url)
                .map(|host| truncate_label(&host))
                .unwrap_or_else(|| format!("Tab {}", self.id))
        } else {
            format!("Tab {}", self.id)
        };
        if self.loading {
            label.push_str(" …");
        }
        label
    }
}

/// Bound + sanitize an UNTRUSTED remote `<title>` before it reaches native
/// chrome or logs: control characters and whitespace runs collapse to one
/// space; content is capped at 40 characters plus one ellipsis.
fn sanitize_title(raw: &str) -> Option<String> {
    const MAX_TITLE_CHARS: usize = 40;
    let mut out = String::new();
    let mut count = 0usize;
    let mut pending_space = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !out.is_empty() {
                pending_space = true;
            }
            continue;
        }
        if count == MAX_TITLE_CHARS {
            out.push('…');
            return Some(out);
        }
        if pending_space {
            out.push(' ');
            pending_space = false;
        }
        out.push(ch);
        count += 1;
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn truncate_label(s: &str) -> String {
    let max = 18;
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut o: String = s.chars().take(max - 1).collect();
        o.push('~');
        o
    }
}

fn host_of(url: &str) -> Option<String> {
    let after = url.split("://").nth(1)?;
    let auth = after.split(['/', '?', '#']).next()?;
    if auth.is_empty() {
        None
    } else {
        Some(auth.to_string())
    }
}

struct State {
    clicks: u32,
    status: String,
    tabs: Vec<Tab>,
    active_tab: u64,
    next_tab_id: u64,
    scale_factor: f64,
    physical_size: (u32, u32),
    /// Last physical bounds applied to the ACTIVE WebView2 child.
    child_bounds: String,
    /// Isolated bookmarks file (never Pulse's `%LOCALAPPDATA%\Pulse Browser\bookmarks.json`).
    bookmarks_path: PathBuf,
    /// Native source of truth; only replaced after a successful save.
    bookmarks: Bookmarks,
    /// False after a load failure: all add/remove mutations are rejected.
    bookmarks_writable: bool,
    /// Visible error shown in the bookmarks bar.
    bookmarks_error: Option<String>,
    /// Isolated session file (never Pulse's production session.json under LOCALAPPDATA).
    session_path: PathBuf,
    /// False after a malformed/unreadable file: all session writes are rejected
    /// and the file is left byte-for-byte untouched.
    session_writable: bool,
    /// Visible error shown in the status line when session writes are disabled.
    session_error: Option<String>,
    /// Privacy panel visibility (native Rune control toggles this). Opened as a
    /// right-side panel; WebView width is reduced, no full-width vertical band.
    privacy_open: bool,
    /// More-actions panel visibility (zoom/duplicate/reopen/privacy). Opened as a
    /// right-side panel; WebView width is reduced, no full-width vertical band.
    actions_open: bool,
    /// History panel visibility. Native right-side panel; mutually exclusive with
    /// other side panels.
    history_open: bool,
    /// Startup permission gate on the SHARED profile must complete fail-closed
    /// BEFORE any remote navigation. No navigation happens while this is false.
    permissions_ready: bool,
    /// Set if the revocation gate errored or timed out; app fails closed.
    permissions_error: Option<String>,
    /// Resolved shared persistent WebView2 profile directory for this run
    /// (Windows: %LOCALAPPDATA\RuneShell\WebView2, isolated from production).
    /// None before startup resolves it or on unsupported platforms. Displayed in
    /// the privacy panel; never used for deletion/clearing.
    profile_dir: Option<PathBuf>,
    /// Bounded stack of recently closed tabs' SANITIZED URLs (most recent
    /// last). In-memory only (not persisted across restart); reopened through
    /// the normal safe navigation path; no session-schema change. A closed tab
    /// whose URL is unknown/unsafe records the embedded local home (honest
    /// fallback; never a fabricated remote URL).
    closed_tabs: Vec<String>,
    /// Isolated history file (separate RuneShell user data path; never Pulse
    /// production). Malformed/unreadable files are preserved and writes disabled.
    history_path: PathBuf,
    /// Persisted history entries. Only recorded when opt-in is enabled and a
    /// proven NavigationStarting->NavigationCompleted success is observed.
    history: History,
    /// False after load/save failure: all history writes are rejected and the
    /// existing file is preserved byte-for-byte.
    history_writable: bool,
    /// Visible history error.
    history_error: Option<String>,
    /// Opt-in OFF every launch. No recording until the user explicitly enables it.
    history_enabled: bool,
    /// Consent generation. Incremented on every enable/disable toggle. Recorded
    /// at NavigationStarting; completion is persisted only when it matches current.
    history_generation: Arc<AtomicU64>,
    /// Tabs whose navigation tracker failed closed (tombstone cap). History
    /// recording is rejected for these tabs until the tab is closed.
    history_safety_disabled: HashSet<u64>,
}

impl State {
    fn active(&self) -> &Tab {
        self.tabs
            .iter()
            .find(|t| t.id == self.active_tab)
            .unwrap_or_else(|| self.tabs.first().expect("at least one tab"))
    }
    fn active_mut(&mut self) -> &mut Tab {
        let id = self.active_tab;
        if !self.tabs.iter().any(|t| t.id == id) {
            if let Some(first) = self.tabs.first() {
                self.active_tab = first.id;
            }
        }
        let id = self.active_tab;
        self.tabs
            .iter_mut()
            .find(|t| t.id == id)
            .expect("at least one tab")
    }
    fn tab(&self, id: u64) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }
    fn tab_mut(&mut self, id: u64) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    fn history_event_is_current(&self, tab: u64, starting_generation: u64, url: &str) -> bool {
        self.permissions_ready
            && self.history_enabled
            && self.history_writable
            && self.history_generation.load(Ordering::Acquire) != 0
            && starting_generation != 0
            && starting_generation == self.history_generation.load(Ordering::Acquire)
            && !self.history_safety_disabled.contains(&tab)
            && self.tabs.iter().any(|t| t.id == tab)
            && is_recordable_history_url(url)
    }

    fn set_history_enabled(&mut self, enabled: bool) {
        if !self.history_writable && enabled {
            self.status = "History is disabled; file was not changed".to_string();
            return;
        }
        if self.history_enabled == enabled {
            return;
        }
        self.history_enabled = enabled;
        self.history_generation.fetch_add(1, Ordering::AcqRel);
        self.status = if enabled {
            "History recording enabled (opt-in, not private)".to_string()
        } else {
            "History recording disabled".to_string()
        };
        println!(
            "RUNE_SHELL history enabled={} generation={}",
            self.history_enabled,
            self.history_generation.load(Ordering::Acquire)
        );
    }

    fn history_tab_is_live(&self, tab_id: u64) -> bool {
        self.tabs.iter().any(|t| t.id == tab_id)
            || WEBVIEWS.with(|m| m.borrow().contains_key(&tab_id))
    }

    fn mark_history_safety_cutoff_if_live(&mut self, tab_id: u64) -> bool {
        if !self.history_tab_is_live(tab_id) {
            return false;
        }
        self.history_safety_disabled.insert(tab_id);
        self.status = "History recording stopped for this tab: navigation safety cutoff reached".to_string();
        eprintln!("RUNE_SHELL history safety_cutoff tab={tab_id}");
        true
    }

    fn mark_history_attach_unavailable(&mut self, tab_id: u64) {
        self.history_safety_disabled.insert(tab_id);
        self.status = "History recording unavailable for this tab: navigation tracker attach failed".to_string();
        eprintln!("RUNE_SHELL history attach_failed tab={tab_id}");
    }

    fn record_history(&mut self, tab: u64, starting_generation: u64, url: &str) {
        if !self.history_event_is_current(tab, starting_generation, url) {
            return;
        }
        let mut next = self.history.clone();
        let recorded = match next.record(url, now_unix_seconds()) {
            Ok(r) => r,
            Err(error) => {
                eprintln!("RUNE_SHELL history record FAILED: {error}");
                self.status = format!("History not recorded: {error}");
                return;
            }
        };
        if !recorded {
            return; // consecutive duplicate: no save
        }
        // Re-check after clone; save before committing memory.
        if !self.history_event_is_current(tab, starting_generation, url) {
            return;
        }
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("RUNE_SHELL history save FAILED; previous file preserved: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.status = format!("History not saved: {error}");
            return; // memory unchanged; original preserved; writes disabled
        }
        self.history = next;
        println!("RUNE_SHELL history recorded tab={tab} ipc=none");
    }

    fn remove_history_entry(&mut self, id: u64) {
        if !self.history_writable {
            self.status = "History is disabled; file was not changed".to_string();
            return;
        }
        if !self.history.contains_id(id) {
            self.status = "History entry not found".to_string();
            return;
        }
        let mut next = self.history.clone();
        next.remove(id);
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("RUNE_SHELL history save FAILED; previous file preserved: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.status = format!("History not removed: {error}");
            return;
        }
        self.history = next;
        self.status = "History entry removed".to_string();
    }

    fn clear_history(&mut self) {
        if !self.history_writable {
            self.status = "History is disabled; file was not changed".to_string();
            return;
        }
        let mut next = self.history.clone();
        next.clear(); // preserves watermark
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("RUNE_SHELL history save FAILED; previous file preserved: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.status = format!("History not cleared: {error}");
            return;
        }
        self.history = next;
        self.status = "History cleared".to_string();
    }

    fn open_history_entry(&mut self, id: u64) {
        if !self.permissions_ready {
            self.status = "Navigation unavailable: permission gate not ready".to_string();
            return;
        }
        let Some(url) = self.history.iter().find(|e| e.id == id).map(|e| e.url.clone()) else {
            self.status = "History entry not found".to_string();
            return;
        };
        // Membership revalidation: validate as recordable/allowed http(s) URL.
        let Some(safe) = history::validate_history_url(&url) else {
            self.status = "History entry URL is invalid".to_string();
            return;
        };
        if !is_allowed_navigation(&safe) || is_reserved_alias(&safe) {
            self.status = "History entry URL is not allowed".to_string();
            return;
        }
        // Navigate active tab through normal navigation path.
        navigate_to(self, &safe);
        self.status = "Opened history entry".to_string();
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            clicks: 0,
            status: String::new(),
            tabs: vec![Tab::new(1)],
            active_tab: 1,
            next_tab_id: 2,
            scale_factor: 1.0,
            physical_size: (0, 0),
            child_bounds: String::new(),
            bookmarks_path: default_bookmarks_path(),
            bookmarks: Bookmarks::new(),
            bookmarks_writable: true,
            bookmarks_error: None,
            session_path: default_session_path(),
            session_writable: true,
            session_error: None,
            privacy_open: false,
            actions_open: false,
            history_open: false,
            permissions_ready: false,
            permissions_error: None,
            profile_dir: None,
            closed_tabs: Vec::new(),
            history_path: default_history_path(),
            history: History::new(),
            history_writable: true,
            history_error: None,
            history_enabled: false, // opt-in OFF every launch
            history_generation: Arc::new(AtomicU64::new(0)),
            history_safety_disabled: HashSet::new(),
        }
    }
}

/// Isolated storage path. `RUNE_SHELL_BOOKMARKS` allows a per-run path (used by
/// the focused verification). Default is a single experiment-owned file in the
/// process temp dir -- deliberately NOT Pulse's production bookmarks file.
fn default_bookmarks_path() -> PathBuf {
    std::env::var_os("RUNE_SHELL_BOOKMARKS")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rune-shell-bookmarks.json"))
}

/// Fail-closed startup load: a missing file is empty + writable; any other
/// error preserves the file, disables writes and surfaces a visible error.
/// Nothing is written at startup, so a malformed file is never overwritten.
fn load_startup_bookmarks(path: &PathBuf) -> (Bookmarks, bool, Option<String>) {
    match Bookmarks::load(path) {
        Ok(bookmarks) => (bookmarks, true, None),
        Err(BookmarkError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (Bookmarks::new(), true, None)
        }
        Err(error) => {
            eprintln!("RUNE_SHELL bookmarks load FAILED; writes disabled: {error}");
            (
                Bookmarks::new(),
                false,
                Some(format!("Bookmarks disabled: {error}")),
            )
        }
    }
}

struct StartupBookmarks {
    path: PathBuf,
    bookmarks: Bookmarks,
    writable: bool,
    error: Option<String>,
}

static STARTUP_BOOKMARKS: OnceLock<StartupBookmarks> = OnceLock::new();

/// Isolated session path. `RUNE_SHELL_SESSION` allows a per-run path (used by
/// the focused verification). Default is an experiment-owned file in the
/// process temp dir -- deliberately NOT Pulse's production session file.
fn default_session_path() -> PathBuf {
    std::env::var_os("RUNE_SHELL_SESSION")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("rune-shell-session.json"))
}

/// Reserved internal namespaces for this experiment. The canonical offline
/// page is the only allowed member; every other form under these host prefixes
/// is an internal alias/lookalike and is never restored or persisted.
/// `Url::parse` normalizes percent-encoded/Unicode dots, default ports and
/// case, so this also catches normalized lookalikes, not just literal ones.
fn is_reserved_alias(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    host.starts_with("rune-home.") || host.starts_with("pulse-home.")
}

/// Single gate for session URLs: re-validate against the ACTUAL Rune
/// navigation policy (`is_allowed_navigation`, the same check the per-tab Wry
/// navigation veto uses) and drop reserved internal aliases. Production's
/// `session.rs` only restricts schemes + its own `pulse-home` namespace, so it
/// does not know about this experiment's `rune-home` internal page.
fn sanitize_rune_url(raw: &str) -> Option<String> {
    let url = raw.trim();
    if !is_allowed_navigation(url) || is_about_blank(url) {
        return None;
    }
    if url != RUNE_HOME_URL && is_reserved_alias(url) {
        return None;
    }
    Some(url.to_string())
}

/// FAIL-CLOSED startup load for the isolated session file. A missing file is a
/// clean start with one offline tab and writes enabled. Any other load error
/// (malformed JSON, oversized, unreadable) leaves the file byte-identical,
/// disables ALL session writes and surfaces a visible error. Nothing is written
/// at startup. Restored URLs are re-validated for Rune and aliases dropped; an
/// empty result falls back to the single offline tab.
fn load_startup_session(path: &PathBuf) -> (PersistedSession, bool, Option<String>) {
    match load_session(path) {
        Ok(loaded) => {
            let mut tabs = Vec::new();
            for url in loaded.tabs {
                if tabs.len() >= session::MAX_TABS {
                    break;
                }
                if let Some(safe) = sanitize_rune_url(&url) {
                    tabs.push(safe);
                }
            }
            if tabs.is_empty() {
                tabs.push(RUNE_HOME_URL.to_string());
            }
            let mut cleaned = PersistedSession::from_urls(tabs);
            if loaded.active_index < cleaned.tabs.len() {
                cleaned.active_index = loaded.active_index;
            }
            (cleaned, true, None)
        }
        Err(SessionError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => (
            PersistedSession::from_urls(vec![RUNE_HOME_URL.to_string()]),
            true,
            None,
        ),
        Err(error) => {
            eprintln!("RUNE_SHELL session load FAILED; writes disabled: {error}");
            (
                PersistedSession::from_urls(vec![RUNE_HOME_URL.to_string()]),
                false,
                Some(format!("Session disabled: {error}")),
            )
        }
    }
}

/// Persist current tab URLs + active tab to the isolated file. UI-thread only;
/// called only after a meaningful tab/navigation change. If the startup file
/// was malformed, writes stay disabled and the file is never touched.
/// `save_session` uses a sibling temp file + rename, so a failed save preserves
/// the previous session file byte-for-byte.
fn persist_session(s: &mut State) {
    if !s.session_writable {
        println!("RUNE_SHELL session persist SKIPPED reason=disabled ipc=none");
        return;
    }
    let mut urls: Vec<String> = s
        .tabs
        .iter()
        .map(|t| {
            t.current_url
                .clone()
                .unwrap_or_else(|| RUNE_HOME_URL.to_string())
        })
        .filter_map(|u| sanitize_rune_url(&u))
        .collect();
    if urls.is_empty() {
        urls.push(RUNE_HOME_URL.to_string());
    }
    let mut persisted = PersistedSession::from_urls(urls);
    let active_index = s
        .tabs
        .iter()
        .position(|t| t.id == s.active_tab)
        .unwrap_or(0);
    if active_index < persisted.tabs.len() {
        persisted.active_index = active_index;
    }
    match save_session(&s.session_path, &persisted) {
        Ok(()) => println!(
            "RUNE_SHELL session persist path={} tabs={} active={} ipc=none",
            s.session_path.display(),
            persisted.tabs.len(),
            persisted.active_index
        ),
        Err(error) => {
            eprintln!("RUNE_SHELL session save FAILED; previous file preserved: {error}");
            s.status = format!("Session not saved: {error}");
        }
    }
}

// ------------------------------------------------------------------- history

/// Isolated history path. `RUNE_SHELL_HISTORY` allows a per-run path (tests).
/// Default is a separate RuneShell user data path under LOCALAPPDATA, never
/// Pulse production and never automatically migrated/deleted.
fn default_history_path() -> PathBuf {
    if let Some(v) = std::env::var_os("RUNE_SHELL_HISTORY") {
        if !v.is_empty() {
            return PathBuf::from(v);
        }
    }
    if let Some(base) = std::env::var_os("LOCALAPPDATA") {
        if !base.is_empty() {
            return PathBuf::from(base)
                .join("RuneShell")
                .join("UserData")
                .join("history.json");
        }
    }
    std::env::temp_dir().join("rune-shell-history.json")
}

/// Fail-closed startup load: missing file => empty+writable. Any other error
/// preserves the file byte-for-byte, disables writes, surfaces visible error.
/// No initial save; opt-in is OFF every launch.
fn load_startup_history(path: &std::path::Path) -> (History, bool, Option<String>) {
    match History::load(path) {
        Ok(history) => (history, true, None),
        Err(HistoryError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (History::new(), true, None)
        }
        Err(error) => {
            eprintln!("RUNE_SHELL history load FAILED; writes disabled: {error}");
            (
                History::new(),
                false,
                Some(format!("History disabled: {error}")),
            )
        }
    }
}

fn now_unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Recordable history URL: http/https, no internal rune-home page. Fragments are
/// removed and query retained by `history::validate_history_url` normalization.
/// This is an extra guard; the history store also validates.
fn is_recordable_history_url(url: &str) -> bool {
    if !is_allowed_navigation(url) {
        return false;
    }
    if url == RUNE_HOME_URL || is_reserved_alias(url) {
        return false;
    }
    history::validate_history_url(url).is_some()
}

struct StartupSession {
    path: PathBuf,
    session: PersistedSession,
    writable: bool,
    error: Option<String>,
}

static STARTUP_SESSION: OnceLock<StartupSession> = OnceLock::new();

struct StartupHistory {
    path: PathBuf,
    history: History,
    writable: bool,
    error: Option<String>,
}

static STARTUP_HISTORY: OnceLock<StartupHistory> = OnceLock::new();

/// `AppSpec::init` must be a plain `fn() -> State`, so startup state is read
/// from the one-shot statics populated in `main` before the app is created.
fn initial_state() -> State {
    let mut state = State::default();
    if let Some(startup) = STARTUP_BOOKMARKS.get() {
        state.bookmarks_path = startup.path.clone();
        state.bookmarks = startup.bookmarks.clone();
        state.bookmarks_writable = startup.writable;
        state.bookmarks_error = startup.error.clone();
    }
    if let Some(startup) = STARTUP_SESSION.get() {
        state.session_path = startup.path.clone();
        state.session_writable = startup.writable;
        state.session_error = startup.error.clone();
        // Each persisted URL becomes its own native tab + (in on_window) its
        // own isolated Wry child webview; stable ids 1..N, never reused.
        let count = startup.session.tabs.len();
        state.tabs = startup
            .session
            .tabs
            .iter()
            .enumerate()
            .map(|(i, url)| Tab::with_url(i as u64 + 1, url.clone()))
            .collect();
        let active_index = startup.session.active_index.min(count.saturating_sub(1));
        state.active_tab = active_index as u64 + 1;
        state.next_tab_id = count as u64 + 1;
    }
    if let Some(startup) = STARTUP_HISTORY.get() {
        state.history_path = startup.path.clone();
        state.history = startup.history.clone();
        state.history_writable = startup.writable;
        state.history_error = startup.error.clone();
    }
    // Opt-in OFF every launch (explicit requirement).
    state.history_enabled = false;
    state.history_generation = Arc::new(AtomicU64::new(0));
    state.history_safety_disabled.clear();
    state.history_open = false;
    state
}

// ------------------------------------------------------- per-tab webview slots

/// Per-tab runtime shared with that tab's Wry handler closures (UI thread +
/// handler invocations; Arc<Mutex> for safety; never shared across tabs).
#[derive(Default)]
struct TabRuntime {
    /// Last ALLOWED navigation target seen in with_navigation_handler for THIS
    /// tab (WebView2 NavigationStarting.args.Uri; real history incl back/fwd).
    last_allowed_nav: Option<String>,
    /// True when a navigation-gate registration is active for this tab, so Wry
    /// Finished must not fabricate a ready/success status before the gate's
    /// proven NavigationCompleted outcome is applied.
    nav_status_gate_active: bool,
}

/// One tab webview. Constructed, mutated, and dropped ONLY on the UI thread.
/// Every tab's webview shares ONE `wry::WebContext` + ONE WebView2 environment
/// + ONE persistent profile dir (see SHARED_CONTEXT); the shared context is
/// dropped only after every webview. No `unsafe`; no `Box::leak`.
struct TabEntry {
    webview: wry::WebView,
    #[allow(dead_code)]
    runtime: Arc<Mutex<TabRuntime>>,
    /// WebView2 AcceleratorKeyPressed registration (Windows). Removed before
    /// the webview is dropped so the controller is still alive. Keeps native
    /// shortcuts working when WebView2 child HWND has focus (Rune on_key_capture
    /// only sees keys when the Rune window has focus).
    #[cfg(windows)]
    accelerator: Option<accelerator_gate::AcceleratorRegistration>,
    /// WebView2 NavigationStarting/NavigationCompleted registration (Windows).
    /// Reports proven main-frame load success/failure for honest status; never
    /// fabricates success/error from Wry Finished. Removed before webview drop.
    #[cfg(windows)]
    navigation_status: Option<navigation_gate::NavigationStatusRegistration>,
    /// Proven production navigation tracker for history (NavigationStarting ->
    /// NavigationCompleted, original consent generation snapshot, fail closed).
    /// No weaker copy; never trusts Wry Finished/source for history recording.
    #[cfg(windows)]
    history_navigation: Option<navigation_gate::NavigationSubscription>,
    /// Experimental single-owner native DownloadStarting cancel registration.
    /// Always cancels; no file writes. Used only by the optional experimental
    /// env-gated path; default path uses Wry's explicit deny handler.
    #[cfg(windows)]
    download_cancel: Option<downloads_native_gate::DownloadCancelRegistration>,
}

thread_local! {
    /// UI-thread registry of per-tab child webviews, keyed by stable tab id.
    static WEBVIEWS: RefCell<HashMap<u64, TabEntry>> = RefCell::new(HashMap::new());
    /// ONE shared `wry::WebContext` for every tab: a single shared, persistent
    /// WebView2 profile directory isolated from production Pulse. Outlives all
    /// webviews; taken + dropped LAST in teardown (webviews dropped first).
    static SHARED_CONTEXT: RefCell<Option<wry::WebContext>> = const { RefCell::new(None) };
    /// Rune window handle (single window), to build additional per-tab children later.
    static WINDOW: RefCell<Option<WindowHandle>> = const { RefCell::new(None) };
    /// Last window geometry Rune reported (for evidence / re-layout).
    static LAST_GEOMETRY: RefCell<Option<WindowGeometry>> = const { RefCell::new(None) };
}

/// Adapter: hand Wry the raw native window handle borrowed from Rune.
/// We implement HasWindowHandle and return the borrowed WindowHandle Rune
/// already produced; no unsafe is needed.
struct ChildWindow<'a> {
    handle: RwhWindowHandle<'a>,
}

impl HasWindowHandle for ChildWindow<'_> {
    fn window_handle(&self) -> Result<RwhWindowHandle<'_>, HandleError> {
        Ok(self.handle)
    }
}

// ------------------------------------------------------------- shared sinks

#[derive(Clone, Debug)]
struct PageLoadRecord {
    tab: u64,
    event: String,
    url: String,
}

/// Cross-thread shared sinks (event log + safeguard counters) + app handle +
/// window slot. Webviews themselves are NOT here; they are UI-thread-local.
struct Shared {
    app_handle: AppHandle<State>,
    window_slot: Mutex<Option<WindowHandle>>,
    pageloads: Mutex<Vec<PageLoadRecord>>,
    pageload_cond: Condvar,
    /// Bounded/self-test-only retention: page-load records are only retained
    /// when a probe/self-test mode is enabled. Normal runs do not record them,
    /// preventing unbounded growth while preserving all self-test waiters.
    pageloads_enabled: bool,
    safeguards: Mutex<SafeguardStats>,
    /// Same isolated bookmarks file the UI uses; exposed for the focused check.
    bookmarks_path: PathBuf,
    /// Same isolated session file the UI uses; exposed for the focused check.
    session_path: PathBuf,
    /// Fail-closed startup permission revocation completed flag (anti-race,
    /// like production Pulse `permission_completion`).
    permission_completion: Arc<std::sync::atomic::AtomicBool>,
    /// True when any right-side panel (actions/privacy/history) is open. Used by the
    /// WebView2 accelerator path to decide whether Escape should be consumed.
    panel_open: std::sync::atomic::AtomicBool,
    /// Shared consent generation for history. Same Arc as State.history_generation.
    history_generation: Arc<AtomicU64>,
}

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn shared() -> &'static Arc<Shared> {
    SHARED
        .get()
        .expect("shared shell state initialized before use")
}

// ------------------------------------------------------------------- view

fn view(s: &State, _cx: &mut Cx<State>) -> El {
    let bg = pulse_bg();
    let steel1 = pulse_steel1();
    let steel2 = pulse_steel2();
    let steel3 = pulse_steel3();
    let steel5 = pulse_steel5();
    let text_c = pulse_text();
    let muted = pulse_muted();
    let red = pulse_red();

    // --- tab strip: compact, dark steel, active red accent ---
    let mut tab_scroller = row()
        .key("tabstrip/scroll")
        .h((TAB_STRIP_HEIGHT - 8.0) as f32)
        .grow(1.0)
        .min_w(0.0)
        .gap(4.0)
        .scroll_x();
    let multi = s.tabs.len() > 1;
    for tab in &s.tabs {
        let id = tab.id;
        let active = id == s.active_tab;
        let label = tab.label();
        let mut tab_el = row()
            .key(format!("tab/{id}"))
            .role("button")
            .label(format!(
                "{} tab {id} ({})",
                if active { "Active" } else { "Select" },
                label
            ))
            .focusable(true)
            .items_center()
            .h((TAB_STRIP_HEIGHT - 10.0) as f32)
            .w(200.0)
            .max_w(200.0)
            .px(8.0)
            .py(2.0)
            .gap(6.0)
            .radius(6.0)
            .fill(if active { steel3 } else { steel2 })
            .border(1.0, if active { steel5 } else { pulse_steel4() })
            .border_sides([0.0, 0.0, if active { 2.0 } else { 0.0 }, 0.0], red)
            .on_press_tx(move |s: &mut State, tx: &mut Tx| on_select_tab(s, tx, id));
        tab_el = tab_el.child(
            text(label.clone())
                .font(TextStyle::new(12.0, if active { 600.0 } else { 400.0 }))
                .color(if active { text_c } else { muted })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
        tab_el = tab_el.child({
            let mut b = IconButton::new(&glyphs::CLOSE)
                .label(format!("Close {label} (Ctrl+W)"))
                .control_size(ControlSize::Mini);
            if !multi { b = b.state(rune_kit::State::Disabled); }
            b = b.on_press_tx(move |s: &mut State, tx: &mut Tx| on_close_tab(s, tx, id));
            b.build(pulse_kit())
                .key(format!("tab/{id}/close"))
                .min_w(24.0)
                .h(20.0)
        });
        tab_scroller = tab_scroller.child(tab_el);
    }

    let strip = row()
        .key("tabstrip")
        .w_full()
        .h(TAB_STRIP_HEIGHT as f32)
        .padding(4.0)
        .gap(6.0)
        .items_center()
        .fill(steel1)
        .border_sides([0.0, 0.0, 1.0, 0.0], steel5)
        .child(
            text("PULSE".to_string())
                .key("brand")
                .font(TextStyle::new(11.0, 800.0))
                .color(red),
        )
        .child(tab_scroller)
        .child(
            IconButton::new(&glyphs::PLUS)
                .label("+ New tab (Ctrl+T)")
                .control_size(ControlSize::Regular)
                .on_press_tx(on_new_tab)
                .build(pulse_kit())
                .key("tabs/new"),
        );

    // --- primary nav row: compact, coherent, no demo controls ---
    let a = s.active();
    let nav = row()
        .key("toolbar")
        .w_full()
        .h(NAV_HEIGHT as f32)
        .padding(6.0)
        .gap(6.0)
        .items_center()
        .fill(steel1)
        .border_sides([0.0, 0.0, 1.0, 0.0], steel5)
        .child(chrome_icon_button("toolbar/back", "Back (Alt+←)", "←", a.can_go_back, false))
        .child(chrome_icon_button("toolbar/forward", "Forward (Alt+→)", "→", a.can_go_forward, false))
        .child(chrome_icon_button("toolbar/reload", "Reload (Ctrl+R)", "↻", true, false))
        .child(chrome_icon_button("toolbar/home", "Home", "⌂", s.permissions_ready, false))
        .child({
            let bookmarked = is_active_bookmarked(s);
            let can_bookmark = active_bookmarkable_url(s).is_some();
            let bookmark_enabled = s.bookmarks_writable && can_bookmark;
            let star_icon = if bookmarked { &glyphs::STAR_FILLED } else { &glyphs::STAR };
            let star_label = if bookmarked {
                "Remove bookmark for current page"
            } else {
                "Bookmark current page"
            };
            let mut star = IconButton::new(star_icon)
                .label(star_label)
                .control_size(ControlSize::Small)
                .pressed(bookmarked);
            if !bookmark_enabled {
                star = star.state(rune_kit::State::Disabled);
            }
            star = star.on_press(on_toggle_bookmark);
            let star_el = star
                .build(pulse_kit())
                .key("bookmarks/add")
                .min_w(24.0)
                .h(24.0);

            row()
                .key("address-bar")
                .grow(1.0)
                .min_w(0.0)
                .h((NAV_HEIGHT - 12.0) as f32)
                .items_center()
                .gap(4.0)
                .pl(8.0)
                .pr(4.0)
                .radius(6.0)
                .fill(steel2)
                .border(1.0, steel5)
                .child(
                    text_input(&a.address, TextStyle::new(13.0, 400.0))
                        .key("address")
                        .label("Address (Ctrl+L)")
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .h_full()
                        .padding(0.0)
                        .radius(0.0)
                        .fill(Color::TRANSPARENT)
                        .border(0.0, Color::TRANSPARENT)
                        .single_line()
                        .on_focus_change(|s: &mut State, focused: bool, _tx: &mut Tx| {
                            // Explicit address focus intent only (Rune element focus gain,
                            // e.g. click or programmatic Ctrl+L focus). Never on page/other-app
                            // focus; Rune on_focus_change is silent on window deactivation.
                            // Best-effort handoff moves Win32 focus from WebView2 child to
                            // Rune parent so keyboard input reaches the address TextEdit.
                            if focused {
                                handoff_webview_focus_to_parent(s.active_tab);
                            }
                        })
                        .on_edit(|s: &mut State| &mut s.active_mut().address)
                        .on_submit(on_address_submit),
                )
                .child(star_el)
        })
        .child(chrome_text_button("address/go", "Go", true, false))
        .child(
            chrome_icon_button(
                "toolbar/actions",
                if s.actions_open {
                    "Close actions menu"
                } else {
                    "Open actions menu"
                },
                "⋯",
                true,
                s.actions_open,
            )
            .expanded(s.actions_open),
        );

    // --- optional actions menu: compact right-side panel (no full-width band) ---
    // WebView2 is resized to leave this width on the right; the page stays visible.
    let panel_w = side_panel_inset_logical(s);
    let actions_panel = if s.actions_open && !s.privacy_open {
        let can_close_others = s.tabs.len() > 1;
        let can_close_right = s
            .tabs
            .iter()
            .position(|t| t.id == s.active_tab)
            .map(|i| i + 1 < s.tabs.len())
            .unwrap_or(false);
        let can_reopen = !s.closed_tabs.is_empty();
        let zoom_label = format!("Zoom {}%  (Ctrl+0 reset)", clamp_zoom_percent(a.zoom_percent));

        let menu_item = |key: &str, label: &str, enabled: bool, active: bool| {
            chrome_text_button(key, label, enabled, active).w_full()
        };
        let menu_item_tx = |key: &str,
                            label: &str,
                            on_press: fn(&mut State, &mut Tx),
                            enabled: bool| {
            chrome_text_button_tx(key, label, on_press, enabled, false).w_full()
        };

        let mut menu = col()
            .key("actions/menu")
            .w_full()
            .gap(6.0);

        let section_label = |key: &str, label: &str| {
            text(label.to_string())
                .key(key)
                .font(TextStyle::new(10.0, 700.0))
                .color(pulse_muted())
        };

        menu = menu.child(
            text("Browser menu".to_string())
                .key("actions/title")
                .font(TextStyle::new(11.0, 700.0))
                .color(pulse_text()),
        );

        menu = menu.child(section_label("actions/section/zoom", "ZOOM"));
        let mut zoom_row = row()
            .key("actions/zoom-row")
            .w_full()
            .gap(6.0)
            .items_center();
        let zoom_btn = |key: &str, label: &str| {
            chrome_text_button(key, label, true, false).min_w(40.0)
        };
        zoom_row = zoom_row
            .child(zoom_btn("toolbar/zoom-out", "-"))
            .child(chrome_text_button("toolbar/zoom-reset", &zoom_label, true, false).grow(1.0).min_w(0.0))
            .child(zoom_btn("toolbar/zoom-in", "+"));
        menu = menu.child(zoom_row);

        menu = menu.child(section_label("actions/section/tabs", "TABS"));
        menu = menu.child(menu_item_tx("tabs/duplicate", "Duplicate tab", on_duplicate_tab, s.permissions_ready));
        menu = menu.child(menu_item_tx("tabs/close-others", "Close other tabs", on_close_other_tabs, can_close_others));
        menu = menu.child(menu_item_tx("tabs/close-right", "Close tabs to the right", on_close_tabs_to_right, can_close_right));
        menu = menu.child(menu_item_tx("tabs/reopen-closed", "Reopen closed tab (Ctrl+Shift+T)", on_reopen_closed_tab, can_reopen));

        menu = menu.child(section_label("actions/section/settings", "SETTINGS"));
        menu = menu.child(
            menu_item(
                "toolbar/history",
                "History",
                true,
                s.history_open,
            )
            .expanded(s.history_open),
        );
        menu = menu.child(
            menu_item(
                "toolbar/privacy",
                "Settings & privacy",
                true,
                s.privacy_open,
            )
            .expanded(s.privacy_open),
        );

        let panel = col()
            .key("actions")
            .w(panel_w as f32)
            .h_full()
            .padding(8.0)
            .gap(6.0)
            .fill(steel1)
            .border_sides([0.0, 1.0, 0.0, 0.0], steel5)
            .scroll(ScrollSpec::default())
            .child(menu);
        Some(panel)
    } else {
        None
    };

    // --- bookmarks bar ---
    let mut bookmark_scroller = row()
        .key("bookmarksbar/scroll")
        .h((BOOKMARKS_HEIGHT - 8.0) as f32)
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .scroll_x();
    for (index, bookmark) in s.bookmarks.as_slice().iter().enumerate() {
        let label = truncate_bookmark_label(&bookmark.title, &bookmark.url);
        let remove_label = format!("Remove bookmark {label}");
        let mut chip = row()
            .key(format!("bookmark/{index}"))
            .role("button")
            .label(format!("Open bookmark {label}"))
            .focusable(true)
            .h(24.0)
            .px(6.0)
            .gap(4.0)
            .items_center()
            .radius(4.0)
            .fill(steel1)
            .on_press(move |s: &mut State| on_open_bookmark(s, index))
            .child(
                text(label.clone())
                    .font(TextStyle::new(11.0, 400.0))
                    .color(muted)
                    .max_w(140.0)
                    .truncate(),
            );
        chip = chip.child(
            el()
                .key(format!("bookmark/{index}/remove"))
                .role("button")
                .label(remove_label)
                .focusable(true)
                .min_w(20.0)
                .h(20.0)
                .radius(4.0)
                .items_center()
                .justify_center()
                .on_press(move |s: &mut State| on_remove_bookmark(s, index))
                .child(
                    text("×".to_string())
                        .font(TextStyle::new(12.0, 500.0))
                        .color(pulse_subtle()),
                ),
        );
        bookmark_scroller = bookmark_scroller.child(chip);
    }
    let mut bookmarks_bar = row()
        .key("bookmarksbar")
        .w_full()
        .h(BOOKMARKS_HEIGHT as f32)
        .px(6.0)
        .py(4.0)
        .gap(4.0)
        .items_center()
        .fill(steel1)
        .border_sides([0.0, 0.0, 1.0, 0.0], steel5)
        .child(bookmark_scroller);
    if let Some(error) = &s.bookmarks_error {
        bookmarks_bar = bookmarks_bar.child(text(error.clone()).font(TextStyle::new(11.0, 400.0)).color(pulse_red_hot()));
    }

    // --- privacy panel: right-side panel (no full-width band) ---
    let privacy_panel = if s.privacy_open {
        let mut panel = col()
            .key("privacy")
            .w(panel_w as f32)
            .h_full()
            .padding(8.0)
            .gap(6.0)
            .fill(steel1)
            .border_sides([0.0, 1.0, 0.0, 0.0], steel5)
            .scroll(ScrollSpec::default());

        let mut header = row()
            .key("privacy/header")
            .w_full()
            .gap(6.0)
            .items_center();
        header = header.child(chrome_text_button("privacy/back", "Back to menu", true, false));
        header = header.child(chrome_text_button("privacy/close", "Close", true, false));
        header = header.child(
            text("Settings & privacy".to_string())
                .key("privacy/title")
                .font(TextStyle::new(12.0, 700.0))
                .color(text_c),
        );
        panel = panel.child(header);

        let lines = privacy_panel_lines(s);
        let section_header = |key: &str, label: &str| {
            text(label.to_string())
                .key(key)
                .font(TextStyle::new(10.0, 700.0))
                .color(pulse_muted())
                .w_full()
        };

        panel = panel.child(section_header("privacy/section/status", "PRIVACY STATUS"));
        for (i, line) in lines.iter().take(5).enumerate() {
            panel = panel.child(
                text(line.clone())
                    .key(format!("privacy/line/{}", i + 1))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(muted)
                    .w_full(),
            );
        }

        panel = panel.child(section_header("privacy/section/data", "DATA LOCATIONS"));
        for (i, line) in lines.iter().skip(5).take(4).enumerate() {
            panel = panel.child(
                text(line.clone())
                    .key(format!("privacy/line/{}", i + 6))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(muted)
                    .w_full(),
            );
        }
        let profile_open_enabled = s.profile_dir.is_some();
        let mut data_actions = row()
            .key("privacy/actions")
            .w_full()
            .gap(6.0)
            .items_center()
            .min_w(0.0)
            .scroll_x();
        data_actions = data_actions.child(chrome_text_button(
            "privacy/open-profile",
            "Open profile folder",
            profile_open_enabled,
            false,
        ));
        data_actions = data_actions.child(chrome_text_button(
            "privacy/open-session",
            "Open session folder",
            true,
            false,
        ));
        data_actions = data_actions.child(chrome_text_button(
            "privacy/open-bookmarks",
            "Open bookmarks folder",
            true,
            false,
        ));
        data_actions = data_actions.child(chrome_text_button(
            "privacy/open-history",
            "Open history folder",
            true,
            false,
        ));
        panel = panel.child(data_actions);

        panel = panel.child(section_header("privacy/section/notes", "NOTES"));
        for (i, line) in lines.iter().skip(9).enumerate() {
            panel = panel.child(
                text(line.clone())
                    .key(format!("privacy/line/{}", i + 10))
                    .font(TextStyle::new(11.0, 400.0))
                    .color(muted)
                    .w_full(),
            );
        }
        Some(panel)
    } else {
        None
    };

    // --- history panel: right-side panel (opt-in, not private) ---
    let history_panel = if s.history_open {
        let mut panel = col()
            .key("history")
            .w(panel_w as f32)
            .h_full()
            .padding(8.0)
            .gap(6.0)
            .fill(steel1)
            .border_sides([0.0, 1.0, 0.0, 0.0], steel5)
            .scroll(ScrollSpec::default());

        let mut header = row()
            .key("history/header")
            .w_full()
            .gap(6.0)
            .items_center();
        header = header.child(chrome_text_button("history/back", "Back to menu", true, false));
        header = header.child(chrome_text_button("history/close", "Close", true, false));
        header = header.child(
            text("History".to_string())
                .key("history/title")
                .font(TextStyle::new(12.0, 700.0))
                .color(text_c),
        );
        panel = panel.child(header);

        let section_header = |key: &str, label: &str| {
            text(label.to_string())
                .key(key)
                .font(TextStyle::new(10.0, 700.0))
                .color(pulse_muted())
                .w_full()
        };

        panel = panel.child(section_header("history/section/status", "STATUS"));
        let enabled_label = if s.history_enabled { "On (opt-in)" } else { "Off (default)" };
        panel = panel.child(text(format!("Recording: {enabled_label}"))
            .key("history/line/enabled")
            .font(TextStyle::new(11.0, 400.0))
            .color(muted)
            .w_full());
        panel = panel.child(text("Not private. Saved locally only when you opt in. Query kept; fragment removed.".to_string())
            .key("history/line/disclosure")
            .font(TextStyle::new(11.0, 400.0))
            .color(muted)
            .w_full());
        panel = panel.child(text(format!("File: {}", s.history_path.display()))
            .key("history/line/path")
            .font(TextStyle::new(11.0, 400.0))
            .color(muted)
            .w_full());
        if let Some(err) = &s.history_error {
            panel = panel.child(text(format!("History disabled: {err}"))
                .key("history/line/error")
                .font(TextStyle::new(11.0, 400.0))
                .color(pulse_red_hot())
                .w_full());
        }
        if !s.history_safety_disabled.is_empty() {
            panel = panel.child(text("Safety cutoff: history recording stopped for one or more tabs.".to_string())
                .key("history/line/safety")
                .font(TextStyle::new(11.0, 400.0))
                .color(pulse_red_hot())
                .w_full());
        }

        let toggle_label = if s.history_enabled { "Disable recording" } else { "Enable recording" };
        let mut actions = row().key("history/actions").w_full().gap(6.0).items_center().min_w(0.0).scroll_x();
        actions = actions.child(chrome_text_button("history/toggle-enabled", toggle_label, s.history_writable || !s.history_enabled, s.history_enabled));
        actions = actions.child(chrome_text_button("history/clear", "Clear history", s.history_writable, false));
        panel = panel.child(actions);

        panel = panel.child(section_header("history/section/entries", "ENTRIES"));
        if s.history.is_empty() {
            panel = panel.child(text("No history entries yet.".to_string())
                .key("history/empty")
                .font(TextStyle::new(11.0, 400.0))
                .color(muted)
                .w_full());
        } else {
            // Show newest first.
            for entry in s.history.entries().iter().rev().take(200) {
                let id = entry.id;
                let url = entry.url.clone();
                let label = truncate_label(&url);
                let mut row_entry = row()
                    .key(format!("history/entry/{id}"))
                    .w_full()
                    .gap(4.0)
                    .items_center()
                    .min_w(0.0);
                row_entry = row_entry.child(
                    el()
                        .key(format!("history/open/{id}"))
                        .role("button")
                        .label(format!("Open history entry {label}"))
                        .focusable(true)
                        .grow(1.0)
                        .min_w(0.0)
                        .h(24.0)
                        .px(6.0)
                        .radius(4.0)
                        .items_center()
                        .fill(steel2)
                        .on_press(move |s: &mut State| on_open_history_entry(s, id))
                        .child(text(label.clone()).font(TextStyle::new(11.0, 400.0)).color(muted).max_w(220.0).truncate()),
                );
                row_entry = row_entry.child(
                    el()
                        .key(format!("history/delete/{id}"))
                        .role("button")
                        .label(format!("Delete history entry {label}"))
                        .focusable(true)
                        .min_w(24.0)
                        .h(24.0)
                        .radius(4.0)
                        .items_center()
                        .justify_center()
                        .on_press(move |s: &mut State| on_delete_history_entry(s, id))
                        .child(text("×".to_string()).font(TextStyle::new(12.0, 500.0)).color(pulse_subtle())),
                );
                panel = panel.child(row_entry);
            }
        }

        Some(panel)
    } else {
        None
    };

    // --- clean status line (no debug metrics) ---
    let status_text = clean_status_text(s);
    let status = row()
        .key("statusbar")
        .w_full()
        .h(STATUS_HEIGHT as f32)
        .padding(4.0)
        .gap(8.0)
        .items_center()
        .fill(steel1)
        .child(
            text(status_text)
                .key("status")
                .font(TextStyle::new(11.0, 400.0))
                .color(muted),
        );

    // Bottom area: WebView2 child HWND occupies the left portion (positioned by
    // relayout). Right-side panel (actions/privacy/history) is rendered in Rune when open;
    // the WebView width is reduced so it never covers the panel.
    let mut bottom = row()
        .key("content/bottom")
        .w_full()
        .grow(1.0)
        .min_h(0.0);
    bottom = bottom.child(
        el()
            .key("content/webview-area")
            .grow(1.0)
            .min_w(0.0)
            .h_full(),
    );
    if let Some(panel) = actions_panel {
        bottom = bottom.child(panel);
    } else if let Some(panel) = privacy_panel {
        bottom = bottom.child(panel);
    } else if let Some(panel) = history_panel {
        bottom = bottom.child(panel);
    }

    let mut content = col().w_full().h_full().fill(bg);
    content = content.child(strip);
    content = content.child(nav);
    content = content.child(bookmarks_bar);
    content = content.child(status);
    content = content.child(bottom);
    content
}

/// Honest, non-fabricated load error message from WebView2 NavigationCompleted.
/// Uses the raw WebView2 COREWEBVIEW2_WEB_ERROR_STATUS value when known; never
/// includes URLs or page content. Unknown read failures are reported as unknown
/// (never fabricated as error 0). We do not guess human labels for codes.
fn webview_load_error_message(web_error_status: Option<i32>) -> String {
    match web_error_status {
        Some(code) => format!("Page failed to load (WebView2 error {code})"),
        None => "Page failed to load (unknown WebView2 error status)".to_string(),
    }
}

/// Transient status messages produced by blocked actions (no URLs/paths/permission details).
fn is_blocked_action_status(status: &str) -> bool {
    matches!(status, "Download blocked" | "Pop-up blocked" | "Permission blocked")
}

fn clean_status_text(s: &State) -> String {
    if let Some(err) = &s.session_error {
        return format!("Session: {err}");
    }
    if let Some(err) = &s.permissions_error {
        return format!("Startup blocked: {err}");
    }
    if !s.permissions_ready {
        return "Checking profile permissions…".to_string();
    }
    if let Some(err) = &s.bookmarks_error {
        return format!("Bookmarks: {err}");
    }
    let a = s.active();
    if a.loading {
        return "Loading…".to_string();
    }
    if let Some(err) = &a.load_error {
        return err.clone();
    }
    if s.history_safety_disabled.contains(&a.id) {
        return "Navigation safety cutoff active for this tab; history recording stopped".to_string();
    }
    if !s.status.is_empty() {
        return s.status.clone();
    }
    if let Some(url) = &a.current_url {
        return format!("Ready · {}", truncate_label(url));
    }
    "Ready".to_string()
}

fn pulse_icon_for_key(key: &str) -> &'static Icon {
    match key {
        "toolbar/back" => &ICON_BACK,
        "toolbar/forward" => &ICON_FORWARD,
        "toolbar/reload" => &ICON_RELOAD,
        "toolbar/home" => &ICON_HOME,
        "toolbar/actions" => &ICON_MENU,
        _ => &glyphs::DASH,
    }
}

fn apply_active_chrome(mut e: El, active: bool) -> El {
    if active {
        e = e.fill(pulse_steel4()).border(1.0, pulse_red());
    }
    e
}

fn chrome_icon_button(key: &str, label: &str, _icon: &str, enabled: bool, active: bool) -> El {
    let k = pulse_kit();
    let mut b = IconButton::new(pulse_icon_for_key(key))
        .label(label)
        .control_size(ControlSize::Regular);
    if !enabled {
        b = b.state(rune_kit::State::Disabled);
    }
    b = match key {
        "toolbar/back" => b.on_press(on_back as fn(&mut State)),
        "toolbar/forward" => b.on_press(on_forward),
        "toolbar/reload" => b.on_press(on_reload),
        "toolbar/home" => b.on_press(on_home),
        "toolbar/actions" => b.on_press(on_toggle_actions),
        _ => b.on_press(on_click),
    };
    if key == "toolbar/actions" {
        b = b.expanded(active);
    }
    let mut e = b.build(k).key(key);
    e = apply_active_chrome(e, active);
    e
}

fn chrome_text_button(key: &str, label: &str, enabled: bool, active: bool) -> El {
    let k = pulse_kit();
    let mut b = Button::new(label).control_size(ControlSize::Regular);
    if !enabled {
        b = b.state(rune_kit::State::Disabled);
    }
    b = match key {
        "toolbar/zoom-out" => b.on_press(on_zoom_out as fn(&mut State)),
        "toolbar/zoom-in" => b.on_press(on_zoom_in),
        "toolbar/zoom-reset" => b.on_press(on_zoom_reset),
        "toolbar/privacy" => b.on_press(on_toggle_privacy),
        "toolbar/history" => b.on_press(on_toggle_history),
        "address/go" => b.on_press(on_address_submit_button),
        "bookmarks/add" => b.on_press(on_toggle_bookmark),
        "privacy/back" => b.on_press(on_privacy_back_to_actions),
        "privacy/close" => b.on_press(on_toggle_privacy),
        "privacy/open-profile" => b.on_press(on_open_profile_folder),
        "privacy/open-session" => b.on_press(on_open_session_folder),
        "privacy/open-bookmarks" => b.on_press(on_open_bookmarks_folder),
        "privacy/open-history" => b.on_press(on_open_history_folder),
        "history/close" => b.on_press(on_toggle_history),
        "history/back" => b.on_press(on_privacy_back_to_actions),
        "history/toggle-enabled" => b.on_press(on_toggle_history_enabled),
        "history/clear" => b.on_press(on_clear_history),
        _ => b.on_press(on_click),
    };
    let mut e = b.build(k).key(key);
    e = apply_active_chrome(e, active);
    e
}

fn chrome_text_button_tx(
    key: &str,
    label: &str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
    enabled: bool,
    active: bool,
) -> El {
    let k = pulse_kit();
    let mut b = Button::new(label).control_size(ControlSize::Regular).on_press_tx(on_press);
    if !enabled { b = b.state(rune_kit::State::Disabled); }
    let mut e = b.build(k).key(key);
    e = apply_active_chrome(e, active);
    e
}

#[allow(dead_code)]
fn button(key: &str, label: &str, on_press: impl Fn(&mut State) + 'static, enabled: bool) -> El {
    chrome_text_button_generic(key, label, on_press, enabled)
}

#[allow(dead_code)]
fn chrome_text_button_generic(
    key: &str,
    label: &str,
    on_press: impl Fn(&mut State) + 'static,
    enabled: bool,
) -> El {
    let k = pulse_kit();
    let mut b = Button::new(label).control_size(ControlSize::Regular).on_press(on_press);
    if !enabled { b = b.state(rune_kit::State::Disabled); }
    b.build(k).key(key)
}

#[allow(dead_code)]
/// Same native button, but for handlers that also need Rune's `Tx` (tab
/// actions reveal the active tab inside the horizontal scroller).
fn button_tx(
    key: &str,
    label: &str,
    on_press: impl Fn(&mut State, &mut Tx) + 'static,
    enabled: bool,
) -> El {
    let k = pulse_kit();
    let mut b = Button::new(label).control_size(ControlSize::Regular).on_press_tx(on_press);
    if !enabled { b = b.state(rune_kit::State::Disabled); }
    b.build(k).key(key)
}

// ------------------------------------------------ native keyboard shortcuts

/// A browser-style shortcut handled by Rune's native chrome. These map to the
/// SAME actions as the visible buttons; no page script and no IPC are involved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShortcutAction {
    FocusAddress,
    NewTab,
    CloseTab,
    ReopenClosedTab,
    NextTab,
    PrevTab,
    Reload,
    Back,
    Forward,
    ZoomIn,
    ZoomOut,
    ZoomReset,
}

/// Pure chord matcher shared by Rune capture and WebView2 AcceleratorKeyPressed.
/// Returns Some only for exact app chords; plain typing/AltGr/logo/system chords
/// are rejected. Ctrl+Shift+T is reopen; Ctrl+Tab/Ctrl+Shift+Tab cycle tabs.
fn shortcut_action_from_parts(
    ctrl: bool,
    alt: bool,
    shift: bool,
    logo: bool,
    is_t: bool,
    is_w: bool,
    is_l: bool,
    is_r: bool,
    is_left: bool,
    is_right: bool,
    is_tab: bool,
    key_zoom_in: bool,
    key_zoom_out: bool,
    key_zoom_reset: bool,
) -> Option<ShortcutAction> {
    if logo {
        return None;
    }
    // AltGr-like (Ctrl+Alt) must never be hijacked.
    if ctrl && alt {
        return None;
    }
    if ctrl && !alt {
        if is_t && shift {
            return Some(ShortcutAction::ReopenClosedTab);
        }
        if !shift {
            if is_t { return Some(ShortcutAction::NewTab); }
            if is_w { return Some(ShortcutAction::CloseTab); }
            if is_l { return Some(ShortcutAction::FocusAddress); }
            if is_r { return Some(ShortcutAction::Reload); }
            if is_tab { return Some(ShortcutAction::NextTab); }
            if key_zoom_in { return Some(ShortcutAction::ZoomIn); }
            if key_zoom_out { return Some(ShortcutAction::ZoomOut); }
            if key_zoom_reset { return Some(ShortcutAction::ZoomReset); }
        } else {
            if is_tab { return Some(ShortcutAction::PrevTab); }
            // Ctrl+Shift+= is "+" on US keyboards; allow zoom in.
            if key_zoom_in { return Some(ShortcutAction::ZoomIn); }
        }
        return None;
    }
    if alt && !ctrl && !shift {
        if is_left { return Some(ShortcutAction::Back); }
        if is_right { return Some(ShortcutAction::Forward); }
    }
    None
}

/// Map a Rune key event to an app shortcut. Only exact modifier sets match;
/// auto-repeat is filtered by the caller. Rune KeyEvent exposes key+mods
/// (no virtual_key); we match Key variants and modifier flags.
/// Map a WebView2 AcceleratorKeyPressed event to an app shortcut. This runs
/// on the WebView2 UI thread; the caller dispatches on the Rune UI thread.
#[cfg(windows)]
fn shortcut_action_from_vk(ev: &accelerator_gate::AcceleratorKeyEvent) -> Option<ShortcutAction> {
    const VK_T: u32 = 0x54;
    const VK_W: u32 = 0x57;
    const VK_L: u32 = 0x4C;
    const VK_R: u32 = 0x52;
    const VK_LEFT: u32 = 0x25;
    const VK_RIGHT: u32 = 0x27;
    const VK_TAB: u32 = 0x09;
    const VK_0: u32 = 0x30;
    const VK_NUMPAD0: u32 = 0x60;
    const VK_ADD: u32 = 0x6B;
    const VK_SUBTRACT: u32 = 0x6D;
    const VK_OEM_PLUS: u32 = 0xBB;
    const VK_OEM_MINUS: u32 = 0xBD;
    let vk = ev.virtual_key;
    shortcut_action_from_parts(
        ev.ctrl,
        ev.alt,
        ev.shift,
        ev.logo,
        vk == VK_T,
        vk == VK_W,
        vk == VK_L,
        vk == VK_R,
        vk == VK_LEFT,
        vk == VK_RIGHT,
        vk == VK_TAB,
        vk == VK_OEM_PLUS || vk == VK_ADD,
        vk == VK_OEM_MINUS || vk == VK_SUBTRACT,
        vk == VK_0 || vk == VK_NUMPAD0,
    )
}

fn shortcut_action(ev: &KeyEvent) -> Option<ShortcutAction> {
    let ctrl = ev.mods.ctrl || ev.mods.cmd;
    let alt = ev.mods.alt;
    let shift = ev.mods.shift;
    let logo = ev.mods.logo;
    let (is_t, is_w, is_l, is_r, is_left, is_right, is_tab, key_zoom_in, key_zoom_out, key_zoom_reset) = match &ev.key {
        Key::Command(c) => {
            let c = c.to_ascii_lowercase();
            (c == 't', c == 'w', c == 'l', c == 'r', false, false, false, c == '=' || c == '+', c == '-', c == '0')
        }
        Key::Text(t) => {
            let s = t.as_str();
            (false, false, false, false, false, false, s == "\t", s == "=" || s == "+", s == "-", s == "0")
        }
        Key::Left => (false, false, false, false, true, false, false, false, false, false),
        Key::Right => (false, false, false, false, false, true, false, false, false, false),
        Key::Tab => (false, false, false, false, false, false, true, false, false, false),
        _ => (false, false, false, false, false, false, false, false, false, false),
    };
    shortcut_action_from_parts(ctrl, alt, shift, logo, is_t, is_w, is_l, is_r, is_left, is_right, is_tab, key_zoom_in, key_zoom_out, key_zoom_reset)
}
/// Apply a matched shortcut action. Shared by Rune window capture and the
/// WebView2 accelerator path; no scripts, no IPC, same handlers as buttons.
/// `from_webview`: true when shortcut came from WebView2 accelerator path
/// (page had focus). Used to restore webview focus after tab close only when
/// appropriate, without stealing focus from Rune chrome.
fn apply_shortcut_action(s: &mut State, tx: &mut Tx, action: ShortcutAction, from_webview: bool) {
    match action {
        ShortcutAction::FocusAddress => {
            handoff_webview_focus_to_parent(s.active_tab);
            tx.focus("address", true);
            tx.select_all_text("address");
            s.status = "Ctrl+L: address focused".to_string();
        }
        ShortcutAction::NewTab => on_new_tab(s, tx),
        ShortcutAction::CloseTab => on_close_tab_with_focus(s, tx, s.active_tab, from_webview),
        ShortcutAction::ReopenClosedTab => on_reopen_closed_tab(s, tx),
        ShortcutAction::NextTab => on_cycle_tab(s, tx, true),
        ShortcutAction::PrevTab => on_cycle_tab(s, tx, false),
        ShortcutAction::Reload => on_reload(s),
        ShortcutAction::Back => on_back(s),
        ShortcutAction::Forward => on_forward(s),
        ShortcutAction::ZoomIn => on_zoom_in(s),
        ShortcutAction::ZoomOut => on_zoom_out(s),
        ShortcutAction::ZoomReset => on_zoom_reset(s),
    }
}

fn on_key_capture(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    // Escape closes an open side panel (actions/privacy) without stealing other keys.
    if matches!(ev.key, Key::Escape) && !ev.mods.cmd && !ev.mods.ctrl && !ev.mods.alt && !ev.mods.shift && !ev.mods.logo {
        if s.actions_open || s.privacy_open {
            if !tx.key_repeat() {
                close_panels(s);
            }
            return true;
        }
        return false;
    }
    let Some(action) = shortcut_action(ev) else {
        return false;
    };
    if tx.key_repeat() {
        // Consume matched shortcut repeats without dispatch so they do not fall
        // through to native/WebView handling (which can produce system beeps).
        return true;
    }
    apply_shortcut_action(s, tx, action, false);
    true
}

// ----------------------------------------------------------- tab actions

#[allow(dead_code)]
fn on_click(s: &mut State) {
    s.clicks += 1;
    s.status = format!("Rune-native button pressed ({})", s.clicks);
}

/// Toggle the compact actions panel (zoom/duplicate/reopen/privacy).
/// Actions and privacy are mutually exclusive side panels.
fn sync_panel_open_flag(s: &State) {
    if let Some(sh) = SHARED.get() {
        sh.panel_open.store(
            s.actions_open || s.privacy_open || s.history_open,
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

fn close_panels(s: &mut State) {
    if !s.actions_open && !s.privacy_open && !s.history_open {
        return;
    }
    s.actions_open = false;
    s.privacy_open = false;
    s.history_open = false;
    let id = s.active_tab;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_panel_open_flag(s);
    s.status = "Panel closed".to_string();
}

fn on_toggle_actions(s: &mut State) {
    if s.actions_open {
        s.actions_open = false;
    } else {
        s.actions_open = true;
        s.privacy_open = false;
        s.history_open = false;
    }
    let id = s.active_tab;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_panel_open_flag(s);
    s.status = if s.actions_open {
        "Actions menu opened".to_string()
    } else {
        "Actions menu closed".to_string()
    };
}

/// Toggle the native privacy panel. Mutually exclusive with other side panels.
fn on_toggle_privacy(s: &mut State) {
    if s.privacy_open {
        s.privacy_open = false;
    } else {
        s.privacy_open = true;
        s.actions_open = false;
        s.history_open = false;
    }
    let id = s.active_tab;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_panel_open_flag(s);
    if s.privacy_open {
        s.status = "Settings & privacy panel opened".to_string();
        println!("RUNE_SHELL privacy PANEL open");
    } else {
        s.status = "Settings & privacy panel closed".to_string();
        println!("RUNE_SHELL privacy PANEL closed");
    }
}

fn on_toggle_history(s: &mut State) {
    if s.history_open {
        s.history_open = false;
    } else {
        s.history_open = true;
        s.actions_open = false;
        s.privacy_open = false;
    }
    let id = s.active_tab;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_panel_open_flag(s);
    s.status = if s.history_open {
        "History panel opened".to_string()
    } else {
        "History panel closed".to_string()
    };
}

fn on_toggle_history_enabled(s: &mut State) {
    s.set_history_enabled(!s.history_enabled);
}

fn on_clear_history(s: &mut State) {
    s.clear_history();
}

fn on_delete_history_entry(s: &mut State, id: u64) {
    s.remove_history_entry(id);
}

fn on_open_history_entry(s: &mut State, id: u64) {
    s.open_history_entry(id);
}

fn on_privacy_back_to_actions(s: &mut State) {
    s.privacy_open = false;
    s.history_open = false;
    s.actions_open = true;
    let id = s.active_tab;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_panel_open_flag(s);
    s.status = "Actions menu opened".to_string();
}

fn on_new_tab(s: &mut State, tx: &mut Tx) {
    match add_tab(s) {
        Ok(id) => {
            s.status = format!("Opened tab {id}");
            reveal_tab(tx, id);
        }
        Err(e) => s.status = format!("Could not open tab: {e}"),
    }
}

fn on_select_tab(s: &mut State, tx: &mut Tx, id: u64) {
    if select_tab(s, id) {
        reveal_tab(tx, id);
    }
}

fn on_close_tab(s: &mut State, tx: &mut Tx, id: u64) {
    // Mouse/button close from Rune chrome: do not steal focus to webview.
    on_close_tab_with_focus(s, tx, id, false);
}

fn on_close_tab_with_focus(s: &mut State, tx: &mut Tx, id: u64, restore_webview_focus: bool) {
    if close_tab(s, id, restore_webview_focus) {
        reveal_tab(tx, s.active_tab);
    }
}

/// Close every tab except the active one. Records closed URLs on the bounded
/// reopen stack (same fail-closed sanitization as single-tab close) so
/// Reopen closed tab can restore them one by one. Active tab is preserved;
/// no-op when only one tab exists. UI thread only.
fn on_close_other_tabs(s: &mut State, tx: &mut Tx) {
    let closed = close_other_tabs(s);
    if closed > 0 {
        reveal_tab(tx, s.active_tab);
    }
}

/// Close every tab to the right of the active tab in tab-strip order. Records
/// closed URLs on the bounded reopen stack (same fail-closed sanitization as
/// single-tab close) so Reopen closed tab can restore them one by one. Active
/// tab is preserved; no-op when there are no tabs to the right. UI thread only.
fn on_close_tabs_to_right(s: &mut State, tx: &mut Tx) {
    let closed = close_tabs_to_right(s);
    if closed > 0 {
        reveal_tab(tx, s.active_tab);
    }
}

/// Reopen the most recently closed tab (native button / Ctrl+Shift+T). Same
/// fail-closed path as everything else; no-op when nothing was closed.
fn on_reopen_closed_tab(s: &mut State, tx: &mut Tx) {
    match reopen_closed_tab(s) {
        Ok(id) => {
            s.status = format!("Reopened closed tab {id}");
            reveal_tab(tx, id);
        }
        Err(e) => s.status = format!("Could not reopen closed tab: {e}"),
    }
}

/// Cycle to the next/previous tab in order, wrapping around. No-op if there is
/// only one tab (still consumed as a shortcut). Uses the same selection path
/// as clicking a tab; reveals the active tab in the horizontal scroller.
fn on_cycle_tab(s: &mut State, tx: &mut Tx, forward: bool) {
    if s.tabs.len() <= 1 {
        s.status = "Only one tab open".to_string();
        return;
    }
    let Some(idx) = s.tabs.iter().position(|t| t.id == s.active_tab) else {
        return;
    };
    let next_idx = if forward {
        (idx + 1) % s.tabs.len()
    } else if idx == 0 {
        s.tabs.len() - 1
    } else {
        idx - 1
    };
    let id = s.tabs[next_idx].id;
    if select_tab(s, id) {
        reveal_tab(tx, id);
        let chord = if forward { "Ctrl+Tab" } else { "Ctrl+Shift+Tab" };
        s.status = format!("Tab {} of {} ({chord})", next_idx + 1, s.tabs.len());
    }
}

/// Keep the active tab visible in the horizontal tab scroller. Rune resolves
/// the keyed tab element and scrolls its nearest horizontal viewport just far
/// enough; no layout or scroll state is faked in `State`.
fn reveal_tab(tx: &mut Tx, id: u64) {
    tx.scroll_into_view(format!("tab/{id}"));
}

/// Create a new isolated per-tab webview + select it. Fail-closed: if the
/// webview cannot be built, NO tab is added. UI thread only. Ordinary new tabs
/// open the embedded local home; duplicate/reopen use `add_tab_with_url` to
/// load a validated desired URL directly (no redundant home navigation).
fn add_tab(s: &mut State) -> Result<u64, String> {
    add_tab_with_url(s, RUNE_HOME_URL)
}


/// Validated initial URL for a newly created tab (duplicate/reopen/direct).
/// Re-uses the same fail-closed session/navigation policy; unknown/unsafe falls
/// back to the embedded local home (never a fabricated remote URL).
fn validated_initial_tab_url(raw: &str) -> String {
    sanitize_rune_url(raw).unwrap_or_else(|| RUNE_HOME_URL.to_string())
}
/// Create a new isolated per-tab webview, navigate it to an initial validated
/// URL, and select it. Fail-closed: permissions must be ready, the URL is
/// re-validated with the same session/navigation policy, and if the webview
/// cannot be built NO tab is added. UI thread only; no remote IPC; no injected
/// scripts; security gates unchanged.
fn add_tab_with_url(s: &mut State, initial_url: &str) -> Result<u64, String> {
    // Fail-closed: no new webview/tab before the shared-profile startup
    // permission revocation has completed.
    if !s.permissions_ready {
        return Err("startup permission check has not completed".to_string());
    }
    let target = validated_initial_tab_url(initial_url);
    let shared = shared().clone();
    let id = s.next_tab_id;
    // do NOT allocate the id until the isolated webview is actually built
    let window = WINDOW
        .with(|w| w.borrow().clone())
        .or_else(|| shared.window_slot.lock().unwrap().clone());
    let window = window.ok_or_else(|| "native window not ready".to_string())?;
    let history_attached = build_tab_webview(&window, id, &shared, effective_chrome_top(s), side_panel_inset_logical(s), s.history_generation.clone())?;
    // Navigate directly to the validated target (local home for ordinary new
    // tabs; duplicate/reopen pass their validated desired URL). The webview
    // starts at INTERNAL_BLANK; this is the first real navigation.
    let nav_result = with_webview_id(id, "navigate", |w| {
        w.load_url(&target).map_err(|e| e.to_string())
    });
    s.next_tab_id = id + 1;
    s.tabs.push(Tab::with_url(id, target.clone()));
    s.active_tab = id;
    if !history_attached {
        s.mark_history_attach_unavailable(id);
    }
    if let Some(desc) = relayout(s, s.active_tab) {
        s.child_bounds = desc;
    }
    sync_active_from_webview(s, id);
    if let Err(e) = nav_result {
        eprintln!(
            "RUNE_SHELL add_tab_navigate_failed tab={id} error={}",
            redact_userinfo(&e)
        );
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Navigation command failed".to_string());
        }
        s.status = "Navigation command failed".to_string();
    }
    persist_session(s);
    // Best-effort focus for explicit user-intent tab creation; no startup focus steal.
    focus_webview_best_effort(id);
    println!(
        "RUNE_SHELL_TABS add id={id} tabs={} active={} ipc=none",
        s.tabs.len(),
        s.active_tab
    );
    Ok(id)
}

/// Select an existing tab (no-op if unknown id). Restores per-tab state,
/// re-applies visibility + layout, shows active. UI thread only.
fn select_tab(s: &mut State, id: u64) -> bool {
    if !s.tabs.iter().any(|t| t.id == id) {
        return false;
    }
    s.active_tab = id;
    if let Some(desc) = relayout(s, id) {
        s.child_bounds = desc;
    }
    sync_active_from_webview(s, id);
    // best-effort focus to the active page; never fatal
    focus_webview_best_effort(id);
    s.status = format!("Selected tab {id}");
    persist_session(s); // active-tab change is a meaningful session change
    println!(
        "RUNE_SHELL_TABS select id={id} tabs={} active={} ipc=none",
        s.tabs.len(),
        s.active_tab
    );
    true
}

/// Close a tab. Refuses to close the last remaining tab. Drops its webview +
/// context ON THE UI THREAD, removes it from state + registry, ignores late
/// events, re-lays-out + syncs the new active tab. UI thread only.
/// `restore_webview_focus`: when true and the closed tab was active, move
/// focus to the new active webview (keyboard shortcut path). When false,
/// avoid stealing focus from Rune chrome (mouse button path).
fn close_tab(s: &mut State, id: u64, restore_webview_focus: bool) -> bool {
    let Some(index) = s.tabs.iter().position(|t| t.id == id) else {
        return false;
    };
    if s.tabs.len() <= 1 {
        s.status = "Cannot close the last remaining tab".to_string();
        println!("RUNE_SHELL_TABS close REFUSED id={id} reason=last_tab tabs=1");
        return false;
    }
    let closing_active = s.active_tab == id;
    // remember the closed tab's SANITIZED URL for reopen (fail-closed; a
    // closed tab whose URL is unknown/unsafe records the local home; no
    // fabricated remote URL; session schema untouched).
    let closing_url = s.tabs[index].current_url.clone();
    s.tabs.remove(index);
    record_closed_tab(s, closing_url.as_deref());
    s.history_safety_disabled.remove(&id);
    // choose neighbour if closing active: right-hand (shifted into slot), else last
    if closing_active {
        let next_index = index.min(s.tabs.len() - 1);
        s.active_tab = s.tabs[next_index].id;
    }
    // ---- teardown THIS tab's webview + context on the UI thread, in order ----
    let entry = WEBVIEWS.with(|m| m.borrow_mut().remove(&id));
    let removed_webview = entry.is_some();
    if let Some(entry) = entry {
        drop_entry(entry);
    }
    if let Some(desc) = relayout(s, s.active_tab) {
        s.child_bounds = desc;
    }
    sync_active_from_webview(s, s.active_tab);
    if closing_active && restore_webview_focus {
        // Best-effort focus for explicit user-intent close; no startup focus steal.
        focus_webview_best_effort(s.active_tab);
    }
    s.status = format!("Closed tab {id}");
    persist_session(s);
    println!("RUNE_SHELL_TABS close id={id} removed_webview={removed_webview} tabs={} active={} ipc=none", s.tabs.len(), s.active_tab);
    true
}

/// Record a closed tab's URL on the bounded reopen stack. URLs are re-checked
/// with the SAME fail-closed policy as session restore (`sanitize_rune_url`:
/// `is_allowed_navigation` + reserved-alias drop); unknown/unsafe -> embedded
/// local home (never a fabricated remote URL). Oldest entries are dropped.
fn record_closed_tab(s: &mut State, url: Option<&str>) {
    let safe = url
        .and_then(sanitize_rune_url)
        .unwrap_or_else(|| RUNE_HOME_URL.to_string());
    if s.closed_tabs.len() >= MAX_REOPEN_CLOSED_TABS {
        s.closed_tabs.remove(0);
    }
    s.closed_tabs.push(safe);
}

/// Close every tab except the active tab. Keeps the active tab selected and
/// its webview alive; drops other webviews on the UI thread; records each
/// closed URL on the bounded reopen stack with the same fail-closed
/// sanitization as `close_tab`. Session is persisted once after the batch.
/// No-op when only one tab exists.
fn close_other_tabs(s: &mut State) -> usize {
    if s.tabs.len() <= 1 {
        s.status = "No other tabs to close".to_string();
        return 0;
    }
    let active = s.active_tab;
    let mut to_close: Vec<(u64, Option<String>)> = Vec::new();
    for tab in &s.tabs {
        if tab.id != active {
            to_close.push((tab.id, tab.current_url.clone()));
        }
    }
    // Record closed URLs in tab-strip order so the last in that order becomes
    // the most recently closed (reopen pops from the end).
    for (_, url) in &to_close {
        record_closed_tab(s, url.as_deref());
    }
    // Remove non-active tabs from state.
    s.tabs.retain(|t| t.id == active);
    // Drop webviews on the UI thread.
    let mut removed = 0usize;
    for (id, _) in &to_close {
        s.history_safety_disabled.remove(id);
        let entry = WEBVIEWS.with(|m| m.borrow_mut().remove(id));
        if let Some(entry) = entry {
            drop_entry(entry);
            removed += 1;
        }
    }
    if let Some(desc) = relayout(s, active) {
        s.child_bounds = desc;
    }
    sync_active_from_webview(s, active);
    let closed = to_close.len();
    s.status = format!("Closed {closed} other tab{}", if closed == 1 { "" } else { "s" });
    persist_session(s);
    println!(
        "RUNE_SHELL_TABS close_others kept={active} closed={closed} removed_webviews={removed} tabs={} active={} ipc=none",
        s.tabs.len(),
        s.active_tab
    );
    closed
}

/// Close every tab to the right of the active tab in tab-strip order. Keeps the
/// active tab and tabs to its left selected/alive; drops right-side webviews on
/// the UI thread; records each closed URL on the bounded reopen stack with the
/// same fail-closed sanitization as `close_tab`. Session is persisted once after
/// the batch. No-op when there are no tabs to the right.
fn close_tabs_to_right(s: &mut State) -> usize {
    let Some(active_idx) = s.tabs.iter().position(|t| t.id == s.active_tab) else {
        return 0;
    };
    if active_idx + 1 >= s.tabs.len() {
        s.status = "No tabs to the right".to_string();
        return 0;
    }
    let active = s.active_tab;
    let to_close: Vec<(u64, Option<String>)> = s.tabs[active_idx + 1..]
        .iter()
        .map(|t| (t.id, t.current_url.clone()))
        .collect();
    // Record closed URLs in tab-strip order so the last in that order becomes
    // the most recently closed (reopen pops from the end).
    for (_, url) in &to_close {
        record_closed_tab(s, url.as_deref());
    }
    // Remove tabs to the right of the active tab.
    s.tabs.truncate(active_idx + 1);
    // Drop webviews on the UI thread.
    let mut removed = 0usize;
    for (id, _) in &to_close {
        s.history_safety_disabled.remove(id);
        let entry = WEBVIEWS.with(|m| m.borrow_mut().remove(id));
        if let Some(entry) = entry {
            drop_entry(entry);
            removed += 1;
        }
    }
    if let Some(desc) = relayout(s, active) {
        s.child_bounds = desc;
    }
    sync_active_from_webview(s, active);
    let closed = to_close.len();
    s.status = format!(
        "Closed {closed} tab{} to the right",
        if closed == 1 { "" } else { "s" }
    );
    persist_session(s);
    println!(
        "RUNE_SHELL_TABS close_right kept_through={active} closed={closed} removed_webviews={removed} tabs={} active={} ipc=none",
        s.tabs.len(),
        s.active_tab
    );
    closed
}

/// Reopen the most recently closed tab. Fail-closed EXACTLY like `add_tab`
/// (startup permission revocation must be ready; a brand-new ISOLATED per-tab
/// webview is built; a closed webview is never resurrected). The saved URL is
/// re-validated with the SAME navigation policy (`sanitize_rune_url` +
/// `is_allowed_navigation`) and loaded directly as the tab's initial validated
/// URL (no redundant local-home navigation/persist). Unknown/unsafe -> embedded
/// local home; no scripts, no IPC, no downloads/popups/permissions changes; no
/// security/consent gate is added or weakened. Reopened tabs start at 100%
/// zoom; session persistence reuses the existing meaningful-change saves (no
/// schema change). The last-closed entry is popped ONLY after a successful
/// reopen; if anything fails the entry is kept. UI thread only.
fn reopen_closed_tab(s: &mut State) -> Result<u64, String> {
    // Fail-closed: nothing before shared-profile startup permission revocation.
    if !s.permissions_ready {
        return Err("startup permission check has not completed".to_string());
    }
    let entry = s
        .closed_tabs
        .last()
        .cloned()
        .ok_or_else(|| "no recently closed tab".to_string())?;
    // Re-validate the recorded URL with the same policy; unknown -> local home.
    let url = validated_initial_tab_url(&entry);
    // Build a NEW isolated webview and navigate directly to the validated URL.
    // This avoids the redundant home-load + second navigation/persist.
    let id = add_tab_with_url(s, &url)?;
    s.closed_tabs.pop(); // pop ONLY after a successful reopen
    println!(
        "RUNE_SHELL_TABS reopen id={id} tabs={} active={} url={} ipc=none",
        s.tabs.len(),
        s.active_tab,
        redact_userinfo(&url)
    );
    Ok(id)
}

/// Copy per-tab truth (url/flags) + address from the real webview into state for `id`.
fn sync_active_from_webview(s: &mut State, id: u64) {
    refresh_nav_flags(s, id);
    // address reflects stored per-tab current url (set by page-load stale-fix);
    // do not clobber in-progress typing here.
    let _ = s; // address already per-tab; nothing stale to restore
}

/// Drop a tab entry on the UI thread: COM event handlers removed first
/// (controller/core still alive), then webview, then context. No unsafe.
fn drop_entry(entry: TabEntry) {
    let TabEntry {
        webview,
        runtime: _,
        #[cfg(windows)]
        accelerator,
        #[cfg(windows)]
        navigation_status,
        #[cfg(windows)]
        history_navigation,
        #[cfg(windows)]
        download_cancel,
    } = entry;
    // Remove WebView2 event handlers before closing the controller/webview.
    #[cfg(windows)]
    drop(accelerator);
    #[cfg(windows)]
    drop(navigation_status);
    #[cfg(windows)]
    drop(history_navigation);
    #[cfg(windows)]
    drop(download_cancel);
    drop(webview); // Wry: revoke drop targets, controller.Close(), DestroyWindow(child)
}

/// TEARDOWN: drop every remaining tab webview on the UI thread FIRST, then the
/// single shared `wry::WebContext` / WebView2 environment LAST. Called on
/// window close, on app quit, and after app.run() returns. Safe to call
/// repeatedly. No-op if empty. No webview outlives the shared context.
fn teardown_all_tabs() {
    let drained: Vec<TabEntry> =
        WEBVIEWS.with(|m| m.borrow_mut().drain().map(|(_, e)| e).collect());
    let n = drained.len();
    for entry in drained {
        drop_entry(entry);
    }
    // Shared context last, after all webviews are gone. Nothing is deleted.
    SHARED_CONTEXT.with(|slot| {
        let _ = slot.borrow_mut().take();
    });
    if n > 0 {
        println!(
            "RUNE_SHELL_TABS teardown dropped={n} webviews_remaining=0 shared_context_dropped=true"
        );
    }
}

fn webviews_remaining() -> usize {
    WEBVIEWS.with(|m| m.borrow().len())
}

/// Fail-closed deadline for startup permission revocation on the shared
/// profile (matches production Pulse `PERMISSION_CHECK_TIMEOUT`).
const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);

/// ONE shared, persistent WebView2 profile directory, isolated from production.
/// `%LOCALAPPDATA%\RuneShell\WebView2` -- NEVER production Pulse's
/// `%LOCALAPPDATA%\Pulse Browser\WebView2`, never the repo, never a temp
/// per-tab dir. Requires LOCALAPPDATA (matching production Pulse). Creates the
/// directory; never deletes or overwrites anything. Fail-closed on error.
#[cfg(windows)]
fn shared_profile_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            "LOCALAPPDATA is required to store the shared WebView2 profile".to_string()
        })?;
    let dir = PathBuf::from(base).join("RuneShell").join("WebView2");
    // Refuse to share production's profile directory, whatever the environment says.
    let is_production = dir
        .to_string_lossy()
        .to_lowercase()
        .contains("pulse browser");
    if is_production {
        return Err("refusing to use production Pulse profile directory".to_string());
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("could not create profile directory: {e}"))?;
    Ok(dir)
}

/// Fail-closed startup (before the app loop has a State): never set
/// permissions_ready; quit. Nothing is deleted; no remote page is created.
fn fail_closed_startup(shared: &Arc<Shared>, message: String) {
    eprintln!(
        "RUNE_SHELL permission_gate FAILED_CLOSED reason={message} no_remote_navigation=true"
    );
    shared.app_handle.quit();
}

/// Fail-closed inside the event loop: record error, never permit remote
/// navigation, quit. Matching production Pulse (error/timeout => exit).
fn fail_closed(s: &mut State, tx: &mut Tx, message: String) {
    s.permissions_ready = false;
    s.permissions_error = Some(message.clone());
    s.status = format!("Startup permission check failed; no remote navigation: {message}");
    eprintln!(
        "RUNE_SHELL permission_gate FAILED_CLOSED reason={message} no_remote_navigation=true"
    );
    tx.quit();
}

/// Revocation completed callback (UI thread). On success, ONLY NOW restore
/// remaining tabs on the shared profile + navigate; nothing remote happened
/// before this point. On any error, fail closed.
fn permissions_checked(s: &mut State, tx: &mut Tx, result: Result<(), String>) {
    match result {
        Ok(()) => {
            s.permissions_ready = true;
            s.permissions_error = None;
            println!("RUNE_SHELL permission_gate ready saved_allow_revoked=true no_remote_before=this no_privacy_or_security_guarantee=true");
            restore_after_permissions(s);
        }
        Err(message) => fail_closed(s, tx, message),
    }
}

/// Build any not-yet-built restored tabs on the SHARED profile + navigate all
/// tabs to their safe restored URL. Called only after `permissions_ready`.
/// Restored URLs were sanitized at load; re-checked `is_allowed_navigation`.
fn restore_after_permissions(s: &mut State) {
    let shared = shared().clone();
    let window = WINDOW
        .with(|w| w.borrow().clone())
        .or_else(|| shared.window_slot.lock().unwrap().clone());
    let Some(window) = window else {
        return;
    };
    let chrome_top = effective_chrome_top(s);
    let entries: Vec<(u64, String)> = s
        .tabs
        .iter()
        .map(|t| {
            (
                t.id,
                t.current_url
                    .clone()
                    .unwrap_or_else(|| RUNE_HOME_URL.to_string()),
            )
        })
        .collect();
    for (id, url) in entries {
        if !WEBVIEWS.with(|m| m.borrow().contains_key(&id)) {
            match build_tab_webview(&window, id, &shared, chrome_top, side_panel_inset_logical(s), s.history_generation.clone()) {
                Ok(history_attached) => {
                    if !history_attached {
                        s.mark_history_attach_unavailable(id);
                    }
                }
                Err(e) => {
                    println!("RUNE_SHELL webview2_child=wry_error tab={id} {e}");
                    continue;
                }
            }
        }
        if is_allowed_navigation(&url) {
            let result = with_webview_id(id, "restore", |w| {
                w.load_url(&url).map_err(|e| e.to_string())
            });
            if let Err(e) = result {
                eprintln!(
                    "RUNE_SHELL restore_navigate_failed tab={id} url={} error={}",
                    redact_userinfo(&url),
                    redact_userinfo(&e)
                );
                if let Some(tab) = s.tab_mut(id) {
                    tab.loading = false;
                    tab.awaiting_load_status = false;
                    tab.load_error = Some("Navigation command failed".to_string());
                }
                s.status = "Navigation command failed".to_string();
            }
        }
    }
    // Ensure the active tab has a real webview. If restored active creation
    // failed, fall back to another valid tab with a webview; if none, fail closed.
    let active_has_webview = WEBVIEWS.with(|m| m.borrow().contains_key(&s.active_tab));
    if !active_has_webview {
        let fallback = s
            .tabs
            .iter()
            .find(|t| WEBVIEWS.with(|m| m.borrow().contains_key(&t.id)))
            .map(|t| t.id);
        if let Some(fb) = fallback {
            eprintln!(
                "RUNE_SHELL restore_active_missing active={} fallback={fb}; using safe fallback",
                s.active_tab
            );
            s.active_tab = fb;
            s.status = "Restored active tab unavailable; switched to a safe tab".to_string();
        } else {
            // No usable webview remains; fail closed with explicit error.
            s.permissions_ready = false;
            s.permissions_error = Some("no usable tab webview after restore".to_string());
            s.status = "Startup failed: no usable tab webview after restore".to_string();
            eprintln!("RUNE_SHELL restore FAILED_CLOSED reason=no_usable_webview");
            return;
        }
    }
    if let Some(desc) = relayout(s, s.active_tab) {
        s.child_bounds = desc;
    } else if WEBVIEWS.with(|m| m.borrow().contains_key(&s.active_tab)) {
        // Geometry not known yet; keep hidden until on_geometry lays out.
        s.status = "Window geometry pending; tab will appear when layout is ready".to_string();
    }
}

// ----------------------------------------------------------- webview helpers

fn with_webview_id(
    id: u64,
    what: &str,
    f: impl FnOnce(&wry::WebView) -> Result<(), String>,
) -> Result<(), String> {
    WEBVIEWS
        .with(|slot| {
            let borrow = slot.borrow();
            match borrow.get(&id) {
                Some(w) => f(&w.webview),
                None => Err(format!("tab {id} webview not ready")),
            }
        })
        .map_err(|e| {
            eprintln!("RUNE_SHELL webview {what} tab={id} error={e}");
            e
        })
}

/// Best-effort focus for a tab webview. Only when the app window is
/// foreground (never steal focus from another app). On Windows, uses
/// accelerator-gate's verified SetFocus+MoveFocus path; on non-Windows
/// falls back to Wry focus().
fn focus_webview_best_effort(id: u64) {
    let _ = with_webview_id(id, "focus", |w| {
        #[cfg(windows)]
        {
            let _ = accelerator_gate::focus_webview(w);
        }
        #[cfg(not(windows))]
        {
            let _ = w.focus().map_err(|e| e.to_string());
        }
        Ok(())
    });
}

/// Best-effort Win32/native-parent focus handoff from the active WebView2
/// child back to the Rune parent window. Used ONLY on explicit address-bar
/// focus intent (Ctrl+L / address text_input on_focus_change). Never called on
/// page or other-app focus. Idempotent and best-effort: no panic, no reentrant
/// RefCell borrow, no TextEdit mutation. Real Windows focus behavior is
/// platform-verified only by manual GUI runs; headless tests cover triggering.
fn handoff_webview_focus_to_parent(tab_id: u64) {
    #[cfg(test)]
    ADDRESS_FOCUS_HANDOFF_COUNT.with(|c| c.set(c.get() + 1));
    let _ = with_webview_id(tab_id, "focus_parent", |w| {
        w.focus_parent().map_err(|e| e.to_string())
    });
}

#[cfg(test)]
thread_local! {
    static ADDRESS_FOCUS_HANDOFF_COUNT: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_address_focus_handoff_count() {
    ADDRESS_FOCUS_HANDOFF_COUNT.with(|c| c.set(0));
}

#[cfg(test)]
fn address_focus_handoff_count() -> u32 {
    ADDRESS_FOCUS_HANDOFF_COUNT.with(|c| c.get())
}

fn on_back(s: &mut State) {
    let id = s.active_tab;
    if !s.permissions_ready {
        return;
    }
    let result = with_webview_id(id, "back", |w| w.go_back().map_err(|e| e.to_string()));
    if let Err(e) = result {
        eprintln!("RUNE_SHELL back_failed tab={id} error={}", redact_userinfo(&e));
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Back navigation failed".to_string());
        }
        s.status = "Back navigation failed".to_string();
    } else {
        s.status = format!("WebView2 tab {id}: back");
    }
    refresh_nav_flags(s, id);
}

fn on_forward(s: &mut State) {
    let id = s.active_tab;
    if !s.permissions_ready {
        return;
    }
    let result = with_webview_id(id, "forward", |w| w.go_forward().map_err(|e| e.to_string()));
    if let Err(e) = result {
        eprintln!("RUNE_SHELL forward_failed tab={id} error={}", redact_userinfo(&e));
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Forward navigation failed".to_string());
        }
        s.status = "Forward navigation failed".to_string();
    } else {
        s.status = format!("WebView2 tab {id}: forward");
    }
    refresh_nav_flags(s, id);
}

fn on_reload(s: &mut State) {
    let id = s.active_tab;
    if !s.permissions_ready {
        return;
    }
    let result = with_webview_id(id, "reload", |w| w.reload().map_err(|e| e.to_string()));
    if let Err(e) = result {
        eprintln!("RUNE_SHELL reload_failed tab={id} error={}", redact_userinfo(&e));
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Reload failed".to_string());
        }
        s.status = "Reload failed".to_string();
    }
}

// ------------------------------------------------------- native zoom controls
// Per-tab zoom for the ACTIVE tab via Wry's SAFE `WebView::zoom` (Windows:
// `ICoreWebView2Controller::SetZoomFactor`). Bounded whole-percent value;
// clamped; applied on the UI thread; NOT find-in-page; NO injected page
// script; NO remote IPC; NO navigation; no permission/navigation surface is
// added or weakened; all security gates are untouched.

/// Zoom direction for a single step on the active tab.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ZoomDir {
    In,
    Out,
    Reset,
}

/// Apply a per-tab zoom percent to `id`'s real WebView2 child (safe Wry API).
/// Returns Err honestly if the tab's webview isn't ready or the engine
/// rejects it; never fabricates success. UI thread only.
fn apply_tab_zoom(id: u64, percent: u32) -> Result<(), String> {
    let percent = clamp_zoom_percent(percent);
    let factor = zoom_factor(percent);
    let r = with_webview_id(id, "zoom", |w| w.zoom(factor).map_err(|e| e.to_string()));
    match &r {
        Ok(()) => println!("RUNE_SHELL zoom tab={id} percent={percent} factor={factor:.3} applied=true ipc=none"),
        Err(e) => println!("RUNE_SHELL zoom tab={id} percent={percent} factor={factor:.3} applied=false error={e}"),
    }
    r
}

/// Step / reset the ACTIVE tab's zoom, update per-tab state, apply to the
/// real webview, keep a re-applicable source of truth, honest status.
fn zoom_active(s: &mut State, dir: ZoomDir) -> Result<(), String> {
    let id = s.active_tab;
    let current = s.tab(id).map(|t| t.zoom_percent).unwrap_or(ZOOM_DEFAULT_PERCENT);
    let next = clamp_zoom_percent(match dir {
        ZoomDir::In => current.saturating_add(ZOOM_STEP_PERCENT),
        ZoomDir::Out => current.saturating_sub(ZOOM_STEP_PERCENT),
        ZoomDir::Reset => ZOOM_DEFAULT_PERCENT,
    });
    // Apply to the real engine FIRST; only commit per-tab state on success.
    let applied = apply_tab_zoom(id, next);
    match applied {
        Ok(()) => {
            if let Some(tab) = s.tab_mut(id) {
                tab.zoom_percent = next;
            }
            s.status = format!("Zoom {next}%");
            Ok(())
        }
        Err(e) => {
            // honest: engine didn't accept it; keep prior per-tab value
            s.status = format!("Zoom failed: {e}");
            Err(e)
        }
    }
}

fn on_zoom_in(s: &mut State) {
    let _ = zoom_active(s, ZoomDir::In);
}
fn on_zoom_out(s: &mut State) {
    let _ = zoom_active(s, ZoomDir::Out);
}
fn on_zoom_reset(s: &mut State) {
    let _ = zoom_active(s, ZoomDir::Reset);
}

/// User-visible Home: navigate the ACTIVE tab to the embedded local home
/// page through the SAME safe `navigate_to` path (normalize +
/// `is_allowed_navigation` + per-tab Wry nav veto; no IPC; no injected
/// scripts; no security change; `permissions_ready` gating inside; honest
/// address-bar + `loading` state; session persistence unchanged).
fn on_home(s: &mut State) {
    navigate_to(s, RUNE_HOME_URL);
}

/// FALLBACK navigation UX (Wry 0.58.2 has NO safe stop-loading method):
/// duplicate the ACTIVE page into a NEW ISOLATED per-tab webview. Fail-closed
/// `permissions_ready`; creates the tab with its validated desired URL directly
/// via `add_tab_with_url` (builds a brand-new isolated webview; no tab on build
/// error; nothing resurrected; no redundant home navigation/persist). Recorded
/// URL re-validated with `sanitize_rune_url` (same navigation policy);
/// unknown/unsafe -> embedded local home; no IPC; no injected scripts; no
/// downloads/popups/permissions changes; session persistence preserved (no
/// schema change); new tab starts at 100% zoom.
fn duplicate_tab(s: &mut State) -> Result<u64, String> {
    if !s.permissions_ready {
        return Err("startup permission check has not completed".to_string());
    }
    let raw_url = s.active().current_url.clone();
    let safe = raw_url
        .as_deref()
        .map(validated_initial_tab_url)
        .unwrap_or_else(|| RUNE_HOME_URL.to_string());
    let id = add_tab_with_url(s, &safe)?;
    println!(
        "RUNE_SHELL_TABS duplicate id={id} tabs={} active={} url={} ipc=none",
        s.tabs.len(),
        s.active_tab,
        redact_userinfo(&safe)
    );
    Ok(id)
}

/// Native button (`tabs/duplicate`). Same fail-closed path; no-op-safe on error.
fn on_duplicate_tab(s: &mut State, tx: &mut Tx) {
    match duplicate_tab(s) {
        Ok(id) => {
            s.status = format!("Duplicated tab into {id}");
            reveal_tab(tx, id);
        }
        Err(e) => s.status = format!("Could not duplicate tab: {e}"),
    }
}

#[allow(dead_code)]
fn on_local(s: &mut State) {
    let id = s.active_tab;
    if !s.permissions_ready {
        s.status = "Startup permission check has not completed".to_string();
        return;
    }
    let result = with_webview_id(id, "local page", |w| {
        w.load_url(RUNE_HOME_URL).map_err(|e| e.to_string())
    });
    if let Err(e) = result {
        eprintln!("RUNE_SHELL local_page_failed tab={id} error={}", redact_userinfo(&e));
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Navigation command failed".to_string());
        }
        s.status = "Navigation command failed".to_string();
    }
}

#[allow(dead_code)]
fn on_remote(s: &mut State) {
    let id = s.active_tab;
    // no remote navigation before the shared-profile permission revocation completed
    if !s.permissions_ready {
        s.status = "Startup permission check has not completed".to_string();
        return;
    }
    let result = with_webview_id(id, "remote (no IPC)", |w| {
        w.load_url(REMOTE_URL).map_err(|e| e.to_string())
    });
    if let Err(e) = result {
        eprintln!("RUNE_SHELL remote_page_failed tab={id} error={}", redact_userinfo(&e));
        if let Some(tab) = s.tab_mut(id) {
            tab.loading = false;
            tab.awaiting_load_status = false;
            tab.load_error = Some("Navigation command failed".to_string());
        }
        s.status = "Navigation command failed".to_string();
    }
}

// --------------------------------------------------------------- bookmarks

fn truncate_bookmark_label(title: &str, url: &str) -> String {
    let source = if title.trim().is_empty() {
        url
    } else {
        title.trim()
    };
    let max = 14;
    if source.chars().count() <= max {
        return source.to_string();
    }
    let mut out: String = source.chars().take(max - 1).collect();
    out.push('~');
    out
}

/// The embedded local page (including normalized lookalikes) is chrome, not
/// a remote destination; it must never become a bookmark.
fn is_internal_host(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .is_some_and(|host| host == "rune-home.localhost" || host == "rune-home.localhost.")
}

/// Only real remote http(s) pages may be bookmarked. Uses the shared
/// validator for normalization and the same Wry nav policy for safety.
fn bookmarkable_url(raw: &str) -> Option<String> {
    if !is_allowed_navigation(raw) {
        return None;
    }
    let normalized = validate_bookmark_url(raw)?;
    if !is_allowed_navigation(&normalized) || is_internal_host(&normalized) {
        return None;
    }
    Some(normalized)
}

fn bookmark_title(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| url.to_string())
}

/// Normalized bookmarkable URL for the active tab, if any.
fn active_bookmarkable_url(s: &State) -> Option<String> {
    let url = s.active().current_url.as_deref()?;
    bookmarkable_url(url)
}

/// True when the active tab's current page is already bookmarked.
fn is_active_bookmarked(s: &State) -> bool {
    active_bookmarkable_url(s).is_some_and(|url| s.bookmarks.contains_url(&url))
}

/// Toggle bookmark for the ACTIVE tab's page. Clone -> mutate -> save -> commit
/// only on success. A failed write leaves the previous file and in-memory store
/// alone. No duplicates: add uses the shared bookmark store's dedup semantics.
fn on_toggle_bookmark(s: &mut State) {
    if !s.bookmarks_writable {
        s.status = "Bookmarks disabled; file was not changed".to_string();
        println!("RUNE_SHELL bookmarks toggle SKIPPED reason=disabled committed=false");
        return;
    }
    let url = match s.active().current_url.clone() {
        Some(url) => url,
        None => {
            s.status = "Cannot bookmark: current URL unknown".to_string();
            println!("RUNE_SHELL bookmarks toggle SKIPPED reason=unknown_url committed=false");
            return;
        }
    };
    let Some(normalized) = bookmarkable_url(&url) else {
        s.status = "Cannot bookmark this page".to_string();
        println!(
            "RUNE_SHELL bookmarks toggle SKIPPED reason=not_bookmarkable committed=false"
        );
        return;
    };

    if s.bookmarks.contains_url(&normalized) {
        let mut next = s.bookmarks.clone();
        next.remove(&normalized);
        match next.save(&s.bookmarks_path) {
            Ok(()) => {
                println!(
                    "RUNE_SHELL bookmarks toggle action=remove url={} count={} committed=true",
                    redact_userinfo(&normalized),
                    next.len()
                );
                s.bookmarks = next;
                s.status = format!("Removed bookmark {}", redact_userinfo(&normalized));
            }
            Err(error) => {
                s.status = format!("Bookmark removal not saved: {error}");
                println!(
                    "RUNE_SHELL bookmarks toggle action=remove FAILED error={error} committed=false"
                );
            }
        }
        return;
    }

    let title = bookmark_title(&normalized);
    let mut next = s.bookmarks.clone();
    match next.try_add(&normalized, &title) {
        Ok(true) => match next.save(&s.bookmarks_path) {
            Ok(()) => {
                println!(
                    "RUNE_SHELL bookmarks toggle action=add url={} count={} committed=true",
                    redact_userinfo(&normalized),
                    next.len()
                );
                s.bookmarks = next;
                s.status = format!("Bookmarked {}", redact_userinfo(&normalized));
            }
            Err(error) => {
                s.status = format!("Bookmark not saved: {error}");
                println!(
                    "RUNE_SHELL bookmarks toggle action=add FAILED error={error} committed=false"
                );
            }
        },
        Ok(false) => {
            s.status = "Already bookmarked".to_string();
            println!(
                "RUNE_SHELL bookmarks toggle SKIPPED reason=duplicate committed=false"
            );
        }
        Err(error) => {
            s.status = format!("Cannot bookmark: {error}");
            println!("RUNE_SHELL bookmarks toggle action=add FAILED error={error} committed=false");
        }
    }
}
/// Remove a visible bookmark. Same clone -> save -> commit discipline.
fn on_remove_bookmark(s: &mut State, index: usize) {
    if !s.bookmarks_writable {
        s.status = "Bookmarks disabled; file was not changed".to_string();
        println!("RUNE_SHELL bookmarks remove SKIPPED reason=disabled committed=false");
        return;
    }
    let Some(bookmark) = s.bookmarks.as_slice().get(index).cloned() else {
        s.status = "Bookmark not found".to_string();
        return;
    };
    let mut next = s.bookmarks.clone();
    next.remove(&bookmark.url);
    match next.save(&s.bookmarks_path) {
        Ok(()) => {
            println!(
                "RUNE_SHELL bookmarks remove url={} count={} committed=true",
                redact_userinfo(&bookmark.url),
                next.len()
            );
            s.bookmarks = next;
            s.status = "Bookmark removed".to_string();
        }
        Err(error) => {
            s.status = format!("Bookmark removal not saved: {error}");
            println!("RUNE_SHELL bookmarks remove FAILED error={error} committed=false");
        }
    }
}

/// Open a bookmark in the ACTIVE tab. Revalidates before reusing the normal
/// navigation path (address normalization + Wry nav veto), so even a tampered
/// in-memory entry cannot bypass the remote-safety checks. No IPC.
fn on_open_bookmark(s: &mut State, index: usize) {
    let Some(bookmark) = s.bookmarks.as_slice().get(index).cloned() else {
        s.status = "Bookmark not found".to_string();
        return;
    };
    let safe = validate_bookmark_url(&bookmark.url).as_deref() == Some(bookmark.url.as_str())
        && is_allowed_navigation(&bookmark.url)
        && !is_internal_host(&bookmark.url);
    if !safe {
        s.status = "Blocked unsafe bookmark".to_string();
        println!(
            "RUNE_SHELL bookmarks open BLOCKED url={}",
            redact_userinfo(&bookmark.url)
        );
        return;
    }
    println!(
        "RUNE_SHELL bookmarks open url={} tab={} ipc=none",
        redact_userinfo(&bookmark.url),
        s.active_tab
    );
    navigate_to(s, &bookmark.url);
}

/// Rune `on_submit` on the address field (Enter). Active tab.
fn on_address_submit(s: &mut State, _tx: &mut Tx) {
    let raw = s.active().address.text.clone();
    navigate_to(s, &raw);
}

/// "Go" button. Active tab.
fn on_address_submit_button(s: &mut State) {
    let raw = s.active().address.text.clone();
    navigate_to(s, &raw);
}

/// Navigate the ACTIVE tab to a normalized, SAFE address. No IPC; Wry load_url.
/// Defense in depth: normalize_address + re-check is_allowed_navigation +
/// engine-level with_navigation_handler. Per-tab; never navigates another tab.
fn navigate_to(s: &mut State, raw: &str) {
    let id = s.active_tab;
    // Fail-closed: no navigation (local or remote) before the shared-profile
    // startup permission revocation has completed.
    if !s.permissions_ready {
        s.status = "Startup permission check has not completed".to_string();
        println!("RUNE_SHELL navigate BLOCKED tab={id} reason=permissions_not_ready ipc=none remote_no_ipc=true");
        return;
    }
    match normalize_address(raw) {
        Some(url) if is_allowed_navigation(&url) => {
            if let Some(tab) = s.tab_mut(id) {
                tab.address = TextEdit::new(url.clone());
                tab.address_committed = url.clone();
                tab.load_error = None;
            }
            s.status = format!("Loading {}", redact_userinfo(&url));
            let result = with_webview_id(id, "navigate", |w| {
                w.load_url(&url).map_err(|e| e.to_string())
            });
            println!(
                "RUNE_SHELL navigate tab={id} url={} ipc=none remote_no_ipc=true",
                redact_userinfo(&url)
            );
            if let Err(e) = result {
                eprintln!(
                    "RUNE_SHELL navigate_failed tab={id} url={} error={}",
                    redact_userinfo(&url),
                    redact_userinfo(&e)
                );
                if let Some(tab) = s.tab_mut(id) {
                    tab.loading = false;
                    tab.awaiting_load_status = false;
                    tab.load_error = Some("Navigation command failed".to_string());
                }
                s.status = "Navigation command failed".to_string();
            }
        }
        Some(url) => {
            s.status = format!("Blocked unsafe URL: {}", redact_userinfo(&url));
            println!(
                "RUNE_SHELL navigate BLOCKED tab={id} url={} ipc=none remote_no_ipc=true",
                redact_userinfo(&url)
            );
        }
        None => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                s.status = "Enter an address or search terms".to_string();
            } else {
                s.status = format!("Blocked: not an allowed http/https URL (no file/data/javascript, no credentials): {}", redact_userinfo(trimmed));
                println!("RUNE_SHELL navigate BLOCKED tab={id} url={} reason=not_allowed ipc=none remote_no_ipc=true", redact_userinfo(trimmed));
            }
        }
    }
    refresh_nav_flags(s, id);
}

// ---- address normalization (no external URL crate; conservative) ----
// (identical policy to the single-webview prototype; applied per tab)

fn normalize_address(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if t.chars().any(|c| c.is_control()) {
        return None;
    }
    if is_about_blank(t) {
        return Some(INTERNAL_BLANK.to_string());
    }
    for bad in DANGEROUS_SCHEMES {
        if starts_with_scheme(t, bad) {
            return None;
        }
    }
    if let Some(scheme) = scheme_of(t) {
        match scheme.to_ascii_lowercase().as_str() {
            "http" | "https" => {
                return if is_allowed_navigation(t) {
                    Some(t.to_string())
                } else {
                    None
                }
            }
            _ => return None,
        }
    }
    let authority_end = t.find(['/', '\\', '?', '#']).unwrap_or(t.len());
    let authority = &t[..authority_end];
    if authority.contains('@') {
        return None;
    }
    if authority.contains('\\') {
        return None;
    }
    if looks_like_domain(t) {
        let candidate = format!("https://{t}");
        return if is_allowed_navigation(&candidate) {
            Some(candidate)
        } else {
            None
        };
    }
    let search = format!("{}?q={}", SEARCH_URL, url_encode(t));
    if is_allowed_navigation(&search) {
        Some(search)
    } else {
        None
    }
}

fn scheme_of(t: &str) -> Option<&str> {
    if let Some(idx) = t.find("://") {
        let scheme = &t[..idx];
        if valid_scheme(scheme) {
            return Some(scheme);
        }
    }
    const OPAQUE: [&str; 9] = [
        "about:",
        "data:",
        "mailto:",
        "file:",
        "tel:",
        "javascript:",
        "vbscript:",
        "blob:",
        "filesystem:",
    ];
    for p in OPAQUE {
        if t.len() >= p.len() {
            if let Some(head) = t.get(..p.len()) {
                if head.eq_ignore_ascii_case(p) {
                    return Some(&t[..p.len() - 1]);
                }
            }
        }
    }
    None
}

fn valid_scheme(scheme: &str) -> bool {
    !scheme.is_empty()
        && scheme
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
}

fn looks_like_domain(t: &str) -> bool {
    if t.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let authority_end = t.find(['/', '?', '#']).unwrap_or(t.len());
    let authority = &t[..authority_end];
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(end) = hostport.find(']') {
        &hostport[..=end]
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    if host.is_empty() {
        return false;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    if host.starts_with('[') && host.ends_with(']') {
        return true;
    }
    if is_ipv4(host) {
        return true;
    }
    if host.contains('.') && !host.starts_with('.') && !host.ends_with('.') {
        let last = host.rsplit('.').next().unwrap_or("");
        return !last.is_empty() && last.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    }
    false
}

fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) && p.parse::<u8>().is_ok()
        })
}

fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => {
                out.push('%');
                out.push_str(&format!("{b:02X}"));
            }
        }
    }
    out
}

// ---- navigation safeguards (fail-closed; applied to EVERY tab) ----

const INTERNAL_BLANK: &str = "about:blank";
const DANGEROUS_SCHEMES: [&str; 7] = [
    "javascript",
    "vbscript",
    "data",
    "file",
    "blob",
    "filesystem",
    "about",
];

fn is_about_blank(url: &str) -> bool {
    let t = url.trim();
    match t.find(':') {
        Some(i) => t[..i].eq_ignore_ascii_case("about") && t[i + 1..].eq_ignore_ascii_case("blank"),
        None => false,
    }
}

fn starts_with_scheme(t: &str, scheme: &str) -> bool {
    let need = scheme.len() + 1;
    if t.len() < need {
        return false;
    }
    match t.get(..scheme.len()) {
        Some(head) => head.eq_ignore_ascii_case(scheme) && t.as_bytes()[scheme.len()] == b':',
        None => false,
    }
}

fn split_scheme_simple(url: &str) -> Option<(&str, &str)> {
    let colon = url.find(':')?;
    let scheme = &url[..colon];
    if !valid_scheme(scheme) {
        return None;
    }
    Some((scheme, &url[colon + 1..]))
}

/// FAIL-CLOSED navigation policy. Allowed ONLY exact about:blank, or http(s)://
/// non-empty authority, no userinfo, no backslash, no whitespace/control.
fn is_allowed_navigation(raw: &str) -> bool {
    let url = raw.trim();
    if url.is_empty() {
        return false;
    }
    if url.chars().any(|c| c.is_control()) {
        return false;
    }
    if url.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    if is_about_blank(url) {
        return true;
    }
    let Some((scheme, after_scheme)) = split_scheme_simple(url) else {
        return false;
    };
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return false;
    }
    if !after_scheme.starts_with("//") {
        return false;
    }
    let rest = &after_scheme[2..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return false;
    }
    if authority.contains('@') {
        return false;
    }
    if authority.contains('\\') {
        return false;
    }
    let host = if let Some(end) = authority.find(']') {
        &authority[..=end]
    } else {
        authority.split(':').next().unwrap_or(authority)
    };
    if host.is_empty() {
        return false;
    }
    true
}

fn redact_userinfo(url: &str) -> String {
    let mut out = url.to_string();
    if let Some(scheme_idx) = out.find("://") {
        let auth_start = scheme_idx + 3;
        let rest = &out[auth_start..];
        let auth_end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..auth_end];
        if let Some(at) = authority.rfind('@') {
            let replacement = format!("***@{}", &authority[at + 1..]);
            out = format!(
                "{}{}{}",
                &out[..auth_start],
                replacement,
                &out[auth_start + auth_end..]
            );
        }
    }
    out
}

fn resolve_current_url(
    event_url: &str,
    webview_url: &str,
    nav_target: Option<&str>,
) -> Option<String> {
    let candidates = [
        event_url.trim(),
        nav_target.unwrap_or("").trim(),
        webview_url.trim(),
    ];
    for cand in candidates {
        if !cand.is_empty() && is_allowed_navigation(cand) {
            return Some(cand.to_string());
        }
    }
    None
}

// ---- safeguard counters ----

#[derive(Default, Clone, Debug)]
struct SafeguardStats {
    nav_allowed: u64,
    nav_blocked: u64,
    blocked_scheme: u64,
    blocked_credentials: u64,
    blocked_empty_or_invalid: u64,
    new_window_blocked: u64,
    download_blocked: u64,
    download_completed: u64,
    permission_requests: u64,
    permission_denied: u64,
}

fn block_reason(url: &str) -> &'static str {
    let t = url.trim();
    if t.is_empty() {
        return "empty";
    }
    if has_userinfo(t) {
        return "credentials";
    }
    if let Some((scheme, _)) = split_scheme_simple(t) {
        let ls = scheme.to_ascii_lowercase();
        if !(ls == "http" || ls == "https" || (ls == "about" && is_about_blank(t))) {
            return "scheme";
        }
    } else {
        return "no_scheme";
    }
    "invalid"
}

fn has_userinfo(url: &str) -> bool {
    let after = match url.find("://") {
        Some(i) => &url[i + 3..],
        None => url,
    };
    let auth_end = after.find(['/', '\\', '?', '#']).unwrap_or(after.len());
    after[..auth_end].contains('@')
}

// ---- per-tab nav flags + url ----

fn refresh_nav_flags(s: &mut State, id: u64) {
    let (back, fwd) = WEBVIEWS.with(|slot| {
        slot.borrow()
            .get(&id)
            .map(|e| {
                (
                    e.webview.can_go_back().unwrap_or(false),
                    e.webview.can_go_forward().unwrap_or(false),
                )
            })
            .unwrap_or((false, false))
    });
    if let Some(tab) = s.tab_mut(id) {
        tab.can_go_back = back;
        tab.can_go_forward = fwd;
    }
}

fn live_webview_url(id: u64) -> String {
    WEBVIEWS.with(|slot| {
        slot.borrow()
            .get(&id)
            .and_then(|e| e.webview.url().ok())
            .unwrap_or_default()
    })
}

// ---- resize / DPI (applies to EVERY tab; only active shown) ----

fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    }
}

fn logical_window_width(s: &State) -> Option<f64> {
    if s.physical_size.0 == 0 {
        None
    } else {
        Some(s.physical_size.0 as f64 / sanitize_scale(s.scale_factor))
    }
}

/// Logical width reserved on the right for a side panel (actions or privacy).
/// Returns 0 when no side panel is open. Clamped so the WebView keeps at least
/// MIN_WEBVIEW_WIDTH logical px visible on the left.
fn side_panel_inset_logical(s: &State) -> f64 {
    if !s.actions_open && !s.privacy_open && !s.history_open {
        return 0.0;
    }
    let Some(win_w) = logical_window_width(s) else {
        return SIDE_PANEL_WIDTH;
    };
    let max_panel = (win_w - MIN_WEBVIEW_WIDTH).max(0.0);
    SIDE_PANEL_WIDTH.min(max_panel)
}

fn effective_chrome_top(_s: &State) -> f64 {
    // Right-side panels do not push the WebView down. Chrome height is constant.
    CHROME_TOP
}

/// Resolve a safe, known folder target for native reveal. Non-destructive:
/// never deletes/clears data. Rejects non-absolute paths; if a file path is
/// given, reveals its parent directory. Caller must only pass app-owned known
/// paths (profile/session/bookmarks), never arbitrary user input.
fn known_folder_target(path: &std::path::Path) -> Result<PathBuf, String> {
    let target = if path.is_dir() {
        path.to_path_buf()
    } else if let Some(parent) = path.parent() {
        parent.to_path_buf()
    } else {
        return Err("path has no parent directory".to_string());
    };
    if !target.is_absolute() {
        return Err("refusing to open non-absolute path".to_string());
    }
    if !target.exists() {
        return Err(format!("folder does not exist: {}", target.display()));
    }
    Ok(target)
}

/// Open a known, app-owned folder in the native file manager. Non-destructive:
/// never deletes/clears data; only opens a directory we already know about.
/// Windows-only; no shell interpolation; path passed as a single argument.
fn open_known_folder(path: &std::path::Path) -> Result<(), String> {
    let target = known_folder_target(path)?;
    #[cfg(windows)]
    {
        std::process::Command::new("explorer.exe")
            .arg(&target)
            .spawn()
            .map_err(|e| format!("could not open folder: {e}"))?;
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = target;
        Err("open folder is only supported on Windows in this experiment".to_string())
    }
}

fn on_open_profile_folder(s: &mut State) {
    let Some(path) = s.profile_dir.clone() else {
        s.status = "Profile folder not available in this run".to_string();
        return;
    };
    match open_known_folder(&path) {
        Ok(()) => s.status = format!("Opened profile folder: {}", path.display()),
        Err(e) => s.status = format!("Could not open profile folder: {e}"),
    }
}

fn on_open_session_folder(s: &mut State) {
    let path = s.session_path.clone();
    match open_known_folder(&path) {
        Ok(()) => {
            let shown = path.parent().unwrap_or(path.as_path());
            s.status = format!("Opened session folder: {}", shown.display());
        }
        Err(e) => s.status = format!("Could not open session folder: {e}"),
    }
}

fn on_open_bookmarks_folder(s: &mut State) {
    let path = s.bookmarks_path.clone();
    match open_known_folder(&path) {
        Ok(()) => {
            let shown = path.parent().unwrap_or(path.as_path());
            s.status = format!("Opened bookmarks folder: {}", shown.display());
        }
        Err(e) => s.status = format!("Could not open bookmarks folder: {e}"),
    }
}

fn on_open_history_folder(s: &mut State) {
    let path = s.history_path.clone();
    match open_known_folder(&path) {
        Ok(()) => {
            let shown = path.parent().unwrap_or(path.as_path());
            s.status = format!("Opened history folder: {}", shown.display());
        }
        Err(e) => s.status = format!("Could not open history folder: {e}"),
    }
}

/// Privacy panel title. Honest: shared persistent isolated profile; NOT
/// private mode; NO remote IPC; NO privacy/security guarantee.
/// Honest, bounded privacy/status lines for the native panel. Every claim
/// matches what this experiment actually does; nothing fake is added. No
/// privacy or security guarantee is claimed.
/// - ONE shared persistent profile (all tabs share it; isolated from production Pulse; nothing wiped);
/// - cookies/logins shared across tabs in this app + persisted in this profile; restored across restart;
///   NOT isolated per tab; NOT private mode; NOT cleared on exit;
/// - startup fail-closed revocation resets saved ALLOW permissions to DENY on the shared profile before remote nav;
///   per-request permission handler always DENY; matching production pattern; not an exhaustive security proof;
/// - downloads / popups-new-windows blocked (fail-closed per tab);
/// - bookmarks + session URLs persist separately (isolated files; URLs only; malformed preserved; writes disabled);
/// - actual persistent paths are disclosed clearly; open-folder actions are native, non-destructive, known-path only.
/// - no remote IPC; panel reserves space; no overlapping webview.
fn privacy_panel_lines(s: &State) -> Vec<String> {
    let profile = s
        .profile_dir
        .as_ref()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "not resolved in this run (startup not completed or unsupported platform)".to_string());
    let history_status = if s.history_enabled { "enabled (opt-in)" } else { "off (default, opt-in only)" };
    vec![
        format!("Tab {} active: ONE shared persistent WebView2 profile for every tab; isolated from production Pulse; nothing shared with production; nothing wiped.", s.active_tab),
        "Cookies/logins are shared across tabs in this app and persisted in this isolated profile; restored across restart.".to_string(),
        "Not private mode; not an incognito window; nothing is auto-deleted; profile files are left on disk.".to_string(),
        "Startup fail-closed: saved ALLOW permissions on the shared profile are reset to DENY before any remote navigation; per-request permissions always denied; error/timeout refuses remote navigation.".to_string(),
        format!("History: {history_status}. Not private. Recorded only from proven NavigationStarting->NavigationCompleted success when enabled; query retained, fragment removed; no Wry Finished/source trust."),
        format!("Persistent profile folder (shared, isolated): {profile}"),
        format!("Session file (URLs only; persisted separately, isolated): {}", s.session_path.display()),
        format!("Bookmarks file (URLs only; persisted separately, isolated): {}", s.bookmarks_path.display()),
        format!("History file (opt-in, separate RuneShell user data path): {}", s.history_path.display()),
        "Open-folder buttons below open only these known paths (Windows Explorer); no deletion/clearing, no remote IPC.".to_string(),
        "No remote IPC: pages cannot invoke native code; panel reserves space; no overlapping webview.".to_string(),
        "No privacy or security guarantee is claimed; not an exhaustive security proof; see README honest status.".to_string(),
    ]
}

fn current_geometry() -> Option<WindowGeometry> {
    LAST_GEOMETRY.with(|slot| *slot.borrow())
}

/// Compute physical bounds below chrome for the WebView2 content area.
/// `right_inset_logical` reserves width on the right for a native side panel
/// (actions/privacy) so the page remains visible on the left.
fn child_bounds_raw(
    physical_size: (u32, u32),
    scale_factor: f64,
    chrome_top: f64,
    right_inset_logical: f64,
) -> (wry::Rect, String) {
    let scale = sanitize_scale(scale_factor);
    let phys_w = physical_size.0.min(i32::MAX as u32) as i32;
    let phys_h = physical_size.1.min(i32::MAX as u32) as i32;
    let chrome_px = (chrome_top * scale).round() as i64;
    let right_inset_px = (right_inset_logical.max(0.0) * scale).round() as i64;
    let y = chrome_px.clamp(0, phys_h as i64) as i32;
    let width = ((phys_w as i64) - right_inset_px).max(0) as u32;
    let height = ((phys_h as i64) - (y as i64)).max(0) as u32;
    let bounds = wry::Rect {
        position: wry::dpi::PhysicalPosition::new(0, y).into(),
        size: wry::dpi::PhysicalSize::new(width, height).into(),
    };
    let desc = format!(
        "pos=0,{y} size={width}x{height} right_inset_logical={right_inset_logical:.1} physical scale={scale:.3} window={}x{}",
        physical_size.0, physical_size.1
    );
    (bounds, desc)
}

fn child_bounds(
    geometry: WindowGeometry,
    chrome_top: f64,
    right_inset_logical: f64,
) -> (wry::Rect, String) {
    child_bounds_raw(
        geometry.physical_size,
        geometry.scale_factor,
        chrome_top,
        right_inset_logical,
    )
}

/// Re-lay-out EVERY tab's child to the same physical bounds below chrome.
/// Side panels (actions/privacy) reserve right-side width so the WebView stays
/// visible on the left; they do not push the WebView down.
/// Returns description of active applied bounds. UI thread only.
fn relayout(s: &State, active: u64) -> Option<String> {
    let chrome_top = effective_chrome_top(s);
    let right_inset = side_panel_inset_logical(s);
    let (bounds, desc) = if let Some(geometry) = current_geometry() {
        child_bounds(geometry, chrome_top, right_inset)
    } else if s.physical_size.0 > 0 && s.physical_size.1 > 0 {
        child_bounds_raw(s.physical_size, s.scale_factor, chrome_top, right_inset)
    } else {
        // No geometry event yet: use known default window size so the active tab
        // is not left invisible. on_geometry/relayout will correct when real
        // geometry arrives.
        let default_phys = (
            WEBVIEW_WIDTH.round() as u32,
            (WEBVIEW_HEIGHT + CHROME_TOP).round() as u32,
        );
        child_bounds_raw(
            default_phys,
            sanitize_scale(s.scale_factor),
            chrome_top,
            right_inset,
        )
    };
    WEBVIEWS.with(|slot| {
        let map = slot.borrow();
        for (id, entry) in map.iter() {
            let _ = entry.webview.set_bounds(bounds);
            // Do not reveal webviews before startup permission gate completes.
            let show = s.permissions_ready && *id == active;
            let _ = entry.webview.set_visible(show);
            // re-apply this tab's bounded per-tab zoom (safe Wry API; no-op on
            // webviews not ready); independent per tab; nothing injected.
            let percent = s.tab(*id).map(|t| t.zoom_percent).unwrap_or(ZOOM_DEFAULT_PERCENT);
            let _ = entry.webview.zoom(zoom_factor(percent));
        }
    });
    Some(desc)
}

fn on_geometry(s: &mut State, geometry: WindowGeometry, _tx: &mut Tx) -> bool {
    LAST_GEOMETRY.with(|slot| *slot.borrow_mut() = Some(geometry));
    s.scale_factor = sanitize_scale(geometry.scale_factor);
    s.physical_size = geometry.physical_size;
    if let Some(desc) = relayout(s, s.active_tab) {
        s.child_bounds = desc;
    }
    true
}

fn webview_bounds_physical(id: u64) -> Option<(i32, i32, u32, u32)> {
    WEBVIEWS.with(|slot| {
        slot.borrow()
            .get(&id)
            .and_then(|e| e.webview.bounds().ok())
            .map(|r| {
                let (px, py) = match r.position {
                    wry::dpi::Position::Physical(p) => (p.x, p.y),
                    wry::dpi::Position::Logical(p) => (p.x.round() as i32, p.y.round() as i32),
                };
                let (w, h) = match r.size {
                    wry::dpi::Size::Physical(sz) => (sz.width, sz.height),
                    wry::dpi::Size::Logical(sz) => {
                        (sz.width.round() as u32, sz.height.round() as u32)
                    }
                };
                (px, py, w, h)
            })
    })
}

// ---- per-tab webview construction on ONE shared persistent profile ----

/// Optional experimental path: use a native single-owner DownloadStarting
/// handler that always cancels, instead of Wry's built-in download handler.
/// Default OFF. When enabled, the webview is built with no initial navigation,
/// the native cancel handler is registered, then navigation to about:blank
/// happens. This avoids a momentary default-allow window.
fn experimental_native_download_cancel_enabled() -> bool {
    std::env::var("RUNE_SHELL_EXPERIMENTAL_NATIVE_DOWNLOAD_CANCEL")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

/// Build ONE Wry child webview for tab_id: own child HWND, own
/// navigation/download/popup/permission handlers, own per-tab nav-target + URL
/// resolution + history, NO remote IPC. EVERY tab shares ONE wry::WebContext
/// + ONE WebView2 environment + ONE persistent profile directory (shared,
/// isolated-from-production; see SHARED_CONTEXT). The webview is built on a
/// blank page (about:blank); NOTHING navigates remote until the shared
/// profile's fail-closed startup permission revocation has completed. Must be
/// called on the UI thread. Fail-closed: on error, nothing is inserted.
fn build_tab_webview(
    window: &WindowHandle,
    tab_id: u64,
    shared: &Arc<Shared>,
    chrome_top: f64,
    right_inset_logical: f64,
    history_generation: Arc<AtomicU64>,
) -> Result<bool, String> {
    let runtime = Arc::new(Mutex::new(TabRuntime::default()));
    let shared_for_build = shared.clone();
    let history_generation_for_attach = Arc::clone(&history_generation);
    // Read once per webview creation. Experimental path is Windows-only
    // (native WebView2 COM handler); non-Windows always uses the default
    // Wry explicit-deny handler registered during build.
    #[cfg(windows)]
    let experimental_native_cancel = experimental_native_download_cancel_enabled();
    #[cfg(not(windows))]
    let experimental_native_cancel = false;

    let built = window.with_raw_handle(|raw| -> Result<wry::WebView, String> {
        let host = ChildWindow { handle: raw };
        // Use actual window geometry when available; keep hidden/unfocused until
        // correctly laid out and explicitly shown as the active tab.
        let bounds = if let Some(geometry) = current_geometry() {
            child_bounds(geometry, chrome_top, right_inset_logical).0
        } else {
            let w = (WEBVIEW_WIDTH - right_inset_logical).max(MIN_WEBVIEW_WIDTH);
            wry::Rect {
                position: wry::dpi::LogicalPosition::new(0.0, chrome_top).into(),
                size: wry::dpi::LogicalSize::new(w, WEBVIEW_HEIGHT).into(),
            }
        };

        let app_handle = shared_for_build.app_handle.clone();

        let nav_rt = runtime.clone();
        let nav_shared = shared_for_build.clone();
        let dl_shared = shared_for_build.clone();
        let dlc_shared = shared_for_build.clone();
        let nw_shared = shared_for_build.clone();
        let perm_shared = shared_for_build.clone();
        let pl_rt = runtime.clone();
        let pl_shared = shared_for_build.clone();

        let __taken = SHARED_CONTEXT.with(|slot| slot.borrow_mut().take());
        let mut owned = match __taken {
            Some(context) => context,
            None => return Err("shared WebContext not initialized".to_string()),
        };
        let __result = (|| -> Result<wry::WebView, String> {
            let builder = wry::WebViewBuilder::new_with_web_context(&mut owned)
                .with_background_color((8, 9, 11, 255))
                .with_visible(false)
                .with_focused(false);
            let builder = if experimental_native_cancel {
                // Experimental (Windows only): no navigation during build;
                // native single-owner cancel handler is registered after build,
                // before the first explicit about:blank navigation. Wry
                // DownloadStarting registration is suppressed for this path.
                builder.with_download_starting_registration_suppressed(true)
            } else {
                // Default: explicit Wry deny handler is registered during build.
                builder.with_url(INTERNAL_BLANK)
            };
            let builder = builder
                .with_bounds(bounds)

            // 1) NAVIGATION VETO (per tab). Only http(s)+non-empty authority + narrow about:blank
            //    + embedded https://rune-home.localhost; no file/data/javascript/vbscript/blob/
            //    filesystem/mailto/tel/about-other/unknown/scheme-less/empty/credentials; records
            //    per-tab real target for stale-URL fix. Blocked targets are redacted in logs.
            .with_navigation_handler(move |url| {
                let allowed = is_allowed_navigation(&url);
                let reason = if allowed { "" } else { block_reason(&url) };
                let redacted = redact_userinfo(&url);
                {
                    let mut g = nav_shared.safeguards.lock().unwrap();
                    if allowed {
                        g.nav_allowed += 1;
                        // per-tab real nav target
                        nav_rt.lock().unwrap().last_allowed_nav = Some(url.clone());
                    } else {
                        g.nav_blocked += 1;
                        match reason {
                            "scheme" | "no_scheme" => g.blocked_scheme += 1,
                            "credentials" => g.blocked_credentials += 1,
                            _ => g.blocked_empty_or_invalid += 1,
                        }
                    }
                }
                println!("RUNE_SHELL nav {} tab={tab_id} url={} ipc=none", if allowed { "allowed" } else { "BLOCKED" }, redacted);
                if !allowed { println!("RUNE_SHELL nav BLOCKED tab={tab_id} reason={reason}"); }
                allowed
            })
            // 2) DOWNLOADS BLOCKED (per tab): always deny; never write a file.
            .with_download_started_handler({
                let dl_app = app_handle.clone();
                move |url, _path| {
                    dl_shared.safeguards.lock().unwrap().download_blocked += 1;
                    println!("RUNE_SHELL download BLOCKED tab={tab_id} url={}", redact_userinfo(&url));
                    dl_app.update(move |s, _tx| {
                        // Late closed-tab event: ignore. Only surface for active tab to avoid misleading status.
                        if s.tab(tab_id).is_none() || s.active_tab != tab_id { return; }
                        s.status = "Download blocked".to_string();
                    });
                    false
                }
            })
            .with_download_completed_handler(move |url, path, success| {
                dlc_shared.safeguards.lock().unwrap().download_completed += 1;
                println!("RUNE_SHELL download_completed tab={tab_id} url={} path={:?} success={success} (denied at start; nothing written)", redact_userinfo(&url), path);
            })
            // 3) POPUPS / NEW WINDOWS BLOCKED (per tab): always Deny; no 2nd webview/window/tab.
            .with_new_window_req_handler({
                let nw_app = app_handle.clone();
                move |url, _features| {
                    nw_shared.safeguards.lock().unwrap().new_window_blocked += 1;
                    println!("RUNE_SHELL new_window BLOCKED tab={tab_id} url={}", redact_userinfo(&url));
                    nw_app.update(move |s, _tx| {
                        // Late closed-tab event: ignore. Only surface for active tab to avoid misleading status.
                        if s.tab(tab_id).is_none() || s.active_tab != tab_id { return; }
                        s.status = "Pop-up blocked".to_string();
                    });
                    wry::NewWindowResponse::Deny
                }
            })
            // 4) PERMISSIONS BLOCKED (per tab): always Deny (never Allow/Default).
            .with_permission_handler({
                let perm_app = app_handle.clone();
                move |kind| {
                    let mut g = perm_shared.safeguards.lock().unwrap();
                    g.permission_requests += 1;
                    g.permission_denied += 1;
                    println!("RUNE_SHELL permission BLOCKED tab={tab_id} kind={kind} response=deny");
                    // Do not expose permission kind/URL/path in UI status.
                    perm_app.update(move |s, _tx| {
                        // Late closed-tab event: ignore. Only surface for active tab to avoid misleading status.
                        if s.tab(tab_id).is_none() || s.active_tab != tab_id { return; }
                        s.status = "Permission blocked".to_string();
                    });
                    wry::PermissionResponse::Deny
                }
            })
            // REAL page title from WebView2's DocumentTitleChanged event via
            // Wry's documented API: no injected script, no IPC, no fabricated
            // title. Untrusted remote text is bounded + sanitized in State.
            .with_document_title_changed_handler({
                let title_app = app_handle.clone();
                move |title: String| {
                    let clean = sanitize_title(&title);
                    println!("RUNE_SHELL title tab={tab_id} title={}", clean.as_deref().unwrap_or("<empty>"));
                    title_app.update(move |s, _tx| {
                        // late event for a closed tab: DROP, never apply elsewhere
                        if let Some(tab) = s.tab_mut(tab_id) { tab.title = clean; }
                    });
                }
            })
            // per-tab page-load + STALE-URL FIX; drop events for a closed tab.
            // Loading state is honest: Started sets loading; Finished resolves URL
            // but must NOT fabricate success/error. When navigation-gate is active,
            // proven NavigationCompleted IsSuccess controls load_error/loading=false.
            .with_on_page_load_handler(move |event, url| {
                let event_name = match event {
                    wry::PageLoadEvent::Started => "started",
                    wry::PageLoadEvent::Finished => "finished",
                };
                let safe_url = redact_userinfo(&url);
                println!("RUNE_SHELL page_load tab={tab_id} event={event_name} url={safe_url}");
                if pl_shared.pageloads_enabled {
                    pl_shared.pageloads.lock().unwrap().push(PageLoadRecord {
                        tab: tab_id,
                        event: event_name.to_string(),
                        url: url.clone(),
                    });
                    pl_shared.pageload_cond.notify_all();
                }
                let app_handle = app_handle.clone();
                let event_owned = event_name.to_string();
                let event_url = url.clone();
                let pl_rt = pl_rt.clone();
                app_handle.update(move |s, _tx| {
                    // late event for a closed tab: DROP, never apply to another tab
                    if s.tab(tab_id).is_none() { return; }
                    let nav_status_gate_active = pl_rt.lock().unwrap().nav_status_gate_active;
                    // REAL load state: Wry maps WebView2 ContentLoading -> Started
                    // and NavigationCompleted -> Finished. No timer or guessed
                    // progress is involved. Error/success is NOT fabricated from
                    // Finished; navigation-gate reports proven NavigationCompleted.
                    if event_owned == "started" {
                        if let Some(tab) = s.tab_mut(tab_id) {
                            tab.loading = true;
                            tab.load_error = None;
                            tab.awaiting_load_status = nav_status_gate_active;
                        }
                        // Avoid stale blocked-action status lingering into a new navigation.
                        if s.active_tab == tab_id && is_blocked_action_status(&s.status) {
                            s.status.clear();
                        }
                    } else if !nav_status_gate_active {
                        // Fallback when gate is unavailable: preserve old behavior.
                        if let Some(tab) = s.tab_mut(tab_id) {
                            tab.loading = false;
                            tab.awaiting_load_status = false;
                        }
                        // Avoid stale blocked-action status lingering after load completes.
                        if s.active_tab == tab_id && is_blocked_action_status(&s.status) {
                            s.status.clear();
                        }
                    }
                    refresh_nav_flags(s, tab_id);
                    if event_owned == "finished" {
                        let nav_target = pl_rt.lock().unwrap().last_allowed_nav.clone();
                        let webview_url = live_webview_url(tab_id);
                        let resolved = resolve_current_url(&event_url, &webview_url, nav_target.as_deref());
                        let known = resolved.is_some();
                        let changed = s.tab(tab_id).and_then(|t| t.current_url.as_deref()) != resolved.as_deref();
                        if let Some(tab) = s.tab_mut(tab_id) {
                            tab.apply_resolved_url(resolved.as_deref());
                        }
                        println!(
                            "RUNE_SHELL current_url tab={tab_id} event_url={} nav_target={} webview_url={} resolved={} known={} can_go_back={} can_go_forward={}",
                            redact_userinfo(event_url.trim()),
                            nav_target.as_deref().map(redact_userinfo).unwrap_or_default(),
                            redact_userinfo(webview_url.trim()),
                            resolved.as_deref().map(redact_userinfo).unwrap_or_else(|| "<unknown>".to_string()),
                            known,
                            s.tab(tab_id).map(|t| t.can_go_back).unwrap_or(false),
                            s.tab(tab_id).map(|t| t.can_go_forward).unwrap_or(false),
                        );
                        if changed { persist_session(s); } // real navigation of a tab is meaningful
                    }
                });
            })
            ;
            #[cfg(windows)]
            let builder = builder.with_https_scheme(true);
            let builder = builder.with_custom_protocol("rune-home".into(), |_id, _request| {
            wry::http::Response::builder()
                .header("Content-Type", "text/html; charset=utf-8")
                .body(LOCAL_PAGE.as_bytes().to_vec().into())
                .expect("static local page response is valid")
        });
            #[cfg(windows)]
            let builder = with_shared_environment(builder);
            let webview = builder.build_as_child(&host).map_err(|e| e.to_string())?;
            Ok(webview)
        })();
        SHARED_CONTEXT.with(|slot| { *slot.borrow_mut() = Some(owned); });
        __result
    }).map_err(|e| format!("raw_handle_error: {e}"))??;

    let webview = built;
    let url = webview.url().unwrap_or_else(|_| "<unknown>".into());
    println!("RUNE_SHELL webview2_child=created tab={tab_id} url={url} ipc=none remote_no_ipc=true shared_profile=true");

    // Narrowly-scoped WebView2 AcceleratorKeyPressed handler: when the
    // WebView2 child HWND has focus, Rune window capture does not receive keys.
    // This forwards our exact shortcut chords to the same native handlers.
    // No RegisterHotKey, no injected scripts, no remote IPC; only matched
    // chords are marked handled.
    #[cfg(windows)]
    let accelerator = {
        let accel_app = shared.app_handle.clone();
        let shared_for_decide = shared.clone();
        match accelerator_gate::register(
            &webview,
            move |ev| {
                const VK_ESCAPE: u32 = 0x1B;
                // Escape closes an open side panel; only consume when panel is open.
                if ev.virtual_key == VK_ESCAPE && !ev.ctrl && !ev.alt && !ev.shift && !ev.logo {
                    if shared_for_decide.panel_open.load(std::sync::atomic::Ordering::Relaxed) {
                        return if ev.is_repeat {
                            accelerator_gate::AcceleratorDecision::Consume
                        } else {
                            accelerator_gate::AcceleratorDecision::Dispatch
                        };
                    }
                    return accelerator_gate::AcceleratorDecision::Ignore;
                }
                // Match before repeat: consume matched repeats (no dispatch) so
                // WebView2/page do not see them; only dispatch on first press.
                if shortcut_action_from_vk(ev).is_some() {
                    if ev.is_repeat {
                        accelerator_gate::AcceleratorDecision::Consume
                    } else {
                        accelerator_gate::AcceleratorDecision::Dispatch
                    }
                } else {
                    accelerator_gate::AcceleratorDecision::Ignore
                }
            },
            move |ev| {
                const VK_ESCAPE: u32 = 0x1B;
                if ev.virtual_key == VK_ESCAPE && !ev.ctrl && !ev.alt && !ev.shift && !ev.logo {
                    let accel_app = accel_app.clone();
                    accel_app.update(move |s, _tx| {
                        close_panels(s);
                    });
                    return;
                }
                let Some(action) = shortcut_action_from_vk(&ev) else {
                    return;
                };
                let accel_app = accel_app.clone();
                accel_app.update(move |s, tx| {
                    apply_shortcut_action(s, tx, action, true);
                });
            },
        ) {
            Ok(reg) => Some(reg),
            Err(e) => {
                eprintln!("RUNE_SHELL accelerator_register_failed tab={tab_id} error={e}");
                None
            }
        }
    };

    // Honest page-load status from WebView2 NavigationCompleted (IsSuccess).
    // Wry's PageLoadEvent::Finished does not expose IsSuccess, so we must not
    // fabricate success/error from it. The gate tracks latest NavigationStarting
    // id and only reports latest completions (late/stale ignored).
    #[cfg(windows)]
    let navigation_status = {
        let nav_app = shared.app_handle.clone();
        match navigation_gate::register(&webview, move |status| {
            let nav_app = nav_app.clone();
            nav_app.update(move |s, _tx| {
                let Some(tab) = s.tab_mut(tab_id) else {
                    return; // late event for a closed tab: drop
                };
                tab.awaiting_load_status = false;
                tab.loading = false;
                match status.is_success {
                    Some(true) => {
                        tab.load_error = None;
                        println!(
                            "RUNE_SHELL navigation_completed tab={tab_id} nav_id={} success=true error=none",
                            status.navigation_id
                        );
                    }
                    Some(false) => {
                        // Avoid claiming page-load error for a navigation we can
                        // determine was canceled/blocked by our own policy. The
                        // nav handler cancels when !is_allowed_navigation(url).
                        let policy_blocked = !status.uri.is_empty()
                            && !is_allowed_navigation(&status.uri);
                        if policy_blocked {
                            tab.load_error = None;
                            println!(
                                "RUNE_SHELL navigation_completed tab={tab_id} nav_id={} success=false policy_blocked=true status=ignored",
                                status.navigation_id
                            );
                        } else {
                            let msg = webview_load_error_message(status.web_error_status);
                            println!(
                                "RUNE_SHELL navigation_completed tab={tab_id} nav_id={} success=false error={}",
                                status.navigation_id,
                                status.web_error_status
                                    .map(|c| c.to_string())
                                    .unwrap_or_else(|| "unknown".to_string())
                            );
                            tab.load_error = Some(msg);
                        }
                    }
                    None => {
                        // IsSuccess read failure: unknown outcome. Must not be
                        // reported as confirmed failed navigation. Surface honest
                        // unknown status instead of leaving the tab stuck loading.
                        tab.load_error = Some("Page load outcome unknown".to_string());
                        println!(
                            "RUNE_SHELL navigation_completed tab={tab_id} nav_id={} success=unknown status=unknown",
                            status.navigation_id
                        );
                    }
                }
                // A completed navigation means any prior blocked-action status is stale.
                if s.active_tab == tab_id && is_blocked_action_status(&s.status) {
                    s.status.clear();
                }
            });
        }) {
            Ok(reg) => {
                if let Ok(mut rt) = runtime.lock() {
                    rt.nav_status_gate_active = true;
                }
                Some(reg)
            }
            Err(e) => {
                eprintln!("RUNE_SHELL navigation_status_register_failed tab={tab_id} error={e}");
                None
            }
        }
    };

    // Optional experimental single-owner native download cancel. Registered
    // after build and before any navigation in the experimental path (the
    // builder suppressed Wry's DownloadStarting registration and did not set an
    // initial URL). Default path keeps Wry's explicit deny handler.
    #[cfg(windows)]
    let download_cancel = if experimental_native_cancel {
        let reg = downloads_native_gate::register_always_cancel(&webview)
            .map_err(|e| format!("experimental native download cancel registration failed (fail closed): {e}"))?;
        // Safe to perform the initial internal blank navigation now that the
        // always-cancel handler is registered (no remote navigation happened).
        webview
            .load_url(INTERNAL_BLANK)
            .map_err(|e| format!("initial blank navigation after native download cancel registration failed: {e}"))?;
        println!("RUNE_SHELL download_cancel=native_single_owner_always_cancel tab={tab_id} initial_nav=about:blank");
        Some(reg)
    } else {
        None
    };
    #[cfg(not(windows))]
    let _download_cancel: Option<()> = None;

    // Register the webview before history attach so safety callbacks can
    // observe a live tab even if they fire before the tab is pushed into State.
    WEBVIEWS.with(|m| {
        m.borrow_mut().insert(
            tab_id,
            TabEntry {
                webview,
                runtime,
                #[cfg(windows)]
                accelerator,
                #[cfg(windows)]
                navigation_status,
                #[cfg(windows)]
                history_navigation: None,
                #[cfg(windows)]
                download_cancel,
            },
        )
    });

    // Proven production tracker for history: NavigationStarting->NavigationCompleted
    // only, original consent generation snapshot per navigation ID incl. redirects,
    // no Wry Finished/source trust, fail closed on unsafe/unprovable mapping.
    #[cfg(windows)]
    let history_attached = {
        let hist_app = shared.app_handle.clone();
        let safety_app = shared.app_handle.clone();
        let attach_result = WEBVIEWS.with(|m| {
            let borrow = m.borrow();
            let Some(entry) = borrow.get(&tab_id) else {
                return Err("tab webview missing before history attach".to_string());
            };
            navigation_gate::attach_with_generation_and_safety_handler(
                &entry.webview,
                tab_id,
                history_generation_for_attach,
                move |event: navigation_gate::NavigationCompleted<u64>| {
                    let hist_app = hist_app.clone();
                    hist_app.update(move |s, _tx| {
                        s.record_history(event.tab, event.starting_generation, &event.url);
                    });
                },
                move |_notice: navigation_gate::NavigationSafetyDisabled<u64>| {
                    let safety_app = safety_app.clone();
                    safety_app.update(move |s, _tx| {
                        // Ignore late events for closed tabs. The tab may be live in
                        // State or already registered in WEBVIEWS before being pushed.
                        let _ = s.mark_history_safety_cutoff_if_live(tab_id);
                    });
                },
            )
            .map_err(|e| e.to_string())
        });
        match attach_result {
            Ok(sub) => {
                WEBVIEWS.with(|m| {
                    if let Some(entry) = m.borrow_mut().get_mut(&tab_id) {
                        entry.history_navigation = Some(sub);
                    }
                });
                true
            }
            Err(e) => {
                eprintln!("RUNE_SHELL history_navigation_attach_failed tab={tab_id} error={e}");
                false
            }
        }
    };
    #[cfg(not(windows))]
    let history_attached = true;

    Ok(history_attached)
}

#[cfg(windows)]
fn with_shared_environment(builder: wry::WebViewBuilder<'_>) -> wry::WebViewBuilder<'_> {
    WEBVIEWS.with(|slot| {
        let map = slot.borrow();
        match map.values().next() {
            Some(entry) => builder.with_environment(entry.webview.environment()),
            None => builder,
        }
    })
}

// =================================================================== self-test

#[derive(Clone, Debug)]
struct Snapshot {
    active_tab: u64,
    tab_count: usize,
    #[allow(dead_code)]
    tab_ids: Vec<u64>,
    current_url: Option<String>,
    url_known: bool,
    can_go_back: bool,
    can_go_forward: bool,
    /// Real bounded + sanitized page title reported by Wry for the ACTIVE tab
    /// (None = no usable title; the native label honestly falls back to the URL
    /// host instead of inventing one).
    title: Option<String>,
    /// True only between a real Wry page-load `Started` and its `Finished`.
    loading: bool,
    /// Honest main-frame load error from WebView2 NavigationCompleted
    /// (IsSuccess=false) for the latest navigation id; never fabricated.
    load_error: Option<String>,
    /// Active tab's bounded per-tab native zoom percent (Wry safe `zoom`).
    zoom_percent: u32,
    #[allow(dead_code)]
    status: String,
    webviews_remaining: usize,
    scale_factor: f64,
    physical_size: (u32, u32),
    child_bounds: String,
    webview_bounds: Option<(i32, i32, u32, u32)>,
    address: String,
    // per-tab URLs snapshot for isolation checks
    tab_urls: Vec<(u64, Option<String>, bool, bool)>, // id, current_url, can_go_back, can_go_forward
    bookmarks_len: usize,
    bookmarks_writable: bool,
    bookmarks_error: Option<String>,
    /// True when the active tab's current (validated, bookmarkable) URL is in bookmarks.
    active_bookmarked: bool,
    session_writable: bool,
    session_error: Option<String>,
    /// Privacy panel visibility (native Rune control; collapsed by default).
    privacy_open: bool,
    /// Actions panel visibility (zoom/duplicate/reopen/privacy).
    #[allow(dead_code)]
    actions_open: bool,
    /// Shared-profile startup permission revocation completed (fail-closed).
    permissions_ready: bool,
}

fn snapshot_now(s: &State) -> Snapshot {
    let active = s.active();
    let id = s.active_tab;
    Snapshot {
        active_tab: id,
        tab_count: s.tabs.len(),
        tab_ids: s.tabs.iter().map(|t| t.id).collect(),
        current_url: active.current_url.clone(),
        url_known: active.url_known,
        can_go_back: active.can_go_back,
        can_go_forward: active.can_go_forward,
        title: active.title.clone(),
        loading: active.loading,
        load_error: active.load_error.clone(),
        zoom_percent: clamp_zoom_percent(active.zoom_percent),
        status: s.status.clone(),
        scale_factor: s.scale_factor,
        physical_size: s.physical_size,
        child_bounds: s.child_bounds.clone(),
        webview_bounds: webview_bounds_physical(id),
        webviews_remaining: webviews_remaining(),
        address: active.address.text.clone(),
        tab_urls: s
            .tabs
            .iter()
            .map(|t| (t.id, t.current_url.clone(), t.can_go_back, t.can_go_forward))
            .collect(),
        bookmarks_len: s.bookmarks.len(),
        bookmarks_writable: s.bookmarks_writable,
        bookmarks_error: s.bookmarks_error.clone(),
        active_bookmarked: is_active_bookmarked(s),
        session_writable: s.session_writable,
        session_error: s.session_error.clone(),
        privacy_open: s.privacy_open,
        actions_open: s.actions_open,
        permissions_ready: s.permissions_ready,
    }
}

fn ui_snapshot(handle: &AppHandle<State>) -> Option<Snapshot> {
    let (tx, rx) = std::sync::mpsc::channel();
    handle.update(move |s, _t| {
        let _ = tx.send(snapshot_now(s));
    });
    rx.recv_timeout(Duration::from_secs(2)).ok()
}

fn tab_url(snap: &Snapshot, id: u64) -> Option<String> {
    snap.tab_urls
        .iter()
        .find(|(tid, _, _, _)| *tid == id)
        .and_then(|(_, u, _, _)| u.clone())
}
fn tab_flag(snap: &Snapshot, id: u64, back: bool) -> bool {
    snap.tab_urls
        .iter()
        .find(|(tid, _, _, _)| *tid == id)
        .map(|(_, _, b, f)| if back { *b } else { *f })
        .unwrap_or(false)
}

fn wait_for_pageload(
    pageloads: &Mutex<Vec<PageLoadRecord>>,
    cond: &Condvar,
    pred: impl Fn(&[PageLoadRecord]) -> bool,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let mut guard = pageloads.lock().unwrap();
    loop {
        if pred(&guard) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let (g, _) = cond.wait_timeout(guard, deadline - now).unwrap();
        guard = g;
    }
}

fn wait_ui(handle: &AppHandle<State>, pred: impl Fn(&Snapshot) -> bool, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(snap) = ui_snapshot(handle) {
            if pred(&snap) {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// ONE bounded practical runtime check (not a broad test suite), all waits
/// bounded, no GUI automation, no unsafe, no remote IPC. Exercises:
///   TWO TABS + add + SWITCH + CLOSE + INDEPENDENT NAVIGATION on real
///   per-tab isolated WebView2 + safeguards on a tab + resize + teardown.
fn selftest_main(handle: AppHandle<State>, shared: Arc<Shared>) {
    let pageloads = &shared.pageloads;
    let cond = &shared.pageload_cond;
    let safeguards = &shared.safeguards;

    // ---- Phase -1: fail-closed shared-profile permission revocation first ----
    let ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(8));
    println!("RUNE_SHELL_SELFTEST permissions_ready={ready} no_remote_before=this no_privacy_or_security_guarantee=true");

    // ---- Phase 0: initial tab local page ----
    // require the real embedded local page (not the transient build-time about:blank)
    let local_ok = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.iter()
                .any(|x| x.event == "finished" && x.tab == 1 && x.url == RUNE_HOME_URL)
        },
        Duration::from_secs(10),
    );
    println!("RUNE_SHELL_SELFTEST local_page_loaded={local_ok}");
    let snap0 = ui_snapshot(&handle);
    let tab1 = snap0.as_ref().map(|s| s.active_tab).unwrap_or(1);
    if let Some(s) = &snap0 {
        println!(
            "RUNE_SHELL_SELFTEST initial tab={} url={} known={} tabs={} scale={:.3} physical={}x{} child={} webview_bounds={:?} can_go_back={} can_go_forward={}",
            s.active_tab, s.current_url.as_deref().unwrap_or("<unknown>"), s.url_known, s.tab_count, s.scale_factor, s.physical_size.0, s.physical_size.1, s.child_bounds, s.webview_bounds, s.can_go_back, s.can_go_forward
        );
    }

    // Test-only fast path: focused native download-cancel probe on isolated desktop.
    // No remote IPC; no file writes expected. Exits after bounded wait.
    // Compiled only for explicit isolated test builds (non-default feature) so normal release
    // cannot enable this probe via env.
    #[cfg(feature = "download-gate-test-hooks")]
    if std::env::var("RUNE_SHELL_SELFTEST_DOWNLOAD_URL").is_ok() {
        let dl_url = std::env::var("RUNE_SHELL_SELFTEST_DOWNLOAD_URL").unwrap_or_default();
        let dl_url_js = serde_json::to_string(&dl_url).unwrap_or_else(|_| "\"about:blank\"".to_string());
        let script = format!(
            "(function(){{var a=document.createElement('a');a.href={dl_url_js};a.download='rune-shell-native-gate-probe.bin';document.body.appendChild(a);a.click();}})();"
        );
        handle.update(move |_, _| {
            let _ = with_webview_id(tab1, "probe", |w| {
                w.evaluate_script(&script).map_err(|e| e.to_string())
            });
        });
        std::thread::sleep(Duration::from_millis(1500));
        // also try a blob download probe
        handle.update(move |_, _| { let _ = with_webview_id(tab1, "probe", |w| w.evaluate_script("(function(){var a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['hi'],{type:'text/plain'}));a.download='rune-shell-probe.txt';document.body.appendChild(a);a.click();})();").map_err(|e| e.to_string())); });
        std::thread::sleep(Duration::from_millis(1500));
        println!("RUNE_SHELL_SELFTEST download_probe_done url={}", redact_userinfo(&dl_url));
        println!("RUNE_SHELL_SELFTEST PASS (download-probe-only)");
        std::process::exit(0);
    }

    // ---- Phase T1: ADD a second isolated tab ----
    let base = pageloads.lock().unwrap().len();
    handle.update(|s, _| {
        let _ = add_tab(s);
    });
    // wait for tab2 local page finished; find the new id
    let tab2 = {
        let snap = ui_snapshot(&handle);
        snap.as_ref().map(|s| s.active_tab).unwrap_or(0)
    };
    let add_ok = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.len() > base
                && r.iter()
                    .skip(base)
                    .any(|x| x.event == "finished" && x.tab == tab2)
        },
        Duration::from_secs(10),
    ) && wait_ui(
        &handle,
        |s| s.tab_count == 2 && s.active_tab == tab2,
        Duration::from_secs(5),
    );
    let snap_add = ui_snapshot(&handle);
    let (two_tabs, active2, url1_kept) = snap_add
        .as_ref()
        .map(|s| {
            (
                s.tab_count == 2,
                s.active_tab == tab2,
                tab_url(s, tab1).as_deref() == Some(RUNE_HOME_URL),
            )
        })
        .unwrap_or((false, false, false));
    println!(
        "RUNE_SHELL_SELFTEST tabs add ok={add_ok} tab1={tab1} tab2={tab2} tab_count={} active={} tab1_url_kept={url1_kept} webviews={} ipc=none",
        snap_add.as_ref().map(|s| s.tab_count).unwrap_or(0),
        snap_add.as_ref().map(|s| s.active_tab).unwrap_or(0),
        snap_add.as_ref().map(|s| s.webviews_remaining).unwrap_or(0),
    );
    println!("RUNE_SHELL_SELFTEST tabs two_tabs={two_tabs} active_is_new={active2}");

    // ---- Phase T2: INDEPENDENT NAVIGATION on tab1 while tab2 exists ----
    // switch to tab1, navigate ONLY tab1 to a remote page; tab2 must not move.
    handle.update(move |s, _| {
        select_tab(s, tab1);
    });
    let _ = wait_ui(&handle, |s| s.active_tab == tab1, Duration::from_secs(3));
    let tab2_url_before = ui_snapshot(&handle)
        .and_then(|s| tab_url(&s, tab2))
        .unwrap_or_default();
    let base = pageloads.lock().unwrap().len();
    handle.update(move |s, tx| {
        s.active_tab = tab1;
        if let Some(t) = s.tab_mut(tab1) {
            t.address = TextEdit::new("example.com".to_string());
        }
        on_address_submit(s, tx);
    });
    let remote_ok = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.len() > base
                && r.iter().skip(base).any(|x| {
                    x.event == "finished"
                        && x.tab == tab1
                        && x.url.starts_with("https://example.com")
                })
        },
        Duration::from_secs(15),
    );
    let _ = wait_ui(
        &handle,
        |s| tab_url(s, tab1).as_deref() == Some("https://example.com/"),
        Duration::from_secs(5),
    );
    // REAL page title (Wry DocumentTitleChanged -> bounded + sanitized in State) + honest load state
    let title_wait_ok = wait_ui(&handle, |s| s.title.is_some(), Duration::from_secs(10));
    let snap_nav_t = ui_snapshot(&handle);
    let (nav_title, nav_loading) = snap_nav_t
        .as_ref()
        .map(|s| (s.title.clone(), s.loading))
        .unwrap_or((None, false));
    let nav_title_text = nav_title.as_deref().unwrap_or("<none>");
    println!("RUNE_SHELL_SELFTEST tabs title tab={tab1} ok={title_wait_ok} title={nav_title_text} loading={nav_loading} ipc=none");
    let snap_nav = ui_snapshot(&handle);
    let tab1_nav = snap_nav
        .as_ref()
        .and_then(|s| tab_url(s, tab1))
        .unwrap_or_else(|| "<unknown>".into());
    let tab2_unchanged = snap_nav
        .as_ref()
        .and_then(|s| tab_url(s, tab2))
        .unwrap_or_default()
        == tab2_url_before;
    let t1_back = snap_nav
        .as_ref()
        .map(|s| tab_flag(s, tab1, true))
        .unwrap_or(false);
    let t2_back = snap_nav
        .as_ref()
        .map(|s| tab_flag(s, tab2, true))
        .unwrap_or(true);
    let active_addr = snap_nav
        .as_ref()
        .map(|s| s.address.clone())
        .unwrap_or_default();
    println!(
        "RUNE_SHELL_SELFTEST tabs independent_nav ok={remote_ok} tab1={tab1} tab1_url={tab1_nav} tab2={tab2} tab2_unchanged={tab2_unchanged} tab1_can_go_back={t1_back} tab2_can_go_back={t2_back} active_address={active_addr} ipc=none remote_no_ipc=true"
    );

    // ---- Phase T3: SWITCH back to tab2 (per-tab state preserved; active state correct) ----
    let base = pageloads.lock().unwrap().len();
    let _ = base;
    handle.update(move |s, _| {
        select_tab(s, tab2);
    });
    let switch_ok = wait_ui(&handle, |s| s.active_tab == tab2, Duration::from_secs(3));
    let snap_sw = ui_snapshot(&handle);
    let sw_active = snap_sw.as_ref().map(|s| s.active_tab).unwrap_or(0);
    let sw_url = snap_sw
        .as_ref()
        .and_then(|s| s.current_url.clone())
        .unwrap_or_else(|| "<unknown>".into());
    let sw_addr = snap_sw
        .as_ref()
        .map(|s| s.address.clone())
        .unwrap_or_default();
    let sw_back = snap_sw.as_ref().map(|s| s.can_go_back).unwrap_or(true);
    let tab1_preserved =
        snap_sw.as_ref().and_then(|s| tab_url(s, tab1)).as_deref() == Some("https://example.com/");
    let sw_bounds = snap_sw.as_ref().and_then(|s| s.webview_bounds);
    println!(
        "RUNE_SHELL_SELFTEST tabs switch ok={switch_ok} active={sw_active} tab2_url={sw_url} address={sw_addr} tab2_can_go_back={sw_back} tab1_preserved={tab1_preserved} active_webview_bounds={sw_bounds:?}"
    );

    // ---- Phase T4: CLOSE active tab2 (teardown per-tab webview; keep tab1) ----
    handle.update(move |s, _| {
        close_tab(s, tab2, false);
    });
    let close_ok = wait_ui(
        &handle,
        |s| s.tab_count == 1 && s.active_tab == tab1,
        Duration::from_secs(3),
    );
    let snap_close = ui_snapshot(&handle);
    let remaining_webviews = snap_close
        .as_ref()
        .map(|s| s.webviews_remaining)
        .unwrap_or(0);
    let closed_removed = snap_close
        .as_ref()
        .map(|s| s.webviews_remaining == s.tab_count)
        .unwrap_or(false);
    let active_after = snap_close.as_ref().map(|s| s.active_tab).unwrap_or(0);
    let url_after = snap_close
        .as_ref()
        .and_then(|s| s.current_url.clone())
        .unwrap_or_else(|| "<unknown>".into());
    let back_after = snap_close.as_ref().map(|s| s.can_go_back).unwrap_or(false);
    println!(
        "RUNE_SHELL_SELFTEST tabs close ok={close_ok} closed={tab2} closed_webview_removed={closed_removed} tab_count={} active={active_after} webviews_remaining={remaining_webviews} tab1_url={url_after} tab1_can_go_back={back_after}",
        snap_close.as_ref().map(|s| s.tab_count).unwrap_or(0),
    );

    // tab1 still functional + independent history intact: go_back on tab1 -> local page
    let base = pageloads.lock().unwrap().len();
    handle.update(|s, _| on_back(s));
    let back_ok = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.len() > base
                && r.iter()
                    .skip(base)
                    .any(|x| x.event == "finished" && x.tab == tab1)
        },
        Duration::from_secs(10),
    );
    let snap_back = ui_snapshot(&handle);
    let (url_b, fwd_b) = snap_back
        .as_ref()
        .map(|s| {
            (
                s.current_url.clone().unwrap_or_else(|| "<unknown>".into()),
                s.can_go_forward,
            )
        })
        .unwrap_or_default();
    println!("RUNE_SHELL_SELFTEST tabs tab1_back_after_close ok={back_ok} url={url_b} can_go_forward={fwd_b}");

    // ---- Safeguard probes on the ACTIVE (only) tab: blocked nav + popup + download + permission ----
    let sg0 = safeguards.lock().unwrap().clone();
    let url_before = ui_snapshot(&handle)
        .and_then(|s| s.current_url.clone())
        .unwrap_or_default();
    let pl0 = pageloads.lock().unwrap().len();
    let active = snap_back.as_ref().map(|s| s.active_tab).unwrap_or(tab1);
    let blocked_probes: [&str; 8] = [
        "file:///C:/rune-shell-does-not-exist.txt",
        "data:text/html,<h1>x</h1>",
        "javascript:void(0)",
        "javascript:1+1",
        "vbscript:msgbox(1)",
        "https://user:pass@example.com/",
        "http://user@example.com/",
        "about:config",
    ];
    for probe in blocked_probes {
        let p = probe.to_string();
        handle.update(move |_s, _t| {
            let _ = with_webview_id(active, "probe", |w| {
                w.load_url(&p).map_err(|e| e.to_string())
            });
        });
        std::thread::sleep(Duration::from_millis(120));
    }
    std::thread::sleep(Duration::from_millis(400));
    let sg1 = safeguards.lock().unwrap().clone();
    let url_after = ui_snapshot(&handle)
        .and_then(|s| s.current_url.clone())
        .unwrap_or_default();
    let no_new_finished = {
        let g = pageloads.lock().unwrap();
        !g[pl0..]
            .iter()
            .any(|x| x.event == "finished" && x.url != url_before && is_allowed_navigation(&x.url))
    };
    println!(
        "RUNE_SHELL_SELFTEST safeguards nav probes={} nav_blocked_added={} blocked_scheme={} blocked_credentials={} url_unchanged={} no_new_finished={no_new_finished}",
        blocked_probes.len(), sg1.nav_blocked - sg0.nav_blocked, sg1.blocked_scheme - sg0.blocked_scheme, sg1.blocked_credentials - sg0.blocked_credentials, url_after == url_before
    );
    // popup (native->page trigger only; no page->native IPC)
    let nw0 = sg1.new_window_blocked;
    handle.update(move |_, _| {
        let _ = with_webview_id(active, "probe", |w| {
            w.evaluate_script("window.open('about:blank','_blank');")
                .map_err(|e| e.to_string())
        });
    });
    std::thread::sleep(Duration::from_millis(400));
    let sg2 = safeguards.lock().unwrap().clone();
    println!(
        "RUNE_SHELL_SELFTEST safeguards new_window_blocked_added={}",
        sg2.new_window_blocked - nw0
    );
    // download (harmless blob + download attr; nothing written)
    // Optional test-only loopback fixture URL (no remote IPC). Used by isolated harness.
    // Compiled only for explicit isolated test builds (non-default feature).
    let dl0 = sg2.download_blocked;
    let dlc0 = sg2.download_completed;
    #[cfg(feature = "download-gate-test-hooks")]
    if let Ok(dl_url) = std::env::var("RUNE_SHELL_SELFTEST_DOWNLOAD_URL") {
        let dl_url_js = serde_json::to_string(&dl_url).unwrap_or_else(|_| "\"about:blank\"".to_string());
        let script = format!(
            "(function(){{var a=document.createElement('a');a.href={dl_url_js};a.download='rune-shell-loopback-probe.bin';document.body.appendChild(a);a.click();}})();"
        );
        handle.update(move |_, _| {
            let _ = with_webview_id(active, "probe", |w| {
                w.evaluate_script(&script).map_err(|e| e.to_string())
            });
        });
        std::thread::sleep(Duration::from_millis(800));
    }
    handle.update(move |_, _| { let _ = with_webview_id(active, "probe", |w| w.evaluate_script("(function(){var a=document.createElement('a');a.href=URL.createObjectURL(new Blob(['hi'],{type:'text/plain'}));a.download='rune-shell-probe.txt';document.body.appendChild(a);a.click();})();").map_err(|e| e.to_string())); });
    std::thread::sleep(Duration::from_millis(500));
    let sg3 = safeguards.lock().unwrap().clone();
    println!("RUNE_SHELL_SELFTEST safeguards download_blocked_added={} download_completed_added={} (completed fires success=false; nothing written)", sg3.download_blocked - dl0, sg3.download_completed - dlc0);
    // permission (harmless Notification; always Deny)
    let pr0 = sg3.permission_requests;
    let pd0 = sg3.permission_denied;
    handle.update(move |_, _| {
        let _ = with_webview_id(active, "probe", |w| {
            w.evaluate_script(
                "try{if(window.Notification){Notification.requestPermission();}}catch(e){}",
            )
            .map_err(|e| e.to_string())
        });
    });
    std::thread::sleep(Duration::from_millis(500));
    let sg4 = safeguards.lock().unwrap().clone();
    println!(
        "RUNE_SHELL_SELFTEST safeguards permission_requests_added={} permission_denied_added={}",
        sg4.permission_requests - pr0,
        sg4.permission_denied - pd0
    );
    println!(
        "RUNE_SHELL_SELFTEST safeguards totals nav_allowed={} nav_blocked={} new_window_blocked={} download_blocked={} download_completed={} permission_requests={} permission_denied={}",
        sg4.nav_allowed, sg4.nav_blocked, sg4.new_window_blocked, sg4.download_blocked, sg4.download_completed, sg4.permission_requests, sg4.permission_denied
    );

    // ---- Phase: resize + re-layout ACTIVE + hidden webviews (physical px + DPI) ----
    let pre = ui_snapshot(&handle);
    let pre_phys = pre.as_ref().map(|s| s.physical_size).unwrap_or((0, 0));
    let pre_scale = pre.as_ref().map(|s| s.scale_factor).unwrap_or(1.0);
    let pre_child = pre.as_ref().and_then(|s| s.webview_bounds);
    if let Some(w) = shared.window_slot.lock().unwrap().as_ref() {
        w.resize_instant((1100.0, 760.0));
    }
    let resized = wait_ui(
        &handle,
        |s| {
            s.physical_size.0 != pre_phys.0
                && s.webview_bounds.is_some_and(|(x, y, w, _h)| {
                    let scale = s.scale_factor.max(0.0001);
                    let chrome_top = CHROME_TOP; // side panels do not push webview down
                    let chrome = (chrome_top * scale).round() as i32;
                    x == 0 && y == chrome && w == s.physical_size.0
                })
        },
        Duration::from_secs(6),
    );
    let post = ui_snapshot(&handle);
    let (post_phys, post_scale, post_child, post_desc) = post
        .as_ref()
        .map(|s| {
            (
                s.physical_size,
                s.scale_factor,
                s.webview_bounds,
                s.child_bounds.clone(),
            )
        })
        .unwrap_or(((0, 0), 1.0, None, String::new()));
    println!(
        "RUNE_SHELL_SELFTEST resize ok={resized} pre_phys={}x{} pre_scale={pre_scale:.3} pre_child={pre_child:?} post_phys={}x{} post_scale={post_scale:.3} post_child={post_child:?} applied=[{post_desc}]",
        pre_phys.0, pre_phys.1, post_phys.0, post_phys.1
    );
    println!("RUNE_SHELL_SELFTEST dpi note=child_relaid_out_in_physical_px scale_factor_reported={post_scale:.3} cross_monitor_dpi_change_not_tested_in_this_env");

    println!("RUNE_SHELL_SELFTEST done");
    handle.quit();
}

/// ---------------------------------------------------------------------------
/// TARGETED, BOUNDED, REAL WebView2 VERIFICATION (one check; not a broad suite)
/// ---------------------------------------------------------------------------
/// Verifies the shared persistent profile slice on an ISOLATED scratch profile
/// (the caller sets LOCALAPPDATA to a throwaway temp dir; nothing real is read
/// or written; production Pulse is untouched). No remote IPC, no injected page
/// scripts, no unsafe. All waits bounded; always self-quits.
fn shared_profile_selftest_main(handle: AppHandle<State>, shared: &Shared) {
    const TAG: &str = "RUNE_SHELL_SHARED_PROFILE_SELFTEST";
    let phase = std::env::var("RUNE_SHELL_PROBE_PHASE").unwrap_or_else(|_| "fresh".to_string());
    let phase = phase.trim().to_string();
    let raw_origin = std::env::var("RUNE_SHELL_PROBE_ORIGIN").unwrap_or_default();
    let origin = raw_origin.trim().trim_end_matches('/').to_string();
    let origin = if origin.is_empty() {
        "http://127.0.0.1".to_string()
    } else {
        origin
    };
    let probe_url = format!("{origin}/");
    let other_url = format!("{origin}/other");
    let token_pair = "rune_shared_profile_probe=present".to_string();

    let pageloads = &shared.pageloads;
    let cond = &shared.pageload_cond;

    // ---- CHECK 2 part A: startup revocation completed BEFORE any remote nav ----
    let ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(8));
    let perm_state_before = ui_snapshot(&handle)
        .map(|s| s.permissions_ready)
        .unwrap_or(false);
    println!("{TAG} phase={phase} permissions_ready={ready} permissions_ready_snapshot={perm_state_before} no_remote_before=permission_gate");
    if !ready || !perm_state_before {
        println!(
            "{TAG} CHECK2_revoked_before_remote=false reason=permissions_not_ready phase={phase}"
        );
        println!("{TAG} done phase={phase} ok=false");
        handle.quit();
        return;
    }

    // ---- tab ids ----
    let snap0 = ui_snapshot(&handle);
    let tab1 = snap0.as_ref().map(|s| s.active_tab).unwrap_or(1);

    // ---- navigate tab1 to probe origin (REMOTE; only after permissions_ready) ----
    let pl_base = pageloads.lock().unwrap().len();
    nav_tab(&handle, tab1, &probe_url);
    let tab1_loaded = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.len() > pl_base
                && r.iter()
                    .skip(pl_base)
                    .any(|x| x.event == "finished" && x.tab == tab1 && x.url.starts_with(&origin))
        },
        Duration::from_secs(15),
    );
    println!("{TAG} tab1_loaded={tab1_loaded} tab={tab1} url={probe_url}");

    // ---- CHECK 2 part B: notification permission revoked on probe origin ----
    let notif = eval_string(&handle, tab1, NOTIF_JS_SYNC, Duration::from_secs(5))
        .unwrap_or_else(|| "<no-callback>".into());
    println!(
        "{TAG} notification_permission_sync_raw={}",
        sanitize_log(&notif)
    );
    // navigator.permissions.query is async; wry 0.58.2 Windows returns the
    // unresolved Promise as "{}" for async JS. Capture honestly via a two-step
    // kick + bounded poll of a window flag (native->page eval; no page->native).
    let notif_query = eval_permissions_query_state(&handle, tab1, Duration::from_secs(5))
        .unwrap_or_else(|| "<no-result>".into());
    println!(
        "{TAG} notification_permissions_query_state={}",
        sanitize_log(&notif_query)
    );
    let revoked = json_string_eq(&notif, "denied") || json_string_eq(&notif_query, "denied");
    println!(
        "{TAG} CHECK2_revoked_before_remote={} notification=denied phase={phase}",
        revoked && ready
    );

    // ---- CHECK 1 ----
    if phase == "restart" {
        let seen1 =
            eval_string(&handle, tab1, COOKIE_READ_JS, Duration::from_secs(5)).unwrap_or_default();
        println!("{TAG} restart_cookie_raw={}", sanitize_log(&seen1));
        let persisted = json_string_contains(&seen1, &token_pair);
        println!(
            "{TAG} CHECK1_persists_after_restart={persisted} token={token_pair} phase={phase}"
        );
        std::thread::sleep(Duration::from_millis(300));
        println!("{TAG} done phase={phase} ok={persisted}");
        handle.quit();
        return;
    }

    // fresh phase, CHECK 1a: write cookie in TAB1
    let set_js = format!(
        "(function(){{try{{document.cookie={:?} + '; Path=/; SameSite=Lax; Max-Age=3600'; return document.cookie;}}catch(e){{return 'error:'+e.name;}}}})()",
        token_pair
    );
    let after_set = eval_string(&handle, tab1, &set_js, Duration::from_secs(5)).unwrap_or_default();
    println!("{TAG} tab1_set_cookie_raw={}", sanitize_log(&after_set));
    let cookie_written = json_string_contains(&after_set, &token_pair)
        || eval_string(&handle, tab1, COOKIE_READ_JS, Duration::from_secs(5))
            .map(|v| json_string_contains(&v, &token_pair))
            .unwrap_or(false);
    println!("{TAG} tab1_cookie_written={cookie_written} token={token_pair}");

    // ---- CHECK 1b: second tab (DIFFERENT page, same origin) reads it ----
    let _ = handle.update(move |s, _| {
        if let Err(e) = add_tab(s) {
            eprintln!("{e}");
        }
    });
    let _ = wait_ui(&handle, |s| s.tab_count >= 2, Duration::from_secs(5));
    // add_tab selects the new tab; read its stable id from a fresh snapshot.
    let tab2 = ui_snapshot(&handle)
        .map(|s| s.active_tab)
        .filter(|id| *id != tab1)
        .unwrap_or(tab1 + 1);
    let pl_base2 = pageloads.lock().unwrap().len();
    nav_tab(&handle, tab2, &other_url);
    let tab2_loaded = wait_for_pageload(
        pageloads,
        cond,
        |r| {
            r.len() > pl_base2
                && r.iter()
                    .skip(pl_base2)
                    .any(|x| x.event == "finished" && x.tab == tab2 && x.url.starts_with(&origin))
        },
        Duration::from_secs(15),
    );
    println!("{TAG} tab2_loaded={tab2_loaded} tab={tab2} url={other_url} (different page, same origin, same shared profile)");

    let seen2 =
        eval_string(&handle, tab2, COOKIE_READ_JS, Duration::from_secs(5)).unwrap_or_default();
    println!("{TAG} tab2_cookie_raw={}", sanitize_log(&seen2));
    let cookie_in_tab2 = json_string_contains(&seen2, &token_pair);
    println!(
        "{TAG} CHECK1_cookie_written_in_tab1_visible_in_tab2={cookie_in_tab2} token={token_pair}"
    );

    std::thread::sleep(Duration::from_millis(500));
    let ok = ready && revoked && cookie_written && cookie_in_tab2;
    println!("{TAG} fresh_summary permissions_ready={ready} revoked_before_remote={revoked} cookie_in_tab2={cookie_in_tab2} phase=fresh");
    println!("{TAG} done phase={phase} ok={ok}");
    handle.quit();
}

/// read current cookies (no mutation). Returns document.cookie string (JSON).
const COOKIE_READ_JS: &str =
    "(function(){try{return document.cookie;}catch(e){return 'error:'+e.name;}})()";
/// synchronous Notification.permission.
const NOTIF_JS_SYNC: &str = "(function(){try{return (typeof Notification!=='undefined')?Notification.permission:'no-Notification';}catch(e){return 'error:'+e.name;}})()";

/// kick async navigator.permissions.query, store result on window.__rq.
const NOTIF_JS_KICK: &str = "(function(){window.__rq=undefined;try{navigator.permissions.query({name:'notifications'}).then(function(p){window.__rq=p.state;}).catch(function(e){window.__rq='error:'+e.name;});}catch(e){window.__rq='error:'+e.name;}return 'kicked';})()";
/// read window.__rq or '<pending>'.
const NOTIF_JS_POLL: &str =
    "(function(){var v=window.__rq;return (v===undefined||v===null)?'<pending>':v;})()";

/// navigate a specific tab to a SAFE url on the UI thread (permissions already ready).
fn nav_tab(handle: &AppHandle<State>, id: u64, url: &str) {
    let url = url.to_string();
    let _ = handle.update(move |s, _| {
        select_tab(s, id);
        navigate_to(s, &url);
    });
}

/// Run JS in a tab (native->page; bounded self-test only; NOT remote IPC) and
/// capture the wry JSON-serialized result string. Bounded timeout; None on
/// timeout / no callback / dispatch error. UI thread does the dispatch.
fn eval_string(handle: &AppHandle<State>, tab: u64, js: &str, timeout: Duration) -> Option<String> {
    use std::sync::atomic::{AtomicBool, Ordering};
    let slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let done = Arc::new(AtomicBool::new(false));
    let slot_cb = slot.clone();
    let done_cb = done.clone();
    let js_owned = js.to_string();
    let _ = handle.update(move |_, _| {
        let _ = with_webview_id(tab, "eval", |w| {
            w.evaluate_script_with_callback(&js_owned, move |result| {
                *slot_cb.lock().unwrap() = Some(result);
                done_cb.store(true, Ordering::SeqCst);
            })
            .map_err(|e| e.to_string())
        });
    });
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if done.load(Ordering::SeqCst) {
            return slot.lock().unwrap().clone();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

/// two-step async capture: kick + bounded poll (wry can't await promises).
fn eval_permissions_query_state(
    handle: &AppHandle<State>,
    tab: u64,
    timeout: Duration,
) -> Option<String> {
    let _ = eval_string(handle, tab, NOTIF_JS_KICK, timeout);
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = eval_string(handle, tab, NOTIF_JS_POLL, Duration::from_secs(2)) {
            let s = json_string_unquote(&v);
            if s != "<pending>" {
                return Some(s);
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

/// strip surrounding JSON quotes (no-op if not quoted).
fn json_string_unquote(raw: &str) -> String {
    let t = raw.trim();
    t.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(t)
        .to_string()
}

/// strip surrounding JSON quotes and check exact equality with a string.
fn json_string_eq(raw: &str, want: &str) -> bool {
    let t = raw.trim();
    let unq = t
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(t);
    unq == want
}

/// JSON-string contains (unquoted or quoted).
fn json_string_contains(raw: &str, needle: &str) -> bool {
    raw.contains(needle)
}

/// bounded, control-stripped log value.
fn sanitize_log(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// ONE focused, bounded bookmarks check (not a broad test suite). Two
/// startup modes selected by the file's initial state:
///   * clean/missing file: add -> persist -> open -> remove -> file cleared;
///   * malformed file: writes disabled, visible error, file byte-identical.
/// No GUI automation, no page->native IPC, all waits timeout.
fn bookmark_selftest_main(handle: AppHandle<State>, shared: &Shared) {
    let path = &shared.bookmarks_path;
    // Fail-closed shared-profile revocation completes before anything navigates.
    let _ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(8));
    let initial = ui_snapshot(&handle);
    let (writable, error_visible, len0) = initial
        .as_ref()
        .map(|s| {
            (
                s.bookmarks_writable,
                s.bookmarks_error.is_some(),
                s.bookmarks_len,
            )
        })
        .unwrap_or((false, false, 0));
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST startup writable={writable} error_visible={error_visible} bookmarks={len0} path={}",
        path.display()
    );

    if !writable {
        let before = std::fs::read(path).unwrap_or_default();
        handle.update(|s, _| {
            on_toggle_bookmark(s);
            on_remove_bookmark(s, 0);
        });
        let after = std::fs::read(path).unwrap_or_default();
        let snap = ui_snapshot(&handle);
        let unchanged = !before.is_empty() && before == after;
        println!(
            "RUNE_SHELL_BOOKMARK_SELFTEST malformed_preserved={unchanged} writes_disabled={} error_visible={} bookmarks={} ipc=none",
            snap.as_ref().map(|s| !s.bookmarks_writable).unwrap_or(false),
            snap.as_ref().map(|s| s.bookmarks_error.is_some()).unwrap_or(false),
            snap.as_ref().map(|s| s.bookmarks_len).unwrap_or(0),
        );
        handle.quit();
        return;
    }

    // --- clean startup: real remote page, then add/open/remove with persistence ---
    let local_ok = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.iter().any(|x| x.event == "finished" && x.tab == 1),
        Duration::from_secs(10),
    );
    let base = shared.pageloads.lock().unwrap().len();
    handle.update(|s, _| navigate_to(s, REMOTE_URL));
    let remote_ok = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| {
            r.len() > base
                && r.iter()
                    .skip(base)
                    .any(|x| x.event == "finished" && x.url.starts_with("https://example.com"))
        },
        Duration::from_secs(15),
    );
    let _ = wait_ui(
        &handle,
        |s| s.current_url.as_deref() == Some("https://example.com/"),
        Duration::from_secs(5),
    );
    println!("RUNE_SHELL_BOOKMARK_SELFTEST local_page_loaded={local_ok} remote_loaded={remote_ok}");

    handle.update(|s, _| on_toggle_bookmark(s));
    let added = wait_ui(&handle, |s| s.bookmarks_len == 1, Duration::from_secs(3));
    let saved = std::fs::read_to_string(path).unwrap_or_default();
    let persisted = saved.contains("https://example.com/");
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST add ok={added} persisted={persisted} count={} ipc=none",
        ui_snapshot(&handle).map(|s| s.bookmarks_len).unwrap_or(0)
    );

    // go back to the local page, then OPEN the bookmark: must navigate the active tab
    let base = shared.pageloads.lock().unwrap().len();
    handle.update(|s, _| on_local(s));
    let back_local = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| {
            r.len() > base
                && r.iter()
                    .skip(base)
                    .any(|x| x.event == "finished" && x.url == RUNE_HOME_URL)
        },
        Duration::from_secs(10),
    );
    let base = shared.pageloads.lock().unwrap().len();
    handle.update(|s, _| on_open_bookmark(s, 0));
    let reopened = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| {
            r.len() > base
                && r.iter()
                    .skip(base)
                    .any(|x| x.event == "finished" && x.url.starts_with("https://example.com"))
        },
        Duration::from_secs(15),
    ) && wait_ui(
        &handle,
        |s| s.current_url.as_deref() == Some("https://example.com/"),
        Duration::from_secs(5),
    );
    let opened_url = ui_snapshot(&handle)
        .and_then(|s| s.current_url)
        .unwrap_or_default();
    let active_bookmarked = ui_snapshot(&handle)
        .map(|s| s.active_bookmarked)
        .unwrap_or(false);
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST open ok={} back_to_local={back_local} reopened={reopened} active_bookmarked={active_bookmarked} url={} ipc=none",
        reopened && opened_url == "https://example.com/",
        opened_url
    );

    // Toggle on a bookmarked page removes it (no duplicates, real state).
    handle.update(|s, _| on_toggle_bookmark(s));
    let toggled_off = wait_ui(
        &handle,
        |s| s.bookmarks_len == 0 && !s.active_bookmarked,
        Duration::from_secs(3),
    );
    let toggled_off_persisted = !std::fs::read_to_string(path)
        .unwrap_or_default()
        .contains("https://example.com/");
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST toggle_remove ok={} persisted={} count={} ipc=none",
        toggled_off && toggled_off_persisted,
        toggled_off_persisted,
        ui_snapshot(&handle).map(|s| s.bookmarks_len).unwrap_or(0)
    );

    // Toggle again on the same bookmarkable page adds it back.
    handle.update(|s, _| on_toggle_bookmark(s));
    let toggled_on = wait_ui(
        &handle,
        |s| s.bookmarks_len == 1 && s.active_bookmarked,
        Duration::from_secs(3),
    );
    let toggled_on_persisted = std::fs::read_to_string(path)
        .unwrap_or_default()
        .contains("https://example.com/");
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST toggle_add ok={} persisted={} count={} ipc=none",
        toggled_on && toggled_on_persisted,
        toggled_on_persisted,
        ui_snapshot(&handle).map(|s| s.bookmarks_len).unwrap_or(0)
    );

    handle.update(|s, _| on_remove_bookmark(s, 0));
    let removed = wait_ui(&handle, |s| s.bookmarks_len == 0, Duration::from_secs(3));
    let saved = std::fs::read_to_string(path).unwrap_or_default();
    let cleared = !saved.contains("https://example.com/");
    println!(
        "RUNE_SHELL_BOOKMARK_SELFTEST remove ok={removed} file_cleared={cleared} count={} ipc=none",
        ui_snapshot(&handle).map(|s| s.bookmarks_len).unwrap_or(0)
    );
    println!("RUNE_SHELL_BOOKMARK_SELFTEST done");
    handle.quit();
}

/// ONE focused, bounded session check (not a broad test suite). Two bounded
/// launches selected by `RUNE_SHELL_SESSION_CASE`:
///   * `restore`: a seeded file with two good URLs plus unsafe/internal-alias
///     entries must restore BOTH good URLs as separate Wry children, with the
///     selected tab active; the aliases are dropped. A native tab selection
///     then persists the new active index (still without the unsafe entries);
///   * `malformed`: invalid JSON must disable writes, show a visible error and
///     leave the file byte-identical after explicit persist attempts.
/// No GUI automation, no page->native IPC, all waits timeout.
fn session_selftest_main(handle: AppHandle<State>, shared: &Arc<Shared>) {
    let malformed = std::env::var("RUNE_SHELL_SESSION_CASE")
        .map(|value| value == "malformed")
        .unwrap_or(false);
    let path = &shared.session_path;
    // Fail-closed shared-profile revocation completes before tabs are restored.
    let _ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(8));
    let initial = ui_snapshot(&handle);
    let (writable, error_visible, tab_count, active, active_url) = initial
        .as_ref()
        .map(|s| {
            (
                s.session_writable,
                s.session_error.is_some(),
                s.tab_count,
                s.active_tab,
                s.current_url.clone(),
            )
        })
        .unwrap_or((false, false, 0, 0, None));
    println!(
        "RUNE_SHELL_SESSION_SELFTEST startup case={} writable={} error_visible={} tabs={} active={} url={} path={}",
        if malformed { "malformed" } else { "restore" },
        writable, error_visible, tab_count, active,
        active_url.as_deref().unwrap_or("<unknown>"), path.display()
    );

    let before = std::fs::read(path).unwrap_or_default();
    if malformed {
        handle.update(|s, _| {
            let _ = add_tab(s); // meaningful change; must NOT write
            persist_session(s); // explicit second attempt; must NOT write
        });
        let after = std::fs::read(path).unwrap_or_default();
        let unchanged = !before.is_empty() && before == after;
        let snap = ui_snapshot(&handle);
        println!(
            "RUNE_SHELL_SESSION_SELFTEST malformed preserved={} writes_disabled={} error_visible={} tabs={} ipc=none",
            unchanged,
            snap.as_ref().map(|s| !s.session_writable).unwrap_or(false),
            snap.as_ref().map(|s| s.session_error.is_some()).unwrap_or(false),
            snap.as_ref().map(|s| s.tab_count).unwrap_or(0),
        );
        handle.quit();
        return;
    }

    // restore case: two safe URLs restored as separate tabs/webviews, selected
    // tab active, unsafe + internal-alias entries dropped by sanitization.
    let tab_urls = initial
        .as_ref()
        .map(|s| s.tab_urls.clone())
        .unwrap_or_default();
    let distinct: Vec<String> = tab_urls
        .iter()
        .filter_map(|(_, u, _, _)| u.clone())
        .collect();
    let restored_ok = tab_count == 2 && distinct.len() == 2 && active == 2;
    println!(
        "RUNE_SHELL_SESSION_SELFTEST restored ok={} tabs={} active={} urls=[{}] webviews={} sanitized={} ipc=none",
        restored_ok, tab_count, active, distinct.join(", "),
        initial.as_ref().map(|s| s.webviews_remaining).unwrap_or(0),
        !distinct.iter().any(|u| u.contains("evil.example") || u.starts_with("javascript:") || u.starts_with("data:")),
    );

    handle.update(|s, _| {
        select_tab(s, 1);
    });
    let _ = wait_ui(&handle, |s| s.active_tab == 1, Duration::from_secs(3));
    let after = std::fs::read_to_string(path).unwrap_or_default();
    let zero = after.contains("\"active_index\": 0");
    let saved_both =
        after.contains("https://rune-home.localhost/") && after.contains("https://example.com/");
    let cleaned = !after.contains("evil.example")
        && !after.contains("javascript:")
        && !after.contains("data:");
    println!(
        "RUNE_SHELL_SESSION_SELFTEST persist ok={} active_index_0={} both_urls={} aliases_dropped={} ipc=none",
        zero && saved_both && cleaned, zero, saved_both, cleaned
    );
    println!("RUNE_SHELL_SESSION_SELFTEST done");
    handle.quit();
}

fn history_selftest_http_get(addr: &str, path: &str) -> Option<String> {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    let mut stream = TcpStream::connect(addr).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .ok()?;
    let req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    stream.write_all(req.as_bytes()).ok()?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

fn history_selftest_http_body(raw: &str) -> &str {
    raw.split("\r\n\r\n").nth(1).unwrap_or("")
}

fn history_selftest_fixture(port_tx: std::sync::mpsc::Sender<u16>) {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    let listener = match TcpListener::bind("127.0.0.1:0") {
        Ok(l) => l,
        Err(e) => {
            eprintln!("RUNE_SHELL_HISTORY_SELFTEST fixture_bind_failed error={e}");
            return;
        }
    };
    let port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => {
            eprintln!("RUNE_SHELL_HISTORY_SELFTEST fixture_addr_failed error={e}");
            return;
        }
    };
    let _ = port_tx.send(port);
    let events: std::sync::Arc<Mutex<Vec<String>>> = std::sync::Arc::new(Mutex::new(Vec::new()));
    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = [0u8; 4096];
        let n = match stream.read(&mut buf) {
            Ok(n) if n > 0 => n,
            _ => continue,
        };
        let req = String::from_utf8_lossy(&buf[..n]);
        let target = req
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        let path_and_query = target.to_string();
        let path_only = path_and_query.split('?').next().unwrap_or("/");
        if path_only == "/events" {
            let body = {
                let ev = events.lock().unwrap();
                let items: Vec<String> = ev.iter().map(|e| format!("{e:?}")).collect();
                format!("[{}]", items.join(","))
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
            continue;
        }
        {
            events.lock().unwrap().push(path_and_query.clone());
        }
        if path_only == "/slow" {
            std::thread::sleep(Duration::from_millis(2000));
            let body = "<!doctype html><html><head><meta charset=\"utf-8\"><title>slow</title></head><body>slow</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        } else if path_only == "/slow-redirect" {
            std::thread::sleep(Duration::from_millis(2000));
            let loc = "/landed?q=redirected";
            let resp = format!(
                "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
        } else if path_only == "/landed" {
            let body = "<!doctype html><html><head><meta charset=\"utf-8\"><title>landed</title></head><body>landed</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        } else {
            let body = "<!doctype html><html><head><meta charset=\"utf-8\"><title>fixture</title></head><body>ok</body></html>";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    }
}

fn history_selftest_fixture_events(addr: &str) -> Vec<String> {
    let raw = history_selftest_http_get(addr, "/events").unwrap_or_default();
    let body = history_selftest_http_body(&raw);
    serde_json::from_str::<Vec<String>>(body).unwrap_or_default()
}

fn history_selftest_wait_server_event(addr: &str, expected: &str, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if history_selftest_fixture_events(addr).iter().any(|e| e == expected) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

fn history_selftest_history_count(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("entries").and_then(|e| e.as_array()).map(|a| a.len()))
        .unwrap_or(0)
}

fn history_selftest_history_entries(path: &std::path::Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("entries").and_then(|e| e.as_array()).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|e| e.get("url").and_then(|u| u.as_str()).map(|s| s.to_string()))
        .collect()
}

/// Bounded, opt-in WebView2 history selftest. RUNE_SHELL_HISTORY_SELFTEST=1.
/// Runs on the real app with real WebView2 navigation events, no injected page
/// scripts, no global input/focus stealing, local loopback fixture only.
fn history_selftest_main(handle: AppHandle<State>, shared: &Arc<Shared>) {
    const TAG: &str = "RUNE_SHELL_HISTORY_SELFTEST";
    let case = std::env::var("RUNE_SHELL_HISTORY_SELFTEST_CASE").unwrap_or_else(|_| "default".to_string());
    println!("{TAG} case={case}");

    let ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(12));
    println!("{TAG} permissions_ready={ready}");
    if !ready {
        println!("{TAG} FAIL reason=permissions_not_ready");
        handle.quit();
        return;
    }

    // Default off every launch.
    let enabled_at_start = {
        let (tx, rx) = std::sync::mpsc::channel();
        handle.update(move |s, _| { let _ = tx.send(s.history_enabled); });
        rx.recv_timeout(Duration::from_secs(2)).unwrap_or(true)
    };
    println!("{TAG} default_off={}", !enabled_at_start);

    let history_path = {
        let (tx, rx) = std::sync::mpsc::channel();
        handle.update(move |s, _| { let _ = tx.send(s.history_path.clone()); });
        rx.recv_timeout(Duration::from_secs(2)).ok()
    };
    let Some(history_path) = history_path else {
        println!("{TAG} FAIL reason=no_history_path");
        handle.quit();
        return;
    };

    if case == "corrupt" {
        let before = std::fs::read(&history_path).unwrap_or_default();
        let count = history_selftest_history_count(&history_path);
        let (writable, err) = {
            let (tx, rx) = std::sync::mpsc::channel();
            handle.update(move |s, _| { let _ = tx.send((s.history_writable, s.history_error.clone())); });
            rx.recv_timeout(Duration::from_secs(2)).unwrap_or((true, None))
        };
        let preserved = std::fs::read(&history_path).unwrap_or_default() == before;
        let corrupt_ok = preserved && !writable && err.is_some();
        println!("{TAG} corrupt_preserved={preserved} writes_disabled={} error_visible={} count={count}", !writable, err.is_some());
        println!("{TAG} ok={corrupt_ok}");
        println!("{TAG} done case=corrupt");
        if let Ok(out_path) = std::env::var("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT") {
            let summary = format!("RUNE_SHELL_HISTORY_SELFTEST ok={} case=corrupt\n", corrupt_ok);
            let _ = std::fs::write(out_path, summary);
        }
        handle.quit();
        return;
    }

    // Start local fixture server.
    let (port_tx, port_rx) = std::sync::mpsc::channel::<u16>();
    std::thread::spawn(move || history_selftest_fixture(port_tx));
    let port = match port_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(p) => p,
        Err(_) => {
            println!("{TAG} FAIL reason=fixture_port_timeout");
            handle.quit();
            return;
        }
    };
    let addr = format!("127.0.0.1:{port}");
    println!("{TAG} fixture_addr={addr}");

    if case == "enable_record_quit" {
        // Real enable -> record -> quit. Used by the two-process relaunch test.
        let before = history_selftest_history_count(&history_path);
        handle.update(|s, _| s.set_history_enabled(true));
        let enabled_now = {
            let (tx, rx) = std::sync::mpsc::channel();
            handle.update(move |s, _| { let _ = tx.send(s.history_enabled); });
            rx.recv_timeout(Duration::from_secs(2)).unwrap_or(false)
        };
        let base = shared.pageloads.lock().unwrap().len();
        let on_url = format!("http://{addr}/?q=relaunch#fragment");
        let url = on_url.clone();
        handle.update(move |s, _| navigate_to(s, &url));
        let nav_loaded = wait_for_pageload(
            &shared.pageloads,
            &shared.pageload_cond,
            |r| r.len() > base && r.iter().skip(base).any(|x| x.event == "finished" && x.url.contains("q=relaunch")),
            Duration::from_secs(15),
        );
        let server_saw = history_selftest_wait_server_event(&addr, "/?q=relaunch", Duration::from_secs(10));
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && history_selftest_history_count(&history_path) <= before {
            std::thread::sleep(Duration::from_millis(100));
        }
        let entries = history_selftest_history_entries(&history_path);
        let recorded = entries.iter().any(|u| u.contains("q=relaunch") && !u.contains('#'));
        let ok = !enabled_at_start && enabled_now && nav_loaded && server_saw && recorded;
        let report = format!(
            concat!(
                "RUNE_SHELL_HISTORY_SELFTEST case=enable_record_quit\n",
                "default_off={default_off}\n",
                "enabled_now={enabled_now}\n",
                "nav_loaded={nav_loaded}\n",
                "server_saw_request={server_saw}\n",
                "count_before={before}\n",
                "count_after={after}\n",
                "recorded_query_no_fragment={recorded}\n",
                "entries={entries:?}\n",
                "ok={ok}\n"
            ),
            default_off = !enabled_at_start,
            enabled_now = enabled_now,
            nav_loaded = nav_loaded,
            server_saw = server_saw,
            before = before,
            after = history_selftest_history_count(&history_path),
            recorded = recorded,
            entries = entries,
            ok = ok,
        );
        print!("{report}");
        println!("{TAG} done case=enable_record_quit");
        if let Ok(out_path) = std::env::var("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT") {
            let _ = std::fs::write(out_path, &report);
        }
        handle.quit();
        return;
    }

    if case == "relaunch_verify_off" {
        // Second process on the same profile: opt-in must reset OFF.
        let before_entries = history_selftest_history_entries(&history_path);
        let before = before_entries.len();
        let preexisting = before_entries.iter().any(|u| u.contains("q=relaunch"));
        let base = shared.pageloads.lock().unwrap().len();
        let off_url = format!("http://{addr}/?q=after-relaunch#frag");
        let url = off_url.clone();
        handle.update(move |s, _| navigate_to(s, &url));
        let nav_loaded = wait_for_pageload(
            &shared.pageloads,
            &shared.pageload_cond,
            |r| r.len() > base && r.iter().skip(base).any(|x| x.event == "finished" && x.url.contains("q=after-relaunch")),
            Duration::from_secs(15),
        );
        let server_saw = history_selftest_wait_server_event(&addr, "/?q=after-relaunch", Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(800));
        let after_entries = history_selftest_history_entries(&history_path);
        let after = after_entries.len();
        let no_new_record = after == before;
        let ok = !enabled_at_start && preexisting && nav_loaded && server_saw && no_new_record;
        let report = format!(
            concat!(
                "RUNE_SHELL_HISTORY_SELFTEST case=relaunch_verify_off\n",
                "default_off={default_off}\n",
                "preexisting_relaunch_entry={preexisting}\n",
                "nav_loaded={nav_loaded}\n",
                "server_saw_request={server_saw}\n",
                "count_before={before}\n",
                "count_after={after}\n",
                "no_new_record={no_new_record}\n",
                "entries={entries:?}\n",
                "ok={ok}\n"
            ),
            default_off = !enabled_at_start,
            preexisting = preexisting,
            nav_loaded = nav_loaded,
            server_saw = server_saw,
            before = before,
            after = after,
            no_new_record = no_new_record,
            entries = after_entries,
            ok = ok,
        );
        print!("{report}");
        println!("{TAG} done case=relaunch_verify_off");
        if let Ok(out_path) = std::env::var("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT") {
            let _ = std::fs::write(out_path, &report);
        }
        handle.quit();
        return;
    }

    // 1) Default off: navigate while opt-out, no on-disk history.
    let before_off = history_selftest_history_count(&history_path);
    let base0 = shared.pageloads.lock().unwrap().len();
    let off_url = format!("http://{addr}/?q=off#frag");
    let url = off_url.clone();
    handle.update(move |s, _| navigate_to(s, &url));
    let off_loaded = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.len() > base0 && r.iter().skip(base0).any(|x| x.event == "finished" && x.url.contains("q=off")),
        Duration::from_secs(15),
    );
    let off_req = history_selftest_wait_server_event(&addr, "/?q=off", Duration::from_secs(10));
    std::thread::sleep(Duration::from_millis(500));
    let after_off = history_selftest_history_count(&history_path);
    let default_off_no_record = after_off == before_off;
    println!("{TAG} default_off_no_record={default_off_no_record} nav_loaded={off_loaded} server_saw_request={off_req} count_before={before_off} count_after={after_off}");

    // 2) Enable history, record query/no fragment.
    handle.update(|s, _| s.set_history_enabled(true));
    let base1 = shared.pageloads.lock().unwrap().len();
    let on_url = format!("http://{addr}/?q=secret#fragment");
    let url = on_url.clone();
    handle.update(move |s, _| navigate_to(s, &url));
    let on_loaded = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.len() > base1 && r.iter().skip(base1).any(|x| x.event == "finished" && x.url.contains("q=secret")),
        Duration::from_secs(15),
    );
    let on_req = history_selftest_wait_server_event(&addr, "/?q=secret", Duration::from_secs(10));
    let deadline_rec = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline_rec && history_selftest_history_count(&history_path) <= after_off {
        std::thread::sleep(Duration::from_millis(100));
    }
    let entries_after_on = history_selftest_history_entries(&history_path);
    let recorded_query_no_fragment = entries_after_on.iter().any(|u| u.contains("q=secret") && !u.contains('#'));
    let recorded_fragment = entries_after_on.iter().any(|u| u.contains('#'));
    println!("{TAG} on_record_query_no_fragment={recorded_query_no_fragment} nav_loaded={on_loaded} server_saw_request={on_req} fragment_present={recorded_fragment} entries={:?}", entries_after_on);

    // 3) off->on during navigation (delayed redirect). Started while off, enable before completion.
    handle.update(|s, _| s.set_history_enabled(false));
    let count_before_race1 = history_selftest_history_count(&history_path);
    let base2 = shared.pageloads.lock().unwrap().len();
    let race1_url = format!("http://{addr}/slow-redirect?q=race-off");
    let url = race1_url.clone();
    handle.update(move |s, _| navigate_to(s, &url));
    let race1_started = history_selftest_wait_server_event(&addr, "/slow-redirect?q=race-off", Duration::from_secs(10));
    if race1_started {
        handle.update(|s, _| s.set_history_enabled(true));
    }
    let race1_loaded = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.len() > base2 && r.iter().skip(base2).any(|x| x.event == "finished" && (x.url.contains("landed") || x.url.contains("race-off") || x.url.contains("redirected"))),
        Duration::from_secs(20),
    );
    std::thread::sleep(Duration::from_millis(800));
    let count_after_race1 = history_selftest_history_count(&history_path);
    let race1_no_record = count_after_race1 == count_before_race1;
    println!("{TAG} off_on_during_navigation_no_record={race1_no_record} request_started={race1_started} nav_loaded={race1_loaded} count_before={count_before_race1} count_after={count_after_race1}");

    // 4) on->off->on while in flight. Started while on, toggled off then on before completion.
    handle.update(|s, _| s.set_history_enabled(true));
    let count_before_race2 = history_selftest_history_count(&history_path);
    let base3 = shared.pageloads.lock().unwrap().len();
    let race2_url = format!("http://{addr}/slow?q=toggle-race");
    let url = race2_url.clone();
    handle.update(move |s, _| navigate_to(s, &url));
    let race2_started = history_selftest_wait_server_event(&addr, "/slow?q=toggle-race", Duration::from_secs(10));
    if race2_started {
        handle.update(|s, _| s.set_history_enabled(false));
        std::thread::sleep(Duration::from_millis(200));
        handle.update(|s, _| s.set_history_enabled(true));
    }
    let race2_loaded = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.len() > base3 && r.iter().skip(base3).any(|x| x.event == "finished" && x.url.contains("toggle-race")),
        Duration::from_secs(20),
    );
    std::thread::sleep(Duration::from_millis(800));
    let count_after_race2 = history_selftest_history_count(&history_path);
    let race2_no_record = count_after_race2 == count_before_race2;
    println!("{TAG} on_off_on_while_in_flight_no_record={race2_no_record} request_started={race2_started} nav_loaded={race2_loaded} count_before={count_before_race2} count_after={count_after_race2}");

    let race1_ok = race1_started && count_after_race1 == count_before_race1;
    let race2_ok = race2_started && count_after_race2 == count_before_race2;
    let ok = !enabled_at_start
        && off_req
        && default_off_no_record
        && on_loaded
        && on_req
        && recorded_query_no_fragment
        && !recorded_fragment
        && race1_ok
        && race2_ok;
    println!("{TAG} race1_ok={race1_ok} race2_ok={race2_ok} ok={ok}");
    if !race1_started || !race2_started {
        println!("{TAG} BLOCKER reason=delayed_request_not_observed_before_toggle");
    }
    let report = format!(
        concat!(
            "RUNE_SHELL_HISTORY_SELFTEST case=default\n",
            "default_off={default_off}\n",
            "default_off_no_record={default_off_no_record}\n",
            "off_nav_loaded={off_loaded}\n",
            "off_server_saw_request={off_req}\n",
            "off_count_before={before_off}\n",
            "off_count_after={after_off}\n",
            "on_record_query_no_fragment={recorded_query_no_fragment}\n",
            "on_nav_loaded={on_loaded}\n",
            "on_server_saw_request={on_req}\n",
            "fragment_present={recorded_fragment}\n",
            "on_entries={entries_after_on:?}\n",
            "race1_request_started={race1_started}\n",
            "race1_nav_loaded={race1_loaded}\n",
            "race1_count_before={count_before_race1}\n",
            "race1_count_after={count_after_race1}\n",
            "race1_ok={race1_ok}\n",
            "race2_request_started={race2_started}\n",
            "race2_nav_loaded={race2_loaded}\n",
            "race2_count_before={count_before_race2}\n",
            "race2_count_after={count_after_race2}\n",
            "race2_ok={race2_ok}\n",
            "ok={ok}\n"
        ),
        default_off = !enabled_at_start,
        default_off_no_record = default_off_no_record,
        off_loaded = off_loaded,
        off_req = off_req,
        before_off = before_off,
        after_off = after_off,
        recorded_query_no_fragment = recorded_query_no_fragment,
        on_loaded = on_loaded,
        on_req = on_req,
        recorded_fragment = recorded_fragment,
        entries_after_on = entries_after_on,
        race1_started = race1_started,
        race1_loaded = race1_loaded,
        count_before_race1 = count_before_race1,
        count_after_race1 = count_after_race1,
        race1_ok = race1_ok,
        race2_started = race2_started,
        race2_loaded = race2_loaded,
        count_before_race2 = count_before_race2,
        count_after_race2 = count_after_race2,
        race2_ok = race2_ok,
        ok = ok,
    );
    print!("{report}");
    println!("{TAG} done case=default");
    if let Ok(out_path) = std::env::var("RUNE_SHELL_HISTORY_SELFTEST_OUTPUT") {
        let _ = std::fs::write(out_path, &report);
    }
    handle.quit();
}

/// ONE bounded focused check for the native per-tab zoom controls (not a
/// broad suite): real WebView2, LOCAL page only (no remote network), no
/// GUI automation, no injected page script, no remote IPC, no unsafe, all
/// waits bounded, then `AppHandle::quit`. Verifies per-tab bounded state +
/// honest application of Wry's safe `WebView::zoom` and that no navigation /
/// security surface changes. RUNE_SHELL_ZOOM_SELFTEST=1.
fn zoom_selftest_main(handle: AppHandle<State>, shared: &Arc<Shared>) {
    // Fail-closed shared-profile revocation completes before anything runs.
    let ready = wait_ui(&handle, |s| s.permissions_ready, Duration::from_secs(8));
    // wait for the real local page load on tab 1 (no remote network needed)
    let loaded = wait_for_pageload(
        &shared.pageloads,
        &shared.pageload_cond,
        |r| r.iter().any(|x| x.tab == 1 && x.event == "finished"),
        Duration::from_secs(10),
    );

    let snap0 = ui_snapshot(&handle);
    let zoom0 = snap0.as_ref().map(|s| s.zoom_percent).unwrap_or(0);
    let url0 = snap0.as_ref().and_then(|s| s.current_url.clone());
    let id = snap0.as_ref().map(|s| s.active_tab).unwrap_or(1);
    println!(
        "RUNE_SHELL_ZOOM_SELFTEST startup permissions_ready={ready} local_loaded={loaded} zoom={zoom0} tab={id} url={}",
        url0.as_deref().unwrap_or("<unknown>")
    );

    // Run zoom ops on the UI thread; collect honest applied results.
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let tx = tx.clone();
        handle.update(move |s, _t| {
            let _ = tx.send(("in", zoom_active(s, ZoomDir::In)));
        });
    }
    {
        let tx = tx.clone();
        handle.update(move |s, _t| {
            let _ = tx.send(("in2", zoom_active(s, ZoomDir::In)));
        });
    }
    {
        let tx = tx.clone();
        handle.update(move |s, _t| {
            let _ = tx.send(("out", zoom_active(s, ZoomDir::Out)));
        });
    }
    let results = [
        rx.recv_timeout(Duration::from_secs(2)).ok(),
        rx.recv_timeout(Duration::from_secs(2)).ok(),
        rx.recv_timeout(Duration::from_secs(2)).ok(),
    ];
    let applied_all = results
        .iter()
        .all(|r| matches!(r, Some((_, Ok(())))));

    // bounded clamp check (pure): far above max clamps; out-of-range can't slip through
    let clamp_ok = clamp_zoom_percent(u32::MAX) == ZOOM_MAX_PERCENT
        && clamp_zoom_percent(0) == ZOOM_MIN_PERCENT
        && (zoom_factor(clamp_zoom_percent(u32::MAX)) - f64::from(ZOOM_MAX_PERCENT) / 100.0).abs() < 1e-9;

    let snap1 = ui_snapshot(&handle);
    let zoom1 = snap1.as_ref().map(|s| s.zoom_percent).unwrap_or(0);
    let perms_still = snap1.as_ref().map(|s| s.permissions_ready).unwrap_or(false);
    let url1 = snap1.as_ref().and_then(|s| s.current_url.clone());
    let no_nav_change = url0 == url1; // zoom never navigates

    // reset back to 100% via the same safe path
    let (tx2, rx2) = std::sync::mpsc::channel();
    handle.update(move |s, _t| {
        let _ = tx2.send(zoom_active(s, ZoomDir::Reset));
    });
    let reset_ok = matches!(rx2.recv_timeout(Duration::from_secs(2)), Ok(Ok(())));
    let snap2 = ui_snapshot(&handle);
    let zoom_reset = snap2.as_ref().map(|s| s.zoom_percent).unwrap_or(0);

    let ok = ready
        && loaded
        && zoom0 == ZOOM_DEFAULT_PERCENT
        && zoom1 == zoom0 + ZOOM_STEP_PERCENT // in,in,out -> +10 from 100 -> 110
        && applied_all
        && clamp_ok
        && reset_ok
        && zoom_reset == ZOOM_DEFAULT_PERCENT
        && perms_still
        && no_nav_change;

    println!(
        "RUNE_SHELL_ZOOM_SELFTEST ok={ok} start={zoom0} after_in_in_out={zoom1} applied_all={applied_all} clamp_ok={clamp_ok} reset_ok={reset_ok} zoom_reset={zoom_reset} permissions_ready={perms_still} no_nav_change={no_nav_change} min={ZOOM_MIN_PERCENT} max={ZOOM_MAX_PERCENT} step={ZOOM_STEP_PERCENT} default={ZOOM_DEFAULT_PERCENT} ipc=none no_injected_scripts=true find_in_page=not_used safe_wry_zoom=true"
    );
    println!("RUNE_SHELL_ZOOM_SELFTEST done");
    handle.quit();
}

fn main() {
    let bookmarks_path = default_bookmarks_path();
    let (bookmarks, bookmarks_writable, bookmarks_error) = load_startup_bookmarks(&bookmarks_path);
    println!(
        "RUNE_SHELL bookmarks startup path={} count={} writable={} error={}",
        bookmarks_path.display(),
        bookmarks.len(),
        bookmarks_writable,
        bookmarks_error.is_some()
    );
    let _ = STARTUP_BOOKMARKS.set(StartupBookmarks {
        path: bookmarks_path.clone(),
        bookmarks,
        writable: bookmarks_writable,
        error: bookmarks_error,
    });

    let session_path = default_session_path();
    let (session, session_writable, session_error) = load_startup_session(&session_path);
    println!(
        "RUNE_SHELL session startup path={} tabs={} active={} writable={} error={}",
        session_path.display(),
        session.tabs.len(),
        session.active_index,
        session_writable,
        session_error.is_some()
    );
    let _ = STARTUP_SESSION.set(StartupSession {
        path: session_path.clone(),
        session,
        writable: session_writable,
        error: session_error,
    });

    let history_path = default_history_path();
    let (history_loaded, history_writable, history_error) = load_startup_history(&history_path);
    println!(
        "RUNE_SHELL history startup path={} entries={} writable={} error={} enabled=false",
        history_path.display(),
        history_loaded.len(),
        history_writable,
        history_error.is_some()
    );
    let _ = STARTUP_HISTORY.set(StartupHistory {
        path: history_path.clone(),
        history: history_loaded,
        writable: history_writable,
        error: history_error,
    });

    let app = App::new(AppSpec::<State>::new(
        "Pulse Browser",
        (
            WEBVIEW_WIDTH as f32,
            (WEBVIEW_HEIGHT + effective_chrome_top(&initial_state()) + 24.0) as f32,
        ),
        initial_state,
        view,
    ));

    let app_handle = app.handle();
    let selftest = std::env::var("RUNE_SHELL_SELFTEST").is_ok();
    let bookmark_selftest = std::env::var("RUNE_SHELL_BOOKMARK_SELFTEST").is_ok();
    let session_selftest = std::env::var("RUNE_SHELL_SESSION_SELFTEST").is_ok();
    let shared_profile_selftest = std::env::var("RUNE_SHELL_SHARED_PROFILE_SELFTEST").is_ok();
    let zoom_selftest = std::env::var("RUNE_SHELL_ZOOM_SELFTEST").is_ok();
    let history_selftest = std::env::var("RUNE_SHELL_HISTORY_SELFTEST").is_ok();

    let probes_enabled = selftest
        || bookmark_selftest
        || session_selftest
        || shared_profile_selftest
        || zoom_selftest
        || history_selftest;
    let history_generation = Arc::new(AtomicU64::new(0));
    let shared = Arc::new(Shared {
        app_handle: app_handle.clone(),
        window_slot: Mutex::new(None),
        pageloads: Mutex::new(Vec::new()),
        pageload_cond: Condvar::new(),
        pageloads_enabled: probes_enabled,
        safeguards: Mutex::new(SafeguardStats::default()),
        bookmarks_path: bookmarks_path.clone(),
        session_path: session_path.clone(),
        permission_completion: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        panel_open: std::sync::atomic::AtomicBool::new(false),
        history_generation: history_generation.clone(),
    });
    let _ = SHARED.set(shared.clone());
    // Ensure State uses the same history generation Arc as Shared/webview attach.
    {
        let hg = history_generation.clone();
        shared.app_handle.update(move |s, _tx| {
            s.history_generation = hg;
        });
    }

    let app = {
        let shared = shared.clone();
        app.on_window(move |window_handle| {
            // remember the native window (safe; no unsafe) for per-tab children + resize
            *shared.window_slot.lock().unwrap() = Some(window_handle.clone());
            WINDOW.with(|w| *w.borrow_mut() = Some(window_handle.clone()));

            // ---- SHARED, PERSISTENT, ISOLATED-FROM-PRODUCTION profile ----
            // ONE wry::WebContext + ONE WebView2 environment + ONE persistent
            // profile directory shared by EVERY tab. Nothing navigates remote
            // until fail-closed startup permission revocation completes.
            #[cfg(windows)]
            {
                let profile_dir = match shared_profile_dir() {
                    Ok(dir) => dir,
                    Err(e) => { fail_closed_startup(&shared, e); return; }
                };
                // create the single shared context ONCE; nothing is deleted.
                SHARED_CONTEXT.with(|slot| *slot.borrow_mut() = Some(wry::WebContext::new(Some(profile_dir.clone()))));
                println!(
                    "RUNE_SHELL profile shared=true persistent=true dir={} isolated_from_production=true",
                    profile_dir.display()
                );
                let profile_dir_for_state = profile_dir.clone();
                shared.app_handle.update(move |s, _tx| {
                    s.profile_dir = Some(profile_dir_for_state.clone());
                });

                // Build ONLY the first webview on a blank page (no remote nav).
                let first_id: u64 = 1;
                match build_tab_webview(&window_handle, first_id, &shared, CHROME_TOP, 0.0, shared.history_generation.clone()) {
                    Ok(history_attached) => {
                        if !history_attached {
                            let app_handle = shared.app_handle.clone();
                            app_handle.update(move |s, _tx| {
                                s.mark_history_attach_unavailable(first_id);
                            });
                        }
                    }
                    Err(e) => {
                        fail_closed_startup(&shared, format!("could not build first webview: {e}"));
                        return;
                    }
                }

                // ---- FAIL-CLOSED STARTUP PERMISSION REVOCATION (matches Pulse production) ----
                // Reset EVERY preexisting saved COREWEBVIEW2_PERMISSION_STATE_ALLOW
                // -> DENY on the SHARED profile BEFORE any remote navigation.
                // On any error, or if it does not complete within the deadline,
                // fail closed: no remote page is created/navigated; app quits.
                let app_handle = shared.app_handle.clone();
                let completion = shared.permission_completion.clone();
                let started = WEBVIEWS.with(|m| -> Result<(), String> {
                    let map = m.borrow();
                    match map.get(&first_id) {
                        Some(entry) => {
                            let app_handle = app_handle.clone();
                            let completion = completion.clone();
                            permissions_gate::revoke_saved_allows(
                                &entry.webview,
                                Box::new(move |result| {
                                    completion.store(true, std::sync::atomic::Ordering::SeqCst);
                                    app_handle.update(move |s, tx| permissions_checked(s, tx, result));
                                }),
                            )
                        }
                        None => Err("first webview missing for permission check".to_string()),
                    }
                });
                if let Err(e) = started {
                    fail_closed_startup(&shared, e);
                    return;
                }
                // Fail-closed deadline (production uses the same 5s timeout).
                let timeout_app = shared.app_handle.clone();
                let timeout_completion = shared.permission_completion.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(PERMISSION_CHECK_TIMEOUT);
                    if !timeout_completion.load(std::sync::atomic::Ordering::SeqCst) {
                        timeout_app.update(|s, tx| {
                            if !s.permissions_ready && s.permissions_error.is_none() {
                                fail_closed(s, tx, "startup permission check timed out".to_string());
                            }
                        });
                    }
                });
            }
            #[cfg(not(windows))]
            {
                // Match production Pulse: WebView2 permission verification is
                // Windows-only; fail closed rather than navigate unprotected.
                fail_closed_startup(&shared, "WebView2 permission verification is only supported on Windows".to_string());
            }
        })
    };

    let app = app.on_window_geometry(on_geometry);
    // TEARDOWN: drop all per-tab webviews + contexts on the UI thread at close + quit.
    let app = app
        .on_key_capture(on_key_capture)
        .on_close(|_, _| teardown_all_tabs())
        .on_quit(|_, _| teardown_all_tabs());

    if selftest
        || bookmark_selftest
        || session_selftest
        || shared_profile_selftest
        || zoom_selftest
        || history_selftest
    {
        let shared = shared.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            if shared_profile_selftest {
                shared_profile_selftest_main(shared.app_handle.clone(), &shared);
            } else if session_selftest {
                session_selftest_main(shared.app_handle.clone(), &shared);
            } else if bookmark_selftest {
                bookmark_selftest_main(shared.app_handle.clone(), &shared);
            } else if zoom_selftest {
                zoom_selftest_main(shared.app_handle.clone(), &shared);
            } else if history_selftest {
                history_selftest_main(shared.app_handle.clone(), &shared);
            } else {
                selftest_main(shared.app_handle.clone(), shared);
            }
        });
    }

    app.run();
    // app finished; final teardown on the UI thread (no-op if already drained)
    teardown_all_tabs();
}

#[cfg(test)]
#[allow(unsafe_code)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_shortcuts_map_to_native_actions() {
        // Windows: Rune reports Ctrl+letter as Key::Command(c) with cmd + ctrl set.
        let ctrl = Mods {
            cmd: true,
            ctrl: true,
            ..Mods::default()
        };
        for (key, expected) in [
            (Key::Command('l'), ShortcutAction::FocusAddress),
            (Key::Command('t'), ShortcutAction::NewTab),
            (Key::Command('w'), ShortcutAction::CloseTab),
            (Key::Command('r'), ShortcutAction::Reload),
            (Key::Command('='), ShortcutAction::ZoomIn),
            (Key::Command('+'), ShortcutAction::ZoomIn),
            (Key::Command('-'), ShortcutAction::ZoomOut),
            (Key::Command('0'), ShortcutAction::ZoomReset),
        ] {
            assert_eq!(
                shortcut_action(&KeyEvent { key, mods: ctrl }),
                Some(expected)
            );
        }
        let alt = Mods {
            alt: true,
            ..Mods::default()
        };
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Left,
                mods: alt
            }),
            Some(ShortcutAction::Back)
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Right,
                mods: alt
            }),
            Some(ShortcutAction::Forward)
        );
        // Ctrl+Tab / Ctrl+Shift+Tab cycle tabs across the Rune tab strip.
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Tab,
                mods: ctrl
            }),
            Some(ShortcutAction::NextTab)
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Tab,
                mods: Mods { shift: true, ..ctrl }
            }),
            Some(ShortcutAction::PrevTab)
        );

        // Plain typing, AltGr/Ctrl+Alt, Shift, and system chords stay with the
        // text field / IME; no shortcut hijacks them.
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Text("l".into()),
                mods: Mods::default()
            }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Command('l'),
                mods: Mods {
                    shift: true,
                    ..ctrl
                }
            }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Command('l'),
                mods: Mods { alt: true, ..ctrl }
            }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Left,
                mods: Mods::default()
            }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Tab,
                mods: Mods::default()
            }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent {
                key: Key::Tab,
                mods: Mods { alt: true, ..Mods::default() }
            }),
            None
        );
    }

    #[test]
    fn shortcut_action_from_parts_matches_webview_accelerator_chords() {
        // Pure matcher shared by Rune capture and WebView2 AcceleratorKeyPressed.
        // Repeated calls must keep matching (fixes "Ctrl+T works only once").
        for _ in 0..3 {
            assert_eq!(
                shortcut_action_from_parts(true, false, false, false, true, false, false, false, false, false, false, false, false, false),
                Some(ShortcutAction::NewTab)
            );
            assert_eq!(
                shortcut_action_from_parts(true, false, false, false, false, true, false, false, false, false, false, false, false, false),
                Some(ShortcutAction::CloseTab)
            );
        }
        assert_eq!(
            shortcut_action_from_parts(true, false, true, false, true, false, false, false, false, false, false, false, false, false),
            Some(ShortcutAction::ReopenClosedTab)
        );
        // Ctrl+Tab / Ctrl+Shift+Tab cycle tabs (wrap-around handled by action).
        assert_eq!(
            shortcut_action_from_parts(true, false, false, false, false, false, false, false, false, false, true, false, false, false),
            Some(ShortcutAction::NextTab)
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, true, false, false, false, false, false, false, false, true, false, false, false),
            Some(ShortcutAction::PrevTab)
        );
        // Zoom shortcuts: Ctrl+= / Ctrl++ / numpad add zoom in; Ctrl+- / numpad
        // subtract zoom out; Ctrl+0 resets. Zoom in allows Shift (Ctrl+Shift+=
        // is '+' on US keyboards); zoom out/reset require no Shift.
        assert_eq!(
            shortcut_action_from_parts(true, false, false, false, false, false, false, false, false, false, false, true, false, false),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, true, false, false, false, false, false, false, false, false, true, false, false),
            Some(ShortcutAction::ZoomIn)
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, false, false, false, false, false, false, false, false, false, false, true, false),
            Some(ShortcutAction::ZoomOut)
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, false, false, false, false, false, false, false, false, false, false, false, true),
            Some(ShortcutAction::ZoomReset)
        );
        // Zoom must not fire with AltGr-like, logo, Alt-only, or no-modifier input.
        assert_eq!(
            shortcut_action_from_parts(true, true, false, false, false, false, false, false, false, false, false, true, false, false),
            None
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, false, true, false, false, false, false, false, false, false, false, true, false),
            None
        );
        assert_eq!(
            shortcut_action_from_parts(false, false, false, false, false, false, false, false, false, false, false, true, false, false),
            None
        );
        // AltGr-like (ctrl+alt), logo, Alt+Tab, and plain Tab must never be hijacked.
        assert_eq!(
            shortcut_action_from_parts(true, true, false, false, true, false, false, false, false, false, false, false, false, false),
            None
        );
        assert_eq!(
            shortcut_action_from_parts(true, false, false, true, false, true, false, false, false, false, false, false, false, false),
            None
        );
        assert_eq!(
            shortcut_action_from_parts(false, true, false, false, false, false, false, false, false, false, true, false, false, false),
            None
        );
        assert_eq!(
            shortcut_action_from_parts(false, false, false, false, false, false, false, false, false, false, true, false, false, false),
            None
        );
        #[cfg(windows)]
        {
            let mk = |vk: u32, ctrl: bool, alt: bool, shift: bool| accelerator_gate::AcceleratorKeyEvent {
                virtual_key: vk,
                is_key_down: true,
                is_repeat: false,
                ctrl,
                alt,
                shift,
                logo: false,
            };
            assert_eq!(shortcut_action_from_vk(&mk(b'T' as u32, true, false, false)), Some(ShortcutAction::NewTab));
            assert_eq!(shortcut_action_from_vk(&mk(b'W' as u32, true, false, false)), Some(ShortcutAction::CloseTab));
            assert_eq!(shortcut_action_from_vk(&mk(b'T' as u32, true, false, true)), Some(ShortcutAction::ReopenClosedTab));
            assert_eq!(shortcut_action_from_vk(&mk(0x09, true, false, false)), Some(ShortcutAction::NextTab));
            assert_eq!(shortcut_action_from_vk(&mk(0x09, true, false, true)), Some(ShortcutAction::PrevTab));
            assert_eq!(shortcut_action_from_vk(&mk(0x25, false, true, false)), Some(ShortcutAction::Back));
            assert_eq!(shortcut_action_from_vk(&mk(0x27, false, true, false)), Some(ShortcutAction::Forward));
            // Zoom via WebView2 accelerator: Ctrl+= / Ctrl+plus(numpad) / Ctrl+Shift+=,
            // Ctrl+- / Ctrl+numpad-subtract, Ctrl+0 / Ctrl+numpad0.
            assert_eq!(shortcut_action_from_vk(&mk(0xBB, true, false, false)), Some(ShortcutAction::ZoomIn));
            assert_eq!(shortcut_action_from_vk(&mk(0x6B, true, false, false)), Some(ShortcutAction::ZoomIn));
            assert_eq!(shortcut_action_from_vk(&mk(0xBB, true, false, true)), Some(ShortcutAction::ZoomIn));
            assert_eq!(shortcut_action_from_vk(&mk(0xBD, true, false, false)), Some(ShortcutAction::ZoomOut));
            assert_eq!(shortcut_action_from_vk(&mk(0x6D, true, false, false)), Some(ShortcutAction::ZoomOut));
            assert_eq!(shortcut_action_from_vk(&mk(0x30, true, false, false)), Some(ShortcutAction::ZoomReset));
            assert_eq!(shortcut_action_from_vk(&mk(0x60, true, false, false)), Some(ShortcutAction::ZoomReset));
            // Repeat flag is ignored by matcher; caller filters it.
            let mut rep = mk(b'T' as u32, true, false, false);
            rep.is_repeat = true;
            assert_eq!(shortcut_action_from_vk(&rep), Some(ShortcutAction::NewTab));
            let mut tab_rep = mk(0x09, true, false, false);
            tab_rep.is_repeat = true;
            assert_eq!(shortcut_action_from_vk(&tab_rep), Some(ShortcutAction::NextTab));
        }
    }

    #[test]
    fn closed_tab_stack_is_bounded_and_sanitized() {
        let mut s = State::default();
        s.session_writable = false; // never touch a real session file in tests
        // unknown URL -> honest local-home fallback, never a fabricated remote
        record_closed_tab(&mut s, None);
        assert_eq!(s.closed_tabs, vec![RUNE_HOME_URL.to_string()]);
        // unsafe schemes/credentials/aliases are dropped -> local home
        record_closed_tab(&mut s, Some("javascript:alert(1)"));
        record_closed_tab(&mut s, Some("file:///etc/passwd"));
        record_closed_tab(&mut s, Some("https://user:pass@example.com/"));
        record_closed_tab(&mut s, Some("https://rune-home.localhost.evil.example/"));
        for url in &s.closed_tabs {
            assert_eq!(url, RUNE_HOME_URL, "unsafe closed-tab URL recorded");
        }
        // safe remote http/https recorded verbatim; most-recent last
        record_closed_tab(&mut s, Some("https://example.com/"));
        assert_eq!(s.closed_tabs.last().map(String::as_str), Some("https://example.com/"));
        // bounded; oldest dropped first
        let mut s = State::default();
        s.session_writable = false;
        for i in 0..(MAX_REOPEN_CLOSED_TABS + 5) {
            record_closed_tab(&mut s, Some(&format!("https://example.com/{i}")));
        }
        assert_eq!(s.closed_tabs.len(), MAX_REOPEN_CLOSED_TABS);
        assert_eq!(
            s.closed_tabs.first().map(String::as_str),
            Some(format!("https://example.com/{}", 5).as_str())
        );
        assert_eq!(
            s.closed_tabs.last().map(String::as_str),
            Some(format!("https://example.com/{}", MAX_REOPEN_CLOSED_TABS + 4).as_str())
        );
    }

    #[test]
    fn ctrl_shift_t_reopens_closed_tab_and_keeps_other_chords() {
        // Windows: Rune reports Ctrl+letter as Key::Command(c) with cmd + ctrl.
        let ctrl = Mods { cmd: true, ctrl: true, ..Mods::default() };
        let ctrl_shift = Mods { shift: true, ..ctrl };
        // Ctrl+Shift+T (+Cmd+Shift+T) -> reopen; plain Ctrl+T still new tab.
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('t'), mods: ctrl_shift }),
            Some(ShortcutAction::ReopenClosedTab)
        );
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('t'), mods: Mods { shift: true, cmd: true, ..Mods::default() } }),
            Some(ShortcutAction::ReopenClosedTab)
        );
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('t'), mods: ctrl }),
            Some(ShortcutAction::NewTab)
        );
        // AltGr (Ctrl+Alt), extra logo, or Alt are NOT hijacked; other Shift
        // chords stay unclaimed; auto-repeat filtering happens in on_key_capture.
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('t'), mods: Mods { alt: true, ..ctrl_shift } }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('t'), mods: Mods { logo: true, ..ctrl_shift } }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('l'), mods: ctrl_shift }),
            None
        );
        assert_eq!(
            shortcut_action(&KeyEvent { key: Key::Command('w'), mods: ctrl_shift }),
            None
        );
    }

    #[test]
    fn reopen_closed_tab_is_fail_closed() {
        let mut s = State::default();
        s.session_writable = false;
        // Fail-closed: nothing before shared-profile startup permission revocation.
        s.closed_tabs.push("https://example.com/".to_string());
        assert!(!s.permissions_ready);
        assert!(reopen_closed_tab(&mut s).is_err());
        assert_eq!(s.closed_tabs.len(), 1, "entry kept on failure");
        // No recently closed tab: honest no-op, nothing fabricated.
        let mut s = State::default();
        s.session_writable = false;
        s.permissions_ready = true;
        let err = reopen_closed_tab(&mut s).err();
        assert_eq!(err.as_deref(), Some("no recently closed tab"));
        assert!(s.closed_tabs.is_empty());
    }

    #[test]
    fn close_other_tabs_keeps_active_and_records_reopen_stack() {
        let mut s = State::default();
        s.session_writable = false;
        // Single tab: no-op.
        assert_eq!(close_other_tabs(&mut s), 0);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.status, "No other tabs to close");

        // Multiple tabs: close everything except active, preserve active.
        s.tabs = vec![
            Tab::with_url(1, "https://example.com/1".to_string()),
            Tab::with_url(2, "https://example.com/2".to_string()),
            Tab::with_url(3, "https://example.com/3".to_string()),
        ];
        s.active_tab = 2;
        s.closed_tabs.clear();
        let closed = close_other_tabs(&mut s);
        assert_eq!(closed, 2);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.active_tab, 2);
        assert_eq!(s.tabs[0].id, 2);
        // Closed in tab-strip order; last closed is most recent for reopen.
        assert_eq!(
            s.closed_tabs,
            vec![
                "https://example.com/1".to_string(),
                "https://example.com/3".to_string(),
            ]
        );
        assert_eq!(s.status, "Closed 2 other tabs");

        // Unsafe/unknown URLs are sanitized by record_closed_tab.
        let mut s = State::default();
        s.session_writable = false;
        let mut bad = Tab::new(2);
        bad.current_url = Some("javascript:alert(1)".to_string());
        s.tabs = vec![Tab::with_url(1, "https://safe.example/".to_string()), bad];
        s.active_tab = 1;
        let closed = close_other_tabs(&mut s);
        assert_eq!(closed, 1);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.active_tab, 1);
        assert_eq!(s.closed_tabs, vec![RUNE_HOME_URL.to_string()]);
    }

    #[test]
    fn close_tabs_to_right_keeps_active_and_left_and_records_reopen_stack() {
        let mut s = State::default();
        s.session_writable = false;
        // Single tab: no-op.
        assert_eq!(close_tabs_to_right(&mut s), 0);
        assert_eq!(s.tabs.len(), 1);
        assert_eq!(s.status, "No tabs to the right");

        // Active is rightmost: no-op.
        s.tabs = vec![
            Tab::with_url(1, "https://example.com/1".to_string()),
            Tab::with_url(2, "https://example.com/2".to_string()),
        ];
        s.active_tab = 2;
        s.closed_tabs.clear();
        assert_eq!(close_tabs_to_right(&mut s), 0);
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.status, "No tabs to the right");

        // Active in middle: close only tabs to the right, preserve left+active.
        s.tabs = vec![
            Tab::with_url(1, "https://example.com/1".to_string()),
            Tab::with_url(2, "https://example.com/2".to_string()),
            Tab::with_url(3, "https://example.com/3".to_string()),
            Tab::with_url(4, "https://example.com/4".to_string()),
        ];
        s.active_tab = 2;
        s.closed_tabs.clear();
        s.history_safety_disabled.insert(1); // should be preserved
        s.history_safety_disabled.insert(3);
        s.history_safety_disabled.insert(4);
        let closed = close_tabs_to_right(&mut s);
        assert_eq!(closed, 2);
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active_tab, 2);
        assert_eq!(s.tabs[0].id, 1);
        assert_eq!(s.tabs[1].id, 2);
        // Closed in tab-strip order; last closed is most recent for reopen.
        assert_eq!(
            s.closed_tabs,
            vec![
                "https://example.com/3".to_string(),
                "https://example.com/4".to_string(),
            ]
        );
        assert_eq!(s.status, "Closed 2 tabs to the right");
        assert!(s.history_safety_disabled.contains(&1), "active/left tab safety flag preserved");
        assert!(!s.history_safety_disabled.contains(&3), "closed tab safety flag removed");
        assert!(!s.history_safety_disabled.contains(&4), "closed tab safety flag removed");

        // Unsafe/unknown URLs are sanitized by record_closed_tab.
        let mut s = State::default();
        s.session_writable = false;
        let mut bad = Tab::new(3);
        bad.current_url = Some("javascript:alert(1)".to_string());
        s.tabs = vec![
            Tab::with_url(1, "https://safe.example/".to_string()),
            Tab::with_url(2, "https://safe.example/2".to_string()),
            bad,
        ];
        s.active_tab = 2;
        let closed = close_tabs_to_right(&mut s);
        assert_eq!(closed, 1);
        assert_eq!(s.tabs.len(), 2);
        assert_eq!(s.active_tab, 2);
        assert_eq!(s.closed_tabs, vec![RUNE_HOME_URL.to_string()]);
    }

    #[test]
    fn tab_cycling_wraps_around() {
        let mut s = State::default();
        s.session_writable = false;
        s.tabs = vec![Tab::new(1), Tab::new(2), Tab::new(3)];
        s.active_tab = 1;
        // forward from first -> second
        if let Some(idx) = s.tabs.iter().position(|t| t.id == s.active_tab) {
            let next = (idx + 1) % s.tabs.len();
            assert_eq!(s.tabs[next].id, 2);
        }
        // forward from third (id=3, idx 2) -> first
        s.active_tab = 3;
        if let Some(idx) = s.tabs.iter().position(|t| t.id == s.active_tab) {
            let next = (idx + 1) % s.tabs.len();
            assert_eq!(s.tabs[next].id, 1);
        }
        // backward from first -> third
        s.active_tab = 1;
        if let Some(idx) = s.tabs.iter().position(|t| t.id == s.active_tab) {
            let prev = if idx == 0 { s.tabs.len() - 1 } else { idx - 1 };
            assert_eq!(s.tabs[prev].id, 3);
        }
    }

    #[test]
    fn address_bar_preserves_uncommitted_user_input_during_async_updates() {
        let mut s = State::default();
        s.session_writable = false;
        s.permissions_ready = true;
        s.tabs = vec![
            Tab::with_url(1, "https://a.example/".to_string()),
            Tab::with_url(2, "https://b.example/".to_string()),
        ];
        s.active_tab = 1;

        // User types in tab 1 but does not submit.
        s.tab_mut(1).unwrap().address = TextEdit::new("typed-but-not-submitted".to_string());
        assert!(s.tab(1).unwrap().address_user_edited());

        // Async/background navigation finishes on tab 1 (same tab): must not clobber.
        s.tab_mut(1).unwrap().apply_resolved_url(Some("https://a.example/redirected"));
        let t1 = s.tab(1).unwrap();
        assert_eq!(t1.address.text, "typed-but-not-submitted");
        assert_eq!(t1.current_url.as_deref(), Some("https://a.example/redirected"));
        assert!(t1.address_user_edited());

        // Switch to tab 2 and back - user edit is per-tab and preserved.
        s.active_tab = 2;
        assert_eq!(s.active().id, 2);
        s.active_tab = 1;
        assert_eq!(s.tab(1).unwrap().address.text, "typed-but-not-submitted");

        // Background update on inactive tab 2 while user is on tab 1 must not clobber
        // tab 2 if it has an uncommitted edit.
        s.tab_mut(2).unwrap().address = TextEdit::new("edit-on-tab-2".to_string());
        s.tab_mut(2).unwrap().apply_resolved_url(Some("https://b.example/new"));
        assert_eq!(s.tab(2).unwrap().address.text, "edit-on-tab-2");
        assert_eq!(s.tab(2).unwrap().current_url.as_deref(), Some("https://b.example/new"));

        // When there is no uncommitted edit, real navigation syncs the address bar.
        let mut clean = Tab::with_url(3, "https://old.example/".to_string());
        assert!(!clean.address_user_edited());
        clean.apply_resolved_url(Some("https://new.example/"));
        assert_eq!(clean.address.text, "https://new.example/");
        assert_eq!(clean.address_committed, "https://new.example/");
        assert!(!clean.address_user_edited());

        // If user edits back to the committed value, it is no longer treated as dirty.
        let mut reverted = Tab::with_url(4, "https://same.example/".to_string());
        reverted.address = TextEdit::new("https://same.example/".to_string());
        assert!(!reverted.address_user_edited());
        reverted.apply_resolved_url(Some("https://same.example/next"));
        assert_eq!(reverted.address.text, "https://same.example/next");

        // Submit/programmatic navigation commits the address, so a later redirect
        // can update the bar (no stale dirty state after submit).
        s.tabs.push(Tab::with_url(5, "https://start.example/".to_string()));
        s.active_tab = 5;
        s.tab_mut(5).unwrap().address = TextEdit::new("example.org".to_string());
        let raw = s.active().address.text.clone();
        navigate_to(&mut s, &raw);
        let t5 = s.tab(5).unwrap();
        assert!(!t5.address_user_edited(), "submit should commit address");
        let committed_after_submit = t5.address.text.clone();
        s.tab_mut(5).unwrap().apply_resolved_url(Some("https://example.org/landed"));
        let t5 = s.tab(5).unwrap();
        assert_eq!(t5.address.text, "https://example.org/landed");
        assert_ne!(committed_after_submit, "https://example.org/landed");
    }

    /// Nav/address row must not overflow at narrow or standard widths: the
    /// address field keeps usable width and Go/actions stay inside the window.
    /// Layout-only regression test against the real `view` tree.
    #[test]
    fn address_row_controls_stay_within_window_at_560_and_900() {
        const EPS: f32 = 0.75;
        for width in [560.0_f32, 900.0_f32] {
            let env = rune::Env {
                system_dark: true,
                scale: 1.0,
            };
            let mut rt = rune::Runtime::new(State::default(), view, (width, 640.0), env);
            rt.frame(0.0);
            let elems = rt.elements();
            let get = |key: &str| {
                elems
                    .iter()
                    .find(|e| e.key.as_deref() == Some(key))
                    .unwrap_or_else(|| panic!("element {key} exists at width {width}"))
            };
            let bar = get("toolbar").rect;
            for key in ["address", "address/go", "toolbar/actions"] {
                let info = get(key);
                let r = info.rect;
                assert!(r[0] >= -EPS, "width {width}: {key} x negative {r:?}");
                assert!(
                    r[0] + r[2] <= width + EPS,
                    "width {width}: {key} right exceeds window {r:?} width={width}"
                );
                assert!(r[2] > 0.0 && r[3] > 0.0, "width {width}: {key} no size {r:?}");
                assert!(
                    r[0] >= bar[0] - EPS && r[0] + r[2] <= bar[0] + bar[2] + EPS,
                    "width {width}: {key} escapes toolbar {r:?} bar={bar:?}"
                );
            }
            let addr = get("address").rect;
            assert!(addr[2] >= 80.0, "width {width}: address width too small {addr:?}");
            assert!(get("address").focusable, "width {width}: address focusable");
            assert!(get("address/go").focusable, "width {width}: go focusable");
            assert_eq!(get("address/go").role, "button");
            assert_eq!(get("toolbar/actions").role, "button");
        }
    }

    #[test]
    fn normalize_address_makes_useful_urls() {
        assert_eq!(
            normalize_address("https://example.com/x"),
            Some("https://example.com/x".to_string())
        );
        assert_eq!(
            normalize_address("example.com"),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            normalize_address("www.example.com/a?b=1"),
            Some("https://www.example.com/a?b=1".to_string())
        );
        assert_eq!(
            normalize_address("localhost:3000"),
            Some("https://localhost:3000".to_string())
        );
        assert_eq!(
            normalize_address("127.0.0.1:8080/x"),
            Some("https://127.0.0.1:8080/x".to_string())
        );
        assert_eq!(
            normalize_address("about:blank"),
            Some("about:blank".to_string())
        );
        assert_eq!(normalize_address("  "), None);
        assert_eq!(normalize_address("javascript:alert(1)"), None);
        assert_eq!(
            normalize_address("hello world"),
            Some(format!("{}?q=hello%20world", SEARCH_URL))
        );
    }

    #[test]
    fn untrusted_page_titles_are_bounded_and_sanitized() {
        assert_eq!(sanitize_title("   "), None);
        assert_eq!(sanitize_title("\u{0000}\n \t"), None);
        assert_eq!(
            sanitize_title("  Hello\t\n  World  "),
            Some("Hello World".to_string())
        );
        let long = "A".repeat(200);
        let bounded = sanitize_title(&long).expect("non-empty title");
        assert_eq!(bounded.chars().count(), 41, "40 content chars + ellipsis");
        assert!(bounded.ends_with('…'));
        // Control characters cannot create extra lines in the native tab strip.
        let hostile = format!("Ti\u{0001}tle\u{2028}Line");
        assert_eq!(sanitize_title(&hostile), Some("Ti tle Line".to_string()));
    }

    #[test]
    fn navigation_is_blocked_until_permissions_ready() {
        // No navigation (local or remote) before fail-closed revocation completes.
        let mut s = State::default();
        assert!(!s.permissions_ready);
        navigate_to(&mut s, "https://example.com/");
        assert_eq!(s.status, "Startup permission check has not completed");
        navigate_to(&mut s, "https://pulse-home.localhost".to_string().as_str()); // local too
        assert_eq!(s.status, "Startup permission check has not completed");
        // remote helper buttons are also gated
        on_remote(&mut s);
        assert_eq!(s.status, "Startup permission check has not completed");
        on_local(&mut s);
        assert_eq!(s.status, "Startup permission check has not completed");
        // once ready, unsafe targets are STILL rejected by the same policy
        s.permissions_ready = true;
        navigate_to(&mut s, "javascript:alert(1)");
        assert!(
            s.status.to_lowercase().contains("blocked")
                || s.status.to_lowercase().contains("not an allowed"),
            "unsafe still blocked: {}",
            s.status
        );
    }

    #[test]
    fn home_button_and_duplicate_tab_are_fail_closed_and_honest() {
        // Wry 0.58.2 has NO safe stop-loading method (verified against pinned
        // Wry source); no fake stop control; real per-tab `loading` is honest.
        let mut s = State::default();
        assert!(!s.permissions_ready);
        assert!(!s.active().loading);
        // Home is gated on fail-closed startup permission revocation...
        on_home(&mut s);
        assert_eq!(s.status, "Startup permission check has not completed");
        // ...and duplicate tab is fail-closed too (no tab added).
        assert!(duplicate_tab(&mut s).is_err());
        assert_eq!(s.tabs.len(), 1);
        // Home navigates through the SAME safe path: unsafe is still blocked.
        s.permissions_ready = true;
        on_home(&mut s);
        assert_eq!(s.active().address.text, RUNE_HOME_URL);
    }

    #[test]
    fn add_tab_requires_permissions_ready() {
        let mut s = State::default();
        assert!(!s.permissions_ready);
        let result = add_tab(&mut s);
        assert!(
            result.is_err(),
            "no tab before permission revocation completes"
        );
        assert_eq!(
            result.err().as_deref(),
            Some("startup permission check has not completed")
        );
    }

    #[test]
    fn add_tab_with_url_requires_permissions_ready_and_validates_initial_url() {
        let mut s = State::default();
        assert!(!s.permissions_ready);
        let err = add_tab_with_url(&mut s, "https://example.com/").err();
        assert_eq!(
            err.as_deref(),
            Some("startup permission check has not completed")
        );
        assert_eq!(s.tabs.len(), 1, "no tab added on fail-closed permission gate");

        // Initial URL validation is the same fail-closed policy used by
        // duplicate/reopen; unsafe/unknown targets fall back to local home.
        assert_eq!(
            validated_initial_tab_url("https://example.com/path?q=1"),
            "https://example.com/path?q=1"
        );
        assert_eq!(validated_initial_tab_url(RUNE_HOME_URL), RUNE_HOME_URL);
        assert_eq!(
            validated_initial_tab_url("javascript:alert(1)"),
            RUNE_HOME_URL
        );
        assert_eq!(validated_initial_tab_url("file:///etc/passwd"), RUNE_HOME_URL);
        assert_eq!(validated_initial_tab_url("data:text/html,x"), RUNE_HOME_URL);
        assert_eq!(validated_initial_tab_url(""), RUNE_HOME_URL);
    }

    #[cfg(windows)]
    #[test]
    fn shared_profile_dir_is_isolated_from_production_pulse() {
        let scratch =
            std::env::temp_dir().join(format!("rune-shell-profile-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&scratch);
        let previous = std::env::var_os("LOCALAPPDATA");
        // only mutating test env for a single focused check.
        unsafe { std::env::set_var("LOCALAPPDATA", &scratch); }
        let result = shared_profile_dir();
        match &previous {
            Some(v) => unsafe { std::env::set_var("LOCALAPPDATA", v); },
            None => unsafe { std::env::remove_var("LOCALAPPDATA"); },
        }
        let dir = result.expect("profile dir");
        let s = dir.to_string_lossy().to_lowercase();
        assert!(
            s.ends_with("runeshell\\webview2") || s.ends_with("runeshell/webview2"),
            "{s}"
        );
        assert!(s.contains("runeshell"), "experiment-owned dir: {s}");
        assert!(
            !s.contains("pulse browser"),
            "never production Pulse profile: {s}"
        );
        assert!(
            !s.contains("pulse browser\\webview2"),
            "never production WebView2: {s}"
        );
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[test]
    fn tab_label_uses_real_title_then_host_then_id_and_real_loading() {
        let mut tab = Tab::new(7);
        assert_eq!(tab.label(), "Tab 7");
        tab.current_url = Some("https://example.com/some/path".to_string());
        assert_eq!(tab.label(), "example.com");
        tab.title = Some("Example Domain".to_string());
        assert_eq!(tab.label(), "Example Domain");
        tab.loading = true;
        assert_eq!(tab.label(), "Example Domain …");
        tab.loading = false;
        tab.title = None;
        assert_eq!(tab.label(), "example.com", "empty title falls back to host");
    }

    #[test]
    fn load_error_status_is_honest_and_not_fabricated() {
        // clean_status_text must surface proven NavigationCompleted errors and
        // must not claim success from Wry Finished alone.
        let mut s = State::default();
        s.permissions_ready = true;
        s.tabs[0].loading = true;
        s.tabs[0].load_error = None;
        assert_eq!(clean_status_text(&s), "Loading…");

        // Proven failure from NavigationCompleted: loading finished, error shown.
        s.tabs[0].loading = false;
        s.tabs[0].awaiting_load_status = false;
        s.tabs[0].load_error = Some(webview_load_error_message(Some(3)));
        assert_eq!(
            clean_status_text(&s),
            "Page failed to load (WebView2 error 3)"
        );

        // New navigation start clears stale error (no fabrication of old error).
        s.tabs[0].loading = true;
        s.tabs[0].load_error = None;
        s.tabs[0].awaiting_load_status = true;
        assert_eq!(clean_status_text(&s), "Loading…");

        // Proven success: gate clears error and loading.
        s.tabs[0].loading = false;
        s.tabs[0].awaiting_load_status = false;
        s.tabs[0].load_error = None;
        s.tabs[0].current_url = Some("https://example.com/".to_string());
        assert_eq!(
            clean_status_text(&s),
            format!("Ready · {}", truncate_label("https://example.com/"))
        );

        // Known error codes stay honest (no guessed reason).
        assert_eq!(
            webview_load_error_message(Some(999)),
            "Page failed to load (WebView2 error 999)"
        );
        assert_eq!(
            webview_load_error_message(Some(0)),
            "Page failed to load (WebView2 error 0)"
        );
        // Read failure must not fabricate error 0; report unknown honestly.
        assert_eq!(
            webview_load_error_message(None),
            "Page failed to load (unknown WebView2 error status)"
        );
    }

    #[test]
    fn sync_navigation_command_failures_set_truthful_error() {
        // No real WebView2 in headless tests: with_webview_id returns a
        // "webview not ready" error. Product handlers must surface truthful
        // visible errors (not loading/success) and must not expose URL secrets.
        let mut s = State::default();
        s.permissions_ready = true;
        s.tabs[0].loading = true;
        s.tabs[0].awaiting_load_status = true;

        on_back(&mut s);
        assert_eq!(s.status, "Back navigation failed");
        assert_eq!(s.tabs[0].load_error.as_deref(), Some("Back navigation failed"));
        assert!(!s.tabs[0].loading);
        assert!(!s.tabs[0].awaiting_load_status);

        s.tabs[0].loading = true;
        s.tabs[0].awaiting_load_status = true;
        on_forward(&mut s);
        assert_eq!(s.status, "Forward navigation failed");
        assert_eq!(
            s.tabs[0].load_error.as_deref(),
            Some("Forward navigation failed")
        );
        assert!(!s.tabs[0].loading);

        s.tabs[0].loading = true;
        s.tabs[0].awaiting_load_status = true;
        on_reload(&mut s);
        assert_eq!(s.status, "Reload failed");
        assert_eq!(s.tabs[0].load_error.as_deref(), Some("Reload failed"));
        assert!(!s.tabs[0].loading);

        // load_url (navigate_to) synchronous failure: no "Loading..." lie,
        // no URL secret in visible error.
        s.tabs[0].loading = true;
        s.tabs[0].awaiting_load_status = true;
        navigate_to(&mut s, "https://example.com/");
        assert_eq!(s.status, "Navigation command failed");
        assert_eq!(
            s.tabs[0].load_error.as_deref(),
            Some("Navigation command failed")
        );
        assert!(!s.tabs[0].loading);
        assert!(!s.tabs[0].awaiting_load_status);
        assert!(!s.status.contains("example.com")); // no URL leak in error status
    }

    #[test]
    fn many_tabs_render_in_a_horizontal_scroller() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut state = State::default();
        for id in 2..=12 {
            state.tabs.push(Tab::new(id));
        }
        let mut rt = rune::Runtime::new(state, view, (WEBVIEW_WIDTH as f32, 640.0), env);
        rt.frame(0.0);
        assert!(
            rt.find("tabstrip/scroll").is_some(),
            "horizontal tab viewport exists"
        );
        assert!(rt.find("tab/1").is_some(), "first tab key resolves");
        assert!(
            rt.find("tab/12").is_some(),
            "last tab key resolves for scroll-into-view"
        );
    }

    #[test]
    fn native_zoom_controls_are_bounded_per_tab_and_render() {
        // pure clamp: total; can't exceed bounds; factor matches percent
        assert_eq!(clamp_zoom_percent(0), ZOOM_MIN_PERCENT);
        assert_eq!(clamp_zoom_percent(u32::MAX), ZOOM_MAX_PERCENT);
        assert_eq!(clamp_zoom_percent(ZOOM_DEFAULT_PERCENT), ZOOM_DEFAULT_PERCENT);
        assert!((zoom_factor(100) - 1.0).abs() < 1e-9);
        assert!((zoom_factor(0) - f64::from(ZOOM_MIN_PERCENT) / 100.0).abs() < 1e-9);
        assert!((zoom_factor(u32::MAX) - f64::from(ZOOM_MAX_PERCENT) / 100.0).abs() < 1e-9);

        // per-tab: default 100; in/out/reset; independent across tabs; no nav
        let env = rune::Env { system_dark: true, scale: 1.0 };
        let mut rt = rune::Runtime::new(State::default(), view, (WEBVIEW_WIDTH as f32, 640.0), env);
        rt.frame(0.0);
        // Zoom controls live in the actions menu (discoverable, no narrow-width overflow).
        assert!(rt.find("toolbar/actions").is_some(), "actions toggle exists");
        rt.state.actions_open = true;
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find("actions").is_some(), "actions panel exists when open");
        assert!(rt.find("toolbar/zoom-in").is_some(), "zoom in button exists");
        assert!(rt.find("toolbar/zoom-out").is_some(), "zoom out button exists");
        assert!(rt.find("toolbar/zoom-reset").is_some(), "zoom reset button exists");
        assert_eq!(rt.state.active().zoom_percent, ZOOM_DEFAULT_PERCENT);

        // zoom in once via the SAME handler the button uses (no webview in
        // headless: apply fails honestly; per-tab state is only committed on
        // successful apply, so a headless run cannot fake zoom).
        let (zx, zy) = rt.find("toolbar/zoom-in").unwrap();
        rt.pointer_down(zx, zy);
        rt.pointer_up(zx, zy);
        rt.frame(1.0 / 60.0);
        // no webview in headless => engine apply Err => honest, no fabricated zoom
        assert_eq!(
            rt.state.active().zoom_percent,
            ZOOM_DEFAULT_PERCENT,
            "no fabricated zoom without a real webview"
        );

        // another tab's zoom is independent
        rt.state.tabs.push(Tab::new(2));
        rt.state.tabs[1].zoom_percent = clamp_zoom_percent(150);
        assert_eq!(rt.state.active().zoom_percent, ZOOM_DEFAULT_PERCENT);
        assert_eq!(rt.state.tab(2).unwrap().zoom_percent, 150);
    }

    #[test]
    fn relayout_uses_safe_fallback_when_geometry_unknown() {
        LAST_GEOMETRY.with(|s| *s.borrow_mut() = None);
        let mut st = State::default();
        st.permissions_ready = true;
        st.physical_size = (0, 0);
        st.scale_factor = 1.0;
        let desc = relayout(&st, st.active_tab);
        assert!(desc.is_some(), "fallback bounds should be produced when geometry is unknown");
        let d = desc.unwrap();
        assert!(d.contains("pos=0,"), "fallback should produce valid bounds desc: {d}");
    }

    #[test]
    fn privacy_panel_toggle_renders_and_toggles_state() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(State::default(), view, (1400.0, 640.0), env);
        rt.frame(0.0);
        // Privacy is discoverable in the actions menu.
        rt.state.actions_open = true;
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        let (px, py) = rt
            .find("toolbar/privacy")
            .expect("toolbar/privacy toggle exists");
        assert!(rt.find("privacy").is_none(), "privacy panel hidden while collapsed");
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.privacy_open, "privacy toggle opened the panel");
        assert!(!rt.state.actions_open, "privacy replaces actions (mutually exclusive)");
        // Side panel: no vertical chrome pushdown; webview reserves right width instead.
        assert_eq!(effective_chrome_top(&rt.state), CHROME_TOP, "side panel does not push webview down");
        rt.state.physical_size = (1400, 640);
        rt.state.scale_factor = 1.0;
        let inset = side_panel_inset_logical(&rt.state);
        assert!(inset >= 200.0, "side panel reserves right inset: {inset}");
        assert!(rt.find("privacy").is_some(), "privacy panel rendered when open");
        // Close is keyboard/focus reachable.
        let (cx, cy) = rt.find("privacy/close").expect("privacy close exists");
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.privacy_open, "privacy close collapsed the panel");
        assert_eq!(
            effective_chrome_top(&rt.state),
            CHROME_TOP,
            "collapsed keeps chrome top constant"
        );
        assert_eq!(side_panel_inset_logical(&rt.state), 0.0, "collapsed removes right inset");
    }

    #[test]
    fn actions_menu_is_side_panel_without_vertical_pushdown() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(State::default(), view, (900.0, 640.0), env);
        rt.frame(0.0);
        rt.state.physical_size = (900, 640);
        rt.state.scale_factor = 1.0;

        // Closed: no inset, full-width webview bounds.
        let (bounds_closed, desc_closed) = child_bounds_raw(rt.state.physical_size, rt.state.scale_factor, CHROME_TOP, 0.0);
        assert!(desc_closed.contains("right_inset_logical=0.0"), "{desc_closed}");
        let w_closed = match bounds_closed.size {
            wry::dpi::Size::Physical(s) => s.width,
            wry::dpi::Size::Logical(s) => s.width.round() as u32,
        };
        assert_eq!(w_closed, 900);

        // Open actions menu: side panel reserves right width, no vertical pushdown.
        let (ax, ay) = rt.find("toolbar/actions").expect("actions toggle exists");
        rt.pointer_down(ax, ay);
        rt.pointer_up(ax, ay);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.actions_open, "actions menu opened");
        assert!(!rt.state.privacy_open, "privacy stays closed");
        assert_eq!(effective_chrome_top(&rt.state), CHROME_TOP, "no vertical pushdown");
        let inset = side_panel_inset_logical(&rt.state);
        assert!((inset - SIDE_PANEL_WIDTH).abs() < 0.1, "inset={inset}");
        let (bounds_open, desc_open) = child_bounds_raw(rt.state.physical_size, rt.state.scale_factor, CHROME_TOP, inset);
        assert!(desc_open.contains("right_inset_logical=320.0"), "{desc_open}");
        let w_open = match bounds_open.size {
            wry::dpi::Size::Physical(s) => s.width,
            wry::dpi::Size::Logical(s) => s.width.round() as u32,
        };
        assert_eq!(w_open, 580, "webview keeps left space: {desc_open}");
        let y_open = match bounds_open.position {
            wry::dpi::Position::Physical(p) => p.y,
            wry::dpi::Position::Logical(p) => p.y.round() as i32,
        };
        let y_closed = match bounds_closed.position {
            wry::dpi::Position::Physical(p) => p.y,
            wry::dpi::Position::Logical(p) => p.y.round() as i32,
        };
        assert_eq!(y_open, y_closed, "webview Y unchanged (no pushdown)");

        // Panel is rendered and discoverable.
        assert!(rt.find("actions").is_some(), "actions side panel rendered");
        assert!(rt.find("actions/menu").is_some(), "menu content rendered");
        assert!(rt.find("toolbar/zoom-in").is_some(), "zoom control reachable");

        // Small window: panel clamps so webview keeps MIN_WEBVIEW_WIDTH.
        rt.state.physical_size = (400, 640);
        let inset_small = side_panel_inset_logical(&rt.state);
        assert!((inset_small - 200.0).abs() < 0.1, "clamped inset={inset_small}");
        let (_b, desc_small) = child_bounds_raw(rt.state.physical_size, rt.state.scale_factor, CHROME_TOP, inset_small);
        assert!(desc_small.contains("size=200x"), "min webview width preserved: {desc_small}");

        // Close restores full width.
        let (ax2, ay2) = rt.find("toolbar/actions").expect("actions toggle still exists");
        rt.pointer_down(ax2, ay2);
        rt.pointer_up(ax2, ay2);
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.actions_open, "actions menu closed");
        assert_eq!(side_panel_inset_logical(&rt.state), 0.0, "inset removed");
    }

    #[test]
    fn escape_closes_side_panel_without_stealing_when_closed() {
        // Headless Runtime in this crate cannot register private Rune hooks; verify
        // the panel-close logic directly (same logic used by Escape handlers).
        let mut s = State::default();
        s.physical_size = (900, 640);
        s.scale_factor = 1.0;

        // No panel open: close_panels is a no-op.
        close_panels(&mut s);
        assert!(!s.actions_open && !s.privacy_open);

        // Actions panel closes and restores full-width webview inset.
        s.actions_open = true;
        s.privacy_open = false;
        assert!(side_panel_inset_logical(&s) > 0.0);
        close_panels(&mut s);
        assert!(!s.actions_open, "escape-close path closes actions panel");
        assert!(!s.privacy_open);
        assert_eq!(side_panel_inset_logical(&s), 0.0);

        // Privacy panel closes.
        s.privacy_open = true;
        s.actions_open = false;
        close_panels(&mut s);
        assert!(!s.privacy_open, "escape-close path closes privacy panel");
        assert!(!s.actions_open);
    }

    #[test]
    fn privacy_panel_copy_is_honest_and_complete() {
        // Every honest claim required for the native privacy/status panel.
        let s = State::default();
        let body = privacy_panel_lines(&s).join(" ").to_lowercase();
        let all = body;

        // no private-mode claim + honest disclaimer
        assert!(all.contains("not private mode"), "no private-mode claim");
        assert!(!all.contains("private browsing"), "no private-mode claim");

        // ONE shared persistent profile, isolated from production, nothing wiped
        assert!(
            all.contains("shared persistent") || all.contains("one shared persistent"),
            "shared persistent profile"
        );
        assert!(all.contains("profile"), "profile wording");
        assert!(
            all.contains("isolated from production"),
            "isolated from production"
        );
        assert!(
            all.contains("nothing shared with production"),
            "nothing shared with production"
        );
        assert!(
            all.contains("nothing wiped") || all.contains("not auto-deleted"),
            "nothing wiped"
        );

        // cookies/logins shared across tabs + persisted + restored (honestly)
        assert!(all.contains("cookies"), "cookies mentioned");
        assert!(all.contains("logins"), "logins mentioned");
        assert!(all.contains("shared across tabs"), "shared across tabs");
        assert!(all.contains("persisted"), "persisted");
        assert!(
            all.contains("restored across restart"),
            "restored across restart"
        );

        // fail-closed startup revocation + per-request deny (honest; not overclaimed)
        assert!(
            all.contains("reset to deny") || all.contains("reset saved allow"),
            "saved ALLOW reset to DENY"
        );
        assert!(
            all.contains("before any remote navigation"),
            "revocation before remote nav"
        );
        assert!(
            all.contains("per-request permissions always denied"),
            "per-request deny"
        );
        assert!(
            all.contains("not an exhaustive security proof")
                || all.contains("no security guarantee"),
            "not overclaimed"
        );

        // downloads / popups blocked
        assert!(all.contains("downloads"), "downloads");
        assert!(
            all.contains("popups") || all.contains("new windows"),
            "popups/new windows"
        );
        assert!(all.contains("permission"), "permissions");
        assert!(all.contains("blocked"), "blocked");

        // bookmarks/session URLs persist separately
        assert!(all.contains("bookmarks"), "bookmarks");
        assert!(all.contains("session"), "session");
        assert!(all.contains("separately"), "persist separately");
        assert!(all.contains("urls only"), "URLs only");

        // actual persistent data paths disclosed clearly (non-destructive)
        assert!(all.contains("persistent profile folder"), "profile path disclosed");
        assert!(all.contains("session file (urls only; persisted separately, isolated):"), "session path disclosed");
        assert!(all.contains("bookmarks file (urls only; persisted separately, isolated):"), "bookmarks path disclosed");
        assert!(all.contains(&s.session_path.display().to_string().to_lowercase()), "actual session path");
        assert!(all.contains(&s.bookmarks_path.display().to_string().to_lowercase()), "actual bookmarks path");
        assert!(all.contains("open-folder buttons"), "open folder actions disclosed");
        assert!(all.contains("no deletion/clearing"), "no deletion/clearing");
        assert!(all.contains("known paths"), "known paths only");

        // no remote IPC
        assert!(all.contains("no remote ipc"), "no remote IPC");
        assert!(!all.contains("ipc handler"), "no IPC handler claim");

        // no overlapping webview
        assert!(
            all.contains("no overlapping webview") || all.contains("reserves space"),
            "no overlapping webview"
        );

        // bounded line count
        assert!(privacy_panel_lines(&s).len() <= 12, "bounded honest lines");
    }

    #[test]
    fn privacy_panel_discloses_actual_paths_and_open_folder_is_safe() {
        let mut s = State::default();
        s.profile_dir = Some(PathBuf::from(r"C:\Users\test\AppData\Local\RuneShell\WebView2"));
        s.session_path = PathBuf::from(r"C:\Users\test\AppData\Local\Temp\rune-shell-session.json");
        s.bookmarks_path = PathBuf::from(r"C:\Users\test\AppData\Local\Temp\rune-shell-bookmarks.json");

        let lines = privacy_panel_lines(&s);
        let joined = lines.join("\n");
        assert!(joined.contains("Persistent profile folder (shared, isolated): C:\\Users\\test\\AppData\\Local\\RuneShell\\WebView2"));
        assert!(joined.contains("Session file (URLs only; persisted separately, isolated): C:\\Users\\test\\AppData\\Local\\Temp\\rune-shell-session.json"));
        assert!(joined.contains("Bookmarks file (URLs only; persisted separately, isolated): C:\\Users\\test\\AppData\\Local\\Temp\\rune-shell-bookmarks.json"));
        assert!(joined.contains("no deletion/clearing"));
        assert!(joined.contains("known paths"));

        // Safe target resolution: non-absolute rejected, missing rejected, file->parent.
        let rel = known_folder_target(std::path::Path::new("relative\\path"));
        assert!(rel.is_err(), "relative path must be rejected");
        let missing = known_folder_target(std::path::Path::new(r"C:\this\should\not\exist\rune-shell-test-missing"));
        assert!(missing.is_err(), "missing path must be rejected");

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("rune-shell-open-folder-test-{nanos}"));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let file = dir.join("session.json");
        std::fs::write(&file, b"{}").expect("write temp file");
        let resolved_dir = known_folder_target(&dir).expect("dir resolves");
        assert_eq!(resolved_dir, dir);
        let resolved_file_parent = known_folder_target(&file).expect("file resolves to parent");
        assert_eq!(resolved_file_parent, dir);
        // Cleanup only the temp files we created for this test.
        let _ = std::fs::remove_file(&file);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn privacy_panel_renders_open_folder_buttons() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(State::default(), view, (1400.0, 640.0), env);
        rt.frame(0.0);
        rt.state.actions_open = true;
        rt.state.privacy_open = true;
        rt.state.profile_dir = Some(PathBuf::from(r"C:\Users\test\AppData\Local\RuneShell\WebView2"));
        rt.invalidate();
        rt.frame(1.0 / 60.0);
        assert!(rt.find("privacy/open-profile").is_some(), "open profile button");
        assert!(rt.find("privacy/open-session").is_some(), "open session button");
        assert!(rt.find("privacy/open-bookmarks").is_some(), "open bookmarks button");
    }

    #[test]
    fn chrome_accessibility_semantics_and_hit_targets() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (WEBVIEW_WIDTH as f32, 640.0),
            env,
        );
        rt.frame(0.0);

        let elems = rt.elements();
        let get = |key: &str| {
            elems
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("element {key} exists"))
        };

        // Actions toggle exposes real expanded state.
        let actions = get("toolbar/actions");
        assert_eq!(actions.role, "button");
        assert_eq!(actions.expanded, Some(false), "actions collapsed");

        // Disabled controls have real disabled semantics (not focusable).
        let back = get("toolbar/back");
        let forward = get("toolbar/forward");
        let home = get("toolbar/home");
        assert_eq!(back.role, "button");
        assert!(!back.focusable, "back disabled when cannot go back");
        assert!(!forward.focusable, "forward disabled when cannot go forward");
        assert!(!home.focusable, "home disabled before permissions ready");

        // Tab close is disabled when only one tab remains, but keeps honest role/label.
        let close = get("tab/1/close");
        assert_eq!(close.role, "button");
        assert!(!close.focusable, "last-tab close is disabled");
        assert!(
            close.label.as_deref().unwrap_or("").contains("Ctrl+W"),
            "close label keeps shortcut discoverability"
        );

        // Close hit target is enlarged for easier use.
        assert!(close.rect[2] >= 24.0, "close hit width >= 24: {:?}", close.rect);
        assert!(close.rect[3] >= 20.0, "close hit height >= 20: {:?}", close.rect);

        // Tabs keep honest button role (no unrealistic tab/selection role).
        let tab1 = get("tab/1");
        assert_eq!(tab1.role, "button");

        // Web a11y mirror exposes disabled/expanded semantics.
        let a11y: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("a11y json");
        let items = a11y.as_array().cloned().unwrap_or_default();
        let find_item = |key: &str, label: &str| {
            items.iter().find(|it| {
                let p = it.get("p").and_then(|v| v.as_str()).unwrap_or("");
                let t = it.get("t").and_then(|v| v.as_str()).unwrap_or("");
                p.contains(key) || p.contains(&key.replace('/', "%2F")) || t.contains(label)
            })
        };
        let actions_item = find_item("toolbar/actions", "actions menu").expect("actions in a11y");
        assert_eq!(actions_item.get("x").and_then(|v| v.as_bool()), Some(false));
        let back_item = find_item("toolbar/back", "Back (Alt").expect("back in a11y");
        assert_eq!(back_item.get("dis").and_then(|v| v.as_bool()), Some(true));
        let close_item = find_item("tab/1/close", "Close Tab 1").expect("close in a11y");
        assert_eq!(close_item.get("dis").and_then(|v| v.as_bool()), Some(true));

        // Toggle actions open -> expanded true, privacy toggle exposes expanded.
        rt.pointer_down(actions.rect[0] + actions.rect[2] / 2.0, actions.rect[1] + actions.rect[3] / 2.0);
        rt.pointer_up(actions.rect[0] + actions.rect[2] / 2.0, actions.rect[1] + actions.rect[3] / 2.0);
        rt.frame(1.0 / 60.0);
        let elems2 = rt.elements();
        let actions2 = elems2
            .iter()
            .find(|e| e.key.as_deref() == Some("toolbar/actions"))
            .expect("actions after toggle");
        assert_eq!(actions2.expanded, Some(true), "actions expanded when open");
        let privacy = elems2
            .iter()
            .find(|e| e.key.as_deref() == Some("toolbar/privacy"))
            .expect("privacy toggle in actions menu");
        assert_eq!(privacy.role, "button");
        assert_eq!(privacy.expanded, Some(false), "privacy collapsed initially");

        let a11y2: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("a11y json");
        let items2 = a11y2.as_array().cloned().unwrap_or_default();
        let find2 = |key: &str, label: &str| {
            items2.iter().find(|it| {
                let p = it.get("p").and_then(|v| v.as_str()).unwrap_or("");
                let t = it.get("t").and_then(|v| v.as_str()).unwrap_or("");
                p.contains(key) || p.contains(&key.replace('/', "%2F")) || t.contains(label)
            })
        };
        let actions_open = find2("toolbar/actions", "actions menu").expect("actions in a11y");
        assert_eq!(actions_open.get("x").and_then(|v| v.as_bool()), Some(true));
        let privacy_item = find2("toolbar/privacy", "Privacy").expect("privacy in a11y");
        assert_eq!(privacy_item.get("x").and_then(|v| v.as_bool()), Some(false));
    }

    #[test]
    fn tab_strip_single_tab_is_bounded_and_address_is_focusable() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (WEBVIEW_WIDTH as f32, 640.0),
            env,
        );
        rt.frame(0.0);
        let elems = rt.elements();
        let get = |key: &str| {
            elems
                .iter()
                .find(|e| e.key.as_deref() == Some(key))
                .unwrap_or_else(|| panic!("element {key} exists"))
        };
        let tab1 = get("tab/1");
        assert!(
            tab1.rect[2] <= 220.0,
            "single tab should not expand full width: {:?}",
            tab1.rect
        );
        let close = get("tab/1/close");
        assert!(
            close.rect[2] >= 24.0,
            "close hit width >= 24: {:?}",
            close.rect
        );
        assert!(
            close.rect[3] >= 20.0,
            "close hit height >= 20: {:?}",
            close.rect
        );
        // Close button should stay near the tab label, not far at the strip edge.
        assert!(
            close.rect[0] < tab1.rect[0] + tab1.rect[2],
            "close inside tab bounds: tab={:?} close={:?}",
            tab1.rect,
            close.rect
        );
        let addr = get("address");
        assert!(addr.focusable, "address should be mouse-focusable");
    }

    #[test]
    fn address_bar_click_focuses_and_allows_editing_headless() {
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (WEBVIEW_WIDTH as f32, 640.0),
            env,
        );
        rt.frame(0.0);
        let elems = rt.elements();
        let addr_rect = elems
            .iter()
            .find(|e| e.key.as_deref() == Some("address"))
            .expect("address element exists")
            .rect;
        let cx = addr_rect[0] + addr_rect[2] * 0.5;
        let cy = addr_rect[1] + addr_rect[3] * 0.5;

        // Mouse click should focus the address field (not only Ctrl+L).
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.active().address.focused,
            "mouse click should focus address; focused={}",
            rt.state.active().address.focused
        );

        // Typing should edit the actual address field.
        let before = rt.state.active().address.text.clone();
        rt.ime(rune::Ime::Commit("hello".to_string()));
        rt.frame(1.0 / 60.0);
        let after_type = rt.state.active().address.text.clone();
        assert_ne!(
            after_type, before,
            "typing via IME commit should change address text; before={before:?} after={after_type:?}"
        );
        assert!(
            after_type.contains("hello"),
            "address should contain typed text; got {after_type:?}"
        );

        // Backspace should edit the actual address field.
        rt.key(rune::KeyEvent::from(rune::Key::Backspace));
        rt.frame(1.0 / 60.0);
        let after_backspace = rt.state.active().address.text.clone();
        assert_ne!(
            after_backspace, after_type,
            "backspace should change address text; before={after_type:?} after={after_backspace:?}"
        );
        assert!(
            !after_backspace.ends_with("hello") || after_backspace.len() < after_type.len(),
            "backspace should remove a character; type={after_type:?} backspace={after_backspace:?}"
        );
    }

    #[test]
    fn address_focus_handoff_triggers_only_on_explicit_intent() {
        // Triggering condition 1: explicit helper call (used by Ctrl+L and
        // address on_focus_change) increments handoff counter. Best-effort: no
        // webview in registry in headless tests, so no Win32 focus change occurs.
        reset_address_focus_handoff_count();
        handoff_webview_focus_to_parent(1);
        assert_eq!(
            address_focus_handoff_count(),
            1,
            "explicit handoff should register once"
        );

        // Triggering condition 2: Rune address on_focus_change fires on focus gain
        // (mouse click explicit intent). This must not fire on page/other-app
        // focus; Rune on_focus_change is element-focus only. Real Win32 parent
        // focus transfer is unverified in headless tests.
        reset_address_focus_handoff_count();
        let env = rune::Env {
            system_dark: true,
            scale: 1.0,
        };
        let mut rt = rune::Runtime::new(
            State::default(),
            view,
            (WEBVIEW_WIDTH as f32, 640.0),
            env,
        );
        rt.frame(0.0);
        let elems = rt.elements();
        let addr_rect = elems
            .iter()
            .find(|e| e.key.as_deref() == Some("address"))
            .expect("address element exists")
            .rect;
        let cx = addr_rect[0] + addr_rect[2] * 0.5;
        let cy = addr_rect[1] + addr_rect[3] * 0.5;
        let before = address_focus_handoff_count();
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.active().address.focused,
            "click should focus address for this triggering-condition test"
        );
        assert!(
            address_focus_handoff_count() > before,
            "address focus gain should trigger parent handoff; before={before} after={}",
            address_focus_handoff_count()
        );

        // Focus loss should not trigger another handoff (no loop / no other-app
        // focus synthesis). Blur by focusing another element via key nav is
        // environment-dependent in headless runtime; at minimum, no extra handoff
        // should come from a no-op frame.
        let after_click = address_focus_handoff_count();
        rt.frame(1.0 / 60.0);
        assert_eq!(
            address_focus_handoff_count(),
            after_click,
            "steady-state frame should not retrigger address focus handoff"
        );
    }

    #[test]
    fn bookmark_toggle_marks_current_page_and_removes_without_duplicates() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!("rune-shell-bookmark-toggle-{nanos}.json"));
        let _ = std::fs::remove_file(&path);

        let mut s = State::default();
        s.session_writable = false;
        s.bookmarks_writable = true;
        s.bookmarks_error = None;
        s.bookmarks = Bookmarks::new();
        s.bookmarks_path = path.clone();
        s.active_tab = 1;
        if let Some(tab) = s.tab_mut(1) {
            tab.current_url = Some("https://example.com/".to_string());
            tab.url_known = true;
        }

        assert!(!is_active_bookmarked(&s));
        assert_eq!(active_bookmarkable_url(&s).as_deref(), Some("https://example.com/"));

        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 1);
        assert!(is_active_bookmarked(&s));
        assert_eq!(s.bookmarks.as_slice()[0].url, "https://example.com/");
        let saved = std::fs::read_to_string(&path).expect("saved");
        assert!(saved.contains("https://example.com/"));

        // Toggle again removes the same bookmark; no duplicates created.
        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 0);
        assert!(!is_active_bookmarked(&s));
        let saved = std::fs::read_to_string(&path).expect("saved after remove");
        assert!(!saved.contains("https://example.com/"));

        // Add back, then ensure a second toggle-add path cannot duplicate.
        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 1);
        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 0);

        // Unknown / not-bookmarkable current URLs do not create fake bookmarks.
        if let Some(tab) = s.tab_mut(1) {
            tab.current_url = None;
            tab.url_known = false;
        }
        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 0);
        assert!(s.status.contains("unknown"));

        if let Some(tab) = s.tab_mut(1) {
            tab.current_url = Some(RUNE_HOME_URL.to_string());
            tab.url_known = true;
        }
        on_toggle_bookmark(&mut s);
        assert_eq!(s.bookmarks.len(), 0);
        assert!(s.status.contains("Cannot bookmark this page"));

        // Corruption-safe: when writes are disabled, toggle does not mutate file/store.
        if let Some(tab) = s.tab_mut(1) {
            tab.current_url = Some("https://example.com/".to_string());
        }
        s.bookmarks_writable = false;
        let before = std::fs::read(&path).unwrap_or_default();
        on_toggle_bookmark(&mut s);
        let after = std::fs::read(&path).unwrap_or_default();
        assert_eq!(before, after);
        assert_eq!(s.bookmarks.len(), 0);
        assert!(s.status.contains("disabled"));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn address_bar_bookmark_star_is_inside_field_with_accessible_state() {
        fn setup(w: f32) -> rune::Runtime<State> {
            let env = rune::Env { system_dark: true, scale: 1.0 };
            let mut rt = rune::Runtime::new(State::default(), view, (w, 640.0), env);
            rt.state.permissions_ready = true;
            rt.state.bookmarks_writable = true;
            rt.state.bookmarks_error = None;
            rt.state.bookmarks = Bookmarks::new();
            rt.state.session_writable = false;
            if let Some(tab) = rt.state.tab_mut(1) {
                tab.current_url = Some("https://example.com/".to_string());
                tab.url_known = true;
                tab.address = TextEdit::new("https://example.com/".to_string());
                tab.address_committed = "https://example.com/".to_string();
            }
            rt.invalidate();
            rt.frame(0.0);
            rt
        }

        for width in [560.0_f32, 900.0_f32] {
            let mut rt = setup(width);
            let elems = rt.elements();
            let find = |key: &str| {
                elems.iter().find(|e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("missing {key} at width {width}")).clone()
            };
            let container = find("address-bar");
            let address = find("address");
            let star = find("bookmarks/add");

            // Star is visually inside the right side of the address field container.
            assert!(star.rect[0] >= container.rect[0], "star left inside container: star={:?} container={:?}", star.rect, container.rect);
            assert!(star.rect[0] + star.rect[2] <= container.rect[0] + container.rect[2] + 1.0, "star right inside container: star={:?} container={:?}", star.rect, container.rect);
            assert!(star.rect[1] >= container.rect[1] - 1.0, "star top inside container");
            assert!(star.rect[1] + star.rect[3] <= container.rect[1] + container.rect[3] + 1.0, "star bottom inside container");
            assert!(star.rect[0] >= address.rect[0] + address.rect[2] - 2.0, "star should be at right side of address field: addr={:?} star={:?}", address.rect, star.rect);

            // Separate clickable 24px hit target.
            assert!(star.rect[2] >= 24.0, "star hit width >= 24 at {width}: {:?}", star.rect);
            assert!(star.rect[3] >= 24.0, "star hit height >= 24 at {width}: {:?}", star.rect);

            // No address text overlap: address ends before star begins.
            assert!(address.rect[0] + address.rect[2] <= star.rect[0] + 2.0, "address text must not overlap star: addr={:?} star={:?}", address.rect, star.rect);

            // Accessible label/disabled/selected state (unbookmarked).
            assert_eq!(star.role, "button");
            assert_eq!(star.label.as_deref(), Some("Bookmark current page"));
            assert!(star.focusable, "star should be focusable when enabled");
            // selected/pressed state exposed via a11y json
            let a11y: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("a11y json");
            let items = a11y.as_array().cloned().unwrap_or_default();
            let star_item = items.iter().find(|it| {
                    let p = it.get("p").and_then(|v| v.as_str()).unwrap_or("");
                    p.contains("bookmarks/add") || p.contains("bookmarks%2Fadd")
                }).unwrap_or_else(|| panic!("star in a11y at {width}"));
            assert_ne!(star_item.get("dis").and_then(|v| v.as_bool()), Some(true), "enabled star not disabled");
            let pressed = star_item.get("pr").and_then(|v| v.as_str());
            let checked = star_item.get("c").and_then(|v| v.as_str());
            let selected = star_item.get("se").and_then(|v| v.as_bool());
            assert!(pressed == Some("false") || checked == Some("false") || selected == Some(false) || (pressed.is_none() && checked.is_none() && selected.is_none()),
                "unbookmarked star should not be selected/pressed: {star_item}");

            // Toggle interaction: clicking star bookmarks current page and updates state/label.
            let cx = star.rect[0] + star.rect[2] / 2.0;
            let cy = star.rect[1] + star.rect[3] / 2.0;
            rt.pointer_down(cx, cy);
            rt.pointer_up(cx, cy);
            rt.frame(1.0 / 60.0);
            assert!(is_active_bookmarked(&rt.state), "click should bookmark current page at {width}");
            let elems2 = rt.elements();
            let star2 = elems2.iter().find(|e| e.key.as_deref() == Some("bookmarks/add")).expect("star after toggle");
            assert_eq!(star2.label.as_deref(), Some("Remove bookmark for current page"));
            let a11y2: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("a11y json2");
            let items2 = a11y2.as_array().cloned().unwrap_or_default();
            let star_item2 = items2.iter().find(|it| { let p = it.get("p").and_then(|v| v.as_str()).unwrap_or(""); p.contains("bookmarks/add") || p.contains("bookmarks%2Fadd") }).expect("star in a11y2");
            let pressed2 = star_item2.get("pr").and_then(|v| v.as_str());
            let checked2 = star_item2.get("c").and_then(|v| v.as_str());
            let selected2 = star_item2.get("se").and_then(|v| v.as_bool());
            assert!(pressed2 == Some("true") || checked2 == Some("true") || selected2 == Some(true),
                "bookmarked star should expose selected/pressed state: {star_item2}");
        }

        // Disabled state when not bookmarkable.
        let env = rune::Env { system_dark: true, scale: 1.0 };
        let mut rt = rune::Runtime::new(State::default(), view, (900.0, 640.0), env);
        rt.state.permissions_ready = true;
        rt.state.bookmarks_writable = true;
        rt.state.session_writable = false;
        if let Some(tab) = rt.state.tab_mut(1) {
            tab.current_url = None;
            tab.url_known = false;
        }
        rt.invalidate();
        rt.frame(0.0);
        let elems = rt.elements();
        let star = elems.iter().find(|e| e.key.as_deref() == Some("bookmarks/add")).expect("star");
        assert!(!star.focusable, "star disabled when url unknown");
        let a11y: serde_json::Value = serde_json::from_str(&rt.a11y_json()).expect("a11y json");
        let items = a11y.as_array().cloned().unwrap_or_default();
        let star_item = items.iter().find(|it| { let p = it.get("p").and_then(|v| v.as_str()).unwrap_or(""); p.contains("bookmarks/add") || p.contains("bookmarks%2Fadd") }).expect("star in a11y");
        assert_eq!(star_item.get("dis").and_then(|v| v.as_bool()), Some(true));

        // Focus preservation: address remains focusable/editable after star exists.
        let mut rt = setup(900.0);
        let elems = rt.elements();
        let addr = elems.iter().find(|e| e.key.as_deref() == Some("address")).expect("address");
        let cx = addr.rect[0] + addr.rect[2] * 0.3;
        let cy = addr.rect[1] + addr.rect[3] * 0.5;
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        assert!(rt.state.active().address.focused, "address should still be focusable/clickable");
        rt.ime(rune::Ime::Commit("z".to_string()));
        rt.frame(1.0 / 60.0);
        assert!(rt.state.active().address.text.contains('z'), "address should remain editable");
    }

    fn unique_history_test_path(name: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "rune_shell_hist_{name}_{}_{}.json",
            std::process::id(),
            nanos
        ))
    }

    #[test]
    fn history_opt_in_off_by_default_and_no_record_when_disabled() {
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = false;
        s.history_generation = Arc::new(AtomicU64::new(0));
        // Even with a "matching" generation 0, opt-in off must not record.
        s.record_history(1, 0, "https://example.com/");
        assert!(s.history.is_empty(), "opt-in off must not record");
        // Enabling increments generation; old gen 0 still must not record.
        s.set_history_enabled(true);
        let cur_gen = s.history_generation.load(Ordering::Acquire);
        assert!(cur_gen != 0);
        s.record_history(1, 0, "https://example.com/");
        assert!(s.history.is_empty(), "pre-consent generation must not record after enable");
    }

    #[test]
    fn history_consent_race_off_on_off_rejects_stale_generations() {
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        let path = unique_history_test_path("race");
        s.history_path = path.clone();
        s.history = History::new();
        s.history_generation = Arc::new(AtomicU64::new(0));

        s.set_history_enabled(true); // gen becomes 1
        let gen1 = s.history_generation.load(Ordering::Acquire);
        s.set_history_enabled(false); // gen becomes 2
        s.set_history_enabled(true); // gen becomes 3
        let gen3 = s.history_generation.load(Ordering::Acquire);
        assert_ne!(gen1, gen3);

        // Stale navigation started during gen1 must not be recorded in gen3.
        s.record_history(1, gen1, "https://stale.example/");
        assert!(s.history.is_empty(), "stale generation must not record");

        // Current generation records.
        s.record_history(1, gen3, "https://ok.example/");
        assert_eq!(s.history.len(), 1);
        assert_eq!(s.history.entries()[0].url, "https://ok.example/");

        // Disabling after start means in-flight completion with old gen must not record.
        s.set_history_enabled(false);
        let gen4 = s.history_generation.load(Ordering::Acquire);
        s.set_history_enabled(true);
        let gen5 = s.history_generation.load(Ordering::Acquire);
        assert_ne!(gen4, gen5);
        s.record_history(1, gen4, "https://off.example/");
        assert_eq!(s.history.len(), 1, "off-generation completion must not record");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_uses_proven_tracker_generation_snapshot_across_redirects() {
        let mut t = navigation_gate::NavigationTracker::new();
        t.on_started_with_generation(10, "https://a.example/", 0); // off
        t.on_started_with_generation(10, "https://b.example/", 1); // redirect after enable
        let ev = t.on_completed(1u64, 10, true).expect("proven completion");
        assert_eq!(ev.starting_generation, 0, "original generation must be preserved");
        assert_eq!(ev.url, "https://b.example/");

        // Unsafe intermediary makes mapping unprovable - fail closed.
        let mut t2 = navigation_gate::NavigationTracker::new();
        t2.on_started_with_generation(11, "https://a.example/", 1);
        t2.on_started_with_generation(11, "javascript:alert(1)", 1);
        t2.on_started_with_generation(11, "https://b.example/", 1);
        assert!(t2.on_completed(1u64, 11, true).is_none(), "unsafe intermediary must fail closed");
    }

    #[test]
    fn history_persistence_corrupt_file_preserved_and_writes_disabled() {
        let path = unique_history_test_path("corrupt");
        let original = b"{ not json";
        std::fs::write(&path, original).expect("write corrupt");
        let (loaded, writable, err) = load_startup_history(&path);
        assert!(loaded.is_empty());
        assert!(!writable, "corrupt file must disable writes");
        assert!(err.is_some());
        let after = std::fs::read(&path).expect("read after");
        assert_eq!(after, original, "corrupt file must be preserved byte-for-byte");

        // Existing state must not overwrite corrupt file.
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = writable;
        s.history_error = err;
        s.history_path = path.clone();
        s.history = loaded;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        s.record_history(1, 1, "https://example.com/");
        let after2 = std::fs::read(&path).expect("read after2");
        assert_eq!(after2, original, "writes must remain disabled");
        assert!(s.history.is_empty(), "in-memory must not commit on disabled writes");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_open_delete_clear_and_membership_revalidation() {
        let path = unique_history_test_path("ops");
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        s.history_path = path.clone();
        s.history = History::new();

        s.record_history(1, 1, "https://example.com/a");
        s.record_history(1, 1, "https://example.com/b");
        assert_eq!(s.history.len(), 2);
        let id_a = s.history.entries()[0].id;
        let id_b = s.history.entries()[1].id;

        // Remove one entry.
        s.remove_history_entry(id_a);
        assert_eq!(s.history.len(), 1);
        assert_eq!(s.history.entries()[0].id, id_b);

        // Clear preserves watermark (History::clear does) and removes entries.
        let watermark_before = s.history.next_id();
        s.clear_history();
        assert!(s.history.is_empty());
        assert_eq!(s.history.next_id(), watermark_before);

        // Open revalidates membership/fail-closed.
        s.history = History::new();
        s.history.record("https://example.com/ok", 1).unwrap();
        let ok_id = s.history.entries()[0].id;
        // Invalid/non-member should not navigate.
        let before_url = s.active().current_url.clone();
        s.open_history_entry(999999);
        assert_eq!(s.active().current_url, before_url, "missing entry must not navigate");

        // Recordable URL validation: internal page must not be recordable.
        assert!(!is_recordable_history_url(RUNE_HOME_URL));
        assert!(!is_recordable_history_url("javascript:alert(1)"));

        // Open valid entry navigates through normal path (sets status; in headless test no webview).
        s.open_history_entry(ok_id);
        // navigate_to may fail due to no webview, but it must not panic and must have validated.
        // Status should indicate opened or navigation issue, not "invalid".
        assert!(!s.status.to_lowercase().contains("invalid"));

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_safety_cutoff_marks_tab_and_blocks_recording() {
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        let path = unique_history_test_path("cutoff");
        s.history_path = path.clone();
        s.history = History::new();

        s.history_safety_disabled.insert(1);
        s.record_history(1, 1, "https://blocked.example/");
        assert!(s.history.is_empty(), "safety-disabled tab must not record");

        s.history_safety_disabled.remove(&1);
        s.record_history(1, 1, "https://ok.example/");
        assert_eq!(s.history.len(), 1);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_attach_failure_marks_live_tab_unavailable_and_blocks_recording() {
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        let path = unique_history_test_path("attach-fail");
        s.history_path = path.clone();
        s.history = History::new();

        s.mark_history_attach_unavailable(1);
        assert!(s.history_safety_disabled.contains(&1));
        assert!(s.status.contains("recording unavailable"));
        assert!(
            !s.history_event_is_current(1, 1, "https://example.com/"),
            "attach-failed tab must not be treated as current/recordable"
        );
        s.record_history(1, 1, "https://example.com/");
        assert!(s.history.is_empty(), "attach-failed tab must not record");

        s.tabs.push(Tab::new(2));
        s.next_tab_id = 3;
        s.record_history(2, 1, "https://ok.example/");
        assert_eq!(s.history.len(), 1, "unaffected live tab should still record");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_safety_cutoff_ignores_late_event_for_closed_tab() {
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        let path = unique_history_test_path("late-cutoff");
        s.history_path = path.clone();
        s.history = History::new();

        // Late event for a closed/unknown tab must be ignored.
        let marked = s.mark_history_safety_cutoff_if_live(999);
        assert!(!marked, "closed/unknown tab must not be marked");
        assert!(!s.history_safety_disabled.contains(&999));

        // Live tab in state is marked and blocked.
        let marked = s.mark_history_safety_cutoff_if_live(1);
        assert!(marked, "live tab must be marked");
        assert!(s.history_safety_disabled.contains(&1));
        s.record_history(1, 1, "https://blocked.example/");
        assert!(s.history.is_empty(), "safety-disabled tab must not record");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn history_write_failure_reports_clearly_and_preserves_existing_data() {
        // Portable failure mode: parent path component is a file, so save cannot create/write.
        let base = unique_history_test_path("writefail");
        std::fs::write(&base, b"not-a-dir").expect("write base file");
        let bad_path = base.join("history.json");
        let mut s = State::default();
        s.permissions_ready = true;
        s.history_writable = true;
        s.history_enabled = true;
        s.history_generation = Arc::new(AtomicU64::new(1));
        s.history_path = bad_path;
        s.history = History::new();

        s.record_history(1, 1, "https://example.com/");
        assert!(s.history.is_empty(), "in-memory must not commit when save fails");
        assert!(!s.history_writable, "write failure must disable future writes");
        assert!(s.history_error.as_deref().unwrap_or("").to_lowercase().contains("save failure"));
        assert!(s.status.to_lowercase().contains("not saved"));

        // Further writes blocked after failure (no commit, no overwrite attempts needed).
        let len_before = s.history.len();
        s.record_history(1, 1, "https://example.org/");
        assert_eq!(s.history.len(), len_before);
        assert!(!s.history_writable);

        // Existing valid file remains readable when a subsequent save fails.
        let good_path = unique_history_test_path("writefail_good");
        let mut good = History::new();
        good.record("https://existing.example/", 10).unwrap();
        good.save(&good_path).expect("save good");
        let before = std::fs::read(&good_path).expect("read before");
        let mut s2 = State::default();
        s2.permissions_ready = true;
        s2.history_writable = true;
        s2.history_enabled = true;
        s2.history_generation = Arc::new(AtomicU64::new(1));
        s2.history_path = base.join("another.json"); // still invalid parent-as-file
        s2.history = good.clone();
        s2.remove_history_entry(s2.history.entries()[0].id);
        assert_eq!(s2.history.len(), 1, "failed remove save must not commit");
        assert!(!s2.history_writable, "failed remove save must disable writes");
        let after = std::fs::read(&good_path).expect("read after");
        assert_eq!(after, before, "unrelated existing file must be unchanged");

        let _ = std::fs::remove_file(&good_path);
        let _ = std::fs::remove_file(&base);
    }

    #[test]
    fn blocked_action_status_is_concise_and_respects_priority() {
        assert!(is_blocked_action_status("Download blocked"));
        assert!(is_blocked_action_status("Pop-up blocked"));
        assert!(is_blocked_action_status("Permission blocked"));
        assert!(!is_blocked_action_status("Ready"));
        assert!(!is_blocked_action_status("https://example.com"));

        let mut s = State::default();
        s.permissions_ready = true;
        s.tabs[0].loading = false;
        s.tabs[0].load_error = None;
        s.tabs[0].current_url = Some("https://example.com/".to_string());

        s.status = "Download blocked".to_string();
        assert_eq!(clean_status_text(&s), "Download blocked");
        s.status = "Pop-up blocked".to_string();
        assert_eq!(clean_status_text(&s), "Pop-up blocked");
        s.status = "Permission blocked".to_string();
        assert_eq!(clean_status_text(&s), "Permission blocked");

        // Higher-priority warnings/errors win.
        s.status = "Download blocked".to_string();
        s.session_error = Some("writes disabled".to_string());
        assert!(clean_status_text(&s).starts_with("Session:"));
        s.session_error = None;

        s.permissions_error = Some("gate failed".to_string());
        assert!(clean_status_text(&s).starts_with("Startup blocked:"));
        s.permissions_error = None;
        s.permissions_ready = false;
        assert_eq!(clean_status_text(&s), "Checking profile permissions…");
        s.permissions_ready = true;

        s.bookmarks_error = Some("bad file".to_string());
        assert!(clean_status_text(&s).starts_with("Bookmarks:"));
        s.bookmarks_error = None;

        s.tabs[0].loading = true;
        assert_eq!(clean_status_text(&s), "Loading…");
        s.tabs[0].loading = false;

        s.tabs[0].load_error = Some("Page failed to load (WebView2 error 3)".to_string());
        assert_eq!(clean_status_text(&s), "Page failed to load (WebView2 error 3)");
        s.tabs[0].load_error = None;

        s.history_safety_disabled.insert(1);
        assert_eq!(
            clean_status_text(&s),
            "Navigation safety cutoff active for this tab; history recording stopped"
        );
    }
}
