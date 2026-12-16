//! In-process Quick Look. All UI and its single window live on the main thread.
use super::{absolute, file_stamp, file_url, recheck_file, reveal_file, single_file};
use crate::PreviewSource;
use anyhow::{Context, Result, ensure};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::{
    DefinedClass, MainThreadMarker, MainThreadOnly, define_class, extern_class, extern_methods,
    msg_send, sel,
};
use objc2_app_kit::{
    NSApplication, NSAutoresizingMaskOptions as Resize, NSBackingStoreType, NSButton, NSColor,
    NSFont, NSPanel, NSResponder, NSTextField, NSView, NSWindowStyleMask,
};
use objc2_foundation::{
    NSByteCountFormatter, NSByteCountFormatterCountStyle, NSObject, NSPoint, NSRect, NSSize,
    NSString, NSURL,
};
use std::{
    cell::RefCell,
    fs::Metadata,
    path::{Path, PathBuf},
};

#[link(name = "Quartz", kind = "framework")]
unsafe extern "C" {}

extern_class!(
    #[unsafe(super(NSView, NSResponder, NSObject))]
    struct QLPreviewView;
);

impl QLPreviewView {
    extern_methods!(
        #[unsafe(method(initWithFrame:style:))]
        #[unsafe(method_family = init)]
        fn with_frame(this: Allocated<Self>, frame: NSRect, style: usize)
        -> Option<Retained<Self>>;

        #[unsafe(method(setAutostarts:))]
        #[unsafe(method_family = none)]
        fn set_autostarts(&self, start: bool);

        #[unsafe(method(setShouldCloseWithWindow:))]
        #[unsafe(method_family = none)]
        fn close_with_window(&self, enabled: bool);

        // A file NSURL conforms to QLPreviewItem.
        #[unsafe(method(setPreviewItem:))]
        #[unsafe(method_family = none)]
        fn set_item(&self, url: &NSURL);
    );
}

struct RevealState {
    path: PathBuf,
    initial: Metadata,
}

impl RevealState {
    fn reveal(&self) -> Result<()> {
        let file = single_file(&self.path)?;
        ensure!(
            file_stamp(&self.initial) == file_stamp(&file.metadata()?),
            "preview file changed"
        );
        reveal_file(&self.path)
    }
}

define_class!(
    // SAFETY: Plain, main-thread NSObject with only Rust-owned state.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[ivars = RevealState]
    struct ModleafPreviewTarget;

    impl ModleafPreviewTarget {
        // SAFETY: Only our button targets this action.
        #[unsafe(method(showInFinder:))]
        fn show(&self, sender: &NSButton) {
            if self.ivars().reveal().is_err() {
                sender.setTitle(&NSString::from_str("文件已变动"));
                sender.setEnabled(false);
            }
        }
    }
);

struct PanelOwner {
    window: Retained<NSPanel>,
    // A button's target reference is weak. No open file is held here.
    _target: Retained<ModleafPreviewTarget>,
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> NSRect {
    NSRect::new(NSPoint::new(x, y), NSSize::new(w, h))
}

fn footer(
    mtm: MainThreadMarker,
    content: &NSView,
    path: &Path,
    initial: Metadata,
    source: PreviewSource,
) -> Result<Retained<ModleafPreviewTarget>> {
    let size = NSByteCountFormatter::stringFromByteCount_countStyle(
        initial.len().try_into()?,
        NSByteCountFormatterCountStyle::File,
    );
    let state = match source {
        PreviewSource::Restored => "已校验并放回微信原位置",
        PreviewSource::Cached => "临时预览副本 · 已校验",
    };
    let label =
        NSTextField::labelWithString(&NSString::from_str(&format!("{state}  ·  {size}")), mtm);
    label.setFont(Some(&NSFont::boldSystemFontOfSize(13.)));
    label.setFrame(rect(18., 35., 508., 19.));
    label.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewMaxYMargin);
    content.addSubview(&label);
    let extension = path
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let help = match extension.as_str() {
        "dmg" => "磁盘映像 · 未自动挂载",
        "doc" => "Word 文档 · 通过系统快速查看",
        "zip" | "gz" | "rar" => "压缩文件 · 未自动解压",
        _ => "通过系统快速查看",
    };
    let note = NSTextField::labelWithString(&NSString::from_str(help), mtm);
    note.setTextColor(Some(&NSColor::secondaryLabelColor()));
    note.setFrame(rect(18., 12., 508., 19.));
    note.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewMaxYMargin);
    content.addSubview(&note);
    let this = ModleafPreviewTarget::alloc(mtm).set_ivars(RevealState {
        path: path.to_owned(),
        initial,
    });
    // SAFETY: The superclass is NSObject. The action is implemented above
    // and the main-thread PanelOwner retains its target until the panel closes.
    let target: Retained<ModleafPreviewTarget> = unsafe { msg_send![super(this), init] };
    let button = unsafe {
        NSButton::buttonWithTitle_target_action(
            &NSString::from_str("在访达中显示"),
            Some(&target),
            Some(sel!(showInFinder:)),
            mtm,
        )
    };
    button.setFrame(rect(540., 16., 136., 34.));
    button.setAutoresizingMask(Resize::ViewMinXMargin | Resize::ViewMaxYMargin);
    content.addSubview(&button);
    Ok(target)
}

thread_local! {
    static PREVIEW: RefCell<Option<PanelOwner>> = const { RefCell::new(None) };
}

pub(crate) fn preview_file(path: &Path, source: PreviewSource) -> Result<()> {
    let mtm = MainThreadMarker::new().context("preview requires the main thread")?;
    let path = absolute(path)?;
    let verified = single_file(&path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("invalid preview name")?;
    autoreleasepool(|_| -> Result<()> {
        let app = NSApplication::sharedApplication(mtm);
        let frame = rect(0., 0., 690., 470.);
        let style =
            NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Resizable;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(
            NSPanel::alloc(mtm),
            frame,
            style,
            NSBackingStoreType::Buffered,
            false,
        );
        // SAFETY: NSPanel has a retained owner until it is replaced. Never let
        // AppKit release our reference in response to the window's close button.
        unsafe {
            panel.setReleasedWhenClosed(false);
        }
        panel.setHidesOnDeactivate(false);
        panel.setFloatingPanel(false);
        panel.setBecomesKeyOnlyIfNeeded(false);
        panel.setMinSize(NSSize::new(490., 310.));
        panel.setTitle(&NSString::from_str(&format!("{name}  ·  Modleaf 预览")));
        let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
        let target = footer(mtm, &content, &path, verified.metadata()?, source)?;
        let view =
            QLPreviewView::with_frame(QLPreviewView::alloc(mtm), rect(0., 68., 690., 402.), 0)
                .context("Quick Look could not create a preview")?;
        view.set_autostarts(false);
        view.close_with_window(true);
        view.setAutoresizingMask(Resize::ViewWidthSizable | Resize::ViewHeightSizable);
        content.addSubview(&view);
        panel.setContentView(Some(&content));
        let url = file_url(&path)?;
        recheck_file(&path, &verified)?;
        view.set_item(&url);
        panel.center();
        let previous = PREVIEW.with(|slot| {
            slot.replace(Some(PanelOwner {
                window: panel.clone(),
                _target: target,
            }))
        });
        if let Some(old) = previous
            && old.window.isVisible()
        {
            old.window.close();
        }
        app.activate();
        panel.makeKeyAndOrderFront(None);
        ensure!(panel.isVisible(), "preview panel unavailable");
        Ok(())
    })
}
