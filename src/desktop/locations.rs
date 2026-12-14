use super::*;

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum FormPage {
    #[default]
    Import,
    Server,
    Folder,
}
pub(super) struct ConnectionForm {
    tab: FormPage,
    network: Network,
    label: String,
    directory: String,
    expected: Option<String>,
    secret: Zeroizing<String>,
    legacy: Option<PathBuf>,
    mount: Option<PathBuf>,
    folder: Option<PathBuf>,
    password: Zeroizing<String>,
    password_target: Option<String>,
    external: Option<PathBuf>,
}
impl Default for ConnectionForm {
    fn default() -> Self {
        Self {
            tab: FormPage::Import,
            network: Network::default(),
            label: String::new(),
            directory: Policy::default().directory,
            expected: None,
            secret: Zeroizing::new(String::new()),
            legacy: None,
            mount: None,
            folder: None,
            password: Zeroizing::new(String::new()),
            password_target: None,
            external: None,
        }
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
    pub(super) fn choose_location(&mut self, ui: &mut Ui) -> bool {
        let Some(p) = self.selected().cloned() else {
            full(ui, |ui| {
                row(
                    ui,
                    "先选择归档位置",
                    "可以导入 Harborleaf 的清单，连接网盘，或从本地文件夹开始。",
                );
                if ui.add(primary("设置存储位置")).clicked() {
                    self.navigate(Page::Locations);
                }
            });
            return false;
        };
        let mut selected = p.target.clone();
        ui.horizontal(|ui| {
            ui.label(caption("当前位置"));
            ui.add_enabled_ui(!self.busy(), |ui| {
                egui::ComboBox::from_id_salt("active-storage")
                    .width(207.)
                    .selected_text(&p.label)
                    .show_ui(ui, |ui| {
                        for loc in &self.settings.profiles {
                            ui.selectable_value(&mut selected, loc.target.clone(), &loc.label);
                        }
                    });
            });
            pill(ui, p.backend.label(), p.backend.writable());
            if p.backend.direct() {
                pill(
                    ui,
                    if self.settings.remembered.contains(&p.target) {
                        "钥匙串"
                    } else if self.transient.contains_key(&p.target) {
                        "本次凭据"
                    } else {
                        "未保存凭据"
                    },
                    false,
                );
            }
            right(ui, |ui| {
                if ui.link("管理位置").clicked() {
                    self.navigate(Page::Locations);
                }
            });
        });
        if selected != p.target {
            self.select_target(&selected);
            return false;
        }
        true
    }
    fn select_target(&mut self, id: &str) {
        let mut s = self.settings.clone();
        s.selected = Some(id.into());
        if self.save(s) {
            self.storage.password.clear();
            self.storage.password_target = None;
        }
    }
    pub(super) fn locations(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "存储位置",
            "归档位置保存在本机。导入旧清单后可以沿用原网盘目录。",
        );
        if !self.settings.profiles.is_empty() {
            let targets = self.settings.profiles.clone();
            for p in targets {
                ui.push_id(&p.target, |ui| self.location(ui, &p));
            }
            ui.add_space(6.);
        }
        ui.horizontal(|ui| {
            for (page, label) in [
                (FormPage::Import, "导入 Harborleaf"),
                (FormPage::Server, "连接服务器"),
                (FormPage::Folder, "本地文件夹"),
            ] {
                if ui
                    .selectable_label(self.storage.tab == page, label)
                    .clicked()
                    && self.storage.tab != page
                {
                    self.storage = ConnectionForm {
                        tab: page,
                        ..Default::default()
                    };
                }
            }
        });
        ui.add_space(3.);
        match self.storage.tab {
            FormPage::Import => self.import_form(ui),
            FormPage::Server | FormPage::Folder => self.new_location(ui),
        }
    }
    fn location(&mut self, ui: &mut Ui, p: &Profile) {
        let active = self.settings.selected.as_ref() == Some(&p.target);
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title(&p.label));
                pill(ui, p.backend.label(), active);
                right(ui, |ui| {
                    if active {
                        if ui.button("查看归档").clicked() {
                            self.navigate(Page::Library);
                        }
                        if ui
                            .add_enabled(
                                !self.busy() && p.backend.writable(),
                                egui::Button::new("备份计划"),
                            )
                            .clicked()
                        {
                            self.navigate(Page::Plans);
                        }
                    } else if ui
                        .add_enabled(!self.busy(), primary("切换到此处"))
                        .clicked()
                    {
                        self.select_target(&p.target);
                    }
                });
            });
            match &p.backend {
                Backend::Folder { vault } | Backend::Mounted { vault, .. } => {
                    ui.label(caption(vault.display().to_string()));
                }
                Backend::Server { connection } => {
                    ui.label(caption(format!(
                        "{}    {}",
                        connection.endpoint, p.policy.directory
                    )));
                }
                Backend::Detached => {
                    ui.label(caption("现有清单可供搜索。取回和备份需要连接原服务器。"));
                }
            }
            if !p.backend.writable() {
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("为此归档设置直连…"))
                    .clicked()
                {
                    match self.state.suggested_network(p) {
                        Ok(n) => {
                            self.storage = ConnectionForm {
                                tab: FormPage::Server,
                                label: p.label.clone(),
                                directory: p.policy.directory.clone(),
                                expected: Some(p.target.clone()),
                                network: n.unwrap_or_default(),
                                ..Default::default()
                            };
                        }
                        Err(e) => self.error(e),
                    }
                }
                ui.label(caption(
                    "可离线搜索清单。取回文件前请挂载原目录或设置直连。上传与释放需要直连。",
                ));
            } else if p.backend.direct() {
                let saved = self.settings.remembered.contains(&p.target);
                let temporary = self.transient.contains_key(&p.target);
                ui.horizontal(|ui| {
                    let state = if saved {
                        "已在钥匙串保存"
                    } else if temporary {
                        "本次运行有效"
                    } else {
                        "未保存密码"
                    };
                    ui.label(caption(state));
                    if ui
                        .add_enabled(!self.busy(), egui::Button::new("设置密码或密钥口令"))
                        .clicked()
                    {
                        self.storage.password = Zeroizing::new(String::new());
                        self.storage.password_target = Some(p.target.clone());
                    }
                    if (saved || temporary)
                        && ui
                            .add_enabled(!self.busy(), egui::Button::new("忘记凭据"))
                            .clicked()
                    {
                        self.forget(p);
                    }
                });
                if self.storage.password_target.as_deref() == Some(p.target.as_str()) {
                    ui.add(
                        TextEdit::singleline(&mut *self.storage.password)
                            .password(true)
                            .hint_text("不会写入配置文件")
                            .desired_width(300.),
                    );
                    ui.horizontal_wrapped(|ui| {
                        let available = !self.busy() && !self.storage.password.is_empty();
                        if ui.add_enabled(available, primary("仅本次使用")).clicked() {
                            self.transient.insert(
                                p.target.clone(),
                                std::mem::take(&mut self.storage.password),
                            );
                            self.storage.password_target = None;
                            self.report(false, "本次运行将使用新凭据");
                        }
                        if ui
                            .add_enabled(available, egui::Button::new("保存在 macOS 钥匙串"))
                            .clicked()
                        {
                            let key = std::mem::take(&mut self.storage.password);
                            let target = p.target.clone();
                            self.storage.password_target = None;
                            self.transient.remove(&target);
                            self.start(
                                "写入 Modleaf 钥匙串",
                                false,
                                move |state, mut s, _| {
                                    let old = s.clone();
                                    ensure!(state.settings()? == s, "设置发生变化，请刷新后再保存");
                                    modleaf_platform::remember(&target, &key)?;
                                    s.remembered.insert(target);
                                    state
                                        .save_checked(Some(&old), &s)
                                        .context("钥匙串已保存，请刷新并检查此位置的凭据设置")?;
                                    Ok(Outcome::Settings("已保存在 Modleaf 的钥匙串条目中".into()))
                                },
                            );
                        }
                        if ui.button("取消").clicked() {
                            self.storage.password = Zeroizing::new(String::new());
                            self.storage.password_target = None;
                        }
                    });
                }
            }
            if active {
                ui.collapsing("恢复外接盘的 WhatsApp 副本",|ui|{
                    browse(ui,"副本目录",&mut self.storage.external,false);
                    ui.label(caption("选择包含 attachment 和 record.json 的项目目录。相同路径已有不同文件时，保留原件。"));
                    if ui.add_enabled(!self.busy()&&self.storage.external.is_some(),egui::Button::new("从副本恢复")).clicked(){
                        let folder=self.storage.external.clone().unwrap();let key=p.target.clone();
                        self.start("从外接盘取回",true,move|state,s,task|{
                            let path=state.external_restore(&s,&key,&folder,&task)?;
                            Ok(Outcome::Updated(format!("已恢复到 {}",path.display()),vec![]))
                        });
                    }
                });
            }
        });
    }
    fn forget(&mut self, p: &Profile) {
        self.transient.remove(&p.target);
        let target = p.target.clone();
        if !self.settings.remembered.contains(&p.target) {
            self.report(false, "已清除本次凭据");
            return;
        }
        self.start("忘记密码", false, move |state, mut s, _| {
            let old = s.clone();
            ensure!(state.settings()? == s, "设置已变化，请刷新后重试");
            modleaf_platform::forget(&target)?;
            s.remembered.remove(&target);
            state.save_checked(Some(&old), &s)?;
            Ok(Outcome::Settings("已忘记这条 Modleaf 凭据".into()))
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

impl Desktop {
    fn new_location(&mut self, ui: &mut Ui) {
        let server = self.storage.tab == FormPage::Server;
        full(ui, |ui| {
            if server {
                row(
                    ui,
                    "直连网盘",
                    "支持 HTTPS WebDAV、SFTP、FTPS 和 FTP。优先使用加密连接。",
                );
            } else {
                row(
                    ui,
                    "使用已有文件夹",
                    "适合本地试用和独立磁盘备份。此方式保留原件，不提供释放操作。",
                );
            }
            let expected = self.storage.expected.is_some();
            if expected {
                note(
                    ui,
                    false,
                    "正在连接已有归档。只有地址、账号和目录都与原记录一致时才会接入。",
                );
            }
            field(ui, "位置名称", &mut self.storage.label, "例如  我的网盘");
            if server {
                let n = &mut self.storage.network;
                field(
                    ui,
                    "服务器地址",
                    &mut n.endpoint,
                    "https://drive.example.com/dav/",
                );
                field(ui, "用户名", &mut n.username, "不需要时可留空");
                field(ui, "远程根目录", &mut n.root, "可留空");
                if n.endpoint.starts_with("sftp://") {
                    browse(ui, "known_hosts", &mut n.known_hosts, true);
                    browse(ui, "私钥文件", &mut n.key_file, true);
                    ui.label(caption(
                        "SFTP 会验证主机密钥。请提前核对 known_hosts 中的指纹。",
                    ));
                }
                if n.endpoint.starts_with("ftp://") || n.endpoint.starts_with("http://") {
                    note(
                        ui,
                        true,
                        "这个地址使用明文连接。请仅在自己控制的本地网络中使用。",
                    );
                }
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [100., 28.],
                        Label::new(caption("密码或口令")).halign(Align::Min),
                    );
                    ui.add(
                        TextEdit::singleline(&mut *self.storage.secret)
                            .password(true)
                            .hint_text("仅本次运行使用。保存后可另选钥匙串。")
                            .margin(Margin::symmetric(9, 7))
                            .desired_width(f32::INFINITY),
                    );
                });
            } else {
                browse(ui, "存放位置", &mut self.storage.folder, false);
            }
            ui.add_enabled_ui(!expected, |ui| {
                field(
                    ui,
                    "归档子目录",
                    &mut self.storage.directory,
                    "Harborleaf-Archive",
                );
            });
            ui.label(caption(
                "沿用 v1 存储格式。保存连接后，可以在归档文件中同步清单或设置新计划。",
            ));
            ui.horizontal(|ui| {
                if ui.add_enabled(!self.busy(), primary("保存位置")).clicked()
                    && let Err(e) = self.add_location(server)
                {
                    self.error(e);
                }
                if ui.button("清空表单").clicked() {
                    let tab = self.storage.tab;
                    self.storage = ConnectionForm {
                        tab,
                        ..Default::default()
                    };
                }
            });
        });
    }
    fn add_location(&mut self, server: bool) -> Result<()> {
        let f = &self.storage;
        let label = f.label.trim().to_owned();
        ensure!(
            !label.is_empty() && !label.chars().any(char::is_control),
            "请填写存储位置名称"
        );
        let policy = Policy {
            directory: f.directory.trim().to_owned(),
            ..Policy::default()
        };
        policy.validate()?;
        let mut p = if server {
            let mut n = f.network.clone();
            if !n.endpoint.starts_with("sftp://") {
                n.known_hosts = None;
                n.key_file = None;
            }
            Profile::server(label, n, policy)?
        } else {
            let base = f.folder.as_ref().context("请选择归档位置")?;
            let dir = files::absolute(base)?.join(&policy.directory);
            ensure!(
                !dir.starts_with(&self.state.data) && !self.state.data.starts_with(&dir),
                "目录与 Modleaf 重叠"
            );
            for src in Source::ALL {
                if let Ok(root) = self.state.source(&self.settings, src) {
                    ensure!(
                        !dir.starts_with(&root) && !root.starts_with(&dir),
                        "归档目录与来源重叠"
                    );
                }
            }
            Profile::folder(label, base, policy)?
        };
        if let Some(expected) = &f.expected {
            ensure!(
                *expected == p.target,
                "位置标识不一致，请核对地址、用户名和远程目录。已有配置未改动"
            )
        }
        let mut s = self.settings.clone();
        if let Some(old) = s
            .profiles
            .iter()
            .find(|existing| existing.target == p.target)
        {
            ensure!(!old.backend.writable(), "该位置已存在，请直接切换到此位置");
            p.policy = old.policy.clone();
            p.previous = old.previous.clone();
        }
        s.upsert(p.clone())?;
        self.state.save_checked(Some(&self.settings), &s)?;
        if server && !self.storage.secret.is_empty() {
            self.transient
                .insert(p.target, std::mem::take(&mut self.storage.secret));
        }
        self.apply(s);
        self.storage = ConnectionForm::default();
        self.navigate(Page::Plans);
        self.report(
            false,
            "位置已保存，尚未上传文件。选择来源和筛选条件后可先扫描。",
        );
        Ok(())
    }

    pub(super) fn plans(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "备份计划",
            "先扫描符合条件的文件，再决定是否上传。定时任务只做备份。",
        );
        if !self.choose_location(ui) {
            return;
        }
        let p = self.selected().unwrap().clone();
        if !p.backend.writable() {
            note(
                ui,
                true,
                "当前位置只能浏览或取回。请先在存储位置为此归档设置直连。",
            );
        }
        let persisted = p.policy.clone();
        ui.add_space(3.);
        full(ui, |ui| {
            ui.label(title("应用和内容"));
            ui.horizontal_wrapped(|ui| {
                for src in Source::ALL {
                    let enabled = !self.settings.disabled.contains(&src);
                    let mut selected = self.policy.sources.contains(&src);
                    let label = if enabled {
                        src.label().into()
                    } else {
                        format!("{}（停用）", src.label())
                    };
                    if ui
                        .add_enabled(
                            enabled || selected,
                            egui::Checkbox::new(&mut selected, label),
                        )
                        .changed()
                    {
                        if selected {
                            self.policy.sources.insert(src);
                        } else {
                            self.policy.sources.remove(&src);
                        }
                    }
                }
            });
            if self.policy.sources.contains(&Source::Outlook)
                && !self.settings.roots.contains_key(&Source::Outlook)
                && ui.link("选择 Outlook 已导出的附件目录").clicked()
            {
                self.page = Page::Hub;
                self.selected_source = Some(Source::Outlook);
            }
            if self.policy.sources.iter().any(|s| s.session()) {
                note(
                    ui,
                    true,
                    "会话备份可能包括对话、代码和工具输出。请确认所选位置适合存放这些内容。",
                );
            }
            ui.horizontal_wrapped(|ui| {
                for media in Media::ALL {
                    let mut enabled = self.policy.media.contains(&media);
                    if ui.checkbox(&mut enabled, media.label()).changed() {
                        if enabled {
                            self.policy.media.insert(media);
                        } else {
                            self.policy.media.remove(&media);
                        }
                    }
                }
            });
            ui.separator();
            ui.horizontal_wrapped(|ui| {
                ui.label("至少");
                ui.add(egui::DragValue::new(&mut self.policy.minimum_days).range(1..=3650));
                ui.label("天未修改");
                ui.add_space(12.);
                ui.label("附件至少");
                ui.add(egui::DragValue::new(&mut self.policy.minimum_mib).range(0..=102400));
                ui.label("MiB");
            });
            ui.horizontal_wrapped(|ui| {
                if ui.button("含小文件 · 满 1 天").clicked() {
                    self.policy.minimum_days = 1;
                    self.policy.minimum_mib = 0;
                }
                if ui.button("恢复默认范围").clicked() {
                    let defaults = Policy::default();
                    self.policy.minimum_days = defaults.minimum_days;
                    self.policy.minimum_mib = defaults.minimum_mib;
                }
                ui.label(caption("会话以最近活动时间为准。"));
            });
        });
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("自动备份"));
                right(ui, |ui| {
                    ui.add_enabled(
                        p.backend.writable(),
                        egui::Checkbox::new(&mut self.policy.scheduled, "Modleaf 运行时自动备份"),
                    );
                });
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("间隔");
                ui.add(egui::DragValue::new(&mut self.policy.interval_hours).range(1..=720));
                ui.label("小时");
                ui.add_space(15.);
                ui.label("预览保留");
                ui.add(egui::DragValue::new(&mut self.policy.cache_hours).range(1..=720));
                ui.label("小时");
            });
            ui.label(caption(
                "到期后清理未编辑的预览。定时备份不会删除微信或其他应用中的原件。",
            ));
        });
        let changed = persisted != self.policy;
        let usable = !self.busy();
        let any = self
            .policy
            .sources
            .iter()
            .any(|src| !self.settings.disabled.contains(src));
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(changed && usable, primary("保存计划"))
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
                            self.library.scan = None;
                            self.report(false, "备份计划已保存");
                        }
                    }
                }
            }
            if changed && ui.button("还原修改").clicked() {
                self.policy = persisted;
            }
            if ui
                .add_enabled(any && usable, egui::Button::new("仅扫描"))
                .clicked()
            {
                let policy = self.policy.clone();
                self.start(
                    "扫描符合条件的文件",
                    true,
                    move |state, s, task| Ok(Outcome::Scanned(state.scan(&s, &policy, &task)?)),
                );
            }
            if ui
                .add_enabled(
                    !changed && usable && any && p.backend.writable(),
                    primary("备份一次"),
                )
                .clicked()
            {
                self.operation(OperationKind::Backup(None));
            }
            if changed {
                ui.label(caption("保存后方可备份"));
            } else if !any {
                ui.label(caption("请选择应用"));
            } else if let Ok(Some(t)) = self.state.attempt(&p.target) {
                ui.label(caption(format!("上次尝试  {}", date(t))));
            }
        });
        self.show_scan(ui);
    }
}
