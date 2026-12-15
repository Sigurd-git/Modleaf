use crate::{
    files::{self as fs, Location},
    *,
};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    collections::BTreeSet,
    io::Write,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Presence {
    Original,
    Restored,
    Missing,
    Changed,
    Inaccessible,
}
impl Presence {
    pub fn label(self) -> &'static str {
        match self {
            Self::Original => "本机保留",
            Self::Restored => "已取回",
            Self::Missing => "原件缺失",
            Self::Changed => "已变化",
            Self::Inaccessible => "不可访问",
        }
    }
}
fn quarantine(path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    modleaf_platform::quarantine(path)?;
    #[cfg(not(target_os = "macos"))]
    let _ = path;
    Ok(())
}
fn marker(state: &State, r: &Record) -> Result<PathBuf> {
    Ok(state
        .root(&r.target)?
        .join("restored")
        .join(format!("{}.json", r.id)))
}
impl State {
    pub fn presence(&self, s: &Settings, r: &Record, verify: bool) -> Presence {
        let result = || -> Result<Presence> {
            let paths = self.paths(s, r)?;
            let mut keys = BTreeSet::new();
            let mut missing = false;
            let mut local = None;
            for path in &paths {
                let Some(stamp) = fs::maybe(path)? else {
                    missing = true;
                    continue;
                };
                keys.insert(stamp.key());
                local = Some((path, stamp));
            }
            if missing {
                return Ok(Presence::Missing);
            }
            let Some((path, stamp)) = local else {
                return Ok(Presence::Missing);
            };
            if keys.len() > 1 || stamp.size != r.bytes {
                return Ok(Presence::Changed);
            }
            let restored = fs::absent(fs::small(&marker(self, r)?, LIMIT))?;
            let marker_stamp = restored
                .as_ref()
                .and_then(|raw| serde_json::from_slice::<Stamp>(raw).ok());
            let recognized = stamp == r.stamp
                || marker_stamp == Some(stamp)
                || self.observation(r).ok().flatten() == Some(stamp);
            if verify {
                if fs::digest(path, &stamp)? != r.sha256 {
                    return Ok(Presence::Changed);
                }
            } else if !recognized {
                return Ok(Presence::Changed);
            }
            if restored.is_some()
                && (verify || marker_stamp == Some(stamp) || marker_stamp.is_none() && recognized)
            {
                return Ok(Presence::Restored);
            }
            Ok(Presence::Original)
        };
        result().unwrap_or(Presence::Inaccessible)
    }
    fn cache_path(&self, r: &Record) -> Result<PathBuf> {
        r.validate(&r.target)?;
        Ok(self
            .root(&r.target)?
            .join("preview")
            .join(&r.id)
            .join(r.name()))
    }
    pub fn cached(&self, r: &Record) -> Result<Option<PathBuf>> {
        let path = self.cache_path(r)?;
        let Some(stamp) = fs::maybe(&path)? else {
            return Ok(None);
        };
        ensure!(
            stamp.links == 1 && stamp.size == r.bytes && fs::digest(&path, &stamp)? == r.sha256,
            "预览文件已编辑，已保留它。请先移走该副本"
        );
        Ok(Some(path))
    }
    // Preview data is disjoint from originals, release journals and credentials.
    // A user can preview an already committed object during a long backup.
    fn preview_lock(&self, r: &Record) -> Result<std::fs::File> {
        r.validate(&r.target)?;
        fs::lock(&self.root(&r.target)?.join("preview-locks").join(&r.id))
    }
    pub fn cached_preview(&self, r: &Record) -> Result<Option<PathBuf>> {
        let _lock = self.preview_lock(r)?;
        ensure!(self.record(&r.target, &r.id)?.same_version(r), "清单已变化");
        let path = self.cached(r)?;
        if let Some(ref path) = path {
            filetime::set_file_mtime(path, filetime::FileTime::now())?;
        }
        Ok(path)
    }
    pub fn remove_preview(&self, r: &Record) -> Result<bool> {
        let _lock = self.preview_lock(r)?;
        self.discard_cache(r)
    }
    fn discard_cache(&self, r: &Record) -> Result<bool> {
        let path = self.cache_path(r)?;
        let Some(stamp) = fs::maybe(&path)? else {
            return Ok(false);
        };
        let folder = path.parent().unwrap();
        ensure!(
            stamp.links == 1
                && stamp.size == r.bytes
                && fs::list(folder)? == [path.to_owned()]
                && fs::digest(&path, &stamp)? == r.sha256,
            "预览已变化，保留整个目录"
        );
        Location::at(&path, false)?.remove_checked(&stamp)?;
        let _ = std::fs::remove_dir(folder);
        Ok(true)
    }
    pub fn trim(&self, p: &Profile, time: i64) -> Result<usize> {
        ensure!(
            self.settings()?.selected(Some(&p.target))? == p,
            "预览策略已变化"
        );
        let cutoff = time.saturating_sub(i64::from(p.policy.cache_hours) * 3600);
        let mut removed = 0;
        for folder in entries(&self.root(&p.target)?, "preview")? {
            let Ok(id) = fs::filename(&folder) else {
                continue;
            };
            if !uuid(id) || fs::directory(&folder, false).is_err() {
                continue;
            }
            let Ok(row) = self.record(&p.target, id) else {
                continue;
            };
            let Ok(_guard) = self.preview_lock(&row) else {
                continue;
            };
            if let Ok(stamp) = fs::stamp(&self.cache_path(&row)?)
                && stamp.mtime <= cutoff
                && self.discard_cache(&row).is_ok_and(|b| b)
            {
                removed += 1
            }
        }
        Ok(removed)
    }
    pub fn external_restore(
        &self,
        s: &Settings,
        target: &str,
        folder: &Path,
        task: &Task,
    ) -> Result<PathBuf> {
        let profile = s.selected(Some(target))?;
        let _guard = self.operation(profile)?;
        ensure!(self.settings()? == *s, "设置已变化");
        let data = fs::small(&folder.join("record.json"), LIMIT)?;
        let row: Record = serde_json::from_slice(&data)?;
        row.validate(target)?;
        ensure!(
            row.source == Source::Whatsapp,
            "只有 WhatsApp 支持外接盘副本恢复"
        );
        let local = self.root(target)?.join(row.manifest());
        if fs::maybe(&local)?.is_some() {
            ensure!(
                self.record(target, &row.id)?.same_version(&row),
                "外接盘清单与本机版本冲突"
            );
        }
        ensure!(
            fs::maybe(&local.with_extension("codex-zstd"))?.is_none(),
            "本机有冲突的同 ID 清单"
        );
        let file = folder.join("attachment");
        let stamp = fs::stamp(&file)?;
        ensure!(stamp.size == row.bytes, "副本长度不符");
        let path = restore_from(self, s, &row, task, false, |out| {
            ensure!(
                fs::copy_hash(&file, &stamp, out, |_| task.check())? == row.sha256,
                "外接盘副本校验失败"
            );
            Ok(())
        })?;
        self.insert(&row, &data)?;
        Ok(path)
    }
}

impl Archive<'_> {
    pub fn preview(&mut self, r: &Record) -> Result<PathBuf> {
        let _guard = self.state.preview_lock(r)?;
        self.current()?;
        self.check_row(r)?;
        if let Some(path) = self.state.cached(r)? {
            filetime::set_file_mtime(&path, filetime::FileTime::now())?;
            return Ok(path);
        }
        let path = self.state.cache_path(r)?;
        self.write_copy(r, &path)?;
        Ok(path)
    }
    pub fn export(&mut self, r: &Record, folder: &Path) -> Result<PathBuf> {
        let _guard = self.state.operation(self.profile)?;
        self.current()?;
        self.check_row(r)?;
        fs::directory(folder, false)?;
        let path = fs::absolute(folder)?.join(r.name());
        self.write_copy(r, &path)?;
        Ok(path)
    }
    fn write_copy(&mut self, r: &Record, path: &Path) -> Result<()> {
        ensure!(fs::maybe(path)?.is_none(), "同名文件已存在，未覆盖");
        let parent = path.parent().context("请选择导出目录")?;
        fs::directory(parent, true)?;
        let mut out = NamedTempFile::new_in(parent)?;
        self.remote_manifest(r)?;
        self.receive(r, out.as_file_mut())?;
        out.as_file().sync_all()?;
        quarantine(out.path())?;
        self.task.check()?;
        out.persist_noclobber(path)?;
        Ok(())
    }
    pub fn restore(&mut self, r: &Record) -> Result<PathBuf> {
        let _guard = self.state.operation(self.profile)?;
        let settings = self.current()?;
        self.check_row(r)?;
        self.restore_locked(&settings, r, false)
    }
    pub(crate) fn restore_locked(
        &mut self,
        s: &Settings,
        r: &Record,
        empty: bool,
    ) -> Result<PathBuf> {
        self.restore_checked(s, r, empty, || Ok(()))
    }

    pub(crate) fn restore_checked(
        &mut self,
        s: &Settings,
        r: &Record,
        empty: bool,
        before_payload: impl FnOnce() -> Result<()>,
    ) -> Result<PathBuf> {
        let state = self.state;
        let task = self.task;
        restore_from(state, s, r, task, empty, |out| {
            self.remote_manifest(r)?;
            task.check()?;
            before_payload()?;
            task.check()?;
            self.receive(r, out)
        })
    }
}

fn restore_from(
    state: &State,
    s: &Settings,
    r: &Record,
    task: &Task,
    must_be_absent: bool,
    fetch: impl FnOnce(&mut dyn Write) -> Result<()>,
) -> Result<PathBuf> {
    let paths = state.paths(s, r)?;
    let main = paths
        .iter()
        .find(|p| p.file_name().is_some_and(|n| n == r.name()))
        .unwrap_or(&paths[0])
        .clone();
    let mut missing = Vec::new();
    let mut existing: Option<(&Path, Stamp)> = None;
    for path in &paths {
        task.check()?;
        match fs::maybe(path)? {
            None => missing.push(path),
            Some(stamp) => {
                ensure!(!must_be_absent, "原件仍在微信中，不自动取回");
                if let Some((_, expected)) = existing {
                    ensure!(stamp == expected, "同名文件位于不同磁盘或已拆分，保留原状")
                } else {
                    ensure!(
                        stamp.size == r.bytes && fs::digest(path, &stamp)? == r.sha256,
                        "原路径已有不同内容，未覆盖"
                    );
                    existing = Some((path, stamp))
                }
            }
        }
    }
    if missing.is_empty() {
        return Ok(main);
    }
    let mut staged = None;
    let (basis, expected) = if let Some(pair) = existing {
        pair
    } else {
        let parent = missing[0].parent().context("无效的还原路径")?;
        fs::directory(parent, true)?;
        let mut temp = tempfile::Builder::new()
            .prefix(".modleaf-restore-")
            .tempfile_in(parent)?;
        fetch(temp.as_file_mut())?;
        temp.as_file().sync_all()?;
        filetime::set_file_handle_times(
            temp.as_file(),
            None,
            Some(filetime::FileTime::from_unix_time(
                r.stamp.mtime,
                r.stamp.mnanos as u32,
            )),
        )?;
        quarantine(temp.path())?;
        let stamp = fs::stamp(temp.path())?;
        ensure!(
            stamp.size == r.bytes
                && fs::copy_hash(temp.path(), &stamp, &mut std::io::sink(), |_| task.check())?
                    == r.sha256,
            "暂存副本校验未通过"
        );
        staged = Some(temp);
        (staged.as_ref().unwrap().path(), stamp)
    };
    let source = Location::at(basis, false)?;
    let mut created = Vec::new();
    let result = (|| -> Result<()> {
        for path in missing {
            task.check()?;
            let dest = Location::at(path, true)?;
            ensure!(expected.same_file(&source.stamp()?), "还原副本发生变化");
            source
                .link(&dest)
                .context("已有同名文件或磁盘不支持硬链接，未覆盖原件")?;
            created.push(dest);
        }
        for path in &paths {
            ensure!(expected.same_file(&fs::stamp(path)?), "还原时文件被改动")
        }
        Ok(())
    })();
    if let Err(e) = result {
        for item in created.iter().rev() {
            if let Ok(stamp) = item.stamp()
                && stamp.same_file(&expected)
            {
                let _ = item.remove_checked(&stamp);
            }
        }
        return Err(e);
    }
    drop(staged);
    let stamp = fs::stamp(&main)?;
    if stamp.size != r.bytes || !stamp.same_file(&expected) {
        bail!("还原路径变化，未自动打开")
    }
    // This is a local presentation marker, never proof that remote content exists.
    fs::json(&marker(state, r)?, &stamp, true)?;
    state.observe(r, stamp)?;
    Ok(main)
}
