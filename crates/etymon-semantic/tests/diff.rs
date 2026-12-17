//! Bodies compared line by line, with context.

use etymon_semantic::{DiffLine, body_diff, body_of};

fn lines(diff: &[DiffLine]) -> Vec<String> {
    diff.iter()
        .map(|line| match line {
            DiffLine::Same(text) => format!("  {text}"),
            DiffLine::Removed(text) => format!("- {text}"),
            DiffLine::Added(text) => format!("+ {text}"),
            DiffLine::Gap(count) => format!("… {count}"),
        })
        .collect()
}

#[test]
fn an_unchanged_body_is_one_gap() {
    let diff = body_diff("a\nb\nc", "a\nb\nc");
    assert_eq!(lines(&diff), vec!["… 3"]);
}

#[test]
fn a_changed_line_shows_both_sides() {
    let diff = body_diff("a\nb\nc", "a\nB\nc");
    assert_eq!(lines(&diff), vec!["  a", "- b", "+ B", "  c"]);
}

#[test]
fn an_insertion_keeps_the_lines_around_it() {
    let diff = body_diff("a\nc", "a\nb\nc");
    assert_eq!(lines(&diff), vec!["  a", "+ b", "  c"]);
}

#[test]
fn a_removal_keeps_the_lines_around_it() {
    let diff = body_diff("a\nb\nc", "a\nc");
    assert_eq!(lines(&diff), vec!["  a", "- b", "  c"]);
}

#[test]
fn far_away_lines_are_collapsed() {
    let old = "a\nb\nc\nd\ne\nf\ng\nh\ni\nj";
    let new = "a\nb\nc\nd\ne\nf\ng\nh\ni\nJ";

    let shown = lines(&body_diff(old, new));
    assert_eq!(shown, vec!["… 6", "  g", "  h", "  i", "- j", "+ J"]);
}

#[test]
fn an_empty_old_body_is_all_additions() {
    let diff = body_diff("", "a\nb");
    assert_eq!(lines(&diff), vec!["+ a", "+ b"]);
}

#[test]
fn a_body_is_taken_from_its_line_range() {
    let source = "one\ntwo\nthree\nfour\n";
    let symbol = etymon_semantic::Symbol {
        kind: etymon_semantic::Kind::Function,
        name: "f".to_string(),
        start_line: 2,
        end_line: 3,
        fingerprint: [0; 32],
        sketch: Vec::new(),
        signature: String::new(),
    };

    assert_eq!(body_of(source, &symbol), "two\nthree");
}
