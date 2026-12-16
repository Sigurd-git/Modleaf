use super::library::CardFilter;
use super::*;

fn count_button(
    ui: &mut Ui,
    count: usize,
    text: &str,
    color: egui::Color32,
    fill: egui::Color32,
) -> bool {
    let active = count != 0;
    let (bounds, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), 68.),
        if active {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let p = ui.painter();
    p.rect_filled(bounds, 9., fill);
    let focus = response.hovered() || response.has_focus();
    if active && focus {
        p.rect_stroke(
            bounds,
            9.,
            egui::Stroke::new(1.5, color),
            egui::StrokeKind::Inside,
        );
    }
    p.text(
        bounds.left_top() + vec2(13., 6.),
        egui::Align2::LEFT_TOP,
        count.to_string(),
        egui::FontId::proportional(23.),
        color,
    );
    p.text(
        bounds.left_bottom() + vec2(13., -9.),
        egui::Align2::LEFT_BOTTOM,
        text,
        egui::FontId::proportional(13.),
        color,
    );
    if !active {
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("{text}  0"))
        });
        return false;
    }
    let point = bounds.right_center() - vec2(18., 0.);
    p.line_segment(
        [point - vec2(3., 5.), point + vec2(2., 0.)],
        egui::Stroke::new(1.5, color),
    );
    p.line_segment(
        [point + vec2(2., 0.), point + vec2(-3., 5.)],
        egui::Stroke::new(1.5, color),
    );
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::WidgetType::Button,
            ui.is_enabled(),
            format!("{text}  {count}"),
        )
    });
    response
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(format!("查看这 {count} 份文档"))
        .clicked()
}

impl Desktop {
    pub(super) fn restart_watch(&mut self) {
        self.association.reset();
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
            self.association.cancel();
            self.watcher = None;
            self.watch_notice = "辅助功能权限已关闭。授权后请刷新。".into();
            ctx.request_repaint();
            return;
        }
        let busy =
            self.closing || self.dialog.is_some() || self.job.is_some() || self.reader.is_some();
        let searching = self.association.searching();
        let result = self.association.poll(
            &self.state,
            &self.settings,
            !busy && w.progress().is_none(),
            || w.suspend_if_idle(),
        );
        if searching || self.association.searching() || self.association.requested() {
            ctx.request_repaint_after(Duration::from_millis(270));
        }
        if searching && !self.association.searching() {
            w.suspend_if_idle();
            self.cards = None;
            self.cards_dirty = true;
            ctx.request_repaint();
        }
        if !matches!(result, Ok(None)) {
            let prev = self.event_origin.replace((Page::WeChat, None));
            match result {
                Ok(Some(line)) => self.report(false, line),
                Err(e) => self.report(true, e.to_string()),
                _ => {}
            }
            self.event_origin = prev;
            ctx.request_repaint();
            return;
        }
        if self.association.searching() {
            return;
        }
        if busy && w.suspend_if_idle() {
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
    fn lookup_controls(&mut self, ui: &mut Ui) {
        let idle = !self.busy();
        full(ui, |ui| {
            let paused = self.settings.pause_wechat_search;
            let manual = self.association.requested();
            let active = self.association.searching();
            ui.horizontal(|ui| {
                ui.label(title(if manual {
                    "补关联已有归档"
                } else {
                    "备份后自动关联"
                }));
                pill(
                    ui,
                    if active {
                        "核对中"
                    } else if manual {
                        "等待空闲"
                    } else if paused {
                        "已暂停"
                    } else {
                        "空闲时运行"
                    },
                    active || manual || !paused,
                );
                right(ui, |ui| {
                    let mut enabled = !paused;
                    if !manual
                        && switch(ui, idle && !active, &mut enabled, "切换备份后空闲关联").changed()
                    {
                        let mut s = self.settings.clone();
                        s.pause_wechat_search = !enabled;
                        self.save(s);
                    }
                    if active || manual {
                        if ui.button("停止本轮").clicked() {
                            self.association.cancel();
                        }
                    } else if ui
                        .add_enabled(idle, egui::Button::new("补关联已有归档"))
                        .on_hover_text("核对所有位置中仍有本机原件的微信文档。不会下载或移动文件。")
                        .clicked()
                    {
                        self.association.start();
                        ui.ctx().request_repaint();
                    }
                });
            });
            ui.add(Label::new(caption(self.association.status(paused))).wrap());
            let hint = if manual {
                "搜索和访达窗口会短暂出现。核对时操作键鼠即可中断，已确认的关联会保留。"
            } else if paused {
                "手动补关联会在空闲 10 秒后切到微信。核对时不会下载、移动或删除文件。"
            } else {
                "微信在前台且电脑空闲 75 秒后，每批核对至多 3 份。手动补关联会切到微信，窗口可能短暂出现。"
            };
            ui.add(Label::new(caption(hint)).wrap());
        });
    }

    fn show_cards(&mut self, filter: Option<CardFilter>) {
        self.library.filter_cards(filter);
        self.navigate(Page::Library);
    }
    fn card_totals(&mut self, ui: &mut Ui) {
        let mut show = None;
        let idle = !self.busy();
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("文档状态"));
                if let Some(index) = &self.cards {
                    ui.label(caption(format!("当前位置  ·  {} 份文档", index.documents)));
                }
                right(ui, |ui| {
                    if ui
                        .add_enabled(
                            idle && !self.settings.profiles.is_empty(),
                            egui::Button::new("重新检查"),
                        )
                        .on_hover_text("仅核对本机清单，不访问网盘")
                        .clicked()
                    {
                        self.cards_dirty = true;
                        ui.ctx().request_repaint();
                    }
                    if ui
                        .add_enabled(
                            idle && self.selected().is_some(),
                            egui::Button::new("查看微信文档"),
                        )
                        .clicked()
                    {
                        show = Some(None);
                    }
                });
            });
            let Some(index) = &self.cards else {
                ui.label(caption(if self.settings.profiles.is_empty() {
                    "添加存储位置后，可查看已核对来源的文档。"
                } else if !idle || self.cards_dirty {
                    "正在核对本机清单，不会下载文件。"
                } else {
                    "未能完成匹配。请查看活动记录，处理后点「重新检查」。"
                }));
                return;
            };
            if index.documents == 0 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(caption(
                        "当前位置还没有微信文档。选好微信来源后可以先扫描本机。",
                    ));
                    if ui
                        .add_enabled(idle, egui::Button::new("设置备份计划"))
                        .clicked()
                    {
                        self.navigate(Page::Plans);
                    }
                });
                return;
            }
            let manual = index.documents - index.missing - index.present;
            ui.columns(3, |cols| {
                for (column, (n, text, color, fill, filter)) in cols.iter_mut().zip([
                    (
                        index.missing,
                        "已匹配 · 本机缺失",
                        LEAF,
                        MINT,
                        CardFilter::Status(CardStatus::Missing),
                    ),
                    (
                        index.present,
                        "已匹配 · 本机已有",
                        BLUE,
                        SKY,
                        CardFilter::Status(CardStatus::Present),
                    ),
                    (manual, "仅归档 · 手动取回", SOFT, RAIL, CardFilter::Manual),
                ]) {
                    if count_button(column, n, text, color, fill) {
                        show = Some(Some(filter));
                    }
                }
            });
            if index.historical > 0 {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .button(format!("历史匹配  {} 份", index.historical))
                        .on_hover_text("筛选经过两次微信搜索核对的历史文件")
                        .clicked()
                    {
                        show = Some(Some(CardFilter::Historical));
                    }
                    ui.label(caption(if index.historical_preview > 0 {
                        format!(
                            "已计入上方统计。其中 {} 份取回后使用系统预览。",
                            index.historical_preview
                        )
                    } else {
                        "已计入上方统计。两次搜索一致，未核验本机原件。".to_owned()
                    }));
                });
            }
            if manual > 0 {
                ui.horizontal_wrapped(|ui| {
                    ui.label(caption("手动取回原因"));
                    for (label, n, status) in [
                        ("来源未确认", index.unverified, CardStatus::Unverified),
                        ("同名冲突", index.ambiguous, CardStatus::Ambiguous),
                        ("多个路径", index.multi_path, CardStatus::Multiple),
                        ("其他格式", index.unsupported, CardStatus::Unsupported),
                        ("无法核实", index.inaccessible, CardStatus::Inaccessible),
                    ] {
                        if n != 0
                            && ui
                                .button(format!("{label}  {n}"))
                                .on_hover_text("在当前存储位置筛选这些文件")
                                .clicked()
                        {
                            show = Some(Some(CardFilter::Status(status)));
                        }
                    }
                });
            }
            ui.label(caption(if index.verified == 0 && index.historical == 0 {
                "缺少可核对的原件时，文件仍在归档里。点击上方数字可查看和手动取回。"
            } else {
                "点上方数字查看文档。点击微信卡片时会再核对所有位置，图片和视频请从「归档文件」取回。"
            }));
        });
        if let Some(filter) = show {
            self.show_cards(filter);
        }
    }
    pub(super) fn recall_page(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "微信取回",
            "在微信里点开已归档的文件，校验通过后自动放回原位并打开。",
        );
        let trusted = leaf_wx_observer::trusted();
        let enabled = !self.settings.disabled.contains(&Source::Wechat);
        let standard = !self.settings.roots.contains_key(&Source::Wechat);
        let idle = !self.busy();
        let issue = if !enabled || !standard {
            Some("请启用微信插件并使用微信默认目录")
        } else if self.settings.profiles.is_empty() {
            Some("先添加存储位置")
        } else if !trusted {
            Some("需要辅助功能权限，才能识别原卡片和真实点击")
        } else {
            None
        };
        full(ui, |ui| {
            ui.horizontal(|ui| {
                mark(ui, Source::Wechat, 38.);
                ui.label(title("所有聊天自动取回"));
                let active = self.watcher.is_some();
                pill(
                    ui,
                    if !self.settings.recall_enabled {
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
                    let mut on = self.settings.recall_enabled;
                    if switch(
                        ui,
                        idle && (on || issue.is_none()),
                        &mut on,
                        "切换所有聊天自动取回",
                    )
                    .changed()
                    {
                        let mut cfg = self.settings.clone();
                        cfg.recall_enabled = on;
                        if self.save(cfg) {
                            self.report(
                                false,
                                if on {
                                    "已开启。备份后的原件可在微信空闲时核对来源。"
                                } else {
                                    "已停止记录和自动取回微信文件"
                                },
                            );
                        }
                    }
                });
            });
            ui.label(caption(
                "仅当你点击原卡片且微信弹出新的「接收文件」窗口时，才会尝试取回。",
            ));
            ui.label(caption(
                "点击时需看见卡片上方的时间。聊天、时间、名称或大小不符时不会下载。",
            ));
            ui.collapsing("匹配依据与隐私", |ui| {
                ui.label(caption("有原件时，核对聊天、消息时间、文件名、访达选中的路径和文件内容。微信省略大小时，用原件字节数核实。关联时不会下载。"));
                ui.label(caption("历史匹配需两次搜索一致、全名和大小相符、消息与文件修改在同一分钟且无冲突。部分大小来自本机画面识别。微信未提供消息编号，仍可能误配。"));
                ui.label(caption("ZIP、RAR、GZ、DMG 和 DOC 也能自动取回。校验后用系统预览，不自动解压、挂载或启动 Word。"));
                ui.label(caption("关联凭据只保存在本机，包含校验摘要、显示大小和时间，不含聊天标题。"));
            });
            if let Some(line) = issue {
                ui.add_space(2.);
                ui.horizontal_wrapped(|ui| {
                    status(ui, line, WARN);
                    if !enabled || !standard {
                        if ui.button("管理微信插件").clicked() {
                            self.manage_source(Source::Wechat);
                        }
                    } else if self.settings.profiles.is_empty() {
                        if ui.add(primary("添加存储位置")).clicked() {
                            self.navigate(Page::Locations);
                        }
                    } else if !trusted {
                        #[cfg(target_os = "macos")]
                        if ui.add(primary("允许辅助功能…")).clicked() {
                            leaf_wx_observer::request_permission();
                        }
                    }
                });
            }
            if !self.watch_notice.is_empty() {
                ui.add(Label::new(caption(&self.watch_notice)).wrap());
            }
        });
        if self.watcher.is_some() {
            self.lookup_controls(ui);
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
                    if ui
                        .add_enabled(idle, egui::Button::new("检查权限"))
                        .clicked()
                    {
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
                    #[cfg(target_os = "macos")]
                    if !trusted && ui.button("打开系统设置…").clicked() {
                        self.privacy_settings("Privacy_Accessibility");
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                if let Some(p) = self.selected().cloned() {
                    let (label, good) = if p.backend.direct() {
                        self.credential_state(&p)
                    } else {
                        (p.backend.label(), true)
                    };
                    ui.label(caption("当前位置"));
                    let mut chosen = p.target.clone();
                    let width = (ui.available_width() - 446.).clamp(94., 210.);
                    if self.settings.profiles.len() > 1 {
                        ui.add_enabled_ui(idle, |ui| {
                            egui::ComboBox::from_id_salt("wechat-storage")
                                .width(width)
                                .wrap_mode(egui::TextWrapMode::Truncate)
                                .selected_text(&p.label)
                                .show_ui(ui, |ui| {
                                    for loc in &self.settings.profiles {
                                        ui.selectable_value(
                                            &mut chosen,
                                            loc.target.clone(),
                                            &loc.label,
                                        );
                                    }
                                });
                        });
                        if chosen != p.target {
                            self.select_target(&chosen);
                            return;
                        }
                    } else {
                        left_label(ui, width, 26., &p.label).on_hover_text(&p.label);
                    }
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
                    if ui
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
            if self
                .selected()
                .is_some_and(|p| p.backend.direct() && !self.credential_state(p).1)
            {
                ui.label(caption(
                    "如果网盘需要登录，请先设置密码并测试连接。仅本次使用的密码会在退出后清除。",
                ));
            }
            ui.label(caption(
                "适配 Mac 微信 4.2.0（270416）简体中文主聊天页。仅核对微信内的左键点击，校验通过后关闭对应接收窗口。",
            ));
        });
    }
}
