use crate::commit::Commit;
use crate::error::Error;
use crate::oid::Oid;
use crate::tag::Tag;
use crate::tree::Tree;

/// The four kinds of object in a repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ObjectType {
    /// File content.
    Blob = 1,
    /// A directory listing.
    Tree = 2,
    /// An immutable, clean snapshot.
    Commit = 3,
    /// A named pointer to another object.
    Tag = 4,
}

impl ObjectType {
    /// Parses the type byte. Unknown values are rejected, never guessed.
    pub fn from_byte(b: u8) -> Result<Self, Error> {
        match b {
            1 => Ok(ObjectType::Blob),
            2 => Ok(ObjectType::Tree),
            3 => Ok(ObjectType::Commit),
            4 => Ok(ObjectType::Tag),
            other => Err(Error::UnknownObjectType(other)),
        }
    }

    /// Returns the type byte used in the hash domain and on disk.
    #[must_use]
    pub const fn as_byte(self) -> u8 {
        self as u8
    }

    /// Returns the lowercase name used in text formats.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            ObjectType::Blob => "blob",
            ObjectType::Tree => "tree",
            ObjectType::Commit => "commit",
            ObjectType::Tag => "tag",
        }
    }

    /// Parses the lowercase name used in text formats.
    pub fn from_name(name: &str) -> Result<Self, Error> {
        match name {
            "blob" => Ok(ObjectType::Blob),
            "tree" => Ok(ObjectType::Tree),
            "commit" => Ok(ObjectType::Commit),
            "tag" => Ok(ObjectType::Tag),
            _ => Err(Error::UnknownObjectType(0)),
        }
    }
}

/// A decoded object.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Object {
    /// File content.
    Blob(Vec<u8>),
    /// Directory listing.
    Tree(Tree),
    /// Clean snapshot.
    Commit(Commit),
    /// Annotated tag.
    Tag(Tag),
}

impl Object {
    /// Returns the type of this object.
    #[must_use]
    pub const fn kind(&self) -> ObjectType {
        match self {
            Object::Blob(_) => ObjectType::Blob,
            Object::Tree(_) => ObjectType::Tree,
            Object::Commit(_) => ObjectType::Commit,
            Object::Tag(_) => ObjectType::Tag,
        }
    }

    /// Encodes the payload, without the type and length header.
    pub fn encode_payload(&self) -> Result<Vec<u8>, Error> {
        match self {
            Object::Blob(bytes) => Ok(bytes.clone()),
            Object::Tree(tree) => Ok(tree.encode_payload()),
            Object::Commit(commit) => commit.encode_payload(),
            Object::Tag(tag) => tag.encode_payload(),
        }
    }

    /// Decodes a payload of the given type.
    pub fn decode(kind: ObjectType, payload: &[u8]) -> Result<Self, Error> {
        match kind {
            ObjectType::Blob => Ok(Object::Blob(payload.to_vec())),
            ObjectType::Tree => Ok(Object::Tree(Tree::decode_payload(payload)?)),
            ObjectType::Commit => Ok(Object::Commit(Commit::decode_payload(payload)?)),
            ObjectType::Tag => Ok(Object::Tag(Tag::decode_payload(payload)?)),
        }
    }

    /// Returns the object identifier.
    pub fn oid(&self) -> Result<Oid, Error> {
        Ok(crate::hash::hash_payload(
            self.kind(),
            &self.encode_payload()?,
        ))
    }
}
