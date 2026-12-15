use crate::{files as fs, *};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Write,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub profiles: Vec<Profile>,
    pub selected: Option<String>,
    pub roots: BTreeMap<Source, PathBuf>,
    pub disabled: BTreeSet<Source>,
    pub remembered: BTreeSet<String>,
    pub wechat: Vec<Binding>,
    pub recall_enabled: bool,
    /// Explicit opt-in for automatic matches, independent of manual bindings.
    /// An upgrade must not widen a previously enabled manual-only scope.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub match_cards: bool,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub trusted_chats: BTreeSet<String>,
    pub chat: String,
}
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Binding {
    pub target: String,
    pub id: String,
    pub hash: String,
    pub chat: String,
    pub account: String,
    pub name: String,
    pub size: String,
}
impl Settings {
    pub fn selected(&self, id: Option<&str>) -> Result<&Profile> {
        let key = id
            .or(self.selected.as_deref())
            .context("请先添加归档位置或导入旧清单")?;
        self.profiles
            .iter()
            .find(|p| p.target == key || p.label == key)
            .context("找不到所选归档位置")
    }
    pub fn upsert(&mut self, p: Profile) -> Result<()> {
        p.validate()?;
        let mut next = self.clone();
        next.selected = Some(p.target.clone());
        if let Some(prev) = next.profiles.iter_mut().find(|q| q.target == p.target) {
            *prev = p;
        } else {
            next.profiles.push(p)
        }
        next.validate()?;
        *self = next;
        Ok(())
    }
    pub fn validate(&self) -> Result<()> {
        let mut names = BTreeSet::new();
        let mut ids = BTreeSet::new();
        let mut wechat = false;
        for p in &self.profiles {
            p.validate()?;
            ensure!(
                ids.insert(&p.target)
                    && names.insert(p.label.trim().to_lowercase())
                    && !valid_sha(&p.label),
                "归档位置名称或标识重复"
            );
            if p.policy.sources.contains(&Source::Wechat) {
                ensure!(
                    !wechat,
                    "微信只能加入一份备份计划，请先在原位置取消勾选微信并保存"
                );
                wechat = true;
            }
        }
        ensure!(
            self.selected.as_ref().is_none_or(|id| ids.contains(id)),
            "默认目标不存在"
        );
        for root in self.roots.values() {
            fs::absolute(root)?;
        }
        ensure!(
            self.trusted_chats.iter().all(|title| valid_chat(title)),
            "请提供完整、非空的聊天标题"
        );
        ensure!(
            !self.match_cards || !self.recall_enabled || !self.trusted_chats.is_empty(),
            "自动匹配只适用于指定聊天，请先添加聊天"
        );
        for b in &self.wechat {
            ensure!(
                ids.contains(&b.target)
                    && uuid(&b.id)
                    && valid_sha(&b.hash)
                    && component(&b.account)
                    && component(&b.name)
                    && !b.chat.trim().is_empty()
                    && !b.size.trim().is_empty(),
                "微信关联内容不完整"
            );
        }
        Ok(())
    }
    pub fn active_policy(&self, p: &Profile) -> Policy {
        let mut policy = p.policy.clone();
        policy.sources.retain(|s| !self.disabled.contains(s));
        policy
    }
}
#[derive(Clone, Debug)]
pub struct State {
    pub home: PathBuf,
    pub data: PathBuf,
}
pub struct Operation {
    _ours: File,
    _old: Option<File>,
}
impl State {
    pub fn new(home: &Path, data: &Path) -> Result<Self> {
        let state = Self {
            home: fs::absolute(home)?,
            data: fs::absolute(data)?,
        };
        ensure!(
            state.data.parent().is_some()
                && state.data != state.home
                && !state.home.starts_with(&state.data),
            "请使用专用数据目录"
        );
        fs::directory(&state.data, true)?;
        Ok(state)
    }
    pub fn legacy(&self) -> PathBuf {
        self.home
            .join("Library/Application Support/Harborleaf/AttachmentArchive")
    }
    pub fn settings(&self) -> Result<Settings> {
        let Some(bytes) = fs::absent(fs::small(&self.data.join("settings.json"), 8 * LIMIT))?
        else {
            return Ok(Settings::default());
        };
        let settings: Settings =
            serde_json::from_slice(&bytes).context("设置文件损坏，已停止自动任务并保留原文件")?;
        settings.validate()?;
        Ok(settings)
    }
    pub fn save(&self, settings: &Settings) -> Result<()> {
        self.save_checked(None, settings)
    }
    pub fn save_checked(&self, previous: Option<&Settings>, settings: &Settings) -> Result<()> {
        settings.validate()?;
        let _lock = fs::lock(&self.data.join(".operation-lock"))?;
        if let Some(expected) = previous {
            ensure!(
                &self.settings()? == expected,
                "设置已被另一窗口修改。请刷新后重试"
            )
        }
        for src in settings.roots.keys() {
            self.source(settings, *src)?;
        }
        for p in &settings.profiles {
            if let Backend::Folder { vault } = &p.backend {
                ensure!(
                    !self.data.starts_with(vault) && !vault.starts_with(&self.data),
                    "归档目录不能与 Modleaf 的数据目录重叠"
                );
                for src in Source::ALL {
                    if let Ok(root) = self.source(settings, src) {
                        ensure!(
                            !vault.starts_with(&root) && !root.starts_with(vault),
                            "归档位置和来源目录不能互相包含"
                        )
                    }
                }
            }
        }
        fs::json(&self.data.join("settings.json"), settings, true)
    }
    pub fn source(&self, s: &Settings, source: Source) -> Result<PathBuf> {
        let root = s
            .roots
            .get(&source)
            .cloned()
            .or_else(|| plugin(source).root(&self.home))
            .context("请先选择 Outlook 已导出的附件文件夹")?;
        let root = fs::absolute(&root)?;
        ensure!(
            !self.data.starts_with(&root)
                && !root.starts_with(&self.data)
                && root.parent().is_some()
                && root != self.home,
            "来源目录范围过大或与 Modleaf 重叠"
        );
        if source == Source::Outlook {
            ensure!(
                !root.starts_with(self.home.join("Library"))
                    && !root.components().any(|c| c
                        .as_os_str()
                        .to_str()
                        .is_some_and(|p| p.contains("Outlook 15 Profiles")
                            || p.contains("Outlook Profiles")
                            || p == "Main Profile")),
                "只允许选择单独导出的附件目录"
            );
        }
        Ok(root)
    }
    pub fn root(&self, target: &str) -> Result<PathBuf> {
        ensure!(valid_sha(target), "无效归档目标");
        Ok(self.data.join("archives").join(target))
    }
    pub fn operation(&self, p: &Profile) -> Result<Operation> {
        let ours = fs::lock(&self.data.join(".operation-lock"))?;
        let previous = p
            .previous
            .as_ref()
            .map(|path| fs::absent(fs::open(&path.join(".operation-lock"))))
            .transpose()?
            .flatten();
        if let Some(f) = &previous {
            f.try_lock().context("旧版正在操作这批归档，请稍后重试")?;
        }
        Ok(Operation {
            _ours: ours,
            _old: previous,
        })
    }
    pub fn stage(&self) -> Result<tempfile::TempDir> {
        Ok(tempfile::Builder::new()
            .prefix(".job-")
            .tempdir_in(&self.data)?)
    }
    pub fn rows(&self, target: &str) -> Result<Vec<Record>> {
        let (rows, invalid) = self.inventory(target)?;
        ensure!(
            invalid == 0,
            "本机归档有 {invalid} 份清单或目录项无法核验，已停止需要完整清单的操作"
        );
        Ok(rows)
    }
    /// A read-only view for browsing and recovery. Ambiguous duplicate IDs
    /// are excluded in their entirety. Authorization must use rows/record.
    pub fn inventory(&self, target: &str) -> Result<(Vec<Record>, usize)> {
        let (valid, invalid) = read_catalog(&self.root(target)?, Some(target))?;
        let mut rows: Vec<_> = valid.into_iter().map(|(row, _)| row).collect();
        rows.sort_unstable_by(|a, b| {
            b.archived
                .total_cmp(&a.archived)
                .then_with(|| b.id.cmp(&a.id))
        });
        Ok((rows, invalid))
    }
    pub fn record(&self, target: &str, id: &str) -> Result<Record> {
        let id = id.to_uppercase();
        ensure!(uuid(&id), "请提供完整的清单 ID");
        let root = self.root(target)?.join("records");
        let mut found = None;
        for ext in ["json", "codex-zstd"] {
            let name = format!("{id}.{ext}");
            if let Some(data) = fs::absent(fs::small(&root.join(&name), LIMIT))? {
                ensure!(found.is_none(), "清单 ID 重复");
                found = Some(Record::decode(&data, &name, Some(target))?);
            }
        }
        found.context("尚未找到该条清单，请先与网盘同步目录")
    }
    pub(crate) fn insert(&self, row: &Record, bytes: &[u8]) -> Result<bool> {
        let expected = Record::decode(bytes, &row.filename(), Some(&row.target))?;
        ensure!(expected.same_version(row), "清单与归档内容不符");
        let folder = self.root(&row.target)?.join("records");
        let file = folder.join(row.filename());
        let alt = folder.join(format!(
            "{}.{}",
            row.id,
            if row.compressed() {
                "json"
            } else {
                "codex-zstd"
            }
        ));
        ensure!(fs::maybe(&alt)?.is_none(), "两种格式的清单 ID 冲突");
        if let Some(previous) = fs::absent(fs::small(&file, LIMIT))? {
            let prior = Record::decode(&previous, &row.filename(), Some(&row.target))?;
            ensure!(
                prior.same_version(row),
                "同一记录存在不一致的数据，已保留本机清单"
            );
            return Ok(false);
        }
        fs::write(&file, bytes, false)?;
        Ok(true)
    }
    /// Reinstall the exact validated manifest returned by a trusted backend.
    /// The caller must hold the archive operation guard. Ordinary imports
    /// and writes continue to use the no-clobber path.
    pub(crate) fn repair_verified_record(&self, row: &Record, bytes: &[u8]) -> Result<bool> {
        let checked = Record::decode(bytes, &row.filename(), Some(&row.target))?;
        ensure!(checked.same_version(row), "网盘清单与待修复记录不符");
        let folder = self.root(&row.target)?.join("records");
        let file = folder.join(row.filename());
        let alt = folder.join(format!(
            "{}.{}",
            row.id,
            if row.compressed() {
                "json"
            } else {
                "codex-zstd"
            }
        ));
        ensure!(fs::maybe(&alt)?.is_none(), "两种格式的清单 ID 冲突，未修复");
        fs::directory(&folder, true)?;
        let source = fs::Location::at(&file, false)?;
        let Some(mut stamp) = source.maybe()? else {
            fs::write(&file, bytes, false)?;
            return Ok(true);
        };
        if stamp.size <= LIMIT {
            let previous = fs::small(&file, LIMIT)?;
            ensure!(source.stamp()? == stamp, "本机清单读取后发生了变化");
            if let Ok(existing) = Record::decode(&previous, &row.filename(), None) {
                ensure!(
                    existing.same_version(row),
                    "有效本机清单与网盘记录冲突，已保留原样"
                );
                return Ok(false);
            }
        }
        let mut temp = tempfile::NamedTempFile::new_in(&folder)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        let preserved = folder.join(format!(".damaged-{}-{}", new_id(), row.filename()));
        let destination = fs::Location::at(&preserved, false)?;
        let old = source.open()?;
        ensure!(
            Stamp::of(&old.metadata()?) == stamp && source.stamp()? == stamp,
            "损坏的本机清单刚刚发生了变化"
        );
        old.sync_all()?;
        // Rename the original byte-for-byte into custody. Flush this rename
        // before publishing the replacement so a crash never loses both.
        source.rename_exclusive(&destination)?;
        destination.sync()?;
        let saved = destination.stamp()?;
        stamp.ctime = saved.ctime;
        stamp.cnanos = saved.cnanos;
        ensure!(saved == stamp, "保留的损坏清单发生了变化，未安装替换文件");
        temp.persist_noclobber(&file)?;
        source.sync()?;
        Ok(true)
    }
    pub fn paths(&self, s: &Settings, r: &Record) -> Result<Vec<PathBuf>> {
        r.validate(&r.target)?;
        let root = self.source(s, r.source)?;
        let mut all: Vec<_> = r.paths.iter().map(|p| root.join(p)).collect();
        if let Some(m) = &r.migration {
            // Custom roots never inherit unrelated links from the live WeChat account.
            ensure!(
                plugin(Source::Wechat).root(&self.home).as_ref() == Some(&root),
                "旧微信硬链接需要默认账号目录"
            );
            all.extend(m.paths.iter().map(|p| legacy_root(&self.home).join(p)));
        }
        Ok(all)
    }
    pub fn pending(&self, target: &str) -> Result<Vec<Record>> {
        let mut out = vec![];
        for path in entries(&self.root(target)?, "releases")? {
            let p = Pending::read(&path)?;
            if p.entry.target != target {
                bail!("释放日志与归档位置不符")
            }
            out.push(p.entry);
        }
        Ok(out)
    }
    pub fn attempt(&self, target: &str) -> Result<Option<i64>> {
        fs::absent(fs::small(
            &self.root(target)?.join("last-attempt.json"),
            100,
        ))?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
    }
    pub fn mark_attempt(&self, target: &str) -> Result<()> {
        fs::json(
            &self.root(target)?.join("last-attempt.json"),
            &chrono::Utc::now().timestamp(),
            true,
        )
    }
}

/// Each file is synced before publication. Dirty directories are synced
/// from deepest to shallowest as one commit, before settings point to them.
pub(crate) struct ImportBatch {
    root: PathBuf,
    directories: BTreeSet<PathBuf>,
}
impl ImportBatch {
    pub(crate) fn new(state: &State) -> Self {
        Self {
            root: state.data.clone(),
            directories: BTreeSet::new(),
        }
    }
    pub(crate) fn write(&mut self, path: &Path, bytes: &[u8]) -> Result<()> {
        let parent = path.parent().context("缺少导入目录")?;
        ensure!(
            parent.starts_with(&self.root),
            "导入目录不在 Modleaf 数据目录下"
        );
        fs::directory(parent, true)?;
        let mut temp = tempfile::NamedTempFile::new_in(parent)?;
        temp.write_all(bytes)?;
        temp.as_file().sync_all()?;
        temp.persist_noclobber(path)?;
        self.directories.extend(
            parent
                .ancestors()
                .take_while(|p| p.starts_with(&self.root))
                .map(Path::to_owned),
        );
        Ok(())
    }
    pub(crate) fn flush(self) -> Result<()> {
        let mut all: Vec<_> = self.directories.into_iter().collect();
        all.sort_by_key(|dir| std::cmp::Reverse(dir.components().count()));
        for dir in all {
            fs::Location::at(&dir.join(".flush"), false)?.sync()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verified_repair_preserves_damaged_bytes_and_valid_conflicts() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let base = fs::absolute(temp.path())?;
        let state = State::new(&base.join("home"), &base.join("modleaf"))?;
        let bytes = b"synthetic";
        let row = Candidate {
            source: Source::Wechat,
            paths: vec!["account/msg/file/2026-01/notes.pdf".into()],
            stamp: Stamp {
                device: 42,
                inode: 90,
                size: bytes.len() as u64,
                blocks: 1,
                links: 1,
                mtime: 2,
                mnanos: 0,
                ctime: 2,
                cnanos: 0,
            },
            session: None,
        }
        .record(&sha("synthetic target"), &sha(bytes))?;
        let manifest = serde_json::to_vec(&row)?;
        let path = state.root(&row.target)?.join(row.manifest());
        let damaged = [0x00, 0xff, 0x11, 0xfe, b'{'];
        fs::write(&path, &damaged, false)?;
        let _guard = fs::lock(&state.data.join(".operation-lock"))?;
        assert!(
            state
                .repair_verified_record(&row, b"invalid input")
                .is_err()
        );
        assert_eq!(std::fs::read(&path)?, damaged);
        assert!(state.repair_verified_record(&row, &manifest)?);
        assert_eq!(std::fs::read(&path)?, manifest);
        let backups: Vec<_> = fs::list(path.parent().unwrap())?
            .into_iter()
            .filter(|file| fs::filename(file).is_ok_and(|name| name.starts_with(".damaged-")))
            .collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(std::fs::read(&backups[0])?, damaged);
        assert_eq!(state.inventory(&row.target)?, (vec![row.clone()], 0));
        assert!(!state.repair_verified_record(&row, &manifest)?);
        let mut other = row.clone();
        other.sha256 = sha("a legitimately different version");
        let competing = serde_json::to_vec(&other)?;
        assert!(state.repair_verified_record(&other, &competing).is_err());
        assert_eq!(std::fs::read(&path)?, manifest);
        Ok(())
    }
}
