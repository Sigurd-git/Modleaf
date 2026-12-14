//! Deliberate removal of already archived originals. This is never a timer job.
use crate::{
    engine::unchanged,
    files::{self as fs, Location},
    *,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
};

#[path = "volume.rs"]
mod volume;
use volume::ExternalDisk;

#[derive(Default, Debug, Serialize)]
pub struct Released {
    pub ids: Vec<String>,
    pub estimated_bytes: u64,
    pub issues: Vec<String>,
    pub migrated: usize,
}
fn closed(source: Source) -> Result<()> {
    ensure!(
        !modleaf_platform::is_running(plugin(source).bundle())?,
        "请先完全退出{}，再释放本机空间",
        source.label()
    );
    Ok(())
}
fn ledger(state: &State, row: &Record) -> Result<PathBuf> {
    Ok(state
        .root(&row.target)?
        .join("releases")
        .join(format!("{}.json", row.id)))
}
fn restored_marker(state: &State, row: &Record) -> Result<PathBuf> {
    Ok(state
        .root(&row.target)?
        .join("restored")
        .join(format!("{}.json", row.id)))
}
fn held(paths: &[PathBuf], id: &str, prefix: &str) -> Result<Vec<PathBuf>> {
    ensure!(uuid(id) && !paths.is_empty(), "无效的释放路径");
    let parent = paths[0].parent().context("找不到原目录")?;
    let name = format!(".{prefix}-held-{id}");
    let mut names = vec![parent.join(&name)];
    names.extend((0..paths.len()).map(|i| parent.join(format!("{name}-{i}"))));
    Ok(names)
}
fn erase_journal(journal: &Path, initial: &Stamp) -> Result<()> {
    let item = Location::at(journal, false)?;
    item.remove_checked(initial)?;
    item.sync()
}
fn protected_release(
    paths: &[PathBuf],
    row: &Record,
    stamp: Stamp,
    journal: &Path,
    check: impl Fn() -> Result<()>,
) -> Result<()> {
    ensure!(
        stamp.links == paths.len() as u64 && unchanged(paths, &stamp),
        "链接数量已变化，原件保留"
    );
    let refs = paths
        .iter()
        .map(|p| Location::at(p, false))
        .collect::<Result<Vec<_>>>()?;
    let held_paths = held(paths, &row.id, "modleaf")?;
    let saved = held_paths
        .iter()
        .map(|p| Location::at(p, false))
        .collect::<Result<Vec<_>>>()?;
    for item in &saved {
        ensure!(item.maybe()?.is_none(), "检测到未完成的释放操作，请先恢复")
    }
    check()?;
    fs::json(
        journal,
        &Pending {
            entry: row.clone(),
            original: stamp,
        },
        false,
    )?;
    let receipt = fs::stamp(journal)?;
    let anchor = &saved[0];
    ensure!(
        unchanged(paths, &stamp),
        "文件刚刚发生变化，请先恢复这次操作"
    );
    refs[0].link(anchor)?;
    anchor.sync()?;
    let mut moved = 0;
    let result = (|| -> Result<()> {
        for (from, to) in refs.iter().zip(&saved[1..]) {
            check()?;
            let current = anchor.stamp()?;
            ensure!(
                stamp.same_file(&current)
                    && current.links == stamp.links + 1
                    && from.stamp()? == current,
                "文件或硬链接发生变化"
            );
            from.rename_exclusive(to)?;
            moved += 1;
            ensure!(
                to.stamp()? == anchor.stamp()? && from.maybe()?.is_none(),
                "原件刚刚被其他程序更新"
            );
            from.sync()?;
        }
        check()?;
        let latest = anchor.stamp()?;
        ensure!(
            stamp.same_file(&latest) && fs::digest(&held_paths[0], &latest)? == row.sha256,
            "释放前最终校验失败"
        );
        Ok(())
    })();
    if let Err(err) = result {
        let mut rolled_back = true;
        for i in (0..moved).rev() {
            if saved[i + 1]
                .rename_exclusive(&refs[i])
                .and_then(|_| refs[i].sync())
                .is_err()
            {
                rolled_back = false;
            }
        }
        if rolled_back
            && let Ok(current) = anchor.stamp()
            && current.same_file(&stamp)
            && current.links == stamp.links + 1
            && unchanged(paths, &current)
            && anchor
                .remove_checked(&current)
                .and_then(|_| anchor.sync())
                .is_ok()
        {
            let _ = erase_journal(journal, &receipt);
        }
        return Err(err);
    }
    // A failure from this point leaves the durable receipt and at least one
    // verified copy. Recovery re-links the held inode, or checks out the vault.
    for (i, item) in saved.iter().skip(1).enumerate() {
        let current = anchor.stamp()?;
        ensure!(
            current.same_file(&stamp)
                && current.links == stamp.links + 1 - i as u64
                && item.stamp()? == current,
            "清理期间文件发生变化，可以从恢复日志继续"
        );
        item.remove_checked(&current)?;
    }
    let last = anchor.stamp()?;
    ensure!(
        last.same_file(&stamp) && last.links == 1,
        "原件仍被其他位置引用，已保留"
    );
    check()?;
    anchor.remove_checked(&last)?;
    anchor.sync()?;
    erase_journal(journal, &receipt)
}
fn release_allowed(policy: &Policy, row: &Record, external: bool) -> Result<()> {
    ensure!(
        plugin(row.source).release_supported() && policy.sources.contains(&row.source),
        "该来源未在此归档位置启用，或不支持释放，已保留原件"
    );
    ensure!(
        !external || row.source != Source::Wechat,
        "微信只允许使用一个备份目标"
    );
    Ok(())
}
impl Archive<'_> {
    /// The caller must show the source, count and destination and obtain an
    /// explicit release action. Only direct transports are eligible.
    pub fn release(&mut self, rows: &[Record], external: Option<&Path>) -> Result<Released> {
        self.release_using(rows, external, closed)
    }

    fn release_using(
        &mut self,
        rows: &[Record],
        external: Option<&Path>,
        check_closed: impl Fn(Source) -> Result<()>,
    ) -> Result<Released> {
        let _guard = self.state.operation(self.profile)?;
        let settings = self.current()?;
        ensure!(
            !rows.is_empty() && self.profile.backend.direct() && self.remote.independent(),
            "释放原件需要直连服务器并重新下载完整内容。文件夹和挂载盘不支持释放"
        );
        ensure!(
            self.state.pending(&self.profile.target)?.is_empty(),
            "请先处理未完成的释放操作"
        );
        self.state.rows(&self.profile.target)?;
        let mut report = Released::default();
        let policy = settings.active_policy(self.profile);
        let mut links = BTreeSet::new();
        let mut planned = Vec::new();
        let mut seen = BTreeSet::new();
        for (i, r) in rows.iter().enumerate() {
            self.task.check()?;
            if seen.contains(&r.id) {
                continue;
            }
            let plan = (|| -> Result<Option<(i64, u64)>> {
                self.check_row(r)?;
                release_allowed(&policy, r, external.is_some())?;
                if r.source == Source::Wechat && r.migration.is_none() {
                    let paths = self.state.paths(&settings, r)?;
                    let first = fs::stamp(&paths[0]).context("本机原件缺失或没有访问权限")?;
                    if first.links > paths.len() as u64 {
                        return Ok(Some(first.key()));
                    }
                }
                Ok(None)
            })();
            match plan {
                Ok(key) => {
                    seen.insert(&r.id);
                    if let Some(key) = key {
                        links.insert(key);
                    }
                    planned.push((i, r, key));
                }
                Err(err) => report.issues.push(format!("{}  ·  {err}", r.name())),
            }
        }
        let (aliases, aliases_error) = match self.state.aliases(&settings, &links, self.task) {
            Ok(aliases) => (aliases, None),
            Err(err) => {
                self.task.check()?;
                (HashMap::new(), Some(err))
            }
        };
        for (i, r, key) in planned {
            if let Err(err) =
                self.task
                    .update("正在检查本机原件", r.name(), i + 1, rows.len(), 0, r.bytes)
            {
                report.issues.push(err.to_string());
                break;
            }
            if key.is_some()
                && let Some(err) = &aliases_error
            {
                report.issues.push(format!(
                    "{}  ·  无法确认全部旧微信硬链接，已保留原件。{err}",
                    r.name()
                ));
                continue;
            }
            let result = self.release_one(&settings, r, external, &aliases, &check_closed);
            match result {
                Ok((entry, bytes)) => {
                    report.migrated += usize::from(entry.id != r.id);
                    report.ids.push(entry.id);
                    report.estimated_bytes = report.estimated_bytes.saturating_add(bytes);
                }
                Err(e) => {
                    report.issues.push(format!("{}  ·  {e}", r.name()));
                    if !self.state.pending(&self.profile.target)?.is_empty()
                        || self.task.cancelled()
                    {
                        break;
                    }
                }
            }
        }
        Ok(report)
    }
    fn release_one(
        &mut self,
        s: &Settings,
        original: &Record,
        external: Option<&Path>,
        aliases: &HashMap<(i64, u64), Vec<String>>,
        check_closed: &impl Fn(Source) -> Result<()>,
    ) -> Result<(Record, u64)> {
        check_closed(original.source)?;
        let mut row = original.clone();
        let mut paths = self.state.paths(s, original)?;
        let stamp = fs::stamp(&paths[0]).context("本机原件缺失或没有访问权限")?;
        if original.source == Source::Wechat
            && original.migration.is_none()
            && stamp.links > paths.len() as u64
            && let Some(more) = aliases.get(&stamp.key())
        {
            row = row.migrate(more.clone())?;
            paths = self.state.paths(s, &row)?;
        }
        ensure!(
            stamp.size == row.bytes
                && stamp.links == paths.len() as u64
                && unchanged(&paths, &stamp),
            "文件还在其他位置被引用或内容已变，已跳过"
        );
        ensure!(
            fs::copy_hash(&paths[0], &stamp, &mut std::io::sink(), |_| self
                .task
                .check())?
                == row.sha256,
            "本机原件已变化，保留该版本"
        );
        let bytes = self.remote_manifest(original)?;
        let source_dir = paths[0].parent().context("找不到原件目录")?;
        let mut second = None;
        if let Some(root) = external {
            let disk = ExternalDisk::open(root, source_dir, stamp.device)?;
            let folder = root.join("Harborleaf-Archive").join(&row.id);
            fs::directory(&folder, true)?;
            let payload = folder.join("attachment");
            let meta = folder.join("record.json");
            if fs::maybe(&payload)?.is_none() {
                let mut out = tempfile::NamedTempFile::new_in(&folder)?;
                self.receive(original, out.as_file_mut())?;
                out.as_file().sync_all()?;
                out.persist_noclobber(&payload)?;
            } else {
                self.receive(original, &mut std::io::sink())?
            }
            if fs::maybe(&meta)?.is_none() {
                fs::write(&meta, &bytes, false)?
            }
            let first_stamp = fs::stamp(&payload)?;
            let meta_stamp = fs::stamp(&meta)?;
            ensure!(
                first_stamp.device == disk.device
                    && meta_stamp.device == disk.device
                    && first_stamp.size == row.bytes
                    && fs::copy_hash(&payload, &first_stamp, &mut std::io::sink(), |_| self
                        .task
                        .check())?
                        == row.sha256
                    && Record::decode(
                        &fs::small(&meta, LIMIT)?,
                        &row.filename(),
                        Some(&row.target)
                    )?
                    .same_version(&row),
                "第二份副本校验失败"
            );
            Location::at(&payload, false)?.sync()?;
            second = Some((root, disk, payload, first_stamp, meta, meta_stamp));
        } else {
            self.receive(original, &mut std::io::sink())?;
        }
        if row.id != original.id {
            let stage = self.state.stage()?;
            self.remote.prepare()?;
            self.publish(&row, stage.path())?;
        }
        let check = || -> Result<()> {
            self.task.check()?;
            check_closed(row.source)?;
            if let Some((root, disk, file, a, meta, b)) = &second {
                disk.recheck(root, source_dir, stamp.device)?;
                ensure!(
                    fs::stamp(file)? == *a && fs::stamp(meta)? == *b,
                    "外接盘已移除或文件已更改"
                );
            }
            Ok(())
        };
        let journal = ledger(self.state, &row)?;
        protected_release(&paths, &row, stamp, &journal, check)?;
        for entry in [&row, original] {
            if let Ok(path) = restored_marker(self.state, entry)
                && let Ok(item) = Location::at(&path, false)
                && let Ok(stamp) = item.stamp()
            {
                let _ = item.remove_checked(&stamp);
            }
        }
        Ok((row, stamp.blocks.saturating_mul(512)))
    }
    pub fn recover(&mut self, id: &str) -> Result<PathBuf> {
        let _guard = self.state.operation(self.profile)?;
        let s = self.current()?;
        let recovery = Recovery::read(self.state, &s, self.profile, id)?;
        if !recovery.try_local_recovery(self.task)? {
            self.restore_locked(&s, &recovery.log.entry, false)?;
        }
        recovery.finish(self.state, self.task)
    }
}

impl State {
    /// Recover an interrupted release using its verified local inode. A missing
    /// local copy returns `None` and leaves the journal ready for remote recovery.
    pub fn recover_local(&self, p: &Profile, id: &str) -> Result<Option<PathBuf>> {
        let _guard = self.operation(p)?;
        let s = self.settings()?;
        ensure!(
            s.selected(Some(&p.target))? == p,
            "设置已更新，请重新选择归档位置"
        );
        let recovery = Recovery::read(self, &s, p, id)?;
        let task = Task::default();
        if !recovery.try_local_recovery(&task)? {
            return Ok(None);
        }
        recovery.finish(self, &task).map(Some)
    }
}

struct Recovery {
    journal: PathBuf,
    receipt: Stamp,
    log: Pending,
    paths: Vec<PathBuf>,
}
impl Recovery {
    fn read(state: &State, s: &Settings, p: &Profile, id: &str) -> Result<Self> {
        let id = id.to_ascii_uppercase();
        ensure!(uuid(&id), "请提供完整的清单 ID");
        let journal = state
            .root(&p.target)?
            .join("releases")
            .join(format!("{id}.json"));
        let receipt = fs::maybe(&journal)?.context("没有对应的未完成操作")?;
        let log = Pending::read(&journal)?;
        ensure!(
            log.entry.target == p.target && fs::stamp(&journal)? == receipt,
            "恢复操作记录已变更或不属于当前归档位置"
        );
        let paths = state.paths(s, &log.entry)?;
        Ok(Self {
            journal,
            receipt,
            log,
            paths,
        })
    }

    fn try_local_recovery(&self, task: &Task) -> Result<bool> {
        recover_held(&self.paths, &self.log.entry, self.log.original, task)
    }

    fn finish(self, state: &State, task: &Task) -> Result<PathBuf> {
        let r = &self.log.entry;
        let main = self
            .paths
            .iter()
            .find(|p| p.file_name().is_some_and(|n| n == r.name()))
            .unwrap_or(&self.paths[0]);
        let stamp = fs::stamp(main)?;
        ensure!(
            unchanged(&self.paths, &stamp)
                && fs::copy_hash(main, &stamp, &mut std::io::sink(), |_| task.check())? == r.sha256
                && unchanged(&self.paths, &stamp),
            "恢复后的原件状态变化，保留恢复记录"
        );
        fs::json(&restored_marker(state, r)?, &stamp, true)?;
        fs::json(
            &state
                .root(&r.target)?
                .join("recovered")
                .join(format!("{}.json", r.id)),
            &self.log.original,
            true,
        )?;
        erase_journal(&self.journal, &self.receipt)?;
        Ok(main.clone())
    }
}

fn recover_held(paths: &[PathBuf], r: &Record, stamp: Stamp, task: &Task) -> Result<bool> {
    let mut matches = vec![];
    for prefix in ["modleaf", "harborleaf"] {
        for path in held(paths, &r.id, prefix)? {
            task.check()?;
            if let Some(current) = fs::maybe(&path)? {
                ensure!(
                    current.same_file(&stamp),
                    "临时文件与中断记录不一致，已保留"
                );
                matches.push(path);
            }
        }
    }
    let Some(path) = matches.first() else {
        // The interruption can precede the first rename or follow the last
        // recovery link. In both cases an intact original can close the journal.
        let Some(current) = fs::maybe(&paths[0])? else {
            return Ok(false);
        };
        return Ok(current.same_file(&stamp)
            && unchanged(paths, &current)
            && fs::copy_hash(&paths[0], &current, &mut std::io::sink(), |_| task.check())?
                == r.sha256);
    };
    let basis = Location::at(path, false)?;
    let current = basis.stamp()?;
    ensure!(
        current.same_file(&stamp)
            && fs::copy_hash(path, &current, &mut std::io::sink(), |_| task.check())? == r.sha256,
        "中断时保留的文件校验失败"
    );
    for p in paths {
        if let Some(existing) = fs::maybe(p)?
            && existing != current
        {
            bail!("恢复路径已有不同内容，保留副本")
        }
    }
    let mut created = Vec::new();
    let result = (|| -> Result<()> {
        for p in paths {
            task.check()?;
            let item = Location::at(p, true)?;
            let latest = basis.stamp()?;
            ensure!(latest.same_file(&stamp), "恢复期间保留的副本发生变化");
            if let Some(existing) = item.maybe()? {
                ensure!(existing == latest, "恢复路径已有不同内容，保留副本");
            } else {
                basis.link(&item)?;
                created.push(item);
                created.last().unwrap().sync()?;
            }
        }
        ensure!(
            unchanged(paths, &basis.stamp()?),
            "恢复期间原件路径发生变化"
        );
        Ok(())
    })();
    if let Err(err) = result {
        for item in created.iter().rev() {
            if let Ok(current) = item.stamp()
                && current.same_file(&stamp)
            {
                let _ = item.remove_checked(&current).and_then(|_| item.sync());
            }
        }
        return Err(err);
    }
    for extra in matches {
        task.check()?;
        let item = Location::at(&extra, false)?;
        let current = item.stamp()?;
        ensure!(
            current.same_file(&stamp)
                && current.links > paths.len() as u64
                && unchanged(paths, &current),
            "恢复过程中链接状态发生变化"
        );
        item.remove_checked(&current)?;
        item.sync()?;
    }
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, fs as stdfs};
    #[test]
    fn transfer_complete_and_interrupted_link_cleanup() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().canonicalize()?;
        let paths = [dir.join("demo.txt"), dir.join("demo-copy.txt")];
        stdfs::write(&paths[0], b"retained bytes")?;
        stdfs::hard_link(&paths[0], &paths[1])?;
        let stamp = fs::stamp(&paths[0])?;
        let candidate = Candidate {
            source: Source::Wechat,
            paths: vec![
                "sample/msg/file/2020-01/demo.txt".into(),
                "sample/msg/file/2020-01/demo-copy.txt".into(),
            ],
            stamp,
            session: None,
        };
        let r = candidate.record(&sha("target"), &sha("retained bytes"))?;
        let journal = dir.join("journal.json");
        let count = Cell::new(0);
        let stop = || {
            count.set(count.get() + 1);
            ensure!(count.get() != 3, "模拟中止");
            Ok(())
        };
        assert!(protected_release(&paths, &r, stamp, &journal, stop).is_err());
        assert!(!journal.exists());
        assert!(
            paths
                .iter()
                .all(|p| stdfs::read(p).unwrap() == b"retained bytes")
        );
        let saved = held(&paths, &r.id, "harborleaf")?;
        stdfs::hard_link(&paths[0], &saved[0])?;
        stdfs::rename(&paths[0], &saved[1])?;
        assert!(recover_held(&paths, &r, stamp, &Task::default())?);
        assert_eq!(fs::stamp(&paths[0])?, fs::stamp(&paths[1])?);
        protected_release(&paths, &r, fs::stamp(&paths[0])?, &journal, || Ok(()))?;
        assert!(!journal.exists());
        assert!(!paths.iter().any(|p| p.exists()));
        Ok(())
    }

    fn recovery_fixture() -> Result<(tempfile::TempDir, State, Profile, Record, Vec<PathBuf>)> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path().canonicalize()?;
        let state = State::new(&base.join("home"), &base.join("modleaf"))?;
        let profile = Profile {
            label: "fixture".into(),
            target: sha("fixture target"),
            backend: Backend::Detached,
            policy: Policy::default(),
            previous: None,
        };
        let mut settings = Settings::default();
        settings.upsert(profile.clone())?;
        state.save(&settings)?;
        let source = Source::Wechat;
        let relative = [
            "fixture/msg/file/2020-01/example.pdf",
            "fixture/msg/file/2020-01/example2.pdf",
        ];
        let root = state.source(&settings, source)?;
        let paths: Vec<_> = relative.iter().map(|path| root.join(path)).collect();
        fs::directory(paths[0].parent().unwrap(), true)?;
        stdfs::write(&paths[0], b"synthetic")?;
        stdfs::hard_link(&paths[0], &paths[1])?;
        let stamp = fs::stamp(&paths[0])?;
        let row = Candidate {
            source,
            paths: relative.into_iter().map(str::to_owned).collect(),
            stamp,
            session: None,
        }
        .record(&profile.target, &sha(b"synthetic"))?;
        fs::json(
            &ledger(&state, &row)?,
            &Pending {
                entry: row.clone(),
                original: stamp,
            },
            false,
        )?;
        Ok((tmp, state, profile, row, paths))
    }

    #[test]
    fn recovers_new_and_legacy_journals_without_connecting_to_detached_destination() -> Result<()> {
        for prefix in ["harborleaf", "modleaf"] {
            let (_fixture, state, profile, row, paths) = recovery_fixture()?;
            let held = held(&paths, &row.id, prefix)?;
            stdfs::hard_link(&paths[0], &held[0])?;
            stdfs::rename(&paths[0], &held[1])?;
            assert_eq!(
                state.recover_local(&profile, &row.id.to_ascii_lowercase())?,
                Some(paths[0].clone())
            );
            let stamp = fs::stamp(&paths[0])?;
            assert_eq!(stamp, fs::stamp(&paths[1])?);
            assert_eq!(stamp.links, 2);
            assert_eq!(stdfs::read(&paths[0])?, b"synthetic");
            assert!(!held.iter().any(|path| path.exists()));
            assert!(!ledger(&state, &row)?.exists());
            assert!(restored_marker(&state, &row)?.is_file());
            assert_eq!(
                state.presence(&state.settings()?, &row, true),
                Presence::Restored
            );
        }
        Ok(())
    }

    #[test]
    fn conflicting_local_names_and_missing_local_copy_preserve_journal() -> Result<()> {
        let (_fixture, state, profile, row, paths) = recovery_fixture()?;
        let held = held(&paths, &row.id, "modleaf")?;
        stdfs::hard_link(&paths[0], &held[0])?;
        stdfs::rename(&paths[0], &held[1])?;
        stdfs::write(&paths[0], b"different")?;
        assert!(state.recover_local(&profile, &row.id).is_err());
        assert_eq!(stdfs::read(&paths[0])?, b"different");
        assert_eq!(stdfs::read(&held[0])?, b"synthetic");
        assert!(ledger(&state, &row)?.is_file());
        assert!(!restored_marker(&state, &row)?.exists());

        let (_fixture, state, profile, row, paths) = recovery_fixture()?;
        for path in &paths {
            stdfs::remove_file(path)?;
        }
        assert_eq!(state.recover_local(&profile, &row.id)?, None);
        assert!(ledger(&state, &row)?.is_file());
        assert!(!restored_marker(&state, &row)?.exists());
        assert!(paths.iter().all(|path| !path.exists()));
        Ok(())
    }

    #[test]
    fn losing_external_copy_before_final_unlink_keeps_a_recoverable_inode() -> Result<()> {
        let (_fixture, state, profile, row, paths) = recovery_fixture()?;
        let journal = ledger(&state, &row)?;
        stdfs::remove_file(&journal)?;
        let calls = Cell::new(0);
        let recheck = || {
            calls.set(calls.get() + 1);
            ensure!(calls.get() != 5, "模拟外接盘在最终释放前拔除");
            Ok(())
        };
        assert!(protected_release(&paths, &row, fs::stamp(&paths[0])?, &journal, recheck).is_err());
        assert!(journal.is_file());
        assert!(paths.iter().all(|path| !path.exists()));
        assert!(state.recover_local(&profile, &row.id)?.is_some());
        assert_eq!(stdfs::read(&paths[0])?, b"synthetic");
        assert_eq!(fs::stamp(&paths[0])?, fs::stamp(&paths[1])?);
        Ok(())
    }

    #[test]
    fn batch_continues_after_policy_alias_and_full_readback_failures() -> Result<()> {
        use std::{cell::RefCell, io::Write, os::unix::fs::symlink, rc::Rc};

        #[derive(Default)]
        struct FixtureVault {
            values: HashMap<String, Vec<u8>>,
            read_keys: Rc<RefCell<Vec<String>>>,
        }
        impl Store for FixtureVault {
            fn prepare(&mut self) -> Result<()> {
                bail!("unexpected write")
            }
            fn manifests(&mut self) -> Result<Vec<String>> {
                bail!("unexpected list")
            }
            fn contains(&mut self, _: &str, _: u64) -> Result<bool> {
                bail!("unexpected metadata check")
            }
            fn get(&mut self, key: &str, dest: &mut dyn Write, limit: u64) -> Result<()> {
                self.read_keys.borrow_mut().push(key.into());
                let bytes = self.values.get(key).context("missing fixture")?;
                ensure!(bytes.len() as u64 <= limit, "oversized fixture");
                dest.write_all(bytes)?;
                Ok(())
            }
            fn put(&mut self, _: &str, _: &Path, _: &str, _: u64) -> Result<()> {
                bail!("unexpected write")
            }
            fn independent(&self) -> bool {
                true
            }
        }

        let temp = tempfile::tempdir()?;
        let base = temp.path().canonicalize()?;
        let state = State::new(&base.join("home"), &base.join("settings"))?;
        let network = Network {
            endpoint: "ftp://127.0.0.1".into(),
            ..Default::default()
        };
        let policy = Policy {
            sources: [Source::Wechat, Source::Whatsapp].into(),
            ..Default::default()
        };
        let profile = Profile::server("isolated fixtures".into(), network, policy)?;
        let mut settings = Settings::default();
        settings
            .roots
            .insert(Source::Outlook, base.join("exported"));
        settings.upsert(profile.clone())?;
        state.save(&settings)?;

        let mut remote = FixtureVault::default();
        let reads = remote.read_keys.clone();
        let mut rows = vec![];
        let mut paths = vec![];
        let fixtures: &[(Source, &str, &[u8], &[u8])] = &[
            (
                Source::Outlook,
                "blocked.pdf",
                b"outside policy",
                b"outside policy",
            ),
            (
                Source::Wechat,
                "a/msg/file/2020-01/alias.pdf",
                b"unknown link",
                b"unknown link",
            ),
            (
                Source::Whatsapp,
                "a/b/c/corrupt.mp4",
                b"current",
                b"altered",
            ),
            (
                Source::Whatsapp,
                "a/b/c/good.mp4",
                b"survives remotely",
                b"survives remotely",
            ),
        ];
        for &(source, name, local, archived) in fixtures {
            let path = state.source(&settings, source)?.join(name);
            fs::directory(path.parent().unwrap(), true)?;
            stdfs::write(&path, local)?;
            if source == Source::Wechat {
                stdfs::hard_link(&path, base.join("unlisted alias"))?;
            }
            let row = Candidate {
                source,
                paths: vec![name.into()],
                stamp: fs::stamp(&path)?,
                session: None,
            }
            .record(&profile.target, &sha(local))?;
            let meta = serde_json::to_vec(&row)?;
            state.insert(&row, &meta)?;
            remote.values.insert(row.manifest(), meta);
            remote.values.insert(row.object(), archived.to_vec());
            paths.push(path);
            rows.push(row);
        }
        let old_root = legacy_root(&state.home);
        fs::directory(old_root.parent().unwrap(), true)?;
        symlink(&base, &old_root)?;
        let task = Task::default();
        let closed_checks = Cell::new(0);
        let report = Archive {
            state: &state,
            profile: &profile,
            remote: Box::new(remote),
            task: &task,
        }
        .release_using(&rows, None, |source| {
            assert_eq!(source, Source::Whatsapp);
            closed_checks.set(closed_checks.get() + 1);
            Ok(())
        })?;
        assert_eq!(report.ids, vec![rows[3].id.clone()]);
        assert_eq!(report.issues.len(), 3);
        assert!(report.issues[0].contains("该来源未在此归档位置启用"));
        assert!(report.issues[1].contains("无法确认全部旧微信硬链接"));
        assert!(report.issues[2].contains("SHA-256"));
        assert_eq!(
            *reads.borrow(),
            vec![
                rows[2].manifest(),
                rows[2].object(),
                rows[3].manifest(),
                rows[3].object()
            ]
        );
        assert!(closed_checks.get() > 2);
        assert!(paths[..3].iter().all(|path| path.is_file()));
        assert!(!paths[3].exists());
        Ok(())
    }
}

#[cfg(test)]
#[path = "dav_flow.rs"]
mod dav_flow;
