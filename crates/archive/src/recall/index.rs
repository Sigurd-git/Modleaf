//! Local index. A synchronized record can veto a match but cannot authorize one.
use super::*;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

fn document(r: &Record) -> bool {
    r.source == Source::Wechat && r.media() == Media::Document
}

impl State {
    /// Rebuild the derived view from every profile, including untrusted and
    /// unsupported records as vetoes. This never connects to storage, reads
    /// attachment contents, creates chat permissions or enables a watcher.
    pub fn wechat_index(&self, task: &Task) -> Result<WeChatIndex> {
        self.wechat_index_for(task, None)
    }

    /// Restrict only the visible totals. Conflicts are always checked
    /// across the entire catalogue, even in another storage location.
    pub fn wechat_index_for(&self, task: &Task, target: Option<&str>) -> Result<WeChatIndex> {
        task.check()?;
        let _guard = fs::lock(&self.data.join(".operation-lock"))?;
        let s = self.settings()?;
        let catalog = Cards::load(self, &s, task)?;
        let mut out = WeChatIndex::default();
        let regular = !s.roots.contains_key(&Source::Wechat);
        let root = plugin(Source::Wechat)
            .root(&self.home)
            .context("无法定位微信默认目录")?;
        // Lazily evaluate once, only if a verified original is missing.
        // Access errors block unattended recovery without losing the index.
        let local = std::cell::OnceCell::new();
        for r in &catalog.rows {
            task.check()?;
            if target.is_some_and(|id| id != r.target) {
                continue;
            }
            if !document(r) {
                out.other_media += 1;
                continue;
            }
            out.documents += 1;
            let evidence = self.evidence(r, None).ok().flatten();
            let minute = evidence.map(origin::Evidence::minute);
            match evidence {
                Some(origin::Evidence::Original(_)) => out.verified += 1,
                Some(origin::Evidence::Historical {
                    preview_only,
                    visual_size,
                    ..
                }) => {
                    out.historical += 1;
                    out.historical_preview += usize::from(preview_only);
                    out.historical_visual += usize::from(visual_size);
                }
                None => {}
            }
            let name = card_name(r.name());
            let status = if r.paths.len() != 1 || (r.migration.is_some() && minute.is_none()) {
                out.multi_path += 1;
                CardStatus::Multiple
            } else if !can_recall(r.name()) || !can_recall(&name) {
                out.unsupported += 1;
                CardStatus::Unsupported
            } else if !regular || minute.is_none() || s.disabled.contains(&Source::Wechat) {
                out.unverified += 1;
                CardStatus::Unverified
            } else if !catalog.unique_display(r) {
                out.ambiguous += 1;
                CardStatus::Ambiguous
            } else {
                let path = root.join(&r.paths[0]);
                let check = || -> Result<CardStatus> {
                    if let Some(stamp) = fs::maybe(&path)? {
                        return Ok(if stamp == r.stamp || self.observation(r)? == Some(stamp) {
                            CardStatus::Present
                        } else {
                            CardStatus::Inaccessible
                        });
                    }
                    if self.paths(&s, r)?.len() as u64 != r.stamp.links
                        || self
                            .paths(&s, r)?
                            .iter()
                            .skip(1)
                            .any(|p| !matches!(fs::maybe(p), Ok(None)))
                    {
                        return Ok(CardStatus::Inaccessible);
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
                .insert(r.id.clone(), IndexEntry { status, evidence });
        }
        out.candidates = out.present + out.missing + out.inaccessible;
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
            Self::Unsupported => "此格式不支持自动取回",
            Self::Unverified => "来源未确认，请手动取回",
            Self::Ambiguous => "文件名和显示大小有冲突",
            Self::Missing => "本机缺失，已匹配微信卡片",
            Self::Present => "已匹配，本机已有文件",
            Self::Inaccessible => "无法核实账号或本机文件",
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct IndexEntry {
    status: CardStatus,
    evidence: Option<origin::Evidence>,
}

#[derive(Default, Debug, Serialize)]
pub struct WeChatIndex {
    pub documents: usize,
    pub other_media: usize,
    /// Original-based associations. Excludes historical matches.
    pub verified: usize,
    /// Historical matches are a subset of the status totals.
    pub historical: usize,
    /// Uses Quick Look after restoring, never the default application.
    pub historical_preview: usize,
    pub historical_visual: usize,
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
    entries: BTreeMap<String, BTreeMap<String, IndexEntry>>,
}

impl WeChatIndex {
    fn entry(&self, row: &Record) -> Option<IndexEntry> {
        self.entries.get(&row.target)?.get(&row.id).copied()
    }
    pub fn historical_match(&self, row: &Record) -> bool {
        matches!(
            self.entry(row).and_then(|e| e.evidence),
            Some(origin::Evidence::Historical { .. })
        )
    }
    pub fn displayed_size_read_visually(&self, row: &Record) -> bool {
        matches!(
            self.entry(row).and_then(|e| e.evidence),
            Some(origin::Evidence::Historical {
                visual_size: true,
                ..
            })
        )
    }
    pub fn status(&self, row: &Record) -> Option<CardStatus> {
        Some(self.entry(row)?.status)
    }
    pub fn displayed_minute(&self, row: &Record) -> Option<i64> {
        Some(self.entry(row)?.evidence?.minute())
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
            let rows = state.rows(&p.target)?;
            // Collapse a pair only when the signed local decision proves
            // this exact original and this exact legacy hard link.
            let superseded: std::collections::HashSet<_> = rows
                .iter()
                .filter_map(|r| {
                    let m = r.migration.as_ref()?;
                    state
                        .origin(r, None)
                        .ok()
                        .flatten()
                        .map(|_| m.original_id.clone())
                })
                .collect();
            for row in rows.into_iter().filter(|r| !superseded.contains(&r.id)) {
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
