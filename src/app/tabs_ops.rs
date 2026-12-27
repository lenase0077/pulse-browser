use std::time::Instant;

use pulse_browser::preferences::SearchEngine;
use pulse_browser::session;
use pulse_browser::tabs::TabId;

#[cfg(windows)]
use crate::privacy_webview;

use super::App;
use super::security::{
    apply_navigation, clear_history_safety_disabled, clear_middle_button_latch,
    is_allowed_page_url, is_allowed_resolved_start, is_bare_start_host,
    is_reserved_start_namespace, is_start_page_url, push_closed_tab,
};
use super::types::{BrowserEvent, HOME, NavigationUpdate, WorkspaceId};

impl App {
    pub(super) fn spawn_new_window(&self, url: Option<&str>) -> bool {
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

    pub(super) fn sleep_tabs(&mut self, ids: &[TabId]) -> usize {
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

    pub(super) fn open_private_tab(&mut self) -> Result<(), String> {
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
        self.push_tab_ui(true);
        Ok(())
    }

    pub(super) fn open_tab_background(&mut self, url: &str) -> Result<(), String> {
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

    pub(super) fn open_tab(&mut self, url: &str) -> Result<(), String> {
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
            self.new_window_subscriptions.remove(&id);
            #[cfg(windows)]
            self.permission_subscriptions.remove(&id);
            #[cfg(windows)]
            self.mod_subscriptions.remove(&id);
            #[cfg(windows)]
            self.zoom_subscriptions.remove(&id);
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
        self.dismiss_transient_chrome_panels();
        self.sync_visibility();
        self.push_tab_ui(true);
        Ok(())
    }

    /// Creates the webview for `id` if it does not exist yet.
    ///
    /// Restored tabs start without a webview; the first activation builds it
    /// from the URL stored in the model, so startup does not pay for every
    /// restored tab. The URL is re-validated here because the model stores
    /// strings verbatim and persistence is owned by another layer.
    pub(super) fn ensure_page(&mut self, id: TabId) -> Result<(), String> {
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

    pub(super) fn select_tab(&mut self, id: TabId) -> Result<(), String> {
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
        self.dismiss_transient_chrome_panels();
        self.sync_visibility();
        self.push_tab_ui(true);
        Ok(())
    }

    pub(super) fn tab_workspace(&self, id: TabId) -> WorkspaceId {
        self.tab_workspaces
            .get(&id)
            .copied()
            .unwrap_or(WorkspaceId::General)
    }

    /// Switches to `next` workspace without reloading any page: background tabs
    /// in the previous workspace are frozen via WebView2 `TrySuspend` (0% CPU)
    /// and woken instantaneously via `Resume` when switching back.
    pub(super) fn select_workspace(&mut self, next: WorkspaceId) {
        if self.settings_open {
            self.settings_open = false;
        }
        self.dismiss_transient_chrome_panels();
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

    pub(super) fn move_tab_to_workspace(&mut self, id: TabId, target: WorkspaceId) {
        if !self.tabs.contains(id) {
            return;
        }
        let prev_ws = self.active_workspace;
        let stay_in_current = if id == self.tabs.active_id() && target != prev_ws {
            next_tab_in_workspace(&self.tabs, &self.tab_workspaces, id, prev_ws)
        } else {
            None
        };
        self.tab_workspaces.insert(id, target);
        if id == self.tabs.active_id() && target != prev_ws {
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
    pub(super) fn close_tab(&mut self, id: TabId) -> bool {
        let was_active = self.tabs.active_id() == id;
        let target_next = if was_active && self.tabs.len() > 1 {
            next_tab_after_close(&self.tabs, &self.tab_workspaces, id)
        } else {
            None
        };
        if let Some(next) = target_next
            && let Err(error) = self.ensure_page(next)
        {
            eprintln!("Could not activate next tab: {error}");
            self.set_status("Tab could not be closed");
            return false;
        }
        // Close the model entry first: any late navigation event for this id
        // is rejected from now on. Unregister both observers before dropping
        // the page webview; `NavigationSubscription::drop` removes both tokens.
        let closed_url = self.tabs.get(id).map(|tab| tab.url().to_string());
        let was_private = self.private_tabs.contains(&id);
        if !self.tabs.close(id) {
            return false;
        }
        self.tab_workspaces.remove(&id);
        self.workspace_last_tab.retain(|_, tid| *tid != id);
        if was_active {
            if let Some(next) = target_next {
                let _ = self.tabs.select(next);
                if self.suspended_tabs.remove(&next)
                    && let Some(page) = self.pages.get(&next)
                {
                    #[cfg(windows)]
                    let _ = privacy_webview::resume(page);
                }
                self.active_workspace = self.tab_workspace(next);
                self.workspace_last_tab.insert(self.active_workspace, next);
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
        self.new_window_subscriptions.remove(&id);
        #[cfg(windows)]
        self.permission_subscriptions.remove(&id);
        #[cfg(windows)]
        self.mod_subscriptions.remove(&id);
        #[cfg(windows)]
        self.zoom_subscriptions.remove(&id);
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
        self.push_tab_ui(was_active);
        true
    }

    pub(super) fn navigate(&self, input: &str) {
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
    pub(super) fn back_active(&self) {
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
    pub(super) fn forward_active(&self) {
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

    pub(super) fn reload_active(&self) {
        if let Some(page) = self.pages.get(&self.tabs.active_id())
            && let Err(error) = page.reload()
        {
            eprintln!("Reload failed: {error}");
        }
    }

    pub(super) fn handle_navigated(&mut self, tab: TabId, url: String) {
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
}

pub(super) fn next_tab_in_workspace(
    tabs: &pulse_browser::tabs::Tabs,
    tab_workspaces: &std::collections::HashMap<TabId, WorkspaceId>,
    leaving_id: TabId,
    workspace: WorkspaceId,
) -> Option<TabId> {
    let ws_tabs: Vec<TabId> = tabs
        .iter()
        .map(|t| t.id())
        .filter(|id| {
            tab_workspaces
                .get(id)
                .copied()
                .unwrap_or(WorkspaceId::General)
                == workspace
        })
        .collect();
    if ws_tabs.len() <= 1 {
        return None;
    }
    let pos = ws_tabs.iter().position(|id| *id == leaving_id)?;
    if pos + 1 < ws_tabs.len() {
        Some(ws_tabs[pos + 1])
    } else {
        Some(ws_tabs[pos - 1])
    }
}

pub(super) fn next_tab_after_close(
    tabs: &pulse_browser::tabs::Tabs,
    tab_workspaces: &std::collections::HashMap<TabId, WorkspaceId>,
    closed_id: TabId,
) -> Option<TabId> {
    let closed_ws = tab_workspaces
        .get(&closed_id)
        .copied()
        .unwrap_or(WorkspaceId::General);
    if let Some(same_ws) = next_tab_in_workspace(tabs, tab_workspaces, closed_id, closed_ws) {
        return Some(same_ws);
    }
    if tabs.len() <= 1 {
        return None;
    }
    let idx = tabs.iter().position(|t| t.id() == closed_id)?;
    if idx + 1 < tabs.len() {
        tabs.tab_at(idx + 1).map(|t| t.id())
    } else {
        tabs.tab_at(idx - 1).map(|t| t.id())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use pulse_browser::tabs::Tabs;

    use super::*;

    #[test]
    fn closing_middle_tab_in_workspace_selects_right_neighbor() {
        let mut tabs = Tabs::new("https://a.example/");
        let a = tabs.active_id();
        let b = tabs.add("https://b.example/");
        let c = tabs.add("https://c.example/");
        let ws = HashMap::from([
            (a, WorkspaceId::General),
            (b, WorkspaceId::General),
            (c, WorkspaceId::General),
        ]);
        assert_eq!(next_tab_after_close(&tabs, &ws, b), Some(c));
    }

    #[test]
    fn closing_last_tab_in_workspace_selects_left_neighbor_not_first() {
        let mut tabs = Tabs::new("https://a.example/");
        let a = tabs.active_id();
        let b = tabs.add("https://b.example/");
        let c = tabs.add("https://c.example/");
        let ws = HashMap::from([
            (a, WorkspaceId::General),
            (b, WorkspaceId::General),
            (c, WorkspaceId::General),
        ]);
        assert_eq!(next_tab_after_close(&tabs, &ws, c), Some(b));
    }

    #[test]
    fn closing_tab_with_interleaved_workspaces_picks_nearest_in_same_workspace() {
        let mut tabs = Tabs::new("https://a.example/");
        let a = tabs.active_id();
        let b = tabs.add("https://b.example/");
        let c = tabs.add("https://c.example/");
        let d = tabs.add("https://d.example/");
        let e = tabs.add("https://e.example/");
        let ws = HashMap::from([
            (a, WorkspaceId::Work),
            (b, WorkspaceId::Gaming),
            (c, WorkspaceId::Work),
            (d, WorkspaceId::Gaming),
            (e, WorkspaceId::Work),
        ]);
        assert_eq!(next_tab_after_close(&tabs, &ws, e), Some(c));
        assert_eq!(next_tab_after_close(&tabs, &ws, c), Some(e));
    }

    #[test]
    fn closing_only_tab_in_workspace_falls_back_to_global_nearest_neighbor() {
        let mut tabs = Tabs::new("https://a.example/");
        let a = tabs.active_id();
        let b = tabs.add("https://b.example/");
        let c = tabs.add("https://c.example/");
        let ws = HashMap::from([
            (a, WorkspaceId::General),
            (b, WorkspaceId::General),
            (c, WorkspaceId::Gaming),
        ]);
        assert_eq!(next_tab_after_close(&tabs, &ws, c), Some(b));
    }
}
