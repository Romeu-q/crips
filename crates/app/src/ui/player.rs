//! Clip player + lossless trim tab (backed by IMFMediaEngine).

use eframe::egui::{self, Color32, CornerRadius, Frame, RichText, Stroke};
use crips_core::trim::trim_clip;

use crate::CripsApp;
use crate::ui::{ACCENT, CARD_BG, GREEN, MUTED, RED, format_duration};

pub fn draw(app: &mut CripsApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    let Some(clip) = app.player_clip.clone() else {
        ui.centered_and_justified(|ui| {
            ui.vertical_centered(|ui| {
                ui.label(RichText::new("Nenhum clipe aberto.").color(MUTED).size(16.0));
                if ui.button("Ir para a biblioteca").clicked() {
                    app.tab = crate::Tab::Library;
                }
            });
        });
        return;
    };

    // Poll new video frame from IMFMediaEngine.
    if let Some(player) = app.player.as_mut()
        && let Some(img) = player.poll_frame(1280) {
            let color = egui::ColorImage::from_rgba_unmultiplied(
                [img.width as usize, img.height as usize],
                &img.rgba,
            );
            match app.player_tex.as_mut() {
                Some(t) => t.set(color, egui::TextureOptions::LINEAR),
                None => app.player_tex = Some(ctx.load_texture("player_frame", color, egui::TextureOptions::LINEAR)),
            }
        }

    // Header
    ui.horizontal(|ui| {
        if ui.button("← Biblioteca").clicked() {
            app.close_player();
            app.tab = crate::Tab::Library;
            return;
        }
        ui.label(RichText::new(&clip.name).strong().size(16.0));
        ui.label(RichText::new(format!("({})", clip.game)).color(MUTED));
    });
    ui.add_space(8.0);

    // Video canvas
    let avail = ui.available_size();
    let max_h = (avail.y - 190.0).max(220.0);
    let max_w = avail.x;
    let aspect = if clip.width > 0 && clip.height > 0 {
        clip.width as f32 / clip.height as f32
    } else {
        16.0 / 9.0
    };
    let (vw, vh) = if max_w / aspect <= max_h {
        (max_w, max_w / aspect)
    } else {
        (max_h * aspect, max_h)
    };

    Frame::NONE
        .fill(Color32::BLACK)
        .corner_radius(CornerRadius::same(8))
        .show(ui, |ui| {
            let has_err = app.player.as_ref().is_some_and(|p| p.has_error());
            if has_err {
                ui.allocate_ui(egui::vec2(vw, vh), |ui| {
                    ui.centered_and_justified(|ui| {
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("Não foi possível decodificar este clipe no player interno.")
                                    .strong()
                                    .color(RED)
                                    .size(15.0),
                            );
                            ui.add_space(6.0);
                            ui.label(
                                RichText::new(
                                    "Se foi gravado em HEVC (H.265), o Windows 10 precisa da Extensão de Vídeo HEVC.\nTroque o codec para H.264 nas Configurações para compatibilidade total.",
                                )
                                .color(MUTED),
                            );
                            ui.add_space(10.0);
                            if ui.add(egui::Button::new("Abrir no player externo").fill(ACCENT)).clicked() {
                                let _ = std::process::Command::new("explorer.exe").arg(&clip.path).spawn();
                            }
                        });
                    });
                });
            } else {
                ui.centered_and_justified(|ui| {
                    if let Some(tex) = &app.player_tex {
                        ui.add(egui::Image::new((tex.id(), egui::vec2(vw, vh))));
                    } else {
                        ui.allocate_space(egui::vec2(vw, vh));
                    }
                });
            }
        });

    ui.add_space(8.0);

    let (cur, dur, paused) = app
        .player
        .as_ref()
        .map(|p| (p.current_time(), p.duration().max(clip.duration_secs).max(0.1), p.is_paused()))
        .unwrap_or((0.0, clip.duration_secs.max(0.1), true));

    if app.trim_end <= 0.0 || app.trim_end > dur {
        app.trim_end = dur;
    }
    if app.trim_start >= app.trim_end {
        app.trim_start = 0.0;
    }

    // Playback controls + seek bar
    Frame::NONE
        .fill(CARD_BG)
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, Color32::from_rgb(42, 46, 62)))
        .inner_margin(12.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let label = if paused { "▶ Play" } else { "⏸ Pausar" };
                if ui.add(egui::Button::new(label).fill(ACCENT)).clicked()
                    && let Some(p) = &app.player {
                        if paused { p.play() } else { p.pause() }
                    }
                ui.label(format!("{} / {}", format_duration(cur), format_duration(dur)));

                let mut seek_pos = cur;
                let slider = ui.add(
                    egui::Slider::new(&mut seek_pos, 0.0..=dur)
                        .show_value(false)
                        .trailing_fill(true),
                );
                if slider.changed()
                    && let Some(p) = &app.player {
                        p.seek(seek_pos);
                    }

                ui.label("🔊");
                if ui
                    .add(egui::Slider::new(&mut app.player_volume, 0.0..=1.0).show_value(false))
                    .changed()
                    && let Some(p) = &app.player {
                        p.set_volume(app.player_volume as f64);
                    }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            // Trim controls
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Corte sem perda:").strong());
                ui.label("Início:");
                ui.add(egui::Slider::new(&mut app.trim_start, 0.0..=(app.trim_end - 0.5).max(0.0)).suffix("s"));
                if ui.button("Marcar início aqui").clicked() {
                    app.trim_start = cur.min((app.trim_end - 0.5).max(0.0));
                }
                ui.label("Fim:");
                ui.add(egui::Slider::new(&mut app.trim_end, (app.trim_start + 0.5).min(dur)..=dur).suffix("s"));
                if ui.button("Marcar fim aqui").clicked() {
                    app.trim_end = cur.max((app.trim_start + 0.5).min(dur));
                }
            });

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "Duração cortada: {} (início alinhado em keyframe ~1s)",
                        format_duration(app.trim_end - app.trim_start)
                    ))
                    .small()
                    .color(MUTED),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("Salvar cópia cortada").fill(GREEN)).clicked() {
                        match trim_clip(&clip.path, app.trim_start, app.trim_end, false) {
                            Ok(out) => {
                                app.toast(&format!("Corte salvo: {}", out.file_name().unwrap_or_default().to_string_lossy()), false);
                                app.refresh_library();
                            }
                            Err(e) => app.toast(&format!("Erro ao cortar: {e:#}"), true),
                        }
                    }
                    if ui.add(egui::Button::new(RichText::new("Substituir original").color(RED))).clicked() {
                        // Close player first so Windows releases the file lock.
                        let p = clip.path.clone();
                        let (s, e) = (app.trim_start, app.trim_end);
                        app.close_player();
                        match trim_clip(&p, s, e, true) {
                            Ok(_) => {
                                app.toast("Clipe cortado e substituído!", false);
                                app.refresh_library();
                                app.tab = crate::Tab::Library;
                            }
                            Err(err) => app.toast(&format!("Erro ao substituir: {err:#}"), true),
                        }
                    }
                });
            });
        });

    if !paused {
        ctx.request_repaint();
    }
}
