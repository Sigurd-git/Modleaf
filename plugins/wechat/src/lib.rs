//! WeChat 4 files and surviving WeChat 3 hard links on macOS.
use leaf_archive_kit::*;
use std::path::{Path, PathBuf};
pub struct Wechat;
impl ArchivePlugin for Wechat {
    fn source(&self) -> Source {
        Source::Wechat
    }
    fn bundle(&self) -> &'static str {
        "com.tencent.xinWeChat"
    }
    fn description(&self) -> &'static str {
        "归档聊天文件、原视频和图片。自动匹配新旧文档，点开指定聊天里的文件卡片即可取回。"
    }
    fn root(&self, home: &Path) -> Option<PathBuf> {
        Some(home.join("Library/Containers/com.tencent.xinWeChat/Data/Documents/xwechat_files"))
    }
    fn release_supported(&self) -> bool {
        true
    }
    fn classify(&self, p: &[&str]) -> Option<Kind> {
        let name = p.last()?.to_ascii_lowercase();
        Some(Kind::file(match p {
            [_, "msg", "file", _, _] if document(&extension(&name)) => Media::Document,
            [_, "msg", "video", _, _] if name.ends_with("_raw.mp4") => Media::Video,
            [_, "msg", "attach", _, _, "Img", _]
                if name.ends_with(".dat") && !name.ends_with("_t.dat") =>
            {
                Media::Image
            }
            _ => return None,
        }))
    }
    fn descend(&self, p: &[&str]) -> bool {
        matches!(
            p,
            [] | [_]
                | [_, "msg"]
                | [_, "msg", "file" | "video" | "attach"]
                | [_, "msg", "file" | "video" | "attach", _]
                | [_, "msg", "attach", _, _]
                | [_, "msg", "attach", _, _, "Img"]
        )
    }
}
pub fn legacy_root(home: &Path) -> PathBuf {
    home.join("Library/Containers/com.tencent.xinWeChat/Data/Library/Application Support/com.tencent.xinWeChat/2.0b4.0.9")
}
pub fn legacy_folder(p: &[&str]) -> bool {
    p.get(1).is_none_or(|s| *s == "Message")
        && p.get(2).is_none_or(|s| *s == "MessageTemp")
        && p.get(4)
            .is_none_or(|s| matches!(*s, "Image" | "File" | "OpenData" | "Video"))
}
pub fn legacy_file(path: &str) -> bool {
    parts(path).is_some_and(|p| p.len() >= 6 && legacy_folder(&p))
}
