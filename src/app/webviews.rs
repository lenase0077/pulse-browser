use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use pulse_browser::preferences::LayoutMode;
use pulse_browser::tabs::TabId;
use url::Url;
use winit::event_loop::ActiveEventLoop;
#[cfg(windows)]
use winit::platform::windows::{CornerPreference, WindowAttributesExtWindows};
#[cfg(windows)]
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Fullscreen, Window};
#[cfg(windows)]
use wry::WebViewBuilderExtWindows;
use wry::{
    NewWindowResponse, PageLoadEvent, PermissionResponse, Rect, WebView, WebViewBuilder,
    dpi::{LogicalPosition, LogicalSize, PhysicalPosition},
    http::{
        Response,
        header::{CONTENT_TYPE, HeaderName},
    },
};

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
use crate::privacy_webview;
#[cfg(windows)]
use crate::shield_webview;
use crate::start_page;
#[cfg(windows)]
use crate::zoom_webview;

use super::App;
use super::layout::{
    BOOKMARKS_BAR_HEIGHT, TOOLBAR_HEIGHT, chrome_bounds, drawer_bounds, effective_drawer_width,
    page_bounds, titlebar_bounds,
};
use super::security::{
    classify_new_window_request, is_allowed_download_url, is_allowed_page_url, is_chrome_origin,
    is_chrome_url, is_trusted_auth_popup_url, poll_new_window_gesture, resolve_downloads_dir,
    sanitize_download_filename, unique_download_path,
};
use super::types::{
    BookmarkMenuOpenCommand, BrowserEvent, CHROME_BOOKMARK_MENU_URL, CHROME_DRAWER_URL,
    CHROME_SETTINGS_URL, CHROME_TITLEBAR_URL, CHROME_URL, DrawerPanel, MAX_IPC_BYTES, PanelMode,
    START_PAGE_URL,
};

const PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes = input.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::with_capacity((bytes.len() / 4) * 3);
    for chunk in bytes.chunks_exact(4) {
        let a = val(chunk[0])?;
        let b = val(chunk[1])?;
        out.push((a << 2) | (b >> 4));
        if chunk[2] != b'=' {
            let c = val(chunk[2])?;
            out.push((b << 4) | (c >> 2));
            if chunk[3] != b'=' {
                let d = val(chunk[3])?;
                out.push((c << 6) | d);
            }
        } else if chunk[3] != b'=' {
            return None;
        }
    }
    Some(out)
}

fn build_pulse_protocol_response(
    uri: &str,
    html_body: Vec<u8>,
    host_favicons: &RwLock<HashMap<String, String>>,
) -> Response<Cow<'static, [u8]>> {
    if let Ok(parsed) = Url::parse(uri)
        && parsed.path() == "/favicon"
    {
        let host = parsed
            .query_pairs()
            .find(|(k, _)| k == "host")
            .map(|(_, v)| v.trim().to_ascii_lowercase())
            .filter(|h| {
                !h.is_empty()
                    && h.is_ascii()
                    && !h.chars().any(|c| {
                        c.is_whitespace() || matches!(c, '/' | '\\' | '@' | '?' | '#' | ':')
                    })
            });
        if let Some(host) = host
            && let Ok(map) = host_favicons.read()
            && let Some(data_uri) = start_page::lookup_host_favicon(&map, &host)
            && let Some(b64) = data_uri.strip_prefix("data:image/png;base64,")
            && let Some(png) = decode_base64(b64)
            && png.len() >= PNG_MAGIC.len()
            && png[..PNG_MAGIC.len()] == PNG_MAGIC
        {
            return Response::builder()
                .header(CONTENT_TYPE, "image/png")
                .header(HeaderName::from_static("cache-control"), "max-age=300")
                .body(Cow::Owned(png))
                .expect("static favicon response is valid");
        }
        return Response::builder()
            .status(404)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(HeaderName::from_static("cache-control"), "no-store")
            .body(Cow::Borrowed(&[][..]))
            .expect("static 404 response is valid");
    }
    Response::builder()
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .header(HeaderName::from_static("cache-control"), "no-store")
        .body(Cow::Owned(html_body))
        .expect("static response is valid")
}

fn load_chrome_html(#[cfg(debug_assertions)] dev_ui: &Option<dev_ui::DevUiPaths>) -> Vec<u8> {
    #[cfg(debug_assertions)]
    if let Some(paths) = dev_ui {
        return dev_ui::read_asset_bytes(&paths.chrome, include_bytes!("../chrome.html"));
    }
    include_bytes!("../chrome.html").to_vec()
}

impl App {
    pub(super) fn create_chrome(
        &mut self,
        window: &Window,
    ) -> Result<WebView, Box<dyn std::error::Error>> {
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let proxy = self.proxy.clone();
        let chrome_favicons = Arc::clone(&self.host_favicons);
        #[cfg(debug_assertions)]
        let dev_ui = self.dev_ui.clone();
        let layout = self.current_layout();
        let show_bookmarks_bar = self.current_show_bookmarks_bar();
        let chrome_builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, request| {
                let body = load_chrome_html(
                    #[cfg(debug_assertions)]
                    &dev_ui,
                );
                build_pulse_protocol_response(&request.uri().to_string(), body, &chrome_favicons)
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
        let chrome_builder = chrome_builder
            .with_browser_accelerator_keys(false)
            .with_browser_extensions_enabled(true);
        Ok(chrome_builder.build_as_child(window)?)
    }

    /// Builds a page webview bound to `id`. It has no IPC handler: remote
    /// pages can never reach native commands. Navigation is restricted to
    /// `http`/`https` before the request is allowed.
    pub(super) fn create_page(
        &mut self,
        id: TabId,
        url: &str,
        visible: bool,
    ) -> Result<WebView, String> {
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
        #[cfg(windows)]
        let zoom_proxy = proxy.clone();
        #[cfg(windows)]
        let anchor_state = Arc::new(new_window_webview::AnchorLinkState::new());
        #[cfg(windows)]
        let anchor_state_for_nav = Arc::clone(&anchor_state);
        #[cfg(windows)]
        let anchor_state_for_popup = Arc::clone(&anchor_state);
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
            .with_hotkeys_zoom(true)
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
            // Downloads stay fail-closed (false) until user enables them globally.
            .with_download_started_handler(move |url, suggested_path| {
                if !is_allowed_download_url(&url) {
                    return false;
                }
                let filename = sanitize_download_filename(suggested_path);
                if !allow_downloads.load(Ordering::Relaxed) {
                    let _ = dl_start_proxy.send_event(BrowserEvent::DownloadBlocked {
                        tab: id,
                        filename,
                        url,
                    });
                    return false;
                }
                let dir = resolve_downloads_dir(&downloads_fallback);
                let _ = std::fs::create_dir_all(&dir);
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
            // Popups never open unmanaged windows. Explicit user gestures
            // (middle-click, Ctrl+Click) and opt-in non-ad new-tab links open
            // safe URLs in Pulse tabs; scripted/ad popups stay blocked.
            .with_new_window_req_handler(move |url, _features| {
                #[cfg(windows)]
                let (ctrl, shift, mbtn, lbtn) = poll_new_window_gesture();
                #[cfg(not(windows))]
                let (ctrl, shift, mbtn, lbtn) = (false, false, false, false);
                let is_explicit_gesture = ctrl || (mbtn && !lbtn);
                let source_url = tab_url_for_popup
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                let blocked_as_ad_popup = !is_explicit_gesture
                    && shield_enabled_for_popup.load(Ordering::Relaxed)
                    && shield_engine_for_popup
                        .read()
                        .is_ok_and(|e| e.check_network(&url, &source_url, "popup"));
                #[cfg(windows)]
                let is_verified_anchor =
                    anchor_state_for_popup.take_verified_url().as_deref() == Some(url.as_str());
                #[cfg(not(windows))]
                let is_verified_anchor = false;
                // Trusted HTTPS OAuth / SSO sign-in popups keep `window.opener`
                // so Google, Microsoft, GitHub, Discord, etc. login flows work.
                if !blocked_as_ad_popup && is_trusted_auth_popup_url(&url) {
                    return NewWindowResponse::Allow;
                }
                if is_verified_anchor && is_allowed_page_url(&url) {
                    if blocked_as_ad_popup {
                        #[cfg(windows)]
                        let _ =
                            shield_popup_proxy.send_event(BrowserEvent::ShieldBlocked { tab: id });
                        let _ = new_win_proxy.send_event(BrowserEvent::PopupBlocked);
                    } else {
                        let _ = new_win_proxy.send_event(BrowserEvent::NewTabRequested {
                            url,
                            background: false,
                        });
                    }
                    return NewWindowResponse::Deny;
                }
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
                if url == start_page::ADD_SHORTCUT_ACTION_URI {
                    let from_start_page = tab_url_for_nav
                        .read()
                        .is_ok_and(|current| current.as_str() == START_PAGE_URL);
                    if from_start_page {
                        let _ = proxy.send_event(BrowserEvent::OpenAddShortcut);
                    }
                    return false;
                }
                if let Some(idx) = start_page::parse_remove_shortcut_index(&url) {
                    let from_start_page = tab_url_for_nav
                        .read()
                        .is_ok_and(|current| current.as_str() == START_PAGE_URL);
                    if from_start_page {
                        let _ = proxy.send_event(BrowserEvent::ShortcutRemoveRequested(idx));
                    }
                    return false;
                }
                // `about:blank` is only for the initial blank document. The
                // exact start page is an explicit exception to the reserved
                // `pulse-home` namespace; all lookalikes are rejected.
                let page_url = is_allowed_page_url(&url);
                if !page_url && url != "about:blank" {
                    return false;
                }
                if page_url {
                    #[cfg(windows)]
                    anchor_state_for_nav.reset_document();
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
        let builder = builder
            .with_https_scheme(true)
            .with_browser_extensions_enabled(true)
            .with_initialization_script(anchor_state.build_script());
        let prefs = Arc::clone(&self.preferences);
        let speed_dial = Arc::clone(&self.speed_dial_shortcuts);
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
                        dev_ui::read_asset_bytes(&paths.start, include_bytes!("../start.html"));
                    return start_page::build_start_page_response_with_widgets(
                        &bytes, &theme_css, &dial_html, &widgets, method, &uri_str, body,
                    );
                }
                start_page::build_start_page_response_with_widgets(
                    include_bytes!("../start.html"),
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

        #[cfg(windows)]
        let zoom_sub = match zoom_webview::attach(&page, move |zoom| {
            let _ = zoom_proxy.send_event(BrowserEvent::ZoomChanged { tab: id, zoom });
        }) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach zoom observer: {error}");
                None
            }
        };

        #[cfg(windows)]
        let perm_sub = match permissions::attach_page_permissions(
            &page,
            site_perms_for_handler,
            tab_url_for_perm,
            move |origin, kind| {
                let _ = perm_proxy.send_event(BrowserEvent::PermissionDenied {
                    tab: id,
                    origin,
                    kind,
                });
            },
        ) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach page permission handler: {error}");
                None
            }
        };

        #[cfg(windows)]
        let mod_sub =
            match mods_webview::attach(&page, Arc::clone(&self.mods), Arc::clone(&tab_url_cell)) {
                Ok(sub) => Some(sub),
                Err(error) => {
                    eprintln!("Could not attach Pulse Mods injector: {error}");
                    None
                }
            };

        #[cfg(windows)]
        let new_window_sub = match new_window_webview::attach(&page, anchor_state) {
            Ok(sub) => Some(sub),
            Err(error) => {
                eprintln!("Could not attach trusted anchor link observer: {error}");
                None
            }
        };

        if let Err(error) = page.load_url(url) {
            // Unregister before dropping `page`; no partial subscription/tab.
            #[cfg(windows)]
            drop(new_window_sub);
            #[cfg(windows)]
            drop(mod_sub);
            #[cfg(windows)]
            drop(perm_sub);
            #[cfg(windows)]
            drop(zoom_sub);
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
        if let Some(sub) = new_window_sub {
            self.new_window_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = perm_sub {
            self.permission_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = mod_sub {
            self.mod_subscriptions.insert(id, sub);
        }
        #[cfg(windows)]
        if let Some(sub) = zoom_sub {
            self.zoom_subscriptions.insert(id, sub);
        }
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
    pub(super) fn sync_visibility(&self) {
        let active = self.tabs.active_id();
        let show_settings = self.settings_open && !self.is_fullscreen;
        for (id, page) in &self.pages {
            let _ = page.set_visible(!show_settings && *id == active);
        }
        if let Some(settings) = &self.settings_webview {
            let _ = settings.set_visible(show_settings);
        }
    }

    pub(super) fn current_layout(&self) -> LayoutMode {
        self.preferences
            .read()
            .map(|p| p.layout)
            .unwrap_or(LayoutMode::Top)
    }

    pub(super) fn current_show_bookmarks_bar(&self) -> bool {
        self.preferences.read().is_ok_and(|p| p.show_bookmarks_bar)
    }

    pub(super) fn current_password_autosave(&self) -> bool {
        self.preferences
            .read()
            .map(|p| p.password_autosave)
            .unwrap_or(true)
    }

    pub(super) fn set_fullscreen(&mut self, fullscreen: bool) {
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

    pub(super) fn ensure_settings_webview(&mut self) -> Result<(), String> {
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
        let settings_favicons = Arc::clone(&self.host_favicons);
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, request| {
                let body = include_bytes!("../settings.html").to_vec();
                build_pulse_protocol_response(&request.uri().to_string(), body, &settings_favicons)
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
        let builder = builder
            .with_browser_accelerator_keys(false)
            .with_browser_extensions_enabled(true);
        let settings = builder
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        self.settings_webview = Some(settings);
        Ok(())
    }

    pub(super) fn push_settings_state(&mut self) {
        if !self.settings_ready {
            return;
        }
        self.push_preferences();
        self.push_performance();
        self.push_history();
        self.push_bookmarks();
        self.push_downloads();
        self.push_shield();
        self.push_site_permissions();
        self.push_mods_and_extensions();
        if let Some(section) = self.pending_settings_section.take()
            && let Some(settings) = &self.settings_webview
            && let Ok(section_json) = serde_json::to_string(section)
        {
            let _ =
                settings.evaluate_script(&format!("window.setSettingsSection?.({section_json})"));
        }
    }

    pub(super) fn open_settings(&mut self, section: Option<&'static str>) {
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
        self.dismiss_transient_chrome_panels();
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

    pub(super) fn close_settings(&mut self) {
        if !self.settings_open {
            return;
        }
        self.settings_open = false;
        self.relayout();
        self.sync_visibility();
        self.focus_active_page();
    }

    pub(super) fn ensure_titlebar(&mut self) -> Result<(), String> {
        if self.titlebar.is_some() {
            return Ok(());
        }
        let window = self
            .window
            .as_ref()
            .ok_or_else(|| "window is not ready".to_string())?;
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let visible = self.current_layout() == LayoutMode::Sidebar && !self.is_fullscreen;
        let proxy = self.proxy.clone();
        #[cfg(debug_assertions)]
        let dev_ui = self.dev_ui.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, _request| {
                let body = load_chrome_html(
                    #[cfg(debug_assertions)]
                    &dev_ui,
                );
                Response::builder()
                    .header(CONTENT_TYPE, "text/html; charset=utf-8")
                    .header(HeaderName::from_static("cache-control"), "no-store")
                    .body(body.into())
                    .expect("static response is valid")
            })
            .with_url(CHROME_TITLEBAR_URL)
            .with_bounds(titlebar_bounds(size.width))
            .with_visible(visible)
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
        let builder = builder
            .with_browser_accelerator_keys(false)
            .with_browser_extensions_enabled(true);
        let titlebar = builder
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        self.titlebar = Some(titlebar);
        Ok(())
    }

    pub(super) fn push_titlebar_state(&self) {
        if !self.titlebar_ready {
            return;
        }
        self.push_preferences();
        self.push_window_state();
        self.sync_window_title();
    }

    pub(super) fn ensure_drawer(&mut self) -> Result<(), String> {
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
        let drawer_favicons = Arc::clone(&self.host_favicons);
        #[cfg(debug_assertions)]
        let dev_ui = self.dev_ui.clone();
        let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
            .with_custom_protocol("pulse".into(), move |_id, request| {
                let body = load_chrome_html(
                    #[cfg(debug_assertions)]
                    &dev_ui,
                );
                build_pulse_protocol_response(&request.uri().to_string(), body, &drawer_favicons)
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
        let builder = builder
            .with_browser_accelerator_keys(false)
            .with_browser_extensions_enabled(true);
        let drawer = builder
            .build_as_child(window)
            .map_err(|error| error.to_string())?;
        self.drawer = Some(drawer);
        Ok(())
    }

    pub(super) fn push_drawer_state(&mut self) {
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
    pub(super) fn relayout(&self) {
        let Some(window) = &self.window else {
            return;
        };
        let size = window.inner_size().to_logical::<u32>(window.scale_factor());
        let (width, height) = (size.width, size.height);
        if self.is_fullscreen {
            if let Some(chrome) = &self.chrome {
                let _ = chrome.set_visible(false);
            }
            if let Some(titlebar) = &self.titlebar {
                let _ = titlebar.set_visible(false);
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
        if let Some(titlebar) = &self.titlebar {
            if layout == LayoutMode::Sidebar {
                let _ = titlebar.set_bounds(titlebar_bounds(width));
                let _ = titlebar.set_visible(true);
            } else {
                let _ = titlebar.set_visible(false);
            }
        }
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
    pub(super) fn set_panel_mode(&mut self, mode: PanelMode) {
        if self.panel_mode == mode {
            return;
        }
        self.panel_mode = mode;
        self.relayout();
    }

    pub(super) fn reload_start_pages(&self) {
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

    /// Opens or updates the native floating bookmarks dropdown popup anchored
    /// directly below the bookmarks bar so it floats ON TOP of page content.
    pub(super) fn open_bookmark_menu(
        &mut self,
        event_loop: &ActiveEventLoop,
        req: BookmarkMenuOpenCommand,
    ) {
        let key = format!("{}:{}", req.mode, req.path);
        if self.bookmark_menu_open && self.bookmark_menu_last_key.as_deref() == Some(key.as_str()) {
            self.close_bookmark_menu(false);
            return;
        }
        if !self.bookmark_menu_open
            && self.bookmark_menu_last_key.as_deref() == Some(key.as_str())
            && self
                .bookmark_menu_closed_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(250))
        {
            self.bookmark_menu_last_key = None;
            if let Some(chrome) = &self.chrome {
                let _ = chrome.evaluate_script("window.syncBookmarkMenuClosed?.()");
            }
            return;
        }

        if self.bookmark_menu_window.is_none() || self.bookmark_menu_webview.is_none() {
            #[cfg(windows)]
            let owner_hwnd = self.window.as_ref().and_then(|w| {
                w.window_handle().ok().and_then(|h| match h.as_raw() {
                    RawWindowHandle::Win32(win32) => Some(win32.hwnd.get()),
                    _ => None,
                })
            });

            let attrs = Window::default_attributes()
                .with_title("Pulse Bookmarks Menu")
                .with_decorations(false)
                .with_resizable(false)
                .with_visible(false)
                .with_inner_size(LogicalSize::new(300, 240));
            #[cfg(windows)]
            let attrs = {
                let mut a = attrs
                    .with_skip_taskbar(true)
                    .with_undecorated_shadow(true)
                    .with_corner_preference(CornerPreference::RoundSmall);
                if let Some(hwnd) = owner_hwnd {
                    a = a.with_owner_window(hwnd);
                }
                a
            };
            let popup_window = match event_loop.create_window(attrs) {
                Ok(w) => w,
                Err(error) => {
                    eprintln!("Could not create bookmarks popup window: {error}");
                    return;
                }
            };

            let proxy = self.proxy.clone();
            let load_proxy = self.proxy.clone();
            let popup_favicons = Arc::clone(&self.host_favicons);
            #[cfg(debug_assertions)]
            let dev_ui = self.dev_ui.clone();
            let builder = WebViewBuilder::new_with_web_context(&mut self.web_context)
                .with_custom_protocol("pulse".into(), move |_id, request| {
                    let body = load_chrome_html(
                        #[cfg(debug_assertions)]
                        &dev_ui,
                    );
                    build_pulse_protocol_response(&request.uri().to_string(), body, &popup_favicons)
                })
                .with_url(CHROME_BOOKMARK_MENU_URL)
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
                .with_navigation_handler(|url| is_chrome_url(&url))
                .with_on_page_load_handler(move |event, _url| {
                    if matches!(event, PageLoadEvent::Finished) {
                        let _ = load_proxy.send_event(BrowserEvent::BookmarkMenuReady);
                    }
                });
            #[cfg(windows)]
            let builder = builder
                .with_browser_accelerator_keys(false)
                .with_browser_extensions_enabled(true);

            let popup_webview = match builder.build(&popup_window) {
                Ok(wv) => wv,
                Err(error) => {
                    eprintln!("Could not create bookmarks popup webview: {error}");
                    return;
                }
            };

            self.bookmark_menu_window = Some(popup_window);
            self.bookmark_menu_webview = Some(popup_webview);
            self.bookmark_menu_ready = false;
        }

        self.bookmark_menu_anchor_left = req.anchor_left;
        self.bookmark_menu_align_right = req.align_right;
        self.bookmark_menu_height = req.height.clamp(68, 440);
        self.bookmark_menu_last_key = Some(key);
        self.bookmark_menu_open = true;

        let payload = serde_json::json!({
            "mode": req.mode,
            "path": req.path,
            "overflow_start": req.overflow_start,
        });
        let script = format!("window.openBookmarkMenuPayload?.({payload})");
        self.position_bookmark_menu();

        if self.bookmark_menu_ready {
            if let Some(wv) = &self.bookmark_menu_webview {
                let _ = wv.evaluate_script(&script);
            }
            self.show_bookmark_menu_window();
        } else {
            self.pending_bookmark_menu_script = Some(script);
        }
    }

    pub(super) fn show_bookmark_menu_window(&mut self) {
        self.bookmark_menu_opened_at = Some(Instant::now());
        if let Some(popup) = &self.bookmark_menu_window {
            popup.set_visible(true);
            popup.focus_window();
        }
        if let Some(wv) = &self.bookmark_menu_webview {
            let _ = wv.focus();
        }
    }

    pub(super) fn bookmark_menu_is_foreground(&self) -> bool {
        #[cfg(windows)]
        {
            if let Some(popup) = &self.bookmark_menu_window
                && let Ok(handle) = popup.window_handle()
                && let RawWindowHandle::Win32(win32) = handle.as_raw()
            {
                let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                return fg.0 as isize == win32.hwnd.get();
            }
        }
        false
    }

    pub(super) fn position_bookmark_menu(&self) {
        let (Some(main), Some(popup)) = (&self.window, &self.bookmark_menu_window) else {
            return;
        };
        let Ok(main_pos) = main.inner_position() else {
            return;
        };
        let scale = main.scale_factor();
        let main_size = main.inner_size().to_logical::<f64>(scale);
        let menu_w = 300.0_f64.min((main_size.width - 16.0).max(180.0));
        let bar_bottom = (TOOLBAR_HEIGHT + BOOKMARKS_BAR_HEIGHT) as f64;
        let max_h = (main_size.height - bar_bottom - 16.0).clamp(120.0, 440.0);
        let menu_h = (self.bookmark_menu_height as f64).clamp(68.0, max_h);
        let max_x = (main_size.width - menu_w - 8.0).max(8.0);
        let x_logical = if self.bookmark_menu_align_right {
            max_x
        } else {
            self.bookmark_menu_anchor_left.clamp(8.0, max_x)
        };
        let y_logical = bar_bottom + 2.0;
        popup.set_outer_position(PhysicalPosition::new(
            main_pos.x + (x_logical * scale).round() as i32,
            main_pos.y + (y_logical * scale).round() as i32,
        ));
        let _ = popup.request_inner_size(LogicalSize::new(menu_w, menu_h));
    }

    pub(super) fn resize_bookmark_menu(&mut self, height: u32) {
        self.bookmark_menu_height = height.clamp(68, 440);
        if self.bookmark_menu_open {
            self.position_bookmark_menu();
        }
    }

    pub(super) fn close_bookmark_menu(&mut self, refocus_main: bool) {
        if let Some(popup) = &self.bookmark_menu_window {
            popup.set_visible(false);
        }
        if self.bookmark_menu_open {
            self.bookmark_menu_open = false;
            self.bookmark_menu_opened_at = None;
            self.bookmark_menu_closed_at = Some(Instant::now());
            if let Some(chrome) = &self.chrome {
                let _ = chrome.evaluate_script("window.syncBookmarkMenuClosed?.()");
            }
            if refocus_main && let Some(main) = &self.window {
                main.focus_window();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_base64_and_rejects_malformed() {
        assert_eq!(decode_base64("Zg==").as_deref(), Some(b"f".as_slice()));
        assert_eq!(decode_base64("Zm8=").as_deref(), Some(b"fo".as_slice()));
        assert_eq!(decode_base64("Zm9v").as_deref(), Some(b"foo".as_slice()));
        assert_eq!(
            decode_base64("Zm9vYmFy").as_deref(),
            Some(b"foobar".as_slice())
        );
        assert_eq!(decode_base64(""), None);
        assert_eq!(decode_base64("abc"), None);
        assert_eq!(decode_base64("Zg=a"), None);
    }

    #[test]
    fn pulse_protocol_serves_png_favicon_and_404s_missing() {
        let map = RwLock::new(HashMap::from([(
            "example.com".to_string(),
            // PNG magic + 4 zero bytes in base64: [0x89,0x50,0x4E,0x47,0x0D,0x0A,0x1A,0x0A,0,0,0,0]
            "data:image/png;base64,iVBORw0KGgoAAAAA".to_string(),
        )]));
        let ok = build_pulse_protocol_response(
            "http://pulse.localhost/favicon?host=example.com",
            b"<html>".to_vec(),
            &map,
        );
        assert_eq!(ok.status(), 200);
        assert_eq!(ok.headers().get(CONTENT_TYPE).unwrap(), "image/png");
        assert_eq!(&ok.body()[..8], &PNG_MAGIC);

        let missing = build_pulse_protocol_response(
            "http://pulse.localhost/favicon?host=unknown.example",
            b"<html>".to_vec(),
            &map,
        );
        assert_eq!(missing.status(), 404);

        let html =
            build_pulse_protocol_response("http://pulse.localhost/", b"<html>".to_vec(), &map);
        assert_eq!(html.status(), 200);
        assert_eq!(
            html.headers().get(CONTENT_TYPE).unwrap(),
            "text/html; charset=utf-8"
        );
    }
}
