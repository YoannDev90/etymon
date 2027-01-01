//! Drawing, and the loop that reads keys.

use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind};
use etymon_semantic::{Change, DiffLine, Symbol, body_diff};
use ratatui::backend::TestBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::app::{App, ImpactRow, Outcome, Row, View, is_test, symbol};

/// Runs the review until the reader quits or opens another change.
pub fn run(mut app: App) -> Result<Outcome> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<Outcome> {
    loop {
        terminal.draw(|frame| draw(frame, app))?;
        let Event::Key(key) = crossterm::event::read()? else {
            continue;
        };
        if key.kind != KeyEventKind::Press {
            continue;
        }
        if let Some(outcome) = press(app, key.code) {
            return Ok(outcome);
        }
    }
}

/// What one keypress does, so that the keys are testable without a terminal.
pub fn press(app: &mut App, code: KeyCode) -> Option<Outcome> {
    match code {
        KeyCode::Char('q') | KeyCode::Esc => return Some(Outcome::Quit),
        KeyCode::Down | KeyCode::Char('j') => app.next(),
        KeyCode::Up | KeyCode::Char('k') => app.previous(),
        KeyCode::Tab => app.next_view(),
        KeyCode::BackTab => app.previous_view(),
        KeyCode::Char('1') => app.show(View::Impact),
        KeyCode::Char('2') => app.show(View::Changes),
        KeyCode::Char('3') => app.show(View::Queue),
        KeyCode::Char('a') => {
            let candidate = app.selected_candidate()?;
            return Some(Outcome::Ready {
                branch: candidate.label.clone(),
                ready: !candidate.approved,
            });
        }
        KeyCode::Enter => {
            let candidate = app.selected_candidate()?;
            return Some(Outcome::Open {
                from: candidate.from.clone(),
                to: candidate.to.clone(),
            });
        }
        _ => {}
    }
    None
}

/// The size of the terminal, or a sensible default when there is none.
#[must_use]
pub fn terminal_size() -> (u16, u16) {
    crossterm::terminal::size().unwrap_or((100, 24))
}

/// Draws one frame into a buffer and returns it as text.
///
/// Used by `review --once` and by the tests: the same drawing code, no terminal.
#[must_use]
pub fn render_once(app: &App, width: u16, height: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(width, height)).expect("test terminal");
    terminal
        .draw(|frame| draw(frame, app))
        .expect("drawing into a buffer cannot fail");

    let buffer = terminal.backend().buffer();
    let mut out = String::new();
    for y in 0..buffer.area.height {
        for x in 0..buffer.area.width {
            out.push_str(buffer[(x, y)].symbol());
        }
        out.push('\n');
    }
    out
}

/// Draws the whole screen.
pub fn draw(frame: &mut Frame, app: &App) {
    let [main, status] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(1)]).areas(frame.area());
    let [list, right] =
        Layout::horizontal([Constraint::Percentage(45), Constraint::Percentage(55)]).areas(main);
    let [facts, body] = Layout::vertical([Constraint::Length(9), Constraint::Min(3)]).areas(right);

    render_list(frame, app, list);
    render_detail(frame, app, facts);
    render_body(frame, app, body);
    render_status(frame, app, status);
}

/// The tabs across the top of the list, with the current one lit.
fn tabs(app: &App) -> Line<'static> {
    let mut spans = Vec::new();
    for view in View::ALL {
        let style = if view == app.view() {
            Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)
        } else {
            Style::new().add_modifier(Modifier::DIM)
        };
        spans.push(Span::raw(" "));
        spans.push(Span::styled(view.title(), style));
        spans.push(Span::raw(" "));
    }
    Line::from(spans)
}

fn render_list(frame: &mut Frame, app: &App, area: Rect) {
    let block = Block::bordered().title(tabs(app));
    let items: Vec<ListItem> = match app.view() {
        View::Impact => impact_items(app),
        View::Changes => change_items(app),
        View::Queue => queue_items(app),
    };

    if items.is_empty() {
        let empty = match app.view() {
            View::Impact => "no change here reaches any other symbol",
            View::Changes => "nothing changed",
            View::Queue => "nothing is waiting to be read",
        };
        frame.render_widget(
            Paragraph::new(Span::styled(
                empty,
                Style::new().add_modifier(Modifier::DIM),
            ))
            .block(block)
            .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    let mut state = ListState::default().with_selected(Some(app.selected()));
    frame.render_stateful_widget(
        List::new(items)
            .block(block)
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        area,
        &mut state,
    );
}

fn impact_items(app: &App) -> Vec<ListItem<'static>> {
    app.impact()
        .iter()
        .map(|row| match row {
            ImpactRow::Changed { change, .. } => ListItem::new(Line::from(vec![
                Span::styled(
                    format!("{} ", verb(change)),
                    Style::new().fg(colour(change)).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    label(symbol(change)),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
            ])),
            ImpactRow::Reached { reached, .. } => {
                let indent = "  ".repeat(reached.depth);
                let mut spans = vec![
                    Span::raw(format!("{indent}<- ")),
                    Span::styled(
                        reached.symbol.clone(),
                        if is_test(&reached.path, &reached.symbol) {
                            Style::new().fg(Color::Cyan)
                        } else {
                            Style::new()
                        },
                    ),
                    Span::styled(
                        format!("  {}:{}", reached.path, reached.line),
                        Style::new().add_modifier(Modifier::DIM),
                    ),
                ];
                if is_test(&reached.path, &reached.symbol) {
                    spans.push(Span::styled(
                        "  test",
                        Style::new().fg(Color::Cyan).add_modifier(Modifier::DIM),
                    ));
                }
                ListItem::new(Line::from(spans))
            }
        })
        .collect()
}

fn change_items(app: &App) -> Vec<ListItem<'static>> {
    app.rows()
        .iter()
        .map(|row| match row {
            Row::File { path, changes } => ListItem::new(Line::from(vec![
                Span::styled(path.clone(), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(
                    format!("  {changes}"),
                    Style::new().add_modifier(Modifier::DIM),
                ),
            ])),
            Row::Change { change, .. } => ListItem::new(Line::from(vec![
                Span::styled(
                    format!("  {:<9}", verb(change)),
                    Style::new().fg(colour(change)),
                ),
                Span::styled(label(symbol(change)), Style::new()),
            ])),
        })
        .collect()
}

fn queue_items(app: &App) -> Vec<ListItem<'static>> {
    app.queue()
        .iter()
        .map(|candidate| {
            let mut spans = vec![
                if !candidate.blocks.is_empty() {
                    Span::styled("\u{2717} ", Style::new().fg(Color::Red))
                } else if candidate.approved {
                    Span::styled("\u{2713} ", Style::new().fg(Color::Green))
                } else {
                    Span::raw("  ")
                },
                Span::styled(
                    format!("{:<20}", candidate.label),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    format!("{:>2} ahead", candidate.commits),
                    Style::new().add_modifier(Modifier::DIM),
                ),
            ];
            if candidate.shared() > 0 {
                spans.push(Span::styled(
                    format!("  !{}", candidate.shared()),
                    Style::new().fg(Color::Yellow),
                ));
            } else if candidate.agreed() > 0 {
                spans.push(Span::styled(
                    format!("  ={}", candidate.agreed()),
                    Style::new().add_modifier(Modifier::DIM),
                ));
            }
            if !candidate.owners.is_empty() {
                // The queue is narrow; the rule names are in the detail pane.
                spans.push(Span::styled(
                    "  \u{2696} policy",
                    Style::new().fg(Color::Magenta),
                ));
            }
            ListItem::new(Line::from(spans))
        })
        .collect()
}

fn render_detail(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();

    if app.view() == View::Queue {
        match app.selected_candidate() {
            Some(candidate) => {
                lines.push(Line::from(Span::styled(
                    candidate.label.clone(),
                    Style::new().add_modifier(Modifier::BOLD),
                )));
                lines.push(Line::from(candidate.note()));
                lines.push(Line::from(""));
                if !candidate.blocks.is_empty() {
                    for block in candidate.blocks.iter().take(3) {
                        lines.push(Line::from(Span::styled(
                            format!("blocked: {} {}", block.path, block.said),
                            Style::new().fg(Color::Red),
                        )));
                    }
                } else if candidate.approved {
                    lines.push(Line::from(Span::styled(
                        "ready: integrate --all will take it",
                        Style::new().fg(Color::Green),
                    )));
                }
                if !candidate.owners.is_empty() {
                    lines.push(Line::from(Span::styled(
                        format!("refused by {} until an owner approves", candidate.policy()),
                        Style::new().fg(Color::Magenta),
                    )));
                }

                if candidate.overlaps.is_empty() {
                    lines.push(Line::from(Span::styled(
                        "no other branch touches these symbols",
                        Style::new().add_modifier(Modifier::DIM),
                    )));
                } else {
                    for overlap in candidate.overlaps.iter().take(3) {
                        if overlap.symbols > 0 {
                            let mut text = format!(
                                "{} symbol{} also touched by {}",
                                overlap.symbols,
                                if overlap.symbols == 1 { "" } else { "s" },
                                overlap.with
                            );
                            if overlap.structural > 0 {
                                text.push_str(&format!(", {} structural", overlap.structural));
                            }
                            lines.push(Line::from(Span::styled(
                                text,
                                Style::new().fg(Color::Yellow),
                            )));
                        }
                        if overlap.agreed > 0 {
                            lines.push(Line::from(Span::styled(
                                format!(
                                    "{} symbol{} changed the same way by {}",
                                    overlap.agreed,
                                    if overlap.agreed == 1 { "" } else { "s" },
                                    overlap.with
                                ),
                                Style::new().add_modifier(Modifier::DIM),
                            )));
                        }
                    }
                }

                lines.push(Line::from(""));
                lines.push(Line::from(Span::styled(
                    if !candidate.blocks.is_empty() {
                        "enter opens the file it stopped on"
                    } else if candidate.approved {
                        "enter opens it   a takes the mark back"
                    } else {
                        "enter opens it   a marks it ready"
                    },
                    Style::new().add_modifier(Modifier::DIM),
                )));
            }
            None => lines.push(Line::from("select a change to review")),
        }
        frame.render_widget(
            Paragraph::new(lines)
                .block(Block::bordered().title(" Detail "))
                .wrap(Wrap { trim: false }),
            area,
        );
        return;
    }

    match app.selected_change() {
        Some((path, change)) => {
            let name = label(symbol(change));
            lines.push(Line::from(Span::styled(
                name.clone(),
                Style::new().add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));

            if let Some(reached) = app.selected_reached() {
                lines.push(Line::from(format!(
                    "reached by {} in {} step{}",
                    reached.through,
                    reached.depth,
                    if reached.depth == 1 { "" } else { "s" }
                )));
                lines.push(Line::from(""));
            } else {
                for line in describe(change) {
                    lines.push(Line::from(line));
                }
                lines.push(Line::from(""));
            }

            let callers = app.callers_of(symbol(change).name.as_str());
            if callers.is_empty() {
                lines.push(Line::from(Span::styled(
                    "no caller known in this repository",
                    Style::new().add_modifier(Modifier::DIM),
                )));
            } else {
                lines.push(Line::from(Span::styled(
                    format!("called by {}", callers.len()),
                    Style::new().add_modifier(Modifier::DIM),
                )));
                for caller in callers.iter().take(4) {
                    lines.push(Line::from(format!(
                        "  {}  {}:{}",
                        caller.from, caller.path, caller.line
                    )));
                }
            }

            lines.push(Line::from(""));
            lines.push(Line::from(Span::styled(
                path.to_string(),
                Style::new().add_modifier(Modifier::DIM),
            )));
        }
        None => lines.push(Line::from("select a change")),
    }

    frame.render_widget(
        Paragraph::new(lines)
            .block(Block::bordered().title(" Detail "))
            .wrap(Wrap { trim: false }),
        area,
    );
}

fn render_status(frame: &mut Frame, app: &App, area: Rect) {
    let total = app.len();
    let position = if total == 0 { 0 } else { app.selected() + 1 };

    let keys = if app.view() == View::Queue {
        "q quit  1/2/3 view  tab  j/k move  a ready  enter open"
    } else {
        "q quit   1/2/3 view   tab next   j/k move"
    };
    let mut spans = vec![
        Span::raw(keys),
        Span::styled(
            format!("   {position}/{total}"),
            Style::new().add_modifier(Modifier::DIM),
        ),
    ];

    if app.view() == View::Impact && !app.is_empty() {
        let reached = app.symbols_reached();
        let tests = app.tests_reached();
        spans.push(Span::styled(
            format!("   {reached} reached, {tests} test file(s)"),
            Style::new().add_modifier(Modifier::DIM),
        ));
    }

    if app.view() == View::Queue && !app.is_empty() {
        let conflicting = app.overlapping();
        let agreeing = app.agreeing();
        let blocked = app.blocked();
        // A blocked change is still marked ready: it is counted once, as blocked.
        let ready = app.ready().saturating_sub(blocked);
        let waiting = total - ready - blocked;
        let mut said = format!("   {waiting} waiting");
        for (count, name) in [
            (ready, "ready"),
            (conflicting, "conflicting"),
            (blocked, "blocked"),
        ] {
            if count > 0 {
                said.push_str(&format!(", {count} {name}"));
            }
        }
        if agreeing > 0 {
            said.push_str(&format!(", {agreeing} agreeing"));
        }
        spans.push(Span::styled(said, Style::new().add_modifier(Modifier::DIM)));
    }

    frame.render_widget(Paragraph::new(Line::from(spans)), area);
}

/// The body of the selected symbol, old and new, with the lines that did not change
/// around it.
fn render_body(frame: &mut Frame, app: &App, area: Rect) {
    let mut lines: Vec<Line> = Vec::new();

    if app.view() == View::Queue {
        lines.push(Line::from(Span::styled(
            "select a change to read its body",
            Style::new().add_modifier(Modifier::DIM),
        )));
    } else if let Some(body) = app.selected_body() {
        let old = body.old.as_deref().unwrap_or("");
        let new = body.new.as_deref().unwrap_or("");

        for line in body_diff(old, new) {
            lines.push(match line {
                DiffLine::Same(text) => Line::from(format!("  {text}")),
                DiffLine::Removed(text) => Line::from(Span::styled(
                    format!("- {text}"),
                    Style::new().fg(Color::Red),
                )),
                DiffLine::Added(text) => Line::from(Span::styled(
                    format!("+ {text}"),
                    Style::new().fg(Color::Green),
                )),
                DiffLine::Gap(count) => Line::from(Span::styled(
                    format!("… {count} unchanged"),
                    Style::new().add_modifier(Modifier::DIM),
                )),
            });
        }
    }

    frame.render_widget(
        Paragraph::new(lines).block(Block::bordered().title(" Body ")),
        area,
    );
}

/// The verb shown for a change.
fn verb(change: &Change) -> &'static str {
    match change {
        Change::Moved { .. } => "moved",
        Change::Renamed { .. } => "renamed",
        Change::Shifted {
            from_path, to_path, ..
        } => {
            if from_path == to_path {
                "renamed"
            } else {
                "moved"
            }
        }
        Change::Modified { .. } => "modified",
        Change::Added { .. } => "added",
        Change::Removed { .. } => "removed",
        Change::Split { .. } => "split",
        Change::Joined { .. } => "joined",
    }
}

fn colour(change: &Change) -> Color {
    match change {
        Change::Added { .. } => Color::Green,
        Change::Removed { .. } => Color::Red,
        Change::Modified { .. } => Color::Yellow,
        Change::Moved { .. } | Change::Shifted { .. } => Color::Magenta,
        Change::Renamed { .. } => Color::Cyan,
        Change::Split { .. } | Change::Joined { .. } => Color::Magenta,
    }
}

fn label(symbol: &Symbol) -> String {
    format!("{} {}", symbol.kind.as_str(), symbol.name)
}

/// The lines of the detail panel, below the title.
fn describe(change: &Change) -> Vec<String> {
    match change {
        Change::Moved { from, to, .. } => vec![format!("from {from}"), format!("to   {to}")],
        Change::Renamed { from, to, .. } => vec![format!("was  {from}"), format!("now  {to}")],
        Change::Shifted {
            from_path,
            from_name,
            to_path,
            similarity,
            ..
        } => {
            let percent = (similarity * 100.0).round() as u32;
            vec![
                format!("from {from_path}"),
                format!("to   {to_path}"),
                format!("was  {from_name}"),
                format!("{percent}% of the tokens are the same"),
            ]
        }
        Change::Modified { .. } => vec!["the body changed, the name did not".to_string()],
        Change::Added { .. } => vec!["new in this revision".to_string()],
        Change::Removed { .. } => vec!["gone from this revision".to_string()],
        Change::Split {
            from_path,
            into,
            coverage,
            ..
        } => {
            let mut lines = vec![format!(
                "was one symbol in {from_path}, now {} parts",
                into.len()
            )];
            for part in into {
                lines.push(format!("  {} in {}", part.symbol.name, part.path));
            }
            lines.push(format!(
                "{}% of the original tokens are still there",
                (coverage * 100.0).round() as u32
            ));
            lines
        }
        Change::Joined {
            from,
            into_path,
            coverage,
            ..
        } => {
            let mut lines = vec![format!("{} parts became one in {into_path}", from.len())];
            for part in from {
                lines.push(format!("  {} in {}", part.symbol.name, part.path));
            }
            lines.push(format!(
                "{}% of the parts' tokens are in it",
                (coverage * 100.0).round() as u32
            ));
            lines
        }
    }
}
