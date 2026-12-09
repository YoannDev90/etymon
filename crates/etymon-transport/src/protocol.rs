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
    /// Take an advisory claim on a path prefix.
    Claim {
        /// Normalised path prefix.
        prefix: String,
        /// Who holds it, for reporting.
        holder: String,
        /// Lifetime in seconds.
        ttl: u64,
    },
    /// Give an advisory claim back.
    ReleaseClaim {
        /// Claim token.
        token: String,
    },
    /// List live advisory claims.
    Claims,
    /// Move to a newer leader epoch, invalidating every lease and claim.
    Advance {
        /// The new epoch. It must be greater than the current one.
        epoch: u64,
    },
    /// Ask which leader epoch the daemon is in.
    Epoch,
    /// Ask which Raft node currently leads.
    Leader,
    /// List the Raft cluster's members.
    Members,
    /// Add a node to the Raft cluster as a voter.
    AddNode {
        /// Node id.
        id: u64,
        /// Peer address, as host:port.
        address: String,
    },
    /// Remove a node from the Raft cluster.
    RemoveNode {
        /// Node id.
        id: u64,
    },
    /// Ask which paths moved after a version.
    Dirty {
        /// Version the client's index was written at.
        since: u64,
        /// Tree to ask about: empty for the repository's own directory.
        root: Vec<u8>,
    },
    /// Ask whether a tree is being watched, and from which version.
    Watching {
        /// Tree to ask about: empty for the repository's own directory.
        root: Vec<u8>,
    },
    /// Hand the daemon a fresh set of stamps for the index it owns.
    Record {
        /// The encoded index, without a watcher marker.
        stamps: Vec<u8>,
        /// The watcher instance and version the stamps were taken under.
        watcher: Option<(i64, u64)>,
    },
    /// Write a durable snapshot and compact the log.
    Snapshot,
    /// Stop the daemon.
    Shutdown,
    /// Carry a bearer token and the request it authorizes.
    ///
    /// A local client does not need this: the daemon reads its Unix peer
    /// credentials. A remote client wraps the request so the token is never
    /// confused with a lease token.
    Authenticated {
        /// Signed, short-lived token.
        token: String,
        /// Request the token authorizes.
        request: Box<Request>,
    },
}

/// One Raft cluster member, as reported to clients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Node id.
    pub id: u64,
    /// Peer address, as host:port.
    pub address: String,
    /// Whether the node votes; a learner does not.
    pub voter: bool,
    /// Whether the node is the current leader.
    pub leader: bool,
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

/// One live advisory claim, as reported to clients.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    /// Claimed path prefix.
    pub prefix: String,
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
    /// The claim was granted.
    Claimed {
        /// Token to present when releasing.
        token: String,
        /// Lifetime in seconds.
        ttl: u64,
    },
    /// The claim was given back.
    ClaimReleased,
    /// Live claims.
    Claims(Vec<Claim>),
    /// The daemon moved to a newer epoch.
    Advanced {
        /// The epoch now in force.
        epoch: u64,
    },
    /// The daemon's current epoch.
    Epoch {
        /// The epoch now in force.
        epoch: u64,
    },
    /// The Raft leader, when one is known.
    Leader {
        /// Leader node id.
        id: Option<u64>,
    },
    /// The Raft cluster's members.
    Members(Vec<Member>),
    /// The node joined the cluster.
    NodeAdded {
        /// Node id.
        id: u64,
    },
    /// The node left the cluster.
    NodeRemoved {
        /// Node id.
        id: u64,
    },
    /// The daemon is stopping.
    Bye,
    /// The stamps were written.
    Recorded,
    /// A snapshot was written; the sequence it covers.
    Snapshot {
        /// Application sequence covered by the snapshot.
        sequence: u64,
    },
    /// The watcher's identity and version, and no paths.
    Watching {
        /// When the watch started, in seconds since the epoch.
        started: i64,
        /// The version at the moment of the answer.
        version: u64,
    },
    /// What the watcher has seen.
    Dirty {
        /// When the watch started, in seconds since the epoch.
        started: i64,
        /// Version to record alongside the paths.
        version: u64,
        /// Whether events were lost, in which case the paths mean nothing.
        overflow: bool,
        /// Paths touched after the requested version.
        paths: Vec<Vec<u8>>,
    },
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
            Self::Claim {
                prefix,
                holder,
                ttl,
            } => {
                block.push("request", "claim")?;
                block.push("prefix", prefix.clone())?;
                block.push("holder", holder.clone())?;
                block.push("ttl", ttl.to_string())?;
                Vec::new()
            }
            Self::ReleaseClaim { token } => {
                block.push("request", "release-claim")?;
                block.push("token", token.clone())?;
                Vec::new()
            }
            Self::Claims => {
                block.push("request", "claims")?;
                Vec::new()
            }
            Self::Advance { epoch } => {
                block.push("request", "advance")?;
                block.push("epoch", epoch.to_string())?;
                Vec::new()
            }
            Self::Epoch => {
                block.push("request", "epoch")?;
                Vec::new()
            }
            Self::Leader => {
                block.push("request", "leader")?;
                Vec::new()
            }
            Self::Members => {
                block.push("request", "members")?;
                Vec::new()
            }
            Self::AddNode { id, address } => {
                block.push("request", "add-node")?;
                block.push("id", id.to_string())?;
                block.push("address", address.clone())?;
                Vec::new()
            }
            Self::RemoveNode { id } => {
                block.push("request", "remove-node")?;
                block.push("id", id.to_string())?;
                Vec::new()
            }
            Self::Dirty { since, root } => {
                block.push("request", "dirty")?;
                block.push("since", since.to_string())?;
                root.clone()
            }
            Self::Watching { root } => {
                block.push("request", "watching")?;
                root.clone()
            }
            Self::Record { stamps, watcher } => {
                block.push("request", "record")?;
                if let Some((started, version)) = watcher {
                    block.push("started", started.to_string())?;
                    block.push("version", version.to_string())?;
                }
                stamps.clone()
            }
            Self::Snapshot => {
                block.push("request", "snapshot")?;
                Vec::new()
            }
            Self::Shutdown => {
                block.push("request", "shutdown")?;
                Vec::new()
            }
            Self::Authenticated { token, request } => {
                block.push("request", "authenticated")?;
                block.push("token", token.clone())?;
                request.encode()?
            }
        };

        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes a request, refusing anything it does not recognise.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        Self::decode_at(bytes, 0)
    }

    fn decode_at(bytes: &[u8], depth: usize) -> Result<Self, Error> {
        if depth > 4 {
            return Err(Error::Malformed("request nesting is too deep".to_string()));
        }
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
            "claim" => Self::Claim {
                prefix: required(&block, "prefix")?,
                holder: required(&block, "holder")?,
                ttl: number(&block, "ttl")?,
            },
            "release-claim" => Self::ReleaseClaim {
                token: required(&block, "token")?,
            },
            "claims" => Self::Claims,
            "advance" => Self::Advance {
                epoch: number(&block, "epoch")?,
            },
            "epoch" => Self::Epoch,
            "leader" => Self::Leader,
            "members" => Self::Members,
            "add-node" => Self::AddNode {
                id: number(&block, "id")?,
                address: required(&block, "address")?,
            },
            "remove-node" => Self::RemoveNode {
                id: number(&block, "id")?,
            },
            "dirty" => Self::Dirty {
                since: number(&block, "since")?,
                root: body.to_vec(),
            },
            "watching" => Self::Watching {
                root: body.to_vec(),
            },
            "record" => Self::Record {
                stamps: body.to_vec(),
                watcher: match (block.get("started"), block.get("version")) {
                    (Some(started), Some(_)) => Some((
                        started
                            .parse()
                            .map_err(|_| Error::Malformed("started".to_string()))?,
                        number(&block, "version")?,
                    )),
                    _ => None,
                },
            },
            "snapshot" => Self::Snapshot,
            "shutdown" => Self::Shutdown,
            "authenticated" => Self::Authenticated {
                token: required(&block, "token")?,
                request: Box::new(Self::decode_at(body, depth + 1)?),
            },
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
            Self::Claimed { token, ttl } => {
                block.push("response", "claimed")?;
                block.push("token", token.clone())?;
                block.push("ttl", ttl.to_string())?;
            }
            Self::ClaimReleased => block.push("response", "claim-released")?,
            Self::Claims(claims) => {
                block.push("response", "claims")?;
                for claim in claims {
                    body.extend_from_slice(
                        format!("{}\t{}\t{}\n", claim.prefix, claim.holder, claim.remaining)
                            .as_bytes(),
                    );
                }
            }
            Self::Advanced { epoch } | Self::Epoch { epoch } => {
                let name = if matches!(self, Self::Advanced { .. }) {
                    "advanced"
                } else {
                    "epoch"
                };
                block.push("response", name)?;
                block.push("epoch", epoch.to_string())?;
            }
            Self::Leader { id } => {
                block.push("response", "leader")?;
                if let Some(id) = id {
                    block.push("id", id.to_string())?;
                }
            }
            Self::Members(members) => {
                block.push("response", "members")?;
                for member in members {
                    body.extend_from_slice(
                        format!(
                            "{}\t{}\t{}\t{}\n",
                            member.id,
                            member.address,
                            u8::from(member.voter),
                            u8::from(member.leader)
                        )
                        .as_bytes(),
                    );
                }
            }
            Self::NodeAdded { id } => {
                block.push("response", "node-added")?;
                block.push("id", id.to_string())?;
            }
            Self::NodeRemoved { id } => {
                block.push("response", "node-removed")?;
                block.push("id", id.to_string())?;
            }
            Self::Recorded => block.push("response", "recorded")?,
            Self::Snapshot { sequence } => {
                block.push("response", "snapshot")?;
                block.push("sequence", sequence.to_string())?;
            }
            Self::Watching { started, version } => {
                block.push("response", "watching")?;
                block.push("started", started.to_string())?;
                block.push("version", version.to_string())?;
            }
            Self::Dirty {
                started,
                version,
                overflow,
                paths,
            } => {
                block.push("response", "dirty")?;
                block.push("started", started.to_string())?;
                block.push("version", version.to_string())?;
                block.push("overflow", overflow.to_string())?;
                varint(&mut body, paths.len() as u64);
                for path in paths {
                    varint(&mut body, path.len() as u64);
                    body.extend_from_slice(path);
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
            "claimed" => Self::Claimed {
                token: required(&block, "token")?,
                ttl: number(&block, "ttl")?,
            },
            "claim-released" => Self::ClaimReleased,
            "claims" => {
                let text = std::str::from_utf8(body)
                    .map_err(|_| Error::Malformed("claims are not text".to_string()))?;
                let mut claims = Vec::new();
                for line in text.lines().filter(|line| !line.is_empty()) {
                    let mut parts = line.split('\t');
                    claims.push(Claim {
                        prefix: parts.next().unwrap_or_default().to_string(),
                        holder: parts.next().unwrap_or_default().to_string(),
                        remaining: parts.next().and_then(|raw| raw.parse().ok()).unwrap_or(0),
                    });
                }
                Self::Claims(claims)
            }
            "advanced" => Self::Advanced {
                epoch: number(&block, "epoch")?,
            },
            "epoch" => Self::Epoch {
                epoch: number(&block, "epoch")?,
            },
            "leader" => Self::Leader {
                id: block
                    .get("id")
                    .map(|raw| raw.parse().map_err(|_| Error::Malformed("id".to_string())))
                    .transpose()?,
            },
            "members" => {
                let text = std::str::from_utf8(body)
                    .map_err(|_| Error::Malformed("members are not text".to_string()))?;
                let mut members = Vec::new();
                for line in text.lines().filter(|line| !line.is_empty()) {
                    let mut parts = line.split('\t');
                    let id = parts
                        .next()
                        .and_then(|raw| raw.parse().ok())
                        .ok_or_else(|| Error::Malformed("member id".to_string()))?;
                    let address = parts.next().unwrap_or_default().to_string();
                    // Older daemons sent only id and address; they listed voters.
                    let voter = parts
                        .next()
                        .and_then(|raw| raw.parse::<u8>().ok())
                        .is_none_or(|value| value != 0);
                    let leader = parts
                        .next()
                        .and_then(|raw| raw.parse::<u8>().ok())
                        .is_some_and(|value| value != 0);
                    members.push(Member {
                        id,
                        address,
                        voter,
                        leader,
                    });
                }
                Self::Members(members)
            }
            "node-added" => Self::NodeAdded {
                id: number(&block, "id")?,
            },
            "node-removed" => Self::NodeRemoved {
                id: number(&block, "id")?,
            },
            "recorded" => Self::Recorded,
            "snapshot" => Self::Snapshot {
                sequence: number(&block, "sequence")?,
            },
            "watching" => Self::Watching {
                started: block
                    .get("started")
                    .and_then(|raw| raw.parse().ok())
                    .ok_or_else(|| Error::Malformed("started".to_string()))?,
                version: number(&block, "version")?,
            },
            "dirty" => {
                let mut reader = Reader { bytes: body };
                let count = reader.varint()?;
                let mut paths = Vec::new();
                for _ in 0..count {
                    let length = usize::try_from(reader.varint()?)
                        .map_err(|_| Error::Malformed("path too long".to_string()))?;
                    paths.push(reader.take(length)?.to_vec());
                }
                Self::Dirty {
                    started: block
                        .get("started")
                        .and_then(|raw| raw.parse().ok())
                        .ok_or_else(|| Error::Malformed("started".to_string()))?,
                    version: number(&block, "version")?,
                    overflow: block.get("overflow") == Some("true"),
                    paths,
                }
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

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

struct Reader<'a> {
    bytes: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, len: usize) -> Result<&'a [u8], Error> {
        if len > self.bytes.len() {
            return Err(Error::Malformed("truncated paths".to_string()));
        }
        let (taken, rest) = self.bytes.split_at(len);
        self.bytes = rest;
        Ok(taken)
    }

    fn varint(&mut self) -> Result<u64, Error> {
        let mut value = 0u64;
        let mut shift = 0;
        loop {
            let (&byte, rest) = self
                .bytes
                .split_first()
                .ok_or_else(|| Error::Malformed("truncated paths".to_string()))?;
            self.bytes = rest;
            if shift > 63 {
                return Err(Error::Malformed("varint too long".to_string()));
            }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
            shift += 7;
        }
    }
}

#[cfg(test)]
mod tests {
    use etymon_core::header::HeaderBlock;

    use super::{Claim, Holder, Member, Request, Response, VERSION};

    #[test]
    fn every_request_and_response_round_trips() {
        let requests = [
            Request::Ping,
            Request::Append {
                token: Some("token".to_string()),
                entry: b"entry".to_vec(),
            },
            Request::Acquire {
                name: "refs/heads/main".to_string(),
                holder: "alice".to_string(),
                ttl: 30,
            },
            Request::Renew {
                token: "token".to_string(),
                ttl: 60,
            },
            Request::Release {
                token: "token".to_string(),
            },
            Request::Holders,
            Request::Claim {
                prefix: "src".to_string(),
                holder: "alice".to_string(),
                ttl: 30,
            },
            Request::ReleaseClaim {
                token: "claim".to_string(),
            },
            Request::Claims,
            Request::Advance { epoch: 2 },
            Request::Epoch,
            Request::Leader,
            Request::Members,
            Request::AddNode {
                id: 3,
                address: "127.0.0.1:7003".to_string(),
            },
            Request::RemoveNode { id: 3 },
            Request::Dirty {
                since: 7,
                root: b"tree".to_vec(),
            },
            Request::Watching {
                root: b"tree".to_vec(),
            },
            Request::Record {
                stamps: b"stamps".to_vec(),
                watcher: Some((12, 34)),
            },
            Request::Snapshot,
            Request::Shutdown,
            Request::Authenticated {
                token: "token".to_string(),
                request: Box::new(Request::Append {
                    token: None,
                    entry: b"entry".to_vec(),
                }),
            },
        ];
        for request in requests {
            let bytes = request.encode().expect("encode");
            assert_eq!(Request::decode(&bytes).expect("decode"), request);
        }

        let responses = [
            Response::Pong,
            Response::Appended,
            Response::Granted {
                token: "token".to_string(),
                ttl: 30,
            },
            Response::Renewed { ttl: 60 },
            Response::Released,
            Response::Holders(vec![Holder {
                name: "refs/heads/main".to_string(),
                holder: "alice".to_string(),
                remaining: 12,
            }]),
            Response::Claimed {
                token: "claim".to_string(),
                ttl: 30,
            },
            Response::ClaimReleased,
            Response::Claims(vec![Claim {
                prefix: "src".to_string(),
                holder: "alice".to_string(),
                remaining: 12,
            }]),
            Response::Advanced { epoch: 2 },
            Response::Epoch { epoch: 2 },
            Response::Members(vec![Member {
                id: 1,
                address: "127.0.0.1:7001".to_string(),
                voter: true,
                leader: true,
            }]),
            Response::NodeAdded { id: 3 },
            Response::NodeRemoved { id: 3 },
            Response::Bye,
            Response::Recorded,
            Response::Snapshot { sequence: 9 },
            Response::Watching {
                started: 1,
                version: 2,
            },
            Response::Dirty {
                started: 1,
                version: 2,
                overflow: false,
                paths: vec![b"src/lib.rs".to_vec(), b"src/main.rs".to_vec()],
            },
            Response::Error("nope".to_string()),
        ];
        for response in responses {
            let bytes = response.encode().expect("encode");
            assert_eq!(Response::decode(&bytes).expect("decode"), response);
        }
    }

    #[test]
    fn members_from_an_older_daemon_default_to_voters() {
        let mut block = HeaderBlock::new();
        block.push("protocol", VERSION).expect("push");
        block.push("response", "members").expect("push");
        let mut bytes = block.encode();
        bytes.push(b'\n');
        bytes.extend_from_slice(b"1\t127.0.0.1:7001\n");
        assert_eq!(
            Response::decode(&bytes).expect("decode"),
            Response::Members(vec![Member {
                id: 1,
                address: "127.0.0.1:7001".to_string(),
                voter: true,
                leader: false,
            }])
        );
    }

    #[test]
    fn another_protocol_version_is_refused() {
        let mut block = HeaderBlock::new();
        block.push("protocol", "2").expect("push");
        block.push("request", "ping").expect("push");
        let mut bytes = block.encode();
        bytes.push(b'\n');
        assert!(matches!(
            Request::decode(&bytes),
            Err(super::Error::UnsupportedVersion(version)) if version == "2"
        ));
        assert_eq!(VERSION, "1");
    }

    #[test]
    fn an_unknown_request_or_response_is_refused() {
        let mut block = HeaderBlock::new();
        block.push("protocol", VERSION).expect("push");
        block.push("request", "teleport").expect("push");
        let mut bytes = block.encode();
        bytes.push(b'\n');
        assert!(matches!(
            Request::decode(&bytes),
            Err(super::Error::Malformed(message)) if message.contains("teleport")
        ));

        let mut block = HeaderBlock::new();
        block.push("protocol", VERSION).expect("push");
        block.push("response", "teleport").expect("push");
        let mut bytes = block.encode();
        bytes.push(b'\n');
        assert!(matches!(
            Response::decode(&bytes),
            Err(super::Error::Malformed(message)) if message.contains("teleport")
        ));
    }
}
