//! `.etyignore` patterns.
//!
//! `.etymonignore` is still read as a legacy name when `.etyignore` is absent.
//!
//! The syntax follows Git's ignore files closely enough for the common cases:
//! comments, negation, a trailing slash for directories, a leading slash to
//! anchor, and `*`, `?`, `[]` and `**` inside a component. A pattern without a
//! slash matches at any depth; a pattern with a slash is relative to the
//! repository root.

/// A parsed ignore file.
#[derive(Clone, Debug, Default)]
pub struct Ignore {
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
    /// Parses the text of an ignore file.
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut patterns = Vec::new();
        for line in text.lines() {
            let line = line.trim_end_matches('\r');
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
        Self { patterns }
    }

    /// Returns true when no pattern was parsed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Returns true when `path` is ignored. `is_dir` selects directory-only
    /// patterns.
    #[must_use]
    pub fn matches(&self, path: &[u8], is_dir: bool) -> bool {
        let mut ignored = false;
        for pattern in &self.patterns {
            if pattern.dir_only && !is_dir {
                continue;
            }
            if pattern.matches(path) {
                ignored = !pattern.negated;
            }
        }
        ignored
    }

    /// Returns true when `path` or one of its parent directories is ignored.
    ///
    /// A walk skips an ignored directory before it reaches the children, but the
    /// watcher path starts from a list of files and needs the ancestor check.
    #[must_use]
    pub fn ignores_path(&self, path: &[u8]) -> bool {
        if self.patterns.is_empty() {
            return false;
        }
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
    use super::Ignore;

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
}
