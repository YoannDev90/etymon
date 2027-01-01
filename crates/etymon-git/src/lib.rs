//! Import and export bridge to Git repositories.
//!
//! This bridge reads loose objects and packfiles and writes loose objects with
//! either Git object format. A Git object is translated into its Etymon peer;
//! export rebuilds the Git bytes from the Etymon object, so an imported
//! repository round-trips without a side table. The object format and the
//! Gitlink width are recorded in `.etymon/git`. A checked-out submodule is
//! imported into a child Etymon repository and exported back into its path.

mod pack;
mod packwrite;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use etymon_core::commit::{Commit, Identity};
use etymon_core::id::Id128;
use etymon_core::object::{Object, ObjectType};
use etymon_core::oid::Oid;
use etymon_core::tag::Tag;
use etymon_core::tree::{EntryMode, Tree, TreeEntry};
use etymon_log::{Entry, Log, Operation, validate_ref_name};
use etymon_refs::Head;
use etymon_repo::Repo;
use etymon_storage::atomic_write_relaxed;
use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use sha1::Sha1;
use sha2::Sha256;

use pack::PackSet;
use packwrite::PackWriter;

/// Length of a SHA-1 Git object identifier.
pub const GIT_OID_LEN: usize = 20;

/// Length of a SHA-256 Git object identifier.
pub const GIT_SHA256_LEN: usize = 32;

/// The object format of a Git repository.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitHash {
    /// Git's original SHA-1 format.
    Sha1,
    /// Git's SHA-256 format.
    Sha256,
}

impl GitHash {
    /// Returns the identifier length in bytes.
    #[must_use]
    pub const fn byte_len(self) -> usize {
        match self {
            Self::Sha1 => GIT_OID_LEN,
            Self::Sha256 => GIT_SHA256_LEN,
        }
    }

    /// Returns the Git configuration name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Sha1 => "sha1",
            Self::Sha256 => "sha256",
        }
    }

    /// Hashes a complete Git object, header included.
    fn digest(self, raw: &[u8]) -> GitOid {
        use sha1::Digest as _;
        match self {
            Self::Sha1 => {
                let digest: [u8; GIT_OID_LEN] = Sha1::digest(raw).into();
                GitOid::from_bytes(digest)
            }
            Self::Sha256 => {
                let digest: [u8; GIT_SHA256_LEN] = Sha256::digest(raw).into();
                GitOid::from_sha256(digest)
            }
        }
    }
}

/// Errors from the Git bridge.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// A file could not be read or written.
    #[error(transparent)]
    Io(#[from] std::io::Error),
    /// An Etymon object could not be encoded or decoded.
    #[error(transparent)]
    Core(#[from] etymon_core::Error),
    /// The Etymon repository failed.
    #[error(transparent)]
    Repo(#[from] etymon_repo::Error),
    /// The operation log failed.
    #[error(transparent)]
    Log(#[from] etymon_log::Error),
    /// A ref could not be written.
    #[error(transparent)]
    Refs(#[from] etymon_refs::Error),
    /// A Git object is malformed.
    #[error("malformed Git object: {0}")]
    Malformed(String),
    /// A Git object is referenced but absent from the object store.
    #[error("Git object {0} is missing from the object store")]
    MissingObject(String),
    /// The source uses a feature this slice does not implement.
    #[error("unsupported Git feature: {0}")]
    Unsupported(String),
    /// An LFS pointer could not be expanded in a strict import.
    #[error("Git LFS: {0}")]
    Lfs(String),
    /// The sink that owns the log refused the entry.
    #[error("{0}")]
    Refused(String),
    /// The target already holds something the bridge must not overwrite.
    #[error("target is not empty: {0}")]
    NotEmpty(PathBuf),
    /// The Etymon repository already has history.
    #[error("the Etymon repository already has history")]
    EtymonNotEmpty,
}

/// A Git object identifier, SHA-1 or SHA-256.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GitOid {
    bytes: [u8; GIT_SHA256_LEN],
    len: u8,
}

impl std::fmt::Display for GitOid {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.to_hex())
    }
}

impl GitOid {
    /// Parses 40 or 64 hexadecimal characters.
    pub fn from_hex(text: &str) -> Result<Self, Error> {
        let bytes = text.as_bytes();
        let len = if bytes.len() == GIT_OID_LEN * 2 {
            GIT_OID_LEN
        } else if bytes.len() == GIT_SHA256_LEN * 2 {
            GIT_SHA256_LEN
        } else {
            return Err(Error::Malformed(format!("invalid Git object id {text:?}")));
        };
        let mut out = [0u8; GIT_SHA256_LEN];
        for (index, slot) in out[..len].iter_mut().enumerate() {
            let high = hex_value(bytes[index * 2])?;
            let low = hex_value(bytes[index * 2 + 1])?;
            *slot = (high << 4) | low;
        }
        Ok(Self {
            bytes: out,
            len: len as u8,
        })
    }

    /// Builds a SHA-1 identifier from raw bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; GIT_OID_LEN]) -> Self {
        let mut out = [0u8; GIT_SHA256_LEN];
        let mut index = 0;
        while index < GIT_OID_LEN {
            out[index] = bytes[index];
            index += 1;
        }
        Self {
            bytes: out,
            len: GIT_OID_LEN as u8,
        }
    }

    /// Builds a SHA-256 identifier from raw bytes.
    #[must_use]
    pub const fn from_sha256(bytes: [u8; GIT_SHA256_LEN]) -> Self {
        Self {
            bytes,
            len: GIT_SHA256_LEN as u8,
        }
    }

    /// Builds an identifier from raw bytes of either supported length.
    pub fn from_raw(bytes: &[u8]) -> Result<Self, Error> {
        match bytes.len() {
            GIT_OID_LEN => {
                let mut out = [0u8; GIT_OID_LEN];
                out.copy_from_slice(bytes);
                Ok(Self::from_bytes(out))
            }
            GIT_SHA256_LEN => {
                let mut out = [0u8; GIT_SHA256_LEN];
                out.copy_from_slice(bytes);
                Ok(Self::from_sha256(out))
            }
            other => Err(Error::Malformed(format!("Git object id has {other} bytes"))),
        }
    }

    /// Returns the raw bytes.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    /// Returns the object format.
    #[must_use]
    pub const fn hash(self) -> GitHash {
        if self.len as usize == GIT_SHA256_LEN {
            GitHash::Sha256
        } else {
            GitHash::Sha1
        }
    }

    /// Renders the identifier as lowercase hexadecimal.
    #[must_use]
    pub fn to_hex(self) -> String {
        let mut out = String::with_capacity(usize::from(self.len) * 2);
        for byte in self.as_bytes() {
            out.push(char::from_digit(u32::from(byte >> 4), 16).unwrap_or('0'));
            out.push(char::from_digit(u32::from(byte & 0x0f), 16).unwrap_or('0'));
        }
        out
    }
}

fn hex_value(byte: u8) -> Result<u8, Error> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(Error::Malformed(format!(
            "invalid Git object id byte {:?}",
            char::from(byte)
        ))),
    }
}

/// What an import or export did, including what it refused to guess at.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Blobs imported or exported.
    pub blobs: usize,
    /// Trees imported or exported.
    pub trees: usize,
    /// Commits imported or exported.
    pub commits: usize,
    /// Tags imported or exported.
    pub tags: usize,
    /// Refs imported or exported.
    pub refs: usize,
    /// Submodule repositories imported or exported.
    pub submodules: usize,
    /// Refs or objects deliberately skipped, with the reason.
    pub skipped: Vec<String>,
}

impl Report {
    /// Returns true when nothing was skipped.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.skipped.is_empty()
    }
}

/// Fetches the source worktree's submodules with `git submodule update`.
///
/// This is the opt-in path for remote submodules: Git handles the clone, the
/// credential helper and the LFS smudge filters. It executes Git on the source
/// repository, so it is never implicit.
pub fn fetch_submodules(worktree: &Path) -> Result<(), Error> {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(worktree)
        .args([
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "update",
            "--init",
            "--recursive",
        ])
        .output()?;
    if !output.status.success() {
        return Err(Error::Unsupported(format!(
            "git submodule update failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(())
}

/// Where an import's single `ref.updated` entry goes.
///
/// The bridge never opens the log for writing itself: it translates objects, then
/// hands one entry to this sink. A caller that has a daemon running passes one
/// that appends through it, because the daemon holds the writer lock for its whole
/// lifetime; the plain [`import`] functions pass [`append_exclusive`].
pub type Append<'a> = &'a mut dyn FnMut(&Repo, Entry) -> Result<(), Error>;

/// Appends under the segment lock, for a caller with no daemon to talk to.
pub fn append_exclusive(repo: &Repo, entry: Entry) -> Result<(), Error> {
    let mut log = Log::open_writer(repo.log_dir())?;
    log.append_exclusive(entry)?;
    Ok(())
}

/// What an import reads.
#[derive(Debug, Clone, Copy, Default)]
pub struct Options {
    /// Expand Git LFS pointer blobs from `.git/lfs/objects`.
    pub lfs: bool,
    /// Fail on a missing or invalid LFS object instead of leaving the pointer.
    pub strict_lfs: bool,
}

/// Imports every Git object reachable from a ref into `repo`.
///
/// `worktree` may be a Git worktree (containing `.git`) or a bare repository
/// directory. The first import requires an empty Etymon repository; later imports
/// update the refs of the same object format. Objects are content-addressed, so
/// rerunning an interrupted import resumes at the objects that are still missing.
pub fn import(repo: &Repo, worktree: &Path) -> Result<Report, Error> {
    import_through(repo, worktree, Options::default(), &mut append_exclusive)
}

/// Imports while expanding Git LFS pointer blobs from `.git/lfs/objects`.
///
/// A missing or invalid LFS object leaves the pointer blob in place and adds a
/// note to the report. Expansion is lossy for export: Git receives the content,
/// not the pointer.
pub fn import_lfs(repo: &Repo, worktree: &Path) -> Result<Report, Error> {
    let options = Options {
        lfs: true,
        strict_lfs: false,
    };
    import_through(repo, worktree, options, &mut append_exclusive)
}

/// Like [`import_lfs`], but a missing or invalid LFS object fails the import.
pub fn import_lfs_strict(repo: &Repo, worktree: &Path) -> Result<Report, Error> {
    let options = Options {
        lfs: true,
        strict_lfs: true,
    };
    import_through(repo, worktree, options, &mut append_exclusive)
}

/// Imports, handing the one `ref.updated` entry to `append`.
pub fn import_through(
    repo: &Repo,
    worktree: &Path,
    options: Options,
    append: Append<'_>,
) -> Result<Report, Error> {
    import_with(repo, worktree, options, &[], append)
}

struct ImportContext<'a> {
    stack: &'a mut Vec<PathBuf>,
    urls: &'a mut Vec<String>,
    append: Append<'a>,
    depth: usize,
    lfs: bool,
    strict_lfs: bool,
}

fn import_with(
    repo: &Repo,
    worktree: &Path,
    options: Options,
    extra_commits: &[GitOid],
    append: Append<'_>,
) -> Result<Report, Error> {
    let mut stack = Vec::new();
    let mut urls = Vec::new();
    let mut context = ImportContext {
        stack: &mut stack,
        urls: &mut urls,
        append,
        depth: 0,
        lfs: options.lfs,
        strict_lfs: options.strict_lfs,
    };
    import_with_context(repo, worktree, extra_commits, &mut context)
}

fn import_with_context(
    repo: &Repo,
    worktree: &Path,
    extra_commits: &[GitOid],
    context: &mut ImportContext<'_>,
) -> Result<Report, Error> {
    let canonical = fs::canonicalize(worktree).unwrap_or_else(|_| worktree.to_path_buf());
    if context.depth > 32 {
        return Err(Error::Unsupported(
            "submodule nesting is deeper than 32 levels".to_string(),
        ));
    }
    if context.stack.contains(&canonical) {
        return Err(Error::Unsupported(format!(
            "submodule cycle at {}",
            worktree.display()
        )));
    }
    context.stack.push(canonical);
    let result = import_inner(repo, worktree, extra_commits, context);
    context.stack.pop();
    result
}

fn import_inner(
    repo: &Repo,
    worktree: &Path,
    extra_commits: &[GitOid],
    context: &mut ImportContext<'_>,
) -> Result<Report, Error> {
    let git_dir = resolve_git_dir(worktree)?;
    let hash = read_git_hash(&git_dir)?;
    let log = Log::open(repo.log_dir())?;
    let existing = log.state().sequence != 0;
    let sidecar_file = Repo::metadata_dir(repo.root()).join("git");
    let sidecar = if existing {
        if !sidecar_file.is_file() {
            return Err(Error::EtymonNotEmpty);
        }
        let sidecar = read_git_sidecar(repo)?;
        if sidecar.hash != hash {
            return Err(Error::Unsupported(format!(
                "the imported repository uses {}, but the source uses {}",
                sidecar.hash.name(),
                hash.name()
            )));
        }
        sidecar
    } else {
        GitSidecar {
            hash,
            refs: BTreeSet::new(),
        }
    };

    let refs = read_refs(&git_dir, hash)?;
    let source_empty = refs.is_empty();
    if source_empty && !existing && extra_commits.is_empty() {
        return Err(Error::Unsupported(
            "the Git repository has no refs".to_string(),
        ));
    }
    let object_dirs = object_dirs(&git_dir)?;
    let packs = PackSet::open(&object_dirs, hash)?;
    let mut importer = Importer {
        repo,
        lfs_objects: context.lfs.then(|| git_dir.join("lfs").join("objects")),
        strict_lfs: context.strict_lfs,
        object_dirs,
        hash,
        packs,
        objects: HashMap::new(),
        report: Report::default(),
        batch: None,
        pending: Vec::new(),
        pending_bytes: 0,
        bundled: 0,
        bundle_bytes: 0,
        bundle_deltas: 0,
    };
    let mut imported_refs = BTreeMap::new();
    for (name, git_oid) in &refs {
        if validate_ref_name(name).is_err() {
            importer
                .report
                .skipped
                .push(format!("{name}: ref name is not representable"));
            continue;
        }
        match importer.import_object(*git_oid) {
            Ok(oid) => {
                imported_refs.insert(name.clone(), oid);
            }
            // A strict LFS miss is the user's explicit condition, not a per-ref
            // skip; the import must stop.
            Err(error @ Error::Lfs(_)) => return Err(error),
            Err(error) => {
                importer.report.skipped.push(format!("{name}: {error}"));
            }
        }
    }
    for git_oid in extra_commits {
        let name = format!("refs/etymon/gitlink/{}", git_oid.to_hex());
        match importer.import_object(*git_oid) {
            Ok(oid) => {
                imported_refs.insert(name, oid);
            }
            Err(error) => importer
                .report
                .skipped
                .push(format!("gitlink target {}: {error}", git_oid.to_hex())),
        }
    }
    if imported_refs.is_empty() && !source_empty {
        return Err(Error::Unsupported("no ref could be imported".to_string()));
    }

    let mut operations = Vec::new();
    for (name, oid) in &imported_refs {
        let old = log.state().refs.get(name).copied().unwrap_or(Oid::ZERO);
        if old != *oid {
            operations.push(Operation::RefUpdated {
                name: name.clone(),
                old,
                new: *oid,
            });
        }
    }
    if existing {
        for name in &sidecar.refs {
            if refs.contains_key(name) || imported_refs.contains_key(name) {
                continue;
            }
            let old = log.state().refs.get(name).copied().unwrap_or(Oid::ZERO);
            if old != Oid::ZERO {
                operations.push(Operation::RefUpdated {
                    name: name.clone(),
                    old,
                    new: Oid::ZERO,
                });
            }
        }
    }

    // The objects must be on disk before the log entry that names them, and the
    // append syncs the filesystem.
    importer.flush()?;
    importer.finish_bundles()?;

    let managed = imported_refs.keys().cloned().collect::<BTreeSet<_>>();
    write_git_sidecar(
        repo,
        &GitSidecar {
            hash,
            refs: managed,
        },
    )?;
    if !operations.is_empty() {
        let entry = Entry {
            previous: None,
            id: Id128::now(),
            actor: "git-import".to_string(),
            epoch: 1,
            sequence: 1,
            time: now_seconds(),
            operations,
        };
        (context.append)(repo, entry)?;
    }
    importer.report.refs = imported_refs.len();

    let head = read_head(&git_dir, &refs, hash)?;
    let head = match head {
        Some(HeadValue::Symbolic(name)) if imported_refs.contains_key(&name) => {
            Head::Symbolic(name)
        }
        Some(HeadValue::Detached(git_oid)) => match importer.objects.get(&git_oid) {
            Some(oid) => Head::Detached(*oid),
            None => Head::Symbolic(etymon_refs::MAIN.to_string()),
        },
        _ => Head::Symbolic(etymon_refs::MAIN.to_string()),
    };
    head.write(&repo.head_path())?;

    let mut report = importer.report;
    // Release the segment lock before returning: the next import must be able to
    // take it in the same process.
    drop(log);
    if !imported_refs.is_empty() {
        import_submodules(repo, worktree, &imported_refs, &mut report, context)?;
    }
    Ok(report)
}

#[derive(Clone, Debug)]
struct SubmoduleSpec {
    path: String,
    url: String,
}

fn read_gitmodules(worktree: &Path) -> Result<Vec<SubmoduleSpec>, Error> {
    let path = worktree.join(".gitmodules");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    Ok(parse_gitmodules(&text))
}

fn parse_gitmodules(text: &str) -> Vec<SubmoduleSpec> {
    let mut specs = Vec::new();
    let mut current: Option<SubmoduleSpec> = None;
    for raw in text.lines() {
        let line = strip_git_config_comment(raw).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            if let Some(spec) = current.take()
                && !spec.path.is_empty()
            {
                specs.push(spec);
            }
            current = Some(SubmoduleSpec {
                path: String::new(),
                url: String::new(),
            });
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if let Some(spec) = current.as_mut() {
            let value = parse_git_config_value(value);
            if key.trim().eq_ignore_ascii_case("path") {
                spec.path = value;
            } else if key.trim().eq_ignore_ascii_case("url") {
                spec.url = value;
            }
        }
    }
    if let Some(spec) = current
        && !spec.path.is_empty()
    {
        specs.push(spec);
    }
    specs
}

fn strip_git_config_comment(line: &str) -> &str {
    let mut quoted = false;
    let mut escaped = false;
    for (index, character) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match character {
            '\\' if quoted => escaped = true,
            '"' => quoted = !quoted,
            '#' | ';' if !quoted => return &line[..index],
            _ => {}
        }
    }
    line
}

fn parse_git_config_value(value: &str) -> String {
    let mut result = String::new();
    let mut quoted = false;
    let mut characters = value.trim().chars();
    while let Some(character) = characters.next() {
        match character {
            '"' => quoted = !quoted,
            '\\' if quoted => match characters.next() {
                Some('n') => result.push('\n'),
                Some('t') => result.push('\t'),
                Some('b') => result.push('\u{0008}'),
                Some(next) => result.push(next),
                None => result.push('\\'),
            },
            other => result.push(other),
        }
    }
    result
}

fn local_submodule_url(worktree: &Path, spec: &SubmoduleSpec) -> Option<PathBuf> {
    if spec.url.contains("://") || spec.url.starts_with("git@") {
        return None;
    }
    let path = Path::new(spec.url.trim_start_matches("file://"));
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        worktree.join(path)
    };
    fs::canonicalize(resolved).ok()
}

fn submodule_source(worktree: &Path, spec: &SubmoduleSpec) -> Result<Option<PathBuf>, Error> {
    let root = fs::canonicalize(worktree)?;
    let candidate = worktree.join(&spec.path);
    if !candidate.join(".git").exists() {
        return Ok(None);
    }
    let canonical = fs::canonicalize(&candidate)?;
    if !canonical.starts_with(&root) {
        return Err(Error::Unsupported(format!(
            "submodule path {} escapes the worktree",
            spec.path
        )));
    }
    Ok(Some(canonical))
}

fn submodule_dir_name(path: &[u8]) -> String {
    use sha2::Digest as _;
    use std::fmt::Write as _;
    let digest = Sha256::digest(path);
    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn submodule_repo_root(repo: &Repo, path: &[u8]) -> PathBuf {
    Repo::metadata_dir(repo.root())
        .join("submodules")
        .join(submodule_dir_name(path))
}

fn open_or_init_child(root: &Path) -> Result<Repo, Error> {
    if root.join(".etymon").join("repo").is_file() {
        return Ok(Repo::open(root)?);
    }
    fs::create_dir_all(root)?;
    Ok(Repo::init(root)?)
}

fn collect_gitlinks(
    repo: &Repo,
    refs: impl IntoIterator<Item = Oid>,
) -> Result<BTreeMap<Vec<u8>, Oid>, Error> {
    let mut paths = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for oid in refs {
        walk_gitlinks(repo, oid, &mut seen, &mut paths)?;
    }
    Ok(paths)
}

fn walk_gitlinks(
    repo: &Repo,
    oid: Oid,
    seen: &mut BTreeSet<Oid>,
    paths: &mut BTreeMap<Vec<u8>, Oid>,
) -> Result<(), Error> {
    if !seen.insert(oid) {
        return Ok(());
    }
    match repo.read_object(oid)? {
        Object::Commit(commit) => walk_tree_gitlinks(repo, commit.tree, &mut Vec::new(), paths),
        Object::Tag(tag) => walk_gitlinks(repo, tag.object, seen, paths),
        Object::Tree(_) => walk_tree_gitlinks(repo, oid, &mut Vec::new(), paths),
        Object::Blob(_) => Ok(()),
    }
}

fn walk_tree_gitlinks(
    repo: &Repo,
    tree_oid: Oid,
    prefix: &mut Vec<u8>,
    paths: &mut BTreeMap<Vec<u8>, Oid>,
) -> Result<(), Error> {
    let Object::Tree(tree) = repo.read_object(tree_oid)? else {
        return Ok(());
    };
    for entry in tree.entries() {
        let length = prefix.len();
        if !prefix.is_empty() {
            prefix.push(b'/');
        }
        prefix.extend_from_slice(&entry.name);
        match entry.mode {
            EntryMode::Gitlink => {
                paths.insert(prefix.clone(), entry.oid);
            }
            EntryMode::Tree => walk_tree_gitlinks(repo, entry.oid, prefix, paths)?,
            _ => {}
        }
        prefix.truncate(length);
    }
    Ok(())
}

fn find_gitmodules(repo: &Repo, refs: &[(String, Oid)]) -> Result<Option<Vec<u8>>, Error> {
    let mut seen = BTreeSet::new();
    for (_, oid) in refs {
        if let Some(bytes) = find_blob(repo, *oid, b".gitmodules", &mut seen)? {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn find_blob(
    repo: &Repo,
    oid: Oid,
    target: &[u8],
    seen: &mut BTreeSet<Oid>,
) -> Result<Option<Vec<u8>>, Error> {
    if !seen.insert(oid) {
        return Ok(None);
    }
    match repo.read_object(oid)? {
        Object::Commit(commit) => find_blob_in_tree(repo, commit.tree, target),
        Object::Tag(tag) => find_blob(repo, tag.object, target, seen),
        Object::Tree(_) => find_blob_in_tree(repo, oid, target),
        Object::Blob(_) => Ok(None),
    }
}

fn find_blob_in_tree(repo: &Repo, tree_oid: Oid, target: &[u8]) -> Result<Option<Vec<u8>>, Error> {
    let Object::Tree(tree) = repo.read_object(tree_oid)? else {
        return Ok(None);
    };
    for entry in tree.entries() {
        if entry.mode != EntryMode::Tree
            && entry.name.as_slice() == target
            && let Object::Blob(bytes) = repo.read_object(entry.oid)?
        {
            return Ok(Some(bytes));
        }
    }
    Ok(None)
}

fn import_submodules(
    repo: &Repo,
    worktree: &Path,
    refs: &BTreeMap<String, Oid>,
    report: &mut Report,
    context: &mut ImportContext<'_>,
) -> Result<(), Error> {
    let specs = read_gitmodules(worktree)?;
    if specs.is_empty() {
        return Ok(());
    }
    let by_path: BTreeMap<Vec<u8>, &SubmoduleSpec> = specs
        .iter()
        .map(|spec| (spec.path.as_bytes().to_vec(), spec))
        .collect();
    for (path, target) in collect_gitlinks(repo, refs.values().copied())? {
        let label = String::from_utf8_lossy(&path).into_owned();
        let Some(spec) = by_path.get(&path) else {
            report
                .skipped
                .push(format!("submodule {label}: no .gitmodules entry"));
            continue;
        };
        if let Some(url) = local_submodule_url(worktree, spec)
            && context.stack.contains(&url)
        {
            report
                .skipped
                .push(format!("submodule {label}: cycle at {}", url.display()));
            continue;
        }
        if context.urls.iter().any(|url| url == &spec.url) {
            report
                .skipped
                .push(format!("submodule {label}: cycle at URL {}", spec.url));
            continue;
        }
        let source = match submodule_source(worktree, spec) {
            Ok(Some(source)) => source,
            Ok(None) => {
                report
                    .skipped
                    .push(format!("submodule {label}: not checked out ({})", spec.url));
                continue;
            }
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
                continue;
            }
        };
        let child_root = submodule_repo_root(repo, &path);
        let child = match open_or_init_child(&child_root) {
            Ok(child) => child,
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
                continue;
            }
        };
        let child_git_dir = match resolve_git_dir(&source) {
            Ok(git_dir) => git_dir,
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
                continue;
            }
        };
        let child_hash = match read_git_hash(&child_git_dir) {
            Ok(hash) => hash,
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
                continue;
            }
        };
        let target = match gitlink_git_oid(target, child_hash) {
            Ok(target) => target,
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
                continue;
            }
        };
        let parent_depth = context.depth;
        context.depth += 1;
        context.urls.push(spec.url.clone());
        let result = import_with_context(&child, &source, &[target], context);
        context.urls.pop();
        context.depth = parent_depth;
        match result {
            Ok(child_report) => {
                report.submodules += 1 + child_report.submodules;
                for note in child_report.skipped {
                    report.skipped.push(format!("submodule {label}: {note}"));
                }
            }
            Err(error @ Error::Lfs(_)) if context.strict_lfs => return Err(error),
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
            }
        }
    }
    Ok(())
}

/// Exports every head and tag ref of `repo` into a new or empty Git worktree.
///
/// An existing `.git` is accepted only when it holds no objects, refs or reflogs;
/// the bridge writes loose objects and leaves packing to Git. Use
/// [`export_packed`] to write a packfile and its index instead.
pub fn export(repo: &Repo, worktree: &Path) -> Result<Report, Error> {
    export_with(repo, worktree, false)
}

/// Exports into a packfile and its index instead of loose objects.
///
/// The pack stores whole objects, without deltas; Git can repack it later.
pub fn export_packed(repo: &Repo, worktree: &Path) -> Result<Report, Error> {
    export_with(repo, worktree, true)
}

struct ExportContext<'a> {
    stack: &'a mut Vec<PathBuf>,
    depth: usize,
    packed: bool,
    include_gitlink_refs: bool,
}

fn export_with(repo: &Repo, worktree: &Path, packed: bool) -> Result<Report, Error> {
    let mut stack = Vec::new();
    let mut context = ExportContext {
        stack: &mut stack,
        depth: 0,
        packed,
        include_gitlink_refs: false,
    };
    let report = export_with_context(repo, worktree, &mut context)?;
    if worktree.join(".git").is_dir() {
        absorb_submodule_gitdirs(worktree)?;
    }
    Ok(report)
}

fn export_with_context(
    repo: &Repo,
    worktree: &Path,
    context: &mut ExportContext<'_>,
) -> Result<Report, Error> {
    let git_dir = if worktree.join(".git").exists()
        || !(worktree.join("objects").is_dir() && worktree.join("HEAD").is_file())
    {
        worktree.join(".git")
    } else {
        worktree.to_path_buf()
    };
    let bare = git_dir == worktree;
    if git_dir.exists() {
        ensure_empty_git_dir(&git_dir)?;
    }
    fs::create_dir_all(worktree)?;

    let log = Log::open(repo.log_dir())?;
    let candidates = log
        .state()
        .refs
        .iter()
        .filter(|(name, _)| {
            !name.starts_with(etymon_gc_prefix())
                || (context.include_gitlink_refs && name.starts_with("refs/etymon/gitlink/"))
        })
        .map(|(name, oid)| (name.clone(), *oid))
        .collect::<Vec<_>>();
    if candidates.is_empty() {
        return Err(Error::Unsupported(
            "the Etymon repository has no refs".to_string(),
        ));
    }

    let sidecar = read_git_sidecar(repo)?;
    let hash = sidecar.hash;

    fs::create_dir_all(git_dir.join("objects"))?;
    fs::create_dir_all(git_dir.join("refs").join("heads"))?;
    fs::create_dir_all(git_dir.join("refs").join("tags"))?;
    let config = git_config(hash, bare);
    fs::write(git_dir.join("config"), config)?;

    let mut exporter = Exporter {
        repo,
        git_dir: git_dir.clone(),
        hash,
        objects: HashMap::new(),
        packed: if context.packed {
            Some(PackWriter::create(&git_dir, hash)?)
        } else {
            None
        },
        report: Report::default(),
    };
    let mut exported_refs = BTreeMap::new();
    for (name, oid) in &candidates {
        if validate_ref_name(name).is_err() {
            exporter
                .report
                .skipped
                .push(format!("{name}: ref name is not representable in Git"));
            continue;
        }
        match exporter.export_object(*oid) {
            Ok(git_oid) => {
                exported_refs.insert(name.clone(), git_oid);
            }
            Err(error) if matches!(error, Error::Io(_)) => return Err(error),
            Err(error) => {
                exporter.report.skipped.push(format!("{name}: {error}"));
            }
        }
    }
    if exported_refs.is_empty() {
        return Err(Error::Unsupported(
            "no object could be exported".to_string(),
        ));
    }

    // Objects become durable before any ref names them, as everywhere else.
    if let Some(pack) = exporter.packed.take() {
        pack.finish()?;
    }
    for (name, git_oid) in &exported_refs {
        write_ref(&git_dir, name, *git_oid)?;
    }
    exporter.report.refs = exported_refs.len();

    let head = Head::read_or_default(&repo.head_path())?;

    match head {
        Head::Symbolic(name) => {
            if exported_refs.contains_key(&name) {
                fs::write(git_dir.join("HEAD"), format!("ref: {name}\n"))?;
            } else {
                exporter
                    .report
                    .skipped
                    .push(format!("{name}: HEAD target was not exported"));
                if let Some((fallback, _)) = exported_refs
                    .iter()
                    .find(|(name, _)| name.starts_with("refs/heads/"))
                {
                    fs::write(git_dir.join("HEAD"), format!("ref: {fallback}\n"))?;
                } else if let Some((_, git_oid)) = exported_refs.iter().next() {
                    fs::write(git_dir.join("HEAD"), format!("{}\n", git_oid.to_hex()))?;
                }
            }
        }
        Head::Detached(oid) => match exporter.objects.get(&oid) {
            Some(git_oid) => {
                fs::write(git_dir.join("HEAD"), format!("{}\n", git_oid.to_hex()))?;
            }
            None => exporter
                .report
                .skipped
                .push("HEAD points at an object that was not exported".to_string()),
        },
    }

    if !bare && let Some(bytes) = find_gitmodules(repo, &candidates)? {
        fs::write(worktree.join(".gitmodules"), bytes)?;
    }
    let mut report = exporter.report;
    export_submodules(repo, worktree, &candidates, bare, &mut report, context)?;
    Ok(report)
}

fn absorb_submodule_gitdirs(worktree: &Path) -> Result<(), Error> {
    let git_dir = worktree.join(".git");
    if !git_dir.is_dir() {
        return Ok(());
    }
    absorb_submodule_gitdirs_in(worktree, &git_dir, Path::new(""))
}

fn absorb_submodule_gitdirs_in(
    worktree: &Path,
    git_dir: &Path,
    prefix: &Path,
) -> Result<(), Error> {
    for entry in fs::read_dir(worktree)? {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        if path.join(".git").is_dir() {
            let module = git_dir.join("modules").join(prefix).join(&name);
            if let Some(parent) = module.parent() {
                fs::create_dir_all(parent)?;
            }
            if module.exists() {
                fs::remove_dir_all(&module)?;
            }
            fs::rename(path.join(".git"), &module)?;
            let gitdir = relative_path(&path, &module);
            fs::write(path.join(".git"), format!("gitdir: {}\n", gitdir.display()))?;
            let worktree_path = relative_path(&module, &path);
            let config_path = module.join("config");
            let mut config = fs::read_to_string(&config_path)?;
            config.push_str(&format!(
                "[core]\n\tworktree = {}\n",
                worktree_path.display()
            ));
            fs::write(&config_path, config)?;
            let child_prefix = prefix.join(&name);
            absorb_submodule_gitdirs_in(&path, git_dir, &child_prefix)?;
        } else {
            let child_prefix = prefix.join(&name);
            absorb_submodule_gitdirs_in(&path, git_dir, &child_prefix)?;
        }
    }
    Ok(())
}

fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from = fs::canonicalize(from).unwrap_or_else(|_| from.to_path_buf());
    let to = fs::canonicalize(to).unwrap_or_else(|_| to.to_path_buf());
    let from: Vec<_> = from.components().collect();
    let to: Vec<_> = to.components().collect();
    let common = from
        .iter()
        .zip(&to)
        .take_while(|(left, right)| left == right)
        .count();
    let mut result = PathBuf::new();
    for _ in common..from.len() {
        result.push("..");
    }
    for component in &to[common..] {
        result.push(component.as_os_str());
    }
    if result.as_os_str().is_empty() {
        result.push(".");
    }
    result
}

/// What an object must be written after.
///
/// A tree needs its entries, a commit its tree and its parents, a tag its target.
/// A gitlink is not an object here, so it is not a dependency.
fn dependencies(object: &Object) -> Vec<Oid> {
    match object {
        Object::Blob(_) => Vec::new(),
        Object::Tree(tree) => tree
            .entries()
            .iter()
            .filter(|entry| entry.mode != EntryMode::Gitlink)
            .map(|entry| entry.oid)
            .collect(),
        Object::Commit(commit) => {
            let mut out = Vec::with_capacity(1 + commit.parents.len());
            out.push(commit.tree);
            out.extend(commit.parents.iter().copied());
            out
        }
        Object::Tag(tag) => vec![tag.object],
    }
}

fn export_submodules(
    repo: &Repo,
    worktree: &Path,
    refs: &[(String, Oid)],
    bare: bool,
    report: &mut Report,
    context: &mut ExportContext<'_>,
) -> Result<(), Error> {
    let gitlinks = collect_gitlinks(repo, refs.iter().map(|(_, oid)| *oid))?;
    if gitlinks.is_empty() || find_gitmodules(repo, refs)?.is_none() {
        return Ok(());
    }
    if bare {
        report
            .skipped
            .push("submodules are not exported into a bare repository".to_string());
        return Ok(());
    }
    for (path, _) in gitlinks {
        let label = String::from_utf8_lossy(&path).into_owned();
        if context.depth > 32 {
            report.skipped.push(format!(
                "submodule {label}: nesting is deeper than 32 levels"
            ));
            continue;
        }
        let child_root = submodule_repo_root(repo, &path);
        if !child_root.join(".etymon").join("repo").is_file() {
            report
                .skipped
                .push(format!("submodule {label}: no imported repository"));
            continue;
        }
        let canonical = fs::canonicalize(&child_root).unwrap_or_else(|_| child_root.clone());
        if context.stack.contains(&canonical) {
            report
                .skipped
                .push(format!("submodule {label}: export cycle"));
            continue;
        }
        let child = Repo::open(&child_root)?;
        let target = worktree.join(OsStr::from_bytes(&path));
        let parent_depth = context.depth;
        let parent_gitlinks = context.include_gitlink_refs;
        context.stack.push(canonical);
        context.depth += 1;
        context.include_gitlink_refs = true;
        let result = export_with_context(&child, &target, context);
        context.include_gitlink_refs = parent_gitlinks;
        context.depth = parent_depth;
        context.stack.pop();
        match result {
            Ok(child_report) => {
                report.submodules += 1 + child_report.submodules;
                for note in child_report.skipped {
                    report.skipped.push(format!("submodule {label}: {note}"));
                }
            }
            Err(error) => {
                report.skipped.push(format!("submodule {label}: {error}"));
            }
        }
    }
    Ok(())
}

fn etymon_gc_prefix() -> &'static str {
    "refs/etymon/"
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GitKind {
    Blob,
    Tree,
    Commit,
    Tag,
}

impl GitKind {
    fn parse(text: &str) -> Result<Self, Error> {
        match text {
            "blob" => Ok(Self::Blob),
            "tree" => Ok(Self::Tree),
            "commit" => Ok(Self::Commit),
            "tag" => Ok(Self::Tag),
            other => Err(Error::Unsupported(format!("Git object type {other}"))),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::Tree => "tree",
            Self::Commit => "commit",
            Self::Tag => "tag",
        }
    }

    fn pack_code(self) -> u8 {
        match self {
            Self::Commit => 1,
            Self::Tree => 2,
            Self::Blob => 3,
            Self::Tag => 4,
        }
    }
}

#[derive(Clone)]
struct GitObject {
    kind: GitKind,
    payload: Vec<u8>,
}

struct Importer<'a> {
    repo: &'a Repo,
    lfs_objects: Option<PathBuf>,
    strict_lfs: bool,
    object_dirs: Vec<PathBuf>,
    hash: GitHash,
    packs: PackSet,
    objects: HashMap<GitOid, Oid>,
    report: Report,
    batch: Option<etymon_odb::BundleBatch>,
    pending: Vec<(Oid, ObjectType, Vec<u8>)>,
    pending_bytes: usize,
    bundled: u64,
    bundle_bytes: u64,
    bundle_deltas: u64,
}

/// How much payload the import holds before it encodes and appends a batch.
///
/// Encoding — canonical re-encode, compression, hashing — is the parallel part
/// and runs on every core. The append itself is one sequential file: a bundle is
/// the difference between one write per object and one write per 256 MiB.
const WRITE_BATCH_BYTES: usize = 64 * 1024 * 1024;

/// How large one bundle grows before the import starts the next one.
const BUNDLE_LIMIT: u64 = 256 * 1024 * 1024;

impl Importer<'_> {
    /// Queues an object and returns its id, which is known before it is written.
    fn write(&mut self, object: Object) -> Result<Oid, Error> {
        let oid = object.oid()?;
        let payload = object.encode_payload()?;
        self.pending_bytes += payload.len();
        self.pending.push((oid, object.kind(), payload));
        if self.pending_bytes >= WRITE_BATCH_BYTES {
            self.flush()?;
        }
        Ok(oid)
    }

    /// Encodes the queued payloads on every core, then appends them in order.
    fn flush(&mut self) -> Result<(), Error> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let batch = std::mem::take(&mut self.pending);
        self.pending_bytes = 0;
        let repo = self.repo;
        let workers = std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(1)
            .clamp(1, 8);
        let per_worker = batch.len().div_ceil(workers).max(1);
        let failure = std::sync::Mutex::new(None);
        let parts: Vec<Vec<(Oid, ObjectType, Vec<u8>)>> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .chunks(per_worker)
                .map(|part| {
                    let failure = &failure;
                    scope.spawn(move || {
                        let mut encoded = Vec::with_capacity(part.len());
                        for (oid, kind, payload) in part {
                            match repo.encode_for_bundle(*kind, payload) {
                                Ok((_, stored)) => encoded.push((*oid, *kind, stored)),
                                Err(error) => {
                                    let mut slot = failure.lock().expect("write failure lock");
                                    slot.get_or_insert(error);
                                    return encoded;
                                }
                            }
                        }
                        encoded
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("encode thread"))
                .collect()
        });
        if let Some(error) = failure.into_inner().expect("write failure lock") {
            return Err(Error::Repo(error));
        }
        for (oid, kind, stored) in parts.into_iter().flatten() {
            self.append(oid, kind, &stored)?;
        }
        Ok(())
    }

    fn append(&mut self, oid: Oid, kind: ObjectType, stored: &[u8]) -> Result<(), Error> {
        if self
            .batch
            .as_ref()
            .is_some_and(|batch| self.repo.bundle_full(batch))
        {
            let batch = self.batch.take().expect("open bundle");
            let finished = self.repo.finish_bundle(batch)?;
            self.bundle_bytes += finished.bytes;
            self.bundle_deltas += finished.deltas;
        }
        if self.batch.is_none() {
            self.batch = Some(self.repo.bundle_batch(BUNDLE_LIMIT)?);
        }
        let batch = self.batch.as_mut().expect("open bundle");
        let before = self.repo.bundle_objects(batch);
        self.repo.write_bundle_stored(batch, oid, kind, stored)?;
        if self.repo.bundle_objects(batch) > before {
            self.bundled += 1;
        }
        Ok(())
    }

    /// Closes the bundle in progress.
    fn finish_bundles(&mut self) -> Result<(), Error> {
        if let Some(batch) = self.batch.take() {
            let finished = self.repo.finish_bundle(batch)?;
            self.bundle_bytes += finished.bytes;
            self.bundle_deltas += finished.deltas;
        }
        Ok(())
    }
}

impl Importer<'_> {
    fn import_object(&mut self, git_oid: GitOid) -> Result<Oid, Error> {
        if let Some(oid) = self.objects.get(&git_oid) {
            return Ok(*oid);
        }
        let object = self.read_object(git_oid)?;
        let oid = match object.kind {
            GitKind::Blob => {
                self.report.blobs += 1;
                let payload = self.expand_lfs(object.payload)?;
                self.write(Object::Blob(payload))?
            }
            GitKind::Tree => {
                self.report.trees += 1;
                let tree = self.import_tree(&object.payload)?;
                self.write(Object::Tree(tree))?
            }
            GitKind::Commit => return self.import_commit_object(git_oid, &object.payload),
            GitKind::Tag => {
                self.report.tags += 1;
                let tag = self.import_tag(&object.payload)?;
                self.write(Object::Tag(tag))?
            }
        };
        self.objects.insert(git_oid, oid);
        Ok(oid)
    }

    fn expand_lfs(&mut self, payload: Vec<u8>) -> Result<Vec<u8>, Error> {
        let Some(pointer) = LfsPointer::parse(&payload) else {
            return Ok(payload);
        };
        let Some(objects) = &self.lfs_objects else {
            return Ok(payload);
        };
        match read_lfs_object(objects, &pointer) {
            Ok(bytes) => Ok(bytes),
            Err(error) => {
                let note = format!("lfs {}: {error}", pointer.oid);
                if self.strict_lfs {
                    return Err(Error::Lfs(note));
                }
                self.report.skipped.push(note);
                Ok(payload)
            }
        }
    }

    fn read_object(&mut self, git_oid: GitOid) -> Result<GitObject, Error> {
        match read_loose(&self.object_dirs, git_oid) {
            Ok(object) => Ok(object),
            Err(Error::MissingObject(_)) => self.packs.read(git_oid),
            Err(error) => Err(error),
        }
    }

    fn import_tree(&mut self, payload: &[u8]) -> Result<Tree, Error> {
        let mut entries = Vec::new();
        let mut pos = 0;
        let hash_len = self.hash.byte_len();
        while pos < payload.len() {
            let space = payload[pos..]
                .iter()
                .position(|&byte| byte == b' ')
                .ok_or_else(|| Error::Malformed("tree entry has no mode".to_string()))?;
            let mode = std::str::from_utf8(&payload[pos..pos + space])
                .map_err(|_| Error::Malformed("tree mode is not UTF-8".to_string()))?;
            pos += space + 1;
            let nul = payload[pos..]
                .iter()
                .position(|&byte| byte == 0)
                .ok_or_else(|| Error::Malformed("tree entry has no NUL".to_string()))?;
            let name = payload[pos..pos + nul].to_vec();
            pos += nul + 1;
            let target = GitOid::from_raw(
                payload
                    .get(pos..pos + hash_len)
                    .ok_or_else(|| Error::Malformed("tree entry is truncated".to_string()))?,
            )?;
            pos += hash_len;
            let (mode, oid) = match git_mode(mode).map_err(|error| {
                Error::Unsupported(format!(
                    "{error} (entry {:?})",
                    String::from_utf8_lossy(&name)
                ))
            })? {
                GitMode::File => (EntryMode::File, self.import_object(target)?),
                GitMode::Executable => (EntryMode::Executable, self.import_object(target)?),
                GitMode::Symlink => (EntryMode::Symlink, self.import_object(target)?),
                GitMode::Tree => (EntryMode::Tree, self.import_object(target)?),
                GitMode::Gitlink => (EntryMode::Gitlink, gitlink_oid(target)),
            };
            entries.push(TreeEntry::new(mode, name, oid)?);
        }
        Ok(Tree::new(entries)?)
    }

    /// Imports a commit and every parent it does not already have, deepest first.
    ///
    /// The parents are walked with an explicit stack: the depth of a commit chain
    /// is the length of the history, and a recursive walk overflows on a real
    /// repository (git.git, 83 000 commits, overflowed 8 MiB).
    fn import_commit_object(&mut self, git_oid: GitOid, payload: &[u8]) -> Result<Oid, Error> {
        enum Step {
            Emit(GitOid, Vec<u8>),
            Visit(GitOid, Vec<u8>),
        }

        let mut queued: HashSet<GitOid> = HashSet::new();
        let mut work = vec![Step::Visit(git_oid, payload.to_vec())];
        while let Some(step) = work.pop() {
            match step {
                Step::Emit(git_oid, payload) => {
                    if self.objects.contains_key(&git_oid) {
                        continue;
                    }
                    self.report.commits += 1;
                    let commit = self.import_commit_fields(&payload)?;
                    let oid = self.write(Object::Commit(commit))?;
                    self.objects.insert(git_oid, oid);
                }
                Step::Visit(git_oid, payload) => {
                    if self.objects.contains_key(&git_oid) || !queued.insert(git_oid) {
                        continue;
                    }
                    work.push(Step::Emit(git_oid, payload.clone()));
                    for parent in git_parents(&payload)? {
                        if self.objects.contains_key(&parent) || queued.contains(&parent) {
                            continue;
                        }
                        let object = self.read_object(parent)?;
                        if object.kind != GitKind::Commit {
                            return Err(Error::Malformed(format!(
                                "parent {parent:?} is not a commit"
                            )));
                        }
                        work.push(Step::Visit(parent, object.payload));
                    }
                }
            }
        }
        self.objects
            .get(&git_oid)
            .copied()
            .ok_or_else(|| Error::Malformed("commit was not imported".to_string()))
    }

    fn import_commit_fields(&mut self, payload: &[u8]) -> Result<Commit, Error> {
        let (headers, message) = parse_git_headers(payload)?;
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = None;
        let mut committer = None;
        let mut extra = Vec::new();
        for header in headers {
            match header.key.as_str() {
                "tree" => tree = Some(self.import_object(GitOid::from_hex(&header.value)?)?),
                "parent" => parents.push(self.import_object(GitOid::from_hex(&header.value)?)?),
                "author" => {
                    author = Some(Identity::parse(&header.value)?);
                    if header.latin1 {
                        extra.push((latin1_marker("author"), "1".to_string()));
                    }
                }
                "committer" => {
                    committer = Some(Identity::parse(&header.value)?);
                    if header.latin1 {
                        extra.push((latin1_marker("committer"), "1".to_string()));
                    }
                }
                _ if !etymon_core::header::is_valid_header_key(&header.key) => {
                    extra.push((
                        RAW_HEADER.to_string(),
                        format!(
                            "{} {}",
                            hex_encode(header.key.as_bytes()),
                            hex_encode(&header.raw)
                        ),
                    ));
                }
                _ => {
                    if header.latin1 {
                        extra.push((latin1_marker(&header.key), "1".to_string()));
                    }
                    extra.push((header.key, header.value));
                }
            }
        }
        Ok(Commit {
            tree: tree.ok_or_else(|| Error::Malformed("commit has no tree".to_string()))?,
            parents,
            author: author.ok_or_else(|| Error::Malformed("commit has no author".to_string()))?,
            committer: committer
                .ok_or_else(|| Error::Malformed("commit has no committer".to_string()))?,
            extra,
            message,
        })
    }

    fn import_tag(&mut self, payload: &[u8]) -> Result<Tag, Error> {
        let (headers, message) = parse_git_headers(payload)?;
        let mut object = None;
        let mut target_type = None;
        let mut name = None;
        let mut tagger = None;
        let mut extra = Vec::new();
        for header in headers {
            match header.key.as_str() {
                "object" => object = Some(self.import_object(GitOid::from_hex(&header.value)?)?),
                "type" => target_type = Some(ObjectType::from_name(&header.value)?),
                "tag" => name = Some(header.value),
                "tagger" => {
                    tagger = Some(Identity::parse(&header.value)?);
                    if header.latin1 {
                        extra.push((latin1_marker("tagger"), "1".to_string()));
                    }
                }
                _ if !etymon_core::header::is_valid_header_key(&header.key) => {
                    extra.push((
                        RAW_HEADER.to_string(),
                        format!(
                            "{} {}",
                            hex_encode(header.key.as_bytes()),
                            hex_encode(&header.raw)
                        ),
                    ));
                }
                _ => {
                    if header.latin1 {
                        extra.push((latin1_marker(&header.key), "1".to_string()));
                    }
                    extra.push((header.key, header.value));
                }
            }
        }
        Ok(Tag {
            object: object.ok_or_else(|| Error::Malformed("tag has no object".to_string()))?,
            target_type: target_type
                .ok_or_else(|| Error::Malformed("tag has no type".to_string()))?,
            name: name.ok_or_else(|| Error::Malformed("tag has no name".to_string()))?,
            tagger,
            extra,
            message,
        })
    }
}

/// The link between an Etymon repository and the Git repository beside it.
///
/// A colocated repository is the way to try Etymon on work that already lives in
/// Git: `.etymon` sits next to `.git`, both tools see the same worktree, and
/// neither rewrites the other's history. The file records the last Git id written
/// for each ref, so a branch that moved on the Git side is noticed instead of
/// overwritten, and the Etymon commit that id belongs to, so a mirror encodes only
/// what changed since.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Colocated {
    /// The Git directory, as written; relative paths are relative to the root.
    pub git_dir: PathBuf,
    /// One entry per mirrored ref: the Git id and the Etymon commit it came from.
    pub mirrored: BTreeMap<String, (GitOid, Oid)>,
}

/// The version line of `.etymon/colocated`.
const COLOCATED_HEADER: &str = "colocated: 1";

/// Where the link is recorded.
#[must_use]
pub fn colocated_path(repo: &Repo) -> PathBuf {
    Repo::metadata_dir(repo.root()).join("colocated")
}

impl Colocated {
    /// Reads the link, or `None` when this repository is not colocated.
    pub fn read(repo: &Repo) -> Result<Option<Self>, Error> {
        let path = colocated_path(repo);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::Io(error)),
        };
        let mut colocated = Colocated::default();
        for (number, line) in text.lines().enumerate() {
            if number == 0 {
                if line != COLOCATED_HEADER {
                    return Err(Error::Malformed(format!(
                        "{}: unknown header {line:?}",
                        path.display()
                    )));
                }
                continue;
            }
            if let Some(value) = line.strip_prefix("git: ") {
                colocated.git_dir = PathBuf::from(value);
            } else if let Some(rest) = line.strip_prefix("mirror: ") {
                let mut parts = rest.split(' ');
                let (Some(name), Some(git), Some(oid), None) =
                    (parts.next(), parts.next(), parts.next(), parts.next())
                else {
                    return Err(Error::Malformed(format!(
                        "{}:{}: expected `mirror: <ref> <git id> <etymon id>`",
                        path.display(),
                        number + 1
                    )));
                };
                let git = GitOid::from_hex(git)?;
                let oid = Oid::from_hex(oid)
                    .map_err(|error| Error::Malformed(format!("{}: {error}", path.display())))?;
                colocated.mirrored.insert(name.to_string(), (git, oid));
            } else if !line.trim().is_empty() {
                return Err(Error::Malformed(format!(
                    "{}:{}: unknown line {line:?}",
                    path.display(),
                    number + 1
                )));
            }
        }
        if colocated.git_dir.as_os_str().is_empty() {
            return Err(Error::Malformed(format!(
                "{}: no `git:` line",
                path.display()
            )));
        }
        Ok(Some(colocated))
    }

    /// Records the link, durably enough: losing it only loses the refusal.
    pub fn write(&self, repo: &Repo) -> Result<(), Error> {
        let mut text = String::from(COLOCATED_HEADER);
        text.push('\n');
        text.push_str(&format!("git: {}\n", self.git_dir.display()));
        for (name, (git, oid)) in &self.mirrored {
            text.push_str(&format!(
                "mirror: {name} {} {}\n",
                git.to_hex(),
                oid.to_hex()
            ));
        }
        let path = colocated_path(repo);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        atomic_write_relaxed(&path, text.as_bytes())?;
        Ok(())
    }

    /// The Git directory, resolved against the repository root.
    #[must_use]
    pub fn resolved_git_dir(&self, repo: &Repo) -> PathBuf {
        if self.git_dir.is_absolute() {
            self.git_dir.clone()
        } else {
            repo.root().join(&self.git_dir)
        }
    }
}

/// What Git has checked out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GitHead {
    /// A symbolic ref, such as `refs/heads/main`.
    Branch(String),
    /// A raw commit id, when Git is on a detached head.
    Detached(GitOid),
}

impl GitHead {
    /// The ref name, when Git is on a branch.
    #[must_use]
    pub fn ref_name(&self) -> Option<&str> {
        match self {
            Self::Branch(name) => Some(name),
            Self::Detached(_) => None,
        }
    }
}

/// Reads the refs of a Git repository, without importing anything.
pub fn git_refs(worktree: &Path) -> Result<BTreeMap<String, GitOid>, Error> {
    let git_dir = resolve_git_dir(worktree)?;
    let hash = read_git_hash(&git_dir)?;
    read_refs(&git_dir, hash)
}

/// Reads what Git has checked out in `worktree`.
pub fn git_head(worktree: &Path) -> Result<GitHead, Error> {
    let git_dir = resolve_git_dir(worktree)?;
    let text = fs::read_to_string(git_dir.join("HEAD"))?;
    let text = text.trim();
    if let Some(name) = text.strip_prefix("ref:") {
        return Ok(GitHead::Branch(name.trim().to_string()));
    }
    Ok(GitHead::Detached(GitOid::from_hex(text)?))
}

/// Writes the objects of `names` into the Git repository beside this one and
/// moves those refs, leaving every other ref and `HEAD` alone.
///
/// `known` are pairs the caller already knows — normally the tip of each ref at
/// the last sync — so the export stops there instead of re-encoding history.
pub fn mirror(
    repo: &Repo,
    git_dir: &Path,
    names: &[String],
    known: &[(Oid, GitOid)],
) -> Result<(Report, BTreeMap<String, GitOid>), Error> {
    if !git_dir.join("objects").is_dir() {
        return Err(Error::Unsupported(format!(
            "{} is not a Git object store",
            git_dir.display()
        )));
    }
    let hash = read_git_hash(git_dir)?;
    let sidecar = read_git_sidecar(repo)?;
    if sidecar.hash != hash {
        return Err(Error::Unsupported(format!(
            "the imported repository uses {}, but the target uses {}",
            sidecar.hash.name(),
            hash.name()
        )));
    }
    let log = Log::open(repo.log_dir())?;
    let mut exporter = Exporter {
        repo,
        git_dir: git_dir.to_path_buf(),
        hash,
        objects: known.iter().copied().collect(),
        packed: None,
        report: Report::default(),
    };
    let mut written = BTreeMap::new();
    for name in names {
        let Some(oid) = log.state().refs.get(name).copied() else {
            return Err(Error::Unsupported(format!("{name} is not a ref here")));
        };
        let git_oid = exporter.export_object(oid)?;
        written.insert(name.clone(), git_oid);
    }
    // Objects are durable before a ref names them, as everywhere else.
    for (name, git_oid) in &written {
        write_ref(git_dir, name, *git_oid)?;
    }
    let mut report = exporter.report;
    report.refs = written.len();
    Ok((report, written))
}

struct Exporter<'a> {
    repo: &'a Repo,
    git_dir: PathBuf,
    hash: GitHash,
    objects: HashMap<Oid, GitOid>,
    packed: Option<PackWriter>,
    report: Report,
}

impl Exporter<'_> {
    /// Writes `root` and everything it reaches, children first.
    ///
    /// The walk keeps its own stack: a history is thousands of commits long and
    /// a recursive export overflows the thread's stack on a real repository.
    fn export_object(&mut self, root: Oid) -> Result<GitOid, Error> {
        if let Some(git_oid) = self.objects.get(&root) {
            return Ok(*git_oid);
        }
        // (object, expanded): a first visit enumerates what the object needs,
        // the second writes it once every one of those is written.
        let mut stack: Vec<(Object, bool)> = Vec::new();
        stack.push((self.repo.read_object(root)?, false));
        while let Some((object, expanded)) = stack.pop() {
            let oid = object.oid()?;
            if self.objects.contains_key(&oid) {
                continue;
            }
            if !expanded {
                let children = dependencies(&object);
                stack.push((object, true));
                for child in children {
                    if !self.objects.contains_key(&child) {
                        stack.push((self.repo.read_object(child)?, false));
                    }
                }
                continue;
            }
            let (kind, payload) = match object {
                Object::Blob(bytes) => {
                    self.report.blobs += 1;
                    (GitKind::Blob, bytes)
                }
                Object::Tree(tree) => {
                    self.report.trees += 1;
                    (GitKind::Tree, self.export_tree(&tree)?)
                }
                Object::Commit(commit) => {
                    self.report.commits += 1;
                    (GitKind::Commit, self.export_commit(&commit)?)
                }
                Object::Tag(tag) => {
                    self.report.tags += 1;
                    (GitKind::Tag, self.export_tag(&tag)?)
                }
            };
            let git_oid = match &mut self.packed {
                Some(pack) => pack.add(kind, &payload)?,
                None => write_loose(&self.git_dir, kind, &payload, self.hash)?,
            };
            self.objects.insert(oid, git_oid);
        }
        self.objects
            .get(&root)
            .copied()
            .ok_or_else(|| Error::Unsupported(format!("{root} was not exported")))
    }

    fn export_tree(&mut self, tree: &Tree) -> Result<Vec<u8>, Error> {
        let mut entries = Vec::with_capacity(tree.entries().len());
        for entry in tree.entries() {
            let mode = match entry.mode {
                EntryMode::File => "100644",
                EntryMode::Executable => "100755",
                EntryMode::Symlink => "120000",
                EntryMode::Gitlink => "160000",
                EntryMode::Tree => "40000",
            };
            let git_oid = if entry.mode == EntryMode::Gitlink {
                gitlink_git_oid(entry.oid, self.hash)?
            } else {
                self.export_object(entry.oid)?
            };
            entries.push((
                git_tree_key(entry.mode, &entry.name),
                mode,
                entry.name.clone(),
                git_oid,
            ));
        }
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        let mut out = Vec::new();
        for (_, mode, name, git_oid) in entries {
            out.extend_from_slice(mode.as_bytes());
            out.push(b' ');
            out.extend_from_slice(&name);
            out.push(0);
            out.extend_from_slice(git_oid.as_bytes());
        }
        Ok(out)
    }

    fn export_commit(&mut self, commit: &Commit) -> Result<Vec<u8>, Error> {
        let tree = self.export_object(commit.tree)?;
        let parents = commit
            .parents
            .iter()
            .map(|parent| self.export_object(*parent))
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        push_git_header(&mut out, "tree", &tree.to_hex());
        for parent in parents {
            push_git_header(&mut out, "parent", &parent.to_hex());
        }
        push_identity(&mut out, "author", &commit.author, &commit.extra);
        push_identity(&mut out, "committer", &commit.committer, &commit.extra);
        push_extras(&mut out, &commit.extra)?;
        out.push(b'\n');
        out.extend_from_slice(&commit.message);
        Ok(out)
    }

    fn export_tag(&mut self, tag: &Tag) -> Result<Vec<u8>, Error> {
        let object = self.export_object(tag.object)?;
        let mut out = Vec::new();
        push_git_header(&mut out, "object", &object.to_hex());
        push_git_header(&mut out, "type", tag.target_type.name());
        push_git_header(&mut out, "tag", &tag.name);
        if let Some(tagger) = &tag.tagger {
            push_identity(&mut out, "tagger", tagger, &tag.extra);
        }
        push_extras(&mut out, &tag.extra)?;
        out.push(b'\n');
        out.extend_from_slice(&tag.message);
        Ok(out)
    }
}

/// Writes an identity header, in the bytes it arrived as when it was not UTF-8.
fn push_identity(out: &mut Vec<u8>, key: &str, identity: &Identity, extra: &[(String, String)]) {
    if needs_latin1(extra, key) {
        push_git_header_bytes(out, key, &latin1_encode(&identity.encode()));
    } else {
        push_git_header(out, key, &identity.encode());
    }
}

/// Writes the extra headers, minus the Latin-1 markers, which are not Git headers.
fn push_extras(out: &mut Vec<u8>, extra: &[(String, String)]) -> Result<(), Error> {
    for (key, value) in extra {
        if key.starts_with(LATIN1_PREFIX) {
            continue;
        }
        if key == RAW_HEADER {
            let (raw_key, raw_value) = value.split_once(' ').ok_or_else(|| {
                Error::Malformed(format!("{RAW_HEADER} is not a hex pair: {value:?}"))
            })?;
            let raw_key = hex_decode(raw_key)
                .ok_or_else(|| Error::Malformed(format!("{RAW_HEADER} key is not hex")))?;
            let raw_value = hex_decode(raw_value)
                .ok_or_else(|| Error::Malformed(format!("{RAW_HEADER} value is not hex")))?;
            out.extend_from_slice(&raw_key);
            out.push(b' ');
            out.extend_from_slice(&raw_value);
            out.push(b'\n');
            continue;
        }
        if needs_latin1(extra, key) {
            push_git_header_bytes(out, key, &latin1_encode(value));
        } else {
            push_git_header(out, key, value);
        }
    }
    Ok(())
}

fn push_git_header_bytes(out: &mut Vec<u8>, key: &str, value: &[u8]) {
    out.extend_from_slice(key.as_bytes());
    out.push(b' ');
    out.extend_from_slice(value);
    out.push(b'\n');
}

fn git_tree_key(mode: EntryMode, name: &[u8]) -> Vec<u8> {
    let mut key = name.to_vec();
    if mode == EntryMode::Tree {
        key.push(b'/');
    }
    key
}

fn gitlink_oid(git_oid: GitOid) -> Oid {
    let mut bytes = [0u8; etymon_core::oid::OID_LEN];
    bytes[..git_oid.as_bytes().len()].copy_from_slice(git_oid.as_bytes());
    Oid::from_bytes(bytes)
}

fn gitlink_git_oid(oid: Oid, hash: GitHash) -> Result<GitOid, Error> {
    let bytes = oid.as_bytes();
    let len = hash.byte_len();
    if bytes[len..].iter().any(|&byte| byte != 0) {
        return Err(Error::Unsupported(format!(
            "a gitlink does not carry a raw Git {}",
            hash.name()
        )));
    }
    GitOid::from_raw(&bytes[..len])
}

fn push_git_header(out: &mut Vec<u8>, key: &str, value: &str) {
    out.extend_from_slice(key.as_bytes());
    out.push(b' ');
    for (index, line) in value.split('\n').enumerate() {
        if index > 0 {
            out.push(b'\n');
            out.push(b' ');
        }
        out.extend_from_slice(line.as_bytes());
    }
    out.push(b'\n');
}

/// One Git header, with the flag that says its value was not UTF-8.
///
/// Git stores header values as bytes; this format stores strings as UTF-8. A value
/// that is not UTF-8 is decoded as Latin-1, which is a bijection between bytes and
/// the first 256 code points, so `latin1_encode` gives the original bytes back. The
/// flag is kept as an `extra` header so export can write those bytes again instead
/// of a UTF-8 rendering of them.
struct GitHeader {
    key: String,
    value: String,
    latin1: bool,
    raw: Vec<u8>,
}

type GitHeaders = Vec<GitHeader>;

/// The `extra` header that marks a field as Latin-1, `<prefix><field>`.
const LATIN1_PREFIX: &str = "etymon-git-latin1-";

/// The `extra` header that carries a Git header whose key this format cannot name,
/// as `<hex key> <hex value>`. One `extra` entry per such header, in order.
const RAW_HEADER: &str = "etymon-git-raw-header";

fn hex_encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

fn hex_decode(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(text.get(index..index + 2)?, 16).ok())
        .collect()
}

fn latin1_marker(field: &str) -> String {
    format!("{LATIN1_PREFIX}{field}")
}

fn needs_latin1(extra: &[(String, String)], field: &str) -> bool {
    extra
        .iter()
        .any(|(key, value)| key == &latin1_marker(field) && value == "1")
}

fn latin1_decode(bytes: &[u8]) -> String {
    bytes.iter().map(|&byte| byte as char).collect()
}

fn latin1_encode(text: &str) -> Vec<u8> {
    text.chars()
        .map(|character| u8::try_from(u32::from(character)).unwrap_or(b'?'))
        .collect()
}

/// What a Git tree mode means.
enum GitMode {
    File,
    Executable,
    Symlink,
    Tree,
    Gitlink,
}

/// Reads a tree mode by its type and its execute bit, not by an exact string.
///
/// Some ancient commits carry `100664`, a regular file with the group-write bit
/// set: Git's own `fsck` warns about it and its reader treats it as `100644`, and
/// git.git's history has one, so refusing it would refuse the repository.
fn git_mode(text: &str) -> Result<GitMode, Error> {
    let value = u32::from_str_radix(text, 8)
        .map_err(|_| Error::Unsupported(format!("Git tree mode {text}")))?;
    Ok(match value & 0o170000 {
        0o100000 if value & 0o111 != 0 => GitMode::Executable,
        0o100000 => GitMode::File,
        0o120000 => GitMode::Symlink,
        0o040000 => GitMode::Tree,
        0o160000 => GitMode::Gitlink,
        _ => return Err(Error::Unsupported(format!("Git tree mode {text}"))),
    })
}

/// The parent ids of a Git commit payload, in order.
fn git_parents(payload: &[u8]) -> Result<Vec<GitOid>, Error> {
    let (headers, _) = parse_git_headers(payload)?;
    let mut parents = Vec::new();
    for header in headers {
        if header.key == "parent" {
            parents.push(GitOid::from_hex(&header.value)?);
        }
    }
    Ok(parents)
}

fn parse_git_headers(payload: &[u8]) -> Result<(GitHeaders, Vec<u8>), Error> {
    let mut headers = Vec::new();
    let mut pending: Option<GitHeader> = None;
    let mut pos = 0;
    while pos < payload.len() {
        let end = payload[pos..]
            .iter()
            .position(|&byte| byte == b'\n')
            .ok_or_else(|| Error::Malformed("header block has no final newline".to_string()))?
            + pos;
        let line = &payload[pos..end];
        pos = end + 1;
        if line.is_empty() {
            if let Some(header) = pending.take() {
                headers.push(header);
            }
            return Ok((headers, payload[pos..].to_vec()));
        }
        if let Some(rest) = line.strip_prefix(b" ") {
            let Some(header) = pending.as_mut() else {
                return Err(Error::Malformed(
                    "continuation line before a header".to_string(),
                ));
            };
            header.value.push('\n');
            header.raw.push(b'\n');
            header.raw.extend_from_slice(rest);
            match std::str::from_utf8(rest) {
                Ok(text) => header.value.push_str(text),
                Err(_) => {
                    header.value.push_str(&latin1_decode(rest));
                    header.latin1 = true;
                }
            }
            continue;
        }
        if let Some(header) = pending.take() {
            headers.push(header);
        }
        let space = line
            .iter()
            .position(|&byte| byte == b' ')
            .ok_or_else(|| Error::Malformed("Git header has no value".to_string()))?;
        let key = std::str::from_utf8(&line[..space])
            .map_err(|_| Error::Malformed("Git header key is not UTF-8".to_string()))?;
        let raw = &line[space + 1..];
        let (value, latin1) = match std::str::from_utf8(raw) {
            Ok(text) => (text.to_string(), false),
            Err(_) => (latin1_decode(raw), true),
        };
        if key.is_empty() || value.is_empty() {
            return Err(Error::Malformed(
                "Git header has an empty key or value".to_string(),
            ));
        }
        pending = Some(GitHeader {
            key: key.to_string(),
            value,
            latin1,
            raw: raw.to_vec(),
        });
    }
    Err(Error::Malformed(
        "Git header block has no blank line".to_string(),
    ))
}

fn read_git_hash(git_dir: &Path) -> Result<GitHash, Error> {
    let config = fs::read_to_string(git_dir.join("config")).unwrap_or_default();
    for line in config.lines() {
        let line = line.trim();
        if line.starts_with('[') || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("objectformat") {
            return match value.trim().to_ascii_lowercase().as_str() {
                "sha1" => Ok(GitHash::Sha1),
                "sha256" => Ok(GitHash::Sha256),
                other => Err(Error::Unsupported(format!("Git object format {other}"))),
            };
        }
    }
    Ok(GitHash::Sha1)
}

#[derive(Clone, Debug)]
struct GitSidecar {
    hash: GitHash,
    refs: BTreeSet<String>,
}

fn read_git_sidecar(repo: &Repo) -> Result<GitSidecar, Error> {
    let path = Repo::metadata_dir(repo.root()).join("git");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(GitSidecar {
                hash: GitHash::Sha1,
                refs: BTreeSet::new(),
            });
        }
        Err(error) => return Err(Error::Io(error)),
    };
    let mut version = None;
    let mut hash = None;
    let mut refs = BTreeSet::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        match key {
            "etymon-git" => version = Some(value),
            "hash" => hash = Some(value),
            "ref" => {
                refs.insert(value.to_string());
            }
            _ => {}
        }
    }
    if version != Some("1") {
        return Err(Error::Malformed(
            "the Git bridge sidecar has an unsupported version".to_string(),
        ));
    }
    let hash = match hash {
        Some("sha1") => GitHash::Sha1,
        Some("sha256") => GitHash::Sha256,
        Some(other) => {
            return Err(Error::Unsupported(format!(
                "Git object format {other} in the bridge sidecar"
            )));
        }
        None => {
            return Err(Error::Malformed(
                "the Git bridge sidecar has no hash".to_string(),
            ));
        }
    };
    Ok(GitSidecar { hash, refs })
}

fn write_git_sidecar(repo: &Repo, sidecar: &GitSidecar) -> Result<(), Error> {
    let path = Repo::metadata_dir(repo.root()).join("git");
    let mut payload = format!(
        "etymon-git: 1\nhash: {}\nrefs: {}\n",
        sidecar.hash.name(),
        sidecar.refs.len()
    );
    for name in &sidecar.refs {
        payload.push_str(&format!("ref: {name}\n"));
    }
    etymon_storage::atomic_write(&path, payload.as_bytes())?;
    Ok(())
}

fn git_config(hash: GitHash, bare: bool) -> String {
    let mut config = format!(
        "[core]\n\trepositoryformatversion = {}\n\tfilemode = true\n",
        if hash == GitHash::Sha256 { 1 } else { 0 }
    );
    if bare {
        config.push_str("\tbare = true\n");
    } else {
        config.push_str("\tbare = false\n\tlogallrefupdates = true\n");
    }
    if hash == GitHash::Sha256 {
        config.push_str("[extensions]\n\tobjectformat = sha256\n");
    }
    config
}

fn ensure_empty_git_dir(git_dir: &Path) -> Result<(), Error> {
    if !git_dir.is_dir() {
        return Err(Error::NotEmpty(git_dir.to_path_buf()));
    }
    if git_dir.join("packed-refs").is_file()
        || directory_has_files(&git_dir.join("objects"))?
        || directory_has_files(&git_dir.join("refs"))?
        || directory_has_files(&git_dir.join("logs"))?
    {
        return Err(Error::NotEmpty(git_dir.to_path_buf()));
    }
    Ok(())
}

fn directory_has_files(path: &Path) -> Result<bool, Error> {
    if !path.exists() {
        return Ok(false);
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_dir() {
            if directory_has_files(&path)? {
                return Ok(true);
            }
        } else {
            return Ok(true);
        }
    }
    Ok(false)
}

fn resolve_git_dir(worktree: &Path) -> Result<PathBuf, Error> {
    let dot_git = worktree.join(".git");
    if dot_git.is_dir() {
        return Ok(dot_git);
    }
    if dot_git.is_file() {
        let content = fs::read_to_string(&dot_git)?;
        if let Some(path) = content.trim().strip_prefix("gitdir:") {
            let path = Path::new(path.trim());
            return Ok(if path.is_absolute() {
                path.to_path_buf()
            } else {
                worktree.join(path)
            });
        }
    }
    if worktree.join("objects").is_dir() && worktree.join("HEAD").is_file() {
        return Ok(worktree.to_path_buf());
    }
    Err(Error::Unsupported(format!(
        "{} is not a Git worktree or bare repository",
        worktree.display()
    )))
}

struct LfsPointer {
    oid: String,
    size: u64,
}

impl LfsPointer {
    fn parse(payload: &[u8]) -> Option<Self> {
        let text = std::str::from_utf8(payload).ok()?;
        if !text.starts_with("version https://git-lfs.github.com/spec/v1\n") {
            return None;
        }
        let mut oid = None;
        let mut size = None;
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("oid sha256:") {
                oid = Some(value.to_string());
            } else if let Some(value) = line.strip_prefix("size ") {
                size = value.parse::<u64>().ok();
            }
        }
        let oid = oid?;
        if oid.len() != 64 || !oid.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Self { oid, size: size? })
    }
}

fn read_lfs_object(objects: &Path, pointer: &LfsPointer) -> Result<Vec<u8>, String> {
    let first = &pointer.oid[..2];
    let second = &pointer.oid[2..4];
    let candidates = [
        objects.join(first).join(second).join(&pointer.oid),
        objects.join(&pointer.oid),
    ];
    let bytes = candidates
        .iter()
        .find_map(|path| fs::read(path).ok())
        .ok_or_else(|| "object is not in the local LFS cache".to_string())?;
    if bytes.len() as u64 != pointer.size {
        return Err(format!(
            "cached object has {} bytes, pointer says {}",
            bytes.len(),
            pointer.size
        ));
    }
    use sha2::Digest as _;
    let digest = Sha256::digest(&bytes);
    let actual = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    if actual != pointer.oid {
        return Err("cached object does not hash to the pointer oid".to_string());
    }
    Ok(bytes)
}

fn object_dirs(git_dir: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut dirs = Vec::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![git_dir.join("objects")];
    while let Some(directory) = stack.pop() {
        let key = fs::canonicalize(&directory).unwrap_or_else(|_| directory.clone());
        if !seen.insert(key) {
            continue;
        }
        let alternates = directory.join("info").join("alternates");
        if let Ok(text) = fs::read_to_string(&alternates) {
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let path = PathBuf::from(line);
                stack.push(if path.is_absolute() {
                    path
                } else {
                    directory.join(path)
                });
            }
        }
        dirs.push(directory);
    }
    Ok(dirs)
}

fn read_loose(dirs: &[PathBuf], oid: GitOid) -> Result<GitObject, Error> {
    let hex = oid.to_hex();
    for directory in dirs {
        let path = directory.join(&hex[..2]).join(&hex[2..]);
        let compressed = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(Error::Io(error)),
        };
        return read_loose_bytes(&compressed, oid, &hex);
    }
    Err(Error::MissingObject(hex))
}

fn read_loose_bytes(compressed: &[u8], oid: GitOid, hex: &str) -> Result<GitObject, Error> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw)?;
    if oid.hash().digest(&raw) != oid {
        return Err(Error::Malformed(format!(
            "Git object {hex} does not hash to its name"
        )));
    }
    let nul = raw
        .iter()
        .position(|&byte| byte == 0)
        .ok_or_else(|| Error::Malformed(format!("Git object {hex} has no header")))?;
    let header = std::str::from_utf8(&raw[..nul])
        .map_err(|_| Error::Malformed(format!("Git object {hex} header is not UTF-8")))?;
    let (kind, size) = header
        .split_once(' ')
        .ok_or_else(|| Error::Malformed(format!("Git object {hex} has a malformed header")))?;
    let kind = GitKind::parse(kind)?;
    let size = size
        .parse::<usize>()
        .map_err(|_| Error::Malformed(format!("Git object {hex} has a malformed size")))?;
    let payload = &raw[nul + 1..];
    if payload.len() != size {
        return Err(Error::Malformed(format!(
            "Git object {hex} declares {size} bytes but carries {}",
            payload.len()
        )));
    }
    Ok(GitObject {
        kind,
        payload: payload.to_vec(),
    })
}

fn git_object_raw(kind: GitKind, payload: &[u8]) -> Vec<u8> {
    let mut raw = Vec::with_capacity(payload.len() + 32);
    raw.extend_from_slice(kind.name().as_bytes());
    raw.push(b' ');
    raw.extend_from_slice(payload.len().to_string().as_bytes());
    raw.push(0);
    raw.extend_from_slice(payload);
    raw
}

fn git_object_oid(kind: GitKind, payload: &[u8], hash: GitHash) -> GitOid {
    hash.digest(&git_object_raw(kind, payload))
}

fn write_loose(
    git_dir: &Path,
    kind: GitKind,
    payload: &[u8],
    hash: GitHash,
) -> Result<GitOid, Error> {
    let raw = git_object_raw(kind, payload);
    let git_oid = hash.digest(&raw);
    let hex = git_oid.to_hex();
    let path = git_dir.join("objects").join(&hex[..2]).join(&hex[2..]);
    if path.exists() {
        return Ok(git_oid);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&raw)?;
    let compressed = encoder.finish()?;
    atomic_write_relaxed(&path, &compressed)?;
    Ok(git_oid)
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum HeadValue {
    Symbolic(String),
    Detached(GitOid),
}

fn read_head(
    git_dir: &Path,
    refs: &BTreeMap<String, GitOid>,
    hash: GitHash,
) -> Result<Option<HeadValue>, Error> {
    let bytes = match fs::read(git_dir.join("HEAD")) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::Io(error)),
    };
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Malformed("Git HEAD is not UTF-8".to_string()))?
        .trim_end();
    if let Some(name) = text.strip_prefix("ref: ") {
        if refs.contains_key(name) {
            return Ok(Some(HeadValue::Symbolic(name.to_string())));
        }
        return Ok(None);
    }
    let oid = GitOid::from_hex(text)?;
    check_ref_hash(oid, hash)?;
    Ok(Some(HeadValue::Detached(oid)))
}

fn read_refs(git_dir: &Path, hash: GitHash) -> Result<BTreeMap<String, GitOid>, Error> {
    let mut refs = BTreeMap::new();
    let packed = git_dir.join("packed-refs");
    match fs::read(&packed) {
        Ok(bytes) => {
            let text = String::from_utf8_lossy(&bytes);
            for line in text.lines() {
                if line.is_empty() || line.starts_with('#') || line.starts_with('^') {
                    continue;
                }
                let Some((oid, name)) = line.split_once(' ') else {
                    return Err(Error::Malformed(
                        "packed-refs line has no ref name".to_string(),
                    ));
                };
                let oid = GitOid::from_hex(oid)?;
                check_ref_hash(oid, hash)?;
                refs.insert(name.to_string(), oid);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(Error::Io(error)),
    }
    let mut symbolic = BTreeMap::new();
    let refs_dir = git_dir.join("refs");
    if refs_dir.is_dir() {
        let mut stack = vec![refs_dir];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.is_file() {
                    let Some(name) = path
                        .strip_prefix(git_dir)
                        .ok()
                        .and_then(|path| path.to_str())
                    else {
                        continue;
                    };
                    let name = name.replace('\\', "/");
                    let text = fs::read_to_string(&path)?;
                    let text = text.trim();
                    if let Some(target) = text.strip_prefix("ref: ") {
                        symbolic.insert(name, target.to_string());
                    } else {
                        let oid = GitOid::from_hex(text)?;
                        check_ref_hash(oid, hash)?;
                        refs.insert(name, oid);
                    }
                }
            }
        }
    }
    for _ in 0..symbolic.len() {
        let mut progressed = false;
        for (name, target) in symbolic.clone() {
            if let Some(oid) = refs.get(&target).copied() {
                refs.insert(name.clone(), oid);
                symbolic.remove(&name);
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }
    Ok(refs)
}

fn check_ref_hash(oid: GitOid, hash: GitHash) -> Result<(), Error> {
    if oid.hash() != hash {
        return Err(Error::Malformed(format!(
            "Git ref {} does not use {}",
            oid.to_hex(),
            hash.name()
        )));
    }
    Ok(())
}

fn write_ref(git_dir: &Path, name: &str, oid: GitOid) -> Result<(), Error> {
    let path = git_dir.join(name);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, format!("{}\n", oid.to_hex()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_gitmodules;

    #[test]
    fn gitmodules_quoted_values_and_comments() {
        let specs = parse_gitmodules(
            "[submodule \"one\"]\n\tpath = \"sub dir\" # trailing\n\turl = \"../repo#fragment\"\n[submodule \"two\"]\nPATH = two\nURL = https://example.test/repo.git\n",
        );
        assert_eq!(specs.len(), 2);
        assert_eq!(specs[0].path, "sub dir");
        assert_eq!(specs[0].url, "../repo#fragment");
        assert_eq!(specs[1].path, "two");
        assert_eq!(specs[1].url, "https://example.test/repo.git");
    }

    #[test]
    fn gitmodules_escaped_quote_is_literal() {
        let specs = parse_gitmodules("[submodule \"one\"]\npath = one\nurl = \"a\\\"b\"\n");
        assert_eq!(specs[0].url, "a\"b");
    }
}
