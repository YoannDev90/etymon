//! Log behaviour.

use std::fs::{self, OpenOptions};
use std::io::Write;

use etymon_core::oid::Oid;
use etymon_log::{Entry, Error, Id128, Log, Operation, Signature, Snapshot, State};

fn oid(byte: u8) -> Oid {
    Oid::from_bytes([byte; 32])
}

fn id(byte: u8) -> Id128 {
    Id128::from_bytes([byte; 16])
}

fn entry(sequence: u64, operations: Vec<Operation>) -> Entry {
    Entry {
        previous: None,
        id: id(sequence as u8),
        actor: "agent-1".into(),
        epoch: 1,
        sequence,
        time: 1_795_000_000 + sequence as i64,
        operations,
    }
}

fn created(change: u8) -> Operation {
    Operation::ChangeCreated {
        change: id(change),
        base: Oid::ZERO,
    }
}

fn sealed(change: u8, commit: u8) -> Operation {
    Operation::ChangeSealed {
        change: id(change),
        commit: oid(commit),
    }
}

/// The one segment a fresh log writes.
fn segment_path(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("00000000000000000001.log")
}

/// Splits a segment into the payload of each frame.
fn payloads(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut position = 0;
    while position < bytes.len() {
        let (length, used) = etymon_core::varint::read(&bytes[position..]).expect("length");
        let start = position + used;
        let end = start + length as usize;
        out.push(bytes[start..end].to_vec());
        position = end + 8;
    }
    out
}

/// Frames a payload the way the store does: length, payload, checksum.
fn frame(payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    etymon_core::varint::write(&mut out, payload.len() as u64);
    out.extend_from_slice(payload);
    out.extend_from_slice(&blake3::hash(payload).as_bytes()[..8]);
    out
}

fn ref_update(name: &str, old: Oid, new: Oid) -> Operation {
    Operation::RefUpdated {
        name: name.to_string(),
        old,
        new,
    }
}

#[test]
fn entry_round_trips() {
    let original = entry(
        7,
        vec![
            created(1),
            ref_update("refs/heads/main", Oid::ZERO, oid(2)),
            sealed(1, 3),
        ],
    );
    let encoded = original.encode().expect("encode");
    assert_eq!(Entry::decode(&encoded).expect("decode"), original);
}

#[test]
fn operations_round_trip() {
    for operation in [
        created(9),
        sealed(9, 8),
        ref_update("refs/tags/v1", oid(4), Oid::ZERO),
        Operation::PolicySet {
            key: "scope.read".to_string(),
            value: "reader".to_string(),
        },
        Operation::AuditCheckpoint {
            sequence: 4,
            state: oid(6),
            key: [0x11; 32],
            previous: Signature([0x22; 64]),
            signature: Signature([0x33; 64]),
        },
        Operation::Undo {
            sequences: vec![2, 5, 9],
        },
    ] {
        let line = operation.encode();
        assert_eq!(Operation::parse(&line).expect("parse"), operation);
    }
}

#[test]
fn an_undo_names_the_entries_it_reverses_in_one_canonical_order() {
    let operation = Operation::Undo {
        sequences: vec![3, 7, 8],
    };
    assert_eq!(operation.encode(), "op: undo sequences=3,7,8");

    // One logical value, one representation: the list is ascending, has no
    // repeats and is never empty.
    for line in [
        "op: undo sequences=8,3",
        "op: undo sequences=3,3",
        "op: undo sequences=",
        "op: undo sequences=3,,7",
        "op: undo sequences=three",
        "op: undo sequences=3 extra=1",
    ] {
        assert!(Operation::parse(line).is_err(), "{line} must not parse");
    }
}

#[test]
fn a_ref_name_with_a_space_is_rejected_before_it_can_break_the_log() {
    let line = "op: ref.updated name=refs/heads/foo bar old=0000000000000000000000000000000000000000000000000000000000000000 new=0101010101010101010101010101010101010101010101010101010101010101";
    assert!(Operation::parse(line).is_err());

    let invalid = entry(1, vec![ref_update("refs/heads/foo bar", Oid::ZERO, oid(2))]);
    assert!(matches!(invalid.encode(), Err(Error::InvalidRefName(_))));
}

#[test]
fn unknown_operations_are_rejected() {
    let error = Operation::parse("op: change.exploded change=00000000000000000000000000000001")
        .expect_err("must reject");
    assert!(matches!(error, Error::UnknownOperation(_)));
}

#[test]
fn malformed_operations_are_rejected() {
    for line in [
        "op: change.created change=00000000000000000000000000000001",
        "op: change.created base=0000000000000000000000000000000000000000000000000000000000000000 change=00000000000000000000000000000001",
        "op: ref.updated name=refs/heads/main old=00 new=01",
        "change.created change=0 base=0",
    ] {
        assert!(Operation::parse(line).is_err(), "accepted {line}");
    }
}

#[test]
fn append_and_replay() {
    let dir = tempfile::tempdir().expect("tempdir");
    {
        let mut log = Log::open(dir.path()).expect("open");
        log.append(entry(1, vec![created(1)])).expect("append");
        log.append(entry(
            2,
            vec![
                ref_update("refs/heads/main", Oid::ZERO, oid(5)),
                sealed(1, 5),
            ],
        ))
        .expect("append");
    }

    let log = Log::open(dir.path()).expect("reopen");
    assert_eq!(log.entries().len(), 2);
    let state = log.state();
    assert_eq!(state.sequence, 2);
    assert_eq!(state.refs.get("refs/heads/main"), Some(&oid(5)));
    assert_eq!(
        state.changes.get(&id(1)).expect("change").sealed,
        Some(oid(5))
    );
}

#[test]
fn sequence_gap_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    assert!(matches!(
        log.append(entry(2, vec![created(1)])),
        Err(Error::SequenceGap {
            expected: 1,
            found: 2
        })
    ));
    assert!(log.entries().is_empty());
}

#[test]
fn a_stale_ref_update_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(
        1,
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
    ))
    .expect("append");

    let error = log
        .append(entry(
            2,
            vec![ref_update("refs/heads/main", Oid::ZERO, oid(2))],
        ))
        .expect_err("must reject");
    assert!(matches!(error, Error::RefMismatch { .. }));
    assert_eq!(log.state().refs.get("refs/heads/main"), Some(&oid(1)));
}

#[test]
fn duplicate_changes_are_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![created(1)])).expect("append");
    assert!(matches!(
        log.append(entry(2, vec![created(1)])),
        Err(Error::DuplicateChange(_))
    ));
}

#[test]
fn sealing_an_unknown_change_is_rejected() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    assert!(matches!(
        log.append(entry(1, vec![sealed(3, 4)])),
        Err(Error::UnknownChange(_))
    ));
}

#[test]
fn a_torn_tail_is_truncated() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("00000000000000000001.log");

    {
        let mut log = Log::open(dir.path()).expect("open");
        log.append(entry(1, vec![created(1)])).expect("append");
    }
    let good = fs::metadata(&path).expect("metadata").len();
    {
        let mut file = OpenOptions::new()
            .append(true)
            .open(&path)
            .expect("open file");
        file.write_all(&[0xFF; 16]).expect("torn write");
    }

    let log = Log::open(dir.path()).expect("reopen");
    assert_eq!(log.entries().len(), 1);
    assert_eq!(fs::metadata(&path).expect("metadata").len(), good);
}

#[test]
fn replay_is_deterministic() {
    let operations = [
        vec![created(1)],
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
        vec![sealed(1, 1)],
        vec![created(2), ref_update("refs/heads/main", oid(1), oid(2))],
    ];

    let mut batch = State::default();
    for (index, ops) in operations.iter().enumerate() {
        batch
            .apply(&entry(index as u64 + 1, ops.clone()))
            .expect("apply");
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    for (index, ops) in operations.iter().enumerate() {
        log.append(entry(index as u64 + 1, ops.clone()))
            .expect("append");
    }

    assert_eq!(log.state(), &batch);
    assert_eq!(Log::open(dir.path()).expect("reopen").state(), &batch);
    assert_eq!(log.state().hash(), batch.hash());
}

#[test]
fn the_state_hash_tracks_refs_and_sealed_changes() {
    let mut first = State::default();
    first
        .apply(&entry(
            1,
            vec![created(1), ref_update("refs/heads/main", Oid::ZERO, oid(1))],
        ))
        .expect("apply");

    let mut second = first.clone();
    second.apply(&entry(2, vec![sealed(1, 2)])).expect("apply");
    assert_ne!(first.hash(), second.hash());

    let mut same = State::default();
    same.apply(&entry(
        1,
        vec![created(1), ref_update("refs/heads/main", Oid::ZERO, oid(1))],
    ))
    .expect("apply");
    assert_eq!(first.hash(), same.hash());
}

#[test]
fn concurrent_writers_do_not_claim_the_same_sequence() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![created(1)])).expect("append");

    let writers: Vec<_> = (0..8u8)
        .map(|writer| {
            let dir = dir.path().to_path_buf();
            std::thread::spawn(move || {
                for round in 0..5u8 {
                    let mut log = Log::open(&dir).expect("open");
                    let change = writer * 10 + round + 2;
                    let mut entry = entry(1, vec![created(change)]);
                    entry.id = id(change);
                    // The sequence is deliberately wrong: the writer must fix it
                    // under the lock rather than trust the state it read earlier.
                    log.append_exclusive(entry).expect("append");
                }
            })
        })
        .collect();

    for writer in writers {
        writer.join().expect("join");
    }

    let log = Log::open(dir.path()).expect("reopen");
    let sequences: Vec<u64> = log.entries().iter().map(|entry| entry.sequence).collect();
    assert_eq!(sequences, (1..=41).collect::<Vec<_>>());
    assert_eq!(log.state().changes.len(), 41, "every change is in the log");
}

#[test]
fn a_frame_length_that_does_not_fit_does_not_panic() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("00000000000000000001.log");
    let mut frame = Vec::new();
    etymon_core::varint::write(&mut frame, u64::MAX);
    frame.extend_from_slice(b"payload");
    fs::write(&path, frame).expect("write frame");

    let log = Log::open(dir.path()).expect("open");
    assert!(log.entries().is_empty());
}

#[test]
fn a_newer_entry_version_is_refused_and_an_old_one_still_replays() {
    let original = entry(1, vec![created(1)]);
    let encoded = original.encode().expect("encode");
    assert_eq!(Entry::decode(&encoded).expect("decode"), original);

    assert!(String::from_utf8_lossy(&encoded).starts_with("entry: 1\n"));

    let newer = String::from_utf8(encoded.clone())
        .expect("utf8")
        .replacen("entry: 1", "entry: 3", 1);
    assert!(matches!(
        Entry::decode(newer.as_bytes()),
        Err(Error::UnsupportedEntryVersion(version)) if version == "3"
    ));

    let chained = String::from_utf8(encoded)
        .expect("utf8")
        .replacen("entry: 1", "entry: 2", 1);
    assert!(matches!(
        Entry::decode(chained.as_bytes()),
        Err(Error::MissingField("previous"))
    ));
}

#[test]
fn entries_link_to_the_hash_of_the_one_before() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    for index in 1..=3u8 {
        log.append(entry(u64::from(index), vec![created(index)]))
            .expect("append");
    }
    let entries = log.entries();
    assert_eq!(entries[0].previous, Some(Oid::ZERO));
    assert_eq!(entries[1].previous, Some(entries[0].hash().expect("hash")));
    assert_eq!(entries[2].previous, Some(entries[1].hash().expect("hash")));
    assert_eq!(log.head(), Some(entries[2].hash().expect("hash")));

    let reopened = Log::open(dir.path()).expect("reopen");
    assert_eq!(reopened.entries(), entries);
    assert_eq!(reopened.head(), log.head());
}

#[test]
fn an_edited_entry_breaks_the_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    for index in 1..=3u8 {
        log.append(entry(u64::from(index), vec![created(index)]))
            .expect("append");
    }
    let segment = segment_path(dir.path());
    drop(log);

    // Rewrite the second entry with another actor, keeping its id and sequence.
    let bytes = fs::read(&segment).expect("read");
    let payloads = payloads(&bytes);
    let mut edited = Entry::decode(&payloads[1]).expect("decode");
    edited.actor = "intruder".to_string();
    let mut rebuilt = Vec::new();
    for (index, payload) in payloads.iter().enumerate() {
        let bytes = if index == 1 {
            edited.encode().expect("encode")
        } else {
            payload.to_vec()
        };
        rebuilt.extend_from_slice(&frame(&bytes));
    }
    fs::write(&segment, &rebuilt).expect("write");

    assert!(matches!(
        Log::open(dir.path()),
        Err(Error::BrokenChain { sequence: 3, .. })
    ));
}

#[test]
fn a_deleted_entry_breaks_the_chain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    for index in 1..=3u8 {
        log.append(entry(u64::from(index), vec![created(index)]))
            .expect("append");
    }
    let segment = segment_path(dir.path());
    drop(log);

    let bytes = fs::read(&segment).expect("read");
    let mut rebuilt = Vec::new();
    for (index, payload) in payloads(&bytes).iter().enumerate() {
        if index == 1 {
            continue;
        }
        rebuilt.extend_from_slice(&frame(payload));
    }
    fs::write(&segment, &rebuilt).expect("write");

    assert!(matches!(
        Log::open(dir.path()),
        Err(Error::BrokenChain { sequence: 3, .. })
    ));
}

#[test]
fn a_version_one_log_chains_from_its_last_entry() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(1, vec![created(1)])).expect("append");

    // Rewrite the stored entry as a version 1 one, as an older build would have.
    let segment = segment_path(dir.path());
    let stored = log.entries()[0].clone();
    drop(log);
    let legacy = Entry {
        previous: None,
        ..stored.clone()
    };
    fs::write(&segment, frame(&legacy.encode().expect("encode"))).expect("write");

    let mut log = Log::open(dir.path()).expect("an old log still opens");
    assert_eq!(log.head(), Some(legacy.hash().expect("hash")));

    log.append(entry(2, vec![created(2)])).expect("append");
    assert_eq!(
        log.entries()[1].previous,
        Some(legacy.hash().expect("hash"))
    );
}

#[test]
fn a_snapshot_anchors_the_tail_it_keeps() {
    let source = tempfile::tempdir().expect("tempdir");
    let mut origin = Log::open(source.path()).expect("open");
    for index in 1..=3u8 {
        origin
            .append(entry(u64::from(index), vec![created(index)]))
            .expect("append");
    }
    let anchor = origin.entries()[2].hash().expect("hash");
    let mut prefix = State::default();
    for stored in origin.entries() {
        prefix.apply(stored).expect("prefix");
    }
    let snapshot = Snapshot::capture(&prefix, Some(anchor));
    drop(origin);

    // A node bootstraps from that snapshot and appends its own tail.
    let boot = tempfile::tempdir().expect("bootstrap");
    let mut log = Log::open(boot.path()).expect("fresh");
    log.install_snapshot(&snapshot).expect("install");
    assert_eq!(log.head(), Some(anchor));
    log.append(entry(4, vec![created(4)])).expect("append");
    log.append(entry(5, vec![created(5)])).expect("append");
    let tail = log.entries().to_vec();
    assert_eq!(tail[0].previous, Some(anchor));
    assert_eq!(tail[1].previous, tail[0].hash().ok());
    drop(log);

    let reopened = Log::open(boot.path()).expect("reopen");
    assert_eq!(reopened.entries(), tail);
    assert_eq!(reopened.head(), tail[1].hash().ok());
}

#[test]
fn an_operation_with_an_extra_field_is_malformed() {
    let encoded = entry(1, vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))])
        .encode()
        .expect("encode");
    let text = String::from_utf8(encoded).expect("utf8");
    let extra = text.replacen("new=", "future=1 new=", 1);
    assert!(matches!(
        Entry::decode(extra.as_bytes()),
        Err(Error::MalformedOperation(_))
    ));
}

#[test]
fn policy_and_attribution_are_part_of_the_state_hash() {
    let mut first = State::default();
    first
        .apply(&entry(
            1,
            vec![
                created(1),
                Operation::PolicySet {
                    key: "scope.read".to_string(),
                    value: "reader".to_string(),
                },
            ],
        ))
        .expect("apply");
    assert_eq!(
        first.policy.get("scope.read").map(String::as_str),
        Some("reader")
    );
    assert_eq!(
        first.attribution.get(&id(1)).map(String::as_str),
        Some("agent-1")
    );

    let mut other = first.clone();
    other
        .apply(&entry(
            2,
            vec![Operation::PolicySet {
                key: "scope.read".to_string(),
                value: "writer".to_string(),
            }],
        ))
        .expect("apply");
    assert_ne!(first.hash(), other.hash());
}

#[test]
fn a_snapshot_plus_its_tail_matches_the_full_replay() {
    let operations = [
        vec![created(1)],
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
        vec![
            sealed(1, 1),
            Operation::PolicySet {
                key: "scope.read".to_string(),
                value: "reader".to_string(),
            },
        ],
        vec![created(2), ref_update("refs/heads/main", oid(1), oid(2))],
    ];

    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    let mut entries = Vec::new();
    for (index, ops) in operations.iter().enumerate() {
        let entry = entry(index as u64 + 1, ops.clone());
        log.append(entry.clone()).expect("append");
        entries.push(entry);
    }
    let prefix = {
        let mut state = State::default();
        for entry in &entries[..2] {
            state.apply(entry).expect("prefix");
        }
        state
    };
    let anchor = Some(log.entries()[1].hash().expect("anchor"));
    let snapshot = Snapshot::capture(&prefix, anchor);
    let decoded = Snapshot::decode(&snapshot.encode()).expect("decode");
    let replay = decoded.replay(&entries[2..]).expect("tail");
    assert_eq!(replay.hash(), log.state().hash());
    assert_eq!(replay, *log.state());

    let mut corrupt = snapshot.encode();
    let last = corrupt.len() - 1;
    corrupt[last] ^= 1;
    assert!(matches!(
        Snapshot::decode(&corrupt),
        Err(Error::SnapshotChecksum)
    ));
    assert!(matches!(
        Snapshot::decode(&snapshot.encode()[..10]),
        Err(Error::CorruptSnapshot(_))
    ));
}

#[test]
fn compaction_keeps_the_state_and_removes_the_prefix() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    let mut entries = Vec::new();
    for sequence in 1..=4 {
        let entry = entry(
            sequence,
            vec![ref_update(
                "refs/heads/main",
                if sequence == 1 {
                    Oid::ZERO
                } else {
                    oid(sequence as u8 - 1)
                },
                oid(sequence as u8),
            )],
        );
        log.append(entry.clone()).expect("append");
        entries.push(entry);
    }
    let hash = log.state().hash();
    let snapshot = log.compact().expect("compact");
    assert_eq!(snapshot.state.sequence, 4);
    assert!(log.entries().is_empty());
    assert_eq!(log.state().hash(), hash);
    drop(log);

    let mut log = Log::open(dir.path()).expect("reopen");
    assert!(log.entries().is_empty());
    assert_eq!(log.state().hash(), hash);
    let next = entry(5, vec![ref_update("refs/heads/main", oid(4), oid(5))]);
    log.append(next).expect("append after compaction");
    assert_eq!(log.state().sequence, 5);
}

#[test]
fn a_snapshot_plus_its_tail_bootstraps_the_same_state() {
    let source = tempfile::tempdir().expect("source");
    let mut original = Log::open(source.path()).expect("open");
    let mut entries = Vec::new();
    for sequence in 1..=5 {
        let entry = entry(
            sequence,
            vec![ref_update(
                "refs/heads/main",
                if sequence == 1 {
                    Oid::ZERO
                } else {
                    oid(sequence as u8 - 1)
                },
                oid(sequence as u8),
            )],
        );
        original.append(entry.clone()).expect("append");
        entries.push(entry);
    }
    let hash = original.state().hash();
    let prefix = {
        let mut state = State::default();
        for entry in &entries[..3] {
            state.apply(entry).expect("prefix");
        }
        Snapshot::capture(&state, Some(original.entries()[2].hash().expect("anchor")))
    };

    let bootstrap = tempfile::tempdir().expect("bootstrap");
    let mut log = Log::open(bootstrap.path()).expect("fresh");
    log.install_snapshot(&prefix).expect("install");
    for entry in &entries[3..] {
        log.append(entry.clone()).expect("tail");
    }
    assert_eq!(log.state().hash(), hash);
    drop(log);

    let log = Log::open(bootstrap.path()).expect("reopen");
    assert_eq!(log.entries().len(), 2);
    assert_eq!(log.entries()[0].sequence, 4);
    assert_eq!(log.state().hash(), hash);
}

#[test]
fn a_compacting_writer_keeps_the_segment_lock() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut writer = Log::open_writer(dir.path()).expect("writer");
    writer
        .append(entry(
            1,
            vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
        ))
        .expect("append");
    writer
        .append(entry(
            2,
            vec![ref_update("refs/heads/main", oid(1), oid(2))],
        ))
        .expect("append");
    writer.compact().expect("compact");
    assert!(Log::open_writer(dir.path()).is_err());
    writer
        .append(entry(
            3,
            vec![ref_update("refs/heads/main", oid(2), oid(3))],
        ))
        .expect("append after compaction");
    drop(writer);

    let log = Log::open(dir.path()).expect("reopen");
    assert_eq!(log.state().sequence, 3);
    assert_eq!(log.state().refs.get("refs/heads/main"), Some(&oid(3)));
}

#[test]
fn a_corrupt_snapshot_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    fs::write(dir.path().join("snapshot"), b"not a snapshot").expect("write");
    assert!(Log::open(dir.path()).is_err());
}

#[test]
fn a_policy_value_cannot_break_the_line_grammar() {
    for line in [
        "op: policy.set key=scope value=has space",
        "op: policy.set key= value=reader",
        "op: policy.set key=scope.read value=",
        "op: policy.set key=scope value=a=b",
    ] {
        assert!(
            matches!(
                Operation::parse(line),
                Err(Error::MalformedOperation(_)) | Err(Error::InvalidPolicy(_))
            ),
            "{line}"
        );
    }
}

#[test]
fn the_state_hash_is_stable() {
    let mut state = State::default();
    state
        .apply(&entry(
            1,
            vec![
                created(1),
                ref_update("refs/heads/main", Oid::ZERO, oid(1)),
                Operation::PolicySet {
                    key: "scope.read".to_string(),
                    value: "reader".to_string(),
                },
            ],
        ))
        .expect("apply");
    state
        .apply(&entry(
            2,
            vec![
                sealed(1, 2),
                ref_update("refs/heads/main", oid(1), oid(2)),
                ref_update("refs/etymon/gc/01", Oid::ZERO, oid(3)),
            ],
        ))
        .expect("apply");
    let hex: String = state
        .hash()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(
        hex,
        "a88bb63e0ababaa9681c526889d825245c38f99dcd92eb146177c128054ec01e"
    );
}

fn checkpoint(attested: u64, state: Oid, previous: [u8; 64], signature: [u8; 64]) -> Operation {
    Operation::AuditCheckpoint {
        sequence: attested,
        state,
        key: [0x11; 32],
        previous: Signature(previous),
        signature: Signature(signature),
    }
}

#[test]
fn checkpoints_link_to_the_previous_signature() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(
        1,
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
    ))
    .expect("append");
    log.append(entry(2, vec![checkpoint(1, oid(2), [0; 64], [0xAA; 64])]))
        .expect("checkpoint");
    assert_eq!(log.state().last_checkpoint, Some([0xAA; 64]));
    log.append(entry(
        3,
        vec![ref_update("refs/heads/main", oid(1), oid(2))],
    ))
    .expect("append");
    log.append(entry(
        4,
        vec![checkpoint(3, oid(3), [0xAA; 64], [0xBB; 64])],
    ))
    .expect("checkpoint");

    let reopened = Log::open(dir.path()).expect("reopen");
    assert_eq!(reopened.state().last_checkpoint, Some([0xBB; 64]));
}

#[test]
fn a_checkpoint_must_attest_the_entry_before_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(
        1,
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
    ))
    .expect("append");
    let error = log
        .append(entry(2, vec![checkpoint(0, oid(2), [0; 64], [0xAA; 64])]))
        .expect_err("a checkpoint attesting the wrong sequence");
    assert!(matches!(
        error,
        Error::AuditSequence {
            expected: 1,
            found: 0
        }
    ));
}

#[test]
fn a_checkpoint_must_link_to_the_previous_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut log = Log::open(dir.path()).expect("open");
    log.append(entry(
        1,
        vec![ref_update("refs/heads/main", Oid::ZERO, oid(1))],
    ))
    .expect("append");
    log.append(entry(2, vec![checkpoint(1, oid(2), [0; 64], [0xAA; 64])]))
        .expect("checkpoint");
    log.append(entry(
        3,
        vec![ref_update("refs/heads/main", oid(1), oid(2))],
    ))
    .expect("append");
    let error = log
        .append(entry(4, vec![checkpoint(3, oid(3), [0; 64], [0xBB; 64])]))
        .expect_err("a checkpoint that forgets the previous signature");
    assert!(matches!(error, Error::AuditChain { sequence: 4 }));
}

#[test]
fn a_snapshot_carries_the_last_signature() {
    let state = State {
        sequence: 12,
        epoch: 2,
        last_checkpoint: Some([0xAB; 64]),
        ..State::default()
    };
    let snapshot = Snapshot {
        state,
        last: Some(oid(9)),
    };
    let bytes = snapshot.encode();
    assert_eq!(bytes[b"etymon-snapshot".len()], 3);
    assert_eq!(Snapshot::decode(&bytes).expect("decode"), snapshot);
}

#[test]
fn a_snapshot_without_a_checkpoint_keeps_its_version() {
    let with_anchor = Snapshot {
        state: State::default(),
        last: Some(oid(1)),
    };
    let bytes = with_anchor.encode();
    assert_eq!(bytes[b"etymon-snapshot".len()], 2);
    assert_eq!(Snapshot::decode(&bytes).expect("decode"), with_anchor);

    let without_anchor = Snapshot {
        state: State::default(),
        last: None,
    };
    let bytes = without_anchor.encode();
    assert_eq!(bytes[b"etymon-snapshot".len()], 1);
    assert_eq!(Snapshot::decode(&bytes).expect("decode"), without_anchor);
}
