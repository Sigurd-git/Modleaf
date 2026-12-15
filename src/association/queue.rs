//! GUI work is planned off-thread. A plan is just a snapshot of authenticated
//! local originals. Losing the worker or restarting the app loses no backup.
use super::*;
use leaf_archive::HistoryScope;
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

enum Outcome {
    Planned(Result<Vec<HistoryJob>>),
    Done(Report, Result<()>),
}
struct Work {
    cancel: Task,
    rx: mpsc::Receiver<Outcome>,
    searching: bool,
    progress: Arc<Mutex<(usize, usize)>>,
}
impl Drop for Work {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}

#[derive(Default)]
pub(crate) struct Queue {
    work: Option<Work>,
    pending: Vec<HistoryJob>,
    completed: HashSet<(String, String)>,
    rescan: bool,
    explicit: bool,
    not_before: Option<Instant>,
    next: Option<Instant>,
    notice: String,
    failures: u8,
}

impl Queue {
    pub fn refresh(&mut self) {
        if !self.explicit {
            self.rescan = true;
            self.failures = 0;
        }
    }
    pub fn reset(&mut self) {
        self.cancel();
        self.notice.clear();
        self.refresh();
    }
    pub fn start(&mut self) {
        self.cancel();
        self.explicit = true;
        // An accessibility-initiated press may not reset the hardware timer.
        // Give the user the same opportunity to stop either kind of start.
        self.not_before = Some(Instant::now() + Duration::from_secs(EXPLICIT_IDLE));
        self.rescan = true;
        self.notice.clear();
    }
    pub fn cancel(&mut self) {
        if let Some(work) = &self.work {
            work.cancel.cancel()
        }
        self.explicit = false;
        self.pending.clear();
        self.not_before = None;
        self.rescan = false;
        self.failures = 0;
        self.notice = "已停止本轮核对，已保存的关联会保留。".into();
        self.next = None;
    }
    pub fn requested(&self) -> bool {
        self.explicit
    }
    pub fn searching(&self) -> bool {
        self.work.as_ref().is_some_and(|w| w.searching)
    }
    fn waiting(&self) -> u64 {
        let countdown = self.not_before.map_or(0, |t| {
            t.saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil() as u64
        });
        countdown.max(leaf_wx_observer::search_idle_remaining(EXPLICIT_IDLE))
    }
    pub fn status(&self, paused: bool) -> String {
        if let Some(work) = &self.work {
            if work.cancel.cancelled() {
                return "正在停止核对…".into();
            }
            if !work.searching {
                return "正在本机查找可核对的原件…".into();
            }
            if let Ok((i, n)) = work.progress.lock().map(|v| *v)
                && n != 0
            {
                return format!("正在核对第 {i} 份，共 {n} 份。操作键盘或鼠标即可中断。");
            }
            return "正在核对微信搜索窗口…".into();
        }
        if !self.pending.is_empty() {
            let n = self.pending.len();
            if self.explicit {
                let secs = self.waiting();
                return if secs > 0 {
                    format!("{n} 份待核对。继续空闲 {secs} 秒后切到微信，操作电脑会重新计时。")
                } else {
                    format!("{n} 份待核对。等待微信就绪，请保留一个未最小化的微信主窗口。")
                };
            }
            return format!("{n} 份待核对。微信在前台、电脑空闲 {BACKGROUND_IDLE} 秒后开始。");
        }
        if !self.notice.is_empty() {
            return self.notice.clone();
        }
        if paused {
            "空闲核对已暂停，已关联的文件仍可点开取回。".into()
        } else {
            "备份完成后自动寻找原消息，无需翻聊天记录。".into()
        }
    }

    fn spawn(&mut self, state: &State, s: &Settings, plan: bool) -> Result<()> {
        let (tx, rx) = mpsc::sync_channel(1);
        let progress = Arc::new(Mutex::new((0, 0)));
        let shared = progress.clone();
        let task = Task::new(move |p| {
            if let Ok(mut at) = shared.lock() {
                *at = (p.index, p.total)
            }
        });
        let cancel = task.clone();
        let data = state.clone();
        let cfg = s.clone();
        let explicit = self.explicit;
        let mut jobs = Vec::new();
        if plan {
            self.rescan = false;
            self.pending.clear();
        } else {
            // Keep an automatic visit short. A longer, explicit batch is
            // interruptible on any physical input just like an idle visit.
            let n = if explicit {
                self.pending.len()
            } else {
                self.pending.len().min(3)
            };
            jobs.extend(self.pending.drain(..n));
        }
        std::thread::Builder::new()
            .name("wechat-history".into())
            .spawn(move || {
                let out = if plan {
                    let scope = if explicit {
                        HistoryScope::Existing
                    } else {
                        HistoryScope::Backups
                    };
                    Outcome::Planned(data.history_jobs(&cfg, scope, &task))
                } else {
                    let mut report = Report::default();
                    let idle = if explicit {
                        EXPLICIT_IDLE
                    } else {
                        BACKGROUND_IDLE
                    };
                    let res = associate(&data, &cfg, &task, &jobs, idle, explicit, &mut report);
                    Outcome::Done(report, res)
                };
                let _ = tx.send(out);
            })?;
        self.work = Some(Work {
            cancel,
            rx,
            searching: !plan,
            progress,
        });
        Ok(())
    }

    fn outcome(&mut self, out: Outcome) -> Result<Option<String>> {
        match out {
            Outcome::Planned(planned) => {
                self.pending = planned?;
                if !self.explicit {
                    self.pending.retain(|job| {
                        let (target, id) = job.id();
                        !self.completed.contains(&(target.to_owned(), id.to_owned()))
                    });
                }
                if self.pending.is_empty() && self.explicit {
                    self.explicit = false;
                    self.notice =
                        "没有可补关联的原件。缺少原件、版本已变或有冲突的文件会保留归档。".into();
                    return Ok(Some(self.notice.clone()));
                }
            }
            Outcome::Done(report, res) => {
                self.completed.extend(report.finished);
                let explicit = std::mem::take(&mut self.explicit);
                if let Err(err) = res {
                    if err
                        .downcast_ref::<std::io::Error>()
                        .is_some_and(|e| e.kind() == std::io::ErrorKind::Interrupted)
                    {
                        // Taking back the Mac is routine, not a failed attempt.
                        // No error toast and no retry budget consumed.
                        self.pending.clear();
                        self.rescan = !explicit;
                        self.next = Some(Instant::now() + Duration::from_secs(BACKGROUND_IDLE));
                        self.notice = if explicit {
                            format!(
                                "已停止操作微信，本轮关联 {} 份。点「补关联已有归档」可继续。",
                                report.associated
                            )
                        } else {
                            "已让出窗口，下次空闲时继续。".into()
                        };
                        return Ok(None);
                    }
                    self.failures = self.failures.saturating_add(1);
                    self.rescan = !explicit && self.failures <= 2;
                    self.pending.clear();
                    self.next = Some(Instant::now() + Duration::from_secs(120));
                    anyhow::bail!("已关联 {} 份。{err}", report.associated)
                }
                self.failures = 0;
                self.notice = match report.archive_only + report.changed {
                    0 => format!("核对完成，新增关联 {} 份。", report.associated),
                    n if report.associated == 0 => {
                        format!("{n} 份未能确认来源，仍可从归档手动取回。")
                    }
                    n => format!(
                        "新增关联 {} 份，另有 {n} 份未能确认，保留归档。",
                        report.associated
                    ),
                };
                self.next = Some(Instant::now() + Duration::from_secs(30));
                return Ok(Some(self.notice.clone()));
            }
        }
        Ok(None)
    }

    /// Called by the existing heartbeat. Planning never blocks the observer.
    /// The final start gate discards the old click baseline before any event.
    pub fn poll(
        &mut self,
        state: &State,
        s: &Settings,
        available: bool,
        suspend: impl FnOnce() -> bool,
    ) -> Result<Option<String>> {
        if let Some(worker) = &self.work {
            if !available && worker.searching {
                worker.cancel.cancel()
            }
            let result = match worker.rx.try_recv() {
                Ok(result) => result,
                Err(mpsc::TryRecvError::Empty) => return Ok(None),
                Err(_) => {
                    self.work = None;
                    self.explicit = false;
                    anyhow::bail!("本轮核对意外停止，已完成的关联仍保留")
                }
            };
            let cancelled = worker.cancel.cancelled();
            self.work = None;
            if cancelled {
                if let Outcome::Done(r, _) = result {
                    self.completed.extend(r.finished);
                }
                if self.explicit && !self.rescan {
                    self.cancel();
                }
                return Ok(None);
            }
            let info = self.outcome(result);
            if let Err(err) = &info {
                self.notice = err.to_string();
                self.explicit = false;
            }
            return info;
        }
        if !available
            || !s.captures_cards()
            || (s.pause_wechat_search && !self.explicit)
            || self.next.is_some_and(|t| Instant::now() < t)
        {
            return Ok(None);
        }
        if self.rescan {
            self.spawn(state, s, true)?;
        } else if !self.pending.is_empty() {
            if self.explicit && self.waiting() > 0 {
                return Ok(None);
            }
            self.next = Some(Instant::now() + Duration::from_secs(2));
            let seconds = if self.explicit {
                EXPLICIT_IDLE
            } else {
                BACKGROUND_IDLE
            };
            if leaf_wx_observer::search_ready(seconds, self.explicit) && suspend() {
                self.spawn(state, s, false)?;
            }
        }
        Ok(None)
    }
}
