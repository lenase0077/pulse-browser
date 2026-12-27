use std::path::PathBuf;
use std::time::Duration;

use pulse_browser::preferences::ThemePalette;
use pulse_browser::site_permissions::SitePermission;
use pulse_browser::tabs::TabId;
use serde::{Deserialize, Serialize};

#[cfg(windows)]
use crate::accelerators;
#[cfg(debug_assertions)]
use crate::dev_ui;
#[cfg(windows)]
use crate::navigation;

use super::security::is_allowed_page_url;

/// Native-owned panel size mode. Chrome selects from this closed set only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PanelMode {
    Closed,
    Compact,
    Open,
    Menu,
}

/// Native-owned right-side slide-in drawer panel (Top layout mode).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DrawerPanel {
    None,
    History,
    Downloads,
    Bookmarks,
    Customize,
}

impl DrawerPanel {
    pub(super) fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "" => Some(Self::None),
            "history" => Some(Self::History),
            "downloads" => Some(Self::Downloads),
            "bookmarks" => Some(Self::Bookmarks),
            "customize" => Some(Self::Customize),
            _ => None,
        }
    }

    pub(super) fn id(self) -> &'static str {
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
pub(super) const START_PAGE_URL: &str = "https://pulse-home.localhost/";
pub(super) const HOME: &str = START_PAGE_URL;
pub(super) const CHROME_URL: &str = "pulse://localhost/";
pub(super) const CHROME_DRAWER_URL: &str = "pulse://localhost/drawer";
pub(super) const CHROME_SETTINGS_URL: &str = "pulse://localhost/settings";
pub(super) const CHROME_TITLEBAR_URL: &str = "pulse://localhost/titlebar";
pub(super) const CHROME_BOOKMARK_MENU_URL: &str = "pulse://localhost/bookmark-menu";
/// Upper bound for one IPC body. Chrome commands are tiny; anything larger is
/// not a legitimate request.
pub(super) const MAX_IPC_BYTES: usize = 4096;
/// Fail-closed deadline for the startup permission revocation. If WebView2 never
/// reports completion, exit before any page webview is created.
pub(super) const PERMISSION_CHECK_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound for a `bookmark.open`/`bookmark.remove` URL/JSON payload.
pub(super) const MAX_BOOKMARK_TARGET_BYTES: usize = 2048;
/// Interval between background-tab sleep sweeps.
pub(super) const SLEEP_SWEEP_INTERVAL: Duration = Duration::from_secs(30);
/// Maximum number of recently closed tabs kept for Ctrl+Shift+T.
pub(super) const MAX_CLOSED_TABS: usize = 20;
/// Minimum/maximum/step page zoom factors.
pub(super) const MIN_ZOOM: f64 = 0.5;
pub(super) const MAX_ZOOM: f64 = 2.0;
pub(super) const ZOOM_STEP: f64 = 0.1;

#[derive(Deserialize)]
pub(super) struct Command {
    pub(super) action: String,
    #[serde(default)]
    pub(super) value: String,
}

/// `bookmark.open`/`bookmark.remove` payload. Accepts a bare URL string or
/// `{"url": "..."}`; malformed values are rejected. Membership in the native
/// bookmark list is checked separately; `MAX_IPC_BYTES` bounds size.
#[derive(Deserialize)]
pub(super) struct BookmarkTarget {
    pub(super) url: String,
    #[serde(default)]
    pub(super) new_tab: bool,
}

#[derive(Clone, Deserialize)]
pub(super) struct BookmarkMenuOpenCommand {
    pub(super) mode: String,
    #[serde(default)]
    pub(super) path: String,
    #[serde(default)]
    pub(super) anchor_left: f64,
    #[serde(default)]
    pub(super) align_right: bool,
    #[serde(default)]
    pub(super) overflow_start: usize,
    #[serde(default)]
    pub(super) height: u32,
}

#[derive(Deserialize)]
pub(super) struct BookmarkMenuResizeCommand {
    pub(super) height: u32,
}

#[derive(Serialize)]
pub(super) struct TabState<'a> {
    pub(super) id: u64,
    pub(super) url: &'a str,
    pub(super) title: &'a str,
    pub(super) active: bool,
    pub(super) sleeping: bool,
    pub(super) loading: bool,
    pub(super) pinned: bool,
    pub(super) private: bool,
    pub(super) audible: bool,
    pub(super) muted: bool,
    pub(super) favicon: &'a str,
    pub(super) workspace: &'static str,
}

/// Built-in Opera GX-style tab workspaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub(super) enum WorkspaceId {
    #[default]
    General,
    Gaming,
    Work,
    Study,
}

impl WorkspaceId {
    pub(super) const ALL: [Self; 4] = [Self::General, Self::Gaming, Self::Work, Self::Study];

    pub(super) fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "general" => Some(Self::General),
            "gaming" => Some(Self::Gaming),
            "work" => Some(Self::Work),
            "study" => Some(Self::Study),
            _ => None,
        }
    }

    pub(super) fn id(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Gaming => "gaming",
            Self::Work => "work",
            Self::Study => "study",
        }
    }

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::General => "General",
            Self::Gaming => "Gaming",
            Self::Work => "Work",
            Self::Study => "Study",
        }
    }
}

#[derive(Serialize)]
pub(super) struct WorkspaceItem {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
    pub(super) count: usize,
}

#[derive(Serialize)]
pub(super) struct WorkspaceState {
    pub(super) active: &'static str,
    pub(super) items: Vec<WorkspaceItem>,
}

#[derive(Serialize)]
pub(super) struct BookmarkView<'a> {
    pub(super) url: &'a str,
    pub(super) title: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) folder: Option<&'a str>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) favicon: String,
}

#[derive(Deserialize)]
pub(super) struct BookmarkEditCommand {
    pub(super) url: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) folder: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct BookmarkAddCommand {
    #[serde(default)]
    pub(super) title: String,
    #[serde(default)]
    pub(super) folder: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct ShortcutAddCommand {
    pub(super) url: String,
    #[serde(default)]
    pub(super) title: String,
}

#[derive(Clone, Serialize)]
pub(super) struct DownloadRecord {
    pub(super) id: u64,
    pub(super) filename: String,
    pub(super) path: String,
    pub(super) status: String,
}

#[derive(Serialize)]
pub(super) struct SitePermissionsState {
    pub(super) origin: String,
    pub(super) grants: Vec<&'static str>,
    pub(super) writable: bool,
    pub(super) error: String,
}

#[derive(Deserialize)]
pub(super) struct SitePermissionCommand {
    pub(super) permission: String,
    pub(super) allowed: bool,
}

#[derive(Deserialize)]
pub(super) struct PermissionPromptResponse {
    pub(super) origin: String,
    pub(super) permission: String,
    pub(super) allowed: bool,
    #[serde(default)]
    pub(super) reload: bool,
}

#[derive(Clone, Serialize)]
pub(super) struct ImporterOption {
    pub(super) id: &'static str,
    pub(super) label: &'static str,
}

#[derive(Serialize)]
pub(super) struct ShieldState {
    pub(super) enabled: bool,
    pub(super) tab_blocked: u64,
    pub(super) total_blocked: u64,
    pub(super) rules: usize,
}

#[derive(Serialize)]
pub(super) struct PreferencesState<'a> {
    pub(super) preset: &'static str,
    pub(super) accent_override: Option<&'a str>,
    pub(super) density: &'static str,
    pub(super) layout: &'static str,
    pub(super) glow: bool,
    pub(super) sleep_after_secs: u64,
    pub(super) search_engine: &'static str,
    pub(super) shield_enabled: bool,
    pub(super) shield_rules: usize,
    pub(super) sounds: bool,
    pub(super) allow_new_tab_links: bool,
    pub(super) allow_downloads: bool,
    pub(super) tracking_prevention: &'static str,
    pub(super) https_first: bool,
    pub(super) clear_cookies_on_exit: bool,
    pub(super) password_autosave: bool,
    pub(super) remember_history: bool,
    pub(super) show_bookmarks_bar: bool,
    pub(super) drawer_width: u32,
    pub(super) wallpaper_preset: &'static str,
    pub(super) wallpaper_blur: u8,
    pub(super) wallpaper_dim: u8,
    pub(super) has_custom_wallpaper: bool,
    pub(super) widget_clock: bool,
    pub(super) widget_stats: bool,
    pub(super) widget_note: bool,
    pub(super) widget_note_text: String,
    pub(super) importers: Vec<ImporterOption>,
    pub(super) palette: ThemePalette,
    pub(super) writable: bool,
    pub(super) error: &'a str,
}

#[derive(Serialize)]
pub(super) struct PerformanceState {
    pub(super) total_tabs: usize,
    pub(super) loaded_tabs: usize,
    pub(super) sleeping_tabs: usize,
}

#[derive(Serialize)]
pub(super) struct NavState {
    pub(super) can_back: bool,
    pub(super) can_forward: bool,
}

pub(super) enum BrowserEvent {
    Command(String),
    Navigated {
        tab: TabId,
        url: String,
    },
    PermissionsChecked(Result<(), String>),
    PermissionsTimedOut,
    BookmarkMenuReady,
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
    DownloadBlocked {
        tab: TabId,
        filename: String,
        url: String,
    },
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
    /// WebView2 zoom factor changed (e.g. via Ctrl+Mouse Wheel).
    #[cfg(windows)]
    ZoomChanged {
        tab: TabId,
        zoom: f64,
    },
    /// Site permission request denied by default policy.
    PermissionDenied {
        tab: TabId,
        origin: String,
        kind: SitePermission,
    },
    /// Background bookmark favicon import/fetch batch completed.
    #[cfg(windows)]
    HostFaviconsBatch(std::collections::HashMap<String, String>),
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
    /// Start page "+ Add shortcut" action clicked while on the exact home URL.
    OpenAddShortcut,
    ShortcutRemoveRequested(usize),
    /// Folder picker result for installing a Pulse Mod.
    ModFolderPicked(Option<PathBuf>),
    /// Folder picker result for loading an unpacked MV3 extension.
    ExtensionFolderPicked(Option<PathBuf>),
    /// Archive picker result for installing a `.crx` or `.zip` extension.
    ExtensionArchivePicked(Option<PathBuf>),
    /// Background Chrome Web Store CRX download & extraction finished.
    ChromeStoreExtensionFetched {
        result: Result<pulse_browser::extensions::InstalledExtension, String>,
    },
    /// WebView2 finished registering an extension in the profile.
    #[cfg(windows)]
    ExtensionRuntimeLoaded {
        id: String,
        result: Result<String, String>,
    },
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
pub(super) enum NavigationUpdate {
    /// Unknown (closed) tab or unchanged URL: drop the event.
    Ignored,
    /// A background tab changed URL.
    Background,
    /// The active tab changed URL.
    Active,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct LaunchOptions {
    pub(super) new_window: bool,
    pub(super) initial_url: Option<String>,
}

pub(super) fn parse_launch_options(args: &[String]) -> LaunchOptions {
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

#[cfg(test)]
mod tests {
    use super::*;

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
