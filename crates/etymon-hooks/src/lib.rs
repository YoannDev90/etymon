//! Repository hooks, as in Git: a script the client runs at a fixed moment.
//!
//! A hook is a regular executable file at `.etymon/hooks/<name>`. It runs with the
//! tree being committed as its working directory and the repository root in
//! `ETYMON_ROOT`. Hooks are local metadata: they are never cloned, exported or
//! backed up, and a repository that arrives from somewhere else carries none.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Whether a failing hook stops the operation or is only reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A non-zero exit stops the operation.
    Aborting,
    /// A non-zero exit is reported; the operation stands.
    Advisory,
}

/// One hook the client knows about.
#[derive(Clone, Copy, Debug)]
pub struct Hook {
    /// File name under `.etymon/hooks`.
    pub name: &'static str,
    /// What a failure does.
    pub kind: Kind,
    /// What it runs for, in one line.
    pub summary: &'static str,
}

/// Every hook, in the order the client can run them.
pub const HOOKS: &[Hook] = &[
    Hook {
        name: "pre-commit",
        kind: Kind::Aborting,
        summary: "before a commit is written",
    },
    Hook {
        name: "commit-msg",
        kind: Kind::Aborting,
        summary: "with the message file before the commit is written",
    },
    Hook {
        name: "post-commit",
        kind: Kind::Advisory,
        summary: "after a commit is written",
    },
    Hook {
        name: "pre-push",
        kind: Kind::Aborting,
        summary: "before objects and refs are uploaded",
    },
    Hook {
        name: "post-merge",
        kind: Kind::Advisory,
        summary: "after a branch is merged into the worktree",
    },
];

/// Looks a hook up by name.
#[must_use]
pub fn find(name: &str) -> Option<&'static Hook> {
    HOOKS.iter().find(|hook| hook.name == name)
}

/// Errors a hook run can produce.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The hook file could not be started.
    #[error("could not run hook {name}: {source}")]
    Run {
        /// Hook name.
        name: String,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// A hook name is not in the table.
    #[error(
        "unknown hook {0:?}; known hooks: pre-commit, commit-msg, post-commit, pre-push, post-merge"
    )]
    UnknownHook(String),
}

/// What a hook wrote and how it exited.
#[derive(Clone, Debug)]
pub struct Outcome {
    /// Exit status.
    pub status: std::process::ExitStatus,
    /// Standard output, decoded lossily.
    pub stdout: String,
    /// Standard error, decoded lossily.
    pub stderr: String,
}

impl Outcome {
    /// Whether the hook exited zero.
    #[must_use]
    pub fn success(&self) -> bool {
        self.status.success()
    }

    /// The exit code, when the hook was not killed by a signal.
    #[must_use]
    pub fn code(&self) -> Option<i32> {
        self.status.code()
    }
}

/// Runs the hooks of one repository.
#[derive(Clone, Debug)]
pub struct Runner {
    root: PathBuf,
    hooks: PathBuf,
    disabled: bool,
}

impl Runner {
    /// Builds a runner for the repository rooted at `root`.
    #[must_use]
    pub fn discover(root: &Path) -> Self {
        Self {
            root: root.to_path_buf(),
            hooks: root.join(".etymon/hooks"),
            disabled: disabled_from_env(),
        }
    }

    /// The repository root the hooks belong to.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory the hook files live in.
    #[must_use]
    pub fn dir(&self) -> &Path {
        &self.hooks
    }

    /// The path of one hook, whether or not it exists.
    #[must_use]
    pub fn path(&self, name: &str) -> PathBuf {
        self.hooks.join(name)
    }

    /// Whether the hook will run: it exists, it is a file, and it is executable.
    #[must_use]
    pub fn installed(&self, name: &str) -> bool {
        let path = self.path(name);
        let Ok(metadata) = path.metadata() else {
            return false;
        };
        if !metadata.is_file() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            metadata.permissions().mode() & 0o111 != 0
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    /// Whether `ETYMON_NO_HOOKS` turned every hook off.
    #[must_use]
    pub fn disabled(&self) -> bool {
        self.disabled
    }

    /// Runs one hook, or returns `None` when it is not installed or hooks are off.
    ///
    /// The hook's working directory is `cwd`; `ETYMON_ROOT` and `ETYMON_HOOK` are
    /// set, and the caller's environment is inherited.
    pub fn run(
        &self,
        hook: &Hook,
        cwd: &Path,
        args: &[String],
        env: &[(&str, String)],
    ) -> Result<Option<Outcome>, Error> {
        if self.disabled || !self.installed(hook.name) {
            return Ok(None);
        }
        let mut command = Command::new(self.path(hook.name));
        command
            .args(args)
            .current_dir(cwd)
            .env("ETYMON_HOOK", hook.name)
            .env("ETYMON_ROOT", &self.root);
        for (key, value) in env {
            command.env(key, value);
        }
        let output = command.output().map_err(|source| Error::Run {
            name: hook.name.to_string(),
            source,
        })?;
        Ok(Some(Outcome {
            status: output.status,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }))
    }
}

fn disabled_from_env() -> bool {
    match std::env::var("ETYMON_NO_HOOKS") {
        Ok(value) => parse_disabled(&value),
        Err(_) => false,
    }
}

/// Reads an `ETYMON_NO_HOOKS` value; an empty or false-like value leaves hooks on.
#[must_use]
pub fn parse_disabled(value: &str) -> bool {
    let value = value.trim().to_ascii_lowercase();
    !matches!(value.as_str(), "" | "0" | "false" | "no")
}
