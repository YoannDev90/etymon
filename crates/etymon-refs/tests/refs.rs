//! HEAD parsing and reflog projection.

use etymon_core::oid::Oid;
use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_refs::{Head, reflog};
use proptest::prelude::*;

proptest! {
    #[test]
    fn head_decode_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
        let _ = Head::decode(&bytes);
    }
}

#[test]
fn head_roundtrips() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("HEAD");
    let head = Head::Symbolic("refs/heads/topic".to_string());
    head.write(&path).expect("write");
    assert_eq!(Head::read_or_default(&path).expect("read"), head);

    let detached = Head::Detached(Oid::from_bytes([7; 32]));
    detached.write(&path).expect("write");
    assert_eq!(Head::read_or_default(&path).expect("read"), detached);
}

#[test]
fn reflog_is_newest_first_and_filtered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    let old = Oid::from_bytes([1; 32]);
    let new = Oid::from_bytes([2; 32]);
    let other = Oid::from_bytes([3; 32]);

    for (sequence, name, old, new) in [
        (1, "refs/heads/main", Oid::ZERO, old),
        (2, "refs/heads/topic", Oid::ZERO, other),
        (3, "refs/heads/main", old, new),
    ] {
        log.append(Entry {
            previous: None,
            id: EntryId::now(),
            actor: "tester".to_string(),
            epoch: 1,
            sequence,
            time: i64::try_from(sequence).expect("time"),
            operations: vec![Operation::RefUpdated {
                name: name.to_string(),
                old,
                new,
            }],
        })
        .expect("append");
    }

    let all = reflog(&log, None);
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].new, new);
    assert_eq!(all[1].new, other);

    let main = reflog(&log, Some("refs/heads/main"));
    assert_eq!(main.len(), 2);
    assert_eq!(main[0].new, new);
    assert_eq!(main[1].new, old);
}
