use std::sync::atomic::Ordering;

use pulse_browser::bookmarks::{Bookmark, validate_bookmark_url};
use pulse_browser::preferences::Preferences;

#[cfg(windows)]
use crate::navigation;

use super::App;
use super::security::{
    bookmark_title, history_completion_allowed, is_recordable_page_url, normalize_shortcut_url,
    parse_bookmark_open, parse_bookmark_target,
};
use super::storage::now_unix_seconds;
use super::types::{BookmarkAddCommand, ShortcutAddCommand};

impl App {
    pub(super) fn add_shortcut(&mut self, value: &str) {
        if !self.shortcuts_writable {
            self.set_status("Shortcuts are disabled; file was not changed");
            return;
        }
        if self.shortcuts.len() >= 12 {
            self.set_status("Speed Dial supports up to 12 shortcuts");
            return;
        }
        let Ok(req) = serde_json::from_str::<ShortcutAddCommand>(value) else {
            self.set_status("Invalid shortcut request");
            return;
        };
        let Some(normalized) = normalize_shortcut_url(&req.url) else {
            self.set_status("Enter a valid site address (e.g. youtube.com)");
            return;
        };
        let title = bookmark_title(&normalized, &req.title);
        let mut next = self.shortcuts.clone();
        match next.try_add(&normalized, &title) {
            Ok(true) => {}
            Ok(false) => {
                self.set_status("Shortcut already on Speed Dial");
                return;
            }
            Err(error) => {
                self.set_status(&format!("Cannot add shortcut: {error}"));
                return;
            }
        }
        if let Err(error) = next.save(&self.shortcuts_path) {
            self.set_status(&format!("Shortcut not saved: {error}"));
            return;
        }
        self.shortcuts = next;
        if let Ok(mut dial) = self.speed_dial_shortcuts.write() {
            *dial = self.shortcuts.bookmarks.clone();
        }
        self.reload_start_pages();
        self.spawn_bookmark_favicon_sync();
        self.set_status("Shortcut added to Speed Dial");
    }

    pub(super) fn remove_shortcut_at(&mut self, index: usize) {
        if !self.shortcuts_writable {
            self.set_status("Shortcuts are disabled; file was not changed");
            return;
        }
        if index >= self.shortcuts.len() {
            return;
        }
        let mut next = self.shortcuts.clone();
        next.bookmarks.remove(index);
        if let Err(error) = next.save(&self.shortcuts_path) {
            self.set_status(&format!("Shortcut not removed: {error}"));
            return;
        }
        self.shortcuts = next;
        if let Ok(mut dial) = self.speed_dial_shortcuts.write() {
            *dial = self.shortcuts.bookmarks.clone();
        }
        self.reload_start_pages();
        self.set_status("Shortcut removed from Speed Dial");
    }

    pub(super) fn add_bookmark(&mut self, value: &str) {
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
        self.push_bookmarks();
        self.set_bookmarks_status("Bookmark added");
    }

    /// Removes a bookmark by normalized URL; membership validated. Clones,
    /// saves clone, commits only after success. `value` URL/JSON is guarded.
    pub(super) fn remove_bookmark(&mut self, value: &str) {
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
        self.push_bookmarks();
        self.set_bookmarks_status("Bookmark removed");
    }

    /// Opens a bookmarked URL in the current tab or a new tab. Membership +
    /// safe scheme validated; staleness/unknown URLs are no-ops with visible error.
    pub(super) fn open_bookmark(&mut self, value: &str) {
        let Some((url, new_tab)) = parse_bookmark_open(value) else {
            self.set_bookmarks_status("Cannot open an invalid bookmark");
            return;
        };
        if !self.bookmarks.contains_url(&url) {
            self.set_bookmarks_status("Bookmark not found");
            return;
        }
        if new_tab {
            if let Err(error) = self.open_tab(&url) {
                self.set_bookmarks_status(&format!("Could not open bookmark tab: {error}"));
                return;
            }
        } else {
            self.navigate(&url); // is_page_url + resolve_address re-checked
        }
        self.push_bookmarks();
    }

    pub(super) fn update_preferences<F>(&mut self, mutate: F, reload_home: bool)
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

    pub(super) fn commit_imported_bookmarks(&mut self, imported: Vec<Bookmark>, label: &str) {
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
        self.push_bookmarks();
        self.spawn_bookmark_favicon_sync();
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

    /// Resolves missing bookmark favicons on a background thread (local
    /// Chromium `Favicons` DBs first, then bounded WinHTTP fallback).
    pub(super) fn spawn_bookmark_favicon_sync(&self) {
        #[cfg(windows)]
        {
            if super::security::is_temp_test_data_dir(&self.data_directory) {
                return;
            }
            let existing = match self.host_favicons.read() {
                Ok(g) => g,
                Err(_) => return,
            };
            if existing.len() >= super::storage::MAX_HOST_FAVICONS {
                return;
            }
            let mut seen = std::collections::HashSet::new();
            let mut missing = Vec::new();
            for bm in self
                .shortcuts
                .as_slice()
                .iter()
                .chain(self.bookmarks.as_slice().iter())
            {
                if let Ok(parsed) = url::Url::parse(&bm.url)
                    && let Some(host) = parsed.host_str()
                {
                    let key = host.to_ascii_lowercase();
                    if !existing.contains_key(&key) && seen.insert(key.clone()) {
                        missing.push(key);
                    }
                }
            }
            drop(existing);
            if missing.is_empty() {
                return;
            }
            let proxy = self.proxy.clone();
            std::thread::spawn(move || {
                let found = crate::favicon_import::resolve_missing_bookmark_favicons(missing);
                if !found.is_empty() {
                    let _ = proxy.send_event(super::types::BrowserEvent::HostFaviconsBatch(found));
                }
            });
        }
    }

    pub(super) fn set_history_enabled(&mut self, enabled: bool) {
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
    pub(super) fn history_event_is_current(&self, event: &navigation::NavigationCompleted) -> bool {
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
    pub(super) fn record_history(&mut self, event: navigation::NavigationCompleted) {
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

    pub(super) fn remove_history(&mut self, id: u64) {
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

    pub(super) fn clear_history(&mut self) {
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

    pub(super) fn open_history(&mut self, id: u64) {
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

    pub(super) fn register_installed_extension(
        &mut self,
        ext: pulse_browser::extensions::InstalledExtension,
    ) {
        let compat = ext.compatibility.level;
        let warnings = ext.compatibility.warnings.clone();
        let name = ext.name.clone();
        let ext_id = ext.id.clone();
        let folder = std::path::PathBuf::from(&ext.folder);
        self.extensions.retain(|e| e.id != ext_id);
        self.extensions.push(ext);
        self.extensions
            .sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        #[cfg(windows)]
        if let Some(chrome) = &self.chrome {
            let id_for_cb = ext_id.clone();
            let proxy = self.proxy.clone();
            let _ = crate::extensions_webview::add_extension(chrome, &folder, move |result| {
                let _ = proxy.send_event(super::types::BrowserEvent::ExtensionRuntimeLoaded {
                    id: id_for_cb,
                    result,
                });
            });
        }
        self.push_mods_and_extensions();
        if compat == pulse_browser::extensions::CompatibilityLevel::Unsupported {
            let detail = warnings.first().map(String::as_str).unwrap_or("");
            self.set_status(&format!(
                "Installed {name} — WARNING: may not work ({detail})"
            ));
        } else if compat == pulse_browser::extensions::CompatibilityLevel::Partial {
            self.set_status(&format!("Installed {name} (partial WebView2 support)"));
        } else {
            self.set_status(&format!("Installed extension: {name}"));
        }
    }
}
