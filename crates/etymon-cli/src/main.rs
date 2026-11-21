//! The `etymon` command line.
//!
//! These are plumbing commands: they exercise the object model and the tree
//! folder without the workspace layer, which comes later.

use std::collections::HashSet;
use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use etymon_core::commit::Identity;
use etymon_core::hash::hash_payload;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tree::EntryMode;
use etymon_repo::tree_builder::{Change, PathChanges, fold};
use etymon_repo::{Repo, create_commit};

#[derive(Parser)]
#[command(
    name = "etymon",
    version,
    about = "Version control that understands your code"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Create an empty repository.
    Init {
        /// Directory to initialise.
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Hash a file as a blob.
    HashObject {
        /// Read from standard input instead of a file.
        #[arg(long, conflicts_with = "path")]
        stdin: bool,
        /// Store the object in the repository.
        #[arg(short = 'w', long)]
        write: bool,
        /// File to hash.
        path: Option<PathBuf>,
    },
    /// Inspect an object.
    CatFile {
        /// Print the object type.
        #[arg(short = 't', long, conflicts_with_all = ["size", "pretty"])]
        r#type: bool,
        /// Print the payload size.
        #[arg(short = 's', long, conflicts_with = "pretty")]
        size: bool,
        /// Print the object in a readable form.
        #[arg(short = 'p', long)]
        pretty: bool,
        /// Object identifier.
        oid: String,
    },
    /// Fold a directory into a tree.
    WriteTree {
        /// Directory to fold.
        #[arg(default_value = ".")]
        path: PathBuf,
    },
    /// Create a commit from a tree.
    CommitTree {
        /// Root tree identifier.
        tree: String,
        /// Parent commit identifiers.
        #[arg(short = 'p', long = "parent")]
        parents: Vec<String>,
        /// Commit message.
        #[arg(short = 'm', long)]
        message: String,
    },
    /// Walk the commit graph from an identifier.
    Log {
        /// Commit to start from.
        oid: String,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("etymon: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<()> {
    match Cli::parse().command {
        Command::Init { path } => init(&path),
        Command::HashObject { stdin, write, path } => hash_object(stdin, write, path.as_deref()),
        Command::CatFile {
            r#type,
            size,
            pretty,
            oid,
        } => cat_file(&oid, r#type, size, pretty),
        Command::WriteTree { path } => write_tree(&path),
        Command::CommitTree {
            tree,
            parents,
            message,
        } => commit_tree(&tree, &parents, &message),
        Command::Log { oid } => log(&oid),
    }
}

fn parse_oid(value: &str) -> Result<Oid> {
    Oid::from_hex(value).with_context(|| format!("{value} is not an object identifier"))
}

fn init(path: &Path) -> Result<()> {
    Repo::init(path)?;
    println!(
        "Initialized empty etymon repository in {}",
        path.join(".etymon").display()
    );
    Ok(())
}

fn hash_object(stdin: bool, write: bool, path: Option<&Path>) -> Result<()> {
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
        let repo = Repo::discover(Path::new("."))?;
        repo.write_object(&Object::Blob(bytes))?
    } else {
        hash_payload(ObjectType::Blob, &bytes)
    };
    println!("{oid}");
    Ok(())
}

fn cat_file(raw: &str, type_only: bool, size: bool, pretty: bool) -> Result<()> {
    let oid = parse_oid(raw)?;
    let repo = Repo::discover(Path::new("."))?;
    let object = repo.read_object(oid)?;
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

fn write_tree(path: &Path) -> Result<()> {
    let repo = Repo::discover(Path::new("."))?;
    let root = path.canonicalize()?;
    let mut changes = PathChanges::new();
    collect(&root, &root, &repo, &mut changes)?;
    let oid = fold(None, &changes, repo.objects())?;
    println!("{oid}");
    Ok(())
}

fn collect(dir: &Path, root: &Path, repo: &Repo, changes: &mut PathChanges) -> Result<()> {
    let mut entries: Vec<_> = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(fs::DirEntry::file_name);

    for entry in entries {
        let name = entry.file_name();
        if name == ".etymon" {
            continue;
        }
        let full = entry.path();
        let relative = full.strip_prefix(root)?.as_os_str().as_bytes().to_vec();
        let metadata = fs::symlink_metadata(&full)?;

        if metadata.is_dir() {
            collect(&full, root, repo, changes)?;
            continue;
        }

        let (content, mode) = if metadata.file_type().is_symlink() {
            (
                fs::read_link(&full)?.as_os_str().as_bytes().to_vec(),
                EntryMode::Symlink,
            )
        } else {
            let executable = metadata.permissions().mode() & 0o111 != 0;
            (
                fs::read(&full)?,
                if executable {
                    EntryMode::Executable
                } else {
                    EntryMode::File
                },
            )
        };

        let oid = repo.write_object(&Object::Blob(content))?;
        changes.insert(relative, Change::Put { oid, mode });
    }
    Ok(())
}

fn commit_tree(raw_tree: &str, raw_parents: &[String], message: &str) -> Result<()> {
    let repo = Repo::discover(Path::new("."))?;
    let tree = parse_oid(raw_tree)?;
    let parents = raw_parents
        .iter()
        .map(|parent| parse_oid(parent))
        .collect::<Result<Vec<_>>>()?;
    let identity = identity_from_env()?;

    let oid = create_commit(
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

fn identity_from_env() -> Result<Identity> {
    let name = std::env::var("ETYMON_NAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "etymon".to_string());
    let email = std::env::var("ETYMON_EMAIL").unwrap_or_else(|_| format!("{name}@localhost"));
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0);
    Ok(Identity::new(name, email, time, "+0000")?)
}

fn log(raw: &str) -> Result<()> {
    let start = parse_oid(raw)?;
    let repo = Repo::discover(Path::new("."))?;

    let mut stack = vec![start];
    let mut seen = HashSet::new();
    while let Some(oid) = stack.pop() {
        if !seen.insert(oid) {
            continue;
        }
        let Object::Commit(commit) = repo.read_object(oid)? else {
            bail!("{oid} is not a commit");
        };
        println!("commit {oid}");
        println!("Author: {}", commit.author.encode());
        println!();
        for line in String::from_utf8_lossy(&commit.message).lines() {
            println!("    {line}");
        }
        println!();
        for parent in commit.parents.iter().rev() {
            stack.push(*parent);
        }
    }
    Ok(())
}
