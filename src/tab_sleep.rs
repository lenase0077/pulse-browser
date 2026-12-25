//! Pure planning logic for sleeping inactive background tabs to reclaim RAM.
//!
//! No WebView or OS dependencies: callers pass the active tab id, currently
//! loaded tab ids, and last-active timestamps.

use crate::tabs::TabId;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Returns loaded background tabs that have been inactive for at least
/// `sleep_after`. Returns an empty list when `sleep_after` is zero (disabled).
pub fn tabs_to_sleep(
    active: TabId,
    loaded_tabs: &[TabId],
    last_active: &HashMap<TabId, Instant>,
    now: Instant,
    sleep_after: Duration,
) -> Vec<TabId> {
    if sleep_after.is_zero() {
        return Vec::new();
    }
    let mut due: Vec<TabId> = loaded_tabs
        .iter()
        .copied()
        .filter(|id| {
            *id != active
                && last_active
                    .get(id)
                    .is_some_and(|seen| now.saturating_duration_since(*seen) >= sleep_after)
        })
        .collect();
    due.sort_by_key(|id| id.get());
    due
}

/// Returns all loaded tabs except `active`, sorted deterministically by id.
pub fn inactive_loaded_tabs(active: TabId, loaded_tabs: &[TabId]) -> Vec<TabId> {
    let mut targets: Vec<TabId> = loaded_tabs
        .iter()
        .copied()
        .filter(|id| *id != active)
        .collect();
    targets.sort_by_key(|id| id.get());
    targets
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_when_sleep_after_is_zero() {
        let base = Instant::now();
        let now = base + Duration::from_secs(3600);
        let active = TabId::from_raw(1);
        let bg = TabId::from_raw(2);
        let mut last = HashMap::new();
        last.insert(bg, base);
        assert!(tabs_to_sleep(active, &[active, bg], &last, now, Duration::ZERO).is_empty());
    }

    #[test]
    fn never_sleeps_active_tab_and_respects_threshold() {
        let base = Instant::now();
        let now = base + Duration::from_secs(10_000);
        let t1 = TabId::from_raw(1);
        let t2 = TabId::from_raw(2);
        let t3 = TabId::from_raw(3);
        let t4 = TabId::from_raw(4);
        let mut last = HashMap::new();
        last.insert(t1, base); // active: must not sleep
        last.insert(t2, now - Duration::from_secs(899)); // just under threshold
        last.insert(t3, now - Duration::from_secs(900)); // exact threshold
        last.insert(t4, now - Duration::from_secs(1800)); // over threshold

        let due = tabs_to_sleep(t1, &[t4, t2, t1, t3], &last, now, Duration::from_secs(900));
        assert_eq!(due, vec![t3, t4]);
    }

    #[test]
    fn inactive_loaded_tabs_excludes_active_and_sorts() {
        let t1 = TabId::from_raw(1);
        let t2 = TabId::from_raw(2);
        let t5 = TabId::from_raw(5);
        assert_eq!(inactive_loaded_tabs(t2, &[t5, t2, t1]), vec![t1, t5]);
        assert!(inactive_loaded_tabs(t2, &[t2]).is_empty());
    }
}
