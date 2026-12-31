//! The screen, drawn without a terminal.

use std::collections::HashMap;

use etymon_review::{App, Body, Caller, View, key, render_once};
use etymon_semantic::{Change, Kind, Symbol};

fn symbol(name: &str, start: usize) -> Symbol {
    Symbol {
        kind: Kind::Function,
        name: name.to_string(),
        start_line: start,
        end_line: start + 3,
        fingerprint: [0; 32],
        sketch: Vec::new(),
        signature: String::new(),
    }
}

fn modified(name: &str, path: &str) -> Change {
    Change::Modified {
        symbol: symbol(name, 1),
        path: path.to_string(),
        signature_changed: false,
        from_signature: String::new(),
    }
}

fn render(app: &App) -> String {
    render_once(app, 100, 20)
}

/// These tests read the changes screen; the impact screen is covered further down.
fn on_changes(app: App) -> App {
    let mut app = app;
    app.show(View::Changes);
    app
}

#[test]
fn changes_are_grouped_under_their_file() {
    let app = on_changes(App::new(
        vec![
            modified("parse", "src/lib.rs"),
            modified("render", "src/render.rs"),
        ],
        HashMap::new(),
        HashMap::new(),
    ));

    let screen = render(&app);
    assert!(screen.contains("src/lib.rs"), "{screen}");
    assert!(screen.contains("src/render.rs"), "{screen}");
    assert!(screen.contains("modified function parse"), "{screen}");
    assert!(screen.contains("modified function render"), "{screen}");
}

#[test]
fn a_moved_symbol_is_filed_where_it_lives_now() {
    let app = on_changes(App::new(
        vec![Change::Moved {
            symbol: symbol("walk", 1),
            from: "src/lib.rs".to_string(),
            to: "src/walk.rs".to_string(),
        }],
        HashMap::new(),
        HashMap::new(),
    ));

    let screen = render(&app);
    // The heading counts the changes it holds, so it is the file row and not the
    // "from src/lib.rs" line of the detail panel.
    assert!(
        screen.lines().any(|line| line.contains("src/walk.rs  1")),
        "{screen}"
    );
}

#[test]
fn the_detail_panel_shows_the_callers_of_the_selected_symbol() {
    let mut callers = HashMap::new();
    callers.insert(
        "parse".to_string(),
        vec![Caller {
            from: "render".to_string(),
            path: "src/render.rs".to_string(),
            line: 4,
        }],
    );
    let app = on_changes(App::new(
        vec![modified("parse", "src/lib.rs")],
        callers,
        HashMap::new(),
    ));

    let screen = render(&app);
    assert!(screen.contains("called by 1"), "{screen}");
    assert!(screen.contains("render  src/render.rs:4"), "{screen}");
}

#[test]
fn moving_the_cursor_moves_the_detail() {
    let mut app = on_changes(App::new(
        vec![
            modified("parse", "src/lib.rs"),
            modified("render", "src/render.rs"),
        ],
        HashMap::new(),
        HashMap::new(),
    ));

    let first = render(&app);
    assert!(first.contains("the body changed"), "{first}");

    app.next();
    let second = render(&app);
    assert!(second.contains("src/render.rs"), "{second}");
    assert_ne!(first, second);
}

#[test]
fn the_cursor_stops_at_the_ends() {
    let mut app = on_changes(App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        HashMap::new(),
    ));

    app.previous();
    assert_eq!(app.selected(), 0);
    app.next();
    app.next();
    assert_eq!(app.selected(), app.rows().len() - 1);
}

#[test]
fn an_empty_comparison_says_nothing_rather_than_panicking() {
    let app = App::new(Vec::new(), HashMap::new(), HashMap::new());
    let screen = render(&app);
    assert!(screen.contains("0/0"), "{screen}");
}

#[test]
fn the_body_pane_shows_what_changed_inside_the_symbol() {
    let mut bodies = HashMap::new();
    bodies.insert(
        key("src/lib.rs", "parse"),
        Body {
            old: Some("fn parse(input: &str) -> usize {\n    tokenize(input)\n}".to_string()),
            new: Some(
                "fn parse(input: &str, twice: bool) -> usize {\n    let n = tokenize(input);\n    if twice { n * 2 } else { n }\n}"
                    .to_string(),
            ),
        },
    );
    let app = on_changes(App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        bodies,
    ));

    let screen = render(&app);
    assert!(screen.contains("Body"), "{screen}");
    assert!(
        screen.contains("- fn parse(input: &str) -> usize {"),
        "{screen}"
    );
    assert!(
        screen.contains("+ fn parse(input: &str, twice: bool) -> usize {"),
        "{screen}"
    );
    assert!(screen.contains("  }"), "{screen}");
}

#[test]
fn a_symbol_without_bodies_says_nothing_in_the_body_pane() {
    let app = App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        HashMap::new(),
    );

    let screen = render(&app);
    assert!(screen.contains("Body"), "{screen}");
    assert!(!screen.contains("+ "), "{screen}");
}

fn call(from: &str, from_path: &str, to: &str, line: usize) -> etymon_review::Call {
    etymon_review::Call {
        from: from.to_string(),
        from_path: from_path.to_string(),
        to: to.to_string(),
        to_path: "src/lib.rs".to_string(),
        line,
    }
}

#[test]
fn the_impact_screen_opens_on_what_the_change_reaches() {
    let calls = vec![
        call("render", "src/render.rs", "parse", 4),
        call("test_render", "tests/render.rs", "render", 4),
    ];
    let mut app = App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        HashMap::new(),
    )
    .with_calls(&calls);

    assert_eq!(app.view(), View::Impact);
    let screen = render(&app);
    assert!(screen.contains("modified function parse"), "{screen}");
    assert!(screen.contains("<- render"), "{screen}");
    assert!(screen.contains("<- test_render"), "{screen}");
    assert!(screen.contains("tests/render.rs:4"), "{screen}");
    assert!(screen.contains("2 reached, 1 test file(s)"), "{screen}");

    // Moving onto the caller says how it is reached.
    app.next();
    let screen = render(&app);
    assert!(screen.contains("reached by parse in 1 step"), "{screen}");

    app.next();
    let screen = render(&app);
    assert!(screen.contains("reached by render in 2 steps"), "{screen}");
}

#[test]
fn a_change_that_reaches_nothing_says_so() {
    let app = App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        HashMap::new(),
    )
    .with_calls(&[]);
    let screen = render(&app);
    assert!(screen.contains("modified function parse"), "{screen}");
    assert!(screen.contains("0 reached, 0 test file(s)"), "{screen}");
}

#[test]
fn the_queue_says_what_is_waiting() {
    let app = App::new(Vec::new(), HashMap::new(), HashMap::new()).with_queue(vec![
        etymon_review::Candidate {
            label: "feature".to_string(),
            from: "aaaa".to_string(),
            to: "bbbb".to_string(),
            commits: 2,
            approved: false,
            blocks: Vec::new(),
            overlaps: Vec::new(),
            owners: Vec::new(),
        },
    ]);
    let mut app = app;
    app.show(View::Queue);

    let screen = render(&app);
    assert!(screen.contains("feature"), "{screen}");
    assert!(
        screen.contains("2 commits the older revision does not have"),
        "{screen}"
    );
    assert!(screen.contains("enter opens it"), "{screen}");
    assert_eq!(
        app.selected_candidate()
            .map(|candidate| candidate.to.as_str()),
        Some("bbbb")
    );
}

#[test]
fn the_walk_stops_at_the_depth_it_is_given() {
    let calls = vec![
        call("a", "src/a.rs", "parse", 1),
        call("b", "src/b.rs", "a", 2),
        call("c", "src/c.rs", "b", 3),
    ];
    let reached = etymon_review::reach(&calls, "parse", 2);
    let names: Vec<&str> = reached.iter().map(|found| found.symbol.as_str()).collect();
    assert_eq!(names, ["a", "b"], "the walk went further than it was told");
    assert_eq!(reached[0].depth, 1);
    assert_eq!(reached[1].depth, 2);
}

#[test]
fn a_symbol_that_calls_itself_is_not_reached_by_its_own_change() {
    let calls = vec![call("parse", "src/lib.rs", "parse", 3)];
    assert!(etymon_review::reach(&calls, "parse", 3).is_empty());
}

#[test]
fn a_test_is_recognised_by_where_it_lives_or_what_it_is_called() {
    assert!(etymon_review::is_test("tests/cli.rs", "anything"));
    assert!(etymon_review::is_test("src/store_tests.rs", "anything"));
    assert!(etymon_review::is_test("src/lib.rs", "test_parse"));
    assert!(!etymon_review::is_test("src/lib.rs", "parse"));
}

#[test]
fn the_queue_says_which_branches_touch_the_same_symbols() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new()).with_queue(vec![
        etymon_review::Candidate {
            label: "feature-a".to_string(),
            from: "aaaa".to_string(),
            to: "bbbb".to_string(),
            commits: 3,
            approved: false,
            blocks: Vec::new(),
            overlaps: vec![etymon_review::Overlap {
                with: "feature-b".to_string(),
                symbols: 2,
                agreed: 0,
                structural: 1,
            }],
            owners: Vec::new(),
        },
        etymon_review::Candidate {
            label: "feature-b".to_string(),
            from: "aaaa".to_string(),
            to: "cccc".to_string(),
            commits: 1,
            approved: false,
            blocks: Vec::new(),
            overlaps: vec![etymon_review::Overlap {
                with: "feature-a".to_string(),
                symbols: 2,
                agreed: 0,
                structural: 1,
            }],
            owners: Vec::new(),
        },
    ]);
    app.show(View::Queue);

    let screen = render(&app);
    assert!(screen.contains("!2"), "{screen}");
    assert!(
        screen.contains("2 symbols also touched by feature-b, 1 structural"),
        "{screen}"
    );
    assert!(screen.contains("2 waiting, 2 conflicting"), "{screen}");
    assert_eq!(app.overlapping(), 2);
}

#[test]
fn the_queue_says_when_two_branches_made_the_same_change() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new()).with_queue(vec![
        etymon_review::Candidate {
            label: "fix-a".to_string(),
            from: "aaaa".to_string(),
            to: "bbbb".to_string(),
            commits: 1,
            approved: false,
            blocks: Vec::new(),
            overlaps: vec![etymon_review::Overlap {
                with: "fix-b".to_string(),
                symbols: 0,
                agreed: 2,
                structural: 0,
            }],
            owners: Vec::new(),
        },
    ]);
    app.show(View::Queue);

    let screen = render(&app);
    assert!(screen.contains("=2"), "{screen}");
    assert!(
        screen.contains("2 symbols changed the same way by fix-b"),
        "{screen}"
    );
    assert!(!screen.contains("!2"), "{screen}");
    assert_eq!(app.agreeing(), 1);
    assert_eq!(app.overlapping(), 0);
}

#[test]
fn the_queue_says_which_rule_would_refuse_a_change() {
    let mut refused = waiting("feature-a", false);
    refused.owners = vec!["public-api".to_string()];
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new())
        .with_queue(vec![refused, waiting("feature-b", false)]);
    app.show(View::Queue);

    let screen = render(&app);
    assert!(screen.contains("\u{2696} policy"), "{screen}");
    assert!(
        screen.contains("refused by policy: public-api until an owner approves"),
        "{screen}"
    );
}

fn waiting(label: &str, approved: bool) -> etymon_review::Candidate {
    etymon_review::Candidate {
        label: label.to_string(),
        from: "aaaa".to_string(),
        to: "bbbb".to_string(),
        commits: 1,
        approved,
        blocks: Vec::new(),
        overlaps: Vec::new(),
        owners: Vec::new(),
    }
}

#[test]
fn a_ready_change_sits_above_the_waiting_ones() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new())
        .with_queue(vec![waiting("first", false), waiting("second", true)]);

    assert_eq!(app.queue()[0].label, "second");
    assert_eq!(app.ready(), 1);

    app.show(View::Queue);
    let screen = render(&app);
    assert!(screen.contains("1 waiting, 1 ready"), "{screen}");
    assert!(
        screen.contains("ready: integrate --all will take it"),
        "{screen}"
    );
}

#[test]
fn pressing_a_marks_the_change_under_the_cursor_ready() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new())
        .with_queue(vec![waiting("feature", false)]);
    app.show(View::Queue);

    let outcome = etymon_review::press(&mut app, crossterm::event::KeyCode::Char('a'));
    assert_eq!(
        outcome,
        Some(etymon_review::Outcome::Ready {
            branch: "feature".to_string(),
            ready: true,
        })
    );
}

#[test]
fn pressing_a_on_a_ready_change_takes_the_mark_back() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new())
        .with_queue(vec![waiting("feature", true)]);
    app.show(View::Queue);

    let outcome = etymon_review::press(&mut app, crossterm::event::KeyCode::Char('a'));
    assert_eq!(
        outcome,
        Some(etymon_review::Outcome::Ready {
            branch: "feature".to_string(),
            ready: false,
        })
    );
}

fn stopped(label: &str) -> etymon_review::Candidate {
    etymon_review::Candidate {
        label: label.to_string(),
        from: "aaaa".to_string(),
        to: "bbbb".to_string(),
        commits: 1,
        approved: true,
        blocks: vec![etymon_review::Block {
            path: "src/lib.rs".to_string(),
            said: "lines 2-2".to_string(),
        }],
        overlaps: Vec::new(),
        owners: Vec::new(),
    }
}

#[test]
fn a_change_a_merge_stopped_on_sits_above_everything_else() {
    let mut app = App::new(Vec::new(), HashMap::new(), HashMap::new()).with_queue(vec![
        waiting("plain", false),
        waiting("marked", true),
        stopped("stuck"),
    ]);
    assert_eq!(app.queue()[0].label, "stuck");
    assert_eq!(app.blocked(), 1);

    app.show(View::Queue);
    let screen = render(&app);
    assert!(screen.contains("\u{2717} stuck"), "{screen}");
    assert!(screen.contains("blocked: src/lib.rs lines 2-2"), "{screen}");
    assert!(
        screen.contains("enter opens the file it stopped on"),
        "{screen}"
    );
    assert!(screen.contains("1 waiting, 1 ready, 1 blocked"), "{screen}");
}

#[test]
fn opening_a_stopped_change_lands_on_the_file_that_stopped_it() {
    let changes = vec![
        modified("other", "src/other.rs"),
        modified("lib", "src/lib.rs"),
    ];
    let mut app = on_changes(App::new(changes, HashMap::new(), HashMap::new()));

    // Files are grouped in path order: src/lib.rs fills rows 0 and 1, src/other.rs 2 and 3.
    app.focus("src/other.rs");
    assert_eq!(app.selected(), 3);
}
