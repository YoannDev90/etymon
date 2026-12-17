//! Repository and user configuration.
//!
//! The format is one `key = value` per line. The global file lives under
//! `$XDG_CONFIG_HOME/etymon/config` (or `~/.config/etymon/config`), the local
//! one under `.etymon/config`; the local value wins. `alias.<name>` expands
//! before clap parses the command line.

use std::collections::BTreeMap;
use std::fs;
use std::io::IsTerminal;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::discover;

/// A merged configuration.
#[derive(Clone, Debug, Default)]
pub struct Config {
    values: BTreeMap<String, String>,
}

impl Config {
    /// Loads the global file and, when `repo` is given, the local one.
    pub fn load(repo: Option<&Path>) -> Result<Self> {
        let mut values = BTreeMap::new();
        if let Some(path) = global_path() {
            values.extend(read_file(&path)?);
        }
        if let Some(root) = repo {
            values.extend(read_file(&local_path(root))?);
        }
        Ok(Self { values })
    }

    /// Loads only the global file.
    pub fn load_global() -> Result<Self> {
        let mut values = BTreeMap::new();
        if let Some(path) = global_path() {
            values.extend(read_file(&path)?);
        }
        Ok(Self { values })
    }

    /// Returns a value.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// Returns every pair, sorted by key.
    pub fn entries(&self) -> impl Iterator<Item = (&String, &String)> {
        self.values.iter()
    }
}

/// The global configuration path, when a home directory exists.
#[must_use]
pub fn global_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("etymon").join("config"))
}

/// The local configuration path.
#[must_use]
pub fn local_path(root: &Path) -> PathBuf {
    root.join(".etymon").join("config")
}

fn read_file(path: &Path) -> Result<BTreeMap<String, String>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error).with_context(|| format!("read {}", path.display())),
    };
    parse(&text).with_context(|| format!("parse {}", path.display()))
}

fn parse(text: &str) -> Result<BTreeMap<String, String>> {
    let mut values = BTreeMap::new();
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            bail!("line {} is not `key = value`", number + 1);
        };
        let key = key.trim();
        let value = value.trim();
        if key.is_empty() {
            bail!("line {} has an empty key", number + 1);
        }
        values.insert(key.to_string(), value.to_string());
    }
    Ok(values)
}

/// Writes or removes one key. `global` selects the global file; otherwise `repo`
/// names the repository root.
pub fn write(global: bool, repo: Option<&Path>, key: &str, value: Option<&str>) -> Result<()> {
    validate_key(key)?;
    let path = if global {
        global_path().context("no home directory for a global config")?
    } else {
        local_path(repo.context("not in a repository")?)
    };
    let mut values = read_file(&path)?;
    match value {
        Some(value) => {
            validate_value(value)?;
            values.insert(key.to_string(), value.to_string());
        }
        None => {
            values.remove(key);
        }
    }
    let mut text = String::new();
    for (key, value) in &values {
        text.push_str(key);
        text.push_str(" = ");
        text.push_str(value);
        text.push('\n');
    }
    etymon_storage::atomic_write(&path, text.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn validate_key(key: &str) -> Result<()> {
    if key.is_empty() || key.contains([' ', '\t', '=', '\n', '\r']) {
        bail!("invalid config key {key:?}");
    }
    Ok(())
}

fn validate_value(value: &str) -> Result<()> {
    if value.contains(['\n', '\r']) {
        bail!("a config value cannot contain a newline");
    }
    Ok(())
}

/// Expands `alias.<name>` in the first argument position.
///
/// The value is split on whitespace; quoting is not interpreted. This runs
/// before clap, so an alias can name a command or a command plus flags.
#[must_use]
pub fn expand_alias(mut args: Vec<String>) -> Vec<String> {
    if args.len() < 2 {
        return args;
    }
    let repo = discover().ok().map(|repo| repo.root().to_path_buf());
    let Ok(config) = Config::load(repo.as_deref()) else {
        return args;
    };
    let key = format!("alias.{}", args[1]);
    let Some(value) = config.get(&key) else {
        return args;
    };
    let replacement: Vec<String> = value.split_whitespace().map(str::to_string).collect();
    if replacement.is_empty() {
        return args;
    }
    let tail = args.split_off(2);
    args.truncate(1);
    args.extend(replacement);
    args.extend(tail);
    args
}

/// Returns the configured editor, or the environment's, or `vi`.
#[must_use]
pub fn editor(config: &Config) -> String {
    config
        .get("core.editor")
        .map(str::to_string)
        .or_else(|| std::env::var("ETYMON_EDITOR").ok())
        .or_else(|| std::env::var("VISUAL").ok())
        .or_else(|| std::env::var("EDITOR").ok())
        .unwrap_or_else(|| "vi".to_string())
}

/// Returns the commit message: the given one, or what the editor writes.
///
/// The template goes to `path` (`.etymon/COMMIT_EDITMSG`), so the `commit-msg`
/// hook and a person see the same file. Lines starting with `#` are dropped.
pub fn resolve_message(
    message: Option<&str>,
    initial: &str,
    path: &Path,
    config: &Config,
) -> Result<String> {
    if let Some(message) = message {
        return Ok(message.to_string());
    }
    let mut template = String::from(initial);
    if !template.is_empty() && !template.ends_with('\n') {
        template.push('\n');
    }
    template
        .push_str("\n# Please enter the commit message. Lines starting with '#' are ignored.\n");
    etymon_storage::atomic_write(path, template.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    let editor = editor(config);
    let status = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("{editor} \"$1\""))
        .arg("etymon-editor")
        .arg(path)
        .status()
        .with_context(|| format!("run editor {editor}"))?;
    if !status.success() {
        bail!("editor exited with {status}");
    }
    let text = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    let message: String = text
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    let message = message.trim().to_string();
    if message.is_empty() {
        bail!("empty commit message");
    }
    Ok(message)
}

/// Returns true when output should carry ANSI colours.
#[must_use]
pub fn color_enabled(config: &Config) -> bool {
    match config.get("color.ui").unwrap_or("auto") {
        "always" | "true" | "yes" => true,
        "never" | "false" | "no" => false,
        _ => {
            std::env::var_os("NO_COLOR").is_none()
                && std::env::var_os("TERM").is_some_and(|term| term != "dumb")
                && std::io::stdout().is_terminal()
        }
    }
}

/// Wraps `text` in an ANSI colour when `enabled`.
#[must_use]
pub fn paint(enabled: bool, code: &str, text: &str) -> String {
    if enabled {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.to_string()
    }
}

/// The local UTC offset as `+HHMM`/`-HHMM`.
#[must_use]
#[allow(unsafe_code)]
pub fn local_offset() -> String {
    // SAFETY: `time` and `localtime_r` write into a `tm` we own; the pointer is
    // valid for the duration of the call.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&now, &mut tm).is_null() {
            return "+0000".to_string();
        }
        let offset = tm.tm_gmtoff;
        let sign = if offset < 0 { '-' } else { '+' };
        let minutes = offset.abs() / 60;
        format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
    }
}

/// Reads, lists, sets or removes configuration keys.
pub fn run(
    global: bool,
    list: bool,
    unset: bool,
    key: Option<&str>,
    value: Option<&str>,
    json_output: bool,
) -> Result<()> {
    let repo = if global { None } else { Some(discover()?) };
    let root = repo.as_ref().map(|repo| repo.root());
    let config = if global {
        Config::load_global()?
    } else {
        Config::load(root)?
    };

    if list || (key.is_none() && value.is_none() && !unset) {
        if json_output {
            let entries: BTreeMap<&String, &String> = config.entries().collect();
            crate::json::emit(&crate::json::value(
                "config",
                serde_json::json!({ "entries": entries }),
            ))?;
        } else {
            for (key, value) in config.entries() {
                println!("{key} = {value}");
            }
        }
        return Ok(());
    }

    let key = key.context("a key is required")?;
    match (value, unset) {
        (Some(_), true) => bail!("--unset takes no value"),
        (Some(value), false) => {
            write(global, root, key, Some(value))?;
            if json_output {
                crate::json::emit(&crate::json::value(
                    "config",
                    serde_json::json!({ "key": key, "value": value }),
                ))?;
            }
        }
        (None, true) => {
            write(global, root, key, None)?;
            if json_output {
                crate::json::emit(&crate::json::value(
                    "config",
                    serde_json::json!({ "key": key, "unset": true }),
                ))?;
            }
        }
        (None, false) => match config.get(key) {
            Some(value) => {
                if json_output {
                    crate::json::emit(&crate::json::value(
                        "config",
                        serde_json::json!({ "key": key, "value": value }),
                    ))?;
                } else {
                    println!("{value}");
                }
            }
            None => bail!("no such key: {key}"),
        },
    }
    Ok(())
}
