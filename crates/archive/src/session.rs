use crate::{files as fs, *};
use anyhow::{Context, Result, ensure};
use ruzstd::decoding::StreamingDecoder;
use serde_json::Value;
use std::{
    collections::HashMap,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

const HEAD: u64 = 1024 * 1024;
fn slices(path: &Path, stamp: Stamp, zstd: bool, tail: u64) -> Result<(Vec<u8>, Vec<u8>)> {
    let mut file = fs::open(path)?;
    ensure!(stamp == Stamp::of(&file.metadata()?), "会话已变更");
    let mut head = vec![];
    let mut end = vec![];
    if zstd {
        StreamingDecoder::new_with_max_window_size((&mut file).take(32 * HEAD), 32 * HEAD)?
            .take(HEAD)
            .read_to_end(&mut head)?;
    } else {
        (&mut file).take(HEAD).read_to_end(&mut head)?;
        if tail > 0 && stamp.size > HEAD {
            file.seek(SeekFrom::Start(stamp.size.saturating_sub(tail)))?;
            (&mut file).take(tail).read_to_end(&mut end)?;
        }
    }
    ensure!(stamp == Stamp::of(&file.metadata()?), "会话已变更");
    Ok((head, end))
}
fn clean(text: &str, limit: usize) -> Option<String> {
    let mut s = String::new();
    for c in text.chars() {
        if s.len() + c.len_utf8() > limit {
            break;
        }
        if c.is_whitespace() || c.is_control() {
            if !s.is_empty() && !s.ends_with(' ') {
                s.push(' ')
            }
        } else {
            s.push(c)
        }
    }
    let s = s.trim_end();
    (!s.is_empty()).then(|| s.to_owned())
}
fn date(v: &Value) -> Option<f64> {
    let d = chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok()?;
    Some((d.timestamp() - APPLE_EPOCH) as f64 + f64::from(d.timestamp_subsec_nanos()) / 1e9)
}
fn lines(b: &[u8]) -> impl Iterator<Item = Value> + '_ {
    b.split(|&c| c == b'\n')
        .filter_map(|v| serde_json::from_slice(v).ok())
}
fn id(v: &Value) -> Option<String> {
    leaf_archive_kit::identifier(v.as_str()?)
}
fn prompt(v: &Value) -> Option<String> {
    let t = v.as_str().or_else(|| {
        v.as_array()?.iter().find_map(|item| {
            if matches!(item["type"].as_str(), Some("text" | "input_text")) {
                item["text"].as_str()
            } else {
                None
            }
        })
    })?;
    let s = clean(t, 240)?;
    (![
        "# AGENTS.md",
        "<environment_context>",
        "<permissions",
        "<local-command",
        "<command-name>",
        "<system-reminder>",
    ]
    .iter()
    .any(|prefix| s.starts_with(prefix)))
    .then_some(s)
}
pub(crate) fn titles(root: &Path) -> HashMap<String, String> {
    let path = root.join("session_index.jsonl");
    let Ok((a, b)) = fs::stamp(&path).and_then(|s| slices(&path, s, false, HEAD)) else {
        return HashMap::new();
    };
    lines(&a)
        .chain(lines(&b))
        .filter_map(|v| Some((id(&v["id"])?, clean(v["thread_name"].as_str()?, 240)?)))
        .collect()
}
pub(crate) fn metadata(
    path: &Path,
    source: Source,
    k: &Kind,
    stamp: Stamp,
    names: &HashMap<String, String>,
) -> Result<Session> {
    let sid = k.session.as_ref().context("缺少会话编号")?;
    let (head, tail) = slices(
        path,
        stamp,
        k.compressed,
        if source == Source::Codex { 0 } else { HEAD / 2 },
    )?;
    let mut result = Session {
        id: sid.clone(),
        title: sid.clone(),
        project: None,
        started: None,
    };
    match source {
        Source::Codex => {
            let first: Value =
                serde_json::from_slice(head.split(|&b| b == b'\n').next().unwrap_or_default())?;
            let payload = if first["type"] == "session_meta" {
                &first["payload"]
            } else {
                ensure!(
                    first.get("type").is_none() && date(&first["timestamp"]).is_some(),
                    "会话头无效"
                );
                &first
            };
            ensure!(
                id(&payload["id"]).as_ref() == Some(sid),
                "会话 ID 与文件名不符"
            );
            result.project = payload["cwd"].as_str().and_then(|p| clean(p, 1024));
            result.started = date(&payload["timestamp"]).or_else(|| date(&first["timestamp"]));
            let title = names.get(sid).cloned().or_else(|| {
                lines(&head).skip(1).find_map(|r| {
                    let body = r.get("payload").unwrap_or(&r);
                    match r["type"].as_str()? {
                        "event_msg" if body["type"] == "user_message" => prompt(&body["message"]),
                        "response_item" | "message" if body["role"] == "user" => {
                            prompt(&body["content"])
                        }
                        _ => None,
                    }
                })
            });
            if let Some(title) = title {
                result.title = title
            }
        }
        Source::ClaudeCode => {
            let mut found = false;
            let mut title = None;
            let mut first_prompt = None;
            for r in lines(&head)
                .chain(lines(&tail))
                .filter(|r| id(&r["sessionId"]).as_ref() == Some(sid))
            {
                found = true;
                result.project = result
                    .project
                    .or_else(|| r["cwd"].as_str().and_then(|s| clean(s, 1024)));
                result.started = result.started.or_else(|| date(&r["timestamp"]));
                if r["type"] == "custom-title"
                    && let Some(s) = r["customTitle"].as_str().and_then(|s| clean(s, 240))
                {
                    title = Some(s)
                }
                if first_prompt.is_none()
                    && r["type"] == "user"
                    && ["isMeta", "isSidechain", "isCompactSummary"]
                        .iter()
                        .all(|key| r[*key] != true)
                {
                    first_prompt = prompt(&r["message"]["content"]);
                }
            }
            ensure!(found, "会话 ID 与文件名不匹配");
            if let Some(s) = title.or(first_prompt) {
                result.title = s
            }
        }
        _ => anyhow::bail!("未支持的会话类型"),
    }
    Ok(result)
}
pub fn text_preview(path: &Path, compressed: bool, limit: usize) -> Result<String> {
    let file = fs::open(path)?;
    let mut out = Vec::new();
    let cap = limit.min(2 * HEAD as usize + 1) as u64;
    if compressed {
        StreamingDecoder::new_with_max_window_size(file.take(32 * HEAD), 32 * HEAD)?
            .take(cap)
            .read_to_end(&mut out)?;
    } else {
        file.take(cap).read_to_end(&mut out)?;
    }
    ensure!(!out.contains(&0), "文件不是文本，无法预览");
    Ok(String::from_utf8_lossy(&out).into_owned())
}
