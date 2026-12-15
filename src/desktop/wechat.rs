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
                Err(e) => self.watch_notice = feedback::describe(&e.to_string()).0,
            }
        }
    }
    pub(super) fn tick_watch(&mut self, ctx: &egui::Context) {
        let Some(w) = self.watcher.as_mut() else {
            return;
        };
        if (self.closing || self.dialog.is_some()) && w.progress().is_none() {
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
        let active = w.target().map(str::to_owned);
        let result = w.tick(&self.state, &self.settings, |id| {
            self.transient.get(id).cloned()
        });
        let target = active.or_else(|| w.target().map(str::to_owned));
        let previous = self.event_origin.replace((Page::WeChat, target));
        match result {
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
                let detail = feedback::describe(&msg).0;
                if detail != self.watch_notice {
                    ctx.request_repaint();
                    self.report(true, &msg);
                    self.watch_notice = detail;
                }
            }
        }
        self.event_origin = previous;
    }
    pub(super) fn recall_page(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "微信取回",
            "在微信点开缺失的文件卡片，Modleaf 会核对关联、还原原件并请求打开。",
        );
        let trusted = leaf_wx_observer::trusted();
        let standard = !self.settings.roots.contains_key(&Source::Wechat);
        let enabled = !self.settings.disabled.contains(&Source::Wechat);
        let plugin = enabled && standard;
        let mut s = self.settings.clone();
        let count = s.wechat.iter().filter(|b| b.chat == s.chat).count();
        let ready = s
            .wechat
            .iter()
            .filter(|b| {
                b.chat == s.chat
                    && s.selected(Some(&b.target))
                        .is_ok_and(|p| !matches!(p.backend, Backend::Detached))
            })
            .count();
        let waiting = self.watcher.is_some();
        let idle = !self.busy();
        let reason = if !enabled {
            Some("请先启用微信插件")
        } else if !standard {
            Some("请先恢复微信默认目录")
        } else if !trusted {
            Some("请先允许辅助功能")
        } else if count == 0 {
            Some("请先关联原卡片")
        } else if ready == 0 {
            Some("请先设置存储连接")
        } else {
            None
        };
        full(ui, |ui| {
            ui.horizontal(|ui| {
                mark(ui, Source::Wechat, 42.);
                ui.label(title("点开取回"));
                let active = waiting && idle && reason.is_none();
                let status = if !s.recall_enabled {
                    "已关闭"
                } else if self.watcher.as_ref().and_then(Watcher::progress).is_some() {
                    "正在取回"
                } else if active {
                    "正在等候点击"
                } else {
                    "已暂停"
                };
                pill(ui, status, active);
                right(ui, |ui| {
                    let mut on = s.recall_enabled;
                    if switch(
                        ui,
                        idle && (on || reason.is_none()),
                        &mut on,
                        "允许自动取回并打开",
                    )
                    .changed()
                    {
                        let mut cfg = s.clone();
                        cfg.recall_enabled = on;
                        if self.save(cfg) {
                            self.report(
                                false,
                                if on {
                                    "已开启，只识别当前聊天中明确关联的文件"
                                } else {
                                    "自动取回已关闭，已保留卡片关联"
                                },
                            );
                            s = self.settings.clone();
                        }
                    }
                    ui.label(caption(reason.unwrap_or("自动取回并打开")));
                });
            });
            ui.label(caption("适配 Mac 微信 4.2.0（270416）简体中文主聊天页。只在微信位于前台时识别，切换窗口会中止取回。"));
            if !self.watch_notice.is_empty() {
                ui.add(Label::new(caption(&self.watch_notice)).wrap());
            }
            if s.recall_enabled
                && !waiting
                && reason.is_none()
                && ui
                    .add_enabled(idle, egui::Button::new("重新启动识别"))
                    .clicked()
            {
                self.restart_watch();
            }
        });
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("使用条件"));
                right(ui, |ui| {
                    if ui
                        .add_enabled(idle, egui::Button::new("重新检查"))
                        .clicked()
                    {
                        self.restart_watch();
                        self.report(
                            false,
                            if leaf_wx_observer::trusted() {
                                "辅助功能已授权，请核对微信目录和关联"
                            } else {
                                "请允许辅助功能后重新检查"
                            },
                        );
                    }
                });
            });
            ui.horizontal(|ui| {
                pill(ui, "1", plugin);
                ui.label("微信插件");
                status(
                    ui,
                    if !enabled {
                        "已停用"
                    } else if !standard {
                        "自定义目录只支持手动取回"
                    } else {
                        "已启用 · 默认目录"
                    },
                    if plugin { LEAF } else { WARN },
                );
                right(ui, |ui| {
                    if ui.button("管理微信插件").clicked() {
                        self.manage_source(Source::Wechat);
                    }
                });
            });
            ui.separator();
            ui.horizontal(|ui| {
                pill(ui, "2", trusted);
                ui.label("辅助功能");
                status(
                    ui,
                    if trusted { "已授权" } else { "需要授权" },
                    if trusted { LEAF } else { WARN },
                );
                right(ui, |ui| {
                    #[cfg(target_os = "macos")]
                    if ui.button("打开系统设置…").clicked() {
                        self.privacy_settings("Privacy_Accessibility");
                    }
                    #[cfg(target_os = "macos")]
                    if !trusted && ui.button("请求授权…").clicked() {
                        leaf_wx_observer::request_permission();
                    }
                });
            });
            if !trusted {
                ui.label(caption(
                    "在「隐私与安全性 › 辅助功能」里允许这份 Modleaf，然后重新检查。无需录屏权限。",
                ));
            }
            ui.separator();
            ui.horizontal(|ui| {
                pill(ui, "3", ready > 0);
                ui.label("原卡片");
                status(
                    ui,
                    if count == 0 {
                        "尚未关联"
                    } else if ready < count {
                        "有位置需要设置"
                    } else {
                        "已关联"
                    },
                    if count == 0 {
                        SOFT
                    } else if ready < count {
                        WARN
                    } else {
                        LEAF
                    },
                );
                right(ui, |ui| {
                    if ui.add(primary("选择微信文件")).clicked() {
                        self.library.wechat_cards();
                        self.navigate(Page::Library);
                    }
                });
            });
            if count == 0 {
                ui.label(caption("选中已归档的微信文档，点「关联微信原卡片」，对照微信确认聊天标题、文件名和显示大小。"));
            }
        });
        if !s.wechat.is_empty() {
            full(ui, |ui| {
                let chats = s
                    .wechat
                    .iter()
                    .map(|b| b.chat.clone())
                    .collect::<BTreeSet<_>>();
                ui.horizontal(|ui| {
                    ui.label(title("当前聊天"));
                    ui.add_enabled_ui(idle, |ui| {
                        egui::ComboBox::from_id_salt("chat-choice")
                            .selected_text(&s.chat)
                            .width(213.)
                            .wrap_mode(egui::TextWrapMode::Truncate)
                            .show_ui(ui, |ui| {
                                for chat in chats {
                                    ui.selectable_value(&mut s.chat, chat.clone(), chat);
                                }
                            });
                    });
                    ui.label(caption(format!("已关联 {count} 份")));
                    right(ui, |ui| {
                        if ui.button("存储位置设置").clicked() {
                            self.navigate(Page::Locations);
                        }
                    });
                });
                if s.chat != self.settings.chat {
                    s.recall_enabled = false;
                    if self.save(s.clone()) {
                        self.report(false, "已切换聊天，请再次确认后开启自动取回");
                    }
                    return;
                }
                for (i, b) in s
                    .wechat
                    .iter()
                    .enumerate()
                    .filter(|(_, b)| b.chat == s.chat)
                {
                    ui.separator();
                    ui.push_id(i, |ui| {
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 245.).max(180.);
                            left_label(ui, width, 30., &b.name).on_hover_text(&b.name);
                            ui.label(caption(&b.size));
                            right(ui, |ui| {
                                if ui
                                    .add_enabled(idle, egui::Button::new("取消关联…"))
                                    .clicked()
                                {
                                    self.dialog = Some(Dialog::Confirm(
                                        locations::Confirm::Unbind(b.clone()),
                                    ));
                                }
                            });
                        });
                        let profile = s.selected(Some(&b.target)).ok();
                        let name = profile.map_or("位置已移除", |p| p.label.as_str());
                        let state = match profile {
                            None => "需要重新添加位置",
                            Some(p) if matches!(p.backend, Backend::Detached) => {
                                "仅有清单，请设置连接"
                            }
                            Some(p) if p.backend.direct() => self.credential_state(p).0,
                            Some(p) => p.backend.label(),
                        };
                        left_label(
                            ui,
                            ui.available_width(),
                            18.,
                            caption(format!("{name}   ·   {state}")),
                        )
                        .on_hover_text(name);
                    });
                }
            });
        }
        note(
            ui,
            true,
            "同名聊天或同名且显示大小相同的文件可能无法区分。遇到这种情况请手动取回，尤其是屏幕外还可能有相同卡片时。",
        );
        ui.label(caption("开启后先切到对应聊天，再点原卡片。接收窗口可能短暂出现，校验通过后才会关闭。Modleaf 不会点击「接收文件」。"));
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
                            return true;
                        }
                        b.error = self.events.front().map(|event| event.message.clone());
                    }
                    Err(e) => b.error = Some(e.to_string()),
                }
            }
            false
        })
        .inner
    }
}
