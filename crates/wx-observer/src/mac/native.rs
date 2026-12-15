use std::ffi::c_void;
use std::ptr::null;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, ensure};
use core_foundation::array::{CFArray, CFArrayRef};
use core_foundation::base::{CFIndex, CFType, CFTypeID, CFTypeRef, TCFType};
use core_foundation::boolean::CFBoolean;
use core_foundation::dictionary::{CFDictionary, CFDictionaryRef};
use core_foundation::number::CFNumber;
use core_foundation::string::{CFString, CFStringRef};
use objc2_app_kit::{NSRunningApplication, NSWorkspace};
use objc2_foundation::ns_string;

pub(super) mod interaction;

const AX_UNSUPPORTED: i32 = -25205;
const AX_NO_VALUE: i32 = -25212;
const AX_VALUE_ERROR: u32 = 5;
const AX_POSITION: u32 = 1;
const AX_SIZE: u32 = 2;
const CG_ALL_WINDOWS: u32 = 0;
const AX_TIMEOUT: f32 = 0.095;
const SEC_SIGNING_INFORMATION: u32 = 1 << 1;
const WECHAT_TEAM: &str = "5A4RE8SF68";

const SIGNING_REQUIREMENT: &str = r#"
    anchor apple generic
    and identifier "com.tencent.xinWeChat"
    and (certificate leaf[field.1.2.840.113635.100.6.1.9] exists
        or (certificate 1[field.1.2.840.113635.100.6.2.6] exists
            and certificate leaf[field.1.2.840.113635.100.6.1.13] exists
            and certificate leaf[subject.OU] = "5A4RE8SF68"))
    and info[CFBundleShortVersionString] = "4.2.0"
    and info[CFBundleVersion] = "270416"
"#;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXIsProcessTrustedWithOptions(options: CFDictionaryRef) -> u8;
    static kAXTrustedCheckOptionPrompt: CFStringRef;
    fn AXUIElementGetTypeID() -> CFTypeID;
    fn AXUIElementCreateApplication(pid: i32) -> CFTypeRef;
    fn AXUIElementSetMessagingTimeout(element: CFTypeRef, timeout: f32) -> i32;
    fn AXUIElementCopyAttributeValue(
        element: CFTypeRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> i32;
    fn AXUIElementCopyMultipleAttributeValues(
        element: CFTypeRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementGetAttributeValueCount(
        element: CFTypeRef,
        attribute: CFStringRef,
        count: *mut CFIndex,
    ) -> i32;
    fn AXUIElementCopyAttributeValues(
        element: CFTypeRef,
        attribute: CFStringRef,
        start: CFIndex,
        count: CFIndex,
        values: *mut CFArrayRef,
    ) -> i32;
    fn AXUIElementGetPid(element: CFTypeRef, pid: *mut i32) -> i32;
    fn AXUIElementPerformAction(element: CFTypeRef, action: CFStringRef) -> i32;
    fn AXValueGetTypeID() -> CFTypeID;
    fn AXValueGetType(value: CFTypeRef) -> u32;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, target: *mut c_void) -> u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(options: u32, relative_to_window: u32) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dictionary: CFDictionaryRef, rect: *mut Rect)
    -> bool;
    static kCGWindowOwnerPID: CFStringRef;
    static kCGWindowNumber: CFStringRef;
    static kCGWindowBounds: CFStringRef;
    static kCGWindowIsOnscreen: CFStringRef;
}

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    fn SecRequirementCreateWithString(
        requirement: CFStringRef,
        flags: u32,
        result: *mut CFTypeRef,
    ) -> i32;
    fn SecCodeCopyGuestWithAttributes(
        host: CFTypeRef,
        attributes: CFDictionaryRef,
        flags: u32,
        code: *mut CFTypeRef,
    ) -> i32;
    fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, requirement: CFTypeRef) -> i32;
    fn SecCodeCopyStaticCode(code: CFTypeRef, flags: u32, result: *mut CFTypeRef) -> i32;
    fn SecCodeCopySigningInformation(
        code: CFTypeRef,
        flags: u32,
        result: *mut CFDictionaryRef,
    ) -> i32;
    static kSecGuestAttributePid: CFStringRef;
    static kSecCodeInfoTeamIdentifier: CFStringRef;
}

/// Check the user's existing Accessibility grant without requesting one.
pub fn trusted() -> bool {
    // SAFETY: This API takes no parameters and does not prompt for trust.
    unsafe { AXIsProcessTrusted() != 0 }
}

/// Request the system's own Accessibility prompt only after a user's click.
/// This never changes the permission or starts monitoring by itself.
pub fn request_permission() {
    // SAFETY: the framework constant is a borrowed process-lifetime CFString.
    let key = unsafe { CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt) };
    let options = CFDictionary::from_CFType_pairs(&[(key, CFBoolean::true_value())]);
    // SAFETY: the argument is a live, immutable Core Foundation dictionary.
    unsafe {
        AXIsProcessTrustedWithOptions(options.as_concrete_TypeRef());
    }
}

pub(super) struct Requirement(CFType);

impl Requirement {
    pub(super) fn new() -> Result<Self> {
        Self::compile(SIGNING_REQUIREMENT)
    }

    fn compile(requirement: &str) -> Result<Self> {
        let requirement = CFString::new(requirement);
        let mut compiled = null();
        // SAFETY: The requirement string and writable out pointer are valid.
        let status = unsafe {
            SecRequirementCreateWithString(requirement.as_concrete_TypeRef(), 0, &mut compiled)
        };
        ensure!(
            status == 0 && !compiled.is_null(),
            "could not compile the WeChat signing requirement"
        );
        // SAFETY: Successful Create returns an owned SecRequirement CF object.
        Ok(Self(unsafe { CFType::wrap_under_create_rule(compiled) }))
    }

    pub(super) fn verify(&self, process: Running) -> Result<()> {
        let code = self.valid_code(process.pid)?;
        self.verify_team(&code)
    }

    pub(super) fn finder(pid: i32) -> Result<()> {
        Self::compile(r#"anchor apple and identifier "com.apple.finder""#)?.valid_code(pid)?;
        Ok(())
    }

    fn valid_code(&self, pid: i32) -> Result<CFType> {
        // SAFETY: Security.framework provides this process-lifetime CFString.
        let pid_key = unsafe { CFString::wrap_under_get_rule(kSecGuestAttributePid) };
        let attributes = CFDictionary::from_CFType_pairs(&[(pid_key, CFNumber::from(pid))]);
        let mut code = null();
        // SAFETY: Null selects the kernel as host. The attributes dictionary,
        // code out pointer, and compiled requirement have the expected types.
        let status = unsafe {
            SecCodeCopyGuestWithAttributes(null(), attributes.as_concrete_TypeRef(), 0, &mut code)
        };
        ensure!(
            status == 0 && !code.is_null(),
            "could not resolve the running WeChat signature"
        );
        // SAFETY: Successful Copy returns an owned SecCode CF object.
        let code = unsafe { CFType::wrap_under_create_rule(code) };
        // SAFETY: code and the requirement were returned by Security.framework.
        let status = unsafe { SecCodeCheckValidity(code.as_CFTypeRef(), 0, self.0.as_CFTypeRef()) };
        ensure!(
            status == 0,
            "the running WeChat signature or build is unsupported"
        );
        Ok(code)
    }

    fn verify_team(&self, code: &CFType) -> Result<()> {
        // The Mac App Store leaf belongs to Apple rather than Tencent. Bind
        // both distribution routes to the team in the validated CodeDirectory.
        let mut static_code = null();
        // SAFETY: code is a retained SecCode and static_code is a writable out parameter.
        let status = unsafe { SecCodeCopyStaticCode(code.as_CFTypeRef(), 0, &mut static_code) };
        ensure!(
            status == 0 && !static_code.is_null(),
            "could not read the WeChat signing identity"
        );
        // SAFETY: Successful Copy returns an owned SecStaticCode CF object.
        let static_code = unsafe { CFType::wrap_under_create_rule(static_code) };
        let mut info = null();
        // SAFETY: static_code is a SecStaticCode and info is a writable out parameter.
        let status = unsafe {
            SecCodeCopySigningInformation(
                static_code.as_CFTypeRef(),
                SEC_SIGNING_INFORMATION,
                &mut info,
            )
        };
        ensure!(
            status == 0 && !info.is_null(),
            "could not read the WeChat signing identity"
        );
        // SAFETY: Successful Copy returns an owned dictionary of signing information.
        let info = unsafe { CFDictionary::<CFString, CFType>::wrap_under_create_rule(info) };
        // SAFETY: Security.framework provides this process-lifetime CFString.
        let key = unsafe { CFString::wrap_under_get_rule(kSecCodeInfoTeamIdentifier) };
        let team = info
            .find(&key)
            .and_then(|value| value.downcast::<CFString>());
        ensure!(
            team.as_ref()
                .is_some_and(|team| team == &CFString::new(WECHAT_TEAM)),
            "the running WeChat signing team is unsupported"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) struct Running {
    pub(super) pid: i32,
    launch_bits: u64,
}

pub(super) fn only_front_running() -> Option<Running> {
    let app = NSWorkspace::sharedWorkspace().frontmostApplication()?;
    let bundle = ns_string!("com.tencent.xinWeChat");
    if app.bundleIdentifier().as_deref() != Some(bundle) || !app.isActive() || app.isTerminated() {
        return None;
    }
    let candidates = NSRunningApplication::runningApplicationsWithBundleIdentifier(bundle);
    if candidates.len() != 1 {
        return None;
    }
    let only = candidates.firstObject()?;
    let pid = app.processIdentifier();
    let launch = app.launchDate()?.timeIntervalSinceReferenceDate();
    let only_launch = only.launchDate()?.timeIntervalSinceReferenceDate();
    if pid <= 0 || only.processIdentifier() != pid || !launch.is_finite() || launch != only_launch {
        return None;
    }
    Some(Running {
        pid,
        launch_bits: launch.to_bits(),
    })
}

#[derive(Clone)]
pub(super) struct Ax(CFType);

impl PartialEq for Ax {
    fn eq(&self, other: &Self) -> bool {
        self.0 == other.0
    }
}

pub(super) struct Budget {
    deadline: Instant,
    running: Running,
}

impl Budget {
    pub(super) fn new(running: Running) -> Self {
        Self {
            deadline: Instant::now() + Duration::from_millis(145),
            running,
        }
    }

    pub(super) fn remaining(&self) -> Option<()> {
        (Instant::now() < self.deadline).then_some(())
    }

    pub(super) fn still_foreground(&self) -> Option<()> {
        self.remaining()?;
        (only_front_running() == Some(self.running)).then_some(())
    }
}

impl Ax {
    fn from_value(value: CFType) -> Option<Self> {
        // SAFETY: AXUIElementGetTypeID takes no arguments.
        if value.type_of() != unsafe { AXUIElementGetTypeID() } {
            return None;
        }
        let node = Self(value);
        // SAFETY: This object is an AXUIElement. Its timeout affects only this
        // reference, so the host's other AX operations retain their settings.
        (unsafe { AXUIElementSetMessagingTimeout(node.reference(), AX_TIMEOUT) } == 0)
            .then_some(node)
    }

    fn reference(&self) -> CFTypeRef {
        self.0.as_CFTypeRef()
    }

    pub(super) fn app(pid: i32) -> Result<Self> {
        // SAFETY: AXUIElementCreateApplication accepts a process identifier.
        let app = unsafe { AXUIElementCreateApplication(pid) };
        if app.is_null() {
            return Err(anyhow!(
                "could not connect to the WeChat accessibility tree"
            ));
        }
        // SAFETY: Successful Create returns an owned AXUIElement CF object.
        let app = Self(unsafe { CFType::wrap_under_create_rule(app) });
        // SAFETY: app retains a valid application AXUIElement.
        let status = unsafe { AXUIElementSetMessagingTimeout(app.reference(), AX_TIMEOUT) };
        ensure!(
            status == 0,
            "could not limit WeChat accessibility messaging"
        );
        Ok(app)
    }

    pub(super) fn pid(&self, budget: &Budget) -> Option<i32> {
        budget.remaining()?;
        let mut pid = 0;
        // SAFETY: self is an AXUIElement and pid is a writable out pointer.
        (unsafe { AXUIElementGetPid(self.reference(), &mut pid) } == 0).then_some(pid)
    }

    fn properties<const N: usize>(
        &self,
        names: [&str; N],
        budget: &Budget,
    ) -> Option<[Option<CFType>; N]> {
        budget.remaining()?;
        let keys = CFArray::from_CFTypes(&names.map(CFString::new));
        let mut values = null();
        // SAFETY: self is an AXUIElement and keys an array of CFStrings.
        // The SDK defines options 0 as returning per-attribute errors in AXValues.
        let status = unsafe {
            AXUIElementCopyMultipleAttributeValues(
                self.reference(),
                keys.as_concrete_TypeRef(),
                0,
                &mut values,
            )
        };
        if status != 0 || values.is_null() {
            return None;
        }
        // SAFETY: Successful Copy returns an owned CFArray containing CF objects.
        let values = unsafe { CFArray::<CFType>::wrap_under_create_rule(values) };
        if values.len() != N as CFIndex {
            return None;
        }
        let mut output = std::array::from_fn(|_| None);
        for (index, value) in values.iter().enumerate() {
            // SAFETY: An AXValueGetType call is made only for an AXValue.
            if unsafe {
                value.type_of() == AXValueGetTypeID()
                    && AXValueGetType(value.as_CFTypeRef()) == AX_VALUE_ERROR
            } {
                let mut error: i32 = 0;
                // SAFETY: the requested payload is an AXError, represented by i32.
                let read = unsafe {
                    AXValueGetValue(
                        value.as_CFTypeRef(),
                        AX_VALUE_ERROR,
                        (&raw mut error).cast(),
                    )
                };
                if read == 0 || !matches!(error, AX_UNSUPPORTED | AX_NO_VALUE) {
                    return None;
                }
            } else {
                output[index] = Some((*value).clone());
            }
        }
        Some(output)
    }

    fn attribute(&self, name: &str, budget: &Budget) -> Option<CFType> {
        budget.remaining()?;
        let name = CFString::new(name);
        let mut value = null();
        // SAFETY: self is an AXUIElement, name is a CFString and value is writable.
        let status = unsafe {
            AXUIElementCopyAttributeValue(self.reference(), name.as_concrete_TypeRef(), &mut value)
        };
        if status != 0 || value.is_null() {
            return None;
        }
        // SAFETY: Successful Copy returns an owned Core Foundation object.
        Some(unsafe { CFType::wrap_under_create_rule(value) })
    }

    pub(super) fn node(&self, name: &str, budget: &Budget) -> Option<Self> {
        Self::from_value(self.attribute(name, budget)?)
    }

    pub(super) fn flags(&self, budget: &Budget) -> Option<(String, String, String)> {
        let [id, role, subrole] =
            self.properties(["AXIdentifier", "AXRole", "AXSubrole"], budget)?;
        let read = |value: Option<CFType>| {
            value
                .and_then(CFType::downcast_into::<CFString>)
                .map(|v| v.to_string())
                .unwrap_or_default()
        };
        Some((read(id), read(role), read(subrole)))
    }

    pub(super) fn text(&self, key: &str, budget: &Budget) -> Option<String> {
        self.attribute(key, budget)?
            .downcast_into::<CFString>()
            .map(|v| v.to_string())
    }

    pub(super) fn captions(&self, budget: &Budget) -> Option<Vec<String>> {
        let read = |value: Option<CFType>| {
            value
                .and_then(CFType::downcast_into::<CFString>)
                .map(|v| v.to_string())
        };
        Some(
            self.properties(["AXTitle", "AXValue", "AXDescription"], budget)?
                .into_iter()
                .filter_map(read)
                .collect(),
        )
    }

    pub(super) fn nodes(
        &self,
        attribute: &str,
        limit: usize,
        budget: &Budget,
    ) -> Option<Vec<Self>> {
        budget.remaining()?;
        let key = CFString::new(attribute);
        let mut count = 0;
        // SAFETY: self is an AXUIElement, key a CFString and count is writable.
        let status = unsafe {
            AXUIElementGetAttributeValueCount(
                self.reference(),
                key.as_concrete_TypeRef(),
                &mut count,
            )
        };
        if status == AX_UNSUPPORTED || status == AX_NO_VALUE {
            return Some(Vec::new());
        }
        if status != 0 || count < 0 || count > limit as CFIndex {
            return None;
        }
        if count == 0 {
            return Some(Vec::new());
        }
        budget.remaining()?;
        let mut values = null();
        // SAFETY: self and key have the expected types, and the range and out
        // pointer are valid. An intervening AX list change is checked below.
        let status = unsafe {
            AXUIElementCopyAttributeValues(
                self.reference(),
                key.as_concrete_TypeRef(),
                0,
                count,
                &mut values,
            )
        };
        if status != 0 || values.is_null() {
            return None;
        }
        // SAFETY: Successful Copy returns an owned CFArray of Core Foundation objects.
        let values = unsafe { CFArray::<CFType>::wrap_under_create_rule(values) };
        if values.len() != count {
            return None;
        }
        values
            .iter()
            .map(|value| Self::from_value((*value).clone()))
            .collect()
    }

    pub(super) fn enabled(&self, budget: &Budget) -> bool {
        self.attribute("AXEnabled", budget)
            .and_then(CFType::downcast_into::<CFBoolean>)
            .is_some_and(bool::from)
    }

    pub(super) fn rect(&self, budget: &Budget) -> Option<Rect> {
        let [position, size] = self.properties(["AXPosition", "AXSize"], budget)?;
        let (position, size) = (position?, size?);
        let mut rect = Rect::default();
        // SAFETY: Both objects must be AXValues. The requested point and size
        // each contain two CGFloat values, the same layout as the output fields.
        let valid = unsafe {
            position.type_of() == AXValueGetTypeID()
                && size.type_of() == AXValueGetTypeID()
                && AXValueGetValue(
                    position.as_CFTypeRef(),
                    AX_POSITION,
                    (&raw mut rect.origin).cast(),
                ) != 0
                && AXValueGetValue(size.as_CFTypeRef(), AX_SIZE, (&raw mut rect.size).cast()) != 0
        };
        (valid && rect.finite()).then_some(rect)
    }

    pub(super) fn press_close(&self) -> Result<()> {
        let action = CFString::new("AXPress");
        // SAFETY: this private call receives the exact validated close button
        // from the observer's final recheck. The AX element and string are live.
        let status =
            unsafe { AXUIElementPerformAction(self.reference(), action.as_concrete_TypeRef()) };
        ensure!(
            status == 0,
            "WeChat did not acknowledge the matched close button ({status})"
        );
        Ok(())
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct Rect {
    pub(super) origin: [f64; 2],
    pub(super) size: [f64; 2],
}

impl Rect {
    pub(super) fn contains(self, point: [f64; 2]) -> bool {
        self.valid()
            && (0..2)
                .all(|i| point[i] >= self.origin[i] && point[i] < self.origin[i] + self.size[i])
    }
    fn finite(self) -> bool {
        self.origin.into_iter().chain(self.size).all(f64::is_finite)
    }

    fn valid(self) -> bool {
        self.finite() && self.size[0] > 0.0 && self.size[1] > 0.0
    }

    fn is_window_size(self) -> bool {
        self.size[0] > 64.0 && self.size[1] > 55.0
    }

    pub(super) fn above(self, card: Self) -> bool {
        self.valid()
            && card.valid()
            && self.origin[1] + self.size[1] <= card.origin[1] + 3.
            && self.origin[1] + self.size[1] >= card.origin[1] - 64.
    }

    pub(super) fn near(self, other: Self) -> bool {
        self.origin
            .into_iter()
            .chain(self.size)
            .zip(other.origin.into_iter().chain(other.size))
            .all(|(left, right)| (left - right).abs() <= 3.0)
    }

    pub(super) fn intersection(self, other: Self) -> Option<Self> {
        let origin = [
            self.origin[0].max(other.origin[0]),
            self.origin[1].max(other.origin[1]),
        ];
        let end_x = (self.origin[0] + self.size[0]).min(other.origin[0] + other.size[0]);
        let end_y = (self.origin[1] + self.size[1]).min(other.origin[1] + other.size[1]);
        let rect = Self {
            origin,
            size: [end_x - origin[0], end_y - origin[1]],
        };
        rect.valid().then_some(rect)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Window {
    pub(super) id: u32,
    pub(super) on_screen: bool,
    pub(super) rect: Rect,
}

pub(super) fn windows(process: Running, budget: &Budget) -> Option<Vec<Window>> {
    budget.still_foreground()?;
    // Capture IDs, visibility and geometry together. Querying the visible
    // subset separately races with the receive panel's opening animation.
    // SAFETY: All windows uses no relative window and returns a retained list.
    let list = unsafe { CGWindowListCopyWindowInfo(CG_ALL_WINDOWS, 0) };
    if list.is_null() {
        return None;
    }
    // SAFETY: Successful Copy returns a retained CFArray of dictionaries.
    let list = unsafe { CFArray::<CFType>::wrap_under_create_rule(list) };
    if list.len() > 8192 {
        return None;
    }
    // SAFETY: CoreGraphics exposes these stable Core Foundation dictionary keys.
    let (owner, number, bounds, visible) = unsafe {
        (
            CFString::wrap_under_get_rule(kCGWindowOwnerPID),
            CFString::wrap_under_get_rule(kCGWindowNumber),
            CFString::wrap_under_get_rule(kCGWindowBounds),
            CFString::wrap_under_get_rule(kCGWindowIsOnscreen),
        )
    };
    let mut windows = Vec::new();
    for entry in &list {
        let entry = entry.downcast::<CFDictionary>()?;
        let value = |key: &CFString| {
            entry.find(key.as_CFTypeRef()).map(|ptr| {
                // SAFETY: the CoreGraphics dictionary values are live CFType objects.
                unsafe { CFType::wrap_under_get_rule(*ptr) }
            })
        };
        if value(&owner)
            .and_then(|value| value.downcast::<CFNumber>())
            .and_then(|number| number.to_i32())
            != Some(process.pid)
        {
            continue;
        }
        let id = u32::try_from(value(&number)?.downcast::<CFNumber>()?.to_i64()?).ok()?;
        let bounds = value(&bounds)?.downcast::<CFDictionary>()?;
        let mut rect = Rect::default();
        // SAFETY: bounds is the dictionary from kCGWindowBounds, and rect is
        // writable with the macOS CGRect layout (two 64-bit CGFloat pairs).
        if !unsafe {
            CGRectMakeWithDictionaryRepresentation(bounds.as_concrete_TypeRef(), &mut rect)
        } {
            return None;
        }
        if id != 0 {
            // Per CGWindow.h an omitted kCGWindowIsOnscreen means off-screen.
            let on_screen = match value(&visible) {
                Some(v) => bool::from(v.downcast::<CFBoolean>()?),
                None => false,
            };
            windows.push(Window {
                id,
                rect,
                on_screen,
            });
        }
    }
    budget.still_foreground()?;
    Some(windows)
}

pub(super) fn matching_window(windows: &[Window], rect: Rect) -> Option<Window> {
    if !rect.valid() {
        return None;
    }
    let mut matches = windows.iter().filter(|win| {
        win.on_screen && win.rect.valid() && win.rect.is_window_size() && rect.near(win.rect)
    });
    let window = *matches.next()?;
    matches.next().is_none().then_some(window)
}

#[cfg(test)]
mod tests {
    #[test]
    fn click_must_land_in_the_visible_part_of_the_card() {
        let chat = super::Rect {
            origin: [-10., 10.],
            size: [100., 60.],
        };
        let bubble = super::Rect {
            origin: [-30., 35.],
            size: [75., 60.],
        };
        let visible = chat.intersection(bubble).unwrap();
        assert!(visible.contains([-10., 35.]));
        assert!(visible.contains([44., 69.]));
        assert!(!visible.contains([-11., 46.]));
        assert!(!visible.contains([0., 70.]));
        assert!(!visible.contains([45., 36.]));
        assert!(!visible.contains([0., f64::NAN]));
    }

    #[test]
    fn the_installed_framework_accepts_the_pinned_requirement_syntax() {
        let _requirement = super::Requirement::new().expect("valid Apple requirement");
    }
}
