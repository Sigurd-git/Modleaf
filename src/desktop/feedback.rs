//! Friendly, bounded messages. Never add a URL, user name, password or raw
//! network-library error to a transport diagnostic.
use super::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Fix {
    Network,
    Login,
    Address,
    Retry,
    Storage,
    Settings,
}

pub(super) fn describe(raw: &str) -> (String, Option<Fix>) {
    let lower = raw.to_ascii_lowercase();
    let has = |v: &str| lower.contains(v);
    let status = lower
        .split_once("returned http ")
        .and_then(|(_, s)| s.get(..3)?.parse::<u16>().ok());
    let (message, fix) = if let Some(code) = status {
        match code {
            401 => (
                "服务器拒绝了登录。请核对用户名和 WebDAV 专用密码，再测试连接。",
                Fix::Login,
            ),
            403 => (
                "没有访问此目录的权限。请检查网盘授权和归档目录。",
                Fix::Address,
            ),
            404 if has("propfind") => (
                "找不到 WebDAV 目录。请核对服务入口、远程根目录和归档子目录。首次备份前，网盘可能还没有清单。",
                Fix::Address,
            ),
            404 => (
                "未找到网盘上的文件。请核对当前存储位置和归档目录，原件仍保留。",
                Fix::Storage,
            ),
            405 | 501 => (
                "服务器不支持这项 WebDAV 操作。请使用 WebDAV 服务地址，并确认服务器允许该方法。",
                Fix::Address,
            ),
            409 | 412 => (
                "目标文件或目录发生冲突。请先同步清单并核对已有版本。",
                Fix::Storage,
            ),
            413 => (
                "服务器拒绝接收这么大的文件。请检查网盘和反向代理的大小限制。",
                Fix::Storage,
            ),
            423 => ("网盘上的文件正被占用。请稍后重试。", Fix::Retry),
            429 => ("请求过于频繁。请稍后再连接网盘。", Fix::Retry),
            507 => ("网盘空间不足。请检查存储配额。", Fix::Storage),
            500..=599 => (
                "网盘服务暂时无法处理请求。请稍后重试，或查看服务状态。",
                Fix::Retry,
            ),
            300..=399 => (
                "服务器要求跳转。为保护凭据，请直接填写最终的 WebDAV 服务地址。",
                Fix::Address,
            ),
            200..=299 => (
                "返回的内容不符合 WebDAV 协议。请核对服务入口，避免使用网页登录地址。",
                Fix::Address,
            ),
            _ => (
                "网盘没有接受这次操作。请检查服务器设置和目录权限。",
                Fix::Storage,
            ),
        }
    } else if has("no route to host") || has("permission denied") && has("webdav") {
        (
            "无法连接网盘。若刚看到本地网络授权提示，请允许后重新测试。也请检查这台 Mac 能否访问服务器所在网络。",
            Fix::Network,
        )
    } else if has("dns lookup failed") {
        (
            "找不到服务器。请检查域名拼写和当前网络的 DNS 设置。",
            Fix::Address,
        )
    } else if has("connection refused") {
        ("服务器拒绝连接。请检查端口和服务是否已启动。", Fix::Address)
    } else if has("tls handshake") || has("certificate verification") {
        (
            "无法建立安全连接。请核对证书、服务器域名和系统时间。",
            Fix::Address,
        )
    } else if has("host key could not be verified") {
        (
            "SFTP 主机指纹未通过验证。请先与管理员核对，再选择更新后的 known_hosts 文件。",
            Fix::Address,
        )
    } else if has("request timed out") || has("operation timed out") {
        ("网盘响应超时。请检查网络和服务器状态后重试。", Fix::Retry)
    } else if has("connection interrupted")
        || has("connection failed")
        || has("request failed")
        || has("webdav propfind did not complete")
    {
        (
            "与服务器的连接中断。请检查网络和地址，再测试连接。",
            Fix::Network,
        )
    } else if has("archive authentication failed")
        || has("no saved archive credential")
        || has("saved archive credential is invalid")
    {
        (
            "无法完成登录。请重新设置此位置的密码或密钥口令。",
            Fix::Login,
        )
    } else if has("archive keychain") || has("archive credential") {
        (
            "无法使用钥匙串。请检查系统授权，或选择「仅本次使用」。",
            Fix::Login,
        )
    } else if has("archive transfer access denied") {
        ("无法访问归档目录。请检查账号的目录权限。", Fix::Address)
    } else if has("invalid archive transfer configuration")
        || has("invalid webdav")
        || has("invalid request")
    {
        (
            "连接参数不正确。请检查协议、地址、用户名和目录格式。",
            Fix::Address,
        )
    } else if has("checksum")
        || has("sha-256 mismatch")
        || has("archive manifest identity")
        || has("conflicting archive")
    {
        (
            "文件或清单校验未通过。请检查存储位置和文件版本，暂时不要释放原件。",
            Fix::Storage,
        )
    } else if has("webdav")
        && (has("http://")
            || has("https required")
            || has("cleartext")
            || has("clear-text")
            || has("requires https"))
    {
        (
            "请使用 HTTPS。只有本机和支持的私有网络地址可使用明文 HTTP。",
            Fix::Address,
        )
    } else if has("webdav")
        && (has("collection")
            || has("multistatus")
            || has("xml")
            || has("directory")
            || has("redirect")
            || has("href"))
    {
        (
            "服务器没有返回可用的 WebDAV 目录。请核对服务入口、目录和访问权限。",
            Fix::Address,
        )
    } else if has("webdav") && (has("move") || has("overwrite")) {
        (
            "网盘无法保证安全写入，已停止上传。请检查 WebDAV 移动文件和禁止覆盖功能。",
            Fix::Storage,
        )
    } else if has("webdav") && !raw.chars().any(|c| ('\u{4e00}'..='\u{9fff}').contains(&c)) {
        (
            "WebDAV 操作未完成。请测试连接并检查服务器的归档目录。",
            Fix::Retry,
        )
    } else if has("archive transfer") || has("archive entry is missing") {
        (
            "传输未完成。请检查远程目录和权限，再测试连接。",
            Fix::Storage,
        )
    } else if raw.contains("设置") && raw.contains("刷新") {
        (
            "另一处修改了设置。请先刷新，再检查并保存本次修改。",
            Fix::Settings,
        )
    } else {
        return (raw.to_owned(), None);
    };
    let line = if let Some(code) = status {
        format!("{message}  (HTTP {code})")
    } else {
        message.to_owned()
    };
    (line, Some(fix))
}

#[derive(Clone, Default)]
pub(super) struct HistoryFilter {
    pub warnings_only: bool,
    pub query: String,
}

impl Desktop {
    pub(super) fn activity(&mut self, ui: &mut Ui) {
        let total = self.events.len();
        let issues = self.events.iter().filter(|v| v.warning).count();
        ui.horizontal(|ui| {
            ui.label(title("活动记录").size(24.));
            right(ui, |ui| {
                if ui
                    .add_enabled(!self.busy(), egui::Button::new("测试当前位置"))
                    .on_disabled_hover_text("请等待正在进行的任务完成")
                    .clicked()
                {
                    if let Some(p) = self.selected().cloned() {
                        self.probe_saved(&p)
                    } else {
                        self.navigate(Page::Locations);
                    }
                }
            });
        });
        ui.label(caption(
            "仅显示本次运行中最近 100 条记录。退出后清空，文件和清单不受影响。",
        ));
        ui.add_space(5.);
        ui.horizontal(|ui| {
            if segment(ui, !self.history.warnings_only, &format!("全部  {total}")).clicked() {
                self.history.warnings_only = false
            }
            if segment(ui, self.history.warnings_only, &format!("需留意  {issues}")).clicked() {
                self.history.warnings_only = true
            }
            right(ui, |ui| {
                let response = ui.add(
                    TextEdit::singleline(&mut self.history.query)
                        .margin(Margin::symmetric(10, 7))
                        .desired_width(193.)
                        .hint_text("搜索位置、操作或结果"),
                );
                if ui.is_enabled()
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::F))
                {
                    response.request_focus();
                }
                if !self.history.query.is_empty() && ui.button("清空搜索").clicked() {
                    self.history.query.clear();
                }
            });
        });
        let needle = self.history.query.trim().to_lowercase();
        let events = self
            .events
            .iter()
            .filter(|e| {
                (!self.history.warnings_only || e.warning)
                    && (e.message.to_lowercase().contains(&needle)
                        || e.location
                            .as_ref()
                            .is_some_and(|name| name.to_lowercase().contains(&needle))
                        || e.when.contains(&needle)
                        || e.page.label().contains(&needle))
            })
            .cloned()
            .collect::<Vec<_>>();
        if events.is_empty() {
            full(ui, |ui| {
                if total == 0 {
                    section(ui, "还没有活动", "可以从下面任意一步开始");
                    ui.label(caption(
                        "测试存储位置、扫描文件或运行插件后，可以在这里查看结果。",
                    ));
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(primary("查看存储位置")).clicked() {
                            self.navigate(Page::Locations);
                        }
                        if ui.button("打开备份计划").clicked() {
                            self.navigate(Page::Plans);
                        }
                        if ui.button("浏览插件").clicked() {
                            self.navigate(Page::Hub);
                        }
                    });
                } else {
                    ui.label(title(if self.history.warnings_only && issues == 0 {
                        "本次运行没有需要留意的记录"
                    } else {
                        "没有匹配的活动"
                    }));
                    if ui.button("显示全部记录").clicked() {
                        self.history = Default::default();
                    }
                }
            });
            return;
        }
        full(ui, |ui| {
            for (i, event) in events.iter().enumerate() {
                if i > 0 {
                    ui.separator();
                }
                ui.push_id(i, |ui| {
                    ui.horizontal_top(|ui| {
                        ui.vertical(|ui| {
                            ui.set_width(72.);
                            ui.label(RichText::new(&event.when).size(13.5).color(SOFT));
                            ui.label(caption(event.page.label()));
                        });
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                if event.warning {
                                    badge(ui, "需留意", WARN, CREAM)
                                } else {
                                    badge(ui, "已记录", LEAF, MINT)
                                }
                                if let Some(label) = &event.location {
                                    ui.add(Label::new(caption(label)).truncate());
                                }
                            });
                            let (first, more) = event
                                .message
                                .split_once('\n')
                                .unwrap_or((&event.message, ""));
                            ui.add(
                                Label::new(RichText::new(first).color(if event.warning {
                                    WARN
                                } else {
                                    INK
                                }))
                                .wrap()
                                .selectable(true),
                            );
                            if !more.is_empty() {
                                ui.collapsing("查看详细记录", |ui| {
                                    ui.add(Label::new(more).wrap().selectable(true));
                                });
                            }
                            if event.warning {
                                ui.horizontal_wrapped(|ui| {
                                    if let Some(fix) = event.fix {
                                        self.fix_buttons(ui, fix, event.target.as_deref());
                                    } else if event.page != Page::History
                                        && ui
                                            .button(format!("返回{}", event.page.label()))
                                            .clicked()
                                    {
                                        self.navigate(event.page);
                                    }
                                    if ui.button("复制说明").clicked() {
                                        ui.ctx().copy_text(event.message.clone());
                                        self.copied_at = Some(Instant::now());
                                    }
                                });
                            }
                        });
                    });
                });
            }
        });
    }
    pub(super) fn fix_buttons(&mut self, ui: &mut Ui, action: Fix, id: Option<&str>) {
        let p = id.and_then(|t| {
            self.settings
                .profiles
                .iter()
                .find(|p| p.target == t)
                .cloned()
        });
        if action == Fix::Settings {
            if ui
                .add_enabled(!self.busy(), egui::Button::new("刷新设置"))
                .clicked()
            {
                self.reload();
            }
            return;
        }
        if let Some(ref profile) = p {
            if ui
                .add_enabled(!self.busy(), egui::Button::new("重新测试"))
                .clicked()
            {
                self.probe_saved(profile);
            }
            if action == Fix::Login
                && profile.backend.direct()
                && ui
                    .add_enabled(!self.busy(), egui::Button::new("设置密码"))
                    .clicked()
            {
                self.edit_password(profile);
            }
        }
        #[cfg(target_os = "macos")]
        if action == Fix::Network && ui.button("本地网络设置…").clicked() {
            self.privacy_settings("Privacy_LocalNetwork");
        }
        if ui.button("管理存储位置").clicked() {
            self.navigate(Page::Locations);
        }
    }
    #[cfg(target_os = "macos")]
    pub(super) fn privacy_settings(&mut self, pane: &str) {
        if !matches!(pane, "Privacy_LocalNetwork" | "Privacy_Accessibility") {
            return;
        }
        let result = std::process::Command::new("/usr/bin/open")
            .arg(format!(
                "x-apple.systempreferences:com.apple.preference.security?{pane}"
            ))
            .status();
        if !matches!(result,Ok(s) if s.success()) {
            self.report(
                true,
                "请打开系统设置中的「隐私与安全性」，检查 Modleaf 权限。",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn actionable_diagnostics_do_not_echo_credentials() {
        for (raw, expected) in [
            ("WebDAV PROPFIND failed: no route to host", Fix::Network),
            ("WebDAV PROPFIND failed: permission denied", Fix::Network),
            ("WebDAV PROPFIND returned HTTP 401", Fix::Login),
            ("WebDAV PROPFIND returned HTTP 403", Fix::Address),
            ("WebDAV PROPFIND returned HTTP 405", Fix::Address),
            ("WebDAV PROPFIND failed: TLS handshake failed", Fix::Address),
            ("WebDAV PROPFIND failed: DNS lookup failed", Fix::Address),
            ("WebDAV PROPFIND failed: connection refused", Fix::Address),
            ("WebDAV PROPFIND failed: request timed out", Fix::Retry),
        ] {
            let (text, fix) = describe(&format!("{raw} https://private.invalid/secret"));
            assert_eq!(fix, Some(expected));
            assert!(
                !text.contains("private") && !text.contains("secret") && !text.contains("PROPFIND")
            );
        }
        assert!(
            describe("WebDAV PROPFIND returned HTTP 401")
                .0
                .contains("401")
        );
    }
}
