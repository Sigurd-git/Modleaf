use super::index::Cards;
use super::*;

/// One lookup is valid only for the exact settings, local origin and version.
/// Keep personal card fields out of logs.
pub struct CardChoice {
    card: Card,
    row: Record,
    snapshot: Settings,
}
impl CardChoice {
    pub fn target(&self) -> &str {
        &self.row.target
    }
    pub fn row(&self) -> &Record {
        &self.row
    }
}

impl Settings {
    pub fn captures_cards(&self) -> bool {
        self.recall_enabled
            && !self.profiles.is_empty()
            && !self.disabled.contains(&Source::Wechat)
            && !self.roots.contains_key(&Source::Wechat)
    }
}

impl State {
    pub fn match_card(&self, s: &Settings, card: &Card, task: &Task) -> Result<CardChoice> {
        task.check()?;
        ensure!(
            s.captures_cards() && *s == self.settings()? && valid_chat(&card.chat),
            "微信取回已关闭或当前来源不可用"
        );
        ensure!(can_recall(&card.name), "此类文件请在归档文件中手动取回");
        let catalog = Cards::load(self, s, task)?;
        let r = catalog.unique(&card.name, &card.size)?;
        ensure!(
            r.source == Source::Wechat
                && r.media() == Media::Document
                && r.paths.len() == 1
                && card.fits_file(r.name(), r.bytes),
            "未找到可自动取回的微信原件"
        );
        ensure!(
            catalog.unique_display(r),
            "相近大小或重名副本无法区分，请手动取回"
        );
        s.selected(Some(&r.target))?;
        self.check_card(s, card, r, task)?;
        Ok(CardChoice {
            card: card.clone(),
            row: r.clone(),
            snapshot: s.clone(),
        })
    }

    /// The worker repeats all local checks under the operation lock, *then*
    /// obtains a fresh foreground decision. No backend can open before it.
    pub fn recall_choice(
        &self,
        choice: CardChoice,
        secret: &str,
        task: &Task,
        mut still_authorized: impl FnMut(&CardChoice) -> Result<bool>,
    ) -> Result<RestoredCard> {
        task.check()?;
        let s = &choice.snapshot;
        let row = &choice.row;
        let profile = s.selected(Some(&row.target))?;
        let _guard = self.operation(profile)?;
        // A manifest round trip can outlast a concurrent update in another
        // profile. Repeat the whole collision check before requesting bytes.
        let mut authorize = || -> Result<()> {
            let checked = self.match_card(s, &choice.card, task)?;
            ensure!(
                checked.row == *row && checked.card == choice.card,
                "匹配结果发生变化，未下载文件"
            );
            ensure!(
                still_authorized(&choice)?,
                "接收窗口或授权已失效，未下载文件"
            );
            task.check()?;
            ensure!(
                *s == self.settings()?
                    && self.record(&row.target, &row.id)? == *row
                    && self.origin(row, Some(&choice.card))?.is_some(),
                "设置或归档已变化，未下载文件"
            );
            Ok(())
        };
        authorize()?;
        let (path, stamp) = self.fetch_card(s, &choice.row, secret, task, authorize)?;
        Ok(RestoredCard {
            choice,
            path,
            stamp,
        })
    }

    fn restored_links(&self, s: &Settings, row: &Record, stamp: Stamp) -> Result<bool> {
        let paths = self.paths(s, row)?;
        Ok(row.stamp.links == stamp.links
            && stamp.links == paths.len() as u64
            && paths
                .iter()
                .all(|p| fs::stamp(p).is_ok_and(|live| live == stamp)))
    }

    pub(super) fn fetch_card(
        &self,
        s: &Settings,
        row: &Record,
        secret: &str,
        task: &Task,
        before_payload: impl FnOnce() -> Result<()>,
    ) -> Result<(PathBuf, Stamp)> {
        let mut archive = self.connect(s.selected(Some(&row.target))?, secret, task)?;
        let path = archive.restore_checked(s, row, true, before_payload)?;
        let stamp = fs::stamp(&path)?;
        ensure!(
            stamp.size == row.bytes
                && self.restored_links(s, row, stamp)?
                && fs::copy_hash(&path, &stamp, &mut std::io::sink(), |_| task.check())?
                    == row.sha256,
            "文件写回后发生变化，已取消打开"
        );
        task.check()?;
        Ok((path, stamp))
    }
}

pub struct RestoredCard {
    choice: CardChoice,
    path: PathBuf,
    stamp: Stamp,
}
impl RestoredCard {
    /// Check the same version, consent scope and installed file immediately
    /// before dismissing the receive window and once more before opening.
    pub fn checked_path(&self, state: &State) -> Result<&Path> {
        let s = state.settings()?;
        let card = &self.choice.card;
        let r = &self.choice.row;
        ensure!(
            s == self.choice.snapshot && s.captures_cards(),
            "取回设置已变化，未自动打开"
        );
        ensure!(
            state.origin(r, Some(card))?.is_some()
                && state.record(&r.target, &r.id)? == *r
                && state.paths(&s, r)?.first() == Some(&self.path)
                && can_recall(r.name())
                && state.restored_links(&s, r, self.stamp)?
                && fs::stamp(&self.path)? == self.stamp,
            "取回文件已变化，未自动打开"
        );
        Ok(&self.path)
    }
}
