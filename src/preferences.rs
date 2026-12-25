//! Theme and performance preferences persistence for Pulse Browser.
//!
//! Stores user-configurable appearance tokens (theme preset, optional custom
//! accent color, density, accent glow) and background tab sleep timeout as JSON.
//! Writes use a sibling temporary file and atomic rename, matching
//! [`crate::bookmarks`]. On load error the existing file is preserved and
//! writes are disabled.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

/// Maximum size of a preferences file.
pub const MAX_PREFERENCES_BYTES: u64 = 64 * 1024;
/// Allowed background-tab auto-sleep intervals in seconds (`0` disables it).
pub const ALLOWED_SLEEP_SECS: &[u64] = &[0, 300, 900, 1800];
/// Default background-tab auto-sleep timeout (15 minutes).
pub const DEFAULT_SLEEP_SECS: u64 = 900;
/// Default, minimum, and maximum logical widths for the right slide-in drawer.
pub const DEFAULT_DRAWER_WIDTH: u32 = 360;
pub const MIN_DRAWER_WIDTH: u32 = 260;
pub const MAX_DRAWER_WIDTH: u32 = 640;

fn default_drawer_width() -> u32 {
    DEFAULT_DRAWER_WIDTH
}

fn default_true() -> bool {
    true
}

fn default_wallpaper_blur() -> u8 {
    8
}

fn default_wallpaper_dim() -> u8 {
    55
}

/// Built-in and custom Start Page wallpaper modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WallpaperPreset {
    #[default]
    PulseGrid,
    Nebula,
    CyberWave,
    Obsidian,
    Custom,
}

impl WallpaperPreset {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "pulse-grid" => Some(Self::PulseGrid),
            "nebula" => Some(Self::Nebula),
            "cyber-wave" => Some(Self::CyberWave),
            "obsidian" => Some(Self::Obsidian),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::PulseGrid => "pulse-grid",
            Self::Nebula => "nebula",
            Self::CyberWave => "cyber-wave",
            Self::Obsidian => "obsidian",
            Self::Custom => "custom",
        }
    }
}

/// Supported address-bar search engines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SearchEngine {
    #[default]
    DuckDuckGo,
    Google,
    Brave,
    Startpage,
}

impl SearchEngine {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "duckduckgo" => Some(Self::DuckDuckGo),
            "google" => Some(Self::Google),
            "brave" => Some(Self::Brave),
            "startpage" => Some(Self::Startpage),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "duckduckgo",
            Self::Google => "google",
            Self::Brave => "brave",
            Self::Startpage => "startpage",
        }
    }

    pub fn search_base_url(self) -> &'static str {
        match self {
            Self::DuckDuckGo => "https://duckduckgo.com/",
            Self::Google => "https://www.google.com/search",
            Self::Brave => "https://search.brave.com/search",
            Self::Startpage => "https://www.startpage.com/sp/search",
        }
    }

    pub fn query_param(self) -> &'static str {
        match self {
            Self::Startpage => "query",
            Self::DuckDuckGo | Self::Google | Self::Brave => "q",
        }
    }
}

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// Built-in Pulse color presets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreset {
    #[default]
    PulseCrimson,
    CyberCyan,
    NeonViolet,
    ToxicEmerald,
    SolarAmber,
    FrostMinimal,
}

impl ThemePreset {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "pulse-crimson" => Some(Self::PulseCrimson),
            "cyber-cyan" => Some(Self::CyberCyan),
            "neon-violet" => Some(Self::NeonViolet),
            "toxic-emerald" => Some(Self::ToxicEmerald),
            "solar-amber" => Some(Self::SolarAmber),
            "frost-minimal" => Some(Self::FrostMinimal),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::PulseCrimson => "pulse-crimson",
            Self::CyberCyan => "cyber-cyan",
            Self::NeonViolet => "neon-violet",
            Self::ToxicEmerald => "toxic-emerald",
            Self::SolarAmber => "solar-amber",
            Self::FrostMinimal => "frost-minimal",
        }
    }

    fn base_palette(self) -> BasePalette {
        match self {
            Self::PulseCrimson => BasePalette {
                bg: "#08090b",
                steel_1: "#0f1115",
                steel_2: "#151820",
                steel_3: "#1b1f28",
                steel_4: "#252a34",
                steel_5: "#343a46",
                steel_edge: "#596170",
                text: "#f3f5f8",
                text_muted: "#b6beca",
                text_subtle: "#9aa3b2",
                accent: "#ff4d5f",
                accent_hot: "#ff6a78",
                accent_ink: "#140307",
                focus: "#ffe6e9",
            },
            Self::CyberCyan => BasePalette {
                bg: "#070b0f",
                steel_1: "#0c131a",
                steel_2: "#121c26",
                steel_3: "#172430",
                steel_4: "#20303f",
                steel_5: "#2d4254",
                steel_edge: "#4f6d85",
                text: "#eff7fc",
                text_muted: "#aec4d4",
                text_subtle: "#8ea8bc",
                accent: "#22d3ee",
                accent_hot: "#67e8f9",
                accent_ink: "#031518",
                focus: "#cffafe",
            },
            Self::NeonViolet => BasePalette {
                bg: "#09070f",
                steel_1: "#110d1b",
                steel_2: "#181326",
                steel_3: "#201a32",
                steel_4: "#2b2342",
                steel_5: "#3c3159",
                steel_edge: "#625387",
                text: "#f5f2fc",
                text_muted: "#c0b6d6",
                text_subtle: "#a396bf",
                accent: "#a855f7",
                accent_hot: "#c084fc",
                accent_ink: "#130421",
                focus: "#f3e8ff",
            },
            Self::ToxicEmerald => BasePalette {
                bg: "#060b09",
                steel_1: "#0b1411",
                steel_2: "#111e19",
                steel_3: "#162721",
                steel_4: "#1e342c",
                steel_5: "#2b473d",
                steel_edge: "#4d7567",
                text: "#eefbf6",
                text_muted: "#adc9be",
                text_subtle: "#8eaf9f",
                accent: "#10b981",
                accent_hot: "#34d399",
                accent_ink: "#021810",
                focus: "#d1fae5",
            },
            Self::SolarAmber => BasePalette {
                bg: "#0b0906",
                steel_1: "#14100b",
                steel_2: "#1d1810",
                steel_3: "#261f15",
                steel_4: "#332a1d",
                steel_5: "#463a29",
                steel_edge: "#736148",
                text: "#fcf8f0",
                text_muted: "#cfc4b2",
                text_subtle: "#b3a58f",
                accent: "#f59e0b",
                accent_hot: "#fbbf24",
                accent_ink: "#1a0f01",
                focus: "#fef3c7",
            },
            Self::FrostMinimal => BasePalette {
                bg: "#090b0f",
                steel_1: "#11151c",
                steel_2: "#171c26",
                steel_3: "#1e2532",
                steel_4: "#283142",
                steel_5: "#384459",
                steel_edge: "#62738f",
                text: "#f4f7fb",
                text_muted: "#b8c3d4",
                text_subtle: "#98a7bd",
                accent: "#94a3b8",
                accent_hot: "#cbd5e1",
                accent_ink: "#0b0f17",
                focus: "#e2e8f0",
            },
        }
    }
}

/// Chrome layout orientation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LayoutMode {
    #[default]
    Top,
    Sidebar,
}

impl LayoutMode {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "top" => Some(Self::Top),
            "sidebar" => Some(Self::Sidebar),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Sidebar => "sidebar",
        }
    }
}

/// Built-in WebView2 tracking-prevention level for third-party cookies/trackers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TrackingPrevention {
    None,
    #[default]
    Balanced,
    Strict,
}

impl TrackingPrevention {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "none" => Some(Self::None),
            "balanced" => Some(Self::Balanced),
            "strict" => Some(Self::Strict),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Balanced => "balanced",
            Self::Strict => "strict",
        }
    }
}

/// Visual spacing density for browser chrome.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Density {
    #[default]
    Comfortable,
    Compact,
}

impl Density {
    pub fn parse_id(raw: &str) -> Option<Self> {
        match raw.trim() {
            "comfortable" => Some(Self::Comfortable),
            "compact" => Some(Self::Compact),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Comfortable => "comfortable",
            Self::Compact => "compact",
        }
    }
}

struct BasePalette {
    bg: &'static str,
    steel_1: &'static str,
    steel_2: &'static str,
    steel_3: &'static str,
    steel_4: &'static str,
    steel_5: &'static str,
    steel_edge: &'static str,
    text: &'static str,
    text_muted: &'static str,
    text_subtle: &'static str,
    accent: &'static str,
    accent_hot: &'static str,
    accent_ink: &'static str,
    focus: &'static str,
}

/// Fully resolved CSS color palette sent to chrome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ThemePalette {
    pub bg: String,
    pub steel_1: String,
    pub steel_2: String,
    pub steel_3: String,
    pub steel_4: String,
    pub steel_5: String,
    pub steel_edge: String,
    pub text: String,
    pub text_muted: String,
    pub text_subtle: String,
    pub accent: String,
    pub accent_hot: String,
    pub accent_ink: String,
    pub focus: String,
}

/// Persisted appearance and performance settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Preferences {
    pub preset: ThemePreset,
    pub accent_override: Option<String>,
    pub density: Density,
    pub layout: LayoutMode,
    pub glow: bool,
    pub sleep_after_secs: u64,
    pub search_engine: SearchEngine,
    pub shield_enabled: bool,
    pub sounds: bool,
    pub allow_new_tab_links: bool,
    pub allow_downloads: bool,
    pub tracking_prevention: TrackingPrevention,
    pub https_first: bool,
    pub clear_cookies_on_exit: bool,
    #[serde(default = "default_true")]
    pub password_autosave: bool,
    #[serde(default = "default_true")]
    pub remember_history: bool,
    pub show_bookmarks_bar: bool,
    #[serde(default = "default_drawer_width")]
    pub drawer_width: u32,
    #[serde(default)]
    pub wallpaper_preset: WallpaperPreset,
    #[serde(default = "default_wallpaper_blur")]
    pub wallpaper_blur: u8,
    #[serde(default = "default_wallpaper_dim")]
    pub wallpaper_dim: u8,
    #[serde(default = "default_true")]
    pub widget_clock: bool,
    #[serde(default = "default_true")]
    pub widget_stats: bool,
    #[serde(default)]
    pub widget_note: bool,
    #[serde(default)]
    pub widget_note_text: String,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            preset: ThemePreset::PulseCrimson,
            accent_override: None,
            density: Density::Comfortable,
            layout: LayoutMode::Top,
            glow: true,
            sleep_after_secs: DEFAULT_SLEEP_SECS,
            search_engine: SearchEngine::DuckDuckGo,
            shield_enabled: true,
            sounds: false,
            allow_new_tab_links: false,
            allow_downloads: false,
            tracking_prevention: TrackingPrevention::Balanced,
            https_first: true,
            clear_cookies_on_exit: false,
            password_autosave: true,
            remember_history: true,
            show_bookmarks_bar: false,
            drawer_width: DEFAULT_DRAWER_WIDTH,
            wallpaper_preset: WallpaperPreset::PulseGrid,
            wallpaper_blur: default_wallpaper_blur(),
            wallpaper_dim: default_wallpaper_dim(),
            widget_clock: true,
            widget_stats: true,
            widget_note: false,
            widget_note_text: String::new(),
        }
    }
}

/// Strictly validates a `#RRGGBB` ASCII hex color and returns lowercase `#rrggbb`.
pub fn validate_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[0] != b'#' {
        return None;
    }
    if !bytes[1..].iter().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

fn parse_rgb(hex: &str) -> (u8, u8, u8) {
    let r = u8::from_str_radix(&hex[1..3], 16).unwrap_or(0);
    let g = u8::from_str_radix(&hex[3..5], 16).unwrap_or(0);
    let b = u8::from_str_radix(&hex[5..7], 16).unwrap_or(0);
    (r, g, b)
}

fn format_rgb(r: u8, g: u8, b: u8) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn lighten_rgb(rgb: (u8, u8, u8), delta: u8) -> String {
    format_rgb(
        rgb.0.saturating_add(delta),
        rgb.1.saturating_add(delta),
        rgb.2.saturating_add(delta),
    )
}

fn pick_contrast_ink(rgb: (u8, u8, u8)) -> &'static str {
    // Perceived luminance approximation (ITU-R BT.709 integer weights).
    let luminance = u32::from(rgb.0) * 2126 + u32::from(rgb.1) * 7152 + u32::from(rgb.2) * 722;
    if luminance >= 128_000 {
        "#0b0d11"
    } else {
        "#f8fafc"
    }
}

impl Preferences {
    /// Validates and normalizes fields loaded from disk.
    pub fn validate(mut self) -> Result<Self, PreferencesError> {
        if let Some(ref raw) = self.accent_override {
            let normalized = validate_hex_color(raw)
                .ok_or_else(|| PreferencesError::Invalid("invalid accent color".to_string()))?;
            self.accent_override = Some(normalized);
        }
        if !ALLOWED_SLEEP_SECS.contains(&self.sleep_after_secs) {
            return Err(PreferencesError::Invalid(
                "unsupported sleep timeout".to_string(),
            ));
        }
        if !(MIN_DRAWER_WIDTH..=MAX_DRAWER_WIDTH).contains(&self.drawer_width) {
            return Err(PreferencesError::Invalid(
                "drawer_width must be between 260 and 640".to_string(),
            ));
        }
        self.wallpaper_blur = self.wallpaper_blur.min(24);
        self.wallpaper_dim = self.wallpaper_dim.clamp(20, 85);
        if self.widget_note_text.chars().count() > 280 {
            self.widget_note_text = self.widget_note_text.chars().take(280).collect();
        }
        Ok(self)
    }

    /// Loads preferences from `path`, validating size and field domains.
    pub fn load(path: &Path) -> Result<Self, PreferencesError> {
        let file = fs::File::open(path)?;
        let mut bytes = Vec::new();
        file.take(MAX_PREFERENCES_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_PREFERENCES_BYTES {
            return Err(PreferencesError::Invalid(
                "preferences file is too large".to_string(),
            ));
        }
        let parsed: Self = serde_json::from_slice(&bytes)?;
        parsed.validate()
    }

    /// Atomically saves preferences to `path` via a sibling temp file + rename.
    pub fn save(&self, path: &Path) -> Result<(), PreferencesError> {
        let validated = self.clone().validate()?;
        let data = serde_json::to_vec_pretty(&validated)?;
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("preferences.json");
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
            return Err(PreferencesError::Io(error));
        }
        Ok(())
    }

    /// Resolves the full color palette for the active preset + optional override.
    pub fn palette(&self) -> ThemePalette {
        let base = self.preset.base_palette();
        let (accent, accent_hot, accent_ink, focus) = if let Some(override_hex) =
            self.accent_override.as_deref().and_then(validate_hex_color)
        {
            let rgb = parse_rgb(&override_hex);
            (
                override_hex,
                lighten_rgb(rgb, 28),
                pick_contrast_ink(rgb).to_string(),
                lighten_rgb(rgb, 140),
            )
        } else {
            (
                base.accent.to_string(),
                base.accent_hot.to_string(),
                base.accent_ink.to_string(),
                base.focus.to_string(),
            )
        };

        ThemePalette {
            bg: base.bg.to_string(),
            steel_1: base.steel_1.to_string(),
            steel_2: base.steel_2.to_string(),
            steel_3: base.steel_3.to_string(),
            steel_4: base.steel_4.to_string(),
            steel_5: base.steel_5.to_string(),
            steel_edge: base.steel_edge.to_string(),
            text: base.text.to_string(),
            text_muted: base.text_muted.to_string(),
            text_subtle: base.text_subtle.to_string(),
            accent,
            accent_hot,
            accent_ink,
            focus,
        }
    }

    /// Builds a strict, validated CSS custom-property override for `src/start.html`.
    pub fn start_page_css(&self) -> String {
        let p = self.palette();
        let glow_alpha = if self.glow { "0.24" } else { "0" };
        let wp_blur = self.wallpaper_blur.min(24);
        let wp_dim = format!("{:.2}", f32::from(self.wallpaper_dim.clamp(20, 85)) / 100.0);
        format!(
            ":root{{--bg:{};--steel-1:{};--steel-2:{};--steel-3:{};--steel-4:{};--line:{};--line-strong:{};--text:{};--muted:{};--red:{};--accent-hot:{};--focus:{};--glow-alpha:{glow_alpha};--wp-blur:{wp_blur}px;--wp-dim:{wp_dim};}}",
            p.bg,
            p.steel_1,
            p.steel_2,
            p.steel_3,
            p.steel_4,
            p.steel_5,
            p.steel_edge,
            p.text,
            p.text_muted,
            p.accent,
            p.accent_hot,
            p.focus
        )
    }
}

#[derive(Debug)]
pub enum PreferencesError {
    Io(std::io::Error),
    Json(serde_json::Error),
    Invalid(String),
}

impl fmt::Display for PreferencesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "preferences I/O error: {error}"),
            Self::Json(error) => write!(f, "preferences JSON error: {error}"),
            Self::Invalid(message) => write!(f, "invalid preferences: {message}"),
        }
    }
}

impl std::error::Error for PreferencesError {}

impl From<std::io::Error> for PreferencesError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

impl From<serde_json::Error> for PreferencesError {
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
            "pulse-prefs-{label}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn defaults_match_pulse_crimson_and_15_min_sleep() {
        let prefs = Preferences::default();
        assert_eq!(prefs.preset, ThemePreset::PulseCrimson);
        assert_eq!(prefs.accent_override, None);
        assert_eq!(prefs.density, Density::Comfortable);
        assert_eq!(prefs.layout, LayoutMode::Top);
        assert!(prefs.glow);
        assert_eq!(prefs.sleep_after_secs, 900);
        assert!(prefs.shield_enabled);
        assert!(!prefs.sounds);
        assert!(!prefs.allow_new_tab_links);
        assert!(!prefs.allow_downloads);
        assert_eq!(prefs.tracking_prevention, TrackingPrevention::Balanced);
        assert!(prefs.https_first);
        assert!(!prefs.clear_cookies_on_exit);
        assert!(!prefs.show_bookmarks_bar);
        assert_eq!(prefs.drawer_width, DEFAULT_DRAWER_WIDTH);
    }

    #[test]
    fn validate_hex_color_accepts_strict_rrggbb_only() {
        assert_eq!(validate_hex_color("#FF4D5F"), Some("#ff4d5f".to_string()));
        assert_eq!(validate_hex_color(" #00aabb "), Some("#00aabb".to_string()));
        for bad in [
            "",
            "ff4d5f",
            "#fff",
            "#12345",
            "#1234567",
            "#gggggg",
            "#123456;color:red",
            "red",
        ] {
            assert_eq!(validate_hex_color(bad), None, "{bad}");
        }
    }

    #[test]
    fn validate_rejects_unsupported_sleep_timeout_and_bad_accent() {
        let bad_sleep = Preferences {
            sleep_after_secs: 42,
            ..Preferences::default()
        };
        assert!(matches!(
            bad_sleep.validate(),
            Err(PreferencesError::Invalid(_))
        ));

        let bad_accent = Preferences {
            accent_override: Some("not-a-color".to_string()),
            ..Preferences::default()
        };
        assert!(matches!(
            bad_accent.validate(),
            Err(PreferencesError::Invalid(_))
        ));

        for bad_width in [200, 800] {
            let bad_drawer = Preferences {
                drawer_width: bad_width,
                ..Preferences::default()
            };
            assert!(matches!(
                bad_drawer.validate(),
                Err(PreferencesError::Invalid(_))
            ));
        }
    }

    #[test]
    fn save_and_load_round_trip() {
        let path = unique_temp_path("roundtrip");
        let prefs = Preferences {
            preset: ThemePreset::CyberCyan,
            accent_override: Some("#38BDF8".to_string()),
            density: Density::Compact,
            layout: LayoutMode::Sidebar,
            glow: false,
            sleep_after_secs: 300,
            search_engine: SearchEngine::Brave,
            shield_enabled: false,
            sounds: true,
            allow_new_tab_links: true,
            allow_downloads: true,
            tracking_prevention: TrackingPrevention::Strict,
            https_first: false,
            clear_cookies_on_exit: true,
            password_autosave: false,
            remember_history: false,
            show_bookmarks_bar: true,
            drawer_width: 420,
            wallpaper_preset: WallpaperPreset::Nebula,
            wallpaper_blur: 12,
            wallpaper_dim: 65,
            widget_clock: false,
            widget_stats: true,
            widget_note: true,
            widget_note_text: "Ship Pulse".to_string(),
        };
        prefs.save(&path).expect("save preferences");
        let loaded = Preferences::load(&path).expect("load preferences");
        assert_eq!(loaded.preset, ThemePreset::CyberCyan);
        assert_eq!(loaded.accent_override.as_deref(), Some("#38bdf8"));
        assert_eq!(loaded.density, Density::Compact);
        assert!(!loaded.password_autosave);
        assert!(!loaded.remember_history);
        assert_eq!(loaded.wallpaper_preset, WallpaperPreset::Nebula);
        assert_eq!(loaded.wallpaper_blur, 12);
        assert_eq!(loaded.wallpaper_dim, 65);
        assert!(!loaded.widget_clock);
        assert!(loaded.widget_note);
        assert_eq!(loaded.widget_note_text, "Ship Pulse");
        assert_eq!(loaded.layout, LayoutMode::Sidebar);
        assert!(!loaded.glow);
        assert_eq!(loaded.sleep_after_secs, 300);
        assert_eq!(loaded.search_engine, SearchEngine::Brave);
        assert!(!loaded.shield_enabled);
        assert!(loaded.sounds);
        assert!(loaded.allow_new_tab_links);
        assert!(loaded.allow_downloads);
        assert_eq!(loaded.tracking_prevention, TrackingPrevention::Strict);
        assert!(!loaded.https_first);
        assert!(loaded.clear_cookies_on_exit);
        assert!(loaded.show_bookmarks_bar);
        assert_eq!(loaded.drawer_width, 420);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn search_engine_parses_and_defaults_when_omitted() {
        assert_eq!(
            SearchEngine::parse_id("duckduckgo"),
            Some(SearchEngine::DuckDuckGo)
        );
        assert_eq!(SearchEngine::parse_id("google"), Some(SearchEngine::Google));
        assert_eq!(SearchEngine::parse_id("brave"), Some(SearchEngine::Brave));
        assert_eq!(
            SearchEngine::parse_id("startpage"),
            Some(SearchEngine::Startpage)
        );
        assert_eq!(SearchEngine::parse_id("bing"), None);
        assert_eq!(SearchEngine::Startpage.query_param(), "query");
        assert_eq!(SearchEngine::Google.query_param(), "q");

        let legacy: Preferences =
            serde_json::from_str(r#"{"preset":"neon-violet","glow":false}"#).expect("legacy json");
        assert_eq!(legacy.preset, ThemePreset::NeonViolet);
        assert!(!legacy.glow);
        assert_eq!(legacy.search_engine, SearchEngine::DuckDuckGo);
        assert_eq!(legacy.layout, LayoutMode::Top);
        assert_eq!(LayoutMode::parse_id("top"), Some(LayoutMode::Top));
        assert_eq!(LayoutMode::parse_id("sidebar"), Some(LayoutMode::Sidebar));
        assert_eq!(LayoutMode::parse_id("bottom"), None);
        assert_eq!(legacy.tracking_prevention, TrackingPrevention::Balanced);
        assert!(legacy.https_first);
        assert!(!legacy.clear_cookies_on_exit);
        assert!(!legacy.show_bookmarks_bar);
        assert_eq!(
            TrackingPrevention::parse_id("none"),
            Some(TrackingPrevention::None)
        );
        assert_eq!(
            TrackingPrevention::parse_id("balanced"),
            Some(TrackingPrevention::Balanced)
        );
        assert_eq!(
            TrackingPrevention::parse_id("strict"),
            Some(TrackingPrevention::Strict)
        );
        assert_eq!(TrackingPrevention::parse_id("invalid"), None);
    }

    #[test]
    fn malformed_file_fails_load_and_is_preserved() {
        let path = unique_temp_path("malformed");
        fs::write(&path, b"{not valid json").expect("write malformed file");
        assert!(matches!(
            Preferences::load(&path),
            Err(PreferencesError::Json(_))
        ));
        assert_eq!(fs::read(&path).expect("read back"), b"{not valid json");
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn start_page_css_reflects_preset_override_and_glow() {
        let prefs = Preferences {
            preset: ThemePreset::NeonViolet,
            accent_override: Some("#112233".to_string()),
            density: Density::Compact,
            layout: LayoutMode::Top,
            glow: false,
            sleep_after_secs: 0,
            search_engine: SearchEngine::DuckDuckGo,
            ..Preferences::default()
        };
        let css = prefs.start_page_css();
        assert!(css.starts_with(":root{"));
        assert!(css.contains("--red:#112233;"));
        assert!(css.contains("--glow-alpha:0;"));
        assert!(css.contains("--bg:#09070f;"));

        let glow_prefs = Preferences {
            glow: true,
            ..prefs
        };
        assert!(glow_prefs.start_page_css().contains("--glow-alpha:0.24;"));
    }
}
