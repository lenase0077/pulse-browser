//! Native Brave `adblock-rust` engine for Pulse Shield.
//!
//! Supports full uBlock Origin / EasyList / EasyPrivacy syntax:
//! - Network blocking (`||example.com^`, `$third-party`, `$subdocument`, `$script`, regex, etc.)
//! - Allowlist exceptions (`@@||example.com^`)
//! - Hosts-file rules (`0.0.0.0 example.com` / `127.0.0.1 example.com`)
//! - Per-site cosmetic CSS filtering (`example.com##.ad-banner`)
//! - Binary FlatBuffer snapshot caching (`shield.dat`) for instant startup
//!
//! Loopback hosts (`localhost`, `127.0.0.1`, `[::1]`, `*.localhost`) are NEVER
//! blocked and NEVER receive injected cosmetic CSS.

use std::fmt;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use adblock::engine::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;

/// Maximum size of an optional user-supplied `filters.txt` file (32 MiB).
pub const MAX_CUSTOM_FILTERS_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum size of a serialized FlatBuffer snapshot `shield.dat` (64 MiB).
pub const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum number of cosmetic selectors injected per page load.
const MAX_COSMETIC_SELECTORS: usize = 400;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Official uBlock Origin, EasyList, EasyPrivacy, and hosts filter lists.
/// Downloaded ONLY when the user clicks "Update uBlock lists".
pub const OFFICIAL_UBLOCK_LISTS: &[(&str, &str)] = &[
    (
        "uBlock Filters",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/filters.txt",
    ),
    (
        "uBlock Badware",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/badware.txt",
    ),
    (
        "uBlock Quick Fixes",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/quick-fixes.txt",
    ),
    (
        "uBlock Unbreak",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/unbreak.txt",
    ),
    (
        "uBlock Privacy",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/privacy.txt",
    ),
    (
        "uBlock Overlays",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/annoyances-overlays.txt",
    ),
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    (
        "EasyPrivacy",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
    (
        "Peter Lowe",
        "https://pgl.yoyo.org/adservers/serverlist.php?hostformat=adblockplus&showintro=0&mimetype=plaintext",
    ),
];

/// Curated built-in core blocklist for instant zero-network protection at startup,
/// including streaming/anime popunder, push-notification, and betting overlay networks.
const BUILTIN_RULES: &str = r#"
! Core advertising networks
||doubleclick.net^
||googlesyndication.com^
||googleadservices.com^
||adservice.google.com^
||pagead2.googlesyndication.com^
||gstaticadssl.l.google.com^
||admob.com^
||amazon-adsystem.com^
||aax.amazon-adsystem.com^
||taboola.com^
||outbrain.com^
||criteo.com^
||criteo.net^
||adroll.com^
||adnxs.com^
||pubmatic.com^
||rubiconproject.com^
||openx.net^
||casalemedia.com^
||media.net^
||revcontent.com^
||mgid.com^
||popads.net^
||popcash.net^
||propellerads.com^
||exoclick.com^
||juicyads.com^
||trafficjunky.net^
||smartadserver.com^
||zedo.com^
||yieldmo.com^
||teads.tv^
||sharethrough.com^
||triplelift.com^
||indexww.com^
||bidswitch.net^
||rlcdn.com^
||bluekai.com^
||krxd.net^
||demdex.net^
||zemanta.com^
||nativo.com^
||dianomi.com^
||gumgum.com^
||kargo.com^
||undertone.com^
||lijit.com^
||sovrn.com^
||sonobi.com^
||33across.com^
||spotxchange.com^
||springserve.com^
||freewheel.tv^
||innovid.com^
||sizmek.com^
||eyeblaster.com^
||mediaplex.com^
||advertising.com^
||adtechus.com^
||yieldmanager.com^
||contextweb.com^
||pulsepoint.com^
||rhythmone.com^
||tremorhub.com^
||yume.com^
||brightroll.com^
||adap.tv^
||liverail.com^
||adcolony.com^
||applovin.com^
||chartboost.com^
||flurry.com^
||inmobi.com^
||mopub.com^
||unityads.unity3d.com^
||vungle.com^
||exponential.com^
||tribalfusion.com^
||serving-sys.com^
||flashtalking.com^
||moatads.com^
||doubleverify.com^
||iasds01.com^
||adsafeprotected.com^
||ads.yahoo.com^
||ads.twitter.com^
||analytics.twitter.com^
||ads.tiktok.com^
||analytics.tiktok.com^
||ads.linkedin.com^
||px.ads.linkedin.com^
||tr.snapchat.com^
||sc-static.net^
||bat.bing.com^

! Streaming, popunder, push-notification, and betting/raffle overlay networks
||adsterra.com^
||highrevenuegate.com^
||effectivegatecpm.com^
||highperformanceformat.com^
||topcreativeformat.com^
||profitablegatecpm.com^
||monetag.com^
||alwingulla.com^
||dolohen.com^
||propu.sh^
||pushwhy.com^
||notifpush.com^
||onclkds.com^
||propellerclick.com^
||deloplen.com^
||thaudray.com^
||izooto.com^
||pushnami.com^
||gravitec.net^
||hilltopads.net^
||clickadu.com^
||clickadu.net^
||galaksion.com^
||richads.com^
||trafficstars.com^
||ad-maven.com^
||admaven.com^
||bidvertiser.com^
||acscdn.com^
||tsyndicate.com^
||realsrv.com^
||magsrv.com^
||pemsrv.com^
||exosrv.com^
||dtscout.com^
||clksite.com^
||onclickalgo.com^
||onclickmax.com^
||betteradsystem.com^
||wpadmngr.com^
||asacdn.com^
||pubfuture.com^
||adskeeper.com^

! Analytics, tracking, telemetry, and session replay
||google-analytics.com^
||googletagmanager.com^
||connect.facebook.net^
||pixel.facebook.com^
||an.facebook.com^
||scorecardresearch.com^
||quantserve.com^
||hotjar.com^
||mixpanel.com^
||segment.io^
||segment.com^
||amplitude.com^
||fullstory.com^
||clarity.ms^
||omtrdc.net^
||2o7.net^
||nr-data.net^
||bam.nr-data.net^
||sentry.io^
||browser-intake-datadoghq.com^
||bugsnag.com^

! Browser cryptominers
||coinhive.com^
||coin-hive.com^
||cryptoloot.pro^
||minero.cc^
||authedmine.com^

! Common ad script/resource paths
/pagead/js/
/pagead/ads
/adserver/
/ads/js/

! Common ad overlay cosmetic rules
##.ad-overlay
##.popup-ad
##.video-ad-overlay
###ad-overlay
"#;

/// Compiled Brave `adblock-rust` filter engine for Pulse Shield.
pub struct ShieldEngine {
    engine: Engine,
    rule_count: usize,
}

impl fmt::Debug for ShieldEngine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShieldEngine")
            .field("rule_count", &self.rule_count)
            .finish()
    }
}

impl Default for ShieldEngine {
    fn default() -> Self {
        Self::default_builtin()
    }
}

impl ShieldEngine {
    /// Builds the engine using the curated built-in rules.
    pub fn default_builtin() -> Self {
        Self::from_filter_texts(&[BUILTIN_RULES.to_string()])
    }

    /// Compiles one or more filter list texts (EasyList / uBlock / hosts-file lines).
    pub fn from_filter_texts(lists: &[String]) -> Self {
        let mut filter_set = FilterSet::new(false);
        let mut rule_count = 0usize;
        let opts = ParseOptions::default();

        for raw in lists {
            let mut normalized = String::with_capacity(raw.len());
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('!') || trimmed.starts_with('#') {
                    // Allow cosmetic filters that start with `##` or `#@#` or `#?#`.
                    if !(trimmed.starts_with("##")
                        || trimmed.starts_with("#@#")
                        || trimmed.starts_with("#?#"))
                    {
                        continue;
                    }
                }
                if let Some(domain) = parse_hosts_domain(trimmed) {
                    normalized.push_str("||");
                    normalized.push_str(&domain);
                    normalized.push_str("^\n");
                } else {
                    normalized.push_str(trimmed);
                    normalized.push('\n');
                }
                rule_count += 1;
            }
            if !normalized.is_empty() {
                filter_set.add_filter_list(normalized, opts);
            }
        }

        let engine = Engine::new_with_filter_set(filter_set);
        Self { engine, rule_count }
    }

    /// Loads cached `shield.dat` snapshot when valid and newer than `filters.txt`;
    /// otherwise compiles built-in rules plus optional `filters.txt`.
    pub fn load_from_dir(data_dir: &Path, custom_filters_path: &Path) -> Self {
        let dat_path = data_dir.join("shield.dat");
        let meta_path = data_dir.join("shield.meta");

        let custom_is_newer = match (
            fs::metadata(custom_filters_path).and_then(|m| m.modified()),
            fs::metadata(&dat_path).and_then(|m| m.modified()),
        ) {
            (Ok(custom_time), Ok(dat_time)) => custom_time > dat_time,
            _ => false,
        };

        if !custom_is_newer
            && let Ok(bytes) = read_bounded_file(&dat_path, MAX_SNAPSHOT_BYTES)
            && !bytes.is_empty()
        {
            let mut engine = Engine::default();
            if engine.deserialize(&bytes).is_ok() {
                let rule_count = fs::read_to_string(&meta_path)
                    .ok()
                    .and_then(|s| s.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                return Self { engine, rule_count };
            }
        }

        Self::load_with_custom_file(custom_filters_path)
    }

    /// Builds the engine with built-in rules plus an optional user `filters.txt`.
    pub fn load_with_custom_file(path: &Path) -> Self {
        let mut lists = vec![BUILTIN_RULES.to_string()];
        if let Ok(bytes) = read_bounded_file(path, MAX_CUSTOM_FILTERS_BYTES)
            && let Ok(text) = String::from_utf8(bytes)
        {
            lists.push(text);
        }
        Self::from_filter_texts(&lists)
    }

    /// Compiles built-in rules, downloaded official lists, and optional user `filters.txt`,
    /// atomically persists `shield.dat` and `shield.meta`, and returns the compiled engine.
    pub fn compile_and_save_lists(
        data_dir: &Path,
        downloaded_lists: &[String],
        custom_filters_path: &Path,
    ) -> Result<Self, String> {
        let mut lists = Vec::with_capacity(downloaded_lists.len() + 2);
        lists.push(BUILTIN_RULES.to_string());
        lists.extend(downloaded_lists.iter().cloned());
        if let Ok(bytes) = read_bounded_file(custom_filters_path, MAX_CUSTOM_FILTERS_BYTES)
            && let Ok(text) = String::from_utf8(bytes)
        {
            lists.push(text);
        }

        let compiled = Self::from_filter_texts(&lists);
        let serialized = compiled.engine.serialize();
        if (serialized.len() as u64) > MAX_SNAPSHOT_BYTES {
            return Err("Compiled Shield snapshot exceeds size limit".to_string());
        }
        atomic_write(&data_dir.join("shield.dat"), &serialized)
            .map_err(|e| format!("Could not save shield.dat: {e}"))?;
        let _ = atomic_write(
            &data_dir.join("shield.meta"),
            compiled.rule_count.to_string().as_bytes(),
        );
        Ok(compiled)
    }

    /// Returns the approximate number of loaded filter rules.
    pub fn rule_count(&self) -> usize {
        self.rule_count
    }

    /// Checks whether a network request should be blocked given its source page URL
    /// and adblock request type (e.g. `"script"`, `"xmlhttprequest"`, `"sub_frame"`, `"image"`).
    pub fn check_network(&self, request_url: &str, source_url: &str, request_type: &str) -> bool {
        if is_bypassed_url(request_url) {
            return false;
        }
        let effective_source = if is_http_url(source_url) {
            source_url
        } else {
            ""
        };
        let Ok(req) = Request::new(request_url, effective_source, request_type, "get") else {
            return false;
        };
        self.engine.check_network_request(&req).should_block()
    }

    /// Convenience helper checking a script request with no source document.
    pub fn should_block(&self, request_url: &str) -> bool {
        self.check_network(request_url, "", "script")
    }

    /// Returns a combined CSS stylesheet hiding cosmetic ad/overlay selectors for `page_url`.
    /// Never returns CSS for non-http(s) or loopback/`*.localhost` pages.
    pub fn cosmetic_css_for_url(&self, page_url: &str) -> Option<String> {
        if is_bypassed_url(page_url) {
            return None;
        }
        let resources = self.engine.url_cosmetic_resources(page_url);
        if resources.hide_selectors.is_empty() {
            return None;
        }
        let mut selectors: Vec<&str> = Vec::new();
        for sel in &resources.hide_selectors {
            let trimmed = sel.trim();
            if trimmed.is_empty()
                || trimmed.contains('{')
                || trimmed.contains('}')
                || trimmed.contains("</style")
            {
                continue;
            }
            selectors.push(trimmed);
            if selectors.len() >= MAX_COSMETIC_SELECTORS {
                break;
            }
        }
        if selectors.is_empty() {
            return None;
        }
        Some(format!(
            "{}{{display:none!important;visibility:hidden!important;}}",
            selectors.join(",")
        ))
    }
}

fn is_http_url(url: &str) -> bool {
    let bytes = url.as_bytes();
    (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
}

fn is_bypassed_url(request_url: &str) -> bool {
    let bytes = request_url.as_bytes();
    let after_scheme = if bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &request_url[8..]
    } else if bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &request_url[7..]
    } else {
        return true;
    };
    let end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    let authority = &after_scheme[..end];
    let host_part = authority.rsplit('@').next().unwrap_or(authority);
    let host_raw = if host_part.starts_with('[') {
        host_part
            .find(']')
            .map(|close| &host_part[..=close])
            .unwrap_or(host_part)
    } else {
        host_part.split(':').next().unwrap_or(host_part)
    };
    if host_raw.is_empty() {
        return true;
    }
    let mut buf = [0u8; 256];
    if host_raw.is_ascii() && host_raw.len() <= buf.len() {
        for (dst, &b) in buf.iter_mut().zip(host_raw.as_bytes()) {
            *dst = b.to_ascii_lowercase();
        }
        let host = std::str::from_utf8(&buf[..host_raw.len()]).unwrap_or("");
        return is_loopback_host(host);
    }
    let lower = host_raw.to_ascii_lowercase();
    is_loopback_host(&lower)
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "[::1]" || host.ends_with(".localhost")
}

fn parse_hosts_domain(line: &str) -> Option<String> {
    let mut parts = line.split_whitespace();
    let ip = parts.next()?;
    if ip != "0.0.0.0" && ip != "127.0.0.1" {
        return None;
    }
    let domain = parts.next()?.to_ascii_lowercase();
    if is_loopback_host(&domain) || !is_valid_domain_token(&domain) {
        return None;
    }
    Some(domain)
}

fn is_valid_domain_token(domain: &str) -> bool {
    !domain.is_empty()
        && domain.contains('.')
        && !domain.contains('/')
        && !domain.contains('*')
        && !domain.contains('?')
        && domain
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

fn read_bounded_file(path: &Path, max_bytes: u64) -> std::io::Result<Vec<u8>> {
    let file = fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut bytes)?;
    if (bytes.len() as u64) > max_bytes {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "file exceeds size limit",
        ));
    }
    Ok(bytes)
}

fn atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("shield.dat");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = parent.join(format!("{name}.tmp-{}-{seq}", std::process::id()));
    let res = (|| {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_builtin_ad_and_overlay_networks() {
        let engine = ShieldEngine::default_builtin();
        assert!(engine.rule_count() > 120);
        assert!(engine.should_block("https://doubleclick.net/pixel"));
        assert!(engine.should_block("https://ads.doubleclick.net/gampad/ads"));
        assert!(
            engine.should_block("https://pagead2.googlesyndication.com/pagead/js/adsbygoogle.js")
        );
        assert!(engine.should_block("https://www.google-analytics.com/analytics.js"));
        assert!(engine.should_block("https://example.org/pagead/js/loader.js"));
        assert!(engine.should_block("https://adsterra.com/pop.js"));
        assert!(engine.should_block("https://monetag.com/tag.min.js"));
        assert!(!engine.should_block("https://example.com/"));
        assert!(!engine.should_block("https://www.rust-lang.org/learn"));
    }

    #[test]
    fn respects_third_party_subframe_and_allowlist_rules() {
        let engine = ShieldEngine::from_filter_texts(&[r#"
! rules
||tracker.example^$third-party,script
||frame-ad.example^$subdocument
@@||safe.tracker.example^
0.0.0.0 hosts-ad.example
"#
        .to_string()]);
        assert!(engine.check_network(
            "https://tracker.example/beacon.js",
            "https://news.example/article",
            "script"
        ));
        assert!(!engine.check_network(
            "https://tracker.example/beacon.js",
            "https://tracker.example/home",
            "script"
        ));
        assert!(engine.check_network(
            "https://frame-ad.example/embed",
            "https://anime.example/watch",
            "sub_frame"
        ));
        assert!(!engine.check_network(
            "https://safe.tracker.example/beacon.js",
            "https://news.example/article",
            "script"
        ));
        assert!(engine.should_block("https://hosts-ad.example/script.js"));
    }

    #[test]
    fn never_blocks_or_injects_css_on_loopback_or_start_page() {
        let engine = ShieldEngine::from_filter_texts(&[
            "||localhost^\n||127.0.0.1^\n0.0.0.0 pulse-home.localhost\n##.ad-overlay\n".to_string(),
        ]);
        assert!(!engine.should_block("http://127.0.0.1:18765/pagead/js/test.js"));
        assert!(!engine.should_block("http://LOCALHOST:3000/adserver/test"));
        assert!(!engine.should_block("https://pulse-home.localhost/"));
        assert!(!engine.should_block("ftp://doubleclick.net/file"));
        assert_eq!(engine.cosmetic_css_for_url("http://127.0.0.1:18765/"), None);
        assert_eq!(
            engine.cosmetic_css_for_url("https://pulse-home.localhost/"),
            None
        );
    }

    #[test]
    fn generates_cosmetic_css_and_round_trips_snapshot() {
        let dir = std::env::temp_dir().join(format!("pulse-shield-snap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let custom = dir.join("filters.txt");
        let list = "||betvip-ads.example^\nexample.com##.bet-vip-overlay\n".to_string();

        let saved = ShieldEngine::compile_and_save_lists(&dir, &[list], &custom).expect("save");
        assert!(saved.should_block("https://betvip-ads.example/pop.js"));
        let css = saved
            .cosmetic_css_for_url("https://example.com/watch")
            .expect("cosmetic css");
        assert!(css.contains(".bet-vip-overlay"));
        assert!(
            !saved
                .cosmetic_css_for_url("https://other.example/")
                .is_some_and(|c| c.contains(".bet-vip-overlay"))
        );

        let reloaded = ShieldEngine::load_from_dir(&dir, &custom);
        assert!(reloaded.should_block("https://betvip-ads.example/pop.js"));
        assert!(
            reloaded
                .cosmetic_css_for_url("https://example.com/watch")
                .is_some_and(|c| c.contains(".bet-vip-overlay"))
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
