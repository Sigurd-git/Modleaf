//! Only a folder explicitly selected for Outlook attachment exports.
use leaf_archive_kit::*;
use std::path::{Path, PathBuf};
pub struct Outlook;
impl ArchivePlugin for Outlook {
    fn source(&self) -> Source {
        Source::Outlook
    }
    fn bundle(&self) -> &'static str {
        "com.microsoft.Outlook"
    }
    fn description(&self) -> &'static str {
        "归档已另存到指定文件夹的邮件附件。保留本机文件，不读取邮箱数据库。"
    }
    fn root(&self, _: &Path) -> Option<PathBuf> {
        None
    }
    fn classify(&self, p: &[&str]) -> Option<Kind> {
        let ext = extension(p.last()?);
        match ext.as_str() {
            "eml" | "ics" | "rtf" | "md" | "html" => Some(Kind::file(Media::Document)),
            _ => attachment(&ext),
        }
    }
    fn descend(&self, p: &[&str]) -> bool {
        p.len() < 64
            && !p.iter().any(|x| {
                matches!(
                    *x,
                    "Outlook 15 Profiles"
                        | "Outlook Profiles"
                        | "Data Records"
                        | "Message Sources"
                        | "Main Profile"
                )
            })
    }
}
