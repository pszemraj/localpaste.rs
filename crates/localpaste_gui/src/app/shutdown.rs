//! Shutdown save-flush logic for `LocalPasteApp`.

use super::{
    commands_from_events, egui, EditorOpenPhase, LocalPasteApp, SaveStatus, VirtualInputCommand,
    SHUTDOWN_SAVE_FLUSH_TIMEOUT,
};
use std::time::{Duration, Instant};
use tracing::warn;

const BACKEND_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(5);

impl LocalPasteApp {
    /// # Returns
    /// Whether a pending editor still owns input that must reach the live UI.
    pub(super) fn has_queued_editor_input(&self) -> bool {
        self.pending_editor_open
            .as_ref()
            .is_some_and(|opening| !opening.input_batches.is_empty())
    }

    fn close_awaits_editor(&self) -> bool {
        self.restore_transition_active()
            || self.creation_in_flight()
            || self.close_has_native_input
            || !self.deferred_discovery_events.is_empty()
            || self.has_queued_editor_input()
            || self.uncopied_backend_recovery()
    }

    /// Handle a native close before draining replies, even on logic-only frames.
    ///
    /// eframe exits after the close-request frame unless it emits `CancelClose`;
    /// requesting a repaint alone cannot preserve input queued for later frames.
    /// Live replay preserves widget ownership and delivers clipboard output before
    /// saving a cut. A stalled load cancels closing without discarding its input.
    pub(super) fn defer_native_close(&mut self, ctx: &egui::Context) {
        let closing = self.deferred_close_started_at.is_some();
        let ready = !closing
            && !self.backup_pending
            && !self.close_awaits_editor()
            && self.draft_status() == SaveStatus::Saved;
        #[cfg(target_os = "macos")]
        let application_quit = crate::native_quit::intercept(ctx);
        #[cfg(not(target_os = "macos"))]
        let application_quit = false;
        if ready && !application_quit {
            return;
        }
        // Consume this request once. A UI action can also start work later
        // in the frame, but must not rearm a close canceled by an error.
        let Some(visible) = ctx.input_mut(|input| {
            let viewport = input.raw.viewports.get_mut(&egui::ViewportId::ROOT)?;
            // Cancel an earlier close if the window hides before the reply.
            // A late acknowledgement must never close it on reactivation.
            let visible = viewport.visible() != Some(false);
            if !viewport.close_requested() && (!closing || visible) {
                return None;
            }
            viewport
                .events
                .retain(|event| *event != egui::ViewportEvent::Close);
            Some(visible)
        }) else {
            return;
        };
        // Visible widgets can still receive edits in this frame. A hidden
        // window only gets a logic pass, with no UI to wait for.
        #[cfg(target_os = "macos")]
        if ready && !visible {
            crate::native_quit::finish(true);
            return;
        }
        if self.backup_pending {
            self.deferred_close_started_at = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.notify(
                "Database backup in progress. Close again once it finishes.",
                None,
            );
        } else if !visible || self.repair_has_queued_input() || self.uncopied_backend_recovery() {
            // Without a UI pass we cannot replay edits or publish a Cut.
            self.deferred_close_started_at = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.notify(
                "Close canceled. Check the pending edits before closing.",
                None,
            );
        } else {
            self.deferred_close_started_at
                .get_or_insert_with(Instant::now);
        }
        #[cfg(target_os = "macos")]
        if self.deferred_close_started_at.is_none() {
            crate::native_quit::finish(false);
        }
    }

    /// A user-requested copy is needed before closing the only recovery buffer.
    fn uncopied_backend_recovery(&self) -> bool {
        !self.backend_recovery_text.is_empty() && !self.backend_recovery_copied
    }

    /// Complete a deferred close only after the last live editor pass.
    pub(super) fn finish_deferred_close(&mut self, ctx: &egui::Context) {
        self.defer_native_close(ctx);
        self.advance_close(ctx);
        #[cfg(target_os = "macos")]
        if self.deferred_close_started_at.is_none() {
            // A failed save or load may have canceled the close while polling.
            crate::native_quit::finish(false);
        }
    }

    /// Keep the live editor open until all pending work succeeds or fails.
    fn advance_close(&mut self, ctx: &egui::Context) {
        let Some(started) = self.deferred_close_started_at else {
            return;
        };
        if self.backup_pending || self.repair_has_queued_input() {
            self.deferred_close_started_at = None;
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        } else if !self.close_awaits_editor() && self.draft_status() == SaveStatus::Saved {
            self.deferred_close_started_at = None;
            #[cfg(target_os = "macos")]
            if crate::native_quit::finish(true) {
                return;
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            if started.elapsed() >= SHUTDOWN_SAVE_FLUSH_TIMEOUT {
                self.deferred_close_started_at = None;
                self.notify(if self.draft_status() != SaveStatus::Saved {
                    "Close canceled. Check unsaved edits before closing."
                } else if self.restore_transition_active() {
                    "Close canceled: waiting for restore to finish."
                } else {
                    "Close canceled: waiting for pending editor input. Try again after the paste loads."
                }, None);
            } else if !self.close_awaits_editor() {
                // A queued write can still fail. Keep the live editor until both
                // replies cover the latest draft, including input in this frame.
                if !self.dispatch_deferred_saves() {
                    self.deferred_close_started_at = None;
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.request_repaint_after(Duration::from_millis(25));
        }
    }

    /// Drains pending content/metadata saves before backend shutdown.
    ///
    /// This best-effort flush keeps dispatching and consuming backend events
    /// until timeout or steady state. Editor input accepted for a paste that is
    /// still loading counts as pending: the flush waits for the load, applies
    /// the input, and saves it with the rest.
    pub(super) fn flush_pending_saves_for_shutdown(&mut self) {
        let mut warned_content_dispatch_failure = false;
        let mut warned_metadata_dispatch_failure = false;
        let deadline = Instant::now() + SHUTDOWN_SAVE_FLUSH_TIMEOUT;
        // No native integration consumes this context's clipboard output after exit.
        let ctx = egui::Context::default();

        // Keep dispatching while dirty and draining while in flight: older save acks can
        // legitimately leave the editor dirty again when newer local edits exist.
        while Instant::now() < deadline {
            self.apply_deferred_editor_input_for_shutdown(&ctx);
            if !self.restore_transition_active()
                && self.save_status == SaveStatus::Dirty
                && !self.save_in_flight
            {
                self.save_now();
                if self.save_status == SaveStatus::Dirty
                    && !self.save_in_flight
                    && !warned_content_dispatch_failure
                {
                    warn!("Shutdown flush could not dispatch content save.");
                    warned_content_dispatch_failure = true;
                }
            }

            if !self.restore_transition_active()
                && self.metadata_dirty
                && !self.metadata_save_in_flight
            {
                self.save_metadata_now();
                if self.metadata_dirty
                    && !self.metadata_save_in_flight
                    && !warned_metadata_dispatch_failure
                {
                    warn!("Shutdown flush could not dispatch metadata save.");
                    warned_metadata_dispatch_failure = true;
                }
            }

            let awaiting_load =
                self.restore_transition_active() || self.deferred_editor_input_awaits_load();
            let settled = !self.save_in_flight
                && !self.metadata_save_in_flight
                && self.save_status != SaveStatus::Dirty
                && !self.metadata_dirty
                && !awaiting_load;
            if settled {
                break;
            }

            // Dirty state with no in-flight requests means dispatch is currently impossible.
            if !self.save_in_flight && !self.metadata_save_in_flight && !awaiting_load {
                break;
            }

            let wait_for = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(25));
            if wait_for.is_zero() {
                break;
            }
            match self.backend.evt_rx.recv_timeout(wait_for) {
                Ok(event) => self.apply_event(event),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
            }
        }

        // Shutdown must enqueue a final dirty snapshot even when an earlier save is still
        // in flight; relying on a late ack before timeout can otherwise drop tail edits.
        self.force_enqueue_dirty_shutdown_snapshots();

        if self.save_in_flight
            || self.metadata_save_in_flight
            || self.save_status == SaveStatus::Dirty
            || self.metadata_dirty
        {
            warn!(
                save_in_flight = self.save_in_flight,
                metadata_save_in_flight = self.metadata_save_in_flight,
                save_status = ?self.save_status,
                metadata_dirty = self.metadata_dirty,
                timeout_ms = SHUTDOWN_SAVE_FLUSH_TIMEOUT.as_millis(),
                "Shutdown flush exited with pending unsaved state."
            );
        }

        if let Err(err) = self
            .backend
            .shutdown_and_join(true, BACKEND_SHUTDOWN_TIMEOUT)
        {
            warn!(error = %err, "Backend shutdown did not complete cleanly.");
        }
    }

    /// Applies editor input that a frame would have applied once its paste loaded.
    ///
    /// Overlays no longer own the keyboard once the app exits, so only a
    /// version restore, which replaces the buffer, holds the input back.
    fn apply_deferred_editor_input_for_shutdown(&mut self, ctx: &egui::Context) {
        if self.restore_transition_active() {
            return;
        }
        while let Some(events) = self.take_ready_pending_editor_input() {
            let mut commands = commands_from_events(&events, true);
            let cut = commands
                .iter()
                .position(|command| *command == VirtualInputCommand::Cut);
            if let Some(cut) = cut {
                // Normal window close waits for live replay. If exit is forced,
                // retain the source rather than saving a cut whose copy cannot arrive.
                commands.truncate(cut);
                self.pending_editor_open = None;
                warn!("Shutdown left retained input from the first cut unapplied to preserve its source text.");
            }
            if self.apply_virtual_commands(ctx, &commands).changed {
                self.mark_dirty();
            }
        }
    }

    /// Whether accepted editor input still waits for its paste to load.
    fn deferred_editor_input_awaits_load(&self) -> bool {
        self.pending_editor_open.as_ref().is_some_and(|opening| {
            !opening.input_batches.is_empty() && !matches!(opening.phase, EditorOpenPhase::Ready(_))
        })
    }

    fn force_enqueue_dirty_shutdown_snapshots(&mut self) {
        // No further replies can dispatch a queued snapshot after the deadline.
        self.queued_save = None;
        // A draft that matches the loaded row can still undo a queued write.
        self.metadata_dirty |= self.metadata_request_changed();
        if self.language_and_body_changed() {
            // Queue the final choice explicitly even if it reverses a pending pin.
            self.metadata_dirty = true;
            self.save_in_flight = false;
            self.metadata_save_in_flight = false;
            self.save_metadata_now();
            return;
        }
        if self.save_status == SaveStatus::Dirty {
            self.save_in_flight = false;
            self.save_now();
        }
        if self.metadata_dirty {
            self.metadata_save_in_flight = false;
            self.save_metadata_now();
        }
    }
}

impl Drop for LocalPasteApp {
    fn drop(&mut self) {
        if let Some(id) = self.selected_id.take() {
            self.release_paste_lock(&id, false);
        }
    }
}
