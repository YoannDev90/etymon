//! The public route grammar and repository names.

use std::fmt;

/// Why a repository name is not acceptable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InvalidRepositoryName(pub String);

impl fmt::Display for InvalidRepositoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid repository name {:?}", self.0)
    }
}

impl std::error::Error for InvalidRepositoryName {}

/// A validated repository name: one path segment.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RepositoryName(String);

impl RepositoryName {
    /// Parses a repository name.
    pub fn parse(value: &str) -> Result<Self, InvalidRepositoryName> {
        let bytes = value.as_bytes();
        if bytes.is_empty()
            || bytes.len() > 64
            || bytes[0] == b'.'
            || bytes[0] == b'-'
            || !bytes.iter().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || matches!(byte, b'.' | b'_' | b'-')
            })
            || value.contains("..")
        {
            return Err(InvalidRepositoryName(value.to_string()));
        }
        Ok(Self(value.to_string()))
    }

    /// Returns the name as a string.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RepositoryName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a request target is not routable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RouteError {
    /// The target does not name a route.
    NotFound,
    /// The target is malformed.
    BadRequest(String),
}

impl fmt::Display for RouteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("not found"),
            Self::BadRequest(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for RouteError {}

/// A parsed public route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Route {
    /// Liveness probe.
    Health,
    /// Readiness probe.
    Ready,
    /// Prometheus metrics.
    Metrics,
    /// The refs document of one repository.
    Refs(RepositoryName),
    /// One object of one repository.
    Object {
        /// Repository.
        repo: RepositoryName,
        /// Object id, still hex text.
        oid: String,
    },
}

/// Parses an origin-form request target.
pub fn parse(target: &str) -> Result<Route, RouteError> {
    if !target.starts_with('/') || target.contains(['?', '#']) {
        return Err(RouteError::BadRequest(
            "target is not an origin path".to_string(),
        ));
    }
    if target.contains('%') {
        return Err(RouteError::BadRequest(
            "percent-encoded targets are not accepted".to_string(),
        ));
    }
    if target == "/healthz" {
        return Ok(Route::Health);
    }
    if target == "/readyz" {
        return Ok(Route::Ready);
    }
    if target == "/metrics" {
        return Ok(Route::Metrics);
    }

    let parts: Vec<&str> = target.split('/').collect();
    if parts.len() < 5 || parts[1] != "v1" || parts[2] != "repos" {
        return Err(RouteError::NotFound);
    }
    let repo = RepositoryName::parse(parts[3])
        .map_err(|error| RouteError::BadRequest(error.to_string()))?;
    if parts.len() == 5 && parts[4] == "refs" {
        return Ok(Route::Refs(repo));
    }
    if parts.len() == 6 && parts[4] == "objects" {
        let oid = parts[5];
        if oid.len() != 64 || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(RouteError::BadRequest("invalid object id".to_string()));
        }
        return Ok(Route::Object {
            repo,
            oid: oid.to_ascii_lowercase(),
        });
    }
    Err(RouteError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_names_are_one_safe_segment() {
        for good in ["demo", "a", "a.b", "a_b", "a-b", "0"] {
            assert!(RepositoryName::parse(good).is_ok(), "{good}");
        }
        for bad in ["", ".", "..", "../x", "a/b", "A", "a b", "-a", ".a", "a..b"] {
            assert!(RepositoryName::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn routes_are_exact() {
        assert_eq!(parse("/healthz"), Ok(Route::Health));
        assert_eq!(
            parse("/v1/repos/demo/refs"),
            Ok(Route::Refs(RepositoryName::parse("demo").unwrap()))
        );
        let oid = "a".repeat(64);
        assert_eq!(
            parse(&format!("/v1/repos/demo/objects/{oid}")),
            Ok(Route::Object {
                repo: RepositoryName::parse("demo").unwrap(),
                oid
            })
        );
    }

    #[test]
    fn encoded_and_traversing_paths_are_refused() {
        for bad in [
            "/v1/repos/../refs",
            "/v1/repos/%2e%2e/refs",
            "/v1/repos/demo/refs?x=1",
            "/v1/repos/demo/objects/abc",
            "/v1/repos/demo/objects/../refs",
            "v1/repos/demo/refs",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
    }
}
