//! What a revision changed, in paths and in symbols.
//!
//! The CLI used to own this: it is the layer between a repository and the
//! extractor, turning two trees into the `Change` list every semantic command
//! reads. The daemon needs the same answer — a policy it cannot evaluate is a
//! policy it cannot enforce — and so does anything else that has to agree with
//! `etymon integrate` rather than guess.
//!
//! Nothing here prints, parses arguments or knows about JSON: it is functions
//! over a `Repo` and a `Cache`. The one rule it keeps is the one the per-blob
//! cache depends on — extraction is per blob and pure, and everything that needs
//! another file (a module path, an import) happens here, at query time, never in
//! the cache.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use anyhow::{Result, bail};
use etymon_core::object::Object;
use etymon_core::oid::Oid;
use etymon_repo::worktree::ObjectStore;
use etymon_repo::{Repo, TreeCache};
use etymon_semantic::{Cache, Change, Extract, SemanticExtractor, Symbols, for_path};

/// The per-blob extract cache of a repository, backed by its artifact store.
pub fn cache_for(repo: &Repo) -> Result<Cache> {
    Ok(Cache::open_with_artifacts(
        Repo::metadata_dir(repo.root()).join("semantic"),
        Some(repo.artifacts_dir()),
    )?)
}

/// The flattened-tree cache of a repository.
pub fn tree_cache_for(repo: &Repo) -> Result<TreeCache> {
    Ok(TreeCache::open_with_artifacts(
        Repo::metadata_dir(repo.root()).join("trees-v1"),
        Some(repo.artifacts_dir()),
    )?)
}

/// Extracts every supported file of a commit, through the cache.
pub fn collect(repo: &Repo, cache: &Cache, commit: Oid) -> Result<Vec<(String, String, Extract)>> {
    collect_files(repo, cache, commit, module_of, None)
}

/// The files of a commit, with the given module rule.
pub fn collect_where(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
    module_of: fn(&str) -> Option<String>,
) -> Result<Vec<(String, String, Extract)>> {
    collect_files(repo, cache, commit, module_of, None)
}

/// The files of a commit, or only those named.
///
/// Reading a whole repository to answer a question about two files is the cost this
/// avoids; the cache makes it affordable, not free.
pub fn collect_files(
    repo: &Repo,
    cache: &Cache,
    commit: Oid,
    module_of: fn(&str) -> Option<String>,
    only: Option<&BTreeSet<Vec<u8>>>,
) -> Result<Vec<(String, String, Extract)>> {
    let tree = tree_of(repo, commit)?;
    collect_files_tree(repo, cache, tree, module_of, only)
}

/// The files of one tree, or only those named.
pub fn collect_files_tree(
    repo: &Repo,
    cache: &Cache,
    tree: Oid,
    module_of: fn(&str) -> Option<String>,
    only: Option<&BTreeSet<Vec<u8>>>,
) -> Result<Vec<(String, String, Extract)>> {
    let mut files = Vec::new();
    let trees = tree_cache_for(repo)?;

    for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
        if let Some(only) = only
            && !only.contains(&path)
        {
            continue;
        }
        let path = String::from_utf8_lossy(&path).into_owned();
        let Some(extractor) = for_path(Path::new(&path)) else {
            continue;
        };
        let Some(module) = module_of(&path) else {
            continue;
        };

        let extract = match cache.get(blob, extractor.language(), extractor.version()) {
            Some(extract) => extract,
            None => {
                let source = repo.objects().read_blob(blob)?;
                // A file that does not parse is a file, not an error.
                let Ok(extract) = extractor.extract(&source) else {
                    continue;
                };
                cache.put(blob, extractor.version(), &extract)?;
                extract
            }
        };

        files.push((path, module, extract));
    }

    Ok(files)
}

/// Groups the symbols of extracted files by path.
pub fn symbols_of(files: &[(String, String, Extract)]) -> Symbols {
    let mut symbols = Symbols::new();
    for (path, _, extract) in files {
        symbols
            .entry(path.clone())
            .or_default()
            .extend(extract.symbols.iter().cloned());
    }
    symbols
}

/// The module name of a test file: `test::<path>`, so a test edge can be told
/// from a call edge.
pub fn test_module_of(path: &str) -> Option<String> {
    let path = path.strip_prefix("./").unwrap_or(path);
    let rest = path.strip_prefix("tests/")?;
    let rest = rest.rsplit_once('.').map_or(rest, |(stem, _)| stem);
    let mut parts: Vec<&str> = rest.split('/').collect();
    let stem = parts.pop()?;
    if !matches!(stem, "lib" | "main" | "mod" | "__init__" | "index") {
        parts.push(stem);
    }
    Some(if parts.is_empty() {
        "test".to_string()
    } else {
        format!("test::{}", parts.join("::"))
    })
}

/// The module a source path belongs to, or `None` when it is not source.
///
/// A file outside the module tree (`tests/`, `examples/`, `benches/`, `src/bin/`)
/// has no module of its own; Go and Java files take their package directory and
/// not their file stem.
pub fn module_of(path: &str) -> Option<String> {
    let path = path.strip_prefix("./").unwrap_or(path);
    for excluded in ["tests/", "examples/", "benches/", "src/bin/"] {
        if path.starts_with(excluded) {
            return None;
        }
    }
    for_path(Path::new(path))?;
    let path = strip_source_root(path);

    let (stem, extension) = path
        .rsplit_once('.')
        .map_or((path, ""), |(stem, extension)| (stem, extension));
    let mut segments: Vec<&str> = stem.split('/').collect();
    let stem = segments.pop()?;

    let mut parts: Vec<String> = segments
        .into_iter()
        .filter(|part| !part.is_empty() && *part != "src")
        .map(str::to_string)
        .collect();

    // A Go file belongs to its directory's package and a Java file to its
    // package, so the file stem is not a module segment for them.
    if !matches!(extension, "go" | "java")
        && !matches!(stem, "lib" | "main" | "mod" | "__init__" | "index")
    {
        parts.push(stem.to_string());
    }

    Some(if parts.is_empty() {
        "crate".to_string()
    } else {
        format!("crate::{}", parts.join("::"))
    })
}

/// Drops the build-tool directory that precedes a JVM package path.
pub fn strip_source_root(path: &str) -> &str {
    const ROOTS: [&str; 8] = [
        "src/main/java/",
        "src/test/java/",
        "src/main/kotlin/",
        "src/test/kotlin/",
        "src/main/scala/",
        "src/test/scala/",
        "src/main/groovy/",
        "src/test/groovy/",
    ];
    ROOTS
        .iter()
        .find_map(|root| path.strip_prefix(root))
        .unwrap_or(path)
}

/// The paths that differ between two trees. A missing old tree means every path
/// of the newer one is new, which is what a root commit carries.
pub fn changed_path_names(
    repo: &Repo,
    old_tree: Option<Oid>,
    new_tree: Oid,
) -> Result<Vec<String>> {
    let paths = match old_tree {
        Some(old) => changed_paths_between(repo, old, new_tree, &mut HashMap::new())?,
        None => {
            let trees = tree_cache_for(repo)?;
            trees
                .flatten(new_tree, repo.objects())?
                .into_keys()
                .collect()
        }
    };
    Ok(paths
        .into_iter()
        .map(|path| String::from_utf8_lossy(&path).into_owned())
        .collect())
}

/// What changed between two trees, in symbols. A missing old tree means the
/// newer one is the whole change, which is what a root commit carries.
pub fn changes_between(
    repo: &Repo,
    cache: &Cache,
    old_tree: Option<Oid>,
    new_tree: Oid,
) -> Result<Vec<Change>> {
    let before = match old_tree {
        Some(tree) => symbols_of(&collect_files_tree(repo, cache, tree, module_of, None)?),
        None => Symbols::new(),
    };
    let after = symbols_of(&collect_files_tree(repo, cache, new_tree, module_of, None)?);
    Ok(etymon_semantic::compare(&before, &after))
}

/// Every path of a tree, mapped to its blob.
pub fn flatten_tree_oid(repo: &Repo, tree: Oid) -> Result<BTreeMap<Vec<u8>, Oid>> {
    let trees = tree_cache_for(repo)?;
    Ok(trees
        .flatten(tree, repo.objects())?
        .into_iter()
        .map(|(path, (blob, _))| (path, blob))
        .collect())
}

/// The files whose content differs between two commits.
pub fn changed_paths(
    repo: &Repo,
    base: Oid,
    tip: Oid,
    memo: &mut HashMap<Oid, BTreeMap<Vec<u8>, Oid>>,
) -> Result<Vec<Vec<u8>>> {
    let before_tree = tree_of(repo, base)?;
    let after_tree = tree_of(repo, tip)?;
    changed_paths_between(repo, before_tree, after_tree, memo)
}

/// The paths whose blob differs between two trees, memoised by tree oid.
pub fn changed_paths_between(
    repo: &Repo,
    before_tree: Oid,
    after_tree: Oid,
    memo: &mut HashMap<Oid, BTreeMap<Vec<u8>, Oid>>,
) -> Result<Vec<Vec<u8>>> {
    for tree in [before_tree, after_tree] {
        if memo.contains_key(&tree) {
            continue;
        }
        let mut map = BTreeMap::new();
        let trees = tree_cache_for(repo)?;
        for (path, (blob, _)) in trees.flatten(tree, repo.objects())? {
            map.insert(path, blob);
        }
        memo.insert(tree, map);
    }

    let (before, after) = (&memo[&before_tree], &memo[&after_tree]);
    let mut paths: Vec<Vec<u8>> = before
        .iter()
        .filter(|(path, blob)| after.get(*path) != Some(blob))
        .map(|(path, _)| path.clone())
        .chain(
            after
                .iter()
                .filter(|(path, _)| !before.contains_key(*path))
                .map(|(path, _)| path.clone()),
        )
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// The tree of a commit.
pub fn tree_of(repo: &Repo, commit: Oid) -> Result<Oid> {
    match repo.read_object(commit)? {
        Object::Commit(commit) => Ok(commit.tree),
        _ => bail!("{commit} is not a commit"),
    }
}
