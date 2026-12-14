use super::*;
pub(super) struct Pairing {
    row: Record,
    chat: String,
    name: String,
    size: String,
    agree: bool,
    error: Option<String>,
}
impl Pairing {
    pub fn new(row: Record, s: &Settings) -> Self {
        let previous = s
            .wechat
            .iter()
            .find(|b| b.target == row.target && b.id == row.id);
        Self {
            chat: previous
                .map(|b| b.chat.clone())
                .unwrap_or_else(|| s.chat.clone()),
            name: previous
                .map(|b| b.name.clone())
                .unwrap_or_else(|| card_name(row.name())),
            size: previous
                .map(|b| b.size.clone())
                .unwrap_or_else(|| display_size(row.bytes)),
            row,
            agree: false,
            error: None,
        }
    }
}
impl Desktop {
    pub(super) fn restart_watch(&mut self) {
        self.watcher = None;
        self.watch_notice.clear();
        if self.settings.recall_enabled {
            match Watcher::new(&self.settings) {
                Ok(w) => {
                    self.watcher = Some(w);
                }
                Err(e) => self.watch_notice = e.to_string(),
            }
        }
    }
    pub(super) fn tick_watch(&mut self, ctx: &egui::Context) {
        let Some(w) = self.watcher.as_mut() else {
            return;
        };
        if self.closing && w.progress().is_none() {
            return;
        }
        #[cfg(not(target_os = "macos"))]
        ctx.request_repaint_after(Duration::from_millis(180));
        if !leaf_wx_observer::trusted() {
            self.watcher = None;
            self.watch_notice = "辅助功能权限已关闭。授权后请刷新。".into();
            ctx.request_repaint();
            return;
        }
        if (self.job.is_some() || self.reader.is_some()) && w.progress().is_none() {
            return;
        }
        match w.tick(&self.state, &self.settings, |id| {
            self.transient.get(id).cloned()
        }) {
            Ok(Some(line)) => {
                ctx.request_repaint();
                self.watch_notice = line.clone();
                self.report(false, line);
                if self
                    .watcher
                    .as_ref()
                    .is_some_and(|w| w.progress().is_none())
                {
                    self.dirty = true;
                }
            }
            Ok(None) => {}
            Err(e) => {
                let msg = format!("{e:#}");
                if msg != self.watch_notice {
                    ctx.request_repaint();
                    self.report(true, &msg);
                    self.watch_notice = msg;
                }
            }
        }
    }
    pub(super) fn recall_page(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "微信取回",
            "点开已关联的原始文件卡片，校验后放回原位置，并交给系统默认应用打开。",
        );
        let trusted = leaf_wx_observer::trusted();
        let enabled = !self.settings.disabled.contains(&Source::Wechat);
        let standard = !self.settings.roots.contains_key(&Source::Wechat);
        full(ui, |ui| {
            ui.horizontal(|ui| {
                mark(ui, Source::Wechat, 40.);
                ui.label(title("点开取回"));
                pill(
                    ui,
                    if self.watcher.is_some() && (self.job.is_some() || self.reader.is_some()) {
                        "其他任务进行中，暂停识别"
                    } else if self.watcher.is_some() {
                        "正在等候"
                    } else {
                        "已暂停"
                    },
                    self.watcher.is_some(),
                );
                right(ui, |ui| {
                    let mut on = self.settings.recall_enabled;
                    if ui
                        .add_enabled(
                            !self.busy()
                                && (on
                                    || (enabled
                                        && standard
                                        && trusted
                                        && !self.settings.wechat.is_empty())),
                            egui::Checkbox::new(&mut on, "允许自动取回并打开"),
                        )
                        .changed()
                    {
                        let mut s = self.settings.clone();
                        s.recall_enabled = on;
                        self.save(s);
                    }
                });
            });
            ui.label(caption("适配 Mac 微信 4.2.0（270416）简体中文主聊天页。微信更新后若无法核对版本或窗口，自动取回会暂停。"));
            if !enabled || !standard {
                note(ui, true, "请在插件中心启用微信，并使用原账号的默认目录。");
            }
            if !trusted {
                note(
                    ui,
                    true,
                    "请在 macOS「系统设置 › 隐私与安全性 › 辅助功能」中允许当前这份 Modleaf，再点刷新。无需录屏权限。",
                );
                ui.horizontal(|ui| {
                    #[cfg(target_os = "macos")]
                    if ui.button("请求辅助功能权限…").clicked() {
                        leaf_wx_observer::request_permission();
                    }
                    if ui.button("重新检查权限").clicked() {
                        self.restart_watch();
                    }
                });
            }
            if !self.watch_notice.is_empty() {
                ui.label(caption(&self.watch_notice));
            }
        });
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("卡片关联"));
                right(ui, |ui| {
                    if ui.add(primary("选择已归档的微信文件")).clicked() {
                        self.library.filter_source(Source::Wechat);
                        self.navigate(Page::Library);
                    }
                });
            });
            if self.settings.wechat.is_empty() {
                ui.label("1   在「归档文件」中选中微信文档，点「关联微信原卡片」。");
                ui.label("2   核对聊天标题、文件名、卡片大小和原始路径，再开启点开取回。");
                ui.label("3   将微信切到该聊天，稍等片刻，点开本机已缺失的原始卡片。");
            } else {
                let mut s = self.settings.clone();
                let mut remove = None;
                let chats = s
                    .wechat
                    .iter()
                    .map(|b| b.chat.clone())
                    .collect::<BTreeSet<_>>();
                ui.horizontal(|ui| {
                    ui.label(caption("当前聊天"));
                    ui.add_enabled_ui(!self.busy(), |ui| {
                        egui::ComboBox::from_id_salt("chat-choice")
                            .selected_text(&s.chat)
                            .width(220.)
                            .show_ui(ui, |ui| {
                                for chat in chats {
                                    ui.selectable_value(&mut s.chat, chat.clone(), chat);
                                }
                            });
                    });
                });
                for (i, b) in s
                    .wechat
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.chat == s.chat)
                {
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            ui.add_sized(
                                [ui.available_width() - 177., 29.],
                                Label::new(&b.name).truncate().halign(Align::Min),
                            )
                            .on_hover_text(&b.name);
                            ui.label(caption(&b.size));
                            right(ui, |ui| {
                                if ui
                                    .add_enabled(!self.busy(), egui::Button::new("取消关联"))
                                    .clicked()
                                {
                                    remove = Some(i);
                                }
                            });
                        });
                    });
                }
                if let Some(i) = remove {
                    s.wechat.remove(i);
                    if !s.wechat.iter().any(|b| b.chat == s.chat) {
                        s.recall_enabled = false;
                        s.chat = s.wechat.first().map(|b| b.chat.clone()).unwrap_or_default();
                    }
                }
                if s != self.settings {
                    self.save(s);
                }
            }
        });
        note(
            ui,
            true,
            "微信不提供稳定的消息编号。若多个聊天同名，或不同附件的文件名和显示大小相同，请用手动取回。未下载且不在屏幕上的另一张相同卡片无法排除。",
        );
        ui.label(caption("只在 Modleaf 运行且微信位于前台时识别。切走窗口可能取消下载。接收框可能短暂可见，程序不会点击微信的「接收文件」。"));
    }
    pub(super) fn pair(&mut self, ui: &mut Ui, b: &mut Pairing) -> bool {
        row(
            ui,
            "关联微信原卡片",
            "请对照微信卡片填写。关联只保存在这台 Mac。",
        );
        ui.add(
            Label::new(caption(format!(
                "{}   ·   {}   ·   {}",
                b.row.name(),
                human(b.row.bytes),
                date(b.row.stamp.mtime)
            )))
            .wrap(),
        );
        ui.add(Label::new(caption(&b.row.paths[0])).wrap());
        field(ui, "聊天标题", &mut b.chat, "如 文件传输助手");
        field(ui, "卡片文件名", &mut b.name, "微信显示的完整文件名");
        field(ui, "显示大小", &mut b.size, "如 4.0M");
        note(
            ui,
            true,
            "同名聊天和显示大小相同的同名文件可能无法区分。只关联你已确认唯一、来源可信且愿意自动打开的文档。",
        );
        ui.checkbox(&mut b.agree, "我已核对这份附件，允许启用后自动取回并打开");
        if let Some(reason) = &b.error {
            ui.colored_label(WARN, reason);
        }
        ui.horizontal(|ui| {
            if ui.button("取消").clicked() {
                return true;
            }
            if ui
                .add_enabled(b.agree && !self.busy(), primary("保存关联"))
                .clicked()
            {
                let mut next = self.settings.clone();
                match Binding::for_record(&b.row, &b.chat, &b.name, &b.size)
                    .and_then(|v| next.bind(v))
                {
                    Ok(()) => {
                        if next.chat != b.chat {
                            next.recall_enabled = false;
                            next.chat = b.chat.clone();
                        }
                        if self.save(next) {
                            self.navigate(Page::WeChat);
                            self.report(false, "卡片关联已保存，请核对取回开关");
                        }
                        return true;
                    }
                    Err(e) => b.error = Some(e.to_string()),
                }
            }
            false
        })
        .inner
    }
}
