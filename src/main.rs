#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod accelerators;
#[cfg(windows)]
mod audio_webview;
#[cfg(windows)]
mod context_menu_webview;
#[cfg(debug_assertions)]
mod dev_ui;
#[cfg(windows)]
mod favicon_webview;
#[cfg(windows)]
mod find_webview;
#[cfg(windows)]
mod fullscreen_webview;
#[cfg(windows)]
mod navigation;
#[cfg(windows)]
mod shield_webview;
/// Stub so `src/navigation.rs` (compiled in the bin crate) can resolve
/// `crate::tabs::TabId` like it does in the lib crate.
mod tabs {
    pub use pulse_browser::tabs::TabId;
}
#[cfg(windows)]
mod permissions;
#[cfg(windows)]
mod privacy_webview;
mod start_page;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::{Duration, Instant};

use pulse_browser::bookmarks::{Bookmark, BookmarkError, Bookmarks, validate_bookmark_url};
use pulse_browser::history::{History, HistoryError};
use pulse_browser::import::{self, BrowserSource};
use pulse_browser::preferences::{
    ALLOWED_SLEEP_SECS, Density, LayoutMode, MAX_DRAWER_WIDTH, MIN_DRAWER_WIDTH, Preferences,
    PreferencesError, SearchEngine, ThemePalette, ThemePreset, TrackingPrevention, WallpaperPreset,
    validate_hex_color,
};
use pulse_browser::session::{self, Session, SessionError};
use pulse_browser::shield::ShieldEngine;
use pulse_browser::site_permissions::{
    SitePermission, SitePermissions, SitePermissionsError, normalize_origin,
};
use pulse_browser::tab_sleep;
use pulse_browser::tabs::{TabId, Tabs};
use serde::{Deserialize, Serialize};
use url::Url;
#[cfg(windows)]
use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy},
    window::{Fullscreen, Icon, Window, WindowId},
};
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionKind, PermissionResponse, Rect, WebContext,
    WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize},
    http::{
        Response,
        header::{CONTENT_TYPE, HeaderName},
    },
};

/// Height of the trusted chrome webview in top mode: tab strip (38px) + toolbar (48px).
const TOOLBAR_HEIGHT: u32 = 86;
/// Height of the always-visible Bookmarks Bar when pinned in top mode.
const BOOKMARKS_BAR_HEIGHT: u32 = 34;
/// Extra height of the compact Find-in-Page / Bookmarks bar. Native-owned.
/// request closed/compact/open but never an arbitrary size.
const COMPACT_PANEL_HEIGHT: u32 = 52;
/// Extra height of the expandable panels. Native-owned; the trusted chrome can
/// request closed/compact/open but never an arbitrary size.
const PANEL_HEIGHT: u32 = 220;
/// Width of the vertical sidebar when no panel is open.
const SIDEBAR_WIDTH: u32 = 240;
/// Width of the vertical sidebar when a panel is open.
const SIDEBAR_PANEL_WIDTH: u32 = 340;
/// Page webviews keep at least this many logical pixels of width in sidebar mode when room permits.
const MIN_PAGE_WIDTH: u32 = 300;
/// Page webviews are never squeezed below this many logical pixels.
const MIN_PAGE_HEIGHT: u32 = 120;
/// Window minimum width.
const MIN_WIDTH: u32 = 560;
/// Window minimum height: toolbar + panel + a usable page.
const MIN_INNER_HEIGHT: u32 = TOOLBAR_HEIGHT + PANEL_HEIGHT + MIN_PAGE_HEIGHT;

/// Native-owned panel size mode. Chrome selects from this closed set only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PanelMode {
    Closed,
    Compact,
    Open,
}

/// Native-owned right-side slide-in drawer panel (Top layout mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrawerPanel {
    None,
    History,
    Downloads,
    Bookmarks,
    Customize,
}

impl DrawerPanel {
    fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" => Some(Self::None),
            "history" => Some(Self::History),
            "downloads" => Some(Self::Downloads),
            "bookmarks" => Some(Self::Bookmarks),
            "customize" => Some(Self::Customize),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::None => "",
            Self::History => "history",
            Self::Downloads => "downloads",
            Self::Bookmarks => "bookmarks",
            Self::Customize => "customize",
        }
    }
}

/// Exact local start-page URL. Canonical `pulse-home://localhost/` is only the
/// post-revert handler form; it is never persisted or accepted as a tab URL.
const START_PAGE_URL: &str = "https://pulse-home.localhost/";
const HOME: &str = START_PAGE_URL;
const CHROME_URL: &str = "pulse://localhost/";
const CHROME_DRAWER_URL: &str = "pulse://localhost/drawer";
const CHROME_SETTINGS_URL: &str = "pulse://localhost/settings";
/// Upper bound for one IPC body. Chrome commands are tiny; anything larger is
/// not a legitimate request.
const MAX_IPC_BYTES: usize = 4096;
/// Fail-closed deadline for the startup permission revocation. If WebView2 never
/// reports completion, exit before any page webview is created.
const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for a `bookmark.open`/`bookmark.remove` URL/JSON payload.
const MAX_BOOKMARK_TARGET_BYTES: usize = 2048;
/// Interval between background-tab sleep sweeps.
const SLEEP_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum number of recently closed tabs kept for Ctrl+Shift+T.
const MAX_CLOSED_TABS: usize = 20;
/// Minimum/maximum/step page zoom factors.
const MIN_ZOOM: f64 = 0.5;
const MAX_ZOOM: f64 = 2.0;
const ZOOM_STEP: f64 = 0.1;

#[derive(Deserialize)]
struct Command {
    action: String,
    #[serde(default)]
    value: String,
}

/// `bookmark.open`/`bookmark.remove` payload. Accepts a bare URL string or
/// `{"url": "..."}`; malformed values are rejected. Membership in the native
/// bookmark list is checked separately; `MAX_IPC_BYTES` bounds size.
#[derive(Deserialize)]
struct BookmarkTarget {
    url: String,
}

#[derive(Serialize)]
struct TabState<'a> {
    id: u64,
    url: &'a str,
    title: &'a str,
    active: bool,
    sleeping: bool,
    loading: bool,
    pinned: bool,
    private: bool,
    audible: bool,
    muted: bool,
    favicon: &'a str,
    workspace: &'static str,
}

/// Built-in Opera GX-style tab workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
enum WorkspaceId {
    #[default]
    General,
    Gaming,
    Work,
    Study,
}

impl WorkspaceId {
    const ALL: [Self; 4] = [Self::General, Self::Gaming, Self::Work, Self::Study];

    fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "general" => Some(Self::General),
            "gaming" => Some(Self::Gaming),
            "work" => Some(Self::Work),
            "study" => Some(Self::Study),
            _ => None,
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Gaming => "gaming",
            Self::Work => "work",
            Self::Study => "study",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Gaming => "Gaming",
            Self::Work => "Work",
            Self::Study => "Study",
        }
    }
}

#[derive(Serialize)]
struct WorkspaceItem {
    id: &'static str,
    label: &'static str,
    count: usize,
}

#[derive(Serialize)]
struct WorkspaceState {
    active: &'static str,
    items: Vec<WorkspaceItem>,
}

#[derive(Serialize)]
struct BookmarkView<'a> {
    url: &'a str,
    title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    favicon: &'a str,
}

#[derive(Deserialize)]
struct BookmarkEditCommand {
    url: String,
    title: String,
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Deserialize)]
struct BookmarkAddCommand {
    #[serde(default)]
    title: String,
    #[serde(default)]
    folder: Option<String>,
}

#[derive(Clone, Serialize)]
struct DownloadRecord {
    id: u64,
    filename: String,
    path: String,
    status: String,
}

#[derive(Serialize)]
struct SitePermissionsState {
    origin: String,
    grants: Vec<&'static str>,
    writable: bool,
    error: String,
}

#[derive(Deserialize)]
struct SitePermissionCommand {
    permission: String,
    allowed: bool,
}

#[derive(Clone, Serialize)]
struct ImporterOption {
    id: &'static str,
    label: &'static str,
}

#[derive(Serialize)]
struct ShieldState {
    enabled: bool,
    tab_blocked: u64,
    total_blocked: u64,
    rules: usize,
}

#[derive(Serialize)]
struct PreferencesState<'a> {
    preset: &'static str,
    accent_override: Option<&'a str>,
    density: &'static str,
    layout: &'static str,
    glow: bool,
    sleep_after_secs: u64,
    search_engine: &'static str,
    shield_enabled: bool,
    shield_rules: usize,
    sounds: bool,
    allow_new_tab_links: bool,
    allow_downloads: bool,
    tracking_prevention: &'static str,
    https_first: bool,
    clear_cookies_on_exit: bool,
    password_autosave: bool,
    remember_history: bool,
    show_bookmarks_bar: bool,
    drawer_width: u32,
    wallpaper_preset: &'static str,
    wallpaper_blur: u8,
    wallpaper_dim: u8,
    has_custom_wallpaper: bool,
    widget_clock: bool,
    widget_stats: bool,
    widget_note: bool,
    widget_note_text: String,
    importers: Vec<ImporterOption>,
    palette: ThemePalette,
    writable: bool,
    error: &'a str,
}

#[derive(Serialize)]
struct PerformanceState {
    total_tabs: usize,
    loaded_tabs: usize,
    sleeping_tabs: usize,
}

#[derive(Serialize)]
struct NavState {
    can_back: bool,
    can_forward: bool,
}

enum BrowserEvent {
    Command(String),
    Navigated {
        tab: TabId,
        url: String,
    },
    PermissionsChecked(Result<(), String>),
    PermissionsTimedOut,
    /// `navigation::` observer. `apply_navigation` does NOT prove success.
    /// History uses only `IsSuccess` + `NavigationStarting` + `navigation_id`.
    #[cfg(windows)]
    NavigationCompleted(navigation::NavigationCompleted),
    /// One-shot, per-tab navigation tracker fail-closed notice. No URL.
    #[cfg(windows)]
    NavigationSafetyDisabled(navigation::NavigationSafetyDisabled),
    /// Debug-only notification that a local UI HTML file changed on disk.
    #[cfg(debug_assertions)]
    DevUiReload(dev_ui::DevUiReload),
    /// Periodic check to put idle background tabs to sleep.
    SleepSweep,
    /// Document title updated for a tab (in-memory only; never persisted).
    TitleChanged {
        tab: TabId,
        title: String,
    },
    /// Main-frame page load started or finished for a tab.
    PageLoadChanged {
        tab: TabId,
        loading: bool,
    },
    /// Pulse Shield blocked an ad/tracker request in a tab.
    #[cfg(windows)]
    ShieldBlocked {
        tab: TabId,
    },
    /// Opt-in or user-gesture new-tab link request intercepted safely.
    NewTabRequested {
        url: String,
        background: bool,
    },
    /// Popup blocked while new-tab links are disabled.
    PopupBlocked,
    /// Download blocked while downloads are disabled.
    DownloadBlocked,
    /// Opt-in download started into the Downloads directory.
    DownloadStarted {
        id: u64,
        filename: String,
        path: String,
    },
    /// Opt-in download completed or failed.
    DownloadFinished {
        id: Option<u64>,
        filename: String,
        success: bool,
    },
    /// Global shortcut captured inside a focused page WebView2.
    #[cfg(windows)]
    Accelerator(accelerators::AcceleratorAction),
    /// Tab audio playback started or stopped.
    #[cfg(windows)]
    AudioPlayingChanged {
        tab: TabId,
        playing: bool,
    },
    /// Native Find-in-Page match counts updated.
    #[cfg(windows)]
    FindCounts {
        tab: TabId,
        active: i32,
        total: i32,
    },
    /// Site permission request denied by default policy.
    PermissionDenied {
        tab: TabId,
        origin: String,
        kind: SitePermission,
    },
    /// Background Shield filter list update completed.
    ShieldListsUpdated {
        result: Result<usize, String>,
        silent: bool,
    },
    /// Non-destructive WebView2 tab suspension completed.
    #[cfg(windows)]
    TabSuspended {
        tab: TabId,
        ok: bool,
    },
    /// Profile cookie/site-data cleanup completed.
    #[cfg(windows)]
    BrowsingDataCleared(Result<(), String>),
    #[cfg(windows)]
    AutofillDataCleared(Result<(), String>),
    /// Native file picker returned an optional `bookmarks.html` path.
    HtmlBookmarkImportPicked(Option<PathBuf>),
    WallpaperPicked(Option<PathBuf>),
    /// Real PNG favicon fetched for a tab as a `data:image/png;base64,...` URI.
    #[cfg(windows)]
    FaviconChanged {
        tab: TabId,
        data_uri: Option<String>,
    },
    /// HTML5 element fullscreen state changed for a tab (e.g. YouTube video).
    #[cfg(windows)]
    FullscreenChanged {
        tab: TabId,
        fullscreen: bool,
    },
}

/// Result of applying one asynchronous navigation event to the tab model.
#[derive(Debug, PartialEq, Eq)]
enum NavigationUpdate {
    /// Unknown (closed) tab or unchanged URL: drop the event.
    Ignored,
    /// A background tab changed URL.
    Background,
    /// The active tab changed URL.
    Active,
}

struct App {
    proxy: EventLoopProxy<BrowserEvent>,
    window: Option<Window>,
    chrome: Option<WebView>,
    /// Lazy right-side slide-in drawer webview (`pulse://localhost/drawer`).
    drawer: Option<WebView>,
    drawer_ready: bool,
    drawer_panel: DrawerPanel,
    pending_customize_tab: Option<&'static str>,
    settings_webview: Option<WebView>,
    settings_open: bool,
    settings_ready: bool,
    pending_settings_section: Option<&'static str>,
    active_workspace: WorkspaceId,
    tab_workspaces: HashMap<TabId, WorkspaceId>,
    workspace_last_tab: HashMap<WorkspaceId, TabId>,
    drawer_width: u32,
    /// Tab model. The active tab is tracked by [`TabId`], never by index.
    tabs: Tabs,
    /// One independent webview (and therefore one independent history stack)
    /// per open tab.
    pages: HashMap<TabId, WebView>,
    /// Observer subscriptions by `TabId`; retained for webview lifetime.
    /// Removed (unregistering both handlers) before page webview drop.
    /// Observer events are discarded; no history capture/persistence/UI.
    #[cfg(windows)]
    navigation_subscriptions: HashMap<TabId, navigation::NavigationSubscription>,
    /// Pulse Shield WebView2 request-interception subscriptions by `TabId`.
    #[cfg(windows)]
    shield_subscriptions: HashMap<TabId, shield_webview::ShieldSubscription>,
    /// Global keyboard shortcut subscriptions by `TabId`.
    #[cfg(windows)]
    accelerator_subscriptions: HashMap<TabId, accelerators::AcceleratorSubscription>,
    /// Audio playing state subscriptions by `TabId`.
    #[cfg(windows)]
    audio_subscriptions: HashMap<TabId, audio_webview::AudioSubscription>,
    /// Real favicon event subscriptions by `TabId`.
    #[cfg(windows)]
    favicon_subscriptions: HashMap<TabId, favicon_webview::FaviconSubscription>,
    /// HTML5 fullscreen event subscriptions by `TabId`.
    #[cfg(windows)]
    fullscreen_subscriptions: HashMap<TabId, fullscreen_webview::FullscreenSubscription>,
    /// Page link context-menu subscriptions by `TabId`.
    #[cfg(windows)]
    context_menu_subscriptions: HashMap<TabId, context_menu_webview::ContextMenuSubscription>,
    /// Shared native Brave `adblock-rust` filter engine.
    shield_engine: Arc<RwLock<ShieldEngine>>,
    /// Base `%LOCALAPPDATA%\Pulse Browser` directory (for `shield.dat` snapshot cache).
    data_directory: PathBuf,
    /// Path to user/downloaded `filters.txt`.
    filters_path: PathBuf,
    /// Per-site permission persistence (default DENY).
    site_permissions_path: PathBuf,
    site_permissions: Arc<RwLock<SitePermissions>>,
    site_permissions_writable: bool,
    site_permissions_error: Option<String>,
    /// Live current URL per tab shared with the permission handler.
    tab_current_urls: HashMap<TabId, Arc<RwLock<String>>>,
    /// Pinned, private (incognito), audible, and muted tab sets.
    pinned_tabs: HashSet<TabId>,
    private_tabs: HashSet<TabId>,
    audible_tabs: HashSet<TabId>,
    muted_tabs: HashSet<TabId>,
    /// Session downloads list and opaque id counter.
    downloads: Vec<DownloadRecord>,
    next_download_id: Arc<AtomicU64>,
    /// Shared lock-free enable flags read from WebView2 callbacks.
    shield_enabled_flag: Arc<AtomicBool>,
    shield_updating: Arc<AtomicBool>,
    allow_new_tab_links_flag: Arc<AtomicBool>,
    allow_downloads_flag: Arc<AtomicBool>,
    /// Per-tab and session-total blocked request counts.
    shield_blocked_counts: HashMap<TabId, u64>,
    shield_total_blocked: u64,
    shield_total_blocked_shared: Arc<AtomicU64>,
    tabs_telemetry: Arc<RwLock<(usize, usize)>>,
    wallpaper_path: PathBuf,
    wallpaper_bytes: Arc<RwLock<Option<Vec<u8>>>>,
    /// Last time `push_shield` was sent during a burst of blocked trackers.
    last_shield_push: Option<Instant>,
    /// Cached installed Chromium bookmark importers detected once at startup.
    detected_importers: Vec<ImporterOption>,
    /// Set by `"window.close"` IPC so the event loop exits cleanly.
    exit_requested: bool,
    /// Fallback downloads folder if `%USERPROFILE%\Downloads` is unavailable.
    downloads_fallback_dir: PathBuf,
    /// Opt-in history. Default OFF every launch. No recording until enabled.
    history_enabled: bool,
    history_path: PathBuf,
    history: History,
    /// False after load failure / write failure: history writes rejected.
    history_writable: bool,
    history_error: Option<String>,
    /// Shared `Arc<AtomicU64>`, `0` disabled. `fetch_add` every toggle.
    history_generation: Arc<AtomicU64>,
    /// Tabs whose navigation tracker failed closed. Independent of consent:
    /// history recording is rejected for these tabs until the tab is closed.
    history_safety_disabled: HashSet<TabId>,
    session_path: Option<PathBuf>,
    session_tx: Option<std::sync::mpsc::Sender<(PathBuf, Session)>>,
    session_worker: Option<thread::JoinHandle<()>>,
    web_context: WebContext,
    permissions_ready: bool,
    permission_completion: Arc<AtomicBool>,
    /// Native-owned panel layout mode; chrome can request closed/compact/open
    /// but cannot set arbitrary sizes.
    panel_mode: PanelMode,
    /// Bookmark storage path; read/write only, never remote content.
    bookmarks_path: PathBuf,
    /// Native source of truth; only updated after a successful `save`.
    bookmarks: Bookmarks,
    /// False after a bookmark load failure: mutations are rejected.
    bookmarks_writable: bool,
    /// Visible bookmark error to surface in chrome.
    bookmarks_error: Option<String>,
    /// Theme and performance preferences path.
    preferences_path: PathBuf,
    /// Shared preferences state (read by the `pulse-home` protocol handler).
    preferences: Arc<RwLock<Preferences>>,
    /// False after a preferences load failure: mutations are rejected.
    preferences_writable: bool,
    /// Standing preferences error surfaced in the Customize panel.
    preferences_error: Option<String>,
    /// Last time each tab was active, used to sleep idle background tabs.
    last_active: HashMap<TabId, Instant>,
    /// Loaded background tabs soft-suspended via `TrySuspend` (zero reload on resume).
    suspended_tabs: HashSet<TabId>,
    /// Bounded LIFO stack of recently closed allowed URLs for reopen-closed-tab.
    closed_tabs: Vec<String>,
    /// In-memory page titles per tab (never written to history or session).
    tab_titles: HashMap<TabId, String>,
    /// In-memory PNG favicon data URIs per tab.
    tab_favicons: HashMap<TabId, String>,
    /// Bounded cache of PNG favicon data URIs keyed by hostname for bookmark chips.
    host_favicons: Arc<RwLock<HashMap<String, String>>>,
    favicons_path: PathBuf,
    /// Whether the browser window is currently in fullscreen mode (`F11` or HTML5 video).
    is_fullscreen: bool,
    /// Tabs currently loading a page.
    loading_tabs: HashSet<TabId>,
    /// Per-tab zoom scale factor (default `1.0`).
    tab_zooms: HashMap<TabId, f64>,
    /// Shared validated bookmark snapshot for the zero-JS start-page Speed Dial.
    speed_dial_bookmarks: Arc<RwLock<Vec<Bookmark>>>,
    /// Debug-only live-reload paths when `PULSE_DEV_UI=1` is set.
    #[cfg(debug_assertions)]
    dev_ui: Option<dev_ui::DevUiPaths>,
    error: Option<String>,
}

/// Height of the trusted chrome webview in top layout. When the persistent
/// bookmarks bar or a panel is open, native-clamped height is added under the
/// toolbar so chrome never overlaps pages.
fn chrome_height(height: u32, show_bookmarks_bar: bool, panel_mode: PanelMode) -> u32 {
    let base = TOOLBAR_HEIGHT
        + if show_bookmarks_bar {
            BOOKMARKS_BAR_HEIGHT
        } else {
            0
        };
    let desired = match panel_mode {
        PanelMode::Closed => 0,
        PanelMode::Compact => COMPACT_PANEL_HEIGHT,
        PanelMode::Open => PANEL_HEIGHT,
    };
    let panel_extra = desired.min(height.saturating_sub(base + MIN_PAGE_HEIGHT));
    base + panel_extra
}

/// Height of each page webview below the chrome; never negative, at least 1.
fn page_height(height: u32, show_bookmarks_bar: bool, panel_mode: PanelMode) -> u32 {
    height
        .saturating_sub(chrome_height(height, show_bookmarks_bar, panel_mode))
        .max(1)
}

/// Width of the vertical sidebar chrome webview in sidebar layout.
fn sidebar_width(width: u32, panel_mode: PanelMode) -> u32 {
    let desired = match panel_mode {
        PanelMode::Closed => SIDEBAR_WIDTH,
        PanelMode::Compact | PanelMode::Open => SIDEBAR_PANEL_WIDTH,
    };
    let max_allowed = width.saturating_sub(MIN_PAGE_WIDTH);
    if max_allowed >= 120 {
        desired.min(max_allowed)
    } else {
        desired.min((width / 2).max(1)).max(1)
    }
}

fn chrome_bounds(
    width: u32,
    height: u32,
    layout: LayoutMode,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
) -> Rect {
    match layout {
        LayoutMode::Top => Rect {
            position: LogicalPosition::new(0, 0).into(),
            size: LogicalSize::new(
                width.max(1),
                chrome_height(height, show_bookmarks_bar, panel_mode),
            )
            .into(),
        },
        LayoutMode::Sidebar => Rect {
            position: LogicalPosition::new(0, 0).into(),
            size: LogicalSize::new(sidebar_width(width, panel_mode), height.max(1)).into(),
        },
    }
}

/// Logical width of the right-side drawer in Top layout mode, clamped to
/// `[MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH]` while preserving `MIN_PAGE_WIDTH`
/// whenever the window has room.
fn effective_drawer_width(
    window_width: u32,
    layout: LayoutMode,
    drawer_panel: DrawerPanel,
    requested_width: u32,
) -> u32 {
    if layout != LayoutMode::Top || drawer_panel == DrawerPanel::None {
        return 0;
    }
    let clamped = requested_width.clamp(MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH);
    let max_allowed = window_width.saturating_sub(MIN_PAGE_WIDTH);
    if max_allowed >= MIN_DRAWER_WIDTH {
        clamped.min(max_allowed)
    } else {
        clamped.min((window_width / 2).max(1)).max(1)
    }
}

fn page_bounds(
    width: u32,
    height: u32,
    layout: LayoutMode,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
    drawer_w: u32,
) -> Rect {
    match layout {
        LayoutMode::Top => {
            let y = chrome_height(height, show_bookmarks_bar, panel_mode);
            Rect {
                position: LogicalPosition::new(0, y).into(),
                size: LogicalSize::new(
                    width.saturating_sub(drawer_w).max(1),
                    page_height(height, show_bookmarks_bar, panel_mode),
                )
                .into(),
            }
        }
        LayoutMode::Sidebar => {
            let x = sidebar_width(width, panel_mode);
            Rect {
                position: LogicalPosition::new(x, 0).into(),
                size: LogicalSize::new(width.saturating_sub(x).max(1), height.max(1)).into(),
            }
        }
    }
}

fn drawer_bounds(
    width: u32,
    height: u32,
    show_bookmarks_bar: bool,
    panel_mode: PanelMode,
    drawer_w: u32,
) -> Rect {
    let y = chrome_height(height, show_bookmarks_bar, panel_mode);
    let w = drawer_w.max(1).min(width.max(1));
    let x = width.saturating_sub(w);
    Rect {
        position: LogicalPosition::new(x, y).into(),
        size: LogicalSize::new(w, page_height(height, show_bookmarks_bar, panel_mode)).into(),
    }
}

/// Returns true when `url` belongs to the trusted chrome origin.
///
/// Windows maps custom protocols to `http://<name>.localhost`, while
/// macOS/Linux keep `<name>://localhost`. Only exact canonical lowercase
/// origins are accepted. Raw percent encoding, backslashes, userinfo, explicit
/// ports (including defaults), query, fragment, non-ASCII and case variants are
/// rejected. Path is checked separately by [`is_chrome_url`]. Wry's actual
/// `pulse.localhost` request source remains `http://pulse.localhost/`.
fn is_chrome_origin(value: &str) -> bool {
    let raw = value;
    if raw != raw.trim() || !raw.is_ascii() || raw != raw.to_ascii_lowercase() || raw.contains('\\')
    {
        return false;
    }
    // Reject `@`, `%`, and explicit port in raw authority before `Url::parse`
    // can discard empty userinfo or normalize a default port away.
    if raw_authority(raw).is_some_and(|authority| {
        authority.contains('@') || authority.contains('%') || authority.contains(':')
    }) {
        return false;
    }
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if url.query().is_some() || url.fragment().is_some() {
        return false;
    }
    is_chrome_origin_parts(&url)
}

fn is_chrome_origin_parts(url: &Url) -> bool {
    if url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    matches!(
        (url.scheme(), url.host_str()),
        ("pulse", Some("localhost")) | ("http", Some("pulse.localhost"))
    )
}

/// The chrome webview may only (re)load its own root document.
fn is_chrome_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    is_chrome_origin(value)
        && matches!(url.path(), "/" | "/index.html" | "/drawer" | "/settings")
        && url.query().is_none()
        && url.fragment().is_none()
}

/// Raw authority before path/query/fragment; backslash is a separator for http(s).
fn raw_authority(value: &str) -> Option<&str> {
    let scheme_end = value.find(':')?;
    let mut rest = &value[scheme_end + 1..];
    while rest.starts_with('/') || rest.starts_with('\\') {
        rest = &rest[1..];
    }
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Reject any raw userinfo, including empty `@`.
fn has_raw_userinfo(value: &str) -> bool {
    raw_authority(value).is_some_and(|authority| authority.contains('@'))
}

/// Basic scheme/userinfo gate. Reserved start-page namespaced URLs are handled
/// by [`is_allowed_page_url`] before any parser normalization can hide a port.
fn is_page_url(value: &str) -> bool {
    !has_raw_userinfo(value)
        && Url::parse(value)
            .map(|url| {
                matches!(url.scheme(), "http" | "https")
                    && url.username().is_empty()
                    && url.password().is_none()
            })
            .unwrap_or(false)
}

/// Reserved `pulse-home` namespace. Check raw first and `url::Url` normalized
/// form after: percent-encoded/Unicode dots, backslashes, case, default ports,
/// query/fragment/path cannot hide the reserved host. Unrelated external
/// `pulse-home.*` domains are not reserved.
fn is_reserved_start_namespace(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("pulse-home:") {
        return true;
    }
    // `pulse-home\localhost` is not `pulse-home.localhost`, but raw
    // backslash variants are rejected for the reserved namespace.
    if lower.contains("pulse-home\\localhost") {
        return true;
    }
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    if url.scheme() == "pulse-home" {
        return true;
    }
    if !matches!(url.scheme(), "http" | "https") {
        return false;
    }
    matches!(
        url.host_str(),
        Some("pulse-home.localhost") | Some("pulse-home.localhost.")
    )
}

/// Exact exception: the only reserved URL that may enter the tab model.
fn is_start_page_url(value: &str) -> bool {
    value == START_PAGE_URL
}

/// Plain ASCII host form the address resolver may turn into the exact home.
/// Unicode/percent-encoded/backslash variants are deliberately not included.
fn is_bare_start_host(value: &str) -> bool {
    value.eq_ignore_ascii_case("pulse-home.localhost")
}

/// Guard after address resolution: a reserved normalized result is only valid
/// when the user actually typed the exact URL or its plain bare host. Without
/// this, `pulse-home。localhost` or `https://pulse-home.localhost:443/` would
/// normalize into the trusted internal origin.
fn is_allowed_resolved_start(raw: &str, resolved: &str) -> bool {
    if !is_reserved_start_namespace(resolved) {
        return true;
    }
    is_start_page_url(raw) || is_bare_start_host(raw)
}

/// Whether an `add` (new-tab) command may open `url`.
///
/// The empty command is an *internal* new-tab action: the browser itself
/// chooses the exact compile-time `HOME`. It is the only path that may open
/// `HOME` without a typed raw address, and it is pinned to that exact value so
/// encoded hosts or port-spoofed variants cannot ride along. Every non-empty
/// (user-typed) address keeps the full raw-to-resolved start guard.
fn add_command_allowed(raw: &str, url: &str) -> bool {
    if raw.is_empty() {
        url == HOME
    } else {
        is_allowed_resolved_start(raw, url)
    }
}

/// Gate for every URL that may enter the tab model: typed addresses, webview
/// navigations and URLs restored from persistence. Exact raw `START_PAGE_URL`
/// is the only reserved form accepted; raw normalization cannot smuggle it.
fn is_allowed_page_url(value: &str) -> bool {
    let raw = value;
    if is_reserved_start_namespace(raw) {
        return is_start_page_url(raw);
    }
    is_page_url(raw)
}

/// URLs eligible for user history or bookmarks. The local start page and any
/// reserved lookalike are excluded; existing files are never rewritten here.
fn is_recordable_page_url(value: &str) -> bool {
    is_allowed_page_url(value) && !is_reserved_start_namespace(value)
}

/// Records a live tab's fail-closed notice. Late notices for closed tabs are
/// dropped; TabIds are monotonic and never reused.
fn mark_history_safety_disabled(tabs: &Tabs, disabled: &mut HashSet<TabId>, tab: TabId) -> bool {
    if !tabs.contains(tab) {
        return false;
    }
    disabled.insert(tab);
    true
}

fn clear_history_safety_disabled(disabled: &mut HashSet<TabId>, tab: TabId) {
    disabled.remove(&tab);
}

/// Queued completions for disabled tabs (or unknown/closed tabs) never record.
fn history_completion_allowed(tabs: &Tabs, disabled: &HashSet<TabId>, tab: TabId) -> bool {
    tabs.contains(tab) && !disabled.contains(&tab)
}

fn history_safety_warning(disabled: &HashSet<TabId>, active: TabId) -> bool {
    disabled.contains(&active)
}

fn parse_tab_id(value: &str) -> Option<TabId> {
    value.trim().parse::<u64>().ok().map(TabId::from_raw)
}

/// Parses a `bookmark.open`/`bookmark.remove` payload into a normalized
/// http(s) URL without userinfo. Accepts a bare URL or `{"url":"..."}`.
/// Rejects malformed JSON, oversized payloads, and unsafe schemes. Membership
/// in the native bookmark list is checked by the caller.
fn parse_bookmark_target(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_BOOKMARK_TARGET_BYTES {
        return None;
    }
    let candidate = if raw.starts_with('{') {
        serde_json::from_str::<BookmarkTarget>(raw).ok()?.url
    } else {
        raw.to_string()
    };
    if candidate.len() > MAX_BOOKMARK_TARGET_BYTES {
        return None;
    }
    validate_bookmark_url(&candidate)
}

/// Bookmark title: caller title if non-empty, else hostname fallback.
fn bookmark_title(url: &str, title: &str) -> String {
    let title = title.trim();
    if !title.is_empty() {
        return title.to_string();
    }
    Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_string))
        .filter(|host| !host.is_empty())
        .unwrap_or_else(|| url.to_string())
}

/// Loads bookmarks. `NotFound` => empty + writable. Any other error preserves
/// the file, disables writes, surfaces a visible error. No initial save.
fn push_closed_tab(stack: &mut Vec<String>, url: &str) {
    if !is_allowed_page_url(url) {
        return;
    }
    if stack.len() >= MAX_CLOSED_TABS {
        stack.remove(0);
    }
    stack.push(url.to_string());
}

fn pop_closed_tab(stack: &mut Vec<String>) -> Option<String> {
    stack.pop()
}

fn sanitize_tab_title(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(120).collect()
}

/// Decides whether a `NewWindowRequested` callback should open a Pulse tab
/// (`Some(background)`) or be blocked as a popup (`None`).
fn classify_new_window_request(
    allow_new_tab_links: bool,
    ctrl_down: bool,
    shift_down: bool,
    mbutton_pressed: bool,
    lbutton_down: bool,
) -> Option<bool> {
    if ctrl_down || (mbutton_pressed && !lbutton_down) {
        return Some(!shift_down);
    }
    if allow_new_tab_links {
        return Some(false);
    }
    None
}

#[cfg(windows)]
fn poll_new_window_gesture() -> (bool, bool, bool, bool) {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LBUTTON, VK_MBUTTON, VK_SHIFT,
    };
    let (ctrl, shift, mbtn, lbtn) = unsafe {
        (
            GetAsyncKeyState(VK_CONTROL.0 as i32) as u16,
            GetAsyncKeyState(VK_SHIFT.0 as i32) as u16,
            GetAsyncKeyState(VK_MBUTTON.0 as i32) as u16,
            GetAsyncKeyState(VK_LBUTTON.0 as i32) as u16,
        )
    };
    (
        (ctrl & 0x8000) != 0,
        (shift & 0x8000) != 0,
        (mbtn & 0x8001) != 0,
        (lbtn & 0x8000) != 0,
    )
}

#[cfg(windows)]
fn clear_middle_button_latch() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MBUTTON};
    let _ = unsafe { GetAsyncKeyState(VK_MBUTTON.0 as i32) };
}

fn is_temp_test_data_dir(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.contains("\\temp\\") || lower.contains("/temp/")
}

fn clamp_zoom(current: f64, delta: f64) -> f64 {
    let next = (current + delta).clamp(MIN_ZOOM, MAX_ZOOM);
    (next * 10.0).round() / 10.0
}

fn sanitize_download_filename(path: &Path) -> String {
    let raw = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("download.bin");
    let cleaned: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() {
        "download.bin".to_string()
    } else {
        trimmed.chars().take(120).collect()
    }
}

fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
    let candidate = dir.join(filename);
    if !candidate.exists() {
        return candidate;
    }
    let path = Path::new(filename);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);
    let ext = path.extension().and_then(|e| e.to_str());
    for i in 1..1000u32 {
        let name = match ext {
            Some(ext) if !ext.is_empty() => format!("{stem} ({i}).{ext}"),
            _ => format!("{stem} ({i})"),
        };
        let next = dir.join(name);
        if !next.exists() {
            return next;
        }
    }
    candidate
}

fn resolve_downloads_dir(fallback: &Path) -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    fallback.to_path_buf()
}

fn load_startup_site_permissions(path: &Path) -> (SitePermissions, bool, Option<String>) {
    match SitePermissions::load(path) {
        Ok(perms) => (perms, true, None),
        Err(SitePermissionsError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (SitePermissions::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load site permissions; disabling changes: {error}");
            (
                SitePermissions::new(),
                false,
                Some(format!("Site permissions disabled: {error}")),
            )
        }
    }
}

fn load_startup_preferences(path: &Path) -> (Preferences, bool, Option<String>) {
    match Preferences::load(path) {
        Ok(prefs) => (prefs, true, None),
        Err(PreferencesError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (Preferences::default(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load preferences; disabling preference changes: {error}");
            (
                Preferences::default(),
                false,
                Some(format!("Preferences disabled: {error}")),
            )
        }
    }
}

fn load_startup_bookmarks(path: &Path) -> (Bookmarks, bool, Option<String>) {
    match Bookmarks::load(path) {
        Ok(bookmarks) => (bookmarks, true, None),
        Err(BookmarkError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (Bookmarks::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load bookmarks; disabling bookmark changes: {error}");
            (
                Bookmarks::new(),
                false,
                Some(format!("Bookmarks disabled: {error}")),
            )
        }
    }
}

const MAX_HOST_FAVICONS: usize = 256;
const MAX_FAVICONS_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Loads the non-critical persistent favicon cache (`favicons.json`).
/// Invalid, oversized, or non-PNG entries are silently dropped.
fn load_host_favicons(path: &Path) -> HashMap<String, String> {
    let Ok(meta) = std::fs::metadata(path) else {
        return HashMap::new();
    };
    if !meta.is_file() || meta.len() > MAX_FAVICONS_FILE_BYTES {
        return HashMap::new();
    }
    let Ok(bytes) = std::fs::read(path) else {
        return HashMap::new();
    };
    let Ok(raw) = serde_json::from_slice::<HashMap<String, String>>(&bytes) else {
        return HashMap::new();
    };
    let mut out = HashMap::new();
    for (host, uri) in raw {
        if out.len() >= MAX_HOST_FAVICONS {
            break;
        }
        let key = host.trim().to_ascii_lowercase();
        if !key.is_empty()
            && key.is_ascii()
            && !key.chars().any(char::is_whitespace)
            && start_page::is_safe_png_data_uri(&uri)
        {
            out.insert(key, uri);
        }
    }
    out
}

/// Atomically writes the bounded favicon cache (`favicons.json`).
fn save_host_favicons(path: &Path, map: &HashMap<String, String>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(json) = serde_json::to_vec(map) else {
        return;
    };
    if (json.len() as u64) > MAX_FAVICONS_FILE_BYTES {
        return;
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, &json).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Builds the tab model from persisted URLs.
///
/// Every entry passes through [`is_page_url`], so a restored session cannot
/// reintroduce userinfo or a non-`http(s)` scheme. Falls back to [`HOME`] when
/// nothing safe remains. The first safe URL becomes active; callers may select
/// another tab afterwards.
fn tabs_from_restored(urls: impl IntoIterator<Item = String>) -> Tabs {
    let mut safe = urls.into_iter().filter(|url| is_allowed_page_url(url));
    let first = safe.next().unwrap_or_else(|| HOME.to_string());
    let mut tabs = Tabs::new(first);
    for url in safe {
        let _ = tabs.add(url);
    }
    tabs
}

/// Applies a navigation event that carries a tab id.
///
/// Unknown ids are ignored, so an event that arrives after its tab was closed
/// can never be applied to a different tab. Tab ids are monotonic and never
/// reused, which makes this check sufficient.
fn apply_navigation(tabs: &mut Tabs, tab: TabId, url: &str) -> NavigationUpdate {
    if !is_allowed_page_url(url) {
        return NavigationUpdate::Ignored;
    }
    let Some(current) = tabs.get(tab) else {
        return NavigationUpdate::Ignored;
    };
    if current.url() == url {
        return NavigationUpdate::Ignored;
    }
    if !tabs.set_url(tab, url) {
        return NavigationUpdate::Ignored;
    }
    if tabs.active_id() == tab {
        NavigationUpdate::Active
    } else {
        NavigationUpdate::Background
    }
}

/// Returns true when a timed-out permission check should fail closed.
fn permission_check_failed(permissions_ready: bool, has_error: bool) -> bool {
    !permissions_ready && !has_error
}

/// Loads history. `NotFound`=>empty + writable. Any other error preserves
/// file + disables history writes + visible error. No initial save. Default
/// opt-in is separate (`history_enabled=false`, generation=0).
fn load_startup_history(path: &Path) -> (History, bool, Option<String>) {
    match History::load(path) {
        Ok(history) => (history, true, None),
        Err(HistoryError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            (History::new(), true, None)
        }
        Err(error) => {
            eprintln!("Could not load history; disabling history changes: {error}");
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
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

impl App {
    /// Builds a page webview bound to `id`. It has no IPC handler: remote
    /// pages can never reach native commands. Navigation is restricted to
    /// `http`/`https` before the request is allowed.
    fn create_page(&mut self, id: TabId, url: &str, visible: bool) -> Result<WebView, String> {
        let window = self
            .window
            .as_ref()
            .ok_or("window is not ready".to_string())?;
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let proxy = self.proxy.clone();
        let navigation_proxy = proxy.clone();
        let safety_proxy = proxy.clone();
        let title_proxy = proxy.clone();
        let load_proxy = proxy.clone();
        let new_win_proxy = proxy.clone();
        let dl_start_proxy = proxy.clone();
        let dl_done_proxy = proxy.clone();
        let perm_proxy = proxy.clone();
        #[cfg(windows)]
        let shield_proxy = proxy.clone();
        #[cfg(windows)]
        let accel_proxy = proxy.clone();
        #[cfg(windows)]
        let audio_proxy = proxy.clone();
        #[cfg(windows)]
        let favicon_proxy = proxy.clone();
        #[cfg(windows)]
        let fullscreen_proxy = proxy.clone();
        #[cfg(windows)]
        let context_menu_proxy = proxy.clone();
        let allow_new_tab_links = Arc::clone(&self.allow_new_tab_links_flag);
        let shield_enabled_for_popup = Arc::clone(&self.shield_enabled_flag);
        let shield_engine_for_popup = Arc::clone(&self.shield_engine);
        let shield_popup_proxy = proxy.clone();
        let allow_downloads = Arc::clone(&self.allow_downloads_flag);
        let downloads_fallback = self.downloads_fallback_dir.clone();
        let next_dl_id = Arc::clone(&self.next_download_id);
        let last_dl_id: Arc<std::sync::Mutex<Option<u64>>> = Arc::new(std::sync::Mutex::new(None));
        let last_dl_id_done = Arc::clone(&last_dl_id);
        let is_private = self.private_tabs.contains(&id);
        let tab_url_cell = Arc::new(RwLock::new(url.to_string()));
        let tab_url_for_perm = Arc::clone(&tab_url_cell);
        let tab_url_for_nav = Arc::clone(&tab_url_cell);
        let tab_url_for_popup = Arc::clone(&tab_url_cell);
        let site_perms_for_handler = Arc::clone(&self.site_permissions);
        // Build on a blank page: never start remote navigation before both
        // WebView2 observers are installed.
        let layout = self.current_layout();
        let show_bookmarks_bar = self.current_show_bookmarks_bar();
        let drawer_w =
            effective_drawer_width(size.width, layout, self.drawer_panel, self.drawer_width);
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_incognito(is_private)
            .with_devtools(true)
            .with_url("about:blank")
            .with_bounds(page_bounds(
                size.width,
                size.height,
                layout,
                show_bookmarks_bar,
                self.panel_mode,
                drawer_w,
            ))
            .with_visible(visible)
            // Downloads stay fail-closed (false) unless user opts in via Customize.
            .with_download_started_handler(move |url, suggested_path| {
                if !allow_downloads.load(Ordering::Relaxed) || !is_page_url(&url) {
                    let _ = dl_start_proxy.send_event(BrowserEvent::DownloadBlocked);
                    return false;
                }
                let dir = resolve_downloads_dir(&downloads_fallback);
                let _ = std::fs::create_dir_all(&dir);
                let filename = sanitize_download_filename(suggested_path);
                let target = unique_download_path(&dir, &filename);
                let final_name = target
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&filename)
                    .to_string();
                let final_path = target.to_string_lossy().to_string();
                let dl_id = next_dl_id.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut slot) = last_dl_id.lock() {
                    *slot = Some(dl_id);
                }
                *suggested_path = target;
                let _ = dl_start_proxy.send_event(BrowserEvent::DownloadStarted {
                    id: dl_id,
                    filename: final_name,
                    path: final_path,
                });
                true
            })
            .with_download_completed_handler(move |_url, path, success| {
                let id = last_dl_id_done.lock().ok().and_then(|mut s| s.take());
                let filename = path
                    .as_deref()
                    .map(sanitize_download_filename)
                    .unwrap_or_else(|| "file".to_string());
                let _ = dl_done_proxy.send_event(BrowserEvent::DownloadFinished {
                    id,
                    filename,
                    success,
                });
            })
            .with_permission_handler(move |kind| {
                let perm = match kind {
                    PermissionKind::Microphone => SitePermission::Microphone,
                    PermissionKind::Camera => SitePermission::Camera,
                    PermissionKind::Geolocation => SitePermission::Geolocation,
                    PermissionKind::Notifications => SitePermission::Notifications,
                    _ => return PermissionResponse::Deny,
                };
                let current_url = tab_url_for_perm
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let Some(origin) = normalize_origin(&current_url) else {
                    return PermissionResponse::Deny;
                };
                let allowed = site_perms_for_handler
                    .read()
                    .is_ok_and(|sp| sp.is_allowed(&origin, perm));
                if allowed {
                    PermissionResponse::Allow
                } else {
                    let _ = perm_proxy.send_event(BrowserEvent::PermissionDenied {
                        tab: id,
                        origin,
                        kind: perm,
                    });
                    PermissionResponse::Deny
                }
            })
            // Popups never open unmanaged windows. Explicit user gestures
            // (middle-click, Ctrl+Click) and opt-in non-ad new-tab links open
            // safe URLs in Pulse tabs; scripted/ad popups stay blocked.
            .with_new_window_req_handler(move |url, _features| {
                #[cfg(windows)]
                let (ctrl, shift, mbtn, lbtn) = poll_new_window_gesture();
                #[cfg(not(windows))]
                let (ctrl, shift, mbtn, lbtn) = (false, false, false, false);
                let is_explicit_gesture = ctrl || (mbtn && !lbtn);
                let decision = classify_new_window_request(
                    allow_new_tab_links.load(Ordering::Relaxed),
                    ctrl,
                    shift,
                    mbtn,
                    lbtn,
                );
                if let Some(background) = decision
                    && is_allowed_page_url(&url)
                {
                    let source_url = tab_url_for_popup
                        .read()
                        .map(|g| g.clone())
                        .unwrap_or_default();
                    let blocked_as_ad_popup = !is_explicit_gesture
                        && shield_enabled_for_popup.load(Ordering::Relaxed)
                        && shield_engine_for_popup
                            .read()
                            .is_ok_and(|e| e.check_network(&url, &source_url, "popup"));
                    if blocked_as_ad_popup {
                        #[cfg(windows)]
                        let _ =
                            shield_popup_proxy.send_event(BrowserEvent::ShieldBlocked { tab: id });
                        let _ = new_win_proxy.send_event(BrowserEvent::PopupBlocked);
                    } else {
                        let _ = new_win_proxy
                            .send_event(BrowserEvent::NewTabRequested { url, background });
                    }
                } else {
                    let _ = new_win_proxy.send_event(BrowserEvent::PopupBlocked);
                }
                NewWindowResponse::Deny
            })
            .with_document_title_changed_handler(move |title| {
                let _ = title_proxy.send_event(BrowserEvent::TitleChanged { tab: id, title });
            })
            .with_on_page_load_handler(move |event, _url| {
                let loading = matches!(event, PageLoadEvent::Started);
                let _ = load_proxy.send_event(BrowserEvent::PageLoadChanged { tab: id, loading });
            })
            .with_navigation_handler(move |url| {
                // `about:blank` is only for the initial blank document. The
                // exact start page is an explicit exception to the reserved
                // `pulse-home` namespace; all lookalikes are rejected.
                let page_url = is_allowed_page_url(&url);
                if !page_url && url != "about:blank" {
                    return false;
                }
                if page_url {
                    if let Ok(mut guard) = tab_url_for_nav.write() {
                        *guard = url.clone();
                    }
                    let _ = proxy.send_event(BrowserEvent::Navigated { tab: id, url });
                }
                true
            });
        // `use_https` selects the custom-protocol filter prefix; it is not a
        // WebView2 environment option, so the shared WebContext stays valid.
        #[cfg(windows)]
        let builder = builder.with_https_scheme(true);
        let prefs = Arc::clone(&self.preferences);
        let speed_dial = Arc::clone(&self.speed_dial_bookmarks);
        let host_favicons = Arc::clone(&self.host_favicons);
        let wallpaper_bytes = Arc::clone(&self.wallpaper_bytes);
        let shield_engine_for_home = Arc::clone(&self.shield_engine);
        let shield_total_for_home = Arc::clone(&self.shield_total_blocked_shared);
        let telemetry_for_home = Arc::clone(&self.tabs_telemetry);
        #[cfg(debug_assertions)]
        let dev_ui = self.dev_ui.clone();
        let page = builder
            .with_custom_protocol("pulse-home".into(), move |_id, request| {
                let uri_str = request.uri().to_string();
                let method = request.method().as_str();
                let body = request.body().as_slice();
                if start_page::is_exact_wallpaper_request(method, &uri_str, body) {
                    let wp = wallpaper_bytes.read().ok().and_then(|g| g.clone());
                    return start_page::build_wallpaper_response(
                        wp.as_deref(),
                        method,
                        &uri_str,
                        body,
                    );
                }
                let (theme_css, wallpaper_preset, show_clock, show_stats, show_note, note_text) =
                    prefs
                        .read()
                        .map(|p| {
                            (
                                p.start_page_css(),
                                p.wallpaper_preset.id(),
                                p.widget_clock,
                                p.widget_stats,
                                p.widget_note,
                                p.widget_note_text.clone(),
                            )
                        })
                        .unwrap_or_default();
                let has_custom_wallpaper = wallpaper_bytes.read().is_ok_and(|g| g.is_some());
                let (loaded_tabs, sleeping_tabs) =
                    telemetry_for_home.read().map(|t| *t).unwrap_or((1, 0));
                let shield_rules = shield_engine_for_home
                    .read()
                    .map(|e| e.rule_count())
                    .unwrap_or(0);
                let widgets = start_page::StartPageWidgets {
                    show_clock,
                    show_stats,
                    show_note,
                    note_text,
                    blocked_total: shield_total_for_home.load(Ordering::Relaxed),
                    shield_rules,
                    loaded_tabs,
                    sleeping_tabs,
                    wallpaper_preset,
                    has_custom_wallpaper,
                };
                let dial_html = match (speed_dial.read(), host_favicons.read()) {
                    (Ok(list), Ok(icons)) => start_page::render_speed_dial_html(&list, &icons),
                    _ => String::new(),
                };
                #[cfg(debug_assertions)]
                if let Some(ref paths) = dev_ui {
                    let bytes =
                        dev_ui::read_asset_bytes(&paths.start, include_bytes!("start.html"));
                    return start_page::build_start_page_response_with_widgets(
                        &bytes, &theme_css, &dial_html, &widgets, method, &uri_str, body,
                    );
                }
                start_page::build_start_page_response_with_widgets(
                    include_bytes!("start.html"),
                    &theme_css,
                    &dial_html,
                    &widgets,
                    method,
                    &uri_str,
                    body,
                )
            })
            .build_as_child(window)
            .map_err(|error| error.to_string())?;

        // `navigation` checks permission-gated startup separately. Install
        // BEFORE `load_url`. `IsSuccess`+`NavigationStarting`, not `Navigated`.
        // `navigation::` emits no `Source`. History checks again in `user_event`.
        #[cfg(windows)]
        let subscription = match navigation::attach_with_generation_and_safety_handler(
            &page,
            id,
            Arc::clone(&self.history_generation),
            {
                let proxy = navigation_proxy;
                move |event| {
                    let _ = proxy.send_event(BrowserEvent::NavigationCompleted(event));
                }
            },
            move |event| {
                let _ = safety_proxy.send_event(BrowserEvent::NavigationSafetyDisabled(event));
            },
        ) {
            Ok(subscription) => subscription,
            Err(error) => return Err(format!("Could not attach navigation observers: {error}")),
        };

        #[cfg(windows)]
        let shield_sub = match shield_webview::attach(
            &page,
            Arc::clone(&self.shield_engine),
            Arc::clone(&self.shield_enabled_flag),
            Arc::clone(&tab_url_cell),
            move || {
                let _ = shield_proxy.send_event(BrowserEvent::ShieldBlocked { tab: id });
            },
        ) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach Pulse Shield: {error}");
                None
            }
        };

        #[cfg(windows)]
        let accel_sub = match accelerators::attach(&page, move |action| {
            let _ = accel_proxy.send_event(BrowserEvent::Accelerator(action));
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach global accelerators: {error}");
                None
            }
        };

        #[cfg(windows)]
        let audio_sub = match audio_webview::attach(&page, move |playing| {
            let _ = audio_proxy.send_event(BrowserEvent::AudioPlayingChanged { tab: id, playing });
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach audio state observer: {error}");
                None
            }
        };

        #[cfg(windows)]
        {
            let autosave_enabled = !is_private && self.current_password_autosave();
            if let Err(error) = privacy_webview::apply_autofill_settings(&page, autosave_enabled) {
                eprintln!("Could not apply autofill settings: {error}");
            }
        }

        #[cfg(windows)]
        let favicon_sub = match favicon_webview::attach(&page, move |data_uri| {
            let _ = favicon_proxy.send_event(BrowserEvent::FaviconChanged { tab: id, data_uri });
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach favicon observer: {error}");
                None
            }
        };

        #[cfg(windows)]
        let fullscreen_sub = match fullscreen_webview::attach(&page, move |fullscreen| {
            let _ = fullscreen_proxy.send_event(BrowserEvent::FullscreenChanged {
                tab: id,
                fullscreen,
            });
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach fullscreen observer: {error}");
                None
            }
        };

        #[cfg(windows)]
        let context_menu_sub = match context_menu_webview::attach(&page, move |url, background| {
            if is_allowed_page_url(&url) {
                let _ = context_menu_proxy
                    .send_event(BrowserEvent::NewTabRequested { url, background });
            }
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach link context menu: {error}");
                None
            }
        };

        if let Err(error) = page.load_url(url) {
            // Unregister before dropping `page`; no partial subscription/tab.
            #[cfg(windows)]
            drop(context_menu_sub);
            #[cfg(windows)]
            drop(fullscreen_sub);
            #[cfg(windows)]
            drop(favicon_sub);
            #[cfg(windows)]
            drop(audio_sub);
            #[cfg(windows)]
            drop(accel_sub);
            #[cfg(windows)]
            drop(shield_sub);
            #[cfg(windows)]
            drop(subscription);
            return Err(format!("Could not load initial URL: {error}"));
        }

        if let Some(&zoom) = self.tab_zooms.get(&id)
            && (zoom - 1.0).abs() > f64::EPSILON
        {
            let _ = page.zoom(zoom);
        }
        #[cfg(windows)]
        if self.muted_tabs.contains(&id) {
            let _ = audio_webview::set_muted(&page, true);
        }

        self.tab_current_urls.insert(id, tab_url_cell);
        #[cfg(windows)]
        if let Some(sub) = context_menu_sub {
            self.context_menu_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = fullscreen_sub {
            self.fullscreen_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = favicon_sub {
            self.favicon_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = audio_sub {
            self.audio_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = accel_sub {
            self.accelerator_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = shield_sub {
            self.shield_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        self.navigation_subscriptions.insert(id, subscription);
        Ok(page)
    }

    /// Shows exactly the active tab and hides the rest.
    fn sync_visibility(&self) {
        let active = self.tabs.active_id();
        let show_settings = self.settings_open && !self.is_fullscreen;
        for (id, page) in &self.pages {
            let _ = page.set_visible(!show_settings && *id == active);
        }
        if let Some(settings) = &self.settings_webview {
            let _ = settings.set_visible(show_settings);
        }
    }

    fn current_layout(&self) -> LayoutMode {
        self.preferences
            .read()
            .map(|p| p.layout)
            .unwrap_or(LayoutMode::Top)
    }

    fn current_show_bookmarks_bar(&self) -> bool {
        self.preferences.read().is_ok_and(|p| p.show_bookmarks_bar)
    }

    fn current_password_autosave(&self) -> bool {
        self.preferences
            .read()
            .map(|p| p.password_autosave)
            .unwrap_or(true)
    }

    fn spawn_new_window(&self, url: Option<&str>) -> bool {
        let Ok(exe) = std::env::current_exe() else {
            self.set_status("Could not locate browser executable");
            return false;
        };
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--new-window");
        if let Some(u) = url.filter(|s| is_allowed_page_url(s)) {
            cmd.arg("--url").arg(u);
        }
        match cmd.spawn() {
            Ok(_) => {
                self.set_status("Opened new window");
                true
            }
            Err(error) => {
                eprintln!("Could not open new window: {error}");
                self.set_status("Could not open new window");
                false
            }
        }
    }

    fn spawn_shield_list_update(&mut self, silent: bool, delay: Duration) {
        if self
            .shield_updating
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            if !silent {
                self.set_status("Shield list update already in progress");
            }
            return;
        }
        let data_dir = self.data_directory.clone();
        let filters_path = self.filters_path.clone();
        let engine_ref = Arc::clone(&self.shield_engine);
        let updating_flag = Arc::clone(&self.shield_updating);
        let proxy = self.proxy.clone();
        if !silent {
            self.set_status("Updating uBlock Origin + EasyList rules...");
        }
        thread::spawn(move || {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let tmp_dir = data_dir.join("shield-tmp");
            let _ = std::fs::remove_dir_all(&tmp_dir);
            let _ = std::fs::create_dir_all(&tmp_dir);

            let urls_ps = pulse_browser::shield::OFFICIAL_UBLOCK_LISTS
                .iter()
                .map(|(_name, url)| format!("'{url}'"))
                .collect::<Vec<_>>()
                .join(",");
            let tmp_dir_escaped = tmp_dir.to_string_lossy().replace('\'', "''");
            let ps_script = format!(
                "Add-Type -AssemblyName System.Net.Http; \
                 $dir = '{tmp_dir_escaped}'; \
                 $urls = @({urls_ps}); \
                 $client = [System.Net.Http.HttpClient]::new(); \
                 $client.Timeout = [TimeSpan]::FromSeconds(15); \
                 $null = $client.DefaultRequestHeaders.TryAddWithoutValidation('User-Agent', 'PulseBrowser/0.1'); \
                 $tasks = @(); \
                 foreach ($u in $urls) {{ $tasks += $client.GetByteArrayAsync($u) }} \
                 try {{ [System.Threading.Tasks.Task]::WhenAll([System.Threading.Tasks.Task[]]$tasks).Wait(25000) | Out-Null }} catch {{}} \
                 for ($i = 0; $i -lt $tasks.Count; $i++) {{ \
                   if ($tasks[$i].Status -eq [System.Threading.Tasks.TaskStatus]::RanToCompletion) {{ \
                     $bytes = $tasks[$i].Result; \
                     if ($bytes -and $bytes.Length -gt 0 -and $bytes.Length -le 33554432) {{ \
                       [System.IO.File]::WriteAllBytes((Join-Path $dir \"$i.txt\"), $bytes) \
                     }} \
                   }} \
                 }} \
                 $client.Dispose()"
            );

            let mut cmd = std::process::Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &ps_script,
            ]);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let _ = cmd.output();

            let mut downloaded: Vec<String> = Vec::new();
            for i in 0..pulse_browser::shield::OFFICIAL_UBLOCK_LISTS.len() {
                let p = tmp_dir.join(format!("{i}.txt"));
                if let Ok(bytes) = std::fs::read(&p)
                    && !bytes.is_empty()
                    && (bytes.len() as u64) <= pulse_browser::shield::MAX_CUSTOM_FILTERS_BYTES
                    && let Ok(text) = String::from_utf8(bytes)
                {
                    downloaded.push(text);
                }
            }
            let _ = std::fs::remove_dir_all(&tmp_dir);

            let result = if downloaded.is_empty() {
                Err("Could not download filter lists".to_string())
            } else {
                ShieldEngine::compile_and_save_lists(&data_dir, &downloaded, &filters_path).map(
                    |next_engine| {
                        let count = next_engine.rule_count();
                        if let Ok(mut guard) = engine_ref.write() {
                            *guard = next_engine;
                        }
                        count
                    },
                )
            };
            updating_flag.store(false, Ordering::Release);
            let _ = proxy.send_event(BrowserEvent::ShieldListsUpdated { result, silent });
        });
    }

    fn set_fullscreen(&mut self, fullscreen: bool) {
        if self.is_fullscreen == fullscreen {
            return;
        }
        self.is_fullscreen = fullscreen;
        if let Some(window) = &self.window {
            window.set_fullscreen(if fullscreen {
                Some(Fullscreen::Borderless(None))
            } else {
                None
            });
        }
        self.relayout();
    }

    fn eval_chrome_and_drawer(&self, script: &str) {
        if let Some(chrome) = &self.chrome {
            let _ = chrome.evaluate_script(script);
        }
        if self.drawer_ready
            && let Some(drawer) = &self.drawer
        {
            let _ = drawer.evaluate_script(script);
        }
        if self.settings_ready
            && let Some(settings) = &self.settings_webview
        {
            let _ = settings.evaluate_script(script);
        }
    }

    fn ensure_settings_webview(&mut self) -> Result<(), String> {
        if self.settings_webview.is_some() {
            return Ok(());
        }
        let window = self
            .window
            .as_ref()
            .ok_or_else(|| "window is not ready".to_string())?;
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let layout = self.current_layout();
        let show_bookmarks_bar = self.current_show_bookmarks_bar();
        let proxy = self.proxy.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, _request| {
                let body = include_bytes!("settings.html").to_vec();
                Response::builder()
                    .header(CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(HeaderName::from_static("cache-control"), "no-store")
                    .body(body.into())
                    .expect("static response is valid")
            })
            .with_url(CHROME_SETTINGS_URL)
            .with_bounds(page_bounds(
                size.width,
                size.height,
                layout,
                show_bookmarks_bar,
                self.panel_mode,
                0,
            ))
            .with_visible(false)
            .with_download_started_handler(|_url, _path| false)
            .with_permission_handler(|_kind| PermissionResponse::Deny)
            .with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
            .with_ipc_handler(move |request| {
                if !is_chrome_origin(&request.uri().to_string()) {
                    return;
                }
                if request.body().len() > MAX_IPC_BYTES {
                    return;
                }
                let _ = proxy.send_event(BrowserEvent::Command(request.body().clone()));
            })
            .with_navigation_handler(|url| is_chrome_url(&url));
        #[cfg(windows)]
        let builder = builder.with_browser_accelerator_keys(false);
        let settings = builder
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        self.settings_webview = Some(settings);
        Ok(())
    }

    fn push_settings_state(&mut self) {
        if !self.settings_ready {
            return;
        }
        self.push_preferences();
        self.push_performance();
        self.push_history();
        self.push_shield();
        self.push_site_permissions();
        if let Some(section) = self.pending_settings_section.take()
            && let Some(settings) = &self.settings_webview
            && let Ok(section_json) = serde_json::to_string(section)
        {
            let _ =
                settings.evaluate_script(&format!("window.setSettingsSection?.({section_json})"));
        }
    }

    fn open_settings(&mut self, section: Option<&'static str>) {
        if let Err(error) = self.ensure_settings_webview() {
            eprintln!("Could not open settings: {error}");
            self.set_status("Settings could not be opened");
            return;
        }
        if self.drawer_panel != DrawerPanel::None {
            self.drawer_panel = DrawerPanel::None;
            if let Some(chrome) = &self.chrome {
                let _ = chrome.evaluate_script("window.syncDrawerState?.(\"\")");
            }
        }
        if self.panel_mode != PanelMode::Closed {
            self.set_panel_mode(PanelMode::Closed);
        }
        self.settings_open = true;
        if let Some(sec) = section {
            if self.settings_ready {
                self.pending_settings_section = None;
                if let Some(settings) = &self.settings_webview
                    && let Ok(section_json) = serde_json::to_string(sec)
                {
                    let _ = settings
                        .evaluate_script(&format!("window.setSettingsSection?.({section_json})"));
                }
            } else {
                self.pending_settings_section = Some(sec);
            }
        }
        self.relayout();
        self.sync_visibility();
        if self.settings_ready {
            self.push_settings_state();
        }
        if let Some(settings) = &self.settings_webview {
            let _ = settings.focus();
        }
    }

    fn close_settings(&mut self) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        self.relayout();
        self.sync_visibility();
        self.focus_active_page();
    }

    fn ensure_drawer(&mut self) -> Result<(), String> {
        if self.drawer.is_some() {
            return Ok(());
        }
        let window = self
            .window
            .as_ref()
            .ok_or_else(|| "window is not ready".to_string())?;
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let layout = self.current_layout();
        let show_bookmarks_bar = self.current_show_bookmarks_bar();
        let dw = effective_drawer_width(
            size.width,
            layout,
            if self.drawer_panel == DrawerPanel::None {
                DrawerPanel::History
            } else {
                self.drawer_panel
            },
            self.drawer_width,
        );
        let proxy = self.proxy.clone();
        #[cfg(debug_assertions)]
        let dev_ui = self.dev_ui.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, _request| {
                #[cfg(debug_assertions)]
                let body = if let Some(ref paths) = dev_ui {
                    dev_ui::read_asset_bytes(&paths.chrome, include_bytes!("chrome.html"))
                } else {
                    include_bytes!("chrome.html").to_vec()
                };
                #[cfg(not(debug_assertions))]
                let body = include_bytes!("chrome.html").to_vec();
                Response::builder()
                    .header(CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(HeaderName::from_static("cache-control"), "no-store")
                    .body(body.into())
                    .expect("static response is valid")
            })
            .with_url(CHROME_DRAWER_URL)
            .with_bounds(drawer_bounds(
                size.width,
                size.height,
                show_bookmarks_bar,
                self.panel_mode,
                dw,
            ))
            .with_visible(false)
            .with_download_started_handler(|_url, _path| false)
            .with_permission_handler(|_kind| PermissionResponse::Deny)
            .with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
            .with_ipc_handler(move |request| {
                if !is_chrome_origin(&request.uri().to_string()) {
                    return;
                }
                if request.body().len() > MAX_IPC_BYTES {
                    return;
                }
                let _ = proxy.send_event(BrowserEvent::Command(request.body().clone()));
            })
            .with_navigation_handler(|url| is_chrome_url(&url));
        #[cfg(windows)]
        let builder = builder.with_browser_accelerator_keys(false);
        let drawer = builder
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        self.drawer = Some(drawer);
        Ok(())
    }

    fn push_drawer_state(&mut self) {
        if !self.drawer_ready {
            return;
        }
        self.push_preferences();
        self.push_performance();
        self.push_history();
        self.push_downloads();
        self.push_bookmarks();
        self.push_shield();
        self.push_site_permissions();
        let pending_tab = self.pending_customize_tab.take();
        if let Some(drawer) = &self.drawer {
            let Ok(id_json) = serde_json::to_string(self.drawer_panel.id()) else {
                return;
            };
            let mut script = format!("window.setDrawerPanel?.({id_json}, {})", self.drawer_width);
            if let Some(tab) = pending_tab
                && let Ok(tab_json) = serde_json::to_string(tab)
            {
                script.push_str(&format!("; window.setCustomizeTab?.({tab_json})"));
            }
            let _ = drawer.evaluate_script(&script);
            if self.drawer_panel != DrawerPanel::None {
                let _ = drawer.focus();
            }
        }
    }

    /// Recomputes native bounds for the chrome webview, optional right drawer,
    /// and *every* page webview (active or hidden) so none is clipped or
    /// overlaps when the panel/drawer/layout/fullscreen changes or resizes.
    fn relayout(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let (width, height) = (size.width, size.height);
        if self.is_fullscreen {
            if let Some(chrome) = &self.chrome {
                let _ = chrome.set_visible(false);
            }
            if let Some(drawer) = &self.drawer {
                let _ = drawer.set_visible(false);
            }
            if let Some(settings) = &self.settings_webview {
                let _ = settings.set_visible(false);
            }
            let full = Rect {
                position: LogicalPosition::new(0, 0).into(),
                size: LogicalSize::new(width.max(1), height.max(1)).into(),
            };
            for page_view in self.pages.values() {
                let _ = page_view.set_bounds(full);
            }
            return;
        }
        let layout = self.current_layout();
        let show_bookmarks_bar = self.current_show_bookmarks_bar();
        let dw = effective_drawer_width(width, layout, self.drawer_panel, self.drawer_width);
        if let Some(chrome) = &self.chrome {
            let _ = chrome.set_visible(true);
            let _ = chrome.set_bounds(chrome_bounds(
                width,
                height,
                layout,
                show_bookmarks_bar,
                self.panel_mode,
            ));
        }
        let page = page_bounds(
            width,
            height,
            layout,
            show_bookmarks_bar,
            self.panel_mode,
            dw,
        );
        for page_view in self.pages.values() {
            let _ = page_view.set_bounds(page);
        }
        if let Some(settings) = &self.settings_webview {
            let _ = settings.set_bounds(page);
            let _ = settings.set_visible(self.settings_open);
        }
        if let Some(drawer) = &self.drawer {
            if dw > 0 {
                let _ = drawer.set_bounds(drawer_bounds(
                    width,
                    height,
                    show_bookmarks_bar,
                    self.panel_mode,
                    dw,
                ));
                let _ = drawer.set_visible(true);
            } else {
                let _ = drawer.set_visible(false);
            }
        }
    }

    /// Sets the expandable panel mode. Closed set of values; no arbitrary sizes.
    fn set_panel_mode(&mut self, mode: PanelMode) {
        if self.panel_mode == mode {
            return;
        }
        self.panel_mode = mode;
        self.relayout();
    }

    /// Adds the active page URL. Clones the store, validates, saves the clone,
    /// and only commits in-memory state after a successful `save`. Uses the
    /// caller-supplied title (if any), else the active page's `<title>`, else
    /// the hostname fallback.
    fn add_bookmark(&mut self, value: &str) {
        if !self.bookmarks_writable {
            self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
            return;
        }
        let url = self.tabs.active_url().to_string();
        if !is_recordable_page_url(&url) {
            self.set_bookmarks_status("Cannot bookmark this page");
            return;
        }
        let Some(normalized) = validate_bookmark_url(&url) else {
            self.set_bookmarks_status("Cannot bookmark an invalid URL");
            return;
        };
        if !is_recordable_page_url(&normalized) {
            self.set_bookmarks_status("Cannot bookmark this page");
            return;
        }
        let raw = value.trim();
        let (custom_title, custom_folder) = if raw.starts_with('{') {
            match serde_json::from_str::<BookmarkAddCommand>(raw) {
                Ok(cmd) => (cmd.title, cmd.folder),
                Err(_) => {
                    self.set_bookmarks_status("Invalid bookmark details");
                    return;
                }
            }
        } else {
            (raw.to_string(), None)
        };
        let page_title = self
            .tab_titles
            .get(&self.tabs.active_id())
            .map(String::as_str)
            .unwrap_or("");
        let candidate_title = if !custom_title.trim().is_empty() {
            custom_title.trim()
        } else {
            page_title
        };
        let title = bookmark_title(&normalized, candidate_title);
        let mut next = self.bookmarks.clone();
        match next.try_add(&normalized, &title) {
            Ok(true) => {}
            Ok(false) => {
                self.set_bookmarks_status("Already bookmarked");
                return;
            }
            Err(error) => {
                self.set_bookmarks_status(&format!("Cannot add bookmark: {error}"));
                return;
            }
        }
        if let Some(folder) = custom_folder.as_deref().map(str::trim)
            && !folder.is_empty()
        {
            let _ = next.try_update_details(&normalized, &title, Some(folder));
        }
        if let Err(error) = next.save(&self.bookmarks_path) {
            eprintln!("Could not save bookmark: {error}");
            self.set_bookmarks_status(&format!("Bookmark not saved: {error}"));
            return; // memory unchanged; original file preserved by `save`
        }
        self.bookmarks = next;
        self.bookmarks_error = None;
        if let Ok(mut dial) = self.speed_dial_bookmarks.write() {
            *dial = self.bookmarks.bookmarks.clone();
        }
        self.push_bookmarks();
        self.reload_start_pages();
        self.set_bookmarks_status("Bookmark added");
    }

    /// Removes a bookmark by normalized URL; membership validated. Clones,
    /// saves clone, commits only after success. `value` URL/JSON is guarded.
    fn remove_bookmark(&mut self, value: &str) {
        if !self.bookmarks_writable {
            self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
            return;
        }
        let Some(url) = parse_bookmark_target(value) else {
            self.set_bookmarks_status("Cannot remove an invalid bookmark");
            return;
        };
        if !self.bookmarks.contains_url(&url) {
            self.set_bookmarks_status("Bookmark not found");
            return;
        }
        let mut next = self.bookmarks.clone();
        if !next.remove(&url) {
            self.set_bookmarks_status("Bookmark not found");
            return;
        }
        if let Err(error) = next.save(&self.bookmarks_path) {
            eprintln!("Could not save bookmarks: {error}");
            self.set_bookmarks_status(&format!("Bookmark not removed: {error}"));
            return;
        }
        self.bookmarks = next;
        self.bookmarks_error = None;
        if let Ok(mut dial) = self.speed_dial_bookmarks.write() {
            *dial = self.bookmarks.bookmarks.clone();
        }
        self.push_bookmarks();
        self.reload_start_pages();
        self.set_bookmarks_status("Bookmark removed");
    }

    /// Opens a bookmarked URL in the current tab. Membership + safe scheme
    /// validated; staleness/unknown URLs are no-ops with visible error.
    fn open_bookmark(&mut self, value: &str) {
        let Some(url) = parse_bookmark_target(value) else {
            self.set_bookmarks_status("Cannot open an invalid bookmark");
            return;
        };
        if !self.bookmarks.contains_url(&url) {
            self.set_bookmarks_status("Bookmark not found");
            return;
        }
        self.navigate(&url); // is_page_url + resolve_address re-checked
        self.push_bookmarks();
    }

    fn push_tabs(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let active = self.tabs.active_id();
        let states: Vec<TabState<'_>> = self
            .tabs
            .iter()
            .map(|tab| TabState {
                id: tab.id().get(),
                url: tab.url(),
                title: self
                    .tab_titles
                    .get(&tab.id())
                    .map(String::as_str)
                    .unwrap_or(""),
                active: tab.id() == active,
                sleeping: !self.pages.contains_key(&tab.id())
                    || self.suspended_tabs.contains(&tab.id()),
                loading: self.loading_tabs.contains(&tab.id()),
                pinned: self.pinned_tabs.contains(&tab.id()),
                private: self.private_tabs.contains(&tab.id()),
                audible: self.audible_tabs.contains(&tab.id()),
                muted: self.muted_tabs.contains(&tab.id()),
                favicon: self
                    .tab_favicons
                    .get(&tab.id())
                    .map(String::as_str)
                    .unwrap_or(""),
                workspace: self.tab_workspace(tab.id()).id(),
            })
            .collect();
        let Ok(json) = serde_json::to_string(&states) else {
            return;
        };
        let ws_items: Vec<WorkspaceItem> = WorkspaceId::ALL
            .into_iter()
            .map(|ws| WorkspaceItem {
                id: ws.id(),
                label: ws.label(),
                count: self
                    .tabs
                    .iter()
                    .filter(|t| self.tab_workspace(t.id()) == ws)
                    .count(),
            })
            .collect();
        let ws_state = WorkspaceState {
            active: self.active_workspace.id(),
            items: ws_items,
        };
        let ws_script = serde_json::to_string(&ws_state)
            .map(|ws_json| format!("; window.setWorkspaces?.({ws_json})"))
            .unwrap_or_default();
        let _ = chrome.evaluate_script(&format!("window.setTabs?.({json}){ws_script}"));
    }

    fn push_address(&self, force: bool) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let Ok(url) = serde_json::to_string(self.tabs.active_url()) else {
            return;
        };
        let force = if force { "true" } else { "false" };
        let _ = chrome.evaluate_script(&format!("window.setAddress?.({url}, {force})"));
    }

    fn push_preferences(&self) {
        if self.chrome.is_none() {
            return;
        }
        let Ok(prefs) = self.preferences.read() else {
            return;
        };
        let state = PreferencesState {
            preset: prefs.preset.id(),
            accent_override: prefs.accent_override.as_deref(),
            density: prefs.density.id(),
            layout: prefs.layout.id(),
            glow: prefs.glow,
            sleep_after_secs: prefs.sleep_after_secs,
            search_engine: prefs.search_engine.id(),
            shield_enabled: prefs.shield_enabled,
            shield_rules: self
                .shield_engine
                .read()
                .map(|e| e.rule_count())
                .unwrap_or(0),
            sounds: prefs.sounds,
            allow_new_tab_links: prefs.allow_new_tab_links,
            allow_downloads: prefs.allow_downloads,
            tracking_prevention: prefs.tracking_prevention.id(),
            https_first: prefs.https_first,
            clear_cookies_on_exit: prefs.clear_cookies_on_exit,
            password_autosave: prefs.password_autosave,
            remember_history: prefs.remember_history,
            show_bookmarks_bar: prefs.show_bookmarks_bar,
            drawer_width: prefs.drawer_width,
            wallpaper_preset: prefs.wallpaper_preset.id(),
            wallpaper_blur: prefs.wallpaper_blur,
            wallpaper_dim: prefs.wallpaper_dim,
            has_custom_wallpaper: self.wallpaper_bytes.read().is_ok_and(|g| g.is_some()),
            widget_clock: prefs.widget_clock,
            widget_stats: prefs.widget_stats,
            widget_note: prefs.widget_note,
            widget_note_text: prefs.widget_note_text.clone(),
            importers: self.detected_importers.clone(),
            palette: prefs.palette(),
            writable: self.preferences_writable,
            error: self.preferences_error.as_deref().unwrap_or(""),
        };
        let Ok(json) = serde_json::to_string(&state) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setPreferences?.({json})"));
    }

    fn push_performance(&self) {
        let Some(_chrome) = &self.chrome else {
            return;
        };
        let total_tabs = self.tabs.len();
        let unloaded = total_tabs.saturating_sub(self.pages.len());
        let sleeping_tabs = (unloaded + self.suspended_tabs.len()).min(total_tabs);
        let loaded_tabs = total_tabs.saturating_sub(sleeping_tabs);
        if let Ok(mut t) = self.tabs_telemetry.write() {
            *t = (loaded_tabs, sleeping_tabs);
        }
        let state = PerformanceState {
            total_tabs,
            loaded_tabs,
            sleeping_tabs,
        };
        let Ok(json) = serde_json::to_string(&state) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setPerformance?.({json})"));
    }

    fn reload_start_pages(&self) {
        for (id, page) in &self.pages {
            if self
                .tabs
                .get(*id)
                .is_some_and(|tab| tab.url() == START_PAGE_URL)
                && let Err(error) = page.reload()
            {
                eprintln!("Start page theme reload failed: {error}");
            }
        }
    }

    fn update_preferences<F>(&mut self, mutate: F, reload_home: bool)
    where
        F: FnOnce(&mut Preferences),
    {
        if !self.preferences_writable {
            self.set_status("Preferences are disabled; file was not changed");
            return;
        }
        let mut next = match self.preferences.read() {
            Ok(guard) => guard.clone(),
            Err(_) => return,
        };
        mutate(&mut next);
        if let Err(error) = next.save(&self.preferences_path) {
            eprintln!("Could not save preferences: {error}");
            self.set_status(&format!("Preferences not saved: {error}"));
            return;
        }
        if let Ok(mut guard) = self.preferences.write() {
            *guard = next;
        }
        self.preferences_error = None;
        self.push_preferences();
        if reload_home {
            self.reload_start_pages();
        }
    }

    /// Non-destructively freezes background tabs using WebView2 `TrySuspend`
    /// so switching back resumes instantly without reloading the page. Pinned
    /// and audible tabs are never suspended.
    fn sleep_tabs(&mut self, ids: &[TabId]) -> usize {
        let active = self.tabs.active_id();
        let mut slept = 0usize;
        for id in ids {
            let tab = *id;
            if tab == active
                || self.pinned_tabs.contains(&tab)
                || self.audible_tabs.contains(&tab)
                || self.suspended_tabs.contains(&tab)
            {
                continue;
            }
            let Some(page) = self.pages.get(&tab) else {
                continue;
            };
            #[cfg(windows)]
            {
                let proxy = self.proxy.clone();
                if let Err(error) = privacy_webview::try_suspend(page, move |ok| {
                    let _ = proxy.send_event(BrowserEvent::TabSuspended { tab, ok });
                }) {
                    eprintln!("Could not suspend tab {tab:?}: {error}");
                    continue;
                }
                self.suspended_tabs.insert(tab);
                slept += 1;
            }
            #[cfg(not(windows))]
            {
                let _ = page;
            }
        }
        if slept > 0 {
            self.push_tabs();
            self.push_performance();
        }
        slept
    }

    fn push_nav_state(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let (can_back, can_forward) = self
            .pages
            .get(&self.tabs.active_id())
            .map(|page| {
                (
                    page.can_go_back().unwrap_or(false),
                    page.can_go_forward().unwrap_or(false),
                )
            })
            .unwrap_or((false, false));
        let Ok(json) = serde_json::to_string(&NavState {
            can_back,
            can_forward,
        }) else {
            return;
        };
        let _ = chrome.evaluate_script(&format!("window.setNavState?.({json})"));
    }

    fn sync_window_title(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let active = self.tabs.active_id();
        let active_url = self.tabs.active_url();
        let page_title = self
            .tab_titles
            .get(&active)
            .map(String::as_str)
            .unwrap_or("");
        if active_url == START_PAGE_URL || page_title.is_empty() {
            window.set_title("Pulse Browser");
        } else {
            window.set_title(&format!("{page_title} — Pulse Browser"));
        }
    }

    fn push_loading(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let loading = self.loading_tabs.contains(&self.tabs.active_id());
        let _ = chrome.evaluate_script(&format!("window.setLoading?.({loading})"));
    }

    fn push_zoom(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let zoom = self
            .tab_zooms
            .get(&self.tabs.active_id())
            .copied()
            .unwrap_or(1.0);
        let percent = (zoom * 100.0).round() as u32;
        let _ = chrome.evaluate_script(&format!("window.setZoom?.({percent})"));
    }

    fn set_active_zoom(&mut self, next_zoom: f64) {
        let active = self.tabs.active_id();
        let clamped = clamp_zoom(next_zoom, 0.0);
        if (clamped - 1.0).abs() <= f64::EPSILON {
            self.tab_zooms.remove(&active);
        } else {
            self.tab_zooms.insert(active, clamped);
        }
        if let Some(page) = self.pages.get(&active)
            && let Err(error) = page.zoom(clamped)
        {
            eprintln!("Zoom failed: {error}");
        }
        self.push_zoom();
    }

    fn push_shield(&self) {
        if self.chrome.is_none() {
            return;
        }
        let state = ShieldState {
            enabled: self.shield_enabled_flag.load(Ordering::Relaxed),
            tab_blocked: self
                .shield_blocked_counts
                .get(&self.tabs.active_id())
                .copied()
                .unwrap_or(0),
            total_blocked: self.shield_total_blocked,
            rules: self
                .shield_engine
                .read()
                .map(|e| e.rule_count())
                .unwrap_or(0),
        };
        let Ok(json) = serde_json::to_string(&state) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setShield?.({json})"));
    }

    fn push_site_permissions(&self) {
        if self.chrome.is_none() {
            return;
        }
        let origin = normalize_origin(self.tabs.active_url()).unwrap_or_default();
        let grants = if origin.is_empty() {
            Vec::new()
        } else {
            self.site_permissions
                .read()
                .map(|sp| sp.grants_for_origin(&origin))
                .unwrap_or_default()
        };
        let state = SitePermissionsState {
            origin,
            grants,
            writable: self.site_permissions_writable,
            error: self.site_permissions_error.clone().unwrap_or_default(),
        };
        let Ok(json) = serde_json::to_string(&state) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setSitePermissions?.({json})"));
    }

    fn push_downloads(&self) {
        if self.chrome.is_none() {
            return;
        }
        let Ok(json) = serde_json::to_string(&self.downloads) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setDownloads?.({json})"));
    }

    fn push_find_counts(&self, active: i32, total: i32) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let _ = chrome.evaluate_script(&format!(
            "window.setFindCounts?.({{\"active\":{active},\"total\":{total}}})"
        ));
    }

    fn open_private_tab(&mut self) -> Result<(), String> {
        if self.tabs.len() >= session::MAX_TABS {
            return Err("tab limit reached".to_string());
        }
        let previous_active = self.tabs.active_id();
        let id = self.tabs.add(HOME);
        self.private_tabs.insert(id);
        self.tab_workspaces.insert(id, self.active_workspace);
        let page = match self.create_page(id, HOME, false) {
            Ok(page) => page,
            Err(error) => {
                self.private_tabs.remove(&id);
                let _ = self.tabs.close(id);
                return Err(error);
            }
        };
        if !self.tabs.select(id) {
            #[cfg(windows)]
            self.audio_subscriptions.remove(&id);
            #[cfg(windows)]
            self.accelerator_subscriptions.remove(&id);
            #[cfg(windows)]
            self.shield_subscriptions.remove(&id);
            #[cfg(windows)]
            self.navigation_subscriptions.remove(&id);
            self.tab_current_urls.remove(&id);
            self.private_tabs.remove(&id);
            let _ = self.tabs.close(id);
            return Err("private tab could not be activated".to_string());
        }
        let now = Instant::now();
        self.last_active.insert(previous_active, now);
        self.last_active.insert(id, now);
        self.pages.insert(id, page);
        self.settings_open = false;
        self.sync_visibility();
        self.push_ui(true);
        Ok(())
    }

    fn push_bookmarked_only(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let bookmarked = self.bookmarks.contains_url(self.tabs.active_url());
        let _ = chrome.evaluate_script(&format!("window.setBookmarked?.({bookmarked})"));
    }

    fn push_navigation_ui(&self) {
        self.push_tabs();
        self.push_address(false);
        self.push_nav_state();
        self.push_bookmarked_only();
        self.push_site_permissions();
        self.sync_window_title();
    }

    fn push_window_state(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let maximized = self
            .window
            .as_ref()
            .is_some_and(|window| window.is_maximized());
        let _ = chrome.evaluate_script(&format!("window.setWindowMaximized?.({maximized})"));
    }

    fn focus_active_page(&self) {
        if let Some(page) = self.pages.get(&self.tabs.active_id()) {
            let _ = page.focus();
        }
    }

    fn push_ui(&self, force_address: bool) {
        self.push_tabs();
        self.push_address(force_address);
        self.push_nav_state();
        self.push_loading();
        self.push_zoom();
        self.push_shield();
        self.push_site_permissions();
        self.push_downloads();
        self.push_bookmarks();
        self.push_history();
        self.push_preferences();
        self.push_performance();
        self.push_window_state();
        self.sync_window_title();
    }

    /// Serializes the native bookmark list to the trusted chrome webview.
    /// `window.setBookmarks` renders with safe DOM; `setBookmarked` reflects
    /// whether the active page URL is already bookmarked.
    fn push_bookmarks(&self) {
        let favicons_guard = self.host_favicons.read().ok();
        let views: Vec<BookmarkView<'_>> = self
            .bookmarks
            .iter()
            .map(|bm| {
                let host = Url::parse(&bm.url)
                    .ok()
                    .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
                    .unwrap_or_default();
                let favicon = favicons_guard
                    .as_deref()
                    .and_then(|map| start_page::lookup_host_favicon(map, &host))
                    .unwrap_or("");
                BookmarkView {
                    url: &bm.url,
                    title: &bm.title,
                    folder: bm.folder.as_deref(),
                    favicon,
                }
            })
            .collect();
        let Ok(json) = serde_json::to_string(&views) else {
            self.set_status("Bookmarks could not be rendered");
            return;
        };
        // Safe text DOM in chrome and drawer. `?`. bookmark rendering is best-effort.
        let bookmarked = self.bookmarks.contains_url(self.tabs.active_url());
        let error = serde_json::to_string(self.bookmarks_error.as_deref().unwrap_or(""))
            .unwrap_or_else(|_| "\"Bookmarks error\"".to_string());
        self.eval_chrome_and_drawer(&format!(
            "window.setBookmarks?.({json}); window.setBookmarked?.({bookmarked}); window.setBookmarksWritable?.({}); window.setBookmarksError?.({error});",
            self.bookmarks_writable
        ));
    }

    fn commit_imported_bookmarks(&mut self, imported: Vec<Bookmark>, label: &str) {
        if !self.bookmarks_writable {
            self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
            return;
        }
        let mut next = self.bookmarks.clone();
        let mut added = 0usize;
        let mut organized = 0usize;
        for bm in imported {
            match next.try_add(&bm.url, &bm.title) {
                Ok(true) => {
                    added += 1;
                    if let Some(folder) = bm.folder.as_deref() {
                        let _ = next.try_update_details(&bm.url, &bm.title, Some(folder));
                    }
                }
                Ok(false) => {
                    if let Some(folder) = bm.folder.as_deref() {
                        let existing_needs_folder = next
                            .bookmarks
                            .iter()
                            .find(|e| e.url == bm.url)
                            .filter(|e| e.folder.is_none())
                            .map(|e| e.title.clone());
                        if let Some(existing_title) = existing_needs_folder
                            && matches!(
                                next.try_update_details(&bm.url, &existing_title, Some(folder)),
                                Ok(true)
                            )
                        {
                            organized += 1;
                        }
                    }
                }
                Err(_) => {}
            }
        }
        if added == 0 && organized == 0 {
            self.set_bookmarks_status(&format!("No new bookmarks to import from {label}"));
            return;
        }
        if let Err(error) = next.save(&self.bookmarks_path) {
            self.set_bookmarks_status(&format!("Import failed: {error}"));
            return;
        }
        self.bookmarks = next;
        self.bookmarks_error = None;
        if let Ok(mut dial) = self.speed_dial_bookmarks.write() {
            *dial = self.bookmarks.bookmarks.clone();
        }
        self.push_bookmarks();
        self.reload_start_pages();
        if added > 0 && organized > 0 {
            self.set_bookmarks_status(&format!(
                "Imported {added} & organized {organized} bookmark(s) from {label}"
            ));
        } else if added > 0 {
            self.set_bookmarks_status(&format!("Imported {added} bookmark(s) from {label}"));
        } else {
            self.set_bookmarks_status(&format!(
                "Organized {organized} bookmark(s) into folders from {label}"
            ));
        }
    }

    /// Shows a transient bookmark status/error. Standing load error is shown
    /// persistently via `window.setBookmarksError`.
    fn set_bookmarks_status(&self, message: &str) {
        self.set_status(message);
    }

    /// Safe DOM in chrome. `window.setHistory(array)`. No innerHTML.
    fn push_history(&self) {
        if self.chrome.is_none() {
            return;
        }
        let entries = self.history.iter().collect::<Vec<_>>();
        let Ok(json) = serde_json::to_string(&entries) else {
            self.set_status("History could not be rendered");
            return;
        };
        let error = serde_json::to_string(self.history_error.as_deref().unwrap_or(""))
            .unwrap_or_else(|_| "\"History error\"".to_string());
        let warning = history_safety_warning(&self.history_safety_disabled, self.tabs.active_id());
        self.eval_chrome_and_drawer(&format!(
            "window.setHistory?.({json}); window.setHistoryEnabled?.({}); window.setHistoryWritable?.({}); window.setHistoryError?.({error}); window.setHistorySafetyWarning?.({warning});",
            self.history_enabled, self.history_writable
        ));
    }

    fn set_history_status(&self, message: &str) {
        self.set_status(message); // `role=status aria-live=polite`
    }

    /// Explicit opt-in/out. `0` disabled; `fetch_add` EVERY toggle.
    /// Cancels old queued completions + starts in current generation. No save.
    fn set_history_enabled(&mut self, enabled: bool) {
        if !self.history_writable && enabled {
            self.set_history_status("History is disabled; file was not changed");
            return;
        }
        if self.history_enabled == enabled {
            return; // no toggle, no generation increment
        }
        self.history_enabled = enabled;
        self.history_generation.fetch_add(1, Ordering::AcqRel);
        if self.preferences_writable {
            self.update_preferences(
                |prefs| {
                    prefs.remember_history = enabled;
                },
                false,
            );
        }
        self.push_history();
        self.set_history_status(if enabled {
            "History recording enabled"
        } else {
            "History recording disabled"
        });
    }

    /// Current-generation guard for queued events. No `Source`.
    #[cfg(windows)]
    fn history_event_is_current(&self, event: &navigation::NavigationCompleted) -> bool {
        self.permissions_ready
            && self.history_enabled
            && self.history_writable
            && self.history_generation.load(Ordering::Acquire) != 0
            && event.starting_generation == self.history_generation.load(Ordering::Acquire)
            && event.starting_generation != 0
            && history_completion_allowed(
                &self.tabs,
                &self.history_safety_disabled,
                event.tab,
            ) // live `TabId`, not fail-closed
            && is_recordable_page_url(&event.url) // local start page is not user history
    }

    /// `NavigationCompleted` `IsSuccess` + recorded `NavigationStarting`.
    /// Re-check consent/generation + `TabId` + `navigation::` invariants.
    /// `navigation::` already `IsSuccess`, `navigation_id`, no `Source`, no
    /// failed/blocked. `navigation_id` not re-derived from `Navigated`.
    /// clone -> `History::record` -> `save` -> commit. No file on startup.
    ///
    /// Single-thread transactional invariant: `set_history_enabled`,
    /// `handle_command`, tab close/mutation, and `record_history` run only on
    /// the winit event-loop thread. `navigation::` COM callbacks never mutate
    /// history directly; they only `EventLoopProxy::send_event`. `History::save`
    /// is synchronous; no toggle/close/navigation event can execute between
    /// pre-save checks and `save`. `self.history` commits only after `save`.
    /// No post-save stale recheck; no rollback overwriting concurrent changes.
    #[cfg(windows)]
    fn record_history(&mut self, event: navigation::NavigationCompleted) {
        if self.private_tabs.contains(&event.tab) {
            return;
        }
        if !self.history_event_is_current(&event) {
            return;
        }
        let mut next = self.history.clone();
        let recorded = match next.record(&event.url, now_unix_seconds()) {
            Ok(recorded) => recorded,
            Err(error) => {
                eprintln!("Could not record history: {error}");
                self.set_history_status(&format!("History not recorded: {error}"));
                return;
            }
        };
        if !recorded {
            return; // consecutive duplicate; no save; no new file
        }
        // Re-check after clone; save before committing memory.
        if !self.history_event_is_current(&event) {
            return;
        }
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("Could not save history: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.set_history_status(&format!("History not saved: {error}"));
            self.push_history();
            return; // memory unchanged; original preserved by `save`; writes disabled
        }
        self.history = next;
        self.push_history();
    }

    fn remove_history(&mut self, id: u64) {
        if !self.history_writable {
            self.set_history_status("History is disabled; file was not changed");
            return;
        }
        if !self.history.contains_id(id) {
            self.set_history_status("History entry not found");
            return;
        }
        let mut next = self.history.clone();
        next.remove(id);
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("Could not save history: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.set_history_status(&format!("History not removed: {error}"));
            self.push_history();
            return;
        }
        self.history = next;
        self.push_history();
        self.set_history_status("History entry removed");
    }

    fn clear_history(&mut self) {
        if !self.history_writable {
            self.set_history_status("History is disabled; file was not changed");
            return;
        }
        let mut next = self.history.clone();
        next.clear(); // preserve `next_id` watermark in `history::History`
        if let Err(error) = next.save(&self.history_path) {
            eprintln!("Could not save history: {error}");
            self.history_writable = false;
            self.history_error = Some(format!("History disabled after save failure: {error}"));
            self.set_history_status(&format!("History not cleared: {error}"));
            self.push_history();
            return;
        }
        self.history = next;
        self.push_history();
        self.set_history_status("History cleared");
    }

    fn open_history(&mut self, id: u64) {
        if !self.tabs.contains(self.tabs.active_id()) {
            self.set_history_status("No active tab");
            return;
        }
        let Some(url) = self
            .history
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| entry.url.clone())
        else {
            self.set_history_status("History entry not found");
            return;
        };
        // Membership validated native; `navigate` re-checks `is_page_url`.
        self.navigate(&url);
    }

    fn set_status(&self, message: &str) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let Ok(json) = serde_json::to_string(message) else {
            return;
        };
        let _ = chrome.evaluate_script(&format!("window.setStatus?.({json})"));
    }

    fn focus_address(&self) {
        if let Some(chrome) = &self.chrome {
            // Creating a child webview can move native focus; make sure the
            // chrome webview owns it before focusing the address field.
            let _ = chrome.focus();
            let _ = chrome.evaluate_script("window.focusAddress?.()");
        }
    }

    /// Creates a new tab and its webview.
    ///
    /// The model is updated first so the navigation handler can carry the new
    /// id. If webview creation fails the tab is removed again; the active tab
    /// is never changed and the UI never sees the half-created tab. The only
    /// trace of a failure is a skipped id, which is harmless because ids are
    /// monotonic and never reused.
    fn open_tab_background(&mut self, url: &str) -> Result<(), String> {
        if self.tabs.len() >= session::MAX_TABS {
            return Err("tab limit reached".to_string());
        }
        if !is_allowed_page_url(url) {
            return Err("refusing a tab with an unsafe URL".to_string());
        }
        let id = self.tabs.add(url);
        self.tab_workspaces.insert(id, self.active_workspace);
        let page = match self.create_page(id, url, false) {
            Ok(page) => page,
            Err(error) => {
                self.tab_workspaces.remove(&id);
                let _ = self.tabs.close(id);
                clear_history_safety_disabled(&mut self.history_safety_disabled, id);
                return Err(error);
            }
        };
        self.last_active.insert(id, Instant::now());
        self.pages.insert(id, page);
        self.push_tabs();
        self.push_performance();
        self.save_session();
        Ok(())
    }

    fn open_tab(&mut self, url: &str) -> Result<(), String> {
        if self.tabs.len() >= session::MAX_TABS {
            return Err("tab limit reached".to_string());
        }
        // Reject before touching the model: a tab is never created for an
        // unsafe URL, so a failed attempt cannot leave partial state.
        if !is_allowed_page_url(url) {
            return Err("refusing a tab with an unsafe URL".to_string());
        }
        let previous_active = self.tabs.active_id();
        let id = self.tabs.add(url);
        self.tab_workspaces.insert(id, self.active_workspace);
        let page = match self.create_page(id, url, false) {
            Ok(page) => page,
            Err(error) => {
                self.tab_workspaces.remove(&id);
                let _ = self.tabs.close(id);
                clear_history_safety_disabled(&mut self.history_safety_disabled, id);
                return Err(error);
            }
        };
        if !self.tabs.select(id) {
            // Unregister observers before dropping `page`; no partial tab.
            #[cfg(windows)]
            self.audio_subscriptions.remove(&id);
            #[cfg(windows)]
            self.accelerator_subscriptions.remove(&id);
            #[cfg(windows)]
            self.shield_subscriptions.remove(&id);
            #[cfg(windows)]
            self.navigation_subscriptions.remove(&id);
            self.tab_current_urls.remove(&id);
            let _ = self.tabs.close(id);
            clear_history_safety_disabled(&mut self.history_safety_disabled, id);
            return Err("new tab could not be activated".to_string());
        }
        let now = Instant::now();
        self.last_active.insert(previous_active, now);
        self.last_active.insert(id, now);
        self.pages.insert(id, page);
        self.settings_open = false;
        self.sync_visibility();
        self.push_ui(true);
        Ok(())
    }

    /// Creates the webview for `id` if it does not exist yet.
    ///
    /// Restored tabs start without a webview; the first activation builds it
    /// from the URL stored in the model, so startup does not pay for every
    /// restored tab. The URL is re-validated here because the model stores
    /// strings verbatim and persistence is owned by another layer.
    fn ensure_page(&mut self, id: TabId) -> Result<(), String> {
        if self.pages.contains_key(&id) {
            return Ok(());
        }
        let url = self.tabs.get(id).ok_or("unknown tab")?.url().to_string();
        if !is_allowed_page_url(&url) {
            return Err("refusing a tab with an unsafe URL".to_string());
        }
        let page = self.create_page(id, &url, false)?;
        self.pages.insert(id, page);
        Ok(())
    }

    fn select_tab(&mut self, id: TabId) -> Result<(), String> {
        if !self.tabs.contains(id) {
            return Ok(());
        }
        let previous_active = self.tabs.active_id();
        self.ensure_page(id)?;
        if !self.tabs.select(id) {
            return Ok(());
        }
        let now = Instant::now();
        self.last_active.insert(previous_active, now);
        self.last_active.insert(id, now);
        if self.suspended_tabs.remove(&id)
            && let Some(page) = self.pages.get(&id)
        {
            #[cfg(windows)]
            let _ = privacy_webview::resume(page);
        }
        let target_ws = self.tab_workspace(id);
        self.active_workspace = target_ws;
        self.workspace_last_tab.insert(target_ws, id);
        self.settings_open = false;
        self.sync_visibility();
        self.push_ui(true);
        Ok(())
    }

    fn tab_workspace(&self, id: TabId) -> WorkspaceId {
        self.tab_workspaces
            .get(&id)
            .copied()
            .unwrap_or(WorkspaceId::General)
    }

    /// Switches to `next` workspace without reloading any page: background tabs
    /// in the previous workspace are frozen via WebView2 `TrySuspend` (0% CPU)
    /// and woken instantaneously via `Resume` when switching back.
    fn select_workspace(&mut self, next: WorkspaceId) {
        if self.settings_open {
            self.settings_open = false;
        }
        if self.active_workspace == next {
            self.relayout();
            self.sync_visibility();
            return;
        }
        let prev_ws = self.active_workspace;
        let prev_active = self.tabs.active_id();
        self.workspace_last_tab.insert(prev_ws, prev_active);

        // Freeze non-pinned, non-audible loaded tabs in the outgoing workspace.
        let to_suspend: Vec<TabId> = self
            .tabs
            .iter()
            .map(|t| t.id())
            .filter(|id| {
                self.tab_workspace(*id) == prev_ws
                    && self.pages.contains_key(id)
                    && !self.pinned_tabs.contains(id)
                    && !self.audible_tabs.contains(id)
                    && !self.suspended_tabs.contains(id)
            })
            .collect();
        for id in to_suspend {
            if let Some(page) = self.pages.get(&id) {
                self.suspended_tabs.insert(id);
                #[cfg(windows)]
                {
                    let proxy = self.proxy.clone();
                    let res = privacy_webview::try_suspend(page, move |ok| {
                        let _ = proxy.send_event(BrowserEvent::TabSuspended { tab: id, ok });
                    });
                    if res.is_err() {
                        self.suspended_tabs.remove(&id);
                    }
                }
            }
        }

        self.active_workspace = next;
        let candidate = self
            .workspace_last_tab
            .get(&next)
            .copied()
            .filter(|id| self.tabs.contains(*id) && self.tab_workspace(*id) == next)
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|t| self.tab_workspace(t.id()) == next)
                    .map(|t| t.id())
            });

        if let Some(target_id) = candidate {
            if let Err(error) = self.select_tab(target_id) {
                eprintln!("Could not activate workspace tab: {error}");
            }
        } else if let Err(error) = self.open_tab(HOME) {
            eprintln!("Could not open workspace home tab: {error}");
        }
        self.push_performance();
        self.save_session();
        self.focus_active_page();
    }

    fn move_tab_to_workspace(&mut self, id: TabId, target: WorkspaceId) {
        if !self.tabs.contains(id) {
            return;
        }
        self.tab_workspaces.insert(id, target);
        if id == self.tabs.active_id() && target != self.active_workspace {
            let stay_in_current = self
                .tabs
                .iter()
                .find(|t| t.id() != id && self.tab_workspace(t.id()) == self.active_workspace)
                .map(|t| t.id());
            if let Some(other_id) = stay_in_current {
                let _ = self.select_tab(other_id);
            } else {
                self.active_workspace = target;
                self.workspace_last_tab.insert(target, id);
            }
        }
        self.push_tabs();
        self.save_session();
        self.set_status(&format!("Moved tab to {}", target.label()));
    }

    /// Closes a tab. Returns false for an unknown id or the last remaining tab
    /// (the model refuses to become empty).
    fn close_tab(&mut self, id: TabId) -> bool {
        let was_active = self.tabs.active_id() == id;
        if was_active && self.tabs.len() > 1 {
            let index = self.tabs.active_index();
            let next_index = if index + 1 < self.tabs.len() {
                index + 1
            } else {
                index - 1
            };
            let next = self.tabs.tab_at(next_index).expect("neighbor exists").id();
            if let Err(error) = self.ensure_page(next) {
                eprintln!("Could not activate next tab: {error}");
                self.set_status("Tab could not be closed");
                return false;
            }
        }
        // Close the model entry first: any late navigation event for this id
        // is rejected from now on. Unregister both observers before dropping
        // the page webview; `NavigationSubscription::drop` removes both tokens.
        let closed_url = self.tabs.get(id).map(|tab| tab.url().to_string());
        let was_private = self.private_tabs.contains(&id);
        let closed_ws = self.tab_workspace(id);
        if !self.tabs.close(id) {
            return false;
        }
        self.tab_workspaces.remove(&id);
        self.workspace_last_tab.retain(|_, tid| *tid != id);
        if was_active {
            let same_ws = self
                .tabs
                .iter()
                .find(|t| self.tab_workspace(t.id()) == closed_ws)
                .map(|t| t.id());
            if let Some(next_in_ws) = same_ws {
                let _ = self.tabs.select(next_in_ws);
                self.active_workspace = closed_ws;
            } else {
                self.active_workspace = self.tab_workspace(self.tabs.active_id());
            }
        }
        if !was_private && let Some(url) = closed_url {
            push_closed_tab(&mut self.closed_tabs, &url);
        }
        clear_history_safety_disabled(&mut self.history_safety_disabled, id);
        self.last_active.remove(&id);
        self.tab_titles.remove(&id);
        self.tab_favicons.remove(&id);
        self.loading_tabs.remove(&id);
        self.tab_zooms.remove(&id);
        self.shield_blocked_counts.remove(&id);
        self.pinned_tabs.remove(&id);
        self.private_tabs.remove(&id);
        self.audible_tabs.remove(&id);
        self.muted_tabs.remove(&id);
        self.suspended_tabs.remove(&id);
        self.tab_current_urls.remove(&id);
        #[cfg(windows)]
        self.context_menu_subscriptions.remove(&id);
        #[cfg(windows)]
        self.fullscreen_subscriptions.remove(&id);
        #[cfg(windows)]
        self.favicon_subscriptions.remove(&id);
        #[cfg(windows)]
        self.audio_subscriptions.remove(&id);
        #[cfg(windows)]
        self.accelerator_subscriptions.remove(&id);
        #[cfg(windows)]
        self.shield_subscriptions.remove(&id);
        #[cfg(windows)]
        self.navigation_subscriptions.remove(&id);
        self.pages.remove(&id);
        if was_active {
            self.last_active
                .insert(self.tabs.active_id(), Instant::now());
        }
        self.sync_visibility();
        // Only force the address bar when the active tab changed; closing a
        // background tab must not discard an in-progress address edit.
        self.push_ui(was_active);
        true
    }

    fn navigate(&self, input: &str) {
        // Reject reserved lookalikes before `resolve_address` normalizes away
        // an explicit default port or adds a trailing slash. The exact home
        // URL is the sole exception.
        let raw = input.trim();
        if is_reserved_start_namespace(raw) && !is_start_page_url(raw) && !is_bare_start_host(raw) {
            self.set_status("Cannot navigate: unsafe URL");
            return;
        }
        let (search_engine, https_first) = self
            .preferences
            .read()
            .map(|p| (p.search_engine, p.https_first))
            .unwrap_or((SearchEngine::DuckDuckGo, true));
        let Some(mut url) = pulse_browser::resolve_address_with_engine(input, search_engine) else {
            self.set_status("Cannot navigate: invalid address");
            return;
        };
        if https_first {
            url = pulse_browser::upgrade_http_to_https_if_remote(&url);
        }
        // Defense in depth: the resolver is expected to reject userinfo, but
        // the tab model must never receive such a URL through any path. The
        // raw-to-resolved guard stops obfuscated bare hosts and default ports.
        if !is_allowed_resolved_start(raw, &url) || !is_allowed_page_url(&url) {
            self.set_status("Cannot navigate: unsafe URL");
            return;
        }
        let Some(page) = self.pages.get(&self.tabs.active_id()) else {
            self.set_status("Cannot navigate: no active page");
            return;
        };
        if let Err(error) = page.load_url(&url) {
            eprintln!("Navigation failed: {error}");
            self.set_status(&format!("Navigation failed: {error}"));
        }
    }

    /// Uses the webview's native history instead of executing page script.
    fn back_active(&self) {
        let Some(page) = self.pages.get(&self.tabs.active_id()) else {
            return;
        };
        match page.can_go_back() {
            Ok(true) => {
                if let Err(error) = page.go_back() {
                    eprintln!("Back failed: {error}");
                }
            }
            Ok(false) => {}
            Err(error) => eprintln!("Back state failed: {error}"),
        }
    }

    /// Uses the webview's native history instead of executing page script.
    fn forward_active(&self) {
        let Some(page) = self.pages.get(&self.tabs.active_id()) else {
            return;
        };
        match page.can_go_forward() {
            Ok(true) => {
                if let Err(error) = page.go_forward() {
                    eprintln!("Forward failed: {error}");
                }
            }
            Ok(false) => {}
            Err(error) => eprintln!("Forward state failed: {error}"),
        }
    }

    fn reload_active(&self) {
        if let Some(page) = self.pages.get(&self.tabs.active_id())
            && let Err(error) = page.reload()
        {
            eprintln!("Reload failed: {error}");
        }
    }

    fn handle_navigated(&mut self, tab: TabId, url: String) {
        #[cfg(windows)]
        clear_middle_button_latch();
        if let Some(cell) = self.tab_current_urls.get(&tab)
            && let Ok(mut guard) = cell.write()
        {
            *guard = url.clone();
        }
        match apply_navigation(&mut self.tabs, tab, &url) {
            NavigationUpdate::Ignored => {}
            NavigationUpdate::Background => {
                self.push_tabs();
                self.save_session();
            }
            NavigationUpdate::Active => {
                self.push_navigation_ui();
                self.save_session();
            }
        }
    }

    fn build_session_snapshot(&self) -> Option<(PathBuf, Session)> {
        let path = self.session_path.as_ref()?;
        let mut persisted_tabs = Vec::new();
        let mut persisted_workspaces = Vec::new();
        let mut active_index = 0usize;
        let active_id = self.tabs.active_id();
        for tab in self.tabs.iter() {
            if self.private_tabs.contains(&tab.id()) {
                continue;
            }
            if tab.id() == active_id {
                active_index = persisted_tabs.len();
            }
            persisted_tabs.push(tab.url().to_string());
            persisted_workspaces.push(self.tab_workspace(tab.id()).id().to_string());
        }
        if persisted_tabs.is_empty() {
            return None;
        }
        Some((
            path.clone(),
            Session {
                tabs: persisted_tabs,
                active_index,
                tab_workspaces: persisted_workspaces,
                active_workspace: Some(self.active_workspace.id().to_string()),
            },
        ))
    }

    fn save_session(&self) {
        let Some(payload) = self.build_session_snapshot() else {
            return;
        };
        if let Some(tx) = &self.session_tx {
            let _ = tx.send(payload);
        } else if let Err(error) = session::save_session(&payload.0, &payload.1) {
            eprintln!("Could not save session: {error}");
            self.set_status("Session could not be saved");
        }
    }

    fn flush_session_on_exit(&mut self) {
        self.session_tx.take();
        if let Some(worker) = self.session_worker.take() {
            let _ = worker.join();
        }
        if let Some((path, snapshot)) = self.build_session_snapshot()
            && let Err(error) = session::save_session(&path, &snapshot)
        {
            eprintln!("Could not flush session on exit: {error}");
        }
    }

    fn handle_command(&mut self, body: &str) {
        let Ok(command) = serde_json::from_str::<Command>(body) else {
            return;
        };
        match command.action.as_str() {
            "window.drag" => {
                if let Some(window) = &self.window {
                    let _ = window.drag_window();
                }
                return;
            }
            "window.minimize" => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
                return;
            }
            "window.toggle_maximize" => {
                if let Some(window) = &self.window {
                    window.set_maximized(!window.is_maximized());
                    self.push_window_state();
                }
                return;
            }
            "window.close" => {
                self.exit_requested = true;
                return;
            }
            _ => {}
        }
        if !self.permissions_ready && command.action != "ready" {
            self.set_status("Permission check has not completed");
            return;
        }
        match command.action.as_str() {
            "ready" => {
                self.push_ui(true);
                if let Some(error) = self.bookmarks_error.clone() {
                    self.set_status(&error);
                }
            }
            "navigate" => self.navigate(&command.value),
            "add" => {
                let raw = command.value.trim();
                let search_engine = self
                    .preferences
                    .read()
                    .map(|p| p.search_engine)
                    .unwrap_or(SearchEngine::DuckDuckGo);
                let url = if raw.is_empty() {
                    HOME.to_string()
                } else {
                    match pulse_browser::resolve_address_with_engine(raw, search_engine) {
                        Some(url) => url,
                        None => return,
                    }
                };
                if !add_command_allowed(raw, &url) {
                    self.set_status("Cannot open tab: unsafe URL");
                    return;
                }
                match self.open_tab(&url) {
                    Ok(()) => {
                        self.set_status("");
                        self.save_session();
                        self.focus_address();
                    }
                    Err(error) => {
                        eprintln!("Tab creation failed: {error}");
                        self.set_status("Tab could not be created");
                    }
                }
            }
            "select" => {
                if let Some(id) = parse_tab_id(&command.value) {
                    match self.select_tab(id) {
                        Ok(()) => {
                            self.set_status("");
                            self.save_session();
                        }
                        Err(error) => {
                            eprintln!("Tab activation failed: {error}");
                            self.set_status("Tab could not be activated");
                        }
                    }
                }
            }
            "close" => {
                #[cfg(windows)]
                clear_middle_button_latch();
                let Some(id) = parse_tab_id(&command.value) else {
                    return;
                };
                if self.pinned_tabs.contains(&id) {
                    self.set_status("Unpin tab before closing");
                    return;
                }
                if self.tabs.contains(id) && self.tabs.len() == 1 {
                    self.set_status("At least one tab must stay open");
                    return;
                }
                if self.close_tab(id) {
                    self.set_status("");
                    self.save_session();
                } else {
                    self.set_status("Tab could not be closed");
                }
            }
            "add_private" => match self.open_private_tab() {
                Ok(()) => {
                    self.set_status("Private tab opened (not saved to session or history)");
                    self.focus_address();
                }
                Err(error) => {
                    eprintln!("Private tab failed: {error}");
                    self.set_status("Private tab could not be created");
                }
            },
            "tab.toggle_pin" => {
                let target = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                if !self.tabs.contains(target) {
                    return;
                }
                if !self.pinned_tabs.remove(&target) {
                    self.pinned_tabs.insert(target);
                    let first_unpinned = self
                        .tabs
                        .iter()
                        .map(|t| t.id())
                        .find(|id| *id != target && !self.pinned_tabs.contains(id));
                    if let Some(first_unpinned) = first_unpinned {
                        self.tabs.move_tab(target, first_unpinned);
                    }
                }
                self.push_tabs();
                self.save_session();
            }
            "tab.toggle_mute" => {
                let target = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                if !self.tabs.contains(target) {
                    return;
                }
                let next_muted = !self.muted_tabs.remove(&target);
                if next_muted {
                    self.muted_tabs.insert(target);
                }
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&target)
                    && let Err(error) = audio_webview::set_muted(page, next_muted)
                {
                    eprintln!("Could not change mute state: {error}");
                }
                self.push_tabs();
            }
            "tab.move" => {
                let mut parts = command.value.split(':');
                let Some(from) = parts.next().and_then(parse_tab_id) else {
                    return;
                };
                let Some(to) = parts.next().and_then(parse_tab_id) else {
                    return;
                };
                if self.tabs.move_tab(from, to) {
                    self.push_tabs();
                    self.save_session();
                }
            }
            "find.query" =>
            {
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&self.tabs.active_id()) {
                    let query = command.value.trim();
                    if query.is_empty() {
                        find_webview::stop_find(page);
                        self.push_find_counts(-1, 0);
                    } else {
                        let tab = self.tabs.active_id();
                        let proxy = self.proxy.clone();
                        if let Err(error) =
                            find_webview::start_find(page, query, move |active, total| {
                                let _ = proxy.send_event(BrowserEvent::FindCounts {
                                    tab,
                                    active,
                                    total,
                                });
                            })
                        {
                            self.set_status(&error);
                        }
                    }
                }
            }
            "find.next" => {
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&self.tabs.active_id())
                    && let Ok((active, total)) = find_webview::find_next(page)
                {
                    self.push_find_counts(active, total);
                }
            }
            "find.prev" => {
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&self.tabs.active_id())
                    && let Ok((active, total)) = find_webview::find_previous(page)
                {
                    self.push_find_counts(active, total);
                }
            }
            "find.stop" => {
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&self.tabs.active_id()) {
                    find_webview::stop_find(page);
                }
                self.push_find_counts(-1, 0);
            }
            "site_perm.set" => {
                if !self.site_permissions_writable {
                    self.set_status("Site permissions are disabled; file was not changed");
                    return;
                }
                let Ok(req) = serde_json::from_str::<SitePermissionCommand>(&command.value) else {
                    return;
                };
                let Some(kind) = SitePermission::parse_id(&req.permission) else {
                    return;
                };
                let Some(origin) = normalize_origin(self.tabs.active_url()) else {
                    self.set_status("Cannot change permissions for this page");
                    return;
                };
                let mut next = match self.site_permissions.read() {
                    Ok(g) => g.clone(),
                    Err(_) => return,
                };
                if let Err(error) = next.set_allowed(&origin, kind, req.allowed) {
                    self.set_status(&error.to_string());
                    return;
                }
                if let Err(error) = next.save(&self.site_permissions_path) {
                    self.set_status(&format!("Could not save site permissions: {error}"));
                    return;
                }
                if let Ok(mut g) = self.site_permissions.write() {
                    *g = next;
                }
                self.site_permissions_error = None;
                self.push_site_permissions();
                let verb = if req.allowed { "Allowed" } else { "Blocked" };
                self.set_status(&format!(
                    "{verb} {} for {origin} (reload page to apply)",
                    kind.label()
                ));
            }
            "downloads.open" => {
                let Ok(id) = command.value.trim().parse::<u64>() else {
                    return;
                };
                if let Some(rec) = self
                    .downloads
                    .iter()
                    .find(|d| d.id == id && d.status == "completed")
                {
                    let path = Path::new(&rec.path);
                    if path.exists() {
                        let _ = std::process::Command::new("cmd")
                            .args(["/C", "start", "", &rec.path])
                            .spawn();
                    } else {
                        self.set_status("Downloaded file no longer exists");
                    }
                }
            }
            "downloads.reveal" => {
                let Ok(id) = command.value.trim().parse::<u64>() else {
                    return;
                };
                if let Some(rec) = self.downloads.iter().find(|d| d.id == id) {
                    let _ = std::process::Command::new("explorer.exe")
                        .arg(format!("/select,{}", rec.path))
                        .spawn();
                }
            }
            "downloads.clear" => {
                self.downloads.retain(|d| d.status == "downloading");
                self.push_downloads();
            }
            "shield.update_lists" => {
                self.spawn_shield_list_update(false, Duration::ZERO);
            }
            "back" => self.back_active(),
            "forward" => self.forward_active(),
            "reload" => self.reload_active(),
            "stop" => {
                #[cfg(windows)]
                {
                    use wry::WebViewExtWindows;
                    if let Some(page) = self.pages.get(&self.tabs.active_id()) {
                        let _ = unsafe { page.webview().Stop() };
                    }
                }
            }
            "tab.reload" => {
                let target_id = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                if let Some(page) = self.pages.get(&target_id)
                    && let Err(error) = page.reload()
                {
                    eprintln!("Tab reload failed: {error}");
                }
            }
            "home" => self.navigate(HOME),
            "reopen_closed" => {
                let Some(url) = pop_closed_tab(&mut self.closed_tabs) else {
                    self.set_status("No recently closed tabs");
                    return;
                };
                match self.open_tab(&url) {
                    Ok(()) => {
                        self.set_status("Reopened closed tab");
                        self.save_session();
                    }
                    Err(error) => {
                        eprintln!("Could not reopen closed tab: {error}");
                        self.set_status("Tab could not be reopened");
                    }
                }
            }
            "duplicate" => {
                let url = self.tabs.active_url().to_string();
                match self.open_tab(&url) {
                    Ok(()) => {
                        self.set_status("");
                        self.save_session();
                    }
                    Err(error) => {
                        eprintln!("Could not duplicate tab: {error}");
                        self.set_status("Tab could not be duplicated");
                    }
                }
            }
            "tab.duplicate" => {
                let target = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                let Some(url) = self.tabs.get(target).map(|t| t.url().to_string()) else {
                    return;
                };
                match self.open_tab(&url) {
                    Ok(()) => {
                        self.set_status("");
                        self.save_session();
                    }
                    Err(error) => {
                        eprintln!("Could not duplicate tab: {error}");
                        self.set_status("Tab could not be duplicated");
                    }
                }
            }
            "tab.sleep" => {
                let Some(id) = parse_tab_id(&command.value) else {
                    return;
                };
                if id == self.tabs.active_id() {
                    self.set_status("Cannot sleep the active tab");
                    return;
                }
                if self.sleep_tabs(&[id]) > 0 {
                    self.set_status("Tab put to sleep");
                }
            }
            "close_others" => {
                let keep = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                if !self.tabs.contains(keep) {
                    return;
                }
                if let Err(error) = self.ensure_page(keep) {
                    eprintln!("Could not activate kept tab: {error}");
                    self.set_status("Could not close other tabs");
                    return;
                }
                let others: Vec<TabId> = self
                    .tabs
                    .iter()
                    .map(|t| t.id())
                    .filter(|id| *id != keep && !self.pinned_tabs.contains(id))
                    .collect();
                if others.is_empty() {
                    return;
                }
                let _ = self.tabs.select(keep);
                for other in others {
                    let closed_url = self.tabs.get(other).map(|t| t.url().to_string());
                    let was_private = self.private_tabs.contains(&other);
                    if self.tabs.close(other) {
                        if !was_private && let Some(url) = closed_url {
                            push_closed_tab(&mut self.closed_tabs, &url);
                        }
                        clear_history_safety_disabled(&mut self.history_safety_disabled, other);
                        self.last_active.remove(&other);
                        self.tab_titles.remove(&other);
                        self.tab_favicons.remove(&other);
                        self.loading_tabs.remove(&other);
                        self.tab_zooms.remove(&other);
                        self.shield_blocked_counts.remove(&other);
                        self.private_tabs.remove(&other);
                        self.audible_tabs.remove(&other);
                        self.muted_tabs.remove(&other);
                        self.suspended_tabs.remove(&other);
                        self.tab_current_urls.remove(&other);
                        #[cfg(windows)]
                        self.context_menu_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.fullscreen_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.favicon_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.audio_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.accelerator_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.shield_subscriptions.remove(&other);
                        #[cfg(windows)]
                        self.navigation_subscriptions.remove(&other);
                        self.pages.remove(&other);
                    }
                }
                self.last_active.insert(keep, Instant::now());
                self.sync_visibility();
                self.push_ui(true);
                self.save_session();
                self.set_status("Closed other tabs");
            }
            "zoom.in" => {
                let current = self
                    .tab_zooms
                    .get(&self.tabs.active_id())
                    .copied()
                    .unwrap_or(1.0);
                self.set_active_zoom(clamp_zoom(current, ZOOM_STEP));
            }
            "zoom.out" => {
                let current = self
                    .tab_zooms
                    .get(&self.tabs.active_id())
                    .copied()
                    .unwrap_or(1.0);
                self.set_active_zoom(clamp_zoom(current, -ZOOM_STEP));
            }
            "zoom.reset" => {
                self.set_active_zoom(1.0);
            }
            "prefs.set_search_engine" => {
                let Some(engine) = SearchEngine::parse_id(&command.value) else {
                    self.set_status("Unknown search engine");
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.search_engine = engine;
                    },
                    false,
                );
            }
            "prefs.set_shield" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.shield_enabled_flag.store(enabled, Ordering::Relaxed);
                #[cfg(windows)]
                for sub in self.shield_subscriptions.values() {
                    sub.sync_enabled(enabled);
                }
                self.update_preferences(
                    |prefs| {
                        prefs.shield_enabled = enabled;
                    },
                    false,
                );
                self.push_shield();
                self.set_status(if enabled {
                    "Pulse Shield enabled"
                } else {
                    "Pulse Shield disabled"
                });
            }
            "prefs.set_sounds" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(
                    |prefs| {
                        prefs.sounds = enabled;
                    },
                    false,
                );
            }
            "prefs.set_new_tab_links" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.allow_new_tab_links_flag
                    .store(enabled, Ordering::Relaxed);
                self.update_preferences(
                    |prefs| {
                        prefs.allow_new_tab_links = enabled;
                    },
                    false,
                );
            }
            "prefs.set_downloads" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.allow_downloads_flag.store(enabled, Ordering::Relaxed);
                self.update_preferences(
                    |prefs| {
                        prefs.allow_downloads = enabled;
                    },
                    false,
                );
            }
            "prefs.set_tracking_prevention" => {
                let Some(level) = TrackingPrevention::parse_id(&command.value) else {
                    self.set_status("Invalid tracking prevention level");
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.tracking_prevention = level;
                    },
                    false,
                );
                #[cfg(windows)]
                if let Some(chrome) = &self.chrome
                    && let Err(error) = privacy_webview::apply_tracking_prevention(chrome, level)
                {
                    self.set_status(&error);
                    return;
                }
                self.set_status(&format!("Tracking prevention: {}", level.id()));
            }
            "prefs.set_https_first" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(
                    |prefs| {
                        prefs.https_first = enabled;
                    },
                    false,
                );
                self.set_status(if enabled {
                    "HTTPS-First enabled"
                } else {
                    "HTTPS-First disabled"
                });
            }
            "prefs.set_clear_cookies_on_exit" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(
                    |prefs| {
                        prefs.clear_cookies_on_exit = enabled;
                    },
                    false,
                );
                self.set_status(if enabled {
                    "Cookies will be cleared on exit"
                } else {
                    "Cookies will persist across restarts"
                });
            }
            "privacy.clear_site_data" =>
            {
                #[cfg(windows)]
                if let Some(chrome) = &self.chrome {
                    let proxy = self.proxy.clone();
                    self.set_status("Clearing cookies & site data...");
                    if let Err(error) = privacy_webview::clear_browsing_data(chrome, move |res| {
                        let _ = proxy.send_event(BrowserEvent::BrowsingDataCleared(res));
                    }) {
                        self.set_status(&error);
                    }
                }
            }
            "prefs.set_password_autosave" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(
                    |prefs| {
                        prefs.password_autosave = enabled;
                    },
                    false,
                );
                #[cfg(windows)]
                for (&id, page) in &self.pages {
                    if !self.private_tabs.contains(&id)
                        && let Err(error) = privacy_webview::apply_autofill_settings(page, enabled)
                    {
                        eprintln!("Could not update autofill settings: {error}");
                    }
                }
                self.set_status(if enabled {
                    "Password autosave & autofill enabled"
                } else {
                    "Password autosave & autofill disabled"
                });
            }
            "prefs.set_wallpaper_preset" => {
                let Some(preset) = WallpaperPreset::parse_id(&command.value) else {
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.wallpaper_preset = preset;
                    },
                    true,
                );
            }
            "prefs.set_wallpaper_blur" => {
                let Ok(blur) = command.value.trim().parse::<u8>() else {
                    return;
                };
                let clamped = blur.min(24);
                self.update_preferences(
                    |prefs| {
                        prefs.wallpaper_blur = clamped;
                    },
                    true,
                );
            }
            "prefs.set_wallpaper_dim" => {
                let Ok(dim) = command.value.trim().parse::<u8>() else {
                    return;
                };
                let clamped = dim.clamp(20, 85);
                self.update_preferences(
                    |prefs| {
                        prefs.wallpaper_dim = clamped;
                    },
                    true,
                );
            }
            "wallpaper.pick" => {
                let proxy = self.proxy.clone();
                thread::spawn(move || {
                    let ps_script = "Add-Type -AssemblyName System.Windows.Forms; \
                        $dlg = New-Object System.Windows.Forms.OpenFileDialog; \
                        $dlg.Title = 'Choose Start Page Wallpaper'; \
                        $dlg.Filter = 'Image files (*.png;*.jpg;*.jpeg;*.webp)|*.png;*.jpg;*.jpeg;*.webp'; \
                        if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { \
                          Write-Output $dlg.FileName \
                        }";
                    let mut cmd = std::process::Command::new("powershell");
                    cmd.args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-STA",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        ps_script,
                    ]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        cmd.creation_flags(CREATE_NO_WINDOW);
                    }
                    let picked = cmd.output().ok().and_then(|out| {
                        if !out.status.success() {
                            return None;
                        }
                        let text = String::from_utf8(out.stdout).ok()?;
                        let trimmed = text.trim();
                        (!trimmed.is_empty()).then(|| PathBuf::from(trimmed))
                    });
                    let _ = proxy.send_event(BrowserEvent::WallpaperPicked(picked));
                });
            }
            "wallpaper.clear" => {
                let _ = std::fs::remove_file(&self.wallpaper_path);
                if let Ok(mut wp) = self.wallpaper_bytes.write() {
                    *wp = None;
                }
                self.update_preferences(
                    |prefs| {
                        if prefs.wallpaper_preset == WallpaperPreset::Custom {
                            prefs.wallpaper_preset = WallpaperPreset::PulseGrid;
                        }
                    },
                    true,
                );
                self.set_status("Custom wallpaper removed");
            }
            "prefs.set_widget_clock" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(|prefs| prefs.widget_clock = enabled, true);
            }
            "prefs.set_widget_stats" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(|prefs| prefs.widget_stats = enabled, true);
            }
            "prefs.set_widget_note" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(|prefs| prefs.widget_note = enabled, true);
            }
            "prefs.set_widget_note_text" => {
                let cleaned: String = command.value.trim().chars().take(280).collect();
                self.update_preferences(|prefs| prefs.widget_note_text = cleaned.clone(), true);
                self.set_status("Quick note saved");
            }
            "privacy.clear_autofill" =>
            {
                #[cfg(windows)]
                if let Some(chrome) = &self.chrome {
                    let proxy = self.proxy.clone();
                    self.set_status("Clearing saved passwords & autofill...");
                    if let Err(error) = privacy_webview::clear_autofill_data(chrome, move |res| {
                        let _ = proxy.send_event(BrowserEvent::AutofillDataCleared(res));
                    }) {
                        self.set_status(&error);
                    }
                }
            }
            "workspace.select" => {
                if let Some(ws) = WorkspaceId::parse_id(&command.value) {
                    self.select_workspace(ws);
                }
            }
            "tab.move_workspace" => {
                let mut parts = command.value.splitn(2, ':');
                if let (Some(id_raw), Some(ws_raw)) = (parts.next(), parts.next())
                    && let (Some(id), Some(ws)) =
                        (parse_tab_id(id_raw), WorkspaceId::parse_id(ws_raw))
                {
                    self.move_tab_to_workspace(id, ws);
                }
            }
            "settings.ready" => {
                self.settings_ready = true;
                self.push_settings_state();
            }
            "settings.open" => {
                let section = match command.value.trim() {
                    "appearance" => Some("appearance"),
                    "performance" => Some("performance"),
                    "shield" => Some("shield"),
                    "privacy" => Some("privacy"),
                    "browsing" => Some("browsing"),
                    "bookmarks" => Some("bookmarks"),
                    "about" => Some("about"),
                    _ => None,
                };
                self.open_settings(section);
            }
            "settings.toggle" => {
                if self.settings_open {
                    self.close_settings();
                } else {
                    self.open_settings(None);
                }
            }
            "settings.close" => {
                self.close_settings();
            }
            "window.new" => {
                let raw = command.value.trim();
                let target = (!raw.is_empty() && is_allowed_page_url(raw)).then_some(raw);
                self.spawn_new_window(target);
            }
            "tab.move_to_new_window" => {
                let target_id = if command.value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(&command.value) {
                    id
                } else {
                    return;
                };
                let url = self
                    .tabs
                    .get(target_id)
                    .map(|t| t.url().to_string())
                    .filter(|u| is_allowed_page_url(u));
                if self.spawn_new_window(url.as_deref())
                    && self.tabs.len() > 1
                    && !self.pinned_tabs.contains(&target_id)
                    && self.close_tab(target_id)
                {
                    self.save_session();
                }
            }
            "bookmarks.import" => {
                let Some(source) = BrowserSource::parse_id(&command.value) else {
                    self.set_status("Unknown browser import source");
                    return;
                };
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return;
                }
                let imported = match import::import_from_browser(source) {
                    Ok(list) => list,
                    Err(error) => {
                        self.set_bookmarks_status(&error);
                        return;
                    }
                };
                self.commit_imported_bookmarks(imported, source.label());
            }
            "bookmarks.import_html" => {
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return;
                }
                let proxy = self.proxy.clone();
                thread::spawn(move || {
                    let ps_script = "[Console]::OutputEncoding = [System.Text.Encoding]::UTF8; \
                        Add-Type -AssemblyName System.Windows.Forms; \
                        $dlg = New-Object System.Windows.Forms.OpenFileDialog; \
                        $dlg.Title = 'Import Bookmarks HTML (Firefox / any browser)'; \
                        $dlg.Filter = 'HTML Bookmarks (*.html;*.htm)|*.html;*.htm|All files (*.*)|*.*'; \
                        if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) { \
                          Write-Output $dlg.FileName \
                        }";
                    let mut cmd = std::process::Command::new("powershell");
                    cmd.args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-STA",
                        "-WindowStyle",
                        "Hidden",
                        "-Command",
                        ps_script,
                    ]);
                    #[cfg(windows)]
                    {
                        use std::os::windows::process::CommandExt;
                        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                        cmd.creation_flags(CREATE_NO_WINDOW);
                    }
                    let picked = cmd.output().ok().and_then(|out| {
                        if !out.status.success() {
                            return None;
                        }
                        let text = String::from_utf8(out.stdout).ok()?;
                        let trimmed = text.trim();
                        if trimmed.is_empty() {
                            None
                        } else {
                            Some(PathBuf::from(trimmed))
                        }
                    });
                    let _ = proxy.send_event(BrowserEvent::HtmlBookmarkImportPicked(picked));
                });
            }
            // Expandable panel: closed set of values, no arbitrary sizes.
            "panel.set" => match command.value.as_str() {
                "open" => self.set_panel_mode(PanelMode::Open),
                "compact" => self.set_panel_mode(PanelMode::Compact),
                "closed" => self.set_panel_mode(PanelMode::Closed),
                _ => {}
            },
            "drawer.ready" => {
                self.drawer_ready = true;
                self.push_drawer_state();
            }
            "drawer.open_customize_tab" => {
                let tab: &'static str = match command.value.trim() {
                    "all" => "all",
                    "theme" => "theme",
                    "shield" => "shield",
                    "privacy" => "privacy",
                    "tools" => "tools",
                    _ => return,
                };
                let Ok(tab_json) = serde_json::to_string(tab) else {
                    return;
                };
                if self.current_layout() == LayoutMode::Top {
                    self.drawer_panel = DrawerPanel::Customize;
                    if let Err(error) = self.ensure_drawer() {
                        eprintln!("Could not open side drawer: {error}");
                        self.drawer_panel = DrawerPanel::None;
                        self.pending_customize_tab = None;
                        self.set_status("Side panel could not be opened");
                        return;
                    }
                    self.relayout();
                    if let Some(chrome) = &self.chrome {
                        let _ = chrome.evaluate_script("window.syncDrawerState?.(\"customize\")");
                    }
                    if self.drawer_ready
                        && let Some(drawer) = &self.drawer
                    {
                        self.pending_customize_tab = None;
                        let _ = drawer.evaluate_script(&format!(
                            "window.setDrawerPanel?.(\"customize\", {}); window.setCustomizeTab?.({tab_json})",
                            self.drawer_width
                        ));
                        let _ = drawer.focus();
                    } else {
                        self.pending_customize_tab = Some(tab);
                    }
                } else if let Some(chrome) = &self.chrome {
                    let _ = chrome.focus();
                    let _ =
                        chrome.evaluate_script(&format!("window.openCustomizeTab?.({tab_json})"));
                }
            }
            "drawer.set" => {
                let Some(next) = DrawerPanel::parse_id(&command.value) else {
                    return;
                };
                if next != DrawerPanel::None && self.current_layout() != LayoutMode::Top {
                    return;
                }
                self.drawer_panel = next;
                if next != DrawerPanel::None
                    && let Err(error) = self.ensure_drawer()
                {
                    eprintln!("Could not open side drawer: {error}");
                    self.drawer_panel = DrawerPanel::None;
                    self.set_status("Side panel could not be opened");
                    return;
                }
                self.relayout();
                let Ok(id_json) = serde_json::to_string(next.id()) else {
                    return;
                };
                if let Some(chrome) = &self.chrome {
                    let _ = chrome.evaluate_script(&format!("window.syncDrawerState?.({id_json})"));
                }
                if self.drawer_ready
                    && let Some(drawer) = &self.drawer
                {
                    let _ = drawer.evaluate_script(&format!(
                        "window.setDrawerPanel?.({id_json}, {})",
                        self.drawer_width
                    ));
                    if next != DrawerPanel::None {
                        let _ = drawer.focus();
                    }
                }
                if next == DrawerPanel::None {
                    self.focus_active_page();
                }
            }
            "chrome.toggle_panel" => {
                let panel = match command.value.as_str() {
                    "bookmarks" | "command" | "find" | "history" | "downloads" | "customize" => {
                        command.value.as_str()
                    }
                    _ => return,
                };
                if let Some(chrome) = &self.chrome {
                    let Ok(panel_json) = serde_json::to_string(panel) else {
                        return;
                    };
                    let _ = chrome.focus();
                    let _ = chrome
                        .evaluate_script(&format!("window.togglePanelFromNative?.({panel_json})"));
                }
            }
            "chrome.focus_address" => {
                self.focus_address();
            }
            "tab.close_active" => {
                #[cfg(windows)]
                clear_middle_button_latch();
                let id = self.tabs.active_id();
                if self.pinned_tabs.contains(&id) {
                    self.set_status("Unpin tab before closing");
                    return;
                }
                if self.tabs.len() == 1 {
                    self.set_status("At least one tab must stay open");
                    return;
                }
                if self.close_tab(id) {
                    self.set_status("");
                    self.save_session();
                    self.focus_active_page();
                } else {
                    self.set_status("Tab could not be closed");
                }
            }
            "drawer.resize" => {
                let Ok(raw) = command.value.trim().parse::<u32>() else {
                    return;
                };
                let clamped = raw.clamp(MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH);
                if self.drawer_width != clamped {
                    self.drawer_width = clamped;
                    self.relayout();
                }
            }
            "drawer.resize_end" => {
                let Ok(raw) = command.value.trim().parse::<u32>() else {
                    return;
                };
                let clamped = raw.clamp(MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH);
                self.drawer_width = clamped;
                self.relayout();
                self.update_preferences(
                    |prefs| {
                        prefs.drawer_width = clamped;
                    },
                    false,
                );
            }
            // Bookmark actions. `bookmark.add` uses native active URL; no
            // trusted page ever controls which URL is bookmarked. Open/remove
            // payloads are validated + membership-checked. `bookmarks_writable`
            // false on load failure blocks mutations; `permissions_ready` above.
            "prefs.set_bookmarks_bar" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return,
                };
                self.update_preferences(
                    |prefs| {
                        prefs.show_bookmarks_bar = enabled;
                    },
                    false,
                );
                self.relayout();
                self.set_status(if enabled {
                    "Bookmarks bar pinned"
                } else {
                    "Bookmarks bar hidden"
                });
            }
            "bookmark.edit" => {
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return;
                }
                let Ok(req) = serde_json::from_str::<BookmarkEditCommand>(&command.value) else {
                    self.set_bookmarks_status("Invalid bookmark edit");
                    return;
                };
                let mut next = self.bookmarks.clone();
                match next.try_update_details(&req.url, &req.title, req.folder.as_deref()) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.set_bookmarks_status("Bookmark not found");
                        return;
                    }
                    Err(error) => {
                        self.set_bookmarks_status(&format!("Cannot edit bookmark: {error}"));
                        return;
                    }
                }
                if let Err(error) = next.save(&self.bookmarks_path) {
                    self.set_bookmarks_status(&format!("Bookmark not saved: {error}"));
                    return;
                }
                self.bookmarks = next;
                self.bookmarks_error = None;
                if let Ok(mut dial) = self.speed_dial_bookmarks.write() {
                    *dial = self.bookmarks.bookmarks.clone();
                }
                self.push_bookmarks();
                self.reload_start_pages();
                self.set_bookmarks_status("Bookmark updated");
            }
            "window.toggle_fullscreen" => {
                self.set_fullscreen(!self.is_fullscreen);
            }
            "page.devtools" => {
                #[cfg(windows)]
                if let Some(page) = self.pages.get(&self.tabs.active_id())
                    && let Err(error) = fullscreen_webview::open_devtools(page)
                {
                    self.set_status(&error);
                }
            }
            "bookmark.add" => self.add_bookmark(&command.value),
            "bookmark.remove" => self.remove_bookmark(&command.value),
            "bookmark.open" => self.open_bookmark(&command.value),
            // Opt-in history. trusted chrome only; `permissions_ready` above.
            // `history.set_enabled` closed true/false. `history.open/remove`
            // opaque numeric id validated against native list. No raw URL.
            "history.set_enabled" => match command.value.as_str() {
                "true" => self.set_history_enabled(true),
                "false" => self.set_history_enabled(false),
                _ => self.set_history_status("History toggle must be true or false"),
            },
            "history.open" => match command.value.trim().parse::<u64>() {
                Ok(id) => self.open_history(id),
                Err(_) => self.set_history_status("Invalid history id"),
            },
            "history.remove" => match command.value.trim().parse::<u64>() {
                Ok(id) => self.remove_history(id),
                Err(_) => self.set_history_status("Invalid history id"),
            },
            "history.clear" => self.clear_history(),
            "prefs.set_preset" => {
                let Some(preset) = ThemePreset::parse_id(&command.value) else {
                    self.set_status("Unknown theme preset");
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.preset = preset;
                        prefs.accent_override = None;
                    },
                    true,
                );
            }
            "prefs.set_accent" => {
                let raw = command.value.trim();
                let next_accent = if raw.is_empty() {
                    None
                } else {
                    let Some(hex) = validate_hex_color(raw) else {
                        self.set_status("Accent color must be #RRGGBB");
                        return;
                    };
                    Some(hex)
                };
                self.update_preferences(
                    |prefs| {
                        prefs.accent_override = next_accent;
                    },
                    true,
                );
            }
            "prefs.set_density" => {
                let Some(density) = Density::parse_id(&command.value) else {
                    self.set_status("Invalid density value");
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.density = density;
                    },
                    false,
                );
            }
            "prefs.set_layout" => {
                let Some(layout) = LayoutMode::parse_id(&command.value) else {
                    self.set_status("Invalid layout value");
                    return;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.layout = layout;
                    },
                    false,
                );
                if layout == LayoutMode::Sidebar {
                    self.drawer_panel = DrawerPanel::None;
                    if let Some(chrome) = &self.chrome {
                        let _ = chrome.evaluate_script("window.syncDrawerState?.(\"\")");
                    }
                }
                self.relayout();
            }
            "prefs.set_glow" => {
                let enabled = match command.value.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => {
                        self.set_status("Glow toggle must be true or false");
                        return;
                    }
                };
                self.update_preferences(
                    |prefs| {
                        prefs.glow = enabled;
                    },
                    true,
                );
            }
            "prefs.set_sleep_after" => {
                let Ok(secs) = command.value.trim().parse::<u64>() else {
                    self.set_status("Invalid sleep timeout");
                    return;
                };
                if !ALLOWED_SLEEP_SECS.contains(&secs) {
                    self.set_status("Unsupported sleep timeout");
                    return;
                }
                self.update_preferences(
                    |prefs| {
                        prefs.sleep_after_secs = secs;
                    },
                    false,
                );
            }
            "tabs.sleep_inactive" => {
                let loaded: Vec<TabId> = self
                    .pages
                    .keys()
                    .copied()
                    .filter(|id| {
                        !self.pinned_tabs.contains(id)
                            && !self.audible_tabs.contains(id)
                            && !self.suspended_tabs.contains(id)
                    })
                    .collect();
                let targets = tab_sleep::inactive_loaded_tabs(self.tabs.active_id(), &loaded);
                let slept = self.sleep_tabs(&targets);
                if slept == 0 {
                    self.set_status("No eligible background tabs to suspend");
                } else if slept == 1 {
                    self.set_status("Suspended 1 background tab (zero reload)");
                } else {
                    self.set_status(&format!("Suspended {slept} background tabs (zero reload)"));
                }
            }
            _ => {}
        }
    }
}

impl ApplicationHandler<BrowserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let result = (|| -> Result<(), Box<dyn std::error::Error>> {
            let icon = build_pulse_window_icon();
            let attributes = Window::default_attributes()
                .with_title("Pulse Browser")
                .with_decorations(false)
                .with_window_icon(icon.clone())
                .with_inner_size(LogicalSize::new(1200, 800))
                .with_min_inner_size(LogicalSize::new(MIN_WIDTH, MIN_INNER_HEIGHT));
            #[cfg(windows)]
            let attributes = attributes
                .with_taskbar_icon(icon)
                .with_undecorated_shadow(true)
                .with_corner_preference(CornerPreference::Round);
            let window = event_loop.create_window(attributes)?;
            let size = window.inner_size().to_logical::<u32>(window.scale_factor());
            let proxy = self.proxy.clone();
            #[cfg(debug_assertions)]
            let dev_ui = self.dev_ui.clone();
            let layout = self.current_layout();
            let show_bookmarks_bar = self.current_show_bookmarks_bar();
            let chrome_builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
                .with_custom_protocol("pulse".into(), move |_id, _request| {
                    #[cfg(debug_assertions)]
                    let body = if let Some(ref paths) = dev_ui {
                        dev_ui::read_asset_bytes(&paths.chrome, include_bytes!("chrome.html"))
                    } else {
                        include_bytes!("chrome.html").to_vec()
                    };
                    #[cfg(not(debug_assertions))]
                    let body = include_bytes!("chrome.html").to_vec();
                    Response::builder()
                        .header(CONTENT_TYPE, "text/html; charset=utf-8")
                        .header(HeaderName::from_static("cache-control"), "no-store")
                        .body(body.into())
                        .expect("static response is valid")
                })
                .with_url(CHROME_URL)
                .with_bounds(chrome_bounds(
                    size.width,
                    size.height,
                    layout,
                    show_bookmarks_bar,
                    self.panel_mode,
                ))
                .with_download_started_handler(|_url, _path| false)
                .with_permission_handler(|_kind| PermissionResponse::Deny)
                .with_new_window_req_handler(|_url, _features| NewWindowResponse::Deny)
                .with_ipc_handler(move |request| {
                    // Defense in depth: the chrome webview is the only webview
                    // with an IPC handler, and it still verifies that the
                    // message came from the trusted origin and is small.
                    if !is_chrome_origin(&request.uri().to_string()) {
                        return;
                    }
                    if request.body().len() > MAX_IPC_BYTES {
                        return;
                    }
                    let _ = proxy.send_event(BrowserEvent::Command(request.body().clone()));
                })
                .with_navigation_handler(|url| is_chrome_url(&url));
            // The chrome document owns the browser shortcuts. WebView2 must not
            // swallow Ctrl+R/F5/Ctrl+L before the page can turn them into IPC.
            #[cfg(windows)]
            let chrome_builder = chrome_builder.with_browser_accelerator_keys(false);
            let chrome = chrome_builder.build_as_child(&window)?;
            self.window = Some(window);
            self.chrome = Some(chrome);
            #[cfg(debug_assertions)]
            if let Some(paths) = self.dev_ui.clone() {
                eprintln!(
                    "Pulse Dev UI live-reload active for {} and {}",
                    paths.chrome.display(),
                    paths.start.display()
                );
                let watcher_proxy = self.proxy.clone();
                dev_ui::spawn_watcher(paths, move |target| {
                    let _ = watcher_proxy.send_event(BrowserEvent::DevUiReload(target));
                });
            }
            let sweep_proxy = self.proxy.clone();
            thread::spawn(move || {
                loop {
                    thread::sleep(SLEEP_SWEEP_INTERVAL);
                    if sweep_proxy.send_event(BrowserEvent::SleepSweep).is_err() {
                        break;
                    }
                }
            });
            Ok(())
        })();
        if let Err(error) = result {
            self.error = Some(error.to_string());
            event_loop.exit();
            return;
        }

        #[cfg(windows)]
        {
            let proxy = self.proxy.clone();
            if let Err(error) = permissions::start(
                self.chrome.as_ref().expect("chrome ready"),
                Box::new(move |result| {
                    let _ = proxy.send_event(BrowserEvent::PermissionsChecked(result));
                }),
            ) {
                self.error = Some(error);
                event_loop.exit();
                return;
            }
            let completion = self.permission_completion.clone();
            let timeout_proxy = self.proxy.clone();
            thread::spawn(move || {
                thread::sleep(PERMISSION_CHECK_TIMEOUT);
                if !completion.load(Ordering::SeqCst) {
                    let _ = timeout_proxy.send_event(BrowserEvent::PermissionsTimedOut);
                }
            });
        }
        #[cfg(not(windows))]
        {
            self.error = Some("Permission verification is only supported on Windows".into());
            event_loop.exit();
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: BrowserEvent) {
        match event {
            BrowserEvent::Command(body) => {
                self.handle_command(&body);
                if self.exit_requested {
                    self.flush_session_on_exit();
                    let clear_on_exit = self
                        .preferences
                        .read()
                        .is_ok_and(|p| p.clear_cookies_on_exit);
                    #[cfg(windows)]
                    if clear_on_exit && let Some(chrome) = &self.chrome {
                        let _ = privacy_webview::clear_browsing_data(chrome, |_| {});
                    }
                    event_loop.exit();
                }
            }
            BrowserEvent::Navigated { tab, url } => self.handle_navigated(tab, url),
            BrowserEvent::PermissionsChecked(result) => {
                if let Err(error) = result {
                    self.error = Some(error);
                    event_loop.exit();
                    return;
                }
                // Mark completion before building the first page so a racing
                // timeout cannot fire after revocation has already succeeded.
                self.permission_completion.store(true, Ordering::SeqCst);
                let active = self.tabs.active_id();
                if let Err(error) = self.ensure_page(active) {
                    self.error = Some(error);
                    event_loop.exit();
                    return;
                }
                self.permissions_ready = true;
                #[cfg(windows)]
                {
                    let level = self
                        .preferences
                        .read()
                        .map(|p| p.tracking_prevention)
                        .unwrap_or(TrackingPrevention::Balanced);
                    if let Some(chrome) = &self.chrome
                        && let Err(error) =
                            privacy_webview::apply_tracking_prevention(chrome, level)
                    {
                        eprintln!("Could not apply tracking prevention: {error}");
                    }
                }
                self.sync_visibility();
                if self.shield_enabled_flag.load(Ordering::Relaxed)
                    && !is_temp_test_data_dir(&self.data_directory)
                    && ShieldEngine::needs_auto_update(&self.data_directory)
                {
                    self.spawn_shield_list_update(true, Duration::from_secs(2));
                }
            }
            BrowserEvent::PermissionsTimedOut => {
                if permission_check_failed(self.permissions_ready, self.error.is_some()) {
                    self.error = Some("Permission check timed out".to_string());
                    event_loop.exit();
                }
            }
            #[cfg(windows)]
            BrowserEvent::NavigationCompleted(event) => {
                // NOT `apply_navigation` / `Navigated`. `navigation::` already
                // `IsSuccess`, recorded `NavigationStarting`, `navigation_id`.
                // Re-check current enabled generation + `starting_generation`
                // + live `TabId` + `permissions_ready`. Queued old events no-op.
                self.record_history(event);
                self.push_nav_state();
            }
            #[cfg(windows)]
            BrowserEvent::NavigationSafetyDisabled(event) => {
                // Late notices for closed tabs are ignored here; the set is
                // cleared on close and TabIds are never reused. Independent of
                // history on/off: the warning must be visible either way.
                if mark_history_safety_disabled(
                    &self.tabs,
                    &mut self.history_safety_disabled,
                    event.tab,
                ) {
                    self.push_history();
                }
            }
            #[cfg(debug_assertions)]
            BrowserEvent::DevUiReload(target) => match target {
                dev_ui::DevUiReload::Chrome => {
                    if self.panel_mode != PanelMode::Closed {
                        self.panel_mode = PanelMode::Closed;
                        self.relayout();
                    }
                    if let Some(chrome) = &self.chrome
                        && let Err(error) = chrome.reload()
                    {
                        eprintln!("Dev UI chrome reload failed: {error}");
                    }
                    if let Some(drawer) = &self.drawer
                        && let Err(error) = drawer.reload()
                    {
                        eprintln!("Dev UI drawer reload failed: {error}");
                    }
                }
                dev_ui::DevUiReload::StartPage => {
                    self.reload_start_pages();
                }
            },
            BrowserEvent::SleepSweep => {
                if !self.permissions_ready {
                    return;
                }
                let sleep_after_secs = self
                    .preferences
                    .read()
                    .map(|prefs| prefs.sleep_after_secs)
                    .unwrap_or(0);
                let loaded: Vec<TabId> = self
                    .pages
                    .keys()
                    .copied()
                    .filter(|id| {
                        !self.pinned_tabs.contains(id)
                            && !self.audible_tabs.contains(id)
                            && !self.suspended_tabs.contains(id)
                    })
                    .collect();
                let due = tab_sleep::tabs_to_sleep(
                    self.tabs.active_id(),
                    &loaded,
                    &self.last_active,
                    Instant::now(),
                    Duration::from_secs(sleep_after_secs),
                );
                self.sleep_tabs(&due);
            }
            BrowserEvent::TitleChanged { tab, title } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                let on_start = self
                    .tabs
                    .get(tab)
                    .is_some_and(|t| t.url() == START_PAGE_URL);
                let clean = sanitize_tab_title(&title);
                if on_start || clean.is_empty() {
                    self.tab_titles.remove(&tab);
                } else {
                    self.tab_titles.insert(tab, clean);
                }
                self.push_tabs();
                if tab == self.tabs.active_id() {
                    self.sync_window_title();
                }
            }
            BrowserEvent::PageLoadChanged { tab, loading } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                if loading {
                    self.loading_tabs.insert(tab);
                    self.shield_blocked_counts.remove(&tab);
                    #[cfg(windows)]
                    if self.shield_enabled_flag.load(Ordering::Relaxed)
                        && let Some(page) = self.pages.get(&tab)
                        && let Some(tab_url) = self.tabs.get(tab).map(|t| t.url())
                        && let Ok(engine) = self.shield_engine.read()
                    {
                        let (css, script) = engine.cosmetic_and_scriptlets_for_url(tab_url);
                        if let Some(css) = css {
                            shield_webview::inject_cosmetic_css(page, &css);
                        }
                        if let Some(script) = script {
                            shield_webview::inject_scriptlets(page, &script);
                        }
                    }
                } else {
                    self.loading_tabs.remove(&tab);
                    #[cfg(windows)]
                    if self.shield_enabled_flag.load(Ordering::Relaxed)
                        && let Some(page) = self.pages.get(&tab)
                        && let Some(tab_url) = self.tabs.get(tab).map(|t| t.url())
                        && let Some(css) = self
                            .shield_engine
                            .read()
                            .ok()
                            .and_then(|e| e.cosmetic_css_for_url(tab_url))
                    {
                        shield_webview::inject_cosmetic_css(page, &css);
                    }
                }
                self.push_tabs();
                if tab == self.tabs.active_id() {
                    self.push_loading();
                    self.push_nav_state();
                    self.push_shield();
                }
            }
            #[cfg(windows)]
            BrowserEvent::ShieldBlocked { tab } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                *self.shield_blocked_counts.entry(tab).or_insert(0) += 1;
                self.shield_total_blocked = self.shield_total_blocked.saturating_add(1);
                self.shield_total_blocked_shared
                    .store(self.shield_total_blocked, Ordering::Relaxed);
                if tab == self.tabs.active_id() {
                    let now = Instant::now();
                    let due = self
                        .last_shield_push
                        .is_none_or(|last| now.duration_since(last) >= Duration::from_millis(200));
                    if due {
                        self.last_shield_push = Some(now);
                        self.push_shield();
                    }
                }
            }
            BrowserEvent::NewTabRequested { url, background } => {
                if !self.permissions_ready {
                    return;
                }
                let result = if background {
                    self.open_tab_background(&url)
                } else {
                    self.open_tab(&url).inspect(|()| self.save_session())
                };
                match result {
                    Ok(()) => {
                        if !background {
                            self.set_status("");
                        }
                    }
                    Err(error) => {
                        eprintln!("New-tab link failed: {error}");
                        self.set_status("Could not open link in new tab");
                    }
                }
            }
            BrowserEvent::PopupBlocked => {
                self.set_status("Popup blocked — enable New-tab links in Customize (Ctrl+,)");
            }
            BrowserEvent::DownloadBlocked => {
                self.set_status("Download blocked — enable Downloads in Customize (Ctrl+,)");
            }
            BrowserEvent::DownloadStarted { id, filename, path } => {
                self.downloads.insert(
                    0,
                    DownloadRecord {
                        id,
                        filename: filename.clone(),
                        path,
                        status: "downloading".to_string(),
                    },
                );
                if self.downloads.len() > 50 {
                    self.downloads.truncate(50);
                }
                self.push_downloads();
                self.set_status(&format!("Downloading {filename}..."));
            }
            BrowserEvent::DownloadFinished {
                id,
                filename,
                success,
            } => {
                let target = if let Some(id) = id {
                    self.downloads.iter_mut().find(|d| d.id == id)
                } else {
                    self.downloads
                        .iter_mut()
                        .find(|d| d.filename == filename && d.status == "downloading")
                };
                if let Some(rec) = target {
                    rec.status = if success { "completed" } else { "failed" }.to_string();
                }
                self.push_downloads();
                if success {
                    self.set_status(&format!("Downloaded {filename}"));
                } else {
                    self.set_status(&format!("Download failed: {filename}"));
                }
            }
            #[cfg(windows)]
            BrowserEvent::Accelerator(action) => {
                use accelerators::AcceleratorAction as A;
                match action {
                    A::NewTab => self.handle_command(r#"{"action":"add","value":""}"#),
                    A::NewWindow => {
                        let _ = self.spawn_new_window(None);
                    }
                    A::ReopenClosed => {
                        self.handle_command(r#"{"action":"reopen_closed","value":""}"#)
                    }
                    A::NewPrivateTab => {
                        self.handle_command(r#"{"action":"add_private","value":""}"#)
                    }
                    A::CloseActive => {
                        let id = self.tabs.active_id().get();
                        self.handle_command(&format!(
                            "{{\"action\":\"close\",\"value\":\"{id}\"}}"
                        ));
                        self.focus_active_page();
                    }
                    A::FocusAddress => self.focus_address(),
                    A::Reload => self.reload_active(),
                    A::Back => self.back_active(),
                    A::Forward => self.forward_active(),
                    A::Home => self.navigate(HOME),
                    A::CycleTab(delta) => {
                        let len = self.tabs.len() as isize;
                        if len >= 2 {
                            let idx = self.tabs.active_index() as isize;
                            let next_idx = (idx + delta).rem_euclid(len) as usize;
                            if let Some(tab) = self.tabs.tab_at(next_idx) {
                                let id = tab.id();
                                if self.select_tab(id).is_ok() {
                                    self.save_session();
                                    self.focus_active_page();
                                }
                            }
                        }
                    }
                    A::SelectTabIndex(idx) => {
                        let target_idx = if idx == 8 {
                            self.tabs.len().saturating_sub(1)
                        } else {
                            idx
                        };
                        if let Some(tab) = self.tabs.tab_at(target_idx) {
                            let id = tab.id();
                            if self.select_tab(id).is_ok() {
                                self.save_session();
                                self.focus_active_page();
                            }
                        }
                    }
                    A::ZoomIn => self.handle_command(r#"{"action":"zoom.in","value":""}"#),
                    A::ZoomOut => self.handle_command(r#"{"action":"zoom.out","value":""}"#),
                    A::ZoomReset => self.handle_command(r#"{"action":"zoom.reset","value":""}"#),
                    A::ToggleFullscreen => self.set_fullscreen(!self.is_fullscreen),
                    A::OpenDevTools => {
                        if let Some(page) = self.pages.get(&self.tabs.active_id())
                            && let Err(error) = fullscreen_webview::open_devtools(page)
                        {
                            self.set_status(&error);
                        }
                    }
                    A::ToggleBookmarksBar => {
                        let next = !self.current_show_bookmarks_bar();
                        self.handle_command(&format!(
                            "{{\"action\":\"prefs.set_bookmarks_bar\",\"value\":\"{next}\"}}"
                        ));
                    }
                    A::SelectWorkspace(ws_id) => {
                        if let Some(ws) = WorkspaceId::parse_id(ws_id) {
                            self.select_workspace(ws);
                        }
                    }
                    A::TogglePanel(panel) => {
                        if panel == "customize" && self.current_layout() == LayoutMode::Top {
                            if self.settings_open {
                                self.close_settings();
                            } else {
                                self.open_settings(None);
                            }
                        } else if let Some(chrome) = &self.chrome {
                            let _ = chrome.focus();
                            let _ = chrome.evaluate_script(&format!(
                                "window.togglePanelFromNative?.(\"{panel}\")"
                            ));
                        }
                    }
                }
            }
            #[cfg(windows)]
            BrowserEvent::AudioPlayingChanged { tab, playing } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                if playing {
                    self.audible_tabs.insert(tab);
                } else {
                    self.audible_tabs.remove(&tab);
                }
                self.push_tabs();
            }
            #[cfg(windows)]
            BrowserEvent::FindCounts { tab, active, total } => {
                if tab == self.tabs.active_id() {
                    self.push_find_counts(active, total);
                }
            }
            BrowserEvent::PermissionDenied { tab, origin, kind } => {
                if tab == self.tabs.active_id() {
                    self.set_status(&format!(
                        "{} blocked for {origin} — manage in Customize (Ctrl+,)",
                        kind.label()
                    ));
                }
            }
            BrowserEvent::ShieldListsUpdated { result, silent } => match result {
                Ok(rules) => {
                    self.push_shield();
                    self.push_preferences();
                    if !silent {
                        self.set_status(&format!("Pulse Shield updated ({rules} rules active)"));
                    }
                }
                Err(error) => {
                    if !silent {
                        self.set_status(&error);
                    }
                }
            },
            #[cfg(windows)]
            BrowserEvent::TabSuspended { tab, ok } => {
                if !ok && self.suspended_tabs.remove(&tab) {
                    self.push_tabs();
                    self.push_performance();
                }
            }
            #[cfg(windows)]
            BrowserEvent::FaviconChanged { tab, data_uri } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                match data_uri {
                    Some(uri) => {
                        if !self.private_tabs.contains(&tab)
                            && start_page::is_safe_png_data_uri(&uri)
                            && let Some(url) = self.tabs.get(tab).map(|t| t.url())
                            && let Ok(parsed) = Url::parse(url)
                            && let Some(host) = parsed.host_str()
                        {
                            let key = host.to_ascii_lowercase();
                            let snapshot_to_save =
                                self.host_favicons.write().ok().and_then(|mut map| {
                                    let changed = if map.get(&key).is_some_and(|cur| cur == &uri) {
                                        false
                                    } else if map.len() < MAX_HOST_FAVICONS
                                        || map.contains_key(&key)
                                    {
                                        map.insert(key, uri.clone());
                                        true
                                    } else {
                                        false
                                    };
                                    changed.then(|| map.clone())
                                });
                            if let Some(snapshot) = snapshot_to_save {
                                let path = self.favicons_path.clone();
                                thread::spawn(move || save_host_favicons(&path, &snapshot));
                            }
                        }
                        self.tab_favicons.insert(tab, uri);
                    }
                    None => {
                        self.tab_favicons.remove(&tab);
                    }
                }
                self.push_tabs();
                if self.current_show_bookmarks_bar()
                    || self.panel_mode != PanelMode::Closed
                    || self.drawer_panel == DrawerPanel::Bookmarks
                {
                    self.push_bookmarks();
                }
            }
            #[cfg(windows)]
            BrowserEvent::FullscreenChanged { tab, fullscreen } => {
                if tab == self.tabs.active_id() {
                    self.set_fullscreen(fullscreen);
                }
            }
            #[cfg(windows)]
            BrowserEvent::BrowsingDataCleared(result) => match result {
                Ok(()) => self.set_status("Cookies & site data cleared"),
                Err(error) => self.set_status(&error),
            },
            #[cfg(windows)]
            BrowserEvent::AutofillDataCleared(result) => match result {
                Ok(()) => self.set_status("Saved passwords & autofill cleared"),
                Err(error) => self.set_status(&error),
            },
            BrowserEvent::HtmlBookmarkImportPicked(picked) => {
                let Some(path) = picked else {
                    return;
                };
                match import::import_from_html_file(&path) {
                    Ok(list) => self.commit_imported_bookmarks(list, "HTML file"),
                    Err(error) => self.set_bookmarks_status(&error),
                }
            }
            BrowserEvent::WallpaperPicked(picked) => {
                let Some(path) = picked else {
                    return;
                };
                let Ok(meta) = std::fs::metadata(&path) else {
                    self.set_status("Could not read selected wallpaper");
                    return;
                };
                if !meta.is_file() || meta.len() > start_page::MAX_WALLPAPER_BYTES as u64 {
                    self.set_status("Wallpaper must be a PNG/JPEG/WebP under 6 MB");
                    return;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    self.set_status("Could not read selected wallpaper");
                    return;
                };
                if start_page::detect_safe_image_mime(&bytes).is_none() {
                    self.set_status("Unsupported wallpaper format (use PNG, JPEG, or WebP)");
                    return;
                }
                if let Some(parent) = self.wallpaper_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let tmp = self.wallpaper_path.with_extension("img.tmp");
                if std::fs::write(&tmp, &bytes).is_ok() {
                    let _ = std::fs::rename(&tmp, &self.wallpaper_path);
                }
                if let Ok(mut wp) = self.wallpaper_bytes.write() {
                    *wp = Some(bytes);
                }
                self.update_preferences(
                    |prefs| {
                        prefs.wallpaper_preset = WallpaperPreset::Custom;
                    },
                    true,
                );
                self.set_status("Custom wallpaper applied");
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => {
                self.flush_session_on_exit();
                let clear_on_exit = self
                    .preferences
                    .read()
                    .is_ok_and(|p| p.clear_cookies_on_exit);
                #[cfg(windows)]
                if clear_on_exit && let Some(chrome) = &self.chrome {
                    let _ = privacy_webview::clear_browsing_data(chrome, |_| {});
                }
                event_loop.exit();
            }
            WindowEvent::Focused(true) => {
                #[cfg(windows)]
                clear_middle_button_latch();
            }
            WindowEvent::Resized(_) => {
                // `relayout` reads the window's current inner size; re-lay out
                // chrome + every page, honoring panel state.
                if self.window.is_some() {
                    self.relayout();
                    self.push_window_state();
                }
            }
            _ => {}
        }
    }
}

/// Procedurally builds a 32x32 RGBA window/taskbar icon matching the Pulse
/// black-steel + crimson diamond emblem (zero external crates or assets).
fn build_pulse_window_icon() -> Option<Icon> {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Rounded square background SDF.
            let cx = (fx - 16.0).abs() - 10.0;
            let cy = (fy - 16.0).abs() - 10.0;
            let outer = (cx.max(0.0).hypot(cy.max(0.0))) + cx.max(cy).min(0.0) - 5.0;
            if outer > 0.5 {
                continue;
            }
            let bg_alpha = (0.5 - outer).clamp(0.0, 1.0);
            let mut r = 15.0_f32;
            let mut g = 17.0_f32;
            let mut b = 21.0_f32;
            // Subtle steel rim.
            if outer > -1.3 {
                r = 58.0;
                g = 64.0;
                b = 76.0;
            }
            // Crimson diamond ring.
            let d = (fx - 16.0).abs() + (fy - 16.0).abs();
            let ring = (d - 9.2).abs();
            if ring < 1.8 {
                let t = (1.0 - ring / 1.8).clamp(0.0, 1.0);
                r = r + (255.0 - r) * t;
                g = g + (77.0 - g) * t;
                b = b + (95.0 - b) * t;
            } else if d < 4.0 {
                // Bright inner pulse core.
                let t = (1.0 - d / 4.0).clamp(0.0, 1.0);
                r = r + (255.0 - r) * t;
                g = g + (120.0 - g) * t;
                b = b + (132.0 - b) * t;
            }
            rgba[idx] = r.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 1] = g.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 2] = b.round().clamp(0.0, 255.0) as u8;
            rgba[idx + 3] = (bg_alpha * 255.0).round() as u8;
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).ok()
}

#[derive(Debug, Default, PartialEq, Eq)]
struct LaunchOptions {
    new_window: bool,
    initial_url: Option<String>,
}

fn parse_launch_options(args: &[String]) -> LaunchOptions {
    let mut opts = LaunchOptions::default();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--new-window" => opts.new_window = true,
            "--url" => {
                if let Some(candidate) = iter.next()
                    && opts.initial_url.is_none()
                    && is_allowed_page_url(candidate.trim())
                {
                    opts.initial_url = Some(candidate.trim().to_string());
                }
            }
            other if !other.starts_with('-') => {
                let trimmed = other.trim();
                if opts.initial_url.is_none() && is_allowed_page_url(trimmed) {
                    opts.initial_url = Some(trimmed.to_string());
                }
            }
            _ => {}
        }
    }
    opts
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !is_allowed_page_url(HOME) {
        return Err("HOME must be an allowed page URL without userinfo".into());
    }
    let event_loop = EventLoop::<BrowserEvent>::with_user_event().build()?;
    let data_directory = std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("Pulse Browser"))
        .ok_or("LOCALAPPDATA is required to store browser data")?;
    let launch_args: Vec<String> = std::env::args().skip(1).collect();
    let launch = parse_launch_options(&launch_args);
    let mut session_path = if launch.new_window {
        None
    } else {
        Some(data_directory.join("session.json"))
    };
    let mut tabs = Tabs::new(launch.initial_url.as_deref().unwrap_or(HOME));
    let mut restored_tab_workspaces: HashMap<TabId, WorkspaceId> = HashMap::new();
    let mut restored_active_workspace = WorkspaceId::General;
    if let Some(path) = &session_path {
        match session::load_session(path) {
            Ok(saved) => {
                let saved_ws = saved.tab_workspaces;
                let saved_active_ws = saved.active_workspace;
                tabs = tabs_from_restored(saved.tabs);
                let _ = tabs.select_index(saved.active_index);
                for (idx, tab) in tabs.iter().enumerate() {
                    let ws = saved_ws
                        .get(idx)
                        .and_then(|s| WorkspaceId::parse_id(s))
                        .unwrap_or(WorkspaceId::General);
                    restored_tab_workspaces.insert(tab.id(), ws);
                }
                restored_active_workspace = saved_active_ws
                    .as_deref()
                    .and_then(WorkspaceId::parse_id)
                    .unwrap_or_else(|| {
                        restored_tab_workspaces
                            .get(&tabs.active_id())
                            .copied()
                            .unwrap_or(WorkspaceId::General)
                    });
                if let Some(url) = &launch.initial_url {
                    let id = tabs.add(url);
                    let _ = tabs.select(id);
                    restored_tab_workspaces.insert(id, restored_active_workspace);
                }
            }
            Err(SessionError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                eprintln!("Could not restore session; keeping the existing file: {error}");
                session_path = None;
            }
        }
    }
    // Bookmarks live beside session data, never in the trusted webview.
    // `%LOCALAPPDATA%\Pulse Browser\bookmarks.json`. No initial save.
    let bookmarks_path = data_directory.join("bookmarks.json");
    let (bookmarks, bookmarks_writable, bookmarks_error) = load_startup_bookmarks(&bookmarks_path);
    let favicons_path = data_directory.join("favicons.json");
    let host_favicons = Arc::new(RwLock::new(load_host_favicons(&favicons_path)));
    let wallpaper_path = data_directory.join("wallpaper.img");
    let initial_wallpaper = std::fs::metadata(&wallpaper_path)
        .ok()
        .filter(|m| m.is_file() && m.len() <= start_page::MAX_WALLPAPER_BYTES as u64)
        .and_then(|_| std::fs::read(&wallpaper_path).ok())
        .filter(|b| start_page::detect_safe_image_mime(b).is_some());
    let wallpaper_bytes = Arc::new(RwLock::new(initial_wallpaper));
    let speed_dial_bookmarks = Arc::new(RwLock::new(bookmarks.bookmarks.clone()));
    // History path. No save on startup. Default OFF every launch. `navigation::`
    // `history_generation` shared `Arc<AtomicU64>`, `0` disabled.
    let history_path = data_directory.join("history.json");
    let (history, history_writable, history_error) = load_startup_history(&history_path);
    let preferences_path = data_directory.join("preferences.json");
    let (preferences, preferences_writable, preferences_error) =
        load_startup_preferences(&preferences_path);
    let filters_path = data_directory.join("filters.txt");
    let shield_engine = Arc::new(RwLock::new(ShieldEngine::load_from_dir(
        &data_directory,
        &filters_path,
    )));
    let site_permissions_path = data_directory.join("site_permissions.json");
    let (site_permissions, site_permissions_writable, site_permissions_error) =
        load_startup_site_permissions(&site_permissions_path);
    let shield_enabled_flag = Arc::new(AtomicBool::new(preferences.shield_enabled));
    let allow_new_tab_links_flag = Arc::new(AtomicBool::new(preferences.allow_new_tab_links));
    let allow_downloads_flag = Arc::new(AtomicBool::new(preferences.allow_downloads));
    let downloads_fallback_dir = data_directory.join("Downloads");
    let mut last_active = HashMap::new();
    last_active.insert(tabs.active_id(), Instant::now());
    #[cfg(debug_assertions)]
    let dev_ui = dev_ui::is_enabled().then(dev_ui::DevUiPaths::from_manifest_dir);
    let (session_tx, session_rx) = std::sync::mpsc::channel::<(PathBuf, Session)>();
    let session_worker = thread::spawn(move || {
        while let Ok(mut pending) = session_rx.recv() {
            // Coalesce rapid navigations so only the latest snapshot hits disk.
            while let Ok(newer) = session_rx.try_recv() {
                pending = newer;
            }
            if let Err(error) = session::save_session(&pending.0, &pending.1) {
                eprintln!("Could not save session: {error}");
            }
        }
    });
    let initial_drawer_width = preferences.drawer_width;
    let initial_history_enabled = history_writable && preferences.remember_history;
    let initial_history_generation = if initial_history_enabled { 1 } else { 0 };
    let mut app = App {
        proxy: event_loop.create_proxy(),
        window: None,
        chrome: None,
        drawer: None,
        drawer_ready: false,
        drawer_panel: DrawerPanel::None,
        pending_customize_tab: None,
        settings_webview: None,
        settings_open: false,
        settings_ready: false,
        pending_settings_section: None,
        active_workspace: restored_active_workspace,
        tab_workspaces: restored_tab_workspaces,
        workspace_last_tab: HashMap::new(),
        drawer_width: initial_drawer_width,
        tabs,
        pages: HashMap::new(),
        #[cfg(windows)]
        navigation_subscriptions: HashMap::new(),
        #[cfg(windows)]
        shield_subscriptions: HashMap::new(),
        #[cfg(windows)]
        accelerator_subscriptions: HashMap::new(),
        #[cfg(windows)]
        audio_subscriptions: HashMap::new(),
        favicon_subscriptions: HashMap::new(),
        #[cfg(windows)]
        fullscreen_subscriptions: HashMap::new(),
        #[cfg(windows)]
        context_menu_subscriptions: HashMap::new(),
        shield_engine,
        data_directory: data_directory.clone(),
        filters_path,
        site_permissions_path,
        site_permissions: Arc::new(RwLock::new(site_permissions)),
        site_permissions_writable,
        site_permissions_error,
        tab_current_urls: HashMap::new(),
        pinned_tabs: HashSet::new(),
        private_tabs: HashSet::new(),
        audible_tabs: HashSet::new(),
        muted_tabs: HashSet::new(),
        downloads: Vec::new(),
        next_download_id: Arc::new(AtomicU64::new(1)),
        shield_enabled_flag,
        shield_updating: Arc::new(AtomicBool::new(false)),
        allow_new_tab_links_flag,
        allow_downloads_flag,
        shield_blocked_counts: HashMap::new(),
        shield_total_blocked: 0,
        shield_total_blocked_shared: Arc::new(AtomicU64::new(0)),
        tabs_telemetry: Arc::new(RwLock::new((1, 0))),
        wallpaper_path,
        wallpaper_bytes,
        last_shield_push: None,
        detected_importers: import::detect_installed_browsers()
            .into_iter()
            .map(|source| ImporterOption {
                id: source.id(),
                label: source.label(),
            })
            .collect(),
        exit_requested: false,
        downloads_fallback_dir,
        session_path,
        session_tx: Some(session_tx),
        session_worker: Some(session_worker),
        web_context: WebContext::new(Some(data_directory.join("WebView2"))),
        permissions_ready: false,
        permission_completion: Arc::new(AtomicBool::new(false)),
        panel_mode: PanelMode::Closed,
        history_enabled: initial_history_enabled,
        history_path,
        history,
        history_writable,
        history_error,
        history_generation: Arc::new(AtomicU64::new(initial_history_generation)),
        history_safety_disabled: HashSet::new(),
        bookmarks_path,
        bookmarks,
        bookmarks_writable,
        bookmarks_error,
        preferences_path,
        preferences: Arc::new(RwLock::new(preferences)),
        preferences_writable,
        preferences_error,
        last_active,
        suspended_tabs: HashSet::new(),
        closed_tabs: Vec::new(),
        tab_titles: HashMap::new(),
        tab_favicons: HashMap::new(),
        host_favicons,
        favicons_path,
        is_fullscreen: false,
        loading_tabs: HashSet::new(),
        tab_zooms: HashMap::new(),
        speed_dial_bookmarks,
        #[cfg(debug_assertions)]
        dev_ui,
        error: None,
    };
    event_loop.run_app(&mut app)?;
    if let Some(error) = app.error {
        return Err(error.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_navigation_is_limited_to_http_and_https() {
        for url in ["https://example.com/", "http://localhost:3000/a"] {
            assert!(is_page_url(url), "{url}");
        }
        for url in [
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<h1>x</h1>",
            "about:blank",
            "ftp://example.com/",
            "",
        ] {
            assert!(!is_page_url(url), "{url}");
        }
    }

    #[test]
    fn page_urls_with_userinfo_are_rejected() {
        // A userinfo prefix makes the address bar show an origin the page does
        // not actually belong to, so it must never reach the tab model.
        for url in [
            "https://trusted.example@evil.example/",
            "https://user:pass@example.com/",
            "http://user@localhost:3000/",
            "https://@example.com/",
            "https://example.com@/",
            "https://example.com@evil.example/",
        ] {
            assert!(!is_page_url(url), "{url}");
        }
    }

    #[test]
    fn start_page_namespace_is_reserved_with_one_exact_exception() {
        assert!(is_start_page_url(START_PAGE_URL));
        assert!(is_allowed_page_url(START_PAGE_URL));
        assert!(is_page_url(START_PAGE_URL));

        for url in [
            "pulse-home://localhost/",
            "http://pulse-home.localhost/",
            "https://pulse-home.localhost:443/",
            "https://pulse-home.localhost:8443/",
            "https://user@pulse-home.localhost/",
            "https://user:pass@pulse-home.localhost/",
            "https://pulse-home.localhost/index.html",
            "https://pulse-home.localhost/?q=1",
            "https://pulse-home.localhost/#fragment",
            "https://pulse-home.localhost./",
            "HTTPS://PULSE-HOME.LOCALHOST/",
            "https://pulse-home.localhost@evil.example/",
        ] {
            assert!(!is_allowed_page_url(url), "{url}");
            assert!(!is_recordable_page_url(url), "{url}");
        }
    }

    #[test]
    fn reserved_start_namespace_rejects_raw_and_normalized_variants() {
        for url in [
            "https://pulse-home.localhost",
            "https://pulse-home.localhost:443/",
            "https://pulse-home.localhost:80/",
            "http://pulse-home.localhost:80/",
            "http://pulse-home.localhost:443/",
            "https://pulse-home.localhost:8443/",
            "https://pulse-home.localhost:080/",
            "https://pulse-home.localhost:00080/",
            "https://pulse-home.localhost:/",
            "https://pulse-home.localhost.",
            "https://pulse-home.localhost./",
            "https://pulse-home.localhost。/",
            "https://pulse-home.localhost%2E/",
            "https://pulse-home.localhost%2e/",
            "https://pulse-home.localhost/%2E",
            "https://pulse-home.localhost/%2F",
            "https://pulse-home.localhost/%2e%2e/",
            "https://pulse-home.localhost/..",
            "https://pulse-home.localhost//",
            "https://pulse-home.localhost/evil/",
            "https://pulse-home.localhost/index.html",
            "https://pulse-home.localhost/?",
            "https://pulse-home.localhost/#",
            "https://pulse-home.localhost/?q=1",
            "https://pulse-home.localhost/#fragment",
            "https://pulse-home.localhost/%3F",
            "https://pulse-home.localhost/%23",
            "https://pulse-home.localhost/@evil",
            "https://@pulse-home.localhost/",
            "https://user@pulse-home.localhost/",
            "https://user:pass@pulse-home.localhost/",
            "https://evil@pulse-home.localhost/",
            "https://pulse-home.localhost@evil@pulse-home.localhost/",
            "https://pulse-home%2Elocalhost/",
            "https://pulse-home%2elocalhost/",
            "https://pulse-home.%6cocalhost/",
            "https://pulse-home.local%68ost/",
            "https://pulse-home。localhost/",
            "https://pulse-home．localhost/",
            "https://pulse-home｡localhost/",
            "https://PULSE-HOME.LOCALHOST/",
            "HTTPS://PULSE-HOME.LOCALHOST/",
            "https://PULSE-HOME.localhost/",
            "https:\\pulse-home.localhost\\",
            "https:\\\\pulse-home.localhost\\",
            "https://pulse-home\\localhost/",
            "https://pulse-home.localhost\\",
            "https://pulse-home.localhost\\evil",
            "https://pulse-home.localhost\\@evil",
            "https://pulse-home.localhost\\@pulse-home.localhost",
            "https://pulse-home.localhost\\@evil\\@pulse-home.localhost",
            "pulse-home://localhost/",
            "pulse-home://localhost",
            "pulse-home://pulse-home.localhost/",
            "pulse-home:",
        ] {
            assert!(is_reserved_start_namespace(url), "{url}");
            assert!(!is_allowed_page_url(url), "{url}");
            assert!(!is_recordable_page_url(url), "{url}");
        }
        // Encoded separators in raw authority are rejected even if not `Url`-reserved.
        for url in [
            "https://pulse-home.localhost%2F/",
            "https://pulse-home.localhost%5C/",
            "https://pulse-home.localhost%2Fevil/",
        ] {
            assert!(!is_allowed_page_url(url), "{url}");
            assert!(!is_recordable_page_url(url), "{url}");
        }
        assert!(is_allowed_page_url(START_PAGE_URL));
        assert!(!is_recordable_page_url(START_PAGE_URL));
    }

    #[test]
    fn unrelated_external_pulse_home_domains_are_not_rejected() {
        for url in [
            "https://pulse-home.localhost.evil/",
            "https://pulse-home.localhost.evil.example/",
            "https://pulse-home.other/",
            "https://pulse-home.example/",
            "http://pulse-home.example/",
            "https://pulse-home.localhost.evil:8443/",
            "https://example.com/pulse-home.localhost/",
            "https://example.com/?next=https://pulse-home.localhost/",
            "https://example.com/#pulse-home.localhost",
        ] {
            assert!(!is_reserved_start_namespace(url), "{url}");
            assert!(is_allowed_page_url(url), "{url}");
            assert!(is_recordable_page_url(url), "{url}");
        }
    }

    #[test]
    fn explicit_default_port_is_rejected_before_url_normalization() {
        let raw = "https://pulse-home.localhost:443/";
        assert!(is_reserved_start_namespace(raw));
        assert!(!is_start_page_url(raw));
        // Url::parse would hide :443, which is why navigate rejects the raw
        // input before resolution.
        assert_eq!(
            pulse_browser::resolve_address(raw),
            Some(START_PAGE_URL.to_string())
        );
        assert!(!is_allowed_page_url(raw));
    }

    #[test]
    fn obfuscated_bare_hosts_cannot_normalize_into_trusted_home() {
        for raw in [
            "pulse-home。localhost",
            "pulse-home．localhost",
            "pulse-home｡localhost",
            "pulse-home%2elocalhost",
            "pulse-home%2Elocalhost",
        ] {
            // Even if a future resolver normalization starts treating these as
            // hosts, the raw-to-resolved guard must reject them. Today most of
            // them fall through to search because they lack an ASCII dot.
            assert_ne!(
                pulse_browser::resolve_address(raw).as_deref(),
                Some(START_PAGE_URL),
                "{raw}"
            );
            assert!(!is_allowed_resolved_start(raw, START_PAGE_URL), "{raw}");
        }
        // Only the plain ASCII bare host is a legitimate address-bar shortcut.
        assert!(is_allowed_resolved_start(
            "pulse-home.localhost",
            START_PAGE_URL
        ));
        assert!(is_allowed_resolved_start(
            "PULSE-HOME.LOCALHOST",
            START_PAGE_URL
        ));
    }

    #[test]
    fn resolved_start_guard_rejects_obfuscated_exact_home() {
        for raw in [
            "https://pulse-home.localhost:443/",
            "https://pulse-home。localhost/",
            "https:\\pulse-home.localhost/",
            "https://pulse-home%2elocalhost/",
        ] {
            assert!(!is_allowed_resolved_start(raw, START_PAGE_URL), "{raw}");
        }
        assert!(is_allowed_resolved_start(START_PAGE_URL, START_PAGE_URL));
        assert!(is_allowed_resolved_start(
            "https://example.com/",
            "https://example.com/"
        ));
    }

    #[test]
    fn internal_empty_add_opens_exact_home() {
        // The internal new-tab action (empty command) may open the exact
        // compile-time HOME.
        assert!(add_command_allowed("", HOME));
        assert!(add_command_allowed("", START_PAGE_URL));
    }

    #[test]
    fn internal_empty_add_rejects_non_exact_home() {
        // Only the exact HOME string is allowed on the internal path; any
        // variant (trailing slash differences, other origins) is rejected.
        for url in [
            "https://pulse-home.localhost",
            "https://pulse-home.localhost/index.html",
            "https://example.com/",
            "",
            "https://pulse-home.localhost:443/",
        ] {
            assert!(!add_command_allowed("", url), "{url}");
        }
    }

    #[test]
    fn typed_add_keeps_raw_start_guard() {
        // Typed addresses still go through the raw-to-resolved guard.
        assert!(add_command_allowed("pulse-home.localhost", START_PAGE_URL));
        assert!(add_command_allowed(START_PAGE_URL, START_PAGE_URL));
        // Encoded / port-spoofed variants are still rejected.
        for raw in [
            "https://pulse-home.localhost:443/",
            "https://pulse-home。localhost/",
            "https:\\pulse-home.localhost/",
            "https://pulse-home%2elocalhost/",
            "pulse-home%2Elocalhost",
        ] {
            assert!(!add_command_allowed(raw, START_PAGE_URL), "{raw}");
        }
        // A non-reserved address is governed by the resolver guard (allowed
        // when raw and resolved agree).
        assert!(add_command_allowed(
            "https://example.com/",
            "https://example.com/"
        ));
    }

    #[test]
    fn redirect_targets_into_reserved_namespace_are_rejected() {
        for final_url in [
            "https://pulse-home.localhost/landed",
            "http://pulse-home.localhost/",
        ] {
            assert!(!is_allowed_page_url(final_url), "{final_url}");
            assert!(!is_recordable_page_url(final_url), "{final_url}");
        }
    }

    #[test]
    fn start_page_is_excluded_from_history_and_bookmarks() {
        assert!(is_reserved_start_namespace(START_PAGE_URL));
        assert!(!is_recordable_page_url(START_PAGE_URL));
        assert!(is_allowed_page_url("https://example.com/"));
        assert!(is_recordable_page_url("https://example.com/"));
    }

    #[test]
    fn restored_tabs_keep_exact_home_and_legacy_urls() {
        let tabs = tabs_from_restored(vec![
            START_PAGE_URL.to_string(),
            "https://duckduckgo.com/".to_string(),
        ]);
        let urls: Vec<&str> = tabs.iter().map(|tab| tab.url()).collect();
        assert_eq!(urls, vec![START_PAGE_URL, "https://duckduckgo.com/"]);
        assert_eq!(tabs.active_url(), START_PAGE_URL);
    }

    #[test]
    fn start_page_is_not_a_trusted_chrome_origin() {
        for url in [START_PAGE_URL, "https://pulse-home.localhost/index.html"] {
            assert!(!is_chrome_origin(url), "{url}");
            assert!(!is_chrome_url(url), "{url}");
        }
    }

    #[test]
    fn restored_tabs_drop_unsafe_urls() {
        let tabs = tabs_from_restored(vec![
            "javascript:alert(1)".to_string(),
            "https://user:pass@evil.example/".to_string(),
            "https://safe.example/".to_string(),
            "file:///etc/passwd".to_string(),
            "https://second.example/".to_string(),
        ]);

        let urls: Vec<&str> = tabs.iter().map(|tab| tab.url()).collect();
        assert_eq!(
            urls,
            vec!["https://safe.example/", "https://second.example/"]
        );
        assert_eq!(tabs.active_url(), "https://safe.example/");
    }

    #[test]
    fn restored_tabs_fall_back_to_home_when_nothing_is_safe() {
        let tabs = tabs_from_restored(vec!["javascript:alert(1)".to_string()]);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_url(), HOME);
    }

    #[test]
    fn chrome_origin_accepts_only_the_trusted_hosts() {
        for url in [
            "pulse://localhost/",
            "http://pulse.localhost/",
            "http://pulse.localhost/index.html",
        ] {
            assert!(is_chrome_origin(url), "{url}");
        }
        for url in [
            "https://pulse.localhost/",
            "http://pulse.localhost:8080/",
            "http://user@pulse.localhost/",
            "http://pulse.localhost.evil.example/",
            "https://example.com/",
            "javascript:alert(1)",
            "",
        ] {
            assert!(!is_chrome_origin(url), "{url}");
        }
    }

    #[test]
    fn chrome_origin_rejects_raw_default_ports_encoded_and_userinfo_variants() {
        // Windows/Wry actual source: pulse://localhost or http://pulse.localhost.
        for url in [
            "pulse://localhost",
            "pulse://localhost/",
            "pulse://localhost/index.html",
            "http://pulse.localhost",
            "http://pulse.localhost/",
            "http://pulse.localhost/index.html",
        ] {
            assert!(is_chrome_origin(url), "{url}");
        }
        for url in [
            "http://pulse.localhost:80",
            "http://pulse.localhost:80/",
            "http://pulse.localhost:080/",
            "http://pulse.localhost:00080/",
            "http://pulse.localhost:8080/",
            "http://pulse.localhost:/",
            "http://pulse.localhost:80@evil/",
            "pulse://localhost:80",
            "pulse://localhost:080/",
            "http://pulse.localhost:443/",
            "http://@pulse.localhost/",
            "http://user@pulse.localhost/",
            "http://user:pass@pulse.localhost/",
            "http://evil@pulse.localhost/",
            "http://pulse.localhost@evil/",
            "http://pulse.localhost@evil@pulse.localhost/",
            "http://pulse.localhost@evil@pulse.localhost@evil/",
            "http://pulse%2Elocalhost/",
            "http://pulse.localhost%2E/",
            "http://pulse.localhost%40/",
            "http://pulse.localhost%5C/",
            "http://pulse.localhost%3A80/",
            "http://pulse.localhost.",
            "http://pulse.localhost。",
            "http://pulse.localhost.。",
            "http://PULSE.LOCALHOST/",
            "HTTP://PULSE.LOCALHOST/",
            "http://pulse.localhost\\",
            "http://pulse.localhost\\@evil",
            "http://pulse.localhost\\@pulse.localhost",
            "http://pulse.localhost\\@evil\\@pulse.localhost",
            "http://pulse.localhost?x=1",
            "http://pulse.localhost/?",
            "http://pulse.localhost/#",
            "http://pulse.localhost/#fragment",
            "http://pulse.localhost/?x=1#fragment",
        ] {
            assert!(!is_chrome_origin(url), "{url}");
            assert!(!is_chrome_url(url), "{url}");
        }
    }

    #[test]
    fn chrome_navigation_is_limited_to_its_root_document() {
        assert!(is_chrome_url("http://pulse.localhost/"));
        assert!(is_chrome_url("pulse://localhost/"));
        assert!(is_chrome_url("pulse://localhost/drawer"));
        assert!(is_chrome_url("http://pulse.localhost/drawer"));
        assert!(is_chrome_url("pulse://localhost/settings"));
        assert!(is_chrome_url("http://pulse.localhost/settings"));
        assert!(!is_chrome_url("http://pulse.localhost/settings?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/drawer?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/drawer/"));
        assert!(!is_chrome_url("http://pulse.localhost/other"));
        assert!(!is_chrome_url("http://pulse.localhost/%69ndex.html"));
        assert!(!is_chrome_url("http://pulse.localhost/INDEX.HTML"));
        assert!(!is_chrome_url("http://pulse.localhost/index.html/"));
        assert!(!is_chrome_url("http://pulse.localhost/index.html?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/index.html#x"));
        assert!(!is_chrome_url("http://pulse.localhost/?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/#x"));
        assert!(!is_chrome_url("https://pulse.localhost/"));
        assert!(!is_chrome_url("http://example.com/"));
    }

    #[test]
    fn tab_ids_parse_only_unsigned_integers() {
        assert_eq!(parse_tab_id("12"), Some(TabId::from_raw(12)));
        assert_eq!(parse_tab_id(" 7 "), Some(TabId::from_raw(7)));
        for value in ["", "-1", "1.5", "abc", "1 2"] {
            assert_eq!(parse_tab_id(value), None, "{value}");
        }
    }

    #[test]
    fn navigation_events_ignore_closed_tabs() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        assert!(tabs.close(second));

        assert_eq!(
            apply_navigation(&mut tabs, second, "https://late.example/"),
            NavigationUpdate::Ignored
        );
        assert_eq!(tabs.active_id(), first);
        assert_eq!(tabs.active_url(), "https://a.example/");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn navigation_events_update_only_the_addressed_tab() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");

        assert_eq!(
            apply_navigation(&mut tabs, second, "https://b.example/next"),
            NavigationUpdate::Background
        );
        assert_eq!(tabs.get(second).unwrap().url(), "https://b.example/next");
        assert_eq!(tabs.active_url(), "https://a.example/");

        assert_eq!(
            apply_navigation(&mut tabs, first, "https://a.example/next"),
            NavigationUpdate::Active
        );
        assert_eq!(tabs.active_url(), "https://a.example/next");

        // Duplicate events are ignored instead of re-rendering the UI.
        assert_eq!(
            apply_navigation(&mut tabs, first, "https://a.example/next"),
            NavigationUpdate::Ignored
        );
    }

    #[test]
    fn navigation_events_with_userinfo_are_ignored() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();

        assert_eq!(
            apply_navigation(&mut tabs, first, "https://trusted.example@evil.example/"),
            NavigationUpdate::Ignored
        );
        assert_eq!(tabs.active_url(), "https://a.example/");
    }

    #[test]
    fn failed_tab_creation_rollback_preserves_the_model() {
        let mut tabs = Tabs::new("https://a.example/");
        let active = tabs.active_id();

        // Mirrors `open_tab`: add first so the navigation handler has an id,
        // then remove it when webview creation fails.
        let pending = tabs.add("https://b.example/");
        assert!(tabs.close(pending));

        assert_eq!(tabs.active_id(), active);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_url(), "https://a.example/");
        assert!(tabs.get(pending).is_none());
    }

    #[test]
    fn permission_timeout_only_fails_while_pending() {
        assert!(permission_check_failed(false, false));
        assert!(!permission_check_failed(true, false));
        assert!(!permission_check_failed(false, true));
        assert!(!permission_check_failed(true, true));
    }

    #[test]
    fn history_safety_disabled_state_and_races() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let mut disabled = HashSet::new();

        assert!(mark_history_safety_disabled(&tabs, &mut disabled, first));
        // Duplicate notices are idempotent; other tabs are unaffected.
        assert!(mark_history_safety_disabled(&tabs, &mut disabled, first));
        assert!(history_safety_warning(&disabled, first));
        assert!(!history_safety_warning(&disabled, second));
        assert!(!history_completion_allowed(&tabs, &disabled, first));
        assert!(history_completion_allowed(&tabs, &disabled, second));

        // Consent toggles increment generation but must not clear safety state.
        let generation = Arc::new(AtomicU64::new(1));
        generation.fetch_add(1, Ordering::AcqRel);
        assert_eq!(generation.load(Ordering::Acquire), 2);
        assert!(!history_completion_allowed(&tabs, &disabled, first));

        // Close clears state; a queued notice arriving after close is ignored.
        assert!(tabs.close(first));
        clear_history_safety_disabled(&mut disabled, first);
        assert!(!history_safety_warning(&disabled, first));
        assert!(!history_completion_allowed(&tabs, &disabled, first));
        assert!(!mark_history_safety_disabled(&tabs, &mut disabled, first));
        assert!(history_completion_allowed(&tabs, &disabled, second));
    }

    #[test]
    fn parse_bookmark_target_normalizes_and_rejects_malformed() {
        // Bare URL and {"url":...} both accepted; normalized http(s) only.
        assert_eq!(
            parse_bookmark_target(" https://example.com/ ").as_deref(),
            Some("https://example.com/")
        );
        assert_eq!(
            parse_bookmark_target(r#"{"url":"https://example.com/p"}"#).as_deref(),
            Some("https://example.com/p")
        );
        assert_eq!(
            parse_bookmark_target("http://localhost:18765/").as_deref(),
            Some("http://localhost:18765/")
        );
        // Unsafe scheme, userinfo, malformed JSON, empty, oversized, non-URL.
        assert!(parse_bookmark_target("javascript:alert(1)").is_none());
        assert!(parse_bookmark_target("file:///etc/passwd").is_none());
        assert!(parse_bookmark_target("https://user:pass@example.com/").is_none());
        assert!(parse_bookmark_target("ftp://example.com/").is_none());
        assert!(parse_bookmark_target("not-a-url").is_none());
        assert!(parse_bookmark_target("").is_none());
        assert!(parse_bookmark_target("{ not json").is_none());
        assert!(parse_bookmark_target(r#"{"url":123}"#).is_none());
        assert!(parse_bookmark_target(r#"{"nope":"https://example.com/"}"#).is_none());
        assert!(parse_bookmark_target(&"a".repeat(MAX_BOOKMARK_TARGET_BYTES + 1)).is_none());
    }

    #[test]
    fn bookmark_title_falls_back_to_hostname() {
        assert_eq!(
            bookmark_title("https://example.com/path?q=1", ""),
            "example.com"
        );
        assert_eq!(bookmark_title("http://localhost:18765/", "  "), "localhost");
        assert_eq!(
            bookmark_title("https://example.com/", "My Title"),
            "My Title"
        );
    }

    #[test]
    fn load_startup_bookmarks_notfound_is_empty_and_writable() {
        let path = std::env::temp_dir().join(format!("pulse-bm-missing-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert!(bookmarks.is_empty());
        assert!(writable);
        assert!(error.is_none());
    }

    #[test]
    fn load_startup_bookmarks_failure_disables_writes_and_preserves_file() {
        let path = std::env::temp_dir().join(format!("pulse-bm-bad-{}", std::process::id()));
        let original = "{ not valid json";
        std::fs::write(&path, original).expect("write");
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert!(bookmarks.is_empty());
        assert!(!writable, "writes disabled on load failure");
        assert!(error.is_some(), "visible error");
        // Original file preserved, not rewritten.
        assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_startup_bookmarks_valid_loads_writable() {
        let path = std::env::temp_dir().join(format!("pulse-bm-ok-{}", std::process::id()));
        std::fs::write(
            &path,
            r#"[{"url":"https://example.com/","title":"Example"}]"#,
        )
        .expect("write");
        let (bookmarks, writable, error) = load_startup_bookmarks(&path);
        assert_eq!(bookmarks.len(), 1);
        assert!(writable);
        assert!(error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn load_startup_preferences_notfound_is_default_and_writable() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-missing-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs, Preferences::default());
        assert!(writable);
        assert!(error.is_none());
    }

    #[test]
    fn load_startup_preferences_failure_disables_writes_and_preserves_file() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-bad-{}", std::process::id()));
        let original = "{ not valid json";
        std::fs::write(&path, original).expect("write");
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs, Preferences::default());
        assert!(!writable, "writes disabled on load failure");
        assert!(error.is_some(), "visible error");
        assert_eq!(std::fs::read_to_string(&path).expect("read"), original);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sanitize_download_filename_strips_traversal_and_invalid_chars() {
        assert_eq!(
            sanitize_download_filename(Path::new(r"C:\tmp\report:2026?.pdf")),
            "report2026.pdf"
        );
        assert_eq!(sanitize_download_filename(Path::new("...")), "download.bin");
        assert_eq!(
            sanitize_download_filename(Path::new("archive.tar.gz")),
            "archive.tar.gz"
        );
    }

    #[test]
    fn title_sanitization_and_zoom_clamping() {
        assert_eq!(sanitize_tab_title("  Hello \n\t  Pulse  "), "Hello Pulse");
        let long = "a".repeat(200);
        assert_eq!(sanitize_tab_title(&long).len(), 120);
        assert_eq!(clamp_zoom(1.0, ZOOM_STEP), 1.1);
        assert_eq!(clamp_zoom(1.0, -ZOOM_STEP), 0.9);
        assert_eq!(clamp_zoom(2.0, ZOOM_STEP), MAX_ZOOM);
        assert_eq!(clamp_zoom(0.5, -ZOOM_STEP), MIN_ZOOM);
    }

    #[test]
    fn classify_new_window_request_allows_user_gestures_and_blocks_popups() {
        assert_eq!(
            classify_new_window_request(false, false, false, false, false),
            None
        );
        assert_eq!(
            classify_new_window_request(false, false, false, true, false),
            Some(true)
        );
        assert_eq!(
            classify_new_window_request(false, false, true, true, false),
            Some(false)
        );
        assert_eq!(
            classify_new_window_request(false, true, false, false, false),
            Some(true)
        );
        assert_eq!(
            classify_new_window_request(false, true, true, false, false),
            Some(false)
        );
        // Stale middle-button latch while left mouse button is held stays blocked.
        assert_eq!(
            classify_new_window_request(false, false, false, true, true),
            None
        );
        assert_eq!(
            classify_new_window_request(true, false, false, false, false),
            Some(false)
        );
    }

    #[test]
    fn closed_tabs_stack_is_lifo_bounded_and_safe() {
        let mut stack = Vec::new();
        push_closed_tab(&mut stack, "javascript:alert(1)");
        assert!(stack.is_empty());
        for i in 0..(MAX_CLOSED_TABS + 3) {
            push_closed_tab(&mut stack, &format!("https://example.com/{i}"));
        }
        assert_eq!(stack.len(), MAX_CLOSED_TABS);
        assert_eq!(
            pop_closed_tab(&mut stack).as_deref(),
            Some("https://example.com/22")
        );
        assert_eq!(
            stack.first().map(String::as_str),
            Some("https://example.com/3")
        );
    }

    #[test]
    fn load_startup_preferences_valid_loads_writable() {
        let path = std::env::temp_dir().join(format!("pulse-prefs-ok-{}", std::process::id()));
        std::fs::write(
            &path,
            r##"{"preset":"cyber-cyan","accent_override":"#22d3ee","density":"compact","glow":false,"sleep_after_secs":300}"##,
        )
        .expect("write");
        let (prefs, writable, error) = load_startup_preferences(&path);
        assert_eq!(prefs.preset, ThemePreset::CyberCyan);
        assert_eq!(prefs.accent_override.as_deref(), Some("#22d3ee"));
        assert_eq!(prefs.density, Density::Compact);
        assert!(!prefs.glow);
        assert_eq!(prefs.sleep_after_secs, 300);
        assert!(writable);
        assert!(error.is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bounds_closed_matches_toolbar() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Closed),
            TOOLBAR_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Closed),
            1000 - TOOLBAR_HEIGHT
        );
        assert_eq!(
            chrome_height(1000, true, PanelMode::Closed),
            TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT
        );
        assert_eq!(
            page_height(1000, true, PanelMode::Closed),
            1000 - TOOLBAR_HEIGHT - BOOKMARKS_BAR_HEIGHT
        );
        // Closed panel keeps page webviews directly below the toolbar.
        assert_eq!(page_height(TOOLBAR_HEIGHT + 1, false, PanelMode::Closed), 1);
    }

    #[test]
    fn bounds_compact_panel_uses_compact_height_and_clamps() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Compact),
            TOOLBAR_HEIGHT + COMPACT_PANEL_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Compact),
            1000 - TOOLBAR_HEIGHT - COMPACT_PANEL_HEIGHT
        );
        let tight = TOOLBAR_HEIGHT + MIN_PAGE_HEIGHT + 20;
        assert_eq!(
            chrome_height(tight, false, PanelMode::Compact),
            TOOLBAR_HEIGHT + 20
        );
        assert_eq!(
            page_height(tight, false, PanelMode::Compact),
            MIN_PAGE_HEIGHT
        );
    }

    #[test]
    fn bounds_panel_open_expands_chrome_and_moves_pages() {
        assert_eq!(
            chrome_height(1000, false, PanelMode::Open),
            TOOLBAR_HEIGHT + PANEL_HEIGHT
        );
        assert_eq!(
            page_height(1000, false, PanelMode::Open),
            1000 - TOOLBAR_HEIGHT - PANEL_HEIGHT
        );
        // Page top == chrome height: no clipping, no overlap.
        let chrome = chrome_bounds(1000, 1000, LayoutMode::Top, false, PanelMode::Open);
        let page = page_bounds(1000, 1000, LayoutMode::Top, false, PanelMode::Open, 0);
        assert_eq!(
            page_height(1000, false, PanelMode::Open),
            page.size.to_logical::<u32>(1.0).height
        );
        assert_eq!(page.size.to_logical::<u32>(1.0).width, 1000);
        assert_eq!(chrome.size.to_logical::<u32>(1.0).width, 1000);
    }

    #[test]
    fn bounds_panel_height_is_clamped_for_small_viewport() {
        // Minimum window keeps a usable page even with the panel open.
        assert_eq!(
            chrome_height(MIN_INNER_HEIGHT, false, PanelMode::Open),
            TOOLBAR_HEIGHT + PANEL_HEIGHT
        );
        assert_eq!(
            page_height(MIN_INNER_HEIGHT, false, PanelMode::Open),
            MIN_PAGE_HEIGHT
        );
        // Too small for any panel: no extra chrome, never negative.
        let tight = TOOLBAR_HEIGHT + MIN_PAGE_HEIGHT;
        assert_eq!(chrome_height(tight, false, PanelMode::Open), TOOLBAR_HEIGHT);
        assert_eq!(page_height(tight, false, PanelMode::Open), MIN_PAGE_HEIGHT);
        assert_eq!(chrome_height(0, false, PanelMode::Open), TOOLBAR_HEIGHT);
        assert_eq!(page_height(0, false, PanelMode::Open), 1);
    }

    #[test]
    fn bounds_sidebar_sizes_and_clamps_without_overlap() {
        let chrome_closed = chrome_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Closed);
        let page_closed = page_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Closed, 0);
        assert_eq!(
            chrome_closed.size.to_logical::<u32>(1.0).width,
            SIDEBAR_WIDTH
        );
        assert_eq!(page_closed.position.to_logical::<u32>(1.0).x, SIDEBAR_WIDTH);
        assert_eq!(
            page_closed.size.to_logical::<u32>(1.0).width,
            1200 - SIDEBAR_WIDTH
        );

        let chrome_open = chrome_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Open);
        let page_open = page_bounds(1200, 800, LayoutMode::Sidebar, false, PanelMode::Open, 0);
        assert_eq!(
            chrome_open.size.to_logical::<u32>(1.0).width,
            SIDEBAR_PANEL_WIDTH
        );
        assert_eq!(
            page_open.position.to_logical::<u32>(1.0).x,
            SIDEBAR_PANEL_WIDTH
        );
        assert_eq!(
            page_open.size.to_logical::<u32>(1.0).width,
            1200 - SIDEBAR_PANEL_WIDTH
        );

        // At minimum width (560px), open sidebar clamps so page keeps MIN_PAGE_WIDTH (300px).
        let chrome_min = chrome_bounds(MIN_WIDTH, 800, LayoutMode::Sidebar, false, PanelMode::Open);
        let page_min = page_bounds(
            MIN_WIDTH,
            800,
            LayoutMode::Sidebar,
            false,
            PanelMode::Open,
            0,
        );
        assert_eq!(
            chrome_min.size.to_logical::<u32>(1.0).width,
            MIN_WIDTH - MIN_PAGE_WIDTH
        );
        assert_eq!(page_min.size.to_logical::<u32>(1.0).width, MIN_PAGE_WIDTH);
        assert_eq!(
            chrome_bounds(0, 800, LayoutMode::Sidebar, false, PanelMode::Closed)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
    }

    #[test]
    fn bounds_right_drawer_clamps_and_never_overlaps() {
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::None, 360),
            0
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Sidebar, DrawerPanel::History, 360),
            0
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::History, 100),
            MIN_DRAWER_WIDTH
        );
        assert_eq!(
            effective_drawer_width(1200, LayoutMode::Top, DrawerPanel::History, 900),
            MAX_DRAWER_WIDTH
        );
        // At 560px minimum width, drawer leaves MIN_PAGE_WIDTH (300px) for the page.
        assert_eq!(
            effective_drawer_width(MIN_WIDTH, LayoutMode::Top, DrawerPanel::History, 400),
            MIN_WIDTH - MIN_PAGE_WIDTH
        );

        for (w, h, bar, mode) in [
            (1200, 800, false, PanelMode::Closed),
            (1200, 800, true, PanelMode::Closed),
            (1200, 800, false, PanelMode::Compact),
            (MIN_WIDTH, 800, false, PanelMode::Closed),
        ] {
            let dw = effective_drawer_width(w, LayoutMode::Top, DrawerPanel::History, 380);
            let c = chrome_bounds(w, h, LayoutMode::Top, bar, mode);
            let p = page_bounds(w, h, LayoutMode::Top, bar, mode, dw);
            let d = drawer_bounds(w, h, bar, mode, dw);
            assert_eq!(
                p.size.to_logical::<u32>(1.0).width + d.size.to_logical::<u32>(1.0).width,
                w
            );
            assert_eq!(
                d.position.to_logical::<u32>(1.0).x,
                p.size.to_logical::<u32>(1.0).width
            );
            assert_eq!(
                p.position.to_logical::<u32>(1.0).y,
                c.size.to_logical::<u32>(1.0).height
            );
            assert_eq!(
                d.position.to_logical::<u32>(1.0).y,
                c.size.to_logical::<u32>(1.0).height
            );
            assert_eq!(
                c.size.to_logical::<u32>(1.0).height + d.size.to_logical::<u32>(1.0).height,
                h
            );
        }
    }

    #[test]
    fn bounds_never_overlap_and_width_is_positive() {
        for height in [
            0,
            1,
            50,
            TOOLBAR_HEIGHT,
            TOOLBAR_HEIGHT + 1,
            MIN_INNER_HEIGHT,
            4000,
        ] {
            for bar in [false, true] {
                for mode in [PanelMode::Closed, PanelMode::Compact, PanelMode::Open] {
                    let c = chrome_height(height, bar, mode);
                    let p = page_height(height, bar, mode);
                    assert!(c + p >= height, "no gap: {height} {bar} {mode:?}");
                    assert!(p >= 1);
                }
            }
        }
        assert_eq!(
            chrome_bounds(0, 1000, LayoutMode::Top, false, PanelMode::Closed)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
        assert_eq!(
            page_bounds(0, 1000, LayoutMode::Top, false, PanelMode::Closed, 0)
                .size
                .to_logical::<u32>(1.0)
                .width,
            1
        );
    }

    #[test]
    fn host_favicons_round_trip_and_filter_unsafe_entries() {
        let dir = std::env::temp_dir().join(format!("pulse-favicons-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("favicons.json");
        let safe_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut map = HashMap::new();
        map.insert("YouTube.com".to_string(), safe_png.to_string());
        map.insert(
            "bad-svg.example".to_string(),
            "data:image/svg+xml;base64,PHN2Zz4=".to_string(),
        );
        map.insert(
            "bad-http.example".to_string(),
            "https://evil.example/favicon.png".to_string(),
        );
        save_host_favicons(&path, &map);
        let loaded = load_host_favicons(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded.get("youtube.com").map(String::as_str),
            Some(safe_png)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_launch_options_handles_new_window_and_validates_urls() {
        let args: Vec<String> = ["--new-window", "--url", "https://example.com/"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            parse_launch_options(&args),
            LaunchOptions {
                new_window: true,
                initial_url: Some("https://example.com/".to_string()),
            }
        );

        let pos: Vec<String> = ["https://rust-lang.org/"]
            .into_iter()
            .map(String::from)
            .collect();
        assert_eq!(
            parse_launch_options(&pos),
            LaunchOptions {
                new_window: false,
                initial_url: Some("https://rust-lang.org/".to_string()),
            }
        );

        let bad: Vec<String> = [
            "--new-window",
            "--url",
            "javascript:alert(1)",
            "file:///C:/Windows/win.ini",
            "https://user:pass@example.com/",
        ]
        .into_iter()
        .map(String::from)
        .collect();
        assert_eq!(
            parse_launch_options(&bad),
            LaunchOptions {
                new_window: true,
                initial_url: None,
            }
        );
    }

    #[test]
    fn workspace_ids_parse_and_round_trip() {
        for ws in WorkspaceId::ALL {
            assert_eq!(WorkspaceId::parse_id(ws.id()), Some(ws));
            assert_eq!(WorkspaceId::parse_id(&ws.id().to_uppercase()), Some(ws));
        }
        assert_eq!(WorkspaceId::parse_id("unknown"), None);
    }
}
