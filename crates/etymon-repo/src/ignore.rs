//! `.etyignore` and `.gitignore` patterns.
//!
//! `.etyignore` is the primary name; `.etymonignore` remains a legacy fallback.
//! A root `.etyignore`/legacy file wins over a root `.gitignore`, and a nested
//! `.etyignore` wins over a nested `.gitignore` in the same directory.
//! Git's global excludes file, `.git/info/exclude` and the root `.gitignore`
//! are read as fallback root sources, lowest priority first.
//!
//! The syntax follows Git's ignore files closely enough for the common cases:
//! comments, negation, a trailing slash for directories, a leading slash to
//! anchor, and `*`, `?`, `[]` and `**` inside a component. A pattern without a
//! slash matches at any depth; a pattern with a slash is relative to the
//! directory holding the ignore file.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::{IGNORE_FILE, LEGACY_IGNORE_FILE};

/// A parsed ignore tree.
#[derive(Clone, Debug, Default)]
pub struct Ignore {
    root: Option<PathBuf>,
    root_files: Vec<IgnoreFile>,
    cache: Arc<Mutex<HashMap<Vec<u8>, IgnoreFile>>>,
}

#[derive(Clone, Debug)]
struct IgnoreFile {
    base: Vec<u8>,
    patterns: Vec<Pattern>,
}

#[derive(Clone, Debug)]
struct Pattern {
    negated: bool,
    dir_only: bool,
    anchored: bool,
    parts: Vec<Vec<u8>>,
}

impl Ignore {
    /// Parses the text of a root ignore file.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        Self::parse_at(b"", text)
    }

    /// Parses the text of an ignore file rooted at `base`.
    #[must_use]
    pub fn parse_at(base: &[u8], text: &str) -> Self {
        Self {
            root: None,
            root_files: vec![IgnoreFile::parse(base, text)],
            cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Loads the root ignore sources and reads nested files on demand.
    ///
    /// The root order is `.git/info/exclude`, then `.etyignore` (or the legacy
    /// `.etymonignore`), then `.gitignore` only when neither Etymon name exists.
    /// Nested directories use the same Etymon-first order.
    pub fn load(root: &Path) -> io::Result<Self> {
        let mut root_files = Vec::new();
        let git_dir = resolve_git_dir(root);
        if git_dir.is_some()
            && let Some(path) = global_excludes_file(git_dir.as_deref())
            && let Some(file) = read_ignore_file(&path, b"")?
        {
            root_files.push(file);
        }
        if let Some(git_dir) = &git_dir
            && let Some(file) = read_ignore_file(&git_dir.join("info").join("exclude"), b"")?
        {
            root_files.push(file);
        }
        if let Some(file) = read_first(root, b"", &[IGNORE_FILE, LEGACY_IGNORE_FILE, ".gitignore"])?
        {
            root_files.push(file);
        }
        Ok(Self {
            root: Some(root.to_path_buf()),
            root_files,
            cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    /// Returns true when no pattern was parsed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.root.is_none() && self.root_files.iter().all(|file| file.patterns.is_empty())
    }

    /// Returns true when `path` is ignored. `is_dir` selects directory-only
    /// patterns.
    #[must_use]
    pub fn matches(&self, path: &[u8], is_dir: bool) -> bool {
        let mut ignored = false;
        for file in &self.root_files {
            file.apply(path, is_dir, &mut ignored);
        }
        let Some(root) = &self.root else {
            return ignored;
        };
        let parts: Vec<&[u8]> = path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty())
            .collect();
        let mut base = Vec::new();
        for part in parts.iter().take(parts.len().saturating_sub(1)) {
            if !base.is_empty() {
                base.push(b'/');
            }
            base.extend_from_slice(part);
            let file = self.load_dir(root, &base);
            file.apply(path, is_dir, &mut ignored);
        }
        ignored
    }

    /// Returns true when `path` or one of its parent directories is ignored.
    ///
    /// A walk skips an ignored directory before it reaches the children, but the
    /// watcher path starts from a list of files and needs the ancestor check.
    #[must_use]
    pub fn ignores_path(&self, path: &[u8]) -> bool {
        let parts: Vec<&[u8]> = path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty())
            .collect();
        let mut prefix = Vec::new();
        for (index, part) in parts.iter().enumerate() {
            if !prefix.is_empty() {
                prefix.push(b'/');
            }
            prefix.extend_from_slice(part);
            let is_dir = index + 1 < parts.len();
            if self.matches(&prefix, is_dir) {
                return true;
            }
        }
        false
    }

    fn load_dir(&self, root: &Path, base: &[u8]) -> IgnoreFile {
        let mut cache = self
            .cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(file) = cache.get(base) {
            return file.clone();
        }
        let file = read_first(root, base, &[IGNORE_FILE, LEGACY_IGNORE_FILE, ".gitignore"])
            .ok()
            .flatten()
            .unwrap_or_else(|| IgnoreFile {
                base: base.to_vec(),
                patterns: Vec::new(),
            });
        cache.insert(base.to_vec(), file.clone());
        file
    }
}

fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let dot_git = root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = fs::read_to_string(&dot_git).ok()?;
    let path = text
        .lines()
        .find_map(|line| line.strip_prefix("gitdir:").map(str::trim))?;
    let path = Path::new(path);
    Some(if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    })
}

fn global_excludes_file(git_dir: Option<&Path>) -> Option<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut files = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
        files.push(PathBuf::from(xdg).join("git").join("config"));
    } else if let Some(home) = &home {
        files.push(home.join(".config").join("git").join("config"));
    }
    if let Some(home) = &home {
        files.push(home.join(".gitconfig"));
    }
    if let Some(git_dir) = git_dir {
        files.push(git_dir.join("config"));
    }
    let mut result = None;
    for path in files {
        if let Some(value) = core_excludes_file(&path) {
            result = Some(expand_tilde(&value, home.as_deref()));
        }
    }
    result
}

fn core_excludes_file(path: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(path).ok()?;
    let mut in_core = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(section) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            in_core = section.trim().eq_ignore_ascii_case("core");
            continue;
        }
        if !in_core {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("excludesfile") {
            return Some(PathBuf::from(value.trim().trim_matches('"')));
        }
    }
    None
}

fn expand_tilde(path: &Path, home: Option<&Path>) -> PathBuf {
    let Some(home) = home else {
        return path.to_path_buf();
    };
    match path.strip_prefix("~") {
        Ok(rest) => home.join(rest),
        Err(_) => path.to_path_buf(),
    }
}

fn read_ignore_file(path: &Path, base: &[u8]) -> io::Result<Option<IgnoreFile>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(IgnoreFile::parse(
            base,
            &String::from_utf8_lossy(&bytes),
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

impl IgnoreFile {
    fn parse(base: &[u8], text: &str) -> Self {
        let mut patterns = Vec::new();
        for line in text.lines() {
            let line = trim_trailing_spaces(line.trim_end_matches('\r'));
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let mut raw = line;
            let negated = raw.starts_with('!');
            if negated {
                raw = &raw[1..];
            }
            let dir_only = raw.ends_with('/');
            let raw = raw.trim_end_matches('/');
            let anchored = raw.starts_with('/') || raw.contains('/');
            let raw = raw.trim_start_matches('/');
            let parts: Vec<Vec<u8>> = raw
                .split('/')
                .filter(|part| !part.is_empty())
                .map(|part| part.as_bytes().to_vec())
                .collect();
            if parts.is_empty() {
                continue;
            }
            patterns.push(Pattern {
                negated,
                dir_only,
                anchored,
                parts,
            });
        }
        Self {
            base: base.to_vec(),
            patterns,
        }
    }

    fn apply(&self, path: &[u8], is_dir: bool, ignored: &mut bool) {
        let Some(relative) = relative(path, &self.base) else {
            return;
        };
        if relative.is_empty() {
            return;
        }
        for pattern in &self.patterns {
            if pattern.dir_only && !is_dir {
                continue;
            }
            if pattern.matches(relative) {
                *ignored = !pattern.negated;
            }
        }
    }
}

fn trim_trailing_spaces(line: &str) -> &str {
    let bytes = line.as_bytes();
    let mut end = bytes.len();
    while end > 0 && bytes[end - 1] == b' ' {
        let mut backslashes = 0;
        let mut index = end - 1;
        while index > 0 && bytes[index - 1] == b'\\' {
            backslashes += 1;
            index -= 1;
        }
        if backslashes % 2 == 1 {
            break;
        }
        end -= 1;
    }
    &line[..end]
}

fn relative<'a>(path: &'a [u8], base: &[u8]) -> Option<&'a [u8]> {
    if base.is_empty() {
        return Some(path);
    }
    if path.len() <= base.len() || !path.starts_with(base) || path[base.len()] != b'/' {
        return None;
    }
    Some(&path[base.len() + 1..])
}

fn read_first(root: &Path, base: &[u8], names: &[&str]) -> io::Result<Option<IgnoreFile>> {
    let dir = path_for(root, base);
    for name in names {
        match fs::read(dir.join(name)) {
            Ok(bytes) => {
                return Ok(Some(IgnoreFile::parse(
                    base,
                    &String::from_utf8_lossy(&bytes),
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        }
    }
    Ok(None)
}

fn path_for(root: &Path, base: &[u8]) -> PathBuf {
    let mut path = root.to_path_buf();
    for part in base
        .split(|&byte| byte == b'/')
        .filter(|part| !part.is_empty())
    {
        path.push(OsStr::from_bytes(part));
    }
    path
}

impl Pattern {
    fn matches(&self, path: &[u8]) -> bool {
        let path: Vec<&[u8]> = path
            .split(|&byte| byte == b'/')
            .filter(|part| !part.is_empty())
            .collect();
        if self.anchored {
            match_parts(&self.parts, &path)
        } else {
            (0..=path.len()).any(|start| match_parts(&self.parts, &path[start..]))
        }
    }
}

fn match_parts(pattern: &[Vec<u8>], path: &[&[u8]]) -> bool {
    let Some((first, rest)) = pattern.split_first() else {
        return path.is_empty();
    };
    if first == b"**" {
        return match_parts(rest, path) || (!path.is_empty() && match_parts(pattern, &path[1..]));
    }
    let Some((part, tail)) = path.split_first() else {
        return false;
    };
    glob(first, part) && match_parts(rest, tail)
}

fn glob(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0, 0);
    let (mut star, mut mark) = (None, 0);
    while t < text.len() {
        if p < pattern.len() {
            match pattern[p] {
                b'?' => {
                    p += 1;
                    t += 1;
                    continue;
                }
                b'*' => {
                    star = Some(p);
                    mark = t;
                    p += 1;
                    continue;
                }
                b'[' => {
                    if let Some((true, next)) = class(pattern, p, text[t]) {
                        p = next;
                        t += 1;
                        continue;
                    }
                }
                b'\\' if p + 1 < pattern.len() => {
                    if pattern[p + 1] == text[t] {
                        p += 2;
                        t += 1;
                        continue;
                    }
                }
                byte if byte == text[t] => {
                    p += 1;
                    t += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(position) = star {
            p = position + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

/// Matches a bracket expression starting at `start`, returning whether `ch`
/// matched and where the expression ends.
fn class(pattern: &[u8], start: usize, ch: u8) -> Option<(bool, usize)> {
    let mut index = start + 1;
    let negated = index < pattern.len() && (pattern[index] == b'!' || pattern[index] == b'^');
    if negated {
        index += 1;
    }
    let mut matched = false;
    let mut first = true;
    while index < pattern.len() {
        if pattern[index] == b']' && !first {
            return Some((matched != negated, index + 1));
        }
        first = false;
        let low = pattern[index];
        if index + 2 < pattern.len() && pattern[index + 1] == b'-' && pattern[index + 2] != b']' {
            let high = pattern[index + 2];
            if low <= ch && ch <= high {
                matched = true;
            }
            index += 3;
        } else {
            matched |= low == ch;
            index += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Ignore, core_excludes_file, global_excludes_file};

    #[test]
    fn a_directory_pattern_ignores_its_children() {
        let ignore = Ignore::parse("target/\nnode_modules/\n");
        assert!(ignore.matches(b"target", true));
        assert!(ignore.ignores_path(b"target/debug/app"));
        assert!(ignore.ignores_path(b"src/node_modules/pkg/index.js"));
        assert!(!ignore.ignores_path(b"src/main.rs"));
    }

    #[test]
    fn a_bare_name_matches_at_any_depth() {
        let ignore = Ignore::parse("*.log\n");
        assert!(ignore.ignores_path(b"build.log"));
        assert!(ignore.ignores_path(b"logs/build.log"));
        assert!(!ignore.ignores_path(b"logs/build.txt"));
    }

    #[test]
    fn a_leading_slash_anchors() {
        let ignore = Ignore::parse("/build/\n");
        assert!(ignore.ignores_path(b"build/out"));
        assert!(!ignore.ignores_path(b"src/build/out"));
    }

    #[test]
    fn a_double_star_spans_directories() {
        let ignore = Ignore::parse("**/generated/**\n");
        assert!(ignore.ignores_path(b"src/generated/model.rs"));
        assert!(ignore.ignores_path(b"generated/model.rs"));
        assert!(!ignore.ignores_path(b"src/model.rs"));
    }

    #[test]
    fn a_negation_re_includes_a_later_path() {
        let ignore = Ignore::parse("*.log\n!keep.log\n");
        assert!(ignore.ignores_path(b"build.log"));
        assert!(!ignore.ignores_path(b"keep.log"));
    }

    #[test]
    fn a_question_mark_and_a_class_match_one_byte() {
        let ignore = Ignore::parse("file?.txt\n[abc].rs\n");
        assert!(ignore.ignores_path(b"file1.txt"));
        assert!(!ignore.ignores_path(b"file12.txt"));
        assert!(ignore.ignores_path(b"a.rs"));
        assert!(!ignore.ignores_path(b"d.rs"));
    }

    #[test]
    fn a_nested_file_is_relative_to_its_directory() {
        let ignore = Ignore::parse_at(b"src", "*.log\n/build/\n");
        assert!(ignore.ignores_path(b"src/app.log"));
        assert!(ignore.ignores_path(b"src/sub/app.log"));
        assert!(ignore.ignores_path(b"src/build/out"));
        assert!(!ignore.ignores_path(b"build/out"));
        assert!(!ignore.ignores_path(b"src/other.txt"));
    }

    #[test]
    fn a_root_etyignore_wins_over_a_root_gitignore() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(temp.path().join(".etyignore"), "target/\n").expect("etyignore");
        fs::write(temp.path().join(".gitignore"), "*.log\n").expect("gitignore");
        let ignore = Ignore::load(temp.path()).expect("load");
        assert!(ignore.ignores_path(b"target/out"));
        assert!(!ignore.ignores_path(b"app.log"));
    }

    #[test]
    fn git_info_exclude_is_a_low_priority_root_source() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(temp.path().join(".git/info")).expect("mkdir");
        fs::write(temp.path().join(".git/info/exclude"), "secret/\n").expect("exclude");
        let ignore = Ignore::load(temp.path()).expect("load");
        assert!(ignore.ignores_path(b"secret/key"));
    }

    #[test]
    fn a_gitfile_resolves_the_info_exclude_directory() {
        let temp = tempfile::tempdir().expect("tempdir");
        let git_dir = temp.path().join("worktrees/one");
        fs::create_dir_all(git_dir.join("info")).expect("mkdir");
        fs::write(git_dir.join("info/exclude"), "secret/\n").expect("exclude");
        fs::write(
            temp.path().join(".git"),
            format!("gitdir: {}\n", git_dir.display()),
        )
        .expect("gitfile");
        let ignore = Ignore::load(temp.path()).expect("load");
        assert!(ignore.ignores_path(b"secret/key"));
    }

    #[test]
    fn core_excludes_file_reads_a_quoted_value() {
        let temp = tempfile::tempdir().expect("tempdir");
        let config = temp.path().join("config");
        fs::write(
            &config,
            "[core]\n    excludesFile = \"/tmp/global-ignore\"\n",
        )
        .expect("config");
        assert_eq!(
            core_excludes_file(&config),
            Some(std::path::PathBuf::from("/tmp/global-ignore"))
        );
    }

    #[test]
    fn local_core_config_can_name_the_global_excludes_file() {
        let temp = tempfile::tempdir().expect("tempdir");
        let git_dir = temp.path().join(".git");
        fs::create_dir_all(&git_dir).expect("mkdir");
        fs::write(
            git_dir.join("config"),
            "[core]\n\texcludesFile = /tmp/local-ignore\n",
        )
        .expect("config");
        assert_eq!(
            global_excludes_file(Some(&git_dir)),
            Some(std::path::PathBuf::from("/tmp/local-ignore"))
        );
    }

    #[test]
    fn a_nested_etyignore_wins_over_a_nested_gitignore() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::create_dir_all(temp.path().join("src")).expect("mkdir");
        fs::write(temp.path().join("src/.etyignore"), "*.tmp\n").expect("etyignore");
        fs::write(temp.path().join("src/.gitignore"), "*.log\n").expect("gitignore");
        let ignore = Ignore::load(temp.path()).expect("load");
        assert!(ignore.ignores_path(b"src/debug.tmp"));
        assert!(!ignore.ignores_path(b"src/debug.log"));
    }

    #[test]
    fn trailing_spaces_are_ignored_unless_escaped() {
        let ignore = Ignore::parse("build   \nname\\ \n");
        assert!(ignore.ignores_path(b"build"));
        assert!(ignore.ignores_path(b"name "));
        assert!(!ignore.ignores_path(b"name"));
    }

    #[test]
    fn escaped_hash_and_bang_are_literal() {
        let ignore = Ignore::parse("\\#literal\n\\!literal\n");
        assert!(ignore.ignores_path(b"#literal"));
        assert!(ignore.ignores_path(b"!literal"));
    }

    #[test]
    fn gitignore_is_a_fallback_and_nested_files_apply() {
        let temp = tempfile::tempdir().expect("tempdir");
        fs::write(temp.path().join(".gitignore"), "target/\n").expect("gitignore");
        fs::create_dir_all(temp.path().join("src")).expect("mkdir");
        fs::write(temp.path().join("src/.gitignore"), "*.log\n").expect("nested gitignore");
        let ignore = Ignore::load(temp.path()).expect("load");
        assert!(ignore.ignores_path(b"target/out"));
        assert!(ignore.ignores_path(b"src/app.log"));
        assert!(!ignore.ignores_path(b"src/app.rs"));
    }
}
