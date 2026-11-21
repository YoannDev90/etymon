use crate::commit::Identity;
use crate::error::Error;
use crate::header::HeaderBlock;
use crate::object::ObjectType;
use crate::oid::Oid;

/// A named pointer to another object, carrying its own message and signature.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tag {
    /// Target object.
    pub object: Oid,
    /// Type of the target.
    pub target_type: ObjectType,
    /// Tag name.
    pub name: String,
    /// Tagger line, optional for tags made by tools.
    pub tagger: Option<Identity>,
    /// Headers this version does not interpret, preserved verbatim.
    pub extra: Vec<(String, String)>,
    /// Message, byte for byte.
    pub message: Vec<u8>,
}

impl Tag {
    /// Encodes the tag payload.
    pub fn encode_payload(&self) -> Result<Vec<u8>, Error> {
        let mut block = HeaderBlock::new();
        block.push("object", self.object.to_hex())?;
        block.push("type", self.target_type.name())?;
        block.push("tag", self.name.clone())?;
        if let Some(tagger) = &self.tagger {
            block.push("tagger", tagger.encode())?;
        }
        for (key, value) in &self.extra {
            if matches!(key.as_str(), "object" | "type" | "tag" | "tagger") {
                return Err(Error::DuplicateHeader(key.clone()));
            }
            block.push(key.clone(), value.clone())?;
        }
        let mut out = block.encode();
        out.push(b'\n');
        out.extend_from_slice(&self.message);
        Ok(out)
    }

    /// Decodes a tag payload.
    pub fn decode_payload(payload: &[u8]) -> Result<Self, Error> {
        let (block, body) = HeaderBlock::parse(payload)?;
        let mut object = None;
        let mut target_type = None;
        let mut name = None;
        let mut tagger = None;
        let mut extra = Vec::new();
        for (key, value) in block.entries() {
            match key.as_str() {
                "object" => object = Some(Oid::from_hex(value)?),
                "type" => target_type = Some(ObjectType::from_name(value)?),
                "tag" => name = Some(value.clone()),
                "tagger" => tagger = Some(Identity::parse(value)?),
                _ => extra.push((key.clone(), value.clone())),
            }
        }
        Ok(Tag {
            object: object.ok_or(Error::MissingHeader("object"))?,
            target_type: target_type.ok_or(Error::MissingHeader("type"))?,
            name: name.ok_or(Error::MissingHeader("tag"))?,
            tagger,
            extra,
            message: body.to_vec(),
        })
    }
}
