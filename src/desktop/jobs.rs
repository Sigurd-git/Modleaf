use super::*;

pub(super) struct Job {
    rx: mpsc::Receiver<Result<Outcome>>,
    progress: Arc<Mutex<Progress>>,
    pub task: Task,
    pub cancelable: bool,
    origin: (Page, Option<String>),
}
impl Job {
    pub(super) fn location(&mut self, id: String) {
        self.origin.1 = Some(id);
    }
    pub fn progress(&self) -> Progress {
        self.progress
            .lock()
            .ok()
            .map(|p| p.clone())
            .unwrap_or_default()
    }
}
pub(super) enum Outcome {
    Message(String),
    Checked(locations::Probe, String, locations::Check),
    Credential(String),
    Forgotten(String),
    Dispatch(PathBuf, bool),
    Updated(String, Vec<String>),
    Index(library::Index),
    Cards(WeChatIndex),
    Scanned(Box<Policy>, Scan),
    Plugins(String),
    Text(String, String, String),
    Created(PathBuf),
    Installed(String),
    Preview(Box<preview::Loaded>),
    Review(DialogInfo),
    Trim(usize),
}
pub(super) struct DialogInfo {
    pub source: PathBuf,
    pub binary: PathBuf,
    pub hash: String,
    pub manifest: modleaf_sdk::Manifest,
}
pub(super) enum OperationKind {
    Backup(Option<Source>),
    Sync,
    Verify(Record),
    Preview(Record),
    Restore(Record, Option<PathBuf>),
    Release(Vec<Record>, Option<PathBuf>),
    Recover(String),
    Trim,
}
impl Desktop {
    pub(super) fn start(
        &mut self,
        phase: &str,
        cancelable: bool,
        work: impl FnOnce(State, Settings, Task) -> Result<Outcome> + Send + 'static,
    ) {
        if self.busy() {
            self.report(true, "已有进行中的任务，请等它完成");
            return;
        }
        self.spawn(false, phase, cancelable, work)
    }
    pub(super) fn can_preview(&self) -> bool {
        !self.closing && self.reader.is_none() && (self.updates.is_some() || !self.busy())
    }
    pub(super) fn read_only(
        &mut self,
        phase: &str,
        cancelable: bool,
        work: impl FnOnce(State, Settings, Task) -> Result<Outcome> + Send + 'static,
    ) {
        if self.can_preview() {
            self.spawn(true, phase, cancelable, work)
        }
    }
    fn spawn(
        &mut self,
        reader: bool,
        phase: &str,
        cancelable: bool,
        work: impl FnOnce(State, Settings, Task) -> Result<Outcome> + Send + 'static,
    ) {
        let state = self.state.clone();
        let s = self.settings.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        let progress = Arc::new(Mutex::new(Progress {
            phase: phase.into(),
            ..Default::default()
        }));
        let last = progress.clone();
        let task = Task::new(move |p| {
            if let Ok(mut x) = last.lock() {
                *x = p
            }
        });
        let worker = task.clone();
        match std::thread::Builder::new()
            .name("modleaf-job".into())
            .spawn(move || {
                let _ = tx.send(work(state, s, worker));
            }) {
            Ok(_) => {
                let origin = self.default_origin();
                let slot = if reader {
                    &mut self.reader
                } else {
                    &mut self.job
                };
                *slot = Some(Job {
                    rx,
                    progress,
                    task,
                    cancelable,
                    origin,
                });
            }
            Err(e) => self.error(e.into()),
        }
    }
    pub(super) fn receive(&mut self, ctx: &egui::Context) {
        if let Some(stream) = &self.updates {
            self.library.publish(stream);
        }
        self.poll_job(ctx, true);
        self.poll_job(ctx, false);
    }
    fn poll_job(&mut self, ctx: &egui::Context, reader: bool) {
        let slot = if reader {
            &mut self.reader
        } else {
            &mut self.job
        };
        let Some(job) = slot.as_ref() else { return };
        let outcome = match job.rx.try_recv() {
            Ok(v) => v,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(90));
                return;
            }
            Err(_) => Err(anyhow::anyhow!(
                "任务意外结束，请在归档文件中检查有无待恢复的操作"
            )),
        };
        let origin = job.origin.clone();
        *slot = None;
        if !reader && self.updates.take().is_some() {
            self.association.refresh();
            self.cards_dirty = true;
            self.dirty = true;
            self.attempt_cache = None;
        }
        if self.closing {
            return;
        }
        self.event_origin = Some(origin);
        match outcome {
            Err(e) => {
                let line = feedback::describe(&format!("{e:#}")).0;
                if matches!(self.dialog, Some(Dialog::Location | Dialog::Secret)) {
                    self.storage.problem = Some(line);
                }
                self.error(e)
            }
            Ok(Outcome::Checked(scope, id, check)) => self.finish_probe(scope, id, check),
            Ok(Outcome::Credential(id)) => {
                self.transient.remove(&id);
                self.connections.remove(&id);
                self.reload();
                if matches!(self.dialog, Some(Dialog::Secret)) {
                    self.storage.clear_private();
                    self.dialog = None;
                }
                self.report(
                    false,
                    "已存到这台 Mac 的钥匙串，重新打开 Modleaf 后仍可使用。",
                );
            }
            Ok(Outcome::Forgotten(id)) => {
                self.transient.remove(&id);
                self.connections.remove(&id);
                self.reload();
                self.report(false, "已忘记此位置的 Modleaf 凭据。");
            }
            Ok(Outcome::Message(s)) => self.report(false, s),
            Ok(Outcome::Dispatch(path, open)) => {
                let res = if open {
                    modleaf_platform::open_file(&path)
                } else {
                    modleaf_platform::reveal_file(&path)
                };
                match res {
                    Ok(()) => self.report(
                        false,
                        if open {
                            "已请求系统打开临时副本"
                        } else {
                            "已请求 Finder 显示临时副本"
                        },
                    ),
                    Err(e) => self.error(e),
                }
            }
            Ok(Outcome::Text(id, action, text)) => {
                if self.workshop.active == id && self.workshop.action == action {
                    self.workshop.output = Some(text);
                    self.report(false, "插件已完成");
                }
            }
            Ok(Outcome::Created(path)) => {
                self.workshop.project = Some(path);
                self.report(false, "项目已创建，可以复制构建命令或在 Finder 中查看。");
            }
            Ok(Outcome::Installed(id)) => {
                self.refresh_plugins();
                if self.page == Page::Develop && self.dialog.is_none() {
                    self.navigate(Page::Hub);
                    self.workshop.local_tab = true;
                }
                self.report(false, format!("插件 {id} 已安装，可以在插件中心使用。"));
            }
            Ok(Outcome::Plugins(s)) => {
                self.refresh_plugins();
                self.report(false, s);
            }
            Ok(Outcome::Review(d)) => {
                self.dialog = Some(Dialog::Trust {
                    manifest: d.manifest,
                    hash: d.hash,
                    source: d.source,
                    binary: d.binary,
                })
            }
            Ok(Outcome::Cards(index)) => {
                self.library.update_card_filter();
                self.cards = Some(index);
            }
            Ok(Outcome::Updated(line, problems)) => {
                self.association.refresh();
                self.cards_dirty = true;
                self.dirty = true;
                self.issues(line, &problems);
            }
            Ok(Outcome::Index(index)) => {
                if self.selected().is_some_and(|p| p.target == index.target) {
                    self.library.accept(index);
                } else {
                    self.dirty = true;
                }
            }
            Ok(Outcome::Scanned(policy, _)) if *policy != self.policy => {
                self.report(
                    false,
                    "扫描期间条件已更改，已丢弃旧结果。请按新条件重新扫描。",
                );
            }
            Ok(Outcome::Scanned(_, report)) => {
                self.issues(
                    format!(
                        "扫描完成，检查 {} 项，符合条件 {} 项。未上传",
                        report.checked,
                        report.candidates.len()
                    ),
                    &report.issues,
                );
                self.library.scanned(report);
            }
            Ok(Outcome::Preview(p)) => {
                self.library.invalidate_thumbnail(&p.row);
                if self.dialog.is_none() {
                    // Only a user-requested, already verified WeChat preview can
                    // enter this branch. Background thumbnails never reach it.
                    if p.row.source == Source::Wechat
                        && recall_action(p.row.name()) == Some(RecallAction::Preview)
                        && p.path.file_name().and_then(|f| f.to_str()) == Some(p.row.name())
                        && modleaf_platform::preview_file(
                            &p.path,
                            modleaf_platform::PreviewSource::Cached,
                        )
                        .is_ok()
                    {
                        self.report(false, "已校验临时副本并请求系统预览");
                    } else {
                        self.dialog = Some(Dialog::Preview(Box::new(Preview::new(ctx, *p))));
                    }
                }
            }
            Ok(Outcome::Trim(n)) => {
                if n > 0 {
                    self.report(false, format!("已清理 {n} 份到期预览"));
                }
            }
        }
        self.event_origin = None;
        ctx.request_repaint();
    }
    fn issues(&mut self, line: String, issues: &[String]) {
        if issues.is_empty() {
            self.report(false, line);
            return;
        }
        let mut notes = issues
            .iter()
            .take(20)
            .map(|line| feedback::describe(line).0)
            .collect::<Vec<_>>()
            .join("\n");
        if issues.len() > 20 {
            notes.push_str("\n其余项目请缩小范围后重试。");
        }
        let fix = issues.iter().find_map(|v| feedback::describe(v).1);
        self.notify(
            true,
            format!("{line}，{} 条提示\n{notes}", issues.len()),
            fix,
        )
    }
    pub(super) fn operation(&mut self, op: OperationKind) {
        let Some(p) = self.selected().cloned() else {
            self.navigate(Page::Locations);
            return;
        };
        self.run_at(p, op);
    }
    fn run_at(&mut self, p: Profile, op: OperationKind) {
        let transient = self.transient.get(&p.target).cloned();
        let id = p.target.clone();
        if let OperationKind::Preview(r) = op {
            self.read_only("准备预览", true, move |state, s, task| {
                let path = match state.cached_preview(&r)? {
                    Some(path) => path,
                    None => {
                        ensure!(s == state.settings()?, "磁盘设置已变化，请刷新后重试");
                        let key = match transient {
                            Some(k) => k,
                            None => crate::stored_secret(&s, &p)?,
                        };
                        state.connect(&p, &key, &task)?.preview(&r)?
                    }
                };
                Ok(Outcome::Preview(Box::new(preview::load(r, path, &task)?)))
            });
            return;
        }
        if self.busy() {
            return;
        }
        let stream = if matches!(op, OperationKind::Backup(_) | OperationKind::Sync)
            && self.settings.selected.as_ref() == Some(&p.target)
        {
            let (tx, rx) = mpsc::channel();
            self.updates = Some(rx);
            Some(tx)
        } else {
            None
        };
        if matches!(
            op,
            OperationKind::Release(..) | OperationKind::Recover(_) | OperationKind::Restore(..)
        ) {
            self.dirty = true;
        }
        self.start(
            "准备归档任务",
            !matches!(op, OperationKind::Trim),
            move |state, s, task| {
                ensure!(s == state.settings()?, "磁盘设置已变化，请刷新后重试");
                if let OperationKind::Trim = op {
                    return Ok(Outcome::Trim(
                        state.trim(&p, chrono::Utc::now().timestamp())?,
                    ));
                }
                if let OperationKind::Recover(id) = &op
                    && let Some(path) = state.recover_local(&p, id)?
                {
                    return Ok(Outcome::Updated(
                        format!("已在本机恢复 {}", files::filename(&path)?),
                        vec![],
                    ));
                }
                let task = if let Some(tx) = stream {
                    if let Ok(index) = library::Index::load(&state, &s, &p, &task) {
                        let _ = tx.send(library::Update::Initial(index));
                    }
                    let data = state.clone();
                    let cfg = s.clone();
                    task.on_saved(move |row| {
                        let presence = data.presence(&cfg, row, false);
                        let _ = tx.send(library::Update::Saved(Box::new(row.clone()), presence));
                    })
                } else {
                    task
                };
                let key = match transient {
                    Some(k) => k,
                    None => crate::stored_secret(&s, &p)?,
                };
                let mut archive = state.connect(&p, &key, &task)?;
                Ok(match op {
                    OperationKind::Backup(src) => {
                        let report = archive.backup(src)?;
                        Outcome::Updated(
                            format!(
                                "{}  ·  新增 {} 项，已有 {} 项（含 {} 项快速检查），本机原件已保留",
                                p.label, report.added, report.unchanged, report.incremental
                            ),
                            report.issues,
                        )
                    }
                    OperationKind::Sync => {
                        let r = archive.sync()?;
                        Outcome::Updated(
                            format!(
                                "已从 {} 新增 {} 份清单，已有 {} 份",
                                p.label, r.added, r.unchanged
                            ),
                            r.issues,
                        )
                    }
                    OperationKind::Verify(r) => {
                        archive.verify(&r)?;
                        Outcome::Message(format!(
                            "{} 的远端清单、长度和 SHA-256 均已验证",
                            r.name()
                        ))
                    }
                    OperationKind::Preview(_) => unreachable!(),
                    OperationKind::Restore(r, to) => {
                        let path = if let Some(dir) = to {
                            archive.export(&r, &dir)?
                        } else {
                            archive.restore(&r)?
                        };
                        Outcome::Updated(format!("已校验并保存到 {}", path.display()), vec![])
                    }
                    OperationKind::Release(items, external) => {
                        let r = archive.release(&items, external.as_deref())?;
                        Outcome::Updated(
                            format!(
                                "已释放 {} 项，预计收回 {}，另有 {} 份微信记录补全旧版链接",
                                r.ids.len(),
                                human(r.estimated_bytes),
                                r.migrated
                            ),
                            r.issues,
                        )
                    }
                    OperationKind::Recover(id) => {
                        let path = archive.recover(&id)?;
                        Outcome::Updated(format!("恢复完成，{}", path.display()), vec![])
                    }
                    OperationKind::Trim => unreachable!(),
                })
            },
        );
        if let Some(job) = self.job.as_mut() {
            job.origin.1 = Some(id);
        } else {
            self.updates = None;
        }
    }
    pub(super) fn maintain(&mut self, ctx: &egui::Context) {
        if self.job.is_some() {
            ctx.request_repaint_after(Duration::from_millis(90));
        }
        if self.closing || self.busy() || self.dialog.is_some() || self.association.searching() {
            return;
        }
        // A list refresh takes the operation lock and suspends the click
        // observer. Coalesce background observations until this window gets
        // focus again. Scheduled jobs below still run while minimized.
        let refresh_lists = self.watcher.is_none()
            || ctx.input(|i| i.focused)
            || (self.page == Page::WeChat && self.cards.is_none());
        if refresh_lists && self.cards_dirty && !self.settings.profiles.is_empty() {
            self.cards_dirty = false;
            self.cards = None;
            self.start("离线匹配微信文件", true, |state, s, task| {
                state
                    .wechat_index_for(&task, s.selected.as_deref())
                    .map(Outcome::Cards)
            });
            ctx.request_repaint();
            return;
        }
        if refresh_lists
            && self.dirty
            && self.page == Page::Library
            && let Some(p) = self.selected().cloned()
        {
            self.dirty = false;
            self.start("读取本机清单", true, move |state, s, task| {
                Ok(Outcome::Index(library::Index::load(&state, &s, &p, &task)?))
            });
            ctx.request_repaint();
            return;
        }
        ctx.request_repaint_after(Duration::from_secs(20));
        if self
            .housekeeping
            .is_some_and(|t| t.elapsed() < Duration::from_secs(19))
        {
            return;
        }
        self.housekeeping = Some(Instant::now());
        let now = chrono::Utc::now().timestamp();
        for p in &self.settings.profiles {
            let key = &p.target;
            if p.policy.scheduled
                && !self.settings.active_policy(p).sources.is_empty()
                && self
                    .last_attempt
                    .get(key)
                    .is_none_or(|q| q.elapsed() >= Duration::from_secs(300))
            {
                match self.state.attempt(key) {
                    Ok(last) if p.policy.due(last, now) => {
                        self.last_attempt.insert(key.clone(), Instant::now());
                        self.run_at(p.clone(), OperationKind::Backup(None));
                        if let Some(job) = self.job.as_mut() {
                            job.origin.0 = Page::Plans;
                        }
                        ctx.request_repaint();
                        return;
                    }
                    Err(e) => {
                        self.last_attempt.insert(key.clone(), Instant::now());
                        self.error(e);
                        return;
                    }
                    _ => {}
                }
            }
        }
        for p in &self.settings.profiles {
            if self
                .last_trim
                .get(&p.target)
                .is_none_or(|q| q.elapsed() >= Duration::from_secs(3600))
            {
                self.last_trim.insert(p.target.clone(), Instant::now());
                self.run_at(p.clone(), OperationKind::Trim);
                ctx.request_repaint();
                return;
            }
        }
    }
}
