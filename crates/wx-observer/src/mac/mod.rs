mod click;
mod native;
mod search;
pub use native::interaction::idle_remaining as search_idle_remaining;
pub use search::{Lookup, ready as search_ready};

fn trace(code: &'static str) {
    thread_local! { static LAST: Cell<&'static str> = const { Cell::new("") }; }
    if std::env::var_os("MODLEAF_TRACE").is_some() && LAST.with(|v| v.replace(code)) != code {
        eprintln!("[wx] {code}");
    }
}

pub use native::{request_permission, trusted};

use std::cell::Cell;
use std::rc::Rc;
use std::time::Instant;

use anyhow::{Result, ensure};
use objc2::MainThreadMarker;

use crate::state::{
    History, Label, card_label, panel_label, receive_label, sensible_chat, unique_card,
};
use crate::{Hit, VisibleCard, clock};
use native::{
    Ax, Budget, Rect, Requirement, Running, Window, matching_window, only_front_running, windows,
};

const WINDOW_LIMIT: usize = 64;
const AX_HISTORY_LIMIT: usize = 1024;
const CHAT_NODE_LIMIT: usize = 150;
const PANEL_CHILD_LIMIT: usize = 35;
const CARD_LIMIT: usize = 160;

struct Layout {
    header: Ax,
    cards: Ax,
}

#[derive(Clone)]
struct Main {
    ax: Ax,
    cg: u32,
    layout: Rc<Layout>,
    title: String,
}

struct Active {
    panel: Ax,
    bubble: Ax,
    main: Main,
    hit: Hit,
}

struct AxSeen {
    node: Ax,
    first_seen: u64,
    first_focused: Option<u64>,
}

#[derive(Default)]
struct AxHistory(Vec<AxSeen>);

impl AxHistory {
    fn observe(&mut self, sample: u64, list: &[Ax], focused: Option<&Ax>) -> Option<(u64, u64)> {
        let mut current = None;
        for window in list {
            let sees_focus = focused == Some(window);
            if let Some(seen) = self.0.iter_mut().find(|seen| seen.node == *window) {
                if sees_focus {
                    current = Some((seen.first_seen, *seen.first_focused.get_or_insert(sample)));
                }
            } else {
                if self.0.len() >= AX_HISTORY_LIMIT {
                    break;
                }
                let first_focused = sees_focus.then_some(sample);
                self.0.push(AxSeen {
                    node: window.clone(),
                    first_seen: sample,
                    first_focused,
                });
                if sees_focus {
                    current = Some((sample, sample));
                }
            }
        }
        current.filter(|_| self.0.len() < AX_HISTORY_LIMIT)
    }
}

struct Session {
    process: Running,
    app: Ax,
    history: History,
    ax_history: AxHistory,
    source: Option<Main>,
    active: Option<Active>,
    clicks: Option<click::Monitor>,
    preview: Option<(VisibleCard, String)>,
}

impl Session {
    fn new(process: Running) -> Result<Self> {
        Ok(Self {
            process,
            app: Ax::app(process.pid)?,
            history: History::default(),
            ax_history: AxHistory::default(),
            source: None,
            active: None,
            clicks: None,
            preview: None,
        })
    }

    fn interrupt(&mut self) {
        self.history.interrupt();
        self.source = None;
        self.clicks = None;
        self.preview = None;
        self.active = None;
    }

    fn read_focus(&self, budget: &Budget, windows: &[Window]) -> Option<(Ax, Window)> {
        let focused = self.app.node("AXFocusedWindow", budget)?;
        let frame = matching_window(windows, focused.rect(budget)?)?;
        Some((focused, frame))
    }

    fn incomplete_frame(&mut self, at: Instant, frames: &[Window]) {
        let source = self
            .source
            .as_ref()
            .filter(|_| self.active.is_none() && only_front_running() == Some(self.process))
            .map(|main| main.cg);
        self.history.incomplete_frame(
            at,
            frames.iter().map(|frame| (frame.id, frame.on_screen)),
            source,
        );
        if source.is_none() {
            self.interrupt();
        }
    }

    fn poll(&mut self) -> Option<Hit> {
        self.preview = None;
        let at = Instant::now();
        let budget = Budget::new(self.process);
        let Some(frames) = windows(self.process, &budget) else {
            trace("window-snapshot");
            self.interrupt();
            return None;
        };
        if budget.still_foreground().is_none() {
            self.interrupt();
            return None;
        }
        let list = self.app.nodes("AXWindows", WINDOW_LIMIT, &budget);
        let Some(list) = list.filter(|list| !list.is_empty()) else {
            trace("ax-list");
            self.incomplete_frame(at, &frames);
            return None;
        };
        let focused = self.read_focus(&budget, &frames);
        if budget.remaining().is_none() {
            trace("focus-timeout");
            self.incomplete_frame(at, &frames);
            return None;
        }
        let focused =
            focused.filter(|(ax, _)| list.iter().filter(|window| *window == ax).count() == 1);

        if self.active.as_ref().is_some_and(|active| {
            focused
                .as_ref()
                .is_none_or(|(ax, frame)| *ax != active.panel || frame.id != active.hit.window)
        }) {
            self.active = None;
        }

        let main = focused.as_ref().and_then(|(focus, frame)| {
            if let Some(source) = &self.source
                && *focus == source.ax
                && frame.id == source.cg
                && source.layout.header_matches(&source.title, &budget)
            {
                return Some(source.clone());
            }
            if self.active.is_none() {
                let layout = chat_layout(focus, &budget)?;
                let title = layout.title(&budget)?;
                if title.trim() == title {
                    return Some(Main {
                        title,
                        ax: focus.clone(),
                        cg: frame.id,
                        layout: Rc::new(layout),
                    });
                }
            }
            None
        });
        let observing = budget.still_foreground().is_some();
        if !observing
            || self
                .source
                .as_ref()
                .zip(main.as_ref())
                .is_some_and(|(old, new)| old.title != new.title || old.ax != new.ax)
            || (main.is_none()
                && self.source.as_ref().is_some_and(|source| {
                    focused
                        .as_ref()
                        .is_some_and(|(focus, frame)| *focus == source.ax && frame.id == source.cg)
                }))
        {
            // The same app window can change to a different conversation.
            self.interrupt();
        }
        self.history.observe(
            at,
            frames.iter().map(|frame| (frame.id, frame.on_screen)),
            main.as_ref().filter(|_| observing).map(|main| main.cg),
        );
        let ax_dates = self.ax_history.observe(
            self.history.sample,
            &list,
            focused.as_ref().map(|(ax, _)| ax),
        );
        if !observing {
            trace("timeout-or-focus");
            return None;
        }
        if let Some(main) = main {
            trace("bound-chat");
            self.source = Some(main);
            return None;
        }
        let (panel, frame) = focused.or_else(|| {
            trace("no-window-focus");
            None
        })?;
        let Some(birth) = self.history.candidate(frame.id) else {
            trace("no-fresh-candidate");
            // A previously known non-chat window must not bridge a later
            // receive panel back to the bound conversation.
            if self.active.is_none() {
                self.interrupt();
            }
            return None;
        };
        let (first_seen, first_focused) = ax_dates?;
        if !self
            .history
            .ax_is_fresh(frame.id, first_seen, first_focused)
        {
            trace("old-window");
            return None;
        }
        let source = self
            .source
            .as_ref()
            .filter(|main| main.cg == birth.source)?
            .clone();
        let clicks = self.clicks.as_ref()?;
        let Some((clicked, point)) = clicks.recent() else {
            trace("no-wechat-click");
            return None;
        };
        if !birth.follows(clicked) {
            trace("click-outside-transition");
            return None;
        }
        let chat = &source.title;
        budget.still_foreground()?;
        if !source_is_bound(&source, chat, &list, &frames, &budget) {
            trace("changed-source");
            return None;
        }
        let Some(label) = receive_panel(&panel, &budget) else {
            // This may be a user opening a local file *inside* WeChat.
            // A preview supplies extra evidence only. It never creates a Hit
            // and can never be closed or cause a network operation.
            let disk = preview_name(&panel, &budget)?;
            let card = preview_card(&source, point, &budget)?;
            if preview_name(&panel, &budget)? == disk
                && self.app.node("AXFocusedWindow", &budget)? == panel
                && source_is_bound(&source, chat, &list, &frames, &budget)
                && budget.still_foreground().is_some()
                && self.history.claim(frame.id)
            {
                self.interrupt();
                self.preview = Some((card, disk));
                trace("local-preview");
            }
            return None;
        };
        let Some((bubble, minute)) = unique_visible_card(&source, &label, &budget) else {
            trace("card-not-unique");
            return None;
        };
        if !visible_clip(&source, &budget)?
            .intersection(bubble.rect(&budget)?)?
            .contains(point)
        {
            trace("click-outside-card");
            return None;
        }
        let frame_still = self.app.node("AXFocusedWindow", &budget)?;
        if frame_still != panel
            || budget.still_foreground().is_none()
            || !self.history.claim(frame.id)
        {
            return None;
        }
        clicks.claim();
        trace("unique-hit");
        let hit = Hit {
            name: label.name,
            size: label.size,
            chat: chat.to_owned(),
            minute,
            window: frame.id,
            permit: Rc::new(Cell::new(false)),
        };
        self.active = Some(Active {
            panel,
            bubble,
            main: source,
            hit: hit.clone(),
        });
        Some(hit)
    }

    fn verified_panel(&self, hit: &Hit, budget: &Budget) -> Option<Ax> {
        let active = self.active.as_ref()?;
        if !self.clicks.as_ref()?.uninterrupted()
            || !Rc::ptr_eq(&hit.permit, &active.hit.permit)
            || hit.permit.get()
            || hit.window != active.hit.window
            || hit.name != active.hit.name
            || hit.size != active.hit.size
            || hit.minute != active.hit.minute
            || hit.chat != active.hit.chat
        {
            return None;
        }
        let frames = windows(self.process, budget)?;
        let (focus, frame) = self.read_focus(budget, &frames)?;
        let list = self.app.nodes("AXWindows", WINDOW_LIMIT, budget)?;
        if focus != active.panel
            || frame.id != hit.window
            || list.iter().filter(|window| **window == focus).count() != 1
            || !source_is_bound(&active.main, &hit.chat, &list, &frames, budget)
        {
            return None;
        }
        let label = receive_panel(&focus, budget)?;
        if label.name != hit.name
            || label.size != hit.size
            || unique_visible_card(&active.main, &label, budget)?
                != (active.bubble.clone(), hit.minute)
            || self.app.node("AXFocusedWindow", budget)? != focus
        {
            return None;
        }
        budget.still_foreground()?;
        Some(focus)
    }
}

/// A main-thread observer restricted to the foreground conversation.
pub struct Observer {
    _main_thread: MainThreadMarker,
    requirement: Requirement,
    session: Option<Session>,
    rejected: Option<Running>,
}

impl Observer {
    pub fn new() -> Result<Self> {
        let main_thread = MainThreadMarker::new()
            .ok_or_else(|| anyhow::anyhow!("the WeChat observer requires the main thread"))?;
        Ok(Self {
            _main_thread: main_thread,
            requirement: Requirement::new()?,
            session: None,
            rejected: None,
        })
    }

    /// Only collect file labels below a timestamp in a stable foreground chat.
    /// Never open, scroll, log, or persist other messages or the compose field.
    pub fn visible_cards(&self) -> Vec<VisibleCard> {
        objc2::rc::autoreleasepool(|_| {
            self.session
                .as_ref()
                .and_then(|s| visible_cards(s, &Budget::new(s.process)))
                .unwrap_or_default()
        })
    }

    fn interrupt(&mut self) {
        if let Some(session) = &mut self.session {
            session.interrupt();
        }
    }

    /// Consume a local preview at most once, on the frame it was seen.
    pub fn take_preview(&mut self) -> Option<(VisibleCard, String)> {
        self.session.as_mut()?.preview.take()
    }

    /// Drop the process-specific click tap and any incomplete transition
    /// while the host is busy. Already-seen window IDs stay ineligible.
    pub fn suspend(&mut self) {
        self.interrupt();
    }

    /// Sample the foreground UI. Call about every 180–250 ms from the UI thread.
    pub fn poll(&mut self) -> Result<Option<Hit>> {
        objc2::rc::autoreleasepool(|_| self.poll_in_pool())
    }

    fn poll_in_pool(&mut self) -> Result<Option<Hit>> {
        if !trusted() {
            self.interrupt();
            return Ok(None);
        }
        let Some(process) = only_front_running() else {
            trace("no-front");
            self.interrupt();
            return Ok(None);
        };
        if self
            .session
            .as_ref()
            .is_none_or(|session| session.process != process)
        {
            self.session = None;
            if self.rejected == Some(process) {
                return Ok(None);
            }
            if let Err(error) = self.requirement.verify(process) {
                self.rejected = Some(process);
                return Err(error);
            }
            if only_front_running() != Some(process) {
                return Ok(None);
            }
            self.session = Some(Session::new(process)?);
        }
        let Some(session) = self.session.as_mut() else {
            return Ok(None);
        };
        // A completed request is never a basis for another click. Start over
        // with a fresh foreground baseline, keeping all known window IDs.
        if session.active.is_some() {
            session.interrupt();
        }
        if let Some(monitor) = &session.clicks {
            if !monitor.ready() {
                session.interrupt();
                anyhow::bail!("微信点击检查已暂停，请重新核对辅助功能权限");
            }
            monitor.expire();
        }
        let hit = session.poll();
        if session.source.is_some() && session.clicks.is_none() {
            match click::Monitor::new(process) {
                Ok(monitor) => session.clicks = Some(monitor),
                Err(error) => {
                    session.interrupt();
                    return Err(error);
                }
            }
        }
        Ok(hit)
    }

    /// Check that this observer's outstanding hit still belongs to the focused
    /// WeChat receive panel. Does not activate or modify any window.
    pub fn still_focused(&self, hit: &Hit) -> bool {
        objc2::rc::autoreleasepool(|_| self.still_focused_in_pool(hit))
    }

    fn still_focused_in_pool(&self, hit: &Hit) -> bool {
        trusted()
            && self.session.as_ref().is_some_and(|session| {
                session
                    .verified_panel(hit, &Budget::new(session.process))
                    .is_some()
            })
    }

    /// Close the exact received panel after the caller has verified restoration.
    /// A successful return means Accessibility acknowledged its close action.
    pub fn dismiss_verified(&self, hit: &Hit) -> Result<()> {
        objc2::rc::autoreleasepool(|_| self.dismiss_verified_in_pool(hit))
    }

    fn dismiss_verified_in_pool(&self, hit: &Hit) -> Result<()> {
        ensure!(trusted(), "Accessibility permission is required");
        let session = self
            .session
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("no active WeChat detection"))?;
        ensure!(
            only_front_running() == Some(session.process),
            "the matched WeChat instance is no longer foreground"
        );
        self.requirement.verify(session.process)?;
        let budget = Budget::new(session.process);
        let panel = session
            .verified_panel(hit, &budget)
            .ok_or_else(|| anyhow::anyhow!("the verified receive panel is no longer active"))?;
        let close = close_button(&panel, &budget, session.process.pid).ok_or_else(|| {
            anyhow::anyhow!("the matched receive panel has no unambiguous close button")
        })?;
        ensure!(
            session.app.node("AXFocusedWindow", &budget).as_ref() == Some(&panel)
                && budget.still_foreground().is_some(),
            "the verified receive panel lost focus",
        );
        // Consume before invoking AX. AX can report a delivery error even if the
        // remote window received its action, so do not try the same token twice.
        ensure!(
            !hit.permit.replace(true),
            "the receive panel was already handled"
        );
        close.press_close()
    }
}

impl Layout {
    fn title(&self, budget: &Budget) -> Option<String> {
        budget.still_foreground()?;
        let values = self.header.captions(budget)?;
        let mut labels = values.into_iter().filter(|value| sensible_chat(value));
        let first = labels.next()?;
        labels.all(|label| label == first).then_some(first)
    }
    fn header_matches(&self, expected: &str, budget: &Budget) -> bool {
        self.title(budget).as_deref() == Some(expected)
    }
}

fn chat_layout(window: &Ax, budget: &Budget) -> Option<Layout> {
    let (_, role, _) = window.flags(budget)?;
    if role != "AXWindow" {
        return None;
    }
    let mut work = vec![(window.clone(), 0)];
    let mut remaining = CHAT_NODE_LIMIT;
    let (mut preferred_header, mut alternate_header, mut cards) = (None, None, None);
    while let Some((node, depth)) = work.pop() {
        remaining = remaining.checked_sub(1)?;
        let (id, role, _) = node.flags(budget)?;
        match id.as_str() {
            "current_chat_name_label" => {
                if preferred_header.replace(node).is_some() {
                    return None;
                }
                continue;
            }
            "big_title_line_h_view" if alternate_header.replace(node.clone()).is_some() => {
                return None;
            }
            "chat_message_list" => {
                if cards.replace(node).is_some() {
                    return None;
                }
                continue;
            }
            "session_list" | "chat_input_field" | "chat_bubble_item_view" => continue,
            _ => {}
        }
        if matches!(
            role.as_str(),
            "AXTextArea"
                | "AXTextField"
                | "AXButton"
                | "AXList"
                | "AXStaticText"
                | "AXScrollBar"
                | "AXWebArea",
        ) {
            continue;
        }
        if depth >= 12 {
            continue;
        }
        for child in node.nodes("AXChildren", 36, budget)?.into_iter().rev() {
            work.push((child, depth + 1));
        }
    }
    Some(Layout {
        header: preferred_header.or(alternate_header)?,
        cards: cards?,
    })
}

fn source_is_bound(
    main: &Main,
    chat: &str,
    list: &[Ax],
    frames: &[Window],
    budget: &Budget,
) -> bool {
    list.iter().filter(|window| **window == main.ax).count() == 1
        && main
            .ax
            .rect(budget)
            .and_then(|rect| matching_window(frames, rect))
            .is_some_and(|frame| frame.id == main.cg)
        // WeChat can reuse the same native main window when changing chats.
        // A cached AX node may still answer after leaving the visible tree.
        // Reacquire both controls and require the original live conversation.
        && chat_layout(&main.ax, budget).is_some_and(|current| {
            current.header == main.layout.header
                && current.cards == main.layout.cards
                && current.header_matches(chat, budget)
        })
}

fn visible_clip(main: &Main, budget: &Budget) -> Option<Rect> {
    main.layout
        .cards
        .rect(budget)?
        .intersection(main.ax.rect(budget)?)
}

fn separator(node: &Ax, bubble: &Ax, clip: Rect, budget: &Budget) -> Option<i64> {
    let (id, role, _) = node.flags(budget)?;
    let bounds = node.rect(budget)?;
    if !id.is_empty()
        || role != "AXStaticText"
        || clip.intersection(bounds).is_none()
        || !bounds.above(bubble.rect(budget)?)
    {
        return None;
    }
    clock::minute(&node.captions(budget)?)
}

/// The pinned client exposes file labels in AXTitle. Ignore input fields,
/// sender controls, other messages' values, descriptions and help text.
fn bubble_label(node: &Ax, budget: &Budget) -> Option<Option<Label>> {
    let title = node.text("AXTitle", budget)?;
    if !title.starts_with("文件\n") {
        return Some(None);
    }
    card_label(&[title])
}

fn preview_name(panel: &Ax, budget: &Budget) -> Option<String> {
    if panel.flags(budget)?.1 != "AXWindow" || panel.text("AXTitle", budget)? != "预览" {
        return None;
    }
    let mut name = None;
    let mut buttons = 0;
    for node in panel.nodes("AXChildren", PANEL_CHILD_LIMIT, budget)? {
        let (id, role, _) = node.flags(budget)?;
        if !id.is_empty() {
            return None;
        }
        match role.as_str() {
            "AXStaticText" if name.is_none() => name = Some(node.text("AXValue", budget)?),
            "AXButton" => buttons += 1,
            _ => return None,
        }
    }
    (buttons >= 3).then_some(name)?
}

fn preview_card(main: &Main, point: [f64; 2], budget: &Budget) -> Option<VisibleCard> {
    let clip = visible_clip(main, budget)?;
    let mut matched = None;
    for node in main.layout.cards.nodes("AXChildren", CARD_LIMIT, budget)? {
        let (id, role, _) = node.flags(budget)?;
        if id == "chat_bubble_item_view"
            && role == "AXStaticText"
            && clip
                .intersection(node.rect(budget)?)
                .is_some_and(|r| r.contains(point))
            && matched.replace(node).is_some()
        {
            return None;
        }
    }
    let node = matched?;
    let label = bubble_label(&node, budget)??;
    let (verified, minute) = unique_visible_card(main, &label, budget)?;
    if verified != node || !clip.intersection(node.rect(budget)?)?.contains(point) {
        return None;
    }
    Some(VisibleCard {
        chat: main.title.clone(),
        name: label.name,
        size: label.size,
        minute,
    })
}

fn visible_cards(session: &Session, budget: &Budget) -> Option<Vec<VisibleCard>> {
    let main = session.source.as_ref()?;
    if session.active.is_some() || !trusted() {
        return None;
    }
    let still_here = || {
        budget.still_foreground()?;
        let window = session.app.node("AXFocusedWindow", budget)?;
        if window != main.ax {
            return None;
        }
        let list = session.app.nodes("AXWindows", WINDOW_LIMIT, budget)?;
        let frames = windows(session.process, budget)?;
        source_is_bound(main, &main.title, &list, &frames, budget).then_some(())
    };
    still_here()?;
    let clip = visible_clip(main, budget)?;
    let children = main.layout.cards.nodes("AXChildren", CARD_LIMIT, budget)?;
    let mut labels = Vec::new();
    for pair in children.windows(2) {
        let node = &pair[1];
        let (id, role, _) = node.flags(budget)?;
        if id != "chat_bubble_item_view"
            || role != "AXStaticText"
            || clip.intersection(node.rect(budget)?).is_none()
        {
            continue;
        }
        // Only examine the immediately adjacent group label, never walk
        // backwards through messages or infer times for a sequence of cards.
        let Some(minute) = separator(&pair[0], node, clip, budget) else {
            continue;
        };
        budget.still_foreground()?;
        let Some(file) = bubble_label(node, budget)? else {
            continue;
        };
        labels.push(VisibleCard {
            chat: main.title.clone(),
            name: file.name,
            size: file.size,
            minute,
        });
    }
    // Scrolling or switching tabs can replace the nodes during the AX reads.
    if labels.is_empty()
        || !clip.near(visible_clip(main, budget)?)
        || main.layout.cards.nodes("AXChildren", CARD_LIMIT, budget)? != children
    {
        return None;
    }
    still_here()?;
    Some(labels)
}

fn unique_visible_card(main: &Main, label: &Label, budget: &Budget) -> Option<(Ax, i64)> {
    let clip = visible_clip(main, budget)?;
    let children = main.layout.cards.nodes("AXChildren", CARD_LIMIT, budget)?;
    let mut selected = None;
    let matches = children.iter().enumerate().map(|(i, node)| {
        let (id, role, _) = node.flags(budget)?;
        if id != "chat_bubble_item_view"
            || role != "AXStaticText"
            || clip.intersection(node.rect(budget)?).is_none()
        {
            return Some(false);
        }
        // At click time also veto a second matching card without a timestamp.
        budget.still_foreground()?;
        let matched = bubble_label(node, budget)?.as_ref() == Some(label);
        if matched {
            selected = Some((
                node.clone(),
                separator(&children[i.checked_sub(1)?], node, clip, budget)?,
            ));
        }
        Some(matched)
    });
    if !unique_card(matches)
        || main.layout.cards.nodes("AXChildren", CARD_LIMIT, budget)? != children
        || !clip.near(visible_clip(main, budget)?)
    {
        return None;
    }
    selected
}

fn receive_panel(panel: &Ax, budget: &Budget) -> Option<Label> {
    budget.still_foreground()?;
    let (_, role, _) = panel.flags(budget)?;
    if role != "AXWindow" {
        return None;
    }
    let children = panel.nodes("AXChildren", PANEL_CHILD_LIMIT, budget)?;
    if children.is_empty() {
        return None;
    }
    let mut labels = Vec::new();
    let mut receive = 0;
    for node in children {
        let (id, role, subrole) = node.flags(budget)?;
        if matches!(
            id.as_str(),
            "chat_message_list" | "session_list" | "chat_input_field" | "chat_bubble_item_view"
        ) {
            return None;
        }
        if role == "AXButton"
            && !matches!(
                subrole.as_str(),
                "AXCloseButton" | "AXMinimizeButton" | "AXZoomButton" | "AXFullScreenButton"
            )
        {
            let captions = node.captions(budget)?;
            if captions.iter().any(|text| receive_label(text)) {
                receive += 1;
            }
        } else if matches!(role.as_str(), "AXStaticText" | "AXGroup" | "AXUnknown") {
            labels.extend(node.captions(budget)?);
        }
    }
    let unique = panel_label(&labels, receive == 1);
    if unique.is_none() && std::env::var_os("MODLEAF_TRACE").is_some() {
        eprintln!("[wx] control={} labels={}", receive, labels.len());
    }
    unique
}

fn close_button(panel: &Ax, budget: &Budget, pid: i32) -> Option<Ax> {
    let candidate = if let Some(close) = panel.node("AXCloseButton", budget) {
        close
    } else {
        let mut close = None;
        for node in panel.nodes("AXChildren", PANEL_CHILD_LIMIT, budget)? {
            let (_, role, subrole) = node.flags(budget)?;
            if role == "AXButton" && subrole == "AXCloseButton" && close.replace(node).is_some() {
                return None;
            }
        }
        close?
    };
    let (_, role, subrole) = candidate.flags(budget)?;
    (role == "AXButton"
        && subrole == "AXCloseButton"
        && candidate.pid(budget) == Some(pid)
        && candidate.enabled(budget))
    .then_some(candidate)
}
