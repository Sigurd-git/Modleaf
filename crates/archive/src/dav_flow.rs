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

#[test]
fn inferred_click_has_no_http_until_exact_scope_provenance_and_focus_agree() -> Result<()> {
    let vault = Server::new();
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let state = State::new(&base.join("home"), &base.join("data"))?;
    let p = Profile::server(
        "Test".into(),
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
    let task = Task::default();
    let mut cfg = Settings::default();
    cfg.upsert(p.clone())?;
    state.save(&cfg)?;
    let root = state.source(&cfg, Source::Wechat)?;
    let folder = root.join("alice/msg/file/2021-03");
    let first = folder.join("café.txt");
    let second = folder.join("café(1).txt");
    let content = vec![0x41; 4096];
    put_attachment(&first, b"tiny")?;
    put_attachment(&second, &content)?;
    let mut session = state.connect(&p, "fixture", &task)?;
    assert_eq!(session.backup(None)?.added, 2);
    assert_eq!(session.backup(None)?.incremental, 2);
    let rows = state.rows(&p.target)?;
    let big = rows.iter().find(|r| r.bytes == 4096).unwrap();
    // v0.2 had no local proof. An otherwise unchanged incremental backup
    // must not download the object just to build it.
    fs::remove_file(
        state
            .root(&p.target)?
            .join("wechat-cards-v1")
            .join(format!("{}.sha256", big.id)),
    )?;
    let checkpoint = vault.state.lock().unwrap().requests.len();
    let report = session.backup(None)?;
    assert_eq!(report.incremental, 2);
    assert!(report.issues.is_empty());
    assert!(state.card_verified(big)?);
    assert!(
        vault.state.lock().unwrap().requests[checkpoint..]
            .iter()
            .all(|(method, path, _)| method != "GET" || path.contains("/pending-"))
    );
    let peer = State::new(&base.join("peer"), &base.join("peer-data"))?;
    peer.save(&cfg)?;
    assert_eq!(peer.connect(&p, "fixture", &task)?.sync()?.added, 2);
    let count = || vault.state.lock().unwrap().requests.len();
    let before = count();
    let summary = state.wechat_index(true, &task)?;
    assert_eq!(
        (summary.verified, summary.candidates, summary.present),
        (2, 2, 2)
    );
    assert_eq!(peer.wechat_index(true, &task)?.verified, 0);
    let name = "café.txt";
    assert!(cfg.wechat.is_empty());
    assert!(!cfg.recall_enabled);
    let lookup =
        |s: &Settings, chat: &str, size: &str| state.match_card(s, chat, name, size, &task);
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    cfg.match_cards = true;
    cfg.recall_enabled = true;
    assert!(state.save(&cfg).is_err());
    cfg.trusted_chats = ["Chat".into(), "Work".into()].into();
    state.save(&cfg)?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    fs::remove_file(&first)?;
    fs::remove_file(&second)?;
    for chat in ["", "Ch", "Chat ", "CHAT", "Other", "Chat (2)"] {
        assert!(lookup(&cfg, chat, "4.0K").is_err());
    }
    for size in ["4K", "4.K", "4.000K", "4.1K", "0.0M", "04.0K", "1B"] {
        assert!(lookup(&cfg, "Chat", size).is_err(), "{size}");
    }
    assert!(
        state
            .match_card(&cfg, "Chat", "CAFÉ.txt", "4.0K", &task)
            .is_err()
    );
    assert!(
        state
            .match_card(&cfg, "Chat", "cafe\u{301}.txt", "4.0K", &task)
            .is_err()
    );
    peer.save(&cfg)?;
    fs::create_dir_all(peer.source(&cfg, Source::Wechat)?.join("alice/msg/file"))?;
    assert!(peer.match_card(&cfg, "Chat", name, "4.0K", &task).is_err());
    let choice = lookup(&cfg, "Work", "4.0KB")?;
    assert_eq!(choice.row(), big);
    assert!(
        state
            .recall_choice(choice, "fixture", &task, |_| Ok(false))
            .is_err()
    );
    let canceled = lookup(&cfg, "Chat", "4.0K")?;
    let cancel = Task::default();
    assert!(
        state
            .recall_choice(canceled, "fixture", &cancel, |_| {
                cancel.cancel();
                Ok(true)
            })
            .is_err()
    );

    let stale = lookup(&cfg, "Chat", "4.0K")?;
    let mut changed = cfg.clone();
    changed.trusted_chats.remove("Chat");
    state.save(&changed)?;
    assert!(
        state
            .recall_choice(stale, "fixture", &task, |_| panic!("stale scope"))
            .is_err()
    );
    state.save(&cfg)?;
    let mut pinned = cfg.clone();
    pinned.bind(Binding::for_record(big, "Other", name, "4.0K")?)?;
    state.save(&pinned)?;
    assert!(lookup(&pinned, "Chat", "4.0K").is_err());
    state.save(&cfg)?;
    let alt = root.join("bob/msg/file");
    fs::create_dir_all(&alt)?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    assert_eq!(state.wechat_index(false, &task)?.inaccessible, 2);
    fs::remove_dir_all(root.join("bob"))?;
    let local = folder.join("CAFE\u{301} (3).TXT");
    put_attachment(&local, &vec![9; 4102])?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    let summary = state.wechat_index(false, &task)?;
    assert_eq!(
        (summary.local_conflicts, summary.ambiguous, summary.missing),
        (1, 1, 1)
    );
    fs::remove_file(local)?;
    let stale = lookup(&cfg, "Chat", "4.0K")?;
    let mut twin = big.clone();
    twin.id = new_id();
    twin.stamp.size += 6;
    twin.bytes += 6;
    twin.paths[0] = "alice/msg/file/2021-02/CAFE\u{301} (2).TXT".into();
    let path = state.root(&p.target)?.join(twin.manifest());
    files::json(&path, &twin, false)?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    assert_eq!(state.wechat_index(false, &task)?.ambiguous, 1);
    assert!(
        state
            .recall_choice(stale, "fixture", &task, |_| panic!("collision"))
            .is_err()
    );
    fs::remove_file(&path)?;

    let mut changed = cfg.clone();
    fs::create_dir(base.join("vault"))?;
    let other = Profile::folder(
        "Second".into(),
        &base.join("vault"),
        Policy {
            sources: [Source::Codex].into(),
            ..Default::default()
        },
    )?;
    changed.upsert(other.clone())?;
    state.save(&changed)?;
    twin.target.clone_from(&other.target);
    files::json(
        &state.root(&twin.target)?.join(twin.manifest()),
        &twin,
        false,
    )?;
    assert!(lookup(&changed, "Chat", "4.0K").is_err());
    state.save(&cfg)?;

    let file = state.root(&p.target)?.join(big.manifest());
    let original = fs::read(&file)?;
    let stale = lookup(&cfg, "Chat", "4.0K")?;
    for replacement in 0..4 {
        let mut modified = big.clone();
        match replacement {
            0 => modified.sha256 = sha(b"changed"),
            1 => modified.paths[0] = "alice/msg/file/2021-02/café(1).txt".into(),
            2 => modified.stamp.ctime += 1,
            _ => modified.archived += 1.,
        }
        files::json(&file, &modified, true)?;
        assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    }
    assert!(
        state
            .recall_choice(stale, "fixture", &task, |_| panic!("replaced"))
            .is_err()
    );
    fs::write(&file, b"broken")?;
    assert!(lookup(&cfg, "Chat", "4B").is_err());
    fs::write(&file, original)?;
    assert_eq!(count(), before);
    let raced = lookup(&cfg, "Chat", "4.0K")?;
    twin.target.clone_from(&big.target);
    let mut asked = false;
    assert!(
        state
            .recall_choice(raced, "fixture", &task, |_| {
                assert!(!asked, "new collision must stop the second approval");
                asked = true;
                files::json(&path, &twin, false)?;
                Ok(true)
            })
            .is_err()
    );
    assert!(asked);
    assert_eq!(count(), before + 1);
    assert_eq!(
        vault.state.lock().unwrap().requests[before].1,
        format!("{ROOT}/{}", big.manifest())
    );
    assert!(!second.exists());
    fs::remove_file(&path)?;
    let before = count();
    let slow = lookup(&cfg, "Chat", "4.0K")?;
    let mut gates = 0;
    assert!(
        state
            .recall_choice(slow, "fixture", &task, |_| {
                gates += 1;
                Ok(gates == 1)
            })
            .is_err()
    );
    assert_eq!(gates, 2);
    assert_eq!(count(), before + 1);
    assert_eq!(
        vault.state.lock().unwrap().requests[before].1,
        format!("{ROOT}/{}", big.manifest())
    );
    assert!(!second.exists());
    let before = count();
    let choice = lookup(&cfg, "Chat", "4.0K")?;
    let got = state.recall_choice(choice, "fixture", &task, |_| Ok(true))?;
    assert_eq!(got.checked_path(&state)?, second);
    assert!(!first.exists());
    assert_eq!(fs::read(&second)?, content);
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    let requests = vault.state.lock().unwrap().requests[before..].to_vec();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].1, format!("{ROOT}/{}", big.manifest()));
    assert_eq!(requests[1].1, format!("{ROOT}/{}", big.object()));
    cfg.recall_enabled = false;
    state.save(&cfg)?;
    assert!(got.checked_path(&state).is_err());
    assert_eq!(count(), before + 2);
    Ok(())
}
