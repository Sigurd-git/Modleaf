use super::{absolute, file_url, recheck_file, single_file};
use anyhow::{Context, Result, bail, ensure};
use block2::{Block, RcBlock};
use objc2::encode::{Encoding, RefEncode};
use objc2::rc::{Allocated, Retained, autoreleasepool};
use objc2::{AnyThread, MainThreadMarker, extern_class, extern_methods};
use objc2_foundation::{NSError, NSMutableData, NSObject, NSSize, NSString, NSURL};
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};

mod media;

const THUMBNAIL_TYPE: usize = 1 << 2;
const MAX_SOURCE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_PNG_BYTES: usize = 8 * 1024 * 1024;
const THUMBNAIL_TIMEOUT: Duration = Duration::from_secs(6);
const MAX_IN_PROGRESS: usize = 4;

static IN_PROGRESS: AtomicUsize = AtomicUsize::new(0);

struct Permit;

impl Permit {
    fn acquire() -> Result<Self> {
        IN_PROGRESS
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |busy| {
                (busy < MAX_IN_PROGRESS).then_some(busy + 1)
            })
            .map_err(|_| anyhow::anyhow!("system thumbnail generation is busy"))?;
        Ok(Self)
    }
}

impl Drop for Permit {
    fn drop(&mut self) {
        IN_PROGRESS.fetch_sub(1, Ordering::Release);
    }
}

extern_class!(
    #[unsafe(super(NSObject))]
    struct QLThumbnailGenerator;
);
extern_class!(
    #[unsafe(super(NSObject))]
    struct QLThumbnailGenerationRequest;
);
extern_class!(
    #[unsafe(super(NSObject))]
    struct QLThumbnailRepresentation;
);

impl QLThumbnailGenerator {
    extern_methods!(
        #[unsafe(method(sharedGenerator))]
        #[unsafe(method_family = none)]
        fn shared_generator() -> Retained<Self>;

        #[unsafe(method(generateBestRepresentationForRequest:completionHandler:))]
        #[unsafe(method_family = none)]
        unsafe fn generate(
            &self,
            request: &QLThumbnailGenerationRequest,
            completion: &Block<dyn Fn(*mut QLThumbnailRepresentation, *mut NSError)>,
        );

        #[unsafe(method(cancelRequest:))]
        #[unsafe(method_family = none)]
        fn cancel(&self, request: &QLThumbnailGenerationRequest);
    );
}

impl QLThumbnailGenerationRequest {
    extern_methods!(
        #[unsafe(method(initWithFileAtURL:size:scale:representationTypes:))]
        #[unsafe(method_family = init)]
        fn init_with_url(
            this: Allocated<Self>,
            url: &NSURL,
            size: NSSize,
            scale: f64,
            representation_types: usize,
        ) -> Retained<Self>;
    );
}

impl QLThumbnailRepresentation {
    extern_methods!(
        #[unsafe(method(CGImage))]
        #[unsafe(method_family = none)]
        fn cg_image(&self) -> *const CGImage;
    );
}

#[repr(C)]
struct CGImage {
    _opaque: [u8; 0],
}

// SAFETY: The SDK declares CGImageRef as a pointer to the opaque CGImage struct.
// The name is needed for Objective-C runtime encoding verification.
unsafe impl RefEncode for CGImage {
    const ENCODING_REF: Encoding = Encoding::Pointer(&Encoding::Struct("CGImage", &[]));
}

#[link(name = "QuickLookThumbnailing", kind = "framework")]
unsafe extern "C" {}
#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGImageGetWidth(image: *const CGImage) -> usize;
    fn CGImageGetHeight(image: *const CGImage) -> usize;
}
#[link(name = "ImageIO", kind = "framework")]
unsafe extern "C" {
    fn CGImageDestinationCreateWithData(
        data: *const c_void,
        ty: *const c_void,
        count: usize,
        options: *const c_void,
    ) -> *mut c_void;
    fn CGImageDestinationAddImage(
        destination: *mut c_void,
        image: *const CGImage,
        options: *const c_void,
    );
    fn CGImageDestinationFinalize(destination: *mut c_void) -> bool;
}
#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(object: *const c_void);
}

struct ImageDestination(NonNull<c_void>);

impl Drop for ImageDestination {
    fn drop(&mut self) {
        // SAFETY: The Create rule supplied exactly this owned reference.
        unsafe { CFRelease(self.0.as_ptr()) };
    }
}

#[cfg(feature = "app-icons")]
pub(crate) fn app_icon_png(bundle: &str) -> Option<Vec<u8>> {
    MainThreadMarker::new()?;
    autoreleasepool(|_| {
        let ws = objc2_app_kit::NSWorkspace::sharedWorkspace();
        let url = ws.URLForApplicationWithBundleIdentifier(&NSString::from_str(bundle))?;
        let path = url.path()?;
        let icon = ws.iconForFile(&path);
        let mut rect = objc2_foundation::NSRect::new(
            objc2_foundation::NSPoint::new(0., 0.),
            NSSize::new(96., 96.),
        );
        // SAFETY: the proposed rectangle is initialized and valid for the call.
        let image = unsafe { icon.CGImageForProposedRect_context_hints(&mut rect, None, None) }?;
        // SAFETY: Retained keeps the CGImage alive until encoding is complete.
        unsafe { encode_image(Retained::as_ptr(&image).cast(), 1024) }.ok()
    })
}

fn encode(rep: &QLThumbnailRepresentation, edge: u32) -> Result<Vec<u8>> {
    // SAFETY: The callback retains rep throughout this function, so its CGImage is live.
    unsafe { encode_image(rep.cg_image(), edge) }
}

/// The caller keeps a non-null Core Graphics image alive for the duration of the call.
unsafe fn encode_image(image: *const CGImage, edge: u32) -> Result<Vec<u8>> {
    ensure!(!image.is_null(), "macOS returned an empty thumbnail");
    // SAFETY: The caller keeps the CGImage reference alive.
    let (width, height) = unsafe { (CGImageGetWidth(image), CGImageGetHeight(image)) };
    ensure!(
        width != 0 && height != 0 && width <= edge as usize && height <= edge as usize,
        "macOS thumbnail is outside the requested size"
    );

    let data = NSMutableData::new();
    let png_type = NSString::from_str("public.png");
    // SAFETY: NSMutableData/CFMutableData and NSString/CFString are toll-free
    // bridged. Values remain live through finalization, and this destination
    // is accessed only by the current callback thread.
    let destination = unsafe {
        CGImageDestinationCreateWithData(
            Retained::as_ptr(&data).cast(),
            Retained::as_ptr(&png_type).cast(),
            1,
            ptr::null(),
        )
    };
    let destination = ImageDestination(NonNull::new(destination).context("create PNG encoder")?);
    // SAFETY: The destination owns a live CGImageDestination and the callback
    // keeps image valid. The optional properties dictionaries can be null.
    let finalized = unsafe {
        CGImageDestinationAddImage(destination.0.as_ptr(), image, ptr::null());
        CGImageDestinationFinalize(destination.0.as_ptr())
    };
    ensure!(finalized, "macOS could not encode the thumbnail as PNG");
    drop(destination);
    ensure!(
        (24..=MAX_PNG_BYTES).contains(&data.length()),
        "encoded thumbnail size is outside its bounds"
    );
    Ok(data.to_vec())
}

fn local_volume(file: &File) -> Result<()> {
    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: The descriptor remains open and stat points to writable storage.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error()).context("inspect thumbnail cache volume");
    }
    // SAFETY: Successful fstatfs initialized the record.
    let flags = unsafe { stat.assume_init() }.f_flags;
    ensure!(
        flags & libc::MNT_LOCAL as u32 != 0,
        "system thumbnails require a local cache file"
    );
    Ok(())
}

pub(crate) fn thumbnail_png(path: &Path, edge: u32) -> Result<Vec<u8>> {
    ensure!(
        MainThreadMarker::new().is_none(),
        "system thumbnail generation requires a background thread"
    );
    let permit = Permit::acquire()?;
    let deadline = Instant::now() + THUMBNAIL_TIMEOUT;
    let path = path.to_owned();
    let (done, result) = sync_channel(1);
    // The caller's deadline also covers path I/O and SDK submission. If macOS
    // stalls, that worker retains its slot, limiting how many can accumulate.
    std::thread::Builder::new()
        .name("modleaf-thumbnail".into())
        .spawn(move || {
            let _permit = permit;
            let _ = done.try_send(render(&path, edge, deadline));
        })
        .context("start system thumbnail worker")?;
    match result.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        Ok(result) => result,
        Err(RecvTimeoutError::Timeout) => bail!("system thumbnail request timed out"),
        Err(RecvTimeoutError::Disconnected) => bail!("system thumbnail worker stopped"),
    }
}

fn render(path: &Path, edge: u32, deadline: Instant) -> Result<Vec<u8>> {
    let path = absolute(path)?;
    let mut source = single_file(&path)?;
    local_volume(&source)?;
    let size = source.metadata()?.len();
    ensure!(
        (1..=MAX_SOURCE_BYTES).contains(&size),
        "thumbnail source must be a local file no larger than 512 MiB"
    );
    media::verify_supported(&mut source, &path, size, deadline)?;
    recheck_file(&path, &source)?;

    let rendered = autoreleasepool(|_| -> Result<Vec<u8>> {
        let url = file_url(&path)?;
        let side = f64::from(edge);
        let request = QLThumbnailGenerationRequest::init_with_url(
            QLThumbnailGenerationRequest::alloc(),
            &url,
            NSSize::new(side, side),
            1.0,
            THUMBNAIL_TYPE,
        );
        let generator = QLThumbnailGenerator::shared_generator();
        let (sender, received) = sync_channel(1);
        let cancelled = Arc::new(AtomicBool::new(false));
        let callback_cancelled = Arc::clone(&cancelled);
        let completion = RcBlock::new(
            move |rep: *mut QLThumbnailRepresentation, _error: *mut NSError| {
                if callback_cancelled.load(Ordering::Acquire) {
                    return;
                }
                let outcome = autoreleasepool(|_| {
                    if rep.is_null() {
                        bail!("macOS could not create a thumbnail for this file");
                    }
                    // SAFETY: QuickLook supplies a valid representation for the
                    // duration of the block invocation. It never leaves this thread.
                    encode(unsafe { &*rep }, edge)
                });
                let _ = sender.try_send(outcome);
            },
        );
        let budget = deadline.saturating_duration_since(Instant::now());
        ensure!(!budget.is_zero(), "system thumbnail request timed out");
        // SAFETY: QuickLook can copy and run the block asynchronously. It owns
        // its Rust captures, which are thread-safe (SyncSender, AtomicBool and u32),
        // and all Objective-C objects it receives are used only inside the callback.
        unsafe { generator.generate(&request, &completion) };
        let budget = deadline.saturating_duration_since(Instant::now());
        match received.recv_timeout(budget) {
            Ok(outcome) => outcome,
            Err(RecvTimeoutError::Timeout) => {
                cancelled.store(true, Ordering::Release);
                generator.cancel(&request);
                bail!("system thumbnail request timed out");
            }
            Err(RecvTimeoutError::Disconnected) => {
                bail!("macOS thumbnail completion was interrupted")
            }
        }
    })?;
    recheck_file(&path, &source)?;
    Ok(rendered)
}

#[cfg(test)]
mod tests {
    use std::fs;

    fn pdf() -> Vec<u8> {
        let content = "0.1 0.7 0.5 rg\n12 12 96 52 re f\n";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 120 80] /Resources << >> /Contents 4 0 R >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}endstream", content.len()),
        ];
        let mut pdf = "%PDF-1.4\n".to_owned();
        let mut xrefs = Vec::new();
        for (position, object) in objects.iter().enumerate() {
            xrefs.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", position + 1));
        }
        let index = pdf.len();
        pdf.push_str("xref\n0 5\n0000000000 65535 f \n");
        for offset in xrefs {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{index}\n%%EOF\n"
        ));
        pdf.into_bytes()
    }

    fn png_dimensions(png: &[u8]) -> (u32, u32) {
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[12..16], b"IHDR");
        let width = u32::from_be_bytes(png[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(png[20..24].try_into().unwrap());
        (width, height)
    }

    #[test]
    #[ignore = "requires the macOS Quick Look thumbnail daemon; only a synthetic PDF is rendered"]
    fn renders_temporary_pdf_on_worker() {
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture
            .path()
            .canonicalize()
            .unwrap()
            .join("synthetic cache.pdf");
        fs::write(&path, pdf()).unwrap();
        let result = crate::thumbnail_png(&path, 192).expect("synthetic PDF Quick Look");
        let (width, height) = png_dimensions(&result);
        assert!((1..=192).contains(&width) && (1..=192).contains(&height));
    }

    #[test]
    fn rejects_out_of_scope_thumbnail_without_calling_native_service() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let html = root.join("synthetic.html");
        fs::write(&html, b"<img src=\"https://fixture.invalid/no-network\">").unwrap();
        assert!(
            crate::thumbnail_png(&html, 128)
                .unwrap_err()
                .to_string()
                .contains("unsupported")
        );
        assert!(
            crate::thumbnail_png(&html, 1025)
                .unwrap_err()
                .to_string()
                .contains("edge")
        );
        let file = root.join("synthetic.pdf");
        let symlink = root.join("link.pdf");
        fs::write(&file, pdf()).unwrap();
        std::os::unix::fs::symlink(&file, &symlink).unwrap();
        assert!(crate::thumbnail_png(&symlink, 128).is_err());
    }
}
