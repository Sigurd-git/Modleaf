//! Cooperative cancellation and bounded progress updates for large transfers.
#![forbid(unsafe_code)]
use std::{
    io::{self, Read, Write},
    sync::Arc,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Upload,
    Verify,
}

type Hook = dyn Fn(Phase, u64) -> io::Result<()> + Send + Sync;
#[derive(Clone, Default)]
pub struct Monitor(Option<Arc<Hook>>);

impl Monitor {
    pub fn new(hook: impl Fn(Phase, u64) -> io::Result<()> + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(hook)))
    }
    pub fn notify(&self, phase: Phase, done: u64) -> io::Result<()> {
        if let Some(f) = &self.0 {
            f(phase, done)?
        }
        Ok(())
    }
    pub fn stream<T>(&self, io: T, phase: Phase, size: u64) -> io::Result<Metered<T>> {
        self.notify(phase, 0)?;
        Ok(Metered {
            monitor: self.clone(),
            io,
            phase,
            size,
            done: 0,
            last: 0,
        })
    }
}

pub struct Metered<T> {
    monitor: Monitor,
    io: T,
    phase: Phase,
    size: u64,
    done: u64,
    last: u64,
}
impl<T> Metered<T> {
    fn advance(&mut self, n: usize) -> io::Result<()> {
        self.done = self.done.saturating_add(n as u64);
        if self.done != self.last && (self.done >= self.size || self.done - self.last >= 256 * 1024)
        {
            self.monitor.notify(self.phase, self.done)?;
            self.last = self.done;
        }
        Ok(())
    }
}
impl<T: Read> Read for Metered<T> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let n = self.io.read(out)?;
        self.advance(n)?;
        Ok(n)
    }
}
impl<T: Write> Write for Metered<T> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let n = self.io.write(data)?;
        self.advance(n)?;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.io.flush()
    }
}
