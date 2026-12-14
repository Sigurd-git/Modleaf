use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Pending {
    pub entry: Record,
    pub original: Stamp,
}

impl Pending {
    pub fn read(path: &Path) -> Result<Self> {
        let p: Self = serde_json::from_slice(&fs::small(path, 2 * LIMIT)?)?;
        p.entry.validate(&p.entry.target)?;
        ensure!(
            fs::filename(path)? == format!("{}.json", p.entry.id)
                && plugin(p.entry.source).release_supported()
                && valid_stamp(&p.original, &p.entry),
            "无效的恢复日志"
        );
        Ok(p)
    }
}

pub(crate) fn valid_stamp(stamp: &Stamp, record: &Record) -> bool {
    i32::try_from(stamp.device).is_ok()
        && stamp.size == record.bytes
        && stamp.links >= record.paths.len() as u64
        && (0..1_000_000_000).contains(&stamp.mnanos)
        && (0..1_000_000_000).contains(&stamp.cnanos)
}

#[derive(Default, Serialize)]
pub struct Audit {
    pub connections: usize,
    pub policies: usize,
    pub active_schedules: usize,
    pub targets: usize,
    pub valid: usize,
    pub invalid: usize,
    pub compressed: usize,
    pub migrations: usize,
    pub by_source: BTreeMap<Source, usize>,
    pub unique_objects: usize,
    pub gallery: usize,
    pub pending: usize,
}

fn present(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn group_id(name: &str) -> bool {
    name.len() == 36 && uuid::Uuid::try_parse(name).is_ok()
}

fn check_layout(path: &Path) -> bool {
    ["records", "releases", "policy.json"]
        .into_iter()
        .any(|name| present(&path.join(name)))
}

// macOS uses AttachmentArchive/<connection UUID>/records. Go desktops use
// attachment-archive/<connection UUID>/<target hash>/records.
pub fn groups(path: &Path) -> Result<Vec<PathBuf>> {
    fs::directory(path, false)?;
    if check_layout(path) {
        return Ok(vec![path.to_owned()]);
    }
    let mut roots = Vec::new();
    for candidate in fs::list(path)? {
        let Ok(name) = fs::filename(&candidate) else {
            continue;
        };
        if !group_id(name) && !valid_sha(name) {
            continue;
        }
        if fs::directory(&candidate, false).is_err() {
            // Let the importer count this group without following a link
            // or losing the safely discoverable directories beside it.
            roots.push(candidate);
            continue;
        }
        if check_layout(&candidate) {
            roots.push(candidate.clone());
        }
        if group_id(name) {
            for nested in fs::list(&candidate)? {
                if fs::filename(&nested).is_ok_and(valid_sha) {
                    roots.push(nested);
                }
            }
        }
    }
    Ok(roots)
}

pub fn entries(root: &Path, folder: &str) -> Result<Vec<PathBuf>> {
    Ok(fs::absent(fs::list(&root.join(folder)))?
        .unwrap_or_default()
        .into_iter()
        .filter(|path| {
            !path
                .file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
        })
        .collect())
}

pub(crate) fn read_catalog(
    root: &Path,
    target: Option<&str>,
) -> Result<(Vec<(Record, PathBuf)>, usize)> {
    let records = root.join("records");
    let Some(directory) = fs::absent(fs::CatalogDirectory::open(&records))? else {
        return Ok((Vec::new(), 0));
    };
    let mut by_id: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    let mut invalid = 0;
    for path in entries(root, "records")? {
        match fs::filename(&path) {
            Ok(name) if manifest_name(name) => {
                let (id, _) = name.split_once('.').context("清单名称无效")?;
                by_id.entry(id.to_owned()).or_default().push(path);
            }
            _ => invalid += 1,
        }
    }
    let mut valid = Vec::with_capacity(by_id.len());
    for files in by_id.into_values() {
        if files.len() != 1 {
            invalid += files.len();
            continue;
        }
        let file = files.into_iter().next().context("缺少清单文件")?;
        let record = directory
            .small(&file, LIMIT)
            .and_then(|data| Record::decode(&data, fs::filename(&file)?, target));
        match record {
            Ok(record) => valid.push((record, file)),
            Err(_) => invalid += 1,
        }
    }
    directory.finish()?;
    Ok((valid, invalid))
}

pub fn audit(root: &Path) -> Result<Audit> {
    let mut report = Audit::default();
    let mut targets = BTreeSet::new();
    let mut objects = BTreeSet::new();
    let mut rows = Vec::new();
    for dir in groups(root)? {
        if fs::directory(&dir, false).is_err() {
            report.invalid += 1;
            continue;
        }
        report.connections += 1;
        match fs::absent(fs::small(&dir.join("policy.json"), LIMIT)) {
            Ok(Some(data)) => match serde_json::from_slice::<Policy>(&data) {
                Ok(policy) if policy.validate().is_ok() => {
                    report.policies += 1;
                    report.active_schedules += usize::from(policy.scheduled);
                }
                _ => report.invalid += 1,
            },
            Ok(None) => {}
            Err(_) => report.invalid += 1,
        }
        let target = fs::filename(&dir).ok().filter(|name| valid_sha(name));
        match read_catalog(&dir, target) {
            Ok((valid, invalid)) => {
                report.invalid += invalid;
                for (r, _) in valid {
                    targets.insert(r.target.clone());
                    objects.insert(r.sha256.clone());
                    report.valid += 1;
                    report.compressed += usize::from(r.compressed());
                    report.migrations += usize::from(r.migration.is_some());
                    *report.by_source.entry(r.source).or_default() += 1;
                    rows.push(r);
                }
            }
            Err(_) => report.invalid += 1,
        }
        match entries(&dir, "releases") {
            Ok(files) => {
                for file in files {
                    if Pending::read(&file).is_ok() {
                        report.pending += 1;
                    } else {
                        report.invalid += 1;
                    }
                }
            }
            Err(_) => report.invalid += 1,
        }
    }
    report.targets = targets.len();
    report.unique_objects = objects.len();
    report.gallery = gallery(rows).len();
    Ok(report)
}
