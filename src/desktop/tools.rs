use super::*;
use jobs::DialogInfo;
use modleaf_sdk::Manifest;
pub(super) struct Workshop {
    pub local_tab: bool,
    pub project: Option<PathBuf>,
    making: bool,
    source: Option<PathBuf>,
    executable: Option<PathBuf>,
    id: String,
    target: String,
    pub action: String,
    pub active: String,
    input: String,
    pub output: Option<String>,
}
impl Default for Workshop {
    fn default() -> Self {
        Self {
            local_tab: false,
            project: None,
            making: false,
            source: None,
            executable: None,
            id: "local.text.tools".into(),
            target: "com.apple.TextEdit".into(),
            action: String::new(),
            active: String::new(),
            input: String::new(),
            output: None,
        }
    }
}
impl Desktop {
    fn bundled_example() -> Option<(PathBuf, PathBuf)> {
        let exe = std::env::current_exe().ok()?.canonicalize().ok()?;
        let bin = exe.parent()?;
        let json = bin.parent()?.join("Resources/modleaf.json");
        let tool = bin.join("text-utils");
        (json.is_file() && tool.is_file()).then_some((json, tool))
    }
    fn review_plugin(&mut self, source: PathBuf, binary: PathBuf) {
        if self.busy() {
            return;
        }
        self.start("检查插件清单和指纹", true, move |_, _, task| {
            let manifest: Manifest = serde_json::from_slice(&files::small(&source, 64 * 1024)?)
                .context("请选择有效的 modleaf.json")?;
            manifest.validate().map_err(anyhow::Error::msg)?;
            ensure!(
                manifest.id.to_lowercase() != "org.modleaf"
                    && !manifest.id.to_lowercase().starts_with("org.modleaf."),
                "这个标识由 Modleaf 保留，请使用自己的前缀"
            );
            let stamp = files::stamp(&binary)?;
            ensure!(stamp.size <= 128 * 1024 * 1024, "插件程序超过 128 MiB");
            let hash = files::copy_hash(&binary, &stamp, &mut std::io::sink(), |n| {
                task.update("检查插件指纹", "", 1, 1, n, stamp.size)
            })?;
            Ok(Outcome::Review(DialogInfo {
                source,
                binary,
                hash,
                manifest,
            }))
        });
    }
    fn example(&mut self, ui: &mut Ui) {
        let Some((manifest, executable)) = Self::bundled_example() else {
            return;
        };
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("Text Tools"));
                badge(ui, "随附示例", BLUE, SKY);
                right(ui, |ui| {
                    if self
                        .plugins
                        .iter()
                        .any(|v| v.manifest.id == "example.textedit.tools")
                    {
                        if ui.button("查看已安装插件").clicked() {
                            self.workshop.local_tab = true;
                            self.navigate(Page::Hub);
                        }
                    } else if ui
                        .add_enabled(!self.busy(), primary("预览并安装示例"))
                        .clicked()
                    {
                        self.review_plugin(manifest, executable);
                    }
                });
            });
            ui.label(caption(
                "试试按行去重和合并空行。只处理手动输入的文字，无需配置网盘。",
            ));
        });
    }
    pub(super) fn hub(&mut self, ui: &mut Ui) {
        if let Some(src) = self.selected_source {
            self.app_settings(ui, src);
            return;
        }
        let enabled = Source::ALL
            .iter()
            .filter(|s| !self.settings.disabled.contains(s))
            .count();
        ui.horizontal(|ui| {
            ui.label(title("插件中心").size(24.));
            right(ui, |ui| {
                if ui.add(primary("添加插件")).clicked() {
                    self.workshop.making = false;
                    self.navigate(Page::Develop);
                }
                if ui.button("创建插件").clicked() {
                    self.workshop.making = true;
                    self.navigate(Page::Develop);
                }
            });
        });
        ui.label(caption(
            "管理应用扩展。启用归档插件后，还需单独选择备份范围。",
        ));
        ui.add_space(5.);
        ui.horizontal_wrapped(|ui| {
            if segment(
                ui,
                !self.workshop.local_tab,
                &format!("内置插件  {}", Source::ALL.len()),
            )
            .clicked()
            {
                self.workshop.local_tab = false;
            }
            if segment(
                ui,
                self.workshop.local_tab,
                &format!("本地插件  {}", self.plugins.len()),
            )
            .clicked()
            {
                self.workshop.local_tab = true;
            }
        });
        if self.workshop.local_tab {
            if self.plugins.is_empty() {
                row(
                    ui,
                    "还没有安装本地插件",
                    "可以选择清单与程序安装，或从随附示例开始。",
                );
                self.example(ui);
                if ui.button("选择本地插件文件…").clicked() {
                    self.workshop.making = false;
                    self.navigate(Page::Develop);
                }
            } else {
                for item in self.plugins.clone() {
                    ui.push_id(&item.manifest.id, |ui| self.external(ui, &item));
                }
            }
            return;
        }
        card()
            .inner_margin(Margin::symmetric(17, 13))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 7.;
                ui.horizontal(|ui| {
                    ui.label(title("应用归档"));
                    pill(ui, &format!("{enabled} 个已启用"), enabled > 0);
                    right(ui, |ui| {
                        if ui.button("查看归档").clicked() {
                            self.navigate(Page::Library);
                        }
                    });
                });
                for src in Source::ALL {
                    ui.separator();
                    ui.push_id(src, |ui| {
                        ui.horizontal(|ui| {
                            let icon = ui.scope(|ui| mark(ui, src, 44.)).response;
                            let gap = if ui.available_width() > 550. {
                                195.
                            } else {
                                164.
                            };
                            let names = ui
                                .vertical(|ui| {
                                    ui.set_width((ui.available_width() - gap).max(185.));
                                    ui.spacing_mut().item_spacing.y = 3.;
                                    ui.label(title(src.label()).size(15.5));
                                    let desc = match src {
                                        Source::Wechat => {
                                            "聊天文档、图片和视频，自动匹配原文件卡片"
                                        }
                                        Source::Whatsapp => "聊天附件和音视频，支持外接盘副本",
                                        Source::Outlook => "归档已导出的附件，保留原件",
                                        Source::Codex => "会话、历史记录与生成的图片",
                                        Source::ClaudeCode => "会话、工具结果与文件历史",
                                    };
                                    ui.add(Label::new(caption(desc)).truncate())
                                        .on_hover_text(plugin(src).description());
                                })
                                .response;
                            let region = ui.interact(
                                icon.rect.union(names.rect),
                                ui.id().with("open-app"),
                                egui::Sense::click(),
                            );
                            region.widget_info(|| {
                                egui::WidgetInfo::labeled(
                                    egui::WidgetType::Button,
                                    true,
                                    format!("管理{}", src.label()),
                                )
                            });
                            if region
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .clicked()
                            {
                                self.selected_source = Some(src);
                                self.top_next = true;
                            }
                            right(ui, |ui| {
                                let mut on = !self.settings.disabled.contains(&src);
                                if switch(
                                    ui,
                                    !self.busy(),
                                    &mut on,
                                    &format!("启用{}插件", src.label()),
                                )
                                .changed()
                                {
                                    self.enable(src, on);
                                }
                                if ui
                                    .button("管理")
                                    .on_hover_text(format!("管理{}插件和来源", src.label()))
                                    .clicked()
                                {
                                    self.selected_source = Some(src);
                                    self.top_next = true;
                                }
                                ui.label(caption(if on { "已启用" } else { "已停用" }));
                            });
                        });
                    });
                }
            });
        ui.add_space(2.);
        if let Some(profile) = self.selected().cloned() {
            full(ui, |ui| {
                ui.horizontal(|ui| {
                    let width = (ui.available_width() - 230.).max(170.);
                    ui.vertical(|ui| {
                        ui.set_width(width);
                        ui.spacing_mut().item_spacing.y = 5.;
                        ui.add(
                            Label::new(title(format!("当前存储   {}", profile.label))).truncate(),
                        )
                        .on_hover_text(&profile.label);
                        ui.label(caption(format!(
                            "{}   ·   {} 个来源   ·   {}",
                            profile.backend.label(),
                            self.settings.active_policy(&profile).sources.len(),
                            if profile.policy.scheduled {
                                "自动备份已开启"
                            } else {
                                "自动备份已关闭"
                            }
                        )));
                    });
                    right(ui, |ui| {
                        if ui.add(primary("设置备份")).clicked() {
                            self.navigate(Page::Plans);
                        }
                        if ui.button("管理位置").clicked() {
                            self.navigate(Page::Locations);
                        }
                    });
                });
            });
        } else {
            full(ui, |ui| {
                row(
                    ui,
                    "设置第一个归档位置",
                    "可先在本地试用，也能从已有网盘继续。默认关闭自动备份。",
                );
                ui.horizontal_wrapped(|ui| {
                    if ui.add(primary("选择存储位置")).clicked() {
                        self.navigate(Page::Locations);
                    }
                    if ui.button("导入 Harborleaf").clicked() {
                        self.storage.show_import = true;
                        self.navigate(Page::Locations);
                    }
                });
            });
        }
    }
    fn enable(&mut self, src: Source, enabled: bool) {
        let mut s = self.settings.clone();
        if enabled {
            s.disabled.remove(&src);
        } else {
            s.disabled.insert(src);
            if src == Source::Wechat {
                s.recall_enabled = false;
            }
        }
        if self.save(s) {
            self.report(
                false,
                format!(
                    "{}插件已{}",
                    src.label(),
                    if enabled { "启用" } else { "停用" }
                ),
            );
        }
    }
    fn app_settings(&mut self, ui: &mut Ui, src: Source) {
        if ui.link("‹  返回插件中心").clicked() {
            self.navigate(Page::Hub);
            return;
        }
        let adapter = plugin(src);
        let m = adapter.manifest();
        ui.horizontal(|ui| {
            mark(ui, src, 51.);
            ui.vertical(|ui| {
                row(ui, &m.name, &m.description);
            });
        });
        ui.add_space(6.);
        let mut enabled = !self.settings.disabled.contains(&src);
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title("插件状态"));
                right(ui, |ui| {
                    if switch(ui, !self.busy(), &mut enabled, "启用插件").changed() {
                        self.enable(src, enabled);
                    }
                });
            });
            ui.label(caption(format!(
                "{}   ·   {}   ·   v{}",
                m.id, m.target, m.version
            )));
            ui.horizontal_wrapped(|ui| {
                for a in &m.actions {
                    pill(ui, &a.label, enabled)
                }
            });
        });
        full(ui, |ui| {
            row(
                ui,
                "来源文件夹",
                if src == Source::Outlook {
                    "请先从 Outlook 将需要归档的附件另存到单独的文件夹。"
                } else {
                    "默认读取此应用在当前用户下的文件。自定义目录应保留相同的子目录结构。"
                },
            );
            match self.state.source(&self.settings, src) {
                Ok(path) => {
                    ui.label(path.display().to_string());
                }
                Err(e) => {
                    ui.label(caption(e.to_string()));
                }
            }
            if self.settings.roots.contains_key(&src) {
                note(
                    ui,
                    true,
                    "更改来源会更改恢复路径。请先确认路径属于原账号，避免将文件还原到错误的位置。",
                );
            }
            ui.add_enabled_ui(!self.busy(), |ui| {
                ui.horizontal(|ui| {
                    if ui.button("选择来源…").clicked()
                        && let Some(dir) = rfd::FileDialog::new()
                            .set_title("选择应用的来源目录")
                            .pick_folder()
                    {
                        let mut s = self.settings.clone();
                        s.roots.insert(src, dir);
                        if src == Source::Wechat {
                            s.recall_enabled = false;
                        }
                        if self.save(s) {
                            self.report(false, "已更新来源文件夹");
                        }
                    }
                    if self.settings.roots.contains_key(&src)
                        && ui
                            .button(if src == Source::Outlook {
                                "清除目录"
                            } else {
                                "恢复默认"
                            })
                            .clicked()
                    {
                        let mut s = self.settings.clone();
                        s.roots.remove(&src);
                        if self.save(s) {
                            self.report(
                                false,
                                if src == Source::Outlook {
                                    "已清除附件目录"
                                } else {
                                    "已恢复默认来源"
                                },
                            );
                        }
                    }
                });
            });
        });
        full(ui, |ui| {
            ui.label(title("操作"));
            let selected = self
                .settings
                .profiles
                .iter()
                .find(|p| p.policy.sources.contains(&src));
            ui.label(caption(
                selected
                    .map(|p| format!("已加入「{}」的备份范围", p.label))
                    .unwrap_or_else(|| "尚未加入备份计划".into()),
            ));
            let redirect = if src == Source::Wechat {
                selected
                    .filter(|p| Some(&p.target) != self.settings.selected.as_ref())
                    .map(|p| p.target.clone())
            } else {
                None
            };
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(enabled && !self.busy(), primary("设置备份"))
                    .clicked()
                {
                    if let Some(id) = redirect {
                        self.select_target(&id);
                        if self.settings.selected.as_ref() == Some(&id) {
                            self.navigate(Page::Plans);
                        }
                        return;
                    }
                    if self.selected().is_none() {
                        self.navigate(Page::Locations)
                    } else {
                        if self.policy.sources.insert(src) {
                            self.library.scan = None;
                            self.report(false, format!("已勾选{}。保存计划后生效。", src.label()));
                        }
                        self.navigate(Page::Plans);
                    }
                }
                if ui.button("查看归档").clicked() {
                    self.library.filter_source(src);
                    self.navigate(Page::Library);
                }
                if src == Source::Wechat && ui.button("设置微信取回").clicked() {
                    self.navigate(Page::WeChat);
                }
            });
        });
    }
    fn external(&mut self, ui: &mut Ui, item: &Installed) {
        let m = &item.manifest;
        full(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(title(&m.name));
                pill(ui, &m.target, false);
                right(ui, |ui| {
                    if ui
                        .add_enabled(!self.busy(), egui::Button::new("移除…"))
                        .clicked()
                    {
                        self.dialog = Some(Dialog::Remove(m.id.clone()));
                    }
                    let mut on = item.enabled;
                    if ui
                        .add_enabled(!self.busy(), egui::Checkbox::new(&mut on, "启用"))
                        .changed()
                    {
                        let id = m.id.clone();
                        self.start("更新插件", false, move |s, _, _| {
                            Runtime::new(&s.data).set_enabled(&id, on)?;
                            Ok(Outcome::Plugins("已更新插件状态".into()))
                        });
                    }
                    if ui
                        .add_enabled(
                            item.enabled && !self.busy(),
                            primary(if self.workshop.active == m.id {
                                "收起"
                            } else {
                                "使用"
                            }),
                        )
                        .clicked()
                    {
                        self.workshop.active = if self.workshop.active == m.id {
                            String::new()
                        } else {
                            m.id.clone()
                        };
                        self.workshop.action = m.actions[0].id.clone();
                        self.workshop.input.clear();
                        self.workshop.output = None;
                    }
                });
            });
            ui.label(caption(&m.description));
            ui.collapsing("标识和指纹", |ui| {
                ui.label(&m.id);
                ui.monospace(&item.sha256);
            });
            if self.workshop.active == m.id && item.enabled {
                ui.separator();
                ui.add_enabled_ui(!self.busy(), |ui| {
                    ui.horizontal_wrapped(|ui| {
                        for action in &m.actions {
                            if segment(ui, self.workshop.action == action.id, &action.label)
                                .clicked()
                            {
                                self.workshop.action = action.id.clone();
                                self.workshop.output = None;
                            }
                        }
                    })
                });
                let input = ui.add_enabled(
                    !self.busy(),
                    TextEdit::multiline(&mut self.workshop.input)
                        .desired_width(f32::INFINITY)
                        .desired_rows(4)
                        .margin(Margin::symmetric(10, 8))
                        .hint_text("输入要交给这个插件的内容"),
                );
                if input.changed() {
                    self.workshop.output = None;
                }
                let run = ui
                    .horizontal_wrapped(|ui| {
                        let go = ui.add_enabled(!self.busy(), primary("运行插件")).clicked();
                        if ui
                            .add_enabled(!self.busy(), egui::Button::new("清空输入"))
                            .clicked()
                        {
                            self.workshop.input.clear();
                            self.workshop.output = None;
                        }
                        ui.label(caption("⌘ Enter 运行"));
                        go
                    })
                    .inner;
                if run
                    || (ui.is_enabled()
                        && !self.busy()
                        && ui.input_mut(|i| {
                            i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)
                        }))
                {
                    let id = m.id.clone();
                    let cmd = self.workshop.action.clone();
                    let text = self.workshop.input.clone();
                    self.workshop.output = None;
                    self.start("运行本地插件", false, move |s, _, _| {
                        let out = Runtime::new(&s.data).run(&id, &cmd, &text)?;
                        Ok(Outcome::Text(id, cmd, out))
                    });
                }
                if let Some(out) = &self.workshop.output {
                    ui.horizontal(|ui| {
                        ui.label(title("运行结果"));
                        if !out.is_empty() && ui.button("复制结果").clicked() {
                            ui.ctx().copy_text(out.clone());
                            self.copied_at = Some(Instant::now());
                        }
                    });
                    if out.is_empty() {
                        ui.label(caption("运行成功，插件返回了空文本。"));
                    } else {
                        ScrollArea::vertical()
                            .max_height(162.)
                            .id_salt("output")
                            .show(ui, |ui| {
                                ui.add(Label::new(out).wrap().selectable(true));
                            });
                    }
                }
            }
        });
    }
}

impl Desktop {
    pub(super) fn workshop(&mut self, ui: &mut Ui) {
        heading(
            ui,
            "开发工具",
            "为一个 Mac 应用编写 Rust 插件。宿主按需调用你在清单中声明的操作。",
        );
        ui.horizontal(|ui| {
            if segment(ui, !self.workshop.making, "安装本地插件").clicked() {
                self.workshop.making = false;
            }
            if segment(ui, self.workshop.making, "创建 Rust 项目").clicked() {
                self.workshop.making = true;
            }
        });
        ui.add_space(4.);
        if self.workshop.making {
            full(ui, |ui| {
                row(
                    ui,
                    "新建插件",
                    "从包含两个文本处理操作的独立项目开始。项目内附 Rust SDK 和示例清单。",
                );
                field(ui, "插件标识", &mut self.workshop.id, "local.text.tools");
                field(
                    ui,
                    "目标 App ID",
                    &mut self.workshop.target,
                    "com.apple.TextEdit",
                );
                let id = self.workshop.id.trim().to_ascii_lowercase();
                let problem = if !modleaf_sdk::valid_id(&id) {
                    Some("插件标识需要以字母或数字开头，可使用英文、数字、点、下划线和连字符。")
                } else if id == "org.modleaf" || id.starts_with("org.modleaf.") {
                    Some("org.modleaf 是内置插件的保留名称。请换一个标识，例如 local.text.tools。")
                } else if !modleaf_sdk::valid_id(self.workshop.target.trim()) {
                    Some("请输入目标应用的包标识，例如 com.apple.TextEdit。")
                } else {
                    None
                };
                if let Some(reason) = problem {
                    note(ui, true, reason);
                }
                if ui
                    .add_enabled(
                        !self.busy() && problem.is_none(),
                        primary("选择上级目录并创建…"),
                    )
                    .clicked()
                    && let Some(base) = rfd::FileDialog::new()
                        .set_title("在此目录下新建插件项目")
                        .pick_folder()
                {
                    let id = self.workshop.id.trim().to_owned();
                    let target = self.workshop.target.trim().to_owned();
                    self.start("正在创建 Rust 项目", false, move |_, _, _| {
                        ensure!(modleaf_sdk::valid_id(&id), "请填写不带斜杠且合法的插件标识");
                        let dir = files::absolute(&base)?.join(&id);
                        modleaf_runtime::scaffold(&dir, &id, &target)?;
                        Ok(Outcome::Created(dir))
                    });
                }
            });
            full(ui, |ui| {
                row(
                    ui,
                    "编译和试用",
                    "进入新建的项目目录，在终端运行下面的命令。",
                );
                if let Some(path) = self.workshop.project.clone() {
                    ui.add(Label::new(caption(path.display().to_string())).wrap());
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("在 Finder 中查看").clicked()
                            && let Err(e) =
                                modleaf_platform::reveal_file(&path.join("modleaf.json"))
                        {
                            self.error(e);
                        }
                        let executable = path.join("target/release/modleaf-local-plugin");
                        if ui
                            .add_enabled(executable.is_file(), primary("载入已构建项目"))
                            .on_disabled_hover_text("请先完成构建")
                            .clicked()
                        {
                            self.workshop.source = Some(path.join("modleaf.json"));
                            self.workshop.executable = Some(executable);
                            self.workshop.making = false;
                        }
                    });
                }
                ui.horizontal_wrapped(|ui| {
                    ui.code("cargo build --release");
                    if ui.button("复制构建命令").clicked() {
                        ui.ctx().copy_text("cargo build --release".into());
                        self.copied_at = Some(Instant::now());
                    }
                });
                let hint = if self.workshop.project.is_some() {
                    "编译完成后点「载入已构建项目」，清单和程序会自动填好。"
                } else {
                    "也可以在「安装本地插件」中选择 modleaf.json 和编译好的程序。"
                };
                ui.label(caption(hint));
                ui.code("target/release/modleaf-local-plugin");
                ui.label(caption(
                    "详细协议和内置归档插件的实现方法见仓库中的 docs/PLUGINS.md。",
                ));
            });
        } else {
            self.example(ui);
            full(ui, |ui| {
                row(
                    ui,
                    "选择插件文件",
                    "清单定义目标应用和可用操作。程序是已编译的本机可执行文件。",
                );
                browse(ui, "插件清单", &mut self.workshop.source, true);
                browse(ui, "可执行程序", &mut self.workshop.executable, true);
                ui.add_space(3.);
                if ui
                    .add_enabled(
                        !self.busy()
                            && self.workshop.source.is_some()
                            && self.workshop.executable.is_some(),
                        primary("检查并预览"),
                    )
                    .clicked()
                {
                    let source = self.workshop.source.clone().unwrap();
                    let binary = self.workshop.executable.clone().unwrap();
                    self.review_plugin(source, binary);
                }
                if self.workshop.source.is_none() || self.workshop.executable.is_none() {
                    ui.label(caption("请同时选择 modleaf.json 和编译好的可执行程序。"));
                }
            });
            note(
                ui,
                true,
                "插件作为独立程序运行，拥有当前用户的文件和网络访问权限。请只安装自己编写或已核实来源的程序。",
            );
            full(ui, |ui| {
                row(
                    ui,
                    "第一次开发插件？",
                    "用项目模板试做一个对文本去重的工具。无需修改目标应用，也无需启动它。",
                );
                if ui.button("创建 Rust 项目").clicked() {
                    self.workshop.making = true;
                }
            });
        }
    }
    pub(super) fn trust(
        &mut self,
        ui: &mut Ui,
        m: &Manifest,
        hash: &str,
        source: &Path,
        binary: &Path,
    ) -> bool {
        ui.label(title("信任并安装这个插件？"));
        ScrollArea::vertical().max_height(270.).show(ui, |ui| {
            ui.label(format!("{}  ·  v{}", m.name, m.version));
            ui.label(caption(&m.description));
            ui.label(format!("目标应用   {}", m.target));
            ui.label(format!("插件标识   {}", m.id));
            ui.label(format!(
                "操作   {}",
                m.actions
                    .iter()
                    .map(|a| a.label.as_str())
                    .collect::<Vec<_>>()
                    .join("、")
            ));
            ui.label(caption(binary.display().to_string()));
            ui.monospace(hash);
        });
        note(
            ui,
            true,
            "请核对上方 SHA-256。插件拥有你当前的用户权限，安装时只复制清单与程序，首次执行需手动点击。",
        );
        ui.horizontal(|ui| {
            if ui.button("取消").clicked() {
                return true;
            }
            if ui
                .add_enabled(!self.busy(), primary("我信任此程序，安装"))
                .clicked()
            {
                let m = m.clone();
                let hash = hash.to_owned();
                let source = source.to_owned();
                let binary = binary.to_owned();
                self.start("安装插件", false, move |state, _, _| {
                    let installed = Runtime::new(&state.data).install_checked(
                        &source,
                        &binary,
                        Some((&m, &hash)),
                    )?;
                    Ok(Outcome::Installed(installed.manifest.id))
                });
                return true;
            }
            false
        })
        .inner
    }
    pub(super) fn remove_plugin(&mut self, ui: &mut Ui, id: &str) -> bool {
        row(ui, "从 Modleaf 移除插件？", id);
        ui.label("将移除已安装的程序与清单，原始开发项目会保留。");
        ui.horizontal(|ui| {
            if ui.button("取消").clicked() {
                return true;
            }
            if ui.add_enabled(!self.busy(), danger("移除插件")).clicked() {
                let id = id.to_owned();
                self.workshop.active.clear();
                self.start("移除插件", false, move |s, _, _| {
                    Runtime::new(&s.data).uninstall(&id)?;
                    Ok(Outcome::Plugins("插件已移除".into()))
                });
                return true;
            }
            false
        })
        .inner
    }
}
