use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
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

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Observation {
    stamp: Stamp,
    #[serde(rename = "recordID")]
    record_id: String,
}

fn observation_name(row: &Record) -> String {
    format!(
        "{}.json",
        sha(format!(
            "{}\0{}/{}",
            row.target,
            row.source.key(),
            row.paths[0]
        ))
    )
}

impl State {
    pub(crate) fn observe(&self, row: &Record, stamp: Stamp) -> Result<()> {
        row.validate(&row.target)?;
        ensure!(valid_stamp(&stamp, row), "观察戳无效");
        let path = self
            .root(&row.target)?
            .join("observed")
            .join(observation_name(row));
        fs::json(
            &path,
            &Observation {
                stamp,
                record_id: row.id.clone(),
            },
            true,
        )
    }

    /// A validated advisory stamp. It is never proof of the current local
    /// file or of a verified server copy.
    pub fn observation(&self, row: &Record) -> Result<Option<Stamp>> {
        row.validate(&row.target)?;
        let file = self
            .root(&row.target)?
            .join("observed")
            .join(observation_name(row));
        let Some(data) = fs::absent(fs::small(&file, LIMIT))? else {
            return Ok(None);
        };
        let mark: Observation = serde_json::from_slice(&data)?;
        ensure!(
            mark.record_id == row.id && valid_stamp(&mark.stamp, row),
            "观察戳与清单不匹配"
        );
        Ok(Some(mark.stamp))
    }
}
