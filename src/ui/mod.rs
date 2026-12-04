pub mod audience;
pub mod highlight;
pub mod presenter;

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use egui::{Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, TextureId, Ui, Vec2};

use crate::state::{
    LinkTarget, NotesLayout, NotesViewMode, PenStroke, PointerTool, PresentationState,
    ScreenOverlay, VIDEO_SPEEDS,
};

pub const BG_CANVAS: Color32 = Color32::from_rgb(22, 22, 24);
pub const BG_TRAY: Color32 = Color32::from_rgb(15, 15, 17);
pub const BG_PANEL: Color32 = Color32::from_rgb(28, 28, 31);
pub const BG_ELEVATED: Color32 = Color32::from_rgb(38, 39, 43);
pub const BORDER_SUBTLE: Color32 = Color32::from_rgb(48, 49, 54);
pub const TEXT_PRIMARY: Color32 = Color32::from_rgb(235, 236, 240);
pub const TEXT_MUTED: Color32 = Color32::from_rgb(152, 154, 162);
pub const ACCENT_CORAL: Color32 = Color32::from_rgb(224, 92, 54);
pub const ACCENT_RED: Color32 = Color32::from_rgb(255, 69, 58);

#[derive(Debug, Clone)]
pub enum UiAction {
    Quit,
    NextPage,
    PrevPage,
    GotoPage(usize),
    OpenUri(String),
    ToggleOverview,
    ToggleHelp,
    CycleNotesLayout,
    SetNotesLayout(NotesLayout),
    SetNotesViewMode(NotesViewMode),
    ToggleBlackout,
    ToggleWhiteout,
    SetPointerTool(PointerTool),
    SetPenColor([u8; 3]),
    SetPenWidth(f32),
    UndoStroke,
    ClearStrokes,
    EraseAt([f32; 2]),
    StartTextSelection { anchor: usize, additive: bool },
    UpdateTextSelection { focus: usize },
    SelectTextRange { start: usize, end: usize, additive: bool },
    ClearTextSelection,
    ToggleTimer,
    ResetTimer,
    ToggleFullscreen,
    SwapMonitors,
    PlayOrToggleVideo(usize),
    ToggleFocusedVideoPause,
    ToggleAllVideos,
    SeekVideoAbsolute { index: usize, seconds: f64 },
    SeekFocusedVideoRelative(f64),
    ToggleVideoMute(usize),
    SetVideoVolume { index: usize, volume: f64 },
    SetVideoSpeed { index: usize, speed: f64 },
    StepFocusedVideoSpeed(isize),
    ToggleVideoLoop(usize),
    UpdateLaser(Option<[f32; 2]>),
    StartStroke([f32; 2]),
    AppendStroke([f32; 2]),
}

pub const FONT_NOTES_REGULAR: &str = "beamplay_notes_regular";
pub const FONT_NOTES_ITALIC: &str = "beamplay_notes_italic";
pub const FONT_NOTES_BOLD: &str = "beamplay_notes_bold";

pub fn apply_theme(ctx: &egui::Context, load_presenter_fonts: bool, include_cjk: bool) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_PANEL;
    visuals.panel_fill = BG_CANVAS;
    visuals.faint_bg_color = BG_PANEL;
    visuals.extreme_bg_color = Color32::from_rgb(9, 10, 13);
    visuals.widgets.noninteractive.bg_fill = BG_PANEL;
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0, BORDER_SUBTLE);
    visuals.widgets.inactive.bg_fill = BG_ELEVATED;
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0, TEXT_PRIMARY);
    visuals.widgets.inactive.corner_radius = CornerRadius::same(6);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(44, 51, 66);
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.hovered.corner_radius = CornerRadius::same(6);
    visuals.widgets.active.bg_fill = ACCENT_CORAL;
    visuals.widgets.active.fg_stroke = Stroke::new(1.0, Color32::WHITE);
    visuals.widgets.active.corner_radius = CornerRadius::same(6);
    visuals.selection.bg_fill = ACCENT_CORAL;
    visuals.window_corner_radius = CornerRadius::same(10);
    ctx.set_visuals(visuals);
    if load_presenter_fonts {
        configure_presenter_fonts(ctx, include_cjk);
    }
}

pub fn enable_cjk_fonts(ctx: &egui::Context) {
    configure_presenter_fonts(ctx, true);
}

pub fn text_needs_cjk_font(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x2E80..=0x9FFF
                | 0xAC00..=0xD7AF
                | 0xF900..=0xFAFF
                | 0xFE30..=0xFE4F
                | 0xFF00..=0xFFEF
                | 0x20000..=0x2FA1F
        )
    })
}

fn load_first_font(candidates: &[&str]) -> Option<Arc<egui::FontData>> {
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            return Some(Arc::new(egui::FontData::from_owned(bytes)));
        }
    }
    None
}

fn cached_latin_font() -> Option<Arc<egui::FontData>> {
    static FONT: OnceLock<Option<Arc<egui::FontData>>> = OnceLock::new();
    FONT.get_or_init(|| {
        let candidates: &[&str] = &[
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/SFNS.ttf",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            #[cfg(target_os = "windows")]
            "C:\\Windows\\Fonts\\segoeui.ttf",
        ];
        load_first_font(candidates)
    })
    .clone()
}

fn cached_math_font() -> Option<Arc<egui::FontData>> {
    static FONT: OnceLock<Option<Arc<egui::FontData>>> = OnceLock::new();
    FONT.get_or_init(|| {
        let candidates: &[&str] = &[
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/Supplemental/STIXTwoMath.otf",
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/Supplemental/STIXGeneral.otf",
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/Apple Symbols.ttf",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            #[cfg(target_os = "windows")]
            "C:\\Windows\\Fonts\\cambria.ttc",
        ];
        load_first_font(candidates)
    })
    .clone()
}

fn cached_cjk_font() -> Option<Arc<egui::FontData>> {
    static FONT: OnceLock<Option<Arc<egui::FontData>>> = OnceLock::new();
    FONT.get_or_init(|| {
        let candidates: &[&str] = &[
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/Hiragino Sans GB.ttc",
            #[cfg(target_os = "macos")]
            "/System/Library/Fonts/STHeiti Medium.ttc",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            #[cfg(target_os = "linux")]
            "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
            #[cfg(target_os = "windows")]
            "C:\\Windows\\Fonts\\msyh.ttc",
        ];
        load_first_font(candidates)
    })
    .clone()
}

fn configure_presenter_fonts(ctx: &egui::Context, include_cjk: bool) {
    let mut fonts = egui::FontDefinitions::default();

    // Crisp native sans-serif (macOS SF Pro / Linux / Windows)
    if let Some(data) = cached_latin_font() {
        fonts.font_data.insert("sys_latin".to_owned(), data);
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "sys_latin".to_owned());
    }

    // Publication-grade math symbols (⊤, ‖, ℝ, σ, λ, Δ, ≤, →, ≈) before CJK fallback
    if let Some(data) = cached_math_font() {
        fonts.font_data.insert("sys_math".to_owned(), data);
        let prop = fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default();
        let insert_idx = if prop.first().map(|s| s == "sys_latin").unwrap_or(false) {
            1
        } else {
            0
        };
        prop.insert(insert_idx, "sys_math".to_owned());
    }

    // Lazy-load large CJK fallback (~22 MB on macOS) only when CJK characters are present
    if include_cjk {
        if let Some(data) = cached_cjk_font() {
            fonts.font_data.insert("sys_cjk".to_owned(), data);
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("sys_cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("sys_cjk".to_owned());
        }
    }

    // Register dedicated Beamer CMU Sans + Computer Modern Math families for Speaker Notes
    register_beamer_cmu_families(&mut fonts);

    ctx.set_fonts(fonts);
}

fn register_beamer_cmu_families(fonts: &mut egui::FontDefinitions) {
    // Embedded open-source Beamer CMU Sans + NewCMSansMath fonts (~1.5 MB total),
    // so Speaker Notes look identical even on machines without TeX Live installed.
    fonts.font_data.insert(
        "cmu_sans_reg".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/cmunss.otf"
        ))),
    );
    fonts.font_data.insert(
        "cmu_sans_ital".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/cmunsi.otf"
        ))),
    );
    fonts.font_data.insert(
        "cmu_sans_bold".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/cmunsx.otf"
        ))),
    );
    fonts.font_data.insert(
        "cmu_math".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
            "../../assets/fonts/NewCMSansMath-Regular.otf"
        ))),
    );

    let prop_fallbacks: Vec<String> = fonts
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();

    let build_chain = |primary: &str, secondary: Option<&str>| -> Vec<String> {
        let mut chain = vec![primary.to_owned()];
        if let Some(s) = secondary {
            chain.push(s.to_owned());
        }
        chain.push("cmu_math".to_owned());
        for f in &prop_fallbacks {
            if !chain.contains(f) {
                chain.push(f.clone());
            }
        }
        chain
    };

    fonts.families.insert(
        egui::FontFamily::Name(FONT_NOTES_REGULAR.into()),
        build_chain("cmu_sans_reg", None),
    );
    fonts.families.insert(
        egui::FontFamily::Name(FONT_NOTES_ITALIC.into()),
        build_chain("cmu_sans_ital", Some("cmu_sans_reg")),
    );
    fonts.families.insert(
        egui::FontFamily::Name(FONT_NOTES_BOLD.into()),
        build_chain("cmu_sans_bold", Some("cmu_sans_reg")),
    );
}

/// Fit a rectangle with the given aspect ratio (`width / height`) centered inside `container`.
pub fn fit_rect(container: Rect, aspect: f32) -> Rect {
    let cw = container.width().max(1.0);
    let ch = container.height().max(1.0);
    let aspect = aspect.max(0.1);
    let (w, h) = if cw / ch > aspect {
        (ch * aspect, ch)
    } else {
        (cw, cw / aspect)
    };
    Rect::from_center_size(container.center(), Vec2::new(w, h))
}

/// Snap a logical rectangle's origin and size to exact physical display pixels so 1:1 textures
/// sample without sub-pixel bilinear blur.
pub fn snap_rect_to_pixels(rect: Rect, pixels_per_point: f32) -> Rect {
    let ppp = pixels_per_point.max(1.0);
    let min_x = (rect.left() * ppp).round() / ppp;
    let min_y = (rect.top() * ppp).round() / ppp;
    let w = (rect.width() * ppp).round().max(1.0) / ppp;
    let h = (rect.height() * ppp).round().max(1.0) / ppp;
    Rect::from_min_size(Pos2::new(min_x, min_y), Vec2::new(w, h))
}

pub fn sub_rect(parent: Rect, norm: [f32; 4]) -> Rect {
    let min = Pos2::new(
        parent.left() + parent.width() * norm[0],
        parent.top() + parent.height() * norm[1],
    );
    let max = Pos2::new(
        parent.left() + parent.width() * norm[2],
        parent.top() + parent.height() * norm[3],
    );
    Rect::from_min_max(min, max)
}

pub fn format_time(secs: f64) -> String {
    let total = secs.max(0.0).round() as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

/// Render a slide (PDF content texture + synced video overlay + pen strokes + laser pointer)
/// inside `container`. If `interactive` is true, captures clicks on videos, laser hover, and pen drawing.
#[allow(clippy::too_many_arguments)]
pub fn draw_slide_surface(
    ui: &mut Ui,
    container: Rect,
    state: &PresentationState,
    page: usize,
    slide_tex: Option<TextureId>,
    video_textures: &HashMap<usize, TextureId>,
    interactive: bool,
    is_audience: bool,
    actions: &mut Vec<UiAction>,
) -> Rect {
    let (pw, ph) = state.page_size(page);
    let aspect = state.notes_layout.content_aspect(pw, ph);
    let ppp = ui.ctx().pixels_per_point();
    let slide_rect = snap_rect_to_pixels(fit_rect(container, aspect), ppp);
    let desired_phys_w = (slide_rect.width() * ppp).round().clamp(64.0, 3840.0) as u32;
    ui.ctx().data_mut(|d| {
        d.insert_temp(egui::Id::new("beamplay_desired_slide_phys_w"), desired_phys_w);
    });
    let painter = ui.painter_at(container);

    // Subtle matte backdrop & frame
    if !is_audience {
        painter.rect_filled(slide_rect.expand(1.0), 4.0, BORDER_SUBTLE);
    }

    let full_uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    if let Some(tex_id) = slide_tex {
        painter.image(tex_id, slide_rect, full_uv, Color32::WHITE);
    } else {
        painter.rect_filled(slide_rect, 2.0, Color32::from_rgb(28, 31, 38));
        painter.text(
            slide_rect.center(),
            egui::Align2::CENTER_CENTER,
            "Rendering slide...",
            egui::FontId::proportional(14.0),
            TEXT_MUTED,
        );
    }

    // Selected PDF text highlights — background-only Multiply/Screen shader so foreground text
    // stays crisp (black stays pure black on light slides; white stays pure white on dark headers).
    // Because the slide texture is already cropped to slide content, UV space is [0..1] x [0..1].
    if page == state.current_page && !state.text_selections.is_empty() {
        if let (Some(_), Some(layout)) = (slide_tex, state.page_text_layouts.get(&page)) {
            let content_uv = [0.0, 0.0, 1.0, 1.0];
            let sw = slide_rect.width().max(1.0);
            let sh = slide_rect.height().max(1.0);

            let mut rects = Vec::new();
            for &sel in &state.text_selections {
                for norm_r in layout.merged_rects(sel, state.notes_layout) {
                    let sr = sub_rect(slide_rect, norm_r)
                        .expand2(Vec2::new(0.0, 0.5))
                        .intersect(slide_rect);
                    if !sr.is_positive() {
                        continue;
                    }
                    let u0 = (sr.left() - slide_rect.left()) / sw;
                    let v0 = (sr.top() - slide_rect.top()) / sh;
                    let u1 = (sr.right() - slide_rect.left()) / sw;
                    let v1 = (sr.bottom() - slide_rect.top()) / sh;
                    rects.push(highlight::HighlightRect {
                        screen_rect: sr,
                        uv_rect: [u0, v0, u1, v1],
                    });
                }
            }
            if !rects.is_empty() {
                painter.add(highlight::make_paint_callback(
                    slide_rect,
                    page,
                    content_uv,
                    rects,
                ));
            }
        }
    }

    // Embedded video regions (supports simultaneous multi-video playback!)
    let videos = state
        .videos_by_page
        .get(&page)
        .map(|v| v.as_slice())
        .unwrap_or(&[]);

    let pointer_pos = ui.input(|i| i.pointer.hover_pos());
    let mut video_rects: Vec<(usize, Rect)> = Vec::new();
    let mut overlay_control_bars: Vec<(usize, Rect, Rect)> = Vec::new();

    for (idx, vid) in videos.iter().enumerate() {
        let Some(content_norm) = state.notes_layout.map_rect_to_content(vid.page_rect) else {
            continue;
        };
        let vrect = sub_rect(slide_rect, content_norm);
        video_rects.push((idx, vrect));

        let slot_status = if page == state.current_page {
            state.video_slots.get(&idx)
        } else {
            None
        };
        let is_loaded = slot_status.map(|s| s.loaded).unwrap_or(false);
        let is_playing = slot_status.map(|s| s.loaded && !s.paused).unwrap_or(false);

        if is_loaded {
            if let Some(&vtex) = video_textures.get(&idx) {
                painter.rect_filled(vrect, 0.0, Color32::BLACK);
                painter.image(
                    vtex,
                    vrect,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }

        // Presenter-only video affordance & hover overlay bar (Audience stays 100% clean!)
        if !is_audience {
            let hovered = pointer_pos.map(|p| vrect.contains(p)).unwrap_or(false);
            let focused = state.focused_video == Some(idx);
            let border_color = if is_playing {
                Color32::from_rgba_unmultiplied(224, 92, 54, if hovered { 230 } else { 150 })
            } else if hovered || focused {
                Color32::from_rgba_unmultiplied(79, 140, 255, 215)
            } else {
                Color32::from_rgba_unmultiplied(79, 140, 255, 95)
            };
            painter.rect_stroke(
                vrect,
                2.0,
                Stroke::new(if hovered || is_playing { 1.6 } else { 1.0 }, border_color),
                egui::StrokeKind::Inside,
            );

            // Compute in-video hover overlay control bar geometry when in Cursor mode
            let bar_h = 28.0_f32.min((vrect.height() * 0.34).max(22.0));
            let bar_inset = 4.0;
            let bar_w = (vrect.width() - bar_inset * 2.0).max(80.0);
            let bar_left = vrect.center().x - bar_w * 0.5;
            let bar_rect = Rect::from_min_size(
                Pos2::new(bar_left, (vrect.bottom() - bar_h - bar_inset).max(vrect.top())),
                Vec2::new(bar_w, bar_h),
            );

            let drag_id = ui.id().with(("vid_scrub", page, idx));
            let vol_drag_id = ui.id().with(("vid_vol", page, idx));
            let speed_menu_id = egui::Id::new("beamplay_open_speed_menu");
            let open_menu: Option<(usize, usize)> = ui.ctx().data(|d| d.get_temp(speed_menu_id));
            let is_menu_open = open_menu == Some((page, idx));
            let is_dragging_ctrl =
                ui.ctx().is_being_dragged(drag_id) || ui.ctx().is_being_dragged(vol_drag_id);
            let show_bar = interactive
                && state.pointer_tool == PointerTool::None
                && (hovered || is_dragging_ctrl || is_menu_open);

            if show_bar {
                overlay_control_bars.push((idx, vrect, bar_rect));
            }

            // Center translucent Play badge when video is paused or not yet started
            let over_bar = show_bar && pointer_pos.map(|p| bar_rect.contains(p)).unwrap_or(false);
            if !is_playing && !over_bar && !is_menu_open {
                let badge_r = (vrect.height() * 0.16).clamp(13.0, 24.0);
                let center_y = if show_bar {
                    (vrect.top() + bar_rect.top()) * 0.5
                } else {
                    vrect.center().y
                };
                let badge_c = Pos2::new(vrect.center().x, center_y);
                painter.circle_filled(
                    badge_c,
                    badge_r,
                    Color32::from_rgba_unmultiplied(12, 14, 18, if hovered { 210 } else { 165 }),
                );
                painter.text(
                    badge_c + Vec2::new(1.5, 0.0),
                    egui::Align2::CENTER_CENTER,
                    "▶",
                    egui::FontId::proportional(badge_r * 0.88),
                    Color32::WHITE,
                );
            }
        }
    }

    // Close stale speed menu if page changed or pointer tool switched away from Cursor
    let speed_menu_id = egui::Id::new("beamplay_open_speed_menu");
    if let Some((mp, _)) = ui.ctx().data(|d| d.get_temp::<(usize, usize)>(speed_menu_id)) {
        if mp != state.current_page || state.pointer_tool != PointerTool::None {
            ui.ctx().data_mut(|d| d.remove_temp::<(usize, usize)>(speed_menu_id));
        }
    }

    // Draw Presenter-only in-video hover overlay bars FIRST so slider/button/popup clicks take priority
    // over the underlying slide surface!
    let mut pointer_in_overlay_bar = false;
    for (idx, _vrect, bar_rect) in &overlay_control_bars {
        if pointer_pos.map(|p| bar_rect.contains(p)).unwrap_or(false) {
            pointer_in_overlay_bar = true;
        }
        if draw_in_video_overlay_bar(ui, *bar_rect, page, *idx, state, actions) {
            pointer_in_overlay_bar = true;
        }
    }

    // Unified Cursor-mode interaction: click videos/links, double-click word, drag-select & highlight text
    let top_menu_blocking: bool = ui
        .ctx()
        .data(|d| d.get_temp(egui::Id::new("beamplay_top_menu_blocking")).unwrap_or(false));
    if interactive
        && state.pointer_tool == PointerTool::None
        && !pointer_in_overlay_bar
        && !top_menu_blocking
    {
        let links = state
            .links_by_page
            .get(&page)
            .map(|v| v.as_slice())
            .unwrap_or(&[]);
        let link_rects: Vec<(usize, Rect)> = links
            .iter()
            .enumerate()
            .filter_map(|(idx, l)| {
                state
                    .notes_layout
                    .map_rect_to_content(l.page_rect)
                    .map(|n| (idx, sub_rect(slide_rect, n)))
            })
            .collect();

        let resp = ui.interact(
            slide_rect,
            ui.id().with(("slide_cursor", page)),
            Sense::click_and_drag(),
        );
        let to_norm = |p: Pos2| -> [f32; 2] {
            [
                ((p.x - slide_rect.left()) / slide_rect.width()).clamp(0.0, 1.0),
                ((p.y - slide_rect.top()) / slide_rect.height()).clamp(0.0, 1.0),
            ]
        };

        let hit_video = |p: Pos2| video_rects.iter().find(|(_, r)| r.contains(p)).map(|(i, _)| *i);
        let hit_link = |p: Pos2| link_rects.iter().find(|(_, r)| r.contains(p)).copied();
        let text_layout = state.page_text_layouts.get(&page);
        let shift_held = ui.input(|i| i.modifiers.shift);

        // Hover cursor & link highlight/tooltip
        let mut hover_tip: Option<String> = None;
        if let Some(pos) = resp.hover_pos() {
            if slide_rect.contains(pos) {
                if hit_video(pos).is_some() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                } else if let Some((lidx, lrect)) = hit_link(pos) {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    if !is_audience {
                        painter.rect_filled(
                            lrect,
                            2.0,
                            Color32::from_rgba_unmultiplied(79, 140, 255, 38),
                        );
                        hover_tip = Some(match &links[lidx].target {
                            LinkTarget::Page(p) => format!("Go to slide {}", p + 1),
                            LinkTarget::Uri(u) => u.clone(),
                        });
                    }
                } else if text_layout
                    .and_then(|tl| tl.hit_test(to_norm(pos), state.notes_layout))
                    .is_some()
                {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
                }
            }
        }

        // Drag to select & highlight slide text live on both Presenter and Audience screens
        if resp.drag_started() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(anchor) =
                    text_layout.and_then(|tl| tl.nearest_char(to_norm(pos), state.notes_layout))
                {
                    actions.push(UiAction::StartTextSelection {
                        anchor,
                        additive: shift_held,
                    });
                }
            }
        } else if resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(focus) =
                    text_layout.and_then(|tl| tl.nearest_char(to_norm(pos), state.notes_layout))
                {
                    actions.push(UiAction::UpdateTextSelection { focus });
                }
            }
        } else if resp.double_clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if hit_video(pos).is_none() && hit_link(pos).is_none() {
                    if let Some(tl) = text_layout {
                        if let Some(idx) = tl.hit_test(to_norm(pos), state.notes_layout) {
                            let (start, end) = tl.word_bounds(idx);
                            actions.push(UiAction::SelectTextRange {
                                start,
                                end,
                                additive: shift_held,
                            });
                        }
                    }
                }
            }
        } else if resp.clicked() {
            if let Some(pos) = resp.interact_pointer_pos() {
                if let Some(vidx) = hit_video(pos) {
                    actions.push(UiAction::PlayOrToggleVideo(vidx));
                } else if let Some((lidx, _)) = hit_link(pos) {
                    match &links[lidx].target {
                        LinkTarget::Page(p) => actions.push(UiAction::GotoPage(*p)),
                        LinkTarget::Uri(u) => actions.push(UiAction::OpenUri(u.clone())),
                    }
                } else if !state.text_selections.is_empty() {
                    actions.push(UiAction::ClearTextSelection);
                }
            }
        }

        if let Some(tip) = hover_tip {
            resp.on_hover_text(tip);
        }
    }

    // Pen strokes
    if let Some(strokes) = state.strokes.get(&page) {
        draw_strokes(&painter, slide_rect, strokes);
    }

    // Laser pointer dot (Audience always draws from synced state; Presenter draws identically
    // directly at live hover_pos below for zero lag, falling back to synced state if not hovering).
    let presenter_live_laser = !is_audience
        && interactive
        && state.pointer_tool == PointerTool::Laser
        && pointer_pos.map(|p| slide_rect.contains(p)).unwrap_or(false);
    if page == state.current_page && !presenter_live_laser {
        if let Some(norm) = state.laser_pos {
            let center = Pos2::new(
                slide_rect.left() + slide_rect.width() * norm[0],
                slide_rect.top() + slide_rect.height() * norm[1],
            );
            draw_laser_dot(&painter, center, slide_rect);
        }
    }

    // Interactive laser / pen / highlighter / eraser capture over slide surface
    if interactive && state.pointer_tool != PointerTool::None {
        let resp = ui.interact(
            slide_rect,
            ui.id().with(("slide_pointer", page)),
            Sense::click_and_drag(),
        );
        let to_norm = |p: Pos2| -> [f32; 2] {
            [
                ((p.x - slide_rect.left()) / slide_rect.width()).clamp(0.0, 1.0),
                ((p.y - slide_rect.top()) / slide_rect.height()).clamp(0.0, 1.0),
            ]
        };

        // Custom tool-specific cursor inside the slide area (hide generic OS crosshair)
        if let Some(pos) = resp.hover_pos() {
            if slide_rect.contains(pos) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                if !is_audience {
                    let fg = ui.ctx().layer_painter(egui::LayerId::new(
                        egui::Order::Foreground,
                        egui::Id::new("beamplay_tool_cursor"),
                    ));
                    draw_tool_cursor(&fg, pos, slide_rect, state);
                }
            }
        }

        match state.pointer_tool {
            PointerTool::Laser => {
                if let Some(pos) = resp.hover_pos() {
                    actions.push(UiAction::UpdateLaser(Some(to_norm(pos))));
                } else if state.laser_pos.is_some() {
                    actions.push(UiAction::UpdateLaser(None));
                }
            }
            PointerTool::Pen | PointerTool::Highlighter => {
                if resp.drag_started() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        actions.push(UiAction::StartStroke(to_norm(pos)));
                    }
                } else if resp.dragged() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        actions.push(UiAction::AppendStroke(to_norm(pos)));
                    }
                } else if resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        actions.push(UiAction::StartStroke(to_norm(pos)));
                    }
                }
            }
            PointerTool::Eraser => {
                if resp.dragged() || resp.clicked() {
                    if let Some(pos) = resp.interact_pointer_pos() {
                        actions.push(UiAction::EraseAt(to_norm(pos)));
                    }
                }
            }
            PointerTool::None => {}
        }
    }

    // Blackout / Whiteout overlay
    if page == state.current_page {
        match state.overlay {
            ScreenOverlay::None => {}
            ScreenOverlay::Black => {
                if is_audience {
                    painter.rect_filled(container, 0.0, Color32::BLACK);
                } else {
                    painter.rect_filled(
                        slide_rect,
                        0.0,
                        Color32::from_rgba_unmultiplied(0, 0, 0, 170),
                    );
                    painter.text(
                        slide_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "BLACKOUT  (B)",
                        egui::FontId::proportional(18.0),
                        Color32::WHITE,
                    );
                }
            }
            ScreenOverlay::White => {
                if is_audience {
                    painter.rect_filled(container, 0.0, Color32::WHITE);
                } else {
                    painter.rect_filled(
                        slide_rect,
                        0.0,
                        Color32::from_rgba_unmultiplied(255, 255, 255, 190),
                    );
                    painter.text(
                        slide_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        "WHITEOUT  (W)",
                        egui::FontId::proportional(18.0),
                        Color32::from_rgb(20, 20, 24),
                    );
                }
            }
        }
    }

    slide_rect
}

/// Returns `true` if the pointer is interacting with an open popover menu from this bar.
fn draw_in_video_overlay_bar(
    ui: &mut Ui,
    bar_rect: Rect,
    page: usize,
    idx: usize,
    state: &PresentationState,
    actions: &mut Vec<UiAction>,
) -> bool {
    // Translucent dark glass capsule anchored inside the bottom of the video (Presenter only)
    let painter = ui.painter();
    painter.rect_filled(
        bar_rect,
        CornerRadius::same(6),
        Color32::from_rgba_unmultiplied(14, 15, 19, 222),
    );
    painter.rect_stroke(
        bar_rect,
        CornerRadius::same(6),
        Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 255, 255, 28)),
        egui::StrokeKind::Inside,
    );

    let slot = state.video_slots.get(&idx);
    let is_loaded = slot.map(|s| s.loaded).unwrap_or(false);
    let is_playing = slot.map(|s| s.loaded && !s.paused).unwrap_or(false);
    let pos = slot.map(|s| s.position).unwrap_or(0.0);
    let dur = slot.map(|s| s.duration).unwrap_or(0.0);
    let looping = slot
        .map(|s| s.looping)
        .or_else(|| state.current_videos().get(idx).map(|v| v.loop_video))
        .unwrap_or(false);
    let muted = slot.map(|s| s.muted).unwrap_or(true);
    let volume = slot.map(|s| s.volume).unwrap_or(80.0);
    let speed = slot.map(|s| s.speed).unwrap_or(1.0);

    let bar_w = bar_rect.width();
    let show_time = bar_w >= 320.0;
    let show_vol_slider = bar_w >= 310.0;
    let show_loop = bar_w >= 210.0;
    let show_speed = bar_w >= 150.0;

    let inner = bar_rect.shrink2(Vec2::new(6.0, 2.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(inner));

    let mut speed_btn_rect: Option<Rect> = None;
    let speed_menu_id = egui::Id::new("beamplay_open_speed_menu");
    let mut open_menu: Option<(usize, usize)> = ui.ctx().data(|d| d.get_temp(speed_menu_id));
    let mut is_menu_open = open_menu == Some((page, idx));

    child.horizontal_centered(|ui| {
        ui.spacing_mut().item_spacing.x = 5.0;

        // Play / Pause button
        let play_icon = if is_playing { "⏸" } else { "▶" };
        let play_btn = egui::Button::new(RichText::new(play_icon).size(11.5).color(Color32::WHITE))
            .fill(ACCENT_CORAL)
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(24.0, 20.0));
        let resp = ui.add(play_btn);
        if resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if resp.on_hover_text("Play / Pause (V)").clicked() {
            actions.push(UiAction::PlayOrToggleVideo(idx));
        }

        if show_time {
            ui.label(
                RichText::new(format!("{}/{}", format_time(pos), format_time(dur)))
                    .size(10.5)
                    .monospace()
                    .color(Color32::from_rgb(205, 208, 216)),
            );
        }

        // Compute exact right-side controls width so scrub slider fills remaining middle cleanly
        let mut right_reserve = 28.0; // speaker mute button
        if show_vol_slider {
            right_reserve += 48.0;
        }
        if show_loop {
            right_reserve += 27.0;
        }
        if show_speed {
            right_reserve += 37.0;
        }
        let slider_w = (ui.available_width() - right_reserve).max(32.0);
        let mut scrub = pos;
        let max_val = dur.max(0.1);

        let scrub_id = ui.id().with(("vid_scrub", page, idx));
        let (srect, _) = ui.allocate_exact_size(Vec2::new(slider_w, 18.0), Sense::hover());
        let sresp = ui.interact(srect, scrub_id, Sense::click_and_drag());
        if sresp.hovered() || sresp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if (sresp.clicked() || sresp.dragged()) && is_loaded {
            if let Some(p) = sresp.interact_pointer_pos() {
                let frac = ((p.x - srect.left()) / srect.width()).clamp(0.0, 1.0) as f64;
                scrub = frac * max_val;
                actions.push(UiAction::SeekVideoAbsolute {
                    index: idx,
                    seconds: scrub,
                });
            }
        }

        let frac = (scrub / max_val).clamp(0.0, 1.0) as f32;
        let track_h = 4.0;
        let track = Rect::from_center_size(srect.center(), Vec2::new(srect.width(), track_h));
        let sp = ui.painter();
        sp.rect_filled(
            track,
            CornerRadius::same(2),
            Color32::from_rgba_unmultiplied(255, 255, 255, 48),
        );
        let fill_w = (track.width() * frac).max(0.0);
        if fill_w > 0.5 {
            sp.rect_filled(
                Rect::from_min_size(track.min, Vec2::new(fill_w, track_h)),
                CornerRadius::same(2),
                ACCENT_CORAL,
            );
        }
        let knob_x = track.left() + fill_w;
        sp.circle_filled(
            Pos2::new(knob_x, track.center().y),
            if sresp.hovered() || sresp.dragged() {
                5.5
            } else {
                4.2
            },
            Color32::WHITE,
        );

        // Playback speed pill (click opens direct-select speed menu; right-click resets to 1x)
        if show_speed {
            let speed_label = if (speed - speed.round()).abs() < 0.05 {
                format!("{}x", speed.round() as i32)
            } else {
                format!("{:.1}x", speed)
            };
            let non_default = (speed - 1.0).abs() > 0.05;
            let spd_btn = egui::Button::new(
                RichText::new(speed_label)
                    .size(10.5)
                    .monospace()
                    .color(if non_default || is_menu_open {
                        Color32::WHITE
                    } else {
                        TEXT_PRIMARY
                    }),
            )
            .fill(if non_default || is_menu_open {
                ACCENT_CORAL
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 22)
            })
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(32.0, 20.0));
            let sresp = ui.add(spd_btn);
            speed_btn_rect = Some(sresp.rect);
            if sresp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let sresp = sresp.on_hover_text("Select playback speed (- / =, right-click 1x)");
            if sresp.clicked() {
                is_menu_open = !is_menu_open;
                open_menu = if is_menu_open {
                    Some((page, idx))
                } else {
                    None
                };
            } else if sresp.secondary_clicked() {
                actions.push(UiAction::SetVideoSpeed {
                    index: idx,
                    speed: 1.0,
                });
                is_menu_open = false;
                open_menu = None;
            }
        }

        // Loop button
        if show_loop {
            let loop_btn = egui::Button::new(
                RichText::new("↻")
                    .size(12.0)
                    .color(if looping { Color32::WHITE } else { TEXT_MUTED }),
            )
            .fill(if looping {
                ACCENT_CORAL
            } else {
                Color32::from_rgba_unmultiplied(255, 255, 255, 22)
            })
            .corner_radius(CornerRadius::same(4))
            .min_size(Vec2::new(22.0, 20.0));
            let lresp = ui.add(loop_btn);
            if lresp.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if lresp.on_hover_text("Toggle loop (O)").clicked() {
                actions.push(UiAction::ToggleVideoLoop(idx));
            }
        }

        // Crisp vector Speaker Mute/Unmute button (default muted)
        let (spk_rect, spk_resp) = ui.allocate_exact_size(Vec2::new(22.0, 20.0), Sense::click());
        if spk_resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().rect_filled(
                spk_rect,
                CornerRadius::same(4),
                Color32::from_rgba_unmultiplied(255, 255, 255, 28),
            );
        }
        draw_speaker_icon(
            ui.painter(),
            spk_rect.center(),
            muted || volume <= 0.5,
            if muted {
                TEXT_MUTED
            } else {
                Color32::WHITE
            },
        );
        if spk_resp
            .on_hover_text(if muted {
                "Unmute audio (M)"
            } else {
                "Mute audio (M)"
            })
            .clicked()
        {
            actions.push(UiAction::ToggleVideoMute(idx));
        }

        // Compact inline Volume slider right beside speaker icon
        if show_vol_slider {
            let vol_id = ui.id().with(("vid_vol", page, idx));
            let (vrect, _) = ui.allocate_exact_size(Vec2::new(42.0, 18.0), Sense::hover());
            let vresp = ui.interact(vrect, vol_id, Sense::click_and_drag());
            if vresp.hovered() || vresp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            let effective_vol = if muted { 0.0 } else { volume };
            if vresp.clicked() || vresp.dragged() {
                if let Some(p) = vresp.interact_pointer_pos() {
                    let frac = ((p.x - vrect.left()) / vrect.width()).clamp(0.0, 1.0) as f64;
                    actions.push(UiAction::SetVideoVolume {
                        index: idx,
                        volume: (frac * 100.0).round(),
                    });
                }
            }

            let vfrac = (effective_vol / 100.0).clamp(0.0, 1.0) as f32;
            let vtrack = Rect::from_center_size(vrect.center(), Vec2::new(vrect.width(), 3.5));
            let vp = ui.painter();
            vp.rect_filled(
                vtrack,
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(255, 255, 255, 42),
            );
            let vfill = (vtrack.width() * vfrac).max(0.0);
            if vfill > 0.5 {
                vp.rect_filled(
                    Rect::from_min_size(vtrack.min, Vec2::new(vfill, 3.5)),
                    CornerRadius::same(2),
                    Color32::from_rgb(228, 232, 240),
                );
            }
            vp.circle_filled(
                Pos2::new(vtrack.left() + vfill, vtrack.center().y),
                if vresp.hovered() || vresp.dragged() {
                    4.5
                } else {
                    3.5
                },
                if muted { TEXT_MUTED } else { Color32::WHITE },
            );
            vresp.on_hover_text(format!("Volume: {:.0}%", effective_vol));
        }
    });

    // Direct-select upward speed popover menu anchored cleanly above the speed button
    let mut pointer_in_popup = false;
    if is_menu_open {
        if let Some(btn_r) = speed_btn_rect {
            let row_h = 24.0;
            let pad_y = 5.0;
            let pop_w = 60.0;
            let pop_h = VIDEO_SPEEDS.len() as f32 * row_h + pad_y * 2.0;
            let screen = ui.ctx().screen_rect();
            let pop_left = (btn_r.center().x - pop_w * 0.5)
                .clamp(screen.left() + 6.0, (screen.right() - pop_w - 6.0).max(screen.left() + 6.0));
            let pop_top = (btn_r.top() - pop_h - 6.0).max(screen.top() + 6.0);
            let pop_rect = Rect::from_min_size(Pos2::new(pop_left, pop_top), Vec2::new(pop_w, pop_h));

            let hover_or_click_in_pop = ui.input(|i| {
                i.pointer.hover_pos().map(|p| pop_rect.contains(p)).unwrap_or(false)
                    || i.pointer.interact_pos().map(|p| pop_rect.contains(p)).unwrap_or(false)
            });
            if hover_or_click_in_pop {
                pointer_in_popup = true;
            }

            // Dismiss if user clicks anywhere outside the popover and the speed button
            let clicked_outside = ui.input(|i| {
                i.pointer.primary_clicked()
                    && i.pointer
                        .interact_pos()
                        .map(|p| !pop_rect.contains(p) && !btn_r.contains(p))
                        .unwrap_or(false)
            });
            if clicked_outside {
                open_menu = None;
                pointer_in_popup = true; // consume dismiss click so underlying slide/video doesn't trigger
            } else {
                egui::Area::new(egui::Id::new(("vid_speed_popup", page, idx)))
                    .order(egui::Order::Foreground)
                    .fixed_pos(pop_rect.min)
                    .show(ui.ctx(), |ui| {
                        let p = ui.painter();
                        p.rect_filled(
                            pop_rect,
                            CornerRadius::same(7),
                            Color32::from_rgba_unmultiplied(20, 22, 28, 245),
                        );
                        p.rect_stroke(
                            pop_rect,
                            CornerRadius::same(7),
                            Stroke::new(1.0, BORDER_SUBTLE),
                            egui::StrokeKind::Inside,
                        );

                        let inner_pop = pop_rect.shrink2(Vec2::new(4.0, pad_y));
                        let mut col = ui.new_child(egui::UiBuilder::new().max_rect(inner_pop));
                        col.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            // List fastest at top down to slowest (YouTube / QuickTime / Bilibili order)
                            for &s in VIDEO_SPEEDS.iter().rev() {
                                let is_cur = (speed - s).abs() < 0.05;
                                let label = format!("{:.1}x", s);
                                let (rr, rresp) = ui.allocate_exact_size(
                                    Vec2::new(inner_pop.width(), row_h),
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
                                ui.painter().text(
                                    rr.center(),
                                    egui::Align2::CENTER_CENTER,
                                    label,
                                    egui::FontId::monospace(11.5),
                                    if is_cur || rresp.hovered() {
                                        Color32::WHITE
                                    } else {
                                        TEXT_PRIMARY
                                    },
                                );
                                if rresp.clicked() {
                                    actions.push(UiAction::SetVideoSpeed {
                                        index: idx,
                                        speed: s,
                                    });
                                    open_menu = None;
                                }
                            }
                        });
                    });
            }
        }
    }

    ui.ctx().data_mut(|d| {
        if let Some(val) = open_menu {
            d.insert_temp::<(usize, usize)>(speed_menu_id, val);
        } else {
            d.remove_temp::<(usize, usize)>(speed_menu_id);
        }
    });
    pointer_in_popup
}

fn draw_speaker_icon(painter: &egui::Painter, c: Pos2, muted: bool, col: Color32) {
    // Speaker cone polygon
    let cone = vec![
        c + Vec2::new(-7.0, -2.5),
        c + Vec2::new(-3.8, -2.5),
        c + Vec2::new(-0.5, -5.5),
        c + Vec2::new(-0.5, 5.5),
        c + Vec2::new(-3.8, 2.5),
        c + Vec2::new(-7.0, 2.5),
    ];
    painter.add(egui::Shape::convex_polygon(cone, col, Stroke::NONE));

    if muted {
        let xs = Stroke::new(1.4, ACCENT_RED);
        painter.line_segment([c + Vec2::new(2.0, -2.8), c + Vec2::new(6.8, 2.8)], xs);
        painter.line_segment([c + Vec2::new(6.8, -2.8), c + Vec2::new(2.0, 2.8)], xs);
    } else {
        let ws = Stroke::new(1.3, col);
        // Two clean sound wave arcs
        let arc1: Vec<Pos2> = (-2..=2)
            .map(|i| {
                let a = i as f32 * 0.35;
                Pos2::new(c.x + 1.0 + 3.0 * a.cos(), c.y + 3.0 * a.sin())
            })
            .collect();
        let arc2: Vec<Pos2> = (-2..=2)
            .map(|i| {
                let a = i as f32 * 0.42;
                Pos2::new(c.x + 1.2 + 5.6 * a.cos(), c.y + 5.6 * a.sin())
            })
            .collect();
        painter.add(egui::Shape::line(arc1, ws));
        painter.add(egui::Shape::line(arc2, ws));
    }
}

fn draw_laser_dot(painter: &egui::Painter, center: Pos2, slide_rect: Rect) {
    let base_r = (slide_rect.height() * 0.012).clamp(4.0, 12.0);
    painter.circle_filled(
        center,
        base_r * 2.4,
        Color32::from_rgba_unmultiplied(255, 59, 48, 45),
    );
    painter.circle_filled(
        center,
        base_r * 1.4,
        Color32::from_rgba_unmultiplied(255, 59, 48, 120),
    );
    painter.circle_filled(center, base_r * 0.75, ACCENT_RED);
    painter.circle_filled(
        center,
        base_r * 0.32,
        Color32::from_rgba_unmultiplied(255, 230, 225, 240),
    );
}

fn draw_tool_cursor(
    painter: &egui::Painter,
    pos: Pos2,
    slide_rect: Rect,
    state: &PresentationState,
) {
    let [r, g, b] = state.pen_color;
    let ink = Color32::from_rgb(r, g, b);

    match state.pointer_tool {
        PointerTool::Laser => {
            // Identical glowing red laser dot as Audience View
            draw_laser_dot(painter, pos, slide_rect);
        }
        PointerTool::Pen => {
            // Exact live ink dot at tip
            let dot_r = ((state.pen_width * slide_rect.height()) * 0.5).clamp(2.2, 8.0);
            painter.circle_filled(pos, dot_r + 1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 220));
            painter.circle_filled(pos, dot_r, ink);

            // Crisp diagonal pen barrel icon offset slightly up-right from the drawing tip
            let tip = pos + Vec2::new(2.0, -2.0);
            let shaft_pts = vec![
                tip,
                tip + Vec2::new(3.5, -9.0),
                tip + Vec2::new(14.5, -20.0),
                tip + Vec2::new(19.0, -15.5),
                tip + Vec2::new(8.0, -4.5),
            ];
            painter.add(egui::Shape::convex_polygon(
                shaft_pts.clone(),
                Color32::from_rgba_unmultiplied(24, 26, 32, 225),
                Stroke::new(1.3, Color32::from_rgba_unmultiplied(240, 242, 248, 235)),
            ));
            // Colored ink band on the pen barrel
            painter.line_segment(
                [tip + Vec2::new(4.5, -7.8), tip + Vec2::new(7.5, -4.8)],
                Stroke::new(2.6, ink),
            );
        }
        PointerTool::Highlighter => {
            // Translucent chisel preview mark right at the tip showing exact highlighter width & color
            let hl_w = (state.pen_width * 3.4 * slide_rect.height()).clamp(10.0, 28.0);
            let half = hl_w * 0.5;
            let chisel = vec![
                pos + Vec2::new(-half * 0.45, -half * 0.85),
                pos + Vec2::new(half * 0.45, -half * 0.85),
                pos + Vec2::new(half * 0.45, half * 0.85),
                pos + Vec2::new(-half * 0.45, half * 0.85),
            ];
            painter.add(egui::Shape::convex_polygon(
                chisel,
                Color32::from_rgba_unmultiplied(r, g, b, 115),
                Stroke::new(1.2, Color32::from_rgba_unmultiplied(r, g, b, 230)),
            ));

            // Mini thick marker body up-right from chisel tip
            let base = pos + Vec2::new(4.0, -4.0);
            let body = vec![
                base + Vec2::new(0.0, -3.0),
                base + Vec2::new(13.0, -16.0),
                base + Vec2::new(20.0, -9.0),
                base + Vec2::new(7.0, 4.0),
            ];
            painter.add(egui::Shape::convex_polygon(
                body,
                Color32::from_rgba_unmultiplied(26, 28, 34, 220),
                Stroke::new(1.3, Color32::from_rgba_unmultiplied(235, 238, 245, 225)),
            ));
            // Highlighter color cap stripe
            painter.line_segment(
                [base + Vec2::new(2.5, -4.5), base + Vec2::new(8.0, 1.0)],
                Stroke::new(4.0, Color32::from_rgba_unmultiplied(r, g, b, 230)),
            );
        }
        PointerTool::Eraser => {
            let rad = (slide_rect.height() * 0.028).clamp(9.0, 22.0);
            painter.circle_filled(
                pos,
                rad,
                Color32::from_rgba_unmultiplied(255, 255, 255, 34),
            );
            painter.circle_stroke(
                pos,
                rad,
                Stroke::new(1.6, Color32::from_rgba_unmultiplied(20, 22, 28, 200)),
            );
            painter.circle_stroke(
                pos,
                rad - 1.2,
                Stroke::new(1.3, Color32::from_rgba_unmultiplied(245, 246, 250, 235)),
            );
            // Tiny pink/white eraser block icon at center
            let blk = vec![
                pos + Vec2::new(-5.0, 1.0),
                pos + Vec2::new(1.0, -5.0),
                pos + Vec2::new(5.5, -0.5),
                pos + Vec2::new(-0.5, 5.5),
            ];
            painter.add(egui::Shape::convex_polygon(
                blk,
                Color32::from_rgba_unmultiplied(245, 165, 175, 220),
                Stroke::new(1.0, Color32::from_rgba_unmultiplied(40, 42, 48, 220)),
            ));
        }
        PointerTool::None => {}
    }
}

fn draw_strokes(painter: &egui::Painter, slide_rect: Rect, strokes: &[PenStroke]) {
    for stroke in strokes {
        if stroke.points.is_empty() {
            continue;
        }
        let color = Color32::from_rgba_unmultiplied(
            stroke.color[0],
            stroke.color[1],
            stroke.color[2],
            stroke.color[3],
        );
        let width = (stroke.width * slide_rect.height()).clamp(1.5, 28.0);
        if stroke.points.len() == 1 {
            let p = Pos2::new(
                slide_rect.left() + slide_rect.width() * stroke.points[0][0],
                slide_rect.top() + slide_rect.height() * stroke.points[0][1],
            );
            painter.circle_filled(p, width * 0.5, color);
            continue;
        }
        let pts: Vec<Pos2> = stroke
            .points
            .iter()
            .map(|p| {
                Pos2::new(
                    slide_rect.left() + slide_rect.width() * p[0],
                    slide_rect.top() + slide_rect.height() * p[1],
                )
            })
            .collect();
        painter.add(egui::Shape::line(pts, Stroke::new(width, color)));
    }
}

#[cfg(test)]
mod tests {
    use super::text_needs_cjk_font;

    #[test]
    fn cjk_detection_ignores_math_and_matches_cjk() {
        assert!(!text_needs_cjk_font("Banach Fixed-Point Principle"));
        assert!(!text_needs_cjk_font("∀ x ∈ ℝⁿ, ‖T(x)‖ ≤ q·‖x‖, 𝐱 ∈ 𝕏"));
        assert!(text_needs_cjk_font("演讲者备注：第一页"));
        assert!(text_needs_cjk_font("こんにちは"));
        assert!(text_needs_cjk_font("안녕하세요"));
    }
}
