//! What the review shows, and where the cursor is.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use etymon_semantic::Change;

/// One call edge, as the graph knows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// Qualified name of the caller.
    pub from: String,
    /// File holding the caller.
    pub from_path: String,
    /// Qualified name of the callee.
    pub to: String,
    /// File holding the callee.
    pub to_path: String,
    /// Line of the call.
    pub line: usize,
}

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

/// A symbol a change reaches, and how far away it is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reached {
    /// Qualified name of the reached symbol.
    pub symbol: String,
    /// File holding it.
    pub path: String,
    /// Line where it calls what leads to the change.
    pub line: usize,
    /// One for a direct caller, two for its caller, and so on.
    pub depth: usize,
    /// The symbol it calls, which is nearer to the change.
    pub through: String,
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
        change: Box<Change>,
    },
}

/// A line of the impact list: a changed symbol, or something its change reaches.
#[derive(Clone, Debug, PartialEq)]
pub enum ImpactRow {
    /// The change everything below it follows from.
    Changed {
        /// File holding the symbol.
        path: String,
        /// The change itself.
        change: Change,
    },
    /// A symbol that calls the change, or calls something that does.
    Reached {
        /// File holding the changed symbol.
        path: String,
        /// The change it follows from.
        change: Change,
        /// The symbol reached.
        reached: Box<Reached>,
    },
}

/// Another change waiting to be read that touches the same symbols.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Overlap {
    /// What to call the other change, usually the branch.
    pub with: String,
    /// Symbols both touched, where they did not make the same change.
    pub symbols: usize,
    /// Symbols both touched and changed the same way.
    pub agreed: usize,
    /// Of those, the ones no text merge can settle.
    pub structural: usize,
}

/// A file a merge stops on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    /// The path.
    pub path: String,
    /// What is in the way, such as "lines 2-2".
    pub said: String,
}

/// A change waiting to be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// What to call it, usually the branch.
    pub label: String,
    /// Older revision.
    pub from: String,
    /// Newer revision.
    pub to: String,
    /// How many commits the older revision does not have.
    pub commits: usize,
    /// Whether a reviewer marked this exact change ready to integrate.
    pub approved: bool,
    /// Whether the last attempt to integrate it stopped, and where.
    pub blocks: Vec<Block>,
    /// The other changes that touch the same symbols.
    pub overlaps: Vec<Overlap>,
    /// The `OWNERS.toml` rules that would refuse this change as it stands, so a
    /// reviewer sees the policy before asking why the merge said no.
    pub owners: Vec<String>,
}

impl Candidate {
    /// How many symbols it shares with other changes.
    #[must_use]
    pub fn shared(&self) -> usize {
        self.overlaps.iter().map(|overlap| overlap.symbols).sum()
    }

    /// How many symbols other changes touched and changed the same way.
    #[must_use]
    pub fn agreed(&self) -> usize {
        self.overlaps.iter().map(|overlap| overlap.agreed).sum()
    }

    /// How many of those no text merge can settle.
    #[must_use]
    pub fn structural(&self) -> usize {
        self.overlaps.iter().map(|overlap| overlap.structural).sum()
    }

    /// The rules that would refuse it, as one line, or nothing when it is free.
    #[must_use]
    pub fn policy(&self) -> String {
        if self.owners.is_empty() {
            return String::new();
        }
        format!("policy: {}", self.owners.join(", "))
    }

    /// What it is, in one line.
    #[must_use]
    pub fn note(&self) -> String {
        if self.commits == 1 {
            "1 commit the older revision does not have".to_string()
        } else {
            format!("{} commits the older revision does not have", self.commits)
        }
    }
}

/// What the reader asked for when the screen closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Nothing more.
    Quit,
    /// Open another change.
    Open {
        /// Older revision.
        from: String,
        /// Newer revision.
        to: String,
    },
    /// Mark a waiting change ready to integrate, or take the mark back.
    Ready {
        /// The branch to mark.
        branch: String,
        /// Whether it becomes ready or stops being ready.
        ready: bool,
    },
}

/// Which of the three screens is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    /// What a change reaches through the call graph.
    Impact,
    /// The changes themselves, by symbol.
    Changes,
    /// The changes waiting to be read.
    Queue,
}

impl View {
    /// The views, in the order the tabs are drawn.
    pub const ALL: [Self; 3] = [Self::Impact, Self::Changes, Self::Queue];

    /// Position in [`View::ALL`].
    #[must_use]
    pub fn index(self) -> usize {
        match self {
            Self::Impact => 0,
            Self::Changes => 1,
            Self::Queue => 2,
        }
    }

    /// Name shown on the tab.
    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::Impact => "Impact",
            Self::Changes => "Changes",
            Self::Queue => "Queue",
        }
    }

    /// The next view, wrapping.
    #[must_use]
    pub fn next(self) -> Self {
        Self::ALL[(self.index() + 1) % Self::ALL.len()]
    }

    /// The previous view, wrapping.
    #[must_use]
    pub fn previous(self) -> Self {
        Self::ALL[(self.index() + Self::ALL.len() - 1) % Self::ALL.len()]
    }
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

/// Whether a path looks like a test.
///
/// A reviewer wants to know which tests a change reaches, and nothing in the language
/// says it: the paths and names everybody uses are the best that is on offer.
#[must_use]
pub fn is_test(path: &str, symbol: &str) -> bool {
    let path = path.to_ascii_lowercase();
    path.starts_with("tests/")
        || path.contains("/tests/")
        || path.contains("/test/")
        || path.ends_with("_test.rs")
        || path.ends_with("_tests.rs")
        || path.ends_with("_test.go")
        || path.ends_with("_spec.rb")
        || path.starts_with("test_")
        || path.contains("/test_")
        || symbol.starts_with("test")
        || symbol.starts_with("should_")
}

/// What changing `symbol` reaches, nearest first.
///
/// A change to a symbol breaks whoever calls it, and whoever calls them may have to
/// change too. `limit` caps the walk: a call graph is not a tree, and the reach of a
/// widely used name is the whole program.
#[must_use]
pub fn reach(calls: &[Call], symbol: &str, limit: usize) -> Vec<Reached> {
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut frontier: BTreeSet<String> = [symbol.to_string()].into_iter().collect();
    let mut reached = Vec::new();

    for depth in 1..=limit {
        let mut next = BTreeSet::new();
        for call in calls {
            let Some(through) = frontier
                .iter()
                .find(|target| answers_to(&call.to, target))
                .cloned()
            else {
                continue;
            };
            // A symbol that calls itself is not reached by its own change.
            if answers_to(&call.from, symbol) {
                continue;
            }
            if !seen.insert((call.from_path.clone(), call.from.clone())) {
                continue;
            }
            reached.push(Reached {
                symbol: call.from.clone(),
                path: call.from_path.clone(),
                line: call.line,
                depth,
                through,
            });
            next.insert(call.from.clone());
        }
        if next.is_empty() {
            break;
        }
        frontier = next;
    }

    reached.sort_by(|a, b| {
        (a.depth, &a.path, a.line, &a.symbol).cmp(&(b.depth, &b.path, b.line, &b.symbol))
    });
    reached
}

/// Whether a qualified name answers to a name typed by hand.
fn answers_to(qualified: &str, name: &str) -> bool {
    qualified == name || qualified.ends_with(&format!("::{name}"))
}

/// The state of the review screen.
pub struct App {
    changes: Vec<Change>,
    rows: Vec<Row>,
    impact: Vec<ImpactRow>,
    queue: Vec<Candidate>,
    view: View,
    selected: [usize; 3],
    callers: HashMap<String, Vec<Caller>>,
    bodies: HashMap<String, Body>,
    depth: usize,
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
        for change in &changes {
            by_path
                .entry(path_of(change).to_string())
                .or_default()
                .push(change.clone());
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
                    change: Box::new(change),
                });
            }
        }

        let selected = rows
            .iter()
            .position(|row| matches!(row, Row::Change { .. }))
            .unwrap_or(0);

        Self {
            changes,
            rows,
            impact: Vec::new(),
            queue: Vec::new(),
            view: View::Impact,
            selected: [0, selected, 0],
            callers,
            bodies,
            depth: 3,
        }
    }

    /// Adds the call graph, which is what the impact screen is read from.
    #[must_use]
    pub fn with_calls(mut self, calls: &[Call]) -> Self {
        self.impact.clear();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for change in &self.changes {
            let path = path_of(change).to_string();
            let symbol = symbol(change).name.clone();
            if !seen.insert(format!("{path}::{symbol}")) {
                continue;
            }
            self.impact.push(ImpactRow::Changed {
                path: path.clone(),
                change: change.clone(),
            });
            for reached in reach(calls, &symbol, self.depth) {
                self.impact.push(ImpactRow::Reached {
                    path: path.clone(),
                    change: change.clone(),
                    reached: Box::new(reached),
                });
            }
        }
        self
    }

    /// Adds the changes waiting to be read, the ready ones first.
    ///
    /// The order within each group is the one given, which is oldest first: what a
    /// reviewer approved goes to the top because that is what happens next.
    #[must_use]
    pub fn with_queue(mut self, queue: Vec<Candidate>) -> Self {
        self.queue = queue;
        // Blocked first: it is the only thing that cannot wait. Then what was
        // approved, then the rest, each group in the order it was given.
        self.queue.sort_by_key(|candidate| {
            if !candidate.blocks.is_empty() {
                0
            } else if candidate.approved {
                1
            } else {
                2
            }
        });
        self
    }

    /// How many waiting changes a merge stopped on.
    #[must_use]
    pub fn blocked(&self) -> usize {
        self.queue
            .iter()
            .filter(|candidate| !candidate.blocks.is_empty())
            .count()
    }

    /// Puts the cursor on the first row about `path`, if there is one.
    ///
    /// Opening a blocked change lands on the file that stopped it, so that the body
    /// under the cursor is the code the merge could not settle.
    pub fn focus(&mut self, path: &str) {
        // The first change inside the file reads better than its heading: the detail
        // pane then says what the change does instead of asking for a selection.
        let at = self
            .rows
            .iter()
            .position(|row| matches!(row, Row::Change { path: heading, .. } if heading == path))
            .or_else(|| {
                self.rows.iter().position(
                    |row| matches!(row, Row::File { path: heading, .. } if heading == path),
                )
            });
        if let Some(at) = at {
            self.selected[View::Changes.index()] = at;
        }
    }

    /// How many waiting changes are ready.
    #[must_use]
    pub fn ready(&self) -> usize {
        self.queue
            .iter()
            .filter(|candidate| candidate.approved)
            .count()
    }

    /// How far the impact walk goes.
    #[must_use]
    pub fn depth(&self) -> usize {
        self.depth
    }

    /// The rows, in display order.
    #[must_use]
    pub fn rows(&self) -> &[Row] {
        &self.rows
    }

    /// The impact rows, in display order.
    #[must_use]
    pub fn impact(&self) -> &[ImpactRow] {
        &self.impact
    }

    /// The changes waiting to be read.
    #[must_use]
    pub fn queue(&self) -> &[Candidate] {
        &self.queue
    }

    /// The changes, in the order they were given.
    #[must_use]
    pub fn changes(&self) -> &[Change] {
        &self.changes
    }

    /// Which screen is showing.
    #[must_use]
    pub fn view(&self) -> View {
        self.view
    }

    /// Switches screens.
    pub fn show(&mut self, view: View) {
        self.view = view;
    }

    /// Switches to the next screen.
    pub fn next_view(&mut self) {
        self.view = self.view.next();
    }

    /// Switches to the previous screen.
    pub fn previous_view(&mut self) {
        self.view = self.view.previous();
    }

    /// How many rows the current screen has.
    #[must_use]
    pub fn len(&self) -> usize {
        match self.view {
            View::Impact => self.impact.len(),
            View::Changes => self.rows.len(),
            View::Queue => self.queue.len(),
        }
    }

    /// Whether the current screen is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Index of the selected row, on the current screen.
    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected[self.view.index()]
    }

    /// Moves the cursor down.
    pub fn next(&mut self) {
        let at = self.view.index();
        if self.selected[at] + 1 < self.len() {
            self.selected[at] += 1;
        }
    }

    /// Moves the cursor up.
    pub fn previous(&mut self) {
        let at = self.view.index();
        self.selected[at] = self.selected[at].saturating_sub(1);
    }

    /// The change under the cursor, with the file it belongs to.
    #[must_use]
    pub fn selected_change(&self) -> Option<(&str, &Change)> {
        match self.view {
            View::Changes => match self.rows.get(self.selected())? {
                Row::Change { path, change } => Some((path, change.as_ref())),
                Row::File { .. } => None,
            },
            View::Impact => match self.impact.get(self.selected())? {
                ImpactRow::Changed { path, change } | ImpactRow::Reached { path, change, .. } => {
                    Some((path, change))
                }
            },
            View::Queue => None,
        }
    }

    /// The reached symbol under the cursor, when the impact screen has one.
    #[must_use]
    pub fn selected_reached(&self) -> Option<&Reached> {
        match self.view {
            View::Impact => match self.impact.get(self.selected())? {
                ImpactRow::Reached { reached, .. } => Some(reached.as_ref()),
                ImpactRow::Changed { .. } => None,
            },
            _ => None,
        }
    }

    /// The candidate under the cursor, when the queue screen has one.
    #[must_use]
    pub fn selected_candidate(&self) -> Option<&Candidate> {
        if self.view != View::Queue {
            return None;
        }
        self.queue.get(self.selected())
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

    /// How many of the waiting changes touch symbols another one also touches.
    #[must_use]
    pub fn overlapping(&self) -> usize {
        self.queue
            .iter()
            .filter(|candidate| candidate.shared() > 0)
            .count()
    }

    /// How many of the waiting changes touch symbols another one changed the same way.
    #[must_use]
    pub fn agreeing(&self) -> usize {
        self.queue
            .iter()
            .filter(|candidate| candidate.shared() == 0 && candidate.agreed() > 0)
            .count()
    }

    /// How many files holding tests the changes reach.
    #[must_use]
    pub fn tests_reached(&self) -> usize {
        let mut paths: BTreeSet<&str> = BTreeSet::new();
        for row in &self.impact {
            if let ImpactRow::Reached { reached, .. } = row
                && is_test(&reached.path, &reached.symbol)
            {
                paths.insert(&reached.path);
            }
        }
        paths.len()
    }

    /// How many symbols the changes reach, tests included.
    #[must_use]
    pub fn symbols_reached(&self) -> usize {
        self.impact
            .iter()
            .filter(|row| matches!(row, ImpactRow::Reached { .. }))
            .count()
    }
}

/// The symbol a change is about, as it is now.
pub(crate) fn symbol(change: &Change) -> &etymon_semantic::Symbol {
    match change {
        Change::Moved { symbol, .. }
        | Change::Renamed { symbol, .. }
        | Change::Shifted { symbol, .. }
        | Change::Modified { symbol, .. }
        | Change::Added { symbol, .. }
        | Change::Removed { symbol, .. } => symbol,
        Change::Split { from, .. } => from,
        Change::Joined { into, .. } => into,
    }
}

/// The file a change is filed under: where the symbol is now.
pub(crate) fn path_of(change: &Change) -> &str {
    match change {
        Change::Moved { to, .. } | Change::Shifted { to_path: to, .. } => to,
        Change::Renamed { path, .. }
        | Change::Modified { path, .. }
        | Change::Added { path, .. }
        | Change::Removed { path, .. } => path,
        Change::Split { from_path, .. } => from_path,
        Change::Joined { into_path, .. } => into_path,
    }
}
