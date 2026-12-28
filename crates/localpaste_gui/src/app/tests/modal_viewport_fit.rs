//! Diff and History windows stay inside the viewport at every supported window size.

use super::super::ui::WINDOW_EDGE_MARGIN;
use super::*;
use localpaste_core::models::paste::{VersionMeta, VersionSnapshot};

/// Opens `modal` over content wide and tall enough to stress its minimum size.
fn open_modal(harness: &mut TestHarness, modal: VersionModal) {
    let long_name = "an extremely long paste name ".repeat(12);
    harness.app.all_pastes = (0..60)
        .map(|index| test_summary(&format!("p{index}"), long_name.trim(), Some("rust"), 10))
        .collect();
    set_active_content(&mut harness.app, &"wide line of text ".repeat(40));
    modal.open(&mut harness.app);
    match modal {
        VersionModal::Diff => assert!(harness.app.version_ui.diff_modal_open),
        VersionModal::History => {
            let now = chrono::Utc::now();
            let content = "wide snapshot line ".repeat(60);
            let meta = |version_id_ms: u64| VersionMeta {
                version_id_ms,
                created_at: now,
                content_hash: format!("hash-{version_id_ms}"),
                len: content.len(),
                language: Some("text".to_string()),
                language_is_manual: false,
            };
            assert!(harness.app.version_ui.history_modal_open);
            harness.app.version_ui.history_versions = (1..=40).map(meta).collect();
            harness.app.version_ui.history_selected_index = 1;
            harness.app.version_ui.history_snapshot = Some(VersionSnapshot {
                paste_id: "alpha".to_string(),
                version_id_ms: 1,
                created_at: now,
                content_hash: "hash-1".to_string(),
                len: content.len(),
                language: Some("text".to_string()),
                language_is_manual: false,
                content,
            });
        }
    }
}

/// Slack for the window frame's stroke, which may sit just outside the fitted bounds.
const STROKE_TOLERANCE: f32 = 1.0;

/// The window, close button included, must keep the promised edge margin inside the viewport.
fn assert_fits(rect: egui::Rect, size: [f32; 2], what: &str) {
    let allowed = viewport_rect(size).shrink(WINDOW_EDGE_MARGIN - STROKE_TOLERANCE);
    assert!(
        allowed.contains_rect(rect),
        "{what}: window {rect:?} must fit inside {allowed:?}"
    );
}

#[test]
fn diff_and_history_fit_the_default_and_minimum_window_sizes() {
    for size in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
        for modal in [VersionModal::Diff, VersionModal::History] {
            let mut harness = make_app();
            let ctx = egui::Context::default();
            open_modal(&mut harness, modal);
            run_frames(8, || {
                frame_in_viewport(&mut harness.app, &ctx, size, vec![])
            });
            assert_fits(
                window_area(&ctx, modal.id()),
                size,
                &format!("{modal:?} at {size:?}"),
            );
        }
    }
}

#[test]
fn diff_and_history_shrink_when_the_window_shrinks_while_open() {
    let large = [1700.0, 1000.0];
    for modal in [VersionModal::Diff, VersionModal::History] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        open_modal(&mut harness, modal);
        run_frames(8, || {
            frame_in_viewport(&mut harness.app, &ctx, large, vec![])
        });
        let roomy = window_area(&ctx, modal.id());
        assert_fits(roomy, large, &format!("{modal:?} at {large:?}"));

        for size in [DEFAULT_WINDOW_SIZE, MIN_WINDOW_SIZE] {
            run_frames(8, || {
                frame_in_viewport(&mut harness.app, &ctx, size, vec![])
            });
            assert_fits(
                window_area(&ctx, modal.id()),
                size,
                &format!("{modal:?} shrunk from {large:?} to {size:?}"),
            );
        }
    }
}

#[test]
fn diff_and_history_keep_their_preferred_size_in_a_large_viewport() {
    let large = [1700.0, 1000.0];
    for (modal, preferred_width) in [
        (VersionModal::Diff, 1180.0),
        (VersionModal::History, 1080.0),
    ] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        open_modal(&mut harness, modal);
        run_frames(8, || {
            frame_in_viewport(&mut harness.app, &ctx, large, vec![])
        });
        let rect = window_area(&ctx, modal.id());
        assert!(
            (rect.width() - preferred_width).abs() < 48.0,
            "{modal:?} should keep its {preferred_width} point content width: {rect:?}"
        );
        assert!(
            rect.height() > 700.0,
            "{modal:?} should keep its tall default: {rect:?}"
        );
    }
}
