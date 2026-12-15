use super::*;
mod editor;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Probe {
    Saved,
    Editor,
    Password,
}

#[derive(Clone)]
pub(super) struct Check {
    when: String,
    result: Result<bool, (String, Option<Fix>)>,
}
impl Check {
    fn new(result: Result<bool>) -> Self {
        Self {
            when: chrono::Local::now().format("%H:%M:%S").to_string(),
            result: result.map_err(|e| feedback::describe(&format!("{e:#}"))),
        }
    }
    fn description(&self) -> &str {
        match &self.result {
            Ok(true) => "连接成功，已找到归档清单目录。未读取文件内容。",
            Ok(false) => "位置可访问，还没有清单目录。首次备份时会创建。已有归档请核对目录。",
            Err((line, _)) => line,
        }
    }
    fn show(&self, ui: &mut Ui) {
        ui.horizontal_top(|ui| {
            let warning = self.result.is_err();
            if warning {
                badge(ui, "测试失败", WARN, CREAM);
            } else if matches!(self.result, Ok(false)) {
                badge(ui, "尚无清单", BLUE, SKY)
            } else {
                badge(ui, "测试通过", LEAF, MINT)
            }
            ui.vertical(|ui| {
                ui.add(
                    Label::new(
                        RichText::new(format!("{}   {}", self.when, self.description()))
                            .color(if warning { WARN } else { SOFT })
                            .size(13.5),
                    )
                    .wrap(),
                );
            });
        });
    }
}

pub(super) enum Confirm {
    Forget(String),
    Remove(String),
    Unbind(Binding),
}
#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum FormPage {
    #[default]
    Server,
    Folder,
}
#[derive(Default)]
pub(super) struct ConnectionForm {
    tab: FormPage,
    network: Network,
    label: String,
    directory: String,
    expected: Option<String>,
    secret: Zeroizing<String>,
    legacy: Option<PathBuf>,
    recently_imported: BTreeSet<String>,
    mount: Option<PathBuf>,
    folder: Option<PathBuf>,
    password_target: Option<String>,
    external: Option<PathBuf>,
    check: Option<Check>,
    pub problem: Option<String>,
    pub show_import: bool,
    focus: bool,
}
impl ConnectionForm {
    pub(super) fn clear_private(&mut self) {
        self.secret = Zeroizing::new(String::new());
        self.password_target = None;
        self.check = None;
        self.problem = None;
        self.expected = None;
    }
}
impl Desktop {
    pub(super) fn import_old(&mut self, root: PathBuf, mount: Option<PathBuf>) {
        if self.busy() {
            return;
        }
        self.start(
            "导入 Harborleaf 清单，旧目录保持原样",
            false,
            move |state, _, _| Ok(Outcome::Imported(state.import(&root, mount.as_deref())?)),
        );
    }

    pub(super) fn finish_import(&mut self, report: MigrationReport) {
        let previous: BTreeMap<_, _> = self
            .settings
            .profiles
            .iter()
            .map(|p| (p.target.clone(), p.backend.clone()))
            .collect();
        if !self.reload() {
            return;
        }
        // An import can also reconnect a previously detached catalog. Never switch
        // the default destination or show a different catalog just because it was open.
        self.storage.recently_imported = self
            .settings
            .profiles
            .iter()
            .filter(|p| p.previous.is_some() && previous.get(&p.target) != Some(&p.backend))
            .map(|p| p.target.clone())
            .collect();
        if self.page == Page::Locations && self.dialog.is_none() && report.profiles > 0 {
            self.storage.show_import = false;
            if self.settings.profiles.len() == 1 {
                self.navigate(Page::Library);
            } else {
                self.top_next = true;
            }
        }
        let mut text = format!(
            "新导入 {} 条，已有 {} 条。",
            report.inserted, report.existing
        );
        if report.paused > 0 {
            text.push_str(&format!("导入的 {} 份计划已暂停。", report.paused));
        }
        if report.invalid > 0 {
            text.push_str(&format!("跳过 {} 项异常记录。", report.invalid));
        }
        if report.conflicts > 0 {
            text.push_str(&format!("保留 {} 条冲突记录的本机版本。", report.conflicts));
        }
        if report.wechat_conflicts > 0 {
            text.push_str(&format!(
                "有 {} 个微信目标冲突，请检查备份计划。",
                report.wechat_conflicts
            ));
        }
        if report.pending > 0 {
            text.push_str(&format!(
                "有 {} 项待恢复，请查看归档文件里的安全恢复。",
                report.pending
            ));
        }
        self.report(
            report.pending + report.invalid + report.conflicts + report.wechat_conflicts > 0,
            text,
        );
    }

    pub(super) fn choose_location(&mut self, ui: &mut Ui) -> bool {
        let Some(p) = self.selected().cloned() else {
            full(ui, |ui| {
                row(
                    ui,
                    "先选一个存储位置",
                    "可以使用本地文件夹、连接网盘，或导入 Harborleaf 清单。以后能在这里切换。",
                );
                if ui.add(primary("设置存储位置")).clicked() {
                    self.navigate(Page::Locations);
                }
            });
            return false;
        };
        let mut chosen = p.target.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label(caption("当前位置"));
            ui.add_enabled_ui(!self.busy(), |ui| {
                egui::ComboBox::from_id_salt("active-storage")
                    .width(174.)
                    .wrap_mode(egui::TextWrapMode::Truncate)
                    .selected_text(&p.label)
                    .show_ui(ui, |ui| {
                        for loc in &self.settings.profiles {
                            ui.selectable_value(&mut chosen, loc.target.clone(), &loc.label);
                        }
                    });
            });
            pill(ui, p.backend.label(), p.backend.writable());
            if p.backend.direct() {
                let (state, on) = self.credential_state(&p);
                if ui
                    .add_enabled(
                        !self.busy(),
                        egui::Button::new(RichText::new(state).size(13.).color(if on {
                            LEAF
                        } else {
                            SOFT
                        }))
                        .frame(false),
                    )
                    .on_hover_text("管理此位置的密码或密钥口令")
                    .clicked()
                {
                    self.edit_password(&p);
                }
            }
            if ui.button("管理位置").clicked() {
                self.navigate(Page::Locations);
            }
            if !matches!(p.backend, Backend::Detached)
                && ui
                    .add_enabled(!self.busy(), egui::Button::new("测试连接"))
                    .on_hover_text("只测试目录，不上传或下载文件")
                    .clicked()
            {
                self.probe_saved(&p);
            }
        });
        if chosen != p.target {
            self.select_target(&chosen);
            return false;
        }
        true
    }
    pub(super) fn select_target(&mut self, id: &str) {
        let mut s = self.settings.clone();
        s.selected = Some(id.to_owned());
        let draft = self.selected().is_some_and(|p| p.policy != self.policy);
        if self.save(s) {
            self.storage.clear_private();
            self.storage.external = None;
            self.storage.recently_imported.remove(id);
            let Some(profile) = self.selected().cloned() else {
                return;
            };
            self.report_for(
                &profile,
                false,
                if draft {
                    "位置已切换。上个位置的修改保留到本次退出，切回可继续编辑。"
                } else {
                    "已切换存储位置"
                },
            );
        }
    }
    pub(super) fn credential_state(&self, p: &Profile) -> (&'static str, bool) {
        if self.transient.contains_key(&p.target) {
            (
                if self.settings.remembered.contains(&p.target) {
                    "临时密码优先"
                } else {
                    "仅本次有效"
                },
                true,
            )
        } else if self.settings.remembered.contains(&p.target) {
            ("已存钥匙串", true)
        } else {
            ("未设置密码", false)
        }
    }
    pub(super) fn probe_saved(&mut self, p: &Profile) {
        let key = self.transient.get(&p.target).cloned();
        self.probe_location(p.clone(), Probe::Saved, key);
    }
    fn probe_location(&mut self, p: Profile, scope: Probe, secret: Option<Zeroizing<String>>) {
        if self.busy() {
            return;
        }
        let key = p.target.clone();
        if scope == Probe::Saved {
            self.connections.remove(&key);
        } else {
            self.storage.check = None;
            self.storage.problem = None;
        }
        self.start("只读测试连接", false, move |state, s, _| {
            ensure!(s == state.settings()?, "设置发生变化，请刷新后重试");
            let result = match secret {
                Some(key) => p.probe(&key),
                None => crate::stored_secret(&s, &p).and_then(|key| p.probe(&key)),
            };
            Ok(Outcome::Checked(scope, p.target, Check::new(result)))
        });
        if let Some(job) = &mut self.job {
            job.location(key);
        }
    }
    pub(super) fn finish_probe(&mut self, scope: Probe, id: String, check: Check) {
        let warn = check.result.is_err();
        let fix = check.result.as_ref().err().and_then(|(_, fix)| *fix);
        let text = check.description().to_owned();
        self.notify(warn, text, fix);
        if scope == Probe::Saved {
            self.connections.insert(id, check);
            if self.page == Page::Locations {
                self.show_event = false;
            }
        } else {
            self.storage.check = Some(check);
            self.show_event = false;
        }
    }
    pub(super) fn locations(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.label(title("存储位置").size(24.));
            right(ui, |ui| {
                if ui
                    .add_enabled(!self.busy(), primary("连接服务器"))
                    .clicked()
                {
                    self.new_editor(FormPage::Server);
                }
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("添加文件夹"))
                    .clicked()
                {
                    self.new_editor(FormPage::Folder);
                }
            });
        });
        ui.label(caption(
            "测试连接只检查目录。每个位置都可以单独设置备份计划。",
        ));
        ui.add_space(5.);
        let mut targets = self.settings.profiles.clone();
        targets.sort_by_key(|p| {
            (
                !self.storage.recently_imported.contains(&p.target),
                self.settings.selected.as_ref() != Some(&p.target),
            )
        });
        if targets.is_empty() {
            full(ui, |ui| {
                row(
                    ui,
                    "选择文件的去处",
                    "本地文件夹适合先试一次。想把大文件放到网盘，请连接服务器。",
                );
                ui.label(caption(
                    "支持 WebDAV、SFTP、FTPS 和 FTP。只有直连并校验过的聊天附件可手动释放。",
                ));
            });
        }
        for p in targets {
            ui.push_id(&p.target, |ui| self.location(ui, &p));
        }
        ui.add_space(5.);
        ui.horizontal_wrapped(|ui| {
            ui.label(title("迁移与恢复"));
            if segment(ui, self.storage.show_import, "导入 Harborleaf").clicked() {
                self.storage.show_import = !self.storage.show_import;
            }
        });
        if self.storage.show_import {
            self.import_form(ui);
        } else {
            ui.label(caption(
                "仅复制本机清单和筛选设置。旧库保持原样，导入的自动计划保持关闭。",
            ));
        }
        if let Some(p) = self.selected().cloned() {
            ui.push_id(&p.target, |ui| {
                ui.collapsing("从外接盘恢复 WhatsApp 副本", |ui| {
                    browse(ui, "副本目录", &mut self.storage.external, false);
                    ui.label(caption(
                        "选择同时包含 attachment 和 record.json 的文件夹。已有同名文件会保留。",
                    ));
                    if ui
                        .add_enabled(
                            !self.busy() && self.storage.external.is_some(),
                            egui::Button::new("从副本恢复"),
                        )
                        .clicked()
                        && let Some(folder) = self.storage.external.clone()
                    {
                        let key = p.target.clone();
                        self.start("从外接盘取回", true, move |state, s, task| {
                            let path = state.external_restore(&s, &key, &folder, &task)?;
                            Ok(Outcome::Updated(
                                format!("已恢复到 {}", path.display()),
                                vec![],
                            ))
                        });
                        if let Some(job) = self.job.as_mut() {
                            job.location(p.target.clone());
                        }
                    }
                });
            });
        }
    }
    fn location(&mut self, ui: &mut Ui, p: &Profile) {
        let active = self.settings.selected.as_ref() == Some(&p.target);
        let idle = !self.busy();
        let remote = p.backend.direct();
        let only_index = matches!(p.backend, Backend::Detached);
        let imported = !active && self.storage.recently_imported.contains(&p.target);
        full(ui, |ui| {
            ui.horizontal(|ui| {
                if imported {
                    badge(ui, "刚导入", LEAF, MINT);
                }
                left_label(ui, ui.available_width() - 302., 31., title(&p.label))
                    .on_hover_text(&p.label);
                right(ui, |ui| {
                    if active {
                        pill(ui, "当前使用", true);
                    } else if ui
                        .add_enabled(idle, egui::Button::new("切换到此处"))
                        .clicked()
                    {
                        self.select_target(&p.target);
                    }
                    pill(ui, p.backend.label(), false);
                    if p.policy.scheduled {
                        badge(ui, "自动备份", BLUE, SKY);
                    }
                });
            });
            match &p.backend {
                Backend::Folder { vault } | Backend::Mounted { vault, .. } => {
                    ui.add(
                        Label::new(caption(vault.display().to_string()))
                            .wrap()
                            .selectable(true),
                    );
                }
                Backend::Server { connection } => {
                    let address = if connection.root.is_empty() || connection.root == "/" {
                        connection.endpoint.to_owned()
                    } else {
                        format!("{}   ·   {}", connection.endpoint, connection.root)
                    };
                    ui.add(
                        Label::new(caption(format!("{}   /   {}", address, p.policy.directory)))
                            .wrap()
                            .selectable(true),
                    );
                    let (state, on) = self.credential_state(p);
                    ui.horizontal_wrapped(|ui| {
                        status(ui, state, if on { LEAF } else { SOFT });
                        if ui
                            .add_enabled(idle, egui::Button::new("设置密码"))
                            .on_hover_text("仅本次使用，或保存到钥匙串")
                            .clicked()
                        {
                            self.edit_password(p);
                        }
                        if on
                            && ui
                                .add_enabled(idle, egui::Button::new("忘记凭据…"))
                                .clicked()
                        {
                            self.dialog = Some(Dialog::Confirm(Confirm::Forget(p.target.clone())));
                        }
                        if connection.endpoint.starts_with("http://")
                            || connection.endpoint.starts_with("ftp://")
                        {
                            badge(ui, "明文连接", WARN, CREAM);
                        }
                    });
                }
                Backend::Detached => {
                    ui.label(caption(
                        "仅可在本机搜索清单。连接原服务器后即可备份和取回。",
                    ));
                }
            }
            if let Some(check) = self.connections.get(&p.target).cloned() {
                check.show(ui);
                #[cfg(target_os = "macos")]
                if matches!(check.result, Err((_, Some(Fix::Network))))
                    && ui.button("本地网络设置…").clicked()
                {
                    self.privacy_settings("Privacy_LocalNetwork");
                }
            }
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                if !active
                    && ui
                        .add_enabled(
                            idle,
                            if imported {
                                primary("切换并查看归档")
                            } else {
                                egui::Button::new("切换并查看归档")
                            },
                        )
                        .clicked()
                {
                    self.select_target(&p.target);
                    if self.settings.selected.as_ref() == Some(&p.target) {
                        self.navigate(Page::Library);
                    }
                }
                if !only_index
                    && ui
                        .add_enabled(
                            idle,
                            primary(if self.connections.contains_key(&p.target) {
                                "重新测试"
                            } else {
                                "测试连接"
                            }),
                        )
                        .clicked()
                {
                    self.probe_saved(p);
                }
                if !p.backend.writable()
                    && ui
                        .add_enabled(
                            idle,
                            if imported {
                                egui::Button::new("连接原服务器…")
                            } else {
                                primary("连接原服务器…")
                            },
                        )
                        .clicked()
                {
                    self.edit_location(p);
                }
                if active {
                    if ui.button("查看归档").clicked() {
                        self.navigate(Page::Library);
                    }
                    if p.backend.writable() && ui.button("备份计划").clicked() {
                        self.navigate(Page::Plans);
                    }
                }
                if p.backend.writable()
                    && ui
                        .add_enabled(
                            idle,
                            egui::Button::new(if remote {
                                "编辑位置…"
                            } else {
                                "重命名…"
                            }),
                        )
                        .clicked()
                {
                    self.edit_location(p);
                }
                if ui
                    .add_enabled(idle, egui::Button::new("移除位置…").frame(false))
                    .clicked()
                {
                    self.dialog = Some(Dialog::Confirm(Confirm::Remove(p.target.clone())));
                }
            });
        });
    }
    fn import_form(&mut self, ui: &mut Ui) {
        let folder = self
            .storage
            .legacy
            .clone()
            .unwrap_or_else(|| self.state.legacy());
        full(ui, |ui| {
            row(
                ui,
                "沿用现有归档",
                "复制清单、恢复记录和筛选条件。旧目录及密码保持原样，导入的定时计划默认暂停。",
            );
            ui.label(caption(folder.display().to_string()));
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!self.busy(), primary("导入清单")).clicked() {
                    self.import_old(folder.clone(), self.storage.mount.clone());
                }
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("只检查"))
                    .clicked()
                {
                    let dir = folder.clone();
                    self.start("只读检查旧清单", false, move |_, _, _| {
                        let r = audit(&dir)?;
                        Ok(Outcome::Message(format!(
                            "有效清单 {} 份，异常 {} 份，去重后 {} 个对象，待恢复 {} 项",
                            r.valid, r.invalid, r.unique_objects, r.pending
                        )))
                    });
                }
                if ui.button("选择旧目录…").clicked()
                    && let Some(dir) = rfd::FileDialog::new()
                        .set_title("选择 AttachmentArchive 目录")
                        .pick_folder()
                {
                    self.storage.legacy = Some(dir);
                }
                if self.storage.legacy.is_some() && ui.button("使用默认路径").clicked() {
                    self.storage.legacy = None;
                }
            });
            ui.collapsing("手动指定旧版挂载点", |ui| {
                ui.label(caption(
                    "默认按 Harborleaf 连接查找。挂载点仅供读取已归档的内容。",
                ));
                browse(ui, "挂载位置", &mut self.storage.mount, false);
            });
        });
        note(
            ui,
            false,
            "网盘上已归档的文件无需重新上传。旧版 Harborleaf 若仍在运行，请在这里开启新计划前先停用旧计划。",
        );
    }
}
