//! A short-lived in-memory cache of pages that source scripts fetched.
//!
//! Scripts often fetch the same page several times in quick succession: a book's
//! details and its chapter list from one page, every chapter of a volume from
//! that volume's page, every search or browse page from one catalogue page.
//! Keeping each successful response for a few minutes saves those repeat
//! downloads without serving content that is noticeably out of date.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long a fetched page is reused.
const TTL: Duration = Duration::from_secs(5 * 60);
/// Most bytes kept in all; the oldest pages go first once this is passed.
const MAX_BYTES: usize = 64 * 1024 * 1024;

struct Entry {
    fetched: Instant,
    body: String,
}

#[derive(Default)]
struct Cache {
    pages: HashMap<String, Entry>,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, url: &str, now: Instant) -> Option<String> {
        let fresh = self
            .pages
            .get(url)
            .is_some_and(|entry| now.duration_since(entry.fetched) < TTL);
        if fresh {
            return self.pages.get(url).map(|entry| entry.body.clone());
        }
        self.remove(url);
        None
    }

    fn put(&mut self, url: &str, body: &str, now: Instant) {
        if body.len() > MAX_BYTES {
            return;
        }
        self.remove(url);
        self.pages
            .retain(|_, entry| now.duration_since(entry.fetched) < TTL);
        self.bytes = self.pages.values().map(|entry| entry.body.len()).sum();
        while self.bytes + body.len() > MAX_BYTES {
            let Some(oldest) = self
                .pages
                .iter()
                .min_by_key(|(_, entry)| entry.fetched)
                .map(|(url, _)| url.clone())
            else {
                break;
            };
            self.remove(&oldest);
        }
        self.bytes += body.len();
        self.pages.insert(
            url.to_string(),
            Entry {
                fetched: now,
                body: body.to_string(),
            },
        );
    }

    fn remove(&mut self, url: &str) {
        if let Some(entry) = self.pages.remove(url) {
            self.bytes -= entry.body.len();
        }
    }
}

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// The page fetched from `url` in the last few minutes, if any.
pub fn get(url: &str) -> Option<String> {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.get(url, Instant::now())
}

/// Forgets every cached page, e.g. after the user cleared a source's cache.
pub fn clear() {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    *cache = Cache::default();
}

/// Remembers a successful response from `url`.
pub fn put(url: &str, body: &str) {
    let mut cache = cache().lock().unwrap_or_else(|e| e.into_inner());
    cache.put(url, body, Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_are_reused_until_they_expire() {
        let mut cache = Cache::default();
        let start = Instant::now();
        cache.put("https://a", "page", start);
        assert_eq!(
            cache.get("https://a", start + TTL / 2).as_deref(),
            Some("page")
        );
        assert_eq!(cache.get("https://a", start + TTL), None);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn oldest_pages_make_room_for_new_ones() {
        let mut cache = Cache::default();
        let start = Instant::now();
        let big = "x".repeat(MAX_BYTES / 2);
        cache.put("https://old", &big, start);
        cache.put("https://mid", &big, start + Duration::from_secs(1));
        cache.put("https://new", &big, start + Duration::from_secs(2));
        let now = start + Duration::from_secs(3);
        assert!(cache.get("https://old", now).is_none());
        assert!(cache.get("https://mid", now).is_some());
        assert!(cache.get("https://new", now).is_some());
        assert!(cache.bytes <= MAX_BYTES);
    }

    #[test]
    fn refetching_a_page_replaces_it() {
        let mut cache = Cache::default();
        let start = Instant::now();
        cache.put("https://a", "old", start);
        cache.put("https://a", "newer", start);
        assert_eq!(cache.get("https://a", start).as_deref(), Some("newer"));
        assert_eq!(cache.bytes, "newer".len());
    }
}
