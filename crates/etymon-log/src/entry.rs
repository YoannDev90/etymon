//! Log entries and their operations.

use etymon_core::header::HeaderBlock;
use etymon_core::oid::Oid;

use crate::{ChangeId, EntryId, Error, validate_ref_name};

/// One operation carried by a log entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Operation {
    /// A change was born from `base`; the zero oid means no base.
    ChangeCreated {
        /// Change identifier.
        change: ChangeId,
        /// Commit the change started from.
        base: Oid,
    },
    /// A change was resolved and sealed into a commit.
    ChangeSealed {
        /// Change identifier.
        change: ChangeId,
        /// Resulting commit.
        commit: Oid,
    },
    /// A ref moved from `old` to `new`; the zero oid means absent.
    RefUpdated {
        /// Full ref name, such as `refs/heads/main`.
        name: String,
        /// Expected current value.
        old: Oid,
        /// New value.
        new: Oid,
    },
    /// A policy value was set or replaced.
    PolicySet {
        /// Policy key, such as `scope.read`.
        key: String,
        /// Policy value.
        value: String,
    },
}

impl Operation {
    /// Rejects an operation whose values would not survive a round trip.
    pub fn validate(&self) -> Result<(), Error> {
        match self {
            Operation::RefUpdated { name, .. } => validate_ref_name(name),
            Operation::PolicySet { key, value } => crate::validate_policy(key, value),
            _ => Ok(()),
        }
    }

    /// Encodes the operation as one line, without the trailing newline.
    #[must_use]
    pub fn encode(&self) -> String {
        match self {
            Operation::ChangeCreated { change, base } => {
                format!("op: change.created change={change} base={base}")
            }
            Operation::ChangeSealed { change, commit } => {
                format!("op: change.sealed change={change} commit={commit}")
            }
            Operation::RefUpdated { name, old, new } => {
                format!("op: ref.updated name={name} old={old} new={new}")
            }
            Operation::PolicySet { key, value } => {
                format!("op: policy.set key={key} value={value}")
            }
        }
    }

    /// Parses one operation line.
    pub fn parse(line: &str) -> Result<Self, Error> {
        let mut parts = line.split(' ');
        if parts.next() != Some("op:") {
            return Err(Error::MalformedOperation(line.to_string()));
        }
        let name = parts
            .next()
            .ok_or_else(|| Error::MalformedOperation(line.to_string()))?;
        let fields: Vec<&str> = parts.collect();

        match name {
            "change.created" => {
                let values = expect(&fields, &["change", "base"], line)?;
                Ok(Operation::ChangeCreated {
                    change: ChangeId::from_hex(values[0])?,
                    base: Oid::from_hex(values[1])?,
                })
            }
            "change.sealed" => {
                let values = expect(&fields, &["change", "commit"], line)?;
                Ok(Operation::ChangeSealed {
                    change: ChangeId::from_hex(values[0])?,
                    commit: Oid::from_hex(values[1])?,
                })
            }
            "ref.updated" => {
                let values = expect(&fields, &["name", "old", "new"], line)?;
                validate_ref_name(values[0])?;
                Ok(Operation::RefUpdated {
                    name: values[0].to_string(),
                    old: Oid::from_hex(values[1])?,
                    new: Oid::from_hex(values[2])?,
                })
            }
            "policy.set" => {
                let values = expect(&fields, &["key", "value"], line)?;
                crate::validate_policy(values[0], values[1])?;
                Ok(Operation::PolicySet {
                    key: values[0].to_string(),
                    value: values[1].to_string(),
                })
            }
            other => Err(Error::UnknownOperation(other.to_string())),
        }
    }
}

fn expect<'a>(fields: &[&'a str], keys: &[&str], line: &str) -> Result<Vec<&'a str>, Error> {
    if fields.len() != keys.len() {
        return Err(Error::MalformedOperation(line.to_string()));
    }
    let mut values = Vec::with_capacity(keys.len());
    for (field, key) in fields.iter().zip(keys) {
        let value = field
            .strip_prefix(key)
            .and_then(|rest| rest.strip_prefix('='))
            .filter(|value| !value.is_empty())
            .ok_or_else(|| Error::MalformedOperation(line.to_string()))?;
        values.push(value);
    }
    Ok(values)
}

/// One entry of the operation log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    /// Hash of the previous entry's canonical bytes; `None` when the entry was
    /// written before entries were chained, or right after a version 1 snapshot.
    pub previous: Option<Oid>,
    /// Entry identifier.
    pub id: EntryId,
    /// Principal that produced the entry.
    pub actor: String,
    /// Leader epoch.
    pub epoch: u64,
    /// Sequence number, starting at 1.
    pub sequence: u64,
    /// Unix time in seconds.
    pub time: i64,
    /// Operations, applied in order and atomically.
    pub operations: Vec<Operation>,
}

impl Entry {
    /// Encodes the entry: a header block, a blank line, then one line per operation.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        match self.previous {
            Some(previous) => {
                block.push("entry", "2")?;
                block.push("previous", previous.to_hex())?;
            }
            None => block.push("entry", "1")?,
        }
        block.push("id", self.id.to_hex())?;
        block.push("actor", self.actor.clone())?;
        block.push("epoch", self.epoch.to_string())?;
        block.push("sequence", self.sequence.to_string())?;
        block.push("time", self.time.to_string())?;

        let mut out = block.encode();
        out.push(b'\n');
        for operation in &self.operations {
            operation.validate()?;
            out.extend_from_slice(operation.encode().as_bytes());
            out.push(b'\n');
        }
        Ok(out)
    }

    /// Returns the BLAKE3 of the entry's canonical bytes: the link the next entry
    /// carries, and what a snapshot anchors to.
    pub fn hash(&self) -> Result<Oid, Error> {
        Ok(Oid::from_bytes(*blake3::hash(&self.encode()?).as_bytes()))
    }

    /// Decodes an entry, rejecting anything unknown or malformed.
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;

        let previous = match block.get("entry") {
            Some("1") => None,
            Some("2") => Some(Oid::from_hex(
                block
                    .get("previous")
                    .ok_or(Error::MissingField("previous"))?,
            )?),
            other => {
                return Err(Error::UnsupportedEntryVersion(
                    other.unwrap_or("").to_string(),
                ));
            }
        };

        let id = ChangeId::from_hex(block.get("id").ok_or(Error::MissingField("id"))?)?;
        let actor = block
            .get("actor")
            .ok_or(Error::MissingField("actor"))?
            .to_string();
        let epoch = parse_u64(&block, "epoch")?;
        let sequence = parse_u64(&block, "sequence")?;
        let time = block
            .get("time")
            .ok_or(Error::MissingField("time"))?
            .parse::<i64>()
            .map_err(|_| Error::MissingField("time"))?;

        let mut operations = Vec::new();
        for line in body.split(|&byte| byte == b'\n') {
            if line.is_empty() {
                continue;
            }
            let text = std::str::from_utf8(line).map_err(|_| {
                Error::MalformedOperation(String::from_utf8_lossy(line).into_owned())
            })?;
            operations.push(Operation::parse(text)?);
        }
        if operations.is_empty() {
            return Err(Error::EmptyEntry);
        }

        Ok(Self {
            previous,
            id,
            actor,
            epoch,
            sequence,
            time,
            operations,
        })
    }
}

fn parse_u64(block: &HeaderBlock, key: &'static str) -> Result<u64, Error> {
    block
        .get(key)
        .ok_or(Error::MissingField(key))?
        .parse::<u64>()
        .map_err(|_| Error::MissingField(key))
}
