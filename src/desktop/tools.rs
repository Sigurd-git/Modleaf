use super::*;
use jobs::DialogInfo;
use modleaf_sdk::Manifest;
pub(super) struct Workshop {
    making: bool,
    source: Option<PathBuf>,
    executable: Option<PathBuf>,
    id: String,
    target: String,
    action: String,
    active: String,
    input: String,
    pub output: String,
}
impl Default for Workshop {
    fn default() -> Self {
        Self {
            making: false,
            source: None,
            executable: None,
            id: "local.text.tools".into(),
            target: "com.apple.TextEdit".into(),
            action: String::new(),
            active: String::new(),
            input: String::new(),
            output: String::new(),
        }
    }
}
impl Desktop {
    pub(super) fn hub(&mut self, ui: &mut Ui) {
        if let Some(src) = self.selected_source {
            self.app_settings(ui, src);
            return;
        }
        let enabled = Source::ALL
            .iter()
            .filter(|s| !self.settings.disabled.contains(s))
            .count()
            + self.plugins.iter().filter(|p| p.enabled).count();
        ui.horizontal(|ui| {
            ui.label(RichText::new("插件中心").size(27.).strong());
            right(ui, |ui| {
                if ui.add(primary("＋  添加插件")).clicked() {
                    self.workshop.making = false;
                    self.navigate(Page::Develop);
                }
            });
        });
        ui.label(caption(format!(
            "已启用 {enabled} 个插件。选择应用查看它能做什么，或为其他 Mac 应用添加工具。"
        )));
        ui.add_space(9.);
        if self.settings.profiles.is_empty() {
            Frame::new()
                .fill(egui::Color32::from_rgb(222, 240, 232))
                .inner_margin(17)
                .corner_radius(13)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("开始使用归档插件")
                                    .strong()
                                    .size(18.)
                                    .color(LEAF),
                            );
                            ui.label(caption("先选存储位置和应用。自动备份默认关闭。"));
                        });
                        right(ui, |ui| {
                            if ui.add(primary("选择存储位置")).clicked() {
                                self.navigate(Page::Locations);
                            }
                            if self.state.legacy().is_dir()
                                && ui.button("导入 Harborleaf").clicked()
                            {
                                self.import_old(self.state.legacy(), None);
                            }
                        })
                    });
                });
        }
        ui.add_space(2.);
        ui.horizontal(|ui| {
            ui.label(title("内置插件"));
            ui.label(caption("应用归档"));
        });
        card()
            .inner_margin(Margin::symmetric(17, 10))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.;
                for (i, src) in Source::ALL.into_iter().enumerate() {
                    if i > 0 {
                        ui.separator();
                    }
                    ui.push_id(src, |ui| {
                        ui.horizontal(|ui| {
                            mark(ui, src, 42.);
                            ui.add_space(2.);
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 203.).max(235.));
                                ui.spacing_mut().item_spacing.y = 3.;
                                ui.label(RichText::new(src.label()).size(16.5).strong());
                                let d = plugin(src).description();
                                ui.add(Label::new(caption(d)).truncate()).on_hover_text(d);
                            });
                            right(ui, |ui| {
                                if ui.button("管理").clicked() {
                                    self.selected_source = Some(src)
                                }
                                let mut enabled = !self.settings.disabled.contains(&src);
                                let label = if enabled { "已启用" } else { "已停用" };
                                if ui
                                    .add_enabled(
                                        !self.busy(),
                                        egui::Checkbox::new(&mut enabled, label),
                                    )
                                    .changed()
                                {
                                    self.enable(src, enabled);
                                }
                            });
                        });
                    });
                }
            });
        ui.add_space(5.);
        ui.horizontal(|ui| {
            ui.label(title("本地插件"));
            right(ui, |ui| {
                if ui.link("开发新插件").clicked() {
                    self.workshop.making = true;
                    self.navigate(Page::Develop);
                }
            });
        });
        if self.plugins.is_empty() {
            ui.label(caption(
                "添加的工具会显示在这里。可以先创建一个文本处理插件试用。",
            ));
        } else {
            for item in self.plugins.clone() {
                ui.push_id(&item.manifest.id, |ui| self.external(ui, &item));
            }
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
            self.selected_source = None;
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
                    if ui
                        .add_enabled(!self.busy(), egui::Checkbox::new(&mut enabled, "启用插件"))
                        .changed()
                    {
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
                    if self.settings.roots.contains_key(&src) && ui.button("恢复默认").clicked()
                    {
                        let mut s = self.settings.clone();
                        s.roots.remove(&src);
                        self.save(s);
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
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(enabled, primary("设置备份")).clicked() {
                    if self.selected().is_none() {
                        self.navigate(Page::Locations)
                    } else {
                        self.policy.sources.insert(src);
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
                            item.enabled,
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
                        self.workshop.output.clear();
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
                ui.horizontal_wrapped(|ui| {
                    for action in &m.actions {
                        ui.selectable_value(
                            &mut self.workshop.action,
                            action.id.clone(),
                            &action.label,
                        );
                    }
                });
                ui.add(
                    TextEdit::multiline(&mut self.workshop.input)
                        .desired_width(f32::INFINITY)
                        .desired_rows(4)
                        .hint_text("输入要交给这个插件的内容"),
                );
                if ui.add_enabled(!self.busy(), primary("运行插件")).clicked() {
                    let id = m.id.clone();
                    let cmd = self.workshop.action.clone();
                    let text = self.workshop.input.clone();
                    self.workshop.output.clear();
                    self.start("运行本地插件", false, move |s, _, _| {
                        Ok(Outcome::Text(Runtime::new(&s.data).run(&id, &cmd, &text)?))
                    });
                }
                if !self.workshop.output.is_empty() {
                    ui.label(caption("返回结果"));
                    ui.add(
                        TextEdit::multiline(&mut self.workshop.output.as_str())
                            .desired_rows(4)
                            .desired_width(f32::INFINITY),
                    );
                    if ui.button("复制结果").clicked() {
                        ui.ctx().copy_text(self.workshop.output.clone());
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
            ui.selectable_value(&mut self.workshop.making, false, "安装本地插件");
            ui.selectable_value(&mut self.workshop.making, true, "创建 Rust 项目");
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
                if ui
                    .add_enabled(!self.busy(), primary("选择上级目录并创建…"))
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
                        Ok(Outcome::Message(format!("项目已创建于 {}", dir.display())))
                    });
                }
            });
            full(ui, |ui| {
                row(
                    ui,
                    "编译和试用",
                    "进入新建的项目目录，在终端运行下面的命令。",
                );
                ui.code("cargo build --release");
                ui.label(caption(
                    "切换到「安装本地插件」，选择项目里的 modleaf.json 和编译出来的程序。",
                ));
                ui.code("target/release/modleaf-local-plugin");
                ui.label(caption(
                    "详细协议和内置归档插件的实现方法见仓库中的 docs/PLUGINS.md。",
                ));
            });
        } else {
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
                    self.start("检查插件指纹", true, move |_, _, task| {
                        let manifest: Manifest =
                            serde_json::from_slice(&files::small(&source, 64 * 1024)?)
                                .context("请选择有效的 modleaf.json")?;
                        manifest.validate().map_err(anyhow::Error::msg)?;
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
            if ui.add(primary("我信任此程序，安装")).clicked() {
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
                    Ok(Outcome::Plugins(format!(
                        "{} 已安装，可在插件中心运行",
                        installed.manifest.name
                    )))
                });
                self.navigate(Page::Hub);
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
            if ui.add(danger("移除插件")).clicked() {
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
