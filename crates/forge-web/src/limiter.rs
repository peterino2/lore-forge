//! Sign-in rate limiting: after too many failed passwords for one username, further attempts
//! are refused for a while, whatever the password. Kept in memory; a restart clears it.

use std::collections::HashMap;
use std::sync::Mutex;

const WINDOW_SECS: i64 = 15 * 60;
const MAX_FAILURES: usize = 10;

#[derive(Default)]
pub struct Limiter {
    failures: Mutex<HashMap<String, Vec<i64>>>,
}

impl Limiter {
    fn key(username: &str) -> String {
        username.trim().to_ascii_lowercase()
    }

    /// Seconds until `username` may try again, or `None` when it may now.
    pub fn blocked(&self, username: &str) -> Option<i64> {
        let now = forge_store::now();
        let mut failures = self.failures.lock().expect("limiter lock");
        let times = failures.get_mut(&Self::key(username))?;
        times.retain(|at| now - at < WINDOW_SECS);
        (times.len() >= MAX_FAILURES).then(|| WINDOW_SECS - (now - times[0]))
    }

    pub fn failed(&self, username: &str) {
        let now = forge_store::now();
        let mut failures = self.failures.lock().expect("limiter lock");
        // Forget usernames whose failures have all aged out, so the map cannot grow forever.
        if failures.len() > 10_000 {
            failures.retain(|_, times| times.iter().any(|at| now - at < WINDOW_SECS));
        }
        let times = failures.entry(Self::key(username)).or_default();
        times.push(now);
        if times.len() > MAX_FAILURES {
            times.remove(0);
        }
    }

    pub fn succeeded(&self, username: &str) {
        self.failures.lock().expect("limiter lock").remove(&Self::key(username));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn blocks_after_repeated_failures() {
        let limiter = super::Limiter::default();
        for _ in 0..super::MAX_FAILURES {
            assert!(limiter.blocked("Alice").is_none());
            limiter.failed("alice");
        }
        assert!(limiter.blocked("ALICE").is_some());
        assert!(limiter.blocked("bob").is_none());
        limiter.succeeded("alice");
        assert!(limiter.blocked("alice").is_none());
    }
}
