//! Release lookup, download and atomic replacement for the etymon binaries.
//!
//! The update is deliberately boring: resolve a release, download the archive
//! and its checksum, verify the checksum, extract only `etymon` and `etyemond`,
//! then rename them into place. A failed download or a bad hash never touches
//! the installed binaries.
//!
//! The network is only used by [`Client`] and [`update`]; the rest of the crate
//! is pure enough to test without a server.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use semver::Version;
use sha2::{Digest, Sha256};

/// The repository releases are read from by default.
pub const REPOSITORY: &str = "YoannDev90/etymon";

/// The two binaries a release archive carries.
pub const BINARIES: [&str; 2] = ["etymon", "etyemond"];

/// Largest API response accepted.
const MAX_API_BYTES: u64 = 1 << 20;

/// Largest checksum file accepted.
const MAX_CHECKSUM_BYTES: u64 = 4 << 10;

/// Largest release archive accepted.
const MAX_ARCHIVE_BYTES: u64 = 128 << 20;

/// Largest individual binary accepted from an archive.
const MAX_BINARY_BYTES: u64 = 128 << 20;

/// One downloadable release asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Asset {
    /// File name, such as `etymon-v0.4.0-linux-x86_64.tar.gz`.
    pub name: String,
    /// Browser download URL.
    pub url: String,
}

/// A published release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    /// Git tag, including its `v` prefix when the tag has one.
    pub tag: String,
    /// Parsed semantic version.
    pub version: Version,
    /// Assets attached to the release.
    pub assets: Vec<Asset>,
}

impl Release {
    /// Parses the JSON body returned by the GitHub releases API.
    pub fn from_json(bytes: &[u8]) -> Result<Self> {
        let value: serde_json::Value =
            serde_json::from_slice(bytes).context("the release response is not JSON")?;
        if value
            .get("draft")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
        {
            bail!("the release is a draft");
        }
        let tag = value
            .get("tag_name")
            .and_then(serde_json::Value::as_str)
            .context("the release response has no tag_name")?;
        let version = Version::parse(tag.strip_prefix('v').unwrap_or(tag))
            .with_context(|| format!("release tag {tag:?} is not a semantic version"))?;
        let assets = value
            .get("assets")
            .and_then(serde_json::Value::as_array)
            .context("the release response has no assets")?
            .iter()
            .filter_map(|asset| {
                let name = asset.get("name")?.as_str()?.to_string();
                let url = asset.get("browser_download_url")?.as_str()?.to_string();
                Some(Asset { name, url })
            })
            .collect();
        Ok(Self {
            tag: tag.to_string(),
            version,
            assets,
        })
    }

    /// Returns one asset by name.
    #[must_use]
    pub fn asset(&self, name: &str) -> Option<&Asset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// The version compiled into this build.
pub fn current_version() -> Result<Version> {
    Version::parse(env!("CARGO_PKG_VERSION")).context("the compiled version is not semantic")
}

/// Returns the release architecture name for this machine.
pub fn target_arch() -> Result<&'static str> {
    if std::env::consts::OS != "linux" {
        bail!("etymon updates are only supported on Linux");
    }
    match std::env::consts::ARCH {
        "x86_64" => Ok("x86_64"),
        "aarch64" => Ok("aarch64"),
        other => bail!("no release archive for architecture {other}"),
    }
}

/// Returns the archive name for a tag and architecture.
#[must_use]
pub fn archive_name(tag: &str, arch: &str) -> String {
    format!("etymon-{tag}-linux-{arch}.tar.gz")
}

/// Returns the checksum file name for an archive.
#[must_use]
pub fn checksum_name(archive: &str) -> String {
    format!("{archive}.sha256")
}

/// Normalizes a version or tag to the `v` form used by release tags.
#[must_use]
pub fn normalize_tag(raw: &str) -> String {
    if raw.starts_with('v') {
        raw.to_string()
    } else {
        format!("v{raw}")
    }
}

/// Parses the first SHA-256 value in a checksum file.
pub fn parse_sha256(text: &str) -> Result<String> {
    let token = text
        .split_whitespace()
        .next()
        .context("the checksum file is empty")?;
    if token.len() != 64 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        bail!("{token:?} is not a SHA-256 value");
    }
    Ok(token.to_ascii_lowercase())
}

/// Verifies a file against a lowercase or uppercase SHA-256 value.
pub fn verify_sha256(path: &Path, expected: &str) -> Result<()> {
    let expected = expected.to_ascii_lowercase();
    let mut file = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .with_context(|| format!("reading {}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let found = hex(&hasher.finalize());
    if found != expected {
        bail!(
            "checksum mismatch for {}: expected {expected}, got {found}",
            path.display()
        );
    }
    Ok(())
}

/// Extracts `etymon` and `etyemond` from a release archive into `destination`.
pub fn extract_binaries(archive: &Path, destination: &Path) -> Result<()> {
    fs::create_dir_all(destination)
        .with_context(|| format!("creating {}", destination.display()))?;
    let file = File::open(archive).with_context(|| format!("opening {}", archive.display()))?;
    let decoder = flate2::read::GzDecoder::new(file);
    let mut archive = tar::Archive::new(decoder);
    let mut found = 0;
    for entry in archive.entries().context("reading the release archive")? {
        let mut entry = entry.context("reading an archive entry")?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let name = entry
            .path()
            .context("reading an archive path")?
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned);
        let Some(name) = name else {
            continue;
        };
        if !BINARIES.contains(&name.as_str()) {
            continue;
        }
        if entry.size() > MAX_BINARY_BYTES {
            bail!("{name} in the archive is too large");
        }
        let target = destination.join(&name);
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)
            .with_context(|| format!("creating {}", target.display()))?;
        io::copy(&mut entry, &mut output).with_context(|| format!("extracting {name}"))?;
        set_executable(&target)?;
        output
            .sync_all()
            .with_context(|| format!("syncing {}", target.display()))?;
        found += 1;
    }
    if found != BINARIES.len() {
        bail!(
            "the archive has {found} of {} expected binaries",
            BINARIES.len()
        );
    }
    Ok(())
}

/// Replaces both binaries in `directory` with the ones in `source`.
///
/// The new files are staged in the destination directory and renamed over the
/// old ones. A failure while swapping restores every backup, so the installed
/// pair is never half updated.
pub fn install_binaries(source: &Path, directory: &Path) -> Result<()> {
    struct Staged(Vec<(PathBuf, PathBuf)>);

    impl Drop for Staged {
        fn drop(&mut self) {
            for (temporary, _) in &self.0 {
                let _ = fs::remove_file(temporary);
            }
        }
    }

    fs::create_dir_all(directory).with_context(|| format!("creating {}", directory.display()))?;
    let pid = std::process::id();
    let mut staged = Staged(Vec::with_capacity(BINARIES.len()));
    for name in BINARIES {
        let from = source.join(name);
        if !from.is_file() {
            bail!("{} is missing from the extracted archive", from.display());
        }
        let to = directory.join(name);
        let temporary = directory.join(format!(".{name}.new-{pid}"));
        fs::copy(&from, &temporary).with_context(|| format!("staging {}", to.display()))?;
        set_executable(&temporary)?;
        File::open(&temporary)
            .and_then(|file| file.sync_all())
            .with_context(|| format!("syncing {}", temporary.display()))?;
        staged.0.push((temporary, to));
    }

    let mut backups = Vec::with_capacity(staged.0.len());
    let mut installed = Vec::with_capacity(staged.0.len());
    for (temporary, target) in &staged.0 {
        let name = target
            .file_name()
            .map(|name| name.to_string_lossy())
            .unwrap_or_default();
        let backup = directory.join(format!(".{name}.old-{pid}"));
        if target.exists() {
            if let Err(error) = fs::rename(target, &backup) {
                restore(&backups, &installed);
                return Err(error).with_context(|| format!("backing up {}", target.display()));
            }
            backups.push((backup, target.clone()));
        }
        if let Err(error) = fs::rename(temporary, target) {
            restore(&backups, &installed);
            return Err(error).with_context(|| format!("installing {}", target.display()));
        }
        installed.push(target.clone());
    }
    for (backup, _) in &backups {
        let _ = fs::remove_file(backup);
    }
    sync_directory(directory)?;
    Ok(())
}

fn restore(backups: &[(PathBuf, PathBuf)], installed: &[PathBuf]) {
    for target in installed {
        let _ = fs::remove_file(target);
    }
    for (backup, target) in backups.iter().rev() {
        let _ = fs::rename(backup, target);
    }
}

fn sync_directory(directory: &Path) -> Result<()> {
    File::open(directory)
        .and_then(|file| file.sync_all())
        .with_context(|| format!("syncing {}", directory.display()))
}

fn set_executable(path: &Path) -> Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .with_context(|| format!("setting the mode of {}", path.display()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(
        String::with_capacity(bytes.len() * 2),
        |mut output, byte| {
            let _ = write!(output, "{byte:02x}");
            output
        },
    )
}

/// A GitHub release client.
pub struct Client {
    agent: ureq::Agent,
    repository: String,
    token: Option<String>,
}

impl Client {
    /// Builds a client for a repository.
    pub fn new(repository: impl Into<String>) -> Result<Self> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .user_agent(format!("etymon-update/{}", env!("CARGO_PKG_VERSION")))
            .timeout_global(Some(Duration::from_secs(120)))
            .build()
            .into();
        Ok(Self {
            agent,
            repository: repository.into(),
            token: token_from_env(),
        })
    }

    /// Fetches the latest non-prerelease release.
    pub fn latest(&self) -> Result<Release> {
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            self.repository
        );
        let bytes = self.get(&url, MAX_API_BYTES)?;
        Release::from_json(&bytes)
    }

    /// Fetches one release by tag.
    pub fn release(&self, tag: &str) -> Result<Release> {
        let tag = normalize_tag(tag);
        let url = format!(
            "https://api.github.com/repos/{}/releases/tags/{tag}",
            self.repository
        );
        let bytes = self.get(&url, MAX_API_BYTES)?;
        Release::from_json(&bytes)
    }

    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let mut response = self
            .request(url)
            .call()
            .with_context(|| format!("GET {url}"))?;
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .with_context(|| format!("reading the body of {url}"))
    }

    fn download(&self, url: &str, path: &Path, limit: u64) -> Result<()> {
        let mut response = self
            .request(url)
            .call()
            .with_context(|| format!("GET {url}"))?;
        let mut reader = response.body_mut().with_config().limit(limit).reader();
        let mut output =
            File::create(path).with_context(|| format!("creating {}", path.display()))?;
        io::copy(&mut reader, &mut output)
            .with_context(|| format!("downloading {url} into {}", path.display()))?;
        output
            .sync_all()
            .with_context(|| format!("syncing {}", path.display()))
    }

    fn request(&self, url: &str) -> ureq::RequestBuilder<ureq::typestate::WithoutBody> {
        let mut request = self
            .agent
            .get(url)
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", "2022-11-28");
        if let Some(token) = &self.token
            && url.starts_with("https://api.github.com/")
        {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        request
    }
}

fn token_from_env() -> Option<String> {
    ["ETYMON_GITHUB_TOKEN", "GITHUB_TOKEN"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
}

/// What an update should do.
#[derive(Clone, Debug)]
pub struct Options {
    /// Repository to read releases from.
    pub repository: String,
    /// Install a specific tag instead of the latest release.
    pub tag: Option<String>,
    /// Install directory; defaults to the directory of the running binary.
    pub directory: Option<PathBuf>,
    /// Report whether an update exists without installing it.
    pub check: bool,
    /// Reinstall even when the release is not newer.
    pub force: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            repository: REPOSITORY.to_string(),
            tag: None,
            directory: None,
            check: false,
            force: false,
        }
    }
}

/// The result of an update attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The installed version is current.
    UpToDate {
        /// Installed version.
        current: Version,
        /// Latest release version.
        latest: Version,
    },
    /// A newer release exists and `check` was set.
    Available {
        /// Installed version.
        current: Version,
        /// Available version.
        latest: Version,
    },
    /// Both binaries were replaced.
    Updated {
        /// Version before the update.
        previous: Version,
        /// Version now installed.
        current: Version,
        /// Directory that received the binaries.
        directory: PathBuf,
    },
}

/// What to do with a release version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// The installed version is current.
    UpToDate,
    /// A newer release exists and the caller only asked to check.
    Available,
    /// The release should be installed.
    Install,
}

/// Compares the installed and release versions.
#[must_use]
pub fn decide(current: &Version, latest: &Version, check: bool, force: bool) -> Decision {
    if latest <= current && (!force || check) {
        Decision::UpToDate
    } else if check {
        Decision::Available
    } else {
        Decision::Install
    }
}

/// Checks for and optionally installs a newer release.
pub fn update(options: &Options) -> Result<Outcome> {
    let current = current_version()?;
    let client = Client::new(&options.repository)?;
    let release = match &options.tag {
        Some(tag) => {
            let tag = normalize_tag(tag);
            Version::parse(tag.strip_prefix('v').unwrap_or(&tag))
                .with_context(|| format!("{tag:?} is not a semantic version"))?;
            client.release(&tag)?
        }
        None => client.latest()?,
    };
    match decide(&current, &release.version, options.check, options.force) {
        Decision::UpToDate => {
            return Ok(Outcome::UpToDate {
                current,
                latest: release.version,
            });
        }
        Decision::Available => {
            return Ok(Outcome::Available {
                current,
                latest: release.version,
            });
        }
        Decision::Install => {}
    }

    let arch = target_arch()?;
    let archive = archive_name(&release.tag, arch);
    let checksum = checksum_name(&archive);
    let archive_asset = release
        .asset(&archive)
        .with_context(|| format!("release {} has no {archive}", release.tag))?;
    let checksum_asset = release
        .asset(&checksum)
        .with_context(|| format!("release {} has no {checksum}", release.tag))?;

    let temporary = tempfile::TempDir::new().context("creating a temporary directory")?;
    let archive_path = temporary.path().join(&archive);
    let checksum_path = temporary.path().join(&checksum);
    client.download(&archive_asset.url, &archive_path, MAX_ARCHIVE_BYTES)?;
    client.download(&checksum_asset.url, &checksum_path, MAX_CHECKSUM_BYTES)?;
    let expected =
        parse_sha256(&fs::read_to_string(&checksum_path).context("reading the checksum file")?)?;
    verify_sha256(&archive_path, &expected)?;

    let binaries = temporary.path().join("bin");
    extract_binaries(&archive_path, &binaries)?;
    let directory = match &options.directory {
        Some(directory) => directory.clone(),
        None => std::env::current_exe()
            .context("finding the running etymon binary")?
            .parent()
            .context("the running etymon binary has no parent directory")?
            .to_path_buf(),
    };
    install_binaries(&binaries, &directory)?;
    Ok(Outcome::Updated {
        previous: current,
        current: release.version,
        directory,
    })
}
