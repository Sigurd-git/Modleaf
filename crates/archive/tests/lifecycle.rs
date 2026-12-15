use anyhow::Result;
use leaf_archive::*;
use std::{fs, os::unix::fs::symlink, path::PathBuf};
use tempfile::TempDir;

struct Lab {
    tmp: TempDir,
    state: State,
    p: Profile,
    path: PathBuf,
}
fn setup() -> Result<Lab> {
    let tmp = tempfile::tempdir()?;
    let base = tmp.path().canonicalize()?;
    let state = State::new(&base.join("home"), &base.join("data"))?;
    let path = plugin(Source::Wechat)
        .root(&state.home)
        .unwrap()
        .join("test/msg/file/2022-01/notes.txt");
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(&path, b"not a real attachment")?;
    filetime::set_file_mtime(&path, filetime::FileTime::from_unix_time(1_640_995_200, 0))?;
    let policy = Policy {
        minimum_mib: 0,
        sources: [Source::Wechat].into(),
        ..Default::default()
    };
    let p = Profile::folder("Lab".into(), &base, policy)?;
    let mut settings = Settings::default();
    settings.upsert(p.clone())?;
    state.save(&settings)?;
    Ok(Lab {
        tmp,
        state,
        p,
        path,
    })
}

#[test]
fn immutable_backup_preview_and_non_overwriting_restore() -> Result<()> {
    let Lab {
        tmp,
        state,
        p,
        path,
    } = setup()?;
    let other = path.with_file_name("another.txt");
    fs::hard_link(&path, &other)?;
    let task = Task::default();
    let mut archive = state.connect(&p, "", &task)?;
    assert_eq!(archive.backup(None)?.added, 1);
    assert_eq!(archive.backup(None)?.unchanged, 1);
    let r = state.rows(&p.target)?.remove(0);
    assert_eq!(r.paths.len(), 2);
    archive.verify(&r)?;
    let preview = archive.preview(&r)?;
    assert!(state.remove_preview(&r)?);
    assert!(!preview.exists());
    let preview = archive.preview(&r)?;
    fs::write(&preview, b"edited by user")?;
    assert_eq!(state.trim(&p, i64::MAX)?, 0);
    assert!(preview.exists());
    let copy = archive.export(&r, tmp.path())?;
    assert!(archive.export(&r, tmp.path()).is_err());
    assert_eq!(fs::read(&copy)?, fs::read(&path)?);
    fs::remove_file(&other)?;
    fs::write(&path, b"unrelated")?;
    assert!(archive.restore(&r).is_err());
    assert_eq!(fs::read(&path)?, b"unrelated");
    assert!(!other.exists());
    fs::remove_file(&path)?;
    archive.restore(&r)?;
    assert_eq!(files::stamp(&path)?, files::stamp(&other)?);
    assert_eq!(fs::read(path)?, b"not a real attachment");
    assert_eq!(
        state.presence(&state.settings()?, &r, true),
        Presence::Restored
    );
    Ok(())
}
#[test]
fn remote_index_rebuild_and_missing_object_repair() -> Result<()> {
    let Lab {
        tmp,
        state,
        p,
        path,
    } = setup()?;
    let task = Task::default();
    let mut a = state.connect(&p, "", &task)?;
    a.backup(None)?;
    let row = state.rows(&p.target)?.remove(0);
    let second = State::new(&state.home, &tmp.path().canonicalize()?.join("other-data"))?;
    second.save(&state.settings()?)?;
    let mut fresh = second.connect(&p, "", &task)?;
    assert_eq!(fresh.sync()?.added, 1);
    assert_eq!(fresh.sync()?.unchanged, 1);
    let Backend::Folder { vault } = &p.backend else {
        unreachable!()
    };
    let object = vault.join(row.object());
    fs::remove_file(&object)?;
    assert_eq!(a.backup(None)?.added, 1);
    fresh.verify(&row)?;
    let damaged = vec![1; row.bytes as usize];
    fs::write(&object, &damaged)?;
    fs::remove_file(&path)?;
    assert!(fresh.restore(&row).is_err());
    assert!(!path.exists());
    assert!(fresh.preview(&row).is_err());
    fs::write(&object, b"not a real attachment")?;
    fs::write(vault.join(row.manifest()), b"{}")?;
    assert!(fresh.restore(&row).is_err());
    assert!(!path.exists());
    Ok(())
}
#[test]
fn refuse_links_and_cancellation() -> Result<()> {
    let Lab {
        tmp,
        state,
        p,
        path,
    } = setup()?;
    let task = Task::default();
    let mut a = state.connect(&p, "", &task)?;
    a.backup(None)?;
    let row = state.rows(&p.target)?.remove(0);
    let outside = tmp.path().join("unrelated");
    fs::create_dir(&outside)?;
    let parent = path.parent().unwrap();
    fs::rename(parent, tmp.path().join("held"))?;
    symlink(&outside, parent)?;
    assert!(a.restore(&row).is_err());
    assert!(fs::read_dir(outside)?.next().is_none());
    assert!(
        state
            .scan(&state.settings()?, &p.policy, &task)?
            .candidates
            .is_empty()
    );
    task.cancel();
    assert!(a.verify(&row).is_err());
    Ok(())
}
#[test]
fn sync_preserves_local_settings_and_does_not_grant_recall() -> Result<()> {
    let Lab { tmp, state, p, .. } = setup()?;
    let task = Task::default();
    state.connect(&p, "", &task)?.backup(None)?;
    let rows = state.rows(&p.target)?;
    assert_eq!(rows.len(), 1);
    let second = State::new(&state.home, &tmp.path().canonicalize()?.join("new-data"))?;
    let mut settings = Settings::default();
    settings.upsert(p.clone())?;
    second.save(&settings)?;
    let mut copy = second.connect(&p, "", &task)?;
    assert_eq!(copy.sync()?.added, 1);
    assert_eq!(copy.sync()?.added, 0);
    assert_eq!(second.rows(&p.target)?, rows);
    assert_eq!(second.settings()?, settings);
    assert!(!settings.recall_enabled);
    assert_eq!(second.wechat_index(&task)?.verified, 0);
    Ok(())
}
#[test]
fn sources_allow_only_attachment_and_session_paths() {
    for src in Source::ALL {
        plugin(src).manifest().validate().unwrap();
    }
    let w = plugin(Source::Wechat);
    assert!(w.kind("x/msg/file/2020-01/data.pdf").is_some());
    for bad in [
        "x/msg/file/../evil.pdf",
        "x/msg/file/2020-01/.secret.pdf",
        "x/msg/file/2020-01/data.db",
        "x/msg/attach/a/b/Img/p_t.dat",
        "x/msg/file/2020-01/..\\key.pdf",
    ] {
        assert!(w.kind(bad).is_none())
    }
    assert!(
        plugin(Source::Outlook)
            .root(std::path::Path::new("/"))
            .is_none()
    );
    assert!(!plugin(Source::Outlook).release_supported());
    assert!(plugin(Source::Codex).kind("auth.json").is_none());
    assert!(
        plugin(Source::ClaudeCode)
            .kind("credentials.json")
            .is_none()
    );
}

#[test]
fn interruption_mid_copy_cannot_publish_manifest_and_preview_does_not_block_backup() -> Result<()> {
    use std::sync::{Arc, Weak};
    let lab = setup()?;
    let task = Arc::new_cyclic(|this: &Weak<Task>| {
        let this = this.clone();
        Task::new(move |p| {
            if p.phase == "正在上传" && p.done > 0 && p.done < p.bytes {
                this.upgrade().unwrap().cancel()
            }
        })
    });
    let body = vec![0x7f; 3 * 1024 * 1024];
    fs::write(&lab.path, &body)?;
    filetime::set_file_mtime(
        &lab.path,
        filetime::FileTime::from_unix_time(1_640_995_200, 0),
    )?;
    assert!(lab.state.connect(&lab.p, "", &task)?.backup(None).is_err());
    assert!(task.cancelled());
    assert_eq!(fs::read(&lab.path)?, body);
    assert!(lab.state.rows(&lab.p.target)?.is_empty());
    let state = lab.state.clone();
    let profile = lab.p.clone();
    let task = Task::default().on_saved(move |r| {
        let preview = Task::default();
        let mut reader = state.connect(&profile, "", &preview).unwrap();
        let file = reader.preview(r).unwrap();
        assert_eq!(state.cached_preview(r).unwrap(), Some(file));
    });
    let mut a = lab.state.connect(&lab.p, "", &task)?;
    assert_eq!(a.backup(None)?.added, 1);
    let snapshot = lab.state.settings()?;
    let mut newer = snapshot.clone();
    newer.disabled.insert(Source::Outlook);
    lab.state.save_checked(Some(&snapshot), &newer)?;
    assert!(lab.state.save_checked(Some(&snapshot), &snapshot).is_err());
    assert_eq!(lab.state.settings()?, newer);
    Ok(())
}

fn history_card() -> Card {
    Card {
        chat: "Lab group".into(),
        name: "notes.txt".into(),
        size: "21B".into(),
        minute: 26_678_401,
    }
}

fn enable(state: &State) -> Result<Settings> {
    let mut s = state.settings()?;
    s.recall_enabled = true;
    state.save(&s)?;
    Ok(s)
}

#[test]
fn backup_enqueues_only_local_receipts_and_signed_finder_selection_is_required() -> Result<()> {
    let Lab {
        tmp,
        state,
        p,
        path,
    } = setup()?;
    let s = enable(&state)?;
    let task = Task::default();
    assert_eq!(state.connect(&p, "", &task)?.backup(None)?.added, 1);
    let mut pending = state.history_jobs(&s, HistoryScope::Backups, &task)?;
    assert_eq!(pending.len(), 1);
    let job = pending.remove(0);
    let c = history_card();
    assert!(job.matches(&c));
    assert!(
        state
            .associate_history(&job, &c, &path.with_file_name("elsewhere.txt"), &task)
            .is_err()
    );
    let mut wrong = c.clone();
    wrong.size = "22B".into();
    assert!(state.associate_history(&job, &wrong, &path, &task).is_err());
    let stopped = Task::default();
    stopped.cancel();
    assert!(state.associate_history(&job, &c, &path, &stopped).is_err());
    assert_eq!(state.wechat_index(&task)?.verified, 0);

    let fresh = State::new(&state.home, &tmp.path().canonicalize()?.join("fresh"))?;
    fresh.save(&s)?;
    assert_eq!(fresh.connect(&p, "", &task)?.sync()?.added, 1);
    assert!(
        fresh
            .history_jobs(&s, HistoryScope::Backups, &task)?
            .is_empty()
    );
    let old = fresh
        .history_jobs(&s, HistoryScope::Existing, &task)?
        .remove(0);
    assert!(fresh.associate_history(&old, &c, &path, &task)?);
    assert!(!fresh.associate_history(&old, &c, &path, &task)?);
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    assert_eq!(fresh.wechat_index(&task)?.present, 1);
    assert!(state.associate_history(&job, &c, &path, &task)?);
    assert!(
        state
            .history_jobs(&s, HistoryScope::Backups, &task)?
            .is_empty()
    );
    assert!(state.match_card(&s, &c, &task).is_err());
    let r = state.rows(&p.target)?.remove(0);
    let seal = state
        .root(&p.target)?
        .join("wechat-search")
        .join(r.filename());
    let data = fs::read(&seal)?;
    let text = String::from_utf8(data.clone())?;
    assert!(!text.contains(&c.chat) && !text.contains(&c.name));
    fs::remove_file(&path)?;
    assert!(state.match_card(&s, &c, &task).is_ok());
    for mut invalid in [c.clone(), c.clone()].into_iter().enumerate() {
        if invalid.0 == 0 {
            invalid.1.chat.push('x')
        } else {
            invalid.1.minute += 1
        }
        assert!(state.match_card(&s, &invalid.1, &task).is_err());
    }
    let mut changed: serde_json::Value = serde_json::from_slice(&data)?;
    changed["minute"] = (c.minute + 1).into();
    fs::write(&seal, serde_json::to_vec(&changed)?)?;
    assert!(state.match_card(&s, &c, &task).is_err());
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    assert!(fresh.match_card(&s, &c, &task).is_ok());
    Ok(())
}

#[test]
fn interrupted_search_can_resume_but_a_completed_miss_requires_explicit_recheck() -> Result<()> {
    let Lab {
        tmp: _keep,
        state,
        p,
        path,
    } = setup()?;
    let s = enable(&state)?;
    let task = Task::default();
    state.connect(&p, "", &task)?.backup(None)?;
    let job = state
        .history_jobs(&s, HistoryScope::Backups, &task)?
        .remove(0);
    let cancel = Task::default();
    cancel.cancel();
    assert!(state.keep_archive_only(&job, &cancel).is_err());
    assert_eq!(
        state.history_jobs(&s, HistoryScope::Backups, &task)?.len(),
        1
    );
    state.keep_archive_only(&job, &task)?;
    // A new process and even a matching passive observation cannot promote it.
    let reopened = State::new(&state.home, &state.data)?;
    // Put the preview inside the synthetic 2022-01 folder in every time zone.
    let c = Card {
        minute: 1_642_204_800 / 60,
        ..history_card()
    };
    assert_eq!(reopened.observe_preview(&s, &c, &c.name)?, 1);
    assert_eq!(reopened.wechat_index(&task)?.verified, 0);
    assert!(
        reopened
            .history_jobs(&s, HistoryScope::Backups, &task)?
            .is_empty()
    );
    let retry = reopened
        .history_jobs(&s, HistoryScope::Existing, &task)?
        .remove(0);
    assert!(reopened.associate_history(&retry, &c, &path, &task)?);
    assert_eq!(reopened.wechat_index(&task)?.present, 1);
    assert!(
        reopened
            .history_jobs(&s, HistoryScope::Existing, &task)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn queued_search_rechecks_settings_new_collisions_and_content() -> Result<()> {
    let Lab {
        tmp: _tmp,
        state,
        p,
        path,
    } = setup()?;
    let s = enable(&state)?;
    let task = Task::default();
    state.connect(&p, "", &task)?.backup(None)?;
    let job = state
        .history_jobs(&s, HistoryScope::Backups, &task)?
        .remove(0);
    let c = history_card();
    let mut paused = s.clone();
    paused.recall_enabled = false;
    state.save(&paused)?;
    assert!(state.associate_history(&job, &c, &path, &task).is_err());
    state.save(&s)?;
    let other = path
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("2024-01/NOTES(3).txt");
    fs::create_dir_all(other.parent().unwrap())?;
    fs::write(&other, fs::read(&path)?)?;
    assert!(state.associate_history(&job, &c, &path, &task).is_err());
    assert!(
        state
            .history_jobs(&s, HistoryScope::Existing, &task)?
            .is_empty()
    );
    fs::remove_file(other)?;
    fs::write(&path, b"an edited file version")?;
    assert!(state.associate_history(&job, &c, &path, &task).is_err());
    assert_eq!(state.wechat_index(&task)?.verified, 0);
    assert!(
        state
            .history_jobs(&s, HistoryScope::Existing, &task)?
            .is_empty()
    );
    Ok(())
}

#[test]
fn only_the_proven_pair_of_hard_links_can_be_recalled() -> Result<()> {
    let Lab {
        tmp: _tmp,
        state,
        p,
        path,
    } = setup()?;
    let s = enable(&state)?;
    let task = Task::default();
    let alias = "second/Message/MessageTemp/example/File/notes(1).txt";
    let alt = legacy_root(&state.home).join(alias);
    fs::create_dir_all(alt.parent().unwrap())?;
    fs::hard_link(&path, &alt)?;
    let mut archive = state.connect(&p, "", &task)?;
    assert_eq!(archive.backup(None)?.added, 1);
    let job = state
        .history_jobs(&s, HistoryScope::Backups, &task)?
        .remove(0);
    let c = history_card();
    assert!(state.associate_history(&job, &c, &path, &task)?);
    assert_eq!(state.wechat_index(&task)?.present, 1);
    let r = state.rows(&p.target)?.remove(0);
    let linked = r.migrate(vec![alias.into()])?;
    let Backend::Folder { vault } = &p.backend else {
        unreachable!()
    };
    fs::remove_file(&path)?;
    assert!(state.match_card(&s, &c, &task).is_err());
    fs::remove_file(&alt)?;
    // Neither link remains but the exact expanded manifest isn't published yet.
    assert!(state.match_card(&s, &c, &task).is_err());
    files::json(&vault.join(linked.manifest()), &linked, false)?;
    assert_eq!(archive.sync()?.added, 1);
    let ix = state.wechat_index(&task)?;
    assert_eq!((ix.documents, ix.missing), (1, 1));
    let choice = state.match_card(&s, &c, &task)?;
    assert_eq!(choice.row(), &linked);
    let restored = state.recall_choice(choice, "", &task, |_| Ok(true))?;
    assert_eq!(restored.checked_path(&state)?, path);
    assert_eq!(files::stamp(&path)?, files::stamp(&alt)?);
    fs::remove_file(&alt)?;
    assert!(restored.checked_path(&state).is_err());
    Ok(())
}

#[test]
fn absent_search_size_still_requires_the_exact_path_and_a_valid_click_size() -> Result<()> {
    let Lab {
        tmp: _tmp,
        state,
        p,
        path,
    } = setup()?;
    let s = enable(&state)?;
    let t = Task::default();
    state.connect(&p, "", &t)?.backup(None)?;
    let job = state.history_jobs(&s, HistoryScope::Backups, &t)?.remove(0);
    let mut evidence = history_card();
    evidence.size.clear();
    assert!(job.matches(&evidence));
    assert!(
        state
            .associate_history(&job, &evidence, &path.with_file_name("notes(1).txt"), &t)
            .is_err()
    );
    assert!(state.associate_history(&job, &evidence, &path, &t)?);
    assert!(!state.associate_history(&job, &evidence, &path, &t)?);
    fs::remove_file(&path)?;
    assert!(state.match_card(&s, &evidence, &t).is_err());
    let mut wrong = history_card();
    wrong.size = "20B".into();
    assert!(state.match_card(&s, &wrong, &t).is_err());
    assert!(state.match_card(&s, &history_card(), &t).is_ok());
    Ok(())
}
