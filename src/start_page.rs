//! Exact request validation and response building for a future offline start page.
//!
//! This module is intentionally isolated: it is not registered in `lib.rs` or
//! wired into `main.rs`. Both the classifier and the response builder are pure:
//! no filesystem or CWD access. The caller supplies embedded static bytes,
//! e.g. `include_bytes!("start.html")`, so a release binary cannot be steered by
//! a mutable on-disk asset.
//!
//! Wry's Windows custom-protocol workaround rewrites
//! `pulse-home://localhost/` to `https://pulse-home.localhost/` before the
//! request reaches WebView2, then reverts it before calling the native
//! handler. Both exact forms are accepted here, but only as literal strings:
//! parsing with `Url` would normalize away an explicit `:443` and hide a
//! lookalike authority.

use std::borrow::Cow;
use std::collections::HashMap;

use pulse_browser::bookmarks::{Bookmark, validate_bookmark_url};
use url::Url;
use wry::http::{
    Response, StatusCode,
    header::{CONTENT_TYPE, HeaderName},
    response::Builder,
};

/// Canonical URI handed to the custom-protocol handler after Wry's revert.
pub const CANONICAL_URI: &str = "pulse-home://localhost/";
/// Secure workaround URI used by WebView2 before Wry's revert.
pub const WORKAROUND_URI: &str = "https://pulse-home.localhost/";
/// Action link on the zero-JS start page intercepted in native navigation
/// handling to open the trusted "Add shortcut" bar in chrome.
pub const ADD_SHORTCUT_ACTION_URI: &str = "https://pulse-home.localhost/add-shortcut";
pub const REMOVE_SHORTCUT_ACTION_PREFIX: &str = "https://pulse-home.localhost/remove-shortcut?i=";

/// Parses a zero-JS Speed Dial remove action URI (`?i=0`..`?i=11`).
pub fn parse_remove_shortcut_index(uri: &str) -> Option<usize> {
    let suffix = uri.strip_prefix(REMOVE_SHORTCUT_ACTION_PREFIX)?;
    if suffix.is_empty() || suffix.len() > 2 || !suffix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let idx = suffix.parse::<usize>().ok()?;
    (idx < 12).then_some(idx)
}

/// Canonical URI for the custom local wallpaper image.
pub const WALLPAPER_CANONICAL_URI: &str = "pulse-home://localhost/wallpaper";
/// Workaround URI for the custom local wallpaper image on Windows WebView2.
pub const WALLPAPER_WORKAROUND_URI: &str = "https://pulse-home.localhost/wallpaper";
/// Upper bound for a user-supplied custom wallpaper image (6 MiB).
pub const MAX_WALLPAPER_BYTES: usize = 6 * 1024 * 1024;

const CSP: &str = "default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";
const MAX_PNG_DATA_URI_BYTES: usize = 48 * 1024;
const PNG_DATA_URI_PREFIX: &str = "data:image/png;base64,";
const NO_STORE: &str = "no-store";
const HTML_CONTENT_TYPE: &str = "text/html; charset=utf-8";
const TEXT_CONTENT_TYPE: &str = "text/plain; charset=utf-8";
const REJECTED_BODY: &[u8] = b"Forbidden: not the Pulse start page";

/// Classification of a custom-protocol request, independent of any asset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartRequest {
    /// Exact `pulse-home://localhost/` request.
    Canonical,
    /// Exact `https://pulse-home.localhost/` request.
    Workaround,
    /// Anything else: wrong method, body, authority, port, path, query or fragment.
    Rejected,
}

impl StartRequest {
    /// Whether this classification is one of the two exact accepted forms.
    pub fn is_accepted(self) -> bool {
        matches!(self, Self::Canonical | Self::Workaround)
    }
}

/// Pure classifier. No filesystem, network, script or IPC access.
///
/// Method must be exactly `GET`, body must be empty, and `uri` must equal one
/// of [`CANONICAL_URI`] or [`WORKAROUND_URI`] byte-for-byte. Raw string
/// comparison is deliberate: URL parsing would drop an explicit default
/// port (`:443`) and could mask authority tricks.
pub fn classify_request(method: &str, uri: &str, body: &[u8]) -> StartRequest {
    if method != "GET" || !body.is_empty() {
        return StartRequest::Rejected;
    }
    if uri == CANONICAL_URI {
        return StartRequest::Canonical;
    }
    if uri == WORKAROUND_URI {
        return StartRequest::Workaround;
    }
    StartRequest::Rejected
}

/// Convenience wrapper around [`classify_request`].
pub fn is_exact_start_request(method: &str, uri: &str, body: &[u8]) -> bool {
    classify_request(method, uri, body).is_accepted()
}

fn common_headers(builder: Builder, content_type: &'static str) -> Builder {
    builder
        .header(CONTENT_TYPE, content_type)
        .header(HeaderName::from_static("cache-control"), NO_STORE)
        .header(HeaderName::from_static("content-security-policy"), CSP)
        .header(HeaderName::from_static("x-content-type-options"), "nosniff")
}

/// Builds a response from embedded static bytes supplied by the caller.
///
/// The caller is expected to pass `include_bytes!("start.html")` so the asset
/// is compiled into the binary. Rejected requests never expose `asset`; no
/// filesystem, path or CWD lookup exists here.
#[allow(dead_code)]
pub fn build_response(
    asset: &'static [u8],
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_start_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected response is valid");
    }

    common_headers(
        Response::builder().status(StatusCode::OK),
        HTML_CONTENT_TYPE,
    )
    .body(Cow::Borrowed(asset))
    .expect("start page response is valid")
}

/// Debug-only variant of [`build_response`] for live-reloading `src/start.html`
/// from disk while preserving the exact same request guard and security headers.
#[cfg(all(debug_assertions, test))]
pub fn build_owned_response(
    asset: Vec<u8>,
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_start_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected response is valid");
    }

    common_headers(
        Response::builder().status(StatusCode::OK),
        HTML_CONTENT_TYPE,
    )
    .body(Cow::Owned(asset))
    .expect("start page response is valid")
}

/// Inserts a validated `<style id="pulse-theme">` override immediately before
/// `</head>` so the static offline start page matches the active theme with
/// zero scripts and zero network requests.
pub fn inject_theme_css(html: &[u8], css_override: &str) -> Vec<u8> {
    if css_override.is_empty() {
        return html.to_vec();
    }
    const HEAD_CLOSE: &[u8] = b"</head>";
    let Some(pos) = html
        .windows(HEAD_CLOSE.len())
        .position(|window| window == HEAD_CLOSE)
    else {
        return html.to_vec();
    };
    let tag = format!("<style id=\"pulse-theme\">{css_override}</style>");
    let mut out = Vec::with_capacity(html.len() + tag.len());
    out.extend_from_slice(&html[..pos]);
    out.extend_from_slice(tag.as_bytes());
    out.extend_from_slice(&html[pos..]);
    out
}

/// Builds a themed start-page response while enforcing the exact same request
/// guard and security headers as [`build_response`].
#[allow(dead_code)]
pub fn build_themed_response(
    asset: &[u8],
    css_override: &str,
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_start_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected response is valid");
    }

    common_headers(
        Response::builder().status(StatusCode::OK),
        HTML_CONTENT_TYPE,
    )
    .body(Cow::Owned(inject_theme_css(asset, css_override)))
    .expect("start page response is valid")
}

/// Escapes all 5 HTML special characters so untrusted bookmark titles/URLs can
/// never break out of text or attribute context on the static start page.
fn escape_html(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Pure check for exact wallpaper asset requests on the offline start origin.
pub fn is_exact_wallpaper_request(method: &str, uri: &str, body: &[u8]) -> bool {
    method == "GET"
        && body.is_empty()
        && (uri == WALLPAPER_CANONICAL_URI || uri == WALLPAPER_WORKAROUND_URI)
}

/// Detects safe raster image MIME types from magic bytes only (PNG, JPEG, WebP).
/// Rejects SVG, HTML, and unknown formats.
pub fn detect_safe_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes[..3] == [0xFF, 0xD8, 0xFF] {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    None
}

/// Builds a response for the user's validated local wallpaper bytes.
pub fn build_wallpaper_response(
    bytes: Option<&[u8]>,
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_wallpaper_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected wallpaper response is valid");
    }
    let Some(data) = bytes.filter(|b| b.len() <= MAX_WALLPAPER_BYTES) else {
        return common_headers(
            Response::builder().status(StatusCode::NOT_FOUND),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(b"No wallpaper set".as_slice()))
        .expect("missing wallpaper response is valid");
    };
    let Some(mime) = detect_safe_image_mime(data) else {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(b"Unsupported wallpaper format".as_slice()))
        .expect("bad wallpaper response is valid");
    };
    common_headers(Response::builder().status(StatusCode::OK), mime)
        .body(Cow::Owned(data.to_vec()))
        .expect("wallpaper response is valid")
}

/// Widget configuration and live telemetry rendered natively into `start.html`.
#[derive(Debug, Clone)]
pub struct StartPageWidgets {
    pub show_clock: bool,
    pub show_stats: bool,
    pub show_note: bool,
    pub note_text: String,
    pub blocked_total: u64,
    pub shield_rules: usize,
    pub loaded_tabs: usize,
    pub sleeping_tabs: usize,
    pub wallpaper_preset: &'static str,
    pub has_custom_wallpaper: bool,
}

impl Default for StartPageWidgets {
    fn default() -> Self {
        Self {
            show_clock: true,
            show_stats: true,
            show_note: false,
            note_text: String::new(),
            blocked_total: 0,
            shield_rules: 0,
            loaded_tabs: 1,
            sleeping_tabs: 0,
            wallpaper_preset: "pulse-grid",
            has_custom_wallpaper: false,
        }
    }
}

#[cfg(windows)]
fn local_clock_parts() -> (u16, u16, u16, u16, u16, u16) {
    #[repr(C)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    unsafe extern "system" {
        fn GetLocalTime(st: *mut SystemTimeWin);
    }
    let mut st = SystemTimeWin {
        year: 0,
        month: 1,
        day_of_week: 0,
        day: 1,
        hour: 0,
        minute: 0,
        second: 0,
        milliseconds: 0,
    };
    unsafe { GetLocalTime(&mut st) };
    (
        st.hour,
        st.minute,
        st.day_of_week,
        st.month,
        st.day,
        st.year,
    )
}

#[cfg(not(windows))]
fn local_clock_parts() -> (u16, u16, u16, u16, u16, u16) {
    (12, 0, 0, 1, 1, 2026)
}

fn format_rules_compact(rules: usize) -> String {
    if rules >= 1000 {
        format!("{}k", rules / 1000)
    } else {
        rules.to_string()
    }
}

/// Renders zero-JS Start Page gadgets (clock/greeting, Shield+RAM telemetry, quick note).
pub fn render_widgets_html(w: &StartPageWidgets) -> String {
    let mut out = String::new();
    if w.show_clock {
        let (hour, minute, dow, month, day, _year) = local_clock_parts();
        let weekday = match dow {
            0 => "Sunday",
            1 => "Monday",
            2 => "Tuesday",
            3 => "Wednesday",
            4 => "Thursday",
            5 => "Friday",
            _ => "Saturday",
        };
        let mon = match month {
            1 => "Jan",
            2 => "Feb",
            3 => "Mar",
            4 => "Apr",
            5 => "May",
            6 => "Jun",
            7 => "Jul",
            8 => "Aug",
            9 => "Sep",
            10 => "Oct",
            11 => "Nov",
            _ => "Dec",
        };
        let greeting = match hour {
            5..=11 => "Good morning",
            12..=17 => "Good afternoon",
            18..=22 => "Good evening",
            _ => "Late night session",
        };
        out.push_str(&format!(
            "<div class=\"clock-gadget\" aria-label=\"Local clock\"><div class=\"clock-time\">{hour:02}:{minute:02}</div><div class=\"clock-meta\">{greeting} &middot; {weekday}, {mon} {day}</div></div>"
        ));
    }
    if w.show_stats {
        let rules_str = format_rules_compact(w.shield_rules);
        out.push_str(&format!(
            "<div class=\"stats-gadget\" aria-label=\"Browser status\"><span class=\"gadget-pill\"><span class=\"gadget-dot is-shield\"></span>Shield: <strong>{}</strong> blocked &middot; {} rules</span><span class=\"gadget-pill\"><span class=\"gadget-dot is-ram\"></span>Tabs: <strong>{}</strong> active &middot; <strong>{}</strong> sleeping</span></div>",
            w.blocked_total, rules_str, w.loaded_tabs, w.sleeping_tabs
        ));
    }
    if w.show_note && !w.note_text.trim().is_empty() {
        out.push_str(&format!(
            "<aside class=\"note-gadget\" aria-label=\"Quick note\"><span class=\"note-label\">Note</span><p class=\"note-body\">{}</p></aside>",
            escape_html(w.note_text.trim())
        ));
    }
    out
}

/// Replaces `<!-- PULSE_WIDGETS -->` and `data-wallpaper="pulse-grid"` in `html`.
pub fn inject_widgets_and_wallpaper(
    html: &[u8],
    widgets_html: &str,
    wallpaper_attr: &str,
) -> Vec<u8> {
    const WIDGET_MARKER: &[u8] = b"<!-- PULSE_WIDGETS -->";
    const WP_DEFAULT: &[u8] = b"data-wallpaper=\"pulse-grid\"";
    let safe_wp = match wallpaper_attr {
        "pulse-grid" | "nebula" | "cyber-wave" | "obsidian" | "custom" => wallpaper_attr,
        _ => "pulse-grid",
    };
    let mut out = if let Some(pos) = html
        .windows(WIDGET_MARKER.len())
        .position(|w| w == WIDGET_MARKER)
    {
        let mut buf = Vec::with_capacity(html.len() + widgets_html.len());
        buf.extend_from_slice(&html[..pos]);
        buf.extend_from_slice(widgets_html.as_bytes());
        buf.extend_from_slice(&html[pos + WIDGET_MARKER.len()..]);
        buf
    } else {
        html.to_vec()
    };
    if let Some(pos) = out.windows(WP_DEFAULT.len()).position(|w| w == WP_DEFAULT) {
        let replacement = format!("data-wallpaper=\"{safe_wp}\"");
        let mut buf = Vec::with_capacity(out.len() + replacement.len());
        buf.extend_from_slice(&out[..pos]);
        buf.extend_from_slice(replacement.as_bytes());
        buf.extend_from_slice(&out[pos + WP_DEFAULT.len()..]);
        out = buf;
    }
    out
}

fn domain_tone_index(host: &str) -> u8 {
    let mut hash: u32 = 2166136261;
    for b in host.bytes() {
        hash ^= u32::from(b);
        hash = hash.wrapping_mul(16777619);
    }
    (hash % 6) as u8
}

/// Strictly validates that `uri` is a bounded inline base64 PNG data URI.
pub fn is_safe_png_data_uri(uri: &str) -> bool {
    if uri.len() > MAX_PNG_DATA_URI_BYTES {
        return false;
    }
    let Some(payload) = uri.strip_prefix(PNG_DATA_URI_PREFIX) else {
        return false;
    };
    !payload.is_empty()
        && payload
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
}

/// Looks up a validated PNG favicon for `host`, checking exact lowercase host,
/// apex (without `www.`), and `www.` variants.
pub fn lookup_host_favicon<'a>(
    favicons: &'a HashMap<String, String>,
    host: &str,
) -> Option<&'a str> {
    let lower = host.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let check = |key: &str| {
        favicons
            .get(key)
            .map(String::as_str)
            .filter(|uri| is_safe_png_data_uri(uri))
    };
    if let Some(uri) = check(&lower) {
        return Some(uri);
    }
    if let Some(apex) = lower.strip_prefix("www.") {
        return check(apex);
    }
    let with_www = format!("www.{lower}");
    check(&with_www)
}

/// Renders up to 12 validated bookmarks as a zero-JS Speed Dial grid, using
/// cached inline PNG favicons when available and monogram badges otherwise.
pub fn render_speed_dial_html(
    bookmarks: &[Bookmark],
    favicons: &HashMap<String, String>,
) -> String {
    let mut cards = String::new();
    let mut count = 0usize;
    for bm in bookmarks {
        if count >= 12 {
            break;
        }
        let Some(safe_url) = validate_bookmark_url(&bm.url) else {
            continue;
        };
        let host = Url::parse(&safe_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_else(|| safe_url.clone());
        let clean_host = host.strip_prefix("www.").unwrap_or(&host);
        let raw_title = if bm.title.trim().is_empty() {
            clean_host
        } else {
            bm.title.trim()
        };
        let badge = if let Some(data_uri) = lookup_host_favicon(favicons, &host) {
            format!(
                "<span class=\"dial-monogram has-favicon\" aria-hidden=\"true\"><img class=\"dial-favicon\" src=\"{}\" alt=\"\"></span>",
                escape_html(data_uri)
            )
        } else {
            let monogram = raw_title
                .chars()
                .find(|c| c.is_ascii_alphanumeric())
                .map(|c| c.to_ascii_uppercase())
                .unwrap_or('•');
            let tone = domain_tone_index(clean_host);
            format!(
                "<span class=\"dial-monogram dial-tone-{tone}\" aria-hidden=\"true\">{}</span>",
                escape_html(&monogram.to_string())
            )
        };
        let title_escaped = escape_html(raw_title);
        cards.push_str(&format!(
            "<div class=\"dial-tile\"><a class=\"dial-card\" href=\"{}\">{badge}<span class=\"dial-title\">{title_escaped}</span><span class=\"dial-host\">{}</span></a><a class=\"dial-remove\" href=\"{REMOVE_SHORTCUT_ACTION_PREFIX}{count}\" aria-label=\"Remove {title_escaped} shortcut\" title=\"Remove shortcut\">&times;</a></div>",
            escape_html(&safe_url),
            escape_html(clean_host),
        ));
        count += 1;
    }

    cards.push_str(&format!(
        "<a class=\"dial-card dial-add-card\" href=\"{ADD_SHORTCUT_ACTION_URI}\" aria-label=\"Add shortcut\"><span class=\"dial-monogram dial-add-icon\" aria-hidden=\"true\">+</span><span class=\"dial-title\">Add shortcut</span><span class=\"dial-host\">Pin a site</span></a>"
    ));
    format!("<div class=\"dial-grid\">{cards}</div>")
}

/// Replaces `<!-- PULSE_SPEED_DIAL -->` in `html` with pre-escaped static HTML.
pub fn inject_speed_dial(html: &[u8], dial_html: &str) -> Vec<u8> {
    const MARKER: &[u8] = b"<!-- PULSE_SPEED_DIAL -->";
    let Some(pos) = html.windows(MARKER.len()).position(|w| w == MARKER) else {
        return html.to_vec();
    };
    let mut out = Vec::with_capacity(html.len() + dial_html.len());
    out.extend_from_slice(&html[..pos]);
    out.extend_from_slice(dial_html.as_bytes());
    out.extend_from_slice(&html[pos + MARKER.len()..]);
    out
}

/// Builds a start-page response with theme CSS variables, static Speed Dial
/// tiles, zero-JS widgets, and wallpaper preset injected.
#[allow(clippy::too_many_arguments)]
pub fn build_start_page_response_with_widgets(
    asset: &[u8],
    css_override: &str,
    dial_html: &str,
    widgets: &StartPageWidgets,
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_start_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected response is valid");
    }
    let effective_wp = if widgets.wallpaper_preset == "custom" && widgets.has_custom_wallpaper {
        "custom"
    } else if widgets.wallpaper_preset == "custom" {
        "pulse-grid"
    } else {
        widgets.wallpaper_preset
    };
    let themed = inject_theme_css(asset, css_override);
    let with_widgets =
        inject_widgets_and_wallpaper(&themed, &render_widgets_html(widgets), effective_wp);
    let final_html = inject_speed_dial(&with_widgets, dial_html);
    common_headers(
        Response::builder().status(StatusCode::OK),
        HTML_CONTENT_TYPE,
    )
    .body(Cow::Owned(final_html))
    .expect("start page response is valid")
}

/// Builds a start-page response with both theme CSS variables and static
/// Speed Dial tiles injected, preserving the exact request guard and CSP.
#[allow(dead_code)]
pub fn build_start_page_response(
    asset: &[u8],
    css_override: &str,
    dial_html: &str,
    method: &str,
    uri: &str,
    body: &[u8],
) -> Response<Cow<'static, [u8]>> {
    if !is_exact_start_request(method, uri, body) {
        return common_headers(
            Response::builder().status(StatusCode::FORBIDDEN),
            TEXT_CONTENT_TYPE,
        )
        .body(Cow::Borrowed(REJECTED_BODY))
        .expect("rejected response is valid");
    }
    let themed = inject_theme_css(asset, css_override);
    let final_html = inject_speed_dial(&themed, dial_html);
    common_headers(
        Response::builder().status(StatusCode::OK),
        HTML_CONTENT_TYPE,
    )
    .body(Cow::Owned(final_html))
    .expect("start page response is valid")
}

#[cfg(test)]
mod tests {
    use super::*;

    const EMBEDDED_ASSET: &[u8] =
        b"<!doctype html><title>Pulse start</title><h1 id=\"start\">Pulse</h1>";

    #[test]
    fn accepts_only_the_two_exact_uri_forms() {
        assert_eq!(
            classify_request("GET", CANONICAL_URI, b""),
            StartRequest::Canonical
        );
        assert_eq!(
            classify_request("GET", WORKAROUND_URI, b""),
            StartRequest::Workaround
        );
        assert!(is_exact_start_request("GET", CANONICAL_URI, b""));
        assert!(is_exact_start_request("GET", WORKAROUND_URI, b""));
    }

    #[test]
    fn rejects_wildcard_lookalike_authorities() {
        for uri in [
            "pulse-home://localhost.evil/",
            "https://pulse-home.localhost.evil/",
            "https://pulse-home.localhost.evil.example/",
            "pulse-home://localhost.",
            "https://pulse-home.localhost./",
            "https://PULSE-HOME.LOCALHOST/",
            "pulse://localhost/",
            "about:blank",
            "",
        ] {
            assert_eq!(
                classify_request("GET", uri, b""),
                StartRequest::Rejected,
                "{uri}"
            );
        }
    }

    #[test]
    fn rejects_explicit_ports_including_default() {
        for uri in [
            "pulse-home://localhost:443/",
            "pulse-home://localhost:80/",
            "pulse-home://localhost:8443/",
            "https://pulse-home.localhost:443/",
            "https://pulse-home.localhost:8443/",
        ] {
            assert_eq!(
                classify_request("GET", uri, b""),
                StartRequest::Rejected,
                "{uri}"
            );
        }
    }

    #[test]
    fn rejects_userinfo_and_authority_tricks() {
        for uri in [
            "https://user@pulse-home.localhost/",
            "https://user:pass@pulse-home.localhost/",
            "pulse-home://user@localhost/",
            "pulse-home://localhost@evil/",
            "https://pulse-home.localhost@evil/",
        ] {
            assert_eq!(
                classify_request("GET", uri, b""),
                StartRequest::Rejected,
                "{uri}"
            );
        }
    }

    #[test]
    fn rejects_path_extras_and_percent_encoding() {
        for uri in [
            "pulse-home://localhost",
            "https://pulse-home.localhost",
            "pulse-home://localhost/index.html",
            "https://pulse-home.localhost/index.html",
            "pulse-home://localhost//",
            "https://pulse-home.localhost/a",
            "pulse-home://localhost/%2F",
            "https://pulse-home.localhost/%2f",
            "pulse-home://localhost/%2e%2e/",
            "https://pulse-home.localhost/%41",
        ] {
            assert_eq!(
                classify_request("GET", uri, b""),
                StartRequest::Rejected,
                "{uri}"
            );
        }
    }

    #[test]
    fn rejects_query_and_fragment() {
        for uri in [
            "pulse-home://localhost/?q=1",
            "https://pulse-home.localhost/?q=1",
            "pulse-home://localhost/#fragment",
            "https://pulse-home.localhost/#fragment",
            "pulse-home://localhost/?#",
        ] {
            assert_eq!(
                classify_request("GET", uri, b""),
                StartRequest::Rejected,
                "{uri}"
            );
        }
    }

    #[test]
    fn rejects_non_get_methods_and_any_body() {
        for method in ["POST", "HEAD", "get", "", "PUT"] {
            assert_eq!(
                classify_request(method, CANONICAL_URI, b""),
                StartRequest::Rejected,
                "{method}"
            );
        }
        assert_eq!(
            classify_request("GET", CANONICAL_URI, b"x"),
            StartRequest::Rejected
        );
        assert_eq!(
            classify_request("GET", WORKAROUND_URI, b"x"),
            StartRequest::Rejected
        );
    }

    #[test]
    fn accepted_request_serves_embedded_bytes_verbatim() {
        for uri in [CANONICAL_URI, WORKAROUND_URI] {
            let response = build_response(EMBEDDED_ASSET, "GET", uri, b"");
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[CONTENT_TYPE], HTML_CONTENT_TYPE);
            assert_eq!(
                response.headers()[HeaderName::from_static("cache-control")],
                NO_STORE
            );
            assert_eq!(
                response.headers()[HeaderName::from_static("content-security-policy")],
                CSP
            );
            assert_eq!(response.body().as_ref(), EMBEDDED_ASSET);
            // Borrowed static bytes: no copy and no runtime file read.
            assert_eq!(response.body().as_ref().as_ptr(), EMBEDDED_ASSET.as_ptr());
        }
    }

    #[test]
    fn response_builder_is_pure_without_disk_access() {
        let first = build_response(EMBEDDED_ASSET, "GET", CANONICAL_URI, b"");
        let second = build_response(EMBEDDED_ASSET, "GET", CANONICAL_URI, b"");
        assert_eq!(first.status(), second.status());
        assert_eq!(first.headers(), second.headers());
        assert_eq!(
            first.body().as_ref().as_ptr(),
            second.body().as_ref().as_ptr()
        );
        assert_eq!(first.body().as_ref().as_ptr(), EMBEDDED_ASSET.as_ptr());
    }

    #[test]
    fn rejected_request_never_serves_embedded_asset() {
        for (method, uri, body) in [
            ("POST", CANONICAL_URI, &b""[..]),
            ("GET", CANONICAL_URI, &b"x"[..]),
            ("GET", "https://pulse-home.localhost:443/", &b""[..]),
            ("GET", "https://pulse-home.localhost.evil/", &b""[..]),
            ("GET", "https://pulse-home.localhost/?q=1", &b""[..]),
        ] {
            let response = build_response(EMBEDDED_ASSET, method, uri, body);
            assert_eq!(response.status(), StatusCode::FORBIDDEN, "{uri}");
            assert_eq!(response.body().as_ref(), REJECTED_BODY, "{uri}");
            assert_ne!(response.body().as_ref(), EMBEDDED_ASSET, "{uri}");
            assert_eq!(
                response.headers()[HeaderName::from_static("cache-control")],
                NO_STORE
            );
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn owned_response_builder_enforces_same_guard_and_headers() {
        let live = b"<!doctype html><title>Live start</title>".to_vec();
        let accepted = build_owned_response(live.clone(), "GET", WORKAROUND_URI, b"");
        assert_eq!(accepted.status(), StatusCode::OK);
        assert_eq!(accepted.headers()[CONTENT_TYPE], HTML_CONTENT_TYPE);
        assert_eq!(
            accepted.headers()[HeaderName::from_static("cache-control")],
            NO_STORE
        );
        assert_eq!(
            accepted.headers()[HeaderName::from_static("content-security-policy")],
            CSP
        );
        assert_eq!(accepted.body().as_ref(), live.as_slice());

        let rejected = build_owned_response(live, "GET", "https://pulse-home.localhost/?q=1", b"");
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert_eq!(rejected.body().as_ref(), REJECTED_BODY);
    }

    #[test]
    fn inject_theme_css_inserts_style_before_head_close() {
        let html = b"<!doctype html><html><head><title>x</title></head><body>ok</body></html>";
        let out = inject_theme_css(html, ":root{--red:#22d3ee;}");
        let text = std::str::from_utf8(&out).expect("valid utf-8");
        assert!(text.contains("<style id=\"pulse-theme\">:root{--red:#22d3ee;}</style></head>"));
        assert_eq!(inject_theme_css(html, ""), html);
    }

    #[test]
    fn themed_response_preserves_guard_and_headers() {
        let html = b"<!doctype html><html><head><title>x</title></head><body>ok</body></html>";
        let accepted =
            build_themed_response(html, ":root{--red:#22d3ee;}", "GET", WORKAROUND_URI, b"");
        assert_eq!(accepted.status(), StatusCode::OK);
        assert_eq!(accepted.headers()[CONTENT_TYPE], HTML_CONTENT_TYPE);
        assert_eq!(
            accepted.headers()[HeaderName::from_static("content-security-policy")],
            CSP
        );
        let body = std::str::from_utf8(accepted.body().as_ref()).expect("valid utf-8");
        assert!(body.contains("--red:#22d3ee;"));

        let rejected = build_themed_response(
            html,
            ":root{--red:#22d3ee;}",
            "GET",
            "https://pulse-home.localhost/other",
            b"",
        );
        assert_eq!(rejected.status(), StatusCode::FORBIDDEN);
        assert_eq!(rejected.body().as_ref(), REJECTED_BODY);
    }

    #[test]
    fn speed_dial_escapes_html_caps_at_twelve_and_handles_empty() {
        let no_icons = HashMap::new();
        let empty = render_speed_dial_html(&[], &no_icons);
        assert!(empty.contains("dial-add-card"));
        assert!(empty.contains(ADD_SHORTCUT_ACTION_URI));

        let xss = Bookmark {
            url: "https://example.com/".to_string(),
            title: "<script>alert(\"x\")</script> & 'hi'".to_string(),
            folder: None,
        };
        let html = render_speed_dial_html(&[xss], &no_icons);
        assert!(!html.contains("<script>"));
        assert!(
            html.contains("&lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;hi&#39;")
        );

        let many: Vec<Bookmark> = (0..16)
            .map(|i| Bookmark {
                url: format!("https://site{i}.example/"),
                title: format!("Site {i}"),
                folder: None,
            })
            .collect();
        let grid = render_speed_dial_html(&many, &no_icons);
        assert_eq!(grid.matches("class=\"dial-card\"").count(), 12);
        assert_eq!(grid.matches("dial-add-card").count(), 1);

        let template =
            b"<!doctype html><html><head></head><body><!-- PULSE_SPEED_DIAL --></body></html>";
        let resp = build_start_page_response(
            template,
            ":root{--red:#22d3ee;}",
            &grid,
            "GET",
            WORKAROUND_URI,
            b"",
        );
        assert_eq!(resp.status(), StatusCode::OK);
        let body = std::str::from_utf8(resp.body().as_ref()).expect("utf-8");
        assert!(body.contains("--red:#22d3ee;"));
        assert!(body.contains("dial-grid"));
        assert!(!body.contains("PULSE_SPEED_DIAL"));
    }

    #[test]
    fn speed_dial_renders_only_safe_png_data_uri_favicons() {
        let safe_png = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let mut favicons = HashMap::new();
        favicons.insert("youtube.com".to_string(), safe_png.to_string());
        favicons.insert(
            "svg.example".to_string(),
            "data:image/svg+xml;base64,PHN2Zz4=".to_string(),
        );
        favicons.insert(
            "remote.example".to_string(),
            "https://evil.example/icon.png".to_string(),
        );
        favicons.insert(
            "quote.example".to_string(),
            "data:image/png;base64,abc\"onerror=alert(1)".to_string(),
        );
        let oversized = format!(
            "data:image/png;base64,{}",
            "A".repeat(MAX_PNG_DATA_URI_BYTES)
        );
        favicons.insert("big.example".to_string(), oversized);

        let bookmarks = vec![
            Bookmark {
                url: "https://www.youtube.com/".to_string(),
                title: "YouTube".to_string(),
                folder: None,
            },
            Bookmark {
                url: "https://svg.example/".to_string(),
                title: "Svg".to_string(),
                folder: None,
            },
            Bookmark {
                url: "https://remote.example/".to_string(),
                title: "Remote".to_string(),
                folder: None,
            },
            Bookmark {
                url: "https://quote.example/".to_string(),
                title: "Quote".to_string(),
                folder: None,
            },
            Bookmark {
                url: "https://big.example/".to_string(),
                title: "Big".to_string(),
                folder: None,
            },
        ];

        let html = render_speed_dial_html(&bookmarks, &favicons);
        assert_eq!(html.matches("class=\"dial-favicon\"").count(), 1);
        assert!(html.contains(safe_png));
        assert!(!html.contains("svg+xml"));
        assert!(!html.contains("evil.example"));
        assert!(!html.contains("onerror"));
    }

    #[test]
    fn wallpaper_validation_and_widgets_escape_untrusted_text() {
        assert!(is_exact_wallpaper_request(
            "GET",
            WALLPAPER_WORKAROUND_URI,
            b""
        ));
        assert!(is_exact_wallpaper_request(
            "GET",
            WALLPAPER_CANONICAL_URI,
            b""
        ));
        assert!(!is_exact_wallpaper_request(
            "POST",
            WALLPAPER_WORKAROUND_URI,
            b""
        ));
        assert!(!is_exact_wallpaper_request(
            "GET",
            "https://pulse-home.localhost/wallpaper?x=1",
            b""
        ));

        assert_eq!(
            detect_safe_image_mime(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0]),
            Some("image/png")
        );
        assert_eq!(
            detect_safe_image_mime(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(
            detect_safe_image_mime(b"RIFF\x00\x00\x00\x00WEBP"),
            Some("image/webp")
        );
        assert_eq!(detect_safe_image_mime(b"<svg></svg>"), None);

        let widgets = StartPageWidgets {
            show_clock: true,
            show_stats: true,
            show_note: true,
            note_text: "<script>alert(1)</script>".to_string(),
            blocked_total: 42,
            shield_rules: 165_000,
            loaded_tabs: 3,
            sleeping_tabs: 2,
            wallpaper_preset: "nebula",
            has_custom_wallpaper: false,
        };
        let html = render_widgets_html(&widgets);
        assert!(html.contains("clock-gadget"));
        assert!(html.contains("165k rules"));
        assert!(html.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!html.contains("<script>"));
    }

    #[test]
    fn parses_remove_shortcut_index_strictly() {
        assert_eq!(
            parse_remove_shortcut_index("https://pulse-home.localhost/remove-shortcut?i=0"),
            Some(0)
        );
        assert_eq!(
            parse_remove_shortcut_index("https://pulse-home.localhost/remove-shortcut?i=11"),
            Some(11)
        );
        assert_eq!(
            parse_remove_shortcut_index("https://pulse-home.localhost/remove-shortcut?i=12"),
            None
        );
        assert_eq!(
            parse_remove_shortcut_index("https://pulse-home.localhost/remove-shortcut?i=-1"),
            None
        );
        assert_eq!(
            parse_remove_shortcut_index("https://pulse-home.localhost/remove-shortcut?i=abc"),
            None
        );
        assert_eq!(
            parse_remove_shortcut_index("https://example.com/remove-shortcut?i=0"),
            None
        );
        let html = render_speed_dial_html(
            &[Bookmark {
                url: "https://github.com/".to_string(),
                title: "Git<Hub>".to_string(),
                folder: None,
            }],
            &HashMap::new(),
        );
        assert!(html.contains("class=\"dial-tile\""));
        assert!(html.contains("https://pulse-home.localhost/remove-shortcut?i=0"));
        assert!(html.contains("aria-label=\"Remove Git&lt;Hub&gt; shortcut\""));
    }
}
