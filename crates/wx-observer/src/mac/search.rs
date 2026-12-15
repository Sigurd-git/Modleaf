//! Short-lived, local-only search. Only the dedicated WeChat history
//! window receives filenames. No input field in a conversation is used.
mod finder;
mod panel;

use super::native::{
    Ax, Budget, Requirement, Running,
    interaction::{Input, idle, running},
    trusted,
};
use super::trace;
use crate::VisibleCard;
use anyhow::{Context, Result, ensure};
use objc2_app_kit::{NSApplicationActivationOptions, NSRunningApplication, NSWorkspace};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const HISTORY: &str = "搜索聊天记录";
const NEUTRAL: &str = "pdf";
const INTERRUPTED: &str = "检测到操作或窗口变化，已暂停核对";
const LAYOUT: &str = "无法核实微信搜索窗口，请保留微信主窗口并关闭额外窗口后重试";

fn activity() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Interrupted,
        "检测到键鼠操作，已停止操作微信",
    )
}

fn only(mut nodes: impl Iterator<Item = Ax>) -> Option<Ax> {
    let first = nodes.next()?;
    nodes.next().is_none().then_some(first)
}

fn children(node: &Ax, limit: usize, b: &Budget) -> Result<Vec<Ax>> {
    node.nodes("AXChildren", limit, b).context(LAYOUT)
}

fn front(app: &Ax, b: &Budget) -> bool {
    app.boolean("AXFrontmost", b) == Some(true)
}

fn windows(app: &Ax, b: &Budget) -> Result<Vec<Ax>> {
    app.nodes("AXWindows", 48, b).context(LAYOUT)
}

fn focused(app: &Ax, window: &Ax, b: &Budget) -> bool {
    front(app, b) && app.node("AXFocusedWindow", b).as_ref() == Some(window)
}

fn single_main(w: &Ax, b: &Budget) -> bool {
    w.flags(b).is_some_and(|(_, r, _)| r == "AXWindow")
        && w.boolean("AXMinimized", b) == Some(false)
        && w.boolean("AXFullScreen", b) != Some(true)
        && w.nodes("AXSheets", 1, b).is_some_and(|v| v.is_empty())
        && w.nodes("AXChildren", 40, b).is_some_and(|groups| {
            groups.iter().any(|group| {
                group.flags(b).is_some_and(|(_, r, _)| r == "AXGroup")
                    && group.nodes("AXChildren", 30, b).is_some_and(|items| {
                        items.iter().any(|n| {
                            n.flags(b)
                                .is_some_and(|(id, r, _)| id == "tabbar_setting" && r == "AXButton")
                        })
                    })
            })
        })
}

/// Automatic work never brings WeChat forward over a different app.
/// Read-only readiness check. The worker repeats it before touching a window.
pub fn ready(seconds: u64, explicit: bool) -> bool {
    if !trusted() || !idle(seconds) {
        return false;
    }
    let Some(p) = running(false) else {
        return false;
    };
    let Ok(app) = Ax::app(p.pid) else {
        return false;
    };
    let b = Budget::new(p);
    (explicit || front(&app, &b))
        && windows(&app, &b).is_ok_and(|w| w.len() == 1 && single_main(&w[0], &b))
}

/// Kept on a single worker with an autorelease pool. A user gesture or
/// changed foreground owner permanently invalidates this search session.
pub struct Lookup<'a> {
    process: Running,
    app: Ax,
    finder: Ax,
    finder_process: Running,
    finder_instance: objc2::rc::Retained<objc2_app_kit::NSRunningApplication>,
    main: Ax,
    previous: Option<(Ax, objc2::rc::Retained<NSRunningApplication>)>,
    popup: Option<(Ax, Ax)>,
    panel: Option<(Ax, Ax, String)>,
    menu: Option<Ax>,
    input: Input,
    live: &'a dyn Fn() -> bool,
}

impl<'a> Lookup<'a> {
    pub fn begin(seconds: u64, explicit: bool, live: &'a dyn Fn() -> bool) -> Result<Self> {
        ensure!(
            live() && ready(seconds, explicit),
            "请让电脑空闲，并保持微信主窗口可用"
        );
        let input = Input::capture().context(INTERRUPTED)?;
        // Close the gap between the preliminary check and capturing counters.
        ensure!(idle(seconds) && input.quiet(), activity());
        let process = running(false).context(LAYOUT)?;
        let finder_process = running(true).context("访达不可用，已暂停核对")?;
        let app = Ax::app(process.pid)?;
        let finder = Ax::app(finder_process.pid)?;
        let finder_instance =
            objc2_app_kit::NSRunningApplication::runningApplicationWithProcessIdentifier(
                finder_process.pid,
            )
            .context(INTERRUPTED)?;
        Requirement::new()?
            .verify(process)
            .context("当前微信版本或签名未通过验证")?;
        Requirement::finder(finder_process.pid).context("访达签名未通过验证")?;
        let b = Budget::new(process);
        let main = only(windows(&app, &b)?.into_iter())
            .filter(|w| single_main(w, &b))
            .context(LAYOUT)?;
        let previous = if front(&app, &b) {
            None
        } else {
            ensure!(explicit, INTERRUPTED);
            let prev = NSWorkspace::sharedWorkspace()
                .frontmostApplication()
                .context(INTERRUPTED)?;
            let id = prev.bundleIdentifier().context(INTERRUPTED)?.to_string();
            ensure!(
                !matches!(
                    id.as_str(),
                    "com.apple.loginwindow"
                        | "com.apple.SecurityAgent"
                        | "com.apple.CoreServicesUIAgent"
                        | "com.apple.systempreferences"
                ),
                INTERRUPTED
            );
            let ax = Ax::app(prev.processIdentifier())?;
            ensure!(front(&ax, &b), INTERRUPTED);
            Some((ax, prev))
        };
        let mut s = Self {
            process,
            app,
            finder,
            finder_process,
            finder_instance,
            main,
            previous,
            popup: None,
            panel: None,
            menu: None,
            input,
            live,
        };
        s.guard()?;
        if s.previous.is_some() {
            trace("lookup:enter-wechat");
            ensure!(s.app.activate(), "微信没有到达前台，请切到微信后重试");
            s.delay(390)?;
        }
        ensure!(focused(&s.app, &s.main, &s.budget()), INTERRUPTED);
        s.open_history()?;
        Ok(s)
    }

    fn budget(&self) -> Budget {
        Budget::new(self.process)
    }

    fn intact(&self) -> bool {
        self.input.quiet()
            && trusted()
            && running(false) == Some(self.process)
            && !self.finder_instance.isTerminated()
            && running(true) == Some(self.finder_process)
    }

    fn guard(&self) -> Result<()> {
        ensure!(self.input.quiet(), activity());
        ensure!(self.intact() && (self.live)(), INTERRUPTED);
        Ok(())
    }

    fn delay(&self, millis: u64) -> Result<()> {
        let end = Instant::now() + Duration::from_millis(millis);
        while let Some(d) = end.checked_duration_since(Instant::now()) {
            if !self.input.quiet() {
                trace("lookup:physical-activity");
                return Err(activity().into());
            }
            std::thread::sleep(d.min(Duration::from_millis(34)));
        }
        self.guard()
    }

    pub fn check(
        &mut self,
        name: &str,
        path: &Path,
        matches: impl Fn(&VisibleCard) -> bool,
    ) -> Result<Option<(VisibleCard, PathBuf)>> {
        ensure!(
            path.is_absolute() && !name.is_empty() && !name.chars().any(char::is_control),
            "无效的附件名"
        );
        self.guard()?;
        let disk = path
            .file_name()
            .and_then(|v| v.to_str())
            .context("无效的原件名")?;
        let Some((bubble, card)) = self.find_card(name, disk, &matches)? else {
            return Ok(None);
        };
        let selected = self.reveal(&bubble, &card, path)?;
        self.guard()?;
        Ok(selected.map(|p| (card, p)))
    }

    fn cleanup(&mut self) {
        // Never dismiss a pre-existing window or take control back from
        // someone using the keyboard, mouse or trackpad.
        if !self.intact() {
            trace("lookup:handed-off");
            return;
        }
        trace("lookup:cleanup");
        self.input.restore();
        if !front(&self.app, &self.budget()) {
            return;
        }
        if let Some(menu) = self.menu.take() {
            if !self.owns_menu(&menu) {
                return;
            }
            self.input.escape(self.process.pid);
            std::thread::sleep(Duration::from_millis(160));
        }
        if !self.intact() {
            return;
        }
        if let Some((win, field, value)) = &self.panel {
            let b = self.budget();
            if !self.owns_panel(win, field, value, &b) {
                return;
            }
            let Some(close) = win.node("AXCloseButton", &b) else {
                return;
            };
            if close
                .flags(&b)
                .is_some_and(|(_, r, s)| r == "AXButton" && s == "AXCloseButton")
                && close.enabled(&b)
                && self.intact()
            {
                trace("lookup:close-panel");
                close.action("AXPress");
                std::thread::sleep(Duration::from_millis(220));
            }
        }
        if let Some((popup, field)) = &self.popup {
            let b = self.budget();
            if !self.intact() || !self.owns_popup(popup, field, &b) {
                return;
            }
            let Some(v) = field.text("AXValue", &b) else {
                return;
            };
            if !v.is_empty() && (v != NEUTRAL || !field.set_query("")) {
                return;
            }
            std::thread::sleep(Duration::from_millis(120));
            let b = self.budget();
            if self.intact()
                && self.owns_popup(popup, field, &b)
                && field.text("AXValue", &b).as_deref() == Some("")
            {
                self.input.escape(self.process.pid);
                std::thread::sleep(Duration::from_millis(170));
            }
        }
        let Some((prev, process)) = &self.previous else {
            trace("lookup:already-in-wechat");
            return;
        };
        // WeChat can briefly report the closing panel as AXFocusedWindow.
        // A single transient read must not leave a manual visit in front.
        for _ in 0..19 {
            if !self.intact() || process.isTerminated() {
                trace("lookup:ownership-changed");
                return;
            }
            // Closing the panel can briefly drop AXFrontmost even when
            // WeChat remains the active process. Wait passively for the
            // single original main window. Never activate over another app.
            let b = self.budget();
            if focused(&self.app, &self.main, &b)
                && windows(&self.app, &b).is_ok_and(|w| w == [self.main.clone()])
                && self.input.quiet()
            {
                trace("lookup:restore-focus");
                process.activateWithOptions(NSApplicationActivationOptions::empty());
                std::thread::sleep(Duration::from_millis(240));
                let b = self.budget();
                if !front(prev, &b)
                    && self.intact()
                    && focused(&self.app, &self.main, &b)
                    && windows(&self.app, &b).is_ok_and(|w| w == [self.main.clone()])
                    && !process.isTerminated()
                    && self.input.quiet()
                {
                    trace("lookup:restore-focus-ax");
                    prev.activate();
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(90));
        }
        trace("lookup:focus-not-restored");
    }
}

impl Drop for Lookup<'_> {
    fn drop(&mut self) {
        self.cleanup()
    }
}
