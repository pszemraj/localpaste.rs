//! Paste discovery with its own query, scope, and result selection.

use super::super::*;
use super::clicked_here;
use super::command_palette::CommandPaletteAction;
use super::ModalWindowExt as _;

/// Stable salt used to render and reset the picker results' retained scroll state.
const RESULTS_SCROLL_ID: &str = "paste_picker_results";

impl LocalPasteApp {
    /// Open paste discovery and refresh its retained query after any closed-session results.
    pub(in crate::app) fn open_paste_picker(&mut self) {
        if self.version_overlay_open() {
            return;
        }
        self.command_palette_open = false;
        self.shortcut_help_open = false;
        self.paste_picker_open = true;
        self.paste_picker_select_query = true;
        self.reset_paste_picker_results(Some(Instant::now() - SEARCH_DEBOUNCE));
    }

    /// Close paste discovery and discard its stale result projection.
    ///
    /// # Returns
    /// `false` while a selected-paste delete must retain picker ownership.
    pub(in crate::app) fn close_paste_picker(&mut self) -> bool {
        if self.selected_delete_transition_active() {
            self.set_selected_delete_transition_blocked_status();
            return false;
        }
        self.paste_picker_open = false;
        self.reset_paste_picker_results(None);
        true
    }

    /// Reset selection and defer the viewport reset until results can render.
    pub(in crate::app) fn reset_paste_picker_selection(&mut self) {
        self.paste_picker_selected_id = None;
        self.paste_picker_scroll_reset_pending = true;
    }

    /// Render the paste picker independently of the commands-only palette.
    ///
    /// # Panics
    /// Panics if egui text layout fails while shaping rows.
    pub(in crate::app) fn render_paste_picker(&mut self, ctx: &egui::Context) {
        if !self.paste_picker_open {
            return;
        }
        let mut pending = None;
        egui::Window::new("Paste Picker")
            .id(egui::Id::new("paste_picker_modal"))
            .resizable(false)
            .default_width(720.0)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0))
            .show_modal(ctx, |ui| {
                let mut query = self.paste_picker_query.clone();
                let query_id = egui::Id::new(PASTE_PICKER_INPUT_ID);
                let query_visible =
                    !egui::Popup::is_any_open(ctx) && super::focus_visible_query(ui, query_id);
                if query_visible && std::mem::take(&mut self.paste_picker_select_query) {
                    let mut state =
                        egui::text_edit::TextEditState::load(ctx, query_id).unwrap_or_default();
                    state
                        .cursor
                        .set_char_range(Some(egui::text::CCursorRange::two(
                            egui::text::CCursor::new(0),
                            egui::text::CCursor::new(query.chars().count()),
                        )));
                    state.store(ctx, query_id);
                }
                let response = egui::TextEdit::singleline(&mut query)
                    .id(query_id)
                    .return_key(None)
                    .desired_width(f32::INFINITY)
                    .muted_hint("Search pastes...")
                    .show(ui)
                    .response;
                if response.changed() {
                    self.set_paste_picker_query(query);
                }
                let combo_width = ui.spacing().combo_width;
                let scope = super::search_scope::scope_selector(
                    ui,
                    "picker_scope",
                    self.paste_picker_scope,
                    combo_width,
                );
                self.set_paste_picker_scope(scope);
                let popup_open = egui::Popup::is_any_open(ctx);
                if !popup_open
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    if self.close_paste_picker() {
                        self.restore_discovery_focus(ctx);
                    }
                    return;
                }
                let results: Vec<_> = if self.paste_picker_query.trim().is_empty() {
                    self.all_pastes.iter().take(30).cloned().collect()
                } else {
                    self.palette_search_results.clone()
                };
                if results.is_empty() {
                    if let Some(error) = &self.palette_search_error {
                        ui.label(error);
                        if ui
                            .add_enabled(!self.palette_search_pending, egui::Button::new("Retry"))
                            .clicked()
                        {
                            self.palette_search_last_input_at =
                                Some(Instant::now() - SEARCH_DEBOUNCE);
                        }
                        return;
                    }
                    ui.label(
                        if self.palette_search_pending
                            || self.palette_search_last_sent != self.paste_picker_query.trim()
                        {
                            "Searching..."
                        } else {
                            "No matching pastes"
                        },
                    );
                    return;
                }
                let down = !popup_open
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown));
                let up = !popup_open
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp));
                let previous = self
                    .paste_picker_selected_id
                    .as_ref()
                    .and_then(|id| results.iter().position(|item| &item.id == id));
                let selection_removed =
                    self.paste_picker_selected_id.is_some() && previous.is_none();
                let mut selected_index = previous.unwrap_or(0);
                if down {
                    selected_index = (selected_index + 1).min(results.len() - 1);
                }
                if up {
                    selected_index = selected_index.saturating_sub(1);
                }
                let selected_id = &results[selected_index].id;
                if self.paste_picker_selected_id.as_ref() != Some(selected_id) {
                    self.paste_picker_selected_id = Some(selected_id.clone());
                }
                // A refresh can remove the row just as Enter arrives. In that
                // frame, require a navigation action before opening a different row.
                if !popup_open
                    && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                    && (!selection_removed || down || up)
                {
                    pending = Some(CommandPaletteAction::OpenPaste(selected_id.clone()));
                }
                // Loading frames return above without consuming this one-shot reset.
                if std::mem::take(&mut self.paste_picker_scroll_reset_pending) {
                    // Clear animation targets and momentum along with the old offset.
                    let id = ui.make_persistent_id(egui::IdSalt::new(RESULTS_SCROLL_ID));
                    egui::scroll_area::State::default().store(ctx, id);
                }
                egui::ScrollArea::vertical()
                    .id_salt(RESULTS_SCROLL_ID)
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for (index, item) in results.iter().enumerate() {
                            let selected = selected_index == index;
                            let gaps = super::uniform_list_row_spacing(ui, index, results.len());
                            let (row_response, action) =
                                render_picker_row(ui, item, selected, gaps);
                            if action.is_some() {
                                pending = action;
                            }
                            if selected && (down || up || selection_removed) {
                                row_response.scroll_to_me(None);
                            }
                        }
                    });
            });
        if let Some(action) = pending {
            self.execute_command_palette_action(ctx, action);
        }
    }
}

/// Renders one picker result: a full-width open row with right-aligned actions,
/// followed by its body excerpt when the search matched the body.
///
/// # Returns
/// The row's response for scrolling and the action chosen this frame, if any.
fn render_picker_row(
    ui: &mut egui::Ui,
    item: &PasteSummary,
    selected: bool,
    (above, below): (f32, f32),
) -> (egui::Response, Option<CommandPaletteAction>) {
    // Keep action IDs stable when a refresh moves this row.
    let row_id = ui.make_persistent_id(&item.id);
    let inner = ui.vertical(|ui| {
        // The row takes exactly the list width. Actions are laid out first from
        // its right edge so every row's buttons share one column, and the name
        // truncates in whatever width remains.
        let (row_rect, _) = ui.allocate_exact_size(
            egui::vec2(ui.available_width(), ui.spacing().interact_size.y),
            egui::Sense::hover(),
        );
        let mut actions_ui = ui.new_child(
            egui::UiBuilder::new()
                .id(row_id.with("actions"))
                .max_rect(row_rect)
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        // Keep confirmation attached to this row's id. A second click in
        // the same spot cannot confirm a delete on a replacement result.
        let (delete_button, confirm) =
            egui::containers::menu::MenuButton::from_button(egui::Button::new("Delete").small())
                .ui(&mut actions_ui, |ui| {
                    ui.label(format!("Delete “{}”?", item.name));
                    clicked_here(ui.small_button("Delete paste"))
                });
        if delete_button.clicked() && !clicked_here(delete_button.clone()) {
            egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&delete_button));
        }
        let mut action = confirm
            .filter(|confirmed| confirmed.inner)
            .map(|_| CommandPaletteAction::DeletePaste(item.id.clone()));
        for (label, row_action) in [
            (
                "Copy Fenced",
                CommandPaletteAction::CopyPasteFenced(item.id.clone()),
            ),
            ("Copy", CommandPaletteAction::CopyPasteRaw(item.id.clone())),
        ] {
            if clicked_here(actions_ui.small_button(label)) {
                action = Some(row_action);
            }
        }
        let open_right = actions_ui.min_rect().left() - ui.spacing().item_spacing.x;
        let mut open_ui = ui.new_child(
            egui::UiBuilder::new()
                .id(row_id.with("open"))
                .max_rect(row_rect.with_max_x(open_right.max(row_rect.left())))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        let language = paste_list_language_label(item);
        let head = super::list_row(&mut open_ui, selected, &item.name, &language);
        let row_bottom = item
            .match_excerpt
            .as_deref()
            .map_or(row_rect.bottom(), |excerpt| {
                ui.add(
                    egui::Label::new(RichText::new(excerpt).small().color(COLOR_TEXT_MUTED))
                        .selectable(false)
                        .wrap(),
                )
                .rect
                .bottom()
            });
        // Register the whole width outside the header. The header's buttons
        // retain their own press targets, and the excerpt belongs to the row.
        let open_gap = super::clicked_list_row_gaps(
            ui,
            row_id,
            row_rect,
            (above, row_bottom - row_rect.bottom() + below),
        );
        let open = open_gap || clicked_here(head);
        action.or_else(|| open.then(|| CommandPaletteAction::OpenPaste(item.id.clone())))
    });
    (inner.response, inner.inner)
}
