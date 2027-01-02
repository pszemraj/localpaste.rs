//! Virtual editor navigation across visual rows and line boundaries.

use super::*;

#[test]
fn virtual_vertical_move_target_matrix() {
    struct Case {
        text: &'static str,
        wrap_width: f32,
        start_line: usize,
        start_col: usize,
        desired_col: usize,
        up: bool,
        expected_line: usize,
        expected_col: usize,
    }

    let cases = [
        Case {
            text: "aaaa\nbbbb\ncccc\n",
            wrap_width: 200.0,
            start_line: 1,
            start_col: 2,
            desired_col: 2,
            up: true,
            expected_line: 0,
            expected_col: 2,
        },
        Case {
            text: "aaaa\nbbbb\ncccc\n",
            wrap_width: 200.0,
            start_line: 1,
            start_col: 2,
            desired_col: 2,
            up: false,
            expected_line: 2,
            expected_col: 2,
        },
        Case {
            text: "abcdefghij\nabcde\n",
            wrap_width: 200.0,
            start_line: 0,
            start_col: 8,
            desired_col: 8,
            up: false,
            expected_line: 1,
            expected_col: 5,
        },
    ];

    for case in cases {
        let mut harness = make_app();
        configure_virtual_editor_with_wrap(&mut harness.app, case.text, case.wrap_width);
        let start = harness
            .app
            .virtual_editor_buffer
            .line_col_to_char(case.start_line, case.start_col);
        let len = harness.app.virtual_editor_buffer.len_chars();
        harness.app.virtual_editor_state.set_cursor(start, len);
        harness
            .app
            .virtual_editor_state
            .set_preferred_column(case.desired_col);
        harness.app.move_virtual_vertical(case.up, false, 1);
        let moved = harness.app.virtual_editor_state.cursor();
        let (line, col) = harness.app.virtual_editor_buffer.char_to_line_col(moved);
        assert_eq!((line, col), (case.expected_line, case.expected_col));
    }
}

#[test]
fn wrap_boundary_navigation_command_matrix() {
    use WrapBoundaryAffinity::{Downstream, Upstream};
    let down = VirtualInputCommand::MoveDown { select: false };
    let up = VirtualInputCommand::MoveUp { select: false };
    let cases = [
        (
            "abcd\nab\n",
            4.0,
            (0, 4),
            vec![down.clone()],
            (1, 2),
            Downstream,
        ),
        (
            "abcd\nabcdefghijkl\n",
            4.0,
            (0, 4),
            vec![down.clone()],
            (1, 4),
            Upstream,
        ),
        (
            "abcd\nabcdefghijkl\n",
            4.0,
            (0, 4),
            vec![down.clone(), down],
            (1, 8),
            Upstream,
        ),
        (
            "wxyz\nabcdefgh\n",
            4.0,
            (1, 8),
            vec![up.clone(), up.clone()],
            (0, 4),
            Downstream,
        ),
        ("a🦀b", 2.0, (0, 3), vec![up.clone()], (0, 1), Downstream),
        ("a🦀b", 2.0, (0, 3), vec![up.clone(), up], (0, 1), Upstream),
    ];

    for (text, wrap_width, (start_line, start_col), commands, expected, affinity) in cases {
        let mut harness = make_app();
        configure_virtual_editor_with_wrap(&mut harness.app, text, wrap_width);
        set_virtual_cursor_at(&mut harness.app, start_line, start_col);
        harness.app.virtual_editor_state.clear_preferred_column();
        let ctx = egui::Context::default();
        for command in commands {
            let _ = harness.app.apply_virtual_commands(&ctx, &[command]);
        }

        let (line, col) = harness
            .app
            .virtual_editor_buffer
            .char_to_line_col(harness.app.virtual_editor_state.cursor());
        assert_eq!((line, col), expected, "{text:?}");
        assert_eq!(
            harness.app.virtual_editor_state.wrap_boundary_affinity(),
            affinity,
            "{text:?}"
        );
    }
}

#[test]
fn page_navigation_initializes_preferred_column_from_current_cursor() {
    let mut harness = make_app();
    configure_virtual_editor_with_wrap(
        &mut harness.app,
        "0123456789\nabcdefghij\nklmnopqrst\n",
        200.0,
    );
    harness.app.virtual_viewport_height = 1.0;
    harness.app.virtual_line_height = 1.0;

    let len = harness.app.virtual_editor_buffer.len_chars();
    let start = harness.app.virtual_editor_buffer.line_col_to_char(0, 5);
    harness.app.virtual_editor_state.set_cursor(start, len);
    harness.app.virtual_editor_state.clear_preferred_column();

    let ctx = egui::Context::default();
    let _ = harness
        .app
        .apply_virtual_commands(&ctx, &[VirtualInputCommand::PageDown { select: false }]);
    let (line, col) = harness
        .app
        .virtual_editor_buffer
        .char_to_line_col(harness.app.virtual_editor_state.cursor());
    assert_eq!((line, col), (1, 5));

    harness.app.virtual_editor_state.clear_preferred_column();
    let _ = harness
        .app
        .apply_virtual_commands(&ctx, &[VirtualInputCommand::PageUp { select: false }]);
    let (line, col) = harness
        .app
        .virtual_editor_buffer
        .char_to_line_col(harness.app.virtual_editor_state.cursor());
    assert_eq!((line, col), (0, 5));
}

#[test]
fn long_line_navigation_commands_cross_legacy_render_cap_without_truncation() {
    let mut harness = make_app();
    let text = format!(
        "{}\n",
        "a".repeat(MAX_RENDER_CHARS_PER_LINE.saturating_add(64))
    );
    configure_virtual_editor_with_wrap(&mut harness.app, text.as_str(), 50000.0);

    let len = harness.app.virtual_editor_buffer.len_chars();
    let legacy_cap = harness
        .app
        .virtual_editor_buffer
        .line_col_to_char(0, MAX_RENDER_CHARS_PER_LINE);
    harness.app.virtual_editor_state.set_cursor(legacy_cap, len);
    let ctx = egui::Context::default();
    let line_end = harness
        .app
        .virtual_editor_buffer
        .line_col_to_char(0, text.chars().count().saturating_sub(1));

    let right = harness.app.apply_virtual_commands(
        &ctx,
        &[VirtualInputCommand::MoveRight {
            select: false,
            word: false,
        }],
    );
    assert!(!right.changed);
    assert_eq!(
        harness.app.virtual_editor_state.cursor(),
        legacy_cap.saturating_add(1)
    );

    let move_end = harness
        .app
        .apply_virtual_commands(&ctx, &[VirtualInputCommand::MoveLineEnd { select: false }]);
    assert!(!move_end.changed);
    assert_eq!(harness.app.virtual_editor_state.cursor(), line_end);

    harness.app.virtual_editor_state.set_cursor(legacy_cap, len);
    let delete_tail = harness
        .app
        .apply_virtual_commands(&ctx, &[VirtualInputCommand::DeleteForward { word: true }]);
    assert!(delete_tail.changed);
    assert_eq!(
        harness.app.virtual_editor_buffer.line_len_chars(0),
        MAX_RENDER_CHARS_PER_LINE
    );
    assert_eq!(harness.app.virtual_editor_state.cursor(), legacy_cap);
}

#[test]
fn home_and_end_exclude_every_rope_line_terminator() {
    for separator in [
        "\r", "\n", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
    ] {
        let mut harness = make_app();
        let text = format!("alpha{separator}beta");
        configure_virtual_editor_with_wrap(&mut harness.app, &text, 400.0);
        let len = harness.app.virtual_editor_buffer.len_chars();
        harness.app.virtual_editor_state.set_cursor(1, len);
        let ctx = egui::Context::default();
        harness
            .app
            .apply_virtual_commands(&ctx, &[VirtualInputCommand::MoveLineEnd { select: false }]);
        assert_eq!(
            harness.app.virtual_editor_state.cursor(),
            5,
            "line separator {separator:?}"
        );
        harness
            .app
            .apply_virtual_commands(&ctx, &[VirtualInputCommand::MoveLineHome { select: false }]);
        assert_eq!(harness.app.virtual_editor_state.cursor(), 0);
        harness.app.virtual_editor_state.set_cursor(len, len);
        harness
            .app
            .apply_virtual_commands(&ctx, &[VirtualInputCommand::MoveLineHome { select: false }]);
        assert_eq!(
            harness.app.virtual_editor_state.cursor(),
            5 + separator.chars().count()
        );
        assert_eq!(harness.app.virtual_editor_buffer.to_string(), text);
    }
}
