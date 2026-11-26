//! Principals, scopes and the token format shared by the daemon and the object
//! plane.
//!
//! A local process is authenticated by the kernel: its Unix peer credentials
//! name the uid, and the daemon accepts the uid it runs under. A remote client
//! presents a short-lived bearer token instead. The token is an authenticated
//! header block, signed with a key that never leaves the daemon's trust domain.

use std::collections::BTreeSet;
use std::fmt;

use etymon_core::header::HeaderBlock;

/// What a principal may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Read the log, watches and epoch.
    Read,
    /// Append log entries, mutate leases and claims, and publish objects.
    Append,
    /// Advance the leader epoch, write the index and stop the daemon.
    Admin,
}

impl Scope {
    /// The wire name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Append => "append",
            Self::Admin => "admin",
        }
    }

    /// Parses a wire name.
    pub fn parse(value: &str) -> Result<Self, Error> {
        match value {
            "read" => Ok(Self::Read),
            "append" => Ok(Self::Append),
            "admin" => Ok(Self::Admin),
            _ => Err(Error::UnknownScope(value.to_string())),
        }
    }
}

impl fmt::Display for Scope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An authenticated caller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    id: String,
    uid: Option<u32>,
    scopes: BTreeSet<Scope>,
}

impl Principal {
    /// A local process running as `uid`, with every scope.
    #[must_use]
    pub fn local(uid: u32) -> Self {
        Self {
            id: format!("uid:{uid}"),
            uid: Some(uid),
            scopes: [Scope::Read, Scope::Append, Scope::Admin].into(),
        }
    }

    /// A named principal with an explicit scope set.
    #[must_use]
    pub fn new(id: impl Into<String>, scopes: impl IntoIterator<Item = Scope>) -> Self {
        Self {
            id: id.into(),
            uid: None,
            scopes: scopes.into_iter().collect(),
        }
    }

    /// A principal bound to a uid, used by a token presented over the local socket.
    #[must_use]
    pub fn with_uid(uid: u32, scopes: impl IntoIterator<Item = Scope>) -> Self {
        Self {
            id: format!("uid:{uid}"),
            uid: Some(uid),
            scopes: scopes.into_iter().collect(),
        }
    }

    /// Stable principal id, recorded as the log entry actor.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The uid this principal is bound to, when there is one.
    #[must_use]
    pub fn uid(&self) -> Option<u32> {
        self.uid
    }

    /// The scopes this principal holds.
    #[must_use]
    pub fn scopes(&self) -> &BTreeSet<Scope> {
        &self.scopes
    }

    /// Whether this principal holds `scope`.
    #[must_use]
    pub fn has(&self, scope: Scope) -> bool {
        self.scopes.contains(&scope)
    }

    /// Whether this principal may perform administrative operations.
    #[must_use]
    pub fn is_admin(&self) -> bool {
        self.has(Scope::Admin)
    }
}

/// Why authentication or authorization failed.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A token was presented but no signing key is configured.
    #[error("token authentication is not configured")]
    NotConfigured,
    /// The peer uid is not the daemon's uid.
    #[error("peer uid does not match")]
    PeerUidMismatch,
    /// The token belongs to another uid.
    #[error("the token belongs to another principal")]
    PrincipalMismatch,
    /// The token is malformed or uses an unknown field.
    #[error("malformed token")]
    Malformed,
    /// The token has expired.
    #[error("the token has expired")]
    Expired,
    /// The signature does not match.
    #[error("the token was signed by another authority")]
    BadSignature,
    /// An unknown scope name.
    #[error("unknown scope {0}")]
    UnknownScope(String),
    /// The header block could not be encoded or decoded.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
}

/// A signing key for short-lived bearer tokens.
#[derive(Clone)]
pub struct Authority {
    key: [u8; 32],
}

impl fmt::Debug for Authority {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Authority(..)")
    }
}

impl Authority {
    /// Uses a raw 32-byte key.
    #[must_use]
    pub fn new(key: [u8; 32]) -> Self {
        Self { key }
    }

    /// Reads the key from a 64-character hexadecimal string.
    pub fn from_secret_hex(secret: &str) -> Result<Self, Error> {
        let bytes = unhex(secret.trim()).ok_or(Error::Malformed)?;
        let key: [u8; 32] = bytes.try_into().map_err(|_| Error::Malformed)?;
        Ok(Self::new(key))
    }

    /// Reads `ETYMON_AUTH_SECRET` when it is set.
    pub fn from_env() -> Result<Option<Self>, Error> {
        match std::env::var("ETYMON_AUTH_SECRET") {
            Ok(secret) => Ok(Some(Self::from_secret_hex(&secret)?)),
            Err(std::env::VarError::NotPresent) => Ok(None),
            Err(std::env::VarError::NotUnicode(_)) => Err(Error::Malformed),
        }
    }

    /// Issues a token for `principal`, valid for `ttl` seconds from `now`.
    pub fn issue(&self, principal: &Principal, ttl: u64, now: i64) -> Result<String, Error> {
        if principal.id.is_empty() || principal.id.contains(['\n', '\r']) {
            return Err(Error::Malformed);
        }
        let expires = now.saturating_add(i64::try_from(ttl).unwrap_or(i64::MAX));
        let mut block = HeaderBlock::new();
        block.push("auth", "1")?;
        block.push("principal", principal.id.clone())?;
        if let Some(uid) = principal.uid {
            block.push("uid", uid.to_string())?;
        }
        for scope in &principal.scopes {
            block.push("scope", scope.as_str())?;
        }
        block.push("expires", expires.to_string())?;
        let payload = block.encode();
        let mac = blake3::keyed_hash(&self.key, &payload);
        block.push("mac", hex(mac.as_bytes()))?;
        Ok(hex(&block.encode()))
    }

    /// Verifies a token and returns the principal it names.
    pub fn verify(&self, token: &str, now: i64) -> Result<Principal, Error> {
        if token.len() > 8192 {
            return Err(Error::Malformed);
        }
        let bytes = unhex(token).ok_or(Error::Malformed)?;
        let (block, rest) = HeaderBlock::parse(&bytes)?;
        if !rest.is_empty() || block.get("auth") != Some("1") {
            return Err(Error::Malformed);
        }
        let id = block.get("principal").ok_or(Error::Malformed)?.to_string();
        if id.is_empty() || id.contains(['\n', '\r']) {
            return Err(Error::Malformed);
        }
        let uid = block
            .get("uid")
            .map(|raw| raw.parse::<u32>().map_err(|_| Error::Malformed))
            .transpose()?;
        let mut scopes = BTreeSet::new();
        for raw in block.get_all("scope") {
            scopes.insert(Scope::parse(raw)?);
        }
        let expires = block
            .get("expires")
            .and_then(|raw| raw.parse::<i64>().ok())
            .ok_or(Error::Malformed)?;
        let mac = block.get("mac").ok_or(Error::Malformed)?;
        let mut canonical = HeaderBlock::new();
        canonical.push("auth", "1")?;
        canonical.push("principal", id.clone())?;
        if let Some(uid) = uid {
            canonical.push("uid", uid.to_string())?;
        }
        for scope in &scopes {
            canonical.push("scope", scope.as_str())?;
        }
        canonical.push("expires", expires.to_string())?;
        if block.entries().len() != canonical.entries().len() + 1 {
            return Err(Error::Malformed);
        }
        let expected = blake3::keyed_hash(&self.key, &canonical.encode());
        let actual = unhex(mac).ok_or(Error::Malformed)?;
        if !constant_eq(&actual, expected.as_bytes()) {
            return Err(Error::BadSignature);
        }
        if now >= expires {
            return Err(Error::Expired);
        }
        Ok(Principal { id, uid, scopes })
    }
}

/// The daemon's local and token policy.
#[derive(Clone, Debug)]
pub struct Policy {
    local_uid: u32,
    authority: Option<Authority>,
}

impl Policy {
    /// A policy that trusts the local uid and has no token authority.
    #[must_use]
    pub fn new(local_uid: u32) -> Self {
        Self {
            local_uid,
            authority: None,
        }
    }

    /// Adds a token authority.
    #[must_use]
    pub fn with_authority(mut self, authority: Authority) -> Self {
        self.authority = Some(authority);
        self
    }

    /// Reads the local uid and an optional `ETYMON_AUTH_SECRET`.
    pub fn from_env() -> Result<Self, Error> {
        let policy = Self::new(current_uid());
        match Authority::from_env()? {
            Some(authority) => Ok(policy.with_authority(authority)),
            None => Ok(policy),
        }
    }

    /// The uid trusted without a token.
    #[must_use]
    pub fn local_uid(&self) -> u32 {
        self.local_uid
    }

    /// Whether a token authority is configured.
    #[must_use]
    pub fn has_authority(&self) -> bool {
        self.authority.is_some()
    }

    /// Authenticates a remote token that is not bound to a Unix peer.
    pub fn authenticate_remote(&self, token: &str, now: i64) -> Result<Principal, Error> {
        let authority = self.authority.as_ref().ok_or(Error::NotConfigured)?;
        let principal = authority.verify(token, now)?;
        if principal.uid.is_some() {
            return Err(Error::PrincipalMismatch);
        }
        Ok(principal)
    }

    /// Authenticates a peer.
    ///
    /// No token means the local path: only the daemon's own uid is accepted. A
    /// token must be valid and, when it names a uid, must name the peer's uid.
    pub fn authenticate(
        &self,
        peer_uid: u32,
        token: Option<&str>,
        now: i64,
    ) -> Result<Principal, Error> {
        match token {
            None if peer_uid == self.local_uid => Ok(Principal::local(peer_uid)),
            None => Err(Error::PeerUidMismatch),
            Some(token) => {
                let authority = self.authority.as_ref().ok_or(Error::NotConfigured)?;
                let principal = authority.verify(token, now)?;
                if let Some(uid) = principal.uid
                    && uid != peer_uid
                {
                    return Err(Error::PrincipalMismatch);
                }
                Ok(principal)
            }
        }
    }
}

/// The uid of the current process.
///
/// Linux exposes it through `/proc/self`; the daemon is Linux-first and this is
/// the same uid the kernel reports as the Unix peer credential.
#[must_use]
pub fn current_uid() -> u32 {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata("/proc/self")
        .map(|metadata| metadata.uid())
        .unwrap_or(0)
}

fn constant_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0u8, |difference, (a, b)| difference | (a ^ b))
        == 0
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    let mut index = 0;
    while index < bytes.len() {
        let high = (bytes[index] as char).to_digit(16)?;
        let low = (bytes[index + 1] as char).to_digit(16)?;
        out.push(((high << 4) | low) as u8);
        index += 2;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::{Authority, Error, Policy, Principal, Scope};

    fn authority() -> Authority {
        Authority::new([7; 32])
    }

    #[test]
    fn a_token_round_trips_with_its_scopes() {
        let principal = Principal::new("agent-a", [Scope::Read, Scope::Append]);
        let token = authority().issue(&principal, 60, 100).expect("issue");
        let verified = authority().verify(&token, 120).expect("verify");
        assert_eq!(verified, principal);
        assert!(verified.has(Scope::Append));
        assert!(!verified.is_admin());
    }

    #[test]
    fn an_expired_token_is_rejected() {
        let principal = Principal::new("agent-a", [Scope::Append]);
        let token = authority().issue(&principal, 1, 100).expect("issue");
        assert!(matches!(
            authority().verify(&token, 101),
            Err(Error::Expired)
        ));
    }

    #[test]
    fn a_tampered_token_is_rejected() {
        let principal = Principal::new("agent-a", [Scope::Append]);
        let token = authority().issue(&principal, 60, 100).expect("issue");
        let mut bytes = token.into_bytes();
        let last = bytes.len() - 1;
        bytes[last] = if bytes[last] == b'0' { b'1' } else { b'0' };
        let token = String::from_utf8(bytes).expect("utf8");
        assert!(authority().verify(&token, 100).is_err());
    }

    #[test]
    fn another_key_is_rejected() {
        let principal = Principal::new("agent-a", [Scope::Append]);
        let token = authority().issue(&principal, 60, 100).expect("issue");
        let other = Authority::new([8; 32]);
        assert!(matches!(
            other.verify(&token, 100),
            Err(Error::BadSignature)
        ));
    }

    #[test]
    fn a_local_peer_is_admin_and_a_stranger_is_not() {
        let policy = Policy::new(1000);
        let local = policy.authenticate(1000, None, 0).expect("local");
        assert!(local.is_admin());
        assert!(matches!(
            policy.authenticate(1001, None, 0),
            Err(Error::PeerUidMismatch)
        ));
    }

    #[test]
    fn a_token_bound_to_another_uid_is_rejected() {
        let policy = Policy::new(1000).with_authority(authority());
        let token = authority()
            .issue(&Principal::with_uid(1001, [Scope::Append]), 60, 100)
            .expect("issue");
        assert!(matches!(
            policy.authenticate(1000, Some(&token), 100),
            Err(Error::PrincipalMismatch)
        ));
    }

    #[test]
    fn a_token_can_be_narrower_than_the_local_uid() {
        let policy = Policy::new(1000).with_authority(authority());
        let token = authority()
            .issue(&Principal::with_uid(1000, [Scope::Read]), 60, 100)
            .expect("issue");
        let principal = policy.authenticate(1000, Some(&token), 100).expect("token");
        assert!(!principal.has(Scope::Append));
        assert!(!principal.is_admin());
    }
}
