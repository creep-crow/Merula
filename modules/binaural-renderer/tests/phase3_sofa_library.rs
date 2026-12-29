use nsp_binaural::sofa_library::{ImportRequest, SofaLibrary, SofaRole};
use std::{fs, path::PathBuf};

fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("merula-phase3-sofa-{name}-{}", std::process::id()));
    fs::create_dir_all(&path).unwrap();
    path
}

fn fixture(dir: &PathBuf, name: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, include_bytes!("data/phase0.sofa")).unwrap();
    path.to_string_lossy().into_owned()
}

#[test]
fn sofa_roles_and_subject_grouping_are_stable() {
    assert_eq!(SofaRole::parse("5128"), SofaRole::Reference5128);
    assert_eq!(SofaRole::parse("brir"), SofaRole::Room);
    assert_eq!(SofaRole::parse("unknown-role"), SofaRole::Unknown);
    assert_eq!(SofaRole::Reference711.as_str(), "reference-711");
    let dir = temp_dir("groups");
    let a = fixture(&dir, "subject-a.sofa");
    let b = fixture(&dir, "subject-b.sofa");
    let library = SofaLibrary::import([
        ImportRequest::new(a, SofaRole::ListenerCandidate).with_subject("alice"),
        ImportRequest::new(b, SofaRole::ListenerCandidate).with_subject("bob"),
    ]);
    assert_eq!(library.candidate_groups().len(), 2);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn duplicate_content_is_deduplicated_with_deterministic_path() {
    let dir = temp_dir("duplicates");
    let first = fixture(&dir, "copy-b.sofa");
    let second = fixture(&dir, "copy-a.sofa");
    let library = SofaLibrary::import([
        ImportRequest::new(first.clone(), SofaRole::ListenerCandidate),
        ImportRequest::new(second.clone(), SofaRole::ListenerCandidate),
    ]);
    assert_eq!(library.entries().len(), 1);
    assert_eq!(library.duplicates().len(), 1);
    assert_eq!(library.entries()[0].path, second);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn explicit_room_role_uses_room_parser_and_never_becomes_candidate() {
    let dir = temp_dir("room");
    let room = fixture(&dir, "hrir-not-room.sofa");
    let library = SofaLibrary::import([ImportRequest::new(room, SofaRole::Room)]);
    assert_eq!(library.candidates().count(), 0);
    assert_eq!(library.room_references().count(), 0);
    assert_eq!(library.rejected().len(), 1);
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn invalid_files_are_rejected_without_losing_valid_entries() {
    let dir = temp_dir("invalid");
    let good = fixture(&dir, "good.sofa");
    let bad_path = dir.join("bad.sofa");
    fs::write(&bad_path, b"not a SOFA").unwrap();
    let library = SofaLibrary::import([
        ImportRequest::new(bad_path.to_string_lossy(), SofaRole::ListenerCandidate),
        ImportRequest::new(good, SofaRole::ListenerCandidate),
    ]);
    assert_eq!(library.entries().len(), 1);
    assert_eq!(library.rejected().len(), 1);
    fs::remove_dir_all(dir).unwrap();
}
