//! A working directory bound to a base commit and a branch.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use etymon_core::id::Id128;
use etymon_core::oid::Oid;
use etymon_repo::tree_builder::Change;
use etymon_repo::worktree::{scan_files_reusing_with, scan_files_watching_with};
use etymon_repo::{PathChanges, Repo, TreeCache};
use etymon_storage::{atomic_write, atomic_write_relaxed};

use crate::Error;
use crate::backend::{
    Backend, OverlayMount, ensure_btrfs_base, ensure_lower, lower_path, prepare_btrfs_target,
    snapshot_btrfs,
};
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

/// Default lifetime of a workspace before it is considered stale.
pub const DEFAULT_TTL: u64 = 7 * 24 * 60 * 60;

/// Default maximum number of active workspaces per agent.
pub const DEFAULT_MAX: usize = 64;

/// A workspace whose state is still being written is not stale yet.
const CREATING_GRACE: i64 = 60;

/// One workspace found in the repository state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Info {
    /// Workspace identifier.
    pub id: Id128,
    /// Base commit, or the zero oid when the state is unreadable.
    pub base: Oid,
    /// Branch, empty when detached or unreadable.
    pub branch: String,
    /// Agent that created it, empty for an older workspace.
    pub agent: String,
    /// Directory bound to it, when the marker still points back.
    pub root: Option<PathBuf>,
    /// Last write to the state or stat cache, in seconds.
    pub last_used: i64,
    /// Backend that materialised the workspace.
    pub backend: Backend,
    /// Base whose lower tree is mounted, for the overlay backend.
    pub lower_base: Oid,
    /// True when the marker, state or TTL says it is no longer live.
    pub stale: bool,
}

/// The agent name used for new workspaces.
#[must_use]
pub fn agent_from_env() -> String {
    std::env::var("ETYMON_AGENT")
        .or_else(|_| std::env::var("ETYMON_HOLDER"))
        .unwrap_or_else(|_| "local".to_string())
}

/// The workspace TTL from `ETYMON_WORKSPACE_TTL`, or the default.
#[must_use]
pub fn ttl_from_env() -> u64 {
    std::env::var("ETYMON_WORKSPACE_TTL")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_TTL)
}

/// The per-agent workspace limit from `ETYMON_WORKSPACE_MAX`, or the default.
#[must_use]
pub fn max_from_env() -> usize {
    std::env::var("ETYMON_WORKSPACE_MAX")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(DEFAULT_MAX)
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

/// What to undo when a workspace is not recorded after it was materialised.
enum Undo {
    /// Nothing was mounted or snapshotted; the copy backend keeps its files.
    None,
    /// An overlayfs mount to unmount.
    Mount(OverlayMount),
    /// A btrfs snapshot to remove; `existed` says the target directory was an
    /// empty directory before the snapshot replaced it and must come back.
    Snapshot { root: PathBuf, existed: bool },
}

impl Undo {
    fn undo(&self) {
        match self {
            Self::None => {}
            Self::Mount(mount) => {
                let _ = mount.unmount();
            }
            Self::Snapshot { root, existed } => {
                let _ = fs::remove_dir_all(root);
                if *existed {
                    let _ = fs::create_dir_all(root);
                }
            }
        }
    }
}

impl Workspace {
    /// Creates a workspace over an already materialised directory.
    pub fn create(repo: &Repo, root: &Path, base: Oid, branch: &str) -> Result<Self, Error> {
        Self::create_with(repo, root, base, branch, Backend::Copy, Id128::now())
    }

    /// Creates a workspace with a chosen identifier.
    ///
    /// A caller that names the workspace before it exists — `etymon task open`
    /// does, because the directory and the context file are named after it — can
    /// keep one identifier for the directory, the state and the tokens.
    pub fn create_with_id(
        repo: &Repo,
        root: &Path,
        base: Oid,
        branch: &str,
        id: Id128,
    ) -> Result<Self, Error> {
        Self::create_with(repo, root, base, branch, Backend::Copy, id)
    }

    /// Creates a workspace whose files are an overlayfs union.
    ///
    /// The base tree is materialised once into the shared lower directory for
    /// `base`; the workspace itself only has an empty upper and work directory.
    /// Mounting needs `CAP_SYS_ADMIN`.
    pub fn create_overlay(
        repo: &Repo,
        root: &Path,
        base: Oid,
        branch: &str,
    ) -> Result<Self, Error> {
        Self::create_with(repo, root, base, branch, Backend::Overlay, Id128::now())
    }

    /// Creates a workspace as a snapshot of the shared btrfs base subvolume.
    ///
    /// The base tree is materialised once into `.etymon/workspaces/btrfs/<commit>`;
    /// the workspace root is a snapshot of it, so creation is one snapshot call
    /// whatever the tree weighs, and the root is a real directory on a real
    /// filesystem. It needs a btrfs volume and the `btrfs` tool.
    pub fn create_btrfs(repo: &Repo, root: &Path, base: Oid, branch: &str) -> Result<Self, Error> {
        Self::create_with(repo, root, base, branch, Backend::Btrfs, Id128::now())
    }

    fn create_with(
        repo: &Repo,
        root: &Path,
        base: Oid,
        branch: &str,
        backend: Backend,
        id: Id128,
    ) -> Result<Self, Error> {
        let existed = root.exists();
        let mut materialised = root.to_path_buf();
        if backend == Backend::Btrfs {
            // The snapshot creates the root, so an existing directory has to be
            // empty; the repository root never is.
            if let Ok(canonical) = root.canonicalize()
                && canonical == repo.root().canonicalize()?
            {
                return Err(Error::Btrfs(
                    "a btrfs workspace cannot use the repository root".to_string(),
                ));
            }
        } else {
            fs::create_dir_all(root)?;
            materialised = root.canonicalize()?;
            if backend == Backend::Overlay && materialised == repo.root().canonicalize()? {
                return Err(Error::Overlay(
                    "an overlay workspace cannot use the repository root".to_string(),
                ));
            }
        }

        let directory = repo.workspaces_dir().join(id.to_hex());
        fs::create_dir_all(&directory)?;

        let state = directory.join("state");
        let stats = directory.join("stats");
        let mut overlay = Overlay::new(id, branch, base);
        overlay.agent = agent_from_env();
        overlay.backend = backend;
        // The encoded state depends only on these fields, so it is checked
        // before anything is mounted or snapshotted.
        let encoded = overlay.encode()?;

        let undo = match backend {
            Backend::Copy => Undo::None,
            Backend::Overlay => {
                let mount = OverlayMount::new(
                    materialised.clone(),
                    ensure_lower(repo, base)?,
                    directory.join("upper"),
                    directory.join("work"),
                );
                mount.mount()?;
                Undo::Mount(mount)
            }
            Backend::Btrfs => {
                // A non-empty target fails before the base is materialised.
                prepare_btrfs_target(root)?;
                let base_dir = ensure_btrfs_base(repo, base)?;
                snapshot_btrfs(&base_dir, root)?;
                let snapshot = Undo::Snapshot {
                    root: root.to_path_buf(),
                    existed,
                };
                match root.canonicalize() {
                    Ok(canonical) => materialised = canonical,
                    Err(error) => {
                        snapshot.undo();
                        return Err(error.into());
                    }
                }
                snapshot
            }
        };

        // The marker goes first: a concurrent `list` sees a live workspace while
        // the state file is still being written, instead of a stale directory.
        if let Err(error) = (Marker {
            workspace: id,
            repo: repo.root().canonicalize()?,
            branch: overlay.branch.clone(),
            agent: overlay.agent.clone(),
            base: overlay.base,
            backend,
        })
        .write(&materialised)
        {
            undo.undo();
            return Err(error);
        }
        // The marker is durable and carries the initial overlay fields. The
        // state file is only a cache of them until the first change, so it can
        // be written without an fsync and reconstructed if a crash loses it.
        if let Err(error) = atomic_write_relaxed(&state, &encoded) {
            let _ = fs::remove_file(materialised.join(etymon_repo::worktree::MARKER));
            undo.undo();
            return Err(error.into());
        }
        fs::write(directory.join("root"), materialised.as_os_str().as_bytes())?;

        Ok(Self {
            repo: repo.clone(),
            root: materialised,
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
            let overlay = match fs::read(&state) {
                Ok(bytes) => Overlay::decode(&bytes)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let mut overlay = Overlay::new(marker.workspace, &marker.branch, marker.base);
                    overlay.agent = marker.agent.clone();
                    overlay.backend = marker.backend;
                    overlay
                }
                Err(error) => return Err(error.into()),
            };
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

    /// Returns the workspace identifier.
    #[must_use]
    pub fn id(&self) -> Id128 {
        self.overlay.workspace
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

    /// Sets the agent that owns the workspace; `save` writes it.
    pub fn set_agent(&mut self, agent: &str) {
        self.overlay.agent = agent.to_string();
    }

    /// Returns the agent that created the workspace.
    #[must_use]
    pub fn agent(&self) -> &str {
        &self.overlay.agent
    }

    /// Returns the recorded changes.
    #[must_use]
    pub fn changes(&self) -> PathChanges {
        self.overlay.changes()
    }

    /// Records a lease or claim token so that removing the workspace can release it.
    pub fn record_token(&self, kind: &str, token: &str) -> Result<(), Error> {
        let path = self
            .state
            .parent()
            .expect("state has a parent")
            .join(token_file(kind));
        let existing = fs::read_to_string(&path).unwrap_or_default();
        if existing.lines().any(|line| line == token) {
            return Ok(());
        }
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(file, "{token}")?;
        Ok(())
    }

    /// Forgets a token after the daemon accepted its release.
    pub fn forget_token(&self, kind: &str, token: &str) -> Result<(), Error> {
        let path = self
            .state
            .parent()
            .expect("state has a parent")
            .join(token_file(kind));
        let existing = match fs::read_to_string(&path) {
            Ok(existing) => existing,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let kept: String = existing
            .lines()
            .filter(|line| *line != token)
            .map(|line| format!("{line}\n"))
            .collect();
        atomic_write(&path, kept.as_bytes())?;
        Ok(())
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
            Some(paths) => {
                scan_files_watching_with(&self.root, store, known, paths, &self.repo.ignore()?)?
            }
            None => scan_files_reusing_with(&self.root, store, known, &self.repo.ignore()?)?,
        };
        let work = &scan.files;
        let base = match self.overlay.base {
            Oid::ZERO => BTreeMap::new(),
            base => tree_cache(&self.repo)?.flatten(base_tree(&self.repo, base)?, store)?,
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

/// Lists every workspace in the repository, marking the stale ones.
pub fn list(repo: &Repo, ttl: u64) -> Result<Vec<Info>, Error> {
    let directory = repo.workspaces_dir();
    if !directory.exists() {
        return Ok(Vec::new());
    }
    let now = now_seconds();
    let mut found = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(id) = Id128::from_hex(&name) else {
            continue;
        };
        let state_dir = entry.path();
        let state = state_dir.join("state");
        let mut info = Info {
            id,
            base: Oid::ZERO,
            branch: String::new(),
            agent: String::new(),
            root: None,
            last_used: modified(&state).max(modified(&state_dir.join("stats"))),
            backend: Backend::Copy,
            lower_base: Oid::ZERO,
            stale: true,
        };
        let mut live = false;
        if let Ok(bytes) = fs::read(state_dir.join("root")) {
            let root = PathBuf::from(OsString::from_vec(bytes));
            if let Ok(Some(marker)) = Marker::read(&root)
                && marker.workspace == id
            {
                info.root = Some(root);
                info.base = marker.base;
                info.branch = marker.branch;
                info.agent = marker.agent;
                info.backend = marker.backend;
                live = true;
                if !state.exists() {
                    info.last_used = modified(&state_dir).max(modified(&state_dir.join("stats")));
                }
            }
        }
        if let Ok(bytes) = fs::read(&state)
            && let Ok(overlay) = Overlay::decode(&bytes)
        {
            info.base = overlay.base;
            info.branch = overlay.branch;
            info.agent = overlay.agent;
            info.backend = overlay.backend;
            info.lower_base = overlay.lower_base;
        }
        // A directory whose state is missing is either being created or left by
        // a crash. Keep it for a short grace period, then let cleanup take it.
        let recent = modified(&state_dir) >= now.saturating_sub(CREATING_GRACE);
        info.stale = !live && !recent;
        if live
            && ttl > 0
            && info.last_used < now.saturating_sub(i64::try_from(ttl).unwrap_or(i64::MAX))
        {
            info.stale = true;
        }
        found.push(info);
    }
    found.sort_by_key(|info| (info.stale, info.last_used, info.id.to_hex()));
    Ok(found)
}

/// Removes one workspace's marker and state, leaving its files and objects intact.
pub fn remove(repo: &Repo, id: Id128, force: bool, ttl: u64) -> Result<Info, Error> {
    let info = list(repo, ttl)?
        .into_iter()
        .find(|info| info.id == id)
        .ok_or(Error::UnknownWorkspace(id))?;
    if !info.stale && !force {
        return Err(Error::ActiveWorkspace(id));
    }
    if let Some(root) = &info.root
        && let Ok(Some(marker)) = Marker::read(root)
        && marker.workspace == id
    {
        if info.backend == Backend::Overlay {
            let mount = OverlayMount::new(
                root.clone(),
                lower_path(repo, info.lower_base),
                repo.workspaces_dir().join(id.to_hex()).join("upper"),
                repo.workspaces_dir().join(id.to_hex()).join("work"),
            );
            mount.unmount()?;
        }
        let _ = fs::remove_file(root.join(etymon_repo::worktree::MARKER));
    }
    match fs::remove_dir_all(repo.workspaces_dir().join(id.to_hex())) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(info)
}

/// Removes lower trees and btrfs base subvolumes that no workspace state references.
///
/// The caller must not already hold the collection guard: this takes it
/// exclusively, so a checkout or removal cannot be half-way through while a
/// base is deleted. State files that are missing or unreadable abort the
/// cleanup instead of guessing what they use.
pub fn prune_lowers(repo: &Repo) -> Result<(), Error> {
    let _gc = repo.lock_gc_exclusive()?;
    let mut referenced = BTreeSet::new();
    let mut btrfs_bases = BTreeSet::new();
    let workspace_root = repo.workspaces_dir();
    if workspace_root.exists() {
        for entry in fs::read_dir(&workspace_root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if Id128::from_hex(&name).is_err() {
                continue;
            }
            let state = entry.path().join("state");
            let bytes = match fs::read(&state) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            let overlay = match Overlay::decode(&bytes) {
                Ok(overlay) => overlay,
                Err(_) => return Ok(()),
            };
            match overlay.backend {
                Backend::Overlay => {
                    referenced.insert(overlay.lower_base);
                }
                Backend::Btrfs => {
                    btrfs_bases.insert(overlay.lower_base);
                }
                Backend::Copy => {}
            }
        }
    }
    prune_base_dir(&workspace_root.join("lower"), &referenced)?;
    // A btrfs base is a subvolume, and `remove_dir_all` unlinks inside it like
    // any other directory, which is how an unreferenced base goes away.
    prune_base_dir(&workspace_root.join("btrfs"), &btrfs_bases)?;
    Ok(())
}

fn prune_base_dir(root: &Path, referenced: &BTreeSet<Oid>) -> Result<(), Error> {
    if !root.exists() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let Ok(base) = Oid::from_hex(&name) else {
            continue;
        };
        if !referenced.contains(&base) {
            fs::remove_dir_all(entry.path())?;
        }
    }
    Ok(())
}

/// Removes stale workspaces and refuses a new one past the per-agent limit.
pub fn enforce_limit(repo: &Repo, agent: &str, ttl: u64, max: usize) -> Result<(), Error> {
    for info in list(repo, ttl)? {
        if info.stale {
            // No force: if another process made it live between the list and the
            // remove, that process wins and this cleanup leaves it alone.
            let _ = remove(repo, info.id, false, ttl);
        }
    }
    let active = list(repo, ttl)?
        .into_iter()
        .filter(|info| !info.stale && info.agent == agent)
        .count();
    if max > 0 && active >= max {
        return Err(Error::TooManyWorkspaces {
            agent: agent.to_string(),
            max,
        });
    }
    Ok(())
}

/// Tokens recorded for one workspace, as `(kind, token)`.
pub fn tokens_of(repo: &Repo, id: Id128) -> Result<Vec<(String, String)>, Error> {
    let directory = repo.workspaces_dir().join(id.to_hex());
    let mut tokens = Vec::new();
    for kind in ["lease", "claim"] {
        let path = directory.join(token_file(kind));
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for token in text.lines().filter(|line| !line.is_empty()) {
            tokens.push((kind.to_string(), token.to_string()));
        }
    }
    Ok(tokens)
}

fn token_file(kind: &str) -> &'static str {
    match kind {
        "lease" => "leases",
        "claim" => "claims",
        _ => "tokens",
    }
}

fn modified(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|elapsed| i64::try_from(elapsed.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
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

fn tree_cache(repo: &Repo) -> Result<TreeCache, Error> {
    Ok(TreeCache::open(
        Repo::metadata_dir(repo.root()).join("trees-v1"),
    )?)
}

fn base_tree(repo: &Repo, commit: Oid) -> Result<Oid, Error> {
    match repo.read_object(commit)? {
        etymon_core::object::Object::Commit(commit) => Ok(commit.tree),
        _ => Err(Error::Repo(etymon_repo::Error::NotACommit(commit))),
    }
}
