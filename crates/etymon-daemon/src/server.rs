//! The single writer.
//!
//! One thread, one connection at a time. That is the whole concurrency story: the
//! log has one writer, so sequences and ref updates are ordered by arrival rather
//! than by a lock the clients have to get right.

use std::fs;
use std::io::BufReader;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use etymon_log::{Entry, Log, Operation};
use etymon_repo::{Index, Repo};

use crate::Error;
use crate::frame;
use crate::lease::Leases;
use crate::protocol::{Request, Response};
use crate::watch::Watcher;

/// A repository held by one writer.
#[derive(Debug)]
pub struct Daemon {
    log: Log,
    leases: Leases,
    watcher: Option<Watcher>,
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
        Ok(Self {
            log: Log::open_writer(repo.log_dir())?,
            leases: Leases::default(),
            watcher,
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
                match self.leases.acquire(&name, &holder, ttl) {
                    Some((token, ttl)) => Response::Granted { token, ttl },
                    None => Response::Error(format!("{name} is already leased")),
                }
            }
            Request::Renew { token, ttl } => match self.leases.renew(&token, ttl) {
                Some(ttl) => Response::Renewed { ttl },
                None => Response::Error("unknown or expired lease".to_string()),
            },
            Request::Release { token } => {
                if self.leases.release(&token) {
                    Response::Released
                } else {
                    Response::Error("unknown or expired lease".to_string())
                }
            }
            Request::Holders => Response::Holders(self.leases.holders()),
            Request::Record { stamps, watcher } => match self.record(&stamps, watcher) {
                Ok(()) => Response::Recorded,
                Err(error) => Response::Error(error.to_string()),
            },
            Request::Watching => match &self.watcher {
                Some(watcher) => {
                    let snapshot = watcher.snapshot(u64::MAX);
                    Response::Watching {
                        started: snapshot.started,
                        version: snapshot.version,
                    }
                }
                None => Response::Error("this daemon is not watching the tree".to_string()),
            },
            Request::Dirty { since } => match &self.watcher {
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

    fn append(&mut self, token: Option<String>, bytes: &[u8]) -> Response {
        let mut entry = match Entry::decode(bytes) {
            Ok(entry) => entry,
            Err(error) => return Response::Error(error.to_string()),
        };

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

        match self.log.append(entry) {
            Ok(()) => Response::Appended,
            Err(error) => Response::Error(error.to_string()),
        }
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
        frame::write_frame(&mut writer, &payload)?;
        Ok(())
    }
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

    let served = (|| {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { continue };
            daemon.connection(stream)?;
            if daemon.stopping {
                break;
            }
        }
        Ok(())
    })();

    let _ = fs::remove_file(socket);
    served
}
