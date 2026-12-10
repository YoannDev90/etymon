//! Golden vectors for the log entry encoding.
//!
//! Run with `--nocapture` to print the table, then check it in as
//! `tests/vectors/entries.txt`.

use etymon_core::oid::Oid;
use etymon_log::{Entry, Id128, Operation, Signature};

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn entry() -> Entry {
    Entry {
        previous: None,
        id: Id128::from_bytes([0x01; 16]),
        actor: "agent-1".into(),
        epoch: 3,
        sequence: 42,
        time: 1_795_000_000,
        operations: vec![
            Operation::ChangeCreated {
                change: Id128::from_bytes([0x02; 16]),
                base: Oid::from_bytes([0x03; 32]),
            },
            Operation::RefUpdated {
                name: "refs/heads/main".into(),
                old: Oid::from_bytes([0x03; 32]),
                new: Oid::from_bytes([0x04; 32]),
            },
        ],
    }
}

#[test]
fn entry_vectors_are_stable() {
    let bytes = entry().encode().expect("encode");
    let chained = Entry {
        previous: Some(Oid::from_bytes([0x05; 32])),
        ..entry()
    }
    .encode()
    .expect("encode");
    let checkpoint = Entry {
        previous: Some(Oid::from_bytes([0x05; 32])),
        id: Id128::from_bytes([0x06; 16]),
        actor: "audit".into(),
        epoch: 3,
        sequence: 43,
        time: 1_795_000_001,
        operations: vec![Operation::AuditCheckpoint {
            sequence: 42,
            state: Oid::from_bytes([0x07; 32]),
            key: [0x08; 32],
            previous: Signature([0x09; 64]),
            signature: Signature([0x0a; 64]),
        }],
    }
    .encode()
    .expect("encode");
    let table = format!(
        "log entry two operations\t{}\nlog entry chained\t{}\nlog entry audit checkpoint\t{}\n",
        hex(&bytes),
        hex(&chained),
        hex(&checkpoint)
    );
    print!("BEGIN-VECTORS\n{table}END-VECTORS\n");

    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/vectors/entries.txt");
    if let Ok(expected) = std::fs::read_to_string(&path) {
        assert_eq!(expected, table, "encoding changed; see {path:?}");
    }
}
