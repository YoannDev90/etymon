//! Object and tree plumbing.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use etymon_core::hash::hash_payload;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_repo::Repo;
use etymon_repo::tree_builder::fold;
use etymon_repo::worktree::diff;

use crate::{discover, parse_oid};

pub fn init(path: &Path) -> Result<()> {
    Repo::init(path)?;
    println!(
        "Initialized empty etymon repository in {}",
        path.join(".etymon").display()
    );
    Ok(())
}

pub fn hash_object(stdin: bool, write: bool, path: Option<&Path>) -> Result<()> {
    let bytes = match (stdin, path) {
        (true, _) => {
            let mut buffer = Vec::new();
            io::stdin().read_to_end(&mut buffer)?;
            buffer
        }
        (false, Some(path)) => {
            fs::read(path).with_context(|| format!("cannot read {}", path.display()))?
        }
        (false, None) => bail!("give a file or --stdin"),
    };

    let oid = if write {
        let repo = discover()?;
        let _gc = repo.lock_gc_shared()?;
        repo.write_object(&Object::Blob(bytes))?
    } else {
        hash_payload(ObjectType::Blob, &bytes)
    };
    println!("{oid}");
    Ok(())
}

pub fn cat_file(raw: &str, type_only: bool, size: bool, pretty: bool) -> Result<()> {
    let oid = parse_oid(raw)?;
    let object = discover()?.read_object(oid)?;
    let payload = object.encode_payload()?;

    if type_only {
        println!("{}", object.kind().name());
    } else if size {
        println!("{}", payload.len());
    } else if pretty {
        match &object {
            Object::Tree(tree) => {
                for entry in tree.entries() {
                    println!(
                        "{:?} {} {}",
                        entry.mode,
                        entry.oid,
                        String::from_utf8_lossy(&entry.name)
                    );
                }
            }
            _ => io::stdout().write_all(&payload)?,
        }
    } else {
        bail!("choose one of -t, -s or -p");
    }
    Ok(())
}

pub fn write_tree(path: &Path) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let root = path.canonicalize()?;
    let changes = diff(&root, None, repo.objects())?;
    let oid = fold(None, &changes, repo.objects())?;
    println!("{oid}");
    Ok(())
}

pub fn commit_tree(raw_tree: &str, raw_parents: &[String], message: &str) -> Result<()> {
    let repo = discover()?;
    let _gc = repo.lock_gc_shared()?;
    let tree = parse_oid(raw_tree)?;
    let parents = raw_parents
        .iter()
        .map(|parent| parse_oid(parent))
        .collect::<Result<Vec<Oid>>>()?;
    let identity = crate::identity_from_env()?;

    let oid = etymon_repo::create_commit(
        &repo,
        tree,
        &parents,
        &identity,
        &identity,
        message.as_bytes(),
        Vec::new(),
    )?;
    println!("{oid}");
    Ok(())
}
