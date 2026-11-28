//! Per-principal request limits.
//!
//! The limit is a fixed one-second window, deliberately simple: it stops one
//! agent from starving the others, and it is not a billing meter. Zero, the
//! default, disables it.

use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Environment variable naming the maximum requests per second per principal.
pub const RATE_LIMIT_ENV: &str = "ETYMON_RATE_LIMIT";

struct Bucket {
    started: Instant,
    count: u32,
}

/// Counts requests per principal in one-second windows.
pub(crate) struct RateLimiter {
    per_second: u32,
    buckets: HashMap<String, Bucket>,
}

impl RateLimiter {
    /// Reads `ETYMON_RATE_LIMIT`; zero or absent means unlimited.
    pub(crate) fn from_env() -> Result<Self, crate::Error> {
        let per_second = match std::env::var(RATE_LIMIT_ENV) {
            Ok(value) => value.parse().map_err(|_| crate::Error::RateLimit(value))?,
            Err(std::env::VarError::NotPresent) => 0,
            Err(std::env::VarError::NotUnicode(value)) => {
                return Err(crate::Error::RateLimit(
                    value.to_string_lossy().into_owned(),
                ));
            }
        };
        Ok(Self::new(per_second))
    }

    pub(crate) fn new(per_second: u32) -> Self {
        Self {
            per_second,
            buckets: HashMap::new(),
        }
    }

    /// Returns whether `principal` may make one more request at `now`.
    pub(crate) fn allow(&mut self, principal: &str, now: Instant) -> bool {
        if self.per_second == 0 {
            return true;
        }
        let window = Duration::from_secs(1);
        let bucket = self.buckets.entry(principal.to_string()).or_insert(Bucket {
            started: now,
            count: 0,
        });
        if now.duration_since(bucket.started) >= window {
            bucket.started = now;
            bucket.count = 0;
        }
        if bucket.count >= self.per_second {
            return false;
        }
        bucket.count += 1;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bucket_allows_its_limit_then_refills() {
        let mut limiter = RateLimiter::new(2);
        let start = Instant::now();
        assert!(limiter.allow("agent", start));
        assert!(limiter.allow("agent", start));
        assert!(!limiter.allow("agent", start));
        assert!(limiter.allow("other", start));
        assert!(limiter.allow("agent", start + Duration::from_secs(1)));
    }
}
