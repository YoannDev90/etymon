//! # etymon-cas
//!
//! Content-addressed store, local and remote.
//!
//! The local [`Store`] verifies every object before it becomes visible. The
//! [`http`] module exposes the same store over a small HTTP object plane:
//! `GET` and `HEAD` for fetching, `PUT` for a complete object, and `PATCH` with
//! `Content-Range` for a resumable upload. The identifier is the `ETag`.

pub mod http;
mod store;

pub use http::{Client, RemoteRefs, Server, UploadStatus};
pub use store::{Error, MAX_CHUNK_SIZE, MAX_OBJECT_SIZE, Store, Upload};
