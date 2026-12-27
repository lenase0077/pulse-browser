use std::sync::atomic::Ordering;

use pulse_browser::site_permissions::normalize_origin;
use url::Url;

use crate::start_page;

use super::App;
use super::security::{clamp_zoom, history_safety_warning};
use super::types::{
    BookmarkView, NavState, PerformanceState, PreferencesState, START_PAGE_URL, ShieldState,
    SitePermissionsState, TabState, WorkspaceId, WorkspaceItem, WorkspaceState,
};

impl App {
    pub(super) fn eval_chrome_and_drawer(&self, script: &str) {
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

    pub(super) fn push_tabs(&self) {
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

    pub(super) fn push_address(&self, force: bool) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let Ok(url) = serde_json::to_string(self.tabs.active_url()) else {
            return;
        };
        let force = if force { "true" } else { "false" };
        let _ = chrome.evaluate_script(&format!("window.setAddress?.({url}, {force})"));
    }

    pub(super) fn push_preferences(&self) {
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
        let script = format!("window.setPreferences?.({json})");
        self.eval_chrome_and_drawer(&script);
        if self.titlebar_ready
            && let Some(titlebar) = &self.titlebar
        {
            let _ = titlebar.evaluate_script(&script);
        }
        if self.bookmark_menu_ready
            && let Some(popup) = &self.bookmark_menu_webview
        {
            let _ = popup.evaluate_script(&script);
        }
    }

    pub(super) fn push_performance(&self) {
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

    pub(super) fn push_nav_state(&self) {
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

    pub(super) fn sync_window_title(&self) {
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
            if self.titlebar_ready
                && let Some(titlebar) = &self.titlebar
            {
                let _ = titlebar.evaluate_script("window.setTitlebarText?.(\"\")");
            }
        } else {
            window.set_title(&format!("{page_title} — Pulse Browser"));
            if self.titlebar_ready
                && let Some(titlebar) = &self.titlebar
                && let Ok(title_json) = serde_json::to_string(page_title)
            {
                let _ =
                    titlebar.evaluate_script(&format!("window.setTitlebarText?.({title_json})"));
            }
        }
    }

    pub(super) fn push_loading(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let loading = self.loading_tabs.contains(&self.tabs.active_id());
        let _ = chrome.evaluate_script(&format!("window.setLoading?.({loading})"));
    }

    pub(super) fn push_zoom(&self) {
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

    pub(super) fn set_active_zoom(&mut self, next_zoom: f64) {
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

    pub(super) fn push_shield(&self) {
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

    pub(super) fn push_site_permissions(&self) {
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

    pub(super) fn push_downloads(&self) {
        if self.chrome.is_none() {
            return;
        }
        let Ok(json) = serde_json::to_string(&self.downloads) else {
            return;
        };
        self.eval_chrome_and_drawer(&format!("window.setDownloads?.({json})"));
    }

    pub(super) fn push_find_counts(&self, active: i32, total: i32) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let _ = chrome.evaluate_script(&format!(
            "window.setFindCounts?.({{\"active\":{active},\"total\":{total}}})"
        ));
    }

    pub(super) fn push_bookmarked_only(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let bookmarked = self.bookmarks.contains_url(self.tabs.active_url());
        let _ = chrome.evaluate_script(&format!("window.setBookmarked?.({bookmarked})"));
    }

    pub(super) fn push_navigation_ui(&self) {
        self.push_tabs();
        self.push_address(false);
        self.push_nav_state();
        self.push_bookmarked_only();
        self.push_site_permissions();
        self.sync_window_title();
    }

    pub(super) fn push_window_state(&self) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let maximized = self
            .window
            .as_ref()
            .is_some_and(|window| window.is_maximized());
        let script = format!("window.setWindowMaximized?.({maximized})");
        let _ = chrome.evaluate_script(&script);
        if self.titlebar_ready
            && let Some(titlebar) = &self.titlebar
        {
            let _ = titlebar.evaluate_script(&script);
        }
        if self.bookmark_menu_ready
            && let Some(popup) = &self.bookmark_menu_webview
        {
            let _ = popup.evaluate_script(&script);
        }
    }

    pub(super) fn focus_active_page(&self) {
        if let Some(page) = self.pages.get(&self.tabs.active_id()) {
            let _ = page.focus();
        }
    }

    /// Fast tab-scoped UI push for open/close/switch operations (~1–2 KB).
    /// Deliberately avoids re-serializing bookmarks, history, preferences,
    /// downloads, or mods/extensions.
    pub(super) fn push_tab_ui(&self, force_address: bool) {
        self.push_tabs();
        self.push_address(force_address);
        self.push_nav_state();
        self.push_loading();
        self.push_zoom();
        self.push_shield();
        self.push_site_permissions();
        self.push_bookmarked_only();
        self.push_performance();
        self.sync_window_title();
    }

    pub(super) fn push_ui(&self, force_address: bool) {
        self.push_tabs();
        self.push_address(force_address);
        self.push_nav_state();
        self.push_loading();
        self.push_zoom();
        self.push_shield();
        self.push_site_permissions();
        self.push_mods_and_extensions();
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
    pub(super) fn push_bookmarks(&self) {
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
                    .map(|_| format!("/favicon?host={host}"))
                    .unwrap_or_default();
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
        let script = format!(
            "window.setBookmarks?.({json}); window.setBookmarked?.({bookmarked}); window.setBookmarksWritable?.({}); window.setBookmarksError?.({error});",
            self.bookmarks_writable
        );
        self.eval_chrome_and_drawer(&script);
        if self.bookmark_menu_ready
            && let Some(popup) = &self.bookmark_menu_webview
        {
            let _ = popup.evaluate_script(&script);
        }
    }

    pub(super) fn set_bookmarks_status(&self, message: &str) {
        self.set_status(message);
    }

    /// Safe DOM in chrome. `window.setHistory(array)`. No innerHTML.
    pub(super) fn push_history(&self) {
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

    pub(super) fn push_mods_and_extensions(&self) {
        if !self.settings_ready {
            return;
        }
        let Some(settings) = &self.settings_webview else {
            return;
        };
        let mod_views: Vec<_> = self
            .mods
            .read()
            .map(|list| list.iter().map(|m| m.to_view()).collect())
            .unwrap_or_default();
        let payload = serde_json::json!({
            "mods": mod_views,
            "extensions": self.extensions,
            "installing": self.extension_installing.load(Ordering::Relaxed),
        });
        if let Ok(json) = serde_json::to_string(&payload) {
            let _ = settings.evaluate_script(&format!("window.setModsAndExtensions?.({json})"));
        }
    }

    pub(super) fn set_history_status(&self, message: &str) {
        self.set_status(message); // `role=status aria-live=polite`
    }

    pub(super) fn set_status(&self, message: &str) {
        let Some(chrome) = &self.chrome else {
            return;
        };
        let Ok(json) = serde_json::to_string(message) else {
            return;
        };
        let _ = chrome.evaluate_script(&format!("window.setStatus?.({json})"));
    }

    pub(super) fn dismiss_transient_chrome_panels(&mut self) {
        self.close_bookmark_menu(false);
        if let Some(chrome) = &self.chrome {
            let _ = chrome.evaluate_script("window.dismissTransientPanels?.()");
        }
    }

    pub(super) fn focus_address(&self) {
        if let Some(chrome) = &self.chrome {
            // Creating a child webview can move native focus; make sure the
            // chrome webview owns it before focusing the address field.
            let _ = chrome.focus();
            let _ = chrome.evaluate_script("window.focusAddress?.()");
        }
    }
}
