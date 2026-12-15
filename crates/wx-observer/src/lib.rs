//! Observes newly shown WeChat file receive windows and matches them to a single
//! visible file card in the current foreground conversation.

use std::fmt;

/// Keep AppKit foreground application state current for command-line observers.
/// GUI users already have a main run loop.
pub fn wait_for_ui(duration: std::time::Duration) {
    let until = std::time::Instant::now() + duration;
    #[cfg(target_os = "macos")]
    {
        use core_foundation::runloop::{CFRunLoop, kCFRunLoopDefaultMode};
        // SAFETY: Default mode is a system-provided process-lifetime CFString.
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, duration, false);
    }
    if let Some(remaining) = until.checked_duration_since(std::time::Instant::now()) {
        std::thread::sleep(remaining)
    }
}

#[cfg(any(target_os = "macos", test))]
mod clock;
#[cfg(any(target_os = "macos", test))]
mod history_label;
#[cfg(any(target_os = "macos", test))]
mod state;

#[cfg(target_os = "macos")]
mod mac;

#[cfg(target_os = "macos")]
pub use mac::{Lookup, Observer, request_permission, search_idle_remaining, search_ready, trusted};

#[cfg(target_os = "macos")]
pub fn with_search<T>(
    seconds: u64,
    explicit: bool,
    live: &dyn Fn() -> bool,
    use_lookup: impl FnOnce(&mut Lookup<'_>) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    objc2::rc::autoreleasepool(|_| {
        let mut lookup = Lookup::begin(seconds, explicit, live)?;
        use_lookup(&mut lookup)
    })
}

#[cfg(not(target_os = "macos"))]
pub fn search_idle_remaining(seconds: u64) -> u64 {
    seconds
}

#[cfg(not(target_os = "macos"))]
pub fn search_ready(_: u64, _: bool) -> bool {
    false
}

/// Ephemeral file-card metadata. Never log titles or other chat contents.
#[derive(Clone, Eq, PartialEq)]
pub struct VisibleCard {
    pub chat: String,
    pub name: String,
    pub size: String,
    pub minute: i64,
}

/// The displayed identity of a single, freshly matched file card.
///
/// Keep this on the observer's UI thread. The download worker only needs a copy
/// of the displayed fields. Displayed sizes can be rounded by WeChat.
#[derive(Clone)]
pub struct Hit {
    pub name: String,
    pub size: String,
    pub chat: String,
    pub minute: i64,
    pub window: u32,
    #[cfg(target_os = "macos")]
    permit: std::rc::Rc<std::cell::Cell<bool>>,
}

impl fmt::Debug for Hit {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Hit")
            .field("window", &self.window)
            .finish_non_exhaustive()
    }
}

#[cfg(not(target_os = "macos"))]
pub struct Observer {
    _private: (),
}

#[cfg(not(target_os = "macos"))]
impl Observer {
    pub fn new() -> anyhow::Result<Self> {
        anyhow::bail!("WeChat window observation requires macOS")
    }

    pub fn visible_cards(&self) -> Vec<VisibleCard> {
        Vec::new()
    }

    pub fn take_preview(&mut self) -> Option<(VisibleCard, String)> {
        None
    }

    pub fn suspend(&mut self) {}

    pub fn poll(&mut self) -> anyhow::Result<Option<Hit>> {
        anyhow::bail!("WeChat window observation requires macOS")
    }

    pub fn still_focused(&self, _: &Hit) -> bool {
        false
    }

    pub fn dismiss_verified(&self, _: &Hit) -> anyhow::Result<()> {
        anyhow::bail!("WeChat window observation requires macOS")
    }
}

#[cfg(not(target_os = "macos"))]
pub fn trusted() -> bool {
    false
}
