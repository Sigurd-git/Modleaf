//! Keep Accessibility objects on the main thread and file I/O on a worker.
//! Only an explicitly bound, newly focused card may start a network request.
use anyhow::{Context, Result, ensure};
use leaf_archive::{Binding, Progress, Settings, Source, Stamp, State, Task};
use leaf_wx_observer::{Hit, Observer};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

struct Request {
    hit: Hit,
    binding: Binding,
    task: Task,
    progress: Arc<Mutex<Progress>>,
    result: mpsc::Receiver<Result<(PathBuf, Stamp)>>,
    started: Instant,
}
pub struct Watcher {
    observer: Observer,
    active: Option<Request>,
    last: Option<Instant>,
}
impl Watcher {
    pub fn new(s: &Settings) -> Result<Self> {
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
        ensure!(
            s.wechat.iter().any(|b| b.chat == s.chat),
            "当前聊天还没有关联的文件"
        );
        Ok(Self {
            observer: Observer::for_chat(&s.chat)?,
            active: None,
            last: None,
        })
    }
    #[cfg(feature = "desktop")]
    pub(crate) fn target(&self) -> Option<&str> {
        self.active.as_ref().map(|r| r.binding.target.as_str())
    }
    pub fn progress(&self) -> Option<Progress> {
        self.active
            .as_ref()
            .and_then(|q| q.progress.lock().ok().map(|p| p.clone()))
    }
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
            .is_some_and(|t| t.elapsed() < Duration::from_millis(155))
        {
            return Ok(None);
        }
        self.last = Some(Instant::now());
        ensure!(
            leaf_wx_observer::trusted(),
            "辅助功能权限已关闭，已暂停点开取回"
        );
        if let Some(req) = self.active.as_ref() {
            match req.result.try_recv() {
                Ok(output) => {
                    let req = self.active.take().unwrap();
                    req.task.check()?;
                    let (path, stamp) = output?;
                    state.ready_to_open(&req.binding, &path, &stamp)?;
                    ensure!(
                        self.observer.still_focused(&req.hit),
                        "附件已取回，接收窗口不再位于前台，未打开或关闭任何窗口"
                    );
                    self.observer
                        .dismiss_verified(&req.hit)
                        .context("文件已取回，微信窗口验证失败，请手动打开")?;
                    state.ready_to_open(&req.binding, &path, &stamp)?;
                    modleaf_platform::open_file(&path).context("文件已取回，请从微信原位置打开")?;
                    return Ok(Some(format!(
                        "已校验并请求打开，耗时 {:.1} 秒",
                        req.started.elapsed().as_secs_f32()
                    )));
                }
                Err(mpsc::TryRecvError::Empty) => {
                    if !self.observer.still_focused(&req.hit) {
                        req.task.cancel();
                    }
                    return Ok(None);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.active = None;
                    anyhow::bail!("取回任务意外退出")
                }
            }
        }
        self.observer.bind_chat(&s.chat)?;
        let Some(hit) = self.observer.poll()? else {
            return Ok(None);
        };
        let Some(binding) = s.binding(&hit.chat, &hit.name, &hit.size).cloned() else {
            return Ok(Some("该卡片没有唯一关联，没有发出下载请求".into()));
        };
        if !self.observer.still_focused(&hit) {
            return Ok(None);
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let shared = progress.clone();
        let task = Task::new(move |p| {
            if let Ok(mut last) = shared.lock() {
                *last = p
            }
        });
        let bound = binding.clone();
        let data = state.clone();
        let worker = task.clone();
        let transient = session(&bound.target);
        std::thread::Builder::new()
            .name("wechat-recall".into())
            .spawn(move || {
                let result = (|| {
                    let cfg = data.settings()?;
                    let p = cfg.selected(Some(&bound.target))?;
                    let secret = match transient {
                        Some(password) => password,
                        None => crate::stored_secret(&cfg, p)?,
                    };
                    data.recall(&bound, &secret, &worker)
                })();
                let _ = tx.send(result);
            })?;
        self.active = Some(Request {
            hit,
            binding,
            task,
            progress,
            result: rx,
            started: Instant::now(),
        });
        Ok(Some("刚刚点开的卡片与本机关联一致，正在核对归档".into()))
    }
}
impl Drop for Watcher {
    fn drop(&mut self) {
        self.cancel()
    }
}
pub fn watch(state: &State, s: &Settings, seconds: Option<u64>, key: Option<&str>) -> Result<()> {
    let mut w = Watcher::new(s)?;
    let target = s.selected(key)?.target.clone();
    let transient = std::env::var("MODLEAF_PASSWORD")
        .ok()
        .map(zeroize::Zeroizing::new);
    let start = Instant::now();
    eprintln!("正在等候已关联的微信文件卡片");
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
