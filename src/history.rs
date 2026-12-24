//! Local browsing-history persistence for Pulse Browser.
//!
//! History is intentionally opt-in at the application layer: this module stores
//! and validates entries but never observes navigation or records a visit on its
//! own. Callers must decide when a successfully loaded page should be recorded.
//!
//! Entries are stored as a JSON array of `{ "id", "url", "visited_at" }`.
//! URLs are normalized to `http`/`https` without userinfo and without a
//! fragment. The query string is retained because it is part of the address;
//! callers should warn users that recorded addresses can contain search terms
//! or other sensitive data before enabling history.
//!
//! Writes use a sibling temporary file and rename. On ordinary write errors
//! before replacement the previous file is preserved.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use url::Url;

/// Maximum number of history entries retained in one store.
pub const MAX_HISTORY_ENTRIES: usize = 10_000;
/// Maximum size of a history file.
pub const MAX_HISTORY_BYTES: u64 = 1024 * 1024;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// A single history entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    /// Stable identifier used for deletion. Zero is allowed for externally
    /// supplied data, but newly recorded entries use positive identifiers.
    pub id: u64,
    /// Normalized `http`/`https` URL without userinfo or fragment.
    pub url: String,
    /// Caller-supplied visit time, usually Unix epoch seconds.
    pub visited_at: u64,
}

/// An ordered history collection, oldest to newest.
///
/// `next_id` is a persisted watermark. It is never decremented, so deleting or
/// clearing entries cannot cause a later visit to reuse an old identifier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "HistoryWire", from = "HistoryWire")]
pub struct History {
    /// Ordered history entries. Non-consecutive duplicate URLs are allowed.
    entries: Vec<HistoryEntry>,
    /// Next identifier to allocate. `None` means the id space is exhausted.
    next_id: Option<u64>,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum HistoryWire {
    Tagged {
        entries: Vec<HistoryEntry>,
        #[serde(default)]
        next_id: Option<u64>,
    },
    Legacy(Vec<HistoryEntry>),
}

impl From<HistoryWire> for History {
    fn from(wire: HistoryWire) -> Self {
        let (entries, next_id) = match wire {
            HistoryWire::Tagged { entries, next_id } => (entries, next_id),
            HistoryWire::Legacy(entries) => (entries, None),
        };
        let mut history = History { entries, next_id };
        history.ensure_next_id();
        history
    }
}

impl From<History> for HistoryWire {
    fn from(history: History) -> Self {
        HistoryWire::Tagged {
            entries: history.entries,
            next_id: history.next_id,
        }
    }
}

impl Default for History {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            next_id: Some(1),
        }
    }
}

impl History {
    /// Creates an empty history.
    pub fn new() -> Self {
        Self::default()
    }

    fn ensure_next_id(&mut self) {
        if self.next_id == Some(0) {
            return;
        }
        let required = match self.entries.iter().map(|entry| entry.id).max() {
            None => Some(1),
            Some(u64::MAX) => None,
            Some(id) => Some(id + 1),
        };
        match (self.next_id, required) {
            (None, None) | (Some(_), None) => self.next_id = Some(0),
            (None, Some(required)) => self.next_id = Some(required),
            (Some(current), Some(required)) if current == 0 || current < required => {
                self.next_id = Some(required);
            }
            _ => {}
        }
    }

    /// Builds a history from raw entries, validating and normalizing URLs.
    pub fn from_entries(entries: Vec<HistoryEntry>) -> Result<Self, HistoryError> {
        let mut history = Self::new();
        let mut ids = HashSet::new();
        for entry in entries {
            if !ids.insert(entry.id) {
                return Err(HistoryError::Invalid(
                    "duplicate history entry id".to_string(),
                ));
            }
            let url = validate_history_url(&entry.url)
                .ok_or_else(|| HistoryError::Invalid("invalid history URL".to_string()))?;
            if history.entries.len() >= MAX_HISTORY_ENTRIES {
                return Err(HistoryError::Invalid(
                    "too many history entries".to_string(),
                ));
            }
            history.entries.push(HistoryEntry {
                id: entry.id,
                url,
                visited_at: entry.visited_at,
            });
        }
        history.ensure_next_id();
        Ok(history)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, HistoryEntry> {
        self.entries.iter()
    }

    pub fn as_slice(&self) -> &[HistoryEntry] {
        &self.entries
    }

    pub fn into_vec(self) -> Vec<HistoryEntry> {
        self.entries
    }

    /// Borrows the ordered entries.
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }

    /// Returns the persisted id watermark, if one has been established.
    pub fn next_id(&self) -> Option<u64> {
        self.next_id
    }

    pub fn contains_id(&self, id: u64) -> bool {
        self.entries.iter().any(|entry| entry.id == id)
    }

    /// Records a visit. Returns `Ok(true)` when a new entry is added and
    /// `Ok(false)` when it is consecutive with the last entry and therefore
    /// deduplicated. An error is returned for an invalid URL or a full store.
    pub fn record(&mut self, url: &str, visited_at: u64) -> Result<bool, HistoryError> {
        self.ensure_next_id();
        let url = validate_history_url(url)
            .ok_or_else(|| HistoryError::Invalid("invalid history URL".to_string()))?;
        if let Some(last) = self.entries.last()
            && last.url == url
        {
            return Ok(false);
        }
        if self.entries.len() >= MAX_HISTORY_ENTRIES {
            return Err(HistoryError::Invalid(
                "too many history entries".to_string(),
            ));
        }
        let id = match self.next_id {
            Some(0) | None => {
                return Err(HistoryError::Invalid(
                    "history id space exhausted".to_string(),
                ));
            }
            Some(id) => id,
        };
        self.next_id = Some(
            id.checked_add(1)
                .ok_or_else(|| HistoryError::Invalid("history id space exhausted".to_string()))?,
        );
        self.entries.push(HistoryEntry {
            id,
            url,
            visited_at,
        });
        Ok(true)
    }

    /// Removes the first entry with the given id.
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|entry| entry.id != id);
        self.entries.len() != before
    }

    /// Removes all entries.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Loads history from `path`.
    pub fn load<P: AsRef<Path>>(path: P) -> Result<Self, HistoryError> {
        load_history(path)
    }

    /// Saves history to `path`.
    pub fn save<P: AsRef<Path>>(&self, path: P) -> Result<(), HistoryError> {
        save_history(path, self)
    }
}

/// Validates and normalizes `input` as an `http`/`https` URL without userinfo
/// or a fragment. The query string is retained.
pub fn validate_history_url(input: &str) -> Option<String> {
    let mut parsed = Url::parse(input.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    parsed.set_fragment(None);
    Some(parsed.to_string())
}

fn validate_history_watermark(
    entries: &[HistoryEntry],
    next_id: Option<u64>,
) -> Result<(), HistoryError> {
    let max_id = entries.iter().map(|entry| entry.id).max();
    match (next_id, max_id) {
        // Legacy arrays and explicitly derived in-memory state may omit the
        // watermark. Tagged files are rejected for a missing watermark before
        // this function is reached.
        (None, _) => Ok(()),
        // An exhausted watermark is intentionally sticky: clearing entries or
        // deleting the entry that reached u64::MAX must not make the store
        // reusable.
        (Some(0), _) => Ok(()),
        (Some(next), Some(max)) if next <= max => Err(HistoryError::Invalid(
            "history id watermark does not advance past existing ids".to_string(),
        )),
        (Some(_), Some(u64::MAX)) => Err(HistoryError::Invalid(
            "history id space is exhausted".to_string(),
        )),
        (Some(_), _) => Ok(()),
    }
}

#[derive(Debug)]
pub enum HistoryError {
    /// Filesystem failure.
    Io(std::io::Error),
    /// Malformed or schema-incompatible JSON.
    Json(serde_json::Error),
    /// Invalid history data.
    Invalid(String),
}

impl std::fmt::Display for HistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HistoryError::Io(error) => write!(f, "history I/O error: {error}"),
            HistoryError::Json(error) => write!(f, "history JSON error: {error}"),
            HistoryError::Invalid(message) => write!(f, "invalid history: {message}"),
        }
    }
}

impl std::error::Error for HistoryError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            HistoryError::Io(error) => Some(error),
            HistoryError::Json(error) => Some(error),
            HistoryError::Invalid(_) => None,
        }
    }
}

impl From<std::io::Error> for HistoryError {
    fn from(error: std::io::Error) -> Self {
        HistoryError::Io(error)
    }
}

impl From<serde_json::Error> for HistoryError {
    fn from(error: serde_json::Error) -> Self {
        HistoryError::Json(error)
    }
}

/// Loads history from `path`.
pub fn load_history<P: AsRef<Path>>(path: P) -> Result<History, HistoryError> {
    let path = path.as_ref();
    let mut data = String::new();
    fs::File::open(path)?
        .take(MAX_HISTORY_BYTES + 1)
        .read_to_string(&mut data)?;
    if data.len() as u64 > MAX_HISTORY_BYTES {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidData, "history file too large").into(),
        );
    }

    let raw: HistoryWire = serde_json::from_str(&data)?;
    let (raw_entries, raw_next_id, legacy) = match raw {
        HistoryWire::Tagged { entries, next_id } => (entries, next_id, false),
        HistoryWire::Legacy(entries) => (entries, None, true),
    };
    if !legacy && raw_next_id.is_none() {
        return Err(HistoryError::Invalid(
            "tagged history requires an explicit id watermark".to_string(),
        ));
    }

    let mut history = History {
        entries: Vec::new(),
        next_id: raw_next_id,
    };
    let mut ids = HashSet::new();
    for entry in raw_entries {
        if !ids.insert(entry.id) {
            return Err(HistoryError::Invalid(
                "duplicate history entry id".to_string(),
            ));
        }
        let url = validate_history_url(&entry.url)
            .ok_or_else(|| HistoryError::Invalid("invalid history URL".to_string()))?;
        if history.entries.len() >= MAX_HISTORY_ENTRIES {
            return Err(HistoryError::Invalid(
                "too many history entries".to_string(),
            ));
        }
        history.entries.push(HistoryEntry {
            id: entry.id,
            url,
            visited_at: entry.visited_at,
        });
    }
    validate_history_watermark(&history.entries, history.next_id)?;
    history.ensure_next_id();
    Ok(history)
}

/// Saves history to `path` without modifying an existing file on validation or
/// write errors before replacement.
pub fn save_history<P: AsRef<Path>>(path: P, history: &History) -> Result<(), HistoryError> {
    if history.next_id.is_none() {
        return Err(HistoryError::Invalid(
            "tagged history requires an explicit id watermark".to_string(),
        ));
    }
    validate_history_watermark(&history.entries, history.next_id)?;
    let mut history = history.clone();
    history.ensure_next_id();
    if history.entries.len() > MAX_HISTORY_ENTRIES {
        return Err(HistoryError::Invalid(
            "too many history entries".to_string(),
        ));
    }
    let mut ids = HashSet::new();
    for entry in &history.entries {
        let url = validate_history_url(&entry.url)
            .ok_or_else(|| HistoryError::Invalid("invalid history URL".to_string()))?;
        if url != entry.url {
            return Err(HistoryError::Invalid(
                "history URL must already be normalized".to_string(),
            ));
        }
        if !ids.insert(entry.id) {
            return Err(HistoryError::Invalid(
                "duplicate history entry id".to_string(),
            ));
        }
    }

    let path = path.as_ref();
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty());
    if let Some(parent) = parent {
        fs::create_dir_all(parent)?;
    }

    let json = serde_json::to_string_pretty(&history)?;
    if json.len() as u64 > MAX_HISTORY_BYTES {
        return Err(
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "history too large").into(),
        );
    }

    let tmp_path = {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "history.json".to_string());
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

    fn unique_temp_path() -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock before epoch")
            .as_nanos();
        let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "pulse_history_{}_{}_{}.json",
            std::process::id(),
            nanos,
            seq
        ))
    }

    #[test]
    fn validates_and_normalizes_urls() {
        assert_eq!(
            validate_history_url(" https://Example.com/Path?q=1#fragment "),
            Some("https://example.com/Path?q=1".to_string())
        );
        assert!(validate_history_url("javascript:alert(1)").is_none());
        assert!(validate_history_url("https://user:pass@example.com/").is_none());
    }

    #[test]
    fn record_dedupes_consecutive_and_assigns_ids() {
        let mut history = History::new();
        assert!(history.record("https://a.example/", 10).unwrap());
        assert!(!history.record("https://a.example/", 20).unwrap());
        assert!(history.record("https://b.example/", 30).unwrap());

        assert_eq!(history.len(), 2);
        assert_eq!(history.as_slice()[0].id, 1);
        assert_eq!(history.as_slice()[1].id, 2);
        assert_eq!(history.as_slice()[0].visited_at, 10);
        assert_eq!(history.as_slice()[1].visited_at, 30);
    }

    #[test]
    fn record_rejects_invalid_and_full_store() {
        let mut history = History::new();
        assert!(matches!(
            history.record("ftp://example.com/", 1),
            Err(HistoryError::Invalid(_))
        ));

        for index in 0..MAX_HISTORY_ENTRIES {
            assert!(
                history
                    .record(&format!("https://example.com/{index}/"), index as u64)
                    .unwrap()
            );
        }
        assert!(matches!(
            history.record("https://example.com/new/", 1),
            Err(HistoryError::Invalid(_))
        ));
        assert_eq!(history.len(), MAX_HISTORY_ENTRIES);
    }

    #[test]
    fn round_trip_preserves_order_and_ids() {
        let path = unique_temp_path();
        let mut original = History::new();
        original.record("https://a.example/", 10).unwrap();
        original.record("https://b.example/", 20).unwrap();

        save_history(&path, &original).expect("save");
        let loaded = load_history(&path).expect("load");
        assert_eq!(loaded, original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_rejects_invalid_and_consecutive_duplicates() {
        let path = unique_temp_path();
        let original = r#"[
            {"id":1,"url":"https://valid.example/","visited_at":1},
            {"id":2,"url":"javascript:alert(1)","visited_at":2},
            {"id":3,"url":"https://second.example/","visited_at":3}
        ]"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(load_history(&path), Err(HistoryError::Invalid(_))));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn load_accepts_adjacent_duplicates_after_removal() {
        let path = unique_temp_path();
        let original = r#"[
            {"id":1,"url":"https://example.com/","visited_at":1},
            {"id":2,"url":"HTTPS://EXAMPLE.COM/","visited_at":2}
        ]"#;
        fs::write(&path, original).expect("write");

        let loaded = load_history(&path).expect("load");
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded.as_slice()[0].url, "https://example.com/");
        assert_eq!(loaded.as_slice()[1].url, "https://example.com/");
        assert_eq!(loaded.next_id(), Some(3));

        fs::remove_file(&path).ok();
    }

    #[test]
    fn malformed_load_preserves_existing_file() {
        let path = unique_temp_path();
        let original = History::new();
        save_history(&path, &original).expect("save");
        fs::write(&path, "{ not valid json").expect("write");

        assert!(matches!(load_history(&path), Err(HistoryError::Json(_))));
        assert_eq!(fs::read_to_string(&path).expect("read"), "{ not valid json");

        fs::remove_file(&path).ok();
    }

    #[test]
    fn invalid_save_preserves_existing_file() {
        let path = unique_temp_path();
        let original = History::from_entries(vec![HistoryEntry {
            id: 1,
            url: "https://first.example/".to_string(),
            visited_at: 1,
        }])
        .expect("valid");
        save_history(&path, &original).expect("save");

        let suspicious = History {
            entries: vec![HistoryEntry {
                id: 2,
                url: "javascript:alert(1)".to_string(),
                visited_at: 2,
            }],
            next_id: Some(3),
        };
        assert!(matches!(
            save_history(&path, &suspicious),
            Err(HistoryError::Invalid(_))
        ));
        assert_eq!(load_history(&path).expect("load"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn non_normalized_save_is_rejected() {
        let path = unique_temp_path();
        let original = History::new();
        save_history(&path, &original).expect("save");
        let before = fs::read_to_string(&path).expect("read");

        let suspicious = History {
            entries: vec![HistoryEntry {
                id: 1,
                url: " HTTPS://Example.com/ ".to_string(),
                visited_at: 1,
            }],
            next_id: Some(2),
        };
        assert!(matches!(
            save_history(&path, &suspicious),
            Err(HistoryError::Invalid(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), before);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn oversized_load_is_rejected() {
        let path = unique_temp_path();
        fs::write(&path, vec![b' '; MAX_HISTORY_BYTES as usize + 1]).unwrap();
        assert!(matches!(
            load_history(&path),
            Err(HistoryError::Io(error)) if error.kind() == std::io::ErrorKind::InvalidData
        ));
        fs::remove_file(&path).ok();
    }

    #[test]
    fn remove_and_clear_work() {
        let mut history = History::new();
        history.record("https://a.example/", 1).unwrap();
        let id = history.as_slice()[0].id;
        history.record("https://b.example/", 2).unwrap();

        assert!(history.remove(id));
        assert!(!history.remove(id));
        assert_eq!(history.len(), 1);
        assert_eq!(history.as_slice()[0].url, "https://b.example/");

        history.clear();
        assert!(history.is_empty());
    }

    #[test]
    fn remove_middle_leaves_adjacent_duplicates_and_round_trips() {
        let mut history = History::new();
        history.record("https://a.example/", 1).unwrap();
        let middle_id = {
            history.record("https://b.example/", 2).unwrap();
            history.as_slice()[1].id
        };
        history.record("https://a.example/", 3).unwrap();

        assert_eq!(history.len(), 3);
        assert!(history.remove(middle_id));
        assert_eq!(history.len(), 2);
        assert_eq!(
            history
                .as_slice()
                .iter()
                .map(|entry| entry.url.as_str())
                .collect::<Vec<_>>(),
            vec!["https://a.example/", "https://a.example/"]
        );

        let path = unique_temp_path();
        save_history(&path, &history).expect("save");
        let loaded = load_history(&path).expect("load");
        assert_eq!(loaded, history);
        assert_eq!(loaded.next_id(), history.next_id());

        let new_id = history.as_slice().last().unwrap().id + 1;
        assert!(history.record("https://c.example/", 4).unwrap());
        assert_eq!(history.as_slice().last().unwrap().id, new_id);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn clear_does_not_reuse_ids() {
        let mut history = History::new();
        history.record("https://a.example/", 1).unwrap();
        history.record("https://b.example/", 2).unwrap();
        let next_id = history.next_id();
        history.clear();
        assert!(history.is_empty());
        assert_eq!(history.next_id(), next_id);
        assert!(history.record("https://c.example/", 3).unwrap());
        assert!(history.as_slice()[0].id >= 3);
    }

    #[test]
    fn id_space_exhaustion_is_reported() {
        let mut history = History::from_entries(vec![HistoryEntry {
            id: u64::MAX,
            url: "https://example.com/".to_string(),
            visited_at: 1,
        }])
        .expect("valid");
        assert_eq!(history.next_id(), Some(0));
        assert!(matches!(
            history.record("https://example.org/", 2),
            Err(HistoryError::Invalid(_))
        ));
        assert_eq!(history.len(), 1);

        history.remove(u64::MAX);
        history.clear();
        assert!(matches!(
            history.record("https://example.org/", 3),
            Err(HistoryError::Invalid(_))
        ));
    }

    #[test]
    fn watermark_survives_clear_and_reload() {
        let path = unique_temp_path();
        let mut history = History::new();
        history.record("https://a.example/", 1).unwrap();
        history.record("https://b.example/", 2).unwrap();
        let watermark = history.next_id();
        history.clear();

        save_history(&path, &history).expect("save");
        let mut loaded = load_history(&path).expect("load");
        assert!(loaded.is_empty());
        assert_eq!(loaded.next_id(), watermark);
        assert!(loaded.record("https://c.example/", 3).unwrap());
        assert_eq!(loaded.as_slice()[0].id, watermark.unwrap());

        fs::remove_file(&path).ok();
    }

    #[test]
    fn deleting_newest_preserves_watermark_across_reload() {
        let path = unique_temp_path();
        let mut history = History::new();
        history.record("https://a.example/", 1).unwrap();
        history.record("https://b.example/", 2).unwrap();
        let newest_id = history.as_slice()[1].id;
        assert!(history.remove(newest_id));

        save_history(&path, &history).expect("save");
        let mut loaded = load_history(&path).expect("load");
        assert_eq!(loaded.len(), 1);
        assert!(loaded.record("https://c.example/", 3).unwrap());
        assert_eq!(loaded.as_slice()[1].id, newest_id + 1);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn exhausted_watermark_survives_reload() {
        let path = unique_temp_path();
        let history = History::from_entries(vec![HistoryEntry {
            id: u64::MAX,
            url: "https://example.com/".to_string(),
            visited_at: 1,
        }])
        .expect("valid");
        save_history(&path, &history).expect("save");

        let mut loaded = load_history(&path).expect("load");
        assert_eq!(loaded.next_id(), Some(0));
        assert!(matches!(
            loaded.record("https://example.org/", 2),
            Err(HistoryError::Invalid(_))
        ));

        fs::remove_file(&path).ok();
    }

    #[test]
    fn malformed_watermark_fails_closed_and_preserves_file() {
        let path = unique_temp_path();
        let original =
            r#"{"entries":[{"id":5,"url":"https://example.com/","visited_at":1}],"next_id":3}"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(load_history(&path), Err(HistoryError::Invalid(_))));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn exhausted_watermark_is_preserved_even_with_available_ids() {
        let path = unique_temp_path();
        let original =
            r#"{"entries":[{"id":1,"url":"https://example.com/","visited_at":1}],"next_id":0}"#;
        fs::write(&path, original).expect("write");

        let mut loaded = load_history(&path).expect("load");
        assert_eq!(loaded.next_id(), Some(0));
        assert!(matches!(
            loaded.record("https://example.org/", 2),
            Err(HistoryError::Invalid(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn tagged_missing_watermark_is_rejected() {
        let path = unique_temp_path();
        let original = r#"{"entries":[{"id":1,"url":"https://example.com/","visited_at":1}]}"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(load_history(&path), Err(HistoryError::Invalid(_))));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn tagged_null_watermark_is_rejected() {
        let path = unique_temp_path();
        let original =
            r#"{"entries":[{"id":1,"url":"https://example.com/","visited_at":1}],"next_id":null}"#;
        fs::write(&path, original).expect("write");

        assert!(matches!(load_history(&path), Err(HistoryError::Invalid(_))));
        assert_eq!(fs::read_to_string(&path).expect("read"), original);

        fs::remove_file(&path).ok();
    }

    #[test]
    fn legacy_array_without_watermark_derives_safely() {
        let path = unique_temp_path();
        let original = r#"[{"id":1,"url":"https://example.com/","visited_at":1}]"#;
        fs::write(&path, original).expect("write");

        let loaded = load_history(&path).expect("load");
        assert_eq!(loaded.next_id(), Some(2));

        fs::remove_file(&path).ok();
    }

    #[test]
    fn watermark_survives_removing_max_id_and_reload() {
        let path = unique_temp_path();
        let mut history = History::from_entries(vec![
            HistoryEntry {
                id: 1,
                url: "https://a.example/".to_string(),
                visited_at: 1,
            },
            HistoryEntry {
                id: u64::MAX,
                url: "https://b.example/".to_string(),
                visited_at: 2,
            },
        ])
        .expect("valid");
        assert_eq!(history.next_id(), Some(0));
        assert!(history.remove(u64::MAX));

        save_history(&path, &history).expect("save");
        let mut loaded = load_history(&path).expect("load");
        assert_eq!(loaded.next_id(), Some(0));
        assert!(matches!(
            loaded.record("https://c.example/", 3),
            Err(HistoryError::Invalid(_))
        ));

        fs::remove_file(&path).ok();
    }

    #[test]
    fn save_creates_parent_directories() {
        let dir = unique_temp_path().with_extension("");
        let path = dir.join("nested").join("history.json");
        let history = History::new();
        save_history(&path, &history).expect("save");
        assert!(path.exists());
        assert_eq!(load_history(&path).expect("load"), history);

        fs::remove_file(&path).ok();
        fs::remove_dir(dir.join("nested")).ok();
        fs::remove_dir(&dir).ok();
    }

    #[test]
    fn from_entries_normalizes_and_rejects_duplicates() {
        let history = History::from_entries(vec![HistoryEntry {
            id: 1,
            url: " HTTPS://Example.com/Path?q=1#fragment ".to_string(),
            visited_at: 1,
        }])
        .expect("valid");
        assert_eq!(history.len(), 1);
        assert_eq!(history.as_slice()[0].url, "https://example.com/Path?q=1");

        let duplicate = History::from_entries(vec![
            HistoryEntry {
                id: 1,
                url: "https://example.com/".to_string(),
                visited_at: 1,
            },
            HistoryEntry {
                id: 1,
                url: "https://example.org/".to_string(),
                visited_at: 2,
            },
        ]);
        assert!(matches!(duplicate, Err(HistoryError::Invalid(_))));
    }

    #[test]
    fn load_handles_ten_thousand_entries() {
        let path = unique_temp_path();
        let mut json = String::from("[");
        for index in 0..MAX_HISTORY_ENTRIES {
            if index != 0 {
                json.push(',');
            }
            json.push_str(&format!(
                r#"{{"id":{},"url":"https://example.com/{}/","visited_at":{}}}"#,
                index + 1,
                index,
                index
            ));
        }
        json.push(']');
        fs::write(&path, json).expect("write");

        let loaded = load_history(&path).expect("load");
        assert_eq!(loaded.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(loaded.as_slice()[0].url, "https://example.com/0/");
        assert_eq!(
            loaded.as_slice()[MAX_HISTORY_ENTRIES - 1].url,
            format!("https://example.com/{}/", MAX_HISTORY_ENTRIES - 1)
        );

        fs::remove_file(&path).ok();
    }
}
