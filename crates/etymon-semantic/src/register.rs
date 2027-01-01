//! The grammars Etymon does not compile in.
//!
//! Thirty-one grammars are compiled in and `crate::tree::LANGUAGES` says so. This
//! module is the other half: what a repository might hold and no compiled-in grammar
//! reads, with the crate, the version seen on crates.io and what adding one would
//! take.
//!
//! `docs/grammars.toml` is the source of truth. `docs/GRAMMARS.md` is rendered from
//! it, and `etymon languages` reads it, so there is one copy of the facts. The file is
//! compiled in, which is why moving it breaks the build rather than the answer.

use serde::Deserialize;

use crate::Error;

/// The register, as published in this repository.
pub const REGISTER: &str = include_str!("../../../docs/grammars.toml");

/// Every grammar that is not compiled in.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    /// The date the versions and licences were last read from crates.io.
    pub checked: String,
    /// One entry per language.
    #[serde(default, rename = "grammar")]
    pub grammars: Vec<Grammar>,
}

/// One language that is not compiled in.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grammar {
    /// The language, as a reader would name it.
    pub language: String,
    /// The crate that would carry it, absent when nothing is published.
    #[serde(rename = "crate")]
    pub crate_name: Option<String>,
    /// The version seen at `Register::checked`.
    pub version: Option<String>,
    /// The licence the crate declares.
    pub licence: Option<String>,
    /// The extensions and file names it would claim.
    pub extensions: Vec<String>,
    /// Whether the crate ships `queries/tags.scm`.
    #[serde(default)]
    pub tags: bool,
    /// Whether the crate declares `tree-sitter-language`, so tree-sitter 0.25 takes it.
    #[serde(default)]
    pub links: bool,
    /// Whether the language has declarations to index at all.
    #[serde(default = "indexed")]
    pub symbols: bool,
    /// What a reader has to know that the fields above do not say.
    pub note: Option<String>,
}

fn indexed() -> bool {
    true
}

/// What adding one would take.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Readiness {
    /// Add the dependency and a `Language` value; nothing else to write.
    Ready,
    /// The crate ships no tags, so its declarations would be written by hand.
    Declarations,
    /// The crate does not declare `tree-sitter-language`: check it, or fork it.
    LinkToCheck,
    /// Parsed with nothing to index: a cache entry, not a symbol.
    Data,
    /// Nothing published at the check.
    NoCrate,
}

impl Readiness {
    /// The five kinds, in the order a reader should read them.
    pub const ALL: [Self; 5] = [
        Self::Ready,
        Self::Declarations,
        Self::LinkToCheck,
        Self::Data,
        Self::NoCrate,
    ];

    /// The heading this kind gets in `docs/GRAMMARS.md`.
    #[must_use]
    pub fn heading(self) -> &'static str {
        match self {
            Self::Ready => "Addable as they stand",
            Self::Declarations => "Declarations written by hand",
            Self::LinkToCheck => "Check the link to tree-sitter 0.25 first",
            Self::Data => "Data and configuration: parsed, nothing to index",
            Self::NoCrate => "No crate at all",
        }
    }

    /// One sentence on what the group means.
    #[must_use]
    pub fn what(self) -> &'static str {
        match self {
            Self::Ready => {
                "These ship `queries/tags.scm` and link against `tree-sitter-language`, so adding one is a dependency, a `Language` value and a row in `docs/LANGUAGES.md`."
            }
            Self::Declarations => {
                "No `queries/tags.scm` in the crate and none in its repository either — every one of these was checked — so the query is written here, from `node-types.json`. WGSL took four lines; the work is finding the declaration nodes, not the syntax."
            }
            Self::LinkToCheck => {
                "These do not declare `tree-sitter-language` in their manifest. Some still expose `LANGUAGE` and only pin an old tree-sitter for their own tests; others really pin 0.20 to 0.22, and then no amount of Cargo patching will make the types meet — that is a fork, or a wait."
            }
            Self::Data => {
                "No declarations, so no symbols and no lineage. Registering one only buys a cache entry and a parse that fails on a malformed file; only the link matters."
            }
            Self::NoCrate => {
                "The homepage lists these as bindings, and nobody has published a grammar under any name, fork or repackaging. One of them is a dialect a grammar in this list already reads; the others would need a grammar written, not a dependency added."
            }
        }
    }

    /// The name `--json` uses.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Declarations => "declarations",
            Self::LinkToCheck => "link-to-check",
            Self::Data => "data",
            Self::NoCrate => "no-crate",
        }
    }
}

impl Grammar {
    /// What adding this one would take.
    #[must_use]
    pub fn readiness(&self) -> Readiness {
        if self.crate_name.is_none() {
            Readiness::NoCrate
        } else if !self.symbols {
            Readiness::Data
        } else if !self.links {
            Readiness::LinkToCheck
        } else if self.tags {
            Readiness::Ready
        } else {
            Readiness::Declarations
        }
    }

    /// The crate, or the fact that there is none.
    #[must_use]
    pub fn crate_name(&self) -> Option<&str> {
        self.crate_name.as_deref()
    }

    /// The extensions and file names, as one comma-separated string.
    #[must_use]
    pub fn extensions_list(&self) -> String {
        self.extensions.join(", ")
    }

    /// Whether this entry claims `extension`, ignoring case.
    #[must_use]
    pub fn claims(&self, extension: &str) -> bool {
        self.extensions
            .iter()
            .any(|claimed| claimed.eq_ignore_ascii_case(extension))
    }
}

impl Register {
    /// Reads a register.
    ///
    /// # Errors
    ///
    /// Fails when the document is not the expected shape, and when it names the same
    /// language or crate twice, or a crate without its version and licence.
    pub fn parse(text: &str) -> Result<Self, Error> {
        let register: Self =
            toml::from_str(text).map_err(|error| Error::Register(error.to_string()))?;
        register.validate()?;
        Ok(register)
    }

    /// Reads the register this build was compiled with.
    ///
    /// # Errors
    ///
    /// As [`Self::parse`]; a broken register is a broken build.
    pub fn builtin() -> Result<Self, Error> {
        Self::parse(REGISTER)
    }

    fn validate(&self) -> Result<(), Error> {
        for (index, grammar) in self.grammars.iter().enumerate() {
            if grammar.language.trim().is_empty() {
                return Err(Error::Register(format!("entry {index} has no language")));
            }
            if grammar.extensions.is_empty() {
                return Err(Error::Register(format!(
                    "{} claims no extension",
                    grammar.language
                )));
            }
            if let Some(name) = grammar.crate_name.as_deref() {
                let shaped = name.strip_prefix("tree-sitter-").is_some_and(|rest| {
                    !rest.is_empty()
                        && rest
                            .chars()
                            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
                });
                if !shaped {
                    return Err(Error::Register(format!(
                        "{name} is not shaped like a grammar crate"
                    )));
                }
                if grammar.version.is_none() || grammar.licence.is_none() {
                    return Err(Error::Register(format!(
                        "{name} needs a version and a licence"
                    )));
                }
            }
            for other in self.grammars.iter().skip(index + 1) {
                if grammar.language == other.language {
                    return Err(Error::Register(format!(
                        "{} is named twice",
                        grammar.language
                    )));
                }
                if grammar.crate_name.is_some() && grammar.crate_name == other.crate_name {
                    return Err(Error::Register(format!(
                        "{} is named twice ({} and {})",
                        grammar.crate_name.as_deref().unwrap_or_default(),
                        grammar.language,
                        other.language
                    )));
                }
            }
        }
        Ok(())
    }

    /// The entries of one kind, by language.
    #[must_use]
    pub fn group(&self, readiness: Readiness) -> Vec<&Grammar> {
        let mut found: Vec<&Grammar> = self
            .grammars
            .iter()
            .filter(|grammar| grammar.readiness() == readiness)
            .collect();
        found.sort_by_key(|grammar| grammar.language.to_lowercase());
        found
    }

    /// How many entries are of one kind.
    #[must_use]
    pub fn count(&self, readiness: Readiness) -> usize {
        self.grammars
            .iter()
            .filter(|grammar| grammar.readiness() == readiness)
            .count()
    }

    /// The entry that would read a path with this extension, if one is registered.
    ///
    /// The extension is taken case-insensitively, so `.R` and `.r` agree.
    #[must_use]
    pub fn for_extension(&self, extension: &str) -> Option<&Grammar> {
        let extension = extension.strip_prefix('.').unwrap_or(extension);
        self.grammars
            .iter()
            .find(|grammar| grammar.claims(extension))
    }
}
