//! WeChat click-to-restore. A local binding carries the user's choice of chat,
//! account path and content digest. A remote manifest alone never grants it.
use crate::{files as fs, *};
use anyhow::{Context, Result, bail, ensure};
use std::path::{Path, PathBuf};
use unicode_normalization::UnicodeNormalization;

pub fn display_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes}B");
    }
    let mut size = bytes as f64;
    for unit in ["K", "M", "G", "T"] {
        size /= 1024.;
        if size < 1024. || unit == "T" {
            return format!("{size:.1}{unit}");
        }
    }
    unreachable!()
}
/// Match both truncation and nearest display rounding for *collision checks*.
/// The captured window and explicit binding must additionally be byte-for-byte equal.
fn fits(bytes: u64, label: &str) -> bool {
    let Some(i) = label.find(|c: char| !c.is_ascii_digit() && c != '.') else {
        return false;
    };
    let (n, u) = label.split_at(i);
    if u == "B" {
        return n == bytes.to_string();
    }
    let exp = match u {
        "K" | "KB" => 1,
        "M" | "MB" => 2,
        "G" | "GB" => 3,
        "T" | "TB" => 4,
        _ => return false,
    };
    let (whole, frac) = n.split_once('.').unwrap_or((n, ""));
    if whole.is_empty()
        || whole.len() > 5
        || frac.len() > 4
        || !whole
            .bytes()
            .chain(frac.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(number) = format!("{whole}{frac}").parse::<u128>() else {
        return false;
    };
    let scaled = u128::from(bytes) * 10u128.pow(frac.len() as u32);
    let step = 1024u128.pow(exp);
    scaled / step == number || (scaled + step / 2) / step == number
}
pub fn card_name(disk: &str) -> String {
    let Some((stem, ext)) = disk.rsplit_once('.') else {
        return disk.into();
    };
    if let Some((base, num)) = stem.strip_suffix(')').and_then(|s| s.rsplit_once('('))
        && !base.is_empty()
        && !num.is_empty()
        && num.bytes().all(|b| b.is_ascii_digit())
    {
        format!("{}.{}", base.trim_end(), ext)
    } else {
        disk.into()
    }
}
fn normalize(s: &str) -> String {
    s.nfc().flat_map(char::to_lowercase).collect()
}
fn names_overlap(disk: &str, card: &str) -> bool {
    let name = normalize(card);
    normalize(disk) == name || normalize(&card_name(disk)) == name
}
pub fn can_open(name: &str) -> bool {
    component(name)
        && name == name.trim()
        && !name
            .chars()
            .any(|c| matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        && matches!(
            extension(name).as_str(),
            "pdf"
                | "txt"
                | "csv"
                | "docx"
                | "xlsx"
                | "pptx"
                | "epub"
                | "pages"
                | "numbers"
                | "key"
                | "jpg"
                | "jpeg"
                | "png"
                | "webp"
                | "heic"
                | "gif"
                | "mp4"
                | "mov"
                | "m4v"
                | "m4a"
                | "mp3"
                | "aac"
        )
}
impl Binding {
    pub fn for_record(r: &Record, chat: &str, card: &str, size: &str) -> Result<Self> {
        r.validate(&r.target)?;
        ensure!(
            r.source == Source::Wechat
                && r.media() == Media::Document
                && r.paths.len() == 1
                && r.migration.is_none(),
            "只能关联单一路径的微信文件卡片"
        );
        ensure!(
            can_open(r.name()) && can_open(card),
            "此类型不自动打开，请用手动取回"
        );
        ensure!(
            chat == chat.trim()
                && !chat.is_empty()
                && chat.len() <= 512
                && !chat.chars().any(char::is_control),
            "请填写微信中显示的完整聊天名称"
        );
        ensure!(
            r.name() == card || card_name(r.name()) == card,
            "卡片名称与附件不符"
        );
        ensure!(
            fits(r.bytes, size),
            "显示大小与文件大小不符，请按微信卡片填写，例如 4.0M"
        );
        let account = r.paths[0].split('/').next().unwrap();
        Ok(Self {
            target: r.target.clone(),
            id: r.id.clone(),
            hash: r.sha256.clone(),
            chat: chat.into(),
            account: account.into(),
            name: card.into(),
            size: size.into(),
        })
    }
    pub fn matches(&self, chat: &str, name: &str, size: &str) -> bool {
        self.chat == chat && self.name == name && self.size == size
    }
    fn overlaps(&self, r: &Record) -> bool {
        r.source == Source::Wechat
            && fits(r.bytes, &self.size)
            && r.paths.iter().any(|p| {
                p.rsplit('/')
                    .next()
                    .is_some_and(|file| names_overlap(file, &self.name))
            })
    }
}
impl Settings {
    pub fn bind(&mut self, b: Binding) -> Result<()> {
        ensure!(
            !self
                .wechat
                .iter()
                .any(|a| a.matches(&b.chat, &b.name, &b.size)
                    && (a.id != b.id || a.target != b.target)),
            "同一聊天中有无法区分的同名同大小文件，保留手动取回"
        );
        self.wechat.retain(|a| a.id != b.id || a.target != b.target);
        if self.chat.is_empty() {
            self.chat = b.chat.clone()
        }
        self.wechat.push(b);
        Ok(())
    }
    pub fn binding(&self, chat: &str, name: &str, size: &str) -> Option<&Binding> {
        if !self.recall_enabled || self.disabled.contains(&Source::Wechat) || self.chat != chat {
            return None;
        }
        let mut hits = self.wechat.iter().filter(|b| b.matches(chat, name, size));
        let first = hits.next()?;
        hits.next().is_none().then_some(first)
    }
}

fn local_collision(root: &Path, b: &Binding) -> Result<bool> {
    let mut found = false;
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
        ensure!(
            !found && name == b.account,
            "无法唯一确认当前微信账号，请手动取回"
        );
        found = true;
        for month in fs::list(&folder)? {
            if !component(fs::filename(&month)?) {
                continue;
            }
            let info = std::fs::symlink_metadata(&month)?;
            ensure!(!info.is_symlink(), "检测到链接目录，请手动取回");
            if !info.is_dir() {
                continue;
            }
            for file in fs::list(&month)? {
                if names_overlap(fs::filename(&file)?, &b.name)
                    && fits(fs::stamp(&file)?.size, &b.size)
                {
                    return Ok(true);
                }
            }
        }
    }
    ensure!(found, "无法验证微信账号目录，请先登录原账号");
    Ok(false)
}
impl State {
    pub fn resolve(&self, s: &Settings, b: &Binding, task: &Task) -> Result<Record> {
        task.check()?;
        ensure!(
            s.binding(&b.chat, &b.name, &b.size) == Some(b),
            "卡片未关联或自动取回已关闭"
        );
        ensure!(
            !s.roots.contains_key(&Source::Wechat),
            "自定义微信目录请手动取回"
        );
        let r = self.record(&b.target, &b.id)?;
        ensure!(
            Binding::for_record(&r, &b.chat, &b.name, &b.size)? == *b,
            "关联信息发生变化，请重新确认"
        );
        ensure!(
            self.paths(s, &r)?
                .iter()
                .all(|p| matches!(fs::maybe(p), Ok(None))),
            "原件已在本机或路径不可访问"
        );
        for p in &s.profiles {
            task.check()?;
            for other in self.rows(&p.target)? {
                if b.overlaps(&other) && !(other.target == b.target && other.id == b.id) {
                    bail!("另有同名且显示大小一致的记录，无法区分。请手动取回")
                }
            }
        }
        ensure!(
            !local_collision(&self.source(s, Source::Wechat)?, b)?,
            "本机有同名且显示大小相同的附件，保留手动取回"
        );
        ensure!(
            self.pending(&r.target)?.is_empty(),
            "存在未完成的释放操作，请先修复"
        );
        task.check()?;
        Ok(r)
    }
    /// All checks precede connecting to a remote server. No auto-open happens
    /// here. The observer still has to verify that the exact dialog is active.
    pub fn recall(&self, b: &Binding, secret: &str, task: &Task) -> Result<(PathBuf, Stamp)> {
        let settings = self.settings()?;
        let profile = settings.selected(Some(&b.target))?;
        let _guard = self.operation(profile)?;
        ensure!(settings == self.settings()?, "设置已变更");
        let row = self.resolve(&settings, b, task)?;
        let mut archive = self.connect(profile, secret, task)?;
        let path = archive.restore_locked(&settings, &row, true)?;
        let stamp = fs::stamp(&path)?;
        ensure!(
            stamp.size == row.bytes && stamp.links == 1 && fs::digest(&path, &stamp)? == b.hash,
            "文件写回后发生变化，已取消打开"
        );
        task.check()?;
        Ok((path, stamp))
    }
    pub fn ready_to_open(&self, b: &Binding, path: &Path, stamp: &Stamp) -> Result<()> {
        let current = self.settings()?;
        ensure!(
            current.binding(&b.chat, &b.name, &b.size) == Some(b),
            "自动取回已停用"
        );
        let r = self.record(&b.target, &b.id)?;
        ensure!(
            r.sha256 == b.hash
                && self.paths(&current, &r)?.first().context("路径缺失")? == path
                && can_open(r.name())
                && fs::stamp(path)? == *stamp
                && stamp.links == 1,
            "取回的文件发生变化"
        );
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn renamed_files_and_rounded_sizes_are_ambiguous() {
        assert_eq!(card_name("文档(1).txt"), "文档.txt");
        assert!(names_overlap("文档 (2).TXT", "文档.txt"));
        assert!(fits(4_194_304, "4.0M") && fits(4_194_305, "4.0M"));
        assert!(!fits(86, "4.0M") && fits(86, "86B"));
        assert!(!fits(86, "87B") && !fits(86, "86KB"));
        assert!(!can_open("start.dmg") && !can_open("f\u{202e}.txt"));
    }
}
