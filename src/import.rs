//! Safe, read-only bookmark importer for Chromium-based browsers (Opera GX,
//! Opera, Chrome, Edge, Brave) and Netscape HTML bookmark exports.
//!
//! Only imports validated `http`/`https` bookmarks without userinfo. Never
//! reads cookies, passwords, or encrypted browser databases.

use crate::bookmarks::{Bookmark, MAX_BOOKMARKS, sanitize_folder, validate_bookmark_url};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum bookmark import file size (64 MiB — Opera GX embeds thumbnails).
const MAX_IMPORT_BYTES: u64 = 64 * 1024 * 1024;

/// Supported desktop browser bookmark sources.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BrowserSource {
    OperaGx,
    Opera,
    Chrome,
    Edge,
    Brave,
}

impl BrowserSource {
    pub const fn all() -> &'static [Self] {
        &[
            Self::OperaGx,
            Self::Opera,
            Self::Chrome,
            Self::Edge,
            Self::Brave,
        ]
    }

    pub const fn id(self) -> &'static str {
        match self {
            Self::OperaGx => "opera-gx",
            Self::Opera => "opera",
            Self::Chrome => "chrome",
            Self::Edge => "edge",
            Self::Brave => "brave",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::OperaGx => "Opera GX",
            Self::Opera => "Opera",
            Self::Chrome => "Chrome",
            Self::Edge => "Edge",
            Self::Brave => "Brave",
        }
    }

    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "opera-gx" => Some(Self::OperaGx),
            "opera" => Some(Self::Opera),
            "chrome" => Some(Self::Chrome),
            "edge" => Some(Self::Edge),
            "brave" => Some(Self::Brave),
            _ => None,
        }
    }

    /// Candidate Windows profile paths for this browser's JSON `Bookmarks` file.
    pub fn candidate_bookmarks_paths(self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        match self {
            Self::OperaGx => {
                if let Some(d) = std::env::var_os("APPDATA") {
                    let base = PathBuf::from(d).join(r"Opera Software\Opera GX Stable");
                    paths.push(base.join(r"Default\Bookmarks"));
                    paths.push(base.join("Bookmarks"));
                }
            }
            Self::Opera => {
                if let Some(d) = std::env::var_os("APPDATA") {
                    let base = PathBuf::from(d).join(r"Opera Software\Opera Stable");
                    paths.push(base.join(r"Default\Bookmarks"));
                    paths.push(base.join("Bookmarks"));
                }
            }
            Self::Chrome => {
                if let Some(d) = std::env::var_os("LOCALAPPDATA") {
                    paths.push(PathBuf::from(d).join(r"Google\Chrome\User Data\Default\Bookmarks"));
                }
            }
            Self::Edge => {
                if let Some(d) = std::env::var_os("LOCALAPPDATA") {
                    paths
                        .push(PathBuf::from(d).join(r"Microsoft\Edge\User Data\Default\Bookmarks"));
                }
            }
            Self::Brave => {
                if let Some(d) = std::env::var_os("LOCALAPPDATA") {
                    paths.push(
                        PathBuf::from(d)
                            .join(r"BraveSoftware\Brave-Browser\User Data\Default\Bookmarks"),
                    );
                }
            }
        }
        paths
    }

    /// Standard Windows profile path for this browser's JSON `Bookmarks` file.
    /// Returns the first existing candidate path, or the primary candidate.
    pub fn default_bookmarks_path(self) -> Option<PathBuf> {
        let candidates = self.candidate_bookmarks_paths();
        candidates
            .iter()
            .find(|p| p.is_file())
            .cloned()
            .or_else(|| candidates.into_iter().next())
    }
}

/// Lists browsers whose default `Bookmarks` JSON file exists on this machine.
pub fn detect_installed_browsers() -> Vec<BrowserSource> {
    BrowserSource::all()
        .iter()
        .copied()
        .filter(|source| {
            source
                .candidate_bookmarks_paths()
                .into_iter()
                .any(|p| p.is_file())
        })
        .collect()
}

/// Reads and parses bookmarks from `source`'s default profile path.
pub fn import_from_browser(source: BrowserSource) -> Result<Vec<Bookmark>, String> {
    let path = source
        .default_bookmarks_path()
        .ok_or_else(|| format!("Could not resolve {} profile directory", source.label()))?;
    let file = fs::File::open(&path)
        .map_err(|error| format!("Could not open {} bookmarks: {error}", source.label()))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {} bookmarks: {error}", source.label()))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err(format!("{} bookmarks file is too large", source.label()));
    }
    parse_chromium_bookmarks(&bytes)
}

/// Reads and parses a Netscape `bookmarks.html` export (Firefox or any browser).
pub fn import_from_html_file(path: &Path) -> Result<Vec<Bookmark>, String> {
    let file = fs::File::open(path)
        .map_err(|error| format!("Could not open HTML bookmarks file: {error}"))?;
    let mut bytes = Vec::new();
    file.take(MAX_IMPORT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read HTML bookmarks file: {error}"))?;
    if bytes.len() as u64 > MAX_IMPORT_BYTES {
        return Err("HTML bookmarks file is too large".to_string());
    }
    let html = String::from_utf8_lossy(&bytes);
    Ok(parse_netscape_html_bookmarks(&html))
}

fn is_generic_root_folder_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "bookmarks bar"
            | "bookmarks menu"
            | "bookmarks toolbar"
            | "other bookmarks"
            | "mobile bookmarks"
            | "speed dial"
            | "barra de marcadores"
            | "otros marcadores"
            | "marcadores"
    )
}

/// Parses a Chromium `Bookmarks` JSON document, returning validated unique items
/// with nested folder names preserved.
pub fn parse_chromium_bookmarks(bytes: &[u8]) -> Result<Vec<Bookmark>, String> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid bookmarks JSON: {error}"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(roots) = root.get("roots").and_then(Value::as_object) {
        for (root_key, folder) in roots {
            if matches!(root_key.as_str(), "trash" | "synced_trash") {
                continue;
            }
            collect_chromium_node(folder, 0, None, &mut out, &mut seen);
        }
    }
    Ok(out)
}

fn collect_chromium_node(
    node: &Value,
    depth: usize,
    current_folder: Option<&str>,
    out: &mut Vec<Bookmark>,
    seen: &mut HashSet<String>,
) {
    if out.len() >= MAX_BOOKMARKS {
        return;
    }
    let node_type = node.get("type").and_then(Value::as_str).unwrap_or("");
    if node_type == "url" {
        if let Some(raw_url) = node.get("url").and_then(Value::as_str)
            && let Some(safe_url) = validate_bookmark_url(raw_url)
            && seen.insert(safe_url.clone())
        {
            let title = node
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .chars()
                .take(120)
                .collect::<String>();
            out.push(Bookmark {
                url: safe_url,
                title,
                folder: current_folder.map(str::to_string),
            });
        }
        return;
    }
    let next_folder_owned = if depth >= 1 {
        let seg = node.get("name").and_then(Value::as_str).and_then(|name| {
            if depth == 1 && is_generic_root_folder_name(name) {
                None
            } else {
                sanitize_folder(Some(name))
            }
        });
        match (current_folder, seg) {
            (Some(parent), Some(child)) => sanitize_folder(Some(&format!("{parent}/{child}"))),
            (Some(parent), None) => Some(parent.to_string()),
            (None, Some(child)) => Some(child),
            (None, None) => None,
        }
    } else {
        None
    };
    let next_folder = next_folder_owned.as_deref();
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_chromium_node(child, depth + 1, next_folder, out, seen);
        }
    }
}

/// Parses a standard Netscape `bookmarks.html` export without external crates,
/// preserving `<H3>` folder names across nested `<DL>` blocks.
pub fn parse_netscape_html_bookmarks(html: &str) -> Vec<Bookmark> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;
    let mut folder_stack: Vec<Option<String>> = Vec::new();
    let mut pending_folder: Option<Option<String>> = None;

    while cursor < lower.len() && out.len() < MAX_BOOKMARKS {
        let Some(rel_lt) = lower[cursor..].find('<') else {
            break;
        };
        let tag_start = cursor + rel_lt;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let tag_lower = &lower[tag_start + 1..tag_end];
        cursor = tag_end + 1;

        if tag_lower.starts_with("dl")
            && (tag_lower.len() == 2 || tag_lower.as_bytes()[2].is_ascii_whitespace())
        {
            folder_stack.push(pending_folder.take().flatten());
            continue;
        }
        if tag_lower.starts_with("/dl") {
            let _ = folder_stack.pop();
            pending_folder = None;
            continue;
        }
        if tag_lower.starts_with("h3")
            && (tag_lower.len() == 2 || tag_lower.as_bytes()[2].is_ascii_whitespace())
        {
            if let Some(rel_close) = lower[cursor..].find("</h3>") {
                let raw_name = html[cursor..cursor + rel_close].trim();
                cursor += rel_close + 5;
                let parsed = if is_generic_root_folder_name(raw_name) {
                    None
                } else {
                    sanitize_folder(Some(raw_name))
                };
                pending_folder = Some(parsed);
            }
            continue;
        }
        if tag_lower.starts_with("a ")
            && let Some(rel_close) = lower[cursor..].find("</a>")
        {
            let attrs = &html[tag_start..tag_end];
            let attrs_lower = &lower[tag_start..tag_end];
            let title_start = cursor;
            let title_end = cursor + rel_close;
            cursor = title_end + 4;

            if let Some(href_pos) = attrs_lower.find("href=\"") {
                let value_start = href_pos + 6;
                if let Some(value_rel_end) = attrs[value_start..].find('"') {
                    let raw_url = &attrs[value_start..value_start + value_rel_end];
                    if let Some(safe_url) = validate_bookmark_url(raw_url)
                        && seen.insert(safe_url.clone())
                    {
                        let title = html[title_start..title_end]
                            .trim()
                            .chars()
                            .take(120)
                            .collect::<String>();
                        let joined = folder_stack
                            .iter()
                            .filter_map(|entry| entry.as_deref())
                            .collect::<Vec<_>>()
                            .join("/");
                        let current_folder = sanitize_folder(Some(&joined));
                        out.push(Bookmark {
                            url: safe_url,
                            title,
                            folder: current_folder,
                        });
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_chromium_nested_bookmarks_and_filters_unsafe() {
        let json = br#"{
          "roots": {
            "bookmark_bar": {
              "type": "folder",
              "children": [
                { "type": "url", "name": "Rust", "url": "https://www.rust-lang.org/" },
                { "type": "url", "name": "Dup", "url": "https://www.rust-lang.org/" },
                { "type": "url", "name": "BadJS", "url": "javascript:alert(1)" },
                { "type": "url", "name": "BadFile", "url": "file:///C:/Windows" },
                {
                  "type": "folder",
                  "name": "Importado",
                  "children": [
                    {
                      "type": "folder",
                      "name": "De Google Chrome",
                      "children": [
                        { "type": "url", "name": "Nested", "url": "https://nested.example.com" }
                      ]
                    }
                  ]
                },
                {
                  "type": "folder",
                  "name": "Godot",
                  "children": [
                    { "type": "url", "name": "Example", "url": "https://example.com" }
                  ]
                }
              ]
            }
          }
        }"#;
        let list = parse_chromium_bookmarks(json).expect("valid chromium JSON");
        assert_eq!(list.len(), 3);
        assert_eq!(list[0].title, "Rust");
        assert_eq!(list[0].folder, None);
        assert_eq!(list[1].url, "https://nested.example.com/");
        assert_eq!(
            list[1].folder.as_deref(),
            Some("Importado/De Google Chrome")
        );
        assert_eq!(list[2].url, "https://example.com/");
        assert_eq!(list[2].folder.as_deref(), Some("Godot"));
    }

    #[test]
    fn parses_netscape_html_bookmarks_safely() {
        let html = r#"
          <DL><p>
            <DT><H3>Bookmarks Menu</H3>
            <DL><p>
              <DT><H3>Parent</H3>
              <DL><p>
                <DT><H3>Child</H3>
                <DL><p>
                  <DT><A HREF="https://example.com/">Example</A>
                  <DT><A HREF="javascript:void(0)">Skip</A>
                </DL><p>
              </DL><p>
              <DT><a href="http://localhost:3000/app">Local App</a>
            </DL><p>
          </DL><p>
        "#;
        let list = parse_netscape_html_bookmarks(html);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "Example");
        assert_eq!(list[0].folder.as_deref(), Some("Parent/Child"));
        assert_eq!(list[1].title, "Local App");
        assert_eq!(list[1].folder, None);
    }
}
