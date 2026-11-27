//! Fenced leases and advisory path claims.
//!
//! Leases are promises, not locks: they expire on their own, so an agent that
//! dies cannot wedge the repository. Every mutation carries the leader epoch; a
//! new leader advances the epoch and every token from the previous term stops
//! being accepted, even if its wall-clock TTL has not elapsed.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use etymon_core::id::Id128;

/// The longest lease or claim this crate will grant.
pub const MAX_TTL: u64 = 24 * 60 * 60;

/// Why a lease or claim operation was refused.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The caller still belongs to a previous leader term.
    #[error("stale leader epoch {given}; current is {current}")]
    StaleEpoch {
        /// Epoch presented by the caller.
        given: u64,
        /// Epoch the leader is currently in.
        current: u64,
    },
    /// Another holder already has the name.
    #[error("{name} is already leased")]
    Held {
        /// Name already held by someone else.
        name: String,
    },
    /// A claim overlaps a live claim held by someone else.
    #[error("prefix {prefix:?} overlaps a live claim")]
    Claimed {
        /// Prefix that overlaps the requested one.
        prefix: String,
    },
    /// The token is unknown, expired or from an older term.
    #[error("unknown or expired lease")]
    UnknownLease,
    /// A path prefix is absolute, empty or contains a `..` component.
    #[error("invalid path prefix {0:?}")]
    InvalidPrefix(String),
}

/// A successful lease grant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Grant {
    /// Opaque token the holder presents to renew or release.
    pub token: String,
    /// TTL actually granted, after clamping.
    pub ttl: u64,
}

/// One live lease, as reported to clients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeaseView {
    /// Leased name, usually a ref.
    pub name: String,
    /// Principal holding it.
    pub holder: String,
    /// Whole seconds left before it expires.
    pub remaining: u64,
}

#[derive(Clone, Debug)]
struct Lease {
    holder: String,
    token: String,
    expires: Instant,
}

/// The leases currently held in one leader term.
#[derive(Debug)]
pub struct Leases {
    epoch: u64,
    held: BTreeMap<String, Lease>,
}

impl Default for Leases {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Leases {
    /// Creates an empty table for a leader term.
    #[must_use]
    pub fn new(epoch: u64) -> Self {
        Self {
            epoch,
            held: BTreeMap::new(),
        }
    }

    /// The term these leases belong to.
    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Moves to a newer term and drops every lease from the old one.
    ///
    /// An epoch that does not move forward is refused: accepting it would let a
    /// deposed leader resurrect tokens the new leader has already invalidated.
    pub fn advance(&mut self, epoch: u64) -> Result<(), Error> {
        if epoch <= self.epoch {
            return Err(Error::StaleEpoch {
                given: epoch,
                current: self.epoch,
            });
        }
        self.epoch = epoch;
        self.held.clear();
        Ok(())
    }

    /// Takes or extends a lease. `Held` means someone else holds it.
    pub fn acquire(
        &mut self,
        epoch: u64,
        name: &str,
        holder: &str,
        ttl: u64,
    ) -> Result<Grant, Error> {
        self.acquire_at(epoch, name, holder, ttl, Instant::now())
    }

    /// Takes or extends a lease at an explicit instant.
    ///
    /// Tests use this to evaluate the TTL boundary without sleeping.
    pub fn acquire_at(
        &mut self,
        epoch: u64,
        name: &str,
        holder: &str,
        ttl: u64,
        now: Instant,
    ) -> Result<Grant, Error> {
        self.check_epoch(epoch)?;
        self.prune_at(now);
        let ttl = ttl.clamp(1, MAX_TTL);

        match self.held.get_mut(name) {
            Some(lease) if lease.holder == holder => {
                lease.expires = now + Duration::from_secs(ttl);
                Ok(Grant {
                    token: lease.token.clone(),
                    ttl,
                })
            }
            Some(_) => Err(Error::Held {
                name: name.to_string(),
            }),
            None => {
                let token = Id128::now().to_hex();
                self.held.insert(
                    name.to_string(),
                    Lease {
                        holder: holder.to_string(),
                        token: token.clone(),
                        expires: now + Duration::from_secs(ttl),
                    },
                );
                Ok(Grant { token, ttl })
            }
        }
    }

    /// Extends a lease, if the token is live and belongs to this term.
    pub fn renew(&mut self, epoch: u64, token: &str, ttl: u64) -> Result<u64, Error> {
        self.renew_at(epoch, token, ttl, Instant::now())
    }

    /// Extends a lease at an explicit instant.
    pub fn renew_at(
        &mut self,
        epoch: u64,
        token: &str,
        ttl: u64,
        now: Instant,
    ) -> Result<u64, Error> {
        self.check_epoch(epoch)?;
        self.prune_at(now);
        let ttl = ttl.clamp(1, MAX_TTL);
        let lease = self
            .held
            .values_mut()
            .find(|lease| lease.token == token)
            .ok_or(Error::UnknownLease)?;
        lease.expires = now + Duration::from_secs(ttl);
        Ok(ttl)
    }

    /// Gives a lease back.
    pub fn release(&mut self, epoch: u64, token: &str) -> Result<bool, Error> {
        self.check_epoch(epoch)?;
        let before = self.held.len();
        self.held.retain(|_, lease| lease.token != token);
        Ok(self.held.len() != before)
    }

    /// Returns the token of whoever holds `name`, if anyone does.
    pub fn token_of(&mut self, name: &str) -> Option<String> {
        self.prune();
        self.held.get(name).map(|lease| lease.token.clone())
    }

    /// Lists live leases.
    pub fn holders(&mut self) -> Vec<LeaseView> {
        self.prune();
        let now = Instant::now();
        self.held
            .iter()
            .map(|(name, lease)| LeaseView {
                name: name.clone(),
                holder: lease.holder.clone(),
                remaining: lease.expires.saturating_duration_since(now).as_secs(),
            })
            .collect()
    }

    /// Drops everything that has expired.
    pub fn prune_at(&mut self, now: Instant) {
        self.held.retain(|_, lease| lease.expires > now);
    }

    fn prune(&mut self) {
        self.prune_at(Instant::now());
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), Error> {
        if epoch == self.epoch {
            Ok(())
        } else {
            Err(Error::StaleEpoch {
                given: epoch,
                current: self.epoch,
            })
        }
    }
}

/// A successful advisory claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimGrant {
    /// Opaque token the holder presents to release the claim.
    pub token: String,
    /// TTL actually granted, after clamping.
    pub ttl: u64,
}

/// The claim that blocks a requested prefix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimConflict {
    /// Prefix already held.
    pub prefix: String,
    /// Holder of that prefix.
    pub holder: String,
    /// Prefix the caller asked for.
    pub requested: String,
}

/// One live advisory claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClaimView {
    /// Normalised path prefix.
    pub prefix: String,
    /// Principal holding it.
    pub holder: String,
    /// Whole seconds left before it expires.
    pub remaining: u64,
}

#[derive(Clone, Debug)]
struct Claim {
    prefix: String,
    holder: String,
    token: String,
    expires: Instant,
}

/// Advisory path-prefix claims, fenced by the same leader epoch as leases.
///
/// A claim never blocks a write. It is checked when a change is integrated, so
/// overlap detection must be exact and cheap; prefixes are compared at path
/// component boundaries, never as raw string prefixes.
#[derive(Debug)]
pub struct Claims {
    epoch: u64,
    held: BTreeMap<String, Claim>,
}

impl Default for Claims {
    fn default() -> Self {
        Self::new(0)
    }
}

impl Claims {
    /// Creates an empty claim table for a leader term.
    #[must_use]
    pub fn new(epoch: u64) -> Self {
        Self {
            epoch,
            held: BTreeMap::new(),
        }
    }

    /// The term these claims belong to.
    #[must_use]
    pub const fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Moves to a newer term and drops every claim from the old one.
    pub fn advance(&mut self, epoch: u64) -> Result<(), Error> {
        if epoch <= self.epoch {
            return Err(Error::StaleEpoch {
                given: epoch,
                current: self.epoch,
            });
        }
        self.epoch = epoch;
        self.held.clear();
        Ok(())
    }

    /// Claims a path prefix for a holder.
    ///
    /// The same holder renewing an overlapping prefix gets its original token
    /// back. A different holder gets `Claimed`, with the prefix that overlaps.
    pub fn claim(
        &mut self,
        epoch: u64,
        prefix: &str,
        holder: &str,
        ttl: u64,
    ) -> Result<ClaimGrant, Error> {
        self.claim_at(epoch, prefix, holder, ttl, Instant::now())
    }

    /// Claims a prefix at an explicit instant.
    pub fn claim_at(
        &mut self,
        epoch: u64,
        prefix: &str,
        holder: &str,
        ttl: u64,
        now: Instant,
    ) -> Result<ClaimGrant, Error> {
        self.check_epoch(epoch)?;
        self.prune_at(now);
        let prefix = normalize_prefix(prefix)?;
        let ttl = ttl.clamp(1, MAX_TTL);

        let existing = self
            .held
            .values()
            .find(|claim| overlaps(&claim.prefix, &prefix))
            .map(|claim| {
                (
                    claim.prefix.clone(),
                    claim.holder.clone(),
                    claim.token.clone(),
                )
            });
        if let Some((existing_prefix, existing_holder, token)) = existing {
            if existing_holder != holder {
                return Err(Error::Claimed {
                    prefix: existing_prefix,
                });
            }
            if let Some(claim) = self.held.get_mut(&existing_prefix) {
                claim.expires = now + Duration::from_secs(ttl);
            }
            return Ok(ClaimGrant { token, ttl });
        }

        let token = Id128::now().to_hex();
        self.held.insert(
            prefix.clone(),
            Claim {
                prefix,
                holder: holder.to_string(),
                token: token.clone(),
                expires: now + Duration::from_secs(ttl),
            },
        );
        Ok(ClaimGrant { token, ttl })
    }

    /// Gives a claim back.
    pub fn release(&mut self, epoch: u64, token: &str) -> Result<bool, Error> {
        self.check_epoch(epoch)?;
        let before = self.held.len();
        self.held.retain(|_, claim| claim.token != token);
        Ok(self.held.len() != before)
    }

    /// Returns the deterministic conflict object for a requested prefix, if any.
    pub fn conflict(&mut self, prefix: &str, holder: &str) -> Result<Option<ClaimConflict>, Error> {
        self.prune();
        let prefix = normalize_prefix(prefix)?;
        Ok(self
            .held
            .values()
            .find(|claim| claim.holder != holder && overlaps(&claim.prefix, &prefix))
            .map(|claim| ClaimConflict {
                prefix: claim.prefix.clone(),
                holder: claim.holder.clone(),
                requested: prefix.clone(),
            }))
    }

    /// Lists the live claims that overlap `prefix`.
    pub fn overlapping(&mut self, prefix: &str) -> Result<Vec<ClaimView>, Error> {
        self.prune();
        let prefix = normalize_prefix(prefix)?;
        let now = Instant::now();
        Ok(self
            .held
            .values()
            .filter(|claim| overlaps(&claim.prefix, &prefix))
            .map(|claim| ClaimView {
                prefix: claim.prefix.clone(),
                holder: claim.holder.clone(),
                remaining: claim.expires.saturating_duration_since(now).as_secs(),
            })
            .collect())
    }

    /// Lists every live claim.
    pub fn claims(&mut self) -> Vec<ClaimView> {
        self.prune();
        let now = Instant::now();
        self.held
            .values()
            .map(|claim| ClaimView {
                prefix: claim.prefix.clone(),
                holder: claim.holder.clone(),
                remaining: claim.expires.saturating_duration_since(now).as_secs(),
            })
            .collect()
    }

    /// Drops everything that has expired.
    pub fn prune_at(&mut self, now: Instant) {
        self.held.retain(|_, claim| claim.expires > now);
    }

    fn prune(&mut self) {
        self.prune_at(Instant::now());
    }

    fn check_epoch(&self, epoch: u64) -> Result<(), Error> {
        if epoch == self.epoch {
            Ok(())
        } else {
            Err(Error::StaleEpoch {
                given: epoch,
                current: self.epoch,
            })
        }
    }
}

/// Whether two normalised path prefixes share a path component boundary.
#[must_use]
pub fn overlaps(left: &str, right: &str) -> bool {
    left == right
        || left
            .strip_prefix(right)
            .is_some_and(|rest| rest.starts_with('/'))
        || right
            .strip_prefix(left)
            .is_some_and(|rest| rest.starts_with('/'))
}

fn normalize_prefix(prefix: &str) -> Result<String, Error> {
    let trimmed = prefix.trim_end_matches('/');
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.contains('\0')
        || trimmed
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(Error::InvalidPrefix(prefix.to_string()));
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::{Claims, Error, Leases, MAX_TTL, overlaps};

    #[test]
    fn a_huge_ttl_is_capped_instead_of_panicking() {
        let mut leases = Leases::new(1);
        let grant = leases
            .acquire(1, "refs/heads/main", "alice", u64::MAX)
            .expect("granted");
        assert_eq!(grant.ttl, MAX_TTL);
        assert_eq!(leases.renew(1, &grant.token, u64::MAX), Ok(MAX_TTL));
        assert_eq!(leases.holders().len(), 1);
    }

    #[test]
    fn another_holder_cannot_take_a_live_lease() {
        let mut leases = Leases::new(1);
        leases
            .acquire(1, "refs/heads/main", "alice", 30)
            .expect("granted");
        assert_eq!(
            leases.acquire(1, "refs/heads/main", "bob", 30),
            Err(Error::Held {
                name: "refs/heads/main".to_string()
            })
        );
    }

    #[test]
    fn an_old_epoch_is_refused_and_a_new_one_drops_tokens() {
        let mut leases = Leases::new(1);
        let grant = leases
            .acquire(1, "refs/heads/main", "alice", 30)
            .expect("granted");
        assert!(matches!(
            leases.acquire(2, "refs/heads/topic", "alice", 30),
            Err(Error::StaleEpoch { .. })
        ));

        leases.advance(2).expect("new term");
        assert_eq!(leases.renew(2, &grant.token, 30), Err(Error::UnknownLease));
        assert!(leases.holders().is_empty());
    }

    #[test]
    fn expiry_is_measured_from_the_injected_clock() {
        let mut leases = Leases::new(1);
        let grant = leases
            .acquire(1, "refs/heads/main", "alice", 1)
            .expect("granted");
        leases.prune_at(Instant::now() + Duration::from_secs(2));
        assert_eq!(leases.renew(1, &grant.token, 30), Err(Error::UnknownLease));
    }

    #[test]
    fn prefixes_overlap_only_at_component_boundaries() {
        assert!(overlaps("src", "src/main.rs"));
        assert!(overlaps("src/main.rs", "src"));
        assert!(overlaps("src", "src"));
        assert!(!overlaps("src", "src2/main.rs"));
        assert!(!overlaps("src/main", "src/main.rs"));
    }

    #[test]
    fn a_claim_blocks_a_different_holder_but_not_the_same_one() {
        let mut claims = Claims::new(1);
        let first = claims.claim(1, "src/", "alice", 30).expect("claimed");
        assert_eq!(
            claims.claim(1, "src", "alice", 30).expect("renew").token,
            first.token
        );
        assert!(matches!(
            claims.claim(1, "src/main.rs", "bob", 30),
            Err(Error::Claimed { .. })
        ));
        assert_eq!(claims.overlapping("src/lib.rs").expect("list").len(), 1);
    }

    #[test]
    fn a_lease_expires_exactly_at_its_ttl_boundary() {
        let now = Instant::now();
        let mut leases = Leases::new(1);
        let grant = leases
            .acquire_at(1, "refs/heads/main", "alice", 2, now)
            .expect("granted");
        leases.prune_at(now + Duration::from_secs(1));
        assert_eq!(
            leases.renew_at(1, &grant.token, 2, now + Duration::from_secs(1)),
            Ok(2)
        );
        leases.prune_at(now + Duration::from_secs(3));
        assert_eq!(
            leases.renew_at(1, &grant.token, 2, now + Duration::from_secs(3)),
            Err(Error::UnknownLease)
        );
    }

    #[test]
    fn renewal_extends_from_the_injected_instant() {
        let now = Instant::now();
        let mut leases = Leases::new(1);
        let grant = leases
            .acquire_at(1, "refs/heads/main", "alice", 1, now)
            .expect("granted");
        assert_eq!(
            leases.renew_at(1, &grant.token, 5, now + Duration::from_millis(500)),
            Ok(5)
        );
        leases.prune_at(now + Duration::from_secs(5));
        assert_eq!(
            leases.renew_at(1, &grant.token, 5, now + Duration::from_secs(5)),
            Ok(5)
        );
        leases.prune_at(now + Duration::from_secs(11));
        assert_eq!(
            leases.renew_at(1, &grant.token, 5, now + Duration::from_secs(11)),
            Err(Error::UnknownLease)
        );
    }

    #[test]
    fn a_leader_change_drops_claims_and_keeps_a_deterministic_conflict() {
        let mut claims = Claims::new(1);
        let grant = claims.claim(1, "src", "alice", 30).expect("claimed");
        let conflict = claims
            .conflict("src/main.rs", "bob")
            .expect("conflict")
            .expect("overlap");
        assert_eq!(conflict.prefix, "src");
        assert_eq!(conflict.holder, "alice");
        assert_eq!(conflict.requested, "src/main.rs");
        assert_eq!(
            claims.conflict("src/main.rs", "bob").expect("conflict"),
            Some(conflict)
        );
        assert_eq!(claims.conflict("src/main.rs", "alice").expect("own"), None);

        claims.advance(2).expect("new term");
        assert!(!claims.release(2, &grant.token).expect("release"));
        assert_eq!(
            claims.conflict("src/main.rs", "bob").expect("conflict"),
            None
        );
        assert!(claims.claim(2, "src", "bob", 30).is_ok());
    }

    #[test]
    fn an_absolute_or_parent_prefix_is_rejected() {
        let mut claims = Claims::new(1);
        assert!(matches!(
            claims.claim(1, "/src", "alice", 30),
            Err(Error::InvalidPrefix(_))
        ));
        assert!(matches!(
            claims.claim(1, "src/../etc", "alice", 30),
            Err(Error::InvalidPrefix(_))
        ));
    }
}
