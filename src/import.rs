//! Safe, read-only bookmark importer for Chromium-based browsers (Opera GX,
//! Opera, Chrome, Edge, Brave) and Netscape HTML bookmark exports.
//!
//! Only imports validated `http`/`https` bookmarks without userinfo. Never
//! reads cookies, passwords, or encrypted browser databases.

use crate::bookmarks::{Bookmark, MAX_BOOKMARKS, validate_bookmark_url};
use serde_json::Value;
use std::collections::HashSet;
use std::fs;
use std::io::Read;
use std::path::PathBuf;

/// Maximum bookmark import file size (8 MiB).
const MAX_IMPORT_BYTES: u64 = 8 * 1024 * 1024;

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

    /// Standard Windows profile path for this browser's JSON `Bookmarks` file.
    pub fn default_bookmarks_path(self) -> Option<PathBuf> {
        match self {
            Self::OperaGx => std::env::var_os("APPDATA")
                .map(|d| PathBuf::from(d).join(r"Opera Software\Opera GX Stable\Bookmarks")),
            Self::Opera => std::env::var_os("APPDATA")
                .map(|d| PathBuf::from(d).join(r"Opera Software\Opera Stable\Bookmarks")),
            Self::Chrome => std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join(r"Google\Chrome\User Data\Default\Bookmarks")),
            Self::Edge => std::env::var_os("LOCALAPPDATA")
                .map(|d| PathBuf::from(d).join(r"Microsoft\Edge\User Data\Default\Bookmarks")),
            Self::Brave => std::env::var_os("LOCALAPPDATA").map(|d| {
                PathBuf::from(d).join(r"BraveSoftware\Brave-Browser\User Data\Default\Bookmarks")
            }),
        }
    }
}

/// Lists browsers whose default `Bookmarks` JSON file exists on this machine.
pub fn detect_installed_browsers() -> Vec<BrowserSource> {
    BrowserSource::all()
        .iter()
        .copied()
        .filter(|source| source.default_bookmarks_path().is_some_and(|p| p.is_file()))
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

/// Parses a Chromium `Bookmarks` JSON document, returning validated unique items.
pub fn parse_chromium_bookmarks(bytes: &[u8]) -> Result<Vec<Bookmark>, String> {
    let root: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("Invalid bookmarks JSON: {error}"))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    if let Some(roots) = root.get("roots").and_then(Value::as_object) {
        for folder in roots.values() {
            collect_chromium_node(folder, &mut out, &mut seen);
        }
    }
    Ok(out)
}

fn collect_chromium_node(node: &Value, out: &mut Vec<Bookmark>, seen: &mut HashSet<String>) {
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
                folder: None,
            });
        }
        return;
    }
    if let Some(children) = node.get("children").and_then(Value::as_array) {
        for child in children {
            collect_chromium_node(child, out, seen);
        }
    }
}

/// Parses a standard Netscape `bookmarks.html` export without external crates.
pub fn parse_netscape_html_bookmarks(html: &str) -> Vec<Bookmark> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let lower = html.to_ascii_lowercase();
    let mut cursor = 0usize;

    while cursor < lower.len() && out.len() < MAX_BOOKMARKS {
        let Some(rel_start) = lower[cursor..].find("<a ") else {
            break;
        };
        let tag_start = cursor + rel_start;
        let Some(rel_gt) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_gt;
        let attrs = &html[tag_start..tag_end];
        let attrs_lower = &lower[tag_start..tag_end];
        let title_start = tag_end + 1;
        let Some(rel_close) = lower[title_start..].find("</a>") else {
            break;
        };
        let title_end = title_start + rel_close;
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
                    out.push(Bookmark {
                        url: safe_url,
                        title,
                        folder: None,
                    });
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
                  "children": [
                    { "type": "url", "name": "Example", "url": "https://example.com" }
                  ]
                }
              ]
            }
          }
        }"#;
        let list = parse_chromium_bookmarks(json).expect("valid chromium JSON");
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "Rust");
        assert_eq!(list[1].url, "https://example.com/");
    }

    #[test]
    fn parses_netscape_html_bookmarks_safely() {
        let html = r#"
          <DL><p>
            <DT><A HREF="https://example.com/">Example</A>
            <DT><A HREF="javascript:void(0)">Skip</A>
            <DT><a href="http://localhost:3000/app">Local App</a>
          </DL><p>
        "#;
        let list = parse_netscape_html_bookmarks(html);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].title, "Example");
        assert_eq!(list[1].title, "Local App");
    }
}
