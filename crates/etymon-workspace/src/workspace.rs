//! A working directory bound to a base commit and a branch.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{flatten, scan_files};
use etymon_repo::{PathChanges, Repo};
use etymon_storage::atomic_write;

use crate::Error;
use crate::marker::Marker;
use crate::overlay::Overlay;

/// What a working directory changed since it was last recorded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// Paths that did not exist in the base.
    pub added: Vec<Vec<u8>>,
    /// Paths whose content or mode differs from the base.
    pub modified: Vec<Vec<u8>>,
    /// Paths removed from the working directory.
    pub deleted: Vec<Vec<u8>>,
}

impl Status {
    /// Returns true when nothing changed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.deleted.is_empty()
    }
}

/// A working directory bound to a base commit and a branch.
#[derive(Debug)]
pub struct Workspace {
    repo: Repo,
    root: PathBuf,
    state: PathBuf,
    overlay: Overlay,
}

impl Workspace {
    /// Creates a workspace over an already materialised directory.
    pub fn create(repo: &Repo, root: &Path, base: Oid, branch: &str) -> Result<Self, Error> {
        fs::create_dir_all(root)?;

        let id = Id128::now();
        let directory = repo.workspaces_dir().join(id.to_hex());
        fs::create_dir_all(&directory)?;

        let state = directory.join("state");
        let overlay = Overlay::new(id, branch, base);
        atomic_write(&state, &overlay.encode()?)?;

        Marker {
            workspace: id,
            repo: repo.root().canonicalize()?,
        }
        .write(root)?;

        Ok(Self {
            repo: repo.clone(),
            root: root.to_path_buf(),
            state,
            overlay,
        })
    }

    /// Finds the workspace containing `start`, if any.
    pub fn find(start: &Path) -> Result<Option<Self>, Error> {
        let start = start.canonicalize()?;
        for directory in start.ancestors() {
            let Some(marker) = Marker::read(directory)? else {
                continue;
            };
            let repo = Repo::open(&marker.repo)?;
            let state = repo
                .workspaces_dir()
                .join(marker.workspace.to_hex())
                .join("state");
            let overlay = Overlay::decode(&fs::read(&state)?)?;
            return Ok(Some(Self {
                repo,
                root: directory.to_path_buf(),
                state,
                overlay,
            }));
        }
        Ok(None)
    }

    /// Returns the repository.
    #[must_use]
    pub fn repo(&self) -> &Repo {
        &self.repo
    }

    /// Returns the working directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the commit this workspace is relative to.
    #[must_use]
    pub fn base(&self) -> Oid {
        self.overlay.base
    }

    /// Returns the branch this workspace advances, empty when detached.
    #[must_use]
    pub fn branch(&self) -> &str {
        &self.overlay.branch
    }

    /// Returns the recorded changes.
    #[must_use]
    pub fn changes(&self) -> PathChanges {
        self.overlay.changes()
    }

    /// Compares the working directory with the base, without writing anything.
    pub fn status(&self) -> Result<Status, Error> {
        Ok(self.compute()?.1)
    }

    /// Rescans the working directory and rewrites the overlay.
    pub fn record(&mut self) -> Result<Status, Error> {
        let (entries, status) = self.compute()?;
        self.overlay.replace(entries);
        self.persist()?;
        Ok(status)
    }

    fn compute(&self) -> Result<(BTreeMap<Vec<u8>, Change>, Status), Error> {
        let store = self.repo.objects();
        let work = scan_files(&self.root, store)?;
        let base = match self.overlay.base {
            Oid::ZERO => BTreeMap::new(),
            base => flatten(base_tree(&self.repo, base)?, store)?,
        };

        let mut entries = BTreeMap::new();
        let mut status = Status::default();

        for (path, (oid, mode)) in &work {
            let wanted = Change::Put {
                oid: *oid,
                mode: *mode,
            };
            let current = self.overlay.entries().get(path).cloned().or_else(|| {
                base.get(path).map(|(oid, mode)| Change::Put {
                    oid: *oid,
                    mode: *mode,
                })
            });
            if current.as_ref() == Some(&wanted) {
                continue;
            }
            if base.contains_key(path) {
                status.modified.push(path.clone());
            } else {
                status.added.push(path.clone());
            }
            entries.insert(path.clone(), wanted);
        }

        let mut candidates: BTreeSet<Vec<u8>> = base.keys().cloned().collect();
        candidates.extend(self.overlay.entries().keys().cloned());
        for path in candidates {
            if work.contains_key(&path) || !base.contains_key(&path) {
                continue;
            }
            status.deleted.push(path.clone());
            entries.insert(path, Change::Delete);
        }

        Ok((entries, status))
    }

    /// Moves the base forward and drops the recorded changes.
    pub fn advance(&mut self, commit: Oid) -> Result<(), Error> {
        self.overlay.base = commit;
        self.overlay.replace(BTreeMap::new());
        self.persist()
    }

    fn persist(&self) -> Result<(), Error> {
        atomic_write(&self.state, &self.overlay.encode()?)?;
        Ok(())
    }
}

fn base_tree(repo: &Repo, commit: Oid) -> Result<Oid, Error> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => Ok(commit.tree),
        _ => Err(Error::Repo(etymon_repo::Error::NotACommit(commit))),
    }
}
