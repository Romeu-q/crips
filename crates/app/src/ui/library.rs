//! Clip library tab: thumbnail grid, game filter, search, rename, delete, open.

use std::collections::BTreeSet;

use eframe::egui::{self, Color32, CornerRadius, Frame, RichText, Stroke};
use crips_core::library::{delete_clip, rename_clip, reveal_in_explorer};

use crate::CripsApp;
use crate::ui::{ACCENT, CARD_BG, MUTED, RED, format_bytes, format_duration};

pub fn draw(app: &mut CripsApp, ui: &mut egui::Ui) {
    // Filter bar
    ui.horizontal(|ui| {
        if ui.button("↻ Atualizar").clicked() {
            app.refresh_library();
        }
        ui.add(
            egui::TextEdit::singleline(&mut app.lib_search)
                .hint_text("Buscar clipe...")
                .desired_width(220.0),
        );

        let mut games: BTreeSet<String> = BTreeSet::new();
        for c in &app.clips {
            games.insert(c.game.clone());
        }
        egui::ComboBox::from_id_salt("game_filter")
            .selected_text(app.lib_game_filter.as_deref().unwrap_or("Todos os jogos"))
            .show_ui(ui, |ui| {
                if ui.selectable_label(app.lib_game_filter.is_none(), "Todos os jogos").clicked() {
                    app.lib_game_filter = None;
                }
                for g in &games {
                    let sel = app.lib_game_filter.as_deref() == Some(g.as_str());
                    if ui.selectable_label(sel, g).clicked() {
                        app.lib_game_filter = Some(g.clone());
                    }
                }
            });

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(RichText::new(format!("{} clipes", app.clips.len())).color(MUTED));
        });
    });

    ui.add_space(10.0);

    let search = app.lib_search.to_ascii_lowercase();
    let filtered: Vec<_> = app
        .clips
        .iter()
        .filter(|c| {
            if let Some(gf) = &app.lib_game_filter
                && &c.game != gf {
                    return false;
                }
            !(!search.is_empty()
                && !c.name.to_ascii_lowercase().contains(&search) && !c.game.to_ascii_lowercase().contains(&search))
        })
        .cloned()
        .collect();

    if filtered.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(RichText::new("Nenhum clipe encontrado.").color(MUTED));
        });
        return;
    }

    let card_w = 270.0;
    let cols = ((ui.available_width() / (card_w + 12.0)).floor() as usize).max(1);
    let mut need_refresh = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        for row in filtered.chunks(cols) {
            ui.horizontal(|ui| {
                for clip in row {
                    app.request_thumbnail(&clip.path);
                    Frame::NONE
                        .fill(CARD_BG)
                        .corner_radius(CornerRadius::same(8))
                        .stroke(Stroke::new(1.0, Color32::from_rgb(40, 44, 60)))
                        .inner_margin(8.0)
                        .show(ui, |ui| {
                            ui.set_width(card_w - 16.0);
                            let thumb_size = egui::vec2(card_w - 16.0, (card_w - 16.0) * 9.0 / 16.0);
                            let resp = match app.thumbs.get(&clip.path) {
                                Some(Some(tex)) => ui.add(
                                    egui::Image::new((tex.id(), thumb_size))
                                        .corner_radius(CornerRadius::same(6))
                                        .sense(egui::Sense::click()),
                                ),
                                Some(None) => {
                                    let (rect, resp) = ui.allocate_exact_size(thumb_size, egui::Sense::click());
                                    ui.painter().rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(30, 33, 44));
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "Sem prévia (codec indisponível)",
                                        egui::FontId::proportional(12.0),
                                        MUTED,
                                    );
                                    resp
                                }
                                None => {
                                    let (rect, resp) = ui.allocate_exact_size(thumb_size, egui::Sense::click());
                                    ui.painter().rect_filled(rect, CornerRadius::same(6), Color32::from_rgb(30, 33, 44));
                                    ui.painter().text(
                                        rect.center(),
                                        egui::Align2::CENTER_CENTER,
                                        "Carregando...",
                                        egui::FontId::proportional(13.0),
                                        MUTED,
                                    );
                                    resp
                                }
                            };
                            if resp.clicked() {
                                app.open_in_player(clip.clone());
                            }

                            ui.add_space(6.0);
                            if app.renaming_path.as_ref() == Some(&clip.path) {
                                ui.horizontal(|ui| {
                                    let te = ui.add(
                                        egui::TextEdit::singleline(&mut app.rename_buf).desired_width(140.0),
                                    );
                                    if ui.button("OK").clicked()
                                        || (te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                                    {
                                        match rename_clip(&clip.path, &app.rename_buf) {
                                            Ok(_) => {
                                                app.toast("Clipe renomeado", false);
                                                need_refresh = true;
                                            }
                                            Err(e) => app.toast(&format!("Erro ao renomear: {e}"), true),
                                        }
                                        app.renaming_path = None;
                                    }
                                    if ui.button("✕").clicked() {
                                        app.renaming_path = None;
                                    }
                                });
                            } else {
                                ui.label(RichText::new(&clip.name).strong().line_height(Some(18.0)));
                            }

                            ui.label(
                                RichText::new(format!(
                                    "{} • {} • {}",
                                    clip.game,
                                    format_duration(clip.duration_secs),
                                    format_bytes(clip.size_bytes)
                                ))
                                .small()
                                .color(MUTED),
                            );

                            ui.add_space(4.0);
                            ui.horizontal(|ui| {
                                if ui.add(egui::Button::new("Assistir").fill(ACCENT)).clicked() {
                                    app.open_in_player(clip.clone());
                                }
                                if ui.button("Renomear").clicked() {
                                    app.renaming_path = Some(clip.path.clone());
                                    app.rename_buf = clip.name.clone();
                                }
                                if ui.button("Pasta").clicked() {
                                    reveal_in_explorer(&clip.path);
                                }
                                if ui.button(RichText::new("🗑").color(RED)).on_hover_text("Mover para lixeira").clicked() {
                                    match delete_clip(&clip.path) {
                                        Ok(()) => {
                                            app.toast("Clipe movido para a lixeira", false);
                                            need_refresh = true;
                                        }
                                        Err(e) => app.toast(&format!("Erro ao excluir: {e}"), true),
                                    }
                                }
                            });
                        });
                }
            });
            ui.add_space(8.0);
        }
    });

    if need_refresh {
        app.refresh_library();
    }
}
