use leaf_archive_dav::Dav;
use sha2::{Digest, Sha256};
use std::{net::TcpListener, path::PathBuf};
mod fixture;
use fixture::{PropfindReply, RECORD, ROOT, Server, row};
const CODEX: &str = "records/12345678-1234-4234-8234-1234567890AB.codex-zstd";
const PAYLOAD: &[u8] = b"synthetic original archive contents";
impl Server {
    fn client(&self) -> Dav {
        Dav::connect(
            &self.endpoint,
            "test",
            "fixture",
            "/shared/",
            "Modleaf-Archive",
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
fn probe_checks_only_the_endpoint_and_records() {
    let server = Server::new();
    let dav = server.client();
    assert!(!dav.probe().unwrap());
    let folder = format!("{ROOT}/records");
    let file = format!("{ROOT}/{RECORD}");
    {
        let mut state = server.state.lock().unwrap();
        assert_eq!(state.directories.len(), 1);
        assert!(state.files.is_empty());
        state.directories.insert(folder.clone());
        state.files.insert(file.clone(), PAYLOAD.to_vec());
    }
    assert!(dav.probe().unwrap());
    let state = server.state.lock().unwrap();
    assert_eq!(state.files[&file], PAYLOAD);
    assert_eq!(state.files.len(), 1);
    assert_eq!(state.directories.len(), 2);
    assert_eq!(state.requests.len(), 4);
    assert!(
        state
            .requests
            .iter()
            .all(|(method, _, authorized)| method == "PROPFIND" && *authorized)
    );
    assert_eq!(
        state.propfind_requests,
        [
            ("/dav/".into(), "0".into()),
            (format!("{folder}/"), "0".into()),
            ("/dav/".into(), "0".into()),
            (format!("{folder}/"), "0".into()),
        ]
    );
}

#[test]
fn probe_preserves_endpoint_errors_and_requires_a_matching_dav_collection() {
    let server = Server::new();
    let dav = server.client();
    let bad = Dav::connect(
        &server.endpoint,
        "private-user",
        "private-password",
        "private-root",
        "private-archive",
    )
    .unwrap();
    let error = bad.probe().unwrap_err();
    assert_eq!(format!("{error:?}"), "WebDAV PROPFIND returned HTTP 401");
    server.state.lock().unwrap().directories.clear();
    assert_eq!(
        dav.probe().unwrap_err().to_string(),
        "WebDAV PROPFIND returned HTTP 404"
    );
    let requested = row("/dav", true);
    for (row, expected) in [
        (row("https://private-host.example/dav/", true), "WebDAV collection response did not describe the requested path"),
        (row("/dav/private-other", true), "WebDAV collection response did not describe the requested path"),
        (format!("{requested}{}", row("/dav/private-extra", false)), "WebDAV collection response did not describe the requested path"),
        (row("/dav/", false), "WebDAV path is not an accessible collection"),
        (requested.replace("200 OK", "403 Forbidden"), "WebDAV path is not an accessible collection"),
        (requested.replace("<D:collection/>", "<collection/>"), "WebDAV path is not an accessible collection"),
        ("<D:response><D:href>/dav</D:href><D:status>HTTP/1.1 403 private-reason</D:status></D:response>".into(), "WebDAV PROPFIND returned HTTP 403"),
    ] {
        server.state.lock().unwrap().propfind_replies.insert(
            "/dav/".into(),
            PropfindReply {
                status: "207 Multi-Status",
                body: format!("<D:multistatus xmlns:D='DAV:'>{row}</D:multistatus>"),
                location: None,
            },
        );
        let error = dav.probe().unwrap_err();
        assert_eq!(format!("{error:?}"), expected);
    }
}

#[test]
fn probe_limits_redirects_to_one_same_origin_trailing_slash_change() {
    let server = Server::new();
    let target = Server::new();
    let dav = server.client();
    let reply = |location: String| PropfindReply {
        status: "307 Temporary Redirect",
        body: String::new(),
        location: Some(location),
    };
    server
        .state
        .lock()
        .unwrap()
        .propfind_replies
        .insert("/dav/".into(), reply("/dav".into()));
    assert!(!dav.probe().unwrap());
    {
        let state = server.state.lock().unwrap();
        assert_eq!(state.propfind_requests[1], ("/dav".into(), "0".into()));
        assert!(state.requests.iter().all(|(_, _, authorized)| *authorized));
    }
    for location in [
        target.endpoint.clone(),
        "/private-other".into(),
        "/dav?secret=true".into(),
        "/dav#private-fragment".into(),
    ] {
        let before = {
            let mut state = server.state.lock().unwrap();
            state
                .propfind_replies
                .insert("/dav/".into(), reply(location));
            state.requests.len()
        };
        let error = dav.probe().unwrap_err();
        assert_eq!(format!("{error:?}"), "WebDAV PROPFIND returned HTTP 307");
        assert_eq!(server.state.lock().unwrap().requests.len(), before + 1);
    }
    assert!(target.state.lock().unwrap().requests.is_empty());
    {
        let mut state = server.state.lock().unwrap();
        state
            .propfind_replies
            .insert("/dav/".into(), reply("/dav".into()));
        state
            .propfind_replies
            .insert("/dav".into(), reply("/dav/".into()));
    }
    let before = server.state.lock().unwrap().requests.len();
    assert_eq!(
        dav.probe().unwrap_err().to_string(),
        "WebDAV PROPFIND returned HTTP 307"
    );
    assert_eq!(server.state.lock().unwrap().requests.len(), before + 2);
}

#[test]
fn probe_reports_tcp_refusal_without_echoing_connection_details() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let endpoint = format!("http://{}/private-endpoint", listener.local_addr().unwrap());
    drop(listener);
    let dav = Dav::connect(
        &endpoint,
        "private-user",
        "private-password",
        "private-root",
        "private-archive",
    )
    .unwrap();
    let error = dav.probe().unwrap_err();
    assert_eq!(
        format!("{error:?}"),
        "WebDAV PROPFIND failed: connection refused"
    );
    assert_eq!(error.chain().count(), 1);
}

#[test]
fn archive_round_trip_matches_the_configured_directory() {
    let server = Server::new();
    let mut dav = server.client();
    assert!(
        server.state.lock().unwrap().requests.is_empty(),
        "connect must not touch the network"
    );
    let records = format!("{ROOT}/records");
    server.state.lock().unwrap().propfind_replies.insert(
        format!("{records}/"),
        PropfindReply {
            status: "307 Temporary Redirect",
            body: String::new(),
            location: Some(records.clone()),
        },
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
    assert!(
        state
            .propfind_requests
            .contains(&(records.clone(), "0".into()))
    );
    assert!(state.propfind_requests.contains(&(records, "1".into())));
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
        "Modleaf-Archive",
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
