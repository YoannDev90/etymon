//! What a symbol is, and how a set of them is written down.

use etymon_core::header::HeaderBlock;

use crate::Error;

/// What kind of thing a symbol names.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// A free function.
    Function,
    /// A function inside an `impl`.
    Method,
    /// A struct.
    Struct,
    /// An enum.
    Enum,
    /// A union.
    Union,
    /// A trait.
    Trait,
    /// An `impl` block.
    Impl,
    /// A module.
    Module,
    /// A constant.
    Constant,
    /// A static.
    Static,
    /// A type alias.
    Type,
    /// A macro.
    Macro,
}

impl Kind {
    /// The name used on disk.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Union => "union",
            Self::Trait => "trait",
            Self::Impl => "impl",
            Self::Module => "module",
            Self::Constant => "constant",
            Self::Static => "static",
            Self::Type => "type",
            Self::Macro => "macro",
        }
    }

    /// Reads a name written by [`Kind::as_str`].
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        Some(match raw {
            "function" => Self::Function,
            "method" => Self::Method,
            "struct" => Self::Struct,
            "enum" => Self::Enum,
            "union" => Self::Union,
            "trait" => Self::Trait,
            "impl" => Self::Impl,
            "module" => Self::Module,
            "constant" => Self::Constant,
            "static" => Self::Static,
            "type" => Self::Type,
            "macro" => Self::Macro,
            _ => return None,
        })
    }
}

/// One symbol, with the fingerprint that survives a move.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Symbol {
    /// What it is.
    pub kind: Kind,
    /// Name, qualified by its enclosing impl or module: `Parser::parse`.
    pub name: String,
    /// First line, one-based.
    pub start_line: usize,
    /// Last line, one-based.
    pub end_line: usize,
    /// Hash of the tokens, with the name left out so that a rename is visible as
    /// a rename rather than as a removal and an addition.
    pub fingerprint: [u8; 32],
    /// Smallest token hashes, for comparing a symbol with one that is not
    /// identical to it.
    pub sketch: Vec<u64>,
    /// The declaration prefix before the body, with comments dropped, whitespace
    /// normalized, and the symbol's own name replaced by `$`.
    pub signature: String,
}

impl Symbol {
    /// Builds a symbol from what an extractor found.
    #[must_use]
    pub fn new(
        kind: Kind,
        name: String,
        start_line: usize,
        end_line: usize,
        fingerprint: [u8; 32],
        sketch: Vec<u64>,
        signature: String,
    ) -> Self {
        Self {
            kind,
            name,
            start_line,
            end_line,
            fingerprint,
            sketch,
            signature,
        }
    }

    /// The fingerprint, as lowercase hex.
    #[must_use]
    pub fn fingerprint_hex(&self) -> String {
        self.fingerprint
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }
}

/// A call from one symbol to another.
///
/// Only calls that can be resolved inside their own file are kept. A name that
/// might come from anywhere is not a link, it is a guess.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    /// Qualified name of the caller.
    pub from: String,
    /// Qualified name of the callee.
    pub to: String,
    /// Line of the call.
    pub line: usize,
}

/// A name brought into scope by a `use` declaration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Import {
    /// Name it is visible under.
    pub local: String,
    /// Path as written, such as `crate::parse::tokenize`.
    pub path: String,
}

/// A call that this file cannot resolve on its own.
///
/// Kept so that a repository-wide pass can try: a name imported from another
/// module is not resolvable from one blob, and guessing is worse than waiting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// Qualified name of the caller.
    pub from: String,
    /// Name as written at the call site.
    pub name: String,
    /// Line of the call.
    pub line: usize,
}

/// Everything one extractor found in one blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Extract {
    /// Language the symbols were read from.
    pub language: String,
    /// Symbols, ordered by line.
    pub symbols: Vec<Symbol>,
    /// Calls between those symbols.
    pub links: Vec<Link>,
    /// Names the file brings into scope.
    pub imports: Vec<Import>,
    /// Calls this file cannot resolve alone.
    pub calls: Vec<Call>,
}

impl Extract {
    /// Encodes the extract.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("symbols", "4")?;
        block.push("language", self.language.clone())?;
        block.push("count", self.symbols.len().to_string())?;
        block.push("links", self.links.len().to_string())?;
        block.push("imports", self.imports.len().to_string())?;
        block.push("calls", self.calls.len().to_string())?;

        let mut body = Vec::new();
        for symbol in &self.symbols {
            body.extend_from_slice(
                format!(
                    "symbol\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    symbol.kind.as_str(),
                    symbol.name,
                    symbol.start_line,
                    symbol.end_line,
                    symbol.fingerprint_hex(),
                    sketch_hex(&symbol.sketch),
                    hex_encode(symbol.signature.as_bytes())
                )
                .as_bytes(),
            );
        }
        for link in &self.links {
            body.extend_from_slice(
                format!("link\t{}\t{}\t{}\n", link.from, link.to, link.line).as_bytes(),
            );
        }
        for import in &self.imports {
            body.extend_from_slice(
                format!("import\t{}\t{}\n", import.local, import.path).as_bytes(),
            );
        }
        for call in &self.calls {
            body.extend_from_slice(
                format!("call\t{}\t{}\t{}\n", call.from, call.name, call.line).as_bytes(),
            );
        }

        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&body);
        Ok(out)
    }

    /// Decodes an extract written by [`Extract::encode`].
    pub fn decode(bytes: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(bytes)?;
        if block.get("symbols") != Some("4") {
            return Err(Error::Malformed("unknown extract version".to_string()));
        }

        let language = block
            .get("language")
            .ok_or_else(|| Error::Malformed("language is missing".to_string()))?
            .to_string();

        let text = std::str::from_utf8(body)
            .map_err(|_| Error::Malformed("body is not text".to_string()))?;
        let mut symbols = Vec::new();
        let mut links = Vec::new();
        let mut imports = Vec::new();
        let mut calls = Vec::new();
        for line in text.lines().filter(|line| !line.is_empty()) {
            if let Some(rest) = line.strip_prefix("symbol\t") {
                symbols.push(parse_symbol(rest)?);
            } else if let Some(rest) = line.strip_prefix("link\t") {
                links.push(parse_link(rest)?);
            } else if let Some(rest) = line.strip_prefix("import\t") {
                imports.push(parse_import(rest)?);
            } else if let Some(rest) = line.strip_prefix("call\t") {
                calls.push(parse_call(rest)?);
            } else {
                return Err(Error::Malformed(format!("unknown line {line:?}")));
            }
        }

        Ok(Self {
            language,
            symbols,
            links,
            imports,
            calls,
        })
    }
}

fn parse_link(line: &str) -> Result<Link, Error> {
    let mut parts = line.split('\t');
    let from = parts
        .next()
        .ok_or_else(|| Error::Malformed(format!("link has no caller in {line:?}")))?;
    let to = parts
        .next()
        .ok_or_else(|| Error::Malformed(format!("link has no callee in {line:?}")))?;
    let line_number = number(parts.next())?;

    Ok(Link {
        from: from.to_string(),
        to: to.to_string(),
        line: line_number,
    })
}

fn parse_import(line: &str) -> Result<Import, Error> {
    let (local, path) = line
        .split_once('\t')
        .ok_or_else(|| Error::Malformed(format!("import has no path in {line:?}")))?;

    Ok(Import {
        local: local.to_string(),
        path: path.to_string(),
    })
}

fn parse_call(line: &str) -> Result<Call, Error> {
    let mut parts = line.split('\t');
    let from = parts
        .next()
        .ok_or_else(|| Error::Malformed(format!("call has no caller in {line:?}")))?;
    let name = parts
        .next()
        .ok_or_else(|| Error::Malformed(format!("call has no name in {line:?}")))?;
    let line_number = number(parts.next())?;

    Ok(Call {
        from: from.to_string(),
        name: name.to_string(),
        line: line_number,
    })
}

fn parse_symbol(line: &str) -> Result<Symbol, Error> {
    let mut parts = line.split('\t');
    let kind = parts
        .next()
        .and_then(Kind::parse)
        .ok_or_else(|| Error::Malformed(format!("unknown symbol kind in {line:?}")))?;
    let name = parts
        .next()
        .ok_or_else(|| Error::Malformed(format!("symbol name is missing in {line:?}")))?;
    let start_line = number(parts.next())?;
    let end_line = number(parts.next())?;
    let fingerprint = parts
        .next()
        .and_then(fingerprint_from_hex)
        .ok_or_else(|| Error::Malformed(format!("bad fingerprint in {line:?}")))?;
    let sketch = parts.next().map(sketch_from_hex).unwrap_or_default();
    let signature = parts
        .next()
        .and_then(hex_decode)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .ok_or_else(|| Error::Malformed(format!("bad signature in {line:?}")))?;

    Ok(Symbol {
        kind,
        name: name.to_string(),
        start_line,
        end_line,
        fingerprint,
        sketch,
        signature,
    })
}

fn number(raw: Option<&str>) -> Result<usize, Error> {
    raw.and_then(|raw| raw.parse().ok())
        .ok_or_else(|| Error::Malformed("bad line number".to_string()))
}

fn fingerprint_from_hex(raw: &str) -> Option<[u8; 32]> {
    if raw.len() != 64 {
        return None;
    }
    let mut out = [0u8; 32];
    for (index, chunk) in raw.as_bytes().chunks(2).enumerate() {
        let text = std::str::from_utf8(chunk).ok()?;
        out[index] = u8::from_str_radix(text, 16).ok()?;
    }
    Some(out)
}

fn sketch_hex(sketch: &[u64]) -> String {
    sketch
        .iter()
        .map(|hash| format!("{hash:016x}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn sketch_from_hex(raw: &str) -> Vec<u64> {
    raw.split(',')
        .filter(|part| !part.is_empty())
        .filter_map(|part| u64::from_str_radix(part, 16).ok())
        .collect()
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(raw.len() / 2);
    for chunk in raw.as_bytes().chunks(2) {
        let text = std::str::from_utf8(chunk).ok()?;
        out.push(u8::from_str_radix(text, 16).ok()?);
    }
    Some(out)
}
