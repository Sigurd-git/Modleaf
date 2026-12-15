//! A passive, left-button-only tap scoped to the verified WeChat PID.
//! Installed only for a verified foreground chat. The callback never calls
//! Accessibility, changes input, or queues events. Retain a single point for
//! the current transition, then keep only whether it was interrupted.
use super::native::Running;
use anyhow::{Result, anyhow, ensure};
use core_foundation::base::TCFType;
use core_foundation::mach_port::{CFMachPort, CFMachPortInvalidate, CFMachPortRef};
use core_foundation::runloop::{CFRunLoop, CFRunLoopSource, kCFRunLoopCommonModes};
use std::cell::Cell;
use std::ffi::c_void;
use std::rc::Rc;
use std::time::{Duration, Instant};

const LEFT_DOWN: u32 = 1;
const LISTEN_ONLY: u32 = 1;
const UPTIME_RAW: u32 = 8;

use super::native::interaction::Point;

type Event = *mut c_void;
type Callback = extern "C" fn(*mut c_void, u32, Event, *mut c_void) -> Event;

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGEventTapCreateForPid(
        pid: i32,
        place: u32,
        options: u32,
        mask: u64,
        callback: Callback,
        info: *mut c_void,
    ) -> CFMachPortRef;
    fn CGEventTapIsEnabled(port: CFMachPortRef) -> bool;
    pub(super) fn CGEventGetLocation(event: Event) -> Point;
    fn CGEventGetTimestamp(event: Event) -> u64;
    fn CGEventGetIntegerValueField(event: Event, field: u32) -> i64;
    fn clock_gettime_nsec_np(id: u32) -> u64;
}

#[derive(Clone, Copy, Default)]
enum Last {
    #[default]
    Empty,
    Down(Instant, Point),
    Claimed,
    Interrupted,
}

extern "C" fn event(_: *mut c_void, kind: u32, event: Event, info: *mut c_void) -> Event {
    if info.is_null() {
        return event;
    }
    // SAFETY: Monitor registers a fixed heap address on the main run loop.
    // It removes and invalidates the source there before freeing this cell.
    let slot = unsafe { &*info.cast::<Cell<Last>>() };
    let next = if matches!(slot.get(), Last::Claimed | Last::Interrupted)
        || kind != LEFT_DOWN
        || event.is_null()
        // SAFETY: Only inspect kCGEventSourceUserData on a live down
        // event. A lookup action must never double as a retrieval click.
        || unsafe { CGEventGetIntegerValueField(event,42) } == super::native::interaction::MARKER
    {
        Last::Interrupted
    } else {
        // SAFETY: The live mouse-down event belongs to CoreGraphics. Its
        // timestamp uses uptime in nanoseconds. Never mistake callback
        // delivery time (possibly delayed by a busy UI) for the click time.
        let (point, timestamp, now) = unsafe {
            (
                CGEventGetLocation(event),
                CGEventGetTimestamp(event),
                clock_gettime_nsec_np(UPTIME_RAW),
            )
        };
        now.checked_sub(timestamp)
            .filter(|age| *age < 1_000_000_000 && point.x.is_finite() && point.y.is_finite())
            .and_then(|age| Instant::now().checked_sub(Duration::from_nanos(age)))
            .map_or(Last::Empty, |at| Last::Down(at, point))
    };
    slot.set(next);
    event
}

pub(super) struct Monitor {
    port: CFMachPort,
    source: CFRunLoopSource,
    last: Rc<Cell<Last>>,
}

impl Monitor {
    pub(super) fn new(process: Running) -> Result<Self> {
        let last = Rc::new(Cell::new(Last::Empty));
        let info = Rc::as_ptr(&last).cast_mut().cast();
        // SAFETY: The PID passed signature and foreground checks. The mask
        // requests only left button down, never keys or movement. No source
        // can dispatch before it is attached to this thread's run loop.
        let port = unsafe {
            CGEventTapCreateForPid(process.pid, 0, LISTEN_ONLY, 1 << LEFT_DOWN, event, info)
        };
        ensure!(!port.is_null(), "无法核实微信点击位置，请检查辅助功能权限");
        // SAFETY: A successful Create returns an owned Mach port.
        let port = unsafe { CFMachPort::wrap_under_create_rule(port) };
        let source = port
            .create_runloop_source(0)
            .map_err(|_| anyhow!("无法启用微信点击检查，请重试"))?;
        // SAFETY: The common modes string is a process-lifetime CF constant.
        CFRunLoop::get_main().add_source(&source, unsafe { kCFRunLoopCommonModes });
        Ok(Self { port, source, last })
    }
    pub(super) fn ready(&self) -> bool {
        // SAFETY: The retained port is live for the duration of this call.
        unsafe { CGEventTapIsEnabled(self.port.as_concrete_TypeRef()) }
    }
    pub(super) fn recent(&self) -> Option<(Instant, [f64; 2])> {
        if let Last::Down(at, p) = self.last.get()
            && self.ready()
            && at.elapsed() <= Duration::from_secs(1)
        {
            return Some((at, [p.x, p.y]));
        }
        None
    }
    pub(super) fn expire(&self) {
        if matches!(self.last.get(), Last::Down(at, _) if at.elapsed() > Duration::from_secs(1)) {
            self.last.set(Last::Empty);
        }
    }
    pub(super) fn claim(&self) {
        self.last.set(Last::Claimed);
    }
    pub(super) fn uninterrupted(&self) -> bool {
        matches!(self.last.get(), Last::Claimed) && self.ready()
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // SAFETY: Registration and teardown run on the observer's main
        // thread. Invalidate while the callback's storage is still alive.
        unsafe {
            CFRunLoop::get_main().remove_source(&self.source, kCFRunLoopCommonModes);
            CFMachPortInvalidate(self.port.as_concrete_TypeRef());
        }
    }
}
