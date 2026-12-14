//! Synthetic filesystem and local TCP, exercising both sides of the DAV transport.
//! Only app liveness is stubbed. The isolated home is never opened in WeChat.
use crate::*;
use anyhow::Result;
use std::fs;
use std::sync::{Arc, Mutex};
#[path = "../../dav/tests/fixture/mod.rs"]
mod fixture;
use fixture::{ROOT, Server};

fn put_attachment(file: &std::path::Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, bytes)?;
    filetime::set_file_mtime(file, filetime::FileTime::from_unix_time(1_615_900_000, 0))?;
    Ok(())
}

#[test]
fn backup_sync_release_and_selective_recall_over_webdav() -> Result<()> {
    let vault = Server::new();
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let state = State::new(&base.join("home"), &base.join("data"))?;
    let p = Profile::server(
        "Fixture".into(),
        Network {
            endpoint: vault.endpoint.clone(),
            username: "test".into(),
            root: "/shared/".into(),
            ..Default::default()
        },
        Policy {
            minimum_mib: 0,
            sources: [Source::Wechat].into(),
            ..Default::default()
        },
    )?;
    let mut cfg = Settings::default();
    cfg.upsert(p.clone())?;
    state.save(&cfg)?;
    let files = state
        .source(&cfg, Source::Wechat)?
        .join("test/msg/file/2021-03");
    let first = files.join("report.txt");
    let second = files.join("report(1).txt");
    let data = vec![b'A'; 4 * 1024 * 1024];
    put_attachment(&first, b"tiny")?;
    put_attachment(&second, &data)?;

    let notices = Arc::new(Mutex::new(Vec::new()));
    let log = notices.clone();
    let events = Arc::new(Mutex::new(Vec::new()));
    let phases = events.clone();
    let task = Task::new(move |p| phases.lock().unwrap().push(p))
        .on_saved(move |r| log.lock().unwrap().push(r.id.clone()));
    let mut session = state.connect(&p, "fixture", &task)?;
    let report = session.backup(None)?;
    assert!(report.issues.is_empty(), "{:?}", report.issues);
    assert_eq!(report.added, 2);
    for phase in ["正在上传", "正在回读校验"] {
        assert!(events.lock().unwrap().iter().any(|p| p.phase == phase
            && p.bytes == data.len() as u64
            && p.done > 0
            && p.done < p.bytes));
    }
    assert_eq!(notices.lock().unwrap().len(), 2);
    let mut rows = state.rows(&p.target)?;
    rows.sort_by_key(|r| r.bytes);
    let big = &rows[1];
    let key = format!("{ROOT}/{}", big.object());
    assert_eq!(vault.state.lock().unwrap().files[&key], data);
    assert_eq!(session.backup(None)?.incremental, 2);
    let peer = State::new(&base.join("other-home"), &base.join("other-data"))?;
    peer.save(&cfg)?;
    let mut peer_session = peer.connect(&p, "fixture", &task)?;
    assert_eq!(peer_session.sync()?.added, 2);
    let manifest = peer.root(&p.target)?.join(big.manifest());
    fs::write(&manifest, b"broken")?;
    assert!(peer.rows(&p.target).is_err());
    assert_eq!(peer.inventory(&p.target)?.0.len(), 1);
    assert_eq!(peer_session.sync()?.added, 1);
    assert_eq!(peer.rows(&p.target)?.len(), 2);
    assert!(
        fs::read_dir(manifest.parent().unwrap())?
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with(".damaged-")
                && fs::read(e.path()).unwrap() == b"broken")
    );
    peer_session.verify(big)?;

    vault.state.lock().unwrap().files.get_mut(&key).unwrap()[10] = b'X';
    let release = session.release_using(std::slice::from_ref(big), None, |_| Ok(()))?;
    assert!(release.ids.is_empty());
    assert_eq!(release.issues.len(), 1);
    assert_eq!(fs::read(&second)?, data);
    vault.state.lock().unwrap().files.get_mut(&key).unwrap()[10] = b'A';
    let release = session.release_using(&rows, None, |_| Ok(()))?;
    assert!(release.issues.is_empty(), "{:?}", release.issues);
    assert_eq!(release.ids.len(), 2);
    assert!(!first.exists() && !second.exists());
    assert!(state.pending(&p.target)?.is_empty());

    let binding = Binding::for_record(big, "Chat", "report.txt", "4.0M")?;
    cfg.bind(binding.clone())?;
    cfg.bind(Binding::for_record(&rows[0], "Chat", "report.txt", "4B")?)?;
    cfg.recall_enabled = true;
    state.save(&cfg)?;
    assert!(cfg.binding("Other", "report.txt", "4.0M").is_none());
    let count = || vault.state.lock().unwrap().requests.len();
    let before = count();
    let mut collision = big.clone();
    collision.id = new_id();
    collision.paths[0] = "test/msg/file/2020-09/report(2).txt".into();
    let other = state.root(&p.target)?.join(collision.manifest());
    files::json(&other, &collision, false)?;
    assert!(state.recall(&binding, "fixture", &task).is_err());
    assert_eq!(count(), before);
    fs::remove_file(other)?;
    let (got, stamp) = state.recall(&binding, "fixture", &task)?;
    assert_eq!(got, second);
    assert_eq!(fs::read(&got)?, data);
    assert!(!first.exists());
    state.ready_to_open(&binding, &got, &stamp)?;
    let log = vault.state.lock().unwrap().requests[before..].to_vec();
    assert_eq!(
        log.iter()
            .filter(|(m, k, _)| m == "GET" && k.contains("/objects/"))
            .map(|(_, k, _)| k)
            .collect::<Vec<_>>(),
        vec![&key]
    );
    let after = count();
    assert!(state.recall(&binding, "fixture", &task).is_err());
    assert_eq!(after, count());
    assert_eq!(state.presence(&cfg, big, false), Presence::Restored);
    assert_eq!(session.backup(None)?.incremental, 1);
    fs::write(&got, b"changed")?;
    assert_eq!(state.presence(&cfg, big, false), Presence::Changed);
    assert!(state.ready_to_open(&binding, &got, &stamp).is_err());
    Ok(())
}
