use std::fmt;
use std::str::FromStr;

use crate::error::Error;

/// Length of an object ID in bytes.
pub const OID_LEN: usize = 32;

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A content-addressed object identifier.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid([u8; OID_LEN]);

impl Oid {
    /// The all-zero identifier. Never produced by hashing.
    pub const ZERO: Oid = Oid([0; OID_LEN]);

    /// Builds an identifier from raw bytes.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; OID_LEN]) -> Self {
        Oid(bytes)
    }

    /// Returns the raw bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; OID_LEN] {
        &self.0
    }

    /// Parses 64 lowercase or uppercase hex characters.
    pub fn from_hex(s: &str) -> Result<Self, Error> {
        if s.len() != OID_LEN * 2 {
            return Err(Error::InvalidOid);
        }
        let mut bytes = [0u8; OID_LEN];
        let raw = s.as_bytes();
        for (i, pair) in raw.chunks_exact(2).enumerate() {
            let hi = hex_val(pair[0])?;
            let lo = hex_val(pair[1])?;
            bytes[i] = (hi << 4) | lo;
        }
        Ok(Oid(bytes))
    }

    /// Renders the identifier as 64 lowercase hex characters.
    #[must_use]
    pub fn to_hex(self) -> String {
        let mut s = String::with_capacity(OID_LEN * 2);
        for b in self.0 {
            s.push(char::from(HEX[usize::from(b >> 4)]));
            s.push(char::from(HEX[usize::from(b & 0x0f)]));
        }
        s
    }

    /// Renders the first 8 bytes for display. Not an identity.
    #[must_use]
    pub fn short(self) -> String {
        self.to_hex()[..16].to_string()
    }
}

fn hex_val(b: u8) -> Result<u8, Error> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(Error::InvalidOid),
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({})", self.to_hex())
    }
}

impl FromStr for Oid {
    type Err = Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Oid::from_hex(s)
    }
}
