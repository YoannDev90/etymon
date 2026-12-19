//! Server configuration and the static token file.

use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use etymon_auth::Scope;
use etymon_storage::atomic_write;
use serde::{Deserialize, Serialize};

use crate::route::RepositoryName;

/// Why the configuration is not usable.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// The file could not be read or written.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The TOML document is malformed.
    #[error("invalid configuration: {0}")]
    Toml(#[from] toml::de::Error),
    /// A field has an invalid value.
    #[error("invalid configuration: {0}")]
    Invalid(String),
    /// A configuration value could not be serialized.
    #[error("invalid configuration: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Log rendering.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LogFormat {
    /// Human-readable lines.
    #[default]
    Text,
    /// One JSON object per line.
    Json,
}

/// The `[server]` section.
#[derive(Clone, Debug, Deserialize)]
pub struct ServerSection {
    /// Root of the data volume.
    pub data: PathBuf,
    /// Listen address, `host:port`.
    #[serde(default = "default_listen")]
    pub listen: String,
    /// PEM certificate chain.
    pub tls_cert: Option<PathBuf>,
    /// PEM private key.
    pub tls_key: Option<PathBuf>,
    /// Static token file; defaults to `<data>/tokens.toml`.
    pub tokens: Option<PathBuf>,
    /// Public base URL used in logs and documentation.
    pub public_url: Option<String>,
    /// CIDRs allowed to terminate TLS in front of the server.
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
    /// Log rendering.
    #[serde(default)]
    pub log_format: LogFormat,
}

fn default_listen() -> String {
    "127.0.0.1:8443".to_string()
}

/// The `[quotas]` section.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct QuotaSection {
    /// Maximum stored bytes per repository; zero is unlimited.
    #[serde(default)]
    pub max_repo_bytes: u64,
    /// Maximum object count per repository; zero is unlimited.
    #[serde(default)]
    pub max_repo_objects: u64,
    /// Maximum age of an abandoned partial upload, in seconds; zero disables.
    #[serde(default)]
    pub partial_max_age_seconds: u64,
    /// Maximum bytes of partial uploads per repository; zero is unlimited.
    #[serde(default)]
    pub partial_max_bytes: u64,
    /// Maximum number of partial uploads per repository; zero is unlimited.
    #[serde(default)]
    pub partial_max_count: u64,
}

/// The `[maintenance]` section.
#[derive(Clone, Debug, Deserialize)]
pub struct MaintenanceSection {
    /// Run maintenance tasks at all.
    #[serde(default)]
    pub enabled: bool,
    /// Seconds between GC passes; zero disables GC.
    #[serde(default)]
    pub gc_interval_seconds: u64,
    /// Seconds between repacks; zero disables repack.
    #[serde(default)]
    pub repack_interval_seconds: u64,
    /// Seconds between backups; zero disables backups.
    #[serde(default)]
    pub backup_interval_seconds: u64,
    /// Number of verified backups to keep.
    #[serde(default = "default_backup_keep")]
    pub backup_keep: u32,
}

fn default_backup_keep() -> u32 {
    7
}

impl Default for MaintenanceSection {
    fn default() -> Self {
        Self {
            enabled: false,
            gc_interval_seconds: 0,
            repack_interval_seconds: 0,
            backup_interval_seconds: 0,
            backup_keep: default_backup_keep(),
        }
    }
}

/// The complete `server.toml`.
#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    /// The `[server]` section.
    pub server: ServerSection,
    /// The `[quotas]` section.
    #[serde(default)]
    pub quotas: QuotaSection,
    /// The `[maintenance]` section.
    #[serde(default)]
    pub maintenance: MaintenanceSection,
}

impl Config {
    /// Reads and validates a configuration file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path)?;
        let config: Self = toml::from_str(&text)?;
        config.validate()?;
        Ok(config)
    }

    /// Checks every value that cannot be checked by the deserializer.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.server.listen.parse::<SocketAddr>().map_err(|_| {
            ConfigError::Invalid(format!(
                "server.listen {:?} is not a host:port address",
                self.server.listen
            ))
        })?;
        match (&self.server.tls_cert, &self.server.tls_key) {
            (Some(_), Some(_)) | (None, None) => {}
            _ => {
                return Err(ConfigError::Invalid(
                    "server.tls_cert and server.tls_key must be given together".to_string(),
                ));
            }
        }
        for proxy in &self.server.trusted_proxies {
            valid_cidr(proxy).map_err(|()| {
                ConfigError::Invalid(format!("server.trusted_proxies {proxy:?} is not a CIDR"))
            })?;
        }
        if let Some(url) = &self.server.public_url
            && !(url.starts_with("https://") || url.starts_with("http://"))
        {
            return Err(ConfigError::Invalid(
                "server.public_url must start with http:// or https://".to_string(),
            ));
        }
        Ok(())
    }

    /// Returns the token file path, using the data-root default when unset.
    #[must_use]
    pub fn tokens_path(&self) -> PathBuf {
        self.server
            .tokens
            .clone()
            .unwrap_or_else(|| self.server.data.join("tokens.toml"))
    }

    /// Returns the repository store root for a repository.
    #[must_use]
    pub fn repository_root(&self, name: &RepositoryName) -> PathBuf {
        self.server.data.join("repos").join(name.as_str())
    }
}

fn valid_cidr(value: &str) -> Result<(), ()> {
    let (address, prefix) = value.split_once('/').ok_or(())?;
    let address = address.parse::<std::net::IpAddr>().map_err(|_| ())?;
    let prefix = prefix.parse::<u8>().map_err(|_| ())?;
    let max = if address.is_ipv4() { 32 } else { 128 };
    if prefix > max { Err(()) } else { Ok(()) }
}

/// One static token.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TokenEntry {
    /// Human-readable name, used in logs.
    pub name: String,
    /// `blake3:<64 hex>` hash of the token.
    pub hash: String,
    /// Repositories this token may access.
    pub repos: Vec<String>,
    /// Scopes: `read`, `append` or `admin`.
    pub scopes: Vec<String>,
}

impl TokenEntry {
    /// Returns the parsed scopes.
    pub fn parsed_scopes(&self) -> Result<Vec<Scope>, ConfigError> {
        self.scopes
            .iter()
            .map(|scope| {
                Scope::parse(scope).map_err(|_| {
                    ConfigError::Invalid(format!(
                        "token {:?} has unknown scope {scope:?}",
                        self.name
                    ))
                })
            })
            .collect()
    }

    /// Returns the repositories, validated as names.
    pub fn parsed_repos(&self) -> Result<Vec<RepositoryName>, ConfigError> {
        self.repos
            .iter()
            .map(|repo| {
                RepositoryName::parse(repo).map_err(|_| {
                    ConfigError::Invalid(format!(
                        "token {:?} names invalid repository {repo:?}",
                        self.name
                    ))
                })
            })
            .collect()
    }
}

/// The `tokens.toml` document.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TokenFile {
    /// All configured tokens.
    #[serde(default)]
    pub token: Vec<TokenEntry>,
}

impl TokenFile {
    /// Reads and validates a token file.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = fs::read_to_string(path)?;
        let file: Self = toml::from_str(&text)?;
        file.validate()?;
        Ok(file)
    }

    /// Checks names, hashes, repositories and scopes.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let mut names = std::collections::BTreeSet::new();
        for entry in &self.token {
            if entry.name.is_empty() || entry.name.contains(['\n', '\r']) {
                return Err(ConfigError::Invalid("token name is empty".to_string()));
            }
            if !names.insert(entry.name.clone()) {
                return Err(ConfigError::Invalid(format!(
                    "duplicate token name {:?}",
                    entry.name
                )));
            }
            let hash = entry.hash.strip_prefix("blake3:").ok_or_else(|| {
                ConfigError::Invalid(format!("token {:?} hash is not blake3", entry.name))
            })?;
            if hash.len() != 64 || !hash.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(ConfigError::Invalid(format!(
                    "token {:?} hash is not 32 hex bytes",
                    entry.name
                )));
            }
            if entry.repos.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "token {:?} has no repositories",
                    entry.name
                )));
            }
            entry.parsed_repos()?;
            if entry.scopes.is_empty() {
                return Err(ConfigError::Invalid(format!(
                    "token {:?} has no scopes",
                    entry.name
                )));
            }
            entry.parsed_scopes()?;
        }
        Ok(())
    }

    /// Writes this token file, restricting it to the owner.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        self.validate()?;
        let text = toml::to_string(self)?;
        atomic_write(path, text.as_bytes())?;
        set_owner_only(path)?;
        Ok(())
    }

    /// Appends one token to a file, creating it when absent.
    pub fn append(path: &Path, entry: TokenEntry) -> Result<(), ConfigError> {
        let mut file = if path.exists() {
            Self::load(path)?
        } else {
            Self { token: Vec::new() }
        };
        file.token.push(entry);
        file.save(path)
    }
}

fn set_owner_only(path: &Path) -> Result<(), ConfigError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal() -> Config {
        toml::from_str(
            r#"
            [server]
            data = "/srv/etymon"
            "#,
        )
        .expect("config")
    }

    #[test]
    fn defaults_are_loopback_and_unlimited() {
        let config = minimal();
        assert_eq!(config.server.listen, "127.0.0.1:8443");
        assert_eq!(config.quotas.max_repo_bytes, 0);
        assert!(!config.maintenance.enabled);
        assert_eq!(
            config.tokens_path(),
            PathBuf::from("/srv/etymon/tokens.toml")
        );
    }

    #[test]
    fn tls_pair_must_be_complete() {
        let mut config = minimal();
        config.server.tls_cert = Some(PathBuf::from("cert.pem"));
        assert!(config.validate().is_err());
        config.server.tls_key = Some(PathBuf::from("key.pem"));
        assert!(config.validate().is_ok());
    }

    #[test]
    fn token_hashes_and_repositories_are_checked() {
        let file: TokenFile = toml::from_str(
            r#"
            [[token]]
            name = "agent"
            hash = "blake3:0000000000000000000000000000000000000000000000000000000000000000"
            repos = ["demo"]
            scopes = ["read"]
            "#,
        )
        .expect("tokens");
        assert!(file.validate().is_ok());
        let mut bad = file.clone();
        bad.token[0].repos = vec!["../escape".to_string()];
        assert!(bad.validate().is_err());
    }
}
