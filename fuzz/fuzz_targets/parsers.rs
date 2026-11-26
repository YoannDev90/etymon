#![no_main]

use etymon_auth::{Authority, Scope};
use etymon_cas::http::{parse_content_range, parse_range, parse_request_head};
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
    let _ = parse_request_head(data);
    let text = String::from_utf8_lossy(data);
    let _ = parse_content_range(&text);
    let _ = parse_range(&text);
    let _ = Scope::parse(&text);
    let _ = Authority::new([0; 32]).verify(&text, 0);
});
