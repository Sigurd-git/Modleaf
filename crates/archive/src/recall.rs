//! WeChat original-card recovery. A remote manifest alone grants no authority.
mod origin;
pub use origin::{Card, HistoryJob, HistoryScope};
mod index;
pub use index::*;
mod local;
use local::{LocalFiles, aliases};
mod selection;
use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
pub use selection::*;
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
/// The captured labels must also match the local observation exactly.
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
/// Choose a destination only after an authenticated click and verified write-back.
/// Archive and disk-image handlers could extract or mount content on open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecallAction {
    Open,
    Preview,
}

pub fn recall_action(name: &str) -> Option<RecallAction> {
    if !component(name)
        || name != name.trim()
        || name.starts_with('.')
        || name
            .chars()
            .any(|c| matches!(c, '\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
    {
        return None;
    }
    match extension(name).as_str() {
        "zip" | "rar" | "gz" | "dmg" | "doc" => Some(RecallAction::Preview),
        "pdf" | "txt" | "csv" | "docx" | "xlsx" | "pptx" | "epub" | "pages" | "numbers" | "key"
        | "jpg" | "jpeg" | "png" | "webp" | "heic" | "gif" | "mp4" | "mov" | "m4v" | "m4a"
        | "mp3" | "aac" => Some(RecallAction::Open),
        _ => None,
    }
}
pub fn can_recall(name: &str) -> bool {
    recall_action(name).is_some()
}
/// Opening a temporary copy in its default app remains a separate permission.
pub fn can_open(name: &str) -> bool {
    recall_action(name) == Some(RecallAction::Open)
}
pub fn valid_chat(title: &str) -> bool {
    !title.is_empty()
        && title.len() <= 512
        && title.trim() == title
        && !title.chars().any(char::is_control)
}

impl State {
    fn check_card(&self, s: &Settings, b: &Card, r: &Record, task: &Task) -> Result<()> {
        ensure!(
            !s.roots.contains_key(&Source::Wechat),
            "自定义微信目录请手动取回"
        );
        ensure!(
            self.origin(r, Some(b))?.is_some(),
            "聊天、文件名或时间未能核对，未请求下载"
        );
        ensure!(
            self.paths(s, r)?.len() as u64 == r.stamp.links
                && self
                    .paths(s, r)?
                    .iter()
                    .all(|p| matches!(fs::maybe(p), Ok(None))),
            "原件已在本机或路径不可访问"
        );
        let keys: Vec<_> = aliases(r.name()).collect();
        let local = LocalFiles::load(
            &self.source(s, Source::Wechat)?,
            |k| keys.iter().any(|a| a == k),
            task,
        )?;
        ensure!(
            !local.collision(r, Some(&b.size))?,
            "本机有同名且显示大小相同的附件，保留手动取回"
        );
        ensure!(
            self.pending(&r.target)?.is_empty(),
            "存在未完成的释放操作，请先修复"
        );
        task.check()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn recovered_archives_preview_without_opening_default_apps() {
        for name in [
            "物料.zip",
            "Report.DOC",
            "A.tar.gz",
            "data.RAR",
            "Image.dmg",
        ] {
            assert_eq!(recall_action(name), Some(RecallAction::Preview));
            assert!(can_recall(name) && !can_open(name));
        }
        assert_eq!(recall_action("日程.pdf"), Some(RecallAction::Open));
        for bad in [
            "test.zip.command",
            "../disk.dmg",
            ".hidden.zip",
            "x\u{202e}.doc",
            "x.dmg ",
            "trigger.app",
            "a.pkg",
            "b.scpt",
            "x.docm",
        ] {
            assert_eq!(recall_action(bad), None);
        }
    }

    #[test]
    fn renamed_files_and_rounded_sizes_are_ambiguous() {
        assert_eq!(card_name("文档(1).txt"), "文档.txt");
        assert!(aliases("文档 (2).TXT").any(|a| a == "文档.txt"));
        assert!(fits(4_194_304, "4.0M") && fits(4_194_305, "4.0M"));
        assert!(!fits(86, "4.0M") && fits(86, "86B"));
        assert!(!fits(86, "87B") && !fits(86, "86KB"));
        assert!(!can_open("start.dmg") && !can_open("f\u{202e}.txt"));
    }
}
