use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

pub struct Archive<'a> {
    pub(crate) state: &'a State,
    pub(crate) profile: &'a Profile,
    pub(crate) remote: Box<dyn Store>,
    pub(crate) task: &'a Task,
}
#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub added: usize,
    pub unchanged: usize,
    pub incremental: usize,
    pub issues: Vec<String>,
}
impl State {
    pub fn connect<'a>(
        &'a self,
        profile: &'a Profile,
        secret: &str,
        task: &'a Task,
    ) -> Result<Archive<'a>> {
        task.check()?;
        Ok(Archive {
            state: self,
            profile,
            remote: profile.open(secret)?,
            task,
        })
    }
}
enum BackupStatus {
    Unchanged,
    Verified,
    Uploaded,
}
struct Receiver<'a> {
    file: &'a mut dyn Write,
    hash: Sha256,
    total: u64,
    row: &'a Record,
    task: &'a Task,
    last: u64,
}
impl Write for Receiver<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.task.cancelled() {
            return Err(io::Error::other("已取消"));
        }
        if buf.len() as u64 > self.row.bytes - self.total {
            return Err(io::Error::other("超过清单大小"));
        }
        self.file.write_all(buf)?;
        self.total += buf.len() as u64;
        self.hash.update(buf);
        if self.total == self.row.bytes || self.total - self.last >= 512 * 1024 {
            self.task
                .update(
                    "正在读取并校验",
                    self.row.name(),
                    0,
                    0,
                    self.total,
                    self.row.bytes,
                )
                .map_err(io::Error::other)?;
            self.last = self.total;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}
impl Archive<'_> {
    pub(crate) fn current(&self) -> Result<Settings> {
        self.task.check()?;
        let s = self.state.settings()?;
        ensure!(
            s.selected(Some(&self.profile.target))? == self.profile,
            "设置已更新，请重新选择归档位置"
        );
        Ok(s)
    }
    pub(crate) fn check_row(&self, r: &Record) -> Result<()> {
        r.validate(&self.profile.target)?;
        let known = self.state.record(&r.target, &r.id)?;
        ensure!(known.same_version(r), "本机清单刚刚发生变化，请重新选择");
        Ok(())
    }
    pub(crate) fn receive(&mut self, r: &Record, out: &mut dyn Write) -> Result<()> {
        r.validate(&self.profile.target)?;
        self.task
            .update("正在读取并校验", r.name(), 0, 0, 0, r.bytes)?;
        let mut stream = Receiver {
            file: out,
            hash: Sha256::new(),
            total: 0,
            row: r,
            task: self.task,
            last: 0,
        };
        self.remote.get(&r.object(), &mut stream, r.bytes)?;
        stream.flush()?;
        ensure!(
            stream.total == r.bytes && format!("{:x}", stream.hash.finalize()) == r.sha256,
            "取回的文件大小或 SHA-256 校验失败，原件未动"
        );
        self.task.check()
    }
    pub(crate) fn remote_manifest(&mut self, r: &Record) -> Result<Vec<u8>> {
        self.task.check()?;
        let mut bytes = vec![];
        self.remote.get(&r.manifest(), &mut bytes, LIMIT)?;
        let remote = Record::decode(&bytes, &r.filename(), Some(&self.profile.target))?;
        ensure!(remote.same_version(r), "网盘清单与本机记录不一致");
        Ok(bytes)
    }
    pub fn verify(&mut self, r: &Record) -> Result<()> {
        let _guard = self.state.operation(self.profile)?;
        self.current()?;
        self.check_row(r)?;
        self.remote_manifest(r)?;
        self.receive(r, &mut io::sink())
    }
    pub fn sync(&mut self) -> Result<Report> {
        let _guard = self.state.operation(self.profile)?;
        self.current()?;
        let mut report = Report::default();
        self.task.update("正在读取网盘目录", "", 0, 0, 0, 0)?;
        let files = self.remote.manifests()?;
        let (local, bad) = self.state.inventory(&self.profile.target)?;
        let known: HashSet<_> = local.iter().map(Record::manifest).collect();
        for (i, key) in files.iter().enumerate() {
            self.task.check()?;
            if known.contains(key) {
                report.unchanged += 1;
                continue;
            }
            self.task
                .update("正在导入网盘清单", "", i + 1, files.len(), 0, 0)?;
            let read = (|| -> Result<bool> {
                let name = key.strip_prefix("records/").context("清单位置无效")?;
                ensure!(manifest_name(name), "清单名称无效");
                let mut bytes = vec![];
                self.remote.get(key, &mut bytes, LIMIT)?;
                self.task.check()?;
                let r = Record::decode(&bytes, name, Some(&self.profile.target))?;
                let added = self.state.repair_verified_record(&r, &bytes)?;
                if added {
                    self.task.saved(&r)
                }
                Ok(added)
            })();
            match read {
                Ok(true) => report.added += 1,
                Ok(false) => report.unchanged += 1,
                Err(e) => {
                    self.task.check()?;
                    report
                        .issues
                        .push(format!("第 {} 份清单已跳过，{e:#}", i + 1));
                }
            }
        }
        if bad > 0 {
            let (_, left) = self.state.inventory(&self.profile.target)?;
            if left > 0 {
                report.issues.push(format!(
                    "还有 {left} 份本机清单或目录项无法核验。请检查归档目标和备份。"
                ))
            }
        }
        Ok(report)
    }
    pub fn backup(&mut self, only: Option<Source>) -> Result<Report> {
        let _guard = self.state.operation(self.profile)?;
        let s = self.current()?;
        let mut policy = s.active_policy(self.profile);
        if let Some(src) = only {
            policy.sources.retain(|k| *k == src);
        }
        ensure!(
            !policy.sources.is_empty() && self.profile.backend.writable(),
            "请先配置可写的归档位置，并选择要备份的应用"
        );
        if only.is_none() {
            self.state.mark_attempt(&self.profile.target)?
        }
        let scan = self.state.scan(&s, &policy, self.task)?;
        let mut report = Report {
            issues: scan.issues,
            ..Default::default()
        };
        let count = scan.candidates.len();
        if count == 0 {
            return Ok(report);
        }
        let (known, bad) = self.state.inventory(&self.profile.target)?;
        if bad > 0 {
            report.issues.push(format!(
                "有 {bad} 份本机清单或目录项无法核验，请先同步网盘清单"
            ));
        }
        let mut prior: HashMap<_, Vec<&Record>> = HashMap::new();
        for r in &known {
            prior
                .entry((r.source, r.paths[0].as_str()))
                .or_default()
                .push(r);
        }
        self.task.update("正在核对网盘目录", "", 0, count, 0, 0)?;
        self.remote.prepare()?;
        let inventory: HashSet<_> = if known.is_empty() {
            HashSet::new()
        } else {
            self.remote.manifests()?.into_iter().collect()
        };
        for (i, c) in scan.candidates.into_iter().enumerate() {
            self.task
                .update("正在核对", c.name(), i + 1, count, 0, c.stamp.size)?;
            let matches: Vec<_> = prior
                .get(&(c.source, c.paths[0].as_str()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|r| r.paths == c.paths && r.session == c.session && r.migration.is_none())
                .collect();
            match self.backup_one(&s, &c, &matches, &inventory, (i + 1, count)) {
                Ok(BackupStatus::Uploaded) => report.added += 1,
                Ok(BackupStatus::Verified) => report.unchanged += 1,
                Ok(BackupStatus::Unchanged) => {
                    report.unchanged += 1;
                    report.incremental += 1;
                }
                Err(e) => {
                    self.task.check()?;
                    report.issues.push(format!("{}  ·  {e:#}", c.name()));
                }
            }
        }
        Ok(report)
    }
    fn backup_one(
        &mut self,
        s: &Settings,
        c: &Candidate,
        matches: &[&Record],
        inventory: &HashSet<String>,
        position: (usize, usize),
    ) -> Result<BackupStatus> {
        let (index, count) = position;
        let root = self.state.source(s, c.source)?;
        let paths: Vec<_> = c.paths.iter().map(|p| root.join(p)).collect();
        ensure!(unchanged(&paths, &c.stamp), "原件已发生变化，请重新扫描");
        // Fast checks are for scheduling only. All destructive operations
        // independently read back the entire object and recheck all local links.
        if let Some(r) = matches.iter().find(|r| {
            inventory.contains(&r.manifest())
                && (r.stamp == c.stamp || self.state.observation(r).ok().flatten() == Some(c.stamp))
        }) && self.remote.contains(&r.object(), r.bytes)?
        {
            // Upgrade a pre-index backup using only the exact local bytes.
            // A timestamp or remote metadata alone cannot establish provenance.
            if r.source == Source::Wechat
                && r.media() == Media::Document
                && !s.roots.contains_key(&Source::Wechat)
                && !self.state.card_verified(r)?
            {
                let hash = fs::copy_hash(&paths[0], &c.stamp, &mut io::sink(), |done| {
                    self.task.update(
                        "核对本机微信文档",
                        c.name(),
                        index,
                        count,
                        done,
                        c.stamp.size,
                    )
                })?;
                ensure!(unchanged(&paths, &c.stamp), "原件在核验时已变化");
                if hash == r.sha256 {
                    self.state.remember_card(s, r)?;
                    return Ok(BackupStatus::Unchanged);
                }
                // The matching stamp was misleading. Back up the actual version.
            } else {
                return Ok(BackupStatus::Unchanged);
            }
        }
        let stage = self.state.stage()?;
        let mut payload = NamedTempFile::new_in(stage.path())?;
        let hash = fs::copy_hash(&paths[0], &c.stamp, payload.as_file_mut(), |done| {
            self.task
                .update("生成文件校验值", c.name(), index, count, done, c.stamp.size)
        })?;
        ensure!(unchanged(&paths, &c.stamp), "原件发生变化，请重新扫描");
        self.task
            .update("正在上传并核验", c.name(), index, count, 0, c.stamp.size)?;
        let mut row = c.record(&self.profile.target, &hash)?;
        if let Some(prev) = matches
            .iter()
            .find(|r| r.sha256 == hash && r.bytes == row.bytes)
        {
            row = (*prev).clone();
            if inventory.contains(&row.manifest())
                && self.remote.contains(&row.object(), row.bytes)?
            {
                self.remote_manifest(&row)?;
                self.receive(&row, &mut io::sink())?;
                ensure!(unchanged(&paths, &c.stamp), "原件在核验时已变化");
                self.state.observe(&row, c.stamp)?;
                self.state.remember_card(s, &row)?;
                return Ok(BackupStatus::Verified);
            }
        }
        self.task.check()?;
        let task = self.task.clone();
        let item = c.name().to_owned();
        let size = row.bytes;
        let monitor = leaf_archive_stream::Monitor::new(move |phase, bytes| {
            let label = match phase {
                leaf_archive_stream::Phase::Upload => "正在上传",
                leaf_archive_stream::Phase::Verify => "正在回读校验",
            };
            task.update(label, &item, index, count, bytes, size)
                .map_err(io::Error::other)
        });
        self.remote
            .put_tracked(&row.object(), payload.path(), &hash, row.bytes, monitor)?;
        self.task.check()?;
        ensure!(
            unchanged(&paths, &c.stamp),
            "源文件已更新，保留对象但未发布清单"
        );
        self.publish(&row, stage.path())?;
        self.task.saved(&row);
        if c.stamp != row.stamp {
            self.state.observe(&row, c.stamp)?;
        }
        self.state.remember_card(s, &row)?;
        Ok(BackupStatus::Uploaded)
    }
    pub(crate) fn publish(&mut self, row: &Record, dir: &Path) -> Result<()> {
        row.validate(&self.profile.target)?;
        let existing = self.state.root(&row.target)?.join(row.manifest());
        let bytes = if let Some(old) = fs::absent(fs::small(&existing, LIMIT))? {
            ensure!(
                Record::decode(&old, &row.filename(), Some(&row.target))?.same_version(row),
                "清单 ID 冲突"
            );
            old
        } else {
            serde_json::to_vec(row)?
        };
        ensure!(bytes.len() as u64 <= LIMIT, "清单过大");
        let mut src = NamedTempFile::new_in(dir)?;
        src.write_all(&bytes)?;
        src.flush()?;
        self.task.check()?;
        let put = self.remote.put(
            &row.manifest(),
            src.path(),
            &sha(&bytes),
            bytes.len() as u64,
        );
        // An interrupted response may follow a successful commit. A conflicting
        // version is never overwritten, even if it has the same identifier.
        let confirmed = match self.remote_manifest(row) {
            Ok(data) => data,
            Err(e) => {
                put?;
                return Err(e);
            }
        };
        self.state.insert(row, &confirmed)?;
        Ok(())
    }
}
pub(crate) fn unchanged(paths: &[PathBuf], stamp: &Stamp) -> bool {
    !paths.is_empty()
        && paths
            .iter()
            .all(|p| fs::stamp(p).is_ok_and(|s| s == *stamp))
}
