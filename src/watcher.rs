//! The main thread owns accessibility state and decisions. Workers only
//! inspect the local catalog until explicit consent and a final focus check.
use anyhow::{Context, Result, ensure};
use leaf_archive::{Card, CardChoice, Progress, RestoredCard, Settings, Source, State, Task};
use leaf_wx_observer::{Hit, Observer};
use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

enum Stage {
    Lookup(mpsc::Receiver<Result<CardChoice>>),
    Fetch {
        gate: mpsc::Receiver<mpsc::SyncSender<bool>>,
        result: mpsc::Receiver<Result<RestoredCard>>,
    },
}
struct Request {
    hit: Hit,
    target: Option<String>,
    task: Task,
    progress: Arc<Mutex<Progress>>,
    stage: Option<Stage>,
    started: Instant,
}
impl Drop for Request {
    fn drop(&mut self) {
        self.task.cancel();
    }
}

impl Request {
    fn lookup(state: &State, s: &Settings, hit: Hit) -> Result<Self> {
        let (tx, rx) = mpsc::sync_channel(1);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let shared = progress.clone();
        let task = Task::new(move |p| {
            if let Ok(mut last) = shared.lock() {
                *last = p
            }
        });
        task.update("正在本机匹配微信文件", "", 0, 0, 0, 0)?;
        let data = state.clone();
        let cfg = s.clone();
        let worker = task.clone();
        let card = Card {
            chat: hit.chat.clone(),
            name: hit.name.clone(),
            size: hit.size.clone(),
            minute: hit.minute,
        };
        std::thread::Builder::new()
            .name("wechat-match".into())
            .spawn(move || {
                let _ = tx.send(data.match_card(&cfg, &card, &worker));
            })?;
        Ok(Self {
            hit,
            target: None,
            task,
            progress,
            stage: Some(Stage::Lookup(rx)),
            started: Instant::now(),
        })
    }

    fn fetch(
        &self,
        state: &State,
        choice: CardChoice,
        transient: Option<zeroize::Zeroizing<String>>,
    ) -> Result<Stage> {
        self.task.update("正在复核微信卡片", "", 0, 0, 0, 0)?;
        let (tx, result) = mpsc::sync_channel(1);
        let (verify, gate) = mpsc::sync_channel(1);
        let data = state.clone();
        let worker = self.task.clone();
        std::thread::Builder::new()
            .name("wechat-recall".into())
            .spawn(move || {
                let output = (|| {
                    worker.check()?;
                    let cfg = data.settings()?;
                    let p = cfg.selected(Some(choice.target()))?;
                    let secret = match transient {
                        Some(password) => password,
                        None => crate::stored_secret(&cfg, p)?,
                    };
                    data.recall_choice(choice, &secret, &worker, |_| {
                        // The main thread must see the same live panel AFTER all
                        // blocking work, including any Keychain prompt and I/O.
                        let (reply, answer) = mpsc::sync_channel(1);
                        verify.send(reply).context("本次点击已取消")?;
                        Ok(answer
                            .recv_timeout(Duration::from_millis(1250))
                            .unwrap_or(false))
                    })
                })();
                let _ = tx.send(output);
            })?;
        Ok(Stage::Fetch { gate, result })
    }
}

/// Collect two identical views before associating anything. Disk work is
/// bounded to one worker and never competes with the window verification.
#[derive(Default)]
struct Capture {
    sample: Vec<leaf_wx_observer::VisibleCard>,
    checked: Option<Instant>,
    last_write: Option<Instant>,
    pending: Option<mpsc::Receiver<Result<usize>>>,
}
impl Capture {
    fn reset(&mut self) {
        self.sample.clear();
        self.checked = None;
        self.last_write = None;
    }
    fn tick(
        &mut self,
        observer: &mut Observer,
        state: &State,
        s: &Settings,
    ) -> Result<Option<String>> {
        if let Some(rx) = self.pending.take() {
            match rx.try_recv() {
                Ok(Ok(n)) if n > 0 => {
                    return Ok(Some(format!("已更新 {n} 份微信文件的本机来源记录")));
                }
                Ok(Ok(_)) => {}
                Ok(Err(_)) => {
                    self.last_write = Some(Instant::now());
                    anyhow::bail!("未能核对本机来源。本次不会关联，请检查微信账号和目录权限");
                }
                Err(mpsc::TryRecvError::Empty) => {
                    self.pending = Some(rx);
                    return Ok(None);
                }
                Err(mpsc::TryRecvError::Disconnected) => anyhow::bail!("本机来源检查已中断"),
            }
        }
        if !s.captures_cards() {
            self.reset();
            return Ok(None);
        }
        let (seen, preview) = if let Some((card, disk)) = observer.take_preview() {
            self.reset();
            (vec![card], Some(disk))
        } else {
            if self
                .checked
                .is_some_and(|t| t.elapsed() < Duration::from_millis(650))
            {
                return Ok(None);
            }
            self.checked = Some(Instant::now());
            let seen = observer.visible_cards();
            if self.sample != seen {
                self.sample = seen;
                self.last_write = None;
                return Ok(None);
            }
            if seen.is_empty()
                || self
                    .last_write
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(12))
            {
                return Ok(None);
            }
            (seen, None)
        };
        self.last_write = Some(Instant::now());
        let (tx, rx) = mpsc::sync_channel(1);
        let data = state.clone();
        let settings = s.clone();
        let cards: Vec<_> = seen
            .into_iter()
            .map(|k| Card {
                chat: k.chat,
                name: k.name,
                size: k.size,
                minute: k.minute,
            })
            .collect();
        std::thread::Builder::new()
            .name("wechat-origin".into())
            .spawn(move || {
                let result = match preview {
                    Some(name) => data.observe_preview(&settings, &cards[0], &name),
                    None => data.observe_cards(&settings, &cards),
                };
                let _ = tx.send(result);
            })?;
        self.pending = Some(rx);
        Ok(None)
    }
}

pub struct Watcher {
    observer: Observer,
    active: Option<Request>,
    last: Option<Instant>,
    capture: Capture,
}
impl Watcher {
    pub fn new(s: &Settings) -> Result<Self> {
        ensure!(!s.profiles.is_empty(), "请先添加存储位置");
        ensure!(
            s.recall_enabled && !s.disabled.contains(&Source::Wechat),
            "请先启用微信点开取回"
        );
        ensure!(
            !s.roots.contains_key(&Source::Wechat),
            "自定义微信目录只能手动取回。请在插件中心检查微信目录。"
        );
        ensure!(
            leaf_wx_observer::trusted(),
            "请在系统设置的「隐私与安全性」中允许 Modleaf 使用辅助功能"
        );
        Ok(Self {
            observer: Observer::new()?,
            capture: Capture::default(),
            active: None,
            last: None,
        })
    }
    #[cfg(feature = "desktop")]
    pub(crate) fn target(&self) -> Option<&str> {
        self.active.as_ref()?.target.as_deref()
    }
    pub fn progress(&self) -> Option<Progress> {
        self.active
            .as_ref()
            .and_then(|q| q.progress.lock().ok().map(|p| p.clone()))
    }
    #[cfg(feature = "desktop")]
    pub fn suspend_if_idle(&mut self) -> bool {
        if self.active.is_some() {
            return false;
        }
        self.capture.reset();
        self.observer.suspend();
        true
    }
    #[cfg(feature = "desktop")]
    pub fn cancel(&self) {
        if let Some(req) = &self.active {
            req.task.cancel()
        }
    }
    pub fn tick(
        &mut self,
        state: &State,
        s: &Settings,
        session: impl FnOnce(&str) -> Option<zeroize::Zeroizing<String>>,
    ) -> Result<Option<String>> {
        if self
            .last
            .is_some_and(|t| t.elapsed() < Duration::from_millis(150))
        {
            return Ok(None);
        }
        self.last = Some(Instant::now());
        if !leaf_wx_observer::trusted() {
            self.active = None;
            anyhow::bail!("辅助功能权限已关闭，已暂停点开取回")
        }
        let Some(mut req) = self.active.take() else {
            let Some(hit) = self.observer.poll()? else {
                return self.capture.tick(&mut self.observer, state, s);
            };
            self.capture.reset();
            if !s.captures_cards() || !self.observer.still_focused(&hit) {
                return Ok(None);
            }
            self.active = Some(Request::lookup(state, s, hit)?);
            return Ok(None);
        };

        req.task.check()?;
        let stage = req.stage.take().context("取回状态已过期")?;
        if !s.captures_cards() || !self.observer.still_focused(&req.hit) {
            return Ok(Some(
                if matches!(stage, Stage::Fetch { .. }) {
                    "接收窗口或卡片已变化，已停止处理，不会自动打开文件"
                } else {
                    "已离开原接收窗口，未请求下载"
                }
                .into(),
            ));
        }
        let next = match stage {
            Stage::Lookup(rx) => match rx.try_recv() {
                Ok(value) => {
                    let choice = value?;
                    req.target = Some(choice.target().to_owned());
                    let transient = session(choice.target());
                    req.fetch(state, choice, transient)?
                }
                Err(mpsc::TryRecvError::Empty) => Stage::Lookup(rx),
                Err(mpsc::TryRecvError::Disconnected) => anyhow::bail!("本机匹配任务意外退出"),
            },
            Stage::Fetch { gate, result } => {
                if let Ok(reply) = gate.try_recv() {
                    let approved = !req.task.cancelled() && self.observer.still_focused(&req.hit);
                    let _ = reply.send(approved);
                }
                match result.try_recv() {
                    Ok(value) => {
                        let restored = value?;
                        req.task.check()?;
                        restored.checked_path(state)?;
                        ensure!(
                            self.observer.still_focused(&req.hit),
                            "附件已取回，原接收窗口已变化，未自动打开"
                        );
                        self.observer
                            .dismiss_verified(&req.hit)
                            .context("文件已取回，微信窗口验证失败，请手动打开")?;
                        let path = restored.checked_path(state)?;
                        let action = path
                            .file_name()
                            .and_then(|name| name.to_str())
                            .and_then(leaf_archive::recall_action)
                            .context("文件已取回，无法确定打开方式")?;
                        let outcome = match action {
                            leaf_archive::RecallAction::Preview => {
                                if modleaf_platform::preview_file(
                                    path,
                                    modleaf_platform::PreviewSource::Restored,
                                )
                                .is_ok()
                                {
                                    "已取回并请求系统预览"
                                } else {
                                    let file = restored.checked_path(state)?;
                                    modleaf_platform::reveal_file(file)
                                        .context("文件已取回，预览不可用，请查看微信原位置")?;
                                    "已取回，预览不可用，已在访达中显示"
                                }
                            }
                            leaf_archive::RecallAction::Open => {
                                modleaf_platform::open_file(path)
                                    .context("文件已取回，请从微信原位置打开")?;
                                "已校验并请求打开"
                            }
                        };
                        return Ok(Some(format!(
                            "{outcome}，耗时 {:.1} 秒",
                            req.started.elapsed().as_secs_f32()
                        )));
                    }
                    Err(mpsc::TryRecvError::Empty) => Stage::Fetch { gate, result },
                    Err(mpsc::TryRecvError::Disconnected) => anyhow::bail!("取回任务意外退出"),
                }
            }
        };
        req.stage = Some(next);
        self.active = Some(req);
        Ok(None)
    }
}
pub fn watch(state: &State, s: &Settings, seconds: Option<u64>, key: Option<&str>) -> Result<()> {
    let mut w = Watcher::new(s)?;
    let target = s.selected(key)?.target.clone();
    let transient = std::env::var("MODLEAF_PASSWORD")
        .ok()
        .map(zeroize::Zeroizing::new);
    let start = Instant::now();
    eprintln!("正在监听所有聊天，只取回已核对来源的微信原卡片");
    let mut noted = false;
    loop {
        if seconds.is_some_and(|n| start.elapsed() >= Duration::from_secs(n)) && w.active.is_none()
        {
            return Ok(());
        }
        match w.tick(state, s, |id| {
            if id == target && !s.remembered.contains(id) {
                transient.clone()
            } else {
                None
            }
        }) {
            Ok(Some(msg)) => {
                eprintln!("{}  {msg}", chrono::Local::now().format("%H:%M:%S%.3f"));
                noted = false;
            }
            Ok(None) => {}
            Err(e) => {
                eprintln!("处理已停止，{e:#}");
                noted = false;
            }
        }
        if !noted && w.progress().is_some_and(|p| p.bytes > 0) {
            eprintln!("已开始校验指定文件");
            noted = true;
        }
        leaf_wx_observer::wait_for_ui(Duration::from_millis(175));
    }
}
