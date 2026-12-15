use super::*;

// A password must not be recoverable with Undo in a later dialog or
// when the same widget is reused for a different server.
fn discard_password_history(response: &egui::Response) {
    if let Some(mut state) = egui::TextEdit::load_state(&response.ctx, response.id) {
        state.clear_undoer();
        egui::TextEdit::store_state(&response.ctx, response.id, state);
    }
}

impl Desktop {
    pub(super) fn new_editor(&mut self, tab: FormPage) {
        self.storage.clear_private();
        self.storage.tab = tab;
        self.storage.label = String::new();
        self.storage.directory = Policy::default().directory;
        self.storage.network = Network::default();
        self.storage.folder = None;
        self.storage.focus = true;
        self.dialog = Some(Dialog::Location);
    }
    pub(super) fn edit_location(&mut self, p: &Profile) {
        let folder = matches!(p.backend, Backend::Folder { .. });
        let network = match &p.backend {
            Backend::Server { connection } => connection.clone(),
            _ if folder => Network::default(),
            _ => match self.state.suggested_network(p) {
                Ok(connection) => connection.unwrap_or_default(),
                Err(e) => {
                    self.error(e);
                    return;
                }
            },
        };
        self.new_editor(if folder {
            FormPage::Folder
        } else {
            FormPage::Server
        });
        self.storage.expected = Some(p.target.clone());
        self.storage.label = p.label.clone();
        self.storage.directory = p.policy.directory.clone();
        self.storage.network = network;
    }
    pub(in crate::desktop) fn edit_password(&mut self, p: &Profile) {
        self.storage.clear_private();
        self.storage.password_target = Some(p.target.clone());
        self.storage.focus = true;
        self.dialog = Some(Dialog::Secret);
    }
    fn editor_feedback(&mut self, ui: &mut Ui) {
        if self.busy() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(caption("正在检查，请稍候…"));
            });
        }
        if let Some(check) = &self.storage.check {
            check.show(ui);
            #[cfg(target_os = "macos")]
            if matches!(check.result, Err((_, Some(Fix::Network))))
                && ui.button("本地网络设置…").clicked()
            {
                self.privacy_settings("Privacy_LocalNetwork");
            }
        }
        if let Some(problem) = &self.storage.problem {
            note(ui, true, problem);
        }
    }

    pub(in crate::desktop) fn password_editor(&mut self, ui: &mut Ui) -> bool {
        let Some(profile) = self
            .settings
            .profiles
            .iter()
            .find(|p| Some(&p.target) == self.storage.password_target.as_ref())
            .cloned()
        else {
            return true;
        };
        let busy = self.busy();
        row(
            ui,
            "设置密码",
            &format!("{}   ·   {}", profile.label, profile.backend.label()),
        );
        if let Backend::Server { connection } = &profile.backend {
            ui.add(
                Label::new(caption(format!(
                    "{}   ·   {}",
                    connection.endpoint, connection.username
                )))
                .wrap(),
            );
            if connection.endpoint.starts_with("http://")
                || connection.endpoint.starts_with("ftp://")
            {
                note(ui, true, "此连接未加密。仅在确认网络可信时输入密码。");
            }
            if connection.web() {
                ui.label(caption(
                    "网盘要求 WebDAV 专用密码时，请填写网盘生成的密码。",
                ));
            } else if connection.key_file.is_some() {
                ui.label(caption("此连接已选择私钥，请填写私钥的解锁口令。"));
            }
        }
        let response = ui.add_enabled(
            !busy,
            TextEdit::singleline(&mut *self.storage.secret)
                .id_salt("modleaf-password")
                .password(true)
                .hint_text("密码或私钥口令")
                .margin(Margin::symmetric(10, 8))
                .desired_width(f32::INFINITY),
        );
        discard_password_history(&response);
        if std::mem::take(&mut self.storage.focus) {
            response.request_focus();
        }
        if response.changed() {
            self.storage.check = None;
            self.storage.problem = None;
        }
        let ready = !busy && !self.storage.secret.is_empty();
        ui.label(caption(
            "仅本次使用会在退出时清除。保存到钥匙串后，重启 Modleaf 也能使用。",
        ));
        self.editor_feedback(ui);
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(ready, egui::Button::new("测试连接"))
                .clicked()
                || (ready && response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                self.probe_location(
                    profile.clone(),
                    Probe::Password,
                    Some(self.storage.secret.clone()),
                );
            }
            if ui
                .add_enabled(ready, egui::Button::new("仅本次使用"))
                .clicked()
            {
                self.transient.insert(
                    profile.target.clone(),
                    std::mem::take(&mut self.storage.secret),
                );
                self.connections.remove(&profile.target);
                if let Some(check) = self.storage.check.take() {
                    self.connections.insert(profile.target.clone(), check);
                }
                self.report_for(&profile, false, "已应用本次密码，退出后自动清除。");
                close = true;
            }
            if ui.add_enabled(ready, primary("保存到钥匙串")).clicked() {
                let target = profile.target.clone();
                let key = self.storage.secret.clone();
                self.storage.problem = None;
                self.start("保存到钥匙串", false, move |state, mut s, _| {
                    let old = s.clone();
                    ensure!(state.settings()? == s, "设置已变化，请刷新后再保存");
                    modleaf_platform::remember(&target, &key)?;
                    if s.remembered.insert(target.clone()) {
                        state
                            .save_checked(Some(&old), &s)
                            .context("钥匙串已保存，请刷新后检查位置设置")?;
                    }
                    Ok(Outcome::Credential(target))
                });
                if let Some(job) = self.job.as_mut() {
                    job.location(profile.target.clone());
                }
            }
            if ui.add_enabled(!busy, egui::Button::new("取消")).clicked() {
                close = true;
            }
        });
        close
    }

    pub(in crate::desktop) fn location_editor(&mut self, ui: &mut Ui) -> bool {
        let server = self.storage.tab == FormPage::Server;
        let existing = self
            .storage
            .expected
            .as_ref()
            .and_then(|id| self.settings.profiles.iter().find(|p| p.target == *id))
            .cloned();
        let title = match (server, existing.as_ref()) {
            (true, Some(p)) if !p.backend.writable() => "连接原服务器",
            (true, Some(_)) => "编辑存储位置",
            (false, Some(_)) => "重命名存储位置",
            (false, None) => "添加本地文件夹",
            (true, None) => "连接服务器",
        };
        row(
            ui,
            title,
            if existing.is_some() {
                "原归档与地址、账号和目录绑定。若要换到其他网盘，请另建位置。"
            } else if server {
                "支持 WebDAV、SFTP、FTPS 和 FTP。请优先使用加密连接。"
            } else {
                "选择已有文件夹，Modleaf 会在其中建立归档子目录，保留原件。"
            },
        );
        let idle = !self.busy();
        let limit = (ui.ctx().content_rect().height() - 280.).max(180.);
        ScrollArea::vertical()
            .id_salt("connection-form")
            .max_height(limit)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let f = &mut self.storage;
                let old = (f.network.clone(), f.directory.clone(), f.folder.clone());
                let mut password_changed = false;
                ui.add_enabled_ui(idle, |ui| {
                    let hint = if server { "例如  家庭网盘" } else { "例如  移动硬盘" };
                    let name = field(ui, "位置名称", &mut f.label, hint);
                    if std::mem::take(&mut f.focus) {
                        name.request_focus();
                    }
                    if name.changed() {
                        f.problem = None;
                    }
                    if server {
                        let n = &mut f.network;
                        field(ui, "服务器地址", &mut n.endpoint, "https://drive.example.com/dav/");
                        field(ui, "用户名", &mut n.username, "按网盘要求填写");
                        field(ui, "远程根目录", &mut n.root, "可留空，例如  /Backup");
                        let endpoint = n.endpoint.trim();
                        if endpoint.starts_with("sftp://") {
                            browse(ui, "known_hosts", &mut n.known_hosts, true);
                            browse(ui, "私钥文件", &mut n.key_file, true);
                            ui.label(caption("请先核对 known_hosts 中的服务器指纹。使用私钥时，在下方填写解锁口令。"));
                        }
                        if endpoint.starts_with("ftp://") || endpoint.starts_with("http://") {
                            note(ui, true, "此连接未加密。请只在自己控制的私有网络中使用。");
                        }
                        let hint = if existing.as_ref().is_some_and(|p| p.backend.direct()) {
                            "留空沿用此位置原有密码"
                        } else if n.web() {
                            "可使用 WebDAV 专用密码，仅本次有效"
                        } else {
                            "仅本次有效"
                        };
                        ui.horizontal(|ui| {
                            let label = left_label(ui, 100., 30., caption("密码或口令"));
                            let response = ui.add(
                                TextEdit::singleline(&mut *f.secret)
                                    .password(true)
                                    .hint_text(hint)
                                    .margin(Margin::symmetric(9, 7))
                                    .desired_width(f32::INFINITY)
                            ).labelled_by(label.id);
                            discard_password_history(&response);
                            password_changed = response.changed();
                        });
                    } else if existing.is_none() {
                        browse(ui, "存放位置", &mut f.folder, false);
                    }
                    if existing.is_none() {
                        field(ui, "归档子目录", &mut f.directory, "例如  Mac-Archive");
                    } else {
                        ui.label(caption(format!("归档子目录   {}", f.directory)));
                    }
                });
                if old != (f.network.clone(), f.directory.clone(), f.folder.clone()) || password_changed {
                    f.check = None;
                    f.problem = None;
                }
            });
        let f = &self.storage;
        let limited = f.check.as_ref().is_some_and(|c| c.result.is_err());
        let verified = f.check.as_ref().is_some_and(|c| c.result.is_ok());
        if server && !verified && !limited && self.storage.problem.is_none() {
            ui.label(caption(
                "测试连接不会上传文件。下次也要使用密码，可在「设置密码」中存入钥匙串。",
            ));
        }
        self.editor_feedback(ui);
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if server
                && ui
                    .add_enabled(idle, egui::Button::new("测试连接"))
                    .clicked()
            {
                self.storage.problem = None;
                match self.build_profile(true, true) {
                    Ok(p) => {
                        let secret = if !self.storage.secret.is_empty() {
                            Some(self.storage.secret.clone())
                        } else {
                            self.transient.get(&p.target).cloned()
                        };
                        self.probe_location(p, Probe::Editor, secret);
                    }
                    Err(e) => self.storage.problem = Some(feedback::describe(&format!("{e:#}")).0),
                }
            }
            if ui
                .add_enabled(
                    idle,
                    primary(if limited {
                        "仍保存设置"
                    } else if existing.is_some() {
                        "保存修改"
                    } else {
                        "保存位置"
                    }),
                )
                .clicked()
            {
                match self.add_location(server) {
                    Ok(()) => close = true,
                    Err(e) => self.storage.problem = Some(feedback::describe(&format!("{e:#}")).0),
                }
            }
            if server
                && existing.is_some()
                && ui
                    .add_enabled(idle, egui::Button::new("改为新增位置"))
                    .clicked()
            {
                self.storage.clear_private();
                self.storage.label.clear();
                self.storage.focus = true;
            }
            if ui.add_enabled(idle, egui::Button::new("取消")).clicked() {
                close = true;
            }
        });
        close
    }

    fn build_profile(&self, server: bool, probe: bool) -> Result<Profile> {
        let f = &self.storage;
        let mut label = f.label.trim().to_owned();
        if probe && label.is_empty() {
            label = "连接测试".into();
        }
        ensure!(
            !label.is_empty() && !label.chars().any(char::is_control) && label.len() <= 255,
            "请填写有效的位置名称"
        );
        let policy = Policy {
            directory: f.directory.trim().to_owned(),
            ..Policy::default()
        };
        policy.validate()?;
        let old = f
            .expected
            .as_ref()
            .map(|t| self.settings.selected(Some(t)))
            .transpose()?;
        if !probe {
            ensure!(
                !self
                    .settings
                    .profiles
                    .iter()
                    .any(|p| p.label.trim().to_lowercase() == label.to_lowercase()
                        && Some(&p.target) != f.expected.as_ref()),
                "这个名称已被使用，请换一个名称"
            );
        }
        let mut p = if server {
            let mut n = f.network.clone();
            n.endpoint = n.endpoint.trim().to_owned();
            n.username = n.username.trim().to_owned();
            n.root = n.root.trim().to_owned();
            ensure!(!n.endpoint.is_empty(), "请填写包含协议的服务器地址");
            if !n.endpoint.starts_with("sftp://") {
                n.known_hosts = None;
                n.key_file = None;
            }
            Profile::server(label, n, policy)?
        } else if let Some(prev) = old {
            let mut p = prev.clone();
            p.label = label;
            p
        } else {
            ensure!(!probe, "请先选择存放位置");
            let base = f.folder.as_ref().context("请选择归档位置")?;
            let dir = files::absolute(base)?.join(&policy.directory);
            ensure!(
                !dir.starts_with(&self.state.data) && !self.state.data.starts_with(&dir),
                "目录与 Modleaf 本机数据重叠"
            );
            for src in Source::ALL {
                if let Ok(root) = self.state.source(&self.settings, src) {
                    ensure!(
                        !dir.starts_with(&root) && !root.starts_with(&dir),
                        "归档目录和来源文件夹不能互相包含"
                    );
                }
            }
            Profile::folder(label, base, policy)?
        };
        if let Some(prev) = old {
            ensure!(
                prev.target == p.target,
                "与原归档不匹配。请核对地址、账号和目录，或改为新增位置，原设置未改变。"
            );
            p.policy = prev.policy.clone();
            p.previous = prev.previous.clone();
        } else if self.settings.profiles.iter().any(|q| q.target == p.target) {
            anyhow::bail!("此位置已存在。请返回存储位置，选择对应的「编辑位置」或「设置密码」。");
        }
        Ok(p)
    }

    fn add_location(&mut self, server: bool) -> Result<()> {
        let p = self.build_profile(server, false)?;
        let mut next = self.settings.clone();
        let editing = self.storage.expected.is_some();
        next.upsert(p.clone())?;
        if editing {
            next.selected = self.settings.selected.clone();
        }
        self.state.save_checked(Some(&self.settings), &next)?;
        let temporary = server && !self.storage.secret.is_empty();
        if temporary {
            self.transient
                .insert(p.target.clone(), std::mem::take(&mut self.storage.secret));
        }
        self.apply(next);
        self.connections.remove(&p.target);
        let mut notice = if editing {
            "位置已更新。".to_string()
        } else {
            "位置已保存。".to_string()
        };
        let mut failed = false;
        if let Some(check) = self.storage.check.take() {
            failed = check.result.is_err();
            notice.push_str(if failed {
                " 连接测试未通过，请先修正连接。"
            } else {
                " 已完成只读测试。"
            });
            self.connections.insert(p.target.clone(), check);
        } else if server {
            notice.push_str(" 尚未测试连接。");
        }
        if temporary {
            notice.push_str(" 密码仅本次有效。");
        }
        self.report_for(&p, failed, notice);
        self.top_next = true;
        Ok(())
    }
    pub(in crate::desktop) fn confirm_setting(&mut self, ui: &mut Ui, confirm: &Confirm) -> bool {
        let id = match confirm {
            Confirm::Forget(id) | Confirm::Remove(id) => id,
            Confirm::Unbind(b) => &b.target,
        };
        let Ok(p) = self.settings.selected(Some(id)).cloned() else {
            return true;
        };
        let saved = self.settings.remembered.contains(id);
        let bound = self.settings.wechat.iter().any(|b| &b.target == id);
        let (prompt, detail, accept) = match confirm {
            Confirm::Forget(_) => (
                "忘记此位置的凭据？",
                if saved {
                    "会移除这台 Mac 上该位置的 Modleaf 钥匙串条目和本次密码。下次连接需要重新输入。"
                } else {
                    "清除本次密码。下次连接需要重新输入。"
                },
                "忘记凭据",
            ),
            Confirm::Remove(_) => (
                "从 Modleaf 移除此位置？",
                "只移除位置设置并停止它的备份计划。网盘文件、本机清单、缓存和原件都保留。重新添加相同位置后可找回清单。",
                "移除位置",
            ),
            Confirm::Unbind(_) => (
                "取消这张微信卡片的关联？",
                "移除单独授权。文件内容不会改变。若另外启用按聊天自动匹配，指定聊天中符合条件的文件仍可取回。",
                "取消关联",
            ),
        };
        row(ui, prompt, detail);
        ui.label(title(&p.label));
        if let Confirm::Unbind(b) = confirm {
            ui.label(caption(format!(
                "{}   ·   {}   ·   {}",
                b.chat, b.name, b.size
            )));
        }
        let blocked = matches!(confirm, Confirm::Remove(_)) && (saved || bound);
        if blocked {
            note(
                ui,
                true,
                "为了保留取回入口，请先取消该位置的微信关联并忘记已保存的钥匙串凭据。",
            );
        }
        let mut close = false;
        ui.horizontal_wrapped(|ui| {
            if ui.button("返回").clicked() {
                close = true;
            }
            if ui
                .add_enabled(!self.busy() && !blocked, danger(accept))
                .clicked()
            {
                let mut s = self.settings.clone();
                match confirm {
                    Confirm::Forget(id) if saved => {
                        let id = id.clone();
                        self.start("忘记凭据", false, move |state, mut s, _| {
                            let old = s.clone();
                            ensure!(state.settings()? == s, "设置已变化，请刷新后重试");
                            modleaf_platform::forget(&id)?;
                            s.remembered.remove(&id);
                            state.save_checked(Some(&old), &s)?;
                            Ok(Outcome::Forgotten(id))
                        });
                        if let Some(job) = self.job.as_mut() {
                            job.location(p.target.clone());
                        }
                        close = true;
                    }
                    Confirm::Forget(id) => {
                        self.transient.remove(id);
                        self.connections.remove(id);
                        self.report_for(&p, false, "已清除本次密码");
                        close = true;
                    }
                    Confirm::Unbind(binding) => {
                        s.wechat.retain(|b| b != binding);
                        if !s.match_cards && !s.wechat.iter().any(|b| b.chat == s.chat) {
                            s.recall_enabled = false;
                            s.chat = s.wechat.first().map(|b| b.chat.clone()).unwrap_or_default();
                        }
                        if self.save(s) {
                            self.report_for(&p, false, "已取消卡片关联，文件保持不变");
                        }
                        close = true;
                    }
                    Confirm::Remove(id) => {
                        match self.state.pending(id) {
                            Ok(items) if items.is_empty() => {
                                s.profiles.retain(|p| &p.target != id);
                                if s.selected.as_ref() == Some(id) {
                                    s.selected = s.profiles.first().map(|p| p.target.clone());
                                }
                                if self.save(s) {
                                    self.report_for(
                                        &p,
                                        false,
                                        format!("已移除「{}」。文件和本机清单均已保留。", p.label),
                                    );
                                }
                            }
                            Ok(_) => self.report_for(
                                &p,
                                true,
                                "此位置还有未完成的释放操作。请先在「归档文件」中安全恢复。",
                            ),
                            Err(e) => self.error(e),
                        }
                        close = true;
                    }
                }
            }
        });
        close
    }
}
