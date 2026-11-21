use crate::error::Error;
use crate::object::ObjectType;
use crate::oid::Oid;
use crate::varint;

/// Hashes an object payload with its type and length.
#[must_use]
pub fn hash_payload(kind: ObjectType, payload: &[u8]) -> Oid {
    let mut hasher = blake3::Hasher::new();
    hasher.update(&[kind.as_byte()]);
    let mut buf = [0u8; 10];
    let n = varint::write_to(&mut buf, payload.len() as u64);
    hasher.update(&buf[..n]);
    hasher.update(payload);
    Oid::from_bytes(*hasher.finalize().as_bytes())
}

/// Returns the exact bytes stored for an object.
#[must_use]
pub fn encode_object(kind: ObjectType, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 11);
    out.push(kind.as_byte());
    varint::write(&mut out, payload.len() as u64);
    out.extend_from_slice(payload);
    out
}

/// Splits a stored object into its type and payload, checking the length.
pub fn decode_object(bytes: &[u8]) -> Result<(ObjectType, &[u8]), Error> {
    let (&type_byte, rest) = bytes.split_first().ok_or(Error::UnexpectedEof(0))?;
    let kind = ObjectType::from_byte(type_byte)?;
    let (declared, used) = varint::read(rest)?;
    let payload = &rest[used..];
    if declared != payload.len() as u64 {
        return Err(Error::LengthMismatch {
            declared,
            actual: payload.len(),
        });
    }
    Ok((kind, payload))
}

/// Verifies a stored object and returns its type and identifier.
pub fn verify_object(bytes: &[u8]) -> Result<(ObjectType, Oid), Error> {
    let (kind, payload) = decode_object(bytes)?;
    Ok((kind, hash_payload(kind, payload)))
}
