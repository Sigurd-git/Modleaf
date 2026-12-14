//! Native window for the plugin host. Long operations run off the UI thread.
#[cfg(target_os = "macos")]
mod heartbeat;
mod jobs;
mod library;
mod locations;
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
}
struct Event {
    when: String,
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
    dialog: Option<Dialog>,
    watcher: Option<Watcher>,
    watch_notice: String,
    transient: BTreeMap<String, Zeroizing<String>>,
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
            dialog: None,
            watcher: None,
            watch_notice: String::new(),
            transient: BTreeMap::new(),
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
        self.events.push_front(Event {
            when: chrono::Local::now().format("%H:%M:%S").to_string(),
            message: text.into(),
            warning,
        });
        self.events.truncate(100);
        self.show_event = true;
    }
    fn error(&mut self, e: anyhow::Error) {
        self.report(true, format!("{e:#}"))
    }
    fn selected(&self) -> Option<&Profile> {
        self.settings.selected(None).ok()
    }
    fn reload(&mut self) {
        match self.state.settings() {
            Ok(cfg) => self.apply(cfg),
            Err(e) => {
                self.watcher = None;
                self.settings = Settings::default();
                self.error(e);
            }
        }
        self.refresh_plugins();
    }
    fn refresh_plugins(&mut self) {
        match Runtime::new(&self.state.data).list() {
            Ok(items) => self.plugins = items,
            Err(e) => {
                self.plugins.clear();
                self.error(e)
            }
        }
    }
    fn apply(&mut self, cfg: Settings) {
        if self.settings.selected != cfg.selected || self.settings.roots != cfg.roots {
            self.library = Library::default();
        }
        if self.settings.selected != cfg.selected
            || self.settings.selected(None).ok() != cfg.selected(None).ok()
        {
            self.policy = cfg
                .selected(None)
                .map(|p| p.policy.clone())
                .unwrap_or_default();
        }
        self.transient
            .retain(|key, _| cfg.profiles.iter().any(|p| p.target == *key));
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
        self.selected_source = None;
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("rail")
            .exact_width(198.)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(egui::Color32::from_rgb(236, 242, 239))
                    .inner_margin(Margin::symmetric(14, 19)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.image((self.logo.id(), vec2(46., 46.)));
                    ui.label(RichText::new("Modleaf").strong().size(23.).color(INK));
                });
                ui.add_space(17.);
                for (name, pages) in [
                    ("工作区", &[Page::Hub, Page::Develop][..]),
                    (
                        "归档",
                        &[Page::Library, Page::Plans, Page::WeChat, Page::Locations][..],
                    ),
                    ("运行", &[Page::History][..]),
                ] {
                    ui.horizontal(|ui| {
                        ui.add_space(9.);
                        ui.label(caption(name));
                    });
                    ui.scope(|ui| {
                        ui.spacing_mut().item_spacing.y = 3.;
                        for p in pages {
                            if nav(ui, *p, self.page == *p) {
                                self.navigate(*p);
                            }
                        }
                    });
                    ui.add_space(12.);
                }
                ui.with_layout(egui::Layout::bottom_up(Align::Min), |ui| {
                    ui.horizontal(|ui| {
                        ui.label(caption(concat!("v", env!("CARGO_PKG_VERSION"))));
                        right(ui, |ui| {
                            if ui
                                .add_enabled(
                                    !self.busy(),
                                    egui::Button::new("刷新").small().frame(false),
                                )
                                .on_hover_text("重新读取磁盘上的设置与插件")
                                .clicked()
                            {
                                self.reload();
                            }
                        });
                    });
                    ui.separator();
                    let (state, on) = if self.watcher.is_some() {
                        ("微信取回已开启", true)
                    } else if self.settings.recall_enabled {
                        ("微信取回待设置", false)
                    } else {
                        ("微信取回已关闭", false)
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(state)
                                    .color(if on { LEAF } else { SOFT })
                                    .size(13.),
                            )
                            .frame(false),
                        )
                        .clicked()
                    {
                        self.navigate(Page::WeChat);
                    }
                });
            });
    }
    fn activity(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "活动记录",
            "仅保留本次运行中最近 100 条记录，退出后清空。",
        );
        if self.events.is_empty() {
            full(ui, |ui| {
                row(
                    ui,
                    "还没有活动",
                    "运行插件、导入清单或备份后，结果会显示在这里。",
                )
            });
            return;
        }
        full(ui, |ui| {
            for event in &self.events {
                ui.horizontal_top(|ui| {
                    ui.label(caption(&event.when));
                    ui.colored_label(if event.warning { WARN } else { INK }, &event.message);
                });
                ui.separator();
            }
        });
    }
    fn bottom(&mut self, ctx: &egui::Context) {
        let visible = self.reader.as_ref().or(self.job.as_ref());
        let progress = visible
            .map(Job::progress)
            .or_else(|| self.watcher.as_ref().and_then(Watcher::progress));
        if progress.is_none() && (!self.show_event || self.events.is_empty()) {
            return;
        }
        egui::TopBottomPanel::bottom("activity")
            .frame(
                Frame::new()
                    .fill(WHITE)
                    .inner_margin(Margin::symmetric(24, 10)),
            )
            .show(ctx, |ui| {
                if let Some(p) = progress {
                    ui.horizontal(|ui| {
                        ui.spinner();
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
                            if j.cancelable && ui.button("取消").clicked() {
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
                        let color = if warn { WARN } else { LEAF };
                        if ui
                            .add_sized(
                                [ui.available_width() - 46., 23.],
                                Label::new(RichText::new(&msg).size(14.).color(color))
                                    .halign(Align::Min)
                                    .sense(egui::Sense::click())
                                    .truncate(),
                            )
                            .on_hover_text(&msg)
                            .clicked()
                        {
                            self.page = Page::History;
                        }
                        if ui.small_button("关闭").clicked() {
                            self.show_event = false;
                        }
                    });
                }
            });
    }
}

impl eframe::App for Desktop {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.receive(ctx);
        #[cfg(not(target_os = "macos"))]
        self.tick_watch(ctx);
        if self.closing {
            if !self.busy() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if ctx.input(|i| i.viewport().close_requested()) && self.busy() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.dialog = Some(Dialog::Close);
        }
        self.maintain(ctx);
        self.sidebar(ctx);
        self.bottom(ctx);
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(PAPER)
                    .inner_margin(Margin::symmetric(26, 23)),
            )
            .show(ctx, |ui| {
                ScrollArea::vertical()
                    .id_salt(("page", self.page))
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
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
            let res = egui::Modal::new(egui::Id::new("review"))
                .frame(card().inner_margin(23))
                .backdrop_color(egui::Color32::from_black_alpha(95))
                .show(ctx, |ui| {
                    ui.set_width((ctx.content_rect().width() - 100.).min(
                        if matches!(dialog, Dialog::Preview(_)) {
                            780.
                        } else {
                            560.
                        },
                    ));
                    match &mut dialog {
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
                    }
                });
            if !res.inner && !res.should_close() {
                self.dialog = Some(dialog);
            }
        }
    }
}
