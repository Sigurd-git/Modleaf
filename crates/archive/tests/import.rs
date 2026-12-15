use anyhow::Result;
use leaf_archive::*;
use serde_json::json;
use std::{
    fs,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
};
use tempfile::TempDir;

const A: &str = "10000000-0000-4000-8000-000000000001";
const B: &str = "10000000-0000-4000-8000-000000000002";
const BAD: &str = "90000000-0000-4000-8000-000000000009";

struct Lab {
    tmp: TempDir,
    state: State,
    root: PathBuf,
}

impl Lab {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let path = files::absolute(tmp.path())?;
        let state = State::new(&path.join("home"), &path.join("modleaf"))?;
        let root = state.legacy();
        fs::create_dir_all(&root)?;
        Ok(Self { tmp, state, root })
    }

    fn origin(&self, id: &str, label: &str) -> Result<(PathBuf, Network)> {
        let conn = Network {
            endpoint: format!("https://{label}.example.invalid/dav"),
            username: "an-account".into(),
            root: "/root".into(),
            ..Default::default()
        };
        let path = self.root.join(id);
        let mut all: Vec<serde_json::Value> = self
            .root
            .parent()
            .map(|dir| dir.join("connections.json"))
            .filter(|file| file.is_file())
            .map(|file| serde_json::from_slice(&fs::read(file).unwrap()).unwrap())
            .unwrap_or_default();
        all.push(json!({
            "id": id, "name": label, "endpoint": conn.endpoint, "remotePath": conn.root,
            "username": conn.username, "kind": "webdav", "password": "synthetic-do-not-adopt"
        }));
        write_json(&self.root.parent().unwrap().join("connections.json"), &all)?;
        write_json(
            &path.join("policy.json"),
            &Policy {
                connection: Some(id.into()),
                sources: [Source::Wechat, Source::Whatsapp].into(),
                scheduled: true,
                ..Default::default()
            },
        )?;
        Ok((path, conn))
    }
}

fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, data)?;
    Ok(())
}

fn write_json(path: &Path, value: &impl serde::Serialize) -> Result<()> {
    write_file(path, &serde_json::to_vec(value)?)
}

fn row(target: &str, name: &str, payload: &[u8]) -> Record {
    Candidate {
        source: Source::Wechat,
        paths: vec![format!("test/msg/file/2025-03/{name}.pdf")],
        stamp: Stamp {
            device: 42,
            inode: 17,
            size: payload.len() as u64,
            blocks: 1,
            links: 1,
            mtime: 1_730_000_000,
            mnanos: 4,
            ctime: 1_730_000_001,
            cnanos: 5,
        },
        session: None,
    }
    .record(target, &sha(payload))
    .unwrap()
}

fn old_row(folder: &Path, row: &Record) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(row)?;
    write_file(&folder.join(row.manifest()), &bytes)?;
    Ok(bytes)
}

#[test]
fn import_tolerates_bad_entries_and_preserves_valid_legacy_metadata() -> Result<()> {
    let lab = Lab::new()?;
    let (old, net) = lab.origin(A, "alpha")?;
    let target = net.identity("Harborleaf-Archive")?;
    let restored = row(&target, "restored", b"first artificial payload");
    let observation = row(&target, "observed", b"second artificial payload");
    let old_bytes = old_row(&old, &restored)?;
    old_row(&old, &observation)?;
    write_file(&old.join("records").join(format!("{BAD}.json")), b"broken")?;
    write_file(&old.join("records").join("readme.txt"), b"not a manifest")?;
    // These hidden macOS files are not catalog entries.
    write_file(&old.join("records/.DS_Store"), b"leave alone")?;
    let restored_mark = old.join("restored").join(format!("{}.json", restored.id));
    write_file(&restored_mark, b"")?;
    write_file(
        &old.join("restored").join(format!("{BAD}.json")),
        b"not a valid marker",
    )?;
    let stamp = Stamp {
        inode: 99,
        ..observation.stamp
    };
    let observed_tag = sha(format!("{target}\0wechat/{}", observation.paths[0]));
    write_json(
        &old.join("observed").join(format!("{observed_tag}.json")),
        &json!({"recordID": observation.id, "stamp": stamp}),
    )?;
    write_json(
        &old.join("observed")
            .join(format!("{}.json", "1".repeat(64))),
        &json!({"recordID": observation.id, "stamp": stamp}),
    )?;
    write_json(&old.join("last-attempt.json"), &999)?;
    write_json(
        &old.join("attempts").join(format!("{}.json", sha(&target))),
        &1234.75,
    )?;

    let edited = old.join("preview").join(&restored.id).join(restored.name());
    let untouched = old
        .join("preview")
        .join(&observation.id)
        .join(observation.name());
    write_file(&edited, b"local edits must stay")?;
    write_file(&untouched, b"second artificial payload")?;

    let report = lab.state.import(&lab.root, None)?;
    assert_eq!(
        (
            report.profiles,
            report.inserted,
            report.invalid,
            report.paused
        ),
        (1, 2, 4, 1)
    );
    assert_eq!(
        (report.restored, report.observations, report.attempts),
        (1, 1, 1)
    );
    let settings = lab.state.settings()?;
    let profile = settings.selected(Some(&target))?;
    assert!(!profile.policy.scheduled);
    assert_eq!(profile.backend, Backend::Detached);
    assert_eq!(lab.state.suggested_network(profile)?, Some(net));
    let active_json = fs::read_to_string(lab.state.data.join("settings.json"))?;
    assert!(!active_json.contains("synthetic-do-not-adopt") && !active_json.contains("an-account"));
    assert_eq!(lab.state.attempt(&target)?, Some(APPLE_EPOCH + 1234));
    assert_eq!(lab.state.observation(&observation)?, Some(stamp));
    assert_eq!(
        fs::read(lab.state.root(&target)?.join(restored.manifest()))?,
        old_bytes
    );
    assert_eq!(
        fs::read(
            lab.state
                .root(&target)?
                .join("restored")
                .join(format!("{}.json", restored.id))
        )?,
        b""
    );
    assert_eq!(fs::read(&edited)?, b"local edits must stay");
    assert_eq!(fs::read(&untouched)?, b"second artificial payload");
    assert_eq!(fs::read(restored_mark)?, b"");
    assert!(!lab.state.root(&target)?.join("preview").exists());
    write_json(
        &lab.state.root(&target)?.join("last-attempt.json"),
        &(APPLE_EPOCH + 5000),
    )?;
    let repeat = lab.state.import(&lab.root, None)?;
    assert_eq!(
        (repeat.inserted, repeat.existing, repeat.attempts),
        (0, 2, 0)
    );
    assert_eq!(lab.state.attempt(&target)?, Some(APPLE_EPOCH + 5000));
    Ok(())
}

#[test]
fn only_exact_canonical_legacy_records_gain_an_offline_card_proof() -> Result<()> {
    let lab = Lab::new()?;
    let (old, net) = lab.origin(A, "legacy")?;
    let target = net.identity("Harborleaf-Archive")?;
    let r = row(&target, "report", b"test document");
    let bytes = old_row(&old, &r)?;
    let task = Task::default();
    let index = |refresh| lab.state.wechat_index(refresh, &task);
    let detached = Lab::new()?;
    let external = detached.tmp.path().join(A);
    old_row(&external, &r)?;
    assert_eq!(detached.state.import(&external, None)?.inserted, 1);
    assert_eq!(detached.state.wechat_index(true, &task)?.unverified, 1);

    assert_eq!(lab.state.import(&lab.root, None)?.inserted, 1);
    assert_eq!(index(false)?.verified, 1);
    let cfg = lab.state.settings()?;
    assert!(!cfg.recall_enabled && cfg.wechat.is_empty() && cfg.trusted_chats.is_empty());
    let proof = lab
        .state
        .root(&target)?
        .join("wechat-cards-v1")
        .join(format!("{}.sha256", r.id));
    let original = fs::read(&proof)?;
    assert_eq!(original.len(), 64);
    fs::remove_file(&proof)?;
    // Simulate v0.2 with an absent, changed, then valid original manifest.
    assert_eq!(index(false)?.unverified, 1);
    let legacy = old.join(r.manifest());
    fs::remove_file(&legacy)?;
    assert_eq!(index(true)?.added, 0);
    let mut changed = r.clone();
    changed.archived += 10.;
    old_row(&old, &changed)?;
    assert_eq!(lab.state.import(&lab.root, None)?.existing, 1);
    assert_eq!(index(true)?.verified, 0);
    assert!(!proof.exists());
    fs::write(&legacy, &bytes)?;
    assert_eq!(index(true)?.added, 1);
    assert_eq!(index(true)?.added, 0);
    assert_eq!(fs::read(&proof)?, original);
    fs::write(&proof, "invalid")?;
    assert_eq!(index(true)?.unverified, 1);
    assert_eq!(fs::read(&proof)?, b"invalid");
    fs::remove_file(&proof)?;
    symlink(&legacy, &proof)?;
    assert_eq!(index(true)?.unverified, 1);
    assert_eq!(fs::read(&legacy)?, bytes);
    assert_eq!(cfg, lab.state.settings()?);
    Ok(())
}

#[test]
fn conflicting_active_wechat_policies_are_disabled_without_hiding_either_catalog() -> Result<()> {
    let lab = Lab::new()?;
    let (first, a) = lab.origin(A, "alpha")?;
    let (second, b) = lab.origin(B, "beta")?;
    let a = a.identity("Harborleaf-Archive")?;
    let b = b.identity("Harborleaf-Archive")?;
    let row_a = row(&a, "first", b"payload A");
    let row_b = row(&b, "second", b"payload B");
    old_row(&first, &row_a)?;
    old_row(&second, &row_b)?;
    let report = lab.state.import(&lab.root, None)?;
    assert_eq!(
        (
            report.profiles,
            report.recognized,
            report.paused,
            report.wechat_conflicts
        ),
        (2, 2, 2, 2)
    );
    let settings = lab.state.settings()?;
    for key in [&a, &b] {
        let profile = settings.selected(Some(key))?;
        assert!(!profile.policy.scheduled);
        assert_eq!(profile.policy.sources, [Source::Whatsapp].into());
        let old: Policy = serde_json::from_slice(&fs::read(
            profile.previous.as_ref().unwrap().join("policy.json"),
        )?)?;
        assert!(old.scheduled && old.sources.contains(&Source::Wechat));
    }
    assert_eq!(lab.state.rows(&a)?, [row_a]);
    assert_eq!(lab.state.rows(&b)?, [row_b]);
    Ok(())
}

#[test]
fn read_only_inventory_excludes_ambiguous_and_unreadable_entries() -> Result<()> {
    let lab = Lab::new()?;
    let target = sha("catalog");
    let good = row(&target, "valid", b"valid");
    let other = row(&target, "duplicate", b"duplicated claim");
    let dir = lab.state.root(&target)?;
    old_row(&dir, &good)?;
    let bytes = old_row(&dir, &other)?;
    write_file(
        &dir.join(other.manifest()).with_extension("codex-zstd"),
        &bytes,
    )?;
    write_file(&dir.join("records/not-a-record"), b"malformed")?;
    fs::create_dir_all(dir.join("records").join(format!("{BAD}.json")))?;
    let outside = files::absolute(lab.tmp.path())?.join("other-copy");
    fs::write(&outside, b"private fixture")?;
    let symlink_name = dir.join("records/90000000-0000-4000-8000-000000000010.json");
    symlink(&outside, &symlink_name)?;
    let (healthy, invalid) = lab.state.inventory(&target)?;
    assert_eq!(healthy, std::slice::from_ref(&good));
    assert_eq!(invalid, 5);
    assert!(lab.state.rows(&target).is_err());
    assert!(lab.state.record(&target, &other.id).is_err());
    assert_eq!(lab.state.record(&target, &good.id)?, good);
    assert_eq!(fs::read(&outside)?, b"private fixture");
    Ok(())
}

#[test]
fn nested_go_archives_import_without_overwriting_existing_conflicts() -> Result<()> {
    let lab = Lab::new()?;
    let target = sha("legacy Go target");
    let root = files::absolute(lab.tmp.path())?.join("attachment-archive");
    let group = root.join("a0000000-0000-4000-8000-000000000001");
    let old = group.join(&target);
    let recovered = row(&target, "notes", b"synthetic Go data");
    old_row(&old, &recovered)?;
    let competing = row(&target, "other", b"other authenticated record");
    let mut conflict = competing.clone();
    conflict.sha256 = sha("existing local version");
    old_row(&old, &competing)?;
    old_row(&lab.state.root(&target)?, &conflict)?;
    write_file(&group.join("directory"), b"Exports")?;
    let report = lab.state.import(&root, None)?;
    assert_eq!(
        (report.profiles, report.inserted, report.conflicts),
        (1, 1, 1)
    );
    let settings = lab.state.settings()?;
    assert_eq!(
        settings.selected(Some(&target))?.policy.directory,
        "Exports"
    );
    assert_eq!(lab.state.record(&target, &recovered.id)?, recovered);
    assert_eq!(lab.state.record(&target, &competing.id)?, conflict);
    assert_eq!(fs::read_to_string(group.join("directory"))?, "Exports");
    Ok(())
}

#[test]
#[ignore = "bulk durability fixture, run directly for a synthetic import measure"]
fn import_2640_records_in_one_batch() -> Result<()> {
    let lab = Lab::new()?;
    let (old, net) = lab.origin(A, "bulk")?;
    let target = net.identity("Harborleaf-Archive")?;
    for i in 0..2640 {
        let row = row(&target, &format!("item-{i}"), b"small synthetic payload");
        old_row(&old, &row)?;
    }
    let start = std::time::Instant::now();
    let report = lab.state.import(&lab.root, None)?;
    eprintln!(
        "2640 synthetic manifests committed in {:?}",
        start.elapsed()
    );
    assert_eq!((report.inserted, report.invalid), (2640, 0));
    assert_eq!(lab.state.rows(&target)?.len(), 2640);
    Ok(())
}
