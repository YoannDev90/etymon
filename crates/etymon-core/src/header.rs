use crate::error::Error;

/// An ordered block of `key: value` headers.
///
/// Unknown keys are preserved in their original order, which is what keeps
/// commit metadata cheap to extend and the Git round-trip exact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeaderBlock {
    entries: Vec<(String, String)>,
}

impl HeaderBlock {
    /// Creates an empty block.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Appends a header, rejecting a malformed key or an empty value.
    pub fn push(&mut self, key: impl Into<String>, value: impl Into<String>) -> Result<(), Error> {
        let key = key.into();
        if !valid_key(&key) {
            return Err(Error::InvalidHeaderKey(key));
        }
        let value = value.into();
        if value.is_empty() || value.starts_with('\n') {
            return Err(Error::MalformedHeader(format!("{key}: {value}")));
        }
        if value.contains('\r') {
            return Err(Error::CarriageReturn);
        }
        if value.split('\n').any(|line| line.ends_with(' ')) {
            return Err(Error::MalformedHeader(format!("{key}: {value}")));
        }
        self.entries.push((key, value));
        Ok(())
    }

    /// Returns the first value for a key.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns every value for a key, in order.
    pub fn get_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.entries
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    /// Returns the headers in order.
    #[must_use]
    pub fn entries(&self) -> &[(String, String)] {
        &self.entries
    }

    /// Encodes the block, terminating each header with a newline.
    #[must_use]
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (key, value) in &self.entries {
            out.extend_from_slice(key.as_bytes());
            out.extend_from_slice(b": ");
            for (i, line) in value.split('\n').enumerate() {
                if i > 0 {
                    out.extend_from_slice(b"\n ");
                }
                out.extend_from_slice(line.as_bytes());
            }
            out.push(b'\n');
        }
        out
    }

    /// Parses a header block and returns it with the remaining body.
    pub fn parse(input: &[u8]) -> Result<(Self, &[u8]), Error> {
        let mut block = HeaderBlock::new();
        let mut pending: Option<(String, String)> = None;
        let mut pos = 0;

        while pos < input.len() {
            let rel = input[pos..]
                .iter()
                .position(|&b| b == b'\n')
                .ok_or(Error::UnexpectedEof(pos))?;
            let end = pos + rel;
            let line = &input[pos..end];
            pos = end + 1;

            if line.last() == Some(&b'\r') {
                return Err(Error::CarriageReturn);
            }

            if line.is_empty() {
                if let Some(entry) = pending.take() {
                    block.entries.push(entry);
                }
                return Ok((block, &input[pos..]));
            }

            if let Some(rest) = line.strip_prefix(b" ") {
                let Some((_, value)) = pending.as_mut() else {
                    return Err(Error::MalformedHeader(
                        String::from_utf8_lossy(line).into_owned(),
                    ));
                };
                let text = std::str::from_utf8(rest).map_err(|_| {
                    Error::MalformedHeader(String::from_utf8_lossy(line).into_owned())
                })?;
                value.push('\n');
                value.push_str(text);
                continue;
            }

            if let Some(entry) = pending.take() {
                block.entries.push(entry);
            }

            let text = std::str::from_utf8(line)
                .map_err(|_| Error::MalformedHeader(String::from_utf8_lossy(line).into_owned()))?;
            let Some((key, value)) = text.split_once(": ") else {
                return Err(Error::MalformedHeader(text.to_string()));
            };
            if !valid_key(key) {
                return Err(Error::InvalidHeaderKey(key.to_string()));
            }
            if value.is_empty() || value.ends_with(' ') {
                return Err(Error::MalformedHeader(text.to_string()));
            }
            pending = Some((key.to_string(), value.to_string()));
        }

        if let Some(entry) = pending.take() {
            block.entries.push(entry);
        }
        Ok((block, &input[input.len()..]))
    }
}

/// Whether a header key is representable in this format.
///
/// Git allows any key without a space, including `HG:extra` from a Mercurial
/// bridge; such a key is not this format's, so the Git bridge stores it escaped
/// instead of refusing the commit.
#[must_use]
pub fn is_valid_header_key(key: &str) -> bool {
    valid_key(key)
}

fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
