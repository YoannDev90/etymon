//! One symbol becoming several, and several becoming one.

use etymon_semantic::{Change, Rust, SemanticExtractor, Symbol, compare};

fn symbols(source: &str) -> std::collections::BTreeMap<String, Vec<Symbol>> {
    let mut map = std::collections::BTreeMap::new();
    map.insert(
        "src/handler.rs".to_string(),
        Rust.extract(source.as_bytes()).expect("extract").symbols,
    );
    map
}

fn parts(change: &Change) -> Vec<String> {
    match change {
        Change::Split { into, .. } => into.iter().map(|part| part.symbol.name.clone()).collect(),
        Change::Joined { from, .. } => from.iter().map(|part| part.symbol.name.clone()).collect(),
        other => panic!("not a composition: {other:?}"),
    }
}

const BEFORE: &str = "\
fn handle(request: Request, store: &mut Store) -> Response {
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
";

const AFTER: &str = "\
fn parse(request: Request) -> Vec<(String, String)> {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    rows
}

fn apply(rows: Vec<(String, String)>, store: &mut Store) -> Response {
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    store.write_all(&rows);
    Response::rows(rows, counts)
}
";

#[test]
fn a_function_that_became_two_is_one_change() {
    let changes = compare(&symbols(BEFORE), &symbols(AFTER));
    let split = changes
        .iter()
        .find(|change| matches!(change, Change::Split { .. }))
        .unwrap_or_else(|| panic!("no split in {changes:#?}"));
    let Change::Split {
        from,
        from_path,
        coverage,
        ..
    } = split
    else {
        unreachable!()
    };
    assert_eq!(from.name, "handle");
    assert_eq!(from_path, "src/handler.rs");
    let mut names = parts(split);
    names.sort();
    assert_eq!(names, vec!["apply".to_string(), "parse".to_string()]);
    assert!(*coverage >= 0.6, "{coverage}");
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, Change::Removed { .. } | Change::Added { .. })),
        "the parts are the split, not leftover additions: {changes:#?}"
    );
}

#[test]
fn two_functions_that_resemble_each_other_are_not_a_split() {
    // `parse` and `apply` share a shape with `handle` only as a pair: on their own
    // they are unrelated functions, which is the case the detector must not claim.
    let unrelated = "\
fn describe(source: &str) -> String {
    let trimmed = source.trim();
    format!(\"{}\", trimmed.len())
}

fn legend(colours: &[&str], width: usize) -> String {
    colours
        .iter()
        .map(|colour| format!(\"{colour:>width$}\"))
        .collect::<Vec<_>>()
        .join(\" | \")
}
";
    let changes = compare(&symbols(BEFORE), &symbols(unrelated));
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, Change::Split { .. })),
        "{changes:#?}"
    );
    assert!(
        changes
            .iter()
            .any(|change| matches!(change, Change::Removed { .. })),
        "{changes:#?}"
    );
}

#[test]
fn two_functions_that_became_one_are_one_change() {
    let changes = compare(&symbols(AFTER), &symbols(BEFORE));
    let joined = changes
        .iter()
        .find(|change| matches!(change, Change::Joined { .. }))
        .unwrap_or_else(|| panic!("no join in {changes:#?}"));
    let mut names = parts(joined);
    names.sort();
    assert_eq!(names, vec!["apply".to_string(), "parse".to_string()]);
    let Change::Joined {
        into,
        into_path,
        coverage,
        ..
    } = joined
    else {
        unreachable!()
    };
    assert_eq!(into.name, "handle");
    assert_eq!(into_path, "src/handler.rs");
    assert!(*coverage >= 0.6, "{coverage}");
}

#[test]
fn a_rename_and_a_split_in_one_commit_still_read_as_one_change() {
    // The half that kept most of the body was renamed in the same commit. Pairing
    // that half on its own would report a rename plus a stray addition, and the
    // split would never be seen; the parts have to explain more than the rename
    // does. Names are not part of the sketch, so this is the harder version of the
    // split case above, not a different one.
    let renamed = AFTER.replace("fn apply(", "fn collect(");
    let changes = compare(&symbols(BEFORE), &symbols(&renamed));
    let split = changes
        .iter()
        .find(|change| matches!(change, Change::Split { .. }))
        .unwrap_or_else(|| panic!("no split in {changes:#?}"));
    let mut names = parts(split);
    names.sort();
    assert_eq!(names, vec!["collect".to_string(), "parse".to_string()]);
    assert!(
        !changes
            .iter()
            .any(|change| matches!(change, Change::Shifted { .. })),
        "the split is the change, not a rename beside it: {changes:#?}"
    );
}

#[test]
fn two_branches_that_split_the_same_function_disagree() {
    let theirs = "\
fn parse(request: Request) -> Vec<(String, String)> {
    let parsed = request.body.split(',');
    let mut rows = Vec::new();
    for field in parsed {
        let key = field.trim();
        let value = key.to_uppercase();
        rows.push((key.to_string(), value));
    }
    rows
}

fn read(rows: Vec<(String, String)>, store: &mut Store) -> HashMap<usize, usize> {
    let mut counts = HashMap::new();
    for (key, value) in &rows {
        *counts.entry(key.len()).or_insert(0) += value.len();
    }
    counts
}
";
    let base = symbols(BEFORE);
    let ours = symbols(AFTER);
    let theirs = symbols(theirs);

    let found = etymon_semantic::conflicts(&base, &ours, &theirs);
    let handle = found
        .iter()
        .find(|conflict| conflict.symbol.ends_with("handle"))
        .unwrap_or_else(|| panic!("no conflict on handle: {found:#?}"));
    assert_eq!(handle.verdict, etymon_semantic::Verdict::Structural);
    assert!(handle.ours.contains("split"), "{handle:#?}");

    // The same split on both sides is agreement, not a conflict.
    let agreed = etymon_semantic::conflicts(&base, &ours, &ours);
    assert!(
        agreed
            .iter()
            .all(|conflict| conflict.verdict == etymon_semantic::Verdict::Agreed),
        "{agreed:#?}"
    );
}
