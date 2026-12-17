//! Two branches compared against their common ancestor.

use etymon_semantic::{Kind, Symbol, Symbols, Verdict, conflicts};

fn symbol(name: &str, body: u8) -> Symbol {
    Symbol {
        kind: Kind::Function,
        name: name.to_string(),
        start_line: 1,
        end_line: 3,
        fingerprint: [body; 32],
        sketch: Vec::new(),
        signature: String::new(),
    }
}

fn tree(entries: &[(&str, &[(&str, u8)])]) -> Symbols {
    let mut symbols = Symbols::new();
    for (path, symbols_of_file) in entries {
        symbols.insert(
            (*path).to_string(),
            symbols_of_file
                .iter()
                .map(|(name, body)| symbol(name, *body))
                .collect(),
        );
    }
    symbols
}

#[test]
fn a_symbol_one_branch_touched_is_not_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("parse", 1), ("render", 1)])]);
    let ours = tree(&[("src/lib.rs", &[("parse", 2), ("render", 1)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 1), ("render", 1)])]);

    assert!(conflicts(&base, &ours, &theirs).is_empty());
}

#[test]
fn a_symbol_both_branches_changed_is_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[("parse", 2)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 3)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].symbol, "function parse");
    assert_eq!(found[0].verdict, Verdict::BothEdited);
}

#[test]
fn the_same_change_on_both_branches_is_flagged_but_not_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[("parse", 2)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 2)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::Agreed);
}

#[test]
fn a_rename_on_one_side_and_an_edit_on_the_other_is_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[("tokenize", 1)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 2)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::Structural);
    assert!(
        found[0].ours.contains("renamed parse → tokenize"),
        "{found:?}"
    );
    assert!(found[0].theirs.contains("modified"), "{found:?}");
}

#[test]
fn a_move_on_one_side_and_an_edit_on_the_other_is_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("walk", 1)])]);
    let ours = tree(&[("src/walk.rs", &[("walk", 1)])]);
    let theirs = tree(&[("src/lib.rs", &[("walk", 2)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].ours.contains("moved src/lib.rs → src/walk.rs"),
        "{found:?}"
    );
    assert!(found[0].theirs.contains("modified"), "{found:?}");
}

#[test]
fn a_removal_on_one_side_and_an_edit_on_the_other_is_a_conflict() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 2)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].ours.contains("removed"), "{found:?}");
}

#[test]
fn two_branches_adding_the_same_name_differently_is_a_conflict() {
    let base = tree(&[("src/lib.rs", &[])]);
    let ours = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 2)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::Structural);
}

#[test]
fn two_branches_removing_the_same_symbol_agree() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[])]);
    let theirs = tree(&[("src/lib.rs", &[])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::Agreed);
}

#[test]
fn both_editing_the_same_symbol_in_place_is_left_to_the_text_merge() {
    let base = tree(&[("src/lib.rs", &[("parse", 1)])]);
    let ours = tree(&[("src/lib.rs", &[("parse", 2)])]);
    let theirs = tree(&[("src/lib.rs", &[("parse", 3)])]);

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found[0].verdict, Verdict::BothEdited);
    assert!(found[0].verdict.text_can_merge());
}

fn signed(name: &str, body: u8, signature: &str) -> Symbol {
    let mut symbol = symbol(name, body);
    symbol.signature = signature.to_string();
    symbol
}

#[test]
fn two_branches_that_changed_one_signature_conflict() {
    let mut base = Symbols::new();
    base.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 1, "fn $ ( x : i32 ) -> i32")],
    );
    let mut ours = Symbols::new();
    ours.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 2, "fn $ ( x : i32 , y : i32 ) -> i32")],
    );
    let mut theirs = Symbols::new();
    theirs.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 3, "fn $ ( x : i64 ) -> i32")],
    );

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::Signature);
    assert!(found[0].ours.contains("signature"), "{found:?}");
    assert!(found[0].theirs.contains("signature"), "{found:?}");
}

#[test]
fn the_same_signature_change_on_both_branches_is_not_a_signature_conflict() {
    let mut base = Symbols::new();
    base.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 1, "fn $ ( x : i32 ) -> i32")],
    );
    let mut ours = Symbols::new();
    ours.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 2, "fn $ ( x : i64 ) -> i32")],
    );
    let mut theirs = Symbols::new();
    theirs.insert(
        "src/lib.rs".to_string(),
        vec![signed("parse", 3, "fn $ ( x : i64 ) -> i32")],
    );

    let found = conflicts(&base, &ours, &theirs);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].verdict, Verdict::BothEdited);
}
