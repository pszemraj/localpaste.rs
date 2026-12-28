//! Repaint and refresh requests from the embedded API.

use super::{LocalPasteApp, SEARCH_DEBOUNCE};
use eframe::egui;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};
use std::time::Instant;

/// Coalesces committed API changes while the event loop is waiting to repaint.
#[derive(Default)]
pub(super) struct ApiRefresh {
    pending: AtomicBool,
    context: OnceLock<egui::Context>,
}

impl ApiRefresh {
    /// Records a committed write and wakes the UI if a refresh was not already pending.
    pub(super) fn notify(&self) {
        if self.pending.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(ctx) = self.context.get() {
            ctx.request_repaint();
        }
    }
}

impl LocalPasteApp {
    /// Installs the native repaint context for API changes and query results.
    ///
    /// # Arguments
    /// - `ctx`: The native app's root egui context.
    pub(crate) fn attach_api_repaint_context(&self, ctx: &egui::Context) {
        self.api_refresh.context.get_or_init(|| ctx.clone());
        self.backend.attach_query_repaint_context(ctx);
    }

    /// Refreshes lists and an open picker once for all changes observed this frame.
    pub(super) fn poll_api_refresh(&mut self) {
        if !self.api_refresh.pending.swap(false, Ordering::AcqRel) || self.nav_probe_seed_active() {
            return;
        }
        let generation = self.backend.current_query_generation();
        if self.refreshed_query_generation == Some(generation) {
            return;
        }
        self.refreshed_query_generation = Some(generation);
        self.search_error = None;
        if !self.search_query.trim().is_empty() {
            self.search_last_input_at
                .get_or_insert_with(|| Instant::now() - SEARCH_DEBOUNCE);
        }
        self.request_refresh();
        if self.paste_picker_open && !self.paste_picker_query.trim().is_empty() {
            self.palette_search_error = None;
            self.palette_search_last_input_at
                .get_or_insert_with(|| Instant::now() - SEARCH_DEBOUNCE);
        }
    }
}
