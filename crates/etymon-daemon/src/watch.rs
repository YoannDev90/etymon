//! Watching a working tree so the next scan can skip it.
//!
//! The kernel reports every entry added, removed or written under a watch. The
//! daemon keeps the paths it has heard about, each stamped with a version, and
//! answers "what moved since version N". A client that wrote its index at version
//! N can then re-read only those paths instead of walking the tree.
//!
//! The claim is only worth something while the watch has been continuous. The
//! watcher remembers when it started and says so; a client whose index predates
//! that start cannot use it. Anything the kernel says it dropped sets an overflow
//! flag, and an overflowed watcher is worth nothing either.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use inotify::{EventMask, Inotify, WatchDescriptor, WatchMask};

use crate::Error;

/// The name a workspace writes at its root.
const MARKER: &str = etymon_repo::worktree::MARKER;

/// Most paths a watcher will remember before it gives up and forces a scan.
const LIMIT: usize = 100_000;

/// What the watcher knows, as of a moment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// When the watch started, in seconds since the epoch.
    pub started: i64,
    /// The version at the moment of the snapshot.
    pub version: u64,
    /// Whether the kernel dropped events, or the watcher ran out of room.
    pub overflow: bool,
    /// Paths touched after the requested version, relative to the root.
    pub paths: Vec<Vec<u8>>,
}

#[derive(Debug, Default)]
struct State {
    version: u64,
    paths: HashMap<Vec<u8>, u64>,
    overflow: bool,
}

/// A running watch over a working tree.
#[derive(Clone, Debug)]
pub struct Watcher {
    state: Arc<Mutex<State>>,
    started: i64,
}

impl Watcher {
    /// Starts watching `root`, in a thread of its own.
    ///
    /// A watcher that cannot start is not an error: the repository works without
    /// one, its commits just cost a scan.
    pub fn start(root: &Path) -> Result<Self, Error> {
        let mut inotify = Inotify::init()?;
        let mut dirs: HashMap<WatchDescriptor, PathBuf> = HashMap::new();
        add_tree(&mut inotify, root, &mut dirs)?;

        let started = now_seconds();
        let state = Arc::new(Mutex::new(State::default()));
        let shared = Arc::clone(&state);
        let root = root.to_path_buf();

        std::thread::spawn(move || {
            let mut buffer = [0u8; 64 * 1024];
            loop {
                let Ok(events) = inotify.read_events_blocking(&mut buffer) else {
                    // A closed descriptor ends the watch; the daemon is going away.
                    break;
                };

                let mut dirty: Vec<Vec<u8>> = Vec::new();
                let mut grew: Vec<PathBuf> = Vec::new();
                for event in events {
                    if event.mask.contains(EventMask::Q_OVERFLOW) {
                        shared.lock().map(|mut state| state.overflow = true).ok();
                        continue;
                    }
                    let Some(base) = dirs.get(&event.wd) else {
                        continue;
                    };
                    let path = match event.name {
                        Some(name) => base.join(name),
                        None => base.clone(),
                    };
                    let Ok(relative) = path.strip_prefix(&root) else {
                        continue;
                    };
                    if relative.as_os_str().is_empty() || is_repository_state(relative) {
                        continue;
                    }
                    dirty.push(relative.as_os_str().as_bytes().to_vec());

                    let added = event.mask.contains(EventMask::CREATE)
                        || event.mask.contains(EventMask::MOVED_TO);
                    if added && event.mask.contains(EventMask::ISDIR) {
                        grew.push(path);
                    }
                }

                // A directory that appeared is watched from now on. Whatever was
                // written inside before the watch existed is read once, now.
                for dir in grew {
                    if dir.join(MARKER).is_file() {
                        continue;
                    }
                    if add_tree(&mut inotify, &dir, &mut dirs).is_ok() {
                        mark_tree(&dir, &root, &mut dirty);
                    }
                }

                if dirty.is_empty() {
                    continue;
                }
                let Ok(mut state) = shared.lock() else { break };
                if state.overflow {
                    continue;
                }
                if state.paths.len() + dirty.len() > LIMIT {
                    state.overflow = true;
                    state.paths.clear();
                    continue;
                }
                state.version += 1;
                let version = state.version;
                for path in dirty {
                    state.paths.insert(path, version);
                }
            }
        });

        Ok(Self { state, started })
    }

    /// Returns when the watch started, in seconds since the epoch.
    #[must_use]
    pub fn started(&self) -> i64 {
        self.started
    }

    /// Returns what moved after `since`.
    #[must_use]
    pub fn snapshot(&self, since: u64) -> Snapshot {
        let Ok(state) = self.state.lock() else {
            return Snapshot {
                started: self.started,
                overflow: true,
                ..Snapshot::default()
            };
        };
        Snapshot {
            started: self.started,
            version: state.version,
            overflow: state.overflow,
            paths: state
                .paths
                .iter()
                .filter(|(_, version)| **version > since)
                .map(|(path, _)| path.clone())
                .collect(),
        }
    }
}

/// Watches for the trees other than the repository's own directory.
///
/// A workspace is a tree of its own, often outside the repository, and the agent
/// that owns it asks about it by path. The registry keeps the ones in use and drops
/// the least recently asked when it runs out of room: a workspace nobody comes back
/// to costs a walk, not a leak.
#[derive(Debug)]
pub struct Watches {
    trees: Vec<(PathBuf, Watcher)>,
}

/// Most trees watched at once.
const TREES: usize = 64;

impl Default for Watches {
    fn default() -> Self {
        Self::new()
    }
}

impl Watches {
    /// Starts with no tree watched.
    #[must_use]
    pub fn new() -> Self {
        Self { trees: Vec::new() }
    }

    /// Returns the watcher for `root`, starting one if there is none.
    ///
    /// `None` means the watch could not be started, and the caller should scan.
    pub fn get(&mut self, root: &Path) -> Option<&Watcher> {
        // Two spellings of the same directory are one tree.
        let key = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        if let Some(index) = self.trees.iter().position(|(path, _)| *path == key) {
            let tree = self.trees.remove(index);
            self.trees.push(tree);
        } else {
            let watcher = Watcher::start(root).ok()?;
            if self.trees.len() == TREES {
                self.trees.remove(0);
            }
            self.trees.push((key, watcher));
        }
        self.trees.last().map(|(_, watcher)| watcher)
    }

    /// Returns how many trees are watched.
    #[must_use]
    pub fn len(&self) -> usize {
        self.trees.len()
    }

    /// Returns whether no tree is watched.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.trees.is_empty()
    }
}

fn is_repository_state(relative: &Path) -> bool {
    relative.components().any(|part| {
        let name = part.as_os_str();
        name == OsStr::new(".etymon") || name == OsStr::new(MARKER)
    })
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

fn mask() -> WatchMask {
    WatchMask::CREATE
        | WatchMask::DELETE
        | WatchMask::MODIFY
        | WatchMask::ATTRIB
        | WatchMask::MOVED_FROM
        | WatchMask::MOVED_TO
        | WatchMask::DELETE_SELF
        | WatchMask::MOVE_SELF
        | WatchMask::CLOSE_WRITE
}

fn add_tree(
    inotify: &mut Inotify,
    dir: &Path,
    dirs: &mut HashMap<WatchDescriptor, PathBuf>,
) -> Result<(), Error> {
    let wd = inotify.watches().add(dir, mask())?;
    dirs.insert(wd, dir.to_path_buf());
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name == OsStr::new(".etymon") || name == OsStr::new(MARKER) {
            continue;
        }
        // A nested workspace has its own watcher and its own commits.
        if entry.path().join(MARKER).is_file() {
            continue;
        }
        add_tree(inotify, &entry.path(), dirs)?;
    }
    Ok(())
}

/// Records every path under `dir`, so a directory that appeared with content in it
/// is not half-known.
fn mark_tree(dir: &Path, root: &Path, dirty: &mut Vec<Vec<u8>>) {
    if dir.join(MARKER).is_file() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == OsStr::new(".etymon") || name == OsStr::new(MARKER) {
            continue;
        }
        let path = entry.path();
        let Ok(relative) = path.strip_prefix(root) else {
            continue;
        };
        if is_repository_state(relative) {
            continue;
        }
        dirty.push(relative.as_os_str().as_bytes().to_vec());
        if entry.file_type().map(|kind| kind.is_dir()).unwrap_or(false) {
            mark_tree(&path, root, dirty);
        }
    }
}
