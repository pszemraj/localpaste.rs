//! Send macOS application quit requests through the same guarded close as the red button.

use objc2::{
    runtime::{AnyObject, Imp, Sel},
    sel, MainThreadMarker,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};

/// Ask the single document window to close. Returning Cancel leaves the event
/// loop alive for backend replies, retries and user corrections. On success
/// winit exits the loop itself when the window closes.
extern "C-unwind" fn request_close(
    _: &AnyObject,
    _: Sel,
    app: &NSApplication,
) -> NSApplicationTerminateReply {
    if let Some(window) = app.mainWindow().or_else(|| {
        app.windows()
            .iter()
            .find(|window| window.canBecomeMainWindow())
    }) {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
        window.performClose(None);
    }
    NSApplicationTerminateReply::TerminateCancel
}

/// winit owns and downcasts its delegate. Supply only the optional termination
/// callback it omits, without replacing the delegate or any existing method.
///
/// # Panics
/// Must run on the main thread after winit creates its application delegate.
pub(super) fn install() {
    let mtm = MainThreadMarker::new().expect("native window creation runs on the main thread");
    let app = NSApplication::sharedApplication(mtm);
    let delegate = app
        .delegate()
        .expect("winit installed its application delegate");
    let object: &AnyObject = delegate.as_ref();
    type Callback =
        extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply;
    // SAFETY: AppKit calls this delegate on the main thread with a non-null
    // application. Q@:@ encodes the 64-bit NSUInteger reply, self, selector
    // and application. The function has static lifetime and uses no ivars.
    let added = unsafe {
        objc2::ffi::class_addMethod(
            std::ptr::from_ref(object.class()).cast_mut(),
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<Callback, Imp>(request_close),
            c"Q@:@".as_ptr(),
        )
    };
    if !added.as_bool() {
        tracing::warn!("The application delegate already handles termination");
    }
}
