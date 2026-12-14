use leaf_archive_kit::*;
use std::path::{Path, PathBuf};
pub struct ClaudeCode;
impl ArchivePlugin for ClaudeCode {
    fn source(&self) -> Source {
        Source::ClaudeCode
    }
    fn bundle(&self) -> &'static str {
        "com.anthropic.claudefordesktop"
    }
    fn description(&self) -> &'static str {
        "归档 Claude Code 会话、工具结果、子任务和文件历史。保留原件。"
    }
    fn root(&self, home: &Path) -> Option<PathBuf> {
        Some(override_dir(home, "CLAUDE_CONFIG_DIR", ".claude"))
    }
    fn classify(&self, p: &[&str]) -> Option<Kind> {
        let ext = extension(p.last()?);
        match p {
            ["projects", folder, name] if ext == "jsonl" => Kind::session(
                name.rsplit_once('.')?.0,
                Some(folder),
                Media::Session,
                false,
            ),
            ["projects", folder, id, "subagents", name]
                if name.starts_with("agent-") && matches!(ext.as_str(), "jsonl" | "json") =>
            {
                Kind::session(id, Some(folder), Media::Resource, false)
            }
            ["projects", folder, id, "tool-results", _]
                if matches!(ext.as_str(), "txt" | "json") =>
            {
                Kind::session(id, Some(folder), Media::Resource, false)
            }
            ["file-history", id, name] => {
                let (hash, version) = name.split_once("@v")?;
                if hash.is_empty()
                    || version.is_empty()
                    || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                    || !version.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                Kind::session(id, None, Media::Resource, false)
            }
            _ => None,
        }
    }
    fn descend(&self, p: &[&str]) -> bool {
        match p {
            [] | ["projects"] | ["projects", _] | ["file-history"] => true,
            ["file-history", id]
            | ["projects", _, id]
            | ["projects", _, id, "subagents" | "tool-results"] => identifier(id).is_some(),
            _ => false,
        }
    }
}
