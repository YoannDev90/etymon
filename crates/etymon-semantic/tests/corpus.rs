//! A small hand-labelled corpus for moves and renames.
//!
//! The frame case is the real rename from commit `1000c43`: the old and new
//! files are copied from Git history, and every symbol was checked by reading
//! both revisions. The other cases take real functions from this repository and
//! apply a single, hand-written transformation: move, rename, or move plus edit.
//! The labels are deliberately explicit; this file is the ground truth, not an
//! oracle derived from the matcher.

use std::path::Path;

use etymon_semantic::{Change, SemanticExtractor, Symbols, compare, for_path};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LabelKind {
    Moved,
    Renamed,
    Shifted,
    Split,
}

struct Label {
    old_path: &'static str,
    old_name: &'static str,
    new_path: &'static str,
    new_name: &'static str,
    kind: LabelKind,
}

struct Case {
    name: &'static str,
    old: Vec<(String, String)>,
    new: Vec<(String, String)>,
    labels: &'static [Label],
}

const ROWS_WHOLE: &str = r#"pub fn handle(request: &Request, store: &mut Store) -> Response {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    store.write_all(&rows);
    Response::rows(rows, counts)
}
"#;

const ROWS_SPLIT: &str = r#"pub fn parse(request: &Request) -> Vec<(String, String)> {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    rows
}

pub fn apply(rows: Vec<(String, String)>, store: &mut Store) -> Response {
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    store.write_all(&rows);
    Response::rows(rows, counts)
}
"#;

const OLD_FRAME: &str = r#"//! Length-prefixed frames.
//!
//! A frame is a decimal length, a newline, then exactly that many bytes. Both
//! directions use the same shape, so one reader and one writer serve the socket.

use std::io::{self, BufRead, Write};

/// Largest frame accepted, in bytes.
const LIMIT: usize = 16 * 1024 * 1024;

/// Writes one frame.
pub fn write_frame(stream: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    stream.write_all(format!("{}\n", payload.len()).as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Reads one frame.
pub fn read_frame(stream: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = String::new();
    if stream.read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "peer closed the connection",
        ));
    }
    let length: usize = line
        .trim()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length is not a number"))?;
    if length > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame is too large",
        ));
    }

    let mut payload = vec![0; length];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}
"#;

const NEW_FRAME: &str = r#"//! Length-prefixed frames.
//!
//! A frame is a decimal length, a newline, then exactly that many bytes. Both
//! directions use the same shape, so one reader and one writer serve the socket.

use std::io::{self, BufRead, Write};

/// Largest frame accepted, in bytes.
const LIMIT: usize = 16 * 1024 * 1024;

/// Writes one frame.
pub fn write_frame(stream: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    stream.write_all(format!("{}\n", payload.len()).as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Reads one frame.
pub fn read_frame(stream: &mut impl BufRead) -> io::Result<Vec<u8>> {
    let mut line = String::new();
    if stream.read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "peer closed the connection",
        ));
    }
    let length: usize = line
        .trim()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length is not a number"))?;
    if length > LIMIT {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame is too large",
        ));
    }

    let mut payload = vec![0; length];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{read_frame, write_frame};

    #[test]
    fn a_frame_round_trips() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, b"hello").expect("write");
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader).expect("read"), b"hello");
    }

    #[test]
    fn an_oversized_frame_is_refused_before_reading_it() {
        let mut reader = Cursor::new(b"999999999\n".to_vec());
        assert!(read_frame(&mut reader).is_err());
    }
}
"#;

const BODY_OF: &str = r#"pub fn body_of(source: &str, symbol: &Symbol) -> String {
    if symbol.start_line == 0 || symbol.end_line < symbol.start_line {
        return String::new();
    }

    source
        .lines()
        .skip(symbol.start_line - 1)
        .take(symbol.end_line - symbol.start_line + 1)
        .collect::<Vec<_>>()
        .join("\n")
}
"#;

const HEX_VALUE: &str = r#"fn hex_value(byte: u8) -> Result<u8, Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::Malformed(format!(
            "invalid Git object id byte {:?}",
            char::from(byte)
        ))),
    }
}
"#;

const READ_ENTRY_HEADER_OLD: &str = r#"fn read_entry_header(file: &mut File, offset: u64) -> Result<(u8, u64, Option<Base>), Error> {
    let first = read_byte(file)?;
    let kind = (first >> 4) & 0x07;
    let mut size = u64::from(first & 0x0f);
    let mut shift = 4;
    let mut byte = first;
    while byte & 0x80 != 0 {
        if shift >= 64 {
            return Err(Error::Malformed(
                "Git pack object size overflows".to_string(),
            ));
        }
        byte = read_byte(file)?;
        size |= u64::from(byte & 0x7f) << shift;
        shift += 7;
    }

    let base = match kind {
        6 => {
            let mut byte = read_byte(file)?;
            let mut distance = u64::from(byte & 0x7f);
            while byte & 0x80 != 0 {
                byte = read_byte(file)?;
                distance = distance
                    .checked_add(1)
                    .and_then(|value| value.checked_mul(128))
                    .map(|value| value | u64::from(byte & 0x7f))
                    .ok_or_else(|| {
                        Error::Malformed("Git ofs-delta distance overflows".to_string())
                    })?;
            }
            let before = offset.checked_sub(distance).ok_or_else(|| {
                Error::Malformed("Git ofs-delta points before the pack start".to_string())
            })?;
            Some(Base::Offset(before))
        }
        7 => {
            let mut oid = [0u8; GIT_OID_LEN];
            file.read_exact(&mut oid)?;
            Some(Base::Ref(GitOid::from_bytes(oid)))
        }
        _ => None,
    };
    Ok((kind, size, base))
}
"#;

const READ_ENTRY_HEADER_NEW: &str = r#"fn read_entry_header(file: &mut File, offset: u64) -> Result<(u8, u64, Option<Base>), Error> {
    let first = read_byte(file)?;
    let kind = (first >> 4) & 0x07;
    let mut size = u64::from(first & 0x0f);
    let mut shift = 4;
    let mut byte = first;
    while byte & 0x80 != 0 {
        if shift >= 64 {
            return Err(Error::Malformed(
                "Git pack object size is too large".to_string(),
            ));
        }
        byte = read_byte(file)?;
        size |= u64::from(byte & 0x7f) << shift;
        shift += 7;
    }

    let base = match kind {
        6 => {
            let mut byte = read_byte(file)?;
            let mut distance = u64::from(byte & 0x7f);
            while byte & 0x80 != 0 {
                byte = read_byte(file)?;
                distance = distance
                    .checked_add(1)
                    .and_then(|value| value.checked_mul(128))
                    .map(|value| value | u64::from(byte & 0x7f))
                    .ok_or_else(|| {
                        Error::Malformed("Git ofs-delta distance overflows".to_string())
                    })?;
            }
            let before = offset.checked_sub(distance).ok_or_else(|| {
                Error::Malformed("Git ofs-delta points before the pack start".to_string())
            })?;
            Some(Base::Offset(before))
        }
        7 => {
            let mut oid = [0u8; GIT_OID_LEN];
            file.read_exact(&mut oid)?;
            Some(Base::Ref(GitOid::from_bytes(oid)))
        }
        _ => None,
    };
    Ok((kind, size, base))
}
"#;

const AMBIGUOUS: &str = r#"fn first() -> usize { 1 }
fn second() -> usize { 1 }
fn third() -> usize { 1 }
"#;

const SWAPPED_OLD: &str = r#"fn first() -> usize { 1 }
fn second() -> usize { 2 }
"#;

const SWAPPED_NEW: &str = r#"fn first() -> usize { 2 }
fn second() -> usize { 1 }
"#;

const AMBIGUOUS_EDITED: &str = r#"fn first() -> usize { 2 }
fn second() -> usize { 1 }
fn third() -> usize { 1 }
"#;

const PYTHON_TOKENIZE: &str = r#"def tokenize(source):
    return source.split()
"#;

const RANK_OLD: &str = r#"/// Builds a sketch from the token hashes of one symbol.
#[must_use]
pub fn sketch(mut hashes: Vec<u64>) -> Vec<u64> {
    hashes.sort_unstable();
    hashes.dedup();
    hashes.truncate(SKETCH);
    hashes
}

/// Estimates the Jaccard similarity of two token sets.
///
/// The sample is the smallest hashes of the union: those are exactly the ones both
/// sketches are guaranteed to contain, so membership is decidable.
#[must_use]
pub fn jaccard(left: &[u64], right: &[u64]) -> f32 {
    if left.len() < MIN_TOKENS || right.len() < MIN_TOKENS {
        return 0.0;
    }

    let mut union: Vec<u64> = left.iter().chain(right).copied().collect();
    union.sort_unstable();
    union.dedup();
    let sample = &union[..union.len().min(SKETCH)];

    let shared = sample
        .iter()
        .filter(|hash| left.binary_search(hash).is_ok() && right.binary_search(hash).is_ok())
        .count();

    shared as f32 / sample.len() as f32
}
"#;

const RANK_NEW: &str = r#"/// Builds a sketch from the token hashes of one symbol.
#[must_use]
pub fn sketch(mut hashes: Vec<u64>) -> Vec<u64> {
    hashes.sort_unstable();
    hashes.dedup();
    hashes.truncate(SKETCH);
    hashes
}

/// Estimates the Jaccard similarity of two token sets.
#[must_use]
pub fn jaccard(left: &[u64], right: &[u64]) -> f32 {
    if left.len() < MIN_TOKENS || right.len() < MIN_TOKENS {
        return 0.0;
    }

    let mut union: Vec<u64> = left.iter().chain(right).copied().collect();
    union.sort_unstable();
    union.dedup();
    let take = union.len().min(SKETCH);
    let sample = &union[..take];

    let shared = sample
        .iter()
        .filter(|hash| left.binary_search(hash).is_ok() && right.binary_search(hash).is_ok())
        .count();

    shared as f32 / sample.len() as f32
}
"#;

const SWAP_A: &str = r#"fn alpha(input: &str) -> usize {
    let mut total = 0;
    for byte in input.bytes() {
        total += usize::from(byte);
    }
    total
}
"#;

const SWAP_B: &str = r#"fn beta(input: &str) -> String {
    input.chars().rev().collect::<String>()
}
"#;

fn case(
    name: &'static str,
    old: &[(&str, &str)],
    new: &[(&str, &str)],
    labels: &'static [Label],
) -> Case {
    Case {
        name,
        old: old
            .iter()
            .map(|(path, source)| ((*path).to_string(), (*source).to_string()))
            .collect(),
        new: new
            .iter()
            .map(|(path, source)| ((*path).to_string(), (*source).to_string()))
            .collect(),
        labels,
    }
}

fn cases() -> Vec<Case> {
    vec![
        case(
            "real file rename from commit 1000c43",
            &[("crates/etymon-daemon/src/frame.rs", OLD_FRAME)],
            &[("crates/etymon-transport/src/frame.rs", NEW_FRAME)],
            &[
                Label {
                    old_path: "crates/etymon-daemon/src/frame.rs",
                    old_name: "LIMIT",
                    new_path: "crates/etymon-transport/src/frame.rs",
                    new_name: "LIMIT",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "crates/etymon-daemon/src/frame.rs",
                    old_name: "read_frame",
                    new_path: "crates/etymon-transport/src/frame.rs",
                    new_name: "read_frame",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "crates/etymon-daemon/src/frame.rs",
                    old_name: "write_frame",
                    new_path: "crates/etymon-transport/src/frame.rs",
                    new_name: "write_frame",
                    kind: LabelKind::Moved,
                },
            ],
        ),
        case(
            "two exact cross-file moves",
            &[("src/lib.rs", BODY_OF), ("src/lib.rs", HEX_VALUE)],
            &[("src/moved.rs", BODY_OF), ("src/moved.rs", HEX_VALUE)],
            &[
                Label {
                    old_path: "src/lib.rs",
                    old_name: "body_of",
                    new_path: "src/moved.rs",
                    new_name: "body_of",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "src/lib.rs",
                    old_name: "hex_value",
                    new_path: "src/moved.rs",
                    new_name: "hex_value",
                    kind: LabelKind::Moved,
                },
            ],
        ),
        case(
            "exact rename in place",
            &[("src/lib.rs", BODY_OF)],
            &[("src/lib.rs", &BODY_OF.replace("body_of", "body_text"))],
            &[Label {
                old_path: "src/lib.rs",
                old_name: "body_of",
                new_path: "src/lib.rs",
                new_name: "body_text",
                kind: LabelKind::Renamed,
            }],
        ),
        case(
            "rename with one edited line",
            &[("src/lib.rs", READ_ENTRY_HEADER_OLD)],
            &[(
                "src/lib.rs",
                &READ_ENTRY_HEADER_NEW
                    .replace("read_entry_header", "decode_entry_header")
                    .replace("is too large", "is far too large"),
            )],
            &[Label {
                old_path: "src/lib.rs",
                old_name: "read_entry_header",
                new_path: "src/lib.rs",
                new_name: "decode_entry_header",
                kind: LabelKind::Shifted,
            }],
        ),
        case(
            "move with one edited line",
            &[("src/lib.rs", READ_ENTRY_HEADER_OLD)],
            &[("src/pack.rs", READ_ENTRY_HEADER_NEW)],
            &[Label {
                old_path: "src/lib.rs",
                old_name: "read_entry_header",
                new_path: "src/pack.rs",
                new_name: "read_entry_header",
                kind: LabelKind::Shifted,
            }],
        ),
        case(
            "one exact move and one move with an edit",
            &[("src/a.rs", &format!("{BODY_OF}{READ_ENTRY_HEADER_OLD}"))],
            &[("src/b.rs", &format!("{BODY_OF}{READ_ENTRY_HEADER_NEW}"))],
            &[
                Label {
                    old_path: "src/a.rs",
                    old_name: "body_of",
                    new_path: "src/b.rs",
                    new_name: "body_of",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "src/a.rs",
                    old_name: "read_entry_header",
                    new_path: "src/b.rs",
                    new_name: "read_entry_header",
                    kind: LabelKind::Shifted,
                },
            ],
        ),
        case(
            "two functions swap names",
            &[("src/lib.rs", SWAPPED_OLD)],
            &[("src/lib.rs", SWAPPED_NEW)],
            &[
                Label {
                    old_path: "src/lib.rs",
                    old_name: "first",
                    new_path: "src/lib.rs",
                    new_name: "second",
                    kind: LabelKind::Renamed,
                },
                Label {
                    old_path: "src/lib.rs",
                    old_name: "second",
                    new_path: "src/lib.rs",
                    new_name: "first",
                    kind: LabelKind::Renamed,
                },
            ],
        ),
        case(
            "ambiguous identical bodies",
            &[("src/lib.rs", AMBIGUOUS)],
            &[("src/lib.rs", AMBIGUOUS_EDITED)],
            &[],
        ),
        case(
            "unrelated symbols are not paired",
            &[("src/lib.rs", BODY_OF)],
            &[("src/other.rs", READ_ENTRY_HEADER_OLD)],
            &[],
        ),
        case(
            "comment and layout only",
            &[("src/lib.rs", "fn walk(x: usize) -> usize { x + 1 }\n")],
            &[(
                "src/lib.rs",
                "// nothing changed\nfn walk(x: usize) -> usize {\n    /* nor here */\n    x + 1\n}\n",
            )],
            &[],
        ),
        case(
            "python cross-file move",
            &[("src/lib.py", PYTHON_TOKENIZE)],
            &[("src/parse.py", PYTHON_TOKENIZE)],
            &[Label {
                old_path: "src/lib.py",
                old_name: "tokenize",
                new_path: "src/parse.py",
                new_name: "tokenize",
                kind: LabelKind::Moved,
            }],
        ),
        case(
            "two real helpers move to a new module",
            &[("src/similarity.rs", RANK_OLD)],
            &[("src/rank.rs", RANK_NEW)],
            &[
                Label {
                    old_path: "src/similarity.rs",
                    old_name: "sketch",
                    new_path: "src/rank.rs",
                    new_name: "sketch",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "src/similarity.rs",
                    old_name: "jaccard",
                    new_path: "src/rank.rs",
                    new_name: "jaccard",
                    kind: LabelKind::Shifted,
                },
            ],
        ),
        case(
            "two functions swap files",
            &[("src/a.rs", SWAP_A), ("src/b.rs", SWAP_B)],
            &[("src/a.rs", SWAP_B), ("src/b.rs", SWAP_A)],
            &[
                Label {
                    old_path: "src/a.rs",
                    old_name: "alpha",
                    new_path: "src/b.rs",
                    new_name: "alpha",
                    kind: LabelKind::Moved,
                },
                Label {
                    old_path: "src/b.rs",
                    old_name: "beta",
                    new_path: "src/a.rs",
                    new_name: "beta",
                    kind: LabelKind::Moved,
                },
            ],
        ),
        case(
            "one function split in two",
            &[("src/rows.rs", ROWS_WHOLE)],
            &[("src/rows.rs", ROWS_SPLIT)],
            &[
                Label {
                    old_path: "src/rows.rs",
                    old_name: "handle",
                    new_path: "src/rows.rs",
                    new_name: "parse",
                    kind: LabelKind::Split,
                },
                Label {
                    old_path: "src/rows.rs",
                    old_name: "handle",
                    new_path: "src/rows.rs",
                    new_name: "apply",
                    kind: LabelKind::Split,
                },
            ],
        ),
    ]
}

fn symbols(files: &[(String, String)]) -> Symbols {
    let mut symbols = Symbols::new();
    for (path, source) in files {
        let extractor = for_path(Path::new(path)).expect("an extractor for the corpus path");
        let extract = extractor.extract(source.as_bytes()).expect("extract");
        symbols
            .entry(path.clone())
            .or_default()
            .extend(extract.symbols);
    }
    symbols
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Prediction {
    old_path: String,
    old_name: String,
    new_path: String,
    new_name: String,
    kind: LabelKind,
}

fn predictions(changes: &[Change]) -> Vec<Prediction> {
    let mut out = Vec::new();
    for change in changes {
        match change {
            Change::Moved { symbol, from, to } => out.push(Prediction {
                old_path: from.clone(),
                old_name: symbol.name.clone(),
                new_path: to.clone(),
                new_name: symbol.name.clone(),
                kind: LabelKind::Moved,
            }),
            Change::Renamed {
                symbol: _,
                path,
                from,
                to,
            } => out.push(Prediction {
                old_path: path.clone(),
                old_name: from.clone(),
                new_path: path.clone(),
                new_name: to.clone(),
                kind: LabelKind::Renamed,
            }),
            Change::Shifted {
                symbol,
                from_path,
                from_name,
                to_path,
                ..
            } => out.push(Prediction {
                old_path: from_path.clone(),
                old_name: from_name.clone(),
                new_path: to_path.clone(),
                new_name: symbol.name.clone(),
                kind: LabelKind::Shifted,
            }),
            // A split labels every part against the symbol that became them, so
            // the corpus can say which halves belong together.
            Change::Split {
                from,
                from_path,
                into,
                ..
            } => {
                for part in into {
                    out.push(Prediction {
                        old_path: from_path.clone(),
                        old_name: from.name.clone(),
                        new_path: part.path.clone(),
                        new_name: part.symbol.name.clone(),
                        kind: LabelKind::Split,
                    });
                }
            }
            Change::Modified { .. }
            | Change::Added { .. }
            | Change::Removed { .. }
            | Change::Joined { .. } => {}
        }
    }
    out
}

fn same_pair(label: &Label, prediction: &Prediction) -> bool {
    label.old_path == prediction.old_path
        && label.old_name == prediction.old_name
        && label.new_path == prediction.new_path
        && label.new_name == prediction.new_name
}

#[test]
fn hand_labelled_corpus_meets_precision_and_recall_baseline() {
    let mut labels = 0usize;
    let mut predicted = 0usize;
    let mut hits = 0usize;
    let mut classified = 0usize;

    let cases = cases();
    for case in &cases {
        let changes = compare(&symbols(&case.old), &symbols(&case.new));
        let predictions = predictions(&changes);
        let mut used = vec![false; predictions.len()];
        let mut case_hits = 0usize;
        let mut case_classified = 0usize;

        for label in case.labels {
            if let Some(index) = predictions
                .iter()
                .enumerate()
                .find(|(index, prediction)| !used[*index] && same_pair(label, prediction))
                .map(|(index, _)| index)
            {
                used[index] = true;
                case_hits += 1;
                if predictions[index].kind == label.kind {
                    case_classified += 1;
                }
            }
        }

        labels += case.labels.len();
        predicted += predictions.len();
        hits += case_hits;
        classified += case_classified;
        println!(
            "corpus {:<38} labels={} predictions={} hits={} classified={}",
            case.name,
            case.labels.len(),
            predictions.len(),
            case_hits,
            case_classified
        );
    }

    let precision = hits as f64 / predicted as f64;
    let recall = hits as f64 / labels as f64;
    let classification = classified as f64 / labels as f64;
    println!(
        "semantic corpus: cases={} labels={} predictions={} precision={precision:.3} recall={recall:.3} classification={classification:.3}",
        cases.len(),
        labels,
        predicted
    );

    assert!(precision >= 0.90, "precision regressed: {precision:.3}");
    assert!(recall >= 0.90, "recall regressed: {recall:.3}");
    assert!(
        classification >= 0.80,
        "classification regressed: {classification:.3}"
    );
}
