//! Windows-only, main-frame `NavigationStarting` + `NavigationCompleted` adapter.
//!
//! No `Source` reading at `NavigationCompleted`. `NavigationStarting.Uri`
//! (including redirect `NavigationStarting`, same `NavigationId`) records the
//! latest sanitized http(s) URL in a **per-instance bounded map**. Emission
//! requires: `NavigationCompleted.IsSuccess=true`, `NavigationId` equals the
//! **most recent started ID**, mapping exists + is proven safe, and this ID has
//! not already emitted. **Fail closed** if mapping/source unavailable. No
//! global state/APIs; `Arc<Mutex<NavigationTracker>>` per `attach`.
//!
//! **Consumer still MUST check `TabId` + history-enabled.** `navigation_id`
//! carried; consumer checks latest `NavigationStarting` for `(TabId,main-frame)`,
//! `tabs.contains`, closed/reopened, ignores stale. `apply_navigation`/
//! `PageLoadEvent::Finished` are NOT success/history proof.
//!
//! No title; no fragment; http(s) no userinfo. `HistoryEntry` URL+timestamp only.
//!
//! **Same-document navigations:** WebView2 same-document (e.g. `#fragment`;
//! docs say same-doc fragment does not fire `NavigationStarting`, `NavigationId`
//! unchanged; `ContentLoading` not fired; `SourceChanged` may run separately).
//! No new `NavigationStarting` mapping/latest ID. Fragments stripped. This
//! module emits no new history for same-doc; no `NavigationStarting` => no
//! proof. If `NavigationCompleted` repeats existing ID, `completed` dedupes.
//! `history.pushState` is not turned into a proven `NavigationStarting`.
//! `SourceChanged` is not used. Not a no-op WebView2; just no *new proven
//! NavigationStarting→Completed mapping* here.

#![cfg(windows)]
// Public independent API retained for later history integration; no history UI yet.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::tabs::TabId;
use url::Url;
use webview2_com::{
    Microsoft::Web::WebView2::Win32::*, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, take_pwstr,
};
use windows::core::{BOOL, PWSTR};
use winit::event_loop::EventLoopProxy;
use wry::{WebView, WebViewExtWindows};

/// Bounded per-navigation retention. No unbounded map/set.
pub const MAX_NAVIGATIONS: usize = 128;
/// Tombstone safety cap. Once reached, tracker disabled for WebView lifetime.
pub const MAX_TOMBSTONES: usize = 1024;

/// Emitted once per successful main-frame navigation with proven recorded URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NavigationCompleted<T = TabId> {
    pub tab: T,
    pub navigation_id: u64,
    /// Latest sanitized URL recorded at `NavigationStarting`, incl. redirects.
    /// Fragment stripped. Query kept. No title. `Source` NOT read.
    pub url: String,
    /// Consent/generation captured at `NavigationStarting`. Consumer persists
    /// only if this equals current enabled `history_generation` (not disabled),
    /// plus live tab identity. Navigation started before opt-in/after opt-out has
    /// old generation and is ignored even if `NavigationCompleted` queues late.
    pub starting_generation: u64,
}

/// One-shot, fail-closed notification emitted when a tracker's tombstone cap is
/// reached. It deliberately contains only the affected tab and no URL or other
/// navigation data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavigationSafetyDisabled<T = TabId> {
    pub tab: T,
}

/// Per-ID recorded start. No `Source`. `starting_generation` at `NavigationStarting`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedNavigation {
    pub url: String,
    pub starting_generation: u64,
}

/// Independent event enum for `EventLoopProxy<NavigationEvent>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NavigationEvent<T: 'static = TabId> {
    Completed(NavigationCompleted<T>),
    /// Emitted at most once per tracker after the tombstone safety cap is
    /// reached. Contains no URL.
    SafetyDisabled(NavigationSafetyDisabled<T>),
}

/// `EventLoopProxy or callback`.
pub enum NavigationSink<T: 'static = TabId> {
    Callback {
        completed: Box<dyn Fn(NavigationCompleted<T>) + Send + Sync + 'static>,
        safety_disabled: Option<Box<dyn Fn(NavigationSafetyDisabled<T>) + Send + Sync + 'static>>,
    },
    Proxy(EventLoopProxy<NavigationEvent<T>>),
}

impl<T, F> From<F> for NavigationSink<T>
where
    T: Send + 'static,
    F: Fn(NavigationCompleted<T>) + Send + Sync + 'static,
{
    fn from(callback: F) -> Self {
        Self::Callback {
            completed: Box::new(callback),
            safety_disabled: None,
        }
    }
}

impl<T: 'static> From<EventLoopProxy<NavigationEvent<T>>> for NavigationSink<T> {
    fn from(proxy: EventLoopProxy<NavigationEvent<T>>) -> Self {
        Self::Proxy(proxy)
    }
}

impl<T: 'static> NavigationSink<T> {
    /// Builds a callback sink with an additional one-shot safety callback.
    pub fn with_safety_disabled<F, G>(completed: F, safety_disabled: G) -> Self
    where
        F: Fn(NavigationCompleted<T>) + Send + Sync + 'static,
        G: Fn(NavigationSafetyDisabled<T>) + Send + Sync + 'static,
    {
        Self::Callback {
            completed: Box::new(completed),
            safety_disabled: Some(Box::new(safety_disabled)),
        }
    }

    /// Invokes the safety callback if one was supplied.
    pub fn emit_safety_disabled(&self, event: NavigationSafetyDisabled<T>) {
        if let Self::Callback {
            safety_disabled: Some(callback),
            ..
        } = self
        {
            callback(event);
        }
    }
}

/// History-shaped record. **URL + timestamp only**: no title, no fragment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryEntry {
    pub url: String,
    pub timestamp: SystemTime,
}

/// Per-`attach` pure tracker. No globals. `latest_started` + bounded maps.
#[derive(Debug, Clone)]
pub struct NavigationTracker {
    latest_started: Option<u64>,
    started: BTreeMap<u64, StartedNavigation>,
    started_order: VecDeque<u64>,
    /// Original `starting_generation` for `navigation_id`, kept across redirects.
    original_generation: BTreeMap<u64, u64>,
    original_order: VecDeque<u64>,
    /// Tombstones: unsafe/malformed/evicted/reappeared IDs. Bounded; never cleared.
    tombstones: BTreeSet<u64>,
    /// Once tombstone cap reached, disable tracker for WebView lifetime.
    safety_disabled: bool,
    /// One-shot latch for the fail-closed safety notification. Tombstones are
    /// retained; only this latch prevents repeated notifications.
    safety_disabled_notified: bool,
    tombstone_cap: usize,
    completed: BTreeSet<u64>,
    completed_order: VecDeque<u64>,
    max_navigations: usize,
}

impl Default for NavigationTracker {
    fn default() -> Self {
        Self::with_capacity(MAX_NAVIGATIONS)
    }
}

impl NavigationTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_capacity(max_navigations: usize) -> Self {
        Self {
            latest_started: None,
            started: BTreeMap::new(),
            started_order: VecDeque::new(),
            original_generation: BTreeMap::new(),
            original_order: VecDeque::new(),
            tombstones: BTreeSet::new(),
            safety_disabled: false,
            safety_disabled_notified: false,
            tombstone_cap: max_navigations.clamp(1, MAX_TOMBSTONES),
            completed: BTreeSet::new(),
            completed_order: VecDeque::new(),
            max_navigations: max_navigations.max(1),
        }
    }

    pub fn latest_started(&self) -> Option<u64> {
        self.latest_started
    }

    pub fn started_url(&self, navigation_id: u64) -> Option<&str> {
        self.started
            .get(&navigation_id)
            .map(|started| started.url.as_str())
    }

    pub fn started_generation(&self, navigation_id: u64) -> Option<u64> {
        self.started
            .get(&navigation_id)
            .map(|started| started.starting_generation)
    }

    pub fn len(&self) -> usize {
        self.started.len()
    }

    pub fn is_empty(&self) -> bool {
        self.started.is_empty()
    }

    pub fn max_navigations(&self) -> usize {
        self.max_navigations
    }

    pub fn is_completed(&self, navigation_id: u64) -> bool {
        self.completed.contains(&navigation_id)
    }

    /// Whether the tracker has entered the lifetime fail-closed state.
    pub fn is_safety_disabled(&self) -> bool {
        self.safety_disabled
    }

    /// Returns the one-shot safety notification after the tombstone cap is
    /// reached. Repeated calls return `None` until a new tracker is created.
    /// The notification contains no URL or other navigation data.
    pub fn take_safety_disabled_notification<T: Copy>(
        &mut self,
        tab: T,
    ) -> Option<NavigationSafetyDisabled<T>> {
        if self.safety_disabled && !self.safety_disabled_notified {
            self.safety_disabled_notified = true;
            Some(NavigationSafetyDisabled { tab })
        } else {
            None
        }
    }

    /// `NavigationStarting` main frame. `navigation_id` + `uri`. Including
    /// redirects: repeated same-ID events **update recorded URL**; latest wins.
    /// Sets `latest_started`. Unsafe/malformed/empty URI => no proven mapping.
    /// No `Cancel`/`SetCancel`; no navigation interception. No `Source`.
    pub fn on_started(&mut self, navigation_id: u64, uri: &str) {
        self.on_started_with_generation(navigation_id, uri, 0);
    }

    /// `NavigationStarting` with **starting generation** snapshot. `latest`
    /// URL incl. redirects. No `SetCancel`. Generation read once at starting.
    pub fn on_started_with_generation(
        &mut self,
        navigation_id: u64,
        uri: &str,
        starting_generation: u64,
    ) {
        if self.safety_disabled {
            return; // tombstone safety cap reached: fail closed for lifetime
        }
        self.latest_started = Some(navigation_id);

        // A `navigation_id` seen before but no longer provable => fail closed;
        // don't let redirect/reappearance grant a newer generation.
        let reappeared = self.tombstones.contains(&navigation_id);
        let known_original = self.original_generation.get(&navigation_id).copied();
        // Preserve ORIGINAL consent for the entire navigation ID incl. redirects.
        let original = known_original.unwrap_or(starting_generation);

        self.started_order.retain(|id| *id != navigation_id);
        self.started.remove(&navigation_id);

        if reappeared {
            self.prune_original(navigation_id);
            self.mark_tombstone(navigation_id); // no newer generation
        } else {
            self.original_order.retain(|id| *id != navigation_id);
            self.original_generation.insert(navigation_id, original);
            self.original_order.push_back(navigation_id);

            if let Some(url) = sanitize_http_url(uri) {
                // Safe intermediary + safe final: latest URL wins, ORIGINAL generation.
                self.started.insert(
                    navigation_id,
                    StartedNavigation {
                        url,
                        starting_generation: original,
                    },
                );
                self.started_order.push_back(navigation_id);
            } else {
                // Unsafe/malformed intermediary => no proven final; tombstone.
                self.prune_original(navigation_id);
                self.mark_tombstone(navigation_id);
            }
        }

        self.evict_started();
    }

    /// `NavigationCompleted` main frame. `tab`. Only `is_success=true`.
    /// Requires `navigation_id==latest_started`, proven mapping, not duplicate.
    /// `source`/`Source` not consulted. `None` if anything unavailable.
    pub fn on_completed<T: Copy>(
        &mut self,
        tab: T,
        navigation_id: u64,
        is_success: bool,
    ) -> Option<NavigationCompleted<T>> {
        if self.safety_disabled {
            return None;
        }
        if !is_success || self.latest_started != Some(navigation_id) {
            return None;
        }
        if self.completed.contains(&navigation_id) {
            return None; // duplicates
        }
        if self.tombstones.contains(&navigation_id) {
            return None; // unsafe intermediary / evicted proof / reappeared id
        }
        let started = self.started.get(&navigation_id).cloned()?; // fail closed
        let mut event = filter_completed(tab, navigation_id, &started.url, true)?;
        event.starting_generation = started.starting_generation;
        self.completed.insert(navigation_id);
        self.completed_order.push_back(navigation_id);
        self.evict_completed();
        Some(event)
    }

    fn prune_original(&mut self, navigation_id: u64) {
        self.original_generation.remove(&navigation_id);
        self.original_order.retain(|id| *id != navigation_id);
    }

    fn mark_tombstone(&mut self, navigation_id: u64) {
        if self.safety_disabled {
            return;
        }
        // Bounded tombstones; once cap reached disable tracker for WebView
        // lifetime. NEVER clear tombstones to re-admit old navigation IDs.
        if self.tombstones.len() >= self.tombstone_cap && !self.tombstones.contains(&navigation_id)
        {
            self.safety_disabled = true;
            self.started.clear();
            self.started_order.clear();
            self.original_generation.clear();
            self.original_order.clear();
            self.completed.clear();
            self.completed_order.clear();
            return; // `tombstones` retained, not cleared
        }
        self.tombstones.insert(navigation_id);
    }

    fn evict_started(&mut self) {
        while self.started_order.len() > self.max_navigations {
            if let Some(old) = self.started_order.pop_front() {
                self.started.remove(&old); // evicted => cannot emit
                self.mark_tombstone(old);
            }
        }
        while self.original_order.len() > self.max_navigations {
            if let Some(old) = self.original_order.pop_front() {
                self.original_generation.remove(&old); // original unknown
                self.started.remove(&old);
                self.started_order.retain(|id| *id != old);
                self.mark_tombstone(old); // reappearing id => fail closed
            }
        }
    }

    fn evict_completed(&mut self) {
        while self.completed_order.len() > self.max_navigations {
            if let Some(old) = self.completed_order.pop_front() {
                self.completed.remove(&old);
            }
        }
    }
}

/// RAII subscription. Retains `ICoreWebView2`. Removes **both** tokens safely.
pub struct NavigationSubscription {
    core: Option<ICoreWebView2>,
    starting_token: i64,
    completed_token: i64,
}

impl NavigationSubscription {
    /// `add_NavigationStarting` token.
    pub fn starting_token(&self) -> i64 {
        self.starting_token
    }

    /// `add_NavigationCompleted` token.
    pub fn completed_token(&self) -> i64 {
        self.completed_token
    }
}

impl Drop for NavigationSubscription {
    fn drop(&mut self) {
        if let Some(core) = self.core.take() {
            if let Err(error) = unsafe { core.remove_NavigationCompleted(self.completed_token) } {
                eprintln!("navigation: remove_NavigationCompleted failed: {error}");
            }
            if let Err(error) = unsafe { core.remove_NavigationStarting(self.starting_token) } {
                eprintln!("navigation: remove_NavigationStarting failed: {error}");
            }
        }
    }
}

/// Registers **main-frame** `NavigationStarting` + `NavigationCompleted`.
/// `tab`. `sink`. Per-instance `NavigationTracker`. No `Source`. No globals.
/// `EventLoopProxy<NavigationEvent>` or `Fn(NavigationCompleted)`. `Fn`.
/// Returns subscription removing both. Consumer still checks tab identity + history.
pub fn attach<T>(
    webview: &WebView,
    tab: T,
    sink: impl Into<NavigationSink<T>>,
) -> windows::core::Result<NavigationSubscription>
where
    T: Copy + Send + Sync + std::fmt::Debug + 'static,
{
    attach_with_generation(webview, tab, Arc::new(AtomicU64::new(0)), sink)
}

/// `attach` + shared `history_generation`. `Arc<AtomicU64>`. `0` disabled.
/// Generation read once at `NavigationStarting`; completion carries it. Toggles
/// `fetch_add`, so pre-opt-in/post-opt-out queued completions can't persist.
/// No global API; consumer checks enabled + current generation + live tab identity.
pub fn attach_with_generation<T>(
    webview: &WebView,
    tab: T,
    history_generation: Arc<AtomicU64>,
    sink: impl Into<NavigationSink<T>>,
) -> windows::core::Result<NavigationSubscription>
where
    T: Copy + Send + Sync + std::fmt::Debug + 'static,
{
    let core: ICoreWebView2 = webview.webview().clone();
    let sink = Arc::new(sink.into());
    let tracker = Arc::new(Mutex::new(NavigationTracker::new()));

    let starting_tracker = Arc::clone(&tracker);
    let starting_sink = Arc::clone(&sink);
    let starting_tab = tab;
    let starting_generation = Arc::clone(&history_generation);
    let starting_handler =
        NavigationStartingEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut navigation_id = 0u64;
                if unsafe { args.NavigationId(&mut navigation_id) }.is_ok() {
                    let mut uri = PWSTR::null();
                    if unsafe { args.Uri(&mut uri) }.is_ok() {
                        let uri = take_pwstr(uri); // CoTaskMemFree
                        // Snapshot consent/generation once at NavigationStarting.
                        let generation = starting_generation.load(Ordering::Acquire);
                        if let Ok(mut tracker) = starting_tracker.lock() {
                            tracker.on_started_with_generation(navigation_id, &uri, generation); // incl. redirects
                            if let Some(notification) =
                                tracker.take_safety_disabled_notification(starting_tab)
                            {
                                emit_safety_disabled(&starting_sink, notification);
                            }
                        } // lock failure => no mapping => fail closed
                    }
                }
            }
            Ok(())
        }));

    let mut starting_token = 0i64;
    unsafe { core.add_NavigationStarting(&starting_handler, &mut starting_token) }?;

    let completed_tracker = Arc::clone(&tracker);
    let completed_sink = Arc::clone(&sink);
    let event_tab = tab;
    let completed_handler =
        NavigationCompletedEventHandler::create(Box::new(move |_sender, args| {
            if let Some(args) = args {
                let mut success = BOOL::default();
                // `IsSuccess`. `NavigationCompleted` != `PageLoadEvent::Finished`.
                let is_success =
                    unsafe { args.IsSuccess(&mut success) }.is_ok() && success.as_bool();
                let mut navigation_id = 0u64;
                if unsafe { args.NavigationId(&mut navigation_id) }.is_ok() {
                    // NO `ICoreWebView2::Source`. Recorded NavigationStarting URL.
                    if let Ok(mut tracker) = completed_tracker.lock() {
                        if let Some(event) =
                            tracker.on_completed(event_tab, navigation_id, is_success)
                        {
                            emit(&completed_sink, event); // still stale/TabId/history check consumer
                        }
                        if let Some(notification) =
                            tracker.take_safety_disabled_notification(event_tab)
                        {
                            emit_safety_disabled(&completed_sink, notification);
                        }
                    }
                }
            }
            Ok(())
        }));

    let mut completed_token = 0i64;
    if let Err(error) =
        unsafe { core.add_NavigationCompleted(&completed_handler, &mut completed_token) }
    {
        let _ = unsafe { core.remove_NavigationStarting(starting_token) };
        return Err(error);
    }

    Ok(NavigationSubscription {
        core: Some(core),
        starting_token,
        completed_token,
    })
}

fn emit<T: Send + 'static>(sink: &NavigationSink<T>, event: NavigationCompleted<T>) {
    match sink {
        NavigationSink::Callback { completed, .. } => completed(event),
        NavigationSink::Proxy(proxy) => {
            let _ = proxy.send_event(NavigationEvent::Completed(event));
        }
    }
}

fn emit_safety_disabled<T: Send + 'static>(
    sink: &NavigationSink<T>,
    event: NavigationSafetyDisabled<T>,
) {
    match sink {
        NavigationSink::Callback {
            safety_disabled: Some(callback),
            ..
        } => callback(event),
        NavigationSink::Callback {
            safety_disabled: None,
            ..
        } => {}
        NavigationSink::Proxy(proxy) => {
            let _ = proxy.send_event(NavigationEvent::SafetyDisabled(event));
        }
    }
}

/// Registers observers with a dedicated one-shot safety callback.
pub fn attach_with_generation_and_safety_handler<T>(
    webview: &WebView,
    tab: T,
    history_generation: Arc<AtomicU64>,
    completed: impl Fn(NavigationCompleted<T>) + Send + Sync + 'static,
    safety_disabled: impl Fn(NavigationSafetyDisabled<T>) + Send + Sync + 'static,
) -> windows::core::Result<NavigationSubscription>
where
    T: Copy + Send + Sync + std::fmt::Debug + 'static,
{
    attach_with_generation(
        webview,
        tab,
        history_generation,
        NavigationSink::with_safety_disabled(completed, safety_disabled),
    )
}

/// Pure filter. `is_success=false`=>None. safe http(s), no userinfo, no
/// malformed, **fragment stripped, query kept**. `source` = recorded Starting
/// URL here; `NavigationTracker` requires proven mapping. `navigation_id`.
pub fn filter_completed<T>(
    tab: T,
    navigation_id: u64,
    source: &str,
    is_success: bool,
) -> Option<NavigationCompleted<T>> {
    if !is_success {
        return None;
    }
    let url = sanitize_http_url(source)?;
    Some(NavigationCompleted {
        tab,
        navigation_id,
        url,
        starting_generation: 0,
    })
}

/// safe http(s), no userinfo, **no fragment**, query kept.
pub fn sanitize_http_url(source: &str) -> Option<String> {
    let mut url = Url::parse(source.trim()).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    if url.host_str().is_none_or(|host| host.is_empty()) {
        return None;
    }
    url.set_fragment(None);
    Some(url.to_string())
}

pub fn strip_fragment(source: &str) -> Option<String> {
    sanitize_http_url(source)
}

/// URL + timestamp only. No title/fragment. `event`. `timestamp`. No persist.
pub fn history_entry(event: &NavigationCompleted, timestamp: SystemTime) -> Option<HistoryEntry> {
    Some(HistoryEntry {
        url: sanitize_http_url(&event.url)?,
        timestamp,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab() -> TabId {
        TabId::from_raw(7)
    }

    const A: &str = "https://example.com/a";
    const B: &str = "https://example.com/b";
    const C: &str = "https://example.com/c";

    #[test]
    fn overlap_only_most_recent_started_id_can_emit() {
        let mut t = NavigationTracker::new();
        t.on_started(1, A);
        t.on_started(2, B); // overlapping starts; latest=2
        assert!(t.on_completed(tab(), 1, true).is_none()); // older completes first
        assert_eq!(t.on_completed(tab(), 2, true).unwrap().url, B);
        // consumer still checks TabId + history; module only proves Starting map
    }

    #[test]
    fn redirect_same_navigation_id_updates_recorded_url() {
        let mut t = NavigationTracker::new();
        t.on_started(1, A);
        t.on_started(1, B); // redirect NavigationStarting, same NavigationId
        t.on_started(1, C); // latest wins; fragment stripped by sanitize
        assert_eq!(t.started_url(1), Some(C));
        let e = t.on_completed(tab(), 1, true).unwrap();
        assert_eq!(e.url, C); // NOT NavigationCompleted.Source; NOT original
    }

    #[test]
    fn redirect_fragment_is_stripped_query_kept() {
        let mut t = NavigationTracker::new();
        t.on_started(1, "https://example.com/a?x=1#frag");
        let e = t.on_completed(tab(), 1, true).unwrap();
        assert_eq!(e.url, "https://example.com/a?x=1");
    }

    #[test]
    fn failed_navigation_is_not_recorded() {
        let mut t = NavigationTracker::new();
        t.on_started(1, A);
        assert!(t.on_completed(tab(), 1, false).is_none());
        assert!(!t.is_completed(1));
        // failed does not block a later proven success on same id
        assert!(t.on_completed(tab(), 1, true).is_some());
    }

    #[test]
    fn duplicates_only_emit_once() {
        let mut t = NavigationTracker::new();
        t.on_started(1, A);
        t.on_started(1, A); // duplicate Starting
        assert!(t.on_completed(tab(), 1, true).is_some());
        assert!(t.on_completed(tab(), 1, true).is_none()); // duplicate Completed
        assert!(t.on_completed(tab(), 1, true).is_none());
    }

    #[test]
    fn missing_or_unprovable_mapping_fails_closed() {
        let mut t = NavigationTracker::new();
        assert!(t.on_completed(tab(), 1, true).is_none()); // no mapping
        t.on_started(1, "javascript:alert(1)"); // latest id but unsafe
        assert!(t.started_url(1).is_none());
        assert!(t.on_completed(tab(), 1, true).is_none());
        t.on_started(1, "not-a-url");
        assert!(t.on_completed(tab(), 1, true).is_none());
    }

    #[test]
    fn bounded_eviction_oldest_unavailable() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started(1, A);
        t.on_started(2, B); // evicts 1
        assert_eq!(t.len(), 1);
        assert!(t.started_url(1).is_none());
        assert!(t.on_completed(tab(), 1, true).is_none()); // evicted; also not latest
        assert_eq!(t.on_completed(tab(), 2, true).unwrap().url, B);
    }

    #[test]
    fn bounded_completed_set_allows_no_unbounded_growth() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started(1, A);
        assert!(t.on_completed(tab(), 1, true).is_some());
        t.on_started(2, B);
        assert!(t.on_completed(tab(), 2, true).is_some()); // evicts completed 1
        assert!(t.len() <= t.max_navigations());
    }

    #[test]
    fn off_start_redirect_on_same_id_preserves_original_generation() {
        // Navigation begins OFF (0); opt-in ON before redirect/same NavigationId.
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(1, A, 0);
        t.on_started_with_generation(1, B, 1); // redirect, current ON=1
        t.on_started_with_generation(1, C, 1);
        let e = t.on_completed(tab(), 1, true).unwrap();
        assert_eq!(e.url, C); // latest safe URL
        assert_eq!(e.starting_generation, 0); // ORIGINAL OFF => consumer no-op
        assert_eq!(t.started_generation(1), Some(0));
    }

    #[test]
    fn on_then_off_then_on_same_id_preserves_original_not_newer() {
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(1, A, 1); // ON gen1
        t.on_started_with_generation(1, B, 0); // opt-out gen0/off
        t.on_started_with_generation(1, C, 1); // opt-on newer gen1/3 in main
        let e = t.on_completed(tab(), 1, true).unwrap();
        assert_eq!(e.starting_generation, 1); // original, not newer current
        // main compares event.starting_generation == current; stale => no history
    }

    #[test]
    fn malformed_intermediate_then_safe_same_id_fails_closed() {
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(1, A, 1);
        t.on_started_with_generation(1, "javascript:alert(1)", 1); // unsafe intermediary
        t.on_started_with_generation(1, B, 1); // safe redirect afterwards
        assert!(t.on_completed(tab(), 1, true).is_none());
        assert!(t.started_url(1).is_none());
    }

    #[test]
    fn same_id_redirects_update_url_not_original_generation() {
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(7, A, 5);
        t.on_started_with_generation(7, B, 99); // redirect; newer gen ignored
        t.on_started_with_generation(7, C, 99);
        let e = t.on_completed(tab(), 7, true).unwrap();
        assert_eq!(e.navigation_id, 7);
        assert_eq!(e.url, C);
        assert_eq!(e.starting_generation, 5);
    }

    #[test]
    fn evicted_or_reappeared_id_after_eviction_fails_closed_no_new_generation() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(1, A, 1);
        t.on_started_with_generation(2, B, 1); // evicts id 1
        assert!(t.on_completed(tab(), 1, true).is_none());
        // id 1 reappears with newer generation; original evicted => fail closed
        t.on_started_with_generation(1, C, 999);
        assert!(t.started_url(1).is_none());
        assert!(t.on_completed(tab(), 1, true).is_none());
        assert_ne!(t.started_generation(1), Some(999));
    }

    #[test]
    fn tombstone_cap_disables_tracker_for_lifetime_no_reuse() {
        // max=1 => one tombstone cap. unsafe id tombstoned first.
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(1, "javascript:alert(1)", 1); // unsafe id=1
        assert!(t.on_completed(tab(), 1, true).is_none());
        // >capacity + reappearing old id + newer generation => no re-admission.
        t.on_started_with_generation(1, A, 999);
        t.on_started_with_generation(2, B, 999);
        t.on_started_with_generation(1, C, 999);
        assert!(t.on_completed(tab(), 1, true).is_none());
        assert!(t.on_completed(tab(), 2, true).is_none()); // disabled lifetime
        assert!(t.started_url(1).is_none());
        assert!(t.started_generation(1).is_none());
        // no clearing tombstones; no generation privacy leak; no reuse.
    }

    #[test]
    fn unsafe_ids_and_unknown_evicted_reappeared_fail_closed_generation_private() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(10, A, 7);
        t.on_started_with_generation(11, "not-a-url", 7); // unsafe id=11 tombstone
        t.on_started_with_generation(12, B, 7); // evict id=10
        // old id=10 reappears with newer generation => no new grant
        t.on_started_with_generation(10, C, 999);
        assert!(t.on_completed(tab(), 10, true).is_none());
        assert!(t.on_completed(tab(), 11, true).is_none());
        assert!(t.on_completed(tab(), 12, true).is_none());
        assert_ne!(t.started_generation(10), Some(999));
    }

    #[test]
    fn no_stale_event_accepted() {
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(1, A, 0);
        t.on_started_with_generation(2, B, 1); // latest id=2
        assert!(t.on_completed(tab(), 1, true).is_none()); // stale id=1
        let e = t.on_completed(tab(), 2, true).unwrap();
        assert_eq!(e.starting_generation, 1);
    }

    #[test]
    fn consent_generation_captured_at_starting_for_consumer() {
        // Navigation started while disabled (generation=0)...
        let mut t = NavigationTracker::new();
        t.on_started_with_generation(1, A, 0);
        // ...consumer opts in (would `fetch_add`; current generation now !=0)...
        // completion still carries old starting_generation=0 => consumer no-op.
        let pre = t.on_completed(tab(), 1, true).unwrap();
        assert_eq!(pre.starting_generation, 0);

        // started after opt-in generation=1, completed => carries 1.
        t.on_started_with_generation(2, B, 1);
        assert_eq!(
            t.on_completed(tab(), 2, true).unwrap().starting_generation,
            1
        );

        // opt-out `fetch_add` while completion queued; old generation carried.
        t.on_started_with_generation(3, C, 1);
        let stale = t.on_completed(tab(), 3, true).unwrap(); // module can't see opt-out
        assert_eq!(stale.starting_generation, 1); // consumer compares to current !=1
        // module itself doesn't persist; consumer enforces current+enabled+TabId
    }

    #[test]
    fn pure_filter_and_history_shape() {
        assert!(filter_completed(tab(), 1, A, false).is_none());
        for bad in [
            "about:blank",
            "file:///x",
            "javascript:alert(1)",
            "pulse://localhost/",
            "x",
            "",
        ] {
            assert!(filter_completed(tab(), 1, bad, true).is_none(), "{bad}");
        }
        let e = filter_completed(tab(), 1, "https://example.com/p?q=secret#f", true).unwrap();
        let h = history_entry(&e, SystemTime::UNIX_EPOCH).unwrap();
        assert_eq!(h.url, "https://example.com/p?q=secret");
        assert_eq!(h.timestamp, SystemTime::UNIX_EPOCH);
        let HistoryEntry { url, timestamp } = h;
        let _ = (url, timestamp);
    }

    #[test]
    fn safety_disabled_notification_is_one_shot() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(7, "javascript:alert(1)", 1); // first tombstone
        t.on_started_with_generation(8, "not-a-url", 1); // reaches cap
        assert!(t.is_safety_disabled());
        let first = t.take_safety_disabled_notification(tab()).unwrap();
        assert_eq!(first.tab, tab());
        assert!(t.take_safety_disabled_notification(tab()).is_none());
        assert!(t.is_safety_disabled());
    }

    #[test]
    fn safety_disabled_notification_does_not_include_url() {
        let notification = NavigationSafetyDisabled { tab: tab() };
        // The type intentionally has no URL/navigation data field.
        assert_eq!(notification.tab, tab());
    }

    #[test]
    fn safety_disabled_notification_survives_repeated_unsafe_starts() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(5, "javascript:alert(1)", 1); // first tombstone
        t.on_started_with_generation(6, "not-a-url", 2); // reaches cap
        assert!(t.take_safety_disabled_notification(tab()).is_some());
        t.on_started_with_generation(7, "https://example.com/x", 3);
        assert!(t.take_safety_disabled_notification(tab()).is_none());
        assert!(t.is_safety_disabled());
    }

    #[test]
    fn reused_non_monotonic_ids_cannot_grant_newer_generation() {
        let mut t = NavigationTracker::with_capacity(2);
        t.on_started_with_generation(9, A, 1);
        t.on_started_with_generation(2, B, 1);
        t.on_started_with_generation(3, "https://example.com/c", 1); // evicts id 9
        t.on_started_with_generation(9, C, 999); // id 9 reappears with newer generation
        assert!(t.started_url(9).is_none());
        assert!(t.started_generation(9).is_none());
        assert!(t.on_completed(tab(), 9, true).is_none());
    }

    #[test]
    fn safety_notification_one_shot_with_non_monotonic_ids() {
        let mut t = NavigationTracker::with_capacity(1);
        t.on_started_with_generation(42, "javascript:alert(1)", 1); // first tombstone
        t.on_started_with_generation(1, "not-a-url", 2); // reaches cap
        assert!(t.take_safety_disabled_notification(tab()).is_some());
        t.on_started_with_generation(42, "https://example.com/x", 3);
        assert!(t.take_safety_disabled_notification(tab()).is_none());
        assert!(t.is_safety_disabled());
    }
}
