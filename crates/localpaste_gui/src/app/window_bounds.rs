//! Window min/max bounds enforcement helpers for native egui viewport sizing.

use eframe::egui;

const MAX_TEXTURE_DIMENSION_FALLBACK_PX: f32 = 8192.0;

fn max_texture_dimension_px(frame: &eframe::Frame) -> f32 {
    frame
        .wgpu_render_state()
        .map(|state| state.device.limits().max_texture_dimension_2d as f32)
        .unwrap_or(MAX_TEXTURE_DIMENSION_FALLBACK_PX)
}

fn clamped_size_for_window_and_texture_limits(
    current_points: egui::Vec2,
    pixels_per_point: f32,
    min_points: egui::Vec2,
    max_points: egui::Vec2,
    max_dimension_px: f32,
) -> Option<egui::Vec2> {
    let mut limit = if max_points.x.is_finite()
        && max_points.y.is_finite()
        && max_points.x > 0.0
        && max_points.y > 0.0
    {
        max_points
    } else {
        egui::Vec2::splat(f32::INFINITY)
    };
    if pixels_per_point.is_finite()
        && pixels_per_point > 0.0
        && max_dimension_px.is_finite()
        && max_dimension_px > 0.0
    {
        let texture_limit = max_dimension_px / pixels_per_point;
        limit.x = limit.x.min(texture_limit);
        limit.y = limit.y.min(texture_limit);
    }
    if current_points.x <= limit.x && current_points.y <= limit.y {
        return None;
    }

    let max_x = limit.x.max(1.0);
    let max_y = limit.y.max(1.0);
    Some(egui::vec2(
        current_points.x.clamp(min_points.x.min(max_x), max_x),
        current_points.y.clamp(min_points.y.min(max_y), max_y),
    ))
}

/// Bounds the restored viewport using its current monitor and native-size minimum.
fn startup_window_limits(
    native_min: egui::Vec2,
    max_points: egui::Vec2,
    zoom: f32,
    monitor: Option<egui::Vec2>,
    decoration: egui::Vec2,
) -> (egui::Vec2, egui::Vec2) {
    let mut max_points = max_points;
    if let Some(monitor) = monitor.filter(|size| size.is_finite() && size.x > 0.0 && size.y > 0.0) {
        max_points = max_points.min((monitor - decoration).max(egui::Vec2::splat(1.0)));
    }
    ((native_min / zoom).min(max_points), max_points)
}

/// Enforces viewport minimum size, monitor-sane maximum size, and GPU texture-size bounds.
///
/// # Arguments
/// - `ctx`: Active egui context.
/// - `frame`: Current eframe frame handle (for wgpu limits).
/// - `window_checked`: One-shot initialization guard for min-size clamp.
/// - `native_min`: Minimum window size in unzoomed logical points.
/// - `max_points`: Maximum window size in logical points.
pub(super) fn enforce_window_bounds(
    ctx: &egui::Context,
    frame: &eframe::Frame,
    window_checked: &mut bool,
    native_min: egui::Vec2,
    max_points: egui::Vec2,
) {
    let zoom = ctx.zoom_factor();
    let pixels_per_point = ctx.pixels_per_point().max(1.0);
    let max_dimension_px = max_texture_dimension_px(frame);
    let (reported, monitor, decoration, fullscreen) = ctx.input(|input| {
        let viewport = input.viewport();
        let inner = viewport.inner_rect.map(|rect| rect.size());
        let decoration = viewport
            .outer_rect
            .zip(inner)
            .map_or(egui::Vec2::ZERO, |(outer, inner)| {
                (outer.size() - inner).max(egui::Vec2::ZERO)
            });
        // Wayland reports window size without revealing its position.
        (
            inner.or_else(|| input.raw.screen_rect.map(|rect| rect.size())),
            viewport.monitor_size,
            decoration,
            viewport.fullscreen == Some(true),
        )
    });
    let mut min_points = native_min * zoom.recip();
    let mut max_points = max_points;
    let Some(current_points) = reported else {
        return;
    };
    let mut desired_points = current_points;
    if !*window_checked {
        let monitor = monitor.filter(|_| !fullscreen);
        (min_points, max_points) =
            startup_window_limits(native_min, max_points, zoom, monitor, decoration);
        min_points = min_points.min(egui::Vec2::splat(
            max_dimension_px * pixels_per_point.recip(),
        ));
        // eframe multiplies viewport commands by zoom. Setting the minimum
        // here keeps that native limit stable when a zoomed session reopens.
        ctx.send_viewport_cmd(egui::ViewportCommand::MinInnerSize(min_points));
        if !fullscreen {
            desired_points = desired_points.max(min_points);
        }
        *window_checked = true;
    }

    if let Some(clamped) = clamped_size_for_window_and_texture_limits(
        desired_points,
        pixels_per_point,
        min_points,
        max_points,
        max_dimension_px,
    ) {
        desired_points = clamped;
    }
    if desired_points != current_points {
        ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(desired_points));
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clamped_size_for_window_and_texture_limits, enforce_window_bounds, startup_window_limits,
    };
    use eframe::egui;

    #[test]
    fn texture_clamp_depends_on_size_and_scale() {
        let min = egui::vec2(900.0, 600.0);
        let cases = [
            (egui::vec2(1000.0, 700.0), 1.0, None),
            (
                egui::vec2(9360.0, 6166.0),
                1.0,
                Some(egui::vec2(8192.0, 6166.0)),
            ),
            (
                egui::vec2(5000.0, 5000.0),
                2.0,
                Some(egui::vec2(4096.0, 4096.0)),
            ),
        ];

        for (current, pixels_per_point, expected) in cases {
            assert_eq!(
                clamped_size_for_window_and_texture_limits(
                    current,
                    pixels_per_point,
                    min,
                    egui::Vec2::splat(f32::INFINITY),
                    8192.0,
                ),
                expected
            );
        }
    }

    #[test]
    fn logical_window_clamp_preserves_in_bounds_size() {
        let min = egui::vec2(900.0, 600.0);
        let max = egui::vec2(7680.0, 4320.0);
        assert_eq!(
            clamped_size_for_window_and_texture_limits(
                egui::vec2(8000.0, 5120.0),
                1.0,
                min,
                max,
                8192.0
            ),
            Some(egui::vec2(7680.0, 4320.0))
        );
        assert_eq!(
            clamped_size_for_window_and_texture_limits(
                egui::vec2(5120.0, 2880.0),
                1.0,
                min,
                max,
                8192.0
            ),
            None
        );
    }

    #[test]
    fn restored_zoom_keeps_native_minimum_and_fits_the_current_monitor() {
        let native_min = egui::vec2(900.0, 600.0);
        let max = egui::vec2(7680.0, 4320.0);
        for zoom in [1.0, 2.0] {
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut input = egui::RawInput::default();
            let info = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            let inner = egui::vec2(1800.0, 1200.0) / zoom;
            let monitor = egui::vec2(1400.0, 950.0) / zoom;
            let title_bar = egui::vec2(0.0, 30.0) / zoom;
            info.inner_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, inner));
            info.outer_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                inner + title_bar,
            ));
            info.monitor_size = Some(monitor);
            ctx.begin_pass(input);
            let mut checked = false;
            enforce_window_bounds(
                &ctx,
                &eframe::Frame::_new_kittest(),
                &mut checked,
                native_min,
                max,
            );
            assert!(checked);
            let mut output = ctx.end_pass();
            output.textures_delta.clear();
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            assert!(commands.contains(&egui::ViewportCommand::MinInnerSize(native_min / zoom)));
            assert!(commands.contains(&egui::ViewportCommand::InnerSize(
                egui::vec2(1400.0, 920.0) / zoom,
            )));
        }

        let small_monitor = egui::vec2(400.0, 250.0);
        assert_eq!(
            startup_window_limits(native_min, max, 2.0, Some(small_monitor), egui::Vec2::ZERO),
            (small_monitor, small_monitor),
        );
    }

    #[test]
    fn combined_clamp_does_not_relax_window_limit_to_texture_limit() {
        let min = egui::vec2(900.0, 600.0);
        let max = egui::vec2(7680.0, 4320.0);

        assert_eq!(
            clamped_size_for_window_and_texture_limits(
                egui::vec2(9000.0, 3000.0),
                1.0,
                min,
                max,
                8192.0,
            ),
            Some(egui::vec2(7680.0, 3000.0))
        );
    }

    #[test]
    fn combined_clamp_uses_texture_limit_when_it_is_stricter() {
        let min = egui::vec2(900.0, 600.0);
        let max = egui::vec2(7680.0, 4320.0);

        assert_eq!(
            clamped_size_for_window_and_texture_limits(
                egui::vec2(9000.0, 5000.0),
                2.0,
                min,
                max,
                8192.0,
            ),
            Some(egui::vec2(4096.0, 4096.0))
        );
    }
}
