//! Metadata-only checks of the default local WeChat file tree. A single
//! directory pass covers the whole offline summary. A real click always uses
//! a fresh, independent pass restricted to the candidate's possible names.
use super::*;
use std::collections::HashMap;

pub(super) struct LocalFiles {
    account: String,
    entries: HashMap<String, Vec<LocalEntry>>,
}

struct LocalEntry {
    path: PathBuf,
    stamp: Option<Stamp>,
}

pub(super) fn account_folder(root: &Path) -> Result<(String, PathBuf)> {
    let mut found = None;
    for account in fs::list(root)? {
        let name = fs::filename(&account)?;
        if !component(name) {
            continue;
        }
        let info = std::fs::symlink_metadata(&account)?;
        ensure!(!info.is_symlink(), "微信账号目录有重定向，暂停自动取回");
        if !info.is_dir() {
            continue;
        }
        let folder = account.join("msg/file");
        if fs::absent(fs::directory(&folder, false))?.is_none() {
            continue;
        }
        ensure!(found.is_none(), "无法唯一确认当前微信账号，请手动取回");
        found = Some((name.to_owned(), folder));
    }
    found.context("无法验证微信账号目录，请先登录原账号")
}

pub(super) fn aliases(name: &str) -> impl Iterator<Item = String> {
    let disk = normalize(name);
    let base = normalize(&card_name(name));
    let other = (disk != base).then_some(base);
    std::iter::once(disk).chain(other)
}

impl LocalFiles {
    pub(super) fn load(root: &Path, relevant: impl Fn(&str) -> bool, task: &Task) -> Result<Self> {
        let (account, folder) = account_folder(root)?;
        let mut entries = HashMap::<String, Vec<LocalEntry>>::new();
        for month in fs::list(&folder)? {
            task.check()?;
            if !component(fs::filename(&month)?) {
                continue;
            }
            let info = std::fs::symlink_metadata(&month)?;
            ensure!(!info.is_symlink(), "检测到链接目录，请手动取回");
            if !info.is_dir() {
                continue;
            }
            for file in fs::list(&month)? {
                task.check()?;
                let mut stamp = None;
                for alias in aliases(fs::filename(&file)?).filter(|a| relevant(a)) {
                    let saved = *stamp.get_or_insert_with(|| fs::stamp(&file).ok());
                    entries.entry(alias).or_default().push(LocalEntry {
                        path: file.clone(),
                        stamp: saved,
                    });
                }
            }
        }
        Ok(Self { account, entries })
    }

    /// Include all months and normalized numeric suffixes. An unreadable
    /// candidate cannot be treated as evidence that the other file is unique.
    pub(super) fn only_original(&self, c: &Card) -> Option<(&Path, &Stamp)> {
        let mut found = None;
        for entry in self.entries.get(&normalize(&c.name))? {
            let stamp = entry.stamp.as_ref()?;
            if fits(stamp.size, &c.size) && found.replace((entry.path.as_path(), stamp)).is_some() {
                return None;
            }
        }
        found
    }

    /// Require the exact same file for every plausible form of the name
    /// and rounded size, not just the form returned by the search.
    pub(super) fn unambiguous_original(&self, r: &Record, path: &Path) -> bool {
        if r.paths[0].split('/').next() != Some(&self.account) {
            return false;
        }
        let labels = index::display_labels(r.bytes);
        aliases(r.name()).all(|alias| {
            let mut seen = false;
            for entry in self.entries.get(&alias).into_iter().flatten() {
                let Some(stamp) = entry.stamp else {
                    return false;
                };
                if labels.iter().any(|l| fits(stamp.size, l)) {
                    if seen || stamp != r.stamp || entry.path != path {
                        return false;
                    }
                    seen = true;
                }
            }
            seen
        })
    }

    pub(super) fn collision(&self, r: &Record, exact: Option<&str>) -> Result<bool> {
        ensure!(
            r.paths[0].split('/').next() == Some(&self.account),
            "无法唯一确认当前微信账号，请手动取回"
        );
        let mut labels = index::display_labels(r.bytes);
        if let Some(size) = exact {
            labels.push(size.to_owned());
        }
        for alias in aliases(r.name()) {
            for entry in self.entries.get(&alias).into_iter().flatten() {
                let bytes = entry
                    .stamp
                    .context("无法检查本机同名附件，请手动取回")?
                    .size;
                if labels.iter().any(|label| fits(bytes, label)) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
