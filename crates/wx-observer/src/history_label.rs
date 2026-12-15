//! Parse three or four AXTitle fields of a WeChat history file result.
//!
//! The caller must bind the result to its conversation and verify the live
//! `chat_bubble_item_view` node and its file semantics. A string alone cannot
//! distinguish a file result from message text imitating the same fields.

use crate::{VisibleCard, clock};

pub(crate) fn parse(chat: &str, raw: &str) -> Option<VisibleCard> {
    if !single_line(chat, 512) || raw.len() > 4096 {
        return None;
    }
    let mut lines = raw.split('\n');
    if lines.next()? != "文件" {
        return None;
    }
    let name = lines.next()?;
    let third = lines.next()?;
    // A single older result can omit its display size. This empty value
    // is admissible only in the search path with a verified Finder URL.
    let (size, metadata) = match lines.next() {
        Some(metadata) if display_size(third) => (third, metadata),
        Some(_) => return None,
        None => ("", third),
    };
    if lines.next().is_some() || !safe_name(name) {
        return None;
    }
    let timestamp = timestamp(metadata)?;
    let minute = clock::minute(&[timestamp.to_owned()])?;
    (minute > 0).then(|| VisibleCard {
        chat: chat.to_owned(),
        name: name.to_owned(),
        size: size.to_owned(),
        minute,
    })
}

fn single_line(text: &str, max_bytes: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_bytes
        && text == text.trim()
        && !text
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn safe_name(name: &str) -> bool {
    single_line(name, 1024)
        && !name.starts_with('.')
        && !name.contains(['/', '\\', ':'])
        && !name
            .chars()
            .any(|c| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
}

fn ascii_digits(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.len()) && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn display_size(size: &str) -> bool {
    let Some(i) = size.find(|c: char| !c.is_ascii_digit() && c != '.') else {
        return false;
    };
    let (number, unit) = size.split_at(i);
    if unit == "B" {
        return ascii_digits(number, 1, 20)
            && (number.len() == 1 || !number.starts_with('0'))
            && number.parse::<u64>().is_ok();
    }
    matches!(unit, "K" | "KB" | "M" | "MB" | "G" | "GB" | "T" | "TB")
        && match number.split_once('.') {
            Some((whole, fraction)) => ascii_digits(whole, 1, 5) && ascii_digits(fraction, 1, 4),
            None => ascii_digits(number, 1, 5),
        }
}

fn timestamp(metadata: &str) -> Option<&str> {
    if !single_line(metadata, 2048) {
        return None;
    }
    let (prefix, time) = metadata.rsplit_once(' ')?;
    let prefix = prefix.trim_end_matches(' ');
    let (sender, date) = prefix.rsplit_once(' ')?;
    let sender = sender.trim_end_matches(' ');
    let (hour, minute) = time.split_once(':')?;
    // With an arbitrary display name, an unknown date can look like the last
    // word of that name. Require an explicit known date before asking clock
    // to resolve the time. In particular, never retry with a bare HH:mm.
    if !single_line(sender, 2048)
        || !ascii_digits(hour, 1, 2)
        || !ascii_digits(minute, 2, 2)
        || !explicit_date(date)
    {
        return None;
    }
    // Avoid treating a split Chinese year as part of the sender and then
    // interpreting its month/day using the current year.
    if date.contains('月')
        && !date.contains('年')
        && sender
            .rsplit(' ')
            .next()
            .and_then(|word| word.strip_suffix('年'))
            .is_some_and(|year| ascii_digits(year, 1, 4))
    {
        return None;
    }
    metadata.get(prefix.len() - date.len()..)
}

fn explicit_date(date: &str) -> bool {
    if matches!(
        date,
        "今天"
            | "昨天"
            | "前天"
            | "星期一"
            | "星期二"
            | "星期三"
            | "星期四"
            | "星期五"
            | "星期六"
            | "星期日"
    ) {
        return true;
    }
    if let Some(month_day) = date.strip_suffix('日') {
        let month_day = if let Some((year, rest)) = month_day.split_once('年') {
            if !ascii_digits(year, 4, 4) {
                return false;
            }
            rest
        } else {
            month_day
        };
        return month_day
            .split_once('月')
            .is_some_and(|(month, day)| ascii_digits(month, 1, 2) && ascii_digits(day, 1, 2));
    }
    for separator in ['-', '/'] {
        let mut parts = date.split(separator);
        if let (Some(year), Some(month), Some(day), None) =
            (parts.next(), parts.next(), parts.next(), parts.next())
            && ascii_digits(year, 4, 4)
            && ascii_digits(month, 1, 2)
            && ascii_digits(day, 1, 2)
        {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Local, TimeZone};

    const CHAT: &str = "示例 对话";
    const FILE: &str = "样例 report (2).txt";
    const VALID: &str = "文件\n样例 report (2).txt\n4.0M\n微信电脑版 昨天 15:53";

    #[test]
    fn parses_observed_layouts_without_losing_size_or_minute() {
        for (size, hm) in [("4.0M", "15:53"), ("86B", "14:57")] {
            let row = format!("文件\n{FILE}\n{size}\n微信电脑版 昨天 {hm}");
            let expected = || clock::minute(&[format!("昨天 {hm}")]).unwrap();
            let before = expected();
            let card = parse(CHAT, &row).unwrap();
            assert_eq!(card.chat, CHAT);
            assert_eq!(card.name, FILE);
            assert_eq!(card.size, size);
            assert!(card.minute == before || card.minute == expected());
        }
    }

    #[test]
    fn parses_calendar_dates_with_unrestricted_sender_words() {
        let expected = Local
            .with_ymd_and_hms(2020, 6, 4, 14, 57, 0)
            .single()
            .unwrap()
            .timestamp()
            .div_euclid(60);
        for (name, date) in [
            ("移动 端 📱", "2020年6月4日"),
            ("示例 2023/2/12 09:36 Alias", "2020/06/4"),
            ("abc  corp", "2020-6-04"),
        ] {
            let row = format!("文件\n{FILE}\n1.2MB\n{name}  {date}  14:57");
            assert_eq!(parse(CHAT, &row).unwrap().minute, expected);
        }
        for suffix in ["今天 8:25", "前天 10:00", "星期日 14:57", "6月4日 14:57"] {
            assert_eq!(timestamp(&format!("示例 名称 {suffix}")), Some(suffix));
        }
    }

    #[test]
    fn does_not_retry_a_failed_or_unknown_date_as_today() {
        for tail in [
            "示例 00:00",
            "示例 1994 00:00",
            "示例 附件 00:00",
            "示例 明天 00:00",
            "示例 2020年 6月4日 00:00",
            "示例 2020/2/30 00:00",
            "示例 2021年2月29日 00:00",
            "示例 2020/66/4 00:00",
            "示例 2020-06/04 00:00",
            "示例 2020-006-04 00:00",
            "示例 202年6月4日 00:00",
            "示例 9999-01-01 00:00",
            "示例 1960-01-01 00:00",
            "示例 2020/6/4 24:00",
            "示例 2020/6/4 00:60",
            "示例 2020/6/4 00:0",
            "示例 2020/6/4 00:00:00",
            "示例 2020/6/4 00:00 UTC",
            "示例\t昨天 00:00",
            "昨天 00:00",
        ] {
            assert!(
                parse(CHAT, &format!("文件\n{FILE}\n86B\n{tail}")).is_none(),
                "{tail}"
            );
        }
    }

    #[test]
    fn missing_size_requires_real_date_and_cannot_hide_an_invalid_size() {
        let row = parse(CHAT, "文件\n样例.txt\n示例 2021年6月21日 10:21").unwrap();
        assert_eq!(row.name, "样例.txt");
        assert!(row.size.is_empty());
        assert!(parse(CHAT, "文件\n样例.txt\n?\n示例 2021年6月21日 10:21").is_none());
        assert!(parse(CHAT, "文件\n样例.txt\n示例 10:21").is_none());
    }

    #[test]
    fn rejects_nonfiles_and_injected_or_extra_fields() {
        for row in [
            "文件\n样例.txt\n4.0M",
            "附件\n样例.txt\n4.0M\n示例 昨天 15:53",
            "文件 \n样例.txt\n4.0M\n示例 昨天 15:53",
            "文件\n\n样例.txt\n4.0M\n示例 昨天 15:53",
            "文件\n样例.txt\n4.0M\n\n示例 昨天 15:53",
            "文件\r\n样例.txt\r\n4.0M\r\n示例 昨天 15:53",
            "标题\n文件\n样例.txt\n4.0M\n示例 昨天 15:53",
            "文件\n样例.txt\n4.0M\n示例 昨天 15:53\n另一行",
            "文件\n样例.txt\n4.0M\n示例 昨天 15:53\n",
        ] {
            assert!(parse(CHAT, row).is_none(), "{row}");
        }
        for chat in ["", " 示例", "示例\n会话", "示例\r会话", "示例\u{2028}会话"] {
            assert!(parse(chat, VALID).is_none(), "{chat:?}");
        }
    }

    #[test]
    fn rejects_unsafe_filenames_and_invalid_size_shapes() {
        for name in [
            "",
            " 例.txt",
            "例.txt ",
            ".",
            "..",
            ".hidden.txt",
            "../例.txt",
            "/例.txt",
            "dir/例.txt",
            "dir\\例.txt",
            "C:例.txt",
            "样例\0.txt",
            "样例\u{2029}.txt",
            "样例\u{202e}.txt",
        ] {
            assert!(
                parse(CHAT, &format!("文件\n{name}\n86B\n示例 昨天 14:57")).is_none(),
                "{name:?}"
            );
        }
        for size in [
            "",
            "-86B",
            "4.0",
            "86b",
            "4.0 M",
            "4.0MBps",
            "4.0MiB",
            "4..0M",
            ".4M",
            "4.M",
            "0.9B",
            "086B",
            "18446744073709551616B",
            "４.０M",
        ] {
            assert!(
                parse(CHAT, &format!("文件\n{FILE}\n{size}\n示例 昨天 14:57")).is_none(),
                "{size}"
            );
        }
    }
}
