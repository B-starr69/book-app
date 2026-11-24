//! Per-source request pacing. A source declares how many requests it can
//! take (`rate_limit` in its config); every request to it, from any thread,
//! takes the next free slot, so parallel work can't burst past the limit.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::models::RateLimit;

/// When each source's next request may start.
fn next_slots() -> &'static Mutex<HashMap<String, Instant>> {
    static SLOTS: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    SLOTS.get_or_init(Default::default)
}

/// Reserves the next request slot for `source_id` and returns how long the
/// caller must wait before sending. Zero without a limit.
pub fn reserve(source_id: &str, limit: Option<&RateLimit>) -> Duration {
    let Some(interval) = limit.and_then(RateLimit::interval) else {
        return Duration::ZERO;
    };
    let now = Instant::now();
    let mut slots = next_slots().lock().unwrap_or_else(|e| e.into_inner());
    let slot = slots.get(source_id).copied().filter(|s| *s > now).unwrap_or(now);
    slots.insert(source_id.to_string(), slot + interval);
    slot - now
}

/// Pushes every later request back after the source said "slow down" (429).
pub fn back_off(source_id: &str, delay: Duration) {
    let until = Instant::now() + delay;
    let mut slots = next_slots().lock().unwrap_or_else(|e| e.into_inner());
    let slot = slots.entry(source_id.to_string()).or_insert(until);
    *slot = (*slot).max(until);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_requests_by_the_declared_rate() {
        let limit = RateLimit {
            requests: 4,
            per_seconds: 1.0,
        };
        let waits: Vec<_> = (0..4).map(|_| reserve("pace-test", Some(&limit))).collect();
        assert_eq!(waits[0], Duration::ZERO);
        // Each later request waits one more 250ms slot (allowing for elapsed time).
        for (i, wait) in waits.iter().enumerate().skip(1) {
            let expected = Duration::from_millis(250 * i as u64);
            assert!(*wait <= expected && *wait > expected - Duration::from_millis(50), "{waits:?}");
        }
        assert_eq!(reserve("unlimited", None), Duration::ZERO);
    }

    #[test]
    fn back_off_delays_the_next_slot() {
        let limit = RateLimit {
            requests: 100,
            per_seconds: 1.0,
        };
        back_off("backoff-test", Duration::from_secs(3));
        let wait = reserve("backoff-test", Some(&limit));
        assert!(wait > Duration::from_millis(2900), "{wait:?}");
    }
}
