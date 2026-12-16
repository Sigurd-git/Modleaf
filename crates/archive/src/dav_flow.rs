//! Synthetic filesystem and local TCP, exercising both sides of the DAV transport.
//! The isolated home is never opened in WeChat. We supply synthetic
//! foreground labels and metadata for files created by the test.
#![cfg(target_os = "macos")]
use crate::*;
use anyhow::Result;
use std::fs;
use std::sync::{Arc, Mutex};
#[path = "../../dav/tests/fixture/mod.rs"]
mod fixture;
use fixture::{ROOT, Server};

const SAMPLE_TIME: i64 = 1_615_900_000;
fn card(chat: &str, name: &str, size: &str) -> Card {
    Card {
        chat: chat.into(),
        name: name.into(),
        size: size.into(),
        minute: SAMPLE_TIME / 60,
    }
}
fn put_attachment(file: &std::path::Path, bytes: &[u8]) -> Result<()> {
    fs::create_dir_all(file.parent().unwrap())?;
    fs::write(file, bytes)?;
    filetime::set_file_mtime(file, filetime::FileTime::from_unix_time(1_615_900_000, 0))?;
    use std::os::fd::AsRawFd;
    let f = fs::File::open(file)?;
    let data = format!("0081;{SAMPLE_TIME:08x};WeChat;");
    // SAFETY: Only set metadata on the file just created in the temp fixture.
    let ok = unsafe {
        libc::fsetxattr(
            f.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            data.as_ptr().cast(),
            data.len(),
            0,
            0,
        )
    };
    if ok != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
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

    let event = card("Chat", "report.txt", "4.0M");
    assert_eq!(state.observe_cards(&cfg, std::slice::from_ref(&event))?, 0);
    cfg.recall_enabled = true;
    state.save(&cfg)?;
    assert_eq!(
        state.observe_cards(
            &cfg,
            &[event.clone(), card("Another chat", "report.txt", "4B")]
        )?,
        2
    );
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

    let lookup = || state.match_card(&cfg, &event, &task);
    assert!(
        state
            .match_card(&cfg, &card("Other", "report.txt", "4.0M"), &task)
            .is_err()
    );
    assert!(
        state
            .match_card(&cfg, &card("Another chat", "report.txt", "4B"), &task)
            .is_ok()
    );
    let count = || vault.state.lock().unwrap().requests.len();
    let before = count();
    let mut collision = big.clone();
    collision.id = new_id();
    collision.paths[0] = "test/msg/file/2020-09/report(2).txt".into();
    let other = state.root(&p.target)?.join(collision.manifest());
    files::json(&other, &collision, false)?;
    assert!(lookup().is_err());
    assert_eq!(count(), before);
    fs::remove_file(other)?;
    let restored = state.recall_choice(lookup()?, "fixture", &task, |_| Ok(true))?;
    let got = restored.checked_path(&state)?.to_path_buf();
    assert_eq!(got, second);
    assert_eq!(fs::read(&got)?, data);
    assert!(!first.exists());
    let log = vault.state.lock().unwrap().requests[before..].to_vec();
    assert_eq!(
        log.iter()
            .filter(|(m, k, _)| m == "GET" && k.contains("/objects/"))
            .map(|(_, k, _)| k)
            .collect::<Vec<_>>(),
        vec![&key]
    );
    let after = count();
    assert!(lookup().is_err());
    assert_eq!(after, count());
    assert_eq!(state.presence(&cfg, big, false), Presence::Restored);
    assert_eq!(session.backup(None)?.incremental, 1);
    fs::write(&got, b"changed")?;
    assert_eq!(state.presence(&cfg, big, false), Presence::Changed);
    assert!(restored.checked_path(&state).is_err());
    Ok(())
}

#[test]
fn no_http_until_chat_minute_original_and_focus_agree() -> Result<()> {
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
    let name = "café.txt";
    let event = card("Chat", name, "4.0K");
    let lookup =
        |s: &Settings, chat: &str, size: &str| state.match_card(s, &card(chat, name, size), &task);
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    cfg.recall_enabled = true;
    state.save(&cfg)?;
    let mut wrong_time = event.clone();
    wrong_time.minute += 1;
    assert_eq!(
        state.observe_cards(&cfg, std::slice::from_ref(&wrong_time))?,
        0
    );
    assert_eq!(
        state.observe_cards(&cfg, &[event.clone(), card("Group", name, "4B")])?,
        2
    );
    assert_eq!(state.observe_cards(&cfg, std::slice::from_ref(&event))?, 0);
    let checkpoint = vault.state.lock().unwrap().requests.len();
    let report = session.backup(None)?;
    assert_eq!(report.incremental, 2);
    assert!(report.issues.is_empty());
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
    let summary = state.wechat_index(&task)?;
    assert_eq!(
        (summary.verified, summary.candidates, summary.present),
        (2, 2, 2)
    );
    assert_eq!(peer.wechat_index(&task)?.verified, 0);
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
            .match_card(&cfg, &card("Chat", "CAFÉ.txt", "4.0K"), &task)
            .is_err()
    );
    assert!(
        state
            .match_card(&cfg, &card("Chat", "cafe\u{301}.txt", "4.0K"), &task)
            .is_err()
    );
    peer.save(&cfg)?;
    fs::create_dir_all(peer.source(&cfg, Source::Wechat)?.join("alice/msg/file"))?;
    assert!(peer.match_card(&cfg, &event, &task).is_err());
    assert!(state.match_card(&cfg, &wrong_time, &task).is_err());
    assert!(lookup(&cfg, "Work", "4.0K").is_err());
    assert!(lookup(&cfg, "Chat", "4.0KB").is_err());
    assert!(lookup(&cfg, "Group", "4B").is_ok());
    assert_eq!(state.observe_cards(&cfg, &[card("Work", name, "4.0K")])?, 0);
    let choice = lookup(&cfg, "Chat", "4.0K")?;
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
    changed.recall_enabled = false;
    state.save(&changed)?;
    assert!(
        state
            .recall_choice(stale, "fixture", &task, |_| panic!("stale scope"))
            .is_err()
    );
    state.save(&cfg)?;
    let alt = root.join("bob/msg/file");
    fs::create_dir_all(&alt)?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    assert_eq!(state.wechat_index(&task)?.inaccessible, 2);
    fs::remove_dir_all(root.join("bob"))?;
    let local = folder.join("CAFE\u{301} (3).TXT");
    put_attachment(&local, &vec![9; 4102])?;
    assert!(lookup(&cfg, "Chat", "4.0K").is_err());
    let summary = state.wechat_index(&task)?;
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
    assert_eq!(state.wechat_index(&task)?.ambiguous, 1);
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
    let current = state.wechat_index_for(&task, Some(&p.target))?;
    assert_eq!((current.documents, current.ambiguous), (2, 1));
    assert_eq!(state.wechat_index(&task)?.documents, 3);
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

#[test]
fn passive_and_preview_evidence_is_local_and_revocable() -> Result<()> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let state = State::new(&base.join("home"), &base.join("app"))?;
    fs::create_dir(base.join("vault"))?;
    let p = Profile::folder(
        "Files".into(),
        &base.join("vault"),
        Policy {
            sources: [Source::Wechat].into(),
            minimum_mib: 0,
            ..Default::default()
        },
    )?;
    let mut s = Settings {
        recall_enabled: true,
        ..Default::default()
    };
    assert!(!s.captures_cards(), "no storage, no observation");
    s.upsert(p.clone())?;
    assert!(s.captures_cards());
    state.save(&s)?;
    let task = Task::default();
    let root = state.source(&s, Source::Wechat)?.join("test/msg/file");
    let primary = root.join("2021-03/budget(1).txt");
    put_attachment(&primary, b"data")?;
    let mut delayed = card("Project", "budget.txt", "4B");
    delayed.minute -= 126;
    let visible = card("Other", "budget.txt", "4B");
    let same = std::slice::from_ref(&visible);
    // Metadata alone cannot explain a late download. The other month
    // includes a possible alias. After it clears, the preview may help.
    assert_eq!(state.observe_cards(&s, std::slice::from_ref(&delayed))?, 0);
    assert_eq!(state.observe_preview(&s, &delayed, "budget.txt")?, 0);
    let other = root.join("2021-02/BUDGET (2).txt");
    put_attachment(&other, b"also")?;
    assert_eq!(state.observe_cards(&s, same)?, 0);
    assert_eq!(state.observe_preview(&s, &delayed, "budget(1).txt")?, 0);
    fs::remove_file(other)?;
    assert_eq!(state.observe_preview(&s, &delayed, "budget(1).txt")?, 1);
    assert_eq!(state.connect(&p, "", &task)?.backup(None)?.added, 1);
    let row = state.rows(&p.target)?.remove(0);
    let index = state.wechat_index(&task)?;
    assert_eq!(index.status(&row), Some(CardStatus::Present));
    assert_eq!(index.displayed_minute(&row), Some(delayed.minute));
    let card_dir = state.data.join("wechat/cards");
    let file = files::list(&card_dir)?.remove(0);
    let original = fs::read(&file)?;
    assert!(!std::str::from_utf8(&original)?.contains(&delayed.chat));
    let key = state.data.join(".keys/wechat");
    let secret = fs::read(&key)?;
    assert_eq!(secret.len(), 32);
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(fs::metadata(&key)?.permissions().mode() & 0o077, 0);
    fs::write(&key, [43u8; 32])?;
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    fs::write(&key, secret)?;
    let mut changed: serde_json::Value = serde_json::from_slice(&original)?;
    changed["Unique"]["minute"] = serde_json::json!(visible.minute);
    files::json(&file, &changed, true)?;
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    fs::write(&file, original)?;
    assert_eq!(state.wechat_index(&task)?.verified, 1);
    // Another live conversation now supplies a contradictory observation.
    assert_eq!(state.observe_cards(&s, same)?, 1);
    assert_eq!(state.observe_preview(&s, &delayed, "budget(1).txt")?, 0);
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    fs::remove_file(primary)?;
    assert!(state.match_card(&s, &delayed, &task).is_err());
    assert!(state.match_card(&s, &visible, &task).is_err());
    Ok(())
}

#[test]
fn historical_matches_are_distinct_exact_and_click_gated() -> Result<()> {
    let vault = Server::new();
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let producer = State::new(&base.join("maker"), &base.join("maker-data"))?;
    let state = State::new(&base.join("home"), &base.join("data"))?;
    let task = Task::default();
    let profile = Profile::server(
        "Sample".into(),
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
    cfg.upsert(profile.clone())?;
    cfg.recall_enabled = true;
    state.save(&cfg)?;
    producer.save(&cfg)?;
    let name = "example (1).txt";
    let event = card("History sample", name, "4.0K");
    let bytes = vec![0x61; 4096];
    let rel = format!("alice/msg/file/2021-03/{name}");
    put_attachment(&producer.source(&cfg, Source::Wechat)?.join(&rel), &bytes)?;
    let dest = state.source(&cfg, Source::Wechat)?.join(&rel);
    fs::create_dir_all(dest.parent().unwrap())?;
    assert_eq!(
        producer
            .connect(&profile, "fixture", &task)?
            .backup(None)?
            .added,
        1
    );
    assert_eq!(state.connect(&profile, "fixture", &task)?.sync()?.added, 1);
    let r = state.rows(&profile.target)?.remove(0);
    let root = state.root(&r.target)?;
    let before = vault.state.lock().unwrap().requests.len();
    let lookup = |c: &Card| state.match_card(&cfg, c, &task);
    assert!(lookup(&event).is_err());
    state.historical_fixture(&r, &event, 14_999)?;
    assert!(lookup(&event).is_err());
    let mut late = event.clone();
    late.minute += 1;
    state.historical_fixture(&r, &late, 16_000)?;
    assert!(lookup(&late).is_err());
    let proof = state.historical_fixture(&r, &event, 16_000)?;
    let index = state.wechat_index(&task)?;
    assert_eq!(
        (
            index.verified,
            index.historical,
            index.missing,
            index.unverified
        ),
        (0, 1, 1, 0)
    );
    assert!(index.historical_match(&r));
    assert_eq!(index.displayed_minute(&r), Some(event.minute));
    assert!(
        state
            .history_jobs(&cfg, HistoryScope::Backups, &task)?
            .is_empty()
    );
    assert!(!root.join("wechat-search").join(r.filename()).exists());
    assert!(!root.join("wechat-origin").join(r.filename()).exists());
    for other in [
        late,
        card("other", name, "4.0K"),
        card("History sample", "example.txt", "4.0K"),
        card("History sample", name, "4.0KB"),
        card("History sample", name, "4.1K"),
        card("History sample", name, ""),
        card("History sample", "EXAMPLE (1).txt", "4.0K"),
    ] {
        assert!(lookup(&other).is_err());
    }
    let correct = fs::read(&proof)?;
    let mut changed: serde_json::Value = serde_json::from_slice(&correct)?;
    changed["pair"] = sha(b"different").into();
    files::json(&proof, &changed, true)?;
    assert!(lookup(&event).is_err());
    fs::write(&proof, correct)?;
    let manifest = root.join(r.manifest());
    let original = fs::read(&manifest)?;
    let mut altered = original.clone();
    altered.push(b' ');
    fs::write(&manifest, altered)?;
    assert!(lookup(&event).is_err());
    fs::write(&manifest, original)?;
    let veto = root.join("wechat-unresolved").join(r.filename());
    files::write(&veto, b"manual", false)?;
    assert!(lookup(&event).is_err());
    fs::remove_file(veto)?;
    let other = dest.with_file_name("example.txt");
    put_attachment(&other, &bytes)?;
    assert!(lookup(&event).is_err());
    fs::remove_file(other)?;
    let choice = lookup(&event)?;
    assert!(
        state
            .recall_choice(choice, "fixture", &task, |_| Ok(false))
            .is_err()
    );
    assert_eq!(vault.state.lock().unwrap().requests.len(), before);
    let mut gates = 0;
    assert!(
        state
            .recall_choice(lookup(&event)?, "fixture", &task, |_| {
                gates += 1;
                Ok(gates == 1)
            })
            .is_err()
    );
    assert_eq!(gates, 2);
    assert_eq!(vault.state.lock().unwrap().requests.len(), before + 1);
    assert!(!dest.exists());
    let obj = format!("{ROOT}/{}", r.object());
    let content = vault
        .state
        .lock()
        .unwrap()
        .files
        .insert(obj.clone(), vec![0x62; 4096])
        .unwrap();
    assert!(
        state
            .recall_choice(lookup(&event)?, "fixture", &task, |_| Ok(true))
            .is_err()
    );
    assert!(!dest.exists());
    vault.state.lock().unwrap().files.insert(obj, content);
    let restored = state.recall_choice(lookup(&event)?, "fixture", &task, |_| Ok(true))?;
    assert_eq!(restored.checked_path(&state)?, dest);
    assert_eq!(fs::read(&dest)?, bytes);
    assert!(lookup(&event).is_err());
    let after = state.wechat_index(&task)?;
    assert_eq!((after.verified, after.historical, after.present), (0, 1, 1));
    fs::remove_file(proof)?;
    assert!(restored.checked_path(&state).is_err());
    assert_eq!(state.wechat_index(&task)?.historical, 0);
    Ok(())
}

#[test]
fn five_preview_formats_auto_recover_through_both_sources() -> Result<()> {
    let vault = Server::new();
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let producer = State::new(&base.join("maker"), &base.join("maker-data"))?;
    let state = State::new(&base.join("home"), &base.join("data"))?;
    let task = Task::default();
    let profile = Profile::server(
        "Sample".into(),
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
    cfg.upsert(profile.clone())?;
    cfg.recall_enabled = true;
    state.save(&cfg)?;
    producer.save(&cfg)?;
    let maker = producer
        .source(&cfg, Source::Wechat)?
        .join("alice/msg/file/2021-03");
    let dest = state
        .source(&cfg, Source::Wechat)?
        .join("alice/msg/file/2021-03");
    fs::create_dir_all(&dest)?;
    let names = [
        "archive.zip",
        "disk.dmg",
        "paper.doc",
        "backup.tar.gz",
        "images.rar",
    ];
    let mut events = Vec::new();
    for (i, name) in names.iter().enumerate() {
        put_attachment(&maker.join(name), &vec![0x31 + i as u8; 4096])?;
        events.push(card("Chat", name, "4.0K"));
    }
    assert_eq!(producer.observe_cards(&cfg, &events)?, 5);
    assert_eq!(
        producer
            .connect(&profile, "fixture", &task)?
            .backup(None)?
            .added,
        5
    );
    assert_eq!(producer.wechat_index(&task)?.verified, 5);
    assert_eq!(state.connect(&profile, "fixture", &task)?.sync()?.added, 5);
    let rows = state.rows(&profile.target)?;
    for (i, event) in events.iter().enumerate() {
        let name = names[i];
        let r = rows.iter().find(|r| r.name() == name).unwrap();
        let lookup = |c: &Card| state.match_card(&cfg, c, &task);
        let before = vault.state.lock().unwrap().requests.len();
        assert!(lookup(event).is_err());
        state.historical_fixture(r, event, 18000)?;
        let idx = state.wechat_index(&task)?;
        assert_eq!(idx.historical_preview, i + 1);
        assert_eq!(idx.status(r), Some(CardStatus::Missing));
        assert_eq!(idx.displayed_minute(r), Some(event.minute));
        assert!(!can_open(name));
        assert_eq!(recall_action(name), Some(RecallAction::Preview));
        let mut wrong = event.clone();
        wrong.minute += 1;
        assert!(lookup(&wrong).is_err());
        assert!(lookup(&card("Other", name, "4.0K")).is_err());
        assert!(lookup(&card("Chat", name, "4.1K")).is_err());
        assert!(
            state
                .recall_choice(lookup(event)?, "fixture", &task, |_| Ok(false))
                .is_err()
        );
        assert_eq!(before, vault.state.lock().unwrap().requests.len());
        let restored = state.recall_choice(lookup(event)?, "fixture", &task, |_| Ok(true))?;
        assert_eq!(restored.checked_path(&state)?, dest.join(name));
        assert_eq!(fs::read(dest.join(name))?, fs::read(maker.join(name))?);
        assert!(lookup(event).is_err());
        // The independent local backup must work as well, without historical data.
        fs::remove_file(maker.join(name))?;
        let live = producer.match_card(&cfg, event, &task)?;
        let original = producer.recall_choice(live, "fixture", &task, |_| Ok(true))?;
        assert_eq!(original.checked_path(&producer)?, maker.join(name));
        assert_eq!(fs::read(maker.join(name))?, fs::read(dest.join(name))?);
    }
    let idx = state.wechat_index(&task)?;
    assert_eq!(
        (
            idx.verified,
            idx.historical,
            idx.historical_preview,
            idx.present,
            idx.missing
        ),
        (0, 5, 5, 5, 0)
    );
    Ok(())
}
