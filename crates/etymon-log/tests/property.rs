//! Property coverage for log entry parsing.

use etymon_log::{Entry, Operation};
use proptest::prelude::*;

proptest! {
    #[test]
    fn entry_decode_never_panics(bytes in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = Entry::decode(&bytes);
    }

    #[test]
    fn operation_parse_never_panics(line in any::<String>()) {
        let _ = Operation::parse(&line);
    }
}
