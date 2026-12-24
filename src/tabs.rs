//! Pure in-memory tab state for Pulse Browser.
//!
//! This module owns only the model: which tabs exist, their stable
//! identifiers, their URL strings, and which tab is active. It performs no
//! I/O, no URL validation, and no GUI work, so it can be unit tested in
//! isolation and reused by the window shell later.
//!
//! # Invariants
//!
//! - There is always at least one tab.
//! - Every tab has a unique [`TabId`] allocated from a monotonic counter.
//!   Identifiers are never reused, not even after the owning tab is closed.
//! - The active tab is stored as a [`TabId`], never as a positional index.
//!   Closing tabs therefore cannot silently retarget the active tab or make
//!   the active index invalid.
//! - Every operation that takes a [`TabId`] fails (`false` or `None`) when
//!   the identifier is unknown. A navigation event that arrives after its tab
//!   was closed is dropped instead of being applied to another tab.
//!
//! # Closing policy
//!
//! [`Tabs::close`] refuses to close the last remaining tab and returns
//! `false`, leaving the state untouched. A window-level "close browser"
//! action belongs to the application layer, not to this model. Closing the
//! active tab activates its right-hand neighbour, or the new last tab when
//! the closed tab was last.
//!
//! # URL strings
//!
//! URLs are stored verbatim. Scheme validation and normalization are the
//! responsibility of the address-resolution and session-persistence layers;
//! this module never rejects or rewrites a string.

use std::fmt;

/// Stable identifier of a tab.
///
/// Identifiers are allocated by [`Tabs`] from a monotonically increasing
/// counter and are never reused. They are deliberately not positional: a
/// stale identifier can never address a different tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TabId(u64);

impl TabId {
    /// Numeric value of the identifier, useful for logging or for handing the
    /// value to an IPC layer.
    #[must_use]
    pub fn get(self) -> u64 {
        self.0
    }

    /// Rebuilds an identifier from a value that crossed an external boundary
    /// (for example a numeric id from a script event).
    ///
    /// The value is not trusted: operations only act on identifiers that are
    /// currently present in a [`Tabs`] collection, so unknown or stale values
    /// are rejected like any other unknown id.
    #[must_use]
    pub fn from_raw(value: u64) -> Self {
        Self(value)
    }
}

impl fmt::Display for TabId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tab#{}", self.0)
    }
}

/// A single tab: a stable identifier plus its current URL string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tab {
    id: TabId,
    url: String,
}

impl Tab {
    /// Identifier of this tab.
    #[must_use]
    pub fn id(&self) -> TabId {
        self.id
    }

    /// Current URL string, exactly as it was last set.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }
}

/// Ordered collection of tabs plus the active tab.
///
/// The collection is never empty. See the module docs for the invariants and
/// for the behaviour of [`Tabs::close`] on the last tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tabs {
    tabs: Vec<Tab>,
    /// Active tab, addressed by id so index shifts cannot retarget it.
    active: TabId,
    /// Next identifier to allocate. Monotonic, never decremented.
    next_id: u64,
}

impl Tabs {
    /// Creates a collection with a single active tab for `initial_url`.
    #[must_use]
    pub fn new(initial_url: impl Into<String>) -> Self {
        let id = TabId(1);
        Self {
            tabs: vec![Tab {
                id,
                url: initial_url.into(),
            }],
            active: id,
            next_id: 2,
        }
    }

    /// Appends a tab for `url` and returns its identifier.
    ///
    /// The active tab is left unchanged; call [`Tabs::select`] or
    /// [`Tabs::select_index`] when the new tab should become active. The URL
    /// string is stored verbatim.
    #[must_use = "the new tab id is required for later id-addressed updates"]
    pub fn add(&mut self, url: impl Into<String>) -> TabId {
        let next_id = self.next_id.checked_add(1).expect("tab id space exhausted");
        let id = TabId(self.next_id);
        self.next_id = next_id;
        self.tabs.push(Tab {
            id,
            url: url.into(),
        });
        id
    }

    /// Closes the tab identified by `id`.
    ///
    /// Returns `false` and changes nothing when `id` is unknown or when it is
    /// the only remaining tab. Closing the active tab activates its right-hand
    /// neighbour, or the new last tab if the closed tab was last. Closing any
    /// other tab leaves the active tab unchanged.
    pub fn close(&mut self, id: TabId) -> bool {
        let Some(index) = self.index_of(id) else {
            return false;
        };
        if self.tabs.len() == 1 {
            return false;
        }
        self.tabs.remove(index);
        if self.active == id {
            // Prefer the tab that shifted into the closed slot (right-hand
            // neighbour); fall back to the new last tab.
            let next_index = index.min(self.tabs.len() - 1);
            self.active = self.tabs[next_index].id;
        }
        true
    }

    /// Makes the tab identified by `id` active.
    ///
    /// Returns `false` and changes nothing when `id` is unknown.
    pub fn select(&mut self, id: TabId) -> bool {
        if self.contains(id) {
            self.active = id;
            true
        } else {
            false
        }
    }

    /// Makes the tab at `index` active.
    ///
    /// Returns `false` and changes nothing when `index` is out of range, so an
    /// invalid index can never corrupt the active-tab state.
    pub fn select_index(&mut self, index: usize) -> bool {
        match self.tabs.get(index) {
            Some(tab) => {
                self.active = tab.id;
                true
            }
            None => false,
        }
    }

    /// Replaces the URL of the tab identified by `id`.
    ///
    /// Returns `false` and changes nothing when `id` is unknown. This is the
    /// entry point for asynchronous navigation events: an event carrying the
    /// id of a closed tab is dropped instead of landing on another tab.
    pub fn set_url(&mut self, id: TabId, url: impl Into<String>) -> bool {
        match self.tabs.iter_mut().find(|tab| tab.id == id) {
            Some(tab) => {
                tab.url = url.into();
                true
            }
            None => false,
        }
    }

    /// Moves tab `from` to the current position of tab `to`, keeping the active
    /// tab identity unchanged. Returns `false` if either tab is missing or equal.
    pub fn move_tab(&mut self, from: TabId, to: TabId) -> bool {
        if from == to {
            return false;
        }
        let Some(from_idx) = self.index_of(from) else {
            return false;
        };
        let Some(to_idx) = self.index_of(to) else {
            return false;
        };
        let tab = self.tabs.remove(from_idx);
        self.tabs.insert(to_idx, tab);
        true
    }

    /// Returns the tab identified by `id`, or `None` if it is not present.
    #[must_use]
    pub fn get(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    /// Returns whether a tab with `id` is currently present.
    #[must_use]
    pub fn contains(&self, id: TabId) -> bool {
        self.index_of(id).is_some()
    }

    /// Returns the tab at `index`, or `None` when the index is out of range.
    #[must_use]
    pub fn tab_at(&self, index: usize) -> Option<&Tab> {
        self.tabs.get(index)
    }

    /// Returns the active tab.
    #[must_use]
    pub fn active(&self) -> &Tab {
        self.tabs
            .iter()
            .find(|tab| tab.id == self.active)
            .expect("invariant: the active tab always exists")
    }

    /// Identifier of the active tab.
    #[must_use]
    pub fn active_id(&self) -> TabId {
        self.active
    }

    /// URL of the active tab.
    #[must_use]
    pub fn active_url(&self) -> &str {
        self.active().url()
    }

    /// Position of the active tab. Always less than [`Tabs::len`].
    #[must_use]
    pub fn active_index(&self) -> usize {
        self.index_of(self.active)
            .expect("invariant: the active tab always exists")
    }

    /// Number of open tabs. Always at least one.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    /// Always false because the final tab cannot be closed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    /// Iterates over tabs in insertion order.
    pub fn iter(&self) -> impl Iterator<Item = &Tab> + '_ {
        self.tabs.iter()
    }

    fn index_of(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }
}

#[cfg(test)]
mod tests {
    use super::{TabId, Tabs};

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn new_creates_one_active_tab() {
        let tabs = Tabs::new("https://example.com/");

        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_index(), 0);
        assert_eq!(tabs.active_url(), "https://example.com/");
        assert_eq!(tabs.active_id(), TabId::from_raw(1));
        assert_eq!(tabs.active().id(), tabs.active_id());
    }

    #[test]
    fn add_allocates_distinct_increasing_ids_without_changing_active() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();

        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        assert_eq!(tabs.len(), 3);
        assert!(first < second && second < third);
        assert_eq!(tabs.active_id(), first);
        assert_eq!(tabs.active_url(), "https://a.example/");
        assert_eq!(tabs.get(second).unwrap().url(), "https://b.example/");
        assert_eq!(tabs.get(third).unwrap().url(), "https://c.example/");
    }

    #[test]
    fn select_switches_active_tab_and_rejects_unknown_ids() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");

        assert!(tabs.select(second));
        assert_eq!(tabs.active_id(), second);
        assert_eq!(tabs.active_url(), "https://b.example/");

        assert!(!tabs.select(TabId::from_raw(999)));
        assert_eq!(tabs.active_id(), second);

        assert!(tabs.select(first));
        assert_eq!(tabs.active_id(), first);
    }

    #[test]
    fn select_index_rejects_out_of_range_indices() {
        let mut tabs = Tabs::new("https://a.example/");
        let second = tabs.add("https://b.example/");

        assert!(!tabs.select_index(2));
        assert!(!tabs.select_index(usize::MAX));
        assert_eq!(tabs.active_id(), TabId::from_raw(1));

        assert!(tabs.select_index(1));
        assert_eq!(tabs.active_id(), second);
        assert_eq!(tabs.active_index(), 1);
    }

    #[test]
    fn tab_at_rejects_invalid_indices() {
        let mut tabs = Tabs::new("https://a.example/");
        let second = tabs.add("https://b.example/");

        assert_eq!(tabs.tab_at(0).unwrap().id(), TabId::from_raw(1));
        assert_eq!(tabs.tab_at(1).unwrap().id(), second);
        assert!(tabs.tab_at(2).is_none());
        assert!(tabs.tab_at(usize::MAX).is_none());
    }

    #[test]
    fn set_url_updates_only_the_addressed_tab() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");

        assert!(tabs.set_url(second, "https://b.example/next"));
        assert_eq!(tabs.get(second).unwrap().url(), "https://b.example/next");
        assert_eq!(tabs.get(first).unwrap().url(), "https://a.example/");
        assert_eq!(tabs.active_id(), first);
    }

    #[test]
    fn set_url_rejects_unknown_ids() {
        let mut tabs = Tabs::new("https://a.example/");

        assert!(!tabs.set_url(TabId::from_raw(0), "https://evil.example/"));
        assert!(!tabs.set_url(TabId::from_raw(999), "https://evil.example/"));
        assert_eq!(tabs.active_url(), "https://a.example/");
        assert_eq!(tabs.len(), 1);
    }

    #[test]
    fn close_keeps_active_when_closing_another_tab() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        assert!(tabs.select(third));
        assert!(tabs.close(first));

        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_id(), third);
        assert!(tabs.get(second).is_some());
        assert!(tabs.get(first).is_none());
    }

    #[test]
    fn closing_active_middle_tab_activates_right_neighbour() {
        let mut tabs = Tabs::new("https://a.example/");
        let _first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        assert!(tabs.select(second));
        assert!(tabs.close(second));

        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_id(), third);
        assert_eq!(tabs.active_url(), "https://c.example/");
    }

    #[test]
    fn closing_active_first_tab_activates_right_neighbour() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");

        assert!(tabs.select(first));
        assert!(tabs.close(first));

        assert_eq!(tabs.active_id(), second);
        assert_eq!(tabs.active_index(), 0);
    }

    #[test]
    fn closing_active_last_tab_activates_previous_tab() {
        let mut tabs = Tabs::new("https://a.example/");
        let _first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        assert!(tabs.select(third));
        assert!(tabs.close(third));

        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.active_id(), second);
        assert_eq!(tabs.active_index(), 1);
    }

    #[test]
    fn closing_the_last_remaining_tab_is_refused() {
        let mut tabs = Tabs::new("https://only.example/");
        let before = tabs.clone();

        assert!(!tabs.close(tabs.active_id()));
        assert_eq!(tabs, before);
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_url(), "https://only.example/");
    }

    #[test]
    fn repeated_closes_stop_at_one_tab_and_never_panic() {
        let mut tabs = Tabs::new("https://a.example/");
        let _ = tabs.add("https://b.example/");
        let _ = tabs.add("https://c.example/");

        while tabs.len() > 1 {
            assert!(tabs.close(tabs.active_id()));
        }
        let before = tabs.clone();
        assert!(!tabs.close(tabs.active_id()));
        assert_eq!(tabs, before);
        assert_eq!(tabs.active_index(), 0);
    }

    #[test]
    fn closing_unknown_ids_is_a_no_op() {
        let mut tabs = Tabs::new("https://a.example/");
        let _ = tabs.add("https://b.example/");
        let before = tabs.clone();

        assert!(!tabs.close(TabId::from_raw(0)));
        assert!(!tabs.close(TabId::from_raw(999)));
        assert_eq!(tabs, before);
    }

    #[test]
    fn ids_are_never_reused_after_close() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");

        assert!(tabs.close(second));
        let third = tabs.add("https://c.example/");

        assert!(third > second);
        assert_ne!(third, first);
        assert!(tabs.get(second).is_none());
        assert_eq!(tabs.get(third).unwrap().url(), "https://c.example/");
    }

    #[test]
    fn stale_ids_do_not_target_live_tabs() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        assert!(tabs.close(second));

        // Late events for the closed tab must be dropped, not redirected.
        assert!(!tabs.set_url(second, "https://late.example/"));
        assert!(!tabs.select(second));
        assert!(!tabs.close(second));

        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_id(), first);
        assert_eq!(tabs.active_url(), "https://a.example/");
    }

    #[test]
    fn out_of_order_navigation_events_keep_tabs_isolated() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        // Events arrive in reverse creation order, as a real event loop may
        // deliver them.
        assert!(tabs.set_url(third, "https://c.example/next"));
        assert!(tabs.set_url(second, "https://b.example/next"));
        assert!(tabs.set_url(first, "https://a.example/next"));

        assert_eq!(tabs.get(first).unwrap().url(), "https://a.example/next");
        assert_eq!(tabs.get(second).unwrap().url(), "https://b.example/next");
        assert_eq!(tabs.get(third).unwrap().url(), "https://c.example/next");
        assert_eq!(tabs.active_id(), first);

        // A queued event for a tab closed in the meantime must be dropped.
        assert!(tabs.close(second));
        assert!(!tabs.set_url(second, "https://late.example/"));

        assert_eq!(tabs.len(), 2);
        assert_eq!(tabs.get(first).unwrap().url(), "https://a.example/next");
        assert_eq!(tabs.get(third).unwrap().url(), "https://c.example/next");
        assert_eq!(tabs.active_id(), first);
    }

    #[test]
    fn active_index_is_always_in_range_across_operations() {
        let mut tabs = Tabs::new("https://a.example/");
        let first = tabs.active_id();
        let second = tabs.add("https://b.example/");
        let third = tabs.add("https://c.example/");

        for id in [second, first, third] {
            assert!(tabs.select(id));
            assert!(tabs.active_index() < tabs.len());
            assert_eq!(
                tabs.tab_at(tabs.active_index()).unwrap().id(),
                tabs.active_id()
            );
        }

        assert!(tabs.close(third));
        assert!(tabs.active_index() < tabs.len());
        assert_eq!(
            tabs.tab_at(tabs.active_index()).unwrap().id(),
            tabs.active_id()
        );

        assert!(tabs.close(first));
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs.active_index(), 0);
        assert_eq!(
            tabs.tab_at(tabs.active_index()).unwrap().id(),
            tabs.active_id()
        );
    }

    #[test]
    fn iteration_preserves_insertion_order() {
        let mut tabs = Tabs::new("https://a.example/");
        let _ = tabs.add("https://b.example/");
        let _ = tabs.add("https://c.example/");

        let urls: Vec<&str> = tabs.iter().map(|tab| tab.url()).collect();
        assert_eq!(
            urls,
            vec![
                "https://a.example/",
                "https://b.example/",
                "https://c.example/"
            ]
        );
        let ids: Vec<u64> = tabs.iter().map(|tab| tab.id().get()).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }

    #[test]
    fn urls_are_stored_verbatim_without_validation() {
        let mut tabs = Tabs::new("  https://example.com/a?b=c  ");
        assert_eq!(tabs.active_url(), "  https://example.com/a?b=c  ");

        let id = tabs.add("not a url");
        assert_eq!(tabs.get(id).unwrap().url(), "not a url");

        assert!(tabs.set_url(id, ""));
        assert_eq!(tabs.get(id).unwrap().url(), "");
    }

    #[test]
    fn unknown_raw_ids_are_rejected() {
        let mut tabs = Tabs::new("https://a.example/");

        assert!(!tabs.contains(TabId::from_raw(0)));
        assert!(tabs.get(TabId::from_raw(0)).is_none());
        assert!(!tabs.select(TabId::from_raw(u64::MAX)));
        assert!(!tabs.set_url(TabId::from_raw(u64::MAX), "https://x.example/"));
        assert!(!tabs.close(TabId::from_raw(u64::MAX)));
    }

    #[test]
    fn tab_ids_are_ordered_and_hashable() {
        use std::collections::HashSet;

        let low = TabId::from_raw(1);
        let high = TabId::from_raw(2);
        assert!(low < high);

        let mut seen = HashSet::new();
        assert!(seen.insert(low));
        assert!(!seen.insert(low));
        assert!(seen.insert(high));

        assert_eq!(low.to_string(), "tab#1");
        assert_eq!(low.get(), 1);
    }

    #[test]
    fn move_tab_reorders_without_changing_active_tab() {
        let mut tabs = Tabs::new("https://a.example/");
        let a = tabs.active_id();
        let b = tabs.add("https://b.example/");
        let c = tabs.add("https://c.example/");
        assert!(tabs.select(b));
        assert!(tabs.move_tab(c, a));
        let order: Vec<TabId> = tabs.iter().map(super::Tab::id).collect();
        assert_eq!(order, vec![c, a, b]);
        assert_eq!(tabs.active_id(), b);
        assert!(!tabs.move_tab(a, a));
    }

    #[test]
    fn tabs_are_send_and_sync() {
        assert_send_sync::<Tabs>();
        assert_send_sync::<super::Tab>();
        assert_send_sync::<TabId>();
    }
}
