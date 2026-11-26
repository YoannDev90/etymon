//! The content-addressed object plane.

use std::net::SocketAddr;
use std::path::PathBuf;

use anyhow::{Context, Result};
use etymon_cas::{Client, Server, Store};

use crate::{CasAction, discover, parse_oid};

pub fn run(action: CasAction) -> Result<()> {
    match action {
        CasAction::Serve { listen, root } => {
            let root = store_root(root)?;
            let addr = parse_server(&listen)?;
            let server = Server::bind(Store::open(root), addr)?;
            println!("serving objects on {}", server.addr());
            server.run()?;
        }
        CasAction::Fetch { oid, server, root } => {
            let oid = parse_oid(&oid)?;
            let client = Client::new(parse_server(&server)?);
            let bytes = client.download(oid)?;
            Store::open(store_root(root)?).put_encoded(oid, &bytes)?;
            println!("{oid}");
        }
        CasAction::Publish { oid, server, root } => {
            let oid = parse_oid(&oid)?;
            let bytes = Store::open(store_root(root)?).get(oid)?;
            Client::new(parse_server(&server)?).put_resumable(oid, &bytes, 8 << 20)?;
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

fn parse_server(value: &str) -> Result<SocketAddr> {
    value
        .parse()
        .with_context(|| format!("{value} is not a host:port address"))
}
