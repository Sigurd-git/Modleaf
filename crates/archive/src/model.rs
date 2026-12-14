use crate::{Media, Source, legacy_file, parts, plugin};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    fs::Metadata,
    os::unix::fs::MetadataExt,
};
use uuid::Uuid;

pub const LIMIT: u64 = 1_048_575;
pub const APPLE_EPOCH: i64 = 978_307_200;
pub fn sha(data: impl AsRef<[u8]>) -> String {
    format!("{:x}", Sha256::digest(data.as_ref()))
}
pub fn valid_sha(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
pub fn uuid(s: &str) -> bool {
    Uuid::parse_str(s).is_ok_and(|id| s == id.to_string().to_ascii_uppercase())
}
pub fn new_id() -> String {
    Uuid::new_v4().to_string().to_ascii_uppercase()
}
pub fn now() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000. - APPLE_EPOCH as f64
}
pub fn manifest_name(name: &str) -> bool {
    name.split_once('.')
        .is_some_and(|(stem, ext)| uuid(stem) && matches!(ext, "json" | "codex-zstd"))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default, rename_all = "camelCase")]
pub struct Policy {
    #[serde(rename = "connectionID", skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    pub directory: String,
    pub sources: BTreeSet<Source>,
    pub media: BTreeSet<Media>,
    pub minimum_days: u32,
    #[serde(rename = "minimumMiB")]
    pub minimum_mib: u64,
    pub interval_hours: u32,
    pub cache_hours: u32,
    pub scheduled: bool,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            connection: None,
            directory: "Harborleaf-Archive".into(),
            sources: BTreeSet::new(),
            media: Media::ALL.into(),
            minimum_days: 90,
            minimum_mib: 1,
            interval_hours: 24,
            cache_hours: 24,
            scheduled: false,
        }
    }
}
impl Policy {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            parts(&self.directory).is_some()
                && !self.media.is_empty()
                && (!self.scheduled || !self.sources.is_empty()),
            "请选择有效的目录、来源和类型"
        );
        ensure!(
            (1..=3650).contains(&self.minimum_days)
                && self.minimum_mib <= 102400
                && (1..=720).contains(&self.interval_hours)
                && (1..=720).contains(&self.cache_hours),
            "请检查归档天数、大小、计划间隔和预览保留时间"
        );
        Ok(())
    }
    pub fn due(&self, last: Option<i64>, time: i64) -> bool {
        self.scheduled
            && last.is_none_or(|t| time.saturating_sub(t) >= i64::from(self.interval_hours) * 3600)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
pub struct Stamp {
    pub device: i64,
    pub inode: u64,
    pub size: u64,
    pub blocks: u64,
    pub links: u64,
    pub mtime: i64,
    pub mnanos: i64,
    pub ctime: i64,
    pub cnanos: i64,
}
impl Stamp {
    pub fn of(m: &Metadata) -> Self {
        Self {
            device: m.dev() as i32 as i64,
            inode: m.ino(),
            size: m.size(),
            blocks: m.blocks(),
            links: m.nlink(),
            mtime: m.mtime(),
            mnanos: m.mtime_nsec(),
            ctime: m.ctime(),
            cnanos: m.ctime_nsec(),
        }
    }
    pub fn key(&self) -> (i64, u64) {
        (self.device, self.inode)
    }
    pub fn same_file(&self, other: &Self) -> bool {
        self.key() == other.key()
            && self.size == other.size
            && self.mtime == other.mtime
            && self.mnanos == other.mnanos
    }
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Session {
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(rename = "sessionID")]
    pub id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started: Option<f64>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Migration {
    #[serde(rename = "originalID")]
    pub original_id: String,
    pub paths: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Record {
    pub id: String,
    pub source: Source,
    pub paths: Vec<String>,
    pub bytes: u64,
    pub sha256: String,
    pub archived: f64,
    pub stamp: Stamp,
    pub target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<Session>,
    #[serde(rename = "wechatMigration", skip_serializing_if = "Option::is_none")]
    pub migration: Option<Migration>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub source: Source,
    pub paths: Vec<String>,
    pub stamp: Stamp,
    pub session: Option<Session>,
}
fn name(paths: &[String]) -> &str {
    paths
        .iter()
        .find(|p| !p.ends_with("_h.dat"))
        .or_else(|| paths.first())
        .and_then(|p| p.rsplit('/').next())
        .unwrap_or_default()
}
fn media(source: Source, paths: &[String]) -> Media {
    paths
        .first()
        .and_then(|p| plugin(source).kind(p))
        .map(|k| k.media)
        .unwrap_or(Media::Document)
}
fn swift_hash(v: &impl Serialize) -> Result<String> {
    // Foundation's sorted-key JSON escapes "/" in paths.
    Ok(sha(
        serde_json::to_string(&serde_json::to_value(v)?)?.replace('/', "\\/")
    ))
}
fn version_id(v: &[String]) -> Result<String> {
    let hash = swift_hash(&v)?;
    Ok(Uuid::parse_str(&hash[..32])?
        .to_string()
        .to_ascii_uppercase())
}
impl Candidate {
    pub fn name(&self) -> &str {
        name(&self.paths)
    }
    pub fn media(&self) -> Media {
        media(self.source, &self.paths)
    }
    pub fn title(&self) -> &str {
        self.session
            .as_ref()
            .filter(|_| self.media() == Media::Session)
            .map(|s| s.title.as_str())
            .unwrap_or_else(|| self.name())
    }
    pub fn record(&self, target: &str, hash: &str) -> Result<Record> {
        let s = self.stamp;
        let mut version = vec![
            target.to_owned(),
            self.source.key().to_owned(),
            hash.into(),
            format!("{}:{}", s.device, s.inode),
            s.mtime.to_string(),
            s.mnanos.to_string(),
            s.ctime.to_string(),
            s.cnanos.to_string(),
            s.links.to_string(),
        ];
        version.extend(self.paths.clone());
        if let Some(meta) = &self.session {
            version.push(swift_hash(meta)?);
        }
        let r = Record {
            id: version_id(&version)?,
            source: self.source,
            paths: self.paths.clone(),
            bytes: s.size,
            sha256: hash.into(),
            archived: now(),
            stamp: s,
            target: target.into(),
            session: self.session.clone(),
            migration: None,
        };
        r.validate(target)?;
        Ok(r)
    }
}
impl Record {
    pub fn name(&self) -> &str {
        name(&self.paths)
    }
    pub fn title(&self) -> &str {
        self.session
            .as_ref()
            .filter(|_| self.media() == Media::Session)
            .map(|s| s.title.as_str())
            .unwrap_or_else(|| self.name())
    }
    pub fn media(&self) -> Media {
        media(self.source, &self.paths)
    }
    pub fn compressed(&self) -> bool {
        self.source == Source::Codex && self.name().to_ascii_lowercase().ends_with(".jsonl.zst")
    }
    pub fn filename(&self) -> String {
        format!(
            "{}.{}",
            self.id,
            if self.compressed() {
                "codex-zstd"
            } else {
                "json"
            }
        )
    }
    pub fn manifest(&self) -> String {
        format!("records/{}", self.filename())
    }
    pub fn object(&self) -> String {
        format!("objects/{}.bin", self.sha256)
    }
    pub fn same_version(&self, other: &Self) -> bool {
        self.id == other.id
            && self.source == other.source
            && self.paths == other.paths
            && self.bytes == other.bytes
            && self.sha256 == other.sha256
            && self.stamp == other.stamp
            && self.target == other.target
            && self.session == other.session
            && self.migration == other.migration
    }
    pub fn migrate(&self, mut paths: Vec<String>) -> Result<Self> {
        ensure!(
            self.source == Source::Wechat && self.migration.is_none(),
            "不能扩展此条记录"
        );
        paths.sort();
        let mut v = vec!["wechat-message-temp".into(), self.id.clone()];
        v.extend(paths.clone());
        let mut r = self.clone();
        r.id = version_id(&v)?;
        r.migration = Some(Migration {
            original_id: self.id.clone(),
            paths,
        });
        r.validate(&self.target)?;
        Ok(r)
    }
    pub fn decode(data: &[u8], name: &str, target: Option<&str>) -> Result<Self> {
        ensure!(
            data.len() as u64 <= LIMIT && manifest_name(name),
            "清单过大或文件名无效"
        );
        let r: Self = serde_json::from_slice(data).context("清单不是有效的 v1 记录")?;
        r.validate(target.unwrap_or(&r.target))?;
        ensure!(r.filename() == name, "清单名称与内容不符");
        Ok(r)
    }
    pub fn validate(&self, target: &str) -> Result<()> {
        ensure!(
            valid_sha(target) && self.target == target && valid_sha(&self.sha256) && uuid(&self.id),
            "清单标识或目标不匹配"
        );
        ensure!(
            self.bytes > 0
                && self.bytes < i64::MAX as u64
                && self.bytes == self.stamp.size
                && self.archived.is_finite()
                && (0..1_000_000_000).contains(&self.stamp.mnanos)
                && (0..1_000_000_000).contains(&self.stamp.cnanos),
            "大小或时间戳无效"
        );
        ensure!(
            !self.paths.is_empty()
                && self.paths.len() as u64 <= self.stamp.links
                && unique(&self.paths),
            "原始链接记录不完整"
        );
        let adapter = plugin(self.source);
        let first = adapter.kind(&self.paths[0]).context("未知的附件路径")?;
        for path in &self.paths {
            let k = adapter.kind(path).context("不可还原的路径")?;
            ensure!(!self.source.session() || k == first, "会话路径不一致");
        }
        ensure!(
            self.source.session() == self.session.is_some(),
            "会话类型不符"
        );
        if let Some(s) = &self.session {
            ensure!(
                !s.title.is_empty()
                    && s.title.len() <= 240
                    && s.project.as_ref().is_none_or(|p| p.len() <= 1024)
                    && first.session.as_ref() == Some(&s.id)
                    && s.started.is_none_or(f64::is_finite),
                "会话元数据不匹配"
            );
        }
        if let Some(m) = &self.migration {
            ensure!(
                self.source == Source::Wechat
                    && uuid(&m.original_id)
                    && m.original_id != self.id
                    && !m.paths.is_empty()
                    && unique(&m.paths)
                    && m.paths.iter().all(|p| legacy_file(p)),
                "旧版微信路径无效"
            );
        }
        Ok(())
    }
}
fn unique(paths: &[String]) -> bool {
    paths.iter().collect::<HashSet<_>>().len() == paths.len()
}
pub fn gallery(mut all: Vec<Record>) -> Vec<Record> {
    all.sort_by(|a, b| {
        b.archived
            .total_cmp(&a.archived)
            .then_with(|| b.id.cmp(&a.id))
    });
    let original: HashMap<_, _> = all
        .iter()
        .filter(|r| r.migration.is_none())
        .map(|r| ((&r.target, &r.id), r))
        .collect();
    let hidden: HashSet<_> = all
        .iter()
        .filter_map(|r| {
            let m = r.migration.as_ref()?;
            let o = original.get(&(&r.target, &m.original_id))?;
            (r.source == o.source
                && r.paths == o.paths
                && r.stamp == o.stamp
                && r.bytes == o.bytes
                && r.sha256 == o.sha256)
                .then(|| (r.target.clone(), o.id.clone()))
        })
        .collect();
    let mut seen = HashSet::new();
    all.retain(|r| {
        if hidden.contains(&(r.target.clone(), r.id.clone())) {
            return false;
        }
        if r.source.session() {
            return true;
        }
        let mut p = r.paths.clone();
        p.sort();
        let mut m = r
            .migration
            .as_ref()
            .map(|a| a.paths.clone())
            .unwrap_or_default();
        m.sort();
        seen.insert((r.target.clone(), r.source, p, m, r.sha256.clone(), r.bytes))
    });
    all
}
