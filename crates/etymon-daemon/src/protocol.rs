//! Requests and responses.
//!
//! Both are a header block followed by a body, the same shape the repository uses
//! for its own files. The body carries the entry for an append and nothing else.

use etymon_core::header::HeaderBlock;

use crate::Error;

/// Protocol version. A peer that speaks another version is refused, never guessed.
pub const VERSION: &str = "1";

/// What a client asks the daemon to do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Check that the daemon is alive.
    Ping,
    /// Append an entry to the log. The daemon assigns its sequence number.
    Append {
        /// Lease token, when the client holds one for the refs it touches.
        token: Option<String>,
        /// Encoded entry.
        entry: Vec<u8>,
    },
    /// Take an exclusive lease on a name.
    Acquire {
        /// Name being leased, usually a ref.
        name: String,
        /// Who holds it, for reporting.
        holder: String,
        /// Lifetime in seconds.
        ttl: u64,
    },
    /// Extend a lease.
    Renew {
        /// Lease token.
        token: String,
        /// New lifetime in seconds.
        ttl: u64,
    },
    /// Give a lease back.
    Release {
        /// Lease token.
        token: String,
    },
    /// List live leases.
    Holders,
    /// Stop the daemon.
    Shutdown,
}

/// One live lease, as reported to clients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    /// Leased name.
    pub name: String,
    /// Who holds it.
    pub holder: String,
    /// Seconds left before it expires on its own.
    pub remaining: u64,
}

/// What the daemon answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Response {
    /// Answer to a ping.
    Pong,
    /// The entry was written.
    Appended,
    /// The lease was granted.
    Granted {
        /// Token to present when appending.
        token: String,
        /// Lifetime in seconds.
        ttl: u64,
    },
    /// The lease was extended.
    Renewed {
        /// Lifetime in seconds.
        ttl: u64,
    },
    /// The lease was given back.
    Released,
    /// Live leases.
    Holders(Vec<Holder>),
    /// The daemon is stopping.
    Bye,
    /// The request was refused.
    Error(String),
}

impl Request {
    /// Encodes the request.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("protocol", VERSION)?;

        let body = match self {
            Self::Ping => {
                block.push("request", "ping")?;
                Vec::new()
            }
            Self::Append { token, entry } => {
                block.push("request", "append")?;
                if let Some(token) = token {
                    block.push("token", token.clone())?;
                }
                entry.clone()
            }
            Self::Acquire { name, holder, ttl } => {
                block.push("request", "acquire")?;
                block.push("name", name.clone())?;
                block.push("holder", holder.clone())?;
                block.push("ttl", ttl.to_string())?;
                Vec::new()
            }
            Self::Renew { token, ttl } => {
                block.push("request", "renew")?;
                block.push("token", token.clone())?;
                block.push("ttl", ttl.to_string())?;
                Vec::new()
            }
            Self::Release { token } => {
                block.push("request", "release")?;
                block.push("token", token.clone())?;
                Vec::new()
            }
            Self::Holders => {
                block.push("request", "holders")?;
                Vec::new()
            }
            Self::Shutdown => {
                block.push("request", "shutdown")?;
                Vec::new()
            }
        };

        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes a request, refusing anything it does not recognise.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        check_version(&block)?;

        let request = block
            .get("request")
            .ok_or(Error::Malformed("request is missing".to_string()))?;

        Ok(match request {
            "ping" => Self::Ping,
            "append" => Self::Append {
                token: block.get("token").map(ToString::to_string),
                entry: body.to_vec(),
            },
            "acquire" => Self::Acquire {
                name: required(&block, "name")?,
                holder: required(&block, "holder")?,
                ttl: number(&block, "ttl")?,
            },
            "renew" => Self::Renew {
                token: required(&block, "token")?,
                ttl: number(&block, "ttl")?,
            },
            "release" => Self::Release {
                token: required(&block, "token")?,
            },
            "holders" => Self::Holders,
            "shutdown" => Self::Shutdown,
            other => return Err(Error::Malformed(format!("unknown request {other:?}"))),
        })
    }
}

impl Response {
    /// Encodes the response.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("protocol", VERSION)?;

        let mut body = Vec::new();
        match self {
            Self::Pong => block.push("response", "pong")?,
            Self::Appended => block.push("response", "appended")?,
            Self::Granted { token, ttl } => {
                block.push("response", "granted")?;
                block.push("token", token.clone())?;
                block.push("ttl", ttl.to_string())?;
            }
            Self::Renewed { ttl } => {
                block.push("response", "renewed")?;
                block.push("ttl", ttl.to_string())?;
            }
            Self::Released => block.push("response", "released")?,
            Self::Holders(holders) => {
                block.push("response", "holders")?;
                for holder in holders {
                    body.extend_from_slice(
                        format!("{}\t{}\t{}\n", holder.name, holder.holder, holder.remaining)
                            .as_bytes(),
                    );
                }
            }
            Self::Bye => block.push("response", "bye")?,
            Self::Error(message) => {
                block.push("response", "error")?;
                body = message.clone().into_bytes();
            }
        }

        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes a response.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        check_version(&block)?;

        let response = block
            .get("response")
            .ok_or(Error::Malformed("response is missing".to_string()))?;

        Ok(match response {
            "pong" => Self::Pong,
            "appended" => Self::Appended,
            "granted" => Self::Granted {
                token: required(&block, "token")?,
                ttl: number(&block, "ttl")?,
            },
            "renewed" => Self::Renewed {
                ttl: number(&block, "ttl")?,
            },
            "released" => Self::Released,
            "holders" => {
                let text = std::str::from_utf8(body)
                    .map_err(|_| Error::Malformed("holders are not text".to_string()))?;
                let mut holders = Vec::new();
                for line in text.lines().filter(|line| !line.is_empty()) {
                    let mut parts = line.split('\t');
                    holders.push(Holder {
                        name: parts.next().unwrap_or_default().to_string(),
                        holder: parts.next().unwrap_or_default().to_string(),
                        remaining: parts.next().and_then(|raw| raw.parse().ok()).unwrap_or(0),
                    });
                }
                Self::Holders(holders)
            }
            "bye" => Self::Bye,
            "error" => Self::Error(String::from_utf8_lossy(body).into_owned()),
            other => {
                return Err(Error::Malformed(format!("unknown response {other:?}")));
            }
        })
    }
}

fn check_version(block: &HeaderBlock) -> Result<(), Error> {
    match block.get("protocol") {
        Some(VERSION) => Ok(()),
        Some(other) => Err(Error::UnsupportedVersion(other.to_string())),
        None => Err(Error::Malformed("protocol version is missing".to_string())),
    }
}

fn required(block: &HeaderBlock, key: &'static str) -> Result<String, Error> {
    block
        .get(key)
        .map(ToString::to_string)
        .ok_or_else(|| Error::Malformed(key.to_string()))
}

fn number(block: &HeaderBlock, key: &'static str) -> Result<u64, Error> {
    block
        .get(key)
        .and_then(|raw| raw.parse().ok())
        .ok_or_else(|| Error::Malformed(key.to_string()))
}
