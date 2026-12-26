use url::Url;

pub mod bookmarks;
pub mod extensions;
pub mod history;
pub mod import;
pub mod mods;
pub mod preferences;
pub mod session;
pub mod shield;
pub mod site_permissions;
pub mod tab_sleep;
pub mod tabs;

/// Resolve a user's address bar input using DuckDuckGo for search terms,
/// without allowing privileged URL schemes.
pub fn resolve_address(input: &str) -> Option<String> {
    resolve_address_with_engine(input, preferences::SearchEngine::DuckDuckGo)
}

/// Resolve a user's address bar input with the selected search engine,
/// without allowing privileged URL schemes.
pub fn resolve_address_with_engine(
    input: &str,
    engine: preferences::SearchEngine,
) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }

    if input.contains("://") {
        let url = Url::parse(input).ok()?;
        return (matches!(url.scheme(), "http" | "https")
            && url.username().is_empty()
            && url.password().is_none())
        .then(|| url.to_string());
    }
    if input.starts_with("about:") || input.starts_with("javascript:") || input.starts_with("file:")
    {
        return None;
    }
    if !input.chars().any(char::is_whitespace)
        && (input.contains('.') || input.starts_with("localhost"))
    {
        let url = Url::parse(&format!("https://{input}")).ok()?;
        return (url.username().is_empty() && url.password().is_none()).then(|| url.to_string());
    }

    let mut search = Url::parse(engine.search_base_url()).ok()?;
    search
        .query_pairs_mut()
        .append_pair(engine.query_param(), input);
    Some(search.to_string())
}

/// Upgrades remote `http://` URLs to `https://` while leaving loopback and
/// `*.localhost` development/internal addresses untouched.
pub fn upgrade_http_to_https_if_remote(url: &str) -> String {
    let Ok(mut parsed) = Url::parse(url) else {
        return url.to_string();
    };
    if parsed.scheme() != "http" {
        return url.to_string();
    }
    let Some(host) = parsed.host_str() else {
        return url.to_string();
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost"
        || lower == "127.0.0.1"
        || lower == "[::1]"
        || lower.ends_with(".localhost")
    {
        return url.to_string();
    }
    if parsed.set_scheme("https").is_ok() {
        parsed.to_string()
    } else {
        url.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::{preferences::SearchEngine, resolve_address, resolve_address_with_engine};

    #[test]
    fn resolves_search_with_configured_engine() {
        assert_eq!(
            resolve_address_with_engine("rust games", SearchEngine::DuckDuckGo),
            Some("https://duckduckgo.com/?q=rust+games".into())
        );
        assert_eq!(
            resolve_address_with_engine("rust games", SearchEngine::Google),
            Some("https://www.google.com/search?q=rust+games".into())
        );
        assert_eq!(
            resolve_address_with_engine("rust games", SearchEngine::Brave),
            Some("https://search.brave.com/search?q=rust+games".into())
        );
        assert_eq!(
            resolve_address_with_engine("rust games", SearchEngine::Startpage),
            Some("https://www.startpage.com/sp/search?query=rust+games".into())
        );
    }

    #[test]
    fn resolves_https_and_search() {
        assert_eq!(
            resolve_address("example.com"),
            Some("https://example.com/".into())
        );
        assert_eq!(
            resolve_address("http://localhost:3000/a"),
            Some("http://localhost:3000/a".into())
        );
        assert_eq!(
            resolve_address("rust games"),
            Some("https://duckduckgo.com/?q=rust+games".into())
        );
    }

    #[test]
    fn upgrades_remote_http_to_https_and_skips_loopback() {
        use super::upgrade_http_to_https_if_remote;
        assert_eq!(
            upgrade_http_to_https_if_remote("http://example.com/path?a=1"),
            "https://example.com/path?a=1"
        );
        assert_eq!(
            upgrade_http_to_https_if_remote("https://example.com/"),
            "https://example.com/"
        );
        for local in [
            "http://127.0.0.1:18765/",
            "http://localhost:3000/test",
            "http://[::1]:8080/",
            "http://app.localhost/",
        ] {
            assert_eq!(upgrade_http_to_https_if_remote(local), local, "{local}");
        }
    }

    #[test]
    fn rejects_unsafe_or_empty_addresses() {
        for value in [
            "",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "ftp://example.com",
            "https://",
            "https://trusted.example@evil.example",
            "trusted.example@evil.example",
        ] {
            assert_eq!(resolve_address(value), None, "{value}");
        }
    }
}
