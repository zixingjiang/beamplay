use std::collections::HashMap;

use chrono::Local;
use egui::{
    Align, Align2, Color32, CornerRadius, FontId, Id, Layout, Pos2, Rect, RichText, Sense, Stroke,
    TextureId, Ui, Vec2,
};

use crate::state::{
    NoteBlock, NoteSpan, NotesLayout, NotesViewMode, PointerTool, PresentationState, ScreenOverlay,
    ScriptKind, TextStyle, PEN_PALETTE, PEN_WIDTHS,
};
use crate::ui::{
    draw_slide_surface, fit_rect, snap_rect_to_pixels, UiAction, ACCENT_CORAL, BG_CANVAS,
    BG_ELEVATED, BG_PANEL, BG_TRAY, BORDER_SUBTLE, FONT_NOTES_BOLD, FONT_NOTES_ITALIC,
    FONT_NOTES_REGULAR, TEXT_MUTED, TEXT_PRIMARY,
};

#[derive(Clone, Copy)]
enum TopIcon {
    EndShow,
    Tips,
    Fullscreen,
    Swap,
    Notes,
    Blackout,
    Whiteout,
    Grid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum GridSize {
    Small,
    Medium,
    Large,
    XLarge,
}

impl GridSize {
    const ALL: &'static [Self] = &[Self::Small, Self::Medium, Self::Large, Self::XLarge];

    fn label(self) -> &'static str {
        match self {
            Self::Small => "Small",
            Self::Medium => "Medium",
            Self::Large => "Large",
            Self::XLarge => "X-Large",
        }
    }

    fn target_width(self) -> f32 {
        match self {
            Self::Small => 155.0,
            Self::Medium => 235.0,
            Self::Large => 340.0,
            Self::XLarge => 470.0,
        }
    }

    fn col_bounds(self) -> (usize, usize) {
        match self {
            Self::Small => (3, 10),
            Self::Medium => (2, 7),
            Self::Large => (2, 5),
            Self::XLarge => (1, 4),
        }
    }

    fn gap(self) -> f32 {
        match self {
            Self::Small => 12.0,
            Self::Medium => 16.0,
            Self::Large => 20.0,
            Self::XLarge => 24.0,
        }
    }

    fn mini_grid_dims(self) -> (usize, usize) {
        match self {
            Self::Small => (4, 3),
            Self::Medium => (3, 2),
            Self::Large => (2, 2),
            Self::XLarge => (2, 1),
        }
    }
}

#[derive(Clone, Copy)]
enum IslandIcon {
    Cursor,
    Laser,
    Pen,
    Marker,
    Eraser,
    Undo,
    Clear,
}

#[allow(clippy::too_many_arguments)]
pub fn draw_presenter_ui(
    ctx: &egui::Context,
    state: &PresentationState,
    current_tex: Option<TextureId>,
    notes_tex: Option<TextureId>,
    video_textures: &HashMap<usize, TextureId>,
    thumbnails: &HashMap<usize, TextureId>,
) -> Vec<UiAction> {
    let mut actions = Vec::new();

    // 1. Top utility strip (compact vector icon + label actions)
    egui::TopBottomPanel::top("ppt_top_bar")
        .exact_height(52.0)
        .frame(
            egui::Frame::NONE
                .fill(BG_CANVAS)
                .inner_margin(egui::Margin::symmetric(14, 4))
                .stroke(Stroke::new(1.0, Color32::from_rgb(34, 35, 40))),
        )
        .show(ctx, |ui| {
            draw_top_bar(ui, state, &mut actions);
        });

    // 2. Bottom persistent resizable thumbnail filmstrip (hidden when full-screen Grid overview is open)
    if !state.overview_open {
        let film_h_id = Id::new("beamplay_filmstrip_height");
        let default_film_h = 126.0_f32;
        let screen_h = ctx.screen_rect().height();
        let max_film_h = (screen_h - 240.0).clamp(220.0, (screen_h * 0.55).max(220.0));
        let mut film_h: f32 = ui_temp_get(ctx, film_h_id, default_film_h).clamp(80.0, max_film_h);

        let panel_resp = egui::TopBottomPanel::bottom("ppt_filmstrip")
            .exact_height(film_h)
            .frame(
                egui::Frame::NONE
                    .fill(BG_TRAY)
                    .inner_margin(egui::Margin::symmetric(10, 8)),
            )
            .show(ctx, |ui| {
                draw_bottom_filmstrip(ui, state, thumbnails, film_h, &mut actions);
            });

        // Draggable top border of the bottom filmstrip tray (double-click resets)
        let top_y = panel_resp.response.rect.top();
        let tray_rect = panel_resp.response.rect;
        let hit = Rect::from_min_max(
            Pos2::new(tray_rect.left(), top_y - 5.0),
            Pos2::new(tray_rect.right(), top_y + 5.0),
        );
        let mut filmstrip_dragging = false;
        egui::Area::new(Id::new("ppt_filmstrip_splitter_area"))
            .order(egui::Order::Foreground)
            .fixed_pos(hit.min)
            .show(ctx, |ui| {
                let (r, resp) = ui.allocate_exact_size(hit.size(), Sense::click_and_drag());
                if resp.hovered() || resp.dragged() {
                    ctx.set_cursor_icon(egui::CursorIcon::ResizeVertical);
                }
                if resp.dragged() {
                    filmstrip_dragging = true;
                    film_h = (film_h - resp.drag_delta().y).clamp(80.0, max_film_h);
                }
                if resp.double_clicked() {
                    film_h = default_film_h;
                }
                let line_col = if resp.dragged() {
                    ACCENT_CORAL
                } else if resp.hovered() {
                    Color32::from_rgb(120, 124, 136)
                } else {
                    BORDER_SUBTLE
                };
                let y = r.center().y;
                ui.painter().line_segment(
                    [Pos2::new(r.left(), y), Pos2::new(r.right(), y)],
                    Stroke::new(
                        if resp.dragged() || resp.hovered() {
                            2.0
                        } else {
                            1.0
                        },
                        line_col,
                    ),
                );
            });

        ui_temp_set(ctx, film_h_id, film_h);
        ui_temp_set(ctx, Id::new("beamplay_filmstrip_dragging"), filmstrip_dragging);
    } else {
        ui_temp_set(ctx, Id::new("beamplay_filmstrip_dragging"), false);
    }

    // 3. Main workspace:
    //    - With Beamer Notes: Current Slide (left) | 100% Full-Height Speaker Notes (right)
    //    - Without Notes:     Full-width centered Current Slide
    egui::CentralPanel::default()
        .frame(
            egui::Frame::NONE
                .fill(BG_CANVAS)
                .inner_margin(egui::Margin::symmetric(16, 8)),
        )
        .show(ctx, |ui| {
            if state.overview_open {
                ui_temp_set(ctx, Id::new("beamplay_splitter_dragging"), false);
                draw_overview_grid(ui, state, thumbnails, &mut actions);
            } else {
                ui_temp_set(ctx, Id::new("beamplay_grid_scrolled"), false);
                draw_main_workspace(
                    ui,
                    state,
                    current_tex,
                    notes_tex,
                    video_textures,
                    &mut actions,
                );
            }

            if state.help_open {
                draw_help_overlay(ui, &mut actions);
            }

            if let Some(msg) = state.active_toast() {
                draw_toast(ui, msg);
            }
        });

    actions
}

fn ui_temp_get<T: Clone + Send + Sync + 'static>(ctx: &egui::Context, id: Id, default: T) -> T {
    ctx.data(|d| d.get_temp(id).unwrap_or(default))
}

fn ui_temp_set<T: Clone + Send + Sync + 'static>(ctx: &egui::Context, id: Id, val: T) {
    ctx.data_mut(|d| d.insert_temp(id, val));
}

/// Record the physical pixel width needed for PDFium to render cropped slide thumbnails at 1:1 native PPI.
fn record_desired_thumb_phys_width(ctx: &egui::Context, logical_thumb_w: f32) {
    let raw = (logical_thumb_w * ctx.pixels_per_point()).ceil() as u32;
    let quantized = (raw.div_ceil(64) * 64).clamp(160, 1280);
    ui_temp_set(ctx, Id::new("beamplay_desired_thumb_phys_w"), quantized);
}

fn draw_top_bar(ui: &mut Ui, state: &PresentationState, actions: &mut Vec<UiAction>) {
    let full_rect = ui.max_rect();

    // 1. Left zone: Session & Display Layout
    let notes_menu_id = Id::new("beamplay_notes_layout_menu_open");
    let grid_menu_id = Id::new("beamplay_grid_size_menu_open");
    let grid_size_id = Id::new("beamplay_grid_size");
    let mut notes_menu_open: bool = ui_temp_get(ui.ctx(), notes_menu_id, false);
    let mut grid_menu_open: bool = ui_temp_get(ui.ctx(), grid_menu_id, false);
    let was_any_menu_open = notes_menu_open || grid_menu_open;
    let mut notes_btn_rect: Option<Rect> = None;
    let mut grid_btn_rect: Option<Rect> = None;

    let mut left_end_x = full_rect.left();
    let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(full_rect));
    left_ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;

        if top_icon_button(ui, TopIcon::EndShow, "End Show", false, "Quit BeamPlay (Q)") {
            actions.push(UiAction::Quit);
        }
        if top_icon_button(
            ui,
            TopIcon::Fullscreen,
            if state.audience_fullscreen {
                "Windowed"
            } else {
                "Slide Show"
            },
            state.audience_fullscreen,
            "Toggle Audience fullscreen (F)",
        ) {
            actions.push(UiAction::ToggleFullscreen);
        }
        if top_icon_button(
            ui,
            TopIcon::Swap,
            "Swap",
            false,
            "Swap Presenter & Audience monitors (S)",
        ) {
            actions.push(UiAction::SwapMonitors);
        }
        let notes_caption = format!("Notes: {}", state.notes_layout.label());
        let (clicked, rect) = top_icon_dropdown_button(
            ui,
            TopIcon::Notes,
            &notes_caption,
            state.notes_layout.has_notes() || notes_menu_open,
            "Select Beamer dual-screen notes layout (N)",
        );
        notes_btn_rect = Some(rect);
        if clicked {
            notes_menu_open = !notes_menu_open;
            if notes_menu_open {
                grid_menu_open = false;
            }
        }
        left_end_x = ui.min_rect().right();
    });

    // Direct-select downward popover for Notes layout
    if notes_menu_open {
        if let Some(btn_r) = notes_btn_rect {
            let row_h = 28.0;
            let pad_y = 5.0;
            let pop_w = 112.0;
            let pop_h = NotesLayout::ALL.len() as f32 * row_h + pad_y * 2.0;
            let screen = ui.ctx().screen_rect();
            let pop_left = btn_r
                .left()
                .clamp(screen.left() + 6.0, (screen.right() - pop_w - 6.0).max(screen.left() + 6.0));
            let pop_top = (btn_r.bottom() + 4.0).min((screen.bottom() - pop_h - 6.0).max(screen.top() + 6.0));
            let pop_rect = Rect::from_min_size(Pos2::new(pop_left, pop_top), Vec2::new(pop_w, pop_h));

            let dismissed = ui.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.pointer.primary_clicked()
                        && i.pointer
                            .interact_pos()
                            .map(|p| !pop_rect.contains(p) && !btn_r.contains(p))
                            .unwrap_or(false))
            });
            if dismissed {
                notes_menu_open = false;
            } else {
                egui::Area::new(Id::new("beamplay_notes_layout_popover"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pop_rect.min)
                    .show(ui.ctx(), |ui| {
                        let p = ui.painter();
                        p.rect_filled(
                            pop_rect,
                            CornerRadius::same(8),
                            Color32::from_rgba_unmultiplied(22, 24, 30, 248),
                        );
                        p.rect_stroke(
                            pop_rect,
                            CornerRadius::same(8),
                            Stroke::new(1.0, BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );

                        let inner = pop_rect.shrink2(Vec2::new(5.0, pad_y));
                        let mut col = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                        col.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for &layout in NotesLayout::ALL {
                                let is_cur = state.notes_layout == layout;
                                let (rr, rresp) = ui.allocate_exact_size(
                                    Vec2::new(inner.width(), row_h),
                                    Sense::click(),
                                );
                                if rresp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if is_cur {
                                    ui.painter().rect_filled(
                                        rr,
                                        CornerRadius::same(5),
                                        ACCENT_CORAL,
                                    );
                                } else if rresp.hovered() {
                                    ui.painter().rect_filled(
                                        rr,
                                        CornerRadius::same(5),
                                        BG_ELEVATED,
                                    );
                                }

                                let fg = if is_cur || rresp.hovered() {
                                    Color32::WHITE
                                } else {
                                    TEXT_PRIMARY
                                };
                                let icon_rect = Rect::from_center_size(
                                    Pos2::new(rr.left() + 16.0, rr.center().y),
                                    Vec2::new(16.0, 11.0),
                                );
                                draw_notes_layout_mini_icon(ui.painter(), icon_rect, layout, is_cur, fg);

                                ui.painter().text(
                                    Pos2::new(rr.left() + 31.0, rr.center().y),
                                    Align2::LEFT_CENTER,
                                    layout.label(),
                                    FontId::proportional(12.0),
                                    fg,
                                );

                                if rresp.clicked() {
                                    actions.push(UiAction::SetNotesLayout(layout));
                                    notes_menu_open = false;
                                }
                            }
                        });
                    });
            }
        }
    }
    // 2. Right zone: Stage Controls & Tips (symmetrical icon+label style)
    let mut right_start_x = full_rect.right();
    let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(full_rect));
    right_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.spacing_mut().item_spacing.x = 4.0;

        if top_icon_button(
            ui,
            TopIcon::Tips,
            "Tips",
            state.help_open,
            "Keyboard shortcuts (H)",
        ) {
            actions.push(UiAction::ToggleHelp);
        }
        let (grid_toggled, grid_drop_clicked, g_rect) = top_icon_split_button(
            ui,
            TopIcon::Grid,
            "Grid",
            state.overview_open,
            grid_menu_open,
            "Toggle slide grid (G)",
            "Grid thumbnail size",
        );
        grid_btn_rect = Some(g_rect);
        if grid_toggled {
            actions.push(UiAction::ToggleOverview);
            grid_menu_open = false;
        }
        if grid_drop_clicked {
            grid_menu_open = !grid_menu_open;
            if grid_menu_open {
                notes_menu_open = false;
            }
        }
        if top_icon_button(
            ui,
            TopIcon::Whiteout,
            "White",
            state.overlay == ScreenOverlay::White,
            "Whiteout audience screen (W)",
        ) {
            actions.push(UiAction::ToggleWhiteout);
        }
        if top_icon_button(
            ui,
            TopIcon::Blackout,
            "Black",
            state.overlay == ScreenOverlay::Black,
            "Blackout audience screen (B)",
        ) {
            actions.push(UiAction::ToggleBlackout);
        }
        right_start_x = ui.min_rect().left();
    });

    // Direct-select downward popover for Grid thumbnail size
    if grid_menu_open {
        if let Some(btn_r) = grid_btn_rect {
            let cur_size: GridSize = ui_temp_get(ui.ctx(), grid_size_id, GridSize::Medium);
            let row_h = 28.0;
            let pad_y = 5.0;
            let pop_w = 114.0;
            let pop_h = GridSize::ALL.len() as f32 * row_h + pad_y * 2.0;
            let screen = ui.ctx().screen_rect();
            let pop_left = (btn_r.right() - pop_w)
                .clamp(screen.left() + 6.0, (screen.right() - pop_w - 6.0).max(screen.left() + 6.0));
            let pop_top =
                (btn_r.bottom() + 4.0).min((screen.bottom() - pop_h - 6.0).max(screen.top() + 6.0));
            let pop_rect = Rect::from_min_size(Pos2::new(pop_left, pop_top), Vec2::new(pop_w, pop_h));

            let dismissed = ui.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.pointer.primary_clicked()
                        && i.pointer
                            .interact_pos()
                            .map(|p| !pop_rect.contains(p) && !btn_r.contains(p))
                            .unwrap_or(false))
            });
            if dismissed {
                grid_menu_open = false;
            } else {
                egui::Area::new(Id::new("beamplay_grid_size_popover"))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pop_rect.min)
                    .show(ui.ctx(), |ui| {
                        let p = ui.painter();
                        p.rect_filled(
                            pop_rect,
                            CornerRadius::same(8),
                            Color32::from_rgba_unmultiplied(22, 24, 30, 248),
                        );
                        p.rect_stroke(
                            pop_rect,
                            CornerRadius::same(8),
                            Stroke::new(1.0, BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );

                        let inner = pop_rect.shrink2(Vec2::new(5.0, pad_y));
                        let mut col = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                        col.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            for &sz in GridSize::ALL {
                                let is_cur = cur_size == sz;
                                let (rr, rresp) = ui.allocate_exact_size(
                                    Vec2::new(inner.width(), row_h),
                                    Sense::click(),
                                );
                                if rresp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }
                                if is_cur {
                                    ui.painter().rect_filled(
                                        rr,
                                        CornerRadius::same(5),
                                        ACCENT_CORAL,
                                    );
                                } else if rresp.hovered() {
                                    ui.painter().rect_filled(
                                        rr,
                                        CornerRadius::same(5),
                                        BG_ELEVATED,
                                    );
                                }

                                let fg = if is_cur || rresp.hovered() {
                                    Color32::WHITE
                                } else {
                                    TEXT_PRIMARY
                                };
                                let icon_rect = Rect::from_center_size(
                                    Pos2::new(rr.left() + 16.0, rr.center().y),
                                    Vec2::new(16.0, 11.0),
                                );
                                draw_grid_size_mini_icon(ui.painter(), icon_rect, sz, fg);

                                ui.painter().text(
                                    Pos2::new(rr.left() + 31.0, rr.center().y),
                                    Align2::LEFT_CENTER,
                                    sz.label(),
                                    FontId::proportional(12.0),
                                    fg,
                                );

                                if rresp.clicked() {
                                    ui_temp_set(ui.ctx(), grid_size_id, sz);
                                    if !state.overview_open {
                                        actions.push(UiAction::ToggleOverview);
                                    }
                                    grid_menu_open = false;
                                }
                            }
                        });
                    });
            }
        }
    }

    ui_temp_set(ui.ctx(), notes_menu_id, notes_menu_open);
    ui_temp_set(ui.ctx(), grid_menu_id, grid_menu_open);
    ui_temp_set(
        ui.ctx(),
        Id::new("beamplay_top_menu_blocking"),
        notes_menu_open || grid_menu_open || was_any_menu_open,
    );

    // 3. Center zone: Floating Rounded Tool Island
    //    - Cursor / Laser: compact 5 modes
    //    - Pen / Marker:   5 modes + colors + stroke widths + undo/clear
    //    - Eraser:         5 modes + undo/clear (no irrelevant color/width controls)
    let show_ink_opts = matches!(
        state.pointer_tool,
        PointerTool::Pen | PointerTool::Highlighter
    );
    let show_stroke_actions = show_ink_opts || state.pointer_tool == PointerTool::Eraser;
    let desired_w = if show_ink_opts {
        472.0_f32
    } else if show_stroke_actions {
        264.0_f32
    } else {
        184.0_f32
    };
    let avail_mid_w = (right_start_x - left_end_x - 16.0).max(0.0);
    if avail_mid_w >= 120.0 {
        let island_w = desired_w.min(avail_mid_w);
        let ideal_left = full_rect.center().x - island_w * 0.5;
        let min_left = left_end_x + 8.0;
        let max_left = (right_start_x - island_w - 8.0).max(min_left);
        let island_left = ideal_left.clamp(min_left, max_left);
        let island_h = 38.0;
        let island_rect = Rect::from_min_size(
            Pos2::new(island_left, full_rect.center().y - island_h * 0.5),
            Vec2::new(island_w, island_h),
        );
        draw_center_tool_island(
            ui,
            island_rect,
            state,
            show_ink_opts,
            show_stroke_actions,
            actions,
        );
    }
}

fn top_icon_button(
    ui: &mut Ui,
    icon: TopIcon,
    label: &str,
    active: bool,
    tooltip: &str,
) -> bool {
    let w = (label.len() as f32 * 6.4 + 14.0).max(52.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 42.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    if resp.hovered() || active {
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            if active {
                Color32::from_rgb(45, 47, 54)
            } else {
                Color32::from_rgb(33, 34, 39)
            },
        );
    }

    let icon_color = if active {
        ACCENT_CORAL
    } else if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(208, 210, 216)
    };
    let center = Pos2::new(rect.center().x, rect.top() + 14.0);
    draw_top_vector_icon(painter, icon, center, icon_color);

    painter.text(
        Pos2::new(rect.center().x, rect.bottom() - 5.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(10.5),
        if active { TEXT_PRIMARY } else { TEXT_MUTED },
    );

    resp.on_hover_text(tooltip).clicked()
}

fn top_icon_dropdown_button(
    ui: &mut Ui,
    icon: TopIcon,
    label: &str,
    active: bool,
    tooltip: &str,
) -> (bool, Rect) {
    let w = (label.len() as f32 * 6.4 + 22.0).max(60.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, 42.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    if resp.hovered() || active {
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            if active {
                Color32::from_rgb(45, 47, 54)
            } else {
                Color32::from_rgb(33, 34, 39)
            },
        );
    }

    let icon_color = if active {
        ACCENT_CORAL
    } else if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(208, 210, 216)
    };
    let center = Pos2::new(rect.center().x, rect.top() + 14.0);
    draw_top_vector_icon(painter, icon, center, icon_color);

    let text_col = if active { TEXT_PRIMARY } else { TEXT_MUTED };
    painter.text(
        Pos2::new(rect.center().x - 4.0, rect.bottom() - 5.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(10.5),
        text_col,
    );

    // Subtle crisp down-chevron signaling direct dropdown menu
    let chev = Pos2::new(rect.right() - 8.5, rect.bottom() - 10.5);
    let chev_stroke = Stroke::new(1.2, text_col);
    painter.line_segment(
        [chev + Vec2::new(-2.6, -1.2), chev + Vec2::new(0.0, 1.5)],
        chev_stroke,
    );
    painter.line_segment(
        [chev + Vec2::new(0.0, 1.5), chev + Vec2::new(2.6, -1.2)],
        chev_stroke,
    );

    (resp.on_hover_text(tooltip).clicked(), rect)
}

#[allow(clippy::too_many_arguments)]
fn top_icon_split_button(
    ui: &mut Ui,
    icon: TopIcon,
    label: &str,
    active: bool,
    menu_open: bool,
    main_tooltip: &str,
    drop_tooltip: &str,
) -> (bool, bool, Rect) {
    let main_w = (label.len() as f32 * 6.4 + 16.0).max(46.0);
    let drop_w = 16.0;
    let total_w = main_w + drop_w;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(total_w, 42.0), Sense::hover());

    let main_rect = Rect::from_min_size(rect.min, Vec2::new(main_w, 42.0));
    let drop_rect = Rect::from_min_size(Pos2::new(main_rect.right(), rect.top()), Vec2::new(drop_w, 42.0));

    let main_resp = ui.interact(main_rect, ui.id().with((label, "split_main")), Sense::click());
    let drop_resp = ui.interact(drop_rect, ui.id().with((label, "split_drop")), Sense::click());

    let any_hover = main_resp.hovered() || drop_resp.hovered();
    if any_hover {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    let is_lit = active || menu_open;
    if any_hover || is_lit {
        painter.rect_filled(
            rect,
            CornerRadius::same(6),
            if is_lit {
                Color32::from_rgb(45, 47, 54)
            } else {
                Color32::from_rgb(33, 34, 39)
            },
        );
    }
    if drop_resp.hovered() || menu_open {
        painter.rect_filled(
            drop_rect,
            CornerRadius {
                nw: 0,
                sw: 0,
                ne: 6,
                se: 6,
            },
            Color32::from_rgb(56, 59, 68),
        );
    } else if main_resp.hovered() && is_lit {
        painter.rect_filled(
            main_rect,
            CornerRadius {
                nw: 6,
                sw: 6,
                ne: 0,
                se: 0,
            },
            Color32::from_rgb(53, 56, 65),
        );
    }
    if any_hover || is_lit {
        painter.line_segment(
            [
                Pos2::new(main_rect.right(), rect.top() + 7.0),
                Pos2::new(main_rect.right(), rect.bottom() - 7.0),
            ],
            Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 24)),
        );
    }

    let icon_color = if active {
        ACCENT_CORAL
    } else if main_resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(208, 210, 216)
    };
    let center = Pos2::new(main_rect.center().x, main_rect.top() + 14.0);
    draw_top_vector_icon(painter, icon, center, icon_color);

    let text_col = if active || main_resp.hovered() {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };
    painter.text(
        Pos2::new(main_rect.center().x, main_rect.bottom() - 5.0),
        Align2::CENTER_BOTTOM,
        label,
        FontId::proportional(10.5),
        text_col,
    );

    let chev_col = if menu_open || drop_resp.hovered() {
        Color32::WHITE
    } else if active {
        TEXT_PRIMARY
    } else {
        TEXT_MUTED
    };
    let chev = drop_rect.center();
    let chev_stroke = Stroke::new(1.25, chev_col);
    painter.line_segment(
        [chev + Vec2::new(-2.8, -1.2), chev + Vec2::new(0.0, 1.8)],
        chev_stroke,
    );
    painter.line_segment(
        [chev + Vec2::new(0.0, 1.8), chev + Vec2::new(2.8, -1.2)],
        chev_stroke,
    );

    let main_clicked = main_resp.clone().on_hover_text(main_tooltip).clicked();
    let drop_clicked = drop_resp.on_hover_text(drop_tooltip).clicked()
        || main_resp.secondary_clicked();
    (main_clicked, drop_clicked, rect)
}

fn draw_grid_size_mini_icon(painter: &egui::Painter, r: Rect, sz: GridSize, fg: Color32) {
    let (cols, rows) = sz.mini_grid_dims();
    let gap = 1.6_f32;
    let cell_w = (r.width() - gap * (cols as f32 - 1.0)) / cols as f32;
    let cell_h = (r.height() - gap * (rows as f32 - 1.0)) / rows as f32;
    for row in 0..rows {
        for col in 0..cols {
            let min = Pos2::new(
                r.left() + col as f32 * (cell_w + gap),
                r.top() + row as f32 * (cell_h + gap),
            );
            let cell = Rect::from_min_size(min, Vec2::new(cell_w, cell_h));
            painter.rect_filled(cell, CornerRadius::same(1), fg);
        }
    }
}

fn draw_notes_layout_mini_icon(
    painter: &egui::Painter,
    r: Rect,
    layout: NotesLayout,
    selected: bool,
    fg: Color32,
) {
    let stroke = Stroke::new(1.1, fg);
    let notes_fill = if selected {
        Color32::from_rgba_unmultiplied(255, 255, 255, 115)
    } else {
        Color32::from_rgba_unmultiplied(224, 92, 54, 155)
    };
    painter.rect_stroke(r, 2.0, stroke, egui::StrokeKind::Inside);
    match layout {
        NotesLayout::None => {}
        NotesLayout::Right => {
            let half = Rect::from_min_max(Pos2::new(r.center().x, r.top() + 1.0), r.max - Vec2::splat(1.0));
            painter.rect_filled(half, 1.0, notes_fill);
            painter.line_segment(
                [Pos2::new(r.center().x, r.top()), Pos2::new(r.center().x, r.bottom())],
                stroke,
            );
        }
        NotesLayout::Left => {
            let half = Rect::from_min_max(r.min + Vec2::splat(1.0), Pos2::new(r.center().x, r.bottom() - 1.0));
            painter.rect_filled(half, 1.0, notes_fill);
            painter.line_segment(
                [Pos2::new(r.center().x, r.top()), Pos2::new(r.center().x, r.bottom())],
                stroke,
            );
        }
        NotesLayout::Top => {
            let half = Rect::from_min_max(r.min + Vec2::splat(1.0), Pos2::new(r.right() - 1.0, r.center().y));
            painter.rect_filled(half, 1.0, notes_fill);
            painter.line_segment(
                [Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)],
                stroke,
            );
        }
        NotesLayout::Bottom => {
            let half = Rect::from_min_max(Pos2::new(r.left() + 1.0, r.center().y), r.max - Vec2::splat(1.0));
            painter.rect_filled(half, 1.0, notes_fill);
            painter.line_segment(
                [Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)],
                stroke,
            );
        }
    }
}

fn draw_top_vector_icon(painter: &egui::Painter, icon: TopIcon, c: Pos2, col: Color32) {
    let stroke = Stroke::new(1.5, col);
    match icon {
        TopIcon::EndShow => {
            painter.circle_filled(c, 8.0, col);
            let x_stroke = Stroke::new(1.6, BG_CANVAS);
            painter.line_segment([c + Vec2::new(-3.2, -3.2), c + Vec2::new(3.2, 3.2)], x_stroke);
            painter.line_segment([c + Vec2::new(3.2, -3.2), c + Vec2::new(-3.2, 3.2)], x_stroke);
        }
        TopIcon::Tips => {
            painter.circle_filled(c, 8.0, col);
            painter.text(
                c + Vec2::new(0.0, 0.5),
                Align2::CENTER_CENTER,
                "i",
                FontId::proportional(11.5),
                BG_CANVAS,
            );
        }
        TopIcon::Fullscreen => {
            let r = Rect::from_center_size(c, Vec2::new(16.0, 11.5));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x - 4.0, r.bottom() + 2.5),
                    Pos2::new(c.x + 4.0, r.bottom() + 2.5),
                ],
                stroke,
            );
        }
        TopIcon::Swap => {
            let r1 = Rect::from_min_size(c + Vec2::new(-8.5, -6.0), Vec2::new(10.5, 8.0));
            let r2 = Rect::from_min_size(c + Vec2::new(-2.0, -2.0), Vec2::new(10.5, 8.0));
            painter.rect_stroke(r1, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
            painter.rect_filled(r2, CornerRadius::same(1), BG_CANVAS);
            painter.rect_stroke(r2, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
        }
        TopIcon::Notes => {
            let r = Rect::from_center_size(c, Vec2::new(15.0, 11.5));
            painter.rect_stroke(r, CornerRadius::same(2), stroke, egui::StrokeKind::Inside);
            painter.line_segment(
                [
                    Pos2::new(c.x + 1.0, r.top() + 1.0),
                    Pos2::new(c.x + 1.0, r.bottom() - 1.0),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + 3.0, c.y - 2.0),
                    Pos2::new(r.right() - 2.5, c.y - 2.0),
                ],
                Stroke::new(1.1, col),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + 3.0, c.y + 1.5),
                    Pos2::new(r.right() - 2.5, c.y + 1.5),
                ],
                Stroke::new(1.1, col),
            );
        }
        TopIcon::Blackout => {
            let r = Rect::from_center_size(c, Vec2::new(14.5, 10.5));
            painter.rect_filled(r, CornerRadius::same(1), Color32::BLACK);
            painter.rect_stroke(r, CornerRadius::same(1), stroke, egui::StrokeKind::Inside);
        }
        TopIcon::Whiteout => {
            let r = Rect::from_center_size(c, Vec2::new(14.5, 10.5));
            painter.rect_filled(r, CornerRadius::same(1), col);
        }
        TopIcon::Grid => {
            let sz = Vec2::splat(5.0);
            for (dx, dy) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                let r = Rect::from_center_size(c + Vec2::new(dx, dy), sz);
                painter.rect_stroke(
                    r,
                    CornerRadius::same(1),
                    Stroke::new(1.3, col),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

fn draw_center_tool_island(
    ui: &mut Ui,
    rect: Rect,
    state: &PresentationState,
    show_ink_opts: bool,
    show_stroke_actions: bool,
    actions: &mut Vec<UiAction>,
) {
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(10), BG_PANEL);
    painter.rect_stroke(
        rect,
        CornerRadius::same(10),
        Stroke::new(1.0, BORDER_SUBTLE),
        egui::StrokeKind::Inside,
    );

    let inner = rect.shrink2(Vec2::new(7.0, 4.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));

    child.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;

        // 5 Mutually-exclusive Pointer / Drawing modes (always visible)
        if island_icon_button(
            ui,
            IslandIcon::Cursor,
            state.pointer_tool == PointerTool::None,
            true,
            "Cursor: click links/videos, drag to highlight text (Shift+drag for multiple) (Esc)",
        ) {
            actions.push(UiAction::SetPointerTool(PointerTool::None));
        }
        if island_icon_button(
            ui,
            IslandIcon::Laser,
            state.pointer_tool == PointerTool::Laser,
            true,
            "Laser pointer (L)",
        ) {
            let next = if state.pointer_tool == PointerTool::Laser {
                PointerTool::None
            } else {
                PointerTool::Laser
            };
            actions.push(UiAction::SetPointerTool(next));
        }
        if island_icon_button(
            ui,
            IslandIcon::Pen,
            state.pointer_tool == PointerTool::Pen,
            true,
            "Pen (P)",
        ) {
            let next = if state.pointer_tool == PointerTool::Pen {
                PointerTool::None
            } else {
                PointerTool::Pen
            };
            actions.push(UiAction::SetPointerTool(next));
        }
        if island_icon_button(
            ui,
            IslandIcon::Marker,
            state.pointer_tool == PointerTool::Highlighter,
            true,
            "Highlighter (D)",
        ) {
            let next = if state.pointer_tool == PointerTool::Highlighter {
                PointerTool::None
            } else {
                PointerTool::Highlighter
            };
            actions.push(UiAction::SetPointerTool(next));
        }
        if island_icon_button(
            ui,
            IslandIcon::Eraser,
            state.pointer_tool == PointerTool::Eraser,
            true,
            "Stroke eraser (X)",
        ) {
            let next = if state.pointer_tool == PointerTool::Eraser {
                PointerTool::None
            } else {
                PointerTool::Eraser
            };
            actions.push(UiAction::SetPointerTool(next));
        }

        // Colors & stroke widths only appear for Pen / Highlighter
        if show_ink_opts {
            island_vdivider(ui);

            for &rgb in PEN_PALETTE {
                let selected = state.pen_color == rgb;
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let c = r.center();
                let col = Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
                if selected {
                    ui.painter()
                        .circle_stroke(c, 8.6, Stroke::new(1.8, Color32::WHITE));
                } else if resp.hovered() {
                    ui.painter().circle_stroke(
                        c,
                        8.6,
                        Stroke::new(1.2, Color32::from_rgb(160, 164, 174)),
                    );
                }
                ui.painter().circle_filled(c, 6.2, col);
                if rgb[0] < 50 && rgb[1] < 50 && rgb[2] < 50 {
                    ui.painter().circle_stroke(
                        c,
                        6.2,
                        Stroke::new(1.0, Color32::from_rgb(112, 116, 126)),
                    );
                }
                if resp.clicked() {
                    actions.push(UiAction::SetPenColor(rgb));
                }
            }

            island_vdivider(ui);

            for (i, &w) in PEN_WIDTHS.iter().enumerate() {
                let selected = (state.pen_width - w).abs() < 0.0005;
                let (r, resp) = ui.allocate_exact_size(Vec2::new(18.0, 24.0), Sense::click());
                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if selected {
                    ui.painter()
                        .rect_filled(r, CornerRadius::same(4), BG_ELEVATED);
                }
                let dot_r = match i {
                    0 => 2.2,
                    1 => 3.8,
                    _ => 5.5,
                };
                let dot_col = if selected {
                    Color32::WHITE
                } else if resp.hovered() {
                    Color32::from_rgb(215, 218, 224)
                } else {
                    TEXT_MUTED
                };
                ui.painter().circle_filled(r.center(), dot_r, dot_col);
                let tip = match i {
                    0 => "Thin stroke",
                    1 => "Medium stroke",
                    _ => "Thick stroke",
                };
                if resp.on_hover_text(tip).clicked() {
                    actions.push(UiAction::SetPenWidth(w));
                }
            }
        }

        // Undo & Clear appear for Pen, Highlighter, AND Eraser
        if show_stroke_actions {
            island_vdivider(ui);

            let has_strokes = state
                .strokes
                .get(&state.current_page)
                .map(|s| !s.is_empty())
                .unwrap_or(false);

            if island_icon_button(ui, IslandIcon::Undo, false, has_strokes, "Undo last stroke (Z)")
            {
                actions.push(UiAction::UndoStroke);
            }
            if island_icon_button(
                ui,
                IslandIcon::Clear,
                false,
                has_strokes,
                "Clear drawings on this slide (C)",
            ) {
                actions.push(UiAction::ClearStrokes);
            }
        }
    });
}

fn island_vdivider(ui: &mut Ui) {
    let (r, _) = ui.allocate_exact_size(Vec2::new(6.0, 20.0), Sense::hover());
    ui.painter().line_segment(
        [
            Pos2::new(r.center().x, r.top() + 1.0),
            Pos2::new(r.center().x, r.bottom() - 1.0),
        ],
        Stroke::new(1.0, BORDER_SUBTLE),
    );
}

fn island_icon_button(
    ui: &mut Ui,
    icon: IslandIcon,
    active: bool,
    enabled: bool,
    tooltip: &str,
) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }

    let painter = ui.painter();
    if active {
        painter.rect_filled(rect, CornerRadius::same(7), Color32::from_rgb(54, 42, 38));
        painter.rect_stroke(
            rect,
            CornerRadius::same(7),
            Stroke::new(1.0, ACCENT_CORAL),
            egui::StrokeKind::Inside,
        );
    } else if enabled && resp.hovered() {
        painter.rect_filled(rect, CornerRadius::same(7), BG_ELEVATED);
    }

    let col = if !enabled {
        Color32::from_rgb(72, 74, 82)
    } else if active {
        ACCENT_CORAL
    } else if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(198, 200, 208)
    };
    let s = Stroke::new(1.5, col);
    let c = rect.center();

    match icon {
        IslandIcon::Cursor => {
            let pts = vec![
                c + Vec2::new(-4.5, -6.5),
                c + Vec2::new(-4.5, 5.8),
                c + Vec2::new(-1.0, 2.5),
                c + Vec2::new(2.2, 6.8),
                c + Vec2::new(4.2, 5.5),
                c + Vec2::new(1.2, 1.4),
                c + Vec2::new(5.5, 1.0),
                c + Vec2::new(-4.5, -6.5),
            ];
            painter.add(egui::Shape::line(pts, Stroke::new(1.4, col)));
        }
        IslandIcon::Laser => {
            painter.circle_stroke(c, 6.5, Stroke::new(1.3, col));
            painter.circle_filled(c, 2.5, if active { ACCENT_CORAL } else { col });
        }
        IslandIcon::Pen => {
            // Classic pointed pencil silhouette (5-vertex polygon with sharp tip at bottom-left)
            let pencil = vec![
                c + Vec2::new(-6.8, 6.8),  // sharp graphite tip
                c + Vec2::new(-5.4, 2.2),  // tip shoulder left
                c + Vec2::new(2.8, -6.0),  // top-left of barrel
                c + Vec2::new(6.0, -2.8),  // top-right of barrel
                c + Vec2::new(-2.2, 5.4),  // tip shoulder right
            ];
            painter.add(egui::Shape::convex_polygon(pencil, Color32::TRANSPARENT, s));
            // Collar line near tip + ferrule line near top
            painter.line_segment(
                [c + Vec2::new(-5.1, 2.5), c + Vec2::new(-2.5, 5.1)],
                Stroke::new(1.2, col),
            );
            painter.line_segment(
                [c + Vec2::new(1.0, -4.2), c + Vec2::new(4.2, -1.0)],
                Stroke::new(1.2, col),
            );
        }
        IslandIcon::Marker => {
            // Unmistakable highlighter: thick glowing highlight band across bottom + upright chisel marker
            let hl_col = if active {
                Color32::from_rgba_unmultiplied(255, 204, 0, 165)
            } else {
                Color32::from_rgba_unmultiplied(255, 204, 0, 95)
            };
            let band = Rect::from_min_max(c + Vec2::new(-7.5, 4.0), c + Vec2::new(7.5, 8.0));
            painter.rect_filled(band, CornerRadius::same(1), hl_col);

            // Wide flat-bottom marker barrel standing slightly angled above the highlight band
            let barrel = vec![
                c + Vec2::new(-3.8, 0.5),
                c + Vec2::new(-1.5, -7.2),
                c + Vec2::new(5.2, -5.2),
                c + Vec2::new(2.8, 2.5),
            ];
            painter.add(egui::Shape::convex_polygon(barrel, Color32::TRANSPARENT, s));
            // Angled chisel nib touching the highlight band
            let nib = vec![
                c + Vec2::new(-3.4, 0.6),
                c + Vec2::new(1.2, 2.0),
                c + Vec2::new(-0.5, 5.2),
                c + Vec2::new(-4.5, 4.2),
            ];
            painter.add(egui::Shape::convex_polygon(nib, col, Stroke::NONE));
        }
        IslandIcon::Eraser => {
            // Classic two-tone beveled eraser: bottom-left rubber half SOLID filled, top-right sleeve hollow
            let upper = vec![
                c + Vec2::new(-2.0, -2.5),
                c + Vec2::new(2.0, -6.5),
                c + Vec2::new(7.0, -1.5),
                c + Vec2::new(3.0, 2.5),
            ];
            let lower = vec![
                c + Vec2::new(-6.5, 2.0),
                c + Vec2::new(-2.0, -2.5),
                c + Vec2::new(3.0, 2.5),
                c + Vec2::new(-1.5, 7.0),
            ];
            painter.add(egui::Shape::convex_polygon(lower, col, s));
            painter.add(egui::Shape::convex_polygon(upper, Color32::TRANSPARENT, s));
            // Small horizontal erase trail to the right
            painter.line_segment(
                [c + Vec2::new(0.5, 7.0), c + Vec2::new(7.0, 7.0)],
                Stroke::new(1.5, col),
            );
        }
        IslandIcon::Undo => {
            let mut pts = Vec::with_capacity(12);
            for i in 0..=10 {
                let a = -1.6 + (i as f32 / 10.0) * 3.1;
                pts.push(Pos2::new(
                    c.x + 1.0 + 5.2 * a.cos(),
                    c.y + 1.5 + 5.2 * a.sin(),
                ));
            }
            painter.add(egui::Shape::line(pts, s));
            let tip = Pos2::new(c.x - 5.5, c.y - 3.5);
            painter.line_segment([Pos2::new(c.x + 1.0, c.y - 3.5), tip], s);
            painter.line_segment([tip, tip + Vec2::new(3.2, -2.8)], s);
            painter.line_segment([tip, tip + Vec2::new(3.2, 2.8)], s);
        }
        IslandIcon::Clear => {
            painter.line_segment([c + Vec2::new(-6.0, -4.5), c + Vec2::new(6.0, -4.5)], s);
            painter.line_segment([c + Vec2::new(-2.2, -6.8), c + Vec2::new(2.2, -6.8)], s);
            let can = Rect::from_min_max(c + Vec2::new(-4.5, -4.0), c + Vec2::new(4.5, 6.5));
            painter.rect_stroke(can, CornerRadius::same(1), s, egui::StrokeKind::Inside);
            painter.line_segment(
                [c + Vec2::new(-1.6, -1.5), c + Vec2::new(-1.6, 4.0)],
                Stroke::new(1.1, col),
            );
            painter.line_segment(
                [c + Vec2::new(1.6, -1.5), c + Vec2::new(1.6, 4.0)],
                Stroke::new(1.1, col),
            );
        }
    }

    enabled && resp.on_hover_text(tooltip).clicked()
}

fn draw_main_workspace(
    ui: &mut Ui,
    state: &PresentationState,
    current_tex: Option<TextureId>,
    notes_tex: Option<TextureId>,
    video_textures: &HashMap<usize, TextureId>,
    actions: &mut Vec<UiAction>,
) {
    let avail = ui.available_rect_before_wrap();

    if !state.notes_layout.has_notes() {
        ui_temp_set(ui.ctx(), Id::new("beamplay_splitter_dragging"), false);
        draw_current_slide_column(ui, avail, state, current_tex, video_textures, actions);
        return;
    }

    // Notes ON: 2-column draggable split — Current Slide (left) | Full-height Speaker Notes (right)
    let divider_gap = 20.0;
    let usable_w = (avail.width() - divider_gap).max(1.0);

    let default_ratio = 0.50_f32;
    let ratio_id = Id::new("beamplay_notes_split_ratio");
    let mut left_ratio = ui_temp_get(ui.ctx(), ratio_id, default_ratio);

    let min_left = 340.0_f32.min(usable_w * 0.45);
    let min_right = 260.0_f32.min(usable_w * 0.45);
    let max_left = (usable_w - min_right).max(min_left);

    let left_w = (usable_w * left_ratio).clamp(min_left, max_left);
    let right_w = (usable_w - left_w).max(min_right);

    let left_rect = Rect::from_min_size(avail.min, Vec2::new(left_w, avail.height()));
    let divider_x = left_rect.right() + divider_gap * 0.5;
    let right_rect = Rect::from_min_size(
        Pos2::new(left_rect.right() + divider_gap, avail.top()),
        Vec2::new(right_w, avail.height()),
    );

    // Draggable vertical splitter (double-click resets to 50/50)
    let hit = Rect::from_min_max(
        Pos2::new(divider_x - 6.0, avail.top()),
        Pos2::new(divider_x + 6.0, avail.bottom()),
    );
    let resp = ui.interact(hit, Id::new("ppt_vsplitter"), Sense::click_and_drag());
    if resp.hovered() || resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    if resp.dragged() {
        let new_left = (left_w + resp.drag_delta().x).clamp(min_left, max_left);
        left_ratio = (new_left / usable_w).clamp(0.20, 0.80);
    }
    if resp.double_clicked() {
        left_ratio = default_ratio;
    }
    ui_temp_set(ui.ctx(), ratio_id, left_ratio);
    ui_temp_set(ui.ctx(), Id::new("beamplay_splitter_dragging"), resp.dragged());

    let line_col = if resp.dragged() {
        ACCENT_CORAL
    } else if resp.hovered() {
        Color32::from_rgb(120, 124, 136)
    } else {
        BORDER_SUBTLE
    };
    ui.painter().line_segment(
        [
            Pos2::new(divider_x, avail.top() + 2.0),
            Pos2::new(divider_x, avail.bottom()),
        ],
        Stroke::new(
            if resp.dragged() || resp.hovered() {
                2.0
            } else {
                1.0
            },
            line_col,
        ),
    );

    draw_current_slide_column(ui, left_rect, state, current_tex, video_textures, actions);
    draw_full_notes_column(ui, right_rect, state, notes_tex, actions);
}

fn draw_current_slide_column(
    ui: &mut Ui,
    rect: Rect,
    state: &PresentationState,
    current_tex: Option<TextureId>,
    video_textures: &HashMap<usize, TextureId>,
    actions: &mut Vec<UiAction>,
) {
    let header_h = 34.0;
    let header_gap = 6.0;
    let bottom_pad = 2.0;

    // Video controls live directly on top of each video on hover (PPT/Keynote style),
    // so the Current Slide gets 100% of the vertical space with zero wasted bottom bar!
    let reserved_chrome = header_h + header_gap + bottom_pad;
    let max_slide_h = (rect.height() - reserved_chrome).max(60.0);

    let (pw, ph) = state.current_page_size();
    let aspect = state.notes_layout.content_aspect(pw, ph);
    let slide_budget = Rect::from_min_size(
        Pos2::new(rect.left(), rect.top() + header_h + header_gap),
        Vec2::new(rect.width(), max_slide_h),
    );
    let fitted_size = fit_rect(slide_budget, aspect).size();

    let slide_left = rect.left() + (rect.width() - fitted_size.x) * 0.5;
    let slide_top = rect.top() + header_h + header_gap;
    let slide_container = Rect::from_min_size(Pos2::new(slide_left, slide_top), fitted_size);

    let controls_w = slide_container.width().max(360.0).min(rect.width());
    let controls_left = rect.left() + (rect.width() - controls_w) * 0.5;

    // 1. Balanced 3-part header above Current Slide:
    //    Left: Elapsed Timer  |  Center: `< Slide X of Y >`  |  Right: [All ▶ if >1 video] + Wall Clock
    let header_bar = Rect::from_min_size(
        Pos2::new(controls_left, rect.top()),
        Vec2::new(controls_w, header_h),
    );
    draw_timer_nav_clock_row(ui, header_bar, state, actions);

    // 2. Full-height Current Slide interactive surface (with in-video hover overlay bars)
    draw_slide_surface(
        ui,
        slide_container,
        state,
        state.current_page,
        current_tex,
        video_textures,
        true,
        false,
        actions,
    );
}

fn draw_timer_nav_clock_row(
    ui: &mut Ui,
    rect: Rect,
    state: &PresentationState,
    actions: &mut Vec<UiAction>,
) {
    // Left: Elapsed timer + pause/resume + reset
    let mut left_end_x = rect.left();
    let mut left_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    left_ui.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;

        ui.label(
            RichText::new(state.timer.formatted())
                .size(17.5)
                .monospace()
                .color(Color32::from_rgb(198, 200, 206)),
        );

        let (p_rect, p_resp) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), Sense::click());
        if p_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let pcol = if p_resp.hovered() {
            Color32::WHITE
        } else {
            Color32::from_rgb(205, 207, 214)
        };
        let pc = p_rect.center();
        if state.timer.is_running() {
            ui.painter().rect_filled(
                Rect::from_center_size(pc + Vec2::new(-3.2, 0.0), Vec2::new(2.8, 12.0)),
                1.0,
                pcol,
            );
            ui.painter().rect_filled(
                Rect::from_center_size(pc + Vec2::new(3.2, 0.0), Vec2::new(2.8, 12.0)),
                1.0,
                pcol,
            );
        } else {
            let tri = vec![
                pc + Vec2::new(-4.0, -6.0),
                pc + Vec2::new(-4.0, 6.0),
                pc + Vec2::new(5.5, 0.0),
            ];
            ui.painter()
                .add(egui::Shape::convex_polygon(tri, pcol, Stroke::NONE));
        }
        if p_resp.on_hover_text("Pause / resume timer (T)").clicked() {
            actions.push(UiAction::ToggleTimer);
        }

        let (r_rect, r_resp) = ui.allocate_exact_size(Vec2::new(22.0, 22.0), Sense::click());
        if r_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let rcol = if r_resp.hovered() {
            Color32::WHITE
        } else {
            Color32::from_rgb(205, 207, 214)
        };
        draw_reset_icon(ui.painter(), r_rect.center(), rcol);
        if r_resp.on_hover_text("Reset timer (R)").clicked() {
            actions.push(UiAction::ResetTimer);
        }

        left_end_x = ui.min_rect().right();
    });

    // Right: Current wall clock HH:MM (+ subtle `All ▶/⏸` pill when slide has >1 video)
    let mut right_start_x = rect.right();
    let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    right_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let clock = Local::now().format("%H:%M").to_string();
        ui.label(
            RichText::new(clock)
                .size(17.5)
                .monospace()
                .color(Color32::from_rgb(198, 200, 206)),
        );
        if state.current_videos().len() > 1 {
            ui.add_space(6.0);
            let playing = state.any_video_playing();
            let label = if playing { "⏸ All" } else { "▶ All" };
            let btn = egui::Button::new(
                RichText::new(label)
                    .size(11.0)
                    .color(if playing { Color32::WHITE } else { TEXT_PRIMARY }),
            )
            .fill(if playing { ACCENT_CORAL } else { BG_ELEVATED })
            .corner_radius(CornerRadius::same(5));
            let resp = ui.add(btn);
            if resp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp
                .on_hover_text("Play / Pause all videos on this slide simultaneously (Shift+V)")
                .clicked()
            {
                actions.push(UiAction::ToggleAllVideos);
            }
        }
        right_start_x = ui.min_rect().left();
    });

    // Center: Fixed-position `< Slide X of Y >` + slim coral progress bar
    let nav_w = 166.0;
    let avail_mid = (right_start_x - left_end_x - 12.0).max(0.0);
    if avail_mid >= nav_w {
        let ideal_left = rect.center().x - nav_w * 0.5;
        let min_left = left_end_x + 6.0;
        let max_left = (right_start_x - nav_w - 6.0).max(min_left);
        let nav_rect = Rect::from_min_size(
            Pos2::new(ideal_left.clamp(min_left, max_left), rect.top()),
            Vec2::new(nav_w, rect.height()),
        );
        draw_slide_nav_cluster(ui, nav_rect, state, actions);
    }
}

fn draw_slide_nav_cluster(
    ui: &mut Ui,
    rect: Rect,
    state: &PresentationState,
    actions: &mut Vec<UiAction>,
) {
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let can_prev = state.current_page > 0;
        let can_next = state.current_page + 1 < state.total_pages;

        if chevron_button(ui, false, can_prev, "Previous slide (←)") {
            actions.push(UiAction::PrevPage);
        }

        let counter_w = 102.0;
        let (c_rect, _) = ui.allocate_exact_size(Vec2::new(counter_w, 34.0), Sense::hover());
        let p = ui.painter();
        p.text(
            Pos2::new(c_rect.center().x, c_rect.top() + 11.0),
            Align2::CENTER_CENTER,
            format!("Slide {} of {}", state.current_page + 1, state.total_pages),
            FontId::proportional(13.0),
            Color32::from_rgb(198, 200, 206),
        );

        let bar_rect = Rect::from_min_size(
            Pos2::new(c_rect.left() + 4.0, c_rect.bottom() - 8.0),
            Vec2::new(c_rect.width() - 8.0, 4.5),
        );
        p.rect_filled(bar_rect, CornerRadius::same(2), Color32::from_rgb(56, 57, 62));
        let frac = if state.total_pages > 1 {
            (state.current_page + 1) as f32 / state.total_pages as f32
        } else {
            1.0
        };
        let fill_w = (bar_rect.width() * frac).max(6.0);
        let fill_rect = Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
        p.rect_filled(fill_rect, CornerRadius::same(2), ACCENT_CORAL);

        if chevron_button(ui, true, can_next, "Next slide (→)") {
            actions.push(UiAction::NextPage);
        }
    });
}

fn draw_full_notes_column(
    ui: &mut Ui,
    rect: Rect,
    state: &PresentationState,
    notes_tex: Option<TextureId>,
    actions: &mut Vec<UiAction>,
) {
    if state.notes_layout.notes_uv().is_none() {
        return;
    }

    let header_h = 34.0;
    let text_size_id = Id::new("beamplay_notes_font_size");
    let pdf_zoom_id = Id::new("beamplay_notes_zoom");
    let mut font_size: f32 = ui_temp_get(ui.ctx(), text_size_id, 21.0_f32);
    let mut pdf_zoom: f32 = ui_temp_get(ui.ctx(), pdf_zoom_id, 1.0_f32);

    // Top header aligned pixel-for-pixel with the Timer/Clock row on the left
    let header_rect = Rect::from_min_size(rect.min, Vec2::new(rect.width(), header_h));
    let mut hdr = ui.new_child(egui::UiBuilder::new().max_rect(header_rect));
    hdr.horizontal_centered(|ui| {
        ui.label(
            RichText::new("Speaker notes")
                .size(15.0)
                .color(Color32::from_rgb(168, 170, 178)),
        );

        ui.add_space(10.0);

        if segmented_mode_pill(
            ui,
            "Text",
            state.notes_view_mode == NotesViewMode::Text,
            "Reflowed dark teleprompter notes (E)",
        ) {
            actions.push(UiAction::SetNotesViewMode(NotesViewMode::Text));
        }
        if segmented_mode_pill(
            ui,
            "PDF",
            state.notes_view_mode == NotesViewMode::PdfPage,
            "Original Beamer notes PDF page (E)",
        ) {
            actions.push(UiAction::SetNotesViewMode(NotesViewMode::PdfPage));
        }

        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match state.notes_view_mode {
            NotesViewMode::Text => {
                if ui
                    .add(
                        egui::Button::new(RichText::new("A+").size(13.0).color(TEXT_PRIMARY))
                            .fill(Color32::TRANSPARENT),
                    )
                    .on_hover_text("Increase note font size")
                    .clicked()
                {
                    font_size = (font_size + 2.0).min(40.0);
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("A-").size(13.0).color(TEXT_PRIMARY))
                            .fill(Color32::TRANSPARENT),
                    )
                    .on_hover_text("Decrease note font size")
                    .clicked()
                {
                    font_size = (font_size - 2.0).max(13.0);
                }
                if (font_size - 21.0).abs() > 0.5
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Reset").size(11.0).color(TEXT_MUTED))
                                .fill(BG_ELEVATED),
                        )
                        .clicked()
                {
                    font_size = 21.0;
                }
            }
            NotesViewMode::PdfPage => {
                if ui
                    .add(
                        egui::Button::new(RichText::new("A+").size(12.5).color(TEXT_MUTED))
                            .fill(Color32::TRANSPARENT),
                    )
                    .on_hover_text("Zoom in notes PDF")
                    .clicked()
                {
                    pdf_zoom = (pdf_zoom + 0.25).min(2.5);
                }
                if ui
                    .add(
                        egui::Button::new(RichText::new("A-").size(12.5).color(TEXT_MUTED))
                            .fill(Color32::TRANSPARENT),
                    )
                    .on_hover_text("Zoom out notes PDF")
                    .clicked()
                {
                    pdf_zoom = (pdf_zoom - 0.25).max(1.0);
                }
                if (pdf_zoom - 1.0).abs() >= 0.01
                    && ui
                        .add(
                            egui::Button::new(RichText::new("Fit").size(11.5).color(TEXT_PRIMARY))
                                .fill(BG_ELEVATED),
                        )
                        .clicked()
                {
                    pdf_zoom = 1.0;
                }
            }
        });
    });

    ui_temp_set(ui.ctx(), text_size_id, font_size);
    ui_temp_set(ui.ctx(), pdf_zoom_id, pdf_zoom);

    let content_rect = Rect::from_min_max(
        Pos2::new(rect.left(), rect.top() + header_h + 6.0),
        Pos2::new(rect.right(), rect.bottom() - 6.0),
    );

    match state.notes_view_mode {
        NotesViewMode::Text => {
            ui.painter().line_segment(
                [
                    Pos2::new(rect.left(), rect.top() + header_h + 1.0),
                    Pos2::new(rect.right(), rect.top() + header_h + 1.0),
                ],
                Stroke::new(1.0, Color32::from_rgb(36, 37, 42)),
            );
            draw_teleprompter_notes(ui, content_rect, state, font_size);
        }
        NotesViewMode::PdfPage => {
            let (pw, ph) = state.current_page_size();
            let aspect = state.notes_layout.content_aspect(pw, ph);
            let ppp = ui.ctx().pixels_per_point();
            let full_uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));

            if (pdf_zoom - 1.0).abs() < 0.01 {
                let fit = fit_rect(content_rect, aspect);
                let aligned = snap_rect_to_pixels(
                    Rect::from_min_size(
                        Pos2::new(
                            content_rect.left() + (content_rect.width() - fit.width()) * 0.5,
                            content_rect.top(),
                        ),
                        fit.size(),
                    ),
                    ppp,
                );
                let desired_notes_w = (aligned.width() * ppp).round().clamp(320.0, 3840.0) as u32;
                ui_temp_set(ui.ctx(), Id::new("beamplay_desired_notes_phys_w"), desired_notes_w);
                let painter = ui.painter_at(content_rect);
                if let Some(tex) = notes_tex {
                    painter.image(tex, aligned, full_uv, Color32::WHITE);
                } else {
                    painter.rect_filled(aligned, 2.0, BG_PANEL);
                }
            } else {
                let base = fit_rect(content_rect, aspect).size();
                let sz = base * pdf_zoom;
                let desired_notes_w =
                    (((sz.x * ppp).ceil() as u32).div_ceil(64) * 64).clamp(320, 3840);
                ui_temp_set(ui.ctx(), Id::new("beamplay_desired_notes_phys_w"), desired_notes_w);
                let mut child = ui.new_child(egui::UiBuilder::new().max_rect(content_rect));
                egui::ScrollArea::both()
                    .id_salt("beamplay_notes_pdf_scroll")
                    .auto_shrink([false, false])
                    .show(&mut child, |ui| {
                        let (r, _) = ui.allocate_exact_size(sz, Sense::hover());
                        let r = snap_rect_to_pixels(r, ppp);
                        if let Some(tex) = notes_tex {
                            ui.painter().image(tex, r, full_uv, Color32::WHITE);
                        }
                    });
            }
        }
    }
}

fn segmented_mode_pill(ui: &mut Ui, label: &str, active: bool, tooltip: &str) -> bool {
    let btn = egui::Button::new(
        RichText::new(label)
            .size(11.0)
            .color(if active { Color32::WHITE } else { TEXT_MUTED }),
    )
    .fill(if active {
        Color32::from_rgb(54, 56, 64)
    } else {
        Color32::TRANSPARENT
    })
    .stroke(if active {
        Stroke::new(1.0, Color32::from_rgb(76, 80, 92))
    } else {
        Stroke::NONE
    })
    .corner_radius(CornerRadius::same(5));
    let resp = ui.add(btn);
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    resp.on_hover_text(tooltip).clicked()
}

fn draw_teleprompter_notes(ui: &mut Ui, rect: Rect, state: &PresentationState, font_size: f32) {
    let blocks = state
        .notes_text
        .get(&state.current_page)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);

    if blocks.is_empty() {
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            "No speaker notes on this slide",
            FontId::proportional(15.0),
            Color32::from_rgb(104, 108, 118),
        );
        return;
    }

    let padded = Rect::from_min_max(
        Pos2::new(rect.left() + 4.0, rect.top() + 8.0),
        Pos2::new(rect.right() - 4.0, rect.bottom()),
    );
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(padded));

    egui::ScrollArea::vertical()
        .id_salt(("beamplay_notes_text_scroll", state.current_page))
        .auto_shrink([false, false])
        .show(&mut child, |ui| {
            ui.spacing_mut().item_spacing.y = (font_size * 0.55).clamp(8.0, 18.0);
            let max_w = (ui.available_width() - 10.0).max(120.0);

            for block in blocks {
                match block {
                    NoteBlock::Paragraph(spans) => {
                        let job = build_note_layout_job(
                            spans,
                            font_size,
                            Color32::from_rgb(228, 230, 236),
                            max_w,
                        );
                        ui.add(egui::Label::new(job).wrap());
                    }
                    NoteBlock::Bullet { level, spans } => {
                        let indent = if *level == 0 { 0.0 } else { font_size * 1.25 };
                        let marker = if *level == 0 { "•" } else { "–" };
                        let marker_col = if *level == 0 {
                            ACCENT_CORAL
                        } else {
                            Color32::from_rgb(148, 152, 164)
                        };
                        let text_size = if *level == 0 {
                            font_size
                        } else {
                            (font_size * 0.92).max(13.0)
                        };
                        let text_col = if *level == 0 {
                            Color32::from_rgb(232, 234, 240)
                        } else {
                            Color32::from_rgb(194, 198, 208)
                        };

                        ui.horizontal_top(|ui| {
                            ui.add_space(indent);
                            ui.label(
                                RichText::new(marker)
                                    .size(text_size)
                                    .line_height(Some(text_size * 1.38))
                                    .strong()
                                    .color(marker_col),
                            );
                            ui.add_space(6.0);
                            let wrap_w = (max_w - indent - font_size * 1.2).max(100.0);
                            let job = build_note_layout_job(spans, text_size, text_col, wrap_w);
                            ui.add(egui::Label::new(job).wrap());
                        });
                    }
                    NoteBlock::Numbered { marker, spans } => {
                        ui.horizontal_top(|ui| {
                            ui.label(
                                RichText::new(marker)
                                    .size(font_size)
                                    .line_height(Some(font_size * 1.38))
                                    .monospace()
                                    .color(ACCENT_CORAL),
                            );
                            ui.add_space(6.0);
                            let wrap_w = (max_w - font_size * 1.9).max(100.0);
                            let job = build_note_layout_job(
                                spans,
                                font_size,
                                Color32::from_rgb(232, 234, 240),
                                wrap_w,
                            );
                            ui.add(egui::Label::new(job).wrap());
                        });
                    }
                }
            }

            ui.add_space(24.0);
        });
}

fn build_note_layout_job(
    spans: &[NoteSpan],
    font_size: f32,
    color: Color32,
    wrap_width: f32,
) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = wrap_width;

    let script_size = (font_size * 0.68).max(10.0);

    let family_for = |style: TextStyle| -> egui::FontFamily {
        match style {
            TextStyle::Regular => egui::FontFamily::Name(FONT_NOTES_REGULAR.into()),
            TextStyle::Italic => egui::FontFamily::Name(FONT_NOTES_ITALIC.into()),
            TextStyle::Bold => egui::FontFamily::Name(FONT_NOTES_BOLD.into()),
        }
    };

    for span in spans {
        let family = family_for(span.style);
        let fmt = match span.script {
            ScriptKind::Normal => egui::TextFormat {
                font_id: FontId::new(font_size, family),
                color,
                line_height: Some(font_size * 1.42),
                valign: Align::Center,
                ..Default::default()
            },
            ScriptKind::Superscript => egui::TextFormat {
                font_id: FontId::new(script_size, family),
                color,
                valign: Align::TOP,
                ..Default::default()
            },
            ScriptKind::Subscript => egui::TextFormat {
                font_id: FontId::new(script_size, family),
                color,
                valign: Align::BOTTOM,
                ..Default::default()
            },
        };
        job.append(&span.text, 0.0, fmt);
    }

    job
}

fn draw_reset_icon(painter: &egui::Painter, c: Pos2, col: Color32) {
    let r = 6.0;
    let mut pts = Vec::with_capacity(20);
    for i in 0..=16 {
        let a = -0.35 + (i as f32 / 16.0) * 4.85;
        pts.push(Pos2::new(c.x + r * a.cos(), c.y + r * a.sin()));
    }
    painter.add(egui::Shape::line(pts, Stroke::new(1.6, col)));
    let tip = Pos2::new(c.x + r * (-0.35_f32).cos(), c.y + r * (-0.35_f32).sin());
    painter.line_segment([tip, tip + Vec2::new(-3.8, -1.2)], Stroke::new(1.5, col));
    painter.line_segment([tip, tip + Vec2::new(0.4, -4.0)], Stroke::new(1.5, col));
}

fn chevron_button(ui: &mut Ui, right: bool, enabled: bool, tooltip: &str) -> bool {
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(26.0, 30.0), sense);
    if enabled && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter().rect_filled(rect, CornerRadius::same(6), BG_ELEVATED);
    }

    let col = if !enabled {
        Color32::from_rgb(72, 74, 80)
    } else if resp.hovered() {
        Color32::WHITE
    } else {
        Color32::from_rgb(205, 207, 214)
    };
    let c = rect.center();
    let dir = if right { 1.0 } else { -1.0 };
    let pts = vec![
        c + Vec2::new(-3.5 * dir, -7.5),
        c + Vec2::new(3.5 * dir, 0.0),
        c + Vec2::new(-3.5 * dir, 7.5),
    ];
    ui.painter()
        .add(egui::Shape::line(pts, Stroke::new(2.4, col)));

    enabled && resp.on_hover_text(tooltip).clicked()
}

fn draw_bottom_filmstrip(
    ui: &mut Ui,
    state: &PresentationState,
    thumbnails: &HashMap<usize, TextureId>,
    panel_height: f32,
    actions: &mut Vec<UiAction>,
) {
    let label_h = 20.0;
    let thumb_h = (panel_height - label_h - 22.0).max(40.0);
    let avail_w = ui.available_width();

    let film_state_id = Id::new("beamplay_filmstrip_anchor_state");
    let prev: Option<(usize, i32, i32)> = ui.ctx().data(|d| d.get_temp(film_state_id));
    let cur_key = (
        state.current_page,
        (thumb_h * 2.0).round() as i32,
        (avail_w * 0.5).round() as i32,
    );
    let should_reanchor = prev != Some(cur_key);
    if should_reanchor {
        ui.ctx().data_mut(|d| d.insert_temp(film_state_id, cur_key));
    }

    let (cur_pw, cur_ph) = state.current_page_size();
    let cur_aspect = state.notes_layout.content_aspect(cur_pw, cur_ph).clamp(0.8, 2.2);
    let est_thumb_w = (thumb_h * cur_aspect).max(56.0);
    record_desired_thumb_phys_width(ui.ctx(), est_thumb_w);

    // Keep current slide centered as close as possible to the left-side golden ratio (1 - 1/φ ≈ 38.2%),
    // clamped cleanly to [0, max_scroll] so start/end slides never leave empty void.
    const GOLDEN_LEFT_RATIO: f32 = 0.381_966;
    let item_gap = 12.0_f32;
    let mut cur_center_x = 0.0_f32;
    let mut total_content_w = 0.0_f32;
    for page in 0..state.total_pages {
        let (pw, ph) = state.page_size(page);
        let aspect = state.notes_layout.content_aspect(pw, ph).clamp(0.8, 2.2);
        let w = (thumb_h * aspect).max(56.0);
        if page == state.current_page {
            cur_center_x = total_content_w + w * 0.5;
        }
        total_content_w += w;
        if page + 1 < state.total_pages {
            total_content_w += item_gap;
        }
    }
    let max_scroll = (total_content_w - avail_w).max(0.0);
    let target_offset_x = (cur_center_x - avail_w * GOLDEN_LEFT_RATIO).clamp(0.0, max_scroll);

    let mut scroll = egui::ScrollArea::horizontal()
        .id_salt("ppt_filmstrip_scroll")
        .auto_shrink([false, false]);
    if should_reanchor {
        scroll = scroll.horizontal_scroll_offset(target_offset_x);
    }

    scroll.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = item_gap;

            for page in 0..state.total_pages {
                let (pw, ph) = state.page_size(page);
                let aspect = state.notes_layout.content_aspect(pw, ph).clamp(0.8, 2.2);
                let thumb_w = (thumb_h * aspect).max(56.0);
                let item_size = Vec2::new(thumb_w, thumb_h + label_h);

                let (rect, resp) = ui.allocate_exact_size(item_size, Sense::click());
                let is_current = page == state.current_page;

                if resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                    let thumb_rect = snap_rect_to_pixels(
                        Rect::from_min_size(rect.min, Vec2::new(thumb_w, thumb_h)),
                        ui.ctx().pixels_per_point(),
                    );
                    let painter = ui.painter();

                    if let Some(&tex) = thumbnails.get(&page) {
                        painter.image(
                            tex,
                            thumb_rect,
                            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        painter.rect_filled(thumb_rect, 2.0, BG_PANEL);
                    }

                    if is_current {
                        painter.rect_stroke(
                            thumb_rect,
                            CornerRadius::same(2),
                            Stroke::new(2.5, ACCENT_CORAL),
                            egui::StrokeKind::Outside,
                        );
                    } else if resp.hovered() {
                        painter.rect_stroke(
                            thumb_rect,
                            CornerRadius::same(2),
                            Stroke::new(1.5, Color32::from_rgb(115, 120, 132)),
                            egui::StrokeKind::Outside,
                        );
                    }

                    if state
                        .videos_by_page
                        .get(&page)
                        .map(|v| !v.is_empty())
                        .unwrap_or(false)
                    {
                        let badge = Rect::from_min_size(
                            Pos2::new(thumb_rect.right() - 20.0, thumb_rect.top() + 4.0),
                            Vec2::new(16.0, 14.0),
                        );
                        painter.rect_filled(
                            badge,
                            CornerRadius::same(3),
                            Color32::from_rgba_unmultiplied(12, 14, 18, 200),
                        );
                        painter.text(
                            badge.center() + Vec2::new(0.5, 0.0),
                            Align2::CENTER_CENTER,
                            "▶",
                            FontId::proportional(9.0),
                            Color32::WHITE,
                        );
                    }

                    painter.text(
                        Pos2::new(rect.left() + 2.0, rect.bottom() - 2.0),
                        Align2::LEFT_BOTTOM,
                        format!("{}", page + 1),
                        FontId::proportional(11.0),
                        if is_current {
                            ACCENT_CORAL
                        } else if resp.hovered() {
                            TEXT_PRIMARY
                        } else {
                            TEXT_MUTED
                        },
                    );

                    if resp.clicked() {
                        actions.push(UiAction::GotoPage(page));
                    }
                }
            });
        });
}

fn draw_overview_grid(
    ui: &mut Ui,
    state: &PresentationState,
    thumbnails: &HashMap<usize, TextureId>,
    actions: &mut Vec<UiAction>,
) {
    let grid_size: GridSize = ui_temp_get(ui.ctx(), Id::new("beamplay_grid_size"), GridSize::Medium);
    let (min_cols, max_cols) = grid_size.col_bounds();
    let gap = grid_size.gap();
    let avail = (ui.available_width() - 20.0).max(280.0);
    let cols = ((avail / grid_size.target_width()).floor() as usize).clamp(min_cols, max_cols);
    let thumb_w = ((avail - gap * (cols as f32 - 1.0)) / cols as f32).max(110.0);
    record_desired_thumb_phys_width(ui.ctx(), thumb_w);
    let label_h = 20.0;

    let scrolled_id = Id::new("beamplay_grid_scrolled");
    let already_scrolled: bool = ui_temp_get(ui.ctx(), scrolled_id, false);
    if !already_scrolled {
        ui_temp_set(ui.ctx(), scrolled_id, true);
    }

    egui::ScrollArea::vertical()
        .id_salt("slide_overview_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            egui::Frame::NONE
                .inner_margin(egui::Margin::symmetric(4, 6))
                .show(ui, |ui| {
                    egui::Grid::new("slide_overview_grid")
                        .spacing(Vec2::splat(gap))
                        .show(ui, |ui| {
                            for page in 0..state.total_pages {
                                let (pw, ph) = state.page_size(page);
                                let aspect =
                                    state.notes_layout.content_aspect(pw, ph).clamp(0.8, 2.2);
                                let thumb_h = (thumb_w / aspect).max(60.0);
                                let item_size = Vec2::new(thumb_w, thumb_h + label_h);

                                let (rect, resp) = ui.allocate_exact_size(item_size, Sense::click());
                                let is_current = page == state.current_page;

                                if is_current && !already_scrolled {
                                    resp.scroll_to_me(Some(Align::Center));
                                }
                                if resp.hovered() {
                                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                                }

                                let thumb_rect = snap_rect_to_pixels(
                                    Rect::from_min_size(rect.min, Vec2::new(thumb_w, thumb_h)),
                                    ui.ctx().pixels_per_point(),
                                );
                                let painter = ui.painter();

                                if let Some(&tex) = thumbnails.get(&page) {
                                    painter.image(
                                        tex,
                                        thumb_rect,
                                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                                        Color32::WHITE,
                                    );
                                } else {
                                    painter.rect_filled(thumb_rect, 2.0, BG_PANEL);
                                }

                                if is_current {
                                    painter.rect_stroke(
                                        thumb_rect,
                                        CornerRadius::same(2),
                                        Stroke::new(2.5, ACCENT_CORAL),
                                        egui::StrokeKind::Outside,
                                    );
                                } else if resp.hovered() {
                                    painter.rect_stroke(
                                        thumb_rect,
                                        CornerRadius::same(2),
                                        Stroke::new(1.6, Color32::from_rgb(125, 130, 144)),
                                        egui::StrokeKind::Outside,
                                    );
                                }

                                if state
                                    .videos_by_page
                                    .get(&page)
                                    .map(|v| !v.is_empty())
                                    .unwrap_or(false)
                                {
                                    let badge = Rect::from_min_size(
                                        Pos2::new(thumb_rect.right() - 22.0, thumb_rect.top() + 5.0),
                                        Vec2::new(17.0, 15.0),
                                    );
                                    painter.rect_filled(
                                        badge,
                                        CornerRadius::same(3),
                                        Color32::from_rgba_unmultiplied(12, 14, 18, 200),
                                    );
                                    painter.text(
                                        badge.center() + Vec2::new(0.5, 0.0),
                                        Align2::CENTER_CENTER,
                                        "▶",
                                        FontId::proportional(9.5),
                                        Color32::WHITE,
                                    );
                                }

                                painter.text(
                                    Pos2::new(rect.left() + 2.0, rect.bottom() - 2.0),
                                    Align2::LEFT_BOTTOM,
                                    format!("{}", page + 1),
                                    FontId::proportional(11.5),
                                    if is_current {
                                        ACCENT_CORAL
                                    } else if resp.hovered() {
                                        TEXT_PRIMARY
                                    } else {
                                        TEXT_MUTED
                                    },
                                );

                                if resp.clicked() {
                                    actions.push(UiAction::GotoPage(page));
                                    actions.push(UiAction::ToggleOverview);
                                }

                                if (page + 1) % cols == 0 {
                                    ui.end_row();
                                }
                            }
                        });
                });
        });
}

fn draw_help_overlay(ui: &mut Ui, actions: &mut Vec<UiAction>) {
    let screen = ui.clip_rect();

    // Dimmed backdrop in Middle layer blocks underlying slide hover/clicks and dismisses on click-outside
    egui::Area::new(Id::new("beamplay_help_scrim_area"))
        .order(egui::Order::Middle)
        .fixed_pos(screen.min)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            let (rect, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter()
                .rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(6, 7, 10, 195));
            if resp.clicked() {
                actions.push(UiAction::ToggleHelp);
            }
        });

    let nav_rows = [
        ("→ / ↓ / Space / PgDn", "Next slide"),
        ("← / ↑ / Backspace / PgUp", "Previous slide"),
        ("Home / End", "First / Last slide"),
        ("G / Tab", "Toggle full slide grid"),
    ];

    let view_rows = [
        ("N / E", "Notes layout / Text vs PDF notes"),
        ("F / S", "Fullscreen / Swap monitors"),
        ("B / W", "Blackout / Whiteout screen"),
        ("T / R", "Pause / Reset timer"),
    ];

    let media_rows = [
        ("V / Shift+V", "Play/Pause video / all videos"),
        ("[ / ]", "Seek video -5s / +5s"),
        ("- / =", "Video speed slower / faster"),
        ("M / O", "Mute / Loop video"),
    ];

    let annot_rows = [
        ("Drag text", "Highlight text (Shift: multiple)"),
        ("L / P / D / X", "Laser / Pen / Marker / Eraser"),
        ("Z / C", "Undo stroke / Clear drawings"),
        ("Esc / Q", "Cursor mode / Close / Quit"),
    ];

    let draw_column = |ui: &mut Ui,
                       grid_id: &str,
                       top_title: &str,
                       top_rows: &[(&str, &str)],
                       bot_title: &str,
                       bot_rows: &[(&str, &str)]| {
        egui::Grid::new(grid_id)
            .num_columns(2)
            .spacing(Vec2::new(14.0, 7.0))
            .show(ui, |ui| {
                ui.label(RichText::new(top_title).size(10.5).strong().color(TEXT_MUTED));
                ui.label("");
                ui.end_row();
                for &(k, desc) in top_rows {
                    ui.label(RichText::new(k).monospace().size(12.0).color(ACCENT_CORAL));
                    ui.label(RichText::new(desc).size(12.5).color(TEXT_PRIMARY));
                    ui.end_row();
                }

                // Subtle vertical break between the two groups in this column
                ui.add_space(8.0);
                ui.add_space(8.0);
                ui.end_row();

                ui.label(RichText::new(bot_title).size(10.5).strong().color(TEXT_MUTED));
                ui.label("");
                ui.end_row();
                for &(k, desc) in bot_rows {
                    ui.label(RichText::new(k).monospace().size(12.0).color(ACCENT_CORAL));
                    ui.label(RichText::new(desc).size(12.5).color(TEXT_PRIMARY));
                    ui.end_row();
                }
            });
    };

    let center_offset = screen.center() - ui.ctx().screen_rect().center();

    egui::Area::new(Id::new("beamplay_help_modal"))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, center_offset)
        .interactable(true)
        .show(ui.ctx(), |ui| {
            egui::Frame::NONE
                .fill(BG_PANEL)
                .stroke(Stroke::new(1.0, BORDER_SUBTLE))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(egui::Margin::same(22))
                .show(ui, |ui| {
                    ui.vertical(|ui| {
                        let header_top = ui.cursor().top();
                        ui.allocate_ui_with_layout(
                            Vec2::new(260.0, 24.0),
                            Layout::left_to_right(Align::Center),
                            |ui| {
                                ui.label(
                                    RichText::new("BeamPlay Shortcuts")
                                        .size(16.0)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                            },
                        );
                        ui.add_space(12.0);

                        // Balanced 2×2 four-group layout so all shortcuts are visible at a glance
                        let body_resp = ui.horizontal_top(|ui| {
                            let left_resp = ui.vertical(|ui| {
                                draw_column(
                                    ui,
                                    "help_grid_left",
                                    "NAVIGATION",
                                    &nav_rows,
                                    "VIEW",
                                    &view_rows,
                                );
                            });

                            ui.add_space(14.0);
                            let sep_h = left_resp.response.rect.height().max(200.0);
                            let (sep_rect, _) =
                                ui.allocate_exact_size(Vec2::new(1.0, sep_h), Sense::hover());
                            ui.painter().line_segment(
                                [sep_rect.center_top(), sep_rect.center_bottom()],
                                Stroke::new(1.0, BORDER_SUBTLE),
                            );
                            ui.add_space(14.0);

                            ui.vertical(|ui| {
                                draw_column(
                                    ui,
                                    "help_grid_right",
                                    "MEDIA",
                                    &media_rows,
                                    "ANNOTATIONS",
                                    &annot_rows,
                                );
                            });
                        });

                        // Crisp vector close button flush with the right edge of the 2-column body
                        let btn_rect = Rect::from_min_size(
                            Pos2::new(body_resp.response.rect.right() - 24.0, header_top),
                            Vec2::splat(24.0),
                        );
                        let resp =
                            ui.interact(btn_rect, Id::new("beamplay_help_close"), Sense::click());
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                        }
                        let bg = if resp.hovered() {
                            Color32::from_rgb(56, 58, 66)
                        } else {
                            BG_ELEVATED
                        };
                        let fg = if resp.hovered() {
                            Color32::WHITE
                        } else {
                            TEXT_MUTED
                        };
                        let p = ui.painter();
                        p.rect_filled(btn_rect, CornerRadius::same(6), bg);
                        let c = btn_rect.center();
                        let d = 4.5;
                        let st = Stroke::new(1.6, fg);
                        p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], st);
                        p.line_segment([c + Vec2::new(d, -d), c + Vec2::new(-d, d)], st);
                        if resp.clicked() {
                            actions.push(UiAction::ToggleHelp);
                        }
                    });
                });
        });
}

fn draw_toast(ui: &mut Ui, message: &str) {
    let screen = ui.max_rect();
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        message.to_string(),
        FontId::proportional(13.0),
        Color32::WHITE,
    );
    let pad = Vec2::new(16.0, 8.0);
    let box_size = galley.size() + pad * 2.0;
    let rect = Rect::from_center_size(
        Pos2::new(screen.center().x, screen.bottom() - 28.0),
        box_size,
    );
    painter.rect_filled(
        rect,
        CornerRadius::same(8),
        Color32::from_rgba_unmultiplied(30, 31, 36, 238),
    );
    painter.rect_stroke(
        rect,
        CornerRadius::same(8),
        Stroke::new(1.0, ACCENT_CORAL),
        egui::StrokeKind::Inside,
    );
    painter.galley(rect.min + pad, galley, Color32::WHITE);
}
