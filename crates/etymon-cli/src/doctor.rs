//! A cheap answer to "is this repository healthy?".
//!
//! `fsck` proves integrity by walking every object; `doctor` looks for the faults
//! a session actually meets by reading the small files a command reads anyway. It
//! never repairs and never writes: reporting is the whole job.

use std::fs;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, bail};
use etymon_core::object::Object;
use etymon_log::{Log, Snapshot};
use etymon_refs::Head;
use etymon_repo::{FORMAT_VERSION, HASH_ALGORITHM, Repo};
use serde_json::{Value, json};

use crate::json;

/// How long a ping to the daemon may take before the socket is called silent.
const PING_TIMEOUT: Duration = Duration::from_secs(2);

/// How many problems one check names before summarising the rest.
const NAMED: usize = 3;

/// The verdict of one check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Status {
    Ok,
    Warn,
    Fail,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Warn => "warn",
            Self::Fail => "fail",
        }
    }
}

struct Check {
    name: &'static str,
    status: Status,
    detail: String,
}

#[derive(Default)]
struct Report {
    checks: Vec<Check>,
}

impl Report {
    fn add(&mut self, name: &'static str, status: Status, detail: impl Into<String>) {
        self.checks.push(Check {
            name,
            status,
            detail: detail.into(),
        });
    }

    fn ok(&mut self, name: &'static str, detail: impl Into<String>) {
        self.add(name, Status::Ok, detail);
    }

    fn warn(&mut self, name: &'static str, detail: impl Into<String>) {
        self.add(name, Status::Warn, detail);
    }

    fn fail(&mut self, name: &'static str, detail: impl Into<String>) {
        self.add(name, Status::Fail, detail);
    }

    fn failed(&self) -> bool {
        self.checks.iter().any(|check| check.status == Status::Fail)
    }

    fn counts(&self) -> (usize, usize, usize) {
        let count = |status: Status| {
            self.checks
                .iter()
                .filter(|check| check.status == status)
                .count()
        };
        (count(Status::Ok), count(Status::Warn), count(Status::Fail))
    }

    fn to_json(&self) -> Value {
        let (ok, warn, fail) = self.counts();
        json!({
            "checks": self
                .checks
                .iter()
                .map(|check| json!({
                    "name": check.name,
                    "status": check.status.as_str(),
                    "detail": check.detail,
                }))
                .collect::<Vec<_>>(),
            "summary": {"ok": ok, "warn": warn, "fail": fail},
        })
    }
}

/// Checks the repository and reports every check, in a stable order.
pub fn run(deep: bool, json_output: bool) -> Result<()> {
    let repo = crate::discover()?;
    let report = inspect(&repo, deep);
    if json_output {
        let failed = report.failed();
        json::emit(&json::envelope("doctor", !failed, report.to_json()))?;
        if failed {
            return Err(json::reported());
        }
        return Ok(());
    }

    for check in &report.checks {
        println!(
            "{:<4} {:<12} {}",
            check.status.as_str(),
            check.name,
            check.detail
        );
    }
    let (ok, warn, fail) = report.counts();
    println!("{ok} ok, {warn} warn, {fail} fail");
    if report.failed() {
        bail!("{fail} check(s) failed");
    }
    Ok(())
}

/// Runs every check. The repository has already been opened by `discover`.
fn inspect(repo: &Repo, deep: bool) -> Report {
    let mut report = Report::default();
    header(repo, &mut report);
    let log = log(repo, &mut report);
    head(repo, log.as_ref(), &mut report);
    refs(repo, log.as_ref(), &mut report);
    snapshot(repo, &mut report);
    objects(repo, &mut report);
    dictionaries(repo, &mut report);
    outbox(repo, &mut report);
    workspaces(repo, &mut report);
    daemon(repo, &mut report);
    cache(repo, &mut report);
    locks(repo, &mut report);
    if deep {
        deep_objects(repo, &mut report);
    }
    report
}

fn header(repo: &Repo, report: &mut Report) {
    let header = repo.header();
    if header.format > FORMAT_VERSION {
        report.fail(
            "header",
            format!(
                "format {} is newer than the supported {FORMAT_VERSION}",
                header.format
            ),
        );
    } else if header.hash != HASH_ALGORITHM {
        report.fail("header", format!("unknown hash algorithm {}", header.hash));
    } else {
        report.ok(
            "header",
            format!(
                "format {}, {}, id {}",
                header.format, header.hash, header.id
            ),
        );
    }
}

fn log(repo: &Repo, report: &mut Report) -> Option<Log> {
    match Log::open(repo.log_dir()) {
        Ok(log) => {
            report.ok(
                "log",
                format!(
                    "{} entries, sequence {}",
                    log.entries().len(),
                    log.state().sequence
                ),
            );
            Some(log)
        }
        Err(error) => {
            report.fail("log", format!("{error}"));
            None
        }
    }
}

fn head(repo: &Repo, log: Option<&Log>, report: &mut Report) {
    let head = match Head::read_or_default(&repo.head_path()) {
        Ok(head) => head,
        Err(error) => {
            report.fail("head", format!("{error}"));
            return;
        }
    };
    let Some(log) = log else {
        report.warn("head", "the log is unreadable, so HEAD cannot be resolved");
        return;
    };
    match &head {
        Head::Symbolic(name) => match log.state().refs.get(name) {
            Some(oid) => report.ok("head", format!("HEAD -> {name} at {}", short(*oid))),
            None if log.state().sequence == 0 => {
                report.ok("head", format!("empty repository, HEAD -> {name}"))
            }
            None => report.fail("head", format!("HEAD -> {name}, which no entry sets")),
        },
        Head::Detached(oid) => {
            if repo.objects().contains(*oid) {
                report.ok("head", format!("HEAD detached at {}", short(*oid)));
            } else {
                report.fail(
                    "head",
                    format!("HEAD is detached at {}, which is missing", short(*oid)),
                );
            }
        }
    }
}

fn refs(repo: &Repo, log: Option<&Log>, report: &mut Report) {
    let Some(log) = log else {
        report.warn(
            "refs",
            "the log is unreadable, so the refs cannot be checked",
        );
        return;
    };
    let mut problems = Vec::new();
    for (name, oid) in &log.state().refs {
        if !repo.objects().contains(*oid) {
            problems.push(format!("{name} -> {} is missing", short(*oid)));
            continue;
        }
        let wants_commit = name.starts_with("refs/heads/") || name == "HEAD";
        if wants_commit && !matches!(repo.read_object(*oid), Ok(Object::Commit(_))) {
            problems.push(format!("{name} -> {} is not a commit", short(*oid)));
        }
    }
    if problems.is_empty() {
        report.ok("refs", format!("{} refs", log.state().refs.len()));
    } else {
        report.fail("refs", joined(&problems));
    }
}

fn snapshot(repo: &Repo, report: &mut Report) {
    let path = repo.log_dir().join("snapshot");
    match fs::read(&path) {
        Ok(bytes) => match Snapshot::decode(&bytes) {
            Ok(snapshot) => report.ok(
                "snapshot",
                format!(
                    "sequence {}, {}",
                    snapshot.state.sequence,
                    if snapshot.last.is_some() {
                        "chained"
                    } else {
                        "no anchor (version 1)"
                    }
                ),
            ),
            Err(error) => report.fail("snapshot", format!("{error}")),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            report.ok("snapshot", "no snapshot");
        }
        Err(error) => report.fail("snapshot", format!("{error}")),
    }
}

fn objects(repo: &Repo, report: &mut Report) {
    let root = repo.objects().root();
    if !root.is_dir() {
        report.fail("objects", format!("{} is missing", root.display()));
        return;
    }
    let counter = root.parent().unwrap_or(root).join("store-bytes");
    match fs::read_to_string(&counter) {
        Ok(text) => match text.trim().parse::<u64>() {
            Ok(bytes) => report.ok("objects", format!("{bytes} stored bytes")),
            Err(_) => report.warn(
                "objects",
                "the store-bytes counter is not a number; it is rebuilt on demand",
            ),
        },
        Err(_) => report.ok(
            "objects",
            "store-bytes counter not written yet; it is rebuilt on demand",
        ),
    }
}

fn dictionaries(repo: &Repo, report: &mut Report) {
    let directory = repo.objects().dictionary_dir();
    let current = directory.join("current");
    let text = match fs::read_to_string(&current) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            report.ok("dictionaries", "no dictionary");
            return;
        }
        Err(error) => {
            report.fail("dictionaries", format!("{error}"));
            return;
        }
    };
    let Ok(id) = u32::from_str_radix(text.trim(), 16) else {
        report.fail(
            "dictionaries",
            format!(
                "current holds {:?}, which is not a dictionary id",
                text.trim()
            ),
        );
        return;
    };
    let name = format!("{id:08x}.dict");
    if !directory.join(&name).is_file() {
        report.fail(
            "dictionaries",
            format!("current names {id:08x}, which has no {name}"),
        );
        return;
    }
    match count_files(&directory, "dict") {
        Ok(total) => report.ok(
            "dictionaries",
            format!("current {id:08x}, {} file(s) on disk", total),
        ),
        Err(error) => report.fail("dictionaries", format!("{error}")),
    }
}

fn outbox(repo: &Repo, report: &mut Report) {
    match count_files(&repo.outbox_dir(), "entry") {
        Ok(0) => report.ok("outbox", "empty"),
        Ok(queued) => report.warn(
            "outbox",
            format!("{queued} queued entry(ies); `etymon sync` replays them"),
        ),
        Err(error) => report.warn("outbox", format!("{error}")),
    }
}

fn workspaces(repo: &Repo, report: &mut Report) {
    let list = match etymon_workspace::list(repo, etymon_workspace::ttl_from_env()) {
        Ok(list) => list,
        Err(error) => {
            report.fail("workspaces", format!("{error}"));
            return;
        }
    };
    let stale: Vec<String> = list
        .iter()
        .filter(|workspace| workspace.stale)
        .map(|workspace| workspace.id.to_hex())
        .collect();
    if stale.is_empty() {
        report.ok("workspaces", format!("{} active", list.len()));
    } else {
        let mut detail = format!(
            "{} active, {} stale: {}",
            list.len() - stale.len(),
            stale.len(),
            joined(&stale)
        );
        detail.push_str("; `etymon workspace remove <id>` clears one");
        report.warn("workspaces", detail);
    }
}

fn daemon(repo: &Repo, report: &mut Report) {
    let socket = repo.socket_path();
    if !socket.exists() {
        report.warn("daemon", "not running; commands append locally");
        return;
    }
    match etymon_daemon::ping(&socket, PING_TIMEOUT) {
        Ok(etymon_daemon::Response::Pong) => report.ok("daemon", "answering"),
        Ok(other) => report.fail("daemon", format!("answered a ping with {other:?}")),
        Err(error) => report.fail("daemon", format!("socket exists but no answer: {error}")),
    }
}

fn cache(repo: &Repo, report: &mut Report) {
    let directory = Repo::metadata_dir(repo.root()).join("semantic");
    let Ok(entries) = fs::read_dir(&directory) else {
        report.ok("cache", "no semantic cache");
        return;
    };
    let mut versions = 0;
    let mut extracts = 0u64;
    for entry in entries.flatten() {
        if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            continue;
        }
        versions += 1;
        if let Ok(files) = fs::read_dir(entry.path()) {
            extracts += files
                .flatten()
                .filter(|file| file.file_type().is_ok_and(|kind| kind.is_file()))
                .count() as u64;
        }
    }
    if versions == 0 {
        report.ok("cache", "no semantic cache");
    } else {
        report.ok(
            "cache",
            format!("{versions} extractor version(s), {extracts} cached extract(s)"),
        );
    }
}

fn locks(repo: &Repo, report: &mut Report) {
    let path = repo.gc_lock_path();
    let Ok(text) = fs::read_to_string(&path) else {
        report.ok("locks", "unlocked");
        return;
    };
    let mut fields = text.split_whitespace();
    let pid = fields.next().and_then(|pid| pid.parse::<u32>().ok());
    match pid {
        Some(pid) if Path::new(&format!("/proc/{pid}")).exists() => {
            report.warn("locks", format!("collection lock held by pid {pid}"))
        }
        Some(pid) => report.warn(
            "locks",
            format!("stale collection lock from pid {pid}; the next collection recovers it"),
        ),
        None => report.warn(
            "locks",
            "collection lock without an owner; the next collection recovers it",
        ),
    }
}

fn deep_objects(repo: &Repo, report: &mut Report) {
    match crate::fsck::verify_in(repo, 0) {
        Ok(()) => report.ok("objects-deep", "every object, ref and change verified"),
        Err(error) => report.fail("objects-deep", format!("{error:#}")),
    }
}

/// Joins a list of problems, naming at most [`NAMED`] of them.
fn joined(problems: &[String]) -> String {
    let mut text = problems
        .iter()
        .take(NAMED)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if problems.len() > NAMED {
        text.push_str(&format!("; and {} more", problems.len() - NAMED));
    }
    text
}

/// Counts the files directly inside `directory` whose name ends in `extension`.
fn count_files(directory: &Path, extension: &str) -> std::io::Result<u64> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error),
    };
    let mut count = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.ends_with(&format!(".{extension}"))
            && entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            count += 1;
        }
    }
    Ok(count)
}

fn short(oid: etymon_core::oid::Oid) -> String {
    let hex = oid.to_hex();
    hex[..12.min(hex.len())].to_string()
}
