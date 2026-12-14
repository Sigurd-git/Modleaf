use super::*;
use std::{cell::RefCell, rc::Rc};

/// The macOS run loop runs even when the renderer has no visible window. Timer
/// callbacks hold only a weak handle and never re-enter an in-progress frame.
pub(super) struct MacDesktop {
    app: Rc<RefCell<Desktop>>,
    timer: Option<modleaf_platform::MainTimer>,
    period: Option<Duration>,
}
impl MacDesktop {
    pub fn new(app: Desktop) -> Self {
        Self {
            app: Rc::new(RefCell::new(app)),
            timer: None,
            period: None,
        }
    }
    fn arm(&mut self, ctx: &egui::Context, period: Option<Duration>) {
        if self.period == period {
            return;
        }
        self.timer = None;
        self.period = period;
        let Some(period) = period else { return };
        let weak = Rc::downgrade(&self.app);
        let ctx = ctx.clone();
        match modleaf_platform::MainTimer::new(period, move || {
            if let Some(app) = weak.upgrade()
                && let Ok(mut app) = app.try_borrow_mut()
            {
                // Redraw events may stop while the window is minimized. Drain
                // completed jobs here too, so they cannot block later work.
                if app.job.is_some() || app.reader.is_some() {
                    app.receive(&ctx);
                }
                app.tick_watch(&ctx);
                if app
                    .housekeeping
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(19))
                {
                    app.maintain(&ctx);
                }
            }
        }) {
            Ok(handle) => self.timer = Some(handle),
            Err(e) => {
                self.app.borrow_mut().error(e);
            }
        }
    }
}
impl eframe::App for MacDesktop {
    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        let period = {
            let Ok(mut app) = self.app.try_borrow_mut() else {
                return;
            };
            if self.timer.is_none() && app.watcher.is_some() {
                app.tick_watch(ctx);
                ctx.request_repaint_after(Duration::from_millis(180));
            }
            app.update(ctx, frame);
            if app.watcher.is_some() {
                Some(Duration::from_millis(180))
            } else if app.settings.profiles.iter().any(|p| p.policy.scheduled) {
                Some(Duration::from_secs(20))
            } else {
                None
            }
        };
        self.arm(ctx, period);
    }
}
