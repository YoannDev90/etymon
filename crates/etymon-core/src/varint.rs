use crate::error::Error;

/// Appends a value as unsigned LEB128.
pub fn write(out: &mut Vec<u8>, mut value: u64) {
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if value == 0 {
            return;
        }
    }
}

/// Writes into a fixed buffer and returns the number of bytes used.
///
/// The buffer must hold at least ten bytes.
pub fn write_to(buf: &mut [u8], mut value: u64) -> usize {
    let mut n = 0;
    loop {
        let mut byte = (value & 0x7f) as u8;
        value >>= 7;
        if value != 0 {
            byte |= 0x80;
        }
        buf[n] = byte;
        n += 1;
        if value == 0 {
            return n;
        }
    }
}

/// Reads a value and returns it with the number of bytes consumed.
pub fn read(input: &[u8]) -> Result<(u64, usize), Error> {
    let mut value = 0u64;
    let mut shift = 0u32;
    for (i, &byte) in input.iter().enumerate() {
        if i == 10 {
            return Err(Error::OutOfRange);
        }
        if shift == 63 && (byte & 0x7e) != 0 {
            return Err(Error::OutOfRange);
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            if i > 0 && byte == 0 {
                return Err(Error::NonCanonicalVarint);
            }
            return Ok((value, i + 1));
        }
        shift += 7;
    }
    Err(Error::UnexpectedEof(0))
}
