//! Narrow primitives for a verified, idle search session. No typing, paste,
//! global shortcuts, event suppression, drag, double-click or file opening.
use super::*;
use core_foundation::url::CFURL;
use std::path::PathBuf;

pub(in crate::mac) const MARKER: i64 = 0x4d4f_444c_4541_4605;
const HID: i32 = 1;
const SESSION_TAP: u32 = 1;
const USER_DATA: u32 = 42;
const INPUT: [u32; 14] = [1, 2, 3, 4, 5, 6, 7, 10, 11, 12, 22, 25, 26, 27];

#[repr(C)]
#[derive(Clone, Copy, PartialEq)]
pub(in crate::mac) struct Point {
    pub(in crate::mac) x: f64,
    pub(in crate::mac) y: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementSetAttributeValue(item: CFTypeRef, key: CFStringRef, value: CFTypeRef) -> i32;
    fn AXUIElementCreateSystemWide() -> CFTypeRef;
    fn AXUIElementCopyElementAtPosition(
        element: CFTypeRef,
        x: f32,
        y: f32,
        hit: *mut CFTypeRef,
    ) -> i32;
    fn CGEventSourceSecondsSinceLastEventType(state: i32, event: u32) -> f64;
    fn CGEventSourceCounterForEventType(state: i32, event: u32) -> u32;
    fn CGEventSourceButtonState(state: i32, button: u32) -> bool;
    fn CGEventSourceFlagsState(state: i32) -> u64;
    fn CGEventCreateMouseEvent(
        source: CFTypeRef,
        kind: u32,
        location: Point,
        button: u32,
    ) -> CFTypeRef;
    fn CGEventCreateKeyboardEvent(source: CFTypeRef, key: u16, down: bool) -> CFTypeRef;
    fn CGEventSetIntegerValueField(event: CFTypeRef, field: u32, value: i64);
    fn CGEventPost(tap: u32, event: CFTypeRef);
    fn CGEventPostToPid(pid: i32, event: CFTypeRef);
    fn CGEventCreate(source: CFTypeRef) -> CFTypeRef;

    fn CGWarpMouseCursorPosition(location: Point) -> i32;
}

/// Whole seconds left in a quiet period. No key or pointer data is captured.
pub fn idle_remaining(seconds: u64) -> u64 {
    if !hands_off() {
        return seconds;
    }
    // SAFETY: The event constants are from CGEventTypes.h. NaN and negative
    // durations become zero, so an invalid sample cannot satisfy the gate.
    let elapsed = INPUT
        .iter()
        .map(|&kind| unsafe { CGEventSourceSecondsSinceLastEventType(HID, kind) as u64 })
        .min()
        .unwrap_or(0);
    seconds.saturating_sub(elapsed)
}

pub fn idle(seconds: u64) -> bool {
    seconds != 0 && idle_remaining(seconds) == 0
}

fn hands_off() -> bool {
    // SAFETY: Check for shift, control, option and command (ignore caps lock).
    unsafe {
        CGEventSourceFlagsState(HID) & 0x001e_0000 == 0
            && !(0..3).any(|b| CGEventSourceButtonState(HID, b))
    }
}

fn counts() -> [u32; INPUT.len()] {
    // SAFETY: Only event counters, never actual keys, are read.
    INPUT.map(|t| unsafe { CGEventSourceCounterForEventType(HID, t) })
}

fn owned(raw: CFTypeRef) -> Option<CFType> {
    // SAFETY: All callers pass a retained Create/Copy result.
    (!raw.is_null()).then(|| unsafe { CFType::wrap_under_create_rule(raw) })
}

fn cursor() -> Option<Point> {
    // SAFETY: A null source requests the current pointer position.
    let e = owned(unsafe { CGEventCreate(null()) })?;
    // SAFETY: e retains the CGEvent until after this call.
    let pt = unsafe { crate::mac::click::CGEventGetLocation(e.as_CFTypeRef().cast_mut()) };
    (pt.x.is_finite() && pt.y.is_finite()).then_some(pt)
}

pub(in crate::mac) struct Input {
    counts: [u32; INPUT.len()],
    original: Point,
    last: Option<Point>,
}

impl Input {
    pub(in crate::mac) fn capture() -> Option<Self> {
        Some(Self {
            counts: counts(),
            original: cursor()?,
            last: None,
        })
    }

    pub(in crate::mac) fn quiet(&self) -> bool {
        hands_off() && counts() == self.counts
    }

    pub(in crate::mac) fn restore(&mut self) {
        if let Some(pt) = self.last.take()
            && self.quiet()
            && cursor().is_some_and(|now| (pt.x - now.x).abs() < 1. && (pt.y - now.y).abs() < 1.)
            && pt != self.original
            && self.quiet()
        {
            // SAFETY: Return to the captured point only if the pointer is
            // still at our own click, allowing subpixel display rounding.
            unsafe {
                CGWarpMouseCursorPosition(self.original);
            }
        }
    }

    pub(in crate::mac) fn click(
        &mut self,
        at: [f64; 2],
        right: bool,
        validate: impl FnOnce(&Ax) -> bool,
    ) -> Option<()> {
        let point = Point { x: at[0], y: at[1] };
        if !point.x.is_finite() || !point.y.is_finite() || !self.quiet() {
            return None;
        }
        let make = |kind| {
            // SAFETY: Type and button are a matching left/right pair, with
            // a finite point in the global display coordinate system.
            let event =
                owned(unsafe { CGEventCreateMouseEvent(null(), kind, point, u32::from(right)) })?;
            // SAFETY: Each event is uniquely owned and has mouse fields.
            unsafe {
                CGEventSetIntegerValueField(event.as_CFTypeRef(), 1, 1);
                CGEventSetIntegerValueField(event.as_CFTypeRef(), USER_DATA, MARKER);
            }
            Some(event)
        };
        let down = make(if right { 3 } else { 1 })?;
        let up = make(if right { 4 } else { 2 })?;
        // SAFETY: Retain the system-wide element and the hit for this check.
        let system = owned(unsafe { AXUIElementCreateSystemWide() })?;
        let mut hit = null();
        // SAFETY: The system-wide AX object and out pointer are live.
        if unsafe {
            AXUIElementCopyElementAtPosition(
                system.as_CFTypeRef(),
                point.x as f32,
                point.y as f32,
                &mut hit,
            )
        } != 0
        {
            return None;
        }
        if !validate(&Ax::from_value(owned(hit)?)?) || !self.quiet() {
            return None;
        }
        // SAFETY: The caller has just checked the foreground process,
        // exact hit, current row and ownership. Post a single paired click
        // without holding down the button while waiting for a response.
        unsafe {
            CGEventPost(SESSION_TAP, down.as_CFTypeRef());
            CGEventPost(SESSION_TAP, up.as_CFTypeRef());
        }
        self.last = Some(point);
        Some(())
    }

    pub(in crate::mac) fn escape(&self, pid: i32) -> Option<()> {
        // SAFETY: Escape (53) only, and only for the exact WeChat process
        // whose unchanged search/context menu was just checked by the caller.
        let down = owned(unsafe { CGEventCreateKeyboardEvent(null(), 53, true) })?;
        let up = owned(unsafe { CGEventCreateKeyboardEvent(null(), 53, false) })?;
        if !self.quiet() {
            return None;
        }
        // SAFETY: Both retained events stay alive through posting.
        unsafe {
            for e in [&down, &up] {
                CGEventSetIntegerValueField(e.as_CFTypeRef(), USER_DATA, MARKER);
                CGEventPostToPid(pid, e.as_CFTypeRef());
            }
        }
        Some(())
    }
}

impl Ax {
    pub(in crate::mac) fn boolean(&self, key: &str, b: &Budget) -> Option<bool> {
        self.attribute(key, b)?
            .downcast_into::<CFBoolean>()
            .map(bool::from)
    }

    pub(in crate::mac) fn selection_url(&self, b: &Budget) -> Option<PathBuf> {
        let v = self.attribute("AXURL", b)?.downcast_into::<CFURL>()?;
        if !v.get_string().to_string().starts_with("file:///") {
            return None;
        }
        v.to_path()
    }

    fn set(&self, key: &str, value: CFTypeRef) -> bool {
        let key = CFString::new(key);
        // SAFETY: Callers provide a live AX element and CFString or CFBoolean.
        unsafe {
            AXUIElementSetAttributeValue(self.reference(), key.as_concrete_TypeRef(), value) == 0
        }
    }

    pub(in crate::mac) fn set_query(&self, query: &str) -> bool {
        self.set("AXValue", CFString::new(query).as_CFTypeRef())
    }

    pub(in crate::mac) fn activate(&self) -> bool {
        self.set("AXFrontmost", CFBoolean::true_value().as_CFTypeRef())
    }

    pub(in crate::mac) fn action(&self, name: &'static str) -> bool {
        let name = CFString::new(name);
        // SAFETY: The item and action string remain live for the call.
        unsafe { AXUIElementPerformAction(self.reference(), name.as_concrete_TypeRef()) == 0 }
    }
}

pub(in crate::mac) fn running(finder: bool) -> Option<Running> {
    let id = if finder {
        ns_string!("com.apple.finder")
    } else {
        ns_string!("com.tencent.xinWeChat")
    };
    let apps = NSRunningApplication::runningApplicationsWithBundleIdentifier(id);
    if apps.len() != 1 {
        return None;
    }
    let app = apps.firstObject()?;
    let pid = app.processIdentifier();
    // Finder can be launched by the login session without a launch date.
    // Lookup also retains its NSRunningApplication and checks its code signature.
    let date = match app.launchDate() {
        Some(value) => value.timeIntervalSinceReferenceDate(),
        None if finder => 0.,
        None => return None,
    };
    (pid > 0 && date.is_finite() && !app.isTerminated() && (finder || !app.isHidden())).then_some(
        Running {
            pid,
            launch_bits: date.to_bits(),
        },
    )
}
