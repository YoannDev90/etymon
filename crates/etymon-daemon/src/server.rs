//! The single writer.
//!
//! One thread, one connection at a time. That is the whole concurrency story: the
//! log has one writer, so sequences and ref updates are ordered by arrival rather
//! than by a lock the clients have to get right.

use std::collections::BTreeSet;
use std::fs;
use std::io::BufReader;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use etymon_log::{Entry, EntryId, Log, Operation};
use etymon_repo::{Index, Repo};

use etymon_lease::{Claims, Leases};
use etymon_transport::frame;
use etymon_transport::{Claim, Holder, Request, Response};

use crate::Error;
use crate::watch::{Watcher, Watches};

/// A repository held by one writer.
#[derive(Debug)]
pub struct Daemon {
    log: Log,
    seen: BTreeSet<EntryId>,
    leases: Leases,
    claims: Claims,
    watcher: Option<Watcher>,
    workspaces: Watches,
    index: PathBuf,
    stopping: bool,
}

impl Daemon {
    /// Opens the repository's log.
    pub fn open(repo: &Repo) -> Result<Self, Error> {
        // A watcher that cannot start costs a scan per commit, nothing more.
        let watcher = match Watcher::start(repo.root()) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                eprintln!("etymon: not watching the working tree: {error}");
                None
            }
        };
        let log = Log::open_writer(repo.log_dir())?;
        let seen = log.entries().iter().map(|entry| entry.id).collect();
        Ok(Self {
            log,
            seen,
            leases: Leases::new(1),
            claims: Claims::new(1),
            watcher,
            workspaces: Watches::new(),
            index: repo.index_path(),
            stopping: false,
        })
    }

    /// Answers one request.
    pub fn handle(&mut self, request: Request) -> Response {
        match request {
            Request::Ping => Response::Pong,
            Request::Append { token, entry } => self.append(token, &entry),
            Request::Acquire { name, holder, ttl } => {
                let epoch = self.leases.epoch();
                match self.leases.acquire(epoch, &name, &holder, ttl) {
                    Ok(grant) => Response::Granted {
                        token: grant.token,
                        ttl: grant.ttl,
                    },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Renew { token, ttl } => {
                let epoch = self.leases.epoch();
                match self.leases.renew(epoch, &token, ttl) {
                    Ok(ttl) => Response::Renewed { ttl },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Release { token } => {
                let epoch = self.leases.epoch();
                match self.leases.release(epoch, &token) {
                    Ok(true) => Response::Released,
                    Ok(false) => Response::Error("unknown or expired lease".to_string()),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Holders => Response::Holders(
                self.leases
                    .holders()
                    .into_iter()
                    .map(|lease| Holder {
                        name: lease.name,
                        holder: lease.holder,
                        remaining: lease.remaining,
                    })
                    .collect(),
            ),
            Request::Claim {
                prefix,
                holder,
                ttl,
            } => {
                let epoch = self.claims.epoch();
                match self.claims.claim(epoch, &prefix, &holder, ttl) {
                    Ok(grant) => Response::Claimed {
                        token: grant.token,
                        ttl: grant.ttl,
                    },
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::ReleaseClaim { token } => {
                let epoch = self.claims.epoch();
                match self.claims.release(epoch, &token) {
                    Ok(true) => Response::ClaimReleased,
                    Ok(false) => Response::Error("unknown or expired claim".to_string()),
                    Err(error) => Response::Error(error.to_string()),
                }
            }
            Request::Claims => Response::Claims(
                self.claims
                    .claims()
                    .into_iter()
                    .map(|claim| Claim {
                        prefix: claim.prefix,
                        holder: claim.holder,
                        remaining: claim.remaining,
                    })
                    .collect(),
            ),
            Request::Advance { epoch } => self.advance(epoch),
            Request::Epoch => Response::Epoch {
                epoch: self.leases.epoch(),
            },
            Request::Record { stamps, watcher } => match self.record(&stamps, watcher) {
                Ok(()) => Response::Recorded,
                Err(error) => Response::Error(error.to_string()),
            },
            Request::Watching { root } => match self.tree(&root) {
                Some(watcher) => {
                    let snapshot = watcher.snapshot(u64::MAX);
                    Response::Watching {
                        started: snapshot.started,
                        version: snapshot.version,
                    }
                }
                None => Response::Error("this daemon is not watching the tree".to_string()),
            },
            Request::Dirty { since, root } => match self.tree(&root) {
                Some(watcher) => {
                    let snapshot = watcher.snapshot(since);
                    Response::Dirty {
                        started: snapshot.started,
                        version: snapshot.version,
                        overflow: snapshot.overflow,
                        paths: snapshot.paths,
                    }
                }
                None => Response::Error("this daemon is not watching the tree".to_string()),
            },
            Request::Shutdown => {
                self.stopping = true;
                Response::Bye
            }
        }
    }

    fn advance(&mut self, epoch: u64) -> Response {
        let current = self.leases.epoch().max(self.claims.epoch());
        if epoch <= current {
            return Response::Error(format!("stale leader epoch {epoch}; current is {current}"));
        }
        if let Err(error) = self.leases.advance(epoch) {
            return Response::Error(error.to_string());
        }
        if let Err(error) = self.claims.advance(epoch) {
            return Response::Error(error.to_string());
        }
        Response::Advanced { epoch }
    }

    fn append(&mut self, token: Option<String>, bytes: &[u8]) -> Response {
        let mut entry = match Entry::decode(bytes) {
            Ok(entry) => entry,
            Err(error) => return Response::Error(error.to_string()),
        };
        if self.seen.contains(&entry.id) {
            return Response::Appended;
        }

        for operation in &entry.operations {
            let Operation::RefUpdated { name, .. } = operation else {
                continue;
            };
            if let Some(held) = self.leases.token_of(name)
                && Some(&held) != token.as_ref()
            {
                return Response::Error(format!("{name} is leased"));
            }
        }

        entry.sequence = self.log.state().sequence + 1;
        entry.epoch = entry.epoch.max(self.log.state().epoch.max(1));

        let id = entry.id;
        match self.log.append(entry) {
            Ok(()) => {
                self.seen.insert(id);
                Response::Appended
            }
            Err(error) => Response::Error(error.to_string()),
        }
    }

    /// Returns the watcher for the tree `root` names, if it has one.
    ///
    /// An empty path is the repository's own directory, watched since the daemon
    /// started. Any other path is a workspace, watched from the moment it is asked
    /// about.
    fn tree(&mut self, root: &[u8]) -> Option<&Watcher> {
        if root.is_empty() {
            return self.watcher.as_ref();
        }
        let path = PathBuf::from(std::ffi::OsStr::from_bytes(root));
        self.workspaces.get(&path)
    }

    /// Writes the stamps the client took.
    ///
    /// The client can say what it read; only the daemon can say whether the watch
    /// those stamps were taken under is still its own, so the marker is checked
    /// here and dropped when it does not hold.
    fn record(&self, stamps: &[u8], watcher: Option<(i64, u64)>) -> Result<(), Error> {
        let mut index = Index::decode(stamps)?;
        let attested = watcher.filter(|(started, _)| {
            self.watcher
                .as_ref()
                .is_some_and(|running| running.started() == *started)
        });
        index.set_watcher(attested);
        index.write(&self.index)?;
        Ok(())
    }

    fn connection(&mut self, stream: UnixStream) -> Result<(), Error> {
        let mut writer = stream.try_clone()?;
        let mut reader = BufReader::new(stream);

        let response = match frame::read_frame(&mut reader) {
            Ok(bytes) => match Request::decode(&bytes) {
                Ok(request) => self.handle(request),
                Err(error) => Response::Error(error.to_string()),
            },
            Err(error) => Response::Error(error.to_string()),
        };

        let payload = response.encode()?;
        // A client that hung up before the answer is not the daemon's problem.
        let _ = frame::write_frame(&mut writer, &payload);
        Ok(())
    }
}

/// How long the daemon waits for a request before it leaves, if it should.
///
/// The watch only pays off while it is running, so the default is long enough to
/// cover the gaps in a working session and short enough not to outlive one.
fn idle_limit() -> Option<Duration> {
    let seconds = std::env::var("ETYMON_DAEMON_IDLE")
        .ok()
        .and_then(|raw| raw.parse().ok())
        .unwrap_or(600);
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn lock(activity: &Mutex<Instant>) -> std::sync::MutexGuard<'_, Instant> {
    activity
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn watch_idle(activity: Arc<Mutex<Instant>>, socket: PathBuf, idle: Duration) {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(Duration::from_secs(1).min(idle));
            if lock(&activity).elapsed() >= idle {
                // Nothing has asked anything for a while: the next client starts a new
                // daemon, and its index marker says so.
                let _ = fs::remove_file(&socket);
                std::process::exit(0);
            }
        }
    });
}

/// Serves `repo` on `socket` until asked to stop.
pub fn serve(repo: &Repo, socket: &Path) -> Result<(), Error> {
    if let Some(parent) = socket.parent() {
        fs::create_dir_all(parent)?;
    }

    // The log comes first: a daemon that cannot write must not take the socket
    // away from the one that can.
    let mut daemon = Daemon::open(repo)?;
    let _ = fs::remove_file(socket);
    let listener = UnixListener::bind(socket)?;

    let activity = Arc::new(Mutex::new(Instant::now()));
    if let Some(idle) = idle_limit() {
        watch_idle(Arc::clone(&activity), socket.to_path_buf(), idle);
    }

    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        // Held across the request so the idle check cannot fire in the middle of
        // one.
        let mut last = lock(&activity);
        *last = Instant::now();
        let outcome = daemon.connection(stream);
        *last = Instant::now();
        drop(last);
        // One client's failure is not the daemon's.
        if let Err(error) = outcome {
            eprintln!("etymon: {error}");
        }
        if daemon.stopping {
            break;
        }
    }

    let _ = fs::remove_file(socket);
    Ok(())
}
