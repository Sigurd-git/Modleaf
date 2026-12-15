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
        #[cfg(not(target_os = "macos"))]
        ctx.request_repaint_after(Duration::from_millis(180));
        if !leaf_wx_observer::trusted() {
            self.watcher = None;
            self.watch_notice = "辅助功能权限已关闭。授权后请刷新。".into();
            ctx.request_repaint();
            return;
        }
        if (self.closing || self.dialog.is_some() || self.job.is_some() || self.reader.is_some())
            && w.suspend_if_idle()
        {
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
                    self.cards_dirty = true;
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
    fn show_cards(&mut self, filter: Option<CardStatus>) {
        self.library.filter_cards(filter);
        self.navigate(Page::Library);
    }
    fn card_totals(&mut self, ui: &mut Ui) {
        let mut show = None;
        let idle = !self.busy();
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("文档匹配"));
                if let Some(index) = &self.cards {
                    ui.label(caption(format!("全部位置  ·  {} 份文档", index.documents)));
                }
                right(ui, |ui| {
                    if ui
                        .add_enabled(
                            idle && !self.settings.profiles.is_empty(),
                            egui::Button::new("重新匹配"),
                        )
                        .on_hover_text("仅核对本机清单，不访问网盘")
                        .clicked()
                    {
                        self.cards_dirty = true;
                        ui.ctx().request_repaint();
                    }
                    if ui
                        .add_enabled(self.selected().is_some(), egui::Button::new("查看微信文档"))
                        .clicked()
                    {
                        show = Some(None);
                    }
                });
            });
            let Some(index) = &self.cards else {
                ui.label(caption(if self.settings.profiles.is_empty() {
                    "添加存储位置或导入旧清单后，会在本机自动匹配。"
                } else if !idle || self.cards_dirty {
                    "正在核对本机清单，不会下载文件。"
                } else {
                    "未能完成匹配。请查看活动记录，处理后点「重新匹配」。"
                }));
                return;
            };
            if index.documents == 0 {
                ui.label(caption("还没有微信文档。备份或导入后会自动匹配。"));
                return;
            }
            let other = index.documents - index.candidates + index.inaccessible;
            ui.columns(3, |cols| {
                for (column, (n, title, color, fill)) in cols.iter_mut().zip([
                    (index.missing, "可匹配 · 本机缺失", LEAF, MINT),
                    (index.present, "可匹配 · 本机已有", BLUE, SKY),
                    (other, "需手动核对", SOFT, RAIL),
                ]) {
                    Frame::new()
                        .fill(fill)
                        .inner_margin(Margin::symmetric(13, 10))
                        .corner_radius(9)
                        .show(column, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.spacing_mut().item_spacing.y = 3.;
                            ui.label(RichText::new(n.to_string()).size(23.).strong().color(color));
                            ui.label(RichText::new(title).size(13.).color(color));
                        });
                }
            });
            ui.horizontal_wrapped(|ui| {
                for (label, n, status) in [
                    ("本机缺失", index.missing, CardStatus::Missing),
                    ("本机已有", index.present, CardStatus::Present),
                    ("同名冲突", index.ambiguous, CardStatus::Ambiguous),
                    ("多个路径", index.multi_path, CardStatus::Multiple),
                    ("其他格式", index.unsupported, CardStatus::Unsupported),
                    ("缺少依据", index.unverified, CardStatus::Unverified),
                    ("无法核实", index.inaccessible, CardStatus::Inaccessible),
                ] {
                    if n != 0
                        && ui
                            .button(format!("{label}  {n}"))
                            .on_hover_text("在当前存储位置筛选这些文件")
                            .clicked()
                    {
                        show = Some(Some(status));
                    }
                }
            });
            ui.label(caption(format!("已核对 {} 份本机清单。点击时会再核对账号、窗口和同名文件。图片和视频可在「归档文件」中查看。", index.verified)));
        });
        if let Some(filter) = show {
            self.show_cards(filter);
        }
    }
    pub(super) fn recall_page(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "微信取回",
            "新备份和旧归档会自动匹配。选好聊天并开启后，点微信里的文件卡片即可取回并打开。",
        );
        let trusted = leaf_wx_observer::trusted();
        let standard = !self.settings.roots.contains_key(&Source::Wechat);
        let enabled = !self.settings.disabled.contains(&Source::Wechat);
        let mut s = self.settings.clone();
        let automatic = s.match_cards || (s.wechat.is_empty() && !s.recall_enabled);
        let manual = s.wechat.iter().filter(|b| b.chat == s.chat).count();
        let idle = !self.busy();
        let mut next_scope = None;
        let issue = if !enabled {
            Some("请先启用微信插件")
        } else if !standard {
            Some("请恢复微信默认目录")
        } else if !s
            .profiles
            .iter()
            .any(|p| !matches!(p.backend, Backend::Detached))
        {
            Some("请连接存储位置")
        } else if !trusted {
            Some("请允许辅助功能")
        } else if !automatic && manual == 0 {
            Some("请先选择已授权的聊天")
        } else if automatic && s.trusted_chats.is_empty() {
            Some("请先添加指定聊天")
        } else {
            None
        };
        full(ui, |ui| {
            ui.horizontal(|ui| {
                mark(ui, Source::Wechat, 38.);
                ui.label(title("点开取回"));
                let active = self.watcher.is_some();
                pill(
                    ui,
                    if !s.recall_enabled {
                        "已关闭"
                    } else if self.watcher.as_ref().and_then(Watcher::progress).is_some() {
                        "核对中"
                    } else if active {
                        "等候点击"
                    } else {
                        "已暂停"
                    },
                    active,
                );
                right(ui, |ui| {
                    let mut on = s.recall_enabled;
                    if switch(
                        ui,
                        idle && (on || issue.is_none()),
                        &mut on,
                        "开启微信点开取回",
                    )
                    .changed()
                    {
                        let mut cfg = s.clone();
                        cfg.recall_enabled = on;
                        if on {
                            cfg.match_cards = automatic;
                        }
                        if self.save(cfg) {
                            self.report(
                                false,
                                if !on {
                                    "微信取回已关闭，本机匹配仍会保留"
                                } else if automatic {
                                    "已开启，仅在指定聊天里取回唯一匹配的文件"
                                } else {
                                    "仅对已单独授权的卡片自动取回"
                                },
                            );
                        }
                    }
                    ui.label(caption(if s.recall_enabled {
                        "关闭取回"
                    } else {
                        issue.unwrap_or("开启取回")
                    }));
                });
            });
            ui.separator();
            if !s.wechat.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    ui.label("取回范围");
                    ui.add_enabled_ui(idle && !s.recall_enabled, |ui| {
                        if segment(ui, automatic, "按聊天自动匹配").clicked() && !automatic {
                            s.match_cards = true;
                            self.save(s.clone());
                        }
                        if segment(ui, !automatic, "仅单独授权的卡片").clicked() && automatic
                        {
                            s.match_cards = false;
                            if manual == 0 {
                                s.chat = s.wechat[0].chat.clone();
                            }
                            self.save(s.clone());
                        }
                    });
                    if s.recall_enabled {
                        ui.label(caption("关闭取回后可切换范围"));
                    }
                });
            }
            if automatic {
                ui.horizontal_wrapped(|ui| {
                    ui.label(title("指定聊天"));
                    ui.label(caption(format!(
                        "{} 个  ·  只匹配完整标题",
                        s.trusted_chats.len()
                    )));
                    if s.recall_enabled {
                        ui.label(caption("关闭取回后可编辑"));
                    }
                });
                if !s.trusted_chats.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        for name in &s.trusted_chats {
                            ui.push_id(name, |ui| {
                                ui.horizontal(|ui| {
                                    let shown = if name.chars().count() > 22 {
                                        format!("{}…", name.chars().take(21).collect::<String>())
                                    } else {
                                        name.clone()
                                    };
                                    ui.add(Label::new(RichText::new(shown).color(LEAF)).truncate())
                                        .on_hover_text(name);
                                    if !s.recall_enabled
                                        && ui
                                            .add_enabled(idle, egui::Button::new("移除").small())
                                            .on_hover_text(format!("从名单移除「{name}」"))
                                            .clicked()
                                    {
                                        let mut cfg = s.clone();
                                        cfg.trusted_chats.remove(name);
                                        next_scope = Some(cfg);
                                    }
                                });
                            });
                        }
                    });
                }
                if !s.recall_enabled {
                    ui.add_enabled_ui(idle, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            let field = ui.add(
                                TextEdit::singleline(&mut self.card_scope)
                                    .hint_text("输入微信顶部的完整聊天标题")
                                    .desired_width(253.)
                                    .margin(Margin::symmetric(9, 7)),
                            );
                            let title = self.card_scope.trim();
                            let valid = valid_chat(title) && !s.trusted_chats.contains(title);
                            let submitted =
                                field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            let mut add = None;
                            if (ui.add_enabled(valid, primary("添加聊天")).clicked() || submitted)
                                && valid
                            {
                                add = Some(title.to_owned());
                            }
                            if !s.trusted_chats.contains(leaf_wx_observer::DEFAULT_CHAT)
                                && ui.button("添加文件传输助手").clicked()
                            {
                                add = Some(leaf_wx_observer::DEFAULT_CHAT.to_owned());
                            }
                            if let Some(name) = add {
                                let mut cfg = s.clone();
                                cfg.match_cards = true;
                                cfg.trusted_chats.insert(name);
                                next_scope = Some(cfg);
                            }
                        });
                    });
                    if !self.card_scope.is_empty() {
                        let title = self.card_scope.trim();
                        if s.trusted_chats.contains(title) {
                            ui.label(caption("该聊天已在名单中"));
                        } else if !valid_chat(title) {
                            ui.colored_label(WARN, "请填写完整标题，不能为空或过长");
                        }
                    }
                }
                ui.add(Label::new(caption("微信未提供消息编号。已知重名冲突会被拦截。请避开同名聊天，或可能有未归档同名同大小文件的聊天。")).wrap());
            } else {
                ui.horizontal(|ui| {
                    ui.label("指定聊天");
                    let chats = s
                        .wechat
                        .iter()
                        .map(|b| b.chat.clone())
                        .collect::<BTreeSet<_>>();
                    ui.add_enabled_ui(idle && !s.recall_enabled, |ui| {
                        egui::ComboBox::from_id_salt("chat-choice")
                            .selected_text(&s.chat)
                            .width(210.)
                            .wrap_mode(egui::TextWrapMode::Truncate)
                            .show_ui(ui, |ui| {
                                for chat in chats {
                                    ui.selectable_value(&mut s.chat, chat.clone(), chat);
                                }
                            });
                    });
                    ui.label(caption(format!("已授权 {manual} 份")));
                });
                if s.chat != self.settings.chat {
                    self.save(s.clone());
                }
                ui.colored_label(
                    WARN,
                    "只对已核对的卡片免确认。同名聊天或未归档的同名同大小文件仍可能混淆。",
                );
            }
            if !self.watch_notice.is_empty() {
                ui.add(Label::new(caption(&self.watch_notice)).wrap());
            }
        });
        if let Some(cfg) = next_scope
            && self.save(cfg)
        {
            self.report(false, "已更新指定聊天。开启取回后才会下载文件");
        }
        self.card_totals(ui);
        full(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(title("运行条件"));
                status(
                    ui,
                    if !enabled {
                        "插件已停用"
                    } else if !standard {
                        "自定义目录"
                    } else {
                        "微信默认目录"
                    },
                    if enabled && standard { LEAF } else { WARN },
                );
                status(
                    ui,
                    if trusted {
                        "辅助功能已授权"
                    } else {
                        "辅助功能未授权"
                    },
                    if trusted { LEAF } else { WARN },
                );
                right(ui, |ui| {
                    if ui.button("检查权限").clicked() {
                        self.restart_watch();
                        self.report(
                            false,
                            if leaf_wx_observer::trusted() {
                                "辅助功能已授权"
                            } else {
                                "请在系统设置允许辅助功能后重新检查"
                            },
                        );
                    }
                    if ui.button("管理微信插件").clicked() {
                        self.manage_source(Source::Wechat);
                    }
                });
            });
            #[cfg(target_os = "macos")]
            if !trusted {
                ui.horizontal_wrapped(|ui| {
                    if ui.add(primary("允许辅助功能…")).clicked() {
                        leaf_wx_observer::request_permission();
                    }
                    if ui.button("打开系统设置…").clicked() {
                        self.privacy_settings("Privacy_Accessibility");
                    }
                    ui.label(caption("只需辅助功能，无需录屏权限。"));
                });
            }
            ui.horizontal_wrapped(|ui| {
                if let Some(p) = self.selected().cloned() {
                    let (label, good) = if p.backend.direct() {
                        self.credential_state(&p)
                    } else {
                        (p.backend.label(), !matches!(p.backend, Backend::Detached))
                    };
                    ui.label(caption("当前存储"));
                    left_label(
                        ui,
                        (ui.available_width() - 458.).clamp(80., 200.),
                        26.,
                        &p.label,
                    )
                    .on_hover_text(&p.label);
                    status(ui, label, if good { LEAF } else { WARN });
                    if p.backend.direct()
                        && ui
                            .add_enabled(
                                idle,
                                egui::Button::new(if good {
                                    "更改密码…"
                                } else {
                                    "设置密码…"
                                }),
                            )
                            .clicked()
                    {
                        self.edit_password(&p);
                    }
                    if !matches!(p.backend, Backend::Detached)
                        && ui
                            .add_enabled(idle, egui::Button::new("测试连接"))
                            .on_hover_text("只检查归档目录，不下载附件")
                            .clicked()
                    {
                        self.probe_saved(&p);
                    }
                }
                if ui.button("管理存储位置").clicked() {
                    self.navigate(Page::Locations);
                }
            });
            ui.label(caption(
                "适配 Mac 微信 4.2.0（270416）简体中文主聊天页。仅核对微信内的左键点击，校验通过后关闭对应接收窗口。",
            ));
        });
        if !automatic && !s.wechat.is_empty() {
            full(ui, |ui| {
                ui.label(title("单独授权的卡片"));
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
    }
    pub(super) fn pair(&mut self, ui: &mut Ui, b: &mut Pairing) -> bool {
        row(
            ui,
            "关联微信原卡片",
            "只授权指定的一张卡片。保存后会切到单独授权模式，聊天名单保留。",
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
                        if next.chat != b.chat || next.match_cards {
                            next.match_cards = false;
                            next.recall_enabled = false;
                            next.chat = b.chat.clone();
                        }
                        if self.save(next) {
                            self.navigate(Page::WeChat);
                            self.report(false, "已保存单独授权。请核对指定聊天与取回开关");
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
