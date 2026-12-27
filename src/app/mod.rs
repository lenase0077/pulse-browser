mod data_ops;
mod events;
mod icon;
mod ipc;
mod layout;
mod security;
mod storage;
mod tabs_ops;
mod types;
mod ui_bridge;
mod webviews;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Instant;

use pulse_browser::bookmarks::{Bookmark, Bookmarks};
use pulse_browser::extensions::{self, InstalledExtension};
use pulse_browser::history::History;
use pulse_browser::import;
use pulse_browser::mods::{self, CompiledMod};
use pulse_browser::preferences::Preferences;
use pulse_browser::session::{self, Session, SessionError};
use pulse_browser::shield::ShieldEngine;
use pulse_browser::site_permissions::SitePermissions;
use pulse_browser::tabs::{TabId, Tabs};
use winit::event_loop::{EventLoop, EventLoopProxy};
use winit::window::Window;
use wry::{WebContext, WebView};

#[cfg(windows)]
use crate::accelerators;
#[cfg(windows)]
use crate::audio_webview;
#[cfg(windows)]
use crate::context_menu_webview;
#[cfg(debug_assertions)]
use crate::dev_ui;
#[cfg(windows)]
use crate::favicon_webview;
#[cfg(windows)]
use crate::fullscreen_webview;
#[cfg(windows)]
use crate::mods_webview;
#[cfg(windows)]
use crate::navigation;
#[cfg(windows)]
use crate::new_window_webview;
#[cfg(windows)]
use crate::permissions;
#[cfg(windows)]
use crate::shield_webview;
#[cfg(windows)]
use crate::zoom_webview;

use self::security::{is_allowed_page_url, tabs_from_restored};
use self::storage::{
    load_host_favicons, load_startup_bookmarks, load_startup_history, load_startup_preferences,
    load_startup_site_permissions,
};
use self::types::{
    BookmarkMenuOpenCommand, BrowserEvent, DownloadRecord, DrawerPanel, HOME, ImporterOption,
    PanelMode, WorkspaceId, parse_launch_options,
};

struct App {
    proxy: EventLoopProxy<BrowserEvent>,
    window: Option<Window>,
    chrome: Option<WebView>,
    /// Lazy right-side slide-in drawer webview (`pulse://localhost/drawer`).
    drawer: Option<WebView>,
    drawer_ready: bool,
    drawer_panel: DrawerPanel,
    /// Full-width custom titlebar webview shown only in Sidebar layout (`pulse://localhost/titlebar`).
    titlebar: Option<WebView>,
    titlebar_ready: bool,
    /// Native floating owned popup window for Top-mode bookmarks dropdowns (`pulse://localhost/bookmark-menu`).
    bookmark_menu_window: Option<Window>,
    bookmark_menu_webview: Option<WebView>,
    bookmark_menu_ready: bool,
    bookmark_menu_open: bool,
    bookmark_menu_anchor_left: f64,
    bookmark_menu_align_right: bool,
    bookmark_menu_height: u32,
    bookmark_menu_last_key: Option<String>,
    bookmark_menu_opened_at: Option<Instant>,
    bookmark_menu_closed_at: Option<Instant>,
    pending_bookmark_menu_open: Option<BookmarkMenuOpenCommand>,
    pending_bookmark_menu_script: Option<String>,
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
    /// Native zoom factor change subscriptions by `TabId`.
    #[cfg(windows)]
    zoom_subscriptions: HashMap<TabId, zoom_webview::ZoomSubscription>,
    /// Trusted `<a target="_blank">` new-window observers by `TabId`.
    #[cfg(windows)]
    new_window_subscriptions: HashMap<TabId, new_window_webview::NewWindowSubscription>,
    /// Per-page `PermissionRequested` observers by `TabId`.
    #[cfg(windows)]
    permission_subscriptions: HashMap<TabId, permissions::PermissionSubscription>,
    /// Per-page Pulse Mods CSS/JS injector subscriptions by `TabId`.
    #[cfg(windows)]
    mod_subscriptions: HashMap<TabId, mods_webview::ModSubscription>,
    /// Pulse Mods directory and live loaded mods.
    mods_dir: PathBuf,
    mods: Arc<RwLock<Vec<CompiledMod>>>,
    /// Chrome MV3 extensions directory, enable state file, metadata, and runtime IDs.
    extensions_dir: PathBuf,
    extensions_state_path: PathBuf,
    extensions: Vec<InstalledExtension>,
    extension_runtime_ids: HashMap<String, String>,
    extension_installing: Arc<AtomicBool>,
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
    /// Dedicated Speed Dial shortcuts store (`shortcuts.json`), decoupled from bookmarks.
    shortcuts: Bookmarks,
    shortcuts_path: PathBuf,
    shortcuts_writable: bool,
    /// Shared validated shortcut snapshot for the zero-JS start-page Speed Dial.
    speed_dial_shortcuts: Arc<RwLock<Vec<Bookmark>>>,
    /// Debug-only live-reload paths when `PULSE_DEV_UI=1` is set.
    #[cfg(debug_assertions)]
    dev_ui: Option<dev_ui::DevUiPaths>,
    error: Option<String>,
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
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
    let initial_wallpaper = storage::load_initial_wallpaper(&wallpaper_path);
    let wallpaper_bytes = Arc::new(RwLock::new(initial_wallpaper));
    let shortcuts_path = data_directory.join("shortcuts.json");
    let (shortcuts, shortcuts_writable, _shortcuts_error) = load_startup_bookmarks(&shortcuts_path);
    let speed_dial_shortcuts = Arc::new(RwLock::new(shortcuts.bookmarks.clone()));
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
    let mods_dir = data_directory.join("mods");
    let mods = Arc::new(RwLock::new(mods::load_mods_from_dir(&mods_dir)));
    let extensions_dir = data_directory.join("extensions");
    let extensions_state_path = data_directory.join("extensions_state.json");
    let extensions = extensions::load_installed_extensions(&extensions_dir, &extensions_state_path);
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
        titlebar: None,
        titlebar_ready: false,
        bookmark_menu_window: None,
        bookmark_menu_webview: None,
        bookmark_menu_ready: false,
        bookmark_menu_open: false,
        bookmark_menu_anchor_left: 8.0,
        bookmark_menu_align_right: false,
        bookmark_menu_height: 240,
        bookmark_menu_last_key: None,
        bookmark_menu_opened_at: None,
        bookmark_menu_closed_at: None,
        pending_bookmark_menu_open: None,
        pending_bookmark_menu_script: None,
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
        #[cfg(windows)]
        favicon_subscriptions: HashMap::new(),
        #[cfg(windows)]
        fullscreen_subscriptions: HashMap::new(),
        #[cfg(windows)]
        context_menu_subscriptions: HashMap::new(),
        #[cfg(windows)]
        zoom_subscriptions: HashMap::new(),
        #[cfg(windows)]
        new_window_subscriptions: HashMap::new(),
        #[cfg(windows)]
        permission_subscriptions: HashMap::new(),
        #[cfg(windows)]
        mod_subscriptions: HashMap::new(),
        mods_dir,
        mods,
        extensions_dir,
        extensions_state_path,
        extensions,
        extension_runtime_ids: HashMap::new(),
        extension_installing: Arc::new(AtomicBool::new(false)),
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
        shortcuts,
        shortcuts_path,
        shortcuts_writable,
        speed_dial_shortcuts,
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
