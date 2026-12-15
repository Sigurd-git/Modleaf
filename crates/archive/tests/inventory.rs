use anyhow::Result;
use leaf_archive::*;
use std::{fs, os::unix::fs::symlink, path::Path};
use tempfile::TempDir;

const BAD: &str = "90000000-0000-4000-8000-000000000009";

struct Lab {
    tmp: TempDir,
    state: State,
}

impl Lab {
    fn new() -> Result<Self> {
        let tmp = tempfile::tempdir()?;
        let path = files::absolute(tmp.path())?;
        let state = State::new(&path.join("home"), &path.join("modleaf"))?;
        Ok(Self { tmp, state })
    }
}
fn write_file(path: &Path, data: &[u8]) -> Result<()> {
    fs::create_dir_all(path.parent().unwrap())?;
    fs::write(path, data)?;
    Ok(())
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

fn write_row(folder: &Path, row: &Record) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(row)?;
    write_file(&folder.join(row.manifest()), &bytes)?;
    Ok(bytes)
}

#[test]
fn read_only_inventory_excludes_ambiguous_and_unreadable_entries() -> Result<()> {
    let lab = Lab::new()?;
    let target = sha("catalog");
    let good = row(&target, "valid", b"valid");
    let other = row(&target, "duplicate", b"duplicated claim");
    let dir = lab.state.root(&target)?;
    write_row(&dir, &good)?;
    let bytes = write_row(&dir, &other)?;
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
#[ignore = "large synthetic archive with no personal data"]
fn reads_2640_records_offline() -> Result<()> {
    let lab = Lab::new()?;
    let mut settings = Settings::default();
    let p = Profile::folder("test".into(), lab.tmp.path(), Policy::default())?;
    settings.upsert(p.clone())?;
    lab.state.save(&settings)?;
    let root = lab.state.root(&p.target)?;
    for i in 0..2640 {
        write_row(
            &root,
            &row(&p.target, &format!("document-{i}"), &i64::to_be_bytes(i)),
        )?;
    }
    let index = lab.state.wechat_index(&Task::default())?;
    assert_eq!(index.documents, 2640);
    assert_eq!(index.verified, 0);
    assert_eq!(index.missing, 0);
    assert_eq!(index.unverified, 2640);
    Ok(())
}
