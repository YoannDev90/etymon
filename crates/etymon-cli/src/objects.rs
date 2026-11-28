//! Object and tree plumbing.

use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};
use etymon_core::hash::hash_payload;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_repo::tree_builder::fold;
use etymon_repo::worktree::diff;
use etymon_repo::{FORMAT_VERSION, Repo};
use etymon_storage::atomic_write;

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

/// Inspects or trains the dictionary used by the object store.
pub fn dictionary(train: bool, size: usize) -> Result<()> {
    let repo = discover()?;
    if !train {
        let dictionaries = repo.objects().dictionaries();
        match repo.objects().dictionary() {
            Some(dictionary) => println!("current dictionary: {} bytes", dictionary.len()),
            None => println!("no current dictionary"),
        }
        for (id, dictionary) in dictionaries {
            println!("{id:08x} {} bytes", dictionary.len());
        }
        return Ok(());
    }
    if repo.header().format < 3 {
        bail!("dictionaries require repository format 3");
    }
    if size == 0 {
        bail!("dictionary size must be greater than zero");
    }

    let _gc = repo.lock_gc_shared()?;
    let (id, dictionary) = repo.objects().train_dictionary(size)?;
    let directory = repo.objects().dictionary_dir();
    fs::create_dir_all(&directory)
        .with_context(|| format!("cannot create {}", directory.display()))?;
    let path = directory.join(format!("{id:08x}.dict"));
    atomic_write(&path, &dictionary)?;
    atomic_write(&directory.join("current"), format!("{id:08x}\n").as_bytes())?;
    println!("trained {} ({} bytes)", path.display(), dictionary.len());
    Ok(())
}

/// Rewrites every object with the current format, compression and dictionary.
pub fn repack() -> Result<()> {
    let mut repo = discover()?;
    let _gc = repo.lock_gc_exclusive()?;
    let before = directory_bytes(repo.objects().root())?;
    if repo.header().format < FORMAT_VERSION {
        repo.set_format(FORMAT_VERSION)?;
    }
    let objects = repo.objects().oids()?;
    let mut rewritten = 0;
    for oid in &objects {
        if repo.objects().repack(*oid)? {
            rewritten += 1;
        }
    }
    let after = directory_bytes(repo.objects().root())?;
    let after_count = repo.objects().oids()?.len();
    println!(
        "repacked {rewritten} of {} object(s); objects {} -> {after_count}; bytes {before} -> {after}",
        objects.len(),
        objects.len()
    );
    Ok(())
}

fn directory_bytes(path: &Path) -> Result<u64> {
    let mut total = 0;
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let metadata = entry.metadata()?;
        if metadata.is_dir() {
            total += directory_bytes(&entry.path())?;
        } else if metadata.is_file() {
            total += metadata.len();
        }
    }
    Ok(total)
}
