use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

const MIN_BASELINE: Duration = Duration::from_millis(150);
const MAX_GAP: Duration = Duration::from_millis(550);
const MAX_CANDIDATE: Duration = Duration::from_millis(900);
const SEEN_LIMIT: usize = 16_384;

#[derive(Clone, Copy)]
struct Baseline {
    source: u32,
    first: Instant,
    last: Instant,
    samples: u32,
}

#[derive(Clone, Copy)]
pub(crate) struct Birth {
    pub(crate) source: u32,
    pub(crate) sample: u64,
    time: Instant,
    chat_since: Instant,
}

impl Birth {
    /// The click must precede the first window snapshot. A click on an
    /// existing receive panel must not retroactively authorize it.
    pub(crate) fn follows(self, click: Instant) -> bool {
        click >= self.chat_since && click <= self.time && self.time.duration_since(click) <= MAX_GAP
    }
}

#[derive(Default)]
pub(crate) struct History {
    pub(crate) sample: u64,
    last: Option<Instant>,
    main: Option<Baseline>,
    seen: HashSet<u32>,
    starting: HashMap<u32, Birth>,
    possible: HashMap<u32, Birth>,
    overflowed: bool,
    incomplete: bool,
}

impl History {
    /// Lose the ability to act on an interrupted transition. Keep prior IDs
    /// until the signed process changes, even after a window leaves the screen.
    pub(crate) fn interrupt(&mut self) {
        self.last = None;
        self.main = None;
        self.possible.clear();
        self.starting.clear();
    }

    /// The AX window list sometimes stalls while a sheet is animating. Record
    /// its CG birth once without treating that frame as a focus observation.
    /// The next poll still needs a complete AX and CG match to claim the hit.
    pub(crate) fn incomplete_frame(
        &mut self,
        now: Instant,
        windows: impl IntoIterator<Item = (u32, bool)>,
        foreground_source: Option<u32>,
    ) {
        let windows = windows.into_iter().collect::<Vec<_>>();
        let keep = !self.incomplete
            && self.main.is_some_and(|main| {
                foreground_source == Some(main.source)
                    && windows.contains(&(main.source, true))
                    && now.saturating_duration_since(main.last) <= MAX_GAP
            });
        if !keep {
            self.interrupt();
        }
        self.observe(now, windows, None);
        self.incomplete = true;
    }

    pub(crate) fn observe(
        &mut self,
        now: Instant,
        windows: impl IntoIterator<Item = (u32, bool)>,
        chat: Option<u32>,
    ) {
        self.incomplete = false;
        if self.overflowed {
            return;
        }
        if self
            .last
            .is_some_and(|last| now.saturating_duration_since(last) > MAX_GAP)
        {
            self.interrupt();
        }

        self.sample += 1;
        self.last = Some(now);
        let windows: HashMap<_, _> = windows.into_iter().collect();
        if chat.is_some_and(|chat| self.main.is_none_or(|main| main.source != chat)) {
            self.possible.clear();
            self.starting.clear();
        }
        self.possible.retain(|id, birth| {
            windows.get(id) == Some(&true)
                && windows.get(&birth.source) == Some(&true)
                && now.saturating_duration_since(birth.time) <= MAX_CANDIDATE
        });

        let ready = self.main.filter(|main| {
            main.samples >= 2
                && main.last.saturating_duration_since(main.first) >= MIN_BASELINE
                && now.saturating_duration_since(main.last) <= MAX_GAP
                && windows.get(&main.source) == Some(&true)
                && chat.is_none_or(|chat| chat == main.source)
        });
        // AppKit may create a new window just before its opening animation
        // starts. Only a never-before-seen ID born during the same stable
        // conversation may cross one hidden sample. Older hidden windows,
        // lost focus, reappearing windows and late activation stay ineligible.
        let previous = std::mem::take(&mut self.starting);
        for (id, visible) in &windows {
            let new = self.seen.insert(*id);
            if let Some(main) = ready
                && main.source != *id
            {
                if new {
                    let birth = Birth {
                        source: main.source,
                        sample: self.sample,
                        time: now,
                        chat_since: main.first,
                    };
                    if *visible {
                        self.possible.insert(*id, birth);
                    } else {
                        self.starting.insert(*id, birth);
                    }
                } else if *visible
                    && let Some(birth) = previous.get(id)
                    && birth.source == main.source
                    && birth.sample + 1 == self.sample
                    && now.saturating_duration_since(birth.time) <= Duration::from_millis(350)
                {
                    self.possible.insert(*id, *birth);
                }
            }
        }
        if self.seen.len() > SEEN_LIMIT {
            self.overflowed = true;
            self.interrupt();
            return;
        }

        if let Some(source) = chat {
            self.main = Some(match self.main {
                Some(main) if main.source == source => Baseline {
                    last: now,
                    samples: main.samples.saturating_add(1),
                    ..main
                },
                _ => Baseline {
                    source,
                    first: now,
                    last: now,
                    samples: 1,
                },
            });
        }
    }

    pub(crate) fn candidate(&self, window: u32) -> Option<Birth> {
        self.possible.get(&window).copied()
    }

    /// If AX lists the element one sample ahead of its CG window, retain the
    /// independent CG evidence. Any prior focus, including a closed window's AX
    /// identity appearing with a different CG identifier, invalidates the hit.
    pub(crate) fn ax_is_fresh(&self, window: u32, first_seen: u64, first_focused: u64) -> bool {
        self.candidate(window).is_some_and(|birth| {
            first_seen.saturating_add(1) >= birth.sample && first_focused >= birth.sample
        })
    }

    pub(crate) fn claim(&mut self, window: u32) -> bool {
        let matched = self.possible.contains_key(&window);
        if matched {
            self.interrupt();
        }
        matched
    }
}

#[derive(Eq, PartialEq)]
pub(crate) struct Label {
    pub(crate) name: String,
    pub(crate) size: String,
}

pub(crate) fn sensible_chat(chat: &str) -> bool {
    !chat.trim().is_empty() && chat.len() <= 512 && !chat.chars().any(char::is_control)
}

fn filename(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 1024
        && value == value.trim()
        && !matches!(value, "." | "..")
        && !value.contains(['/', '\\'])
        && !value.chars().any(char::is_control)
}

fn size(value: &str) -> bool {
    let unit = value.find(|c: char| !(c.is_ascii_digit() || c == '.'));
    let Some((digits, unit)) = unit.map(|offset| value.split_at(offset)) else {
        return false;
    };
    matches!(
        unit,
        "B" | "K" | "KB" | "M" | "MB" | "G" | "GB" | "T" | "TB"
    ) && digits.len() <= 20
        && digits.split('.').count() <= 2
        && digits
            .split('.')
            .all(|item| !item.is_empty() && item.bytes().all(|byte| byte.is_ascii_digit()))
}

fn lines(value: &str) -> impl Iterator<Item = &str> {
    value.lines().filter(|line| !line.trim().is_empty())
}

/// Panel text from structural labels. Receiver controls contribute only the
/// confirmed Chinese action marker. Other window controls are excluded by role
/// and subrole before calling this parser.
pub(crate) fn panel_label(labels: &[String], has_receive_button: bool) -> Option<Label> {
    if !has_receive_button {
        return None;
    }
    let mut sizes = HashSet::new();
    let mut names = HashSet::new();
    for line in labels.iter().flat_map(|text| lines(text)) {
        if let Some(label) = line.strip_prefix("文件大小：") {
            let label = label.trim();
            if !size(label) {
                return None;
            }
            sizes.insert(label);
        } else if !matches!(
            line,
            "接收文件" | "关闭" | "最小化" | "缩放" | "全屏" | "取消"
        ) {
            if !filename(line) {
                return None;
            }
            // WeChat also exposes a status or sender label as AXStaticText.
            // The host only binds files with a recognized extension. Never
            // guess between two extension-bearing labels, even across fields.
            if line
                .rsplit_once('.')
                .is_some_and(|(base, ext)| !base.is_empty() && !ext.is_empty())
            {
                names.insert(line);
            }
        }
    }
    if names.len() != 1 || sizes.len() != 1 {
        return None;
    }
    Some(Label {
        name: names.into_iter().next()?.to_owned(),
        size: sizes.into_iter().next()?.to_owned(),
    })
}

pub(crate) fn receive_label(text: &str) -> bool {
    lines(text).any(|line| line == "接收文件")
}

#[cfg(test)]
fn card_matches(fields: &[String], label: &Label) -> Option<bool> {
    Some(card_label(fields)?.as_ref() == Some(label))
}

pub(crate) fn card_label(fields: &[String]) -> Option<Option<Label>> {
    let parsed = fields
        .iter()
        .filter_map(|field| {
            let mut parts = lines(field);
            (parts.next()? == "文件").then_some(parts)
        })
        .map(|mut parts| match (parts.next(), parts.next()) {
            (Some(name), Some(size_text)) if filename(name) && size(size_text) => {
                Some((name, size_text))
            }
            _ => None,
        });
    let mut previous = None;
    for parts in parsed {
        let parts = parts?;
        if previous.is_some_and(|previous| previous != parts) {
            return None;
        }
        previous = Some(parts);
    }
    Some(previous.map(|(name, size)| Label {
        name: name.to_owned(),
        size: size.to_owned(),
    }))
}

pub(crate) fn unique_card(matches: impl IntoIterator<Item = Option<bool>>) -> bool {
    let mut count = 0;
    for equal in matches {
        match equal {
            Some(true) => count += 1,
            Some(false) => (),
            None => return false,
        }
        if count > 1 {
            return false;
        }
    }
    count == 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_must_follow_a_fresh_click_in_the_same_conversation() {
        let (mut h, start) = ready();
        let born = start + Duration::from_millis(400);
        h.observe(born, [(1, true), (2, true)], None);
        let b = h.candidate(2).unwrap();
        assert!(!b.follows(start - Duration::from_millis(1)));
        assert!(b.follows(start + Duration::from_millis(350)));
        assert!(!b.follows(born + Duration::from_millis(1)));
        let mut old = b;
        old.time += MAX_GAP;
        assert!(!old.follows(start + Duration::from_millis(350)));
    }

    fn ready() -> (History, Instant) {
        let mut history = History::default();
        let start = Instant::now();
        history.observe(start, [(1, true), (7, false)], Some(1));
        history.observe(
            start + Duration::from_millis(200),
            [(1, true), (7, false)],
            Some(1),
        );
        (history, start)
    }

    #[test]
    fn new_window_claimed_once_with_matching_ax_history() {
        let (mut history, start) = ready();
        history.observe(
            start + Duration::from_millis(400),
            [(1, true), (2, true), (7, false)],
            None,
        );
        let birth = history.candidate(2).unwrap();
        assert_eq!(birth.source, 1);
        assert!(history.ax_is_fresh(2, 2, 3));
        assert!(!history.ax_is_fresh(2, 1, 3));
        assert!(!history.ax_is_fresh(2, 2, 2));
        assert!(history.claim(2));
        assert!(!history.claim(2));
    }

    #[test]
    fn an_ax_timeout_records_the_birth_but_never_renews_the_baseline() {
        for (source, second_timeout, elapsed, allowed) in [
            (Some(1), false, 400, true),
            (Some(1), true, 400, false),
            (None, false, 400, false),
            (Some(4), false, 400, false),
            (Some(1), false, 800, false),
        ] {
            let (mut h, t) = ready();
            let at = t + Duration::from_millis(elapsed);
            let windows = [(1, true), (2, true), (7, true)];
            h.incomplete_frame(at, windows, source);
            if second_timeout {
                h.incomplete_frame(at + Duration::from_millis(150), windows, source);
            }
            h.observe(at + Duration::from_millis(260), windows, None);
            assert!(!h.ax_is_fresh(7, h.sample, h.sample));
            assert_eq!(h.ax_is_fresh(2, h.sample, h.sample), allowed);
        }
    }

    #[test]
    fn a_new_cg_window_may_precede_focus() {
        let (mut history, start) = ready();
        history.observe(
            start + Duration::from_millis(400),
            [(1, true), (2, true), (7, false)],
            Some(1),
        );
        history.observe(
            start + Duration::from_millis(600),
            [(1, true), (2, true), (7, false)],
            None,
        );
        assert!(history.ax_is_fresh(2, 3, 4));
        assert!(history.claim(2));
    }

    #[test]
    fn opening_animation_can_only_cross_one_frame_from_a_stable_chat() {
        for delay in [false, true] {
            let (mut h, t) = ready();
            h.observe(
                t + Duration::from_millis(400),
                [(1, true), (2, false)],
                None,
            );
            assert!(h.candidate(2).is_none());
            if delay {
                h.observe(
                    t + Duration::from_millis(500),
                    [(1, true), (2, false)],
                    Some(1),
                );
            }
            h.observe(t + Duration::from_millis(600), [(1, true), (2, true)], None);
            assert_eq!(h.ax_is_fresh(2, 3, 4), !delay);
        }
    }

    #[test]
    fn hidden_old_disappearing_and_reappearing_window_is_rejected() {
        let (mut history, start) = ready();
        history.observe(start + Duration::from_millis(350), [(1, true)], Some(1));
        history.observe(
            start + Duration::from_millis(550),
            [(1, true), (7, true)],
            None,
        );
        assert!(!history.claim(7));
    }

    #[test]
    fn first_window_after_interruption_is_not_fresh() {
        let (mut history, start) = ready();
        history.interrupt();
        history.observe(
            start + Duration::from_millis(400),
            [(1, true), (2, true)],
            None,
        );
        assert!(!history.claim(2));
        let (mut history, start) = ready();
        history.observe(
            start + Duration::from_millis(900),
            [(1, true), (2, true)],
            None,
        );
        assert!(!history.claim(2));
    }

    #[test]
    fn source_change_and_insufficient_baseline_prevent_claim() {
        let (mut history, start) = ready();
        history.observe(
            start + Duration::from_millis(400),
            [(1, true), (3, true)],
            Some(3),
        );
        history.observe(
            start + Duration::from_millis(600),
            [(1, true), (2, true), (3, true)],
            None,
        );
        assert!(!history.claim(2));
        assert!(!history.claim(3));
    }

    #[test]
    fn a_miss_cannot_later_be_reclaimed() {
        let (mut history, start) = ready();
        history.observe(
            start + Duration::from_millis(400),
            [(1, true), (2, true)],
            None,
        );
        history.observe(
            start + Duration::from_millis(600),
            [(1, true), (2, false)],
            None,
        );
        history.observe(
            start + Duration::from_millis(800),
            [(1, true), (2, true)],
            None,
        );
        assert!(!history.claim(2));
    }

    fn fields(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn exact_unique_panel_and_card_required() {
        let good = fields(&["接收文件", "文件大小：4.0M\nfixture.txt", "fixture.txt"]);
        let label = panel_label(&good, true).unwrap();
        assert!(
            panel_label(
                &fields(&["文件大小：4.0M", "fixture.txt", "文件说明"]),
                true
            )
            .is_some()
        );
        assert!(panel_label(&fields(&["文件大小：4.0M", "文件说明"]), true).is_none());
        let card = card_matches(&fields(&["文件\nfixture.txt\n4.0M"]), &label);
        let other = card_matches(&fields(&["文件\nfixture.txt\n86B"]), &label);
        assert!(unique_card([card, other]));
        assert!(!unique_card([card, card]));
        assert!(!unique_card([other]));
        assert!(!unique_card([card, None]));
        assert!(panel_label(&good, false).is_none());
        let conflicting = fields(&["文件大小：4.0M", "文件大小：4.1M", "fixture.txt"]);
        assert!(panel_label(&conflicting, true).is_none());
        assert!(
            panel_label(
                &fields(&["文件大小：4.0M", "sample.txt", "different.txt"]),
                true,
            )
            .is_none()
        );
        assert!(panel_label(&fields(&["文件大小：4.0M", "../fixture.txt"]), true).is_none());
        assert!(panel_label(&fields(&["檔案大小：4.0M", "fixture.txt"]), true).is_none());
        assert_eq!(
            card_matches(&fields(&["普通文字\nfixture.txt\n4.0M"]), &label),
            Some(false)
        );
        assert_eq!(card_matches(&fields(&["文件\nfixture.txt"]), &label), None);
        assert_eq!(
            card_matches(
                &fields(&["文件\nfixture.txt\n4.0M", "文件\nfixture.txt\n4M"]),
                &label,
            ),
            None
        );
    }
}
