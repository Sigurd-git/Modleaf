//! Interpret only WeChat's own timestamp separator immediately before a file
//! card. A file date, a nearby message or a line of chat text cannot replace it.
use chrono::{Datelike, Days, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};

fn parse(label: &str, today: NaiveDate) -> Option<NaiveDateTime> {
    let text = label.trim();
    if text.len() > 64 || text.chars().any(char::is_control) {
        return None;
    }
    let (day, time) = text.rsplit_once(' ').unwrap_or(("", text));
    let (h, m) = time.split_once(':')?;
    if !(1..=2).contains(&h.len())
        || m.len() != 2
        || !h.bytes().chain(m.bytes()).all(|v| v.is_ascii_digit())
    {
        return None;
    }
    let time = NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, 0)?;
    let day = day.trim();
    let date = match day {
        "" | "今天" => today,
        "昨天" => today.pred_opt()?,
        "前天" => today.checked_sub_days(Days::new(2))?,
        _ => {
            if let Some(n) = [
                "星期一",
                "星期二",
                "星期三",
                "星期四",
                "星期五",
                "星期六",
                "星期日",
            ]
            .iter()
            .position(|&name| name == day)
            {
                let days = (today.weekday().num_days_from_monday() as usize + 7 - n) % 7;
                if days < 2 {
                    return None;
                }
                today.checked_sub_days(Days::new(days as u64))?
            } else if day.contains('月') && !day.contains('年') {
                NaiveDate::parse_from_str(&format!("{}年{day}", today.year()), "%Y年%m月%d日")
                    .ok()?
            } else {
                ["%Y年%m月%d日", "%Y-%m-%d", "%Y/%m/%d"]
                    .into_iter()
                    .find_map(|format| NaiveDate::parse_from_str(day, format).ok())?
            }
        }
    };
    (date <= today).then(|| date.and_time(time))
}

/// Unix minute. Ambiguous or nonexistent local times (DST) cannot identify a card.
pub(crate) fn minute(labels: &[String]) -> Option<i64> {
    let now = Local::now();
    let mut times = labels.iter().map(|t| t.trim()).filter(|t| !t.is_empty());
    let first = times.next()?;
    if times.any(|t| t != first) {
        return None;
    }
    let local = Local
        .from_local_datetime(&parse(first, now.date_naive())?)
        .single()?;
    (local <= now).then_some(local.timestamp().div_euclid(60))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_relative_and_unusable_separators() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let a = today.pred_opt().unwrap().and_hms_opt(14, 57, 0);
        for label in [
            "昨天 14:57",
            "2026年12月14日 14:57",
            "12月14日 14:57",
            "2026/12/14  14:57",
            "2026-12-14 14:57",
        ] {
            assert_eq!(parse(label, today), a);
        }
        assert_eq!(parse("星期四 17:31", today).unwrap().date().day(), 10);
        assert_eq!(parse("8:25", today).unwrap().date(), today);
        assert_eq!(
            parse("昨天 00:00", NaiveDate::from_ymd_opt(2026, 1, 1).unwrap())
                .unwrap()
                .year(),
            2025
        );
        for label in [
            "14:57:31",
            "星期二 14:57",
            "昨天 25:03",
            "1994 14:57",
            "12月16日 00:00",
            "昨天 00:02\n正文",
            "12月14日",
            "附件 14:57",
        ] {
            assert!(parse(label, today).is_none());
        }
        assert!(minute(&["昨天 14:57".into(), "昨天 14:58".into()]).is_none());
    }
}
