//! A query is never a download request. Use an unchanged local file plus
//! WeChat's own Finder selection; a search hit by itself proves nothing.
use super::*;
use crate::recall::index::Cards;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HistoryScope {
    /// Only a receipt minted by a completed backup on this Mac can schedule work.
    Backups,
    /// An explicit, one-off check of already catalogued *local* originals.
    Existing,
}

pub struct HistoryJob {
    settings: Settings,
    scope: HistoryScope,
    row: Record,
    paths: Vec<PathBuf>,
    extension: Option<Record>,
}

impl HistoryJob {
    pub fn id(&self) -> (&str, &str) {
        (&self.row.target, &self.row.id)
    }

    pub fn path(&self) -> &Path {
        &self.paths[0]
    }

    pub fn disk_name(&self) -> &str {
        self.row.name()
    }

    pub fn matches(&self, card: &Card) -> bool {
        let mut candidate = card.clone();
        if candidate.size.is_empty() {
            candidate.size = index::display_labels(self.row.bytes).remove(0);
        }
        candidate.fits_file(self.row.name(), self.row.bytes)
            && card.minute <= Local::now().timestamp().div_euclid(60)
    }

    fn unchanged(&self) -> bool {
        self.paths.len() as u64 == self.row.stamp.links
            && self
                .paths
                .iter()
                .all(|p| fs::stamp(p).is_ok_and(|s| s == self.row.stamp))
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Proof {
    minute: i64,
    /// If no size was printed in search, authorize only label variants
    /// consistent with the exact byte length proven by Finder and SHA-256.
    cards: Vec<String>,
    seal: String,
    /// Pre-authorize only the exact second path proven to be the same inode.
    /// It is published as a separate manifest by the normal release workflow.
    extension: Option<String>,
}

impl State {
    fn proof_path(&self, row: &Record) -> Result<PathBuf> {
        let id = row.migration.as_ref().map_or(&row.id, |m| &m.original_id);
        ensure!(uuid(id), "微信清单标识无效");
        Ok(self
            .root(&row.target)?
            .join("wechat-search")
            .join(format!("{id}.json")))
    }

    fn unresolved_path(&self, r: &Record) -> Result<PathBuf> {
        ensure!(uuid(&r.id), "微信清单标识无效");
        Ok(self
            .root(&r.target)?
            .join("wechat-unresolved")
            .join(r.filename()))
    }

    /// A completed, inconclusive lookup must not reopen Finder on every
    /// launch, or be overridden later by a download-time coincidence.
    /// No marker for old inventory-only rows, interrupted searches, or
    /// a changed original. An explicit successful lookup takes precedence.
    pub fn keep_archive_only(&self, job: &HistoryJob, task: &Task) -> Result<()> {
        task.check()?;
        let r = &job.row;
        if !self.backup_receipt(r)? {
            return Ok(());
        }
        let _guard = fs::lock(&self.data.join(".operation-lock"))?;
        let path = self.unresolved_path(r)?;
        if fs::maybe(&path)?.is_some() || fs::maybe(&self.proof_path(r)?)?.is_some() {
            return Ok(());
        }
        ensure!(
            self.settings()? == job.settings
                && job.settings.captures_cards()
                && job.unchanged()
                && self.record(&r.target, &r.id)? == *r
                && self.backup_receipt(r)?,
            "设置或原件已变化，未保存核对结果"
        );
        task.check()?;
        // Presence only denies automatic work. No names or card data.
        fs::write(&path, b"manual", false)
    }

    fn backup_receipt(&self, r: &Record) -> Result<bool> {
        let Some(data) = fs::absent(fs::small(&self.receipt_path(r)?, 512))? else {
            return Ok(false);
        };
        let receipt: Receipt = serde_json::from_slice(&data)?;
        Ok(receipt.seal == self.local_key(false)?.tag(&("backup", r))?)
    }

    pub(super) fn agrees(
        &self,
        key: &DeviceKey,
        file: &str,
        minute: i64,
        tags: &[String],
    ) -> Result<bool> {
        let Some(raw) = fs::absent(fs::small(&self.observation_path(file)?, 512))? else {
            return Ok(true);
        };
        let observed: Observation = serde_json::from_slice(&raw)?;
        let Observation::Unique {
            minute: seen,
            card,
            seal,
        } = observed
        else {
            return Ok(false);
        };
        Ok(minute == seen
            && tags.contains(&card)
            && seal == key.tag(&("association", file, minute, &card))?)
    }

    /// Outer None means no search decision. A present but invalid or conflicting
    /// decision must not silently fall through to a weaker passive observation.
    pub(super) fn history_origin(
        &self,
        row: &Record,
        card: Option<&Card>,
    ) -> Result<Option<Option<i64>>> {
        let Some(raw) = fs::absent(fs::small(&self.proof_path(row)?, 768))? else {
            let blocked = fs::maybe(&self.unresolved_path(row)?)?.is_some();
            return Ok(blocked.then_some(None));
        };
        let proof: Proof = serde_json::from_slice(&raw)?;
        let key = self.local_key(false)?;
        let tag = &proof.cards;
        let minute = proof.minute;
        let file = file_key(&row.paths[0], &row.stamp)?;
        if tag.is_empty()
            || tag.len() > 4
            || !tag.iter().all(|k| valid_sha(k))
            || minute <= 0
            || !self.agrees(&key, &file, minute, tag)?
        {
            return Ok(Some(None));
        }
        if let Some(c) = card
            && (c.minute != minute
                || !c.fits_file(row.name(), row.bytes)
                || !tag.contains(&c.fingerprint(&key, &file)?))
        {
            return Ok(Some(None));
        }
        let original;
        let base = if let Some(m) = &row.migration {
            original = self.record(&row.target, &m.original_id)?;
            if row.stamp.links != 2
                || m.paths.len() != 1
                || original.migrate(m.paths.clone())? != *row
                || proof.extension != Some(key.tag(&("linked", row, minute, tag))?)
            {
                return Ok(Some(None));
            }
            &original
        } else {
            row
        };
        let verified = proof.seal == key.tag(&("finder", base, minute, tag, &proof.extension))?;
        Ok(Some(verified.then_some(minute)))
    }

    /// Recreate pending work from local receipts. No filename queue, chat
    /// titles, paths from Finder or search strings need to be persisted.
    pub fn history_jobs(
        &self,
        s: &Settings,
        scope: HistoryScope,
        task: &Task,
    ) -> Result<Vec<HistoryJob>> {
        task.check()?;
        ensure!(
            s.captures_cards() && self.settings()? == *s,
            "请先开启微信取回并确认微信目录"
        );
        let root = self.source(s, Source::Wechat)?;
        let catalog = Cards::load(self, s, task)?;
        let mut rows = Vec::new();
        let mut names = HashSet::new();
        let mut linked = BTreeSet::new();
        let mut blocked = HashSet::new();
        for p in &s.profiles {
            if !self.pending(&p.target)?.is_empty() {
                blocked.insert(p.target.clone());
            }
        }
        for r in &catalog.rows {
            task.check()?;
            if r.media() != Media::Document
                || r.paths.len() != 1
                || r.migration.is_some()
                || !matches!(r.stamp.links, 1 | 2)
                || !can_recall(r.name())
                || !can_recall(&card_name(r.name()))
                || blocked.contains(&r.target)
                || !catalog.unique_display(r)
                || (scope == HistoryScope::Backups
                    && (!self.backup_receipt(r).unwrap_or(false)
                        || !matches!(fs::maybe(&self.unresolved_path(r)?), Ok(None))))
                || !matches!(self.origin(r, None), Ok(None))
                || !matches!(fs::maybe(&self.proof_path(r)?), Ok(None))
            {
                continue;
            }
            let path = root.join(&r.paths[0]);
            if !fs::stamp(&path).is_ok_and(|st| st == r.stamp) {
                continue;
            }
            if r.stamp.links == 2 {
                linked.insert(r.stamp.key());
            }
            names.extend(aliases(r.name()));
            rows.push(r);
        }
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let files = LocalFiles::load(&root, |k| names.contains(k), task)?;
        let links = self.aliases(s, &linked, task).unwrap_or_default();
        let mut jobs = Vec::new();
        for r in rows {
            task.check()?;
            let extension = if r.stamp.links == 2 {
                let Some([p]) = links.get(&r.stamp.key()).map(Vec::as_slice) else {
                    continue;
                };
                // WeChat may append a numeric suffix in its newer tree.
                // This is never name-only inference: the complete set of two
                // links must still have the exact device, inode and version.
                let old = p.rsplit('/').next().unwrap_or_default();
                if !can_recall(old) || card_name(old) != card_name(r.name()) {
                    continue;
                }
                Some(r.migrate(vec![p.clone()])?)
            } else {
                None
            };
            let paths = self.paths(s, extension.as_ref().unwrap_or(r))?;
            let job = HistoryJob {
                settings: s.clone(),
                scope,
                row: r.clone(),
                paths,
                extension,
            };
            if files.unambiguous_original(r, job.path()) && job.unchanged() {
                jobs.push(job)
            }
        }
        jobs.sort_by(|a, b| {
            b.row
                .archived
                .total_cmp(&a.row.archived)
                .then_with(|| a.id().cmp(&b.id()))
        });
        Ok(jobs)
    }

    /// No GUI operation or network access runs under the operation lock.
    /// Rehash before taking it, then recheck version, identity, account,
    /// consent, receipts, pending releases and both sets of collisions.
    pub fn associate_history(
        &self,
        job: &HistoryJob,
        card: &Card,
        selected: &Path,
        task: &Task,
    ) -> Result<bool> {
        let r = &job.row;
        let s = &job.settings;
        task.check()?;
        ensure!(
            selected.as_os_str() == job.path().as_os_str()
                && job.matches(card)
                && s.captures_cards()
                && self.settings()? == *s
                && job.unchanged(),
            "原件、窗口或设置已变化，未自动关联"
        );
        ensure!(
            fs::copy_hash(job.path(), &r.stamp, &mut std::io::sink(), |_| task.check())?
                == r.sha256,
            "原件内容与归档不一致，未自动关联"
        );
        let _guard = fs::lock(&self.data.join(".operation-lock"))?;
        ensure!(
            self.settings()? == *s
                && self.record(&r.target, &r.id)? == *r
                && (job.scope == HistoryScope::Existing || self.backup_receipt(r)?)
                && self.pending(&r.target)?.is_empty()
                && Cards::load(self, s, task)?.unique_display(r),
            "归档记录或候选范围已变化，未自动关联"
        );
        let root = self.source(s, Source::Wechat)?;
        let names: HashSet<_> = aliases(r.name()).collect();
        let files = LocalFiles::load(&root, |k| names.contains(k), task)?;
        ensure!(
            files.unambiguous_original(r, job.path())
                && self.paths(s, job.extension.as_ref().unwrap_or(r))? == job.paths,
            "本机有重名文件或路径变化，未自动关联"
        );
        let path = self.proof_path(r)?;
        if fs::maybe(&path)?.is_some() {
            let mut expected = card.clone();
            if expected.size.is_empty() {
                expected.size = index::display_labels(r.bytes).remove(0);
            }
            ensure!(
                self.origin(r, Some(&expected))?.is_some(),
                "已有不同的核对结果，未替换关联"
            );
            return Ok(false);
        }
        let key = self.local_key(true)?;
        let file = file_key(&r.paths[0], &r.stamp)?;
        let tag = if card.size.is_empty() {
            let mut tags = Vec::new();
            let mut copy = card.clone();
            for size in index::display_labels(r.bytes) {
                copy.size = size;
                tags.push(copy.fingerprint(&key, &file)?);
                if !copy.size.ends_with('B') {
                    copy.size.push('B');
                    tags.push(copy.fingerprint(&key, &file)?);
                }
            }
            tags
        } else {
            vec![card.fingerprint(&key, &file)?]
        };
        let minute = card.minute;
        ensure!(
            self.agrees(&key, &file, minute, &tag)?,
            "消息来源有冲突，未自动关联"
        );
        let extension = job
            .extension
            .as_ref()
            .map(|row| key.tag(&("linked", row, minute, &tag)))
            .transpose()?;
        let proof = Proof {
            minute,
            seal: key.tag(&("finder", r, minute, &tag, &extension))?,
            cards: tag,
            extension,
        };
        task.check()?;
        ensure!(
            job.unchanged() && self.settings()? == *s,
            "原件或设置已变化，未自动关联"
        );
        fs::json(&path, &proof, false)?;
        Ok(true)
    }
}
