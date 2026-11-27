//! In-process sliding-window counters for untrusted inbound traffic.
//!
//! Deduplication stays durable in `TypedStateRepository`; these counters only
//! stop a single burst from reaching the reasoner. A multi-instance deployment
//! must front the service with a shared limiter.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;

use wa_domain::model::Timestamp;

const WINDOW_SECS: i64 = 60;
/// Hard cap on tracked `chat:sender` keys. Untrusted senders can invent keys,
/// so an unbounded map would be a memory exhaustion vector.
const MAX_KEYS: usize = 4096;

#[derive(Debug, Default)]
pub struct RateLimitTable {
    hits: Mutex<HashMap<String, VecDeque<i64>>>,
}

impl RateLimitTable {
    /// Returns false without recording a hit when the limit is exhausted.
    pub fn allow(&self, key: &str, now: Timestamp, max_per_minute: u32) -> bool {
        if max_per_minute == 0 {
            return false;
        }
        let max = usize::try_from(max_per_minute).unwrap_or(usize::MAX);
        let now = now.as_secs();
        let mut hits = self.hits.lock().expect("rate limit mutex");
        if !hits.contains_key(key) && hits.len() >= MAX_KEYS {
            // Drop only windows that have fully expired. If the table is still
            // full, deny the new key rather than growing without bound.
            let cutoff = now.saturating_sub(WINDOW_SECS);
            hits.retain(|_, queue| queue.back().is_some_and(|at| *at > cutoff));
            if hits.len() >= MAX_KEYS {
                return false;
            }
        }
        let entry = hits.entry(key.to_owned()).or_default();
        // A backwards clock must not open a fresh window; fail closed instead.
        if entry.iter().any(|at| *at > now) {
            return false;
        }
        let cutoff = now.saturating_sub(WINDOW_SECS);
        while entry.front().is_some_and(|at| *at <= cutoff) {
            entry.pop_front();
        }
        if entry.len() >= max {
            return false;
        }
        entry.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bursts_are_bounded_per_key() {
        let table = RateLimitTable::default();
        let now = Timestamp::from_secs(1_700_000_000);
        assert!(table.allow("chat:sender", now, 2));
        assert!(table.allow("chat:sender", now, 2));
        assert!(!table.allow("chat:sender", now, 2));
        assert!(table.allow("other:sender", now, 2));
    }

    #[test]
    fn old_hits_leave_the_window() {
        let table = RateLimitTable::default();
        assert!(table.allow("key", Timestamp::from_secs(100), 1));
        assert!(!table.allow("key", Timestamp::from_secs(120), 1));
        assert!(table.allow("key", Timestamp::from_secs(161), 1));
    }

    #[test]
    fn zero_limit_denies_everything() {
        assert!(!RateLimitTable::default().allow("key", Timestamp::from_secs(1), 0));
    }

    #[test]
    fn key_cardinality_is_bounded_and_expired_keys_are_reclaimed() {
        let table = RateLimitTable::default();
        let now = Timestamp::from_secs(1_000);
        for index in 0..MAX_KEYS {
            assert!(table.allow(&format!("sender-{index}"), now, 1));
        }
        // Known keys keep working, but a new one fails closed while full.
        assert!(table.allow("sender-0", now, 2));
        assert!(!table.allow("new-sender", now, 2));

        // Once the old windows expire, their keys are reclaimed.
        let later = Timestamp::from_secs(1_000 + WINDOW_SECS + 1);
        assert!(table.allow("new-sender", later, 1));
        let seen = table.hits.lock().expect("mutex").len();
        assert!(seen < MAX_KEYS, "expected reclaimed keys, got {seen}");
    }

    #[test]
    fn backwards_clock_cannot_extend_the_window() {
        let table = RateLimitTable::default();
        assert!(table.allow("key", Timestamp::from_secs(500), 1));
        assert!(!table.allow("key", Timestamp::from_secs(499), 1));
    }
}
