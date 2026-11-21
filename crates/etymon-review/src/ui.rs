//! Drawing, and the loop that reads keys.

use anyhow::Result;
use crossterm::event::{Event, KeyCode, KeyEventKind};
use etymon_semantic::{Change, DiffLine, Symbol, body_diff};
use ratatui::backend::TestBackend;
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};

use crate::app::{App, Row};

/// Runs the review until the user quits.
pub fn run(mut app: App) -> Result<()> {
    let mut terminal = ratatui::init();
    let result = event_loop(&mut terminal, &mut app);
    ratatui::restore();
    result
}

fn event_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        terminal.draw(|frame| draw(frame, app))?;
        if let Event::Key(key) = crossterm::event::read()? {
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match key.code {
                KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                KeyCode::Down | KeyCode::Char('j') => app.next(),
                KeyCode::Up | KeyCode::Char('k') => app.previous(),
                _ => {}
            }
        }
    }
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

fn render_list(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let items: Vec<ListItem> = app
        .rows()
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
        .collect();

    let mut state = ListState::default().with_selected(Some(app.selected()));
    frame.render_stateful_widget(
        List::new(items)
            .block(Block::bordered().title(" Changes "))
            .highlight_style(Style::new().add_modifier(Modifier::REVERSED)),
        area,
        &mut state,
    );
}

fn render_detail(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let mut lines: Vec<Line> = Vec::new();

    match app.selected_change() {
        Some((path, change)) => {
            lines.push(Line::from(Span::styled(
                label(symbol(change)).to_string(),
                Style::new().add_modifier(Modifier::BOLD),
            )));
            lines.push(Line::from(""));

            for line in describe(change) {
                lines.push(Line::from(line));
            }

            let callers = app.callers_of(&symbol(change).name);
            lines.push(Line::from(""));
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
                for caller in callers {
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

fn render_status(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let total = app.rows().len();
    let position = if total == 0 { 0 } else { app.selected() + 1 };

    frame.render_widget(
        Paragraph::new(Line::from(vec![
            Span::raw("q quit   j/k move   "),
            Span::styled(
                format!("{position}/{total}"),
                Style::new().add_modifier(Modifier::DIM),
            ),
        ])),
        area,
    );
}

/// The body of the selected symbol, old and new, with the lines that did not change
/// around it.
fn render_body(frame: &mut Frame, app: &App, area: ratatui::layout::Rect) {
    let mut lines: Vec<Line> = Vec::new();

    if let Some(body) = app.selected_body() {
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
    }
}

fn colour(change: &Change) -> Color {
    match change {
        Change::Added { .. } => Color::Green,
        Change::Removed { .. } => Color::Red,
        Change::Modified { .. } => Color::Yellow,
        Change::Moved { .. } | Change::Shifted { .. } => Color::Magenta,
        Change::Renamed { .. } => Color::Cyan,
    }
}

fn symbol(change: &Change) -> &Symbol {
    match change {
        Change::Moved { symbol, .. }
        | Change::Renamed { symbol, .. }
        | Change::Shifted { symbol, .. }
        | Change::Modified { symbol, .. }
        | Change::Added { symbol, .. }
        | Change::Removed { symbol, .. } => symbol,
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
    }
}
