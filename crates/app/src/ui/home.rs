//! Home tab: live capture status, stats, quick actions and recent clips.

use eframe::egui::{self, Color32, CornerRadius, Frame, RichText, Stroke};

use crate::CripsApp;
use crate::ui::{ACCENT, CARD_BG, GREEN, MUTED, RED, format_bytes, format_duration};

pub fn draw(app: &mut CripsApp, ui: &mut egui::Ui) {
    let is_running = app.session.is_some();
    let stats = app.session.as_ref().map(|s| s.stats());
    let is_rec = stats.as_ref().is_some_and(|s| s.is_recording);
    let is_alt_tab_paused = app.session.as_ref().is_some_and(|s| s.is_paused_alt_tab());

    // Status card
    Frame::NONE
        .fill(CARD_BG)
        .corner_radius(CornerRadius::same(10))
        .stroke(Stroke::new(1.0, Color32::from_rgb(44, 48, 66)))
        .inner_margin(16.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (dot_color, status_text) = if is_rec && !is_alt_tab_paused {
                    (RED, "GRAVANDO")
                } else if is_running && is_alt_tab_paused {
                    (Color32::from_rgb(241, 196, 15), "AGUARDANDO FOCO NO JOGO (ALT+TAB)")
                } else if is_running {
                    (GREEN, "REPLAY BUFFER ATIVO")
                } else {
                    (MUTED, "BUFFER PAUSADO")
                };
                ui.label(RichText::new("●").color(dot_color).size(18.0));
                ui.label(RichText::new(status_text).strong().size(16.0));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let game_label = app
                        .current_game
                        .as_ref()
                        .map(|g| format!("Jogo detectado: {}", g.name))
                        .unwrap_or_else(|| "Nenhum jogo detectado (capturando Desktop)".into());
                    ui.label(RichText::new(game_label).color(MUTED));
                });
            });

            ui.add_space(12.0);

            // Action buttons
            ui.horizontal_wrapped(|ui| {
                let clip_btn = egui::Button::new(
                    RichText::new(format!("Salvar clipe ({}s)  [{}]", app.cfg.replay_seconds, app.cfg.hotkey_clip))
                        .strong()
                        .color(Color32::WHITE),
                )
                .fill(ACCENT)
                .min_size(egui::vec2(200.0, 40.0));
                if ui.add_enabled(is_running, clip_btn).clicked() {
                    app.trigger_save_clip();
                }

                let rec_label = if is_rec {
                    format!("Parar gravação  [{}]", app.cfg.hotkey_record)
                } else {
                    format!("Gravar completo  [{}]", app.cfg.hotkey_record)
                };
                let rec_btn = egui::Button::new(RichText::new(rec_label).strong().color(Color32::WHITE))
                    .fill(if is_rec { RED } else { Color32::from_rgb(52, 56, 74) })
                    .min_size(egui::vec2(190.0, 40.0));
                if ui.add_enabled(is_running, rec_btn).clicked() {
                    app.trigger_toggle_record();
                }

                let buf_label = if is_running { "Pausar buffer" } else { "Iniciar buffer" };
                let buf_btn = egui::Button::new(RichText::new(buf_label).strong())
                    .min_size(egui::vec2(130.0, 40.0));
                if ui.add(buf_btn).clicked() {
                    app.trigger_toggle_buffer();
                }
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(8.0);

            // Live telemetry
            ui.horizontal_wrapped(|ui| {
                if let Some(st) = stats {
                    stat_pill(ui, "Encoder", &format!("{} ({})", if st.encoder_name.is_empty() { "..." } else { &st.encoder_name }, if st.hardware { "GPU" } else { "CPU" }));
                    stat_pill(ui, "FPS real", &format!("{:.1}", app.measured_fps));
                    stat_pill(ui, "Frames perdidos", &st.frames_dropped.to_string());
                    stat_pill(ui, "RAM do buffer", &format_bytes(st.ring_bytes as u64));
                    stat_pill(ui, "Qualidade", &format!("{} {}fps {} Mbps", app.cfg.resolution.label(), app.cfg.fps, app.cfg.bitrate_kbps / 1000));
                } else {
                    ui.label(RichText::new("Inicie o buffer para começar a capturar em segundo plano.").color(MUTED));
                }
            });
        });

    ui.add_space(14.0);

    // Recent clips
    ui.horizontal(|ui| {
        ui.label(RichText::new("Clipes recentes").strong().size(16.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Ver biblioteca completa →").clicked() {
                app.tab = crate::Tab::Library;
                app.refresh_library();
            }
        });
    });
    ui.add_space(6.0);

    if app.clips.is_empty() {
        Frame::NONE
            .fill(CARD_BG)
            .corner_radius(CornerRadius::same(8))
            .inner_margin(20.0)
            .show(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "Nenhum clipe salvo ainda em {}. Aperte {} durante um jogo para salvar os últimos {}s!",
                        app.cfg.clips_dir.display(),
                        app.cfg.hotkey_clip,
                        app.cfg.replay_seconds
                    ))
                    .color(MUTED),
                );
            });
    } else {
        let recent: Vec<_> = app.clips.iter().take(6).cloned().collect();
        for clip in recent {
            Frame::NONE
                .fill(CARD_BG)
                .corner_radius(CornerRadius::same(8))
                .stroke(Stroke::new(1.0, Color32::from_rgb(38, 42, 58)))
                .inner_margin(10.0)
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(&clip.name).strong());
                            ui.label(
                                RichText::new(format!(
                                    "{}  •  {}  •  {}x{}  •  {}",
                                    clip.game,
                                    format_duration(clip.duration_secs),
                                    clip.width,
                                    clip.height,
                                    format_bytes(clip.size_bytes)
                                ))
                                .small()
                                .color(MUTED),
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.button("Abrir no player").clicked() {
                                app.open_in_player(clip.clone());
                            }
                            if ui.button("Pasta").clicked() {
                                crips_core::library::reveal_in_explorer(&clip.path);
                            }
                        });
                    });
                });
            ui.add_space(4.0);
        }
    }
}

fn stat_pill(ui: &mut egui::Ui, label: &str, value: &str) {
    Frame::NONE
        .fill(Color32::from_rgb(32, 35, 48))
        .corner_radius(CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(10, 6))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.label(RichText::new(label).small().color(MUTED));
                ui.label(RichText::new(value).strong());
            });
        });
}
