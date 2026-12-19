//! The multi-repository HTTP listener.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use etymon_cas::Store;
use etymon_cas::http::{self, RequestHead};
use etymon_repo::Repo;

use crate::auth::{AuthError, StaticTokens};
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
}

/// An HTTP server for several repositories.
pub struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    /// Binds a listener and starts serving `repositories`.
    pub fn bind(repositories: Repositories, addr: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::bind_with_auth(repositories, addr, None)
    }

    /// Binds a listener and requires a static token for every repository route.
    pub fn bind_authorized(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        tokens: StaticTokens,
    ) -> Result<Self, Error> {
        Self::bind_with_auth(repositories, addr, Some(Arc::new(tokens)))
    }

    fn bind_with_auth(
        repositories: Repositories,
        addr: impl ToSocketAddrs,
        tokens: Option<Arc<StaticTokens>>,
    ) -> Result<Self, Error> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let repositories = Arc::new(repositories);
        let tokens_for_thread = tokens;
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                        let _ =
                            handle_connection(&repositories, tokens_for_thread.as_deref(), stream);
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
        })
    }

    /// Returns the bound address, including the port when zero was requested.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Serves until stopped.
    pub fn run(mut self) -> Result<(), Error> {
        let handle = self.handle.take().ok_or(Error::Stopped)?;
        handle
            .join()
            .map_err(|_| Error::Io(std::io::Error::other("server thread panicked")))
    }

    /// Stops accepting and waits for the worker to leave.
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_connection(
    repositories: &Repositories,
    tokens: Option<&StaticTokens>,
    mut stream: TcpStream,
) -> Result<(), Error> {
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

    let reply = match route::parse(&head.target) {
        Ok(Route::Health) => health_reply(),
        Ok(Route::Ready) => ready_reply(repositories),
        Ok(Route::Metrics) => metrics_reply(),
        Ok(Route::Refs(repo)) => {
            if let Err(error) = authorize(tokens, &head, &repo) {
                drop(reader);
                return Ok(http::write_reply(&mut stream, auth_error_reply(&error))?);
            }
            let store = match repositories.get(&repo) {
                Ok(store) => store,
                Err(Error::UnknownRepository) => {
                    drop(reader);
                    return Ok(http::write_reply(
                        &mut stream,
                        error_reply(404, "unknown repository"),
                    )?);
                }
                Err(error) => {
                    drop(reader);
                    return Ok(http::write_reply(
                        &mut stream,
                        error_reply(500, &error.to_string()),
                    )?);
                }
            };
            let inner = RequestHead {
                target: "/refs".to_string(),
                ..head.clone()
            };
            match http::route_request(&store, &inner, &mut reader) {
                Ok(reply) => reply,
                Err(error) => http::error_reply_for(&error),
            }
        }
        Ok(Route::Object { repo, oid }) => {
            if let Err(error) = authorize(tokens, &head, &repo) {
                drop(reader);
                return Ok(http::write_reply(&mut stream, auth_error_reply(&error))?);
            }
            let store = match repositories.get(&repo) {
                Ok(store) => store,
                Err(Error::UnknownRepository) => {
                    drop(reader);
                    return Ok(http::write_reply(
                        &mut stream,
                        error_reply(404, "unknown repository"),
                    )?);
                }
                Err(error) => {
                    drop(reader);
                    return Ok(http::write_reply(
                        &mut stream,
                        error_reply(500, &error.to_string()),
                    )?);
                }
            };
            let inner = RequestHead {
                target: format!("/objects/{oid}"),
                ..head.clone()
            };
            match http::route_request(&store, &inner, &mut reader) {
                Ok(reply) => reply,
                Err(error) => http::error_reply_for(&error),
            }
        }
        Err(RouteError::NotFound) => error_reply(404, "not found"),
        Err(RouteError::BadRequest(message)) => error_reply(400, &message),
    };
    drop(reader);
    Ok(http::write_reply(&mut stream, reply)?)
}

fn authorize(
    tokens: Option<&StaticTokens>,
    head: &RequestHead,
    repo: &RepositoryName,
) -> Result<(), AuthError> {
    let Some(tokens) = tokens else {
        return Ok(());
    };
    let token = head
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(AuthError::Missing)?;
    tokens.verify(token, repo, head.method).map(|_| ())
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

fn metrics_reply() -> http::Reply {
    http::Reply::new(200, b"# etymon server metrics\n".to_vec())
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
    loop {
        if reader.read(&mut byte)? == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "connection closed in the head",
            ));
        }
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return Ok(bytes);
        }
        if bytes.len() > MAX_HEAD {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "request head is too large",
            ));
        }
    }
}

/// Reads one HTTP response from a stream.
pub fn read_response(stream: &mut TcpStream) -> Result<(u16, Vec<u8>), std::io::Error> {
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
            "{method} {target} HTTP/1.1\r\nHost: test\r\n{auth}Content-Length: {}\r\nConnection: close\r\n\r\n",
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
        let server = Server::bind_authorized(repos, "127.0.0.1:0", tokens).expect("server");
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
}
