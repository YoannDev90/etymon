//! TLS for remote daemon clients.
//!
//! The local socket is authenticated by the kernel. A remote peer has no peer
//! credentials, so it must present a bearer token over a TLS connection whose
//! certificate it has pinned. The token is the same one the local path accepts;
//! only the transport differs.

use std::io::BufReader;
use std::net::{TcpListener, ToSocketAddrs};
use std::path::Path;
use std::sync::Arc;

use etymon_auth::Policy;
use etymon_repo::Repo;
use etymon_transport::frame;
use etymon_transport::{Request, Response};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{
    ClientConfig, ClientConnection, RootCertStore, ServerConfig, ServerConnection, StreamOwned,
};

use crate::Error;
use crate::server::Daemon;

/// Serves `repo` over TLS on `addr` until asked to stop.
///
/// Every request must be wrapped in a bearer token: there are no Unix peer
/// credentials on this transport.
pub fn serve_tls(
    repo: &Repo,
    addr: impl ToSocketAddrs,
    certificate: &Path,
    key: &Path,
    policy: Policy,
) -> Result<(), Error> {
    if !policy.has_authority() {
        return Err(Error::Auth(etymon_auth::Error::NotConfigured));
    }
    let config = Arc::new(server_config(certificate, key)?);
    let listener = TcpListener::bind(addr)?;
    let mut daemon = Daemon::open_with_policy(repo, policy)?;
    for incoming in listener.incoming() {
        let stream = incoming?;
        let connection = ServerConnection::new(config.clone())?;
        let mut tls = StreamOwned::new(connection, stream);
        daemon.connection_tls(&mut tls)?;
        if daemon.is_stopping() {
            break;
        }
    }
    Ok(())
}

/// Sends one token-bearing request over TLS and reads the answer.
pub fn call_tls(
    addr: impl ToSocketAddrs,
    server_name: &str,
    root_certificate: &Path,
    token: &str,
    request: &Request,
) -> Result<Response, Error> {
    let config = Arc::new(client_config(root_certificate)?);
    let server_name = ServerName::try_from(server_name.to_string())
        .map_err(|_| Error::TlsConfig(format!("{server_name:?} is not a server name")))?;
    let connection = ClientConnection::new(config, server_name)?;
    let stream = std::net::TcpStream::connect(addr)?;
    let mut tls = StreamOwned::new(connection, stream);
    let payload = Request::Authenticated {
        token: token.to_string(),
        request: Box::new(request.clone()),
    }
    .encode()?;
    frame::write_frame(&mut tls, &payload)?;
    let mut reader = BufReader::new(&mut tls);
    let bytes = frame::read_frame_limit(&mut reader, frame::limit_from_env()?)?;
    Ok(Response::decode(&bytes)?)
}

fn server_config(certificate: &Path, key: &Path) -> Result<ServerConfig, Error> {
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
    use std::net::TcpListener;
    use std::path::PathBuf;
    use std::time::Duration;

    use etymon_auth::{Authority, Principal, Scope};
    use etymon_repo::Repo;

    use super::{call_tls, serve_tls};
    use crate::{Policy, Request, Response};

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

    fn free_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.local_addr().expect("addr").port()
    }

    #[test]
    fn a_remote_client_needs_a_token_over_tls() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = Repo::init(dir.path()).expect("init");
        let root = repo.root().to_path_buf();
        let (certificate, key, _certs) = certificate();
        let authority = Authority::new([21; 32]);
        let policy = Policy::new(etymon_auth::current_uid()).with_authority(authority.clone());
        let port = free_port();
        let addr = format!("127.0.0.1:{port}");
        let server_addr = addr.clone();
        let server_certificate = certificate.clone();
        let server_key = key.clone();
        let handle = std::thread::spawn(move || {
            let repo = Repo::open(&root).expect("open");
            serve_tls(&repo, server_addr, &server_certificate, &server_key, policy).expect("serve");
        });

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs() as i64;
        let admin = authority
            .issue(&Principal::new("remote", [Scope::Admin]), 60, now)
            .expect("token");
        let read = authority
            .issue(&Principal::new("reader", [Scope::Read]), 60, now)
            .expect("token");

        let mut connected = false;
        for _ in 0..200 {
            if call_tls(&addr, "localhost", &certificate, &read, &Request::Ping).is_ok() {
                connected = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(connected, "the TLS daemon did not start");

        assert_eq!(
            call_tls(&addr, "localhost", &certificate, &read, &Request::Ping).expect("ping"),
            Response::Pong
        );
        assert_eq!(
            call_tls(
                &addr,
                "localhost",
                &certificate,
                &read,
                &Request::Advance { epoch: 2 }
            )
            .expect("advance"),
            Response::Error("not authorized".to_string())
        );
        assert_eq!(
            call_tls(&addr, "localhost", &certificate, &admin, &Request::Shutdown).expect("stop"),
            Response::Bye
        );
        handle.join().expect("server");
    }
}
