use std::collections::HashMap;

use egui::{Color32, TextureId};

use crate::state::PresentationState;
use crate::ui::{draw_slide_surface, UiAction};

pub fn draw_audience_ui(
    ctx: &egui::Context,
    state: &PresentationState,
    current_tex: Option<TextureId>,
    video_textures: &HashMap<usize, TextureId>,
) -> Vec<UiAction> {
    let mut actions = Vec::new();

    egui::CentralPanel::default()
        .frame(egui::Frame::NONE.fill(Color32::BLACK))
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            draw_slide_surface(
                ui,
                rect,
                state,
                state.current_page,
                current_tex,
                video_textures,
                true,
                true,
                &mut actions,
            );
        });

    actions
}
