use super::*;
// Include every selected source when validating the scope. A source may be
// disabled globally without changing the user's saved plan for a location.
fn scope_issue(policy: &Policy, settings: &Settings) -> Option<&'static str> {
    if policy.sources.is_empty() {
        return Some("先选择至少一个应用");
    }
    let active = policy
        .sources
        .difference(&settings.disabled)
        .copied()
        .collect::<Vec<_>>();
    if active.is_empty() {
        return Some("所选插件都已停用，请在插件中心启用");
    }
    if policy.media.is_empty() {
        return Some("先选择至少一种内容");
    }
    if active.contains(&Source::Outlook) && !settings.roots.contains_key(&Source::Outlook) {
        return Some("请为 Outlook 选择导出的附件目录，或取消勾选 Outlook");
    }
    if !active.iter().any(|s| {
        policy
            .media
            .iter()
            .any(|m| s.session() == matches!(m, Media::Session | Media::Resource))
    }) {
        return Some("所选应用和内容没有交集，请调整内容类型");
    }
    None
}
impl Desktop {
    pub(super) fn plans(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "备份计划",
            "先扫描本机，再决定是否备份。手动和定时备份都会保留原件。",
        );
        if !self.choose_location(ui) {
            return;
        }
        let p = self.selected().unwrap().clone();
        let writable = p.backend.writable();
        if !writable {
            note(
                ui,
                true,
                "当前位置仅供浏览或取回。可以先扫描本机，备份前请在「存储位置」中设置可写连接。",
            );
        }
        let old = self.policy.clone();
        let idle = !self.busy();
        let other = self
            .settings
            .profiles
            .iter()
            .find(|other| {
                other.target != p.target && other.policy.sources.contains(&Source::Wechat)
            })
            .map(|p| p.label.clone());
        ui.add_space(3.);
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("备份范围"));
                pill(
                    ui,
                    &format!("已选 {} 个应用", self.policy.sources.len()),
                    !self.policy.sources.is_empty(),
                );
                right(ui, |ui| {
                    if ui.button("管理插件").clicked() {
                        self.navigate(Page::Hub);
                        self.workshop.local_tab = false;
                    }
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.;
                for src in Source::ALL {
                    let enabled = !self.settings.disabled.contains(&src);
                    let mut checked = self.policy.sources.contains(&src);
                    let claimed = src == Source::Wechat && other.is_some();
                    let label = if !enabled {
                        format!("{} · 停用", src.label())
                    } else {
                        src.label().to_owned()
                    };
                    let toggle = ui.add_enabled(
                        checked || (enabled && !claimed),
                        egui::Checkbox::new(&mut checked, label),
                    );
                    if toggle.changed() {
                        if checked {
                            self.policy.sources.insert(src);
                        } else {
                            self.policy.sources.remove(&src);
                        }
                    }
                    if claimed {
                        toggle.on_disabled_hover_text(
                            "微信只能加入一份计划，请先从原位置的计划中取消勾选并保存",
                        );
                    }
                }
            });
            if let Some(name) = &other {
                ui.add(
                    Label::new(caption(format!(
                        "微信已加入「{name}」。如需转移，请先在原位置取消勾选微信并保存。"
                    )))
                    .wrap(),
                );
            }
            if self.policy.sources.contains(&Source::Outlook)
                && !self.settings.disabled.contains(&Source::Outlook)
                && !self.settings.roots.contains_key(&Source::Outlook)
                && ui.link("选择 Outlook 已导出的附件目录").clicked()
            {
                self.manage_source(Source::Outlook);
            }
            if self
                .policy
                .sources
                .difference(&self.settings.disabled)
                .any(|s| s.session())
            {
                ui.add(
                    Label::new(
                        RichText::new("会话可能包含对话、代码和工具输出，请核对备份位置。")
                            .size(13.)
                            .color(WARN),
                    )
                    .wrap(),
                );
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 12.;
                for media in Media::ALL {
                    let mut chosen = self.policy.media.contains(&media);
                    if ui.checkbox(&mut chosen, media.label()).changed() {
                        if chosen {
                            self.policy.media.insert(media);
                        } else {
                            self.policy.media.remove(&media);
                        }
                    }
                }
                if ui.button("全选类型").clicked() {
                    self.policy.media = Media::ALL.into();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("至少");
                ui.add(
                    egui::DragValue::new(&mut self.policy.minimum_days)
                        .range(1..=3650)
                        .suffix(" 天"),
                );
                ui.label("未修改");
                ui.add_space(12.);
                ui.label("附件至少");
                ui.add(
                    egui::DragValue::new(&mut self.policy.minimum_mib)
                        .range(0..=102400)
                        .suffix(" MiB"),
                );
                ui.label(caption("会话只看时间，不限大小"));
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(caption("快速设置"));
                for (name, days, size) in [
                    ("含小文件 · 满 1 天", 1, 0),
                    ("100 MiB · 满 30 天", 30, 100),
                    ("默认 · 满 90 天", 90, 1),
                ] {
                    if segment(
                        ui,
                        self.policy.minimum_days == days && self.policy.minimum_mib == size,
                        name,
                    )
                    .on_hover_text(format!("至少 {days} 天未修改，附件不小于 {size} MiB"))
                    .clicked()
                    {
                        self.policy.minimum_days = days;
                        self.policy.minimum_mib = size;
                    }
                }
            });
        });
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("自动备份"));
                pill(
                    ui,
                    if self.policy.scheduled != p.policy.scheduled {
                        if self.policy.scheduled {
                            "待开启"
                        } else {
                            "待关闭"
                        }
                    } else if p.policy.scheduled {
                        "已开启"
                    } else {
                        "已关闭"
                    },
                    self.policy.scheduled,
                );
                right(ui, |ui| {
                    let allow = writable || self.policy.scheduled;
                    switch(
                        ui,
                        allow,
                        &mut self.policy.scheduled,
                        "Modleaf 运行时自动备份",
                    );
                    ui.label(caption("Modleaf 运行时"));
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("备份间隔");
                ui.add(
                    egui::DragValue::new(&mut self.policy.interval_hours)
                        .range(1..=720)
                        .suffix(" 小时"),
                );
                ui.add_space(12.);
                ui.label("预览保留");
                ui.add(
                    egui::DragValue::new(&mut self.policy.cache_hours)
                        .range(1..=720)
                        .suffix(" 小时"),
                );
                ui.label(caption("到期只清理未编辑的预览"));
            });
            if self.policy.scheduled && self.policy != p.policy {
                note(
                    ui,
                    true,
                    "保存后，如果还没备份过或已到间隔时间，可能立即开始备份。",
                );
            }
            if self.policy.scheduled
                && p.backend.direct()
                && !self.settings.remembered.contains(&p.target)
            {
                ui.add(Label::new(caption("若连接需要密码，临时密码只在本次运行有效。可在「存储位置」里选择存入钥匙串。")).wrap());
            }
        });
        if old != self.policy {
            self.library.scan = None;
        }
        let changed = self.policy != p.policy;
        let conflict = other.is_some() && self.policy.sources.contains(&Source::Wechat);
        let issue = scope_issue(&self.policy, &self.settings);
        let valid = self.policy.validate().is_ok()
            && !conflict
            && (!self.policy.scheduled || (issue.is_none() && writable));
        let can_run = idle && issue.is_none() && !conflict;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(can_run, egui::Button::new("仅扫描"))
                .on_hover_text("使用当前条件检查本机，无需保存，也不上传")
                .clicked()
            {
                let policy = self.policy.clone();
                self.start(
                    "扫描符合条件的文件",
                    true,
                    move |state, s, task| {
                        let report = state.scan(&s, &policy, &task)?;
                        Ok(Outcome::Scanned(Box::new(policy), report))
                    },
                );
            }
            if ui
                .add_enabled(changed && idle && valid, primary("保存计划"))
                .clicked()
            {
                let mut updated = p.clone();
                updated.policy = self.policy.clone();
                let mut s = self.settings.clone();
                match s.upsert(updated) {
                    Err(e) => self.error(e),
                    Ok(()) => {
                        if self.save(s) {
                            self.housekeeping = None;
                            self.report(
                                false,
                                if self.policy.scheduled {
                                    "计划已保存，自动备份已开启"
                                } else {
                                    "计划已保存，自动备份已关闭"
                                },
                            );
                        }
                    }
                }
            }
            if changed && ui.button("还原修改").clicked() {
                self.policy = p.policy.clone();
                self.library.scan = None;
            }
            if ui
                .add_enabled(!changed && can_run && writable, primary("备份一次"))
                .on_hover_text("按最新保存的条件重新扫描并备份，原件不变")
                .clicked()
            {
                self.operation(OperationKind::Backup(None));
            }
            if changed {
                pill(ui, "有修改待保存", true);
            }
            if !changed && self.library.scan.is_none() {
                if self
                    .attempt_cache
                    .as_ref()
                    .is_none_or(|(id, _)| id != &p.target)
                {
                    self.attempt_cache = Some((
                        p.target.clone(),
                        self.state.attempt(&p.target).ok().flatten(),
                    ));
                }
                if let Some((_, Some(t))) = self.attempt_cache.as_ref() {
                    ui.label(caption(format!("上次尝试  {}", date(*t))));
                }
            }
        });
        if let Some(why) = issue {
            ui.label(
                RichText::new(why)
                    .color(if changed { WARN } else { SOFT })
                    .size(13.),
            );
        } else if changed {
            ui.label(caption(
                "可以先扫描，保存计划后再备份。未保存的修改只保留到本次退出。",
            ));
        }
        if self.library.scan.is_some() {
            ui.horizontal(|ui| {
                if ui.button("收起扫描结果").clicked() {
                    self.library.scan = None;
                }
                ui.label(caption(
                    "备份时会按已保存的条件重新扫描，搜索只筛选下方显示。",
                ));
            });
        }
        self.show_scan(ui);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_empty_disabled_and_unconfigured_scopes() {
        let mut s = Settings::default();
        let mut policy = Policy::default();
        assert!(scope_issue(&policy, &s).is_some());
        policy.sources.insert(Source::Outlook);
        assert!(scope_issue(&policy, &s).is_some());
        s.roots
            .insert(Source::Outlook, PathBuf::from("/mock-export"));
        assert_eq!(scope_issue(&policy, &s), None);
        s.disabled.insert(Source::Outlook);
        assert!(scope_issue(&policy, &s).is_some());
        policy.sources.insert(Source::Codex);
        policy.media = [Media::Document].into();
        assert!(scope_issue(&policy, &s).is_some());
        policy.media.insert(Media::Resource);
        assert_eq!(scope_issue(&policy, &s), None);
        policy.media.clear();
        assert!(scope_issue(&policy, &s).is_some());
    }
}
