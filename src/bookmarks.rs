//! Bookmarks persistence for Pulse Browser.
//!
//! Stores an ordered list of bookmarks (`url` + `title`) as JSON. URLs are
//! validated as `http`/`https` without userinfo, both when constructed and when
//! loaded, so tampered files cannot reintroduce privileged schemes.
//!
//! Writes use a sibling temporary file and rename, matching [`crate::session`].
//! On ordinary write errors before replacement the previous file is preserved.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

/// Maximum number of bookmarks retained in one store.
pub const MAX_BOOKMARKS: usize = 10_000;
/// Maximum size of a bookmarks file (8 MiB for up to 10,000 bookmarks + folders).
pub const MAX_BOOKMARKS_BYTES: u64 = 8 * 1024 * 1024;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A single bookmark.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bookmark {
    /// Normalized `http`/`https` URL without userinfo.
    pub url: String,
    /// User-supplied title. May be empty.
    pub title: String,
    /// Optional folder name for organizing bookmarks. Omitted from JSON when `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
}

/// Normalizes an optional bookmark folder path (supports `/`-delimited nested
/// folders, collapses whitespace per segment, max 48 chars/segment, max 8
/// segments, max 240 chars total).
pub fn sanitize_folder(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let mut segments = Vec::new();
    for part in raw.split('/') {
        let collapsed = part.split_whitespace().collect::<Vec<_>>().join(" ");
        if collapsed.is_empty() {
            continue;
        }
        let truncated: String = collapsed.chars().take(48).collect();
        let trimmed = truncated.trim();
        if !trimmed.is_empty() {
            segments.push(trimmed.to_string());
        }
        if segments.len() >= 8 {
            break;
        }
    }
    if segments.is_empty() {
        return None;
    }
    let joined = segments.join("/");
    let capped: String = joined.chars().take(240).collect();
    let final_str = capped.trim().trim_end_matches('/').to_string();
    (!final_str.is_empty()).then_some(final_str)
}

impl Bookmark {
    /// Creates a bookmark after validating `url`.
    pub fn new(url: &str, title: &str) -> Result<Self, BookmarkError> {
        let url = validate_bookmark_url(url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        Ok(Self {
            url,
            title: title.to_string(),
            folder: None,
        })
    }
}

/// An ordered bookmark collection.
///
/// Serialized as a JSON array of `{ "url": ..., "title": ... }` objects.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Bookmarks {
    /// Ordered bookmarks. Duplicate URLs are not permitted.
    pub bookmarks: Vec<Bookmark>,
}

impl Bookmarks {
    /// Creates an empty bookmark collection.
    pub fn new() -> Self {
        Self::default()
    }

    /// Builds a collection from raw bookmarks, validating and de-duplicating URLs.
    pub fn from_bookmarks(bookmarks: Vec<Bookmark>) -> Result<Self, BookmarkError> {
        let mut store = Self::new();
        let mut seen = HashSet::new();
        for bookmark in bookmarks {
            let url = validate_bookmark_url(&bookmark.url)
                .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
            if !seen.insert(url.clone()) {
                return Err(BookmarkError::Invalid("duplicate bookmark URL".to_string()));
            }
            if store.bookmarks.len() >= MAX_BOOKMARKS {
                return Err(BookmarkError::Invalid("too many bookmarks".to_string()));
            }
            store.bookmarks.push(Bookmark {
                url,
                title: bookmark.title,
                folder: sanitize_folder(bookmark.folder.as_deref()),
            });
        }
        Ok(store)
    }

    pub fn len(&self) -> usize {
        self.bookmarks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bookmarks.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Bookmark> {
        self.bookmarks.iter()
    }

    pub fn as_slice(&self) -> &[Bookmark] {
        &self.bookmarks
    }

    pub fn into_vec(self) -> Vec<Bookmark> {
        self.bookmarks
    }

    /// Returns whether `url` (normalized) is already bookmarked.
    pub fn contains_url(&self, url: &str) -> bool {
        validate_bookmark_url(url).is_some_and(|normalized| {
            self.bookmarks
                .iter()
                .any(|bookmark| bookmark.url == normalized)
        })
    }

    /// Adds a bookmark. Returns `Ok(true)` when added, `Ok(false)` when the URL
    /// is already bookmarked, and an error when `url` is invalid.
    pub fn try_add(&mut self, url: &str, title: &str) -> Result<bool, BookmarkError> {
        let url = validate_bookmark_url(url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        if self.bookmarks.iter().any(|bookmark| bookmark.url == url) {
            return Ok(false);
        }
        if self.bookmarks.len() >= MAX_BOOKMARKS {
            return Err(BookmarkError::Invalid("too many bookmarks".to_string()));
        }
        self.bookmarks.push(Bookmark {
            url,
            title: title.to_string(),
            folder: None,
        });
        Ok(true)
    }

    /// Adds a bookmark. Invalid URLs and duplicates are ignored.
    pub fn add(&mut self, url: &str, title: &str) -> bool {
        self.try_add(url, title).unwrap_or(false)
    }

    /// Removes every bookmark with the given URL. Returns whether one was removed.
    pub fn remove(&mut self, url: &str) -> bool {
        let Some(url) = validate_bookmark_url(url) else {
            return false;
        };
        let before = self.bookmarks.len();
        self.bookmarks.retain(|bookmark| bookmark.url != url);
        self.bookmarks.len() != before
    }

    /// Updates the title of an existing bookmark.
    pub fn try_update(&mut self, url: &str, title: &str) -> Result<bool, BookmarkError> {
        let url = validate_bookmark_url(url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        if let Some(bookmark) = self
            .bookmarks
            .iter_mut()
            .find(|bookmark| bookmark.url == url)
        {
            bookmark.title = title.to_string();
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Updates the title and optional folder of an existing bookmark.
    pub fn try_update_details(
        &mut self,
        url: &str,
        title: &str,
        folder: Option<&str>,
    ) -> Result<bool, BookmarkError> {
        let url = validate_bookmark_url(url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        if let Some(bookmark) = self
            .bookmarks
            .iter_mut()
            .find(|bookmark| bookmark.url == url)
        {
            bookmark.title = title.trim().to_string();
            bookmark.folder = sanitize_folder(folder);
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// Updates the title of an existing bookmark. Invalid URLs are ignored.
    pub fn update(&mut self, url: &str, title: &str) -> bool {
        self.try_update(url, title).unwrap_or(false)
    }

    /// Loads bookmarks from `path`.
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self, BookmarkError> {
        load_bookmarks(path)
    }

    /// Saves bookmarks to `path`.
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<(), BookmarkError> {
        save_bookmarks(path, self)
    }
}

/// Validates `input` as an `http`/`https` URL without userinfo.
pub fn validate_bookmark_url(input: &str) -> Option<String> {
    let parsed = Url::parse(input.trim()).ok()?;
    (matches!(parsed.scheme(), "http" | "https")
        && parsed.username().is_empty()
        && parsed.password().is_none())
    .then(|| parsed.to_string())
}

#[derive(Debug)]
pub enum BookmarkError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// Malformed or schema-incompatible JSON.
    Json(serde_json::Error),
    /// Invalid bookmark data.
    Invalid(String),
}

impl std::fmt::Display for BookmarkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BookmarkError::Io(error) => write!(f, "bookmark I/O error: {error}"),
            BookmarkError::Json(error) => write!(f, "bookmark JSON error: {error}"),
            BookmarkError::Invalid(message) => write!(f, "invalid bookmark: {message}"),
        }
    }
}

impl std::error::Error for BookmarkError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            BookmarkError::Io(error) => Some(error),
            BookmarkError::Json(error) => Some(error),
            BookmarkError::Invalid(_) => None,
        }
    }
}

impl From<std::io::Error> for BookmarkError {
    fn from(error: std::io::Error) -> Self {
        BookmarkError::Io(error)
    }
}

impl From<serde_json::Error> for BookmarkError {
    fn from(error: serde_json::Error) -> Self {
        BookmarkError::Json(error)
    }
}

/// Loads bookmarks from `path`.
pub fn load_bookmarks<P: AsRef<Path>>(path: P) -> Result<Bookmarks, BookmarkError> {
    let path = path.as_ref();
    let mut data = String::new();
    fs::File::open(path)?
        .take(MAX_BOOKMARKS_BYTES + 1)
        .read_to_string(&mut data)?;
    if data.len() as u64 > MAX_BOOKMARKS_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "bookmarks file too large",
        )
        .into());
    }

    let raw: Bookmarks = serde_json::from_str(&data)?;
    let mut sanitized = Vec::new();
    let mut seen = HashSet::new();
    for bookmark in raw.bookmarks {
        let url = validate_bookmark_url(&bookmark.url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        if !seen.insert(url.clone()) {
            return Err(BookmarkError::Invalid("duplicate bookmark URL".to_string()));
        }
        if sanitized.len() >= MAX_BOOKMARKS {
            return Err(BookmarkError::Invalid("too many bookmarks".to_string()));
        }
        sanitized.push(Bookmark {
            url,
            title: bookmark.title,
            folder: sanitize_folder(bookmark.folder.as_deref()),
        });
    }
    Ok(Bookmarks {
        bookmarks: sanitized,
    })
}

/// Saves bookmarks to `path` without modifying an existing file on validation or
/// write errors before replacement.
pub fn save_bookmarks<P: AsRef<Path>>(path: P, bookmarks: &Bookmarks) -> Result<(), BookmarkError> {
    if bookmarks.bookmarks.len() > MAX_BOOKMARKS {
        return Err(BookmarkError::Invalid("too many bookmarks".to_string()));
    }
    let mut seen = HashSet::new();
    for bookmark in &bookmarks.bookmarks {
        let normalized = validate_bookmark_url(&bookmark.url)
            .ok_or_else(|| BookmarkError::Invalid("invalid bookmark URL".to_string()))?;
        if normalized != bookmark.url {
            return Err(BookmarkError::Invalid(
                "bookmark URL must already be normalized".to_string(),
            ));
        }
        if !seen.insert(normalized) {
            return Err(BookmarkError::Invalid("duplicate bookmark URL".to_string()));
        }
    }

    let path = path.as_ref();
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(bookmarks)?;
    if json.len() as u64 > MAX_BOOKMARKS_BYTES {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "bookmarks too large").into(),
        );
    }

    let tmp_path = {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "bookmarks.json".to_string());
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

/// Saves a slice of bookmarks using the same bounded atomic write path.
pub fn save_bookmark_list<P: AsRef<Path>>(
    path: P,
    bookmarks: &[Bookmark],
) -> Result<(), BookmarkError> {
    save_bookmarks(
        path,
        &Bookmarks {
            bookmarks: bookmarks.to_vec(),
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_path() -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "pulse_bookmarks_{}_{}_{}.json",
            std::process::id(),
            nanos,
            seq
        ))
    }

    #[test]
    fn validates_urls() {
        assert_eq!(
            validate_bookmark_url(" https://example.com/path?q=1 "),
            Some("https://example.com/path?q=1".to_string())
        );
        assert!(validate_bookmark_url("javascript:alert(1)").is_none());
        assert!(validate_bookmark_url("https://user:pass@example.com/").is_none());
        assert!(Bookmark::new("not-a-url", "title").is_err());
    }

    #[test]
    fn add_is_idempotent_and_ordered() {
        let mut bookmarks = Bookmarks::new();
        assert!(bookmarks.add("https://a.example/", "A"));
        assert!(!bookmarks.add("https://a.example/", "A2"));
        assert!(bookmarks.add("https://b.example/", "B"));
        assert_eq!(
            bookmarks
                .as_slice()
                .iter()
                .map(|b| b.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://a.example/", "https://b.example/"]
        );
        assert_eq!(bookmarks.as_slice()[0].title, "A");
    }

    #[test]
    fn update_and_remove_are_idempotent() {
        let mut bookmarks = Bookmarks::new();
        bookmarks.add("https://a.example/", "A");
        assert!(bookmarks.update("https://a.example/", "Renamed"));
        assert!(!bookmarks.update("https://missing.example/", "Nope"));
        assert_eq!(bookmarks.as_slice()[0].title, "Renamed");
        assert!(bookmarks.remove("https://a.example/"));
        assert!(!bookmarks.remove("https://a.example/"));
        assert!(bookmarks.is_empty());
    }

    #[test]
    fn try_add_rejects_invalid_and_duplicate() {
        let mut bookmarks = Bookmarks::new();
        assert!(matches!(
            bookmarks.try_add("ftp://example.com/", "x"),
            Err(BookmarkError::Invalid(_))
        ));
        bookmarks.add("https://a.example/", "A");
        assert!(!bookmarks.try_add("https://a.example/", "A2").unwrap());
    }

    #[test]
    fn round_trip_preserves_order_and_deduplicates() {
        let path = unique_temp_path();
        let mut original = Bookmarks::new();
        original.add("https://a.example/", "A");
        original.add("https://b.example/", "B");

        save_bookmarks(&path, &original).expect("save");
        let loaded = load_bookmarks(&path).expect("load");
        assert_eq!(loaded, original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_rejects_invalid_and_duplicate_urls() {
        let path = unique_temp_path();
        let original = r#"[
            {"url":"https://valid.example/","title":"valid"},
            {"url":"javascript:alert(1)","title":"bad"},
            {"url":"https://valid.example/","title":"duplicate"},
            {"url":"https://second.example/","title":"second"}
        ]"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(
            load_bookmarks(&path),
            Err(BookmarkError::Invalid(_))
        ));

        // A rejected load must not rewrite or remove the suspicious file.
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_rejects_duplicate_normalized_urls() {
        let path = unique_temp_path();
        let original = r#"[
            {"url":"https://example.com/","title":"first"},
            {"url":"HTTPS://EXAMPLE.COM/","title":"duplicate"}
        ]"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(
            load_bookmarks(&path),
            Err(BookmarkError::Invalid(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn malformed_load_preserves_existing_file() {
        let path = unique_temp_path();
        let original = Bookmarks::new();
        save_bookmarks(&path, &original).expect("save");
        fs::write(&path, "{ not valid json").expect("write");
        assert!(matches!(load_bookmarks(&path), Err(BookmarkError::Json(_))));

        // The malformed content is still there; load did not rewrite or delete it.
        let after = fs::read_to_string(&path).expect("read");
        assert_eq!(after, "{ not valid json");

        fs::remove_file(&path).ok();
    }

    #[test]
    fn invalid_save_preserves_existing_file() {
        let path = unique_temp_path();
        let original = Bookmarks::from_bookmarks(vec![Bookmark {
            url: "https://first.example/".to_string(),
            title: "first".to_string(),
            folder: None,
        }])
        .expect("valid");
        save_bookmarks(&path, &original).expect("save");

        let invalid = Bookmarks {
            bookmarks: vec![Bookmark {
                url: "javascript:alert(1)".to_string(),
                title: "bad".to_string(),
                folder: None,
            }],
        };
        assert!(matches!(
            save_bookmarks(&path, &invalid),
            Err(BookmarkError::Invalid(_))
        ));
        assert_eq!(load_bookmarks(&path).expect("load"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn oversized_load_is_rejected() {
        let path = unique_temp_path();
        fs::write(&path, vec![b' '; MAX_BOOKMARKS_BYTES as usize + 1]).unwrap();
        assert!(matches!(
            load_bookmarks(&path),
            Err(BookmarkError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
        ));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn from_bookmarks_normalizes_urls() {
        let raw = vec![Bookmark {
            url: " HTTPS://Example.com/Path?q=1 ".to_string(),
            title: "first".to_string(),
            folder: None,
        }];

        let store = Bookmarks::from_bookmarks(raw).expect("valid");
        assert_eq!(store.len(), 1);
        assert_eq!(store.as_slice()[0].url, "https://example.com/Path?q=1");
        assert_eq!(store.as_slice()[0].title, "first");
    }

    #[test]
    fn from_bookmarks_rejects_duplicate_normalized_urls() {
        let raw = vec![
            Bookmark {
                url: "https://example.com/".to_string(),
                title: "first".to_string(),
                folder: None,
            },
            Bookmark {
                url: "HTTPS://EXAMPLE.COM/".to_string(),
                title: "duplicate".to_string(),
                folder: None,
            },
        ];

        assert!(matches!(
            Bookmarks::from_bookmarks(raw),
            Err(BookmarkError::Invalid(_))
        ));
    }

    #[test]
    fn duplicate_add_is_idempotent_at_capacity() {
        let mut bookmarks = Bookmarks::new();
        for index in 0..MAX_BOOKMARKS {
            assert!(bookmarks.add(&format!("https://example.com/{index}/"), "bookmark"));
        }

        assert!(
            !bookmarks
                .try_add("https://example.com/0/", "changed")
                .expect("existing URL")
        );
        assert_eq!(bookmarks.as_slice()[0].title, "bookmark");
        assert!(matches!(
            bookmarks.try_add("https://example.com/new/", "bookmark"),
            Err(BookmarkError::Invalid(_))
        ));
        assert_eq!(bookmarks.len(), MAX_BOOKMARKS);
    }

    #[test]
    fn load_handles_ten_thousand_bookmarks() {
        let path = unique_temp_path();
        let mut json = String::from("[");
        for index in 0..MAX_BOOKMARKS {
            if index != 0 {
                json.push(',');
            }
            json.push_str(&format!(
                r#"{{"url":"https://example.com/{index}/","title":"Bookmark {index}"}}"#
            ));
        }
        json.push(']');
        fs::write(&path, json).expect("write");

        let loaded = load_bookmarks(&path).expect("load");
        assert_eq!(loaded.len(), MAX_BOOKMARKS);
        assert_eq!(loaded.as_slice()[0].title, "Bookmark 0");
        assert_eq!(
            loaded.as_slice()[MAX_BOOKMARKS - 1].url,
            format!("https://example.com/{}/", MAX_BOOKMARKS - 1)
        );

        fs::remove_file(&path).ok();
    }

    #[test]
    fn duplicate_save_is_rejected_and_preserves_existing_file() {
        let path = unique_temp_path();
        let original = Bookmarks::from_bookmarks(vec![Bookmark {
            url: "https://first.example/".to_string(),
            title: "first".to_string(),
            folder: None,
        }])
        .expect("valid");
        save_bookmarks(&path, &original).expect("save");
        let before = fs::read_to_string(&path).expect("read");

        let suspicious = Bookmarks {
            bookmarks: vec![
                Bookmark {
                    url: "https://first.example/".to_string(),
                    title: "first".to_string(),
                    folder: None,
                },
                Bookmark {
                    url: "https://first.example/".to_string(),
                    title: "duplicate".to_string(),
                    folder: None,
                },
            ],
        };
        assert!(matches!(
            save_bookmarks(&path, &suspicious),
            Err(BookmarkError::Invalid(_))
        ));

        let after = fs::read_to_string(&path).expect("read");
        assert_eq!(after, before);
        assert_eq!(load_bookmarks(&path).expect("load"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn non_normalized_save_is_rejected_and_preserves_existing_file() {
        let path = unique_temp_path();
        let original = Bookmarks::new();
        save_bookmarks(&path, &original).expect("save");
        let before = fs::read_to_string(&path).expect("read");

        let suspicious = Bookmarks {
            bookmarks: vec![Bookmark {
                url: " HTTPS://Example.com/ ".to_string(),
                title: "title".to_string(),
                folder: None,
            }],
        };
        assert!(matches!(
            save_bookmarks(&path, &suspicious),
            Err(BookmarkError::Invalid(_))
        ));

        let after = fs::read_to_string(&path).expect("read");
        assert_eq!(after, before);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn save_creates_parent_directories() {
        let dir = unique_temp_path().with_extension("");
        let path = dir.join("nested").join("bookmarks.json");
        let bookmarks = Bookmarks::new();
        save_bookmarks(&path, &bookmarks).expect("save");
        assert!(path.exists());
        assert_eq!(load_bookmarks(&path).expect("load"), bookmarks);

        fs::remove_file(&path).ok();
        fs::remove_dir(dir.join("nested")).ok();
        fs::remove_dir(&dir).ok();
    }

    #[test]
    fn folder_sanitization_omission_and_update_details_round_trip() {
        assert_eq!(sanitize_folder(None), None);
        assert_eq!(sanitize_folder(Some("   ")), None);
        assert_eq!(
            sanitize_folder(Some("  Dev   Tools  ")),
            Some("Dev Tools".to_string())
        );
        assert_eq!(
            sanitize_folder(Some("  Importado /  De Google Chrome /  ")),
            Some("Importado/De Google Chrome".to_string())
        );
        assert_eq!(sanitize_folder(Some("///  /  ")), None);

        let path = unique_temp_path();
        let mut store = Bookmarks::new();
        assert!(store.try_add("https://example.com/", "Example").unwrap());
        save_bookmarks(&path, &store).expect("save without folder");
        let raw_no_folder = fs::read_to_string(&path).expect("read");
        assert!(!raw_no_folder.contains("folder"));

        assert!(
            store
                .try_update_details("https://example.com/", "My Site", Some("  Gaming  "))
                .expect("update")
        );
        save_bookmarks(&path, &store).expect("save with folder");
        let reloaded = load_bookmarks(&path).expect("reload");
        assert_eq!(reloaded.as_slice()[0].title, "My Site");
        assert_eq!(reloaded.as_slice()[0].folder.as_deref(), Some("Gaming"));
        fs::remove_file(&path).ok();
    }
}
