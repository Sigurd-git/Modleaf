//! Read-only, device-bound historical matches. A record here can never
//! stand in for a backup receipt, a Finder result or release verification.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Historical {
    version: u8,
    /// Authenticate how the verified file may be presented after retrieval.
    preview_only: bool,
    /// The size was read from the displayed card, not its accessibility label.
    visual_size: bool,
    minute: i64,
    size: String,
    card: String,
    manifest: String,
    /// Digest of two independently authenticated observations.
    pair: String,
    observed_ms: [i64; 2],
    seal: String,
}

impl Historical {
    fn signature(&self, key: &DeviceKey, r: &Record) -> Result<String> {
        key.tag(&(
            "historical-card-v1",
            self.version,
            self.preview_only,
            self.visual_size,
            r,
            self.minute,
            &self.size,
            &self.card,
            &self.manifest,
            &self.pair,
            self.observed_ms,
        ))
    }

    fn verifies(&self, state: &State, r: &Record, card: Option<&Card>) -> Result<bool> {
        let [a, b] = self.observed_ms;
        let minute = self.minute;
        if self.version != 1
            || r.source != Source::Wechat
            || r.media() != Media::Document
            || r.paths.len() != 1
            || r.migration.is_some()
            || r.stamp.links != 1
            || !component(r.name())
            || !can_recall(r.name())
            || !can_recall(&card_name(r.name()))
            || self.preview_only != (recall_action(r.name()) == Some(RecallAction::Preview))
            || minute <= 0
            || minute != r.stamp.mtime.div_euclid(60)
            || minute > r.stamp.ctime.div_euclid(60)
            || !same_month(&r.paths[0], minute)
            || a.div_euclid(60_000) < minute
            || b.saturating_sub(a) < 15_000
            || b > chrono::Utc::now().timestamp_millis()
            || !valid_sha(&self.card)
            || !valid_sha(&self.pair)
            || !index::display_labels(r.bytes).iter().any(|label| {
                &self.size == label
                    || !label.ends_with('B') && self.size.strip_suffix('B') == Some(label)
            })
        {
            return Ok(false);
        }
        let key = state.local_key(false)?;
        let file = file_key(&r.paths[0], &r.stamp)?;
        if self.seal != self.signature(&key, r)?
            || !state.agrees(&key, &file, minute, std::slice::from_ref(&self.card))?
            || self.manifest
                != sha(fs::small(
                    &state.root(&r.target)?.join(r.manifest()),
                    LIMIT,
                )?)
        {
            return Ok(false);
        }
        if let Some(c) = card {
            return Ok(c.minute == minute
                && c.name == r.name()
                && c.size == self.size
                && c.fits_file(r.name(), r.bytes)
                && c.fingerprint(&key, &file)? == self.card);
        }
        Ok(true)
    }
}

impl State {
    pub(super) fn reconciled(&self, r: &Record, card: Option<&Card>) -> Result<Option<Evidence>> {
        ensure!(uuid(&r.id), "微信清单标识无效");
        let path = self
            .root(&r.target)?
            .join("wechat-reconciled")
            .join(r.filename());
        let Some(raw) = fs::absent(fs::small(&path, 1024))? else {
            return Ok(None);
        };
        let entry: Historical = serde_json::from_slice(&raw)?;
        Ok(entry
            .verifies(self, r, card)?
            .then_some(Evidence::Historical {
                minute: entry.minute,
                preview_only: entry.preview_only,
                visual_size: entry.visual_size,
            }))
    }
}

// Regression fixture. Never compiled into the application.
#[cfg(test)]
impl State {
    pub(crate) fn historical_fixture(
        &self,
        r: &Record,
        card: &Card,
        interval: i64,
    ) -> Result<PathBuf> {
        let key = self.local_key(true)?;
        let root = self.root(&r.target)?;
        let file = file_key(&r.paths[0], &r.stamp)?;
        let end = chrono::Utc::now().timestamp_millis();
        let mut h = Historical {
            version: 1,
            preview_only: recall_action(r.name()) == Some(RecallAction::Preview),
            visual_size: false,
            minute: card.minute,
            size: card.size.clone(),
            card: card.fingerprint(&key, &file)?,
            manifest: sha(fs::small(&root.join(r.manifest()), LIMIT)?),
            pair: sha(b"test only"),
            observed_ms: [end - interval, end],
            seal: String::new(),
        };
        h.seal = h.signature(&key, r)?;
        let dest = root.join("wechat-reconciled").join(r.filename());
        fs::json(&dest, &h, true)?;
        Ok(dest)
    }
}
