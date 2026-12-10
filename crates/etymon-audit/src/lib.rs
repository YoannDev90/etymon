//! Ed25519 checkpoints over the chained operation log.
//!
//! A checkpoint is an ordinary log entry carrying `op: audit.checkpoint`. It
//! signs the state hash at the sequence immediately before the entry, so a
//! writer who recomputes the entry chain after an edit still fails the
//! signature. The next checkpoint's state hash binds the previous signature,
//! and a snapshot carries the last signature forward.

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ed25519_dalek::{Signature as Ed25519Signature, Signer, SigningKey, Verifier, VerifyingKey};
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation, Signature, State};

/// Domain tag of the signed checkpoint message.
pub const DOMAIN: &[u8] = b"etymon.audit.checkpoint.v1";
/// Environment variable naming the checkpoint cadence in entries.
pub const CADENCE_ENV: &str = "ETYMON_AUDIT_CHECKPOINT_ENTRIES";
/// Environment variable naming the operator's secret key file.
pub const KEY_ENV: &str = "ETYMON_AUDIT_KEY";
/// Default secret key path, relative to the repository root.
pub const DEFAULT_KEY: &str = ".etymon/audit.key";
/// Default public key path, relative to the repository root.
pub const DEFAULT_PUBLIC: &str = ".etymon/audit.pub";

/// Errors from the audit layer.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A key or checkpoint file could not be read or written.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// The log refused the checkpoint.
    #[error(transparent)]
    Log(#[from] etymon_log::Error),
    /// A key file or key environment variable is malformed.
    #[error("audit key: {0}")]
    Key(String),
    /// A signature does not verify.
    #[error("audit signature: {0}")]
    Signature(String),
    /// Verification was asked for without a trusted key.
    #[error("no audit key supplied")]
    NoKeys,
}

/// An Ed25519 keypair used to sign checkpoints.
#[derive(Clone)]
pub struct Keypair {
    signing: SigningKey,
}

impl std::fmt::Debug for Keypair {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Keypair")
            .field("public", &hex(&self.public_key()))
            .finish()
    }
}

impl Keypair {
    /// Generates a keypair from 32 bytes read from `/dev/urandom`.
    pub fn generate() -> Result<Self, Error> {
        let mut secret = [0u8; 32];
        fs::File::open("/dev/urandom")?.read_exact(&mut secret)?;
        Ok(Self::from_secret(&secret))
    }

    /// Builds a keypair from a raw 32-byte secret.
    #[must_use]
    pub fn from_secret(secret: &[u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(secret),
        }
    }

    /// Builds a keypair from 64 hex characters.
    pub fn from_secret_hex(text: &str) -> Result<Self, Error> {
        let secret: [u8; 32] = parse_hex(text)
            .ok_or_else(|| Error::Key("the secret key is not 64 hex characters".to_string()))?;
        Ok(Self::from_secret(&secret))
    }

    /// Reads a secret key file written by [`write_keypair`].
    pub fn from_secret_file(path: &Path) -> Result<Self, Error> {
        let text = fs::read_to_string(path)
            .map_err(|error| Error::Key(format!("read {}: {error}", path.display())))?;
        Self::from_secret_hex(text.trim())
    }

    /// Returns the 32-byte Ed25519 public key.
    #[must_use]
    pub fn public_key(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    /// Signs a checkpoint over the state at `sequence`.
    #[must_use]
    pub fn sign_checkpoint(
        &self,
        sequence: u64,
        state: &[u8; 32],
        previous: &[u8; 64],
    ) -> Signature {
        let message = checkpoint_message(sequence, state, previous);
        Signature(self.signing.sign(&message).to_bytes())
    }

    fn secret_bytes(&self) -> [u8; 32] {
        self.signing.to_bytes()
    }
}

/// Builds the canonical bytes a checkpoint signs.
#[must_use]
pub fn checkpoint_message(sequence: u64, state: &[u8; 32], previous: &[u8; 64]) -> Vec<u8> {
    let mut message = Vec::with_capacity(DOMAIN.len() + 8 + 32 + 64);
    message.extend_from_slice(DOMAIN);
    message.extend_from_slice(&sequence.to_le_bytes());
    message.extend_from_slice(state);
    message.extend_from_slice(previous);
    message
}

/// Verifies one checkpoint signature against a public key.
pub fn verify_checkpoint(
    key: &[u8; 32],
    sequence: u64,
    state: &[u8; 32],
    previous: &[u8; 64],
    signature: &[u8; 64],
) -> Result<(), Error> {
    let key = VerifyingKey::from_bytes(key)
        .map_err(|error| Error::Signature(format!("public key: {error}")))?;
    let signature = Ed25519Signature::from_bytes(signature);
    key.verify(&checkpoint_message(sequence, state, previous), &signature)
        .map_err(|error| Error::Signature(error.to_string()))
}

/// Writes a new 0600 secret key and its 32-byte public key beside it.
///
/// The public file is `out` with its extension replaced by `pub`, so
/// `.etymon/audit.key` gets `.etymon/audit.pub`. The secret is 64 hex
/// characters, the same format as `etymon index keygen`.
pub fn write_keypair(out: &Path) -> Result<[u8; 32], Error> {
    let key = Keypair::generate()?;
    let mut secret = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(out)?;
    writeln!(secret, "{}", hex(&key.secret_bytes()))?;
    let public = public_path(out);
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(&public)?;
    file.write_all(&key.public_key())?;
    Ok(key.public_key())
}

/// Returns the public key path that [`write_keypair`] writes beside `secret`.
#[must_use]
pub fn public_path(secret: &Path) -> PathBuf {
    secret.with_extension("pub")
}

/// Reads a 32-byte public key file written by [`write_keypair`].
///
/// A text file is refused: the secret and the public key are both 32 bytes, so
/// accepting hex here would silently trust a secret file as a public key.
pub fn read_public_key(path: &Path) -> Result<[u8; 32], Error> {
    let bytes = fs::read(path)?;
    bytes.try_into().map_err(|_| {
        Error::Key(format!(
            "{} is not a 32-byte public key file",
            path.display()
        ))
    })
}

/// Builds the checkpoint entry for `state`, signed by `key`.
#[must_use]
pub fn checkpoint_entry(state: &State, key: &Keypair) -> Entry {
    let sequence = state.sequence;
    let hash = state.hash();
    let previous = state.last_checkpoint.unwrap_or([0; 64]);
    let signature = key.sign_checkpoint(sequence, &hash, &previous);
    Entry {
        previous: None,
        id: EntryId::now(),
        actor: "audit".to_string(),
        epoch: state.epoch.max(1),
        sequence: sequence + 1,
        time: now_seconds(),
        operations: vec![Operation::AuditCheckpoint {
            sequence,
            state: Oid::from_bytes(hash),
            key: key.public_key(),
            previous: Signature(previous),
            signature,
        }],
    }
}

/// Appends one checkpoint for the log's current state.
pub fn checkpoint(log: &mut Log, key: &Keypair) -> Result<Entry, Error> {
    let entry = checkpoint_entry(log.state(), key);
    log.append_exclusive(entry)?;
    log.entries()
        .last()
        .cloned()
        .ok_or_else(|| Error::Key("the checkpoint was not appended".to_string()))
}

/// Appends a checkpoint when `every` entries have accumulated since the last one.
///
/// A zero cadence, an empty log, a sequence that is not a multiple of `every`,
/// or a log whose last retained entry is already a checkpoint all leave the log
/// untouched.
pub fn maybe_checkpoint(log: &mut Log, key: &Keypair, every: u64) -> Result<Option<Entry>, Error> {
    if every == 0 || log.state().sequence == 0 || !log.state().sequence.is_multiple_of(every) {
        return Ok(None);
    }
    let last_is_checkpoint = log.entries().last().is_some_and(|entry| {
        entry
            .operations
            .iter()
            .any(|operation| matches!(operation, Operation::AuditCheckpoint { .. }))
    });
    if last_is_checkpoint {
        return Ok(None);
    }
    Ok(Some(checkpoint(log, key)?))
}

/// Reads the cadence from [`CADENCE_ENV`]; zero and absence mean off.
pub fn cadence_from_env() -> Result<Option<u64>, Error> {
    match std::env::var(CADENCE_ENV) {
        Ok(value) => {
            let every = value
                .parse::<u64>()
                .map_err(|_| Error::Key(format!("invalid {CADENCE_ENV}: {value:?}")))?;
            Ok((every > 0).then_some(every))
        }
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(value)) => {
            Err(Error::Key(format!("invalid {CADENCE_ENV}: {value:?}")))
        }
    }
}

/// Appends a checkpoint when the environment asks for one.
///
/// Both [`CADENCE_ENV`] and [`KEY_ENV`] must be set; the key file is read on
/// every call, so a replaced key is picked up by the next write.
pub fn maybe_checkpoint_from_env(log: &mut Log) -> Result<Option<Entry>, Error> {
    let Some(every) = cadence_from_env()? else {
        return Ok(None);
    };
    let path = std::env::var(KEY_ENV)
        .map_err(|_| Error::Key(format!("{CADENCE_ENV} is set but {KEY_ENV} is not")))?;
    let key = Keypair::from_secret_file(Path::new(&path))?;
    maybe_checkpoint(log, &key, every)
}

/// What a verification pass found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Checkpoints whose signature, state hash and chain verified.
    pub checkpoints: usize,
    /// Sequence of the last entry in the log.
    pub entries: u64,
    /// Sequence attested by the last valid checkpoint.
    pub last_sequence: Option<u64>,
    /// Signature of the last valid checkpoint.
    pub last_signature: Option<[u8; 64]>,
    /// Human-readable problems, one per rejected checkpoint.
    pub errors: Vec<String>,
}

impl Report {
    /// Returns whether every checkpoint verified.
    #[must_use]
    pub fn ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Verifies every checkpoint in the retained log against `keys`.
///
/// `keys` is the trust set: a checkpoint signed by any other key is reported as
/// an error. The state hash is replayed from the log's snapshot base, so an
/// entry edited between two checkpoints changes the hash the next checkpoint
/// attests and fails the signature.
pub fn verify(log: &Log, keys: &[[u8; 32]]) -> Result<Report, Error> {
    if keys.is_empty() {
        return Err(Error::NoKeys);
    }
    let mut state = log.base_state().clone();
    let mut report = Report {
        entries: log.state().sequence,
        ..Report::default()
    };
    for entry in log.entries() {
        for operation in &entry.operations {
            let Operation::AuditCheckpoint {
                sequence,
                state: attested,
                key,
                previous,
                signature,
            } = operation
            else {
                continue;
            };
            if !keys.contains(key) {
                report.errors.push(format!(
                    "checkpoint at sequence {sequence}: unknown key {}",
                    hex(key)
                ));
            } else if *sequence != state.sequence {
                report.errors.push(format!(
                    "checkpoint at sequence {sequence}: the state is at {}",
                    state.sequence
                ));
            } else {
                let hash = state.hash();
                if Oid::from_bytes(hash) != *attested {
                    report.errors.push(format!(
                        "checkpoint at sequence {sequence}: the state hash does not match"
                    ));
                } else if verify_checkpoint(key, *sequence, &hash, &previous.0, &signature.0)
                    .is_err()
                {
                    report.errors.push(format!(
                        "checkpoint at sequence {sequence}: the signature does not verify"
                    ));
                } else {
                    report.checkpoints += 1;
                    report.last_sequence = Some(*sequence);
                    report.last_signature = Some(signature.0);
                }
            }
        }
        state.apply(entry)?;
    }
    Ok(report)
}

/// Returns the lowercase hex encoding of `bytes`.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
        out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
    }
    out
}

fn parse_hex<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (index, pair) in text.as_bytes().as_chunks::<2>().0.iter().enumerate() {
        out[index] = (hex_digit(pair[0])? << 4) | hex_digit(pair[1])?;
    }
    Some(out)
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}
