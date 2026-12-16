//! Local-only provenance. Normal matching requires a verified original.
//! Historical matches have a separate, read-only trust path. Clicking a
//! missing item or syncing a manifest cannot create either kind of proof.
use super::*;
use chrono::{Local, TimeZone};
use ring::{
    hmac,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use zeroize::Zeroizing;

mod history;
mod reconciled;

#[derive(Clone, Copy, Debug)]
pub(super) enum Evidence {
    Original(i64),
    Historical {
        minute: i64,
        preview_only: bool,
        visual_size: bool,
    },
}
impl Evidence {
    pub(super) fn minute(self) -> i64 {
        match self {
            Self::Original(m) | Self::Historical { minute: m, .. } => m,
        }
    }
}
pub use history::{HistoryJob, HistoryScope};

#[derive(Clone, PartialEq, Eq)]
pub struct Card {
    pub chat: String,
    pub name: String,
    pub size: String,
    /// The minute printed by WeChat, not an inferred send time.
    pub minute: i64,
}

impl Card {
    pub(super) fn fits_file(&self, name: &str, bytes: u64) -> bool {
        self.minute > 0
            && valid_chat(&self.chat)
            && can_recall(name)
            && can_recall(&self.name)
            && (self.name == name || self.name == card_name(name))
            && index::display_labels(bytes).iter().any(|size| {
                self.size == *size
                    || !size.ends_with('B') && self.size.strip_suffix('B') == Some(size)
            })
    }
    fn fingerprint(&self, key: &DeviceKey, file: &str) -> Result<String> {
        key.tag(&(
            "card",
            file,
            &self.chat,
            &self.name,
            &self.size,
            self.minute,
        ))
    }
}

/// Device-local random key, never stored with records, card tags or remote
/// objects. Do not expose a dictionary of chat titles through plain hashes.
struct DeviceKey(hmac::Key);
impl DeviceKey {
    fn tag(&self, value: &impl Serialize) -> Result<String> {
        let data = Zeroizing::new(serde_json::to_vec(value)?);
        Ok(sha(hmac::sign(&self.0, &data).as_ref()))
    }
}
/// The file's agent/time attribute is corroboration only. It can reflect a
/// download much later than the actual message. Never substitute it for an
/// absent timestamp label, and never inspect any quarantine event database.
#[cfg(target_os = "macos")]
fn file_minute(file: &std::fs::File) -> Option<i64> {
    use std::os::fd::AsRawFd;
    let mut buf = [0u8; 512];
    // SAFETY: live descriptor from a no-follow open, constant NUL-terminated
    // attribute name and a writable buffer of exactly the advertised length.
    let len = unsafe {
        libc::fgetxattr(
            file.as_raw_fd(),
            c"com.apple.quarantine".as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            0,
            0,
        )
    };
    parse_agent(buf.get(..usize::try_from(len).ok()?)?)
}
#[cfg(not(target_os = "macos"))]
fn file_minute(_file: &std::fs::File) -> Option<i64> {
    None
}

#[cfg(any(target_os = "macos", test))]
fn parse_agent(bytes: &[u8]) -> Option<i64> {
    let mut parts = std::str::from_utf8(bytes).ok()?.split(';');
    let flags = parts.next()?;
    let date = parts.next()?;
    if flags.len() != 4
        || !flags.bytes().all(|c| c.is_ascii_hexdigit())
        || date.len() != 8
        || !date.bytes().all(|c| c.is_ascii_hexdigit())
        || !matches!(parts.next()?, "WeChat" | "微信" | "Weixin")
    {
        return None;
    }
    Some(i64::from_str_radix(date, 16).ok()?.div_euclid(60))
}

fn file_key(relative: &str, stamp: &Stamp) -> Result<String> {
    Ok(sha(serde_json::to_vec(&(relative, stamp))?))
}

/// The filesystem version must survive both the metadata check and the
/// local backup. A copy, or a new version at the same path, gets a new key.
fn original(path: &Path, stamp: &Stamp) -> Result<Option<std::fs::File>> {
    let file = fs::open(path)?;
    if stamp.links != 1 || Stamp::of(&file.metadata()?) != *stamp || fs::stamp(path)? != *stamp {
        return Ok(None);
    }
    Ok(Some(file))
}

fn same_month(relative: &str, minute: i64) -> bool {
    let Some(time) = minute
        .checked_mul(60)
        .and_then(|t| Local.timestamp_opt(t, 0).single())
    else {
        return false;
    };
    relative.split('/').nth(3) == Some(time.format("%Y-%m").to_string().as_str())
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    seal: String,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
enum Observation {
    Unique {
        minute: i64,
        card: String,
        seal: String,
    },
    Ambiguous,
}
impl Observation {
    fn new(key: &DeviceKey, file: &str, c: &Card) -> Result<Self> {
        let card = c.fingerprint(key, file)?;
        let seal = key.tag(&("association", file, c.minute, &card))?;
        Ok(Self::Unique {
            minute: c.minute,
            card,
            seal,
        })
    }
}

impl State {
    fn local_key(&self, create: bool) -> Result<DeviceKey> {
        let path = self.data.join(".keys/wechat");
        let bytes = match fs::absent(fs::small(&path, 32))? {
            Some(raw) => Zeroizing::new(raw),
            None if create => {
                let mut raw = Zeroizing::new(vec![0; 32]);
                SystemRandom::new()
                    .fill(&mut raw)
                    .map_err(|_| anyhow::anyhow!("无法生成本机来源密钥"))?;
                fs::write(&path, &raw, false)?;
                raw
            }
            None => anyhow::bail!("本机来源密钥不可用"),
        };
        ensure!(bytes.len() == 32, "本机来源密钥无效");
        Ok(DeviceKey(hmac::Key::new(hmac::HMAC_SHA256, &bytes)))
    }

    fn receipt_path(&self, r: &Record) -> Result<PathBuf> {
        ensure!(uuid(&r.id), "微信清单标识无效");
        Ok(self
            .root(&r.target)?
            .join("wechat-origin")
            .join(format!("{}.json", r.id)))
    }
    fn observation_path(&self, key: &str) -> Result<PathBuf> {
        ensure!(valid_sha(key), "微信来源标识无效");
        Ok(self
            .data
            .join("wechat")
            .join("cards")
            .join(format!("{key}.json")))
    }

    /// Issue a receipt only in the fresh, locally hashed and published backup
    /// path. Do not enroll previously known rows, even on a later re-scan.
    pub(crate) fn remember_original(&self, s: &Settings, r: &Record) -> Result<()> {
        if s.roots.contains_key(&Source::Wechat)
            || r.source != Source::Wechat
            || r.media() != Media::Document
            || r.paths.len() != 1
            || r.migration.is_some()
            || !can_recall(r.name())
        {
            return Ok(());
        }
        r.validate(&r.target)?;
        let path = self.source(s, Source::Wechat)?.join(&r.paths[0]);
        if !matches!(r.stamp.links, 1 | 2) || fs::stamp(&path)? != r.stamp {
            return Ok(());
        }
        let receipt = Receipt {
            seal: self.local_key(true)?.tag(&("backup", r))?,
        };
        fs::json(&self.receipt_path(r)?, &receipt, false)
            .context("文件已备份，但本机微信来源记录未保存。可手动取回")
    }

    pub(super) fn origin(&self, r: &Record, card: Option<&Card>) -> Result<Option<i64>> {
        Ok(self.evidence(r, card)?.map(Evidence::minute))
    }

    pub(super) fn evidence(&self, r: &Record, card: Option<&Card>) -> Result<Option<Evidence>> {
        if r.paths.len() != 1 {
            return Ok(None);
        }
        if let Some(decision) = self.history_origin(r, card)? {
            return Ok(decision.map(Evidence::Original));
        }
        if r.stamp.links != 1 || r.migration.is_some() {
            return Ok(None);
        }
        let Some(bytes) = fs::absent(fs::small(&self.receipt_path(r)?, 512))? else {
            return self.reconciled(r, card);
        };
        let file = file_key(&r.paths[0], &r.stamp)?;
        let path = self.observation_path(&file)?;
        let Some(value) = fs::absent(fs::small(&path, 512))? else {
            return Ok(None);
        };
        let Observation::Unique {
            minute,
            card: tag,
            seal,
        } = serde_json::from_slice(&value)?
        else {
            return Ok(None);
        };
        let key = self.local_key(false)?;
        let entry: Receipt = serde_json::from_slice(&bytes)?;
        if entry.seal != key.tag(&("backup", r))?
            || seal != key.tag(&("association", &file, minute, &tag))?
            || !valid_sha(&tag)
        {
            return Ok(None);
        }
        if let Some(c) = card
            && (c.minute != minute
                || !c.fits_file(r.name(), r.bytes)
                || tag != c.fingerprint(&key, &file)?)
        {
            return Ok(None);
        }
        Ok(Some(Evidence::Original(minute)))
    }

    /// A visible card can qualify without a manual opening when the original
    /// is still here and WeChat's file timestamp agrees to the minute. This
    /// is a heuristic: download and send times can coincide across chats.
    pub fn observe_cards(&self, s: &Settings, cards: &[Card]) -> Result<usize> {
        self.note_cards(s, cards, None)
    }

    /// A normal click that opens WeChat's local Quick Look window supplies
    /// the actual disk name, including a possible "(1)" suffix. This is
    /// never called from a missing-file window or a completed restoration.
    pub fn observe_preview(&self, s: &Settings, card: &Card, name: &str) -> Result<usize> {
        self.note_cards(s, std::slice::from_ref(card), Some(name))
    }

    fn note_cards(&self, s: &Settings, cards: &[Card], preview: Option<&str>) -> Result<usize> {
        if cards.is_empty() || cards.len() > 160 || !s.captures_cards() {
            return Ok(0);
        }
        let _guard = fs::lock(&self.data.join(".operation-lock"))?;
        if self.settings()? != *s {
            return Ok(0);
        }
        let root = self.source(s, Source::Wechat)?;
        let now = Local::now().timestamp().div_euclid(60);
        let relevant: Vec<_> = cards
            .iter()
            .filter(|c| valid_chat(&c.chat) && can_recall(&c.name) && (1..=now).contains(&c.minute))
            .collect();
        if relevant.is_empty() {
            return Ok(0);
        }
        let names: HashSet<_> = relevant.iter().map(|c| normalize(&c.name)).collect();
        let local = LocalFiles::load(&root, |name| names.contains(name), &Task::default())?;
        let mut saved = 0;
        for c in relevant {
            let Some((path, stamp)) = local.only_original(c) else {
                continue;
            };
            let name = fs::filename(path)?;
            if !c.fits_file(name, stamp.size) || preview.is_some_and(|disk| disk != name) {
                continue;
            }
            let relative = path
                .strip_prefix(&root)?
                .to_str()
                .context("微信文件路径无效")?;
            let Some(original) = original(path, stamp)? else {
                continue;
            };
            let minute = file_minute(&original);
            let compatible = if preview.is_some() {
                // A late download can be older than its local timestamp.
                minute.map_or_else(|| same_month(relative, c.minute), |m| c.minute <= m)
            } else {
                minute == Some(c.minute) && same_month(relative, c.minute)
            };
            if !compatible
                || Stamp::of(&original.metadata()?) != *stamp
                || fs::stamp(path)? != *stamp
            {
                continue;
            }
            let file = file_key(relative, stamp)?;
            let dest = self.observation_path(&file)?;
            let duplicates = cards
                .iter()
                .filter(|other| {
                    other.minute == c.minute && other.name == c.name && other.size == c.size
                })
                .count();
            let next = if duplicates == 1 {
                Observation::new(&self.local_key(true)?, &file, c)?
            } else {
                Observation::Ambiguous
            };
            if let Some(bytes) = fs::absent(fs::small(&dest, 512))? {
                let old = serde_json::from_slice::<Observation>(&bytes)?;
                if old == next || old == Observation::Ambiguous {
                    continue;
                }
                // Never replace one confirmed interpretation with another.
                fs::json(&dest, &Observation::Ambiguous, true)?;
            } else {
                fs::json(&dest, &next, false)?;
            }
            saved += 1;
        }
        Ok(saved)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn agent_timestamp_is_not_a_send_time() {
        assert_eq!(parse_agent(b"0081;60000000;WeChat;"), Some(0x60000000 / 60));
        assert_eq!(parse_agent(b"0081;60000000;Other;"), None);
        assert_eq!(parse_agent(b"not-a-date;60000000;WeChat;"), None);
        assert_eq!(parse_agent(b"0081;60000;WeChat;"), None);
        assert_eq!(parse_agent(b"0081;60000001"), None);
    }
}
