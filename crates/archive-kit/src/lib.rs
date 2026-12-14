//! The archive capability. Plugins own discovery and file eligibility. Only the
//! host has access to a vault, the recovery journal and destination credentials.
pub use modleaf_sdk::{API, Action, Manifest};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Source {
    Wechat,
    Whatsapp,
    Codex,
    ClaudeCode,
    Outlook,
}
impl Source {
    pub const ALL: [Self; 5] = [
        Self::Wechat,
        Self::Whatsapp,
        Self::Codex,
        Self::ClaudeCode,
        Self::Outlook,
    ];
    pub fn key(self) -> &'static str {
        match self {
            Self::Wechat => "wechat",
            Self::Whatsapp => "whatsapp",
            Self::Codex => "codex",
            Self::ClaudeCode => "claudeCode",
            Self::Outlook => "outlook",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Wechat => "微信",
            Self::Whatsapp => "WhatsApp",
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Outlook => "Outlook",
        }
    }
    pub fn session(self) -> bool {
        matches!(self, Self::Codex | Self::ClaudeCode)
    }
}
impl std::str::FromStr for Source {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|a| {
                a.key().eq_ignore_ascii_case(s)
                    || a.label() == s
                    || (*a == Self::ClaudeCode && s == "claude-code")
            })
            .ok_or_else(|| format!("Unknown application {s}"))
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Media {
    Document,
    Image,
    Video,
    Audio,
    Session,
    Resource,
}
impl Media {
    pub const ALL: [Self; 6] = [
        Self::Document,
        Self::Image,
        Self::Video,
        Self::Audio,
        Self::Session,
        Self::Resource,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::Document => "文档",
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::Session => "会话",
            Self::Resource => "配套文件",
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kind {
    pub media: Media,
    pub session: Option<String>,
    pub project: Option<String>,
    pub compressed: bool,
}
impl Kind {
    pub fn file(media: Media) -> Self {
        Self {
            media,
            session: None,
            project: None,
            compressed: false,
        }
    }
    pub fn session(
        id: &str,
        project: Option<&str>,
        media: Media,
        compressed: bool,
    ) -> Option<Self> {
        Some(Self {
            media,
            session: Some(identifier(id)?),
            project: project.map(str::to_owned),
            compressed,
        })
    }
}

pub trait ArchivePlugin: Sync + Send {
    fn source(&self) -> Source;
    fn bundle(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn root(&self, home: &Path) -> Option<PathBuf>;
    fn classify(&self, parts: &[&str]) -> Option<Kind>;
    fn descend(&self, parts: &[&str]) -> bool;
    fn release_supported(&self) -> bool {
        false
    }
    fn manifest(&self) -> Manifest {
        let mut actions = vec![("scan", "扫描"), ("archive", "归档"), ("restore", "取回")];
        if self.release_supported() {
            actions.push(("release", "释放空间"))
        }
        if self.source() == Source::Wechat {
            actions.push(("recall", "微信点开取回"))
        }
        Manifest {
            api: API,
            id: format!("org.modleaf.{}.archive", self.source().key()),
            name: format!("{}归档", self.source().label()),
            target: self.bundle().into(),
            version: env!("CARGO_PKG_VERSION").into(),
            description: self.description().into(),
            actions: actions
                .into_iter()
                .map(|(id, label)| Action {
                    id: id.into(),
                    label: label.into(),
                })
                .collect(),
        }
    }
    fn kind(&self, path: &str) -> Option<Kind> {
        self.classify(&parts(path)?)
    }
}

pub fn component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 1024
        && !s.starts_with('.')
        && !s.contains(['/', '\\'])
        && !s.chars().any(char::is_control)
}
pub fn parts(path: &str) -> Option<Vec<&str>> {
    if path.len() > 4096 {
        return None;
    }
    let p: Vec<_> = path.split('/').collect();
    (p.len() <= 64 && p.iter().all(|s| component(s))).then_some(p)
}
pub fn identifier(s: &str) -> Option<String> {
    let id = uuid::Uuid::parse_str(s).ok()?.to_string();
    id.eq_ignore_ascii_case(s).then_some(id)
}
pub fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .unwrap_or_default()
}
pub fn document(ext: &str) -> bool {
    matches!(
        ext,
        "pdf"
            | "doc"
            | "docx"
            | "xls"
            | "xlsx"
            | "ppt"
            | "pptx"
            | "zip"
            | "rar"
            | "7z"
            | "txt"
            | "csv"
            | "epub"
            | "dmg"
            | "pages"
            | "numbers"
            | "key"
            | "gz"
    )
}
pub fn attachment(ext: &str) -> Option<Kind> {
    Some(Kind::file(match ext {
        "jpg" | "jpeg" | "png" | "heic" | "gif" | "webp" => Media::Image,
        "mp4" | "mov" | "m4v" | "3gp" => Media::Video,
        "opus" | "m4a" | "aac" | "mp3" => Media::Audio,
        other if document(other) => Media::Document,
        _ => return None,
    }))
}
pub fn override_dir(home: &Path, variable: &str, default: &str) -> PathBuf {
    std::env::var_os(variable)
        .map(PathBuf::from)
        .filter(|p| {
            p.is_absolute() && std::env::var_os("HOME").as_deref() == Some(home.as_os_str())
        })
        .unwrap_or_else(|| home.join(default))
}
