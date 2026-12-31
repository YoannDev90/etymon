//! A bounded skeleton of what a repository exposes.
//!
//! `etymon map` carries files, modules, every symbol and every call: the right
//! answer for a tool, the wrong one for a prompt. `outline` keeps the public
//! declarations, no bodies, and stops at a byte budget, so an agent can ask
//! "what does this repository expose?" without paying for the whole graph.
//!
//! Visibility is read from the declaration signature the extractor already keeps
//! (`pub`, `pub(crate)`, `export`, `public`, or a leading underscore), so this
//! needs no new extract field. A language whose signatures carry no marker is
//! reported as `all-visible` rather than guessed at.

use std::collections::BTreeMap;

use anyhow::Result;
use etymon_semantic::{Extract, Symbol};
use serde_json::{Value, json};

use crate::json;
use crate::semantic::{cache_for, collect, resolve};

/// What a declaration's signature says about who can see it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Visibility {
    Public,
    /// `pub(crate)`, `pub(super)`: visible, but not to the world.
    Restricted,
    Private,
    /// The language has no marker this build reads.
    Unknown,
}

impl Visibility {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Visibility::Public => "public",
            Visibility::Restricted => "restricted",
            Visibility::Private => "private",
            Visibility::Unknown => "unknown",
        }
    }

    fn shown(self) -> bool {
        !matches!(self, Visibility::Private)
    }
}

/// One declaration of the skeleton.
pub(crate) struct Declaration {
    pub(crate) name: String,
    pub(crate) owner: String,
    pub(crate) kind: String,
    pub(crate) signature: String,
    pub(crate) visibility: Visibility,
    pub(crate) path: String,
    pub(crate) line: usize,
}

/// One module of the skeleton.
pub(crate) struct Module {
    pub(crate) name: String,
    pub(crate) all_visible: bool,
    pub(crate) declarations: Vec<Declaration>,
    pub(crate) truncated: bool,
}

impl Module {
    fn to_json(&self) -> Value {
        json!({
            "module": self.name,
            "all_visible": self.all_visible,
            "truncated": self.truncated,
            "declarations": self
                .declarations
                .iter()
                .map(|declaration| json!({
                    "name": declaration.name,
                    "owner": declaration.owner,
                    "kind": declaration.kind,
                    "signature": declaration.signature,
                    "visibility": declaration.visibility.as_str(),
                    "path": declaration.path,
                    "line": declaration.line,
                }))
                .collect::<Vec<_>>(),
        })
    }
}

/// Prints the skeleton of a revision.
pub fn run(
    rev: &str,
    path: Option<&str>,
    max_bytes: usize,
    limit: usize,
    json_output: bool,
) -> Result<()> {
    let repo = crate::discover()?;
    let cache = cache_for(&repo)?;
    let commit = resolve(&repo, rev)?;
    let mut modules = modules_at(&repo, &cache, commit, path)?;
    let (rendered, truncated, omitted) = render(&mut modules, max_bytes, limit);

    if json_output {
        json::emit(&json::value(
            "outline",
            json!({
                "revision": commit.to_hex(),
                "truncated": truncated,
                "omitted": omitted,
                "modules": modules.iter().map(Module::to_json).collect::<Vec<_>>(),
            }),
        ))?;
        return Ok(());
    }

    print!("{rendered}");
    if truncated {
        let noun = if omitted == 1 {
            "declaration"
        } else {
            "declarations"
        };
        println!("# truncated: {omitted} {noun} omitted");
    }
    Ok(())
}

/// Builds the skeleton of one revision, for `outline` and `api-diff`.
pub(crate) fn modules_at(
    repo: &etymon_repo::Repo,
    cache: &etymon_semantic::Cache,
    commit: etymon_core::oid::Oid,
    path: Option<&str>,
) -> Result<Vec<Module>> {
    let files = collect(repo, cache, commit)?;
    Ok(skeleton(&files, path))
}

/// Groups the files of a revision by module, keeping what is visible.
fn skeleton(files: &[(String, String, Extract)], path: Option<&str>) -> Vec<Module> {
    let mut modules: BTreeMap<String, Module> = BTreeMap::new();
    for (file, module, extract) in files {
        if path.is_some_and(|prefix| !file.starts_with(prefix)) {
            continue;
        }
        for symbol in &extract.symbols {
            // An `impl` is a scope, not a declaration: its members carry the
            // visibility that matters.
            if symbol.kind == etymon_semantic::Kind::Impl {
                continue;
            }
            let visibility = visibility_of(&extract.language, symbol);
            if !visibility.shown() {
                continue;
            }
            let owner = owner_of(module, &symbol.name);
            let entry = modules.entry(module.clone()).or_insert_with(|| Module {
                name: module.clone(),
                all_visible: true,
                declarations: Vec::new(),
                truncated: false,
            });
            if visibility != Visibility::Unknown {
                entry.all_visible = false;
            }
            entry.declarations.push(Declaration {
                name: symbol.name.clone(),
                owner,
                kind: symbol.kind.as_str().to_string(),
                signature: symbol
                    .signature
                    .replace('$', &bare(&symbol.name))
                    .trim()
                    .to_string(),
                visibility,
                path: file.clone(),
                line: symbol.start_line,
            });
        }
    }

    let mut out: Vec<Module> = modules.into_values().collect();
    for module in &mut out {
        module.declarations.sort_by(|left, right| {
            (left.owner.as_str(), left.line, left.name.as_str()).cmp(&(
                right.owner.as_str(),
                right.line,
                right.name.as_str(),
            ))
        });
    }
    out
}

/// Renders the modules, stopping at a declaration boundary.
///
/// The first declaration always lands, so a tiny budget still answers with
/// something; every later one is dropped whole, never split.
fn render(modules: &mut [Module], max_bytes: usize, limit: usize) -> (String, bool, usize) {
    let total = modules
        .iter()
        .map(|module| module.declarations.len())
        .sum::<usize>();
    let mut out = String::new();
    let mut emitted = 0;
    let mut stop: Option<(usize, usize)> = None;
    for (module_index, module) in modules.iter().enumerate() {
        let mut block = String::new();
        let mut owner = "";
        for (position, declaration) in module.declarations.iter().enumerate() {
            let mut line = String::new();
            if declaration.owner != owner && declaration.owner != module.name {
                owner = &declaration.owner;
                line.push_str(&format!("{owner}\n"));
            }
            line.push_str(&format!("  {}\n", declaration.signature));

            let mut candidate = block.clone();
            if candidate.is_empty() {
                candidate.push_str(&heading(module));
            }
            candidate.push_str(&line);

            let over_bytes =
                max_bytes > 0 && emitted > 0 && out.len() + candidate.len() > max_bytes;
            let over_count = limit > 0 && emitted >= limit;
            if over_bytes || over_count {
                stop = Some((module_index, position));
                break;
            }
            block = candidate;
            emitted += 1;
        }
        out.push_str(&block);
        if stop.is_some() {
            break;
        }
    }

    match stop {
        None => (out, false, 0),
        Some((module, kept)) => {
            modules[module].truncated = true;
            modules[module].declarations.truncate(kept);
            for later in &mut modules[module + 1..] {
                later.truncated = true;
                later.declarations.clear();
            }
            (out, true, total - emitted)
        }
    }
}

fn heading(module: &Module) -> String {
    let note = if module.all_visible {
        " (all-visible)"
    } else {
        ""
    };
    format!("{}{note}\n", module.name)
}

/// The module or type a declaration belongs to.
fn owner_of(module: &str, name: &str) -> String {
    match name.split_once("::") {
        Some((owner, _)) => format!("{module}::{owner}"),
        None => module.to_string(),
    }
}

/// The bare name of a declaration, without its owner.
fn bare(name: &str) -> String {
    match name.rsplit_once("::") {
        Some((_, bare)) => bare.to_string(),
        None => name.to_string(),
    }
}

/// Reads visibility from the signature the extractor kept.
fn visibility_of(language: &str, symbol: &Symbol) -> Visibility {
    let signature = symbol.signature.trim_start();
    if signature.starts_with("pub(") {
        return Visibility::Restricted;
    }
    if signature.starts_with("pub") {
        return Visibility::Public;
    }
    if signature.starts_with("export ") || signature.contains(" export ") {
        return Visibility::Public;
    }
    for (marker, visibility) in [
        ("public", Visibility::Public),
        ("private", Visibility::Private),
        ("protected", Visibility::Private),
        ("internal", Visibility::Private),
    ] {
        if signature.starts_with(marker) || signature.contains(&format!(" {marker} ")) {
            return visibility;
        }
    }

    // A language that marks privacy on the name rather than the declaration.
    match language {
        // Rust always says `pub`, so silence is privacy.
        "rust" => Visibility::Private,
        "python" | "ruby" | "elixir" | "haskell" => {
            if bare(&symbol.name).starts_with('_') {
                Visibility::Private
            } else {
                Visibility::Public
            }
        }
        "go" => {
            if bare(&symbol.name)
                .chars()
                .next()
                .is_some_and(char::is_uppercase)
            {
                Visibility::Public
            } else {
                Visibility::Private
            }
        }
        _ => Visibility::Unknown,
    }
}
