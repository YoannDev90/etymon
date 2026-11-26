//! Length-prefixed frames.
//!
//! A frame is a decimal length, a newline, then exactly that many bytes. Both
//! directions use the same shape, so one reader and one writer serve the socket.

use std::io::{self, BufRead, Write};

/// Largest frame accepted, in bytes.
const LIMIT: usize = 16 * 1024 * 1024;

/// Writes one frame.
pub fn write_frame(stream: &mut impl Write, payload: &[u8]) -> io::Result<()> {
    stream.write_all(format!("{}\n", payload.len()).as_bytes())?;
    stream.write_all(payload)?;
    stream.flush()
}

/// Reads one frame.
pub fn read_frame(stream: &mut impl BufRead) -> io::Result<Vec<u8>> {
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
    if length > LIMIT {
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

    use super::{read_frame, write_frame};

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
}
