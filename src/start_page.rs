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

const CSP: &str = "default-src 'none'; img-src data:; style-src 'unsafe-inline'; form-action 'none'; base-uri 'none'; frame-ancestors 'none'";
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
            format!(
                "<span class=\"dial-monogram\" aria-hidden=\"true\">{}</span>",
                escape_html(&monogram.to_string())
            )
        };
        cards.push_str(&format!(
            "<a class=\"dial-card\" href=\"{}\">{badge}<span class=\"dial-title\">{}</span><span class=\"dial-host\">{}</span></a>",
            escape_html(&safe_url),
            escape_html(raw_title),
            escape_html(clean_host),
        ));
        count += 1;
    }

    if count == 0 {
        return "<p class=\"dial-empty\">Click <strong>&#9734;</strong> in the address bar on any page to pin it to Speed Dial.</p>".to_string();
    }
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

/// Builds a start-page response with both theme CSS variables and static
/// Speed Dial tiles injected, preserving the exact request guard and CSP.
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
        assert!(empty.contains("dial-empty"));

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
}
