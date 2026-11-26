#![no_main]

use etymon_core::commit::Commit;
use etymon_core::hash::decode_object;
use etymon_core::header::HeaderBlock;
use etymon_core::object::{Object, ObjectType};
use etymon_core::tag::Tag;
use etymon_core::tree::Tree;
use etymon_log::Entry;
use etymon_transport::{Request, Response};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = HeaderBlock::parse(data);
    let _ = decode_object(data);
    for kind in [
        ObjectType::Blob,
        ObjectType::Tree,
        ObjectType::Commit,
        ObjectType::Tag,
    ] {
        let _ = Object::decode(kind, data);
    }
    let _ = Tree::decode_payload(data);
    let _ = Commit::decode_payload(data);
    let _ = Tag::decode_payload(data);
    let _ = Entry::decode(data);
    let _ = Request::decode(data);
    let _ = Response::decode(data);
});
