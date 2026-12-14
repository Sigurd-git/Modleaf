use leaf_archive_kit::*;
use std::path::{Path, PathBuf};
pub struct Whatsapp;
impl ArchivePlugin for Whatsapp {
    fn source(&self) -> Source {
        Source::Whatsapp
    }
    fn bundle(&self) -> &'static str {
        "net.whatsapp.WhatsApp"
    }
    fn description(&self) -> &'static str {
        "按日期和大小筛选聊天里的文档、照片、音频和视频。"
    }
    fn root(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("Library/Group Containers/group.net.whatsapp.WhatsApp.shared/Message/Media"))
    }
    fn release_supported(&self) -> bool {
        true
    }
    fn classify(&self, p: &[&str]) -> Option<Kind> {
        if p.len() < 4 {
            return None;
        }
        attachment(&extension(p.last()?))
    }
    fn descend(&self, p: &[&str]) -> bool {
        p.len() < 64
    }
}
