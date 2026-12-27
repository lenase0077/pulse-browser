use std::sync::atomic::Ordering;
use std::thread;
use std::time::{Duration, Instant};

use pulse_browser::import;
use pulse_browser::preferences::{LayoutMode, TrackingPrevention, WallpaperPreset};
use pulse_browser::shield::ShieldEngine;
use pulse_browser::tab_sleep;
use pulse_browser::tabs::TabId;
use url::Url;
#[cfg(windows)]
use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
use winit::{
    application::ApplicationHandler,
    dpi::LogicalSize,
    event::WindowEvent,
    event_loop::ActiveEventLoop,
    window::{Window, WindowId},
};

#[cfg(windows)]
use crate::accelerators;
#[cfg(debug_assertions)]
use crate::dev_ui;
#[cfg(windows)]
use crate::extensions_webview;
#[cfg(windows)]
use crate::fullscreen_webview;
#[cfg(windows)]
use crate::permissions;
#[cfg(windows)]
use crate::privacy_webview;
#[cfg(windows)]
use crate::shield_webview;
use crate::start_page;

use super::App;
use super::icon::build_pulse_window_icon;
use super::layout::{MIN_INNER_HEIGHT, MIN_WIDTH};
use super::security::{
    clear_middle_button_latch, is_temp_test_data_dir, mark_history_safety_disabled,
    permission_check_failed, sanitize_tab_title,
};
use super::storage::{MAX_HOST_FAVICONS, save_host_favicons};
#[cfg(debug_assertions)]
use super::types::PanelMode;
use super::types::{
    BrowserEvent, DownloadRecord, HOME, PERMISSION_CHECK_TIMEOUT, SLEEP_SWEEP_INTERVAL,
    START_PAGE_URL, WorkspaceId,
};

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
            let chrome = self.create_chrome(&window)?;
            self.window = Some(window);
            self.chrome = Some(chrome);
            if self.current_layout() == LayoutMode::Sidebar
                && let Err(error) = self.ensure_titlebar()
            {
                eprintln!("Could not create sidebar titlebar: {error}");
            }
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
            let saved_grants = self
                .site_permissions
                .read()
                .map(|sp| {
                    let mut list = Vec::new();
                    for (origin, kinds) in &sp.grants {
                        for &kind in kinds {
                            list.push((origin.clone(), kind));
                        }
                    }
                    list
                })
                .unwrap_or_default();
            if let Err(error) = permissions::start(
                self.chrome.as_ref().expect("chrome ready"),
                saved_grants,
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
                if let Some(req) = self.pending_bookmark_menu_open.take() {
                    self.open_bookmark_menu(event_loop, req);
                }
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
                self.spawn_bookmark_favicon_sync();
                if self.shield_enabled_flag.load(Ordering::Relaxed)
                    && !is_temp_test_data_dir(&self.data_directory)
                    && ShieldEngine::needs_auto_update(&self.data_directory)
                {
                    self.spawn_shield_list_update(true, Duration::from_secs(2));
                }
                #[cfg(windows)]
                if let Some(chrome) = &self.chrome {
                    for ext in &self.extensions {
                        if !ext.enabled {
                            continue;
                        }
                        let folder = std::path::PathBuf::from(&ext.folder);
                        let ext_id = ext.id.clone();
                        let proxy = self.proxy.clone();
                        let _ = extensions_webview::add_extension(chrome, &folder, move |result| {
                            let _ = proxy.send_event(BrowserEvent::ExtensionRuntimeLoaded {
                                id: ext_id,
                                result,
                            });
                        });
                    }
                }
            }
            BrowserEvent::PermissionsTimedOut => {
                if permission_check_failed(self.permissions_ready, self.error.is_some()) {
                    self.error = Some("Permission check timed out".to_string());
                    event_loop.exit();
                }
            }
            BrowserEvent::BookmarkMenuReady => {
                self.bookmark_menu_ready = true;
                self.push_preferences();
                self.push_bookmarks();
                if let Some(script) = self.pending_bookmark_menu_script.take() {
                    if let Some(wv) = &self.bookmark_menu_webview {
                        let _ = wv.evaluate_script(&script);
                    }
                    self.position_bookmark_menu();
                    if self.bookmark_menu_open {
                        self.show_bookmark_menu_window();
                    }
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
                    if let Some(titlebar) = &self.titlebar
                        && let Err(error) = titlebar.reload()
                    {
                        eprintln!("Dev UI titlebar reload failed: {error}");
                    }
                    if let Some(bm_popup) = &self.bookmark_menu_webview
                        && let Err(error) = bm_popup.reload()
                    {
                        eprintln!("Dev UI bookmark menu reload failed: {error}");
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
            BrowserEvent::DownloadBlocked { tab, filename, url } => {
                if tab == self.tabs.active_id()
                    && let Some(chrome) = &self.chrome
                {
                    let payload = serde_json::json!({
                        "filename": filename,
                        "url": url,
                    });
                    if let Ok(json) = serde_json::to_string(&payload) {
                        let _ =
                            chrome.evaluate_script(&format!("window.showDownloadPrompt?.({json})"));
                    }
                }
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
            BrowserEvent::Accelerator(action) => self.handle_accelerator(action),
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
            #[cfg(windows)]
            BrowserEvent::ZoomChanged { tab, zoom } => {
                if !self.tabs.contains(tab) {
                    return;
                }
                let rounded = (zoom.clamp(super::types::MIN_ZOOM, super::types::MAX_ZOOM) * 100.0)
                    .round()
                    / 100.0;
                if (rounded - 1.0).abs() <= 0.005 {
                    self.tab_zooms.remove(&tab);
                } else {
                    self.tab_zooms.insert(tab, rounded);
                }
                if tab == self.tabs.active_id() {
                    self.push_zoom();
                }
            }
            BrowserEvent::PermissionDenied { tab, origin, kind } => {
                if tab == self.tabs.active_id()
                    && let Some(chrome) = &self.chrome
                {
                    let payload = serde_json::json!({
                        "origin": origin,
                        "permission": kind.id(),
                        "label": kind.label(),
                    });
                    if let Ok(json) = serde_json::to_string(&payload) {
                        let _ = chrome
                            .evaluate_script(&format!("window.showPermissionPrompt?.({json})"));
                    }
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
                let mut saved_host_for_bookmarks: Option<String> = None;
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
                                        map.insert(key.clone(), uri.clone());
                                        true
                                    } else {
                                        false
                                    };
                                    changed.then(|| map.clone())
                                });
                            if let Some(snapshot) = snapshot_to_save {
                                let path = self.favicons_path.clone();
                                thread::spawn(move || save_host_favicons(&path, &snapshot));
                                saved_host_for_bookmarks = Some(key);
                            }
                        }
                        self.tab_favicons.insert(tab, uri);
                    }
                    None => {
                        self.tab_favicons.remove(&tab);
                    }
                }
                self.push_tabs();
                if let Some(updated_host) = saved_host_for_bookmarks {
                    let has_matching_bookmark = self.bookmarks.iter().any(|bm| {
                        Url::parse(&bm.url)
                            .ok()
                            .and_then(|u| u.host_str().map(|h| h.to_ascii_lowercase()))
                            .is_some_and(|h| h == updated_host)
                    });
                    if has_matching_bookmark {
                        self.push_bookmarks();
                    }
                }
            }
            #[cfg(windows)]
            BrowserEvent::HostFaviconsBatch(batch) => {
                let snapshot_to_save = self.host_favicons.write().ok().and_then(|mut map| {
                    let mut changed = false;
                    for (host, uri) in batch {
                        if map.len() >= MAX_HOST_FAVICONS {
                            break;
                        }
                        let key = host.trim().to_ascii_lowercase();
                        if !key.is_empty()
                            && !map.contains_key(&key)
                            && start_page::is_safe_png_data_uri(&uri)
                        {
                            map.insert(key, uri);
                            changed = true;
                        }
                    }
                    changed.then(|| map.clone())
                });
                if let Some(snapshot) = snapshot_to_save {
                    let path = self.favicons_path.clone();
                    thread::spawn(move || save_host_favicons(&path, &snapshot));
                    self.push_bookmarks();
                    self.reload_start_pages();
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
            BrowserEvent::OpenAddShortcut => {
                if let Some(chrome) = &self.chrome {
                    let _ = chrome.focus();
                    let _ = chrome.evaluate_script("window.openShortcutAdd?.()");
                }
            }
            BrowserEvent::ShortcutRemoveRequested(idx) => self.remove_shortcut_at(idx),
            BrowserEvent::ModFolderPicked(maybe_dir) => {
                let Some(dir) = maybe_dir else { return };
                match pulse_browser::mods::install_mod_from_folder(&dir, &self.mods_dir) {
                    Ok(installed) => {
                        if let Ok(mut list) = self.mods.write() {
                            *list = pulse_browser::mods::load_mods_from_dir(&self.mods_dir);
                        }
                        self.push_mods_and_extensions();
                        self.set_status(&format!("Installed Pulse Mod: {}", installed.name));
                    }
                    Err(err) => {
                        self.set_status(&format!("Mod install failed: {err}"));
                    }
                }
            }
            BrowserEvent::ExtensionFolderPicked(maybe_dir) => {
                let Some(dir) = maybe_dir else { return };
                match pulse_browser::extensions::install_unpacked_extension(
                    &dir,
                    &self.extensions_dir,
                    &self.extensions_state_path,
                ) {
                    Ok(ext) => {
                        self.register_installed_extension(ext);
                    }
                    Err(err) => {
                        self.set_status(&format!("Extension install failed: {err}"));
                    }
                }
            }
            BrowserEvent::ExtensionArchivePicked(maybe_file) => {
                let Some(file) = maybe_file else { return };
                let hint = file
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("extension")
                    .to_string();
                let Ok(bytes) = std::fs::read(&file) else {
                    self.set_status("Could not read extension archive");
                    return;
                };
                match pulse_browser::extensions::install_crx_or_zip_bytes(
                    &hint,
                    &bytes,
                    &self.extensions_dir,
                    &self.extensions_state_path,
                ) {
                    Ok(ext) => {
                        self.register_installed_extension(ext);
                    }
                    Err(err) => {
                        self.set_status(&format!("Extension install failed: {err}"));
                    }
                }
            }
            BrowserEvent::ChromeStoreExtensionFetched { result } => {
                self.extension_installing.store(false, Ordering::Relaxed);
                match result {
                    Ok(ext) => {
                        self.register_installed_extension(ext);
                    }
                    Err(err) => {
                        self.push_mods_and_extensions();
                        self.set_status(&err);
                    }
                }
            }
            #[cfg(windows)]
            BrowserEvent::ExtensionRuntimeLoaded { id, result } => match result {
                Ok(runtime_id) => {
                    if !runtime_id.is_empty() {
                        self.extension_runtime_ids.insert(id, runtime_id);
                    }
                    self.push_mods_and_extensions();
                }
                Err(err) => {
                    eprintln!("Extension {id} runtime load failed: {err}");
                    self.set_status(&format!("Extension could not load: {err}"));
                }
            },
        }
    }

    fn window_event(
        &mut self,
        event_loop: &ActiveEventLoop,
        window_id: WindowId,
        event: WindowEvent,
    ) {
        if self
            .bookmark_menu_window
            .as_ref()
            .is_some_and(|w| w.id() == window_id)
        {
            match event {
                WindowEvent::Focused(false) => {
                    let past_grace = self
                        .bookmark_menu_opened_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(250));
                    if past_grace && !self.bookmark_menu_is_foreground() {
                        self.close_bookmark_menu(false);
                    }
                }
                WindowEvent::CloseRequested => {
                    self.close_bookmark_menu(true);
                }
                _ => {}
            }
            return;
        }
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
                if self.bookmark_menu_open
                    && self
                        .bookmark_menu_opened_at
                        .is_some_and(|t| t.elapsed() >= Duration::from_millis(250))
                {
                    self.close_bookmark_menu(false);
                }
            }
            WindowEvent::Moved(_) => {
                self.close_bookmark_menu(false);
            }
            WindowEvent::Resized(_) => {
                self.close_bookmark_menu(false);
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

impl App {
    #[cfg(windows)]
    fn handle_accelerator(&mut self, action: accelerators::AcceleratorAction) {
        use accelerators::AcceleratorAction as A;
        match action {
            A::NewTab => self.handle_command(r#"{"action":"add","value":""}"#),
            A::NewWindow => {
                let _ = self.spawn_new_window(None);
            }
            A::ReopenClosed => self.handle_command(r#"{"action":"reopen_closed","value":""}"#),
            A::NewPrivateTab => self.handle_command(r#"{"action":"add_private","value":""}"#),
            A::CloseActive => {
                let id = self.tabs.active_id().get();
                self.handle_command(&format!("{{\"action\":\"close\",\"value\":\"{id}\"}}"));
                self.focus_active_page();
            }
            A::FocusAddress => self.focus_address(),
            A::Reload => self.reload_active(),
            A::Back => self.back_active(),
            A::Forward => self.forward_active(),
            A::Home => self.navigate(HOME),
            A::CycleTab(delta) => {
                let mut ws_tabs: Vec<TabId> = self
                    .tabs
                    .iter()
                    .map(|t| t.id())
                    .filter(|id| self.tab_workspace(*id) == self.active_workspace)
                    .collect();
                if ws_tabs.is_empty() {
                    ws_tabs = self.tabs.iter().map(|t| t.id()).collect();
                }
                let len = ws_tabs.len() as isize;
                if len >= 2 {
                    let active = self.tabs.active_id();
                    let idx = ws_tabs.iter().position(|id| *id == active).unwrap_or(0) as isize;
                    let next_idx = (idx + delta).rem_euclid(len) as usize;
                    let id = ws_tabs[next_idx];
                    if self.select_tab(id).is_ok() {
                        self.save_session();
                        self.focus_active_page();
                    }
                }
            }
            A::SelectTabIndex(idx) => {
                let mut ws_tabs: Vec<TabId> = self
                    .tabs
                    .iter()
                    .map(|t| t.id())
                    .filter(|id| self.tab_workspace(*id) == self.active_workspace)
                    .collect();
                if ws_tabs.is_empty() {
                    ws_tabs = self.tabs.iter().map(|t| t.id()).collect();
                }
                let target_idx = if idx == 8 {
                    ws_tabs.len().saturating_sub(1)
                } else {
                    idx
                };
                if let Some(&id) = ws_tabs.get(target_idx)
                    && self.select_tab(id).is_ok()
                {
                    self.save_session();
                    self.focus_active_page();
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
                    let _ = chrome
                        .evaluate_script(&format!("window.togglePanelFromNative?.(\"{panel}\")"));
                }
            }
        }
    }
}
