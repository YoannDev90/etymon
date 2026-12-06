//! Tests for the archive and replacement paths that do not need a network.

use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use etymon_update::{
    BINARIES, Decision, Release, archive_name, checksum_name, decide, extract_binaries,
    install_binaries, normalize_tag, parse_sha256, verify_sha256,
};
use semver::Version;

fn version(text: &str) -> Version {
    Version::parse(text).expect("version")
}

fn archive(path: &Path, files: &[(&str, &[u8])]) {
    let file = File::create(path).expect("create archive");
    let encoder = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut builder = tar::Builder::new(encoder);
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o755);
        header.set_cksum();
        builder
            .append_data(
                &mut header,
                format!("etymon-v9.9.9/{name}"),
                &mut &bytes[..],
            )
            .expect("append");
    }
    builder
        .into_inner()
        .expect("finish tar")
        .finish()
        .expect("finish gzip");
}

#[test]
fn versions_choose_the_next_action() {
    let current = version("0.3.0");
    assert_eq!(
        decide(&current, &version("0.4.0"), false, false),
        Decision::Install
    );
    assert_eq!(
        decide(&current, &version("0.3.1"), false, false),
        Decision::Install
    );
    assert_eq!(
        decide(&current, &version("0.3.0"), false, false),
        Decision::UpToDate
    );
    assert_eq!(
        decide(&current, &version("0.2.9"), false, false),
        Decision::UpToDate
    );
    assert_eq!(
        decide(&current, &version("0.4.0"), true, false),
        Decision::Available
    );
    assert_eq!(
        decide(&current, &version("0.3.0"), true, false),
        Decision::UpToDate
    );
    assert_eq!(
        decide(&current, &version("0.3.0"), false, true),
        Decision::Install
    );
    assert_eq!(
        decide(&current, &version("0.3.0"), true, true),
        Decision::UpToDate
    );
    assert_eq!(
        decide(&current, &version("0.4.0-rc.1"), false, false),
        Decision::Install
    );
    assert_eq!(
        decide(&version("0.4.0-rc.1"), &version("0.4.0"), false, false),
        Decision::Install
    );
}

#[test]
fn release_assets_follow_the_tag_and_architecture() {
    assert_eq!(
        archive_name("v0.4.0", "x86_64"),
        "etymon-v0.4.0-linux-x86_64.tar.gz"
    );
    assert_eq!(
        checksum_name("etymon-v0.4.0-linux-x86_64.tar.gz"),
        "etymon-v0.4.0-linux-x86_64.tar.gz.sha256"
    );
    assert_eq!(normalize_tag("0.4.0"), "v0.4.0");
    assert_eq!(normalize_tag("v0.4.0"), "v0.4.0");
}

#[test]
fn a_release_response_is_parsed() {
    let json = br#"{
        "tag_name": "v0.4.0",
        "draft": false,
        "assets": [
            {"name": "etymon-v0.4.0-linux-x86_64.tar.gz",
             "browser_download_url": "https://example.test/archive"}
        ]
    }"#;
    let release = Release::from_json(json).expect("release");
    assert_eq!(release.tag, "v0.4.0");
    assert_eq!(release.version.to_string(), "0.4.0");
    assert!(release.asset("etymon-v0.4.0-linux-x86_64.tar.gz").is_some());
}

#[test]
fn a_checksum_file_is_parsed_and_verified() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("payload");
    fs::write(&path, b"etymon").expect("write");
    let expected = "8e4b0b6a0d4f7d6a2b8c1e5f3a9d7c6b4e2f1a0c9d8e7f6a5b4c3d2e1f0a9b8c";
    let parsed = parse_sha256(&format!("{expected}  payload\n")).expect("checksum");
    assert_eq!(parsed, expected);
    assert!(verify_sha256(&path, expected).is_err());
    let real = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(b"etymon");
        format!("{:x}", hasher.finalize())
    };
    verify_sha256(&path, &real).expect("verify");
    assert!(parse_sha256("not a checksum").is_err());
}

#[test]
fn an_archive_yields_both_binaries() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("release.tar.gz");
    archive(
        &path,
        &[
            ("etymon", b"new etymon"),
            ("etyemond", b"new etyemond"),
            ("README.md", b"ignored"),
        ],
    );
    let out = dir.path().join("bin");
    extract_binaries(&path, &out).expect("extract");
    for name in BINARIES {
        let bytes = fs::read(out.join(name)).expect("read");
        assert!(!bytes.is_empty());
        assert_eq!(
            fs::metadata(out.join(name))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
    assert!(!out.join("README.md").exists());
}

#[test]
fn an_archive_missing_a_binary_is_refused() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("release.tar.gz");
    archive(&path, &[("etymon", b"only one")]);
    assert!(extract_binaries(&path, &dir.path().join("bin")).is_err());
}

#[test]
fn both_binaries_are_replaced_together() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    fs::create_dir_all(&source).expect("source");
    fs::create_dir_all(&target).expect("target");
    fs::write(source.join("etymon"), b"new etymon").expect("write");
    fs::write(source.join("etyemond"), b"new etyemond").expect("write");
    fs::write(target.join("etymon"), b"old etymon").expect("write");
    fs::write(target.join("etyemond"), b"old etyemond").expect("write");

    install_binaries(&source, &target).expect("install");

    assert_eq!(
        fs::read(target.join("etymon")).expect("read"),
        b"new etymon"
    );
    assert_eq!(
        fs::read(target.join("etyemond")).expect("read"),
        b"new etyemond"
    );
    for name in BINARIES {
        assert_eq!(
            fs::metadata(target.join(name))
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
}

#[test]
fn a_missing_source_binary_leaves_the_target_untouched() {
    let dir = tempfile::tempdir().expect("tempdir");
    let source = dir.path().join("source");
    let target = dir.path().join("target");
    fs::create_dir_all(&source).expect("source");
    fs::create_dir_all(&target).expect("target");
    fs::write(source.join("etymon"), b"new etymon").expect("write");
    fs::write(target.join("etymon"), b"old etymon").expect("write");
    fs::write(target.join("etyemond"), b"old etyemond").expect("write");

    assert!(install_binaries(&source, &target).is_err());
    assert_eq!(
        fs::read(target.join("etymon")).expect("read"),
        b"old etymon"
    );
    assert_eq!(
        fs::read(target.join("etyemond")).expect("read"),
        b"old etyemond"
    );
    let leftovers: Vec<_> = fs::read_dir(&target)
        .expect("read_dir")
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_name().to_string_lossy().starts_with('.'))
        .collect();
    assert!(leftovers.is_empty(), "staging files were left behind");
}
