//! Import validated v1 metadata without adopting credentials, moving
//! previews, or writing in the source application.
use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Connection {
    id: String,
    name: String,
    kind: String,
    endpoint: String,
    username: String,
    remote_path: String,
    #[serde(rename = "ftpTLS")]
    tls: bool,
    read_only: bool,
    local_mount_path: Option<String>,
    mount_name: Option<String>,
}

impl Connection {
    fn network(&self) -> Network {
        let endpoint = if self.kind == "ftp" && self.tls {
            self.endpoint.replacen("ftp://", "ftps://", 1)
        } else {
            self.endpoint.clone()
        };
        Network {
            endpoint,
            username: self.username.clone(),
            root: self.remote_path.clone(),
            ..Default::default()
        }
    }

    fn mount(&self, home: &Path) -> Option<PathBuf> {
        if let Some(path) = self.local_mount_path.as_deref().filter(|v| !v.is_empty()) {
            if let Some(part) = path.strip_prefix("~/") {
                return Some(home.join(part));
            }
            return Some(PathBuf::from(path));
        }
        let name = self
            .mount_name
            .as_deref()
            .filter(|v| !v.is_empty())
            .unwrap_or(&self.name);
        component(name).then(|| home.join("Harborleaf").join(name))
    }
}

fn connection(group: &Path, id: Option<&str>) -> Result<Option<Connection>> {
    let Some(id) = id else { return Ok(None) };
    let Some(root) = group.parent().and_then(Path::parent) else {
        return Ok(None);
    };
    let Some(raw) = fs::absent(fs::small(&root.join("connections.json"), 8 * LIMIT))? else {
        return Ok(None);
    };
    // Do not deserialize passwords, key files, commands or Keychain references.
    let connections: Vec<Connection> =
        serde_json::from_slice(&raw).context("无法读取旧连接列表")?;
    Ok(connections
        .into_iter()
        .find(|c| c.id.eq_ignore_ascii_case(id)))
}

#[derive(Debug, Default, Serialize)]
pub struct MigrationReport {
    pub profiles: usize,
    pub inserted: usize,
    pub existing: usize,
    pub pending: usize,
    pub paused: usize,
    pub mounted: usize,
    pub recognized: usize,
    pub detached: usize,
    pub invalid: usize,
    pub conflicts: usize,
    pub wechat_conflicts: usize,
    pub restored: usize,
    pub attempts: usize,
    pub observations: usize,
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

fn attempt_seconds(data: &[u8]) -> Result<i64> {
    let value: f64 = serde_json::from_slice(data)?;
    ensure!(value.is_finite(), "旧版运行时间无效");
    let seconds = (value.floor() as i64)
        .checked_add(APPLE_EPOCH)
        .context("旧版运行时间超出支持范围")?;
    ensure!(
        chrono::DateTime::from_timestamp(seconds, 0).is_some(),
        "旧版运行时间无效"
    );
    Ok(seconds)
}

fn list_or_count(dir: &Path, folder: &str, report: &mut MigrationReport) -> Vec<PathBuf> {
    entries(dir, folder).unwrap_or_else(|_| {
        report.invalid += 1;
        Vec::new()
    })
}

fn pick_policy(dir: &Path, go_target: bool, report: &mut MigrationReport) -> Policy {
    let mut policy = match fs::absent(fs::small(&dir.join("policy.json"), LIMIT)) {
        Ok(Some(bytes)) => match serde_json::from_slice::<Policy>(&bytes) {
            Ok(policy) if policy.validate().is_ok() => policy,
            _ => {
                report.invalid += 1;
                Policy::default()
            }
        },
        Ok(None) => Policy::default(),
        Err(_) => {
            report.invalid += 1;
            Policy::default()
        }
    };
    if policy.scheduled {
        report.paused += 1;
    }
    policy.scheduled = false;
    if go_target && let Some(parent) = dir.parent() {
        match fs::absent(fs::small(&parent.join("directory"), 1024)) {
            Ok(Some(data)) => match std::str::from_utf8(&data) {
                Ok(directory) if parts(directory).is_some() => {
                    policy.directory = directory.to_owned()
                }
                _ => report.invalid += 1,
            },
            Ok(None) => {}
            Err(_) => report.invalid += 1,
        }
    }
    policy
}

struct Target {
    group: PathBuf,
    policy: Policy,
    current: bool,
    label: String,
    inferred_mount: Option<PathBuf>,
}

type RowKey = (String, String);

#[derive(Default)]
struct Collected {
    rows: BTreeMap<RowKey, (Record, PathBuf)>,
    blocked: BTreeSet<RowKey>,
    journals: BTreeMap<RowKey, Pending>,
    blocked_journals: BTreeSet<RowKey>,
    markers: BTreeSet<RowKey>,
    observations: Vec<(RowKey, Observation)>,
    attempts: BTreeMap<String, i64>,
    targets: BTreeMap<String, Target>,
}

impl Collected {
    fn row(&mut self, row: Record, source: PathBuf, report: &mut MigrationReport) {
        let key = (row.target.clone(), row.id.clone());
        if self.blocked.contains(&key) {
            return;
        }
        if let Some((other, _)) = self.rows.get(&key) {
            if !other.same_version(&row) {
                self.rows.remove(&key);
                self.blocked.insert(key);
                report.conflicts += 1;
            }
        } else {
            self.rows.insert(key, (row, source));
        }
    }

    fn journal(&mut self, log: Pending, report: &mut MigrationReport) {
        let key = (log.entry.target.clone(), log.entry.id.clone());
        if self.blocked_journals.contains(&key) {
            return;
        }
        if let Some(other) = self.journals.get(&key) {
            if !other.entry.same_version(&log.entry) || other.original != log.original {
                self.journals.remove(&key);
                self.blocked_journals.insert(key);
                report.conflicts += 1;
            }
        } else {
            self.journals.insert(key, log);
        }
    }

    fn metadata(
        &mut self,
        dir: &Path,
        rows: &[(Record, PathBuf)],
        keys: &BTreeSet<String>,
        active: Option<&str>,
        report: &mut MigrationReport,
    ) {
        let known: BTreeMap<_, _> = rows.iter().map(|(row, _)| (row.id.as_str(), row)).collect();
        for path in list_or_count(dir, "restored", report) {
            let marker = fs::filename(&path)
                .ok()
                .and_then(|file| file.strip_suffix(".json"))
                .and_then(|id| known.get(id))
                .filter(|_| fs::small(&path, 0).is_ok());
            if let Some(row) = marker {
                self.markers.insert((row.target.clone(), row.id.clone()));
            } else {
                report.invalid += 1;
            }
        }
        for path in list_or_count(dir, "observed", report) {
            let read = (|| -> Result<_> {
                let bytes = fs::small(&path, LIMIT)?;
                let mark: Observation = serde_json::from_slice(&bytes)?;
                let row = known
                    .get(mark.record_id.as_str())
                    .context("观察记录缺少可信清单")?;
                ensure!(
                    valid_stamp(&mark.stamp, row) && fs::filename(&path)? == observation_name(row),
                    "旧观察戳不匹配"
                );
                Ok(((row.target.clone(), row.id.clone()), mark))
            })();
            match read {
                Ok(observation) => self.observations.push(observation),
                Err(_) => report.invalid += 1,
            }
        }
        for target in keys {
            let scoped = dir.join("attempts").join(format!("{}.json", sha(target)));
            let mut bytes = fs::absent(fs::small(&scoped, 100));
            // An old unscoped stamp can be attributed only if this group
            // describes one target and its configured target does not disagree.
            if matches!(bytes, Ok(None)) && keys.len() == 1 && active.is_none_or(|id| id == target)
            {
                bytes = fs::absent(fs::small(&dir.join("last-attempt.json"), 100));
            }
            match bytes.and_then(|b| b.as_deref().map(attempt_seconds).transpose()) {
                Ok(Some(seconds)) => {
                    self.attempts
                        .entry(target.clone())
                        .and_modify(|old| *old = (*old).max(seconds))
                        .or_insert(seconds);
                }
                Ok(None) => {}
                Err(_) => report.invalid += 1,
            }
        }
    }
}

impl State {
    pub fn suggested_network(&self, p: &Profile) -> Result<Option<Network>> {
        let Some(path) = &p.previous else {
            return Ok(None);
        };
        Ok(connection(path, p.policy.connection.as_deref())?
            .filter(|c| !c.read_only)
            .map(|c| c.network())
            .filter(|n| {
                n.identity(&p.policy.directory)
                    .is_ok_and(|key| key == p.target)
            }))
    }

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

    pub fn import(&self, root: &Path, mount: Option<&Path>) -> Result<MigrationReport> {
        let root = fs::absolute(root)?;
        ensure!(
            !self.data.starts_with(&root) && !root.starts_with(&self.data),
            "请为 Modleaf 使用独立数据目录"
        );
        let mut report = MigrationReport::default();
        let mut settings = self.settings()?;
        let initial = settings.clone();
        let mut found = Collected::default();
        let mut guards = Vec::new();
        let sources = groups(&root)?;
        ensure!(
            !sources.is_empty(),
            "没有找到旧版归档，请选中 AttachmentArchive 或带 records 的目标文件夹"
        );
        for group in sources {
            if fs::directory(&group, false).is_err() {
                report.invalid += 1;
                continue;
            }
            match fs::absent(fs::open(&group.join(".operation-lock"))) {
                Ok(Some(lock)) => {
                    lock.try_lock_shared()
                        .context("旧程序正在写入归档，请稍后重试")?;
                    guards.push(lock);
                }
                Ok(None) => {}
                Err(_) => {
                    report.invalid += 1;
                    continue;
                }
            }
            let target_hint = fs::filename(&group).ok().filter(|name| valid_sha(name));
            let policy = pick_policy(&group, target_hint.is_some(), &mut report);
            let conn = connection(&group, policy.connection.as_deref()).unwrap_or_else(|_| {
                report.invalid += 1;
                None
            });
            let identity = conn
                .as_ref()
                .filter(|c| !c.read_only)
                .and_then(|c| c.network().identity(&policy.directory).ok());
            let active = identity.as_deref();
            let mut keys = BTreeSet::new();
            let rows = match read_catalog(&group, target_hint) {
                Ok((rows, invalid)) => {
                    report.invalid += invalid;
                    rows
                }
                Err(_) => {
                    report.invalid += 1;
                    Vec::new()
                }
            };
            keys.extend(rows.iter().map(|(row, _)| row.target.clone()));
            for path in list_or_count(&group, "releases", &mut report) {
                match Pending::read(&path) {
                    Ok(log) if target_hint.is_none_or(|target| target == log.entry.target) => {
                        keys.insert(log.entry.target.clone());
                        found.journal(log, &mut report);
                    }
                    _ => report.invalid += 1,
                }
            }
            if keys.is_empty()
                && let Some(id) = active
            {
                keys.insert(id.to_owned());
            }
            found.metadata(&group, &rows, &keys, active, &mut report);
            for (row, path) in rows {
                found.row(row, path, &mut report);
            }
            for key in keys {
                let current = active == Some(&key);
                let mut new_policy = policy.clone();
                if !current {
                    new_policy.sources.clear();
                }
                let target = Target {
                    group: group.clone(),
                    policy: new_policy,
                    current,
                    label: conn.as_ref().map(|c| c.name.clone()).unwrap_or_default(),
                    inferred_mount: conn
                        .as_ref()
                        .filter(|_| current)
                        .and_then(|c| c.mount(&self.home)),
                };
                match found.targets.entry(key) {
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(target);
                    }
                    std::collections::btree_map::Entry::Occupied(mut entry)
                        if current && !entry.get().current =>
                    {
                        entry.insert(target);
                    }
                    _ => {}
                }
            }
        }
        if found.targets.is_empty() {
            ensure!(report.invalid > 0, "没有找到可导入的清单或连接");
            return Ok(report);
        }

        let single = found.targets.len() == 1;
        let existing_wechat = settings
            .profiles
            .iter()
            .any(|p| p.policy.sources.contains(&Source::Wechat));
        let incoming_wechat = found
            .targets
            .iter()
            .filter(|(key, target)| {
                target.policy.sources.contains(&Source::Wechat)
                    && !settings.profiles.iter().any(|p| &p.target == *key)
            })
            .count();
        for (key, mut target) in std::mem::take(&mut found.targets) {
            report.profiles += 1;
            if target.current {
                report.recognized += 1;
            }
            let backend = mount
                .map(PathBuf::from)
                .or(target.inferred_mount)
                .and_then(|p| fs::absolute(&p).ok())
                .and_then(|root| {
                    mounted(
                        &root,
                        &target.policy.directory,
                        &key,
                        single || mount.is_none(),
                    )
                })
                .unwrap_or(Backend::Detached);
            match backend {
                Backend::Mounted { .. } => report.mounted += 1,
                _ => report.detached += 1,
            }
            if let Some(prev) = settings.profiles.iter_mut().find(|p| p.target == key) {
                if prev.backend == Backend::Detached && backend != Backend::Detached {
                    prev.backend = backend
                }
                continue;
            }
            if (existing_wechat || incoming_wechat > 1)
                && target.policy.sources.remove(&Source::Wechat)
            {
                report.wechat_conflicts += 1;
            }
            let label = label(&settings, &key, &target.label, target.current);
            let profile = Profile {
                label,
                target: key.clone(),
                backend,
                policy: target.policy,
                previous: Some(target.group),
            };
            if settings.selected.is_none() {
                settings.selected = Some(key)
            }
            settings.profiles.push(profile);
        }
        settings.validate()?;
        let _lock = fs::lock(&self.data.join(".operation-lock"))?;
        ensure!(initial == self.settings()?, "设置刚刚变更，请重试");
        let mut batch = ImportBatch::new(self);
        let result = self.write_import(&settings, found, &mut batch, &mut report);
        let synced = batch.flush();
        result?;
        synced?;
        if settings != initial {
            fs::json(&self.data.join("settings.json"), &settings, true)?;
        }
        Ok(report)
    }

    fn write_import(
        &self,
        settings: &Settings,
        found: Collected,
        batch: &mut ImportBatch,
        report: &mut MigrationReport,
    ) -> Result<()> {
        let mut accepted = BTreeSet::new();
        for (key, (row, source)) in found.rows {
            let file = self.root(&row.target)?.join(row.manifest());
            let alternate = file.with_extension(if row.compressed() {
                "json"
            } else {
                "codex-zstd"
            });
            if !matches!(fs::maybe(&alternate), Ok(None)) {
                report.conflicts += 1;
                continue;
            }
            match fs::absent(fs::small(&file, LIMIT)) {
                Ok(None) => {
                    // Re-read only the file about to be copied. Never hold
                    // all source bytes in memory or publish a stale snapshot.
                    let verified = fs::small(&source, LIMIT).and_then(|bytes| {
                        let current =
                            Record::decode(&bytes, fs::filename(&source)?, Some(&row.target))?;
                        ensure!(current == row, "旧清单在导入期间发生了变化");
                        Ok(bytes)
                    });
                    let bytes = match verified {
                        Ok(bytes) => bytes,
                        Err(_) => {
                            report.invalid += 1;
                            continue;
                        }
                    };
                    batch.write(&file, &bytes)?;
                    self.backfill_card(settings, &row, batch)?;
                    report.inserted += 1;
                }
                Ok(Some(prior))
                    if Record::decode(&prior, &row.filename(), Some(&row.target))
                        .is_ok_and(|p| p.same_version(&row)) =>
                {
                    if row.source == Source::Wechat {
                        // same_version permits a different archive time. Pin
                        // only the exact record that is actually installed.
                        let local = Record::decode(&prior, &row.filename(), Some(&row.target))?;
                        if local == row {
                            self.backfill_card(settings, &local, batch)?;
                        }
                    }
                    report.existing += 1;
                }
                _ => {
                    report.conflicts += 1;
                    continue;
                }
            }
            accepted.insert(key);
        }
        for (key, log) in found.journals {
            if found.blocked.contains(&key) {
                continue;
            }
            // A journal must not supersede a conflicting healthy or damaged
            // record, but it may be the only record of an interrupted release.
            let records = self.root(&key.0)?.join("records");
            let has_slot = ["json", "codex-zstd"].into_iter().any(|ext| {
                !matches!(
                    fs::maybe(&records.join(format!("{}.{ext}", key.1))),
                    Ok(None)
                )
            });
            if has_slot
                && !self
                    .record(&key.0, &key.1)
                    .is_ok_and(|row| row.same_version(&log.entry))
            {
                report.conflicts += 1;
                continue;
            }
            let dir = self.root(&log.entry.target)?;
            let name = format!("{}.json", log.entry.id);
            if !matches!(fs::maybe(&dir.join("recovered").join(&name)), Ok(None)) {
                continue;
            }
            let path = dir.join("releases").join(name);
            match fs::maybe(&path) {
                Ok(None) => batch.write(&path, &serde_json::to_vec(&log)?)?,
                Ok(Some(_))
                    if Pending::read(&path).is_ok_and(|old| {
                        old.entry.same_version(&log.entry) && old.original == log.original
                    }) => {}
                _ => {
                    report.conflicts += 1;
                    continue;
                }
            }
            report.pending += 1;
        }
        for (target, id) in found.markers {
            if !accepted.contains(&(target.clone(), id.clone())) {
                continue;
            }
            let path = self
                .root(&target)?
                .join("restored")
                .join(format!("{id}.json"));
            if matches!(fs::maybe(&path), Ok(None)) {
                batch.write(&path, b"")?;
                report.restored += 1;
            }
        }
        for ((target, id), observation) in found.observations {
            if !accepted.contains(&(target.clone(), id.clone())) {
                continue;
            }
            let row = self.record(&target, &id)?;
            let path = self
                .root(&target)?
                .join("observed")
                .join(observation_name(&row));
            if matches!(fs::maybe(&path), Ok(None)) {
                batch.write(&path, &serde_json::to_vec(&observation)?)?;
                report.observations += 1;
            }
        }
        for (target, seconds) in found.attempts {
            let path = self.root(&target)?.join("last-attempt.json");
            if matches!(fs::maybe(&path), Ok(None)) {
                batch.write(&path, &serde_json::to_vec(&seconds)?)?;
                report.attempts += 1;
            }
        }
        Ok(())
    }
}

fn mounted(root: &Path, directory: &str, key: &str, allow_flat: bool) -> Option<Backend> {
    let base = root.join(directory);
    let slots = base.join("harborleaf-transfer-v1").join(key);
    let flat = base.join("harborleaf-v1");
    for (vault, slots) in [(slots, true), (flat, false)] {
        if (slots || allow_flat)
            && fs::directory(&vault.join("records"), false).is_ok()
            && fs::directory(&vault.join("objects"), false).is_ok()
        {
            return Some(Backend::Mounted { vault, slots });
        }
    }
    None
}

fn label(settings: &Settings, key: &str, name: &str, current: bool) -> String {
    let name = name.trim();
    let name = if name.is_empty()
        || name.len() > 172
        || name.chars().any(char::is_control)
        || valid_sha(name)
    {
        "Harborleaf"
    } else {
        name
    };
    let used = |name: &str| {
        settings
            .profiles
            .iter()
            .any(|p| p.label.to_lowercase() == name.to_lowercase())
    };
    if current && !used(name) {
        return name.to_owned();
    }
    for n in [8, 16, 32, 64] {
        let choice = format!("{name} · {}", &key[..n]);
        if !used(&choice) {
            return choice;
        }
    }
    for counter in 2.. {
        let choice = format!("{name} · {} ({counter})", &key[..64]);
        if !used(&choice) {
            return choice;
        }
    }
    unreachable!()
}
