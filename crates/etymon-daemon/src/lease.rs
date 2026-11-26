//! Exclusive holds on names.
//!
//! A lease is a promise, not a lock: it says who may advance a ref for a while.
//! It expires on its own, so a client that dies cannot wedge the repository.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use etymon_core::id::Id128;

use crate::protocol::Holder;

/// The longest lease the daemon will grant. A client can ask for more, but a
/// promise that outlives the process that made it is not useful, and an
/// unbounded `Duration` would panic the daemon instead of refusing.
const MAX_TTL: u64 = 24 * 60 * 60;

#[derive(Clone, Debug)]
struct Lease {
    holder: String,
    token: String,
    expires: Instant,
}

/// The leases currently held.
#[derive(Debug, Default)]
pub struct Leases {
    held: BTreeMap<String, Lease>,
}

impl Leases {
    /// Takes or extends a lease. `None` means someone else holds it.
    pub fn acquire(&mut self, name: &str, holder: &str, ttl: u64) -> Option<(String, u64)> {
        self.prune();
        let ttl = ttl.clamp(1, MAX_TTL);

        match self.held.get_mut(name) {
            Some(lease) if lease.holder == holder => {
                lease.expires = Instant::now() + Duration::from_secs(ttl);
                Some((lease.token.clone(), ttl))
            }
            Some(_) => None,
            None => {
                let token = Id128::now().to_hex();
                self.held.insert(
                    name.to_string(),
                    Lease {
                        holder: holder.to_string(),
                        token: token.clone(),
                        expires: Instant::now() + Duration::from_secs(ttl),
                    },
                );
                Some((token, ttl))
            }
        }
    }

    /// Extends a lease, if the token is live.
    pub fn renew(&mut self, token: &str, ttl: u64) -> Option<u64> {
        self.prune();
        let ttl = ttl.clamp(1, MAX_TTL);
        let lease = self.held.values_mut().find(|lease| lease.token == token)?;
        lease.expires = Instant::now() + Duration::from_secs(ttl);
        Some(ttl)
    }

    /// Gives a lease back.
    pub fn release(&mut self, token: &str) -> bool {
        let before = self.held.len();
        self.held.retain(|_, lease| lease.token != token);
        self.held.len() != before
    }

    /// Returns the token of whoever holds `name`, if anyone does.
    pub fn token_of(&mut self, name: &str) -> Option<String> {
        self.prune();
        self.held.get(name).map(|lease| lease.token.clone())
    }

    /// Lists live leases.
    pub fn holders(&mut self) -> Vec<Holder> {
        self.prune();
        let now = Instant::now();
        self.held
            .iter()
            .map(|(name, lease)| Holder {
                name: name.clone(),
                holder: lease.holder.clone(),
                remaining: lease.expires.saturating_duration_since(now).as_secs(),
            })
            .collect()
    }

    fn prune(&mut self) {
        let now = Instant::now();
        self.held.retain(|_, lease| lease.expires > now);
    }
}

#[cfg(test)]
mod tests {
    use super::{Leases, MAX_TTL};

    #[test]
    fn a_huge_ttl_is_capped_instead_of_panicking() {
        let mut leases = Leases::default();
        let (token, ttl) = leases
            .acquire("refs/heads/main", "alice", u64::MAX)
            .expect("granted");
        assert_eq!(ttl, MAX_TTL);
        assert_eq!(leases.renew(&token, u64::MAX), Some(MAX_TTL));
        assert_eq!(leases.holders().len(), 1);
    }
}
