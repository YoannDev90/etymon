//! The HTTP object plane.
//!
//! One object per URL: `/objects/{oid}`. `GET` and `HEAD` fetch, `PUT` publishes
//! a complete object, and `PATCH` with `Content-Range` publishes a chunk. The
//! identifier is the `ETag`. Every response closes the connection, which keeps
//! the parser small and makes resumption explicit rather than implicit.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use etymon_auth::{Authority, Principal, Scope};
use etymon_core::oid::Oid;
use etymon_storage::atomic_write;
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};

use crate::store::{Error as StoreError, MAX_CHUNK_SIZE, MAX_OBJECT_SIZE, Store, Upload};

/// Largest request head accepted.
const MAX_HEAD: usize = 64 * 1024;

/// Largest HTTP response body accepted by the client.
const MAX_RESPONSE: usize = MAX_OBJECT_SIZE as usize;

/// Largest refs document accepted by either side.
const MAX_REFS: usize = 1 << 20;

/// File, under the store root, that holds the refs a remote advertises.
const REFS_FILE: &str = "refs";

/// Header line of the refs document.
const REFS_HEADER: &str = "etymon-refs 1";

/// Environment variable naming the object-plane request rate limit.
const RATE_LIMIT_ENV: &str = "ETYMON_CAS_RATE_LIMIT";

/// Time allowed for one socket write.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Time allowed for the server to finish and answer a request.
///
/// A `PUT` is acknowledged only after the store flushes the filesystem, which
/// can take longer than a short idle timeout on a shared or loaded disk.
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(300);

/// Errors from the object plane.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A network or file error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// A request or response could not be understood.
    #[error("malformed HTTP: {0}")]
    Malformed(String),
    /// The request body is larger than one request may carry.
    #[error("request body is too large")]
    TooLarge,
    /// The peer answered with an error status.
    #[error("HTTP {status}: {message}")]
    Status {
        /// Status code.
        status: u16,
        /// Response body.
        message: String,
    },
    /// The store refused the object.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// The request did not carry a valid token with the required scope.
    #[error("not authorized")]
    Unauthorized,
    /// TLS setup or handshake failed.
    #[error(transparent)]
    Tls(#[from] rustls::Error),
    /// A certificate or key could not be read.
    #[error(transparent)]
    Pem(#[from] rustls::pki_types::pem::Error),
    /// The TLS configuration is not usable.
    #[error("invalid TLS configuration: {0}")]
    TlsConfig(String),
    /// The object-plane rate limit is not a number.
    #[error("invalid {RATE_LIMIT_ENV}: {0:?}")]
    RateLimit(String),
    /// The principal sent too many requests in its window.
    #[error("rate limit exceeded")]
    RateLimited,
}

/// The refs a remote advertises, with the version they were read at.
///
/// The document is deliberately small and canonical: a header line followed by
/// sorted `<oid> <ref>` lines. The ETag is the BLAKE3 digest of those bytes, and
/// a push must present the ETag it read before it may replace them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRefs {
    /// Full ref names and their targets.
    pub refs: BTreeMap<String, Oid>,
    /// Version of the document this value was read from.
    pub etag: String,
}

impl RemoteRefs {
    /// Builds a value for a document whose ETag is already known.
    #[must_use]
    pub fn new(refs: BTreeMap<String, Oid>, etag: impl Into<String>) -> Self {
        Self {
            refs,
            etag: etag.into(),
        }
    }
}

/// HTTP method understood by the object plane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Fetch an object, or a range of one.
    Get,
    /// Ask whether an object or upload exists.
    Head,
    /// Publish a complete object.
    Put,
    /// Append a chunk to an upload.
    Patch,
    /// Verify and commit a fully received partial upload.
    Post,
}

impl Method {
    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "GET" => Ok(Self::Get),
            "HEAD" => Ok(Self::Head),
            "PUT" => Ok(Self::Put),
            "PATCH" => Ok(Self::Patch),
            "POST" => Ok(Self::Post),
            other => Err(Error::Malformed(format!("unsupported method {other:?}"))),
        }
    }

    /// The wire method name.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Post => "POST",
        }
    }
}

/// A parsed request head, without the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequestHead {
    /// Method.
    pub method: Method,
    /// Request target.
    pub target: String,
    /// Headers, names lowercased.
    pub headers: Vec<(String, String)>,
    /// Declared body length, when present.
    pub content_length: Option<u64>,
    /// Bytes the head occupied, including the final blank line.
    pub head_len: usize,
}

impl RequestHead {
    /// Parses a request head. The body, if any, may follow and is ignored here.
    pub fn parse(bytes: &[u8]) -> Result<Self, Error> {
        parse_request_head(bytes)
    }

    /// Returns a header value, case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// Parses a request head. The body, if any, may follow and is ignored here.
pub fn parse_request_head(bytes: &[u8]) -> Result<RequestHead, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Malformed("head is not UTF-8".to_string()))?;
    let end = text
        .find("\r\n\r\n")
        .ok_or_else(|| Error::Malformed("head is not terminated".to_string()))?;
    let head = &text[..end];
    let mut lines = head.split("\r\n");
    let request = lines
        .next()
        .ok_or_else(|| Error::Malformed("request line is missing".to_string()))?;
    let mut parts = request.split_whitespace();
    let method = Method::parse(
        parts
            .next()
            .ok_or_else(|| Error::Malformed("method is missing".to_string()))?,
    )?;
    let target = parts
        .next()
        .ok_or_else(|| Error::Malformed("target is missing".to_string()))?
        .to_string();
    let version = parts
        .next()
        .ok_or_else(|| Error::Malformed("version is missing".to_string()))?;
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(Error::Malformed(format!("unsupported version {version:?}")));
    }
    if parts.next().is_some() {
        return Err(Error::Malformed(
            "request line has extra fields".to_string(),
        ));
    }
    if !target.starts_with('/') {
        return Err(Error::Malformed("target is not an origin path".to_string()));
    }

    let mut headers = Vec::new();
    for line in lines {
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| Error::Malformed("header has no colon".to_string()))?;
        let name = name.trim();
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(Error::Malformed("invalid header name".to_string()));
        }
        headers.push((name.to_ascii_lowercase(), value.trim().to_string()));
    }

    let mut content_length = None;
    for (name, value) in &headers {
        if name == "transfer-encoding" {
            return Err(Error::Malformed(
                "transfer-encoding is not supported".to_string(),
            ));
        }
        if name == "content-length" {
            if content_length.is_some() {
                return Err(Error::Malformed("content-length is repeated".to_string()));
            }
            content_length = Some(
                value
                    .parse::<u64>()
                    .map_err(|_| Error::Malformed("content-length is not a number".to_string()))?,
            );
        }
    }

    Ok(RequestHead {
        method,
        target,
        headers,
        content_length,
        head_len: end + 4,
    })
}

/// A `Content-Range: bytes start-end/total` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContentRange {
    /// First byte in the chunk, inclusive.
    pub start: u64,
    /// Last byte in the chunk, inclusive.
    pub end: u64,
    /// Complete object length.
    pub total: u64,
}

/// Parses a single `Content-Range` value.
pub fn parse_content_range(value: &str) -> Result<ContentRange, Error> {
    let value = value
        .strip_prefix("bytes ")
        .ok_or_else(|| Error::Malformed("content-range is not bytes".to_string()))?;
    let (range, total) = value
        .split_once('/')
        .ok_or_else(|| Error::Malformed("content-range has no total".to_string()))?;
    let (start, end) = range
        .split_once('-')
        .ok_or_else(|| Error::Malformed("content-range has no end".to_string()))?;
    let start = parse_u64(start, "content-range start")?;
    let end = parse_u64(end, "content-range end")?;
    let total = parse_u64(total, "content-range total")?;
    if total == 0 || end < start || end >= total {
        return Err(Error::Malformed(
            "content-range is out of bounds".to_string(),
        ));
    }
    Ok(ContentRange { start, end, total })
}

/// A `Range: bytes=start-end` or `bytes=start-` value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ByteRange {
    /// First byte, inclusive.
    pub start: u64,
    /// Last byte, inclusive, or the end of the object.
    pub end: Option<u64>,
}

/// Parses a single-range `Range` value. Multi-range requests are refused.
pub fn parse_range(value: &str) -> Result<ByteRange, Error> {
    let value = value
        .strip_prefix("bytes=")
        .ok_or_else(|| Error::Malformed("range is not bytes".to_string()))?;
    if value.contains(',') {
        return Err(Error::Malformed("multi-range is not supported".to_string()));
    }
    let (start, end) = value
        .split_once('-')
        .ok_or_else(|| Error::Malformed("range has no dash".to_string()))?;
    let start = parse_u64(start, "range start")?;
    let end = if end.is_empty() {
        None
    } else {
        Some(parse_u64(end, "range end")?)
    };
    if let Some(end) = end
        && end < start
    {
        return Err(Error::Malformed("range is inverted".to_string()));
    }
    Ok(ByteRange { start, end })
}

fn parse_u64(value: &str, what: &str) -> Result<u64, Error> {
    value
        .parse()
        .map_err(|_| Error::Malformed(format!("{what} is not a number")))
}

/// What the client knows about an object or an interrupted upload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UploadStatus {
    /// No object and no partial upload.
    Missing,
    /// A partial upload exists with this many bytes.
    Partial {
        /// Bytes already accepted.
        received: u64,
    },
    /// The complete object exists.
    Complete {
        /// Object length.
        length: u64,
    },
}

/// An HTTP client for one object plane.
#[derive(Clone)]
pub struct Client {
    addr: SocketAddr,
    token: Option<String>,
    tls: Option<(Arc<ClientConfig>, ServerName<'static>)>,
    base: String,
}

impl fmt::Debug for Client {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Client")
            .field("addr", &self.addr)
            .field("token", &self.token.as_ref().map(|_| ".."))
            .field("tls", &self.tls.is_some())
            .field("base", &self.base)
            .finish()
    }
}

impl Client {
    /// Creates a client for an address.
    #[must_use]
    pub fn new(addr: SocketAddr) -> Self {
        Self {
            addr,
            token: None,
            tls: None,
            base: String::new(),
        }
    }

    /// Requires TLS for every request, pinned to a root certificate.
    pub fn with_tls(mut self, root_certificate: &Path, server_name: &str) -> Result<Self, Error> {
        let server_name = ServerName::try_from(server_name.to_string())
            .map_err(|_| Error::TlsConfig(format!("{server_name:?} is not a server name")))?;
        self.tls = Some((Arc::new(client_config(root_certificate)?), server_name));
        Ok(self)
    }

    /// Adds a short-lived bearer token to every request.
    #[must_use]
    pub fn with_token(mut self, token: impl Into<String>) -> Self {
        self.token = Some(token.into());
        self
    }

    /// Prefixes every request target with a repository base path.
    #[must_use]
    pub fn with_base_path(mut self, base: impl Into<String>) -> Self {
        self.base = base.into().trim_end_matches('/').to_string();
        self
    }

    /// Whether this client uses TLS.
    #[must_use]
    pub fn uses_tls(&self) -> bool {
        self.tls.is_some()
    }

    /// Requires TLS with the platform's webpki roots.
    pub fn with_tls_system_roots(mut self, server_name: &str) -> Result<Self, Error> {
        let server_name = ServerName::try_from(server_name.to_string())
            .map_err(|_| Error::TlsConfig(format!("{server_name:?} is not a server name")))?;
        let mut roots = RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let config = ClientConfig::builder()
            .with_root_certificates(roots)
            .with_no_client_auth();
        self.tls = Some((Arc::new(config), server_name));
        Ok(self)
    }

    /// Reads the refs the remote advertises.
    pub fn refs(&self) -> Result<RemoteRefs, Error> {
        let response = self.request_target(Method::Get, "/refs", &[], &[])?;
        if response.status != 200 {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        if response.body.len() > MAX_REFS {
            return Err(Error::TooLarge);
        }
        let refs = decode_refs(&response.body)?;
        let etag = response
            .header("etag")
            .ok_or_else(|| Error::Malformed("refs answer has no etag".to_string()))?
            .to_string();
        Ok(RemoteRefs { refs, etag })
    }

    /// Replaces the remote refs, provided the remote is still at `if_match`.
    ///
    /// A stale precondition answers `409`, which the caller resolves by reading
    /// the refs again, applying its change to the new value and retrying.
    pub fn put_refs(
        &self,
        refs: &BTreeMap<String, Oid>,
        if_match: &str,
    ) -> Result<RemoteRefs, Error> {
        let body = encode_refs(refs);
        if body.len() > MAX_REFS {
            return Err(Error::TooLarge);
        }
        let response = self.request_target(
            Method::Put,
            "/refs",
            &[("if-match".to_string(), if_match.to_string())],
            &body,
        )?;
        if !matches!(response.status, 200 | 201) {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        let etag = response
            .header("etag")
            .ok_or_else(|| Error::Malformed("refs update has no etag".to_string()))?
            .to_string();
        Ok(RemoteRefs {
            refs: refs.clone(),
            etag,
        })
    }

    /// Returns whether the complete object exists.
    pub fn has(&self, oid: Oid) -> Result<bool, Error> {
        Ok(matches!(self.status(oid)?, UploadStatus::Complete { .. }))
    }

    /// Returns the object or upload status.
    pub fn status(&self, oid: Oid) -> Result<UploadStatus, Error> {
        let response = self.request(Method::Head, oid, &[], &[])?;
        match response.status {
            200 => Ok(UploadStatus::Complete {
                length: response.content_length(),
            }),
            404 => {
                let received = response
                    .header("x-partial-length")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(0);
                Ok(if received == 0 {
                    UploadStatus::Missing
                } else {
                    UploadStatus::Partial { received }
                })
            }
            status => Err(Error::Status {
                status,
                message: response.text(),
            }),
        }
    }

    /// Fetches a complete object and verifies it against `oid`.
    pub fn get(&self, oid: Oid) -> Result<Vec<u8>, Error> {
        let response = self.request(Method::Get, oid, &[], &[])?;
        if response.status != 200 {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        Store::verify(oid, &response.body)?;
        Ok(response.body)
    }

    /// Fetches the bytes from `start` to the end of the object.
    ///
    /// The caller assembles a range and verifies the complete object once all
    /// pieces have arrived; a range alone cannot be checked against the oid.
    pub fn get_from(&self, oid: Oid, start: u64) -> Result<Vec<u8>, Error> {
        let response = self.request(
            Method::Get,
            oid,
            &[("range".to_string(), format!("bytes={start}-"))],
            &[],
        )?;
        if !matches!(response.status, 200 | 206) {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        if response.status == 206 {
            let value = response
                .header("content-range")
                .ok_or_else(|| Error::Malformed("content-range is missing".to_string()))?;
            let range = parse_content_range(value)?;
            if range.start != start || range.end - range.start + 1 != response.body.len() as u64 {
                return Err(Error::Malformed(
                    "range answer does not match the request".to_string(),
                ));
            }
        }
        Ok(response.body)
    }

    /// Fetches a complete object, resuming a dropped transfer from its offset.
    ///
    /// A transient network error is retried a few times; each retry asks for the
    /// suffix from the bytes already received, so a large object does not restart
    /// from zero. The assembled object is verified before it is returned.
    pub fn download(&self, oid: Oid) -> Result<Vec<u8>, Error> {
        let total = match self.status(oid)? {
            UploadStatus::Complete { length } => length,
            UploadStatus::Missing | UploadStatus::Partial { .. } => {
                return Err(Error::Status {
                    status: 404,
                    message: "object is not complete".to_string(),
                });
            }
        };
        if total as usize > MAX_RESPONSE {
            return Err(Error::TooLarge);
        }
        let mut out = Vec::with_capacity(total as usize);
        let mut failures = 0;
        while (out.len() as u64) < total {
            match self.get_from(oid, out.len() as u64) {
                Ok(chunk) => {
                    if chunk.is_empty() {
                        return Err(Error::Malformed("empty range answer".to_string()));
                    }
                    if out.len() as u64 + chunk.len() as u64 > total {
                        return Err(Error::Malformed(
                            "range answer is longer than the object".to_string(),
                        ));
                    }
                    out.extend_from_slice(&chunk);
                }
                Err(Error::Io(_)) if failures < 3 => {
                    failures += 1;
                }
                Err(error) => return Err(error),
            }
        }
        Store::verify(oid, &out)?;
        Ok(out)
    }

    /// Publishes a complete object.
    pub fn put(&self, oid: Oid, bytes: &[u8]) -> Result<(), Error> {
        Store::verify(oid, bytes)?;
        let response = self.request(Method::Put, oid, &[], bytes)?;
        if !matches!(response.status, 200 | 201) {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        Ok(())
    }

    /// Publishes an object in chunks, resuming from what the server already has.
    ///
    /// A network failure leaves the server's partial file intact. Calling this
    /// again asks for the current offset and continues from there; the final
    /// chunk is verified by the server before it becomes visible.
    pub fn put_resumable(
        &self,
        oid: Oid,
        bytes: &[u8],
        chunk_size: usize,
    ) -> Result<UploadStatus, Error> {
        Store::verify(oid, bytes)?;
        if chunk_size == 0 || chunk_size > MAX_CHUNK_SIZE {
            return Err(Error::Malformed("invalid chunk size".to_string()));
        }

        let mut offset = match self.status(oid)? {
            UploadStatus::Complete { length } => {
                return Ok(UploadStatus::Complete { length });
            }
            UploadStatus::Partial { received } => received,
            UploadStatus::Missing => 0,
        };
        if offset > bytes.len() as u64 {
            return Err(Error::Malformed(
                "the server has more bytes than the object".to_string(),
            ));
        }

        loop {
            if offset == bytes.len() as u64 {
                // The partial file may have reached the full length just before
                // a crash, before it was verified. Finalize it without resending.
                self.finalize(oid, bytes.len() as u64)?;
                return Ok(UploadStatus::Complete {
                    length: bytes.len() as u64,
                });
            }
            let start = usize::try_from(offset).map_err(|_| Error::TooLarge)?;
            let end = (start + chunk_size).min(bytes.len());
            let status = self.upload_chunk(oid, bytes.len() as u64, offset, &bytes[start..end])?;
            match status {
                UploadStatus::Complete { length } => return Ok(UploadStatus::Complete { length }),
                UploadStatus::Partial { received } => {
                    if received > bytes.len() as u64 {
                        return Err(Error::Malformed(
                            "the server has more bytes than the object".to_string(),
                        ));
                    }
                    if received == offset {
                        return Err(Error::Malformed("the upload made no progress".to_string()));
                    }
                    offset = received;
                }
                UploadStatus::Missing => {
                    return Err(Error::Malformed("the server lost the upload".to_string()));
                }
            }
        }
    }

    /// Asks the server to verify and commit a fully received partial upload.
    pub fn finalize(&self, oid: Oid, total: u64) -> Result<(), Error> {
        let response = self.request(
            Method::Post,
            oid,
            &[("x-total".to_string(), total.to_string())],
            &[],
        )?;
        if !matches!(response.status, 200 | 201) {
            return Err(Error::Status {
                status: response.status,
                message: response.text(),
            });
        }
        Ok(())
    }

    /// Sends one chunk. A `Partial` answer may be an offset other than the one
    /// this chunk would produce, which is how a lost response is repaired.
    pub fn upload_chunk(
        &self,
        oid: Oid,
        total: u64,
        start: u64,
        chunk: &[u8],
    ) -> Result<UploadStatus, Error> {
        if chunk.is_empty() {
            return Err(Error::Malformed("empty chunk".to_string()));
        }
        let end = start
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| Error::Malformed("chunk overflows".to_string()))?;
        if end > total {
            return Err(Error::Malformed("chunk exceeds the object".to_string()));
        }
        let response = self.request(
            Method::Patch,
            oid,
            &[(
                "content-range".to_string(),
                format!("bytes {}-{}/{}", start, end - 1, total),
            )],
            chunk,
        )?;
        match response.status {
            200 | 201 => Ok(UploadStatus::Complete { length: total }),
            202 => Ok(UploadStatus::Partial {
                received: response
                    .header("x-received")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(end),
            }),
            409 => Ok(UploadStatus::Partial {
                received: response
                    .header("x-expected-offset")
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(start),
            }),
            status => Err(Error::Status {
                status,
                message: response.text(),
            }),
        }
    }

    fn request(
        &self,
        method: Method,
        oid: Oid,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<HttpResponse, Error> {
        self.request_target(method, &format!("/objects/{}", oid.to_hex()), headers, body)
    }

    fn request_target(
        &self,
        method: Method,
        target: &str,
        headers: &[(String, String)],
        body: &[u8],
    ) -> Result<HttpResponse, Error> {
        let mut headers = headers.to_vec();
        if let Some(token) = &self.token {
            headers.push(("authorization".to_string(), format!("Bearer {token}")));
        }
        let tcp = TcpStream::connect(self.addr)?;
        tcp.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
        tcp.set_write_timeout(Some(REQUEST_TIMEOUT))?;
        let mut stream: Box<dyn ReadWrite> = match &self.tls {
            Some((config, server_name)) => {
                let connection = ClientConnection::new(config.clone(), server_name.clone())?;
                Box::new(StreamOwned::new(connection, tcp))
            }
            None => Box::new(tcp),
        };

        let target = if self.base.is_empty() {
            target.to_string()
        } else {
            format!("{}{}", self.base, target)
        };
        write!(
            stream,
            "{} {} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            method.as_str(),
            target,
            self.addr,
            body.len()
        )?;
        for (name, value) in headers {
            write!(stream, "{name}: {value}\r\n")?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(body)?;
        stream.flush()?;

        let mut reader = BufReader::new(stream);
        read_response(&mut reader, !matches!(method, Method::Head))
    }
}

/// A fixed one-second request limit per principal.
struct RateLimit {
    per_second: u32,
    buckets: HashMap<String, (Instant, u32)>,
}

impl RateLimit {
    fn from_env() -> Result<Self, Error> {
        match std::env::var(RATE_LIMIT_ENV) {
            Ok(value) => Self::parse(&value),
            Err(std::env::VarError::NotPresent) => Ok(Self::unlimited()),
            Err(std::env::VarError::NotUnicode(value)) => {
                Err(Error::RateLimit(value.to_string_lossy().into_owned()))
            }
        }
    }

    fn unlimited() -> Self {
        Self {
            per_second: 0,
            buckets: HashMap::new(),
        }
    }

    fn parse(value: &str) -> Result<Self, Error> {
        let per_second = value
            .parse::<u32>()
            .map_err(|_| Error::RateLimit(value.to_string()))?;
        Ok(Self {
            per_second,
            buckets: HashMap::new(),
        })
    }

    fn allow(&mut self, principal: &str) -> bool {
        self.allow_at(principal, Instant::now())
    }

    fn allow_at(&mut self, principal: &str, now: Instant) -> bool {
        if self.per_second == 0 {
            return true;
        }
        let bucket = self
            .buckets
            .entry(principal.to_string())
            .or_insert((now, 0));
        if now.duration_since(bucket.0) >= Duration::from_secs(1) {
            *bucket = (now, 0);
        }
        if bucket.1 >= self.per_second {
            return false;
        }
        bucket.1 += 1;
        true
    }
}

/// An HTTP server for one object plane.
pub struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Server {
    /// Binds a listener and starts serving.
    pub fn bind(store: Store, addr: impl ToSocketAddrs) -> Result<Self, Error> {
        Self::bind_with_auth(store, addr, None, None)
    }

    /// Serves a store and requires a bearer token with `read` or `append`
    /// depending on the method. Tokens are only accepted over TLS.
    pub fn bind_authorized(
        store: Store,
        addr: impl ToSocketAddrs,
        authority: Authority,
    ) -> Result<Self, Error> {
        Self::bind_with_auth(store, addr, Some(authority), None)
    }

    /// Serves a store over TLS, without requiring a token.
    pub fn bind_tls(
        store: Store,
        addr: impl ToSocketAddrs,
        certificate: &Path,
        key: &Path,
    ) -> Result<Self, Error> {
        Self::bind_with_auth(
            store,
            addr,
            None,
            Some(Arc::new(server_config(certificate, key)?)),
        )
    }

    /// Serves a store over TLS and requires a bearer token with `read` or
    /// `append` depending on the method.
    pub fn bind_authorized_tls(
        store: Store,
        addr: impl ToSocketAddrs,
        authority: Authority,
        certificate: &Path,
        key: &Path,
    ) -> Result<Self, Error> {
        Self::bind_with_auth(
            store,
            addr,
            Some(authority),
            Some(Arc::new(server_config(certificate, key)?)),
        )
    }

    fn bind_with_auth(
        store: Store,
        addr: impl ToSocketAddrs,
        auth: Option<Authority>,
        tls: Option<Arc<ServerConfig>>,
    ) -> Result<Self, Error> {
        let listener = TcpListener::bind(addr)?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let store = Arc::new(store);
        let auth_for_thread = auth.clone();
        let tls_for_thread = tls.clone();
        let mut rate = RateLimit::from_env()?;
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if flag.load(Ordering::Relaxed) {
                            break;
                        }
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
                        if let Some(config) = tls_for_thread.as_ref() {
                            let Ok(connection) = ServerConnection::new(config.clone()) else {
                                continue;
                            };
                            let mut tls_stream = StreamOwned::new(connection, stream);
                            let _ = handle_connection(
                                &store,
                                auth_for_thread.as_ref(),
                                true,
                                &mut tls_stream,
                                &mut rate,
                            );
                        } else {
                            let _ = handle_connection(
                                &store,
                                auth_for_thread.as_ref(),
                                false,
                                stream,
                                &mut rate,
                            );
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
        })
    }

    /// Returns the bound address, including the port when zero was requested.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Serves until stopped. Intended for the CLI.
    pub fn run(mut self) -> Result<(), Error> {
        let handle = self
            .handle
            .take()
            .ok_or_else(|| Error::Malformed("server already stopped".to_string()))?;
        handle
            .join()
            .map_err(|_| Error::Malformed("server thread panicked".to_string()))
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

struct HttpResponse {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpResponse {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    fn content_length(&self) -> u64 {
        self.header("content-length")
            .and_then(|value| value.parse().ok())
            .unwrap_or(self.body.len() as u64)
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

fn read_response<R: BufRead>(reader: &mut R, body_expected: bool) -> Result<HttpResponse, Error> {
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let mut parts = line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| Error::Malformed("status line is missing".to_string()))?;
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        return Err(Error::Malformed(format!("unsupported version {version:?}")));
    }
    let status = parts
        .next()
        .and_then(|value| value.parse::<u16>().ok())
        .ok_or_else(|| Error::Malformed("status code is missing".to_string()))?;

    let mut headers = Vec::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Err(Error::Malformed(
                "response head is not terminated".to_string(),
            ));
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| Error::Malformed("header has no colon".to_string()))?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        if headers.len() > MAX_HEAD {
            return Err(Error::Malformed("response head is too large".to_string()));
        }
    }

    let mut response = HttpResponse {
        status,
        headers,
        body: Vec::new(),
    };
    if body_expected {
        let length = response.content_length();
        if length as usize > MAX_RESPONSE {
            return Err(Error::TooLarge);
        }
        let mut body = vec![0; length as usize];
        reader.read_exact(&mut body)?;
        response.body = body;
    }
    Ok(response)
}

/// One HTTP reply produced by the object plane.
pub struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    declared_length: Option<u64>,
}

impl Reply {
    /// Builds a reply with a status and a body.
    #[must_use]
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.into(),
            declared_length: None,
        }
    }

    /// The response status.
    #[must_use]
    pub fn status(&self) -> u16 {
        self.status
    }

    /// The number of body bytes.
    #[must_use]
    pub fn body_len(&self) -> usize {
        self.body.len()
    }

    /// Adds one response header.
    #[must_use]
    pub fn header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_string(), value.into()));
        self
    }

    /// Declares a content length that differs from the body length.
    #[must_use]
    pub fn declared(mut self, length: u64) -> Self {
        self.declared_length = Some(length);
        self
    }
}

fn handle_connection<S: Read + Write>(
    store: &Store,
    auth: Option<&Authority>,
    tls: bool,
    mut stream: S,
    rate: &mut RateLimit,
) -> Result<(), Error> {
    let mut reader = BufReader::new(&mut stream);

    let head_bytes = match read_head(&mut reader) {
        Ok(bytes) => bytes,
        Err(error) => {
            drop(reader);
            return write_reply(&mut stream, error_reply(400, &error.to_string()));
        }
    };
    let head = match RequestHead::parse(&head_bytes) {
        Ok(head) => head,
        Err(error) => {
            drop(reader);
            return write_reply(&mut stream, error_reply(400, &error.to_string()));
        }
    };

    let reply = match route(store, auth, tls, &head, &mut reader, rate) {
        Ok(reply) => reply,
        Err(Error::Store(error)) => store_error_reply(&error),
        Err(Error::Unauthorized) => error_reply(401, "not authorized"),
        Err(Error::RateLimited) => error_reply(429, "rate limit exceeded"),
        Err(error) => error_reply(400, &error.to_string()),
    };
    drop(reader);
    write_reply(&mut stream, reply)
}

/// Routes a parsed request against one store, without authentication.
///
/// The multi-repository server parses the repository prefix, rewrites the
/// target to the single-store form and calls this function. Authentication is
/// performed by the caller before this point.
pub fn route_request<R: BufRead>(
    store: &Store,
    head: &RequestHead,
    reader: &mut R,
) -> Result<Reply, Error> {
    let mut rate = RateLimit::unlimited();
    route(store, None, true, head, reader, &mut rate)
}

/// Converts an object-plane error into the reply a server should send.
#[must_use]
pub fn error_reply_for(error: &Error) -> Reply {
    match error {
        Error::Store(error) => store_error_reply(error),
        Error::Unauthorized => error_reply(401, "not authorized"),
        Error::RateLimited => error_reply(429, "rate limit exceeded"),
        Error::TooLarge => error_reply(413, "request body is too large"),
        _ => error_reply(400, &error.to_string()),
    }
}

fn route<R: BufRead>(
    store: &Store,
    auth: Option<&Authority>,
    tls: bool,
    head: &RequestHead,
    reader: &mut R,
    rate: &mut RateLimit,
) -> Result<Reply, Error> {
    let principal = authorize(auth, tls, head)?;
    let key = principal.as_ref().map_or("anonymous", Principal::id);
    if !rate.allow(key) {
        return Err(Error::RateLimited);
    }
    if head.target == "/refs" {
        return route_refs(store, head, reader);
    }
    let oid = oid_from_target(&head.target)?;
    let etag = format!("\"{}\"", oid.to_hex());
    match head.method {
        Method::Get => get(
            store,
            oid,
            head.header("range"),
            head.header("if-none-match"),
            &etag,
        ),
        Method::Head => head_reply(store, oid, head.header("if-none-match"), &etag),
        Method::Put => {
            let body = read_body(reader, head)?;
            store.put_encoded(oid, &body)?;
            Ok(Reply::new(201, Vec::new())
                .header("etag", etag)
                .header("cache-control", "no-store"))
        }
        Method::Post => {
            if head.content_length.unwrap_or(0) != 0 {
                return Err(Error::Malformed(
                    "a finalize request has no body".to_string(),
                ));
            }
            let total = head
                .header("x-total")
                .ok_or_else(|| Error::Malformed("x-total is missing".to_string()))?;
            let total = total
                .parse::<u64>()
                .map_err(|_| Error::Malformed("x-total is not a number".to_string()))?;
            store.finalize(oid, total)?;
            Ok(Reply::new(201, Vec::new())
                .header("etag", etag)
                .header("cache-control", "no-store"))
        }
        Method::Patch => {
            let range = head
                .header("content-range")
                .ok_or_else(|| Error::Malformed("content-range is missing".to_string()))?;
            let range = parse_content_range(range)?;
            let body = read_body(reader, head)?;
            if body.len() as u64 != range.end - range.start + 1 {
                return Err(Error::Malformed(
                    "body length does not match content-range".to_string(),
                ));
            }
            match store.append(oid, range.start, range.total, &body)? {
                Upload::Complete => Ok(Reply::new(201, Vec::new())
                    .header("etag", etag)
                    .header("cache-control", "no-store")),
                Upload::Incomplete { received } => Ok(Reply::new(202, Vec::new())
                    .header("x-received", received.to_string())
                    .header(
                        "content-range",
                        format!("bytes 0-{}/{}", received.saturating_sub(1), range.total),
                    )),
            }
        }
    }
}

fn route_refs<R: BufRead>(
    store: &Store,
    head: &RequestHead,
    reader: &mut R,
) -> Result<Reply, Error> {
    match head.method {
        Method::Get | Method::Head => {
            let current = read_refs(store)?;
            let body = if head.method == Method::Head {
                Vec::new()
            } else {
                encode_refs(&current.refs)
            };
            Ok(Reply::new(200, body)
                .header("etag", current.etag)
                .header("cache-control", "no-store"))
        }
        Method::Put => {
            if head.content_length.unwrap_or(0) > MAX_REFS as u64 {
                return Err(Error::TooLarge);
            }
            let body = read_body(reader, head)?;
            if body.len() > MAX_REFS {
                return Err(Error::TooLarge);
            }
            let refs = decode_refs(&body)?;
            for oid in refs.values() {
                if !store.has(*oid) {
                    return Err(Error::Malformed(format!(
                        "ref target {oid} is not in the store"
                    )));
                }
            }
            let current = read_refs(store)?;
            if let Some(expected) = head.header("if-match")
                && expected != "*"
                && trim_etag(expected) != trim_etag(&current.etag)
            {
                return Ok(Reply::new(409, current.etag.clone().into_bytes())
                    .header("etag", current.etag)
                    .header("cache-control", "no-store"));
            }
            let bytes = encode_refs(&refs);
            let path = refs_path(store);
            atomic_write(&path, &bytes)?;
            let etag = refs_etag(&bytes);
            Ok(Reply::new(201, Vec::new())
                .header("etag", etag)
                .header("cache-control", "no-store"))
        }
        _ => Ok(error_reply(405, "method not allowed on refs")),
    }
}

fn refs_path(store: &Store) -> PathBuf {
    store.root().join(REFS_FILE)
}

fn refs_etag(bytes: &[u8]) -> String {
    format!("\"{}\"", blake3::hash(bytes).to_hex())
}

fn trim_etag(value: &str) -> &str {
    value.trim_matches('"')
}

fn read_refs(store: &Store) -> Result<RemoteRefs, Error> {
    let bytes = match fs::read(refs_path(store)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => encode_refs(&BTreeMap::new()),
        Err(error) => return Err(Error::Io(error)),
    };
    if bytes.len() > MAX_REFS {
        return Err(Error::TooLarge);
    }
    Ok(RemoteRefs {
        refs: decode_refs(&bytes)?,
        etag: refs_etag(&bytes),
    })
}

fn encode_refs(refs: &BTreeMap<String, Oid>) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(REFS_HEADER.as_bytes());
    out.push(b'\n');
    for (name, oid) in refs {
        out.extend_from_slice(oid.to_hex().as_bytes());
        out.push(b' ');
        out.extend_from_slice(name.as_bytes());
        out.push(b'\n');
    }
    out
}

fn decode_refs(bytes: &[u8]) -> Result<BTreeMap<String, Oid>, Error> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Error::Malformed("refs document is not UTF-8".to_string()))?;
    let mut lines = text.split('\n');
    if lines.next() != Some(REFS_HEADER) {
        return Err(Error::Malformed("unknown refs document".to_string()));
    }
    let mut refs = BTreeMap::new();
    let mut previous: Option<String> = None;
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (raw_oid, name) = line
            .split_once(' ')
            .ok_or_else(|| Error::Malformed("ref line has no separator".to_string()))?;
        let oid = Oid::from_hex(raw_oid)
            .map_err(|_| Error::Malformed(format!("invalid ref target {raw_oid:?}")))?;
        if oid.to_hex() != raw_oid {
            return Err(Error::Malformed(format!(
                "non-canonical ref target {raw_oid}"
            )));
        }
        validate_ref_name(name)?;
        if previous.as_deref().is_some_and(|value| value >= name) {
            return Err(Error::Malformed(
                "refs are not sorted and unique".to_string(),
            ));
        }
        previous = Some(name.to_string());
        if refs.insert(name.to_string(), oid).is_some() {
            return Err(Error::Malformed(format!("duplicate ref {name}")));
        }
    }
    Ok(refs)
}

fn validate_ref_name(name: &str) -> Result<(), Error> {
    if !name.starts_with("refs/")
        || name.len() > 1024
        || name.ends_with('/')
        || name.contains("//")
        || name.contains("..")
        || name.contains('\\')
        || name
            .bytes()
            .any(|byte| byte.is_ascii_control() || byte.is_ascii_whitespace())
    {
        return Err(Error::Malformed(format!("invalid ref name {name:?}")));
    }
    for part in name.split('/') {
        if part.is_empty() || part == "." || part == ".." {
            return Err(Error::Malformed(format!("invalid ref name {name:?}")));
        }
    }
    Ok(())
}

fn authorize(
    auth: Option<&Authority>,
    tls: bool,
    head: &RequestHead,
) -> Result<Option<Principal>, Error> {
    let bearer = head.header("authorization").is_some();
    if bearer && !tls {
        return Err(Error::Unauthorized);
    }
    let Some(auth) = auth else {
        return Ok(None);
    };
    let token = head
        .header("authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or(Error::Unauthorized)?;
    let principal = auth
        .verify(token, now_seconds())
        .map_err(|_| Error::Unauthorized)?;
    let scope = match head.method {
        Method::Get | Method::Head => Scope::Read,
        Method::Put | Method::Patch | Method::Post => Scope::Append,
    };
    if principal.has(scope) || principal.is_admin() {
        Ok(Some(principal))
    } else {
        Err(Error::Unauthorized)
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn get(
    store: &Store,
    oid: Oid,
    range: Option<&str>,
    if_none_match: Option<&str>,
    etag: &str,
) -> Result<Reply, Error> {
    if if_none_match.is_some_and(|value| value == etag || value == oid.to_hex()) {
        return Ok(Reply::new(304, Vec::new())
            .header("etag", etag)
            .header("cache-control", "public, max-age=31536000, immutable"));
    }
    let bytes = store.get(oid)?;
    let Some(range) = range else {
        return Ok(Reply::new(200, bytes)
            .header("content-type", "application/octet-stream")
            .header("etag", etag)
            .header("cache-control", "public, max-age=31536000, immutable")
            .header("accept-ranges", "bytes"));
    };

    let range = parse_range(range)?;
    let start = range.start;
    if start >= bytes.len() as u64 {
        return Ok(
            Reply::new(416, Vec::new()).header("content-range", format!("bytes */{}", bytes.len()))
        );
    }
    let last = bytes.len() as u64 - 1;
    let end = range.end.unwrap_or(last).min(last);
    let body = bytes[start as usize..=end as usize].to_vec();
    Ok(Reply::new(206, body)
        .header("content-type", "application/octet-stream")
        .header("etag", etag)
        .header("cache-control", "public, max-age=31536000, immutable")
        .header("accept-ranges", "bytes")
        .header(
            "content-range",
            format!("bytes {start}-{end}/{}", bytes.len()),
        ))
}

fn head_reply(
    store: &Store,
    oid: Oid,
    if_none_match: Option<&str>,
    etag: &str,
) -> Result<Reply, Error> {
    if if_none_match.is_some_and(|value| value == etag || value == oid.to_hex()) {
        return Ok(Reply::new(304, Vec::new())
            .header("etag", etag)
            .header("cache-control", "public, max-age=31536000, immutable"));
    }
    if store.has(oid) {
        let length = store.get(oid)?.len() as u64;
        Ok(Reply::new(200, Vec::new())
            .header("etag", etag)
            .header("cache-control", "public, max-age=31536000, immutable")
            .header("accept-ranges", "bytes")
            .declared(length))
    } else {
        let partial = store.partial_offset(oid)?;
        Ok(Reply::new(404, Vec::new())
            .header("x-partial-length", partial.to_string())
            .header("cache-control", "no-store")
            .declared(0))
    }
}

fn read_head<R: BufRead>(reader: &mut R) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if reader.read(&mut byte)? == 0 {
            return Err(Error::Malformed(
                "connection closed in the head".to_string(),
            ));
        }
        bytes.push(byte[0]);
        if bytes.ends_with(b"\r\n\r\n") {
            return Ok(bytes);
        }
        if bytes.len() > MAX_HEAD {
            return Err(Error::Malformed("request head is too large".to_string()));
        }
    }
}

fn read_body<R: BufRead>(reader: &mut R, head: &RequestHead) -> Result<Vec<u8>, Error> {
    let length = head
        .content_length
        .ok_or_else(|| Error::Malformed("content-length is missing".to_string()))?;
    if length as usize > MAX_CHUNK_SIZE {
        return Err(Error::TooLarge);
    }
    let mut body = vec![0; length as usize];
    reader.read_exact(&mut body)?;
    Ok(body)
}

fn oid_from_target(target: &str) -> Result<Oid, Error> {
    let path = target.split('?').next().unwrap_or(target);
    let hex = path
        .strip_prefix("/objects/")
        .ok_or_else(|| Error::Malformed("target is not an object".to_string()))?;
    if hex.is_empty() || hex.contains('/') {
        return Err(Error::Malformed("target is not an object".to_string()));
    }
    Oid::from_hex(hex).map_err(|_| Error::Malformed("target is not an oid".to_string()))
}

fn store_error_reply(error: &StoreError) -> Reply {
    let (status, body) = match error {
        StoreError::NotFound(_) => (404, error.to_string()),
        StoreError::Mismatch { .. } | StoreError::NonCanonical(_) => (422, error.to_string()),
        StoreError::Core(_) => (422, error.to_string()),
        StoreError::Odb(etymon_odb::Error::Io(_)) => (500, error.to_string()),
        StoreError::Odb(_) => (422, error.to_string()),
        StoreError::TooLarge(_) => (413, error.to_string()),
        StoreError::Offset { .. } => (409, error.to_string()),
        StoreError::InvalidRange => (416, error.to_string()),
        StoreError::Poisoned | StoreError::Io(_) => (500, error.to_string()),
    };
    let mut reply = error_reply(status, &body);
    if let StoreError::Offset { expected, .. } = error {
        reply = reply.header("x-expected-offset", expected.to_string());
    }
    reply
}

fn error_reply(status: u16, message: &str) -> Reply {
    Reply::new(status, message.as_bytes().to_vec())
        .header("content-type", "text/plain")
        .header("cache-control", "no-store")
}

/// Writes a reply to a stream.
pub fn write_reply<W: Write>(stream: &mut W, reply: Reply) -> Result<(), Error> {
    let reason = match reply.status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        206 => "Partial Content",
        304 => "Not Modified",
        400 => "Bad Request",
        404 => "Not Found",
        409 => "Conflict",
        413 => "Payload Too Large",
        401 => "Unauthorized",
        416 => "Range Not Satisfiable",
        422 => "Unprocessable Entity",
        _ => "Internal Server Error",
    };
    write!(stream, "HTTP/1.1 {} {reason}\r\n", reply.status)?;
    for (name, value) in &reply.headers {
        write!(stream, "{name}: {value}\r\n")?;
    }
    let length = reply.declared_length.unwrap_or(reply.body.len() as u64);
    write!(
        stream,
        "content-length: {length}\r\nconnection: close\r\n\r\n"
    )?;
    stream.write_all(&reply.body)?;
    stream.flush()?;
    Ok(())
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// Builds a TLS server configuration from a PEM certificate chain and key.
pub fn server_config(certificate: &Path, key: &Path) -> Result<ServerConfig, Error> {
    let certificates = read_certificates(certificate)?;
    let key = PrivateKeyDer::from_pem_file(key)?;
    Ok(ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(certificates, key)?)
}

fn client_config(root_certificate: &Path) -> Result<ClientConfig, Error> {
    let mut roots = RootCertStore::empty();
    for certificate in read_certificates(root_certificate)? {
        roots
            .add(certificate)
            .map_err(|_| Error::TlsConfig("the root certificate is not usable".to_string()))?;
    }
    Ok(ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth())
}

fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>, Error> {
    Ok(CertificateDer::pem_file_iter(path)?.collect::<Result<Vec<_>, _>>()?)
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::path::PathBuf;

    use etymon_auth::{Authority, Principal, Scope};
    use etymon_core::hash::{encode_object, hash_payload};
    use etymon_core::object::{Object, ObjectType};
    use etymon_core::oid::Oid;

    use super::*;

    fn blob(bytes: &[u8]) -> (Oid, Vec<u8>) {
        let encoded = encode_object(ObjectType::Blob, bytes);
        (hash_payload(ObjectType::Blob, bytes), encoded)
    }

    fn store_with_dictionary(dir: &tempfile::TempDir) -> Store {
        let store = Store::open(dir.path());
        for index in 0..64 {
            store
                .objects()
                .write_object(&Object::Blob(
                    format!("http dictionary sample {index}\n")
                        .repeat(16)
                        .into_bytes(),
                ))
                .expect("sample");
        }
        let (id, dictionary) = store.objects().train_dictionary(2048).expect("train");
        let directory = store.objects().dictionary_dir();
        std::fs::create_dir_all(&directory).expect("dictionary directory");
        std::fs::write(directory.join(format!("{id:08x}.dict")), &dictionary).expect("dictionary");
        std::fs::write(directory.join("current"), format!("{id:08x}\n")).expect("current");
        Store::open(dir.path())
    }

    fn now() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs() as i64
    }

    fn certificate() -> (PathBuf, PathBuf, tempfile::TempDir) {
        let dir = tempfile::tempdir().expect("tempdir");
        let generated =
            rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).expect("certificate");
        let certificate = dir.path().join("cert.pem");
        let key = dir.path().join("key.pem");
        std::fs::write(&certificate, generated.cert.pem()).expect("certificate");
        std::fs::write(&key, generated.key_pair.serialize_pem()).expect("key");
        (certificate, key, dir)
    }

    fn raw(addr: SocketAddr, request: &[u8]) -> (u16, Vec<u8>) {
        let (status, body, _) = raw_with_head(addr, request);
        (status, body)
    }

    fn raw_with_head(addr: SocketAddr, request: &[u8]) -> (u16, Vec<u8>, String) {
        let mut stream = TcpStream::connect(addr).expect("connect");
        stream.write_all(request).expect("write");
        let mut response = Vec::new();
        stream.read_to_end(&mut response).expect("read");
        let split = response
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("head end");
        let head = String::from_utf8_lossy(&response[..split]).into_owned();
        let status = head
            .lines()
            .next()
            .and_then(|line| line.split_whitespace().nth(1))
            .and_then(|value| value.parse().ok())
            .expect("status");
        (status, response[split + 4..].to_vec(), head)
    }

    #[test]
    fn an_object_round_trips_over_http() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"hello over http\n");

        assert_eq!(client.status(oid).expect("status"), UploadStatus::Missing);
        client.put(oid, &bytes).expect("put");
        assert_eq!(
            client.status(oid).expect("status"),
            UploadStatus::Complete {
                length: bytes.len() as u64
            }
        );
        assert!(client.has(oid).expect("has"));
        assert_eq!(client.get(oid).expect("get"), bytes);
        assert_eq!(client.get_from(oid, 6).expect("range"), bytes[6..].to_vec());
        server.shutdown();
    }

    #[test]
    fn an_authorized_server_checks_scopes_before_touching_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let authority = Authority::new([5; 32]);
        let (certificate, key, _certs) = certificate();
        let mut server = Server::bind_authorized_tls(
            Store::open(dir.path()),
            "127.0.0.1:0",
            authority.clone(),
            &certificate,
            &key,
        )
        .expect("bind");
        let (oid, bytes) = blob(b"authorized object\n");
        let anonymous = Client::new(server.addr())
            .with_tls(&certificate, "localhost")
            .expect("tls");
        assert!(matches!(
            anonymous.get(oid),
            Err(Error::Status { status: 401, .. })
        ));

        let reader = Client::new(server.addr())
            .with_tls(&certificate, "localhost")
            .expect("tls")
            .with_token(
                authority
                    .issue(&Principal::new("reader", [Scope::Read]), 60, now())
                    .expect("token"),
            );
        assert!(matches!(
            reader.get(oid),
            Err(Error::Status { status: 404, .. })
        ));

        let writer = Client::new(server.addr())
            .with_tls(&certificate, "localhost")
            .expect("tls")
            .with_token(
                authority
                    .issue(&Principal::new("writer", [Scope::Append]), 60, now())
                    .expect("token"),
            );
        writer.put(oid, &bytes).expect("put");
        assert!(matches!(
            writer.get(oid),
            Err(Error::Status { status: 401, .. })
        ));
        assert_eq!(reader.get(oid).expect("read"), bytes);
        server.shutdown();
    }

    #[test]
    fn a_bearer_token_over_plaintext_is_refused_and_not_cached() {
        let dir = tempfile::tempdir().expect("tempdir");
        let authority = Authority::new([6; 32]);
        let mut server =
            Server::bind_authorized(Store::open(dir.path()), "127.0.0.1:0", authority.clone())
                .expect("bind");
        let token = authority
            .issue(&Principal::new("reader", [Scope::Read]), 60, now())
            .expect("token");
        let (oid, _) = blob(b"plaintext\n");
        let request = format!(
            "GET /objects/{} HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n",
            oid.to_hex()
        );
        let (status, _, head) = raw_with_head(server.addr(), request.as_bytes());
        assert_eq!(status, 401);
        assert!(
            head.to_ascii_lowercase()
                .contains("cache-control: no-store")
        );
        server.shutdown();
    }

    #[test]
    fn immutable_objects_are_cached_and_conditional_get_is_empty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"cacheable\n");
        client.put(oid, &bytes).expect("put");

        let fresh = client.request(Method::Get, oid, &[], &[]).expect("get");
        assert_eq!(fresh.status, 200);
        assert_eq!(
            fresh.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        let etag = fresh.header("etag").expect("etag").to_string();
        assert_eq!(etag, format!("\"{}\"", oid.to_hex()));

        let conditional = client
            .request(
                Method::Get,
                oid,
                &[("if-none-match".to_string(), etag)],
                &[],
            )
            .expect("conditional");
        assert_eq!(conditional.status, 304);
        assert!(conditional.body.is_empty());
        server.shutdown();
    }

    #[test]
    fn a_resumable_upload_survives_a_server_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("cas");
        let (oid, bytes) = blob(b"0123456789abcdef");

        let mut first = Server::bind(Store::open(&root), "127.0.0.1:0").expect("bind");
        let client = Client::new(first.addr());
        assert_eq!(
            client
                .upload_chunk(oid, bytes.len() as u64, 0, &bytes[..5])
                .expect("chunk"),
            UploadStatus::Partial { received: 5 }
        );
        assert_eq!(
            client.status(oid).expect("status"),
            UploadStatus::Partial { received: 5 }
        );
        // A lost response makes the client retry the same chunk. The server
        // reports its offset instead of appending the bytes twice.
        assert_eq!(
            client
                .upload_chunk(oid, bytes.len() as u64, 0, &bytes[..5])
                .expect("retry"),
            UploadStatus::Partial { received: 5 }
        );
        first.shutdown();

        let mut second = Server::bind(Store::open(&root), "127.0.0.1:0").expect("bind");
        let client = Client::new(second.addr());
        assert_eq!(
            client.status(oid).expect("status"),
            UploadStatus::Partial { received: 5 }
        );
        assert_eq!(
            client.put_resumable(oid, &bytes, 4).expect("resume"),
            UploadStatus::Complete {
                length: bytes.len() as u64
            }
        );
        assert_eq!(client.get(oid).expect("get"), bytes);
        second.shutdown();
    }

    #[test]
    fn the_server_refuses_an_object_that_does_not_match_its_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let root = dir.path().join("cas");
        let mut server = Server::bind(Store::open(&root), "127.0.0.1:0").expect("bind");
        let (oid, _) = blob(b"expected\n");
        let (_, wrong) = blob(b"wrong\n");

        let request = format!(
            "PUT /objects/{} HTTP/1.1\r\nHost: local\r\nContent-Length: {}\r\n\r\n",
            oid.to_hex(),
            wrong.len()
        );
        let mut body = request.into_bytes();
        body.extend_from_slice(&wrong);
        let (status, _) = raw(server.addr(), &body);
        assert_eq!(status, 422);
        assert!(!Store::open(&root).has(oid));
        server.shutdown();
    }

    #[test]
    fn an_empty_object_can_be_published() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"");
        assert_eq!(
            client.put_resumable(oid, &bytes, 4).expect("put"),
            UploadStatus::Complete {
                length: bytes.len() as u64
            }
        );
        assert_eq!(client.get(oid).expect("get"), bytes);
        server.shutdown();
    }

    #[test]
    fn a_full_partial_is_finalized_without_resending() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"finalize me\n");
        assert_eq!(
            client
                .upload_chunk(oid, bytes.len() as u64 + 1, 0, &bytes)
                .expect("chunk"),
            UploadStatus::Partial {
                received: bytes.len() as u64
            }
        );
        assert_eq!(
            client.put_resumable(oid, &bytes, 4).expect("resume"),
            UploadStatus::Complete {
                length: bytes.len() as u64
            }
        );
        assert_eq!(client.get(oid).expect("get"), bytes);
        server.shutdown();
    }

    #[test]
    fn a_missing_object_is_not_found() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, _) = blob(b"absent\n");
        assert_eq!(client.status(oid).expect("status"), UploadStatus::Missing);
        assert!(matches!(
            client.get(oid),
            Err(Error::Status { status: 404, .. })
        ));
        server.shutdown();
    }

    #[test]
    fn a_range_past_the_end_is_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"short\n");
        client.put(oid, &bytes).expect("put");
        assert!(matches!(
            client.get_from(oid, 100),
            Err(Error::Status { status: 416, .. })
        ));
        server.shutdown();
    }

    #[test]
    fn a_request_head_is_parsed() {
        let (oid, _) = blob(b"head\n");
        let request = format!(
            "PATCH /objects/{} HTTP/1.1\r\nHost: local\r\nContent-Length: 3\r\nContent-Range: bytes 0-2/3\r\n\r\nabc",
            oid.to_hex()
        );
        let head = parse_request_head(request.as_bytes()).expect("head");
        assert_eq!(head.method, Method::Patch);
        assert_eq!(head.content_length, Some(3));
        assert_eq!(head.header("content-range"), Some("bytes 0-2/3"));
        assert_eq!(
            &request.as_bytes()[..head.head_len],
            &request.as_bytes()[..head.head_len]
        );
    }

    #[test]
    fn ranges_are_parsed_strictly() {
        assert_eq!(
            parse_content_range("bytes 1-3/10").expect("content range"),
            ContentRange {
                start: 1,
                end: 3,
                total: 10
            }
        );
        assert!(parse_content_range("bytes 3-1/10").is_err());
        assert!(parse_content_range("bytes 0-10/10").is_err());
        assert_eq!(
            parse_range("bytes=4-").expect("range"),
            ByteRange {
                start: 4,
                end: None
            }
        );
        assert!(parse_range("bytes=4-2").is_err());
        assert!(parse_range("bytes=0-1,3-4").is_err());
    }
    #[test]
    fn refs_round_trip_and_stale_preconditions_are_refused() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let (oid, bytes) = blob(b"tagged\n");
        client.put(oid, &bytes).expect("put");

        let empty = client.refs().expect("empty refs");
        assert!(empty.refs.is_empty());

        let mut refs = std::collections::BTreeMap::new();
        refs.insert("refs/heads/main".to_string(), oid);
        refs.insert("refs/tags/v1".to_string(), oid);
        let updated = client.put_refs(&refs, &empty.etag).expect("put refs");
        assert_eq!(updated.refs, refs);
        assert_eq!(client.refs().expect("read refs").refs, refs);

        let stale = client.put_refs(&refs, &empty.etag);
        assert!(matches!(stale, Err(Error::Status { status: 409, .. })));
        server.shutdown();
    }

    #[test]
    fn a_chunked_object_round_trips_over_http() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut server = Server::bind(Store::open(dir.path()), "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let mut state = 0x9e37_79b9u32;
        let payload: Vec<u8> = (0..(2 << 20))
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state as u8
            })
            .collect();
        let (oid, bytes) = blob(&payload);

        client.put(oid, &bytes).expect("put");
        assert_eq!(client.get(oid).expect("get"), bytes);
        assert_eq!(client.download(oid).expect("download"), bytes);
        assert_eq!(
            client.get_from(oid, 10).expect("range"),
            bytes[10..].to_vec()
        );
        server.shutdown();
    }
    #[test]
    fn a_chunked_dictionary_object_round_trips_over_http() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = store_with_dictionary(&dir);
        let mut server = Server::bind(store, "127.0.0.1:0").expect("bind");
        let client = Client::new(server.addr());
        let payload = b"http dictionary sample text ".repeat(64 * 1024);
        let (oid, bytes) = blob(&payload);

        client.put(oid, &bytes).expect("put");
        assert_eq!(client.get(oid).expect("get"), bytes);
        server.shutdown();
    }
}

#[cfg(test)]
mod rate_tests {
    use std::time::{Duration, Instant};

    use super::RateLimit;

    #[test]
    fn a_rate_limit_is_per_principal_and_refills_after_a_second() {
        let mut rate = RateLimit::parse("2").expect("parse");
        let start = Instant::now();
        assert!(rate.allow_at("agent-a", start));
        assert!(rate.allow_at("agent-a", start));
        assert!(!rate.allow_at("agent-a", start));
        assert!(rate.allow_at("agent-b", start));
        assert!(rate.allow_at("agent-a", start + Duration::from_secs(1)));
    }

    #[test]
    fn zero_is_unlimited_and_a_bad_value_is_refused() {
        let mut rate = RateLimit::parse("0").expect("parse");
        for _ in 0..100 {
            assert!(rate.allow_at("agent", Instant::now()));
        }
        assert!(RateLimit::parse("many").is_err());
    }
}
