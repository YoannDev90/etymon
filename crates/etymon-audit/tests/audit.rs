//! Signed checkpoints over the operation log.

use etymon_audit::{Keypair, checkpoint, maybe_checkpoint, read_public_key, verify, write_keypair};
use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation, Signature};

fn oid(byte: u8) -> Oid {
    Oid::from_bytes([byte; 32])
}

fn entry(sequence: u64, operations: Vec<Operation>) -> Entry {
    Entry {
        previous: None,
        id: EntryId::from_bytes([sequence as u8; 16]),
        actor: "agent".into(),
        epoch: 1,
        sequence,
        time: 1_795_000_000 + sequence as i64,
        operations,
    }
}

fn ref_update(old: Oid, new: Oid) -> Operation {
    Operation::RefUpdated {
        name: "refs/heads/main".to_string(),
        old,
        new,
    }
}

#[test]
fn a_signed_checkpoint_verifies() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![ref_update(Oid::ZERO, oid(1))]))
        .expect("append");

    let key = Keypair::from_secret(&[7; 32]);
    let signed = checkpoint(&mut log, &key).expect("checkpoint");
    assert!(
        signed
            .operations
            .iter()
            .any(|operation| matches!(operation, Operation::AuditCheckpoint { .. }))
    );

    let report = verify(&log, &[key.public_key()]).expect("verify");
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(report.checkpoints, 1);
    assert_eq!(report.last_sequence, Some(1));
    assert_eq!(report.entries, 2);
}

#[test]
fn an_unknown_key_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![ref_update(Oid::ZERO, oid(1))]))
        .expect("append");
    let key = Keypair::from_secret(&[7; 32]);
    checkpoint(&mut log, &key).expect("checkpoint");

    let other = Keypair::from_secret(&[8; 32]);
    let report = verify(&log, &[other.public_key()]).expect("verify");
    assert!(!report.ok());
    assert!(report.errors[0].contains("unknown key"));
}

#[test]
fn a_changed_state_hash_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![ref_update(Oid::ZERO, oid(1))]))
        .expect("append");
    let key = Keypair::from_secret(&[7; 32]);
    let state = log.state();
    let previous = state.last_checkpoint.unwrap_or([0; 64]);
    let wrong = [0xAA; 32];
    let signature = key.sign_checkpoint(state.sequence, &wrong, &previous);
    log.append(entry(
        state.sequence + 1,
        vec![Operation::AuditCheckpoint {
            sequence: state.sequence,
            state: Oid::from_bytes(wrong),
            key: key.public_key(),
            previous: Signature(previous),
            signature,
        }],
    ))
    .expect("append");

    let report = verify(&log, &[key.public_key()]).expect("verify");
    assert!(!report.ok());
    assert!(report.errors[0].contains("state hash does not match"));
}

#[test]
fn a_tampered_signature_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![ref_update(Oid::ZERO, oid(1))]))
        .expect("append");
    let key = Keypair::from_secret(&[7; 32]);
    let state = log.state();
    let previous = state.last_checkpoint.unwrap_or([0; 64]);
    let hash = state.hash();
    let mut signature = key.sign_checkpoint(state.sequence, &hash, &previous).0;
    signature[0] ^= 0xff;
    log.append(entry(
        state.sequence + 1,
        vec![Operation::AuditCheckpoint {
            sequence: state.sequence,
            state: Oid::from_bytes(hash),
            key: key.public_key(),
            previous: Signature(previous),
            signature: Signature(signature),
        }],
    ))
    .expect("append");

    let report = verify(&log, &[key.public_key()]).expect("verify");
    assert!(!report.ok());
    assert!(report.errors[0].contains("signature does not verify"));
}

#[test]
fn key_files_round_trip() {
    let dir = tempfile::tempdir().expect("tempdir");
    let secret = dir.path().join("audit.key");
    let public = write_keypair(&secret).expect("write");

    let loaded = Keypair::from_secret_file(&secret).expect("load");
    assert_eq!(loaded.public_key(), public);
    assert_eq!(
        read_public_key(&etymon_audit::public_path(&secret)).expect("public"),
        public
    );

    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&secret).unwrap().permissions());
    assert_eq!(mode & 0o777, 0o600);
    assert!(read_public_key(&secret).is_err());
}

#[test]
fn a_cadence_skips_an_empty_log_and_duplicates() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    let key = Keypair::from_secret(&[7; 32]);

    assert!(
        maybe_checkpoint(&mut log, &key, 2)
            .expect("empty")
            .is_none()
    );
    log.append(entry(1, vec![ref_update(Oid::ZERO, oid(1))]))
        .expect("append");
    assert!(maybe_checkpoint(&mut log, &key, 2).expect("odd").is_none());
    log.append(entry(2, vec![ref_update(oid(1), oid(2))]))
        .expect("append");
    assert!(maybe_checkpoint(&mut log, &key, 2).expect("even").is_some());
    assert!(
        maybe_checkpoint(&mut log, &key, 3)
            .expect("already checkpointed")
            .is_none()
    );
    log.append(entry(4, vec![ref_update(oid(2), oid(4))]))
        .expect("append");
    assert!(maybe_checkpoint(&mut log, &key, 2).expect("even").is_some());

    let report = verify(&log, &[key.public_key()]).expect("verify");
    assert!(report.ok(), "{:?}", report.errors);
    assert_eq!(report.checkpoints, 2);
}
