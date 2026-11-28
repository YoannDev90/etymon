//! Length-prefixed frames.
//!
//! A frame is a decimal length, a newline, then exactly that many bytes. Both
//! directions use the same shape, so one reader and one writer serve the socket.

use std::io::{self, BufRead, Write};

/// Largest frame accepted by default, in bytes.
pub const DEFAULT_LIMIT: usize = 16 * 1024 * 1024;

/// Environment variable that overrides [`DEFAULT_LIMIT`].
pub const LIMIT_ENV: &str = "ETYMON_MAX_FRAME_BYTES";

/// Writes one frame.
pub fn write_frame(stream: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    stream.write_all(format!("{}\n", payload.len()).as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Reads one frame with the default limit.
pub fn read_frame(stream: &mut impl BufRead) -> io::Result<Vec<u8>> {
    read_frame_limit(stream, DEFAULT_LIMIT)
}

/// Returns the limit named by [`LIMIT_ENV`], or [`DEFAULT_LIMIT`].
pub fn limit_from_env() -> io::Result<usize> {
    match std::env::var(LIMIT_ENV) {
        Ok(value) => value.parse().map_err(|_| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid {LIMIT_ENV}: {value:?}"),
            )
        }),
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_LIMIT),
        Err(std::env::VarError::NotUnicode(value)) => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid {LIMIT_ENV}: {value:?}"),
        )),
    }
}

/// Reads one frame, refusing a length above `limit` before allocating it.
pub fn read_frame_limit(stream: &mut impl BufRead, limit: usize) -> io::Result<Vec<u8>> {
    let mut line = String::new();
    if stream.read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "peer closed the connection",
        ));
    }
    let length: usize = line
        .trim()
        .parse()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "frame length is not a number"))?;
    if length > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "frame is too large",
        ));
    }

    let mut payload = vec![0; length];
    stream.read_exact(&mut payload)?;
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{read_frame, read_frame_limit, write_frame};

    #[test]
    fn a_frame_round_trips() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, b"hello").expect("write");
        let mut reader = Cursor::new(bytes);
        assert_eq!(read_frame(&mut reader).expect("read"), b"hello");
    }

    #[test]
    fn an_oversized_frame_is_refused_before_reading_it() {
        let mut reader = Cursor::new(b"999999999\n".to_vec());
        assert!(read_frame(&mut reader).is_err());
    }

    #[test]
    fn a_configured_limit_is_applied() {
        let mut reader = Cursor::new(b"5\nhello".to_vec());
        assert!(read_frame_limit(&mut reader, 4).is_err());
        let mut reader = Cursor::new(b"5\nhello".to_vec());
        assert_eq!(read_frame_limit(&mut reader, 5).expect("read"), b"hello");
    }
}
