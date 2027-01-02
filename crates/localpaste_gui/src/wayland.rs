//! Wayland can suspend frame callbacks indefinitely for a covered window.
//! Bound the native event wait by the next edit deadline so saving needs no frame.

use super::{initialize_app, LocalPasteApp};
use eframe::{egui, App, EframePumpStatus};
use std::cell::{OnceCell, RefCell};

/// Match winit's preference for a nonempty Wayland display or inherited socket.
///
/// # Returns
/// Whether the Linux event loop will use Wayland.
pub(super) fn selected() -> bool {
    cfg!(target_os = "linux")
        && ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"]
            .iter()
            .any(|key| std::env::var(key).is_ok_and(|value| !value.is_empty()))
}

/// Let eframe handle native events, then service the editor between dispatches.
///
/// # Arguments
/// - `app`: Editor and its existing database worker.
/// - `options`: Native window and persistence configuration.
///
/// # Returns
/// Success when the initialized application exits normally.
///
/// # Errors
/// Returns an error if the event loop fails to start, exits before app creation
/// or reports a nonzero exit code.
pub(super) fn run(app: LocalPasteApp, options: eframe::NativeOptions) -> eframe::Result {
    let mut events =
        winit::event_loop::EventLoop::<eframe::UserEvent>::with_user_event().build()?;
    let editor = RefCell::new(app);
    let context = OnceCell::new();
    let mut runner = eframe::create_native(
        "LocalPaste.rs",
        options,
        Box::new(|cc| {
            initialize_app(&mut editor.borrow_mut(), cc);
            context.get_or_init(|| cc.egui_ctx.clone());
            Ok(Box::new(Window(&editor)))
        }),
        &events,
    );
    let mut wait = None;
    loop {
        match runner.pump_eframe_app(&mut events, wait) {
            EframePumpStatus::Continue(_) => {
                wait = context
                    .get()
                    .and_then(|ctx| editor.borrow_mut().service_autosave(ctx));
            }
            EframePumpStatus::Exit(0) if context.get().is_some() => return Ok(()),
            EframePumpStatus::Exit(code) => {
                return Err(eframe::Error::AppCreation(
                    format!("Wayland event loop stopped unexpectedly (exit {code})").into(),
                ));
            }
        }
    }
}

/// The event loop and eframe callbacks borrow the same editor in turn on the
/// UI thread. No snapshot or second writer can outlive an edit or selection.
struct Window<'a>(&'a RefCell<LocalPasteApp>);

impl App for Window<'_> {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        self.0.borrow_mut().raw_input_hook(ctx, input);
    }

    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.0.borrow_mut().logic(ctx, frame);
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.0.borrow_mut().ui(ui, frame);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.0.borrow_mut().save(storage);
    }

    fn on_exit(&mut self) {
        self.0.borrow_mut().on_exit();
    }
}
