//! The content-addressed object plane.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use etymon_auth::Authority;
use etymon_cas::{Client, Server, Store};

use crate::credentials;
use crate::remote_url::{RemoteAddress, Scheme};
use crate::{CasAction, discover, parse_oid};

pub fn run(action: CasAction) -> Result<()> {
    match action {
        CasAction::Serve {
            listen,
            root,
            tls_cert,
            tls_key,
        } => {
            let root = store_root(root)?;
            let addr = parse_server(&listen)?;
            let tls = tls_pair(tls_cert, tls_key)?;
            let authority = Authority::from_env()?;
            if authority.is_some() && tls.is_none() {
                anyhow::bail!("ETYMON_AUTH_SECRET requires --tls-cert and --tls-key");
            }
            let store = Store::open(root);
            let server = match (authority, tls) {
                (Some(authority), Some((cert, key))) => {
                    Server::bind_authorized_tls(store, addr, authority, &cert, &key)?
                }
                (None, Some((cert, key))) => Server::bind_tls(store, addr, &cert, &key)?,
                (Some(authority), None) => Server::bind_authorized(store, addr, authority)?,
                (None, None) => Server::bind(store, addr)?,
            };
            println!("serving objects on {}", server.addr());
            server.run()?;
        }
        CasAction::Fetch {
            oid,
            server,
            root,
            tls_ca,
            tls_server_name,
        } => {
            let oid = parse_oid(&oid)?;
            let client = client(parse_server(&server)?, tls_ca, tls_server_name)?;
            let bytes = client.download(oid)?;
            Store::open(store_root(root)?).put_encoded(oid, &bytes)?;
            println!("{oid}");
        }
        CasAction::Publish {
            oid,
            server,
            root,
            tls_ca,
            tls_server_name,
        } => {
            let oid = parse_oid(&oid)?;
            let bytes = Store::open(store_root(root)?).get(oid)?;
            client(parse_server(&server)?, tls_ca, tls_server_name)?.put_resumable(
                oid,
                &bytes,
                8 << 20,
            )?;
            println!("{oid}");
        }
    }
    Ok(())
}

fn store_root(root: Option<PathBuf>) -> Result<PathBuf> {
    match root {
        Some(root) => Ok(root),
        None => Ok(discover()?.root().join(".etymon")),
    }
}

pub(crate) fn remote_client(
    value: &str,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
) -> Result<Client> {
    let remote = RemoteAddress::parse(value)?;
    let addr = remote.socket_addr()?;
    let mut client = match remote.scheme {
        Scheme::Https => match tls_ca {
            Some(ca) => Client::new(addr).with_tls(
                &ca,
                tls_server_name
                    .as_deref()
                    .unwrap_or_else(|| remote.server_name()),
            )?,
            None => Client::new(addr).with_tls_system_roots(
                tls_server_name
                    .as_deref()
                    .unwrap_or_else(|| remote.server_name()),
            )?,
        },
        Scheme::Http => {
            if tls_ca.is_some() {
                anyhow::bail!("--tls-ca requires an https:// remote");
            }
            if tls_server_name.is_some() {
                anyhow::bail!("--tls-server-name requires TLS");
            }
            Client::new(addr)
        }
        Scheme::Plain => match tls_ca {
            Some(ca) => Client::new(addr).with_tls(
                &ca,
                &tls_server_name.unwrap_or_else(|| "localhost".to_string()),
            )?,
            None => {
                if tls_server_name.is_some() {
                    anyhow::bail!("--tls-server-name requires --tls-ca");
                }
                Client::new(addr)
            }
        },
    };
    if let Some(token) = credentials::resolve(&remote)? {
        if !client.uses_tls() {
            anyhow::bail!("a token requires TLS; tokens are never sent in plaintext");
        }
        client = client.with_token(token);
    }
    Ok(client.with_base_path(remote.base))
}

pub(crate) fn client(
    addr: SocketAddr,
    tls_ca: Option<PathBuf>,
    tls_server_name: Option<String>,
) -> Result<Client> {
    let tls = tls_ca.is_some();
    let mut client = match tls_ca {
        Some(ca) => Client::new(addr).with_tls(
            &ca,
            &tls_server_name.unwrap_or_else(|| "localhost".to_string()),
        )?,
        None => {
            if tls_server_name.is_some() {
                anyhow::bail!("--tls-server-name requires --tls-ca");
            }
            Client::new(addr)
        }
    };
    if let Ok(token) = std::env::var("ETYMON_TOKEN") {
        if !tls {
            anyhow::bail!("ETYMON_TOKEN requires --tls-ca; tokens are never sent in plaintext");
        }
        client = client.with_token(token);
    }
    Ok(client)
}

fn tls_pair(
    certificate: Option<PathBuf>,
    key: Option<PathBuf>,
) -> Result<Option<(PathBuf, PathBuf)>> {
    match (certificate, key) {
        (Some(certificate), Some(key)) => Ok(Some((certificate, key))),
        (None, None) => Ok(None),
        _ => anyhow::bail!("--tls-cert and --tls-key must be given together"),
    }
}

pub(crate) fn parse_server(value: &str) -> Result<SocketAddr> {
    value
        .parse()
        .with_context(|| format!("{value} is not a host:port address"))
}
