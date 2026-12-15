//! Native window for the plugin host. Long operations run off the UI thread.
mod feedback;
#[cfg(target_os = "macos")]
mod heartbeat;
mod jobs;
use feedback::{Fix, HistoryFilter};
mod library;
mod locations;
mod plans;
mod preview;
mod thumbnails;
mod tools;
mod ui;
mod wechat;
use crate::watcher::Watcher;
use anyhow::{Context as _, Result, ensure};
use eframe::egui::{self, Align, Frame, Label, Margin, RichText, ScrollArea, TextEdit, Ui, vec2};
use jobs::{Job, OperationKind, Outcome};
use leaf_archive::*;
use library::Library;
use locations::ConnectionForm;
use modleaf_runtime::{Installed, Runtime};
use preview::Preview;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};
use tools::Workshop;
use ui::*;
use wechat::Pairing;
use zeroize::Zeroizing;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Page {
    Hub,
    Develop,
    Library,
    Plans,
    WeChat,
    Locations,
    History,
}
impl Page {
    fn label(self) -> &'static str {
        match self {
            Self::Hub => "插件中心",
            Self::Develop => "开发工具",
            Self::Library => "归档文件",
            Self::Plans => "备份计划",
            Self::WeChat => "微信取回",
            Self::Locations => "存储位置",
            Self::History => "活动记录",
        }
    }
}
enum Dialog {
    Trust {
        manifest: modleaf_sdk::Manifest,
        hash: String,
        source: PathBuf,
        binary: PathBuf,
    },
    Remove(String),
    Release {
        items: Vec<Record>,
        external: Option<PathBuf>,
        agree: bool,
    },
    Binding(Pairing),
    Preview(Preview),
    Close,
    Location,
    Secret,
    Confirm(locations::Confirm),
}
#[derive(Clone)]
struct Event {
    when: String,
    page: Page,
    location: Option<String>,
    target: Option<String>,
    fix: Option<Fix>,
    message: String,
    warning: bool,
}
struct Desktop {
    state: State,
    settings: Settings,
    logo: egui::TextureHandle,
    page: Page,
    plugins: Vec<Installed>,
    workshop: Workshop,
    storage: ConnectionForm,
    policy: Policy,
    library: Library,
    job: Option<Job>,
    reader: Option<Job>,
    updates: Option<mpsc::Receiver<library::Update>>,
    events: VecDeque<Event>,
    show_event: bool,
    event_since: Instant,
    event_origin: Option<(Page, Option<String>)>,
    copied_at: Option<Instant>,
    history: HistoryFilter,
    connections: BTreeMap<String, locations::Check>,
    drafts: BTreeMap<String, (Policy, Policy)>,
    top_next: bool,
    interrupted: Option<Dialog>,
    dialog: Option<Dialog>,
    watcher: Option<Watcher>,
    watch_notice: String,
    cards: Option<WeChatIndex>,
    cards_dirty: bool,
    card_scope: String,
    transient: BTreeMap<String, Zeroizing<String>>,
    attempt_cache: Option<(String, Option<i64>)>,
    housekeeping: Option<Instant>,
    last_attempt: BTreeMap<String, Instant>,
    last_trim: BTreeMap<String, Instant>,
    dirty: bool,
    closing: bool,
    selected_source: Option<Source>,
}
pub fn run(state: State) -> Result<()> {
    let icon = egui::IconData {
        width: 128,
        height: 128,
        rgba: modleaf_package::icon_rgba(128),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Modleaf")
            .with_app_id("com.sigurdgit.Modleaf")
            .with_inner_size([1080., 745.])
            .with_min_inner_size([900., 615.])
            .with_icon(icon),
        ..Default::default()
    };
    eframe::run_native(
        "Modleaf",
        options,
        Box::new(move |cc| {
            theme(&cc.egui_ctx);
            let app = Desktop::new(state, &cc.egui_ctx);
            #[cfg(target_os = "macos")]
            let app = heartbeat::MacDesktop::new(app);
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| anyhow::anyhow!("Modleaf 无法打开窗口，{e}"))
}
impl Desktop {
    fn new(state: State, ctx: &egui::Context) -> Self {
        let logo = ctx.load_texture(
            "modleaf",
            egui::ColorImage::from_rgba_unmultiplied([128, 128], &modleaf_package::icon_rgba(128)),
            egui::TextureOptions::LINEAR,
        );
        let mut app = Self {
            state,
            settings: Settings::default(),
            logo,
            page: Page::Hub,
            plugins: vec![],
            workshop: Workshop::default(),
            storage: ConnectionForm::default(),
            policy: Policy::default(),
            library: Library::default(),
            job: None,
            reader: None,
            updates: None,
            events: VecDeque::new(),
            show_event: false,
            event_since: Instant::now(),
            event_origin: None,
            copied_at: None,
            history: Default::default(),
            connections: Default::default(),
            drafts: Default::default(),
            top_next: true,
            interrupted: None,
            dialog: None,
            watcher: None,
            watch_notice: String::new(),
            cards: None,
            cards_dirty: false,
            card_scope: String::new(),
            transient: BTreeMap::new(),
            attempt_cache: None,
            housekeeping: None,
            last_attempt: BTreeMap::new(),
            last_trim: BTreeMap::new(),
            dirty: true,
            closing: false,
            selected_source: None,
        };
        app.reload();
        app
    }
    fn report(&mut self, warning: bool, text: impl Into<String>) {
        let raw = text.into();
        let (message, fix) = if warning {
            feedback::describe(&raw)
        } else {
            (raw, None)
        };
        self.notify(warning, message, fix);
    }
    // A background job or a button on a different card can act on an
    // unselected location. Only these two pages inherently target selection.
    fn default_origin(&self) -> (Page, Option<String>) {
        let target = match self.page {
            Page::Library | Page::Plans => self.settings.selected.clone(),
            _ => None,
        };
        (self.page, target)
    }
    fn report_for(&mut self, p: &Profile, warning: bool, message: impl Into<String>) {
        self.record(
            self.page,
            Some(p.target.clone()),
            Some(p.label.clone()),
            warning,
            message.into(),
            None,
        );
    }

    fn notify(&mut self, warning: bool, message: String, fix: Option<Fix>) {
        let (page, target) = self
            .event_origin
            .clone()
            .unwrap_or_else(|| self.default_origin());
        let location = target.as_ref().and_then(|t| {
            self.settings
                .profiles
                .iter()
                .find(|p| &p.target == t)
                .map(|p| p.label.clone())
        });
        self.record(page, target, location, warning, message, fix);
    }

    fn record(
        &mut self,
        page: Page,
        target: Option<String>,
        location: Option<String>,
        warning: bool,
        message: String,
        fix: Option<Fix>,
    ) {
        if warning
            && matches!(
                fix,
                Some(Fix::Address | Fix::Login | Fix::Network | Fix::Retry)
            )
            && let Some(ref id) = target
        {
            self.connections.remove(id);
        }
        self.events.push_front(Event {
            when: chrono::Local::now().format("%H:%M:%S").to_string(),
            message,
            warning,
            page,
            target,
            location,
            fix,
        });
        self.events.truncate(100);
        self.event_since = Instant::now();
        self.show_event = self.page != Page::History;
    }
    fn error(&mut self, e: anyhow::Error) {
        self.report(true, format!("{e:#}"))
    }
    fn selected(&self) -> Option<&Profile> {
        self.settings.selected(None).ok()
    }
    fn reload(&mut self) -> bool {
        self.attempt_cache = None;
        self.cards_dirty = true;
        self.cards = None;
        let settings_ok = match self.state.settings() {
            Ok(cfg) => {
                self.apply(cfg);
                true
            }
            Err(e) => {
                self.watcher = None;
                self.settings = Settings::default();
                self.transient.clear();
                self.library = Library::default();
                self.error(e);
                false
            }
        };
        self.refresh_plugins() && settings_ok
    }
    fn refresh_plugins(&mut self) -> bool {
        match Runtime::new(&self.state.data).list() {
            Ok(items) => {
                self.plugins = items;
                true
            }
            Err(e) => {
                self.plugins.clear();
                self.error(e);
                false
            }
        }
    }
    fn apply(&mut self, cfg: Settings) {
        if self.settings.selected != cfg.selected || self.settings.roots != cfg.roots {
            self.library = Library::default();
        }
        if self.settings.selected != cfg.selected
            || self.selected().map(|p| &p.policy) != cfg.selected(None).ok().map(|p| &p.policy)
        {
            if self.settings.selected != cfg.selected
                && let Some(old) = self.selected().cloned()
                && old.policy != self.policy
            {
                self.drafts
                    .insert(old.target, (old.policy, self.policy.clone()));
            }
            let mut resume = false;
            self.policy = if let Ok(p) = cfg.selected(None) {
                if let Some((base, draft)) = self.drafts.remove(&p.target)
                    && base == p.policy
                {
                    resume = true;
                    draft
                } else {
                    p.policy.clone()
                }
            } else {
                Policy::default()
            };
            if resume {
                self.report(false, "已恢复这个位置尚未保存的备份设置");
            }
        }
        self.drafts
            .retain(|id, _| cfg.profiles.iter().any(|p| p.target == *id));
        self.connections.retain(|id, _| {
            cfg.profiles.iter().any(|p| p.target == *id)
                && cfg.remembered.contains(id) == self.settings.remembered.contains(id)
        });
        if self.settings.disabled != cfg.disabled {
            self.library.scan = None;
        }
        self.transient
            .retain(|key, _| cfg.profiles.iter().any(|p| p.target == *key));
        if self.settings.profiles != cfg.profiles
            || self.settings.roots != cfg.roots
            || self.settings.disabled.contains(&Source::Wechat)
                != cfg.disabled.contains(&Source::Wechat)
        {
            self.cards_dirty = true;
            self.cards = None;
        }
        self.card_scope.clear();
        self.settings = cfg;
        self.dirty = true;
        self.restart_watch();
    }
    fn save(&mut self, s: Settings) -> bool {
        match self.state.save_checked(Some(&self.settings), &s) {
            Ok(()) => {
                self.apply(s);
                true
            }
            Err(e) => {
                self.error(e);
                false
            }
        }
    }
    fn busy(&self) -> bool {
        self.reader.is_some()
            || self.job.is_some()
            || self.watcher.as_ref().and_then(Watcher::progress).is_some()
    }
    fn navigate(&mut self, page: Page) {
        if page != Page::Library {
            self.library.thumbnails.pause();
        }
        self.page = page;
        self.top_next = true;
        self.selected_source = None;
        if page == Page::History {
            self.show_event = false;
            self.history = Default::default();
        }
    }
    fn manage_source(&mut self, src: Source) {
        self.navigate(Page::Hub);
        self.workshop.local_tab = false;
        self.selected_source = Some(src);
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("rail")
            .exact_width(195.)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(RAIL)
                    .inner_margin(Margin::symmetric(13, 16)),
            )
            .show(ctx, |ui| {
                if self.dialog.is_some() || self.closing {
                    ui.disable();
                }
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), vec2(42., 42.)));
                    ui.label(RichText::new("Modleaf").size(21.).strong().color(INK));
                });
                ui.add_space(12.);
                for (name, pages) in [
                    ("工作区", &[Page::Hub, Page::Develop][..]),
                    (
                        "归档",
                        &[Page::Library, Page::Plans, Page::WeChat, Page::Locations][..],
                    ),
                    ("运行", &[Page::History][..]),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_space(7.);
                        ui.label(RichText::new(name).size(12.5).color(SOFT).strong());
                    });
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.;
                        for page in pages {
                            if nav(ui, *page, self.page == *page) {
                                self.navigate(*page);
                            }
                        }
                    });
                    ui.add_space(8.);
                }
                ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.add_space(4.);
                        ui.label(caption(concat!("v", env!("CARGO_PKG_VERSION"))));
                        right(ui, |ui| {
                            if ui
                                .add_enabled(!self.busy(), egui::Button::new("刷新").frame(false))
                                .on_hover_text("重新读取本机设置与插件   ⌘R")
                                .clicked()
                            {
                                self.refresh();
                            }
                        })
                    });
                    ui.separator();
                    let (info, colour) = if self.watcher.is_some() {
                        ("微信取回已开启", LEAF)
                    } else if self.settings.recall_enabled {
                        ("微信取回已暂停", WARN)
                    } else {
                        ("微信取回已关闭", SOFT)
                    };
                    ui.horizontal(|ui| {
                        ui.add_space(2.);
                        let (r, _) = ui.allocate_exact_size(vec2(8., 10.), egui::Sense::hover());
                        ui.painter().circle_filled(
                            r.center(),
                            3.5,
                            if self.watcher.is_some() {
                                BRIGHT
                            } else {
                                colour
                            },
                        );
                        if ui
                            .add(
                                egui::Button::new(RichText::new(info).size(13.).color(colour))
                                    .frame(false),
                            )
                            .clicked()
                        {
                            self.navigate(Page::WeChat);
                        }
                    });
                });
            });
    }
    fn refresh(&mut self) {
        if self.busy() {
            return;
        }
        if self.reload() {
            self.report(false, "已刷新本机设置和插件");
        }
    }
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.dialog.is_some() || self.closing {
            return;
        }
        use egui::Key::*;
        for (key, page) in [
            (Num1, Page::Hub),
            (Num2, Page::Develop),
            (Num3, Page::Library),
            (Num4, Page::Plans),
            (Num5, Page::WeChat),
            (Num6, Page::Locations),
            (Num7, Page::History),
        ] {
            if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, key)) {
                self.navigate(page);
            }
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, R)) {
            self.refresh();
        }
        if ctx.input(|i| i.key_pressed(Escape)) && !ctx.wants_keyboard_input() {
            if self.selected_source.is_some() {
                self.navigate(Page::Hub);
            } else {
                self.show_event = false;
            }
        }
    }
    fn bottom(&mut self, ctx: &egui::Context) {
        let visible = self.reader.as_ref().or(self.job.as_ref());
        let progress = visible
            .map(Job::progress)
            .or_else(|| self.watcher.as_ref().and_then(Watcher::progress));
        if self.show_event
            && let Some(event) = self.events.front()
            && !event.warning
        {
            let timeout = Duration::from_secs(6);
            if self.event_since.elapsed() >= timeout {
                self.show_event = false;
            } else {
                ctx.request_repaint_after(timeout.saturating_sub(self.event_since.elapsed()));
            }
        }
        if self
            .copied_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
        {
            ctx.request_repaint_after(Duration::from_secs(2));
            egui::TopBottomPanel::bottom("copy").show(ctx, |ui| {
                ui.label(RichText::new("已复制到剪贴板").color(LEAF));
            });
        }
        if progress.is_none()
            && (!self.show_event || self.events.is_empty() || self.page == Page::History)
        {
            return;
        }
        let mut history = false;
        egui::TopBottomPanel::bottom("activity")
            .frame(
                Frame::new()
                    .fill(WHITE)
                    .inner_margin(Margin::symmetric(24, 10)),
            )
            .show(ctx, |ui| {
                if self.dialog.is_some() || self.closing {
                    ui.disable();
                }
                if let Some(p) = progress {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        if self.closing {
                            ui.label("正在安全停止，完成后退出…");
                        } else if visible.is_some_and(|job| job.task.cancelled()) {
                            ui.label("正在取消…");
                        }
                        let phase = if p.phase.is_empty() {
                            "处理中"
                        } else {
                            &p.phase
                        };
                        let info = if p.bytes > 0 {
                            format!("{} / {}", human(p.done), human(p.bytes))
                        } else if p.total > 0 {
                            format!("{} / {}", p.index, p.total)
                        } else {
                            String::new()
                        };
                        ui.label(RichText::new(phase).color(LEAF));
                        ui.label(caption(info));
                        ui.add_sized(
                            [ui.available_width() - 92., 24.],
                            Label::new(caption(p.item)).truncate().halign(Align::Min),
                        );
                        if let Some(j) = visible {
                            if j.cancelable
                                && ui
                                    .add_enabled(!j.task.cancelled(), egui::Button::new("取消"))
                                    .clicked()
                            {
                                j.task.cancel()
                            }
                        } else if ui.button("取消").clicked()
                            && let Some(w) = &self.watcher
                        {
                            w.cancel()
                        }
                    });
                    if p.bytes > 0 {
                        ui.add(
                            egui::ProgressBar::new(p.done as f32 / p.bytes as f32)
                                .desired_height(3.)
                                .fill(BRIGHT),
                        );
                    }
                } else if let Some(event) = self.events.front() {
                    let msg = event.message.clone();
                    let warn = event.warning;
                    ui.horizontal(|ui| {
                        if warn {
                            badge(ui, "需留意", WARN, CREAM);
                        } else {
                            badge(ui, "提示", LEAF, MINT);
                        }
                        left_label(
                            ui,
                            ui.available_width() - 156.,
                            31.,
                            RichText::new(msg.lines().next().unwrap_or_default())
                                .size(14.)
                                .color(if warn { WARN } else { INK }),
                        )
                        .on_hover_text(&msg);
                        right(ui, |ui| {
                            if ui.button("关闭").clicked() {
                                self.show_event = false;
                            }
                            if ui.button("查看记录").clicked() {
                                history = true;
                            }
                        });
                    });
                }
            });
        if history {
            self.navigate(Page::History);
        }
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        self.shortcuts(ctx);
        #[cfg(not(target_os = "macos"))]
        self.tick_watch(ctx);
        if self.closing {
            if !self.busy() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if ctx.input(|i| i.viewport().close_requested()) && self.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !matches!(self.dialog, Some(Dialog::Close)) {
                self.interrupted = self.dialog.take();
                self.dialog = Some(Dialog::Close);
            }
        }
        self.maintain(ctx);
        self.sidebar(ctx);
        self.bottom(ctx);
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(PAPER)
                    .inner_margin(Margin::symmetric(24, 21)),
            )
            .show(ctx, |ui| {
                if self.dialog.is_some() || self.closing {
                    ui.disable();
                }
                let mut scroll =
                    ScrollArea::vertical().id_salt(("page", self.page, self.selected_source));
                if std::mem::take(&mut self.top_next) {
                    scroll = scroll.vertical_scroll_offset(0.);
                }
                scroll.auto_shrink([false, false]).show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    match self.page {
                        Page::Hub => self.hub(ui),
                        Page::Develop => self.workshop(ui),
                        Page::Locations => self.locations(ui),
                        Page::Plans => self.plans(ui),
                        Page::Library => self.gallery(ui),
                        Page::History => self.activity(ui),
                        Page::WeChat => self.recall_page(ui),
                    }
                    ui.add_space(8.);
                });
            });
        if self.busy() {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
        if let Some(mut dialog) = self.dialog.take() {
            let guarded = matches!(
                dialog,
                Dialog::Binding(_) | Dialog::Secret | Dialog::Location
            );
            let id = egui::Id::new(("review", std::mem::discriminant(&dialog)));
            let res = egui::Modal::new(id)
                .area(
                    egui::Modal::default_area(id).default_height(ctx.content_rect().height() - 32.),
                )
                .frame(card().inner_margin(23))
                .backdrop_color(egui::Color32::from_black_alpha(68))
                .show(ctx, |ui| {
                    ui.set_width((ctx.content_rect().width() - 100.).min(
                        if matches!(dialog, Dialog::Preview(_)) {
                            780.
                        } else {
                            560.
                        },
                    ));
                    let max_height = (ctx.content_rect().height() - 102.).max(290.);
                    ui.set_max_height(max_height);
                    if matches!(dialog, Dialog::Location) {
                        return self.location_editor(ui);
                    }
                    ScrollArea::vertical()
                        .id_salt("review-body")
                        .max_height(max_height)
                        .auto_shrink([false, true])
                        .show(ui, |ui| match &mut dialog {
                            Dialog::Location => unreachable!(),
                            Dialog::Secret => self.password_editor(ui),
                            Dialog::Confirm(action) => self.confirm_setting(ui, action),
                            Dialog::Trust {
                                manifest,
                                hash,
                                source,
                                binary,
                            } => self.trust(ui, manifest, hash, source, binary),
                            Dialog::Remove(id) => self.remove_plugin(ui, id),
                            Dialog::Release {
                                items,
                                external,
                                agree,
                            } => self.confirm_release(ui, items, external, agree),
                            Dialog::Binding(b) => self.pair(ui, b),
                            Dialog::Preview(p) => self.preview(ui, p),
                            Dialog::Close => {
                                row(
                                    ui,
                                    "还有进行中的任务",
                                    "退出前将等待安全停止。已经保存的文件会保留。",
                                );
                                ui.horizontal(|ui| {
                                    if ui.button("继续运行").clicked() {
                                        return true;
                                    }
                                    if ui.add(danger("停止后退出")).clicked() {
                                        if let Some(j) = &self.job
                                            && j.cancelable
                                        {
                                            j.task.cancel()
                                        }
                                        if let Some(j) = &self.reader
                                            && j.cancelable
                                        {
                                            j.task.cancel()
                                        }
                                        if let Some(w) = &self.watcher {
                                            w.cancel()
                                        }
                                        self.closing = true;
                                        return true;
                                    }
                                    false
                                })
                                .inner
                            }
                        })
                        .inner
                });
            let close_key = ctx.input(|i| i.key_pressed(egui::Key::Escape));
            let dismiss = if guarded {
                close_key && !self.busy()
            } else {
                res.should_close()
            };
            if !res.inner && !dismiss {
                self.dialog = Some(dialog);
            } else if matches!(dialog, Dialog::Close) && !self.closing {
                self.dialog = self.interrupted.take();
            } else if matches!(dialog, Dialog::Location | Dialog::Secret) {
                self.storage.clear_private();
            }
        }
    }
}
