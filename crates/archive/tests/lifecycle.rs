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
fn fixture_import_has_no_side_effects_and_pauses_scheduling() -> Result<()> {
    let Lab { tmp, state, p, .. } = setup()?;
    let task = Task::default();
    let mut a = state.connect(&p, "", &task)?;
    a.backup(None)?;
    let row = state.rows(&p.target)?.remove(0);
    let base = tmp.path().canonicalize()?.join("old-layout");
    let dir = base.join(new_id());
    fs::create_dir_all(dir.join("records"))?;
    let bytes = serde_json::to_vec(&row)?;
    fs::write(dir.join(row.manifest()), &bytes)?;
    let mut policy = p.policy.clone();
    policy.scheduled = true;
    files::json(&dir.join("policy.json"), &policy, false)?;
    assert_eq!(audit(&base)?.valid, 1);
    let second = State::new(&state.home, &tmp.path().canonicalize()?.join("new-data"))?;
    assert_eq!(second.import(&base, None)?.inserted, 1);
    assert_eq!(second.import(&base, None)?.existing, 1);
    assert!(!second.settings()?.profiles[0].policy.scheduled);
    assert_eq!(fs::read(dir.join(row.manifest()))?, bytes);
    assert_eq!(
        fs::read(second.root(&row.target)?.join(row.manifest()))?,
        bytes
    );
    assert!(serde_json::from_slice::<Policy>(&fs::read(dir.join("policy.json"))?)?.scheduled);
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
