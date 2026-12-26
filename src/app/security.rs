use std::collections::HashSet;
use std::path::{Path, PathBuf};

use pulse_browser::bookmarks::validate_bookmark_url;
use pulse_browser::tabs::{TabId, Tabs};
use url::Url;

use super::types::{
    BookmarkTarget, HOME, MAX_BOOKMARK_TARGET_BYTES, MAX_CLOSED_TABS, MAX_ZOOM, MIN_ZOOM,
    NavigationUpdate, START_PAGE_URL,
};

/// ports (including defaults), query, fragment, non-ASCII and case variants are
/// rejected. Path is checked separately by [`is_chrome_url`]. Wry's actual
/// `pulse.localhost` request source remains `http://pulse.localhost/`.
pub(super) fn is_chrome_origin(value: &str) -> bool {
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

pub(super) fn is_chrome_origin_parts(url: &Url) -> bool {
    if url.port().is_some() || !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    matches!(
        (url.scheme(), url.host_str()),
        ("pulse", Some("localhost")) | ("http", Some("pulse.localhost"))
    )
}

/// The chrome webview may only (re)load its own root document.
pub(super) fn is_chrome_url(value: &str) -> bool {
    let Ok(url) = Url::parse(value) else {
        return false;
    };
    is_chrome_origin(value)
        && matches!(
            url.path(),
            "/" | "/index.html" | "/drawer" | "/settings" | "/titlebar" | "/bookmark-menu"
        )
        && url.query().is_none()
        && url.fragment().is_none()
}

/// Raw authority before path/query/fragment; backslash is a separator for http(s).
pub(super) fn raw_authority(value: &str) -> Option<&str> {
    let scheme_end = value.find(':')?;
    let mut rest = &value[scheme_end + 1..];
    while rest.starts_with('/') || rest.starts_with('\\') {
        rest = &rest[1..];
    }
    let end = rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len());
    Some(&rest[..end])
}

/// Reject any raw userinfo, including empty `@`.
pub(super) fn has_raw_userinfo(value: &str) -> bool {
    raw_authority(value).is_some_and(|authority| authority.contains('@'))
}

/// Basic scheme/userinfo gate. Reserved start-page namespaced URLs are handled
/// by [`is_allowed_page_url`] before any parser normalization can hide a port.
pub(super) fn is_page_url(value: &str) -> bool {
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
pub(super) fn is_reserved_start_namespace(value: &str) -> bool {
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
pub(super) fn is_start_page_url(value: &str) -> bool {
    value == START_PAGE_URL
}

/// Plain ASCII host form the address resolver may turn into the exact home.
/// Unicode/percent-encoded/backslash variants are deliberately not included.
pub(super) fn is_bare_start_host(value: &str) -> bool {
    value.eq_ignore_ascii_case("pulse-home.localhost")
}

/// Guard after address resolution: a reserved normalized result is only valid
/// when the user actually typed the exact URL or its plain bare host. Without
/// this, `pulse-home。localhost` or `https://pulse-home.localhost:443/` would
/// normalize into the trusted internal origin.
pub(super) fn is_allowed_resolved_start(raw: &str, resolved: &str) -> bool {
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
pub(super) fn add_command_allowed(raw: &str, url: &str) -> bool {
    if raw.is_empty() {
        url == HOME
    } else {
        is_allowed_resolved_start(raw, url)
    }
}

/// Gate for URLs allowed to start a user-confirmed download.
/// Permits `http`/`https` (excluding reserved start-page namespace and userinfo),
/// `blob:` wrapping a permitted `http`/`https` origin, and `data:` URLs.
pub(super) fn is_allowed_download_url(value: &str) -> bool {
    if is_reserved_start_namespace(value) {
        return false;
    }
    if is_page_url(value) {
        return true;
    }
    let lower = value.to_ascii_lowercase();
    if lower.starts_with("data:") {
        return true;
    }
    if let Some(inner) = lower.strip_prefix("blob:").map(|_| &value[5..]) {
        return !is_reserved_start_namespace(inner) && is_page_url(inner);
    }
    false
}

/// Gate for every URL that may enter the tab model: typed addresses, webview
/// navigations and URLs restored from persistence. Exact raw `START_PAGE_URL`
/// is the only reserved form accepted; raw normalization cannot smuggle it.
pub(super) fn is_allowed_page_url(value: &str) -> bool {
    let raw = value;
    if is_reserved_start_namespace(raw) {
        return is_start_page_url(raw);
    }
    is_page_url(raw)
}

/// URLs eligible for user history or bookmarks. The local start page and any
/// reserved lookalike are excluded; existing files are never rewritten here.
pub(super) fn is_recordable_page_url(value: &str) -> bool {
    is_allowed_page_url(value) && !is_reserved_start_namespace(value)
}

/// Records a live tab's fail-closed notice. Late notices for closed tabs are
/// dropped; TabIds are monotonic and never reused.
pub(super) fn mark_history_safety_disabled(
    tabs: &Tabs,
    disabled: &mut HashSet<TabId>,
    tab: TabId,
) -> bool {
    if !tabs.contains(tab) {
        return false;
    }
    disabled.insert(tab);
    true
}

pub(super) fn clear_history_safety_disabled(disabled: &mut HashSet<TabId>, tab: TabId) {
    disabled.remove(&tab);
}

/// Queued completions for disabled tabs (or unknown/closed tabs) never record.
pub(super) fn history_completion_allowed(
    tabs: &Tabs,
    disabled: &HashSet<TabId>,
    tab: TabId,
) -> bool {
    tabs.contains(tab) && !disabled.contains(&tab)
}

pub(super) fn history_safety_warning(disabled: &HashSet<TabId>, active: TabId) -> bool {
    disabled.contains(&active)
}

pub(super) fn parse_tab_id(value: &str) -> Option<TabId> {
    value.trim().parse::<u64>().ok().map(TabId::from_raw)
}

/// Parses a `bookmark.open`/`bookmark.remove` payload into a normalized
/// http(s) URL without userinfo. Accepts a bare URL or `{"url":"..."}`.
/// Rejects malformed JSON, oversized payloads, and unsafe schemes. Membership
/// in the native bookmark list is checked by the caller.
/// Validates and normalizes a user-entered Speed Dial shortcut URL.
/// Requires a domain (contains `.` or starts with `localhost`) when no scheme
/// is given, rejects reserved `pulse-home` lookalikes, userinfo, and non-HTTP(S)
/// schemes.
pub(super) fn normalize_shortcut_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_BOOKMARK_TARGET_BYTES
        || trimmed.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    if is_reserved_start_namespace(trimmed) || is_bare_start_host(trimmed) {
        return None;
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else if trimmed.contains('.')
        || trimmed.eq_ignore_ascii_case("localhost")
        || trimmed.to_ascii_lowercase().starts_with("localhost:")
        || trimmed.to_ascii_lowercase().starts_with("localhost/")
    {
        format!("https://{trimmed}")
    } else {
        return None;
    };
    let normalized = validate_bookmark_url(&candidate)?;
    if !is_recordable_page_url(&normalized) {
        return None;
    }
    Some(normalized)
}

pub(super) fn parse_bookmark_target(raw: &str) -> Option<String> {
    parse_bookmark_open(raw).map(|(url, _)| url)
}

pub(super) fn parse_bookmark_open(raw: &str) -> Option<(String, bool)> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > MAX_BOOKMARK_TARGET_BYTES {
        return None;
    }
    let (candidate, new_tab) = if raw.starts_with('{') {
        let parsed = serde_json::from_str::<BookmarkTarget>(raw).ok()?;
        (parsed.url, parsed.new_tab)
    } else {
        (raw.to_string(), false)
    };
    if candidate.len() > MAX_BOOKMARK_TARGET_BYTES {
        return None;
    }
    validate_bookmark_url(&candidate).map(|url| (url, new_tab))
}

/// Bookmark title: caller title if non-empty, else hostname fallback.
pub(super) fn bookmark_title(url: &str, title: &str) -> String {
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
pub(super) fn push_closed_tab(stack: &mut Vec<String>, url: &str) {
    if !is_allowed_page_url(url) {
        return;
    }
    if stack.len() >= MAX_CLOSED_TABS {
        stack.remove(0);
    }
    stack.push(url.to_string());
}

pub(super) fn pop_closed_tab(stack: &mut Vec<String>) -> Option<String> {
    stack.pop()
}

pub(super) fn sanitize_tab_title(raw: &str) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(120).collect()
}

/// Returns true only for known HTTPS OAuth / SSO / checkout sign-in popups
/// where preserving `window.opener` is required for authentication flows.
pub(super) fn is_trusted_auth_popup_url(raw: &str) -> bool {
    if !is_allowed_page_url(raw) {
        return false;
    }
    let Ok(parsed) = Url::parse(raw) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.username().is_empty() || parsed.password().is_some() {
        return false;
    }
    let Some(host_raw) = parsed.host_str() else {
        return false;
    };
    let host = host_raw.to_ascii_lowercase();
    let path = parsed.path();

    if matches!(
        host.as_str(),
        "accounts.google.com"
            | "accounts.youtube.com"
            | "login.microsoftonline.com"
            | "login.live.com"
            | "appleid.apple.com"
            | "id.twitch.tv"
            | "auth.riotgames.com"
            | "oauth.battle.net"
            | "account.battle.net"
            | "checkout.stripe.com"
            | "auth.mercadopago.com"
    ) {
        return true;
    }

    match host.as_str() {
        "github.com" => path.starts_with("/login") || path.starts_with("/sessions"),
        "gitlab.com" => path.starts_with("/oauth/") || path.starts_with("/users/sign_in"),
        "discord.com" | "discordapp.com" => {
            path.starts_with("/oauth2/") || path.starts_with("/login")
        }
        "steamcommunity.com" => path.starts_with("/openid/") || path.starts_with("/login"),
        "www.epicgames.com" => path.starts_with("/id/"),
        "www.facebook.com" => {
            path.starts_with("/dialog/oauth")
                || path.starts_with("/login")
                || path
                    .strip_prefix("/v")
                    .and_then(|rest| rest.split_once('/'))
                    .is_some_and(|(ver, tail)| {
                        !ver.is_empty()
                            && ver.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                            && tail.starts_with("dialog/oauth")
                    })
        }
        "api.twitter.com" => path.starts_with("/oauth"),
        "twitter.com" | "x.com" => path.starts_with("/i/oauth"),
        "www.linkedin.com" => path.starts_with("/oauth/"),
        "www.paypal.com" => {
            path.starts_with("/checkoutnow")
                || path.starts_with("/signin")
                || path.starts_with("/cgi-bin/webscr")
        }
        _ => {
            if [".auth0.com", ".okta.com", ".amazoncognito.com"]
                .iter()
                .any(|suffix| host.ends_with(suffix) && host.len() > suffix.len())
            {
                return true;
            }
            if [".firebaseapp.com", ".web.app"]
                .iter()
                .any(|suffix| host.ends_with(suffix) && host.len() > suffix.len())
            {
                return path.starts_with("/__/auth/");
            }
            false
        }
    }
}

/// Decides whether a `NewWindowRequested` callback should open a Pulse tab
/// (`Some(background)`) or be blocked as a popup (`None`).
pub(super) fn classify_new_window_request(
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
pub(super) fn poll_new_window_gesture() -> (bool, bool, bool, bool) {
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
pub(super) fn clear_middle_button_latch() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_MBUTTON};
    let _ = unsafe { GetAsyncKeyState(VK_MBUTTON.0 as i32) };
}

pub(super) fn is_temp_test_data_dir(path: &Path) -> bool {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    lower.contains("\\temp\\") || lower.contains("/temp/")
}

pub(super) fn clamp_zoom(current: f64, delta: f64) -> f64 {
    let next = (current + delta).clamp(MIN_ZOOM, MAX_ZOOM);
    (next * 10.0).round() / 10.0
}

pub(super) fn sanitize_download_filename(path: &Path) -> String {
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

pub(super) fn unique_download_path(dir: &Path, filename: &str) -> PathBuf {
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

pub(super) fn resolve_downloads_dir(fallback: &Path) -> PathBuf {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        return PathBuf::from(profile).join("Downloads");
    }
    fallback.to_path_buf()
}

/// another tab afterwards.
pub(super) fn tabs_from_restored(urls: impl IntoIterator<Item = String>) -> Tabs {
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
pub(super) fn apply_navigation(tabs: &mut Tabs, tab: TabId, url: &str) -> NavigationUpdate {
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
pub(super) fn permission_check_failed(permissions_ready: bool, has_error: bool) -> bool {
    !permissions_ready && !has_error
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use pulse_browser::tabs::Tabs;

    use super::*;
    use crate::app::types::{MAX_CLOSED_TABS, ZOOM_STEP};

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
        assert!(is_chrome_url("pulse://localhost/titlebar"));
        assert!(is_chrome_url("http://pulse.localhost/titlebar"));
        assert!(is_chrome_url("pulse://localhost/bookmark-menu"));
        assert!(is_chrome_url("http://pulse.localhost/bookmark-menu"));
        assert!(!is_chrome_url("http://pulse.localhost/bookmark-menu?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/bookmark-menu/"));
        assert!(!is_chrome_url("http://pulse.localhost/titlebar?x=1"));
        assert!(!is_chrome_url("http://pulse.localhost/titlebar/"));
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
    fn normalize_shortcut_url_accepts_domains_and_rejects_unsafe() {
        assert_eq!(
            normalize_shortcut_url("youtube.com"),
            Some("https://youtube.com/".to_string())
        );
        assert_eq!(
            normalize_shortcut_url("https://github.com/rust-lang"),
            Some("https://github.com/rust-lang".to_string())
        );
        assert_eq!(
            normalize_shortcut_url("http://localhost:3000/app"),
            Some("http://localhost:3000/app".to_string())
        );
        for bad in [
            "",
            "youtube",
            "hello world",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "https://user:pass@example.com/",
            "https://pulse-home.localhost/",
            "pulse-home.localhost",
            "https://pulse-home.localhost/add-shortcut",
        ] {
            assert_eq!(normalize_shortcut_url(bad), None, "{bad}");
        }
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
    fn is_allowed_download_url_allows_http_blob_data_and_rejects_unsafe() {
        assert!(is_allowed_download_url("https://example.com/file.zip"));
        assert!(is_allowed_download_url("http://127.0.0.1:8080/a.txt"));
        assert!(is_allowed_download_url(
            "blob:https://example.com/550e8400-e29b-41d4-a716-446655440000"
        ));
        assert!(is_allowed_download_url("data:text/plain;base64,SGVsbG8="));
        assert!(!is_allowed_download_url("file:///C:/Windows/win.ini"));
        assert!(!is_allowed_download_url("javascript:alert(1)"));
        assert!(!is_allowed_download_url("pulse://localhost/"));
        assert!(!is_allowed_download_url("https://pulse-home.localhost/"));
        assert!(!is_allowed_download_url(
            "blob:https://pulse-home.localhost/abc"
        ));
        assert!(!is_allowed_download_url("blob:file:///C:/Windows/win.ini"));
        assert!(!is_allowed_download_url(
            "https://user:pass@example.com/file.zip"
        ));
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
    fn trusted_auth_popup_url_allows_oauth_and_rejects_untrusted() {
        for ok in [
            "https://accounts.google.com/o/oauth2/v2/auth?client_id=123",
            "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            "https://appleid.apple.com/auth/authorize",
            "https://github.com/login/oauth/authorize?client_id=abc",
            "https://discord.com/oauth2/authorize?client_id=1",
            "https://www.facebook.com/v18.0/dialog/oauth?client_id=1",
            "https://checkout.stripe.com/c/pay/cs_test_123",
            "https://my-app.auth0.com/authorize",
            "https://my-app.firebaseapp.com/__/auth/handler",
        ] {
            assert!(is_trusted_auth_popup_url(ok), "expected allowed: {ok}");
        }
        for bad in [
            "http://accounts.google.com/o/oauth2/auth",
            "https://accounts.google.com.evil.com/login",
            "https://user:pass@accounts.google.com/o/oauth2/auth",
            "https://github.com/torvalds/linux",
            "https://my-app.firebaseapp.com/evil",
            "https://auth0.com/pricing",
            "http://127.0.0.1:18765/popup",
            "https://ads.example.com/popunder",
        ] {
            assert!(!is_trusted_auth_popup_url(bad), "expected blocked: {bad}");
        }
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
}
