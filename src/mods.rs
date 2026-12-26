//! Lightweight native **Pulse Mods** loader and matcher.
//!
//! Each mod lives in its own folder under `%LOCALAPPDATA%\Pulse Browser\mods\<id>\`
//! with a `mod.json` manifest describing optional theme accent override and
//! per-site CSS / JS rules. Strict size limits and path-traversal checks keep
//! mod loading safe and fast.

use std::fs;
use std::io::Read;
use std::path::{Component, Path};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::preferences::validate_hex_color;

pub const MAX_MODS: usize = 64;
pub const MAX_MOD_FILE_BYTES: u64 = 256 * 1024;
pub const MAX_MOD_TOTAL_BYTES: u64 = 1024 * 1024;

fn default_true() -> bool {
    true
}

fn default_version() -> String {
    "1.0.0".to_string()
}

/// On-disk `mod.json` manifest for a Pulse Mod.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PulseModManifest {
    pub id: String,
    pub name: String,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub rules: Vec<ModRuleManifest>,
}

/// A single site rule inside `mod.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModRuleManifest {
    #[serde(default)]
    pub matches: Vec<String>,
    #[serde(default)]
    pub css: String,
    #[serde(default)]
    pub js: String,
    #[serde(default)]
    pub css_file: Option<String>,
    #[serde(default)]
    pub js_file: Option<String>,
}

/// Resolved mod rule ready for injection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledModRule {
    pub matches: Vec<String>,
    pub css: String,
    pub js: String,
}

/// Validated, loaded Pulse Mod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompiledMod {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub accent: Option<String>,
    pub enabled: bool,
    pub rules: Vec<CompiledModRule>,
}

/// Summary view pushed to Settings UI.
#[derive(Debug, Clone, Serialize)]
pub struct ModView {
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub description: String,
    pub accent: Option<String>,
    pub enabled: bool,
    pub rule_count: usize,
}

impl CompiledMod {
    pub fn to_view(&self) -> ModView {
        ModView {
            id: self.id.clone(),
            name: self.name.clone(),
            version: self.version.clone(),
            author: self.author.clone(),
            description: self.description.clone(),
            accent: self.accent.clone(),
            enabled: self.enabled,
            rule_count: self.rules.len(),
        }
    }
}

/// Strictly validates/normalizes a mod id (`[a-z0-9-_]`, 1..=48 chars).
pub fn sanitize_mod_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 48 {
        return None;
    }
    if trimmed
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
    {
        Some(trimmed)
    } else {
        None
    }
}

fn read_capped_file(path: &Path, cap: u64) -> Result<String, String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("Cannot read file: {e}"))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err("Mod assets must be regular files".to_string());
    }
    if meta.len() > cap {
        return Err(format!("Mod file exceeds {} KiB limit", cap / 1024));
    }
    let file = fs::File::open(path).map_err(|e| format!("Cannot open file: {e}"))?;
    let mut bytes = Vec::new();
    file.take(cap + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("Cannot read file: {e}"))?;
    if bytes.len() as u64 > cap {
        return Err(format!("Mod file exceeds {} KiB limit", cap / 1024));
    }
    String::from_utf8(bytes).map_err(|_| "Mod file must be valid UTF-8".to_string())
}

fn resolve_relative_mod_file(mod_dir: &Path, rel: &str) -> Result<String, String> {
    let rel_path = Path::new(rel);
    if rel.trim().is_empty() || rel_path.is_absolute() {
        return Err("Mod asset path must be relative".to_string());
    }
    for comp in rel_path.components() {
        if !matches!(comp, Component::Normal(_)) {
            return Err("Mod asset path cannot traverse directories".to_string());
        }
    }
    let canon_dir = fs::canonicalize(mod_dir).map_err(|e| format!("Invalid mod directory: {e}"))?;
    let joined = mod_dir.join(rel_path);
    let canon_file =
        fs::canonicalize(&joined).map_err(|e| format!("Missing mod file {rel}: {e}"))?;
    if !canon_file.starts_with(&canon_dir) {
        return Err("Mod asset escapes mod directory".to_string());
    }
    read_capped_file(&canon_file, MAX_MOD_FILE_BYTES)
}

/// Loads and validates a single mod directory containing `mod.json`.
pub fn load_mod_from_dir(mod_dir: &Path) -> Result<CompiledMod, String> {
    let manifest_path = mod_dir.join("mod.json");
    let raw = read_capped_file(&manifest_path, MAX_MOD_FILE_BYTES)?;
    let manifest: PulseModManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid mod.json: {e}"))?;
    let id = sanitize_mod_id(&manifest.id)
        .ok_or_else(|| "Mod id must be 1-48 chars of [a-z0-9-_]".to_string())?;
    let name = manifest.name.trim().chars().take(64).collect::<String>();
    if name.is_empty() {
        return Err("Mod name cannot be empty".to_string());
    }
    let accent = match manifest.accent.as_deref().map(str::trim) {
        Some(a) if !a.is_empty() => {
            Some(validate_hex_color(a).ok_or_else(|| "Mod accent must be #RRGGBB".to_string())?)
        }
        _ => None,
    };

    let mut total_bytes = raw.len() as u64;
    let mut rules = Vec::new();
    for rule in manifest.rules.into_iter().take(32) {
        let mut css = rule.css;
        if let Some(css_file) = rule.css_file.as_deref() {
            let content = resolve_relative_mod_file(mod_dir, css_file)?;
            total_bytes += content.len() as u64;
            if !css.is_empty() {
                css.push('\n');
            }
            css.push_str(&content);
        } else {
            total_bytes += css.len() as u64;
        }
        let mut js = rule.js;
        if let Some(js_file) = rule.js_file.as_deref() {
            let content = resolve_relative_mod_file(mod_dir, js_file)?;
            total_bytes += content.len() as u64;
            if !js.is_empty() {
                js.push('\n');
            }
            js.push_str(&content);
        } else {
            total_bytes += js.len() as u64;
        }
        if total_bytes > MAX_MOD_TOTAL_BYTES {
            return Err("Mod exceeds 1 MiB total limit".to_string());
        }
        let matches: Vec<String> = rule
            .matches
            .into_iter()
            .map(|m| m.trim().to_string())
            .filter(|m| !m.is_empty())
            .collect();
        if !matches.is_empty() && (!css.trim().is_empty() || !js.trim().is_empty()) {
            rules.push(CompiledModRule { matches, css, js });
        }
    }

    Ok(CompiledMod {
        id,
        name,
        version: manifest.version.trim().chars().take(24).collect(),
        author: manifest.author.trim().chars().take(64).collect(),
        description: manifest.description.trim().chars().take(200).collect(),
        accent,
        enabled: manifest.enabled,
        rules,
    })
}

/// Scans `mods_dir` and loads all valid Pulse Mods sorted by name.
pub fn load_mods_from_dir(mods_dir: &Path) -> Vec<CompiledMod> {
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return Vec::new();
    };
    let mut mods = Vec::new();
    for entry in entries.flatten() {
        if mods.len() >= MAX_MODS {
            break;
        }
        let path = entry.path();
        if path.is_dir()
            && path.join("mod.json").is_file()
            && let Ok(m) = load_mod_from_dir(&path)
        {
            mods.push(m);
        }
    }
    mods.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    mods
}

/// Simple wildcard matcher supporting `*` across URLs/hosts.
fn wildcard_match(text: &str, pattern: &str) -> bool {
    let t = text.as_bytes();
    let p = pattern.as_bytes();
    let (mut ti, mut pi) = (0usize, 0usize);
    let (mut star, mut match_idx) = (None, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti]) {
            ti += 1;
            pi += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Returns true if `url` is a normal remote `http(s)` page matching `pattern`.
/// Never matches internal `pulse://` or `pulse-home.localhost` pages.
pub fn url_matches_pattern(url: &str, pattern: &str) -> bool {
    let Ok(parsed) = Url::parse(url) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str().map(|h| h.to_ascii_lowercase()) else {
        return false;
    };
    if host == "pulse-home.localhost" || host == "pulse-home.localhost." {
        return false;
    }
    let pat = pattern.trim().to_ascii_lowercase();
    if pat.is_empty() {
        return false;
    }
    if pat == "*" || pat == "<all_urls>" {
        return true;
    }
    if !pat.contains("://") && !pat.contains('/') && !pat.contains('*') {
        return host == pat || host.ends_with(&format!(".{pat}"));
    }
    wildcard_match(&url.to_ascii_lowercase(), &pat)
}

/// Toggles `enabled` in `<mods_dir>/<id>/mod.json`.
pub fn set_mod_enabled(mods_dir: &Path, id: &str, enabled: bool) -> Result<(), String> {
    let id = sanitize_mod_id(id).ok_or_else(|| "Invalid mod id".to_string())?;
    let manifest_path = mods_dir.join(&id).join("mod.json");
    let raw = read_capped_file(&manifest_path, MAX_MOD_FILE_BYTES)?;
    let mut val: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid mod.json: {e}"))?;
    let obj = val
        .as_object_mut()
        .ok_or_else(|| "mod.json must be an object".to_string())?;
    obj.insert("enabled".to_string(), serde_json::Value::Bool(enabled));
    let out = serde_json::to_vec_pretty(&val).map_err(|e| format!("Serialize error: {e}"))?;
    fs::write(&manifest_path, out).map_err(|e| format!("Could not update mod.json: {e}"))
}

/// Copies a validated mod folder into `<mods_dir>/<id>/`.
pub fn install_mod_from_folder(source_dir: &Path, mods_dir: &Path) -> Result<CompiledMod, String> {
    let compiled = load_mod_from_dir(source_dir)?;
    let raw = read_capped_file(&source_dir.join("mod.json"), MAX_MOD_FILE_BYTES)?;
    let manifest: PulseModManifest =
        serde_json::from_str(&raw).map_err(|e| format!("Invalid mod.json: {e}"))?;

    let target_dir = mods_dir.join(&compiled.id);
    let _ = fs::remove_dir_all(&target_dir);
    fs::create_dir_all(&target_dir).map_err(|e| format!("Could not create mod folder: {e}"))?;
    fs::write(target_dir.join("mod.json"), raw.as_bytes())
        .map_err(|e| format!("Could not copy mod.json: {e}"))?;

    for rule in manifest.rules.into_iter().take(32) {
        for rel in [rule.css_file, rule.js_file].into_iter().flatten() {
            let content = resolve_relative_mod_file(source_dir, &rel)?;
            let dest = target_dir.join(&rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("Could not create asset dir: {e}"))?;
            }
            fs::write(&dest, content.as_bytes())
                .map_err(|e| format!("Could not copy asset {rel}: {e}"))?;
        }
    }
    load_mod_from_dir(&target_dir)
}

/// Creates a clean ready-to-customize example mod inside `mods_dir`.
pub fn create_starter_mod(mods_dir: &Path) -> Result<CompiledMod, String> {
    let dir = mods_dir.join("pulse-starter-mod");
    fs::create_dir_all(&dir).map_err(|e| format!("Could not create starter mod folder: {e}"))?;
    let css = "/* Pulse Starter Mod — sleek slim dark scrollbars */\n\
               ::-webkit-scrollbar { width: 8px; height: 8px; }\n\
               ::-webkit-scrollbar-track { background: transparent; }\n\
               ::-webkit-scrollbar-thumb { background: rgba(168, 85, 247, 0.45); border-radius: 999px; }\n\
               ::-webkit-scrollbar-thumb:hover { background: rgba(168, 85, 247, 0.78); }\n";
    let manifest = PulseModManifest {
        id: "pulse-starter-mod".to_string(),
        name: "Pulse Slim Scrollbars".to_string(),
        version: "1.0.0".to_string(),
        author: "Pulse".to_string(),
        description:
            "Example Pulse Mod: slim neon scrollbars on all websites. Edit style.css to customize!"
                .to_string(),
        accent: Some("#a855f7".to_string()),
        enabled: true,
        rules: vec![ModRuleManifest {
            matches: vec!["<all_urls>".to_string()],
            css: String::new(),
            js: String::new(),
            css_file: Some("style.css".to_string()),
            js_file: None,
        }],
    };
    fs::write(dir.join("style.css"), css).map_err(|e| format!("Could not write style.css: {e}"))?;
    let json = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| format!("Could not serialize mod.json: {e}"))?;
    fs::write(dir.join("mod.json"), json).map_err(|e| format!("Could not write mod.json: {e}"))?;
    load_mod_from_dir(&dir)
}

/// Removes an installed Pulse Mod folder by validated id.
pub fn remove_mod(mods_dir: &Path, id: &str) -> Result<(), String> {
    let id = sanitize_mod_id(id).ok_or_else(|| "Invalid mod id".to_string())?;
    let dir = mods_dir.join(&id);
    if !dir.exists() {
        return Ok(());
    }
    fs::remove_dir_all(&dir).map_err(|e| format!("Could not remove mod: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_mod_ids_strictly() {
        assert_eq!(sanitize_mod_id("My-Mod_1"), Some("my-mod_1".to_string()));
        assert_eq!(sanitize_mod_id("../evil"), None);
        assert_eq!(sanitize_mod_id("a/b"), None);
        assert_eq!(sanitize_mod_id(""), None);
    }

    #[test]
    fn url_matching_supports_domains_wildcards_and_blocks_internal() {
        assert!(url_matches_pattern(
            "https://www.youtube.com/watch?v=1",
            "youtube.com"
        ));
        assert!(url_matches_pattern("https://youtube.com/", "youtube.com"));
        assert!(!url_matches_pattern(
            "https://notyoutube.com/",
            "youtube.com"
        ));
        assert!(url_matches_pattern(
            "https://github.com/lenase0077",
            "https://github.com/*"
        ));
        assert!(url_matches_pattern("https://example.com/", "<all_urls>"));
        assert!(!url_matches_pattern(
            "https://pulse-home.localhost/",
            "<all_urls>"
        ));
        assert!(!url_matches_pattern("pulse://localhost/", "*"));
    }

    #[test]
    fn starter_mod_round_trip_toggle_and_remove() {
        let base = std::env::temp_dir().join(format!(
            "pulse-mods-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let created = create_starter_mod(&base).expect("starter mod");
        assert_eq!(created.id, "pulse-starter-mod");
        assert!(created.enabled);
        assert_eq!(created.rules.len(), 1);
        assert!(created.rules[0].css.contains("webkit-scrollbar"));

        set_mod_enabled(&base, "pulse-starter-mod", false).expect("disable");
        let loaded = load_mods_from_dir(&base);
        assert_eq!(loaded.len(), 1);
        assert!(!loaded[0].enabled);

        remove_mod(&base, "pulse-starter-mod").expect("remove");
        assert!(load_mods_from_dir(&base).is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rejects_path_traversal_in_mod_asset() {
        let base = std::env::temp_dir().join(format!("pulse-mods-trav-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let bad =
            r#"{"id":"bad","name":"Bad","rules":[{"matches":["*"],"css_file":"../secret.css"}]}"#;
        fs::write(base.join("mod.json"), bad).unwrap();
        assert!(load_mod_from_dir(&base).is_err());
        let _ = fs::remove_dir_all(&base);
    }
}
