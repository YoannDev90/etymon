//! The `etymon` command line.

mod api_diff;
mod audit;
mod backup;
mod bisect;
mod cas;
mod colocated;
mod completion;
mod config;
mod context;
mod credentials;
mod dead_code;
mod diff;
mod doctor;
mod fsck;
mod gc;
mod git;
mod history;
mod hooks;
mod ignore_cmd;
mod ignore_templates;
mod index;
mod journal;
mod json;
mod lineage;
mod man;
mod mcp;
mod merge;
mod names;
mod objects;
mod origin;
mod outline;
mod owners;
mod plugin;
mod plumbing;
mod raft;
mod remote;
mod remote_url;
mod reset;
mod risk;
mod semantic;
mod stage;
mod stash;
mod switch;
mod sync;
mod task;
mod undo;
mod update;
mod workspace;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use etymon_core::commit::Identity;
use etymon_core::oid::Oid;

#[derive(Parser)]
#[command(
    name = "etymon",
    version,
    about = "Version control that understands your code"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
    /// Emit the versioned JSON result instead of human text.
    #[arg(long, global = true)]
    json: bool,
}

/// What to do with a collection epoch.
#[derive(Subcommand)]
pub enum EpochAction {
    /// Snapshot the current roots into a new active epoch.
    Open,
    /// List active collection epochs.
    List,
    /// Close an epoch and stop pinning its roots.
    Close {
        /// Epoch identifier.
        id: String,
    },
}

/// What to do with collection.
#[derive(Subcommand)]
pub enum GcAction {
    /// Manage collection epochs.
    Epoch {
        /// Epoch operation.
        #[command(subcommand)]
        action: EpochAction,
    },
}

/// What to do with the signed audit trail.
#[derive(Subcommand)]
pub enum AuditAction {
    /// Write an Ed25519 secret key and its public key.
    Keygen {
        /// Secret key file; defaults to .etymon/audit.key.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Append a signed checkpoint for the current state.
    Checkpoint {
        /// Secret key file; defaults to ETYMON_AUDIT_KEY or .etymon/audit.key.
        #[arg(long)]
        key: Option<PathBuf>,
    },
    /// Verify every checkpoint in the retained log.
    Verify {
        /// Public key file; repeatable for rotation. Defaults to .etymon/audit.pub.
        #[arg(long = "key")]
        key: Vec<PathBuf>,
    },
    /// Write the attribution journal as one JSON object per line.
    Journal {
        /// Keep only the changes to this symbol.
        #[arg(long)]
        symbol: Option<String>,
        /// Keep only the entries one principal appended.
        #[arg(long)]
        actor: Option<String>,
        /// Revision the symbol is read at; `HEAD` by default.
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Maximum number of commits to walk for `--symbol`; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
}

/// What to do with a lease.
#[derive(Subcommand)]
pub enum LeaseAction {
    /// Take an exclusive lease on a name.
    Acquire {
        /// Name to lease, usually a branch.
        name: String,
        /// Lifetime in seconds.
        #[arg(long, default_value_t = 60)]
        ttl: u64,
        /// Who holds it, for reporting.
        #[arg(long)]
        holder: Option<String>,
    },
    /// List live leases.
    List,
    /// Give a lease back.
    Release {
        /// Lease token.
        token: String,
    },
}

/// What to do with the plugins.
#[derive(Subcommand)]
enum PluginAction {
    /// List the plugins this repository opts into.
    List {
        /// Extra plugin modules, by path.
        #[arg(long = "plugin", value_name = "PATH")]
        plugin: Vec<std::path::PathBuf>,
    },
    /// Run every plugin over the working tree.
    Check {
        /// Extra plugin modules, by path.
        #[arg(long = "plugin", value_name = "PATH")]
        plugin: Vec<std::path::PathBuf>,
        /// Paths to check; the whole working tree when empty.
        paths: Vec<String>,
    },
}

/// What to do with `OWNERS.toml`.
#[derive(Subcommand)]
enum OwnersAction {
    /// List the rules in the order the evaluator reads them.
    List {
        /// Revision holding the policy.
        #[arg(default_value = "HEAD")]
        rev: String,
    },
    /// Report the violations a revision carries.
    Check {
        /// Revision to judge.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Revision to compare with; the first parent by default.
        #[arg(long)]
        base: Option<String>,
        /// Judge the working tree instead of a revision.
        #[arg(long)]
        worktree: bool,
        /// Stop after this many violations; 0 lists them all.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Say which rules apply to a path, and to one of its symbols.
    Who {
        /// Path to ask about.
        path: String,
        /// Symbol in that path.
        symbol: Option<String>,
        /// Revision holding the policy.
        #[arg(default_value = "HEAD")]
        rev: String,
    },
}

/// What to do with the MCP server.
#[derive(Subcommand)]
enum McpAction {
    /// Serve the read-only MCP server on stdin and stdout.
    Serve {
        /// Repository to answer about; defaults to the current directory.
        #[arg(long)]
        repository: Option<PathBuf>,
    },
}

/// What to do with a task.
#[derive(Subcommand)]
pub enum TaskAction {
    /// Open a task around one symbol: workspace, claims and context.
    Open {
        /// Symbol name, bare or qualified (`Parser::parse`).
        symbol: String,
        /// Agent that owns the task; defaults to ETYMON_AGENT.
        #[arg(long)]
        agent: Option<String>,
        /// Branch the workspace commits to; defaults to the current branch.
        #[arg(long)]
        branch: Option<String>,
        /// Claim lifetime in seconds.
        #[arg(long, default_value_t = 3600)]
        ttl: u64,
        /// Fail when a claim overlaps instead of reporting it.
        #[arg(long)]
        strict: bool,
        /// Revision to open on; defaults to HEAD.
        #[arg(long, default_value = "HEAD")]
        rev: String,
    },
    /// Close a task: remove its workspace and release its claims.
    Close {
        /// Task identifier.
        id: String,
        /// Close even when the workspace has uncommitted changes.
        #[arg(long)]
        force: bool,
    },
}

/// What to do with a workspace.
#[derive(Subcommand)]
pub enum WorkspaceAction {
    /// List workspaces, marking stale ones.
    List,
    /// Remove one workspace's marker and state.
    Remove {
        /// Workspace identifier.
        id: String,
        /// Remove even when the workspace is still active.
        #[arg(long)]
        force: bool,
    },
    /// Run a command in a workspace.
    Exec {
        /// Workspace identifier; defaults to the workspace containing the current directory.
        id: Option<String>,
        /// Run inside bubblewrap with mount, network and PID isolation.
        #[arg(long)]
        sandbox: bool,
        /// Wall-clock timeout in seconds, enforced with `timeout`.
        #[arg(long)]
        timeout: Option<u64>,
        /// Address-space limit in MiB, enforced with `prlimit`.
        #[arg(long)]
        memory_mb: Option<u64>,
        /// Process limit, enforced with `prlimit`.
        #[arg(long)]
        procs: Option<u64>,
        /// Program and arguments, after `--`.
        #[arg(last = true, required = true, num_args = 1..)]
        command: Vec<String>,
    },
}

/// What to do with an advisory path claim.
#[derive(Subcommand)]
pub enum ClaimAction {
    /// Claim a path prefix, or the file that declares a symbol.
    Take {
        /// Path prefix, relative to the repository.
        #[arg(required_unless_present = "symbol", conflicts_with = "symbol")]
        prefix: Option<String>,
        /// Symbol whose declaring file is claimed, read at HEAD.
        #[arg(long)]
        symbol: Option<String>,
        /// Disambiguate a symbol declared in more than one file.
        #[arg(long, requires = "symbol")]
        path: Option<String>,
        /// Lifetime in seconds.
        #[arg(long, default_value_t = 60)]
        ttl: u64,
        /// Who holds it, for reporting.
        #[arg(long)]
        holder: Option<String>,
    },
    /// List live claims.
    List,
    /// Give a claim back.
    Release {
        /// Claim token.
        token: String,
    },
}

/// What to do with the Git bridge.
#[derive(Subcommand)]
pub enum GitAction {
    /// Import a Git worktree or bare repository into an empty Etymon repository.
    Import {
        /// Git worktree or bare repository.
        path: PathBuf,
        /// Expand Git LFS pointers from the local `.git/lfs/objects` cache.
        #[arg(long)]
        lfs: bool,
        /// Fail when an LFS pointer cannot be expanded; requires --lfs.
        #[arg(long, requires = "lfs")]
        strict: bool,
        /// Run `git submodule update --init --recursive` before importing.
        #[arg(long)]
        fetch_submodules: bool,
    },
    /// Export this Etymon repository into a new or empty Git worktree.
    Export {
        /// Directory that will hold the exported `.git`; it must be absent or empty.
        path: PathBuf,
        /// Write a packfile and its index instead of loose objects.
        #[arg(long)]
        pack: bool,
    },
    /// Write this repository's commits into the Git repository beside it.
    Mirror {
        /// Branch to mirror; defaults to the branch HEAD follows.
        #[arg(short, long)]
        branch: Option<String>,
    },
    /// Bring commits made by Git into this repository.
    Sync,
}

/// What to do with the content-addressed object plane.
#[derive(Subcommand)]
pub enum CasAction {
    /// Serve a store over HTTP.
    Serve {
        /// Address to listen on; port zero picks one.
        #[arg(long, default_value = "127.0.0.1:0")]
        listen: String,
        /// Store root; defaults to the repository's `.etymon` directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// PEM certificate chain for TLS; requires --tls-key.
        #[arg(long)]
        tls_cert: Option<PathBuf>,
        /// PEM private key for TLS; requires --tls-cert.
        #[arg(long)]
        tls_key: Option<PathBuf>,
    },
    /// Fetch an object into the local store.
    Fetch {
        /// Object identifier.
        oid: String,
        /// Server address, as host:port.
        #[arg(long)]
        server: String,
        /// Local store root; defaults to the repository's `.etymon` directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// PEM root certificate to pin the server; requires --tls-server-name.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name in the certificate; defaults to `localhost`.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
    /// Publish a local object to a server.
    Publish {
        /// Object identifier.
        oid: String,
        /// Server address, as host:port.
        #[arg(long)]
        server: String,
        /// Local store root; defaults to the repository's `.etymon` directory.
        #[arg(long)]
        root: Option<PathBuf>,
        /// PEM root certificate to pin the server; requires --tls-server-name.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name in the certificate; defaults to `localhost`.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
}

/// Inspect or change the Raft cluster.
#[derive(Subcommand)]
pub enum RaftAction {
    /// List the cluster's members.
    Members,
    /// Add a node as a learner and then a voter; run on the leader.
    AddNode {
        /// Node id.
        id: u64,
        /// Peer address, as host:port.
        address: String,
    },
    /// Remove a node from the cluster; run on the leader.
    RemoveNode {
        /// Node id.
        id: u64,
    },
    /// Print the leader epoch, or move it forward and drop every lease and claim.
    Epoch {
        /// New epoch; it must be greater than the current one.
        #[arg(long)]
        advance: Option<u64>,
    },
}

/// What to do with the repository hooks.
#[derive(Subcommand)]
pub enum HookAction {
    /// List every hook, whether it is installed, and where it lives.
    List,
    /// Run one hook by hand, with the arguments given.
    Run {
        /// Hook name, such as `pre-commit`.
        name: String,
        /// Arguments passed to the hook.
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        args: Vec<String>,
    },
}

/// What to do with portable derived artifacts.
#[derive(Subcommand)]
pub enum IndexAction {
    /// List artifacts in the local portable store.
    List {
        /// Restrict to one artifact kind, such as `semantic-rust`.
        #[arg(long)]
        kind: Option<String>,
    },
    /// Verify every artifact against its key and content hash.
    Verify,
    /// Create an Ed25519 signing key and print its public key.
    Keygen {
        /// File that will hold the 32-byte secret key as hex; it must not exist.
        #[arg(long)]
        out: PathBuf,
    },
    /// Publish a manifest and its artifacts to a content-addressed server.
    Publish {
        /// Server address, as host:port.
        #[arg(long)]
        server: String,
        /// Restrict to one artifact kind.
        #[arg(long)]
        kind: Option<String>,
        /// PEM root certificate to pin the server; requires --tls-server-name.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name in the certificate; defaults to `localhost`.
        #[arg(long)]
        tls_server_name: Option<String>,
        /// Sign the manifest with this Ed25519 secret key file.
        #[arg(long)]
        sign_key: Option<PathBuf>,
    },
    /// Fetch a manifest and its artifacts from a content-addressed server.
    Fetch {
        /// Manifest or signed-envelope object identifier printed by `index publish`.
        manifest: String,
        /// Server address, as host:port.
        #[arg(long)]
        server: String,
        /// PEM root certificate to pin the server; requires --tls-server-name.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name in the certificate; defaults to `localhost`.
        #[arg(long)]
        tls_server_name: Option<String>,
        /// Require a signature by this Ed25519 public key, as hex or a file.
        #[arg(long)]
        verify_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum Command {
    /// Read or write configuration.
    Config {
        /// Use the global file.
        #[arg(long)]
        global: bool,
        /// List every pair.
        #[arg(long)]
        list: bool,
        /// Remove the key instead of setting it.
        #[arg(long)]
        unset: bool,
        /// Key to read, set or remove.
        key: Option<String>,
        /// Value to set.
        value: Option<String>,
    },
    /// Create an empty repository.
    Init {
        /// Directory to initialise.
        #[arg(default_value = ".")]
        path: PathBuf,
        /// Import the Git repository beside it and mirror commits into it.
        #[arg(long)]
        git: bool,
    },
    /// Resolve a revision to an object id.
    RevParse {
        /// Print the repository root.
        #[arg(long)]
        show_toplevel: bool,
        /// Print the metadata directory.
        #[arg(long)]
        git_dir: bool,
        /// Print whether the current directory is inside a worktree.
        #[arg(long)]
        is_inside_work_tree: bool,
        /// Print a short object id.
        #[arg(long)]
        short: bool,
        /// Revision; HEAD by default.
        rev: Option<String>,
    },
    /// List the paths in a tree.
    LsFiles {
        /// Print mode and object id.
        #[arg(long)]
        stage: bool,
        /// Revision; HEAD by default.
        #[arg(long)]
        rev: Option<String>,
        /// Paths to list; after `--`.
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// List refs.
    ForEachRef {
        /// Only refs whose name contains this.
        pattern: Option<String>,
        /// Format with %(refname), %(refname:short), %(objectname).
        #[arg(long)]
        format: Option<String>,
    },
    /// Move a ref.
    UpdateRef {
        /// Ref name.
        name: String,
        /// New value.
        new: String,
        /// Expected old value.
        #[arg(long)]
        old: Option<String>,
    },
    /// Read or write HEAD.
    SymbolicRef {
        /// Print the short name.
        #[arg(long)]
        short: bool,
        /// Ref name; HEAD by default.
        name: Option<String>,
        /// New target.
        target: Option<String>,
    },
    /// Stage paths.
    Add {
        /// Stage every change.
        #[arg(short = 'A', long)]
        all: bool,
        /// Choose hunks interactively.
        #[arg(short = 'p', long)]
        patch: bool,
        /// Paths to stage.
        paths: Vec<String>,
    },
    /// Remove tracked paths.
    Rm {
        /// Only unstage; keep the worktree files.
        #[arg(long)]
        cached: bool,
        /// Paths to remove.
        paths: Vec<String>,
    },
    /// Rename a file and stage both sides.
    Mv {
        /// Source.
        from: String,
        /// Destination.
        to: String,
    },
    /// Manage remotes.
    Remote {
        #[command(subcommand)]
        action: RemoteAction,
    },
    /// Save and restore worktree changes.
    Stash {
        #[command(subcommand)]
        action: Option<StashAction>,
    },
    /// Switch to a branch in place.
    Switch {
        /// Branch to switch to.
        branch: Option<String>,
        /// Create a branch and switch to it.
        #[arg(short = 'c', long)]
        create: Option<String>,
        /// Start point for --create.
        #[arg(long)]
        start: Option<String>,
    },
    /// Find the first bad commit by bisection.
    Bisect {
        #[command(subcommand)]
        action: BisectAction,
    },
    /// Merge a branch into the current one.
    Merge {
        /// Branch to merge.
        branch: Option<String>,
        /// Continue after resolving conflicts.
        #[arg(long = "continue")]
        continue_merge: bool,
        /// Abort the merge.
        #[arg(long)]
        abort: bool,
    },
    /// Apply one commit on top of HEAD.
    CherryPick {
        /// Commit to apply.
        reference: String,
    },
    /// Create a commit that undoes one commit.
    Revert {
        /// Commit to undo.
        reference: String,
    },
    /// Replay the current branch onto another revision.
    Rebase {
        /// Revision to replay onto.
        upstream: String,
    },
    /// Move HEAD or the current branch.
    Reset {
        /// Keep the worktree and the stage.
        #[arg(long, conflicts_with_all = ["mixed", "hard"])]
        soft: bool,
        /// Keep the worktree, clear the stage (default).
        #[arg(long, conflicts_with_all = ["soft", "hard"])]
        mixed: bool,
        /// Discard worktree changes too.
        #[arg(long, conflicts_with_all = ["soft", "mixed"])]
        hard: bool,
        /// Target revision; HEAD by default.
        target: Option<String>,
        /// Paths to unstage; after `--`.
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// Put the refs back where the log says they were, without rewriting it.
    Undo {
        /// Show what would be reverted and write nothing.
        #[arg(long)]
        dry_run: bool,
        /// Revert every entry after this sequence number.
        #[arg(long, conflicts_with = "actor")]
        to: Option<u64>,
        /// Revert every ref move this principal made.
        #[arg(long, conflicts_with = "to")]
        actor: Option<String>,
        /// Leave the refs that moved since alone instead of refusing.
        #[arg(long)]
        force: bool,
    },
    /// Restore paths from the stage or a revision.
    Restore {
        /// Restore the stage instead of the worktree.
        #[arg(long)]
        staged: bool,
        /// Source revision; HEAD by default.
        #[arg(long)]
        source: Option<String>,
        /// Paths to restore.
        paths: Vec<String>,
    },
    /// Show changes between revisions or against the worktree.
    Diff {
        /// Compare the staged tree instead of the worktree.
        #[arg(long)]
        cached: bool,
        /// Print a per-file line count.
        #[arg(long)]
        stat: bool,
        /// Print only the paths.
        #[arg(long)]
        name_only: bool,
        /// First revision; HEAD by default.
        from: Option<String>,
        /// Second revision; the worktree when omitted.
        to: Option<String>,
        /// Paths to compare; after `--`.
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// Show a commit and its patch.
    Show {
        /// Revision; HEAD by default.
        rev: Option<String>,
        /// Print a per-file line count.
        #[arg(long)]
        stat: bool,
        /// Print only the paths.
        #[arg(long)]
        name_only: bool,
    },
    /// Search the worktree or a revision.
    Grep {
        /// Ignore case.
        #[arg(short = 'i', long)]
        ignore_case: bool,
        /// Print line numbers.
        #[arg(short = 'n', long)]
        line_number: bool,
        /// Search the HEAD tree instead of the worktree.
        #[arg(long)]
        cached: bool,
        /// Literal pattern.
        pattern: String,
        /// Revision; the worktree by default.
        rev: Option<String>,
        /// Paths to search; after `--`.
        #[arg(last = true)]
        paths: Vec<String>,
    },
    /// Report paths matched by .etyignore.
    /// Write or inspect the ignore file.
    Ignore {
        #[command(subcommand)]
        action: Option<IgnoreAction>,
    },
    CheckIgnore {
        /// Print nothing.
        #[arg(short = 'q', long)]
        quiet: bool,
        /// Paths to check.
        paths: Vec<String>,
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
    /// Record the working directory as a commit.
    Commit {
        /// Commit message; omit to open the editor.
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Replace the last commit.
        #[arg(long)]
        amend: bool,
        /// Branch to advance; defaults to the branch HEAD follows.
        #[arg(short = 'b', long)]
        branch: Option<String>,
        /// Queue the commit instead of appending it now.
        #[arg(long)]
        offline: bool,
        /// Skip the pre-commit and commit-msg hooks.
        #[arg(long)]
        no_verify: bool,
        /// Do not mirror the commit into the Git repository beside this one.
        #[arg(long)]
        no_mirror: bool,
    },
    /// Send queued offline commits to the daemon.
    Sync,
    /// List the repository hooks, or run one by hand.
    Hook {
        #[command(subcommand)]
        action: Option<HookAction>,
    },
    /// Clone a remote repository into an empty directory.
    Clone {
        /// Remote address, as host:port or https://host/path.
        server: String,
        /// Directory to create.
        directory: PathBuf,
        /// Branch to check out; main when it exists, otherwise the first one.
        #[arg(long)]
        branch: Option<String>,
        /// Root certificate for a TLS remote.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name to verify for a TLS remote.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
    /// Fetch remote branches and tags without merging.
    Fetch {
        /// Remote address; the configured remote is used when omitted.
        #[arg(long)]
        server: Option<String>,
        /// Configured remote name.
        #[arg(long, default_value = "origin")]
        remote: String,
        /// Replace a tag that moved on the remote.
        #[arg(long)]
        force: bool,
        /// Remove tracking refs the remote no longer has.
        #[arg(long)]
        prune: bool,
        /// Root certificate for a TLS remote.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name to verify for a TLS remote.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
    /// Push the current branch to a remote.
    Push {
        /// Remote address; the configured remote is used when omitted.
        #[arg(long)]
        server: Option<String>,
        /// Configured remote name.
        #[arg(long, default_value = "origin")]
        remote: String,
        /// Branch to push; the branch HEAD follows by default.
        #[arg(long)]
        branch: Option<String>,
        /// Replace a remote branch that is not a fast-forward.
        #[arg(long)]
        force: bool,
        /// Push every local tag too.
        #[arg(long)]
        tags: bool,
        /// Set the upstream for the pushed branch.
        #[arg(short = 'u', long)]
        upstream: bool,
        /// Delete a remote branch.
        #[arg(long)]
        delete: Option<String>,
        /// Skip the pre-push hook.
        #[arg(long)]
        no_verify: bool,
        /// Root certificate for a TLS remote.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name to verify for a TLS remote.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
    /// Fetch, then merge the remote branch into the current one.
    Pull {
        /// Remote address; the configured remote is used when omitted.
        #[arg(long)]
        server: Option<String>,
        /// Configured remote name.
        #[arg(long, default_value = "origin")]
        remote: String,
        /// Remote branch to merge; the current branch by default.
        #[arg(long)]
        branch: Option<String>,
        /// Merge even when the branches disagree about a symbol.
        #[arg(long)]
        force: bool,
        /// Rebase the local commits onto the fetched branch.
        #[arg(long)]
        rebase: bool,
        /// Root certificate for a TLS remote.
        #[arg(long)]
        tls_ca: Option<PathBuf>,
        /// Server name to verify for a TLS remote.
        #[arg(long)]
        tls_server_name: Option<String>,
    },
    /// Print a shell completion script.
    Completion {
        /// Shell to generate for.
        #[arg(value_enum)]
        shell: clap_complete::Shell,
        /// Also complete symbol names, from `etymon names`.
        #[arg(long)]
        symbols: bool,
    },
    /// Print a man page, or write one per command.
    Man {
        /// Directory to write the pages into; without it, the top-level page
        /// goes to stdout.
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Import or export a Git repository.
    Git {
        /// Operation to perform.
        #[command(subcommand)]
        action: GitAction,
    },
    /// Inspect or change the Raft cluster.
    Raft {
        /// Operation to perform.
        #[command(subcommand)]
        action: RaftAction,
    },
    /// Inspect, verify, publish or fetch portable derived artifacts.
    Index {
        /// Operation to perform.
        #[command(subcommand)]
        action: IndexAction,
    },
    /// Serve, fetch or publish content-addressed objects.
    Cas {
        /// Operation to perform.
        #[command(subcommand)]
        action: CasAction,
    },
    /// Check for and install a newer release of both binaries.
    Update {
        /// Report whether a newer release exists without installing it.
        #[arg(long)]
        check: bool,
        /// Install a specific tag, with or without its v prefix.
        #[arg(long)]
        version: Option<String>,
        /// Install into this directory instead of the running binary's directory.
        #[arg(long)]
        dir: Option<PathBuf>,
        /// Reinstall even when the version is not newer.
        #[arg(long)]
        force: bool,
        /// Print nothing on success; intended for a timer.
        #[arg(long)]
        quiet: bool,
    },
    /// Issue a short-lived bearer token from ETYMON_AUTH_SECRET.
    Token {
        /// Principal the token names.
        #[arg(long)]
        principal: String,
        /// Scope to grant; repeat for more than one.
        #[arg(long = "scope")]
        scopes: Vec<String>,
        /// Lifetime in seconds.
        #[arg(long, default_value_t = 3600)]
        ttl: u64,
    },
    /// Create a branch, or list them.
    Branch {
        /// Branch name.
        name: Option<String>,
        /// Commit to start from; the branch `HEAD` follows by default.
        start: Option<String>,
        /// List branches that contain this revision.
        #[arg(long, conflicts_with_all = ["name", "start"])]
        contains: Option<String>,
    },
    /// Create, list or delete a tag.
    Tag {
        /// Tag name; omit to list tags.
        name: Option<String>,
        /// Commit, tag or object to point at; `HEAD` by default.
        target: Option<String>,
        /// Tag message; an annotated tag is created when this is given.
        #[arg(short = 'm', long)]
        message: Option<String>,
        /// Create an annotated tag, which needs `-m`.
        #[arg(short = 'a', long = "annotate")]
        annotate: bool,
        /// Delete the tag instead of creating it.
        #[arg(short = 'd', long = "delete", conflicts_with_all = ["target", "message", "annotate"])]
        delete: bool,
    },
    /// Write a durable snapshot and compact the operation log.
    Snapshot,
    /// Walk the commit graph, starting from a commit or from `HEAD`.
    Log {
        /// Commit to start from.
        oid: Option<String>,
        /// Maximum number of commits to report; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// One line per commit.
        #[arg(long)]
        oneline: bool,
        /// Draw a text graph.
        #[arg(long)]
        graph: bool,
        /// Walk every branch and tag.
        #[arg(long)]
        all: bool,
        /// Include the patch.
        #[arg(short = 'p', long)]
        patch: bool,
        /// Only commits whose message contains this text.
        #[arg(long)]
        grep: Option<String>,
        /// Include a per-file stat.
        #[arg(long)]
        stat: bool,
    },
    /// Show how a ref moved, newest first.
    Reflog {
        /// Branch, tag or full ref name; defaults to the current branch.
        reference: Option<String>,
    },
    /// Merge another branch into the current one.
    Integrate {
        /// Branch, tag or commit to merge in.
        reference: Option<String>,
        /// Merge every branch marked ready, in the order it was approved.
        #[arg(long)]
        all: bool,
        /// Merge even when the branches disagree about a symbol.
        #[arg(long)]
        force: bool,
    },
    /// Mark a branch ready to integrate, or take the mark back.
    Approve {
        /// Branch, tag or commit to mark.
        reference: String,
        /// Take the mark back.
        #[arg(long)]
        drop: bool,
    },
    /// Show what changed in this workspace.
    Status,
    /// List the symbols a source file declares.
    Symbols {
        /// File to read.
        path: PathBuf,
    },
    /// Export the modules, files, symbols and calls of a revision.
    Map {
        /// Revision to read; `HEAD` by default.
        rev: Option<String>,
        /// Keep only the symbols changed between two revisions.
        #[arg(long, num_args = 2, value_names = ["OLD", "NEW"], conflicts_with = "rev")]
        changed: Option<Vec<String>>,
        /// Keep only the call neighbourhood of this symbol.
        #[arg(long, conflicts_with = "changed")]
        around: Option<String>,
        /// How many call hops to keep around the symbol.
        #[arg(long, default_value_t = 2, requires = "around")]
        depth: usize,
        /// Which way to walk from the symbol.
        #[arg(
            long,
            default_value = "both",
            value_parser = ["callers", "callees", "both"],
            requires = "around"
        )]
        direction: String,
        /// Write a self-contained HTML view to this path.
        #[arg(long, value_name = "PATH")]
        html: Option<PathBuf>,
        /// Keep at most this many nodes, and the edges between them.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Report what changed between two revisions, in symbols.
    SemanticDiff {
        /// Older revision (ref, oid, or HEAD~2^2); omitted with --worktree.
        #[arg(required_unless_present = "worktree")]
        old: Option<String>,
        /// Newer revision (ref, oid, or HEAD~2^2); omitted with --worktree.
        #[arg(required_unless_present = "worktree")]
        new: Option<String>,
        /// Maximum number of changes to report; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// Also report files whose only change is whitespace, comments or order.
        #[arg(long)]
        noise: bool,
        /// Compare the working tree with the base instead of two revisions.
        #[arg(long)]
        worktree: bool,
        /// Base revision for --worktree; defaults to HEAD or the workspace base.
        #[arg(long)]
        base: Option<String>,
    },
    /// Report what two branches did to the same symbols.
    Conflicts {
        /// Branch, tag or revision to compare.
        ours: String,
        /// The other one.
        theirs: String,
        /// Common ancestor, when the two branches share none.
        #[arg(long)]
        base: Option<String>,
    },
    /// Review a change by symbol, in a terminal.
    Review {
        /// Older revision; with none, the queue of branches opens.
        old: Option<String>,
        /// Newer revision; `HEAD` when only one is given.
        new: Option<String>,
        /// Draw one frame and print it, instead of taking over the terminal.
        #[arg(long)]
        once: bool,
        /// Which screen to open on: impact, changes or queue.
        #[arg(long, value_parser = ["impact", "changes", "queue"])]
        view: Option<String>,
    },
    /// Print a canonical slice of the code around one symbol.
    Context {
        /// Symbol name, bare or qualified (`Parser::parse`).
        symbol: String,
        /// Revision to read (ref, oid, or HEAD~2^2).
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Disambiguate a name declared in more than one file.
        #[arg(long)]
        path: Option<String>,
        /// Include the definition body.
        #[arg(long)]
        body: bool,
        /// How many commits of history to include; zero means none.
        #[arg(long, default_value_t = 0)]
        history: usize,
        /// Maximum callers to list; zero means no limit.
        #[arg(long = "callers", default_value_t = 10)]
        callers: usize,
        /// Maximum calls to list; zero means no limit.
        #[arg(long = "calls", default_value_t = 10)]
        calls: usize,
        /// Maximum tests to list; zero means no limit.
        #[arg(long = "tests", default_value_t = 10)]
        tests: usize,
    },
    /// List the symbols that call a name.
    Callers {
        /// Name to look for, bare or qualified.
        name: String,
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
    },
    /// List every symbol a change to a name could reach, nearest first.
    Impact {
        /// Name to look for, bare or qualified.
        name: String,
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
    },
    /// List the test files a change between two revisions reaches.
    AffectedTests {
        /// Older revision (ref, oid, or HEAD~2^2); omitted with --worktree.
        #[arg(required_unless_present = "worktree")]
        old: Option<String>,
        /// Newer revision (ref, oid, or HEAD~2^2); omitted with --worktree.
        #[arg(required_unless_present = "worktree")]
        new: Option<String>,
        /// Only follow signature changes and removals; a body-only edit breaks no caller.
        #[arg(long)]
        breaking: bool,
        /// Read the working tree instead of two revisions.
        #[arg(long)]
        worktree: bool,
        /// Base revision for --worktree; defaults to HEAD or the workspace base.
        #[arg(long)]
        base: Option<String>,
    },
    /// List the commits that changed a symbol.
    History {
        /// Symbol name, bare or qualified (`Parser::parse`).
        symbol: String,
        /// Revision to start from (ref, oid, or HEAD~2^2).
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Disambiguate a name declared in more than one file.
        #[arg(long)]
        path: Option<String>,
        /// Maximum number of commits to walk; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Attribute every symbol of a file to the commit that last changed it.
    Blame {
        /// File whose symbols are attributed.
        path: String,
        /// Revision to attribute (ref, oid, or HEAD~2^2).
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Maximum number of commits to walk per symbol; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// Sign a checkpoint, or verify the signed audit trail.
    Audit {
        /// Audit operation.
        #[command(subcommand)]
        action: AuditAction,
    },
    /// Verify every object, ref and change, and report unreachable objects.
    Fsck {
        /// Maximum number of dangling objects to report; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// Public audit key to verify signed checkpoints; repeatable.
        #[arg(long = "audit-key")]
        audit_key: Vec<PathBuf>,
        /// Check every child repository under .etymon/submodules.
        #[arg(long)]
        recursive: bool,
    },
    /// Check whether this repository is healthy, without walking every object.
    Doctor {
        /// Also run the fsck object walk and report its verdict.
        #[arg(long)]
        deep: bool,
    },
    /// Back up the durable repository state into a verified directory.
    Backup {
        /// Directory to write; it must not exist or must be empty.
        target: PathBuf,
        /// Stop the local daemon first, for a point-in-time backup.
        #[arg(long)]
        stop_daemon: bool,
    },
    /// Restore a verified backup into an empty directory.
    RestoreBackup {
        /// Directory written by `etymon backup`.
        source: PathBuf,
        /// Directory to restore into; its `.etymon` must be absent or empty.
        target: PathBuf,
        /// Skip the fsck that runs before a successful restore is reported.
        #[arg(long)]
        no_verify: bool,
    },
    /// Remove objects no ref, reflog, ready branch, change, workspace or epoch reaches.
    Gc {
        /// Report what would be removed without removing it.
        #[arg(long)]
        dry_run: bool,
        /// Maximum number of objects to report; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
        /// Collect every child repository under .etymon/submodules.
        #[arg(long)]
        recursive: bool,
        /// Manage collection epochs.
        #[command(subcommand)]
        action: Option<GcAction>,
    },
    /// Inspect, train, apply or prune the zstd dictionary used for compression.
    Dictionary {
        /// Train a dictionary from the repository's existing objects.
        #[arg(long)]
        train: bool,
        /// Maximum dictionary size, in bytes.
        #[arg(long, default_value_t = 16_384)]
        size: usize,
        /// Repack every object after training or with the current dictionary.
        #[arg(long)]
        apply: bool,
        /// Remove dictionary files no object and no current pointer uses.
        #[arg(long)]
        prune: bool,
    },
    /// Recompress every object with the current format and dictionary.
    Repack {
        /// Report what would be rewritten without changing any object.
        #[arg(long)]
        dry_run: bool,
        /// Print progress to stderr while objects are rewritten.
        #[arg(long)]
        progress: bool,
        /// Remove objects no ref, reflog, ready branch, change, workspace or epoch reaches.
        #[arg(long)]
        prune: bool,
        /// Write the objects into bundles instead of one file each.
        #[arg(long)]
        bundle: bool,
        /// Store similar versions whole instead of as deltas (with --bundle).
        #[arg(long = "no-delta", requires = "bundle")]
        no_delta: bool,
    },
    /// Serve this repository so other agents can write to it.
    Daemon {
        /// Stop the daemon that is serving this repository.
        #[arg(long)]
        stop: bool,
        /// Serve TLS on this host:port instead of the local Unix socket.
        #[arg(long)]
        listen: Option<String>,
        /// PEM certificate for --listen.
        #[arg(long, requires = "listen")]
        tls_cert: Option<PathBuf>,
        /// PEM private key for --listen.
        #[arg(long, requires = "listen")]
        tls_key: Option<PathBuf>,
    },
    /// Take, list or give back a lease.
    Lease {
        #[command(subcommand)]
        action: LeaseAction,
    },
    /// Take, list or give back an advisory path claim.
    Claim {
        #[command(subcommand)]
        action: ClaimAction,
    },
    /// List the functions and methods nothing calls.
    DeadCode {
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Keep only paths under this prefix.
        #[arg(long)]
        path: Option<String>,
    },
    /// Print the symbol names of a revision, one per line.
    Names {
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Keep only names starting with this text.
        #[arg(long)]
        prefix: Option<String>,
        /// Keep only paths under this prefix.
        #[arg(long)]
        path: Option<String>,
    },
    /// Report the symbols whose bodies resemble the one named.
    Origin {
        /// Symbol name, bare or qualified (`Parser::parse`).
        symbol: String,
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Keep only matches at least this similar, between 0 and 1.
        #[arg(long, default_value_t = etymon_semantic::similarity::THRESHOLD)]
        threshold: f32,
        /// Maximum number of matches to report.
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Report how the public surface moved between two revisions.
    ApiDiff {
        /// Older revision.
        old: String,
        /// Newer revision.
        new: String,
        /// Keep only paths under this prefix.
        #[arg(long)]
        path: Option<String>,
        /// Exit non-zero when the surface moved, for a CI gate.
        #[arg(long)]
        check: bool,
    },
    /// Print a bounded skeleton of the public declarations.
    Outline {
        /// Revision to read; `HEAD` by default.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// Keep only paths under this prefix.
        #[arg(long)]
        path: Option<String>,
        /// Stop at a declaration boundary before this many bytes; zero means no limit.
        #[arg(long = "max-bytes", default_value_t = 0)]
        max_bytes: usize,
        /// Keep at most this many declarations; zero means no limit.
        #[arg(long, default_value_t = 0)]
        limit: usize,
    },
    /// List and run the repository's check plugins.
    Plugin {
        /// What to do; `check` when omitted.
        #[command(subcommand)]
        action: Option<PluginAction>,
    },
    /// Report who owns what, and what a change violates.
    Owners {
        /// What to do; `list` when omitted.
        #[command(subcommand)]
        action: Option<OwnersAction>,
    },
    /// Serve the read-only MCP server for agents.
    Mcp {
        /// Operation to perform.
        #[command(subcommand)]
        action: McpAction,
    },
    /// Score how risky a change to a symbol or a file is.
    Risk {
        /// Symbol name, or a path to score the whole file.
        target: String,
        /// Revision to score at.
        #[arg(default_value = "HEAD")]
        rev: String,
        /// How many commits the churn factor looks back.
        #[arg(long, default_value_t = 50)]
        churn: usize,
    },
    /// Open or close a task: a workspace, its claims and its context.
    Task {
        /// Operation to perform.
        #[command(subcommand)]
        action: TaskAction,
    },
    /// List or remove workspaces.
    Workspace {
        /// Operation to perform.
        #[command(subcommand)]
        action: WorkspaceAction,
    },
    /// Write a commit into a directory.
    Checkout {
        /// Branch, tag or commit to check out; optional with --create.
        reference: Option<String>,
        /// Directory to fill; it must be absent or empty.
        directory: Option<PathBuf>,
        /// Materialisation backend; defaults to ETYMON_WORKSPACE_BACKEND.
        #[arg(long, value_parser = ["copy", "overlayfs", "overlay", "btrfs"])]
        backend: Option<String>,
        /// Create a branch and switch to it in place.
        #[arg(short = 'b', long)]
        create: Option<String>,
        /// Start point for --create.
        #[arg(long)]
        start: Option<String>,
    },
}

/// Ignores a broken pipe. Servers answer many peers; one that hung up must not
/// end the process, which is what the CLI's default `SIGPIPE` would do.
pub(crate) fn ignore_sigpipe() {
    // SAFETY: `signal` takes a signal number and a handler with no pointer.
    #[cfg(unix)]
    #[allow(unsafe_code)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
}

fn main() -> ExitCode {
    // A closed pipe is not an error. `etymon log | head` should stop quietly
    // rather than panic on a failed print.
    #[cfg(unix)]
    #[allow(unsafe_code)]
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }

    let args = config::expand_alias(std::env::args().collect());
    let json_requested = args.iter().any(|arg| arg == "--json");
    let command_name = args
        .iter()
        .skip(1)
        .find(|arg| !arg.starts_with('-'))
        .map(String::as_str)
        .unwrap_or("unknown");
    let cli = match Cli::try_parse_from(&args) {
        Ok(cli) => cli,
        Err(error) => {
            if matches!(
                error.kind(),
                clap::error::ErrorKind::DisplayHelp | clap::error::ErrorKind::DisplayVersion
            ) {
                let _ = error.print();
                return ExitCode::SUCCESS;
            }
            if json_requested {
                let _ = json::emit(&json::error(
                    command_name,
                    "invalid_arguments",
                    &error.to_string(),
                ));
            } else {
                let _ = error.print();
            }
            return ExitCode::from(2);
        }
    };

    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            if json_requested {
                if error.downcast_ref::<json::Reported>().is_none() {
                    let code = if error.downcast_ref::<json::Unsupported>().is_some() {
                        "unsupported_json"
                    } else {
                        "command_failed"
                    };
                    let _ = json::emit(&json::error(command_name, code, &format!("{error:#}")));
                }
            } else {
                eprintln!("etymon: {error:#}");
            }
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<()> {
    if cli.json {
        run_json(cli.command)
    } else {
        run_human(cli.command)
    }
}

/// Which entries `undo` was asked to reverse.
fn selection(to: Option<u64>, actor: Option<String>) -> undo::Selection {
    match (to, actor) {
        (Some(sequence), _) => undo::Selection::To(sequence),
        (None, Some(who)) => undo::Selection::Actor(who),
        (None, None) => undo::Selection::Last,
    }
}

fn run_json(command: Command) -> Result<()> {
    match command {
        Command::Config {
            global,
            list,
            unset,
            key,
            value,
        } => config::run(global, list, unset, key.as_deref(), value.as_deref(), true),
        Command::RevParse {
            show_toplevel,
            git_dir,
            is_inside_work_tree,
            short,
            rev,
        } => plumbing::rev_parse(
            show_toplevel,
            git_dir,
            is_inside_work_tree,
            short,
            rev.as_deref(),
            true,
        ),
        Command::LsFiles { stage, rev, paths } => {
            plumbing::ls_files(stage, rev.as_deref(), &paths, true)
        }
        Command::ForEachRef { pattern, format } => {
            plumbing::for_each_ref(pattern.as_deref(), format.as_deref(), true)
        }
        Command::UpdateRef { name, new, old } => {
            plumbing::update_ref(&name, &new, old.as_deref(), true)
        }
        Command::SymbolicRef {
            short,
            name,
            target,
        } => plumbing::symbolic_ref(short, name.as_deref(), target.as_deref(), true),
        Command::Ignore { action } => ignore_cmd::run(action, true),
        Command::CheckIgnore { quiet, paths } => plumbing::check_ignore(quiet, &paths, true),
        Command::Diff {
            cached,
            stat,
            name_only,
            from,
            to,
            paths,
        } => diff::run(
            cached,
            stat,
            name_only,
            from.as_deref(),
            to.as_deref(),
            &paths,
            true,
        ),
        Command::Show {
            rev,
            stat,
            name_only,
        } => diff::show(rev.as_deref(), stat, name_only, true),
        Command::Grep {
            ignore_case,
            line_number,
            cached,
            pattern,
            rev,
            paths,
        } => diff::grep(
            &pattern,
            rev.as_deref(),
            ignore_case,
            line_number,
            cached,
            &paths,
            true,
        ),
        Command::Remote { action } => match action {
            RemoteAction::Add { name, address } => sync::remote_add(&name, &address),
            RemoteAction::Login { name, token_file } => {
                sync::remote_login(&name, token_file.as_deref())
            }
            RemoteAction::Logout { name } => sync::remote_logout(&name),
            RemoteAction::List => sync::remote_list(true),
            RemoteAction::SetUrl { name, address } => sync::remote_set_url(&name, &address),
            RemoteAction::Remove { name } => sync::remote_remove(&name),
        },
        Command::Branch {
            name,
            start,
            contains,
        } => history::branch(name.as_deref(), start.as_deref(), contains.as_deref(), true),
        Command::Tag {
            name,
            target,
            message,
            annotate,
            delete,
        } => history::tag(
            name.as_deref(),
            target.as_deref(),
            message.as_deref(),
            annotate,
            delete,
            true,
        ),
        Command::Snapshot => remote::snapshot(true),
        Command::Hook { action } => hooks::run(action, true),
        Command::Log {
            oid,
            limit,
            oneline,
            graph,
            all,
            patch,
            grep,
            stat,
        } => history::log(
            history::LogOptions {
                start: oid.as_deref(),
                limit,
                oneline,
                graph,
                all,
                patch,
                grep: grep.as_deref(),
                stat,
            },
            true,
        ),
        Command::Integrate {
            reference,
            all,
            force,
        } => match (all, reference) {
            (true, _) => history::integrate_all(force, true),
            (false, Some(reference)) => history::integrate(&reference, force),
            (false, None) => Err(anyhow::anyhow!("name a branch, or pass --all")),
        },
        Command::Approve { reference, drop } => history::approve(&reference, drop, true),
        Command::Status => workspace::status(true),
        Command::Map {
            rev,
            changed,
            around,
            depth,
            direction,
            html,
            limit,
        } => semantic::map(
            rev.as_deref(),
            changed.as_deref(),
            around.as_deref().map(|symbol| semantic::Around {
                symbol,
                depth,
                direction: &direction,
            }),
            html.as_deref(),
            limit,
            true,
        ),
        Command::SemanticDiff {
            old,
            new,
            limit,
            noise,
            worktree,
            base,
        } => {
            if worktree {
                if old.is_some() || new.is_some() {
                    bail!("--worktree takes --base, not two revisions");
                }
                semantic::diff_worktree(base.as_deref(), limit, noise, true)
            } else {
                semantic::diff(
                    old.as_deref().unwrap_or("HEAD"),
                    new.as_deref().unwrap_or("HEAD"),
                    limit,
                    noise,
                    true,
                )
            }
        }
        Command::Review {
            old,
            new,
            once,
            view,
        } => semantic::review(old.as_deref(), new.as_deref(), once, view.as_deref(), true),
        Command::Callers { name, rev } => semantic::callers(&name, &rev, true),
        Command::Context {
            symbol,
            rev,
            path,
            body,
            history,
            callers,
            calls,
            tests,
        } => context::run(
            &symbol,
            &rev,
            path.as_deref(),
            body,
            history,
            context::Budget {
                callers,
                calls,
                tests,
            },
            true,
        ),
        Command::Impact { name, rev } => semantic::impact(&name, &rev, true),
        Command::AffectedTests {
            old,
            new,
            breaking,
            worktree,
            base,
        } => {
            if worktree {
                if old.is_some() || new.is_some() {
                    bail!("--worktree takes --base, not two revisions");
                }
                semantic::affected_tests_worktree(base.as_deref(), breaking, true)
            } else {
                semantic::affected_tests(
                    old.as_deref().unwrap_or("HEAD"),
                    new.as_deref().unwrap_or("HEAD"),
                    breaking,
                    true,
                )
            }
        }
        Command::History {
            symbol,
            rev,
            path,
            limit,
        } => lineage::history(&symbol, &rev, path.as_deref(), limit, true),
        Command::Blame { path, rev, limit } => lineage::blame(&path, &rev, limit, true),
        Command::Audit { action } => audit::run(action, true),
        Command::Fsck {
            limit,
            audit_key,
            recursive,
        } => fsck::run(limit, &audit_key, recursive, true),
        Command::Doctor { deep } => doctor::run(deep, true),
        Command::Task { action } => task::run(action, true),
        Command::ApiDiff {
            old,
            new,
            path,
            check,
        } => api_diff::run(&old, &new, path.as_deref(), check, true),
        Command::Origin {
            symbol,
            rev,
            threshold,
            limit,
        } => origin::run(&symbol, &rev, threshold, limit, true),
        Command::DeadCode { rev, path } => dead_code::run(&rev, path.as_deref(), true),
        Command::Outline {
            rev,
            path,
            max_bytes,
            limit,
        } => outline::run(&rev, path.as_deref(), max_bytes, limit, true),
        Command::Plugin { action } => run_plugin(action, true),
        Command::Owners { action } => run_owners(action, true),
        Command::Undo {
            dry_run,
            to,
            actor,
            force,
        } => undo::undo(selection(to, actor), dry_run, force, true),
        Command::Risk { target, rev, churn } => risk::run(&target, &rev, churn, true),
        Command::Backup {
            target,
            stop_daemon,
        } => backup::backup(&target, stop_daemon, true),
        Command::RestoreBackup {
            source,
            target,
            no_verify,
        } => backup::restore(&source, &target, !no_verify, true),
        Command::Gc {
            dry_run,
            limit,
            recursive,
            action,
        } => gc::run(dry_run, action, limit, recursive, true),
        Command::Dictionary {
            train,
            size,
            apply,
            prune,
        } => objects::dictionary(train, size, apply, prune, true),
        Command::Repack {
            dry_run,
            progress,
            prune,
            bundle,
            no_delta,
        } => objects::repack_all(dry_run, progress, prune, true, bundle, !no_delta),
        Command::Git { action } => git::run(action, true),
        Command::Index { action } => index::run(action, true),
        Command::Raft { action } => raft::run(action, true),
        Command::Update {
            check,
            version,
            dir,
            force,
            quiet,
        } => update::run(check, version, dir, force, quiet, true),
        Command::Clone {
            server,
            directory,
            branch,
            tls_ca,
            tls_server_name,
        } => sync::clone(
            &server,
            &directory,
            branch.as_deref(),
            tls_ca,
            tls_server_name,
            true,
        ),
        Command::Fetch {
            server,
            remote,
            force,
            prune,
            tls_ca,
            tls_server_name,
        } => sync::fetch(
            server.as_deref(),
            &remote,
            force,
            prune,
            tls_ca,
            tls_server_name,
            true,
        ),
        Command::Push {
            server,
            remote,
            branch,
            force,
            tags,
            upstream,
            delete,
            no_verify,
            tls_ca,
            tls_server_name,
        } => {
            if let Some(delete) = delete {
                sync::delete_remote_branch(
                    server.as_deref(),
                    &remote,
                    &delete,
                    tls_ca,
                    tls_server_name,
                    true,
                )
            } else {
                sync::push(
                    server.as_deref(),
                    &remote,
                    branch.as_deref(),
                    force,
                    tags,
                    tls_ca,
                    tls_server_name,
                    !no_verify,
                    true,
                )?;
                if upstream {
                    let repo = discover()?;
                    let branch = branch
                        .or_else(|| {
                            etymon_refs::Head::read_or_default(&repo.head_path())
                                .ok()?
                                .branch()
                                .map(str::to_string)
                        })
                        .ok_or_else(|| anyhow::anyhow!("HEAD is detached; pass --branch"))?;
                    config::write(
                        false,
                        Some(repo.root()),
                        &format!("branch.{branch}.remote"),
                        Some(&remote),
                    )?;
                    config::write(
                        false,
                        Some(repo.root()),
                        &format!("branch.{branch}.merge"),
                        Some(&format!("refs/heads/{branch}")),
                    )?;
                }
                Ok(())
            }
        }
        Command::Pull {
            server,
            remote,
            branch,
            force,
            rebase,
            tls_ca,
            tls_server_name,
        } => sync::pull(
            server.as_deref(),
            &remote,
            branch.as_deref(),
            force,
            rebase,
            tls_ca,
            tls_server_name,
            true,
        ),
        _ => Err(json::unsupported()),
    }
}

fn run_human(command: Command) -> Result<()> {
    match command {
        Command::Config {
            global,
            list,
            unset,
            key,
            value,
        } => config::run(global, list, unset, key.as_deref(), value.as_deref(), false),
        Command::RevParse {
            show_toplevel,
            git_dir,
            is_inside_work_tree,
            short,
            rev,
        } => plumbing::rev_parse(
            show_toplevel,
            git_dir,
            is_inside_work_tree,
            short,
            rev.as_deref(),
            false,
        ),
        Command::LsFiles { stage, rev, paths } => {
            plumbing::ls_files(stage, rev.as_deref(), &paths, false)
        }
        Command::ForEachRef { pattern, format } => {
            plumbing::for_each_ref(pattern.as_deref(), format.as_deref(), false)
        }
        Command::UpdateRef { name, new, old } => {
            plumbing::update_ref(&name, &new, old.as_deref(), false)
        }
        Command::SymbolicRef {
            short,
            name,
            target,
        } => plumbing::symbolic_ref(short, name.as_deref(), target.as_deref(), false),
        Command::Ignore { action } => ignore_cmd::run(action, false),
        Command::CheckIgnore { quiet, paths } => plumbing::check_ignore(quiet, &paths, false),
        Command::Remote { action } => match action {
            RemoteAction::Add { name, address } => sync::remote_add(&name, &address),
            RemoteAction::Login { name, token_file } => {
                sync::remote_login(&name, token_file.as_deref())
            }
            RemoteAction::Logout { name } => sync::remote_logout(&name),
            RemoteAction::List => sync::remote_list(false),
            RemoteAction::SetUrl { name, address } => sync::remote_set_url(&name, &address),
            RemoteAction::Remove { name } => sync::remote_remove(&name),
        },
        Command::Stash { action } => stash::run(action),
        Command::Bisect { action } => bisect::run_action(action),
        Command::Merge {
            branch,
            continue_merge,
            abort,
        } => merge::run(branch.as_deref(), continue_merge, abort),
        Command::CherryPick { reference } => history::cherry_pick(&reference),
        Command::Revert { reference } => history::revert(&reference),
        Command::Rebase { upstream } => history::rebase(&upstream),
        Command::Switch {
            branch,
            create,
            start,
        } => switch::switch(branch.as_deref(), create.as_deref(), start.as_deref()),
        Command::Reset {
            soft,
            mixed,
            hard,
            target,
            paths,
        } => {
            let _ = mixed;
            let mode = if soft {
                reset::Mode::Soft
            } else if hard {
                reset::Mode::Hard
            } else {
                reset::Mode::Mixed
            };
            reset::reset(mode, target.as_deref(), &paths)
        }
        Command::Undo {
            dry_run,
            to,
            actor,
            force,
        } => undo::undo(selection(to, actor), dry_run, force, false),
        Command::Restore {
            staged,
            source,
            paths,
        } => reset::restore(staged, source.as_deref(), &paths),
        Command::Add { all, patch, paths } => stage::add(&discover()?, &paths, all, patch),
        Command::Rm { cached, paths } => stage::rm(&discover()?, &paths, cached),
        Command::Mv { from, to } => stage::mv(&discover()?, &from, &to),
        Command::Diff {
            cached,
            stat,
            name_only,
            from,
            to,
            paths,
        } => diff::run(
            cached,
            stat,
            name_only,
            from.as_deref(),
            to.as_deref(),
            &paths,
            false,
        ),
        Command::Show {
            rev,
            stat,
            name_only,
        } => diff::show(rev.as_deref(), stat, name_only, false),
        Command::Grep {
            ignore_case,
            line_number,
            cached,
            pattern,
            rev,
            paths,
        } => diff::grep(
            &pattern,
            rev.as_deref(),
            ignore_case,
            line_number,
            cached,
            &paths,
            false,
        ),
        Command::Init { path, git } => {
            objects::init(&path)?;
            if git {
                crate::colocated::attach(&path)?;
            }
            Ok(())
        }
        Command::HashObject { stdin, write, path } => {
            objects::hash_object(stdin, write, path.as_deref())
        }
        Command::CatFile {
            r#type,
            size,
            pretty,
            oid,
        } => objects::cat_file(&oid, r#type, size, pretty),
        Command::WriteTree { path } => objects::write_tree(&path),
        Command::CommitTree {
            tree,
            parents,
            message,
        } => objects::commit_tree(&tree, &parents, &message),
        Command::Commit {
            message,
            amend,
            branch,
            offline,
            no_verify,
            no_mirror,
        } => {
            let offline = offline || std::env::var_os("ETYMON_OFFLINE").is_some();
            history::commit(
                message.as_deref(),
                branch.as_deref(),
                offline,
                !no_verify,
                amend,
            )?;
            if !offline && !no_mirror {
                crate::colocated::after_commit()?;
            }
            Ok(())
        }
        Command::Sync => history::sync(),
        Command::Hook { action } => hooks::run(action, false),
        Command::Clone {
            server,
            directory,
            branch,
            tls_ca,
            tls_server_name,
        } => sync::clone(
            &server,
            &directory,
            branch.as_deref(),
            tls_ca,
            tls_server_name,
            false,
        ),
        Command::Fetch {
            server,
            remote,
            force,
            prune,
            tls_ca,
            tls_server_name,
        } => sync::fetch(
            server.as_deref(),
            &remote,
            force,
            prune,
            tls_ca,
            tls_server_name,
            false,
        ),
        Command::Push {
            server,
            remote,
            branch,
            force,
            tags,
            upstream,
            delete,
            no_verify,
            tls_ca,
            tls_server_name,
        } => {
            if let Some(delete) = delete {
                sync::delete_remote_branch(
                    server.as_deref(),
                    &remote,
                    &delete,
                    tls_ca,
                    tls_server_name,
                    false,
                )
            } else {
                sync::push(
                    server.as_deref(),
                    &remote,
                    branch.as_deref(),
                    force,
                    tags,
                    tls_ca,
                    tls_server_name,
                    !no_verify,
                    false,
                )?;
                if upstream {
                    let repo = discover()?;
                    let branch = branch
                        .or_else(|| {
                            etymon_refs::Head::read_or_default(&repo.head_path())
                                .ok()?
                                .branch()
                                .map(str::to_string)
                        })
                        .ok_or_else(|| anyhow::anyhow!("HEAD is detached; pass --branch"))?;
                    config::write(
                        false,
                        Some(repo.root()),
                        &format!("branch.{branch}.remote"),
                        Some(&remote),
                    )?;
                    config::write(
                        false,
                        Some(repo.root()),
                        &format!("branch.{branch}.merge"),
                        Some(&format!("refs/heads/{branch}")),
                    )?;
                }
                Ok(())
            }
        }
        Command::Pull {
            server,
            remote,
            branch,
            force,
            rebase,
            tls_ca,
            tls_server_name,
        } => sync::pull(
            server.as_deref(),
            &remote,
            branch.as_deref(),
            force,
            rebase,
            tls_ca,
            tls_server_name,
            false,
        ),
        Command::Completion { shell, symbols } => {
            let mut command = Cli::command();
            clap_complete::generate(shell, &mut command, "etymon", &mut std::io::stdout());
            if symbols {
                print!("{}", crate::completion::symbols(shell));
            }
            Ok(())
        }
        Command::Man { out } => crate::man::run(out.as_deref()),
        Command::Names { rev, prefix, path } => {
            names::run(&rev, prefix.as_deref(), path.as_deref())
        }
        Command::DeadCode { rev, path } => dead_code::run(&rev, path.as_deref(), false),
        Command::Plugin { action } => run_plugin(action, false),
        Command::Owners { action } => run_owners(action, false),
        Command::Git { action } => git::run(action, false),
        Command::Index { action } => index::run(action, false),
        Command::Raft { action } => raft::run(action, false),
        Command::Update {
            check,
            version,
            dir,
            force,
            quiet,
        } => update::run(check, version, dir, force, quiet, false),
        Command::Cas { action } => cas::run(action),
        Command::Token {
            principal,
            scopes,
            ttl,
        } => remote::token(principal, scopes, ttl),
        Command::Branch {
            name,
            start,
            contains,
        } => history::branch(
            name.as_deref(),
            start.as_deref(),
            contains.as_deref(),
            false,
        ),
        Command::Tag {
            name,
            target,
            message,
            annotate,
            delete,
        } => history::tag(
            name.as_deref(),
            target.as_deref(),
            message.as_deref(),
            annotate,
            delete,
            false,
        ),
        Command::Snapshot => remote::snapshot(false),
        Command::Log {
            oid,
            limit,
            oneline,
            graph,
            all,
            patch,
            grep,
            stat,
        } => history::log(
            history::LogOptions {
                start: oid.as_deref(),
                limit,
                oneline,
                graph,
                all,
                patch,
                grep: grep.as_deref(),
                stat,
            },
            false,
        ),
        Command::Reflog { reference } => history::reflog(reference.as_deref()),
        Command::Integrate {
            reference,
            all,
            force,
        } => match (all, reference) {
            (true, _) => history::integrate_all(force, false),
            (false, Some(reference)) => history::integrate(&reference, force),
            (false, None) => Err(anyhow::anyhow!("name a branch, or pass --all")),
        },
        Command::Approve { reference, drop } => history::approve(&reference, drop, false),
        Command::Status => workspace::status(false),
        Command::Symbols { path } => semantic::symbols(&path),
        Command::Map {
            rev,
            changed,
            around,
            depth,
            direction,
            html,
            limit,
        } => semantic::map(
            rev.as_deref(),
            changed.as_deref(),
            around.as_deref().map(|symbol| semantic::Around {
                symbol,
                depth,
                direction: &direction,
            }),
            html.as_deref(),
            limit,
            false,
        ),
        Command::SemanticDiff {
            old,
            new,
            limit,
            noise,
            worktree,
            base,
        } => {
            if worktree {
                if old.is_some() || new.is_some() {
                    bail!("--worktree takes --base, not two revisions");
                }
                semantic::diff_worktree(base.as_deref(), limit, noise, false)
            } else {
                semantic::diff(
                    old.as_deref().unwrap_or("HEAD"),
                    new.as_deref().unwrap_or("HEAD"),
                    limit,
                    noise,
                    false,
                )
            }
        }
        Command::Conflicts { ours, theirs, base } => {
            semantic::conflicts(&ours, &theirs, base.as_deref())
        }
        Command::Review {
            old,
            new,
            once,
            view,
        } => semantic::review(old.as_deref(), new.as_deref(), once, view.as_deref(), false),
        Command::Callers { name, rev } => semantic::callers(&name, &rev, false),
        Command::Context {
            symbol,
            rev,
            path,
            body,
            history,
            callers,
            calls,
            tests,
        } => context::run(
            &symbol,
            &rev,
            path.as_deref(),
            body,
            history,
            context::Budget {
                callers,
                calls,
                tests,
            },
            false,
        ),
        Command::Impact { name, rev } => semantic::impact(&name, &rev, false),
        Command::AffectedTests {
            old,
            new,
            breaking,
            worktree,
            base,
        } => {
            if worktree {
                if old.is_some() || new.is_some() {
                    bail!("--worktree takes --base, not two revisions");
                }
                semantic::affected_tests_worktree(base.as_deref(), breaking, false)
            } else {
                semantic::affected_tests(
                    old.as_deref().unwrap_or("HEAD"),
                    new.as_deref().unwrap_or("HEAD"),
                    breaking,
                    false,
                )
            }
        }
        Command::History {
            symbol,
            rev,
            path,
            limit,
        } => lineage::history(&symbol, &rev, path.as_deref(), limit, false),
        Command::Blame { path, rev, limit } => lineage::blame(&path, &rev, limit, false),
        Command::Audit { action } => audit::run(action, false),
        Command::Fsck {
            limit,
            audit_key,
            recursive,
        } => fsck::run(limit, &audit_key, recursive, false),
        Command::Doctor { deep } => doctor::run(deep, false),
        Command::Backup {
            target,
            stop_daemon,
        } => backup::backup(&target, stop_daemon, false),
        Command::RestoreBackup {
            source,
            target,
            no_verify,
        } => backup::restore(&source, &target, !no_verify, false),
        Command::Gc {
            dry_run,
            limit,
            recursive,
            action,
        } => gc::run(dry_run, action, limit, recursive, false),
        Command::Dictionary {
            train,
            size,
            apply,
            prune,
        } => objects::dictionary(train, size, apply, prune, false),
        Command::Repack {
            dry_run,
            progress,
            prune,
            bundle,
            no_delta,
        } => objects::repack_all(dry_run, progress, prune, false, bundle, !no_delta),
        Command::Daemon {
            stop,
            listen,
            tls_cert,
            tls_key,
        } => remote::daemon(stop, listen, tls_cert, tls_key),
        Command::Lease { action } => remote::lease(action),
        Command::Claim { action } => remote::claim(action),
        Command::Mcp { action } => mcp::run(action),
        Command::ApiDiff {
            old,
            new,
            path,
            check,
        } => api_diff::run(&old, &new, path.as_deref(), check, false),
        Command::Origin {
            symbol,
            rev,
            threshold,
            limit,
        } => origin::run(&symbol, &rev, threshold, limit, false),
        Command::Outline {
            rev,
            path,
            max_bytes,
            limit,
        } => outline::run(&rev, path.as_deref(), max_bytes, limit, false),
        Command::Risk { target, rev, churn } => risk::run(&target, &rev, churn, false),
        Command::Task { action } => task::run(action, false),
        Command::Workspace { action } => workspace::workspace(action),
        Command::Checkout {
            reference,
            directory,
            backend,
            create,
            start,
        } => {
            if let Some(create) = create {
                if let Some(directory) = directory {
                    switch::create_only(&create, start.as_deref())?;
                    workspace::checkout(
                        &format!("refs/heads/{create}"),
                        &directory,
                        backend.as_deref(),
                    )
                } else {
                    switch::switch(None, Some(&create), start.as_deref())
                }
            } else {
                match (reference, directory) {
                    (Some(reference), Some(directory)) => {
                        workspace::checkout(&reference, &directory, backend.as_deref())
                    }
                    (Some(reference), None) => switch::switch(Some(&reference), None, None),
                    _ => bail!("checkout needs a revision, or -b <branch>"),
                }
            }
        }
    }
}

#[derive(Subcommand)]
enum BisectAction {
    /// Start a bisect.
    Start {
        /// Known bad revision; HEAD by default.
        bad: Option<String>,
        /// Known good revision.
        good: Option<String>,
    },
    /// Mark the current revision good.
    Good {
        /// Revision; HEAD by default.
        rev: Option<String>,
    },
    /// Mark the current revision bad.
    Bad {
        /// Revision; HEAD by default.
        rev: Option<String>,
    },
    /// Return to the original branch.
    Reset,
    /// Run a command for every step; exit 0 is good, 1 is bad.
    Run {
        /// Command to run.
        command: String,
        /// Command arguments.
        #[arg(last = true)]
        args: Vec<String>,
    },
}

#[derive(Subcommand)]
enum RemoteAction {
    /// Add a remote.
    Add {
        /// Remote name.
        name: String,
        /// Remote address, as host:port or https://host/path.
        address: String,
    },
    /// Store a token for a remote.
    Login {
        /// Remote name.
        name: String,
        /// Read the token from a private file instead of stdin.
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Remove a stored token.
    Logout {
        /// Remote name.
        name: String,
    },
    /// List remotes.
    List,
    /// Change a remote's address.
    SetUrl {
        /// Remote name.
        name: String,
        /// New address.
        address: String,
    },
    /// Remove a remote.
    Remove {
        /// Remote name.
        name: String,
    },
}

#[derive(Subcommand)]
enum IgnoreAction {
    /// Write a starter .etyignore for detected languages.
    Init {
        /// Languages to include; detected when omitted.
        #[arg(long, value_delimiter = ',')]
        language: Vec<String>,
        /// Overwrite an existing ignore file.
        #[arg(long)]
        force: bool,
        /// Print the file instead of writing it.
        #[arg(long)]
        print: bool,
    },
    /// Append language templates to .etyignore.
    Add {
        /// Languages to add; detected when omitted.
        #[arg(value_delimiter = ',')]
        languages: Vec<String>,
    },
    /// Show the languages detected in the worktree.
    Detect,
    /// List the available language templates.
    List,
    /// Convert a root .gitignore into .etyignore.
    Import {
        /// Source file; defaults to .gitignore at the repository root.
        file: Option<PathBuf>,
        /// Overwrite an existing .etyignore.
        #[arg(long)]
        force: bool,
        /// Convert every .gitignore in the repository.
        #[arg(long)]
        recursive: bool,
    },
}

#[derive(Subcommand)]
enum StashAction {
    /// Save the worktree and stage changes.
    Push {
        /// Message for the stash.
        #[arg(short = 'm', long)]
        message: Option<String>,
    },
    /// List saved stashes.
    List,
    /// Apply and remove a stash.
    Pop {
        /// Index, newest first.
        index: Option<usize>,
    },
    /// Apply a stash without removing it.
    Apply {
        /// Index, newest first.
        index: Option<usize>,
    },
    /// Remove a stash.
    Drop {
        /// Index, newest first.
        index: Option<usize>,
    },
    /// Remove every stash.
    Clear,
}

fn parse_oid(value: &str) -> Result<Oid> {
    Oid::from_hex(value).with_context(|| format!("{value} is not an object identifier"))
}

fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

fn identity_from_env() -> Result<Identity> {
    let root = discover().ok().map(|repo| repo.root().to_path_buf());
    let config = config::Config::load(root.as_deref())?;
    let name = std::env::var("ETYMON_NAME")
        .ok()
        .or_else(|| config.get("user.name").map(str::to_string))
        .or_else(|| std::env::var("USER").ok())
        .unwrap_or_else(|| "etymon".to_string());
    let email = std::env::var("ETYMON_EMAIL")
        .ok()
        .or_else(|| config.get("user.email").map(str::to_string))
        .unwrap_or_else(|| format!("{name}@localhost"));
    let tz = config
        .get("user.tz")
        .map(str::to_string)
        .unwrap_or_else(config::local_offset);
    Ok(Identity::new(name, email, now_seconds(), tz)?)
}

fn actor() -> String {
    format!("uid:{}", etymon_auth::current_uid())
}

/// Reports who owns what, and what a change violates.
fn run_owners(action: Option<OwnersAction>, json_output: bool) -> Result<()> {
    match action.unwrap_or(OwnersAction::List {
        rev: "HEAD".to_string(),
    }) {
        OwnersAction::List { rev } => owners::list(&rev, json_output),
        OwnersAction::Check {
            rev,
            base,
            worktree,
            limit,
        } => owners::check(&rev, base.as_deref(), worktree, limit, json_output),
        OwnersAction::Who { path, symbol, rev } => {
            owners::who(&path, symbol.as_deref(), &rev, json_output)
        }
    }
}

/// Lists or runs the repository's check plugins.
fn run_plugin(action: Option<PluginAction>, json_output: bool) -> Result<()> {
    let repo = discover()?;
    match action.unwrap_or(PluginAction::Check {
        plugin: Vec::new(),
        paths: Vec::new(),
    }) {
        PluginAction::List { plugin } => plugin::list(repo.root(), &plugin, json_output),
        PluginAction::Check { plugin, paths } => {
            plugin::check(repo.root(), &plugin, &paths, json_output)
        }
    }
}

fn discover() -> Result<etymon_repo::Repo> {
    // A workspace may live outside the repository it belongs to; the marker file
    // is then the only way to find the repository from here.
    if let Some(workspace) = etymon_workspace::Workspace::find(Path::new("."))? {
        return Ok(workspace.repo().clone());
    }
    Ok(etymon_repo::Repo::discover(Path::new("."))?)
}
