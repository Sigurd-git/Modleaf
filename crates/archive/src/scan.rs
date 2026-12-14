use crate::{files as fs, session, *};
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{
    collections::{BTreeSet, HashMap},
    path::Path,
};
use walkdir::{DirEntry, WalkDir};

#[derive(Default, Debug, Serialize)]
pub struct Scan {
    pub candidates: Vec<Candidate>,
    pub checked: usize,
    pub issues: Vec<String>,
}
#[derive(Debug)]
struct Found {
    kind: Kind,
    path: String,
    stamp: Stamp,
}
fn visit(root: &Path, e: &DirEntry, dir: impl Fn(&[&str]) -> bool) -> bool {
    if e.depth() == 0 {
        return e.file_type().is_dir();
    }
    if e.file_type().is_symlink() {
        return false;
    }
    let Some(s) = e.path().strip_prefix(root).ok().and_then(Path::to_str) else {
        return false;
    };
    let Some(p) = parts(s) else { return false };
    !e.file_type().is_dir()
        || (!["app", "bundle", "framework", "pkg", "photoslibrary"]
            .contains(&extension(p.last().unwrap()).as_str())
            && dir(&p))
}
type SessionOwner = (Option<String>, i64, String, Session);
type Group = (
    Source,
    Option<String>,
    Option<String>,
    Option<Media>,
    bool,
    (i64, u64),
);
fn add(groups: &mut HashMap<Group, Candidate>, src: Source, f: Found, session: Option<Session>) {
    let k = f.kind;
    let group = (
        src,
        k.session,
        k.project,
        src.session().then_some(k.media),
        k.compressed,
        f.stamp.key(),
    );
    let candidate = groups.entry(group).or_insert_with(|| Candidate {
        source: src,
        paths: vec![],
        stamp: f.stamp,
        session,
    });
    candidate.paths.push(f.path);
}
impl State {
    pub fn scan(&self, settings: &Settings, policy: &Policy, task: &Task) -> Result<Scan> {
        policy.validate()?;
        self.scan_at(settings, policy, chrono::Utc::now().timestamp(), task)
    }
    pub fn scan_at(
        &self,
        settings: &Settings,
        policy: &Policy,
        time: i64,
        task: &Task,
    ) -> Result<Scan> {
        policy.validate()?;
        let mut report = Scan::default();
        let cutoff = time.saturating_sub(i64::from(policy.minimum_days) * 86_400);
        let minimum = policy.minimum_mib * 1024 * 1024;
        let mut groups = HashMap::new();
        for &src in &policy.sources {
            if settings.disabled.contains(&src) {
                continue;
            }
            task.update("正在扫描", src.label(), 0, 0, 0, 0)?;
            let Ok(root) = self
                .source(settings, src)
                .and_then(|r| fs::directory(&r, false).map(|_| r))
            else {
                report.issues.push(format!(
                    "{} 的来源目录不可用，请检查安装位置和访问权限",
                    src.label()
                ));
                continue;
            };
            let adapter = plugin(src);
            let mut inaccessible = 0;
            let mut skipped = 0;
            let mut sessions = Vec::new();
            let mut assets = Vec::new();
            for entry in WalkDir::new(&root)
                .max_depth(64)
                .follow_links(false)
                .follow_root_links(false)
                .into_iter()
                .filter_entry(|e| visit(&root, e, |p| adapter.descend(p)))
            {
                task.check()?;
                let Ok(e) = entry else {
                    inaccessible += 1;
                    continue;
                };
                if !e.file_type().is_file() {
                    continue;
                }
                report.checked += 1;
                if report.checked.is_multiple_of(1024) {
                    task.update("正在扫描", src.label(), report.checked, 0, 0, 0)?
                }
                let Some(path) = e.path().strip_prefix(&root)?.to_str() else {
                    continue;
                };
                let Some(kind) = adapter.kind(path) else {
                    continue;
                };
                if kind.media != Media::Session && !policy.media.contains(&kind.media) {
                    continue;
                }
                let Ok(meta) = e.metadata() else {
                    inaccessible += 1;
                    continue;
                };
                if !meta.is_file() {
                    continue;
                }
                let stamp = Stamp::of(&meta);
                if stamp.mtime > cutoff
                    || stamp.size == 0
                    || stamp.size < minimum && kind.media != Media::Session
                {
                    continue;
                }
                let found = Found {
                    kind,
                    path: path.to_owned(),
                    stamp,
                };
                match found.kind.media {
                    Media::Session => sessions.push(found),
                    Media::Resource => assets.push(found),
                    _ => add(&mut groups, src, found, None),
                }
            }
            if !sessions.is_empty()
                && (policy.media.contains(&Media::Session)
                    || policy.media.contains(&Media::Resource))
            {
                let names = if src == Source::Codex {
                    session::titles(&root)
                } else {
                    HashMap::new()
                };
                let n = sessions.len();
                let mut owners: HashMap<String, Vec<SessionOwner>> = HashMap::new();
                for (i, f) in sessions.into_iter().enumerate() {
                    task.check()?;
                    if i % 16 == 0 {
                        task.update("正在核对会话", src.label(), i, n, 0, 0)?
                    }
                    let Ok(meta) =
                        session::metadata(&root.join(&f.path), src, &f.kind, f.stamp, &names)
                    else {
                        skipped += 1;
                        continue;
                    };
                    owners.entry(meta.id.clone()).or_default().push((
                        f.kind.project.clone(),
                        f.stamp.mtime,
                        f.path.clone(),
                        meta.clone(),
                    ));
                    if policy.media.contains(&Media::Session) {
                        add(&mut groups, src, f, Some(meta))
                    }
                }
                for f in assets {
                    task.check()?;
                    let Some(options) = f.kind.session.as_ref().and_then(|id| owners.get(id))
                    else {
                        continue;
                    };
                    let owners: Vec<_> = options
                        .iter()
                        .filter(|(folder, _, _, _)| {
                            f.kind.project.is_none() || f.kind.project == *folder
                        })
                        .collect();
                    if src == Source::ClaudeCode
                        && owners.iter().map(|o| &o.0).collect::<BTreeSet<_>>().len() != 1
                    {
                        continue;
                    }
                    if let Some(o) = owners.iter().max_by_key(|r| (r.1, &r.2)) {
                        add(&mut groups, src, f, Some(o.3.clone()))
                    }
                }
            }
            if skipped > 0 {
                report.issues.push(format!(
                    "{} 有 {skipped} 份会话无法确认归属，已跳过",
                    src.label()
                ))
            }
            if inaccessible > 0 {
                report
                    .issues
                    .push(format!("{} 有 {inaccessible} 个位置无法读取", src.label()))
            }
        }
        report.candidates = groups.into_values().collect();
        for item in &mut report.candidates {
            item.paths.sort();
            ensure!(
                item.paths.len() as u64 <= item.stamp.links,
                "扫描时链接已变化，请重试"
            )
        }
        report.candidates.sort_unstable_by(|a, b| {
            (a.stamp.mtime, a.source, &a.paths).cmp(&(b.stamp.mtime, b.source, &b.paths))
        });
        Ok(report)
    }
    pub(crate) fn aliases(
        &self,
        settings: &Settings,
        stamps: &BTreeSet<(i64, u64)>,
        task: &Task,
    ) -> Result<HashMap<(i64, u64), Vec<String>>> {
        let mut result = HashMap::new();
        let root = legacy_root(&self.home);
        if stamps.is_empty()
            || settings.roots.contains_key(&Source::Wechat)
            || fs::absent(fs::directory(&root, false))?.is_none()
        {
            return Ok(result);
        }
        for entry in WalkDir::new(&root)
            .max_depth(64)
            .follow_links(false)
            .follow_root_links(false)
            .into_iter()
            .filter_entry(|e| visit(&root, e, legacy_folder))
        {
            task.check()?;
            let e = entry?;
            if !e.file_type().is_file() {
                continue;
            }
            let Some(p) = e.path().strip_prefix(&root)?.to_str() else {
                continue;
            };
            if !legacy_file(p) {
                continue;
            }
            let s = Stamp::of(&e.metadata()?);
            if stamps.contains(&s.key()) {
                result
                    .entry(s.key())
                    .or_insert_with(Vec::new)
                    .push(p.into())
            }
        }
        Ok(result)
    }
}
