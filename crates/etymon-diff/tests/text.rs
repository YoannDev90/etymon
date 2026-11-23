//! Line-level merge behaviour.

use etymon_diff::{TextMerge, merge_text, split_lines};

fn merged(result: TextMerge) -> String {
    match result {
        TextMerge::Merged(bytes) => String::from_utf8(bytes).expect("utf8"),
        other => panic!("expected a clean merge, got {other:?}"),
    }
}

const BASE: &str = "fn a() {}\nfn b() {}\nfn c() {}\n";

#[test]
fn edits_in_different_regions_merge() {
    let ours = "fn a() { 1 }\nfn b() {}\nfn c() {}\n";
    let theirs = "fn a() {}\nfn b() {}\nfn c() { 3 }\n";

    assert_eq!(
        merged(merge_text(
            BASE.as_bytes(),
            ours.as_bytes(),
            theirs.as_bytes()
        )),
        "fn a() { 1 }\nfn b() {}\nfn c() { 3 }\n"
    );
}

#[test]
fn edits_on_the_same_line_conflict() {
    let ours = "fn a() { 1 }\nfn b() {}\nfn c() {}\n";
    let theirs = "fn a() { 2 }\nfn b() {}\nfn c() {}\n";

    match merge_text(BASE.as_bytes(), ours.as_bytes(), theirs.as_bytes()) {
        TextMerge::Conflicted(ranges) => assert_eq!(ranges, vec![0..1]),
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[test]
fn identical_edits_on_both_sides_merge() {
    let same = "fn a() { 1 }\nfn b() {}\nfn c() {}\n";
    assert_eq!(
        merged(merge_text(
            BASE.as_bytes(),
            same.as_bytes(),
            same.as_bytes()
        )),
        same
    );
}

#[test]
fn appends_from_both_sides_are_both_kept() {
    let ours = "fn a() {}\nfn b() {}\nfn c() {}\nfn d() {}\n";
    let theirs = "fn a() {}\nfn b() {}\nfn c() {}\nfn e() {}\n";

    let result = merged(merge_text(
        BASE.as_bytes(),
        ours.as_bytes(),
        theirs.as_bytes(),
    ));
    assert!(result.contains("fn d()"));
    assert!(result.contains("fn e()"));
}

#[test]
fn a_deletion_against_an_edit_conflicts() {
    let ours = "fn a() {}\nfn c() {}\n";
    let theirs = "fn a() {}\nfn b() { 2 }\nfn c() {}\n";

    assert!(matches!(
        merge_text(BASE.as_bytes(), ours.as_bytes(), theirs.as_bytes()),
        TextMerge::Conflicted(_)
    ));
}

#[test]
fn binary_content_is_refused() {
    assert_eq!(merge_text(b"a\0b", b"a\0c", b"a\0d"), TextMerge::Binary);
}

#[test]
fn lines_keep_their_terminators() {
    let lines = split_lines(b"one\ntwo\nthree");
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0], b"one\n");
    assert_eq!(lines[2], b"three");

    let rejoined: Vec<u8> = lines.concat();
    assert_eq!(rejoined, b"one\ntwo\nthree");
}

#[test]
fn a_missing_final_newline_survives_a_merge() {
    let base = b"one\ntwo";
    let ours = b"one\ntwo!";
    let theirs = b"zero\none\ntwo";

    assert_eq!(
        merge_text(base, ours, theirs),
        TextMerge::Merged(b"zero\none\ntwo!".to_vec())
    );
}

#[test]
fn an_insertion_beside_an_edit_merges() {
    let base = b"a\nb\n";
    let ours = b"A\nb\n";
    let theirs = b"a\nX\nb\n";
    assert_eq!(merged(merge_text(base, ours, theirs)), "A\nX\nb\n");
}

#[test]
fn a_rewritten_line_keeps_its_closing_brace_out_of_the_other_side() {
    // The base has one function, so its closing brace is the last line: a diff can pair
    // it with the brace of a function the other side appended, and read the append as
    // part of the line this side rewrote.
    let base = b"fn parse() -> usize {\n    1\n}\n";
    let ours = b"fn parse() -> usize {\n    2\n}\n";
    let theirs = b"fn parse() -> usize {\n    2\n}\n\nfn extra() -> usize {\n    4\n}\n";

    assert_eq!(
        merged(merge_text(base, ours, theirs)),
        String::from_utf8_lossy(theirs)
    );
}
