use leaf_archive_kit::*;
use std::path::{Path, PathBuf};
pub struct Codex;
fn dated(p: &[&str]) -> bool {
    p.len() <= 4
        && p.iter()
            .skip(1)
            .zip([4, 2, 2])
            .all(|(s, k)| s.len() == k && s.bytes().all(|b| b.is_ascii_digit()))
}
fn rollout(name: &str) -> Option<Kind> {
    let lower = name.to_ascii_lowercase();
    let compressed = lower.ends_with(".jsonl.zst");
    let stem = lower
        .strip_suffix(".zst")
        .unwrap_or(&lower)
        .strip_suffix(".jsonl")?
        .strip_prefix("rollout-")?;
    if !stem.is_ascii()
        || stem.len() < 56
        || !stem.bytes().take(20).enumerate().all(|(i, b)| match i {
            4 | 7 | 13 | 16 | 19 => b == b'-',
            10 => b == b't',
            _ => b.is_ascii_digit(),
        })
    {
        return None;
    }
    let ids: Vec<_> = stem[20..].split('_').collect();
    if ids.len() > 2 || ids.iter().any(|id| identifier(id).is_none()) {
        return None;
    }
    Kind::session(ids[0], None, Media::Session, compressed)
}
impl ArchivePlugin for Codex {
    fn source(&self) -> Source {
        Source::Codex
    }
    fn bundle(&self) -> &'static str {
        "com.openai.codex"
    }
    fn description(&self) -> &'static str {
        "归档会话、已归档的历史会话和生成图片，支持 JSONL 与 Zstandard。保留原件。"
    }
    fn root(&self, home: &Path) -> Option<PathBuf> {
        Some(override_dir(home, "CODEX_HOME", ".codex"))
    }
    fn classify(&self, p: &[&str]) -> Option<Kind> {
        match p {
            ["sessions", _, _, _, name] if dated(&p[..4]) => rollout(name),
            ["archived_sessions", name] => rollout(name),
            ["generated_images", id, name]
                if matches!(
                    extension(name).as_str(),
                    "png" | "jpg" | "jpeg" | "webp" | "gif"
                ) =>
            {
                Kind::session(id, None, Media::Resource, false)
            }
            _ => None,
        }
    }
    fn descend(&self, p: &[&str]) -> bool {
        match p {
            [] | ["archived_sessions"] | ["generated_images"] => true,
            ["generated_images", id] => identifier(id).is_some(),
            ["sessions", ..] => dated(p),
            _ => false,
        }
    }
}
