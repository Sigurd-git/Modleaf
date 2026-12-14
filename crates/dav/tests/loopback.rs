use leaf_archive_dav::Dav;
use sha2::{Digest, Sha256};
use std::path::PathBuf;
mod fixture;
use fixture::{RECORD, ROOT, Server};
const CODEX: &str = "records/12345678-1234-4234-8234-1234567890AB.codex-zstd";
const PAYLOAD: &[u8] = b"synthetic original archive contents";
impl Server {
    fn client(&self) -> Dav {
        Dav::connect(
            &self.endpoint,
            "test",
            "fixture",
            "/shared/",
            "Harborleaf-Archive",
        )
        .unwrap()
    }
}
fn source() -> (tempfile::TempDir, PathBuf, String) {
    let temp = tempfile::tempdir().unwrap();
    let file = temp.path().join("object");
    std::fs::write(&file, PAYLOAD).unwrap();
    let sha = format!("{:x}", Sha256::digest(PAYLOAD));
    (temp, file, sha)
}

#[test]
fn archive_round_trip_matches_the_legacy_layout() {
    let server = Server::new();
    let mut dav = server.client();
    assert!(
        server.state.lock().unwrap().requests.is_empty(),
        "connect must not touch the network"
    );
    dav.prepare().unwrap();
    let (_tmp, file, sha) = source();
    let size = PAYLOAD.len() as u64;
    let object = format!("objects/{sha}.bin");
    assert!(!dav.contains(&object, size).unwrap());
    dav.put(&object, &file, &sha, size).unwrap();
    dav.put(RECORD, &file, &sha, size).unwrap();
    dav.put(CODEX, &file, &sha, size).unwrap();
    let requests_before = server.state.lock().unwrap().requests.len();
    dav.put(&object, &file, &sha, size).unwrap();
    assert_eq!(
        server.state.lock().unwrap().requests.len(),
        requests_before + 1
    );
    assert!(dav.contains(&object, size).unwrap());
    assert!(!dav.contains(&object, size + 1).unwrap());
    assert_eq!(dav.manifests().unwrap(), [CODEX, RECORD]);
    let mut bytes = Vec::new();
    dav.get(&object, &mut bytes, size).unwrap();
    assert_eq!(bytes, PAYLOAD);
    let mut small = Vec::new();
    assert!(dav.get(&object, &mut small, size - 1).is_err());
    assert!(small.len() < size as usize);
    let state = server.state.lock().unwrap();
    assert_eq!(state.files.len(), 3);
    assert_eq!(state.files[&format!("{ROOT}/{object}")], PAYLOAD);
    assert!(state.requests.iter().all(|(_, _, authorized)| *authorized));
}

#[test]
fn refuses_servers_that_overwrite_or_do_not_move() {
    for (permit_overwrite, unsupported_move) in [(true, false), (false, true)] {
        let server = Server::new();
        {
            let mut state = server.state.lock().unwrap();
            state.permit_overwrite = permit_overwrite;
            state.unsupported_move = unsupported_move;
        }
        let (_tmp, file, sha) = source();
        let mut dav = server.client();
        assert!(dav.put(RECORD, &file, &sha, PAYLOAD.len() as u64).is_err());
        assert!(server.state.lock().unwrap().files.is_empty());
    }
}

#[test]
fn preserves_existing_and_concurrent_conflicting_bytes() {
    let server = Server::new();
    let mut dav = server.client();
    let (_tmp, file, sha) = source();
    dav.prepare().unwrap();
    let destination = format!("{ROOT}/{RECORD}");
    let existing = b"someone else's file".to_vec();
    server
        .state
        .lock()
        .unwrap()
        .files
        .insert(destination.clone(), existing.clone());
    assert!(dav.put(RECORD, &file, &sha, PAYLOAD.len() as u64).is_err());
    assert_eq!(
        server
            .state
            .lock()
            .unwrap()
            .files
            .remove(&destination)
            .unwrap(),
        existing
    );
    server.state.lock().unwrap().race_write = Some(existing.clone());
    assert!(dav.put(RECORD, &file, &sha, PAYLOAD.len() as u64).is_err());
    let state = server.state.lock().unwrap();
    assert_eq!(state.files.len(), 1);
    assert_eq!(state.files[&destination], existing);
}

#[test]
fn refuses_corrupt_stage_and_accepts_concurrent_identical_bytes() {
    let server = Server::new();
    let mut dav = server.client();
    let (_tmp, file, sha) = source();
    let size = PAYLOAD.len() as u64;
    dav.prepare().unwrap();
    server.state.lock().unwrap().corrupt_uploads = true;
    assert!(dav.put(RECORD, &file, &sha, size).is_err());
    {
        let mut state = server.state.lock().unwrap();
        assert!(state.files.is_empty());
        state.corrupt_uploads = false;
        state.race_write = Some(PAYLOAD.to_vec());
    }
    dav.put(RECORD, &file, &sha, size).unwrap();
    let state = server.state.lock().unwrap();
    assert_eq!(state.files.len(), 1);
    assert_eq!(state.files[&format!("{ROOT}/{RECORD}")], PAYLOAD);
}

#[test]
fn authenticates_and_rejects_insecure_redirect_without_following_it() {
    let server = Server::new();
    let mut bad = Dav::connect(
        &server.endpoint,
        "test",
        "never-log-this-synthetic-password",
        "/shared",
        "Harborleaf-Archive",
    )
    .unwrap();
    let error = format!("{:#}", bad.prepare().unwrap_err());
    assert!(error.contains("401"));
    assert!(!error.contains("never-log-this") && !error.contains("127.0.0.1"));
    let redirect_target = Server::new();
    let destination = format!("{}/should-not-be-requested", redirect_target.endpoint);
    server.state.lock().unwrap().redirect = Some(destination);
    let mut dav = server.client();
    let mut bytes = Vec::new();
    assert!(dav.get(RECORD, &mut bytes, 16).is_err());
    assert!(bytes.is_empty());
    assert!(redirect_target.state.lock().unwrap().requests.is_empty());
}
