use super::index::{Cards, display_labels};
use super::*;

/// Single-use result of an offline lookup. An inferred card never becomes a
/// permanent binding. Even a repeat of the same visible label needs a new hit.
#[derive(Debug)]
pub struct CardChoice {
    binding: Binding,
    row: Record,
    snapshot: Settings,
    inferred: bool,
}
impl CardChoice {
    pub fn target(&self) -> &str {
        &self.binding.target
    }
    pub fn row(&self) -> &Record {
        &self.row
    }
}

impl Settings {
    pub fn watches_chat(&self, chat: &str) -> bool {
        self.recall_enabled
            && !self.disabled.contains(&Source::Wechat)
            && !self.roots.contains_key(&Source::Wechat)
            && valid_chat(chat)
            && if self.match_cards {
                self.trusted_chats.contains(chat)
            } else {
                self.chat == chat
            }
    }

    fn allows_inference(&self, b: &Binding) -> bool {
        self.match_cards
            && self.watches_chat(&b.chat)
            && !self.wechat.iter().any(|m| {
                m != b
                    && ((b.target == m.target && b.id == m.id)
                        || m.matches(&b.chat, &b.name, &b.size))
            })
    }
}

impl State {
    pub fn match_card(
        &self,
        s: &Settings,
        chat: &str,
        name: &str,
        size: &str,
        task: &Task,
    ) -> Result<CardChoice> {
        task.check()?;
        ensure!(
            s.watches_chat(chat) && *s == self.settings()?,
            "当前聊天未启用取回或设置已变化"
        );
        let pinned = s.binding(chat, name, size);
        ensure!(
            pinned.is_some() || s.match_cards,
            "该卡片没有明确关联，未请求下载"
        );
        ensure!(can_open(name), "此类文件请在归档文件中手动取回");
        let catalog = Cards::load(self, s, task)?;
        let r = catalog.unique(name, size)?;
        let b = Binding::for_record(r, chat, name, size)?;
        if let Some(pin) = pinned {
            ensure!(pin == &b, "原卡片关联已发生变化，请先重新核对");
        } else {
            ensure!(s.allows_inference(&b), "已有其他聊天或卡片关联，已停止匹配");
            ensure!(
                display_labels(r.bytes).iter().any(|label| size == label
                    || (!label.ends_with('B') && size.strip_suffix('B') == Some(label.as_str()))),
                "卡片大小格式无法核对，请手动取回"
            );
            ensure!(
                catalog.unique_display(r),
                "相近大小或重名副本无法区分，请手动取回"
            );
            ensure!(self.card_verified(r)?, "找不到本机备份依据，未请求下载");
        }
        ensure!(
            !matches!(s.selected(Some(&b.target))?.backend, Backend::Detached),
            "匹配的存储位置尚未连接，请先检查存储位置"
        );
        self.check_card(s, &b, r, task)?;
        Ok(CardChoice {
            binding: b,
            row: r.clone(),
            snapshot: s.clone(),
            inferred: pinned.is_none(),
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
        let b = &choice.binding;
        let profile = s.selected(Some(&b.target))?;
        let _guard = self.operation(profile)?;
        // A manifest round trip can outlast a concurrent import in another
        // profile. Repeat the whole collision check before requesting bytes.
        let mut authorize = || -> Result<()> {
            let checked = self.match_card(s, &b.chat, &b.name, &b.size, task)?;
            ensure!(
                checked.row == choice.row
                    && checked.binding == *b
                    && checked.inferred == choice.inferred,
                "匹配结果发生变化，未下载文件"
            );
            ensure!(
                still_authorized(&choice)?,
                "接收窗口或授权已失效，未下载文件"
            );
            task.check()?;
            ensure!(
                *s == self.settings()?
                    && self.record(&b.target, &b.id)? == choice.row
                    && (!choice.inferred || self.card_verified(&choice.row)?),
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
                && stamp.links == 1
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
        let b = &self.choice.binding;
        let r = &self.choice.row;
        ensure!(
            s == self.choice.snapshot && s.watches_chat(&b.chat),
            "取回设置已变化，未自动打开"
        );
        if self.choice.inferred {
            ensure!(
                s.allows_inference(b) && state.card_verified(r)?,
                "授权或匹配依据已变化，未自动打开"
            );
        } else {
            ensure!(
                s.binding(&b.chat, &b.name, &b.size) == Some(b),
                "原关联已变化，未自动打开"
            );
        }
        ensure!(
            state.record(&b.target, &b.id)? == *r
                && state.paths(&s, r)?.first() == Some(&self.path)
                && can_open(r.name())
                && self.stamp.links == 1
                && fs::stamp(&self.path)? == self.stamp,
            "取回文件已变化，未自动打开"
        );
        Ok(&self.path)
    }
}
