use crate::error::Error;
use crate::oid::{OID_LEN, Oid};

/// The kind of a tree entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum EntryMode {
    /// Regular file, mode 0644.
    File = 0,
    /// Executable, mode 0755.
    Executable = 1,
    /// Symbolic link.
    Symlink = 2,
    /// Gitlink, a submodule commit.
    Gitlink = 3,
    /// A directory, pointing at another tree.
    Tree = 4,
}

impl EntryMode {
    /// Parses the mode byte, rejecting reserved values.
    pub fn from_byte(b: u8) -> Result<Self, Error> {
        match b {
            0 => Ok(EntryMode::File),
            1 => Ok(EntryMode::Executable),
            2 => Ok(EntryMode::Symlink),
            3 => Ok(EntryMode::Gitlink),
            4 => Ok(EntryMode::Tree),
            other => Err(Error::UnknownMode(other)),
        }
    }

    /// Returns the mode byte.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        self as u8
    }
}

/// One entry of a tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    /// Entry kind.
    pub mode: EntryMode,
    /// Raw name bytes, unique within the tree.
    pub name: Vec<u8>,
    /// Target object.
    pub oid: Oid,
}

impl TreeEntry {
    /// Builds an entry after checking the name.
    pub fn new(mode: EntryMode, name: impl Into<Vec<u8>>, oid: Oid) -> Result<Self, Error> {
        let name = name.into();
        validate_name(&name)?;
        Ok(TreeEntry { mode, name, oid })
    }
}

/// A directory listing, sorted by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Tree {
    entries: Vec<TreeEntry>,
}

impl Tree {
    /// Builds a tree, sorting the entries and rejecting duplicate names.
    pub fn new(mut entries: Vec<TreeEntry>) -> Result<Self, Error> {
        for entry in &entries {
            validate_name(&entry.name)?;
        }
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        for pair in entries.windows(2) {
            if pair[0].name == pair[1].name {
                return Err(Error::DuplicateEntry(pair[0].name.clone()));
            }
        }
        Ok(Tree { entries })
    }

    /// Returns the entries in sorted order.
    #[must_use]
    pub fn entries(&self) -> &[TreeEntry] {
        &self.entries
    }

    /// Returns true when the tree has no entries.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Encodes the tree payload.
    #[must_use]
    pub fn encode_payload(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for entry in &self.entries {
            out.push(entry.mode.as_byte());
            out.extend_from_slice(&entry.name);
            out.push(0);
            out.extend_from_slice(entry.oid.as_bytes());
        }
        out
    }

    /// Decodes a tree payload, enforcing sorted order and unique names.
    pub fn decode_payload(payload: &[u8]) -> Result<Self, Error> {
        let mut entries: Vec<TreeEntry> = Vec::new();
        let mut pos = 0;
        while pos < payload.len() {
            let mode = EntryMode::from_byte(payload[pos])?;
            pos += 1;
            let nul = payload[pos..]
                .iter()
                .position(|&b| b == 0)
                .ok_or(Error::UnexpectedEof(pos))?;
            let name = payload[pos..pos + nul].to_vec();
            pos += nul + 1;
            if pos + OID_LEN > payload.len() {
                return Err(Error::UnexpectedEof(pos));
            }
            let mut bytes = [0u8; OID_LEN];
            bytes.copy_from_slice(&payload[pos..pos + OID_LEN]);
            pos += OID_LEN;
            validate_name(&name)?;
            entries.push(TreeEntry {
                mode,
                name,
                oid: Oid::from_bytes(bytes),
            });
        }
        for pair in entries.windows(2) {
            if pair[0].name == pair[1].name {
                return Err(Error::DuplicateEntry(pair[0].name.clone()));
            }
            if pair[0].name > pair[1].name {
                return Err(Error::UnsortedTree(
                    pair[0].name.clone(),
                    pair[1].name.clone(),
                ));
            }
        }
        Ok(Tree { entries })
    }
}

fn validate_name(name: &[u8]) -> Result<(), Error> {
    if name.is_empty()
        || name.len() > 255
        || name.contains(&0)
        || name.contains(&b'/')
        || name == b"."
        || name == b".."
    {
        return Err(Error::InvalidName(name.to_vec()));
    }
    Ok(())
}
