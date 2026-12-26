//! Session persistence for Pulse Browser.
//!
//! Stores a list of tab URLs plus the active tab index as JSON at a caller
//! supplied path. URLs are validated as `http`/`https` both when constructed
//! and again on load, so tampered or corrupted files cannot smuggle in
//! privileged schemes (`javascript:`, `file:`, `data:`, ...).
//!
//! # Atomic write limitations
//!
//! [`save_session`] writes to a sibling temp file and then renames it over the
//! destination. On Unix `rename` is atomic. On Windows `std::fs::rename` uses
//! `MoveFileExW` with `MOVEFILE_REPLACE_EXISTING`, which is *best-effort*: it
//! replaces the target but is not guaranteed crash-atomic by the OS. If the
//! process dies between write and rename the old file should remain and a stale
//! `.tmp` file may remain. A crash or power loss during replacement has
//! platform-dependent durability semantics.
//! Cross-volume renames are not supported (temp file is created next to the
//! destination, so this does not apply in practice).

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

/// Default offline start page used when a session has no usable tabs.
/// Canonical `pulse-home://localhost/` is rejected by [`validate_url`] and is
/// never persisted; Wry's https workaround URL is the stored form.
const HOME: &str = "https://pulse-home.localhost/";
const MAX_SESSION_BYTES: u64 = 1024 * 1024;
pub const MAX_TABS: usize = 100;
static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Maps any raw workspace id to one of the four built-in workspace ids.
pub fn sanitize_workspace_id(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gaming" => "gaming",
        "work" => "work",
        "study" => "study",
        _ => "general",
    }
}

/// A persisted browser session: tab URLs, active tab index, and optional workspaces.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    /// Tab URLs. Only `http`/`https` URLs are ever persisted.
    pub tabs: Vec<String>,
    /// Index of the active tab; restored by identity when possible.
    #[serde(default)]
    pub active_index: usize,
    /// Optional workspace id for each tab in `tabs`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tab_workspaces: Vec<String>,
    /// Optional active workspace id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_workspace: Option<String>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    /// Creates a session with a single home tab.
    pub fn new() -> Self {
        Self {
            tabs: vec![HOME.to_string()],
            active_index: 0,
            tab_workspaces: Vec::new(),
            active_workspace: None,
        }
    }

    /// Builds a session from raw URLs, dropping anything that is not a valid
    /// `http`/`https` URL. Falls back to the home tab if all are rejected.
    pub fn from_urls(urls: Vec<String>) -> Self {
        let tabs: Vec<String> = urls.iter().filter_map(|u| validate_url(u)).collect();
        if tabs.is_empty() {
            return Self::new();
        }
        let active_index = tabs.len() - 1;
        Self {
            tabs,
            active_index,
            tab_workspaces: Vec::new(),
            active_workspace: None,
        }
    }

    /// URL of the active tab, falling back to the home page.
    pub fn active_url(&self) -> &str {
        self.tabs
            .get(self.active_index)
            .map_or(HOME, String::as_str)
    }

    /// Appends a tab if the URL is valid, making it active. Returns its index.
    pub fn add_tab(&mut self, url: &str) -> Option<usize> {
        let validated = validate_url(url)?;
        self.tabs.push(validated);
        self.active_index = self.tabs.len() - 1;
        Some(self.active_index)
    }

    /// Removes the tab at `index`. Never leaves the session empty: removing the
    /// last tab resets to the home tab. Returns `false` if `index` is out of range.
    pub fn remove_tab(&mut self, index: usize) -> bool {
        if index >= self.tabs.len() {
            return false;
        }
        self.tabs.remove(index);
        if self.tabs.is_empty() {
            self.tabs.push(HOME.to_string());
            self.active_index = 0;
        } else if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        }
        true
    }

    /// Sets the active tab if `index` is in range.
    pub fn set_active(&mut self, index: usize) -> bool {
        if index < self.tabs.len() {
            self.active_index = index;
            true
        } else {
            false
        }
    }
}

/// Whether raw text addresses the reserved local start-page namespace.
///
/// This runs before `Url::parse`, which would otherwise normalize away an
/// explicit default port (`:443`) or insert a trailing slash and turn a
/// lookalike into the exact trusted home URL.
fn is_reserved_start_namespace(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    if lower.starts_with("pulse-home:")
        || lower.starts_with("http://pulse-home.")
        || lower.starts_with("https://pulse-home.")
    {
        return true;
    }
    let without_scheme = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
        .unwrap_or(&lower);
    let authority = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    // Userinfo must not hide a reserved host (`user@pulse-home.localhost`).
    let host = authority.rsplit('@').next().unwrap_or(authority);
    host.starts_with("pulse-home.")
}

/// Exact trusted home URL. It is the sole reserved-form exception.
fn is_start_page_url(value: &str) -> bool {
    value == HOME
}

/// Validates `input` as an `http`/`https` URL.
/// Returns the normalized URL string, or `None` if invalid or a forbidden scheme.
fn validate_url(input: &str) -> Option<String> {
    let raw = input.trim();
    if is_reserved_start_namespace(raw) && !is_start_page_url(raw) {
        return None;
    }
    let parsed = Url::parse(raw).ok()?;
    let normalized = parsed.to_string();
    // Same exact-host policy after normalization, in case a parser rewrite
    // produced a reserved form that was not literal in the input.
    if is_reserved_start_namespace(&normalized) && !is_start_page_url(&normalized) {
        return None;
    }
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then_some(normalized)
}

/// Errors produced by [`load_session`] and [`save_session`].
#[derive(Debug)]
pub enum SessionError {
    /// Filesystem failure (missing file, permissions, ...).
    Io(std::io::Error),
    /// Malformed or schema-incompatible JSON.
    Json(serde_json::Error),
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SessionError::Io(e) => write!(f, "session I/O error: {e}"),
            SessionError::Json(e) => write!(f, "session JSON error: {e}"),
        }
    }
}

impl std::error::Error for SessionError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            SessionError::Io(e) => Some(e),
            SessionError::Json(e) => Some(e),
        }
    }
}

impl From<std::io::Error> for SessionError {
    fn from(e: std::io::Error) -> Self {
        SessionError::Io(e)
    }
}

impl From<serde_json::Error> for SessionError {
    fn from(e: serde_json::Error) -> Self {
        SessionError::Json(e)
    }
}

/// Loads a session from `path`, re-validating every URL.
///
/// Invalid URLs are dropped, an empty result falls back to the home tab, and
/// the active tab is preserved if valid or otherwise falls back to the first.
/// A missing file or malformed JSON is reported as an error.
pub fn load_session<P: AsRef<Path>>(path: P) -> Result<Session, SessionError> {
    let mut data = String::new();
    fs::File::open(path.as_ref())?
        .take(MAX_SESSION_BYTES + 1)
        .read_to_string(&mut data)?;
    if data.len() as u64 > MAX_SESSION_BYTES {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidData, "session file too large").into(),
        );
    }
    let mut session: Session = serde_json::from_str(&data)?;

    let old_workspaces = std::mem::take(&mut session.tab_workspaces);
    let has_aligned_ws = old_workspaces.len() == session.tabs.len();
    let mut active_index = None;
    let mut tabs = Vec::new();
    let mut tab_workspaces = Vec::new();
    for (index, url) in session.tabs.into_iter().enumerate() {
        if tabs.len() >= MAX_TABS {
            break;
        }
        if let Some(url) = validate_url(&url) {
            if index == session.active_index {
                active_index = Some(tabs.len());
            }
            tabs.push(url);
            if has_aligned_ws {
                tab_workspaces.push(sanitize_workspace_id(&old_workspaces[index]).to_string());
            }
        }
    }
    session.tabs = tabs;
    if session.tabs.is_empty() {
        session.tabs.push(HOME.to_string());
        session.tab_workspaces = Vec::new();
    } else {
        session.tab_workspaces = tab_workspaces;
    }
    session.active_workspace = session
        .active_workspace
        .as_deref()
        .map(|w| sanitize_workspace_id(w).to_string());
    session.active_index = active_index.unwrap_or(0);
    Ok(session)
}

/// Persists `session` to `path` via a temp-file-then-rename write.
///
/// Creates the parent directory if missing. The write is atomic on Unix and
/// best-effort on Windows (see module docs). On ordinary write errors before
/// replacement, the previous file is preserved.
pub fn save_session<P: AsRef<Path>>(path: P, session: &Session) -> Result<(), SessionError> {
    if session.tabs.is_empty()
        || session.tabs.len() > MAX_TABS
        || session.active_index >= session.tabs.len()
        || session.tabs.iter().any(|url| validate_url(url).is_none())
    {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid session").into(),
        );
    }
    let path = path.as_ref();
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(session)?;
    if json.len() as u64 > MAX_SESSION_BYTES {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "session too large").into(),
        );
    }

    // Temp file must live on the same volume as the destination for rename.
    let tmp_path = {
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "session.json".to_string());
        let dir = parent.map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
        dir.join(format!(
            ".{file_name}.{}.{}.tmp",
            std::process::id(),
            TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed)
        ))
    };

    let mut created = false;
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        created = true;
        file.write_all(json.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, path)
    })();
    if result.is_err() && created {
        let _ = fs::remove_file(&tmp_path);
    }
    result?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    /// Unique path under the OS temp dir; no external crates required.
    fn unique_temp_path() -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        let name = format!(
            "pulse_session_{}_{}_{}.json",
            std::process::id(),
            nanos,
            seq
        );
        std::env::temp_dir().join(name)
    }

    #[test]
    fn round_trip_preserves_tabs_and_active_index() {
        let path = unique_temp_path();

        let mut original = Session::new();
        original.add_tab("https://example.com/").unwrap();
        original.add_tab("https://rust-lang.org/").unwrap();
        assert!(original.set_active(1));

        save_session(&path, &original).expect("save");
        let loaded = load_session(&path).expect("load");

        assert_eq!(loaded, original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_discards_invalid_urls_and_clamps_index() {
        let path = unique_temp_path();
        let tampered = r#"{
            "tabs": [
                "https://valid.com/",
                "javascript:alert(1)",
                "ftp://files.example.com/",
                "http://localhost:8080/path",
                "not-a-url",
                "https://another-valid.org/"
            ],
            "active_index": 42
        }"#;
        fs::write(&path, tampered).expect("write");

        let loaded = load_session(&path).expect("load");

        assert_eq!(
            loaded.tabs,
            vec![
                "https://valid.com/".to_string(),
                "http://localhost:8080/path".to_string(),
                "https://another-valid.org/".to_string(),
            ]
        );
        assert_eq!(loaded.active_index, 0);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_all_invalid_tabs_falls_back_to_home() {
        let path = unique_temp_path();
        fs::write(
            &path,
            r#"{"tabs":["javascript:alert(1)"],"active_index":5}"#,
        )
        .expect("write");

        let loaded = load_session(&path).expect("load");

        assert_eq!(loaded.tabs, vec![HOME.to_string()]);
        assert_eq!(loaded.active_index, 0);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_keeps_active_tab_when_earlier_entry_is_invalid() {
        let path = unique_temp_path();
        fs::write(&path, r#"{"tabs":["javascript:bad", "https://first.example/", "https://active.example/"],"active_index":2}"#).unwrap();
        let loaded = load_session(&path).unwrap();
        assert_eq!(loaded.active_index, 1);
        assert_eq!(loaded.active_url(), "https://active.example/");
        fs::remove_file(path).ok();
    }

    #[test]
    fn rejects_oversized_session_file() {
        let path = unique_temp_path();
        fs::write(&path, vec![b' '; MAX_SESSION_BYTES as usize + 1]).unwrap();
        assert!(
            matches!(load_session(&path), Err(SessionError::Io(e)) if e.kind() == std::io::ErrorKind::InvalidData)
        );
        fs::remove_file(path).ok();
    }

    #[test]
    fn invalid_save_keeps_existing_session() {
        let path = unique_temp_path();
        let original = Session::new();
        save_session(&path, &original).unwrap();
        let invalid = Session {
            tabs: vec!["javascript:alert(1)".into()],
            active_index: 0,
            tab_workspaces: Vec::new(),
            active_workspace: None,
        };
        assert!(save_session(&path, &invalid).is_err());
        assert_eq!(load_session(&path).unwrap(), original);
        fs::remove_file(path).ok();
    }

    #[test]
    fn load_malformed_json_returns_json_error() {
        let path = unique_temp_path();
        fs::write(&path, "{ not valid json").expect("write");

        assert!(matches!(load_session(&path), Err(SessionError::Json(_))));

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_missing_file_returns_io_error() {
        let path = unique_temp_path();
        fs::remove_file(&path).ok();

        assert!(matches!(load_session(&path), Err(SessionError::Io(_))));
    }

    #[test]
    fn save_creates_missing_parent_directories() {
        let dir = unique_temp_path().with_extension("");
        let path = dir.join("nested").join("session.json");

        let session = Session::new();
        save_session(&path, &session).expect("save");
        assert!(path.exists());
        assert_eq!(load_session(&path).expect("load"), session);

        fs::remove_file(&path).ok();
        fs::remove_dir(dir.join("nested")).ok();
        fs::remove_dir(&dir).ok();
    }

    #[test]
    fn save_overwrites_existing_file() {
        let path = unique_temp_path();
        let first = Session::from_urls(vec!["https://first.example/".into()]);
        let second = Session::from_urls(vec!["https://second.example/".into()]);

        save_session(&path, &first).expect("save first");
        save_session(&path, &second).expect("save second");

        assert_eq!(load_session(&path).expect("load"), second);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn validate_url_accepts_only_http_schemes() {
        assert!(validate_url("https://example.com").is_some());
        assert!(validate_url(" http://localhost:3000/ ").is_some());
        assert!(validate_url("javascript:alert(1)").is_none());
        assert!(validate_url("file:///etc/passwd").is_none());
        assert!(validate_url("ftp://example.com").is_none());
        assert!(validate_url("data:text/html,<h1>x</h1>").is_none());
        assert!(validate_url("not-a-url").is_none());
        assert!(validate_url("https://").is_none());
    }

    #[test]
    fn reserved_start_namespace_requires_exact_url_before_normalization() {
        assert!(is_start_page_url(HOME));
        assert_eq!(validate_url(HOME), Some(HOME.to_string()));
        assert_eq!(
            validate_url("https://example.com/"),
            Some("https://example.com/".to_string())
        );

        for invalid in [
            "pulse-home://localhost/",
            "https://pulse-home.localhost",
            "https://pulse-home.localhost:443/",
            "http://pulse-home.localhost:80/",
            "https://pulse-home.localhost:8443/",
            "https://pulse-home.localhost/index.html",
            "https://pulse-home.localhost/?q=1",
            "https://pulse-home.localhost/#fragment",
            "https://user@pulse-home.localhost/",
            "https://user:pass@pulse-home.localhost/",
            "HTTPS://PULSE-HOME.LOCALHOST/",
            "https://pulse-home.localhost./",
            "https://pulse-home.localhost.evil.example/",
            "https://pulse-home.localhost@evil.example/",
        ] {
            assert!(validate_url(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn default_session_uses_exact_offline_start_url() {
        let session = Session::new();
        assert_eq!(HOME, "https://pulse-home.localhost/");
        assert_eq!(session.tabs, vec![HOME.to_string()]);
        assert_eq!(session.active_url(), HOME);
    }

    #[test]
    fn canonical_start_scheme_is_never_persisted() {
        assert!(validate_url("pulse-home://localhost/").is_none());
        let path = unique_temp_path();
        fs::write(
            &path,
            r#"{"tabs":["pulse-home://localhost/"],"active_index":0}"#,
        )
        .expect("write");
        let loaded = load_session(&path).expect("load");
        assert_eq!(loaded.tabs, vec![HOME.to_string()]);
        assert_eq!(loaded.active_index, 0);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn save_rejects_non_exact_reserved_urls_and_preserves_existing_file() {
        let path = unique_temp_path();
        let original = Session::new();
        save_session(&path, &original).expect("save original");

        for invalid in [
            "https://pulse-home.localhost:443/",
            "https://pulse-home.localhost/index.html",
            "https://user@pulse-home.localhost/",
            "HTTPS://PULSE-HOME.LOCALHOST/",
            "https://pulse-home.localhost.evil.example/",
        ] {
            let attempt = Session {
                tabs: vec![invalid.to_string()],
                active_index: 0,
                tab_workspaces: Vec::new(),
                active_workspace: None,
            };
            assert!(save_session(&path, &attempt).is_err(), "{invalid}");
            assert_eq!(load_session(&path).expect("load"), original, "{invalid}");
        }

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_drops_non_exact_reserved_forms_and_keeps_legitimate_tabs() {
        let path = unique_temp_path();
        fs::write(
            &path,
            r#"{"tabs":[
                "https://pulse-home.localhost:443/",
                "https://pulse-home.localhost/index.html",
                "https://user@pulse-home.localhost/",
                "HTTPS://PULSE-HOME.LOCALHOST/",
                "https://pulse-home.localhost.evil.example/",
                "https://duckduckgo.com/",
                "https://example.com/path?q=1"
            ],"active_index":5}"#,
        )
        .expect("write");

        let loaded = load_session(&path).expect("load");
        assert_eq!(
            loaded.tabs,
            vec![
                "https://duckduckgo.com/".to_string(),
                "https://example.com/path?q=1".to_string()
            ]
        );
        assert_eq!(loaded.active_index, 0);
        assert_eq!(loaded.active_url(), "https://duckduckgo.com/");
        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_preserves_exact_home_url() {
        let path = unique_temp_path();
        fs::write(&path, format!(r#"{{"tabs":["{HOME}"],"active_index":0}}"#)).expect("write");
        let loaded = load_session(&path).expect("load");
        assert_eq!(loaded.tabs, vec![HOME.to_string()]);
        assert_eq!(loaded.active_url(), HOME);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_preserves_legacy_tabs_without_rewrite() {
        let path = unique_temp_path();
        let legacy = "https://duckduckgo.com/";
        fs::write(
            &path,
            format!(r#"{{"tabs":["{legacy}"],"active_index":0}}"#),
        )
        .expect("write");
        let loaded = load_session(&path).expect("load");
        assert_eq!(loaded.tabs, vec![legacy.to_string()]);
        assert_eq!(loaded.active_url(), legacy);
        assert!(loaded.tab_workspaces.is_empty());
        assert_eq!(loaded.active_workspace, None);
        fs::remove_file(&path).ok();
    }

    #[test]
    fn workspaces_round_trip_and_sanitize_unknown_ids() {
        let path = unique_temp_path();
        let session = Session {
            tabs: vec![
                "https://example.com/".to_string(),
                "https://twitch.tv/".to_string(),
            ],
            active_index: 1,
            tab_workspaces: vec!["work".to_string(), "invalid-ws".to_string()],
            active_workspace: Some("GAMING".to_string()),
        };
        save_session(&path, &session).expect("save");
        let loaded = load_session(&path).expect("load");
        assert_eq!(loaded.tab_workspaces, vec!["work", "general"]);
        assert_eq!(loaded.active_workspace.as_deref(), Some("gaming"));
        fs::remove_file(&path).ok();
    }
}
