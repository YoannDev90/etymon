//! Remote addresses: bare host:port and HTTP(S) repository URLs.

use std::fmt;
use std::net::{SocketAddr, ToSocketAddrs};

use anyhow::{Context, Result, bail};

/// How a remote is reached.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scheme {
    /// `https://`.
    Https,
    /// `http://`.
    Http,
    /// A bare `host:port` with the TLS choice left to the caller.
    Plain,
}

/// One parsed remote address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteAddress {
    /// Transport scheme.
    pub scheme: Scheme,
    /// Host name or address, without brackets.
    pub host: String,
    /// TCP port.
    pub port: u16,
    /// Repository base path, empty or starting with `/` and without a trailing slash.
    pub base: String,
}

impl RemoteAddress {
    /// Parses a bare address or an HTTP(S) URL.
    pub fn parse(value: &str) -> Result<Self> {
        if value.is_empty() || value.contains(char::is_whitespace) {
            bail!("remote address is empty or contains whitespace");
        }
        if let Some((scheme, rest)) = value.split_once("://") {
            let scheme = match scheme {
                "https" => Scheme::Https,
                "http" => Scheme::Http,
                _ => bail!("unsupported remote scheme {scheme:?}"),
            };
            let (authority, path) = match rest.find('/') {
                Some(index) => (&rest[..index], &rest[index..]),
                None => (rest, ""),
            };
            let (host, port) = split_authority(authority, default_port(scheme))?;
            return Ok(Self {
                scheme,
                host,
                port,
                base: normalize_base(path)?,
            });
        }
        let (host, port) = split_authority(value, None)?;
        Ok(Self {
            scheme: Scheme::Plain,
            host,
            port,
            base: String::new(),
        })
    }

    /// Resolves the address to a socket address.
    pub fn socket_addr(&self) -> Result<SocketAddr> {
        (self.host.as_str(), self.port)
            .to_socket_addrs()
            .with_context(|| format!("resolve {}:{}", self.host, self.port))?
            .next()
            .ok_or_else(|| anyhow::anyhow!("{}:{} has no address", self.host, self.port))
    }

    /// Returns the name used for TLS verification.
    #[must_use]
    pub fn server_name(&self) -> &str {
        &self.host
    }
}

impl fmt::Display for RemoteAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.scheme {
            Scheme::Https => write!(f, "https://{}:{}", self.host, self.port)?,
            Scheme::Http => write!(f, "http://{}:{}", self.host, self.port)?,
            Scheme::Plain => write!(f, "{}:{}", self.host, self.port)?,
        }
        f.write_str(&self.base)
    }
}

fn default_port(scheme: Scheme) -> Option<u16> {
    match scheme {
        Scheme::Https => Some(443),
        Scheme::Http => Some(80),
        Scheme::Plain => None,
    }
}

fn split_authority(authority: &str, default: Option<u16>) -> Result<(String, u16)> {
    if authority.is_empty()
        || authority.contains(['@', '?', '#', '\\'])
        || authority.contains(char::is_whitespace)
    {
        bail!("invalid remote authority {authority:?}");
    }
    if let Some(rest) = authority.strip_prefix('[') {
        let (host, after) = rest
            .split_once(']')
            .ok_or_else(|| anyhow::anyhow!("invalid IPv6 authority {authority:?}"))?;
        let port = match after.strip_prefix(':') {
            Some(port) => parse_port(port)?,
            None => default.ok_or_else(|| anyhow::anyhow!("remote has no port"))?,
        };
        return Ok((host.to_string(), port));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() => {
            if host.contains(':') {
                bail!("IPv6 remote addresses need brackets");
            }
            Ok((host.to_string(), parse_port(port)?))
        }
        _ => Ok((
            authority.to_string(),
            default.ok_or_else(|| anyhow::anyhow!("remote has no port"))?,
        )),
    }
}

fn parse_port(value: &str) -> Result<u16> {
    let port = value
        .parse::<u16>()
        .with_context(|| format!("invalid remote port {value:?}"))?;
    if port == 0 {
        bail!("remote port is zero");
    }
    Ok(port)
}

fn normalize_base(path: &str) -> Result<String> {
    if path.is_empty() || path == "/" {
        return Ok(String::new());
    }
    if !path.starts_with('/') || path.contains(['?', '#', '%', '\\']) {
        bail!("invalid remote path {path:?}");
    }
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    if trimmed.contains("//") {
        bail!("invalid remote path {path:?}");
    }
    for part in trimmed.split('/').skip(1) {
        if part.is_empty() || part == "." || part == ".." {
            bail!("invalid remote path {path:?}");
        }
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls_carry_a_repository_base() {
        let remote = RemoteAddress::parse("https://example.com/v1/repos/demo/").expect("url");
        assert_eq!(remote.scheme, Scheme::Https);
        assert_eq!(remote.host, "example.com");
        assert_eq!(remote.port, 443);
        assert_eq!(remote.base, "/v1/repos/demo");
        assert_eq!(remote.scheme, Scheme::Https);
    }

    #[test]
    fn explicit_ports_and_plain_addresses_work() {
        let remote = RemoteAddress::parse("http://127.0.0.1:8080/base").expect("url");
        assert_eq!(remote.port, 8080);
        assert_eq!(remote.base, "/base");
        assert_eq!(remote.scheme, Scheme::Http);
        let plain = RemoteAddress::parse("127.0.0.1:9000").expect("plain");
        assert_eq!(plain.scheme, Scheme::Plain);
        assert_eq!(plain.port, 9000);
        assert!(plain.base.is_empty());
    }

    #[test]
    fn bad_urls_are_refused() {
        for bad in [
            "",
            "ftp://example.com",
            "https://",
            "https://example.com:0",
            "https://example.com/a/../b",
            "https://example.com/a//b",
            "https://user@example.com",
            "https://example.com/%2e%2e",
            "127.0.0.1",
        ] {
            assert!(RemoteAddress::parse(bad).is_err(), "{bad}");
        }
    }
}
