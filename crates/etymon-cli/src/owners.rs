//! `OWNERS.toml`: who may change what, decided over symbols.
//!
//! `docs/OWNERS.md` is normative. A rule matches a changed symbol through three
//! optional globs — the path it lives in, its qualified name and its normalized
//! signature — combined with AND, and the first matching rule wins. The subject
//! is the actor the log records, so a human and an agent are matched by the same
//! string.

use std::path::Path;

use anyhow::{Context, Result, bail};
use etymon_core::oid::Oid;
use etymon_repo::{Ignore, ObjectStore, Repo};
use etymon_semantic::{Change, Symbol};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::json;
use crate::semantic;

/// The tracked policy file, at the repository root.
pub const FILE: &str = "OWNERS.toml";

/// What a rule allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    /// Integrates when the merge and its checks pass.
    Auto,
    /// Needs an approval from one of the rule's owners.
    Review,
    /// Never integrates.
    Forbidden,
}

impl Action {
    /// The name used in output.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Review => "review",
            Self::Forbidden => "forbidden",
        }
    }
}

/// One rule, with its globs compiled.
#[derive(Debug)]
pub struct Rule {
    /// Name reported in a violation.
    pub name: String,
    /// The `path` selector, as `.etyignore` syntax.
    pub path: Option<Ignore>,
    /// The `symbol` selector.
    pub symbol: Option<String>,
    /// The `signature` selector.
    pub signature: Option<String>,
    /// What a match allows.
    pub action: Action,
    /// The subjects this rule trusts.
    pub owners: Vec<String>,
    /// Whether an author may approve their own change under this rule.
    pub self_review: bool,
    /// Why the rule exists.
    pub reason: Option<String>,
}

impl Rule {
    fn matches(&self, path: &str, symbol: &Symbol) -> bool {
        if let Some(pattern) = &self.path
            && !pattern.matches(path.as_bytes(), false)
        {
            return false;
        }
        if let Some(glob) = &self.symbol
            && !glob_match(glob, &symbol.name)
        {
            return false;
        }
        if let Some(glob) = &self.signature
            && !glob_match(glob, &symbol.signature)
        {
            return false;
        }
        true
    }

    fn matches_path(&self, path: &str) -> bool {
        self.path
            .as_ref()
            .is_none_or(|pattern| pattern.matches(path.as_bytes(), false))
    }

    /// Whether the rule can speak about a file that holds no symbol: only a
    /// `path` selector can, because there is no name or signature to match.
    fn matches_file(&self, path: &str) -> bool {
        self.symbol.is_none() && self.signature.is_none() && self.matches_path(path)
    }
}

/// A parsed policy: the rules in order, and the action for what they miss.
#[derive(Debug)]
pub struct Rules {
    /// The action for a change no rule matches.
    pub default: Action,
    /// The rules, first match wins.
    pub rules: Vec<Rule>,
}

/// One change a rule refuses or sends to review.
#[derive(Clone, Debug)]
pub struct Violation {
    /// Rule that matched.
    pub rule: String,
    /// What it allows.
    pub action: Action,
    /// File the symbol lives in.
    pub path: String,
    /// Qualified name of the symbol, when the subject is one.
    pub symbol: Option<String>,
    /// What kind of symbol it is, when the subject is one.
    pub kind: Option<String>,
    /// Who made the change.
    pub actor: String,
    /// Why the rule exists.
    pub reason: String,
}

/// A rule as the file wrote it, before validation.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    #[serde(default)]
    default: Option<RawDefault>,
    #[serde(default)]
    rule: Vec<RawRule>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawDefault {
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawRule {
    name: String,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    symbol: Option<String>,
    #[serde(default)]
    signature: Option<String>,
    action: Action,
    #[serde(default)]
    owners: Vec<String>,
    #[serde(default, rename = "self")]
    self_review: bool,
    #[serde(default)]
    reason: Option<String>,
}

/// Parses and validates the text of an `OWNERS.toml`.
pub fn parse(text: &str) -> Result<Rules> {
    let raw: RawFile = toml::from_str(text).context("OWNERS.toml is not valid")?;
    let mut rules = Vec::with_capacity(raw.rule.len());
    let mut names = Vec::new();
    for rule in raw.rule {
        if rule.name.trim().is_empty() {
            bail!("OWNERS.toml: a rule needs a name");
        }
        if names.contains(&rule.name) {
            bail!("OWNERS.toml: two rules are named `{}`", rule.name);
        }
        names.push(rule.name.clone());
        if rule.path.is_none() && rule.symbol.is_none() && rule.signature.is_none() {
            bail!(
                "OWNERS.toml: rule `{}` has no selector, so it can never match",
                rule.name
            );
        }
        if rule.action != Action::Auto && rule.owners.is_empty() {
            // `forbidden` needs nobody's permission; `review` needs somebody's.
            if rule.action == Action::Review {
                bail!(
                    "OWNERS.toml: rule `{}` asks for review but names no owners",
                    rule.name
                );
            }
        }
        let path = match &rule.path {
            Some(pattern) => {
                if pattern.trim_start().starts_with('!') {
                    bail!(
                        "OWNERS.toml: rule `{}` starts with `!`; a rule matches one pattern",
                        rule.name
                    );
                }
                Some(Ignore::parse(&format!("{pattern}\n")))
            }
            None => None,
        };
        rules.push(Rule {
            name: rule.name,
            path,
            symbol: rule.symbol,
            signature: rule.signature,
            action: rule.action,
            owners: rule.owners,
            self_review: rule.self_review,
            reason: rule.reason,
        });
    }
    Ok(Rules {
        default: raw
            .default
            .map(|table| table.action)
            .unwrap_or(Action::Auto),
        rules,
    })
}

/// Reads the policy of a revision, if it carries one.
pub fn load_tree(repo: &Repo, tree: Oid) -> Result<Option<Rules>> {
    let trees = semantic::tree_cache_for(repo)?;
    for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
        if path == FILE.as_bytes() {
            let text = repo.objects().read_blob(blob)?;
            let text = String::from_utf8(text).context("OWNERS.toml is not UTF-8")?;
            return Ok(Some(parse(&text)?));
        }
    }
    Ok(None)
}

/// Reads the policy of the working tree, if it has one.
pub fn load_worktree(root: &Path) -> Result<Option<Rules>> {
    let path = root.join(FILE);
    match std::fs::read_to_string(&path) {
        Ok(text) => Ok(Some(parse(&text)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error).with_context(|| format!("read {}", path.display())),
    }
}

/// The violations the change `old`..`new` produces, judged by the policy the
/// result carries.
///
/// The policy is read from `new` first, so a change that brings its own policy is
/// judged by it; a change that removes `OWNERS.toml` falls back to the policy it
/// removed, because deleting the policy is not a way to leave it.
pub fn evaluate_trees(
    repo: &Repo,
    old: Option<Oid>,
    new: Oid,
    subjects: &Subjects<'_>,
) -> Result<Vec<Violation>> {
    let rules = match load_tree(repo, new)? {
        Some(rules) => Some(rules),
        None => match old {
            Some(old) => load_tree(repo, old)?,
            None => None,
        },
    };
    let Some(rules) = rules else {
        return Ok(Vec::new());
    };
    let cache = semantic::cache_for(repo)?;
    let changes = semantic::changes_between(repo, &cache, old, new)?;
    let paths = semantic::changed_path_names(repo, old, new)?;
    Ok(evaluate_approved(&rules, &changes, &paths, subjects))
}

/// Refuses a change a `forbidden` rule names, after saying which.
///
/// `at` names the command in the message, so a reader knows which gate spoke.
pub fn refuse_forbidden(violations: &[Violation], at: &str) -> Result<()> {
    let forbidden: Vec<&Violation> = violations
        .iter()
        .filter(|one| one.action == Action::Forbidden)
        .collect();
    if forbidden.is_empty() {
        return Ok(());
    }
    for one in &forbidden {
        eprintln!("{}", describe(one));
    }
    bail!(
        "{at} refused: {} change(s) are forbidden by {FILE}",
        forbidden.len()
    );
}

/// Refuses everything a rule did not let through, which is the merge gate.
///
/// A `review` violation that reaches here is an unapproved one: the caller passes
/// the approvers it found, so what is left is what nobody cleared.
pub fn refuse_all(violations: &[Violation], at: &str) -> Result<()> {
    if violations.is_empty() {
        return Ok(());
    }
    for one in violations {
        eprintln!("{}", describe(one));
    }
    let forbidden = violations
        .iter()
        .filter(|one| one.action == Action::Forbidden)
        .count();
    if forbidden > 0 {
        bail!(
            "{at} refused: {forbidden} change(s) are forbidden by {FILE} and {} need an owner's approval",
            violations.len() - forbidden
        );
    }
    bail!(
        "{at} refused: {} change(s) need an owner's approval; run `etymon approve <branch>` as one of the owners",
        violations.len()
    );
}

/// One violation as a line: `path: symbol: action: reason (rule)`.
#[must_use]
pub fn describe(one: &Violation) -> String {
    match &one.symbol {
        Some(symbol) => format!(
            "{}: {symbol}: {}: {} ({})",
            one.path,
            one.action.as_str(),
            one.reason,
            one.rule
        ),
        None => format!(
            "{}: {}: {} ({})",
            one.path,
            one.action.as_str(),
            one.reason,
            one.rule
        ),
    }
}

/// The first rule that matches a changed symbol.
#[must_use]
pub fn first_match<'a>(rules: &'a Rules, path: &str, symbol: &Symbol) -> Option<&'a Rule> {
    rules.rules.iter().find(|rule| rule.matches(path, symbol))
}

/// Every violation `changes` produces for `actor`.
///
/// `paths` is every changed path, so a rule that only selects a path still
/// speaks about a file the extractor finds no symbol in: a vendored directory
/// holds data and configuration as often as functions.
/// Who is asking, who approved, and who wrote it.
///
/// The three are kept apart because a `review` rule is about the difference: the
/// author may be an owner, and their own approval is still not a second opinion.
#[derive(Clone, Copy, Debug)]
pub struct Subjects<'a> {
    /// The actor the log would record for the caller.
    pub actor: &'a str,
    /// The actors that approved this change.
    pub approvers: &'a [String],
    /// The actors that wrote it.
    pub authors: &'a [String],
}

/// Every violation `changes` produces, judged by `subjects`.
#[must_use]
pub fn evaluate_approved(
    rules: &Rules,
    changes: &[Change],
    paths: &[String],
    subjects: &Subjects<'_>,
) -> Vec<Violation> {
    let mut found = Vec::new();
    let mut covered = std::collections::BTreeSet::new();
    for change in changes {
        let (path, symbol) = change_parts(change);
        covered.insert(path.to_string());
        if let Some(violation) = judge(rules, path, Some(symbol), subjects) {
            found.push(violation);
        }
    }
    for path in paths {
        if covered.contains(path) {
            continue;
        }
        if let Some(violation) = judge(rules, path, None, subjects) {
            found.push(violation);
        }
    }
    found
}

/// The first rule that speaks about the subject, if its action is violated.
fn judge(
    rules: &Rules,
    path: &str,
    symbol: Option<&Symbol>,
    subjects: &Subjects<'_>,
) -> Option<Violation> {
    let rule = match symbol {
        Some(symbol) => first_match(rules, path, symbol),
        None => rules.rules.iter().find(|rule| rule.matches_file(path)),
    }?;
    if rule.action == Action::Auto {
        return None;
    }
    let mut self_only = false;
    if rule.action == Action::Review {
        let satisfied = subjects.approvers.iter().any(|approver| {
            if !trusted(&rule.owners, approver) {
                return false;
            }
            // An approval is a second pair of eyes; the author's own is not one
            // unless the rule says the author is the reviewer.
            if rule.self_review || !subjects.authors.iter().any(|author| author == approver) {
                return true;
            }
            self_only = true;
            false
        });
        if satisfied {
            return None;
        }
    }
    let what = symbol.map_or_else(|| path.to_string(), |symbol| symbol.name.clone());
    let reason = rule.reason.clone().unwrap_or_else(|| match rule.action {
        Action::Auto => "no action".to_string(),
        Action::Review if self_only => {
            format!("`{what}` needs an owner's approval from someone other than its author")
        }
        Action::Review => format!("`{what}` needs an owner's approval"),
        Action::Forbidden => format!("`{what}` is not open to changes"),
    });
    Some(Violation {
        rule: rule.name.clone(),
        action: rule.action,
        path: path.to_string(),
        symbol: symbol.map(|symbol| symbol.name.clone()),
        kind: symbol.map(|symbol| symbol.kind.as_str().to_string()),
        actor: subjects.actor.to_string(),
        reason,
    })
}

/// Where a change leaves the symbol, and the symbol to judge.
fn change_parts(change: &Change) -> (&str, &Symbol) {
    match change {
        Change::Moved { symbol, to, .. } => (to, symbol),
        Change::Renamed { symbol, path, .. }
        | Change::Shifted {
            symbol,
            to_path: path,
            ..
        }
        | Change::Modified { symbol, path, .. }
        | Change::Added { symbol, path } => (path, symbol),
        Change::Removed { symbol, path } => (path, symbol),
    }
}

/// Whether `actor` is one of `owners`, with `*` as a prefix wildcard.
#[must_use]
pub fn trusted(owners: &[String], actor: &str) -> bool {
    owners.iter().any(|owner| {
        if owner == "*" {
            return true;
        }
        match owner.strip_suffix('*') {
            Some(prefix) => actor.starts_with(prefix),
            None => owner == actor,
        }
    })
}

/// Matches `text` against a glob of `*` and `?`.
#[must_use]
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    let (mut star, mut resume) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            resume = t;
            p += 1;
        } else if let Some(at) = star {
            p = at + 1;
            resume += 1;
            t = resume;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// The actor this process appends as.
pub fn actor() -> String {
    crate::actor()
}

/// `etymon owners check`: the violations a revision carries.
pub fn check(
    rev: &str,
    base: Option<&str>,
    worktree: bool,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let repo = crate::discover()?;
    let cache = semantic::cache_for(&repo)?;
    let actor = actor();

    // The authors are what a `review` rule compares an approver against. In the
    // working tree the caller is the author, because nobody else has written it.
    let (rules, old_tree, new_tree, authors) = if worktree {
        let rules = load_worktree(repo.root())?;
        let (_, base_tree, tree) = semantic::worktree_trees(&repo, base)?;
        (rules, Some(base_tree), tree, vec![actor.clone()])
    } else {
        let new_commit = semantic::resolve(&repo, rev)?;
        let new_tree = semantic::tree_of(&repo, new_commit)?;
        let rules = load_tree(&repo, new_tree)?;
        let (old_tree, base_commit) = match base {
            Some(base) => {
                let base_commit = semantic::resolve(&repo, base)?;
                (
                    Some(semantic::tree_of(&repo, base_commit)?),
                    Some(base_commit),
                )
            }
            None => (
                parent_tree(&repo, new_commit)?,
                parent_of(&repo, new_commit)?,
            ),
        };
        let authors = match base_commit {
            Some(base_commit) => crate::history::authors_of(&repo, base_commit, new_commit)?,
            None => Vec::new(),
        };
        (rules, old_tree, new_tree, authors)
    };

    let Some(rules) = rules else {
        if json_output {
            return json::emit(&json::value(
                "owners check",
                json!({"violations": [], "rules": 0, "policy": FILE}),
            ));
        }
        println!("no {FILE} in this revision");
        return Ok(());
    };

    let changes = semantic::changes_between(&repo, &cache, old_tree, new_tree)?;
    let paths = semantic::changed_path_names(&repo, old_tree, new_tree)?;
    let approvers = [actor.clone()];
    let found = evaluate_approved(
        &rules,
        &changes,
        &paths,
        &Subjects {
            actor: &actor,
            approvers: &approvers,
            authors: &authors,
        },
    );
    let blocked = found.iter().any(|one| one.action == Action::Forbidden);
    let shown: Vec<&Violation> = found
        .iter()
        .take(if limit == 0 { found.len() } else { limit })
        .collect();
    let truncated = shown.len() < found.len();

    if json_output {
        let violations: Vec<Value> = shown
            .iter()
            .map(|one| {
                json!({
                    "rule": one.rule,
                    "action": one.action.as_str(),
                    "path": one.path,
                    "symbol": one.symbol,
                    "kind": one.kind,
                    "actor": one.actor,
                    "reason": one.reason,
                })
            })
            .collect();
        let value = json::envelope(
            "owners check",
            !blocked,
            json!({
                "violations": violations,
                "blocked": blocked,
                "truncated": truncated,
                "rules": rules.rules.len(),
            }),
        );
        json::emit(&value)?;
        if blocked {
            return Err(json::reported());
        }
        return Ok(());
    }

    for one in &shown {
        println!("{}", describe(one));
    }
    if found.is_empty() {
        println!("no ownership violations");
    }
    if blocked {
        bail!("{} change(s) are forbidden by {FILE}", found.len());
    }
    Ok(())
}

/// `etymon owners who`: the rules that apply to a path and an optional symbol.
pub fn who(path: &str, symbol: Option<&str>, rev: &str, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let cache = semantic::cache_for(&repo)?;
    let commit = semantic::resolve(&repo, rev)?;
    let tree = semantic::tree_of(&repo, commit)?;
    let Some(rules) = load_tree(&repo, tree)? else {
        if json_output {
            return json::emit(&json::value(
                "owners who",
                json!({"path": path, "symbol": symbol, "rules": [], "default": "auto"}),
            ));
        }
        println!("no {FILE} in {rev}");
        return Ok(());
    };

    let mut symbols: Vec<Symbol> = Vec::new();
    let mut paths = std::collections::BTreeSet::new();
    paths.insert(path.trim_start_matches("./").as_bytes().to_vec());
    if let Ok(found) = semantic::extract_paths(&repo, &cache, tree, &paths) {
        for (_, list) in found {
            symbols.extend(list);
        }
    }
    if let Some(wanted) = symbol {
        symbols.retain(|one| one.name == wanted || one.name.ends_with(&format!("::{wanted}")));
        if symbols.is_empty() {
            bail!("`{wanted}` is not a symbol of {path} at {rev}");
        }
    }
    if symbols.is_empty() {
        // No symbol named: answer for the path alone, which is what a `path`
        // rule selects and all the answer can honestly say.
        let matched: Vec<&Rule> = rules
            .rules
            .iter()
            .filter(|rule| rule.matches_path(path))
            .collect();
        return report_who(path, None, &matched, &rules, json_output);
    }

    let mut matched: Vec<&Rule> = Vec::new();
    for one in &symbols {
        if let Some(rule) = first_match(&rules, path, one)
            && !matched.iter().any(|seen| seen.name == rule.name)
        {
            matched.push(rule);
        }
    }
    report_who(path, Some(&symbols[0].name), &matched, &rules, json_output)
}

fn report_who(
    path: &str,
    symbol: Option<&str>,
    matched: &[&Rule],
    rules: &Rules,
    json_output: bool,
) -> Result<()> {
    if json_output {
        let entries: Vec<Value> = matched
            .iter()
            .map(|rule| {
                json!({
                    "rule": rule.name,
                    "action": rule.action.as_str(),
                    "owners": rule.owners,
                    "reason": rule.reason,
                })
            })
            .collect();
        return json::emit(&json::value(
            "owners who",
            json!({
                "path": path,
                "symbol": symbol,
                "rules": entries,
                "default": rules.default.as_str(),
            }),
        ));
    }
    let target = match symbol {
        Some(symbol) => format!("{path} {symbol}"),
        None => path.to_string(),
    };
    if matched.is_empty() {
        println!(
            "{target}: no rule matches; the default is {}",
            rules.default.as_str()
        );
        return Ok(());
    }
    for rule in matched {
        let owners = if rule.owners.is_empty() {
            String::new()
        } else {
            format!(" — owners: {}", rule.owners.join(", "))
        };
        println!("{target}: {} ({}){owners}", rule.name, rule.action.as_str());
    }
    Ok(())
}

/// `etymon owners list`: every rule, in the order the evaluator reads them.
pub fn list(rev: &str, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let commit = semantic::resolve(&repo, rev)?;
    let tree = semantic::tree_of(&repo, commit)?;
    let Some(rules) = load_tree(&repo, tree)? else {
        if json_output {
            return json::emit(&json::value(
                "owners list",
                json!({"rules": [], "policy": FILE}),
            ));
        }
        println!("no {FILE} in {rev}");
        return Ok(());
    };
    if json_output {
        let entries: Vec<Value> = rules
            .rules
            .iter()
            .map(|rule| {
                json!({
                    "name": rule.name,
                    "action": rule.action.as_str(),
                    "owners": rule.owners,
                    "reason": rule.reason,
                    "path": rule.path.as_ref().map(|_| "set"),
                    "symbol": rule.symbol,
                    "signature": rule.signature,
                })
            })
            .collect();
        return json::emit(&json::value(
            "owners list",
            json!({"rules": entries, "default": rules.default.as_str()}),
        ));
    }
    for rule in &rules.rules {
        println!(
            "{:<20} {:<10} {}{}",
            rule.name,
            rule.action.as_str(),
            rule.owners.join(", "),
            rule.reason
                .as_ref()
                .map(|reason| format!(" — {reason}"))
                .unwrap_or_default()
        );
    }
    println!("default: {}", rules.default.as_str());
    Ok(())
}

/// The tree of a commit's first parent, when it has one.
/// The first parent of a commit, which is what `check` compares against.
fn parent_of(repo: &Repo, commit: Oid) -> Result<Option<Oid>> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => Ok(commit.parents.first().copied()),
        _ => bail!("{commit} is not a commit"),
    }
}

fn parent_tree(repo: &Repo, commit: Oid) -> Result<Option<Oid>> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => match commit.parents.first() {
            Some(parent) => Ok(Some(semantic::tree_of(repo, *parent)?)),
            None => Ok(None),
        },
        _ => bail!("{commit} is not a commit"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_glob_star_crosses_separators_and_question_matches_one_character() {
        assert!(glob_match("pub *", "pub fn api() -> u8"));
        assert!(glob_match("*", ""));
        assert!(glob_match("Parser::*", "Parser::parse"));
        assert!(!glob_match("Parser::*", "Lexer::parse"));
        assert!(glob_match("?oo", "foo"));
        assert!(!glob_match("?oo", "fooo"));
        assert!(glob_match("*api*", "pub fn api() -> u8"));
        assert!(!glob_match("pub *", "fn api()"));
    }

    #[test]
    fn a_rule_needs_a_name_a_selector_and_owners_when_it_reviews() {
        let no_name =
            "[[rule]]\nsignature = \"pub *\"\naction = \"review\"\nowners = [\"uid:0\"]\n";
        assert!(parse(no_name).is_err());

        let no_selector = "[[rule]]\nname = \"x\"\naction = \"auto\"\n";
        assert!(parse(no_selector).is_err());

        let no_owners = "[[rule]]\nname = \"x\"\nsignature = \"pub *\"\naction = \"review\"\n";
        assert!(parse(no_owners).is_err());

        let forbidden_needs_nobody =
            "[[rule]]\nname = \"x\"\npath = \"vendor/**\"\naction = \"forbidden\"\n";
        assert!(parse(forbidden_needs_nobody).is_ok());

        let unknown_key = "[[rule]]\nname = \"x\"\npath = \"a\"\naction = \"auto\"\nownerss = []\n";
        assert!(parse(unknown_key).is_err());
    }

    fn subjects<'a>(
        actor: &'a str,
        approvers: &'a [String],
        authors: &'a [String],
    ) -> Subjects<'a> {
        Subjects {
            actor,
            approvers,
            authors,
        }
    }

    fn review_violation(text: &str, approver: &str, author: &str) -> Option<String> {
        let rules = parse(text).expect("rules");
        let approvers = [approver.to_string()];
        let authors = [author.to_string()];
        let symbol = Symbol::new(
            etymon_semantic::Kind::Function,
            "api".to_string(),
            1,
            3,
            [0; 32],
            Vec::new(),
            "pub fn api() -> u8".to_string(),
        );
        let change = Change::Modified {
            path: "src/api.rs".to_string(),
            symbol,
            signature_changed: false,
            from_signature: "pub fn api() -> u8".to_string(),
        };
        evaluate_approved(
            &rules,
            &[change],
            &[],
            &subjects("uid:1", &approvers, &authors),
        )
        .first()
        .map(|one| one.reason.clone())
    }

    #[test]
    fn a_review_rule_is_satisfied_by_an_owner_who_is_not_the_author() {
        let text = "[[rule]]\nname = \"public-api\"\nsignature = \"pub *\"\naction = \"review\"\nowners = [\"uid:1\", \"uid:2\"]\n";
        assert_eq!(review_violation(text, "uid:2", "uid:1"), None);
    }

    #[test]
    fn a_review_rule_is_not_satisfied_by_the_author() {
        let text = "[[rule]]\nname = \"public-api\"\nsignature = \"pub *\"\naction = \"review\"\nowners = [\"uid:1\"]\n";
        let reason = review_violation(text, "uid:1", "uid:1").expect("a violation");
        assert!(reason.contains("other than its author"), "{reason}");
    }

    #[test]
    fn a_rule_that_allows_self_lets_the_author_approve() {
        let text = "[[rule]]\nname = \"public-api\"\nsignature = \"pub *\"\naction = \"review\"\nowners = [\"uid:1\"]\nself = true\n";
        assert_eq!(review_violation(text, "uid:1", "uid:1"), None);
    }

    #[test]
    fn an_author_the_log_does_not_know_disqualifies_nobody() {
        // No authors at all: an imported commit, or an entry the log has lost.
        // The gate cannot tell that the approver wrote it, so it does not pretend.
        let text = "[[rule]]\nname = \"api\"\npath = \"src/**\"\naction = \"review\"\nowners = [\"uid:1\"]\n";
        let rules = parse(text).expect("rules");
        let approvers = ["uid:1".to_string()];
        let found = evaluate_approved(
            &rules,
            &[],
            &["src/api.rs".to_string()],
            &subjects("uid:1", &approvers, &[]),
        );
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn an_owner_with_a_star_is_a_prefix() {
        assert!(trusted(&["uid:*".to_string()], "uid:1000"));
        assert!(trusted(&["*".to_string()], "git-import"));
        assert!(trusted(&["uid:1000".to_string()], "uid:1000"));
        assert!(!trusted(&["uid:1000".to_string()], "uid:1001"));
        assert!(!trusted(&["uid:*".to_string()], "git-import"));
    }
}
