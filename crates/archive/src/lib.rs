//! Shared implementation of the built-in archive capability.
pub use leaf_archive_kit::{ArchivePlugin, Kind, Media, Source, component, extension, parts};
pub use leaf_wechat::{legacy_file, legacy_folder, legacy_root};
pub fn plugin(source: Source) -> &'static dyn ArchivePlugin {
    match source {
        Source::Wechat => &leaf_wechat::Wechat,
        Source::Whatsapp => &leaf_whatsapp::Whatsapp,
        Source::Codex => &leaf_codex::Codex,
        Source::ClaudeCode => &leaf_claude_code::ClaudeCode,
        Source::Outlook => &leaf_outlook::Outlook,
    }
}

mod model;
pub use model::*;
mod audit;
pub mod files;
pub use audit::*;
mod vault;
pub use vault::*;
mod catalog;
pub use catalog::*;
mod legacy;
pub use legacy::*;
mod task;
pub use task::*;
mod session;
pub use session::text_preview;
mod scan;
pub use scan::*;
mod search;
pub use search::*;
mod engine;
pub use engine::*;
mod restore;
pub use restore::*;
mod release;
pub use release::*;
mod recall;
pub use recall::*;
