use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use pulse_browser::import::{self, BrowserSource};
use pulse_browser::preferences::{
    ALLOWED_SLEEP_SECS, Density, LayoutMode, MAX_DRAWER_WIDTH, MIN_DRAWER_WIDTH, SearchEngine,
    ThemePreset, TrackingPrevention, WallpaperPreset, validate_hex_color,
};
use pulse_browser::site_permissions::{SitePermission, normalize_origin};
use pulse_browser::tab_sleep;
use pulse_browser::tabs::TabId;

#[cfg(windows)]
use crate::audio_webview;
#[cfg(windows)]
use crate::extensions_webview;
#[cfg(windows)]
use crate::find_webview;
#[cfg(windows)]
use crate::fullscreen_webview;
#[cfg(windows)]
use crate::permissions;
#[cfg(windows)]
use crate::privacy_webview;

use super::App;
use super::security::{
    add_command_allowed, clamp_zoom, clear_history_safety_disabled, clear_middle_button_latch,
    is_allowed_page_url, is_page_url, is_reserved_start_namespace, parse_tab_id, pop_closed_tab,
    push_closed_tab,
};
use super::types::{
    BookmarkEditCommand, BookmarkMenuOpenCommand, BookmarkMenuResizeCommand, BrowserEvent, Command,
    DrawerPanel, HOME, PanelMode, PermissionPromptResponse, SitePermissionCommand, WorkspaceId,
    ZOOM_STEP,
};

/// Parses a strict boolean string flag from trusted chrome IPC.
fn parse_bool_flag(raw: &str) -> Option<bool> {
    match raw {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

impl App {
    pub(super) fn handle_command(&mut self, body: &str) {
        let Ok(command) = serde_json::from_str::<Command>(body) else {
            return;
        };
        let action = command.action.as_str();
        let value = command.value.as_str();
        if self.handle_early_window_command(action) {
            return;
        }
        if !self.permissions_ready && action != "ready" {
            self.set_status("Permission check has not completed");
            return;
        }
        let _ = self.handle_window_command(action, value)
            || self.handle_tab_command(action, value)
            || self.handle_panel_settings_command(action, value)
            || self.handle_bookmark_history_command(action, value)
            || self.handle_prefs_privacy_command(action, value);
    }

    fn handle_early_window_command(&mut self, action: &str) -> bool {
        match action {
            "window.drag" => {
                if let Some(window) = &self.window {
                    let _ = window.drag_window();
                }
                true
            }
            "window.minimize" => {
                if let Some(window) = &self.window {
                    window.set_minimized(true);
                }
                true
            }
            "window.toggle_maximize" => {
                if let Some(window) = &self.window {
                    window.set_maximized(!window.is_maximized());
                    self.push_window_state();
                }
                true
            }
            "window.close" => {
                self.exit_requested = true;
                true
            }
            _ => false,
        }
    }

    fn handle_window_command(&mut self, action: &str, value: &str) -> bool {
        match action {
            "ready" => {
                self.push_ui(true);
                if let Some(error) = self.bookmarks_error.clone() {
                    self.set_status(&error);
                }
            }
            "window.new" => {
                let raw = value.trim();
                let target = (!raw.is_empty() && is_allowed_page_url(raw)).then_some(raw);
                self.spawn_new_window(target);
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
            _ => return false,
        }
        true
    }

    fn handle_tab_command(&mut self, action: &str, value: &str) -> bool {
        match action {
            "navigate" => {
                let normalized = value.trim().trim_end_matches('/').to_ascii_lowercase();
                let internal_section = match normalized.as_str() {
                    "pulse://bookmarks" | "pulse://bookmarks-manager" => Some("bookmarks"),
                    "pulse://history" => Some("history"),
                    "pulse://downloads" => Some("downloads"),
                    "pulse://settings" => Some("appearance"),
                    "pulse://extensions" | "pulse://mods" => Some("extensions"),
                    _ => None,
                };
                if let Some(section) = internal_section {
                    self.open_settings(Some(section));
                } else {
                    self.navigate(value);
                }
            }
            "add" => {
                let raw = value.trim();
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
                        None => return true,
                    }
                };
                if !add_command_allowed(raw, &url) {
                    self.set_status("Cannot open tab: unsafe URL");
                    return true;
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
                if let Some(id) = parse_tab_id(value) {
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
                let Some(id) = parse_tab_id(value) else {
                    return true;
                };
                if self.pinned_tabs.contains(&id) {
                    self.set_status("Unpin tab before closing");
                    return true;
                }
                if self.tabs.contains(id) && self.tabs.len() == 1 {
                    self.set_status("At least one tab must stay open");
                    return true;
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
                let target = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
                };
                if !self.tabs.contains(target) {
                    return true;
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
                let target = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
                };
                if !self.tabs.contains(target) {
                    return true;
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
                let mut parts = value.split(':');
                let Some(from) = parts.next().and_then(parse_tab_id) else {
                    return true;
                };
                let Some(to) = parts.next().and_then(parse_tab_id) else {
                    return true;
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
                    let query = value.trim();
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
                let target_id = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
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
                    return true;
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
                let target = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
                };
                let Some(url) = self.tabs.get(target).map(|t| t.url().to_string()) else {
                    return true;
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
                let Some(id) = parse_tab_id(value) else {
                    return true;
                };
                if id == self.tabs.active_id() {
                    self.set_status("Cannot sleep the active tab");
                    return true;
                }
                if self.sleep_tabs(&[id]) > 0 {
                    self.set_status("Tab put to sleep");
                }
            }
            "close_others" => {
                let keep = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
                };
                if !self.tabs.contains(keep) {
                    return true;
                }
                if let Err(error) = self.ensure_page(keep) {
                    eprintln!("Could not activate kept tab: {error}");
                    self.set_status("Could not close other tabs");
                    return true;
                }
                let others: Vec<TabId> = self
                    .tabs
                    .iter()
                    .map(|t| t.id())
                    .filter(|id| *id != keep && !self.pinned_tabs.contains(id))
                    .collect();
                if others.is_empty() {
                    return true;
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
                self.push_tab_ui(true);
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
            "workspace.select" => {
                if let Some(ws) = WorkspaceId::parse_id(value) {
                    self.select_workspace(ws);
                }
            }
            "tab.move_workspace" => {
                let mut parts = value.splitn(2, ':');
                if let (Some(id_raw), Some(ws_raw)) = (parts.next(), parts.next())
                    && let (Some(id), Some(ws)) =
                        (parse_tab_id(id_raw), WorkspaceId::parse_id(ws_raw))
                {
                    self.move_tab_to_workspace(id, ws);
                }
            }
            "tab.move_to_new_window" => {
                let target_id = if value.trim().is_empty() {
                    self.tabs.active_id()
                } else if let Some(id) = parse_tab_id(value) {
                    id
                } else {
                    return true;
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
            "tab.close_active" => {
                #[cfg(windows)]
                clear_middle_button_latch();
                let id = self.tabs.active_id();
                if self.pinned_tabs.contains(&id) {
                    self.set_status("Unpin tab before closing");
                    return true;
                }
                if self.tabs.len() == 1 {
                    self.set_status("At least one tab must stay open");
                    return true;
                }
                if self.close_tab(id) {
                    self.set_status("");
                    self.save_session();
                    self.focus_active_page();
                } else {
                    self.set_status("Tab could not be closed");
                }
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
            _ => return false,
        }
        true
    }

    fn handle_panel_settings_command(&mut self, action: &str, value: &str) -> bool {
        match action {
            "settings.ready" => {
                self.settings_ready = true;
                self.push_settings_state();
            }
            "settings.open" => {
                let section = match value.trim() {
                    "appearance" => Some("appearance"),
                    "startpage" => Some("startpage"),
                    "performance" => Some("performance"),
                    "shield" => Some("shield"),
                    "privacy" => Some("privacy"),
                    "browsing" => Some("browsing"),
                    "bookmarks" => Some("bookmarks"),
                    "history" => Some("history"),
                    "downloads" => Some("downloads"),
                    "extensions" => Some("extensions"),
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
            "panel.set" => match value {
                "open" => self.set_panel_mode(PanelMode::Open),
                "compact" => self.set_panel_mode(PanelMode::Compact),
                "menu" => self.set_panel_mode(PanelMode::Menu),
                "closed" => self.set_panel_mode(PanelMode::Closed),
                _ => {}
            },
            "drawer.ready" => {
                self.drawer_ready = true;
                self.push_drawer_state();
            }
            "titlebar.ready" => {
                self.titlebar_ready = true;
                self.push_titlebar_state();
            }
            "drawer.open_customize_tab" => {
                let tab: &'static str = match value.trim() {
                    "all" => "all",
                    "theme" => "theme",
                    "shield" => "shield",
                    "privacy" => "privacy",
                    "tools" => "tools",
                    _ => return true,
                };
                let Ok(tab_json) = serde_json::to_string(tab) else {
                    return true;
                };
                if self.current_layout() == LayoutMode::Top {
                    self.drawer_panel = DrawerPanel::Customize;
                    if let Err(error) = self.ensure_drawer() {
                        eprintln!("Could not open side drawer: {error}");
                        self.drawer_panel = DrawerPanel::None;
                        self.pending_customize_tab = None;
                        self.set_status("Side panel could not be opened");
                        return true;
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
                let Some(next) = DrawerPanel::parse_id(value) else {
                    return true;
                };
                if next != DrawerPanel::None && self.current_layout() != LayoutMode::Top {
                    return true;
                }
                self.drawer_panel = next;
                if next != DrawerPanel::None
                    && let Err(error) = self.ensure_drawer()
                {
                    eprintln!("Could not open side drawer: {error}");
                    self.drawer_panel = DrawerPanel::None;
                    self.set_status("Side panel could not be opened");
                    return true;
                }
                self.relayout();
                let Ok(id_json) = serde_json::to_string(next.id()) else {
                    return true;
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
                let panel = match value {
                    "bookmarks" | "command" | "find" | "history" | "downloads" | "customize" => {
                        value
                    }
                    _ => return true,
                };
                if let Some(chrome) = &self.chrome {
                    let Ok(panel_json) = serde_json::to_string(panel) else {
                        return true;
                    };
                    let _ = chrome.focus();
                    let _ = chrome
                        .evaluate_script(&format!("window.togglePanelFromNative?.({panel_json})"));
                }
            }
            "chrome.focus_address" => {
                self.focus_address();
            }
            "drawer.resize" => {
                let Ok(raw) = value.trim().parse::<u32>() else {
                    return true;
                };
                let clamped = raw.clamp(MIN_DRAWER_WIDTH, MAX_DRAWER_WIDTH);
                if self.drawer_width != clamped {
                    self.drawer_width = clamped;
                    self.relayout();
                }
            }
            "drawer.resize_end" => {
                let Ok(raw) = value.trim().parse::<u32>() else {
                    return true;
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
            _ => return false,
        }
        true
    }

    fn handle_bookmark_history_command(&mut self, action: &str, value: &str) -> bool {
        match action {
            "downloads.open" => {
                let Ok(id) = value.trim().parse::<u64>() else {
                    return true;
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
                let Ok(id) = value.trim().parse::<u64>() else {
                    return true;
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
            "bookmarks.import" => {
                let Some(source) = BrowserSource::parse_id(value) else {
                    self.set_status("Unknown browser import source");
                    return true;
                };
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return true;
                }
                let imported = match import::import_from_browser(source) {
                    Ok(list) => list,
                    Err(error) => {
                        self.set_bookmarks_status(&error);
                        return true;
                    }
                };
                self.commit_imported_bookmarks(imported, source.label());
            }
            "bookmarks.import_html" => {
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return true;
                }
                crate::app::storage::spawn_file_picker(
                    self.proxy.clone(),
                    "Import Bookmarks HTML (Firefox / any browser)",
                    "HTML Bookmarks (*.html;*.htm)|*.html;*.htm|All files (*.*)|*.*",
                    BrowserEvent::HtmlBookmarkImportPicked,
                );
            }
            // Expandable panel: closed set of values, no arbitrary sizes.
            "bookmark.edit" => {
                if !self.bookmarks_writable {
                    self.set_bookmarks_status("Bookmarks are disabled; file was not changed");
                    return true;
                }
                let Ok(req) = serde_json::from_str::<BookmarkEditCommand>(value) else {
                    self.set_bookmarks_status("Invalid bookmark edit");
                    return true;
                };
                let mut next = self.bookmarks.clone();
                match next.try_update_details(&req.url, &req.title, req.folder.as_deref()) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.set_bookmarks_status("Bookmark not found");
                        return true;
                    }
                    Err(error) => {
                        self.set_bookmarks_status(&format!("Cannot edit bookmark: {error}"));
                        return true;
                    }
                }
                if let Err(error) = next.save(&self.bookmarks_path) {
                    self.set_bookmarks_status(&format!("Bookmark not saved: {error}"));
                    return true;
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
            "bookmark.add" => self.add_bookmark(value),
            "shortcut.add" => self.add_shortcut(value),
            "bookmark.remove" => self.remove_bookmark(value),
            "bookmark.open" => {
                let opens_new_tab = serde_json::from_str::<super::types::BookmarkTarget>(value)
                    .is_ok_and(|t| t.new_tab);
                self.open_bookmark(value);
                if !opens_new_tab {
                    self.close_bookmark_menu(false);
                    self.close_settings();
                }
            }
            "bookmark_menu.open" => {
                if let Ok(req) = serde_json::from_str::<BookmarkMenuOpenCommand>(value) {
                    self.pending_bookmark_menu_open = Some(req);
                }
            }
            "bookmark_menu.resize" => {
                if let Ok(req) = serde_json::from_str::<BookmarkMenuResizeCommand>(value) {
                    self.resize_bookmark_menu(req.height);
                }
            }
            "bookmark_menu.close" => {
                self.close_bookmark_menu(value == "refocus");
            }
            // Opt-in history. trusted chrome only; `permissions_ready` above.
            // `history.set_enabled` closed true/false. `history.open/remove`
            // opaque numeric id validated against native list. No raw URL.
            "history.set_enabled" => match value {
                "true" => self.set_history_enabled(true),
                "false" => self.set_history_enabled(false),
                _ => self.set_history_status("History toggle must be true or false"),
            },
            "history.open" => match value.trim().parse::<u64>() {
                Ok(id) => {
                    self.open_history(id);
                    self.close_settings();
                }
                Err(_) => self.set_history_status("Invalid history id"),
            },
            "history.remove" => match value.trim().parse::<u64>() {
                Ok(id) => self.remove_history(id),
                Err(_) => self.set_history_status("Invalid history id"),
            },
            "history.clear" => self.clear_history(),
            _ => return false,
        }
        true
    }

    fn apply_site_permission(
        &mut self,
        origin_raw: &str,
        kind: SitePermission,
        allowed: bool,
        reload: bool,
    ) {
        if !self.site_permissions_writable {
            self.set_status("Site permissions are disabled; file was not changed");
            return;
        }
        let Some(origin) = normalize_origin(origin_raw) else {
            self.set_status("Cannot change permissions for this page");
            return;
        };
        let mut next = match self.site_permissions.read() {
            Ok(g) => g.clone(),
            Err(_) => return,
        };
        if let Err(error) = next.set_allowed(&origin, kind, allowed) {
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
        #[cfg(windows)]
        {
            if let Some(chrome) = &self.chrome
                && let Err(error) =
                    permissions::set_profile_permission(chrome, &origin, kind, allowed)
            {
                eprintln!("Could not sync profile permission: {error}");
            }
            if let Some(page) = self.pages.get(&self.tabs.active_id()) {
                let _ = permissions::set_profile_permission(page, &origin, kind, allowed);
            }
        }
        self.site_permissions_error = None;
        self.push_site_permissions();
        let verb = if allowed { "Allowed" } else { "Blocked" };
        self.set_status(&format!("{verb} {} for {origin}", kind.label()));
        if reload {
            self.reload_active();
        }
    }

    fn handle_prefs_privacy_command(&mut self, action: &str, value: &str) -> bool {
        match action {
            "site_perm.set" => {
                let Ok(req) = serde_json::from_str::<SitePermissionCommand>(value) else {
                    return true;
                };
                let Some(kind) = SitePermission::parse_id(&req.permission) else {
                    return true;
                };
                let origin = self.tabs.active_url().to_string();
                self.apply_site_permission(&origin, kind, req.allowed, false);
            }
            "site_perm.respond" => {
                let Ok(req) = serde_json::from_str::<PermissionPromptResponse>(value) else {
                    return true;
                };
                let Some(kind) = SitePermission::parse_id(&req.permission) else {
                    return true;
                };
                self.apply_site_permission(&req.origin, kind, req.allowed, req.reload);
            }
            "shield.update_lists" => {
                self.spawn_shield_list_update(false, Duration::ZERO);
            }
            "prefs.set_search_engine" => {
                let Some(engine) = SearchEngine::parse_id(value) else {
                    self.set_status("Unknown search engine");
                    return true;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.search_engine = engine;
                    },
                    false,
                );
            }
            "prefs.set_shield" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.sounds = enabled;
                    },
                    false,
                );
            }
            "prefs.set_new_tab_links" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
            "downloads.allow_global" => {
                self.allow_downloads_flag.store(true, Ordering::Relaxed);
                self.update_preferences(
                    |prefs| {
                        prefs.allow_downloads = true;
                    },
                    false,
                );
                self.set_status("Downloads enabled globally");
                let retry_url = value.trim();
                if !retry_url.is_empty()
                    && !is_reserved_start_namespace(retry_url)
                    && is_page_url(retry_url)
                    && let Some(page) = self.pages.get(&self.tabs.active_id())
                {
                    let _ = page.load_url(retry_url);
                }
            }
            "prefs.set_downloads" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
                let Some(level) = TrackingPrevention::parse_id(value) else {
                    self.set_status("Invalid tracking prevention level");
                    return true;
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
                    return true;
                }
                self.set_status(&format!("Tracking prevention: {}", level.id()));
            }
            "prefs.set_https_first" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
                let Some(preset) = WallpaperPreset::parse_id(value) else {
                    return true;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.wallpaper_preset = preset;
                    },
                    true,
                );
            }
            "prefs.set_wallpaper_blur" => {
                let Ok(blur) = value.trim().parse::<u8>() else {
                    return true;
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
                let Ok(dim) = value.trim().parse::<u8>() else {
                    return true;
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
                crate::app::storage::spawn_file_picker(
                    self.proxy.clone(),
                    "Choose Start Page Wallpaper",
                    "Image files (*.png;*.jpg;*.jpeg;*.webp)|*.png;*.jpg;*.jpeg;*.webp",
                    BrowserEvent::WallpaperPicked,
                );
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
            "mods.pick_folder" => {
                crate::app::storage::spawn_folder_picker(
                    self.proxy.clone(),
                    "Select Pulse Mod folder (containing mod.json)",
                    BrowserEvent::ModFolderPicked,
                );
            }
            "mods.create_starter" => {
                match pulse_browser::mods::create_starter_mod(&self.mods_dir) {
                    Ok(m) => {
                        if let Ok(mut list) = self.mods.write() {
                            *list = pulse_browser::mods::load_mods_from_dir(&self.mods_dir);
                        }
                        self.push_mods_and_extensions();
                        self.set_status(&format!("Created starter mod: {}", m.name));
                    }
                    Err(err) => self.set_status(&format!("Could not create starter mod: {err}")),
                }
            }
            "mods.open_folder" => {
                let _ = std::fs::create_dir_all(&self.mods_dir);
                let _ = std::process::Command::new("explorer")
                    .arg(&self.mods_dir)
                    .spawn();
            }
            "mods.toggle" => {
                #[derive(serde::Deserialize)]
                struct ModToggle {
                    id: String,
                    enabled: bool,
                }
                if let Ok(req) = serde_json::from_str::<ModToggle>(value) {
                    if let Err(err) =
                        pulse_browser::mods::set_mod_enabled(&self.mods_dir, &req.id, req.enabled)
                    {
                        self.set_status(&err);
                        return true;
                    }
                    if let Ok(mut list) = self.mods.write() {
                        *list = pulse_browser::mods::load_mods_from_dir(&self.mods_dir);
                    }
                    self.push_mods_and_extensions();
                }
            }
            "mods.remove" => {
                if let Err(err) = pulse_browser::mods::remove_mod(&self.mods_dir, value) {
                    self.set_status(&err);
                    return true;
                }
                if let Ok(mut list) = self.mods.write() {
                    *list = pulse_browser::mods::load_mods_from_dir(&self.mods_dir);
                }
                self.push_mods_and_extensions();
                self.set_status("Pulse Mod removed");
            }
            "mods.apply_accent" => {
                if let Some(hex) = validate_hex_color(value.trim()) {
                    self.update_preferences(
                        |prefs| {
                            prefs.accent_override = Some(hex);
                        },
                        true,
                    );
                }
            }
            "ext.open_folder" => {
                let _ = std::fs::create_dir_all(&self.extensions_dir);
                let _ = std::process::Command::new("explorer")
                    .arg(&self.extensions_dir)
                    .spawn();
            }
            "ext.pick_folder" => {
                crate::app::storage::spawn_folder_picker(
                    self.proxy.clone(),
                    "Select unpacked Chrome MV3 extension folder (containing manifest.json)",
                    BrowserEvent::ExtensionFolderPicked,
                );
            }
            "ext.pick_archive" => {
                crate::app::storage::spawn_file_picker(
                    self.proxy.clone(),
                    "Install Chrome Extension (.crx or .zip)",
                    "Chrome Extensions (*.crx;*.zip)|*.crx;*.zip|All files (*.*)|*.*",
                    BrowserEvent::ExtensionArchivePicked,
                );
            }
            "ext.install_store" => {
                let Some(ext_id) = pulse_browser::extensions::extract_chrome_store_id(value) else {
                    self.set_status("Enter a valid Chrome Web Store URL or 32-char extension ID");
                    return true;
                };
                if self
                    .extension_installing
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .is_err()
                {
                    self.set_status("Extension install already in progress");
                    return true;
                }
                self.push_mods_and_extensions();
                self.set_status("Downloading extension from Chrome Web Store...");
                let ext_dir = self.extensions_dir.clone();
                let state_path = self.extensions_state_path.clone();
                let proxy = self.proxy.clone();
                let installing = std::sync::Arc::clone(&self.extension_installing);
                std::thread::spawn(move || {
                    let result = (|| {
                        #[cfg(windows)]
                        let bytes = {
                            let tmp = ext_dir.join(format!(".dl-{ext_id}.crx"));
                            pulse_browser::extensions::download_chrome_store_crx(&ext_id, &tmp)?
                        };
                        #[cfg(not(windows))]
                        let bytes: Vec<u8> =
                            return Err("Chrome Web Store download is Windows-only".to_string());
                        pulse_browser::extensions::install_crx_or_zip_bytes(
                            &ext_id,
                            &bytes,
                            &ext_dir,
                            &state_path,
                        )
                    })();
                    installing.store(false, Ordering::Relaxed);
                    let _ = proxy.send_event(BrowserEvent::ChromeStoreExtensionFetched { result });
                });
            }
            "ext.toggle" => {
                #[derive(serde::Deserialize)]
                struct ExtToggle {
                    id: String,
                    enabled: bool,
                }
                if let Ok(req) = serde_json::from_str::<ExtToggle>(value) {
                    if let Err(err) = pulse_browser::extensions::set_extension_state_enabled(
                        &self.extensions_state_path,
                        &req.id,
                        req.enabled,
                    ) {
                        self.set_status(&err);
                        return true;
                    }
                    if let Some(ext) = self.extensions.iter_mut().find(|e| e.id == req.id) {
                        ext.enabled = req.enabled;
                    }
                    #[cfg(windows)]
                    if let Some(chrome) = &self.chrome
                        && let Some(rt_id) = self.extension_runtime_ids.get(&req.id)
                    {
                        let _ =
                            extensions_webview::set_extension_enabled(chrome, rt_id, req.enabled);
                    }
                    self.push_mods_and_extensions();
                }
            }
            "ext.remove" => {
                #[cfg(windows)]
                if let Some(chrome) = &self.chrome
                    && let Some(rt_id) = self.extension_runtime_ids.remove(value)
                {
                    let _ = extensions_webview::remove_extension(chrome, &rt_id);
                }
                if let Err(err) = pulse_browser::extensions::remove_installed_extension(
                    value,
                    &self.extensions_dir,
                    &self.extensions_state_path,
                ) {
                    self.set_status(&err);
                    return true;
                }
                self.extensions.retain(|e| e.id != value);
                self.push_mods_and_extensions();
                self.set_status("Extension removed");
            }
            "prefs.set_widget_clock" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
                };
                self.update_preferences(|prefs| prefs.widget_clock = enabled, true);
            }
            "prefs.set_widget_stats" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
                };
                self.update_preferences(|prefs| prefs.widget_stats = enabled, true);
            }
            "prefs.set_widget_note" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
                };
                self.update_preferences(|prefs| prefs.widget_note = enabled, true);
            }
            "prefs.set_widget_note_text" => {
                let cleaned: String = value.trim().chars().take(280).collect();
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
            "prefs.set_bookmarks_bar" => {
                let Some(enabled) = parse_bool_flag(value) else {
                    return true;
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
            "prefs.set_preset" => {
                let Some(preset) = ThemePreset::parse_id(value) else {
                    self.set_status("Unknown theme preset");
                    return true;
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
                let raw = value.trim();
                let next_accent = if raw.is_empty() {
                    None
                } else {
                    let Some(hex) = validate_hex_color(raw) else {
                        self.set_status("Accent color must be #RRGGBB");
                        return true;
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
                let Some(density) = Density::parse_id(value) else {
                    self.set_status("Invalid density value");
                    return true;
                };
                self.update_preferences(
                    |prefs| {
                        prefs.density = density;
                    },
                    false,
                );
            }
            "prefs.set_layout" => {
                let Some(layout) = LayoutMode::parse_id(value) else {
                    self.set_status("Invalid layout value");
                    return true;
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
                    if let Err(error) = self.ensure_titlebar() {
                        eprintln!("Could not create sidebar titlebar: {error}");
                    }
                }
                self.relayout();
            }
            "prefs.set_glow" => {
                let enabled = match value {
                    "true" => true,
                    "false" => false,
                    _ => {
                        self.set_status("Glow toggle must be true or false");
                        return true;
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
                let Ok(secs) = value.trim().parse::<u64>() else {
                    self.set_status("Invalid sleep timeout");
                    return true;
                };
                if !ALLOWED_SLEEP_SECS.contains(&secs) {
                    self.set_status("Unsupported sleep timeout");
                    return true;
                }
                self.update_preferences(
                    |prefs| {
                        prefs.sleep_after_secs = secs;
                    },
                    false,
                );
            }
            _ => return false,
        }
        true
    }
}
