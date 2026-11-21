use crate::error::Error;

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
