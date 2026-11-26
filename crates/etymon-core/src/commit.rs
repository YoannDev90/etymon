use crate::error::Error;
use crate::header::HeaderBlock;
use crate::oid::Oid;

/// An author or committer line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Display name.
    pub name: String,
    /// Email address.
    pub email: String,
    /// Seconds since the Unix epoch.
    pub time: i64,
    /// Timezone offset, `+HHMM` or `-HHMM`.
    pub tz: String,
}

impl Identity {
    /// Builds an identity after validation.
    pub fn new(
        name: impl Into<String>,
        email: impl Into<String>,
        time: i64,
        tz: impl Into<String>,
    ) -> Result<Self, Error> {
        let name = name.into();
        let email = email.into();
        let tz = tz.into();
        if name.is_empty()
            || name.trim_end() != name
            || name.contains(['<', '>', '\n', '\r'])
            || email.is_empty()
            || email.trim_end() != email
            || email.contains(['<', '>', '\n', '\r'])
        {
            return Err(Error::InvalidIdentity(format!("{name} <{email}>")));
        }
        if !valid_tz(&tz) {
            return Err(Error::InvalidIdentity(tz));
        }
        Ok(Identity {
            name,
            email,
            time,
            tz,
        })
    }

    /// Parses `Name <email> <time> <tz>`.
    pub fn parse(s: &str) -> Result<Self, Error> {
        let lt = s
            .find('<')
            .ok_or_else(|| Error::InvalidIdentity(s.to_string()))?;
        let gt = s
            .rfind('>')
            .ok_or_else(|| Error::InvalidIdentity(s.to_string()))?;
        if gt < lt {
            return Err(Error::InvalidIdentity(s.to_string()));
        }
        let name = s[..lt].trim_end();
        let email = &s[lt + 1..gt];
        let rest = s[gt + 1..].trim();
        let mut parts = rest.split_whitespace();
        let time = parts
            .next()
            .and_then(|t| t.parse::<i64>().ok())
            .ok_or_else(|| Error::InvalidIdentity(s.to_string()))?;
        let tz = parts
            .next()
            .ok_or_else(|| Error::InvalidIdentity(s.to_string()))?;
        if parts.next().is_some() {
            return Err(Error::InvalidIdentity(s.to_string()));
        }
        Identity::new(name, email, time, tz)
    }

    /// Renders the identity line.
    #[must_use]
    pub fn encode(&self) -> String {
        format!("{} <{}> {} {}", self.name, self.email, self.time, self.tz)
    }
}

fn valid_tz(tz: &str) -> bool {
    let bytes = tz.as_bytes();
    bytes.len() == 5
        && (bytes[0] == b'+' || bytes[0] == b'-')
        && bytes[1..].iter().all(u8::is_ascii_digit)
}

/// An immutable, clean snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    /// Root tree.
    pub tree: Oid,
    /// Parents, in order.
    pub parents: Vec<Oid>,
    /// Author line.
    pub author: Identity,
    /// Committer line.
    pub committer: Identity,
    /// Headers this version does not interpret, preserved verbatim.
    pub extra: Vec<(String, String)>,
    /// Message, byte for byte.
    pub message: Vec<u8>,
}

impl Commit {
    /// Encodes the commit payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("tree", self.tree.to_hex())?;
        for parent in &self.parents {
            block.push("parent", parent.to_hex())?;
        }
        block.push("author", self.author.encode())?;
        block.push("committer", self.committer.encode())?;
        for (key, value) in &self.extra {
            if matches!(key.as_str(), "tree" | "parent" | "author" | "committer") {
                return Err(Error::DuplicateHeader(key.clone()));
            }
            block.push(key.clone(), value.clone())?;
        }
        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&self.message);
        Ok(out)
    }

    /// Decodes a commit payload.
    pub fn decode_payload(payload: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(payload)?;
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = None;
        let mut committer = None;
        let mut extra = Vec::new();
        for (key, value) in block.entries() {
            match key.as_str() {
                "tree" => {
                    if tree.is_some() {
                        return Err(Error::DuplicateHeader(key.clone()));
                    }
                    tree = Some(Oid::from_hex(value)?);
                }
                "parent" => parents.push(Oid::from_hex(value)?),
                "author" => {
                    if author.is_some() {
                        return Err(Error::DuplicateHeader(key.clone()));
                    }
                    author = Some(Identity::parse(value)?);
                }
                "committer" => {
                    if committer.is_some() {
                        return Err(Error::DuplicateHeader(key.clone()));
                    }
                    committer = Some(Identity::parse(value)?);
                }
                _ => extra.push((key.clone(), value.clone())),
            }
        }
        Ok(Commit {
            tree: tree.ok_or(Error::MissingHeader("tree"))?,
            parents,
            author: author.ok_or(Error::MissingHeader("author"))?,
            committer: committer.ok_or(Error::MissingHeader("committer"))?,
            extra,
            message: body.to_vec(),
        })
    }
}
