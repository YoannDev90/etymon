//! What the review shows, and where the cursor is.

use std::collections::{BTreeMap, HashMap};

use etymon_semantic::Change;

/// One caller of a symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Caller {
    /// Qualified name of the caller.
    pub from: String,
    /// File holding the caller.
    pub path: String,
    /// Line of the call.
    pub line: usize,
}

/// A line of the list: a file heading, or a change inside it.
#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// The heading of a file.
    File {
        /// File being headed.
        path: String,
        /// How many changes it holds.
        changes: usize,
    },
    /// One change, inside a file.
    Change {
        /// File it belongs to.
        path: String,
        /// The change itself.
        change: Change,
    },
}

/// The two bodies of a changed symbol, when the file could be read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Body {
    /// The body in the older revision.
    pub old: Option<String>,
    /// The body in the newer revision.
    pub new: Option<String>,
}

/// The key under which a symbol's bodies are stored.
#[must_use]
pub fn key(path: &str, name: &str) -> String {
    format!("{path}::{name}")
}

/// The state of the review screen.
pub struct App {
    rows: Vec<Row>,
    selected: usize,
    callers: HashMap<String, Vec<Caller>>,
    bodies: HashMap<String, Body>,
}

impl App {
    /// Builds the screen from a comparison and the callers of the newer revision.
    #[must_use]
    pub fn new(
        changes: Vec<Change>,
        callers: HashMap<String, Vec<Caller>>,
        bodies: HashMap<String, Body>,
    ) -> Self {
        let mut by_path: BTreeMap<String, Vec<Change>> = BTreeMap::new();
        for change in changes {
            by_path
                .entry(path_of(&change).to_string())
                .or_default()
                .push(change);
        }

        let mut rows = Vec::new();
        for (path, changes) in by_path {
            rows.push(Row::File {
                path: path.clone(),
                changes: changes.len(),
            });
            for change in changes {
                rows.push(Row::Change {
                    path: path.clone(),
                    change,
                });
            }
        }

        let selected = rows
            .iter()
            .position(|row| matches!(row, Row::Change { .. }))
            .unwrap_or(0);

        Self {
            rows,
            selected,
            callers,
            bodies,
        }
    }

    /// The rows, in display order.
    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// Index of the selected row.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    /// Moves the cursor down.
    pub fn next(&mut self) {
        if self.selected + 1 < self.rows.len() {
            self.selected += 1;
        }
    }

    /// Moves the cursor up.
    pub fn previous(&mut self) {
        self.selected = self.selected.saturating_sub(1);
    }

    /// The change under the cursor, with the file it belongs to.
    #[must_use]
    pub fn selected_change(&self) -> Option<(&str, &Change)> {
        match self.rows.get(self.selected)? {
            Row::Change { path, change } => Some((path, change)),
            Row::File { .. } => None,
        }
    }

    /// The bodies of the selected symbol, when they were read.
    #[must_use]
    pub fn selected_body(&self) -> Option<&Body> {
        let (path, change) = self.selected_change()?;
        self.bodies.get(&key(path, &symbol(change).name))
    }

    /// The callers of a symbol, as far as the graph knows them.
    #[must_use]
    pub fn callers_of(&self, symbol: &str) -> &[Caller] {
        self.callers.get(symbol).map_or(&[], Vec::as_slice)
    }
}

/// The symbol a change is about, as it is now.
fn symbol(change: &Change) -> &etymon_semantic::Symbol {
    match change {
        Change::Moved { symbol, .. }
        | Change::Renamed { symbol, .. }
        | Change::Shifted { symbol, .. }
        | Change::Modified { symbol, .. }
        | Change::Added { symbol, .. }
        | Change::Removed { symbol, .. } => symbol,
    }
}

/// The file a change is filed under: where the symbol is now.
fn path_of(change: &Change) -> &str {
    match change {
        Change::Moved { to, .. } | Change::Shifted { to_path: to, .. } => to,
        Change::Renamed { path, .. }
        | Change::Modified { path, .. }
        | Change::Added { path, .. }
        | Change::Removed { path, .. } => path,
    }
}
