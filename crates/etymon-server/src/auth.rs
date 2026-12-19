//! Static per-repository bearer tokens.

use std::collections::BTreeSet;
use std::fmt;
use std::path::Path;

use etymon_auth::{Principal, Scope};
use etymon_cas::http::Method;

use crate::config::{ConfigError, TokenEntry, TokenFile};
use crate::route::RepositoryName;

/// Why a request was not authenticated or authorized.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AuthError {
    /// No `Authorization` header was sent.
    Missing,
    /// The token is malformed or does not match any configured hash.
    Invalid,
    /// The token is valid but is not bound to this repository or scope.
    Forbidden,
}

impl fmt::Display for AuthError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing => f.write_str("missing bearer token"),
            Self::Invalid => f.write_str("invalid bearer token"),
            Self::Forbidden => f.write_str("token is not authorized for this repository"),
        }
    }
}

impl std::error::Error for AuthError {}

#[derive(Clone, Debug)]
struct Entry {
    name: String,
    hash: [u8; 32],
    repos: BTreeSet<RepositoryName>,
    scopes: BTreeSet<Scope>,
}

/// The token table loaded from `tokens.toml`.
#[derive(Clone, Debug, Default)]
pub struct StaticTokens {
    entries: Vec<Entry>,
}

impl StaticTokens {
    /// Loads and validates a token file.
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        let file = TokenFile::load(path)?;
        Self::from_file_value(file)
    }

    /// Builds a verifier from an already parsed token file.
    pub fn from_file_value(file: TokenFile) -> Result<Self, ConfigError> {
        let mut entries = Vec::with_capacity(file.token.len());
        let mut hashes = BTreeSet::new();
        for token in file.token {
            let raw = token
                .hash
                .strip_prefix("blake3:")
                .ok_or_else(|| ConfigError::Invalid("token hash is not blake3".to_string()))?;
            let hash = hex_decode(raw).ok_or_else(|| {
                ConfigError::Invalid(format!("token {:?} hash is not hex", token.name))
            })?;
            if hash.len() != 32 {
                return Err(ConfigError::Invalid(format!(
                    "token {:?} hash is not 32 bytes",
                    token.name
                )));
            }
            let hash: [u8; 32] = hash.try_into().map_err(|_| {
                ConfigError::Invalid(format!("token {:?} hash is not 32 bytes", token.name))
            })?;
            if !hashes.insert(hash) {
                return Err(ConfigError::Invalid(format!(
                    "token {:?} duplicates another hash",
                    token.name
                )));
            }
            let repos = token.parsed_repos()?.into_iter().collect();
            let scopes = token.parsed_scopes()?.into_iter().collect();
            entries.push(Entry {
                name: token.name,
                hash,
                repos,
                scopes,
            });
        }
        Ok(Self { entries })
    }

    /// Verifies a bearer token for one repository and method.
    pub fn verify(
        &self,
        token: &str,
        repo: &RepositoryName,
        method: Method,
    ) -> Result<Principal, AuthError> {
        if token.is_empty() || token.len() > 256 {
            return Err(AuthError::Invalid);
        }
        let digest = blake3::hash(token.as_bytes());
        let mut matched: Option<&Entry> = None;
        for entry in &self.entries {
            if constant_eq(digest.as_bytes(), &entry.hash) {
                matched = Some(entry);
            }
        }
        let entry = matched.ok_or(AuthError::Invalid)?;
        if !entry.repos.contains(repo) {
            return Err(AuthError::Forbidden);
        }
        let required = match method {
            Method::Get | Method::Head => Scope::Read,
            Method::Put | Method::Patch | Method::Post => Scope::Append,
        };
        if !entry.scopes.contains(&required) && !entry.scopes.contains(&Scope::Admin) {
            return Err(AuthError::Forbidden);
        }
        Ok(Principal::new(
            entry.name.clone(),
            entry.scopes.iter().copied(),
        ))
    }
}

/// Generates a 32-byte token as 64 hex characters.
pub fn generate_token() -> Result<String, getrandom::Error> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes)?;
    Ok(hex_encode(&bytes))
}

/// Builds the token-file entry for a new token.
pub fn token_entry(
    name: &str,
    token: &str,
    repos: Vec<RepositoryName>,
    scopes: Vec<Scope>,
) -> TokenEntry {
    TokenEntry {
        name: name.to_string(),
        hash: format!(
            "blake3:{}",
            hex_encode(blake3::hash(token.as_bytes()).as_bytes())
        ),
        repos: repos
            .into_iter()
            .map(|repo| repo.as_str().to_string())
            .collect(),
        scopes: scopes
            .into_iter()
            .map(|scope| scope.as_str().to_string())
            .collect(),
    }
}

fn constant_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right) {
        difference |= a ^ b;
    }
    difference == 0
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(value: &str) -> Option<Vec<u8>> {
    if !value.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(value.len() / 2);
    for pair in value.as_bytes().as_chunks::<2>().0 {
        let high = hex_digit(pair[0])?;
        let low = hex_digit(pair[1])?;
        out.push((high << 4) | low);
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens() -> StaticTokens {
        let token = "0123456789abcdef";
        let entry = token_entry(
            "agent",
            token,
            vec![RepositoryName::parse("demo").unwrap()],
            vec![Scope::Read],
        );
        StaticTokens::from_file_value(TokenFile { token: vec![entry] }).unwrap()
    }

    #[test]
    fn a_token_is_bound_to_its_repository_and_scope() {
        let tokens = tokens();
        let demo = RepositoryName::parse("demo").unwrap();
        let other = RepositoryName::parse("other").unwrap();
        assert!(
            tokens
                .verify("0123456789abcdef", &demo, Method::Get)
                .is_ok()
        );
        assert_eq!(
            tokens.verify("0123456789abcdef", &other, Method::Get),
            Err(AuthError::Forbidden)
        );
        assert_eq!(
            tokens.verify("0123456789abcdef", &demo, Method::Put),
            Err(AuthError::Forbidden)
        );
        assert_eq!(
            tokens.verify("wrong", &demo, Method::Get),
            Err(AuthError::Invalid)
        );
    }

    #[test]
    fn generated_tokens_are_hex_and_unique() {
        let one = generate_token().expect("token");
        let two = generate_token().expect("token");
        assert_eq!(one.len(), 64);
        assert!(one.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert_ne!(one, two);
    }
}
