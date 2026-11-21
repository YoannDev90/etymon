//! The screen, drawn without a terminal.

use std::collections::HashMap;

use etymon_review::{App, Body, Caller, key, render_once};
use etymon_semantic::{Change, Kind, Symbol};

fn symbol(name: &str, start: usize) -> Symbol {
    Symbol {
        kind: Kind::Function,
        name: name.to_string(),
        start_line: start,
        end_line: start + 3,
        fingerprint: [0; 32],
        sketch: Vec::new(),
    }
}

fn modified(name: &str, path: &str) -> Change {
    Change::Modified {
        symbol: symbol(name, 1),
        path: path.to_string(),
    }
}

fn render(app: &App) -> String {
    render_once(app, 100, 20)
}

#[test]
fn changes_are_grouped_under_their_file() {
    let app = App::new(
        vec![
            modified("parse", "src/lib.rs"),
            modified("render", "src/render.rs"),
        ],
        HashMap::new(),
        HashMap::new(),
    );

    let screen = render(&app);
    assert!(screen.contains("src/lib.rs"), "{screen}");
    assert!(screen.contains("src/render.rs"), "{screen}");
    assert!(screen.contains("modified function parse"), "{screen}");
    assert!(screen.contains("modified function render"), "{screen}");
}

#[test]
fn a_moved_symbol_is_filed_where_it_lives_now() {
    let app = App::new(
        vec![Change::Moved {
            symbol: symbol("walk", 1),
            from: "src/lib.rs".to_string(),
            to: "src/walk.rs".to_string(),
        }],
        HashMap::new(),
        HashMap::new(),
    );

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
    let app = App::new(
        vec![modified("parse", "src/lib.rs")],
        callers,
        HashMap::new(),
    );

    let screen = render(&app);
    assert!(screen.contains("called by 1"), "{screen}");
    assert!(screen.contains("render  src/render.rs:4"), "{screen}");
}

#[test]
fn moving_the_cursor_moves_the_detail() {
    let mut app = App::new(
        vec![
            modified("parse", "src/lib.rs"),
            modified("render", "src/render.rs"),
        ],
        HashMap::new(),
        HashMap::new(),
    );

    let first = render(&app);
    assert!(first.contains("the body changed"), "{first}");

    app.next();
    let second = render(&app);
    assert!(second.contains("src/render.rs"), "{second}");
    assert_ne!(first, second);
}

#[test]
fn the_cursor_stops_at_the_ends() {
    let mut app = App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        HashMap::new(),
    );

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
    let app = App::new(
        vec![modified("parse", "src/lib.rs")],
        HashMap::new(),
        bodies,
    );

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
