//! Search archive metadata without opening source files or contacting a server.

use crate::{APPLE_EPOCH, Candidate, Media, Record, Session, Source};
use chrono::{Datelike, Local, TimeZone};
use pinyin::ToPinyin;
use std::fmt::Write as _;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

const PATH: i64 = 600;
const FILE_EXACT: i64 = 500;
const FILE_PARTIAL: i64 = 450;
const FILE_TERMS: i64 = 400;
const TITLE_EXACT: i64 = 350;
const TITLE_PARTIAL: i64 = 300;
const METADATA: i64 = 250;
const DATE: i64 = 200;
const PINYIN: i64 = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search {
    name: String,
    path: Option<String>,
    terms: Vec<Term>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Term {
    text: String,
    number: bool,
    roman: Option<String>,
}

impl Search {
    pub fn new(query: &str) -> Self {
        let query = query.trim().trim_matches(['"', '“', '”', '‘', '’']).trim();
        let copied_path = copied_file_path(query);
        let normalized = copied_path.as_deref().unwrap_or(query).replace('\\', "/");
        let absolute = copied_path.is_some()
            || normalized.starts_with('/')
            || normalized.starts_with("~/")
            || normalized.as_bytes().get(1..3) == Some(b":/")
                && normalized
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphabetic);
        let path = normalized
            .contains('/')
            .then(|| fold_path(&normalized))
            .filter(|path| !path.is_empty());
        let filename = if absolute {
            normalized
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("")
        } else {
            &normalized
        };
        let name = fold(filename).trim().to_owned();
        let terms = name
            .split_whitespace()
            .map(|text| Term {
                text: text.to_owned(),
                number: text.chars().any(char::is_numeric),
                roman: roman_query(text),
            })
            .collect();
        Self { name, path, terms }
    }

    /// Scores only the fields of an indexed record. Larger scores rank first.
    pub fn rank(&self, r: &Record) -> Option<i64> {
        if self.terms.is_empty() {
            return Some(0);
        }
        self.score(Fields {
            filename: r.name(),
            source: r.source,
            media: r.media(),
            paths: &r.paths,
            aliases: r
                .migration
                .as_ref()
                .map_or(&[], |migration| migration.paths.as_slice()),
            sha256: Some(&r.sha256),
            session: r.session.as_ref(),
            modified: r.stamp.mtime,
            archived: Some(r.archived),
        })
    }

    /// Same ranking as saved records for the metadata available during a scan.
    pub fn candidate(&self, c: &Candidate) -> Option<i64> {
        if self.terms.is_empty() {
            return Some(0);
        }
        self.score(Fields {
            filename: c.name(),
            source: c.source,
            media: c.media(),
            paths: &c.paths,
            aliases: &[],
            sha256: None,
            session: c.session.as_ref(),
            modified: c.stamp.mtime,
            archived: None,
        })
    }

    fn score(&self, record: Fields<'_>) -> Option<i64> {
        let paths = record.paths.iter().chain(record.aliases);
        if let Some(hint) = &self.path
            && paths.clone().any(|path| {
                let path = fold_path(path);
                path == *hint || path_suffix(hint, &path) || path_suffix(&path, hint)
            })
        {
            return Some(PATH);
        }
        let filename = fold(record.filename);
        if filename == self.name {
            return Some(FILE_EXACT);
        }
        if filename.contains(&self.name) {
            return Some(FILE_PARTIAL);
        }
        if self.terms.iter().all(|term| filename.contains(&term.text)) {
            return Some(FILE_TERMS);
        }
        let title = record.session.map(|session| fold(&session.title));
        if let Some(title) = &title {
            if *title == self.name {
                return Some(TITLE_EXACT);
            }
            if title.contains(&self.name)
                || self.terms.iter().all(|term| title.contains(&term.text))
            {
                return Some(TITLE_PARTIAL);
            }
        }

        let mut haystack = String::new();
        field(&mut haystack, &filename);
        for path in paths {
            field(&mut haystack, &fold(path));
        }
        field(&mut haystack, &fold(record.source.label()));
        field(&mut haystack, &fold(record.source.key()));
        if record.source == Source::Wechat {
            field(&mut haystack, "微信 微信附件 weixin wechat");
        }
        if record.source == Source::ClaudeCode {
            field(&mut haystack, "claude code claude-code");
        }
        if record.source == Source::Outlook {
            field(&mut haystack, "邮件 电邮 email mail");
        }
        if !record.source.session() {
            field(&mut haystack, "附件 attachment");
        }
        field(&mut haystack, media_aliases(record.media));
        if let Some(hash) = record.sha256 {
            field(&mut haystack, &fold(hash));
        }
        if let Some(session) = record.session {
            if let Some(title) = title {
                field(&mut haystack, &title);
            }
            field(&mut haystack, &fold(&session.id));
            if let Some(project) = &session.project {
                field(&mut haystack, &fold(project));
            }
        }

        let mut dates = None;
        let mut roman = None;
        let mut score = METADATA;
        for term in &self.terms {
            if haystack.contains(&term.text) {
                continue;
            }
            if term.number
                && dates
                    .get_or_insert_with(|| record.dates())
                    .contains(&term.text)
            {
                score = score.min(DATE);
                continue;
            }
            if let Some(roman_query) = &term.roman
                && roman
                    .get_or_insert_with(|| Roman::new(&haystack))
                    .matches(roman_query)
            {
                score = score.min(PINYIN);
                continue;
            }
            return None;
        }
        Some(score)
    }
}

struct Fields<'a> {
    filename: &'a str,
    source: Source,
    media: Media,
    paths: &'a [String],
    aliases: &'a [String],
    sha256: Option<&'a str>,
    session: Option<&'a Session>,
    modified: i64,
    archived: Option<f64>,
}

impl Fields<'_> {
    fn dates(&self) -> String {
        let mut dates = String::new();
        if let Some(date) = Local.timestamp_opt(self.modified, 0).single() {
            date_aliases(&mut dates, date.year(), date.month(), date.day());
        }
        for timestamp in [
            self.archived,
            self.session.and_then(|session| session.started),
        ]
        .into_iter()
        .flatten()
        {
            // Swift Date's Codable representation is seconds since 2001.
            // The file timestamp above is already an ordinary Unix timestamp.
            if timestamp.is_finite() {
                let timestamp = (timestamp.floor() as i64).saturating_add(APPLE_EPOCH);
                if let Some(date) = Local.timestamp_opt(timestamp, 0).single() {
                    date_aliases(&mut dates, date.year(), date.month(), date.day());
                }
            }
        }
        dates
    }
}

fn fold(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    for ch in text.nfkd().filter(|ch| !is_combining_mark(*ch)) {
        match ch {
            'ß' | 'ẞ' => result.push_str("ss"),
            'ς' => result.push('σ'),
            _ => result.extend(ch.to_lowercase()),
        }
    }
    result
}

fn fold_path(path: &str) -> String {
    fold(path)
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("/")
}

fn path_suffix(longer: &str, shorter: &str) -> bool {
    !shorter.is_empty()
        && longer
            .strip_suffix(shorter)
            .is_some_and(|prefix| prefix.ends_with('/'))
}

fn copied_file_path(text: &str) -> Option<String> {
    if !text
        .get(..7)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("file://"))
    {
        return None;
    }
    let mut url = url::Url::parse(text).ok()?;
    // Finder URLs usually use no host. A copied URL with a host can still
    // describe the same relative path from a different machine.
    let path = url.to_file_path().ok().or_else(|| {
        url.set_host(Some("localhost")).ok()?;
        url.to_file_path().ok()
    })?;
    path.to_str().map(str::to_owned)
}

fn field(output: &mut String, value: &str) {
    output.push_str(value);
    output.push('\n');
}

fn media_aliases(media: Media) -> &'static str {
    match media {
        Media::Document => "文件 文档 document",
        Media::Image => "图片 照片 原图 image photo",
        Media::Video => "视频 video",
        Media::Audio => "音频 语音 audio",
        Media::Session => "会话 session",
        Media::Resource => "资源 配套文件 resource",
    }
}

fn roman_query(text: &str) -> Option<String> {
    // Allow the apostrophe in spellings like Xi'an without changing the
    // literal term used to match names and metadata.
    if !text
        .chars()
        .all(|ch| ch.is_ascii_alphabetic() || matches!(ch, '\'' | '’' | '-'))
    {
        return None;
    }
    let plain: String = text.chars().filter(char::is_ascii_alphabetic).collect();
    (plain.len() >= 2).then_some(plain)
}

fn date_aliases(output: &mut String, year: i32, month: u32, day: u32) {
    let _ = write!(
        output,
        "{year:04}-{month:02}-{day:02} {year:04}{month:02}{day:02} \
         {year:04}/{month:02}/{day:02} {month:02}/{day:02}/{year:04} \
         {year}年{month}月{day}日 {year}年{month:02}月{day:02}日 \
         {year}/{month}/{day} {month}/{day}/{year} {year}-{month}-{day} "
    );
}

#[derive(Default)]
struct Roman {
    plain: String,
    initials: String,
}

impl Roman {
    fn new(haystack: &str) -> Self {
        let mut result = Self::default();
        for line in haystack.lines() {
            // Keep directory components, identifiers and unrelated fields
            // separate. Spaces and dashes between Han words may be omitted.
            for component in line.split('/') {
                let mut found_han = false;
                let mut plain = String::new();
                let mut initials = String::new();
                for ch in component.chars() {
                    if let Some(reading) = ch.to_pinyin() {
                        let syllable = fold(reading.plain());
                        plain.push_str(&syllable);
                        initials.push(syllable.chars().next().unwrap_or_default());
                        found_han = true;
                    } else if ch.is_ascii_alphanumeric() {
                        plain.push(ch);
                        initials.push(ch);
                    }
                }
                if found_han {
                    field(&mut result.plain, &plain);
                    field(&mut result.initials, &initials);
                }
            }
        }
        result
    }

    fn matches(&self, term: &str) -> bool {
        self.plain.contains(term) || self.initials.contains(term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Migration, Stamp};

    const STAMP: Stamp = Stamp {
        device: 0,
        inode: 0,
        size: 32,
        blocks: 1,
        links: 1,
        mtime: 0,
        mnanos: 0,
        ctime: 0,
        cnanos: 0,
    };
    const CODEX_ID: &str = "4d3ccc1e-1982-4337-8901-abcdef000000";
    const CLAUDE_ID: &str = "665ffe37-1982-4337-8901-abcdef000001";

    fn unix_date(year: i32, month: u32, day: u32) -> i64 {
        Local
            .with_ymd_and_hms(year, month, day, 12, 0, 0)
            .single()
            .expect("local noon on a fixture date")
            .timestamp()
    }

    fn swift_date(year: i32, month: u32, day: u32) -> f64 {
        (unix_date(year, month, day) - APPLE_EPOCH) as f64
    }

    fn row(source: Source, path: impl Into<String>) -> Record {
        Record {
            id: "12345678-1234-4234-8234-1234567890AB".into(),
            source,
            paths: vec![path.into()],
            bytes: STAMP.size,
            sha256: "0123456789abcdef".repeat(4),
            archived: swift_date(2025, 4, 6),
            stamp: Stamp {
                mtime: unix_date(2025, 3, 5),
                ..STAMP
            },
            target: "1".repeat(64),
            session: None,
            migration: None,
        }
    }

    fn candidate(row: &Record) -> Candidate {
        Candidate {
            source: row.source,
            paths: row.paths.clone(),
            stamp: row.stamp,
            session: row.session.clone(),
        }
    }

    #[test]
    fn search_wechat_file_with_old_swift_examples() {
        let wechat = row(Source::Wechat, "account/msg/file/2026-01/季度 Report.pdf");
        let copy = row(Source::Wechat, "other/msg/file/2026-01/季度 Report.pdf");
        let whatsapp = row(Source::Whatsapp, "chat/1/2/季度 Report.pdf");
        for query in [
            "微信 文档 ｒｅｐｏｒｔ",
            "微信附件 Report",
            "WEIXIN report",
            "0123456789ab",
        ] {
            assert!(Search::new(query).rank(&wechat).is_some(), "{query}");
        }
        assert!(Search::new("微信").rank(&whatsapp).is_none());
        let path = Search::new(
            "“file:///Users/example/account/msg/file/2026-01/%E5%AD%A3%E5%BA%A6%20Report.pdf”",
        );
        assert_eq!(path.rank(&wechat), Some(PATH));
        assert_eq!(path.rank(&copy), Some(FILE_EXACT));
        let relative = Search::new("file/2026-01/季度 Report.pdf");
        assert_eq!(relative.rank(&wechat), Some(PATH));
    }

    #[test]
    fn search_title_id_project_and_dates_with_old_swift_examples() {
        let mut codex = row(
            Source::Codex,
            format!("archived_sessions/rollout-2025-01-07T03-04-05-{CODEX_ID}.jsonl"),
        );
        codex.session = Some(Session {
            title: "Harbor original".into(),
            project: Some("/workspace/harbor".into()),
            started: Some(swift_date(2025, 1, 2)),
            id: CODEX_ID.into(),
        });

        let mut claude = row(
            Source::ClaudeCode,
            format!("projects/ocean/{CLAUDE_ID}.jsonl"),
        );
        claude.session = Some(Session {
            title: "Ocean project history".into(),
            project: Some("/workspace/ocean".into()),
            started: None,
            id: CLAUDE_ID.into(),
        });

        for query in [
            "Harbor original 4d3ccc1e 2025-01-02",
            "Harbor 20250102",
            "harbor 01/02/2025",
            "harbor 2025年1月2日",
            "harbor 2025-04-06",
            "harbor 2025-03-05",
            "Codex 会话 workspace/harbor",
        ] {
            assert!(Search::new(query).rank(&codex).is_some(), "{query}");
        }
        assert!(
            Search::new("Claude Ocean history 665ffe37")
                .rank(&claude)
                .is_some()
        );
        assert!(
            Search::new("Harbor original 2020-01-02")
                .rank(&codex)
                .is_none()
        );
        assert!(
            Search::new("Harbor 2025-01-02")
                .candidate(&candidate(&codex))
                .is_some()
        );
        assert!(
            Search::new("Harbor 2025-04-06")
                .candidate(&candidate(&codex))
                .is_none()
        );
    }

    #[test]
    fn search_chinese_filenames_and_titles_by_full_pinyin_and_initials() {
        let wechat = row(Source::Wechat, "account/msg/file/2025-01/季度报告.pdf");
        let mut codex = row(
            Source::Codex,
            format!("archived_sessions/rollout-2025-03-05T01-02-03-{CODEX_ID}.jsonl"),
        );
        codex.session = Some(Session {
            title: "西安模型 设计记录".into(),
            project: Some("/研究/语音".into()),
            started: None,
            id: CODEX_ID.into(),
        });
        for keyword in [
            "jidu baogao",
            "jidubaogao",
            "jdbg",
            "wechat jdbg pdf",
            "ＪＤＢＧ",
        ] {
            assert!(Search::new(keyword).rank(&wechat).is_some(), "{keyword}");
            assert!(
                Search::new(keyword)
                    .candidate(&candidate(&wechat))
                    .is_some(),
                "{keyword}"
            );
        }
        for keyword in [
            "xi'an moxing",
            "xianmoxing",
            "xamx",
            "设计 mx",
            "yuyin",
            "codex sjjl",
        ] {
            assert!(Search::new(keyword).rank(&codex).is_some(), "{keyword}");
        }
        assert!(Search::new("codex jdbg").rank(&wechat).is_none());
        assert!(
            Search::new("jdbg missing-extra-word")
                .rank(&wechat)
                .is_none()
        );
        assert!(Search::new("季度报告").rank(&wechat) > Search::new("jdbg").rank(&wechat));
    }

    #[test]
    fn search_matches_migration_aliases_and_windows_paths() {
        let mut wechat = row(Source::Wechat, "account/msg/file/2025-01/Résumé.pdf");
        wechat.migration = Some(Migration {
            original_id: "665FFE37-1982-4337-8901-ABCDEF000001".into(),
            paths: vec!["account/Message/MessageTemp/7/File/迁移 Résumé.pdf".into()],
        });
        assert_eq!(
            Search::new(r"C:\data\account\Message\MessageTemp\7\File\迁移 Résumé.pdf")
                .rank(&wechat),
            Some(PATH)
        );
        assert_eq!(Search::new("RESUME.PDF").rank(&wechat), Some(FILE_EXACT));
        assert!(Search::new("迁移 微信").rank(&wechat).is_some());
        assert!(
            Search::new("迁移 微信")
                .candidate(&candidate(&wechat))
                .is_none()
        );
        assert!(Search::new("qianyi").rank(&wechat).is_some());
    }

    #[test]
    fn search_literal_unicode_and_blank_queries_rank_stably() {
        let document = row(Source::Outlook, "Inbox/Straße Ｒｅｐｏｒｔ.PDF");
        let less_specific = row(Source::Outlook, "Inbox/Notes about Straße Report.pdf");
        let video = row(Source::Wechat, "account/msg/video/2025-01/会议_raw.mp4");
        let query = Search::new("STRASSE REPORT.pdf");
        assert_eq!(query.rank(&document), Some(FILE_EXACT));
        assert_eq!(query.rank(&less_specific), Some(FILE_PARTIAL));
        assert!(Search::new("邮件 文档 strasse").rank(&document).is_some());
        assert!(Search::new("微信 视频 会议").rank(&video).is_some());
        assert!(Search::new("微信 照片 会议").rank(&video).is_none());
        assert_eq!(Search::new("  “ ”  ").rank(&document), Some(0));
        assert_eq!(Search::new("").candidate(&candidate(&document)), Some(0));
    }
}
