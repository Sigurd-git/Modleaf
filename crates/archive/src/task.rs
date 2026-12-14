use anyhow::{Result, ensure};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Clone, Default, Debug)]
pub struct Progress {
    pub phase: String,
    pub item: String,
    pub index: usize,
    pub total: usize,
    pub done: u64,
    pub bytes: u64,
}
#[derive(Clone)]
pub struct Task {
    cancel: Arc<AtomicBool>,
    notify: Arc<dyn Fn(Progress) + Send + Sync>,
    saved: Arc<dyn Fn(&crate::Record) + Send + Sync>,
}
impl Default for Task {
    fn default() -> Self {
        Self::new(|_| {})
    }
}
impl Task {
    pub fn new(notify: impl Fn(Progress) + Send + Sync + 'static) -> Self {
        Self {
            cancel: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(notify),
            saved: Arc::new(|_| {}),
        }
    }
    /// Called only once a complete, durable record exists in the local index.
    pub fn on_saved(mut self, cb: impl Fn(&crate::Record) + Send + Sync + 'static) -> Self {
        self.saved = Arc::new(cb);
        self
    }
    pub(crate) fn saved(&self, row: &crate::Record) {
        (self.saved)(row)
    }
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed)
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled(), "操作已取消，已完成的文件仍然保留");
        Ok(())
    }
    pub fn update(
        &self,
        phase: &str,
        item: &str,
        index: usize,
        total: usize,
        done: u64,
        bytes: u64,
    ) -> Result<()> {
        self.check()?;
        (self.notify)(Progress {
            phase: phase.into(),
            item: item.into(),
            index,
            total,
            done,
            bytes,
        });
        Ok(())
    }
}
