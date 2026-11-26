//! A working directory bound to a base commit and a branch.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{flatten, scan_files_reusing, scan_files_watching};
use etymon_repo::{PathChanges, Repo};
use etymon_storage::atomic_write;

use crate::Error;
use crate::marker::Marker;
use crate::overlay::Overlay;
use etymon_repo::Index;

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
    stats: PathBuf,
    overlay: Overlay,
    stamps: Index,
}

impl Workspace {
    /// Creates a workspace over an already materialised directory.
    pub fn create(repo: &Repo, root: &Path, base: Oid, branch: &str) -> Result<Self, Error> {
        fs::create_dir_all(root)?;

        let id = Id128::now();
        let directory = repo.workspaces_dir().join(id.to_hex());
        fs::create_dir_all(&directory)?;

        let state = directory.join("state");
        let stats = directory.join("stats");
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
            stats,
            overlay,
            stamps: Index::default(),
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
            let state_dir = repo.workspaces_dir().join(marker.workspace.to_hex());
            let state = state_dir.join("state");
            let overlay = Overlay::decode(&fs::read(&state)?)?;
            let stats = state_dir.join("stats");
            let stamps = Index::read(&stats);
            return Ok(Some(Self {
                repo,
                root: directory.to_path_buf(),
                state,
                stats,
                overlay,
                stamps,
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
        let now = now_seconds();
        let known = self.stamps.trusted_before(now);
        Ok(self.compute(now, &known, None)?.status)
    }

    /// Rescans the working directory and rewrites the overlay.
    ///
    /// Only the files whose stamp no longer matches are read: the rest keep the
    /// blob they had last time.
    pub fn record(&mut self) -> Result<Status, Error> {
        self.record_watching(None, None)
    }

    /// Records the workspace, reading only the paths `dirty` names.
    ///
    /// `watcher` is the watch those paths were reported under, kept with the stamps
    /// so that the next record can ask the same watch what moved since.
    pub fn record_watching(
        &mut self,
        dirty: Option<&BTreeSet<Vec<u8>>>,
        watcher: Option<(i64, u64)>,
    ) -> Result<Status, Error> {
        let status = self.prepare_watching(dirty, watcher)?;
        self.persist()?;
        Ok(status)
    }

    /// Computes a record and keeps it in memory, without writing it to disk.
    ///
    /// `commit_workspace` uses this before appending the log entry: a commit that
    /// is refused must leave no overlay behind, or the next attempt would see the
    /// work as already recorded and commit nothing.
    pub fn prepare_watching(
        &mut self,
        dirty: Option<&BTreeSet<Vec<u8>>>,
        watcher: Option<(i64, u64)>,
    ) -> Result<Status, Error> {
        let now = now_seconds();
        let known = self.stamps.trusted_before(now);
        // A watcher can only add to what the index already knows. With no trusted
        // file stamps there is nothing to add to, and a directory touched in this
        // second may hold a name the watcher has not reported yet: read the tree.
        let recent_dir = self.stamps.dirs().values().any(|stamp| stamp.mtime >= now);
        let dirty = if recent_dir {
            None
        } else {
            dirty.filter(|_| !known.files().is_empty())
        };
        let mut paths = BTreeSet::new();
        let dirty = dirty.map(|dirty| {
            paths.clone_from(dirty);
            // A stamp taken in this same second is not trustworthy either way.
            paths.extend(
                self.stamps
                    .files()
                    .iter()
                    .filter(|(_, stamp)| stamp.mtime >= now)
                    .map(|(path, _)| path.clone()),
            );
            &paths
        });

        let scanned = self.compute(now, &known, dirty)?;
        self.overlay.replace(scanned.entries);
        self.stamps = scanned.stamps;
        self.stamps.set_watcher(watcher);
        Ok(scanned.status)
    }

    /// Writes the current overlay and stamps without changing the base.
    pub fn save(&self) -> Result<(), Error> {
        self.persist()
    }

    /// Returns the watch the stamps were taken under, if any.
    #[must_use]
    pub fn watcher(&self) -> Option<(i64, u64)> {
        self.stamps.watcher()
    }

    fn compute(
        &self,
        _now: i64,
        known: &Index,
        dirty: Option<&BTreeSet<Vec<u8>>>,
    ) -> Result<Scanned, Error> {
        let store = self.repo.objects();
        let scan = match dirty {
            Some(paths) => scan_files_watching(&self.root, store, known, paths)?,
            None => scan_files_reusing(&self.root, store, known)?,
        };
        let work = &scan.files;
        let base = match self.overlay.base {
            Oid::ZERO => BTreeMap::new(),
            base => flatten(base_tree(&self.repo, base)?, store)?,
        };

        let mut entries = BTreeMap::new();
        let mut status = Status::default();

        for (path, (oid, mode)) in work {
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

        Ok(Scanned {
            entries,
            status,
            stamps: scan.index,
        })
    }

    /// Moves the base forward and drops the recorded changes.
    pub fn advance(&mut self, commit: Oid) -> Result<(), Error> {
        self.overlay.base = commit;
        self.overlay.replace(BTreeMap::new());
        self.persist()
    }

    fn persist(&self) -> Result<(), Error> {
        // The stamps go first: a stale overlay next to fresh stamps is read
        // correctly, the other way round is not worth thinking about.
        self.stamps.write(&self.stats)?;
        atomic_write(&self.state, &self.overlay.encode()?)?;
        Ok(())
    }
}

struct Scanned {
    entries: BTreeMap<Vec<u8>, Change>,
    status: Status,
    stamps: Index,
}

fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

fn base_tree(repo: &Repo, commit: Oid) -> Result<Oid, Error> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => Ok(commit.tree),
        _ => Err(Error::Repo(etymon_repo::Error::NotACommit(commit))),
    }
}
