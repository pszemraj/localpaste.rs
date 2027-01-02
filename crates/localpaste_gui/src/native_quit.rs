//! Send macOS application quit requests through the same guarded close as the red button.

use dispatch2::{DispatchQueue, DispatchTime};
use eframe::egui;
use objc2::{
    runtime::{AnyObject, Imp, Sel},
    sel, MainThreadMarker,
};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply};
use std::{
    cell::Cell,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quit {
    Idle,
    Requested(Instant),
    Checking,
}

thread_local! {
    // AppKit and the root eframe window share the main thread.
    static QUIT: Cell<Quit> = const { Cell::new(Quit::Idle) };
}

/// Let the normal close guard decide. Returning Cancel before that decision
/// also vetoes logout and shutdown, even when the window then closes.
extern "C-unwind" fn request_close(
    _: &AnyObject,
    _: Sel,
    app: &NSApplication,
) -> NSApplicationTerminateReply {
    if QUIT.get() != Quit::Idle {
        return NSApplicationTerminateReply::TerminateLater;
    }
    if let Some(window) = app.mainWindow().or_else(|| {
        app.windows()
            .iter()
            .find(|window| window.canBecomeMainWindow())
    }) {
        if window.isMiniaturized() {
            window.deminiaturize(None);
        }
        let request = Quit::Requested(Instant::now());
        QUIT.set(request);
        window.performClose(None);
        // A disabled or missing close action must not strand AppKit in its
        // modal termination loop. Once received, the guard has its own timeout.
        let deadline = DispatchTime::try_from(Duration::from_secs(3)).unwrap();
        let _ = DispatchQueue::main().after(deadline, move || {
            if QUIT.get() == request {
                QUIT.set(Quit::Idle);
                reply(false);
            }
        });
        return NSApplicationTerminateReply::TerminateLater;
    }
    NSApplicationTerminateReply::TerminateCancel
}

/// Leave termination to AppKit while eframe continues handling save replies.
///
/// # Returns
/// Whether this close belongs to a pending application quit.
pub(super) fn intercept(ctx: &egui::Context) -> bool {
    if matches!(QUIT.get(), Quit::Requested(_))
        && ctx.input(|input| input.viewport().close_requested())
    {
        QUIT.set(Quit::Checking);
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        return true;
    }
    false
}

/// Resolve a previously intercepted quit exactly once, outside the winit
/// event handler. A positive reply synchronously delivers LoopExiting.
///
/// # Returns
/// Whether AppKit owns this decision instead of the window.
pub(super) fn finish(allow: bool) -> bool {
    if QUIT.get() != Quit::Checking {
        return false;
    }
    QUIT.set(Quit::Idle);
    #[cfg(not(test))]
    DispatchQueue::main().exec_async(move || reply(allow));
    #[cfg(test)]
    TEST_REPLY.set(Some(allow));
    true
}

#[cfg(test)]
thread_local! {
    static TEST_REPLY: Cell<Option<bool>> = const { Cell::new(None) };
}

/// Run the normal window-close frames and collect the intercepted AppKit response.
///
/// # Returns
/// The decision, or `None` while the guard is still waiting.
#[cfg(test)]
pub(super) fn test_quit(run: impl FnOnce()) -> Option<bool> {
    QUIT.set(Quit::Requested(Instant::now()));
    run();
    QUIT.set(Quit::Idle);
    TEST_REPLY.take()
}

fn reply(allow: bool) {
    tracing::debug!(allow, "Replying to macOS termination request");
    let mtm = MainThreadMarker::new().expect("AppKit replies run on the main queue");
    NSApplication::sharedApplication(mtm).replyToApplicationShouldTerminate(allow);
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
