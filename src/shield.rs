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
use std::time::{Duration, SystemTime};

use adblock::engine::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;
use adblock::resources::{Resource, ResourceType};

/// Maximum size of an optional user-supplied `filters.txt` file (32 MiB).
pub const MAX_CUSTOM_FILTERS_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum size of a serialized FlatBuffer snapshot `shield.dat` (64 MiB).
pub const MAX_SNAPSHOT_BYTES: u64 = 64 * 1024 * 1024;
/// Cache schema version stored in `shield.meta` (`v<ver>:<rule_count>`).
pub const SHIELD_CACHE_VERSION: u32 = 3;
/// Maximum age of `shield.dat` before Pulse silently refreshes filter lists.
const AUTO_UPDATE_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// Maximum number of cosmetic selectors injected per page load.
const MAX_COSMETIC_SELECTORS: usize = 400;
/// Maximum byte length of injected scriptlet bundle per page load.
const MAX_INJECTED_SCRIPT_BYTES: usize = 64 * 1024;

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
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/annoyances.txt",
    ),
    (
        "uBlock Annoyances",
        "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters/annoyances-others.txt",
    ),
    ("EasyList", "https://easylist.to/easylist/easylist.txt"),
    (
        "EasyList Spanish",
        "https://easylist-downloads.adblockplus.org/easylistspanish.txt",
    ),
    (
        "AdGuard Spanish/Portuguese",
        "https://filters.adtidy.org/extension/ublock/filters/9.txt",
    ),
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
                    rule_count += 1;
                } else if let Some(expanded) = expand_denyallow_rule(trimmed) {
                    for rule in expanded {
                        normalized.push_str(&rule);
                        normalized.push('\n');
                        rule_count += 1;
                    }
                } else {
                    normalized.push_str(trimmed);
                    normalized.push('\n');
                    rule_count += 1;
                }
            }
            if !normalized.is_empty() {
                filter_set.add_filter_list(normalized, opts);
            }
        }

        let mut engine = Engine::new_with_filter_set(filter_set);
        engine.use_resources(builtin_scriptlet_resources());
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
                // `ResourceStorage` is not serialized inside `shield.dat`, so
                // always attach Pulse's scriptlet resources after reload.
                engine.use_resources(builtin_scriptlet_resources());
                let rule_count = fs::read_to_string(&meta_path)
                    .ok()
                    .and_then(|s| parse_meta_rule_count(&s))
                    .unwrap_or(0);
                return Self { engine, rule_count };
            }
        }

        Self::load_with_custom_file(custom_filters_path)
    }

    /// Returns `true` when `shield.dat` is missing, uses an older cache version,
    /// or is older than 24 hours.
    pub fn needs_auto_update(data_dir: &Path) -> bool {
        let dat_path = data_dir.join("shield.dat");
        let meta_path = data_dir.join("shield.meta");
        let Ok(meta_text) = fs::read_to_string(&meta_path) else {
            return true;
        };
        let prefix = format!("v{SHIELD_CACHE_VERSION}:");
        if !meta_text.trim().starts_with(&prefix) {
            return true;
        }
        let Ok(modified) = fs::metadata(&dat_path).and_then(|m| m.modified()) else {
            return true;
        };
        SystemTime::now()
            .duration_since(modified)
            .is_ok_and(|age| age > AUTO_UPDATE_MAX_AGE)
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
            format!("v{SHIELD_CACHE_VERSION}:{}", compiled.rule_count).as_bytes(),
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

    /// Returns `(cosmetic_css, injected_scriptlets)` for `page_url` in one
    /// lookup. Never returns anything for non-http(s) or loopback pages.
    pub fn cosmetic_and_scriptlets_for_url(
        &self,
        page_url: &str,
    ) -> (Option<String>, Option<String>) {
        if is_bypassed_url(page_url) {
            return (None, None);
        }
        let resources = self.engine.url_cosmetic_resources(page_url);
        let css = if resources.hide_selectors.is_empty() {
            None
        } else {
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
                None
            } else {
                Some(format!(
                    "{}{{display:none!important;visibility:hidden!important;}}",
                    selectors.join(",")
                ))
            }
        };

        let raw_script = resources.injected_script.trim();
        let script = if !raw_script.is_empty() && raw_script.len() <= MAX_INJECTED_SCRIPT_BYTES {
            Some(format!("(()=>{{try{{{raw_script}}}catch(_){{}}}})();"))
        } else {
            None
        };

        (css, script)
    }

    /// Returns a combined CSS stylesheet hiding cosmetic ad/overlay selectors for `page_url`.
    /// Never returns CSS for non-http(s) or loopback/`*.localhost` pages.
    pub fn cosmetic_css_for_url(&self, page_url: &str) -> Option<String> {
        self.cosmetic_and_scriptlets_for_url(page_url).0
    }
}

fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn make_scriptlet(name: &str, aliases: &[&str], js: &str) -> Resource {
    Resource {
        name: name.to_string(),
        aliases: aliases.iter().map(|s| (*s).to_string()).collect(),
        kind: ResourceType::Template,
        content: encode_base64(js.as_bytes()),
        dependencies: Vec::new(),
        permission: Default::default(),
    }
}

/// Clean-room implementations of core uBlock Origin-compatible scriptlets
/// (`##+js(...)`) attached to `adblock-rust` via `Engine::use_resources`.
fn builtin_scriptlet_resources() -> Vec<Resource> {
    vec![
        make_scriptlet(
            "no-window-open-if.js",
            &["nowoif", "nowoif.js", "no-window-open-if"],
            r#"(function(){
var needle='{{1}}',orig=window.open;
function match(u){
  if(!needle||needle==='{{1}}')return true;
  var neg=needle[0]==='!',pat=neg?needle.slice(1):needle,ok=false;
  try{if(pat.length>=2&&pat[0]==='/'&&pat.lastIndexOf('/')>0){var i=pat.lastIndexOf('/');ok=new RegExp(pat.slice(1,i),pat.slice(i+1)).test(u);}else{ok=u.indexOf(pat)!==-1;}}catch(_){ok=false;}
  return neg?!ok:ok;
}
window.open=new Proxy(orig,{apply:function(t,thisArg,args){var u=String(args&&args[0]||'');if(match(u))return null;return Reflect.apply(t,thisArg,args);}});
})();"#,
        ),
        make_scriptlet(
            "window.open-defuser.js",
            &["nowo", "window.open-defuser"],
            r#"(function(){window.open=function(){return null;};})();"#,
        ),
        make_scriptlet(
            "abort-on-property-read.js",
            &["aopr", "aopr.js", "abort-on-property-read"],
            r#"(function(){
var chain='{{1}}';if(!chain||chain==='{{1}}')return;
var parts=chain.split('.'),magic='__pulse_aopr_'+Math.random().toString(36).slice(2);
var prev=window.onerror;window.onerror=function(m){if(typeof m==='string'&&m.indexOf(magic)!==-1)return true;return prev?prev.apply(this,arguments):false;};
function trap(obj,i){if(!obj||i>=parts.length)return;var p=parts[i];if(i===parts.length-1){try{Object.defineProperty(obj,p,{get:function(){throw new ReferenceError(magic);},set:function(){},configurable:true});}catch(_){}return;}var v=obj[p];if(v!==undefined){trap(v,i+1);return;}try{Object.defineProperty(obj,p,{get:function(){return v;},set:function(n){v=n;trap(n,i+1);},configurable:true});}catch(_){}}
trap(window,0);
})();"#,
        ),
        make_scriptlet(
            "abort-on-property-write.js",
            &["aopw", "aopw.js", "abort-on-property-write"],
            r#"(function(){
var chain='{{1}}';if(!chain||chain==='{{1}}')return;
var parts=chain.split('.'),magic='__pulse_aopw_'+Math.random().toString(36).slice(2);
var prev=window.onerror;window.onerror=function(m){if(typeof m==='string'&&m.indexOf(magic)!==-1)return true;return prev?prev.apply(this,arguments):false;};
function trap(obj,i){if(!obj||i>=parts.length)return;var p=parts[i];if(i===parts.length-1){var v=obj[p];try{Object.defineProperty(obj,p,{get:function(){return v;},set:function(){throw new ReferenceError(magic);},configurable:true});}catch(_){}return;}var n=obj[p];if(n!==undefined){trap(n,i+1);}}
trap(window,0);
})();"#,
        ),
        make_scriptlet(
            "abort-current-script.js",
            &[
                "acs",
                "acs.js",
                "abort-current-script",
                "abort-current-inline-script",
                "acis",
                "acis.js",
            ],
            r#"(function(){
var chain='{{1}}',needle='{{2}}';if(!chain||chain==='{{1}}')return;
var parts=chain.split('.'),magic='__pulse_acs_'+Math.random().toString(36).slice(2);
var prev=window.onerror;window.onerror=function(m){if(typeof m==='string'&&m.indexOf(magic)!==-1)return true;return prev?prev.apply(this,arguments):false;};
function hit(){if(!needle||needle==='{{2}}')return true;var cs=document.currentScript;var txt=cs?String(cs.textContent||''):'';try{if(needle[0]==='/'&&needle.lastIndexOf('/')>0){var i=needle.lastIndexOf('/');return new RegExp(needle.slice(1,i),needle.slice(i+1)).test(txt);}}catch(_){}return txt.indexOf(needle)!==-1;}
var cur=window;for(var i=0;i<parts.length-1;i++){if(!cur)return;cur=cur[parts[i]];}if(!cur)return;
var p=parts[parts.length-1],v=cur[p];
try{Object.defineProperty(cur,p,{get:function(){if(hit())throw new ReferenceError(magic);return v;},set:function(n){v=n;},configurable:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "set-constant.js",
            &["set", "set.js", "set-constant"],
            r#"(function(){
var chain='{{1}}',raw='{{2}}';if(!chain||chain==='{{1}}')return;
var val;switch(raw){
  case'undefined':val=undefined;break;
  case'null':val=null;break;
  case'true':val=true;break;
  case'false':val=false;break;
  case"''":case'':val='';break;
  case'noopFunc':val=function(){};break;
  case'trueFunc':val=function(){return true;};break;
  case'falseFunc':val=function(){return false;};break;
  case'emptyObj':val={};break;
  case'emptyArr':val=[];break;
  default:var num=Number(raw);val=Number.isNaN(num)?raw:num;
}
var parts=chain.split('.'),cur=window;
for(var i=0;i<parts.length-1;i++){if(cur[parts[i]]===undefined)cur[parts[i]]={};cur=cur[parts[i]];if(!cur)return;}
try{Object.defineProperty(cur,parts[parts.length-1],{get:function(){return val;},set:function(){},configurable:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "addEventListener-defuser.js",
            &[
                "aeld",
                "aeld.js",
                "no-addEventListener-if",
                "prevent-addEventListener",
            ],
            r#"(function(){
var tPat='{{1}}',hPat='{{2}}';
function m(p,s){if(!p||p.indexOf('{{')===0)return true;try{if(p[0]==='/'&&p.lastIndexOf('/')>0){var i=p.lastIndexOf('/');return new RegExp(p.slice(1,i),p.slice(i+1)).test(s);}}catch(_){}return s.indexOf(p)!==-1;}
var orig=EventTarget.prototype.addEventListener;
EventTarget.prototype.addEventListener=function(type,fn,opts){
  var ts=String(type||''),fs=fn?String(fn.handleEvent||fn):'';
  if(m(tPat,ts)&&m(hPat,fs))return;
  return orig.call(this,type,fn,opts);
};
})();"#,
        ),
        make_scriptlet(
            "setTimeout-defuser.js",
            &[
                "nostif",
                "nostif.js",
                "no-setTimeout-if",
                "setTimeout-defuser",
            ],
            r#"(function(){
var needle='{{1}}',delay='{{2}}',dNum=(delay&&delay!=='{{2}}')?parseInt(delay,10):NaN,orig=window.setTimeout;
window.setTimeout=function(fn,ms){
  var s=String(fn||'');var ok=!needle||needle==='{{1}}'||s.indexOf(needle)!==-1;
  var dm=Number.isNaN(dNum)||(Math.abs((Number(ms)||0)-dNum)<=10);
  if(ok&&dm)return 0;
  return orig.apply(this,arguments);
};
})();"#,
        ),
        make_scriptlet(
            "setInterval-defuser.js",
            &[
                "nosiif",
                "nosiif.js",
                "no-setInterval-if",
                "setInterval-defuser",
            ],
            r#"(function(){
var needle='{{1}}',delay='{{2}}',dNum=(delay&&delay!=='{{2}}')?parseInt(delay,10):NaN,orig=window.setInterval;
window.setInterval=function(fn,ms){
  var s=String(fn||'');var ok=!needle||needle==='{{1}}'||s.indexOf(needle)!==-1;
  var dm=Number.isNaN(dNum)||(Math.abs((Number(ms)||0)-dNum)<=10);
  if(ok&&dm)return 0;
  return orig.apply(this,arguments);
};
})();"#,
        ),
        make_scriptlet(
            "remove-attr.js",
            &["ra", "ra.js", "remove-attr"],
            r#"(function(){
var raw='{{1}}',sel='{{2}}';if(!raw||raw==='{{1}}')return;
var attrs=raw.split('|'),q=(sel&&sel!=='{{2}}')?sel:'*';
function run(){try{document.querySelectorAll(q).forEach(function(el){attrs.forEach(function(a){if(a)el.removeAttribute(a);});});}catch(_){}}
run();if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',run,{once:true});
try{new MutationObserver(run).observe(document.documentElement,{childList:true,subtree:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "remove-class.js",
            &["rc", "rc.js", "remove-class"],
            r#"(function(){
var raw='{{1}}',sel='{{2}}';if(!raw||raw==='{{1}}')return;
var cls=raw.split('|'),q=(sel&&sel!=='{{2}}')?sel:'*';
function run(){try{document.querySelectorAll(q).forEach(function(el){cls.forEach(function(c){if(c)el.classList.remove(c);});});}catch(_){}}
run();if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',run,{once:true});
try{new MutationObserver(run).observe(document.documentElement,{childList:true,subtree:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "noeval-if.js",
            &["noeval-if", "prevent-eval-if"],
            r#"(function(){
var needle='{{1}}',orig=window.eval;
window.eval=function(code){var s=String(code||'');if(!needle||needle==='{{1}}'||s.indexOf(needle)!==-1)return undefined;return orig.call(this,code);};
})();"#,
        ),
        make_scriptlet(
            "json-prune.js",
            &["json-prune", "json-prune.js"],
            r#"(function(){
var raw='{{1}}',reqRaw='{{2}}';if(!raw||raw==='{{1}}')return;
var paths=raw.split(/\s+/).filter(Boolean);
var req=(reqRaw&&reqRaw!=='{{2}}')?reqRaw.split(/\s+/).filter(Boolean):[];
function delPath(root,parts,i){
  if(!root||typeof root!=='object')return;
  var p=parts[i];
  if(p==='[]'&&Array.isArray(root)){for(var k=0;k<root.length;k++)delPath(root[k],parts,i+1);return;}
  if(i===parts.length-1){try{delete root[p];}catch(_){root[p]=undefined;}return;}
  if(p in root)delPath(root[p],parts,i+1);
}
function hasPath(root,parts,i){
  if(!root||typeof root!=='object')return false;
  var p=parts[i];if(!(p in root))return false;
  return i===parts.length-1?true:hasPath(root[p],parts,i+1);
}
function prune(obj){
  if(!obj||typeof obj!=='object')return obj;
  if(req.length){for(var r=0;r<req.length;r++){if(!hasPath(obj,req[r].split('.'),0))return obj;}}
  for(var j=0;j<paths.length;j++)delPath(obj,paths[j].split('.'),0);
  return obj;
}
var origParse=JSON.parse;
JSON.parse=function(){return prune(origParse.apply(this,arguments));};
var origJson=Response.prototype.json;
Response.prototype.json=function(){return origJson.apply(this,arguments).then(prune);};
})();"#,
        ),
        make_scriptlet(
            "json-prune-fetch-response.js",
            &["json-prune-fetch-response", "json-prune-fetch-response.js"],
            r#"(function(){
var raw='{{1}}',urlNeedle='{{4}}';if(!raw||raw==='{{1}}')return;
var paths=raw.split(/\s+/).filter(Boolean);
function matchUrl(u){if(!urlNeedle||urlNeedle==='{{4}}')return true;try{if(urlNeedle[0]==='/'&&urlNeedle.lastIndexOf('/')>0){var i=urlNeedle.lastIndexOf('/');return new RegExp(urlNeedle.slice(1,i),urlNeedle.slice(i+1)).test(u);}}catch(_){}return u.indexOf(urlNeedle)!==-1;}
function delPath(root,parts,i){if(!root||typeof root!=='object')return;var p=parts[i];if(p==='[]'&&Array.isArray(root)){for(var k=0;k<root.length;k++)delPath(root[k],parts,i+1);return;}if(i===parts.length-1){try{delete root[p];}catch(_){root[p]=undefined;}return;}if(p in root)delPath(root[p],parts,i+1);}
var origFetch=window.fetch;
window.fetch=function(input){
  var u=typeof input==='string'?input:(input&&input.url)||'';
  var p=origFetch.apply(this,arguments);
  if(!matchUrl(u))return p;
  return p.then(function(resp){return resp.clone().text().then(function(t){try{var obj=JSON.parse(t);for(var j=0;j<paths.length;j++)delPath(obj,paths[j].split('.'),0);return new Response(JSON.stringify(obj),{status:resp.status,statusText:resp.statusText,headers:resp.headers});}catch(_){return resp;}}).catch(function(){return resp;});});
};
})();"#,
        ),
        make_scriptlet(
            "json-prune-xhr-response.js",
            &["json-prune-xhr-response", "json-prune-xhr-response.js"],
            r#"(function(){
var raw='{{1}}',urlNeedle='{{4}}';if(!raw||raw==='{{1}}')return;
var paths=raw.split(/\s+/).filter(Boolean);
function matchUrl(u){if(!urlNeedle||urlNeedle==='{{4}}')return true;try{if(urlNeedle[0]==='/'&&urlNeedle.lastIndexOf('/')>0){var i=urlNeedle.lastIndexOf('/');return new RegExp(urlNeedle.slice(1,i),urlNeedle.slice(i+1)).test(u);}}catch(_){}return u.indexOf(urlNeedle)!==-1;}
function delPath(root,parts,i){if(!root||typeof root!=='object')return;var p=parts[i];if(p==='[]'&&Array.isArray(root)){for(var k=0;k<root.length;k++)delPath(root[k],parts,i+1);return;}if(i===parts.length-1){try{delete root[p];}catch(_){root[p]=undefined;}return;}if(p in root)delPath(root[p],parts,i+1);}
var origOpen=XMLHttpRequest.prototype.open;
XMLHttpRequest.prototype.open=function(m,u){this.__pulseXhrUrl=String(u||'');return origOpen.apply(this,arguments);};
var desc=Object.getOwnPropertyDescriptor(XMLHttpRequest.prototype,'responseText');
if(desc&&desc.get){Object.defineProperty(XMLHttpRequest.prototype,'responseText',{configurable:true,get:function(){var t=desc.get.call(this);if(this.__pulseXhrUrl&&matchUrl(this.__pulseXhrUrl)&&typeof t==='string'){try{var o=JSON.parse(t);for(var j=0;j<paths.length;j++)delPath(o,paths[j].split('.'),0);return JSON.stringify(o);}catch(_){}}return t;}});}
})();"#,
        ),
        make_scriptlet(
            "nano-setTimeout-booster.js",
            &["nano-stb", "nano-stb.js", "nano-setTimeout-booster"],
            r#"(function(){
var needle='{{1}}',delay='{{2}}',boost='{{3}}';
var dNum=(delay&&delay!=='{{2}}')?parseInt(delay,10):NaN;
var factor=(boost&&boost!=='{{3}}')?parseFloat(boost):0.05;
if(Number.isNaN(factor)||factor<=0||factor>1)factor=0.05;
var orig=window.setTimeout;
window.setTimeout=function(fn,ms){
  var s=String(fn||'');var nm=!needle||needle==='{{1}}'||s.indexOf(needle)!==-1;
  var dm=Number.isNaN(dNum)||(Math.abs((Number(ms)||0)-dNum)<=10);
  if(nm&&dm)return orig.call(this,fn,Math.max(1,(Number(ms)||0)*factor));
  return orig.apply(this,arguments);
};
})();"#,
        ),
        make_scriptlet(
            "nano-setInterval-booster.js",
            &["nano-sib", "nano-sib.js", "nano-setInterval-booster"],
            r#"(function(){
var needle='{{1}}',delay='{{2}}',boost='{{3}}';
var dNum=(delay&&delay!=='{{2}}')?parseInt(delay,10):NaN;
var factor=(boost&&boost!=='{{3}}')?parseFloat(boost):0.05;
if(Number.isNaN(factor)||factor<=0||factor>1)factor=0.05;
var orig=window.setInterval;
window.setInterval=function(fn,ms){
  var s=String(fn||'');var nm=!needle||needle==='{{1}}'||s.indexOf(needle)!==-1;
  var dm=Number.isNaN(dNum)||(Math.abs((Number(ms)||0)-dNum)<=10);
  if(nm&&dm)return orig.call(this,fn,Math.max(1,(Number(ms)||0)*factor));
  return orig.apply(this,arguments);
};
})();"#,
        ),
        make_scriptlet(
            "no-xhr-if.js",
            &["no-xhr-if", "no-xhr-if.js", "prevent-xhr"],
            r#"(function(){
var needle='{{1}}';
function match(u){if(!needle||needle==='{{1}}')return true;try{if(needle[0]==='/'&&needle.lastIndexOf('/')>0){var i=needle.lastIndexOf('/');return new RegExp(needle.slice(1,i),needle.slice(i+1)).test(u);}}catch(_){}return u.indexOf(needle)!==-1;}
var origOpen=XMLHttpRequest.prototype.open,origSend=XMLHttpRequest.prototype.send;
XMLHttpRequest.prototype.open=function(m,u){this.__pulseAbort=match(String(u||''));return origOpen.apply(this,arguments);};
XMLHttpRequest.prototype.send=function(){if(this.__pulseAbort){try{Object.defineProperty(this,'readyState',{value:4});Object.defineProperty(this,'status',{value:200});Object.defineProperty(this,'responseText',{value:''});}catch(_){}this.dispatchEvent(new Event('load'));return;}return origSend.apply(this,arguments);};
})();"#,
        ),
        make_scriptlet(
            "no-fetch-if.js",
            &["no-fetch-if", "no-fetch-if.js", "prevent-fetch"],
            r#"(function(){
var needle='{{1}}',origFetch=window.fetch;
function match(u){if(!needle||needle==='{{1}}')return true;try{if(needle[0]==='/'&&needle.lastIndexOf('/')>0){var i=needle.lastIndexOf('/');return new RegExp(needle.slice(1,i),needle.slice(i+1)).test(u);}}catch(_){}return u.indexOf(needle)!==-1;}
window.fetch=function(input){var u=typeof input==='string'?input:(input&&input.url)||'';if(match(u))return Promise.resolve(new Response('',{status:200,statusText:'OK'}));return origFetch.apply(this,arguments);};
})();"#,
        ),
        make_scriptlet(
            "href-sanitizer.js",
            &["href-sanitizer", "href-sanitizer.js"],
            r#"(function(){
var sel='{{1}}',src='{{2}}';if(!sel||sel==='{{1}}')return;
function run(){try{document.querySelectorAll(sel).forEach(function(a){var href=a.getAttribute('href')||'';if(!src||src==='{{2}}')return;if(src.indexOf('?')===0){var u=new URL(href,location.href);var v=u.searchParams.get(src.slice(1));if(v&&/^https?:\/\//i.test(v))a.setAttribute('href',v);}else if(src.indexOf('[')===0){var attr=src.replace(/[\[\]]/g,'');var av=a.getAttribute(attr);if(av&&/^https?:\/\//i.test(av))a.setAttribute('href',av);}});}catch(_){}}
run();if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',run,{once:true});
try{new MutationObserver(run).observe(document.documentElement,{childList:true,subtree:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "set-local-storage-item.js",
            &["set-local-storage-item", "set-local-storage-item.js"],
            r#"(function(){
var k='{{1}}',v='{{2}}';if(!k||k==='{{1}}')return;
try{if(v==='$remove$')localStorage.removeItem(k);else localStorage.setItem(k,v==='{{2}}'?'':v);}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "set-session-storage-item.js",
            &["set-session-storage-item", "set-session-storage-item.js"],
            r#"(function(){
var k='{{1}}',v='{{2}}';if(!k||k==='{{1}}')return;
try{if(v==='$remove$')sessionStorage.removeItem(k);else sessionStorage.setItem(k,v==='{{2}}'?'':v);}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "remove-cookie.js",
            &[
                "remove-cookie",
                "remove-cookie.js",
                "cookie-remover",
                "cookie-remover.js",
            ],
            r#"(function(){
var needle='{{1}}';
function match(n){if(!needle||needle==='{{1}}')return true;try{if(needle[0]==='/'&&needle.lastIndexOf('/')>0){var i=needle.lastIndexOf('/');return new RegExp(needle.slice(1,i),needle.slice(i+1)).test(n);}}catch(_){}return n.indexOf(needle)!==-1;}
try{document.cookie.split(';').forEach(function(c){var name=c.split('=')[0].trim();if(name&&match(name)){document.cookie=name+'=; Max-Age=0; path=/';document.cookie=name+'=; Max-Age=0; path=/; domain=.'+location.hostname;}});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "set-cookie.js",
            &["set-cookie", "set-cookie.js"],
            r#"(function(){
var k='{{1}}',v='{{2}}',p='{{3}}';if(!k||k==='{{1}}')return;
try{document.cookie=k+'='+(v==='{{2}}'?'':v)+'; path='+((p&&p!=='{{3}}')?p:'/');}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "nowebrtc.js",
            &["nowebrtc", "nowebrtc.js"],
            r#"(function(){
var noop=function(){return{createDataChannel:function(){return{close:function(){}};},createOffer:function(){return Promise.reject(new Error('disabled'));},setLocalDescription:function(){return Promise.resolve();},close:function(){},addEventListener:function(){}};};
try{window.RTCPeerConnection=noop;window.webkitRTCPeerConnection=noop;window.mozRTCPeerConnection=noop;}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "abort-on-stack-trace.js",
            &["aost", "aost.js", "abort-on-stack-trace"],
            r#"(function(){
var chain='{{1}}',needle='{{2}}';if(!chain||chain==='{{1}}')return;
var parts=chain.split('.'),magic='__pulse_aost_'+Math.random().toString(36).slice(2);
var prev=window.onerror;window.onerror=function(m){if(typeof m==='string'&&m.indexOf(magic)!==-1)return true;return prev?prev.apply(this,arguments):false;};
var cur=window;for(var i=0;i<parts.length-1;i++){if(!cur)return;cur=cur[parts[i]];}if(!cur)return;
var p=parts[parts.length-1],v=cur[p];
try{Object.defineProperty(cur,p,{get:function(){var st=String((new Error()).stack||'');if(!needle||needle==='{{2}}'||st.indexOf(needle)!==-1)throw new ReferenceError(magic);return v;},set:function(n){v=n;},configurable:true});}catch(_){}
})();"#,
        ),
        make_scriptlet(
            "noeval.js",
            &["noeval", "noeval.js", "noeval-silent", "noeval-silent.js"],
            r#"(function(){try{window.eval=function(){return undefined;};}catch(_){}})();"#,
        ),
        make_scriptlet(
            "popads-dummy.js",
            &["popads-dummy", "popads-dummy.js", "popads.net.js"],
            r#"(function(){try{Object.defineProperty(window,'PopAds',{value:{},writable:false,configurable:false});Object.defineProperty(window,'popns',{value:'popns',writable:false,configurable:false});}catch(_){}})();"#,
        ),
        make_scriptlet(
            "bab-defuser.js",
            &["nobab", "nobab.js", "bab-defuser", "bab-defuser.js"],
            r#"(function(){var d={onDetected:function(){return d;},onNotDetected:function(fn){if(typeof fn==='function')fn();return d;},setOption:function(){return d;},check:function(){return false;},emitEvent:function(){return d;}};try{window.blockAdBlock=d;window.BlockAdBlock=function(){return d;};}catch(_){}})();"#,
        ),
        make_scriptlet(
            "fuckadblock.js-3.2.0",
            &["nofab", "nofab.js", "nofab.js-3.2.0", "fuckadblock.js"],
            r#"(function(){var d={onDetected:function(){return d;},onNotDetected:function(fn){if(typeof fn==='function')fn();return d;},setOption:function(){return d;},check:function(){return false;},emitEvent:function(){return d;}};try{window.fuckAdBlock=d;window.FuckAdBlock=function(){return d;};}catch(_){}})();"#,
        ),
        make_scriptlet(
            "set-attr.js",
            &["set-attr", "set-attr.js"],
            r#"(function(){
var sel='{{1}}',attr='{{2}}',val='{{3}}';if(!sel||sel==='{{1}}'||!attr||attr==='{{2}}')return;
function run(){try{document.querySelectorAll(sel).forEach(function(el){el.setAttribute(attr,val==='{{3}}'?'':val);});}catch(_){}}
run();if(document.readyState==='loading')document.addEventListener('DOMContentLoaded',run,{once:true});
try{new MutationObserver(run).observe(document.documentElement,{childList:true,subtree:true});}catch(_){}
})();"#,
        ),
    ]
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

fn parse_meta_rule_count(raw: &str) -> Option<usize> {
    let trimmed = raw.trim();
    if let Some((_ver, count)) = trimmed.split_once(':') {
        return count.parse::<usize>().ok();
    }
    trimmed.parse::<usize>().ok()
}

/// Expands network rules containing `denyallow=...` (unsupported natively by
/// `adblock 0.14`, used heavily by AdGuard Spanish/Portuguese for streaming
/// sites) into a base block rule plus per-domain `@@||host^` exception rules.
fn expand_denyallow_rule(line: &str) -> Option<Vec<String>> {
    if line.starts_with("@@")
        || line.contains("##")
        || line.contains("#@#")
        || line.contains("#?#")
        || !line.contains("denyallow=")
    {
        return None;
    }
    let (pattern, options_str) = line.rsplit_once('$')?;
    let mut base_opts: Vec<&str> = Vec::new();
    let mut allow_type_opts: Vec<&str> = Vec::new();
    let mut domain_opt: Option<&str> = None;
    let mut denyallow_raw: Option<&str> = None;

    for raw_opt in options_str.split(',') {
        let opt = raw_opt.trim();
        if opt.is_empty() || opt == "_" {
            continue;
        }
        if let Some(rest) = opt.strip_prefix("denyallow=") {
            denyallow_raw = Some(rest);
            continue;
        }
        if opt.starts_with("domain=") {
            domain_opt = Some(opt);
            base_opts.push(opt);
            continue;
        }
        base_opts.push(opt);
        if matches!(
            opt,
            "script"
                | "subdocument"
                | "xmlhttprequest"
                | "image"
                | "stylesheet"
                | "font"
                | "media"
                | "popup"
                | "other"
                | "websocket"
                | "ping"
        ) {
            allow_type_opts.push(opt);
        }
    }

    let domain_opt = domain_opt?;
    let denyallow_raw = denyallow_raw?;
    let mut out = Vec::new();
    out.push(format!("{pattern}${}", base_opts.join(",")));

    let mut exc_opts = allow_type_opts;
    exc_opts.push(domain_opt);
    let exc_suffix = exc_opts.join(",");

    for raw_host in denyallow_raw.split('|') {
        let host = raw_host.trim().to_ascii_lowercase();
        if host.is_empty() || host.starts_with('~') || !is_valid_domain_token(&host) {
            continue;
        }
        out.push(format!("@@||{host}^${exc_suffix}"));
    }
    Some(out)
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
    fn expands_denyallow_rules_for_streaming_sites() {
        let rule = "*$script,3p,denyallow=jkdesa.com|plyr.io,_,domain=jkanime.net|monoschinos2.com";
        let engine = ShieldEngine::from_filter_texts(&[rule.to_string()]);
        assert!(engine.check_network(
            "https://random-ad-9981.xyz/pop.js",
            "https://jkanime.net/",
            "script"
        ));
        assert!(!engine.check_network(
            "https://cdn.jkdesa.com/player.js",
            "https://jkanime.net/",
            "script"
        ));
        assert!(!engine.check_network(
            "https://jkanime.net/assets/app.js",
            "https://jkanime.net/",
            "script"
        ));
        assert!(!engine.check_network(
            "https://random-ad-9981.xyz/pop.js",
            "https://unrelated.example/",
            "script"
        ));
    }

    #[test]
    fn needs_auto_update_checks_missing_version_and_freshness() {
        let dir = std::env::temp_dir().join(format!("pulse-shield-meta-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        assert!(ShieldEngine::needs_auto_update(&dir));

        fs::create_dir_all(&dir).expect("create temp dir");
        fs::write(dir.join("shield.dat"), b"dummy").expect("write dat");
        fs::write(dir.join("shield.meta"), b"161449").expect("write legacy meta");
        assert!(ShieldEngine::needs_auto_update(&dir));

        fs::write(
            dir.join("shield.meta"),
            format!("v{SHIELD_CACHE_VERSION}:161449"),
        )
        .expect("write current meta");
        assert!(!ShieldEngine::needs_auto_update(&dir));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn injects_youtube_and_top_ublock_scriptlets() {
        let rules = [
            "youtube.com##+js(json-prune, playerResponse.adPlacements adPlacements)",
            r"www.youtube.com##+js(json-prune-fetch-response, adPlacements adSlots, , propsToMatch, /\/player(\?|$)/)",
            "example.com##+js(no-fetch-if, ads.js)",
            "example.com##+js(nano-stb, countdown, 5000, 0.02)",
        ]
        .join("\n");
        let engine = ShieldEngine::from_filter_texts(&[rules]);

        let yt = engine
            .cosmetic_and_scriptlets_for_url("https://www.youtube.com/watch?v=abc")
            .1
            .expect("expected YouTube scriptlets");
        assert!(yt.contains("JSON.parse") && yt.contains("adPlacements"));
        assert!(yt.contains("window.fetch"));

        let ex = engine
            .cosmetic_and_scriptlets_for_url("https://example.com/")
            .1
            .expect("expected example scriptlets");
        assert!(ex.contains("ads.js") && ex.contains("countdown"));
    }

    #[test]
    fn injects_ublock_scriptlets_for_matching_domains() {
        let dir =
            std::env::temp_dir().join(format!("pulse-shield-scriptlets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        let custom = dir.join("filters.txt");
        let rules = "jkanime.*##+js(nowoif)\nexample.com##+js(set, adBlockDetected, false)\n";

        let engine = ShieldEngine::from_filter_texts(&[rules.to_string()]);
        let jk = engine.cosmetic_and_scriptlets_for_url("https://jkanime.net/episode/3/");
        assert!(
            jk.1.as_deref().is_some_and(|s| s.contains("window.open")),
            "expected nowoif scriptlet for jkanime.net"
        );
        let ex = engine.cosmetic_and_scriptlets_for_url("https://example.com/");
        assert!(
            ex.1.as_deref()
                .is_some_and(|s| s.contains("adBlockDetected")),
            "expected set-constant scriptlet for example.com"
        );
        assert!(
            engine
                .cosmetic_and_scriptlets_for_url("https://unrelated.example/")
                .1
                .is_none()
        );
        assert!(
            engine
                .cosmetic_and_scriptlets_for_url("http://127.0.0.1:18765/")
                .1
                .is_none()
        );

        let _ = ShieldEngine::compile_and_save_lists(&dir, &[rules.to_string()], &custom)
            .expect("save snapshot");
        let reloaded = ShieldEngine::load_from_dir(&dir, &custom);
        assert!(
            reloaded
                .cosmetic_and_scriptlets_for_url("https://jkanime.net/episode/3/")
                .1
                .as_deref()
                .is_some_and(|s| s.contains("window.open")),
            "scriptlets must still be attached after reloading shield.dat"
        );
        let _ = fs::remove_dir_all(&dir);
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
