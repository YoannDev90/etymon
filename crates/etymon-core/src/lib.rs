//! # etymon-core
//!
//! Object model, hashing and canonical serialization.
//!
//! The normative specification is `docs/FORMAT.md`. Everything in this crate is
//! written against it, and the encoders reject anything that is not canonical.

/// Commits, tags and identities.
pub mod commit;
/// Encoding and decoding errors.
pub mod error;
/// Object hashing and storage envelope.
pub mod hash;
/// The `key: value` header block shared by commits, tags and log entries.
pub mod header;
pub mod id;
/// The object type tag.
pub mod object;
/// Content-addressed identifiers.
pub mod oid;
/// Annotated tags.
pub mod tag;
/// Directory listings.
pub mod tree;
/// Unsigned LEB128.
pub mod varint;

pub use commit::{Commit, Identity};
pub use error::Error;
pub use hash::{encode_object, hash_payload, verify_object};
pub use header::HeaderBlock;
pub use id::Id128;
pub use object::{Object, ObjectType};
pub use oid::{OID_LEN, Oid};
pub use tag::Tag;
pub use tree::{EntryMode, Tree, TreeEntry};
