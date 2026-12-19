//! The multi-repository HTTP listener.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use etymon_auth::Principal;
use etymon_cas::Store;
use etymon_cas::http::{self, Method, RequestHead};
use etymon_log::Log;
use etymon_repo::Repo;
use rustls::{ServerConfig, ServerConnection, StreamOwned};

use crate::auth::{AuthError, StaticTokens};
use crate::config::{LogFormat, MaintenanceSection, QuotaSection};
use crate::logging::{self, Event};
use crate::route::{self, RepositoryName, Route, RouteError};

/// Largest request head accepted.
const MAX_HEAD: usize = 64 * 1024;

/// Errors from the server.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A network or filesystem error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A request could not be understood.
    #[error(transparent)]
    Http(#[from] etymon_cas::http::Error),
    /// A repository is not configured.
    #[error("unknown repository")]
    UnknownRepository,
    /// A repository path escapes the data root.
    #[error("repository path escapes the data root")]
    EscapingRepository,
    /// A repository could not be created.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// The server was already stopped.
    #[error("server already stopped")]
    Stopped,
    /// TLS needs both a certificate and a key.
    #[error("tls_cert and tls_key must be given together")]
    TlsPair,
    /// A trusted proxy is not a CIDR.
    #[error("invalid trusted proxy {0:?}")]
    InvalidProxy(String),
}

/// Options for one server process.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Static tokens. `None` serves without authentication.
    pub tokens: Option<StaticTokens>,
    /// PEM certificate chain.
    pub tls_cert: Option<PathBuf>,
    /// PEM private key.
    pub tls_key: Option<PathBuf>,
    /// CIDRs whose `X-Forwarded-Proto: https` is trusted.
    pub trusted_proxies: Vec<String>,
    /// Request-log rendering.
    pub log_format: LogFormat,
    /// Per-repository and partial-upload quotas.
    pub quotas: QuotaSection,
    /// Scheduled GC, repack and backup.
    pub maintenance: MaintenanceSection,
}

/// The open stores under one data root.
#[derive(Debug)]
pub struct Repositories {
    root: PathBuf,
    stores: RwLock<HashMap<String, Arc<Store>>>,
}

impl Repositories {
    /// Creates a repository set rooted at `data`.
    #[must_use]
    pub fn new(data: impl Into<PathBuf>) -> Self {
        Self {
            root: data.into(),
            stores: RwLock::new(HashMap::new()),
        }
    }

    /// Returns the data root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Opens or returns the store for one repository.
    pub fn get(&self, name: &RepositoryName) -> Result<Arc<Store>, Error> {
        if let Some(store) = self
            .stores
            .read()
            .map_err(|_| Error::Io(std::io::Error::other("repository lock poisoned")))?
            .get(name.as_str())
        {
            return Ok(Arc::clone(store));
        }

        let root = self.root.canonicalize()?;
        let path = root.join("repos").join(name.as_str()).join(".etymon");
        let canonical = match path.canonicalize() {
            Ok(path) => path,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::UnknownRepository);
            }
            Err(error) => return Err(Error::Io(error)),
        };
        if !canonical.starts_with(&root) {
            return Err(Error::EscapingRepository);
        }
        let store = Arc::new(Store::open(canonical));
        self.stores
            .write()
            .map_err(|_| Error::Io(std::io::Error::other("repository lock poisoned")))?
            .insert(name.as_str().to_string(), Arc::clone(&store));
        Ok(store)
    }

    /// Creates an empty repository under the data root.
    pub fn create(&self, name: &RepositoryName) -> Result<(), Error> {
        let path = self.root.join("repos").join(name.as_str());
        std::fs::create_dir_all(&path)?;
        Repo::init(&path)?;
        self.stores
            .write()
            .map_err(|_| Error::Io(std::io::Error::other("repository lock poisoned")))?
            .remove(name.as_str());
        Ok(())
    }

    /// Returns true when the data root is writable.
    #[must_use]
    pub fn ready(&self) -> bool {
        let probe = self.root.join(".ready");
        std::fs::write(&probe, b"ok").is_ok() && std::fs::remove_file(&probe).is_ok()
    }

    /// Prunes abandoned partial uploads in every open store.
    pub fn prune_partials(&self, quotas: &QuotaSection) -> usize {
        if quotas.partial_max_age_seconds == 0
            && quotas.partial_max_bytes == 0
            && quotas.partial_max_count == 0
        {
            return 0;
        }
        let Ok(stores) = self.stores.read() else {
            return 0;
        };
        stores
            .values()
            .map(|store| {
                store
                    .prune_partials(
                        Duration::from_secs(quotas.partial_max_age_seconds),
                        quotas.partial_max_bytes,
                        quotas.partial_max_count,
                    )
                    .unwrap_or(0)
            })
            .sum()
    }
}

#[derive(Clone, Copy, Debug)]
struct Cidr {
    network: IpAddr,
    prefix: u8,
}

impl Cidr {
    fn parse(value: &str) -> Result<Self, Error> {
        let (address, prefix) = value
            .split_once('/')
            .ok_or_else(|| Error::InvalidProxy(value.to_string()))?;
        let network = address
            .parse::<IpAddr>()
            .map_err(|_| Error::InvalidProxy(value.to_string()))?;
        let prefix = prefix
            .parse::<u8>()
            .map_err(|_| Error::InvalidProxy(value.to_string()))?;
        let max = if network.is_ipv4() { 32 } else { 128 };
        if prefix > max {
            return Err(Error::InvalidProxy(value.to_string()));
        }
        Ok(Self { network, prefix })
    }

    fn contains(self, address: IpAddr) -> bool {
        match (self.network, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => {
                if self.prefix == 0 {
                    true
                } else {
                    u32::from(network) >> (32 - self.prefix)
                        == u32::from(address) >> (32 - self.prefix)
                }
            }
            (IpAddr::V6(network), IpAddr::V6(address)) => {
                if self.prefix == 0 {
                    true
                } else {
                    u128::from(network) >> (128 - self.prefix)
                        == u128::from(address) >> (128 - self.prefix)
                }
            }
            _ => false,
        }
    }
}

struct Runtime {
    repositories: Repositories,
    tokens: Option<Arc<StaticTokens>>,
    trusted: Vec<Cidr>,
    tls: Option<Arc<ServerConfig>>,
    log_format: LogFormat,
    quotas: QuotaSection,
    maintenance: MaintenanceSection,
    metrics: Metrics,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Labels {
    method: String,
    route: String,
    repo: String,
    principal: String,
    status: String,
}

#[derive(Clone, Copy, Default)]
struct Sample {
    requests: u64,
    bytes: u64,
    duration_micros: u64,
}

#[derive(Default)]
struct Metrics {
    samples: Mutex<HashMap<Labels, Sample>>,
}

impl Metrics {
    fn record(&self, event: &Event<'_>) {
        let labels = Labels {
            method: event.method.to_string(),
            route: event.route.to_string(),
            repo: event.repo.unwrap_or("-").to_string(),
            principal: event.principal.unwrap_or("-").to_string(),
            status: format!("{}xx", event.status / 100),
        };
        let Ok(mut samples) = self.samples.lock() else {
            return;
        };
        let sample = samples.entry(labels).or_default();
        sample.requests = sample.requests.saturating_add(1);
        sample.bytes = sample.bytes.saturating_add(event.bytes as u64);
        sample.duration_micros = sample
            .duration_micros
            .saturating_add(event.duration.as_micros().min(u128::from(u64::MAX)) as u64);
    }

    fn render(&self) -> String {
        let Ok(samples) = self.samples.lock() else {
            return String::new();
        };
        let mut keys: Vec<_> = samples.keys().cloned().collect();
        keys.sort_by(|left, right| {
            (
                &left.method,
                &left.route,
                &left.repo,
                &left.principal,
                &left.status,
            )
                .cmp(&(
                    &right.method,
                    &right.route,
                    &right.repo,
                    &right.principal,
                    &right.status,
                ))
        });
        let mut output = String::from(
            "# HELP etymon_server_requests_total Requests served.\n             # TYPE etymon_server_requests_total counter\n             # HELP etymon_server_response_bytes_total Response body bytes.\n             # TYPE etymon_server_response_bytes_total counter\n             # HELP etymon_server_request_duration_seconds Request duration.\n             # TYPE etymon_server_request_duration_seconds summary\n",
        );
        for key in keys {
            let Some(sample) = samples.get(&key) else {
                continue;
            };
            let labels = format!(
                "method=\"{}\",route=\"{}\",repo=\"{}\",principal=\"{}\",status=\"{}\"",
                escape(&key.method),
                escape(&key.route),
                escape(&key.repo),
                escape(&key.principal),
                escape(&key.status)
            );
            output.push_str(&format!(
                "etymon_server_requests_total{{{labels}}} {}\n                 etymon_server_response_bytes_total{{{labels}}} {}\n                 etymon_server_request_duration_seconds_sum{{{labels}}} {:.6}\n                 etymon_server_request_duration_seconds_count{{{labels}}} {}\n",
                sample.requests,
                sample.bytes,
                sample.duration_micros as f64 / 1_000_000.0,
                sample.requests
            ));
        }
        output
    }
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

/// An HTTP server for several repositories.
pub struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    maintenance: Option<JoinHandle<()>>,
}

impl Server {
    /// Binds a listener and starts serving `repositories`.
    pub fn bind(repositories: Repositories, addr: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::bind_with_options(repositories, addr, Options::default())
    }

    /// Binds a listener and requires a static token for every repository route.
    pub fn bind_authorized(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        tokens: StaticTokens,
    ) -> Result<Self, Error> {
        Self::bind_with_options(
            repositories,
            addr,
            Options {
                tokens: Some(tokens),
                ..Options::default()
            },
        )
    }

    /// Binds a listener with TLS and no token requirement.
    pub fn bind_tls(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        certificate: &Path,
        key: &Path,
    ) -> Result<Self, Error> {
        Self::bind_with_options(
            repositories,
            addr,
            Options {
                tls_cert: Some(certificate.to_path_buf()),
                tls_key: Some(key.to_path_buf()),
                ..Options::default()
            },
        )
    }

    /// Binds a listener with TLS and static tokens.
    pub fn bind_authorized_tls(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        tokens: StaticTokens,
        certificate: &Path,
        key: &Path,
    ) -> Result<Self, Error> {
        Self::bind_with_options(
            repositories,
            addr,
            Options {
                tokens: Some(tokens),
                tls_cert: Some(certificate.to_path_buf()),
                tls_key: Some(key.to_path_buf()),
                ..Options::default()
            },
        )
    }

    /// Binds a listener with every server option.
    pub fn bind_with_options(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        options: Options,
    ) -> Result<Self, Error> {
        let tls = match (&options.tls_cert, &options.tls_key) {
            (Some(certificate), Some(key)) => {
                Some(Arc::new(http::server_config(certificate, key)?))
            }
            (None, None) => None,
            _ => return Err(Error::TlsPair),
        };
        let trusted = options
            .trusted_proxies
            .iter()
            .map(|proxy| Cidr::parse(proxy))
            .collect::<Result<Vec<_>, _>>()?;
        std::fs::create_dir_all(&repositories.root)?;

        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let runtime = Arc::new(Runtime {
            repositories,
            tokens: options.tokens.map(Arc::new),
            trusted,
            tls,
            log_format: options.log_format,
            quotas: options.quotas,
            maintenance: options.maintenance.clone(),
            metrics: Metrics::default(),
        });
        let maintenance = if options.maintenance.enabled {
            let runtime = Arc::clone(&runtime);
            let flag = Arc::clone(&stop);
            let settings = options.maintenance.clone();
            Some(thread::spawn(move || {
                maintenance_loop(runtime, &flag, &settings)
            }))
        } else {
            None
        };
        let handle = thread::spawn(move || {
            let mut last_sweep = Instant::now();
            while !flag.load(Ordering::Relaxed) {
                if last_sweep.elapsed() >= Duration::from_secs(60) {
                    let _ = runtime.repositories.prune_partials(&runtime.quotas);
                    last_sweep = Instant::now();
                }
                match listener.accept() {
                    Ok((stream, peer)) => {
                        if flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                        let trusted = runtime.trusted.iter().any(|cidr| cidr.contains(peer.ip()));
                        if let Some(config) = runtime.tls.as_ref() {
                            let Ok(connection) = ServerConnection::new(config.clone()) else {
                                continue;
                            };
                            let mut stream = StreamOwned::new(connection, stream);
                            let _ = handle_connection(&runtime, trusted, true, &mut stream, peer);
                        } else {
                            let _ = handle_connection(&runtime, trusted, false, stream, peer);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => thread::sleep(Duration::from_millis(5)),
                }
            }
        });
        Ok(Self {
            addr,
            stop,
            handle: Some(handle),
            maintenance,
        })
    }

    /// Returns the bound address, including the port when zero was requested.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Returns the flag a signal handler sets to stop accepting.
    #[must_use]
    pub fn shutdown_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.stop)
    }

    /// Serves until stopped.
    pub fn run(mut self) -> Result<(), Error> {
        let handle = self.handle.take().ok_or(Error::Stopped)?;
        handle
            .join()
            .map_err(|_| Error::Io(std::io::Error::other("server thread panicked")))?;
        if let Some(maintenance) = self.maintenance.take() {
            maintenance
                .join()
                .map_err(|_| Error::Io(std::io::Error::other("maintenance thread panicked")))?;
        }
        Ok(())
    }

    /// Stops accepting and waits for the worker to leave.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        if let Some(handle) = self.maintenance.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_connection<S: Read + Write>(
    runtime: &Runtime,
    trusted: bool,
    transport_tls: bool,
    mut stream: S,
    peer: SocketAddr,
) -> Result<(), Error> {
    let request_id = logging::next_request_id();
    let started = Instant::now();
    let remote = peer.to_string();
    let mut reader = BufReader::new(&mut stream);
    let head_bytes = match read_head(&mut reader) {
        Ok(bytes) => bytes,
        Err(error) => {
            drop(reader);
            return Ok(http::write_reply(
                &mut stream,
                error_reply(400, &error.to_string()),
            )?);
        }
    };
    let head = match RequestHead::parse(&head_bytes) {
        Ok(head) => head,
        Err(error) => {
            drop(reader);
            return Ok(http::write_reply(
                &mut stream,
                error_reply(400, &error.to_string()),
            )?);
        }
    };
    let secure = transport_tls
        || (trusted
            && head
                .header("x-forwarded-proto")
                .is_some_and(|value| value.eq_ignore_ascii_case("https")));

    let route = route::parse(&head.target);
    let (repo_label, route_label) = route_labels(&route);
    let mut principal_label = None;
    let reply = match route {
        Ok(Route::Health) => health_reply(),
        Ok(Route::Ready) => ready_reply(&runtime.repositories),
        Ok(Route::Metrics) => metrics_reply(&runtime.metrics),
        Ok(Route::Refs(repo)) => match authorize(runtime.tokens.as_deref(), &head, &repo, secure) {
            Ok(principal) => {
                principal_label = principal.map(|principal| principal.id().to_string());
                match runtime.repositories.get(&repo) {
                    Ok(store) => {
                        let inner = RequestHead {
                            target: "/refs".to_string(),
                            ..head.clone()
                        };
                        match http::route_request(&store, &inner, &mut reader) {
                            Ok(reply) => reply,
                            Err(error) => http::error_reply_for(&error),
                        }
                    }
                    Err(Error::UnknownRepository) => error_reply(404, "unknown repository"),
                    Err(error) => error_reply(500, &error.to_string()),
                }
            }
            Err(error) => auth_error_reply(&error),
        },
        Ok(Route::Object { repo, oid }) => {
            match authorize(runtime.tokens.as_deref(), &head, &repo, secure) {
                Ok(principal) => {
                    principal_label = principal.map(|principal| principal.id().to_string());
                    match runtime.repositories.get(&repo) {
                        Ok(store) => {
                            if let Some(reply) = enforce_quota(&store, &head, &oid, &runtime.quotas)
                            {
                                reply
                            } else {
                                let inner = RequestHead {
                                    target: format!("/objects/{oid}"),
                                    ..head.clone()
                                };
                                match http::route_request(&store, &inner, &mut reader) {
                                    Ok(reply) => reply,
                                    Err(error) => http::error_reply_for(&error),
                                }
                            }
                        }
                        Err(Error::UnknownRepository) => error_reply(404, "unknown repository"),
                        Err(error) => error_reply(500, &error.to_string()),
                    }
                }
                Err(error) => auth_error_reply(&error),
            }
        }
        Err(RouteError::NotFound) => error_reply(404, "not found"),
        Err(RouteError::BadRequest(message)) => error_reply(400, &message),
    };
    drop(reader);
    let status = reply.status();
    let bytes = reply.body_len();
    let duration = started.elapsed();
    let event = Event {
        request_id,
        remote: &remote,
        method: head.method.as_str(),
        route: route_label,
        repo: repo_label.as_deref(),
        principal: principal_label.as_deref(),
        status,
        bytes,
        duration,
    };
    runtime.metrics.record(&event);
    let result = http::write_reply(&mut stream, reply);
    logging::emit(runtime.log_format, &event);
    Ok(result?)
}

fn enforce_quota(
    store: &Store,
    head: &RequestHead,
    oid: &str,
    quotas: &QuotaSection,
) -> Option<http::Reply> {
    if !matches!(head.method, Method::Put | Method::Patch | Method::Post) {
        return None;
    }
    let Ok(oid) = etymon_core::oid::Oid::from_hex(oid) else {
        return None;
    };
    let exists = store.has(oid);
    let declared = declared_size(head);
    if quotas.max_repo_bytes > 0 && !exists {
        let stored = match store.objects().stored_bytes() {
            Ok(stored) => stored,
            Err(error) => return Some(error_reply(500, &error.to_string())),
        };
        if stored.saturating_add(declared.unwrap_or(0)) > quotas.max_repo_bytes {
            return Some(error_reply(507, "repository byte quota exceeded"));
        }
    }
    if quotas.max_repo_objects > 0 && !exists && matches!(head.method, Method::Put | Method::Post) {
        let count = match store.objects().oids() {
            Ok(oids) => oids.len() as u64,
            Err(error) => return Some(error_reply(500, &error.to_string())),
        };
        if count >= quotas.max_repo_objects {
            return Some(error_reply(507, "repository object quota exceeded"));
        }
    }
    if quotas.partial_max_bytes > 0 || quotas.partial_max_count > 0 {
        let partials = match store.partials() {
            Ok(partials) => partials,
            Err(error) => return Some(error_reply(500, &error.to_string())),
        };
        let current = partials
            .iter()
            .find(|partial| partial.oid == oid)
            .map_or(0, |partial| partial.bytes);
        let chunk = head.content_length.unwrap_or(0);
        let count = partials.len() as u64 + if current == 0 && chunk > 0 { 1 } else { 0 };
        let bytes = partials
            .iter()
            .map(|partial| partial.bytes)
            .sum::<u64>()
            .saturating_sub(current)
            .saturating_add(current)
            .saturating_add(chunk);
        if quotas.partial_max_count > 0 && count > quotas.partial_max_count {
            return Some(error_reply(507, "partial upload count quota exceeded"));
        }
        if quotas.partial_max_bytes > 0 && bytes > quotas.partial_max_bytes {
            return Some(error_reply(507, "partial upload byte quota exceeded"));
        }
    }
    None
}

fn declared_size(head: &RequestHead) -> Option<u64> {
    if let Some(total) = head.header("x-total").and_then(|value| value.parse().ok()) {
        return Some(total);
    }
    if let Some(total) = head
        .header("content-range")
        .and_then(|value| value.rsplit_once('/'))
        .and_then(|(_, total)| total.parse().ok())
    {
        return Some(total);
    }
    head.content_length
}

#[derive(Clone, Copy)]
enum Maintenance {
    Gc,
    Repack,
    Backup,
}

fn maintenance_loop(runtime: Arc<Runtime>, stop: &AtomicBool, settings: &MaintenanceSection) {
    let mut next_gc = deadline(settings.gc_interval_seconds);
    let mut next_repack = deadline(settings.repack_interval_seconds);
    let mut next_backup = deadline(settings.backup_interval_seconds);
    while !stop.load(Ordering::Relaxed) {
        thread::sleep(Duration::from_secs(1));
        let now = Instant::now();
        if next_gc.is_some_and(|deadline| now >= deadline) {
            run_maintenance(&runtime, Maintenance::Gc);
            next_gc = deadline(settings.gc_interval_seconds);
        }
        if next_repack.is_some_and(|deadline| now >= deadline) {
            run_maintenance(&runtime, Maintenance::Repack);
            next_repack = deadline(settings.repack_interval_seconds);
        }
        if next_backup.is_some_and(|deadline| now >= deadline) {
            run_maintenance(&runtime, Maintenance::Backup);
            next_backup = deadline(settings.backup_interval_seconds);
        }
    }
}

fn deadline(seconds: u64) -> Option<Instant> {
    (seconds > 0).then(|| Instant::now() + Duration::from_secs(seconds))
}

fn run_maintenance(runtime: &Runtime, task: Maintenance) {
    let root = runtime.repositories.root().join("repos");
    let Ok(entries) = fs::read_dir(&root) else {
        return;
    };
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(name) = RepositoryName::parse(name) else {
            continue;
        };
        let Ok(mut repo) = Repo::open(&entry.path()) else {
            continue;
        };
        let result = match task {
            Maintenance::Gc => gc_repository(&repo),
            Maintenance::Repack => repack_repository(&mut repo),
            Maintenance::Backup => backup_repository(
                &repo,
                &runtime.repositories.root().join("backups"),
                runtime.maintenance.backup_keep,
            ),
        };
        if let Err(error) = result {
            eprintln!(
                "etymon-server: maintenance for {} failed: {error}",
                name.as_str()
            );
        }
    }
}

fn gc_repository(repo: &Repo) -> Result<()> {
    let _guard = repo.lock_gc_exclusive()?;
    let log = Log::open_writer(repo.log_dir())?;
    let roots = etymon_gc::roots(repo, &log)?;
    let roots: Vec<_> = roots.into_iter().collect();
    let report = etymon_gc::collect(repo.objects(), &roots)?;
    if !report.removed.is_empty() {
        eprintln!(
            "etymon-server: collected {} object(s) in {}",
            report.removed.len(),
            repo.root().display()
        );
    }
    Ok(())
}

fn repack_repository(repo: &mut Repo) -> Result<()> {
    let _guard = repo.lock_gc_exclusive()?;
    if repo.header().format < etymon_repo::FORMAT_VERSION {
        repo.set_format(etymon_repo::FORMAT_VERSION)?;
    }
    for oid in repo.objects().oids()? {
        repo.objects().repack(oid)?;
    }
    Ok(())
}

fn backup_repository(repo: &Repo, backups: &Path, keep: u32) -> Result<()> {
    let Some(name) = repo.root().file_name().and_then(|name| name.to_str()) else {
        bail!("repository path has no UTF-8 name");
    };
    let root = backups.join(name);
    fs::create_dir_all(&root)?;
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700))?;
    let stamp = now_millis();
    let mut destination = root.join(format!("{stamp:020}"));
    let mut suffix = 0;
    while destination.exists() {
        suffix += 1;
        destination = root.join(format!("{stamp:020}-{suffix}"));
    }
    let staging = root.join(format!(".tmp-{stamp:020}-{suffix}"));
    if staging.exists() {
        fs::remove_dir_all(&staging)?;
    }
    fs::create_dir_all(&staging)?;
    let result = {
        let _guard = repo.lock_gc_shared()?;
        copy_durable(repo, &staging)
    };
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    fs::rename(&staging, &destination)?;
    prune_backups(&root, keep)?;
    Ok(())
}

const BACKUP_FILES: [&str; 5] = ["repo", "HEAD", "ready", "git", "refs"];
const BACKUP_DIRS: [&str; 5] = ["outbox", "log", "objects", "dicts", "submodules"];

fn copy_durable(repo: &Repo, destination: &Path) -> Result<()> {
    let metadata = Repo::metadata_dir(repo.root());
    let mut files = Vec::new();
    for name in BACKUP_FILES {
        if metadata.join(name).is_file() {
            files.push(PathBuf::from(name));
        }
    }
    for name in BACKUP_DIRS {
        let path = metadata.join(name);
        if path.is_dir() {
            walk(&path, Path::new(name), &mut files)?;
        }
    }
    files.sort();

    let mut entries = Vec::with_capacity(files.len());
    let mut bytes = 0u64;
    for relative in &files {
        let source = metadata.join(relative);
        let target = destination.join("data").join(relative);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let (length, digest) = copy_hashed(&source, &target)?;
        let path = relative
            .to_str()
            .ok_or_else(|| anyhow::anyhow!("backup path is not UTF-8"))?;
        entries.push((path.to_string(), length, digest));
        bytes = bytes.saturating_add(length);
    }
    let mut body = String::new();
    for (path, length, digest) in &entries {
        body.push_str(&format!("{digest}\t{length}\t{path}\n"));
    }
    let digest = blake3::hash(body.as_bytes()).to_hex().to_string();
    let manifest = format!(
        "etymon-server-backup: 1\ncreated: {}\nentries: {}\nbytes: {bytes}\ndigest: {digest}\n\n{body}",
        now_millis(),
        entries.len()
    );
    let manifest_path = destination.join("manifest");
    fs::write(&manifest_path, manifest)?;
    fs::set_permissions(manifest_path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

fn walk(root: &Path, relative: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        let path = relative.join(&name);
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(&entry.path(), &path, files)?;
        } else if kind.is_file() {
            files.push(path);
        }
    }
    Ok(())
}

fn copy_hashed(source: &Path, destination: &Path) -> Result<(u64, String)> {
    let mut input = File::open(source).with_context(|| format!("open {}", source.display()))?;
    let mut output =
        File::create(destination).with_context(|| format!("create {}", destination.display()))?;
    let mut hasher = blake3::Hasher::new();
    let mut length = 0u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
        length += read as u64;
    }
    drop(output);
    fs::set_permissions(destination, fs::Permissions::from_mode(0o600))?;
    Ok((length, hasher.finalize().to_hex().to_string()))
}

fn prune_backups(root: &Path, keep: u32) -> Result<()> {
    if keep == 0 {
        return Ok(());
    }
    let mut backups = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let stamp = name.split('-').next().unwrap_or(name);
        let Ok(stamp) = stamp.parse::<u128>() else {
            continue;
        };
        backups.push((stamp, entry.path()));
    }
    backups.sort_by_key(|(stamp, _)| *stamp);
    while backups.len() > keep as usize {
        let (_, path) = backups.remove(0);
        fs::remove_dir_all(path)?;
    }
    Ok(())
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis())
        .unwrap_or(0)
}

fn route_labels(route: &Result<Route, RouteError>) -> (Option<String>, &'static str) {
    match route {
        Ok(Route::Health) => (None, "health"),
        Ok(Route::Ready) => (None, "ready"),
        Ok(Route::Metrics) => (None, "metrics"),
        Ok(Route::Refs(repo)) => (Some(repo.as_str().to_string()), "refs"),
        Ok(Route::Object { repo, .. }) => (Some(repo.as_str().to_string()), "object"),
        Err(_) => (None, "unknown"),
    }
}

fn authorize(
    tokens: Option<&StaticTokens>,
    head: &RequestHead,
    repo: &RepositoryName,
    secure: bool,
) -> Result<Option<Principal>, AuthError> {
    let Some(tokens) = tokens else {
        return Ok(None);
    };
    let token = head
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(AuthError::Missing)?;
    if !secure {
        return Err(AuthError::Invalid);
    }
    tokens.verify(token, repo, head.method).map(Some)
}

fn auth_error_reply(error: &AuthError) -> http::Reply {
    match error {
        AuthError::Missing | AuthError::Invalid => error_reply(401, "not authorized"),
        AuthError::Forbidden => error_reply(403, "forbidden"),
    }
}

fn health_reply() -> http::Reply {
    http::Reply::new(200, br#"{"ok":true}"#.to_vec())
        .header("content-type", "application/json")
        .header("cache-control", "no-store")
}

fn ready_reply(repositories: &Repositories) -> http::Reply {
    if repositories.ready() {
        http::Reply::new(200, br#"{"ok":true}"#.to_vec())
            .header("content-type", "application/json")
            .header("cache-control", "no-store")
    } else {
        error_reply(503, "data root is not writable")
    }
}

fn metrics_reply(metrics: &Metrics) -> http::Reply {
    http::Reply::new(200, metrics.render().into_bytes())
        .header("content-type", "text/plain; version=0.0.4")
        .header("cache-control", "no-store")
}

fn error_reply(status: u16, message: &str) -> http::Reply {
    http::Reply::new(status, message.as_bytes().to_vec())
        .header("content-type", "text/plain")
        .header("cache-control", "no-store")
}

fn read_head<R: Read>(reader: &mut R) -> Result<Vec<u8>, std::io::Error> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    let mut oversized = false;
    loop {
        if reader.read(&mut byte)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed in the head",
            ));
        }
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            if oversized {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "request head is too large",
                ));
            }
            return Ok(bytes);
        }
        if bytes.len() > MAX_HEAD {
            oversized = true;
            // Consume the rest of the head before replying, so closing the
            // socket does not turn the 400 into a reset that discards it.
            if bytes.len() > MAX_HEAD * 2 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "request head is too large",
                ));
            }
        }
    }
}

/// Reads one HTTP response from a stream.
pub fn read_response<R: Read>(stream: &mut R) -> Result<(u16, Vec<u8>), std::io::Error> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let status = line
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "no status"))?;
    let mut length = 0usize;
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("content-length:") {
            length = value.trim().parse().unwrap_or(0);
        }
    }
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok((status, body))
}

#[cfg(test)]
mod tests {
    use super::*;
    use etymon_core::hash::encode_object;
    use etymon_core::object::ObjectType;
    use std::io::Write;

    fn request(addr: SocketAddr, method: &str, target: &str, body: &[u8]) -> (u16, Vec<u8>) {
        request_with_token(addr, method, target, body, None)
    }

    fn request_with_token(
        addr: SocketAddr,
        method: &str,
        target: &str,
        body: &[u8],
        token: Option<&str>,
    ) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).expect("connect");
        let auth = token
            .map(|token| format!("Authorization: Bearer {token}\r\n"))
            .unwrap_or_default();
        write!(
            stream,
            "{method} {target} HTTP/1.1\r\nHost: test\r\nX-Forwarded-Proto: https\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        )
        .expect("write");
        stream.write_all(body).expect("body");
        read_response(&mut stream).expect("response")
    }

    #[test]
    fn two_repositories_are_isolated() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        let two = RepositoryName::parse("two").expect("two");
        repos.create(&one).expect("one");
        repos.create(&two).expect("two");
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        let addr = server.addr();

        let oid = etymon_core::hash::hash_payload(ObjectType::Blob, b"hello");
        let bytes = encode_object(ObjectType::Blob, b"hello");
        let (status, _) = request(addr, "PUT", &format!("/v1/repos/one/objects/{oid}"), &bytes);
        assert_eq!(status, 201);
        let (status, _) = request(addr, "GET", &format!("/v1/repos/two/objects/{oid}"), &[]);
        assert_eq!(status, 404);
        let (status, _) = request(addr, "GET", &format!("/v1/repos/one/objects/{oid}"), &[]);
        assert_eq!(status, 200);
    }

    #[test]
    fn unknown_and_escaping_repositories_are_refused() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        let (status, _) = request(server.addr(), "GET", "/v1/repos/missing/refs", &[]);
        assert_eq!(status, 404);
        let (status, _) = request(server.addr(), "GET", "/v1/repos/../refs", &[]);
        assert_eq!(status, 400);
    }

    #[test]
    fn tokens_are_bound_to_repository_and_scope() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let tokens = StaticTokens::from_file_value(crate::config::TokenFile {
            token: vec![crate::auth::token_entry(
                "reader",
                "secret",
                vec![one],
                vec![etymon_auth::Scope::Read],
            )],
        })
        .expect("tokens");
        let server = Server::bind_with_options(
            repos,
            "127.0.0.1:0",
            Options {
                tokens: Some(tokens),
                trusted_proxies: vec!["127.0.0.1/32".to_string()],
                ..Options::default()
            },
        )
        .expect("server");
        assert_eq!(
            request(server.addr(), "GET", "/v1/repos/one/refs", &[]).0,
            401
        );
        assert_eq!(
            request_with_token(
                server.addr(),
                "GET",
                "/v1/repos/one/refs",
                &[],
                Some("secret")
            )
            .0,
            200
        );
        assert_eq!(
            request_with_token(
                server.addr(),
                "GET",
                "/v1/repos/other/refs",
                &[],
                Some("secret")
            )
            .0,
            403
        );
        assert_eq!(
            request_with_token(
                server.addr(),
                "PUT",
                "/v1/repos/one/refs",
                b"etymon-refs 1\n",
                Some("secret")
            )
            .0,
            403
        );
    }

    #[test]
    fn health_and_ready_are_available() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        assert_eq!(request(server.addr(), "GET", "/healthz", &[]).0, 200);
        assert_eq!(request(server.addr(), "GET", "/readyz", &[]).0, 200);
    }

    #[test]
    fn oversized_headers_and_bodies_are_refused() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        let addr = server.addr();

        let mut stream = TcpStream::connect(addr).expect("connect");
        write!(
            stream,
            "PUT /v1/repos/one/objects/{} HTTP/1.1\r\nHost: test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            "a".repeat(64),
            64 * 1024 * 1024 + 1
        )
        .expect("write");
        assert_eq!(read_response(&mut stream).expect("response").0, 413);

        let mut stream = TcpStream::connect(addr).expect("connect");
        write!(stream, "GET /healthz HTTP/1.1\r\nHost: test\r\nX-Fill: ").expect("write");
        stream.write_all(&vec![b'a'; 64 * 1024 + 1]).expect("fill");
        stream.write_all(b"\r\n\r\n").expect("end");
        assert_eq!(read_response(&mut stream).expect("response").0, 400);
    }

    #[test]
    fn a_repository_symlink_outside_the_data_root_is_refused() {
        let data = tempfile::tempdir().expect("data");
        let outside = tempfile::tempdir().expect("outside");
        Repo::init(outside.path()).expect("outside repo");
        let repos_dir = data.path().join("repos");
        std::fs::create_dir_all(&repos_dir).expect("repos");
        std::os::unix::fs::symlink(outside.path(), repos_dir.join("evil")).expect("symlink");
        let repos = Repositories::new(data.path());
        let evil = RepositoryName::parse("evil").expect("name");
        assert!(matches!(repos.get(&evil), Err(Error::EscapingRepository)));
    }

    #[test]
    fn metrics_count_requests_without_object_ids() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        let addr = server.addr();
        let oid = etymon_core::hash::hash_payload(ObjectType::Blob, b"metric");
        let bytes = encode_object(ObjectType::Blob, b"metric");
        let (status, _) = request(addr, "PUT", &format!("/v1/repos/one/objects/{oid}"), &bytes);
        assert_eq!(status, 201);
        let (status, body) = request(addr, "GET", "/metrics", &[]);
        assert_eq!(status, 200);
        let text = String::from_utf8(body).expect("utf8");
        assert!(text.contains("etymon_server_requests_total"));
        assert!(text.contains("route=\"object\""));
        assert!(text.contains("repo=\"one\""));
        assert!(!text.contains(&oid.to_hex()));
    }

    #[test]
    fn maintenance_backup_writes_a_verified_manifest() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let repo = Repo::open(&data.path().join("repos/one")).expect("repo");
        let backups = data.path().join("backups");
        backup_repository(&repo, &backups, 2).expect("backup");
        let root = backups.join("one");
        let entry = std::fs::read_dir(&root)
            .expect("backups")
            .next()
            .expect("one backup")
            .expect("entry");
        let manifest = std::fs::read_to_string(entry.path().join("manifest")).expect("manifest");
        let (header, body) = manifest.split_once("\n\n").expect("body");
        assert!(header.contains("etymon-server-backup: 1"));
        let digest = header
            .lines()
            .find_map(|line| line.strip_prefix("digest: "))
            .expect("digest");
        assert_eq!(digest, blake3::hash(body.as_bytes()).to_hex().to_string());
        assert!(entry.path().join("data/repo").is_file());
        assert_eq!(
            std::fs::metadata(&root).expect("root").permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            std::fs::metadata(entry.path().join("manifest"))
                .expect("manifest")
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[test]
    fn object_quotas_are_enforced_before_the_write() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let server = Server::bind_with_options(
            repos,
            "127.0.0.1:0",
            Options {
                quotas: crate::config::QuotaSection {
                    max_repo_objects: 1,
                    ..crate::config::QuotaSection::default()
                },
                ..Options::default()
            },
        )
        .expect("server");
        let first = etymon_core::hash::hash_payload(ObjectType::Blob, b"first");
        let second = etymon_core::hash::hash_payload(ObjectType::Blob, b"second");
        assert_eq!(
            request(
                server.addr(),
                "PUT",
                &format!("/v1/repos/one/objects/{first}"),
                &encode_object(ObjectType::Blob, b"first")
            )
            .0,
            201
        );
        assert_eq!(
            request(
                server.addr(),
                "PUT",
                &format!("/v1/repos/one/objects/{second}"),
                &encode_object(ObjectType::Blob, b"second")
            )
            .0,
            507
        );
    }

    #[test]
    fn shutdown_flag_stops_the_listener() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let server = Server::bind(repos, "127.0.0.1:0").expect("server");
        server.shutdown_flag().store(true, Ordering::Relaxed);
        server.run().expect("shutdown");
    }

    #[test]
    fn tls_accepts_a_token_without_a_proxy() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let tokens = StaticTokens::from_file_value(crate::config::TokenFile {
            token: vec![crate::auth::token_entry(
                "reader",
                "secret",
                vec![one],
                vec![etymon_auth::Scope::Read],
            )],
        })
        .expect("tokens");
        let generated =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
        let cert = data.path().join("cert.pem");
        let key = data.path().join("key.pem");
        std::fs::write(&cert, generated.cert.pem()).expect("cert");
        std::fs::write(&key, generated.key_pair.serialize_pem()).expect("key");
        let server =
            Server::bind_authorized_tls(repos, "127.0.0.1:0", tokens, &cert, &key).expect("server");

        let mut roots = rustls::RootCertStore::empty();
        roots
            .add(rustls::pki_types::CertificateDer::from(
                generated.cert.der().to_vec(),
            ))
            .expect("root");
        let config = rustls::ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        let connection = rustls::ClientConnection::new(
            Arc::new(config),
            rustls::pki_types::ServerName::try_from("localhost").expect("name"),
        )
        .expect("client");
        let tcp = TcpStream::connect(server.addr()).expect("connect");
        let mut stream = StreamOwned::new(connection, tcp);
        write!(
            stream,
            "GET /v1/repos/one/refs HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .expect("write");
        assert_eq!(read_response(&mut stream).expect("response").0, 200);
    }

    #[test]
    fn trusted_proxy_can_mark_plaintext_as_secure() {
        let data = tempfile::tempdir().expect("data");
        let repos = Repositories::new(data.path());
        let one = RepositoryName::parse("one").expect("one");
        repos.create(&one).expect("one");
        let tokens = StaticTokens::from_file_value(crate::config::TokenFile {
            token: vec![crate::auth::token_entry(
                "reader",
                "secret",
                vec![one],
                vec![etymon_auth::Scope::Read],
            )],
        })
        .expect("tokens");
        let server = Server::bind_with_options(
            repos,
            "127.0.0.1:0",
            Options {
                tokens: Some(tokens),
                trusted_proxies: vec!["127.0.0.1/32".to_string()],
                ..Options::default()
            },
        )
        .expect("server");
        let mut stream = TcpStream::connect(server.addr()).expect("connect");
        write!(
            stream,
            "GET /v1/repos/one/refs HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer secret\r\nX-Forwarded-Proto: https\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .expect("write");
        assert_eq!(read_response(&mut stream).expect("response").0, 200);
    }
}
