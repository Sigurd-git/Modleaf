//! Local provenance is deliberately separate from remote manifests, card
//! display labels and the user's explicit per-chat permissions.
use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

fn document(r: &Record) -> bool {
    r.source == Source::Wechat && r.media() == Media::Document
}

fn receipt(r: &Record) -> Result<String> {
    // Pin the whole record. An ID, path or content hash in isolation can be
    // shared with another account, archive, version or filename.
    Ok(sha(serde_json::to_vec(r)?))
}

impl State {
    fn receipt_path(&self, r: &Record) -> Result<PathBuf> {
        ensure!(uuid(&r.id), "无效微信归档标识");
        Ok(self
            .root(&r.target)?
            .join("wechat-cards-v1")
            .join(format!("{}.sha256", r.id)))
    }

    pub(crate) fn card_verified(&self, r: &Record) -> Result<bool> {
        let Some(bytes) = fs::absent(fs::small(&self.receipt_path(r)?, 64))? else {
            return Ok(false);
        };
        Ok(bytes == receipt(r)?.as_bytes())
    }

    /// Called only for a document read and verified from the actual WeChat
    /// root, or after an independent match against the original local store.
    /// No remote inventory or incremental metadata check can issue a receipt.
    pub(crate) fn remember_card(&self, s: &Settings, r: &Record) -> Result<()> {
        if !document(r) || s.roots.contains_key(&Source::Wechat) {
            return Ok(());
        }
        r.validate(&r.target)?;
        let path = self.receipt_path(r)?;
        if self.card_verified(r)? {
            return Ok(());
        }
        fs::write(&path, receipt(r)?.as_bytes(), false)
            .context("文件已备份，自动匹配凭据未能保存。请核对本机索引")
    }

    fn legacy_card(&self, p: &Profile, row: &Record) -> Result<bool> {
        let Some(root) = &p.previous else {
            return Ok(false);
        };
        // Never treat an arbitrary user-selected import, a remote folder, or
        // a second copy inside the current cache as independent provenance.
        let name = fs::filename(root)?;
        if root.parent() != Some(self.legacy().as_path())
            || name.len() != 36
            || uuid::Uuid::try_parse(name).is_err()
        {
            return Ok(false);
        }
        let Some(bytes) = fs::absent(fs::small(&root.join(row.manifest()), LIMIT))? else {
            return Ok(false);
        };
        let original = Record::decode(&bytes, &row.filename(), Some(&p.target))?;
        Ok(original == *row)
    }

    // Only an exact, independent local record can populate an empty slot.
    // A damaged or disagreeing receipt needs manual attention. Never replace
    // it during import or a refresh, even if the old database still exists.
    pub(crate) fn backfill_card(
        &self,
        s: &Settings,
        r: &Record,
        batch: &mut ImportBatch,
    ) -> Result<bool> {
        if !document(r) || s.roots.contains_key(&Source::Wechat) {
            return Ok(false);
        }
        let path = self.receipt_path(r)?;
        if !matches!(fs::maybe(&path), Ok(None))
            || !self
                .legacy_card(s.selected(Some(&r.target))?, r)
                .unwrap_or(false)
        {
            return Ok(false);
        }
        batch.write(&path, receipt(r)?.as_bytes())?;
        Ok(true)
    }

    /// Rebuild the derived view from every profile, including untrusted and
    /// unsupported records as vetoes. This never connects to storage, reads
    /// attachment contents, creates chat permissions or enables a watcher.
    pub fn wechat_index(&self, refresh: bool, task: &Task) -> Result<WeChatIndex> {
        task.check()?;
        let _guard = fs::lock(&self.data.join(".operation-lock"))?;
        let s = self.settings()?;
        let catalog = Cards::load(self, &s, task)?;
        let mut out = WeChatIndex::default();
        let regular = !s.roots.contains_key(&Source::Wechat);
        let mut batch = ImportBatch::new(self);
        let root = plugin(Source::Wechat)
            .root(&self.home)
            .context("无法定位微信默认目录")?;
        // Lazily evaluate once, only if a verified original is missing.
        // Access errors block unattended recovery without losing the index.
        let local = std::cell::OnceCell::new();
        for r in &catalog.rows {
            task.check()?;
            if !document(r) {
                out.other_media += 1;
                continue;
            }
            out.documents += 1;
            let verified = if self.card_verified(r).unwrap_or(false) {
                true
            } else if refresh && self.backfill_card(&s, r, &mut batch)? {
                out.added += 1;
                true
            } else {
                false
            };
            if verified {
                out.verified += 1;
            }
            let name = card_name(r.name());
            let status = if r.paths.len() != 1 || r.migration.is_some() {
                out.multi_path += 1;
                CardStatus::Multiple
            } else if !can_open(r.name()) || !can_open(&name) {
                out.unsupported += 1;
                CardStatus::Unsupported
            } else if !regular || !verified || s.disabled.contains(&Source::Wechat) {
                out.unverified += 1;
                CardStatus::Unverified
            } else if !catalog.unique_display(r) {
                out.ambiguous += 1;
                CardStatus::Ambiguous
            } else {
                let path = root.join(&r.paths[0]);
                let check = || -> Result<CardStatus> {
                    if fs::maybe(&path)?.is_some() {
                        return Ok(CardStatus::Present);
                    }
                    let files = local
                        .get_or_init(|| {
                            LocalFiles::load(&root, |key| catalog.by_name.contains_key(key), task)
                                .ok()
                        })
                        .as_ref()
                        .context("无法检查本机微信文件")?;
                    if files.collision(r, None)? {
                        return Ok(CardStatus::Ambiguous);
                    }
                    Ok(CardStatus::Missing)
                };
                let status = check().unwrap_or(CardStatus::Inaccessible);
                match status {
                    CardStatus::Present => out.present += 1,
                    CardStatus::Missing => out.missing += 1,
                    CardStatus::Ambiguous => {
                        out.ambiguous += 1;
                        out.local_conflicts += 1;
                    }
                    _ => out.inaccessible += 1,
                }
                status
            };
            out.entries
                .entry(r.target.clone())
                .or_default()
                .insert(r.id.clone(), status);
        }
        out.candidates = out.present + out.missing + out.inaccessible;
        batch.flush()?;
        task.check()?;
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CardStatus {
    Multiple,
    Unsupported,
    Unverified,
    Ambiguous,
    Missing,
    Present,
    Inaccessible,
}

impl CardStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Multiple => "关联多个路径，需手动取回",
            Self::Unsupported => "此格式不自动打开",
            Self::Unverified => "本机备份依据或微信默认来源不可用",
            Self::Ambiguous => "文件名和显示大小有冲突",
            Self::Missing => "可在微信点击后核对",
            Self::Present => "本机已有文件",
            Self::Inaccessible => "无法核实账号或本机文件",
        }
    }
}

#[derive(Default, Debug, Serialize)]
pub struct WeChatIndex {
    pub documents: usize,
    pub other_media: usize,
    pub verified: usize,
    pub added: usize,
    pub candidates: usize,
    pub present: usize,
    pub missing: usize,
    pub inaccessible: usize,
    pub multi_path: usize,
    pub unsupported: usize,
    pub unverified: usize,
    pub ambiguous: usize,
    /// Subset of ambiguous, detected against local attachments on disk.
    pub local_conflicts: usize,
    #[serde(skip)]
    entries: BTreeMap<String, BTreeMap<String, CardStatus>>,
}

impl WeChatIndex {
    pub fn status(&self, row: &Record) -> Option<CardStatus> {
        self.entries.get(&row.target)?.get(&row.id).copied()
    }
}

/// The map is a search accelerator, never a permission cache. Build it afresh
/// for each click and again under the operation lock.
#[derive(Default)]
pub(super) struct Cards {
    pub(super) rows: Vec<Record>,
    by_name: HashMap<String, Vec<usize>>,
}
impl Cards {
    pub(super) fn load(state: &State, s: &Settings, task: &Task) -> Result<Self> {
        let mut catalog = Self::default();
        for p in &s.profiles {
            task.check()?;
            for row in state.rows(&p.target)? {
                if row.source != Source::Wechat {
                    continue;
                }
                let index = catalog.rows.len();
                for path in row
                    .paths
                    .iter()
                    .chain(row.migration.iter().flat_map(|m| &m.paths))
                {
                    let disk = path.rsplit('/').next().unwrap_or_default();
                    for alias in aliases(disk) {
                        let values = catalog.by_name.entry(alias).or_default();
                        if values.last() != Some(&index) {
                            values.push(index);
                        }
                    }
                }
                catalog.rows.push(row);
            }
        }
        Ok(catalog)
    }

    pub(super) fn unique(&self, name: &str, size: &str) -> Result<&Record> {
        let mut hits = self
            .by_name
            .get(&normalize(name))
            .into_iter()
            .flatten()
            .map(|i| &self.rows[*i])
            .filter(|r| fits(r.bytes, size));
        let row = hits.next().context("未找到对应归档，未请求下载")?;
        ensure!(
            hits.next().is_none(),
            "有多个同名且显示大小相同的文件，请从归档文件手动取回"
        );
        Ok(row)
    }

    // A disk suffix such as (1) can be part of the original name, or an
    // automatic rename. For a summary, count only unambiguous interpretations.
    pub(super) fn unique_display(&self, row: &Record) -> bool {
        let alias = card_name(row.name());
        let labels = display_labels(row.bytes);
        [row.name(), &alias].iter().all(|name| {
            labels.iter().all(|label| {
                self.unique(name, label)
                    .is_ok_and(|r| r.id == row.id && r.target == row.target)
            })
        })
    }
}

/// Accept only byte labels or a single decimal in the observed unit range.
/// Collision checks also include truncation and half-up rounding.
pub(super) fn display_labels(bytes: u64) -> Vec<String> {
    if bytes < 1024 {
        return vec![format!("{bytes}B")];
    }
    let exp = ((bytes.ilog2() / 10) as usize).clamp(1, 4);
    let unit = ["B", "K", "M", "G", "T"][exp];
    let step = 1u128 << (10 * exp);
    let n = u128::from(bytes) * 10;
    let mut labels = Vec::new();
    for value in [n / step, (n + step / 2) / step] {
        let label = format!("{}.{}{unit}", value / 10, value % 10);
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    labels
}
