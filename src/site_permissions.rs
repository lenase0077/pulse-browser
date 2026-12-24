//! Per-site permission grants for Pulse Browser.
//!
//! Default policy is strictly fail-closed (DENY). Users can opt in to granting
//! Microphone, Camera, Geolocation, or Notifications for an exact normalized
//! `http`/`https` origin. Persisted atomically to `site_permissions.json`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

/// Maximum size of the persisted site-permissions file.
pub const MAX_SITE_PERMISSIONS_BYTES: u64 = 256 * 1024;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Supported per-site permission kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SitePermission {
    Microphone,
    Camera,
    Geolocation,
    Notifications,
}

impl SitePermission {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "microphone" => Some(Self::Microphone),
            "camera" => Some(Self::Camera),
            "geolocation" => Some(Self::Geolocation),
            "notifications" => Some(Self::Notifications),
            _ => None,
        }
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::Microphone => "microphone",
            Self::Camera => "camera",
            Self::Geolocation => "geolocation",
            Self::Notifications => "notifications",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Microphone => "Microphone",
            Self::Camera => "Camera",
            Self::Geolocation => "Location",
            Self::Notifications => "Notifications",
        }
    }
}

/// Normalizes an `http`/`https` URL without userinfo into an exact origin key
/// (`scheme://host[:port]`). Rejects the internal `pulse-home.localhost` page.
pub fn normalize_origin(raw_url: &str) -> Option<String> {
    let url = Url::parse(raw_url.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "pulse-home.localhost" || host == "pulse-home.localhost." {
        return None;
    }
    match url.port() {
        Some(port) => Some(format!("{}://{host}:{port}", url.scheme())),
        None => Some(format!("{}://{host}", url.scheme())),
    }
}

/// Persisted map of `origin -> granted permissions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SitePermissions {
    #[serde(default)]
    pub grants: BTreeMap<String, Vec<SitePermission>>,
}

impl SitePermissions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_allowed(&self, origin: &str, kind: SitePermission) -> bool {
        self.grants
            .get(origin)
            .is_some_and(|list| list.contains(&kind))
    }

    pub fn grants_for_origin(&self, origin: &str) -> Vec<&'static str> {
        self.grants
            .get(origin)
            .map(|list| list.iter().map(|p| p.id()).collect())
            .unwrap_or_default()
    }

    pub fn set_allowed(
        &mut self,
        origin: &str,
        kind: SitePermission,
        allowed: bool,
    ) -> Result<(), SitePermissionsError> {
        let Some(normalized) = normalize_origin(origin) else {
            return Err(SitePermissionsError::Invalid("invalid origin".to_string()));
        };
        if allowed {
            let entry = self.grants.entry(normalized).or_default();
            if !entry.contains(&kind) {
                entry.push(kind);
                entry.sort();
            }
        } else if let Some(entry) = self.grants.get_mut(&normalized) {
            entry.retain(|item| *item != kind);
            if entry.is_empty() {
                self.grants.remove(&normalized);
            }
        }
        Ok(())
    }

    pub fn load(path: &Path) -> Result<Self, SitePermissionsError> {
        let file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_SITE_PERMISSIONS_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SITE_PERMISSIONS_BYTES {
            return Err(SitePermissionsError::Invalid(
                "site permissions file is too large".to_string(),
            ));
        }
        let parsed: Self = serde_json::from_slice(&bytes)?;
        Ok(parsed)
    }

    pub fn save(&self, path: &Path) -> Result<(), SitePermissionsError> {
        let data = serde_json::to_vec_pretty(self)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("site_permissions.json");
        let seq = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let temp_path = parent.join(format!("{file_name}.tmp-{}-{seq}", std::process::id()));
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)?;
            file.write_all(&data)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temp_path, path)
        })();
        if let Err(error) = write_result {
            let _ = fs::remove_file(&temp_path);
            return Err(SitePermissionsError::Io(error));
        }
        Ok(())
    }
}

#[derive(Debug)]
pub enum SitePermissionsError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for SitePermissionsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "site permissions I/O error: {error}"),
            Self::Json(error) => write!(f, "site permissions JSON error: {error}"),
            Self::Invalid(message) => write!(f, "invalid site permissions: {message}"),
        }
    }
}

impl std::error::Error for SitePermissionsError {}

impl From<std::io::Error> for SitePermissionsError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for SitePermissionsError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::SystemTime;

    fn unique_temp_path(label: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "pulse-site-perms-{label}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn normalize_origin_accepts_http_https_and_rejects_internal_or_userinfo() {
        assert_eq!(
            normalize_origin("https://Example.COM/path?a=1#frag"),
            Some("https://example.com".to_string())
        );
        assert_eq!(
            normalize_origin("http://127.0.0.1:3000/app"),
            Some("http://127.0.0.1:3000".to_string())
        );
        assert_eq!(normalize_origin("https://pulse-home.localhost/"), None);
        assert_eq!(normalize_origin("https://user@example.com/"), None);
        assert_eq!(normalize_origin("javascript:alert(1)"), None);
    }

    #[test]
    fn default_deny_grant_revoke_and_round_trip() {
        let path = unique_temp_path("roundtrip");
        let mut perms = SitePermissions::new();
        assert!(!perms.is_allowed("https://meet.example", SitePermission::Microphone));
        perms
            .set_allowed(
                "https://meet.example/room",
                SitePermission::Microphone,
                true,
            )
            .expect("grant mic");
        perms
            .set_allowed("https://meet.example/room", SitePermission::Camera, true)
            .expect("grant cam");
        perms.save(&path).expect("save");

        let mut loaded = SitePermissions::load(&path).expect("load");
        assert!(loaded.is_allowed("https://meet.example", SitePermission::Microphone));
        assert!(loaded.is_allowed("https://meet.example", SitePermission::Camera));
        assert!(!loaded.is_allowed("https://meet.example", SitePermission::Geolocation));

        loaded
            .set_allowed("https://meet.example", SitePermission::Camera, false)
            .expect("revoke cam");
        assert!(!loaded.is_allowed("https://meet.example", SitePermission::Camera));
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn malformed_file_preserves_contents() {
        let path = unique_temp_path("malformed");
        fs::write(&path, b"{broken").expect("write");
        assert!(matches!(
            SitePermissions::load(&path),
            Err(SitePermissionsError::Json(_))
        ));
        assert_eq!(fs::read(&path).expect("read"), b"{broken");
        let _ = fs::remove_file(&path);
    }
}
