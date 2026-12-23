//! Settings tab: video, audio, hotkeys, clips folder, buffer mode, autostart, custom games.

use eframe::egui::{self, Color32, CornerRadius, Frame, RichText, Stroke};
use crips_core::config::{AudioMode, BufferMode, CaptureMode, Codec, CustomGame, Resolution};

use crate::CripsApp;
use crate::ui::{ACCENT, CARD_BG, MUTED};

pub fn draw(app: &mut CripsApp, ui: &mut egui::Ui) {
    let mut cfg = app.cfg.clone();
    let mut dirty = false;

    egui::ScrollArea::vertical().show(ui, |ui| {
        // Video section
        section(ui, "Vídeo e Replay Buffer", |ui| {
            egui::Grid::new("video_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label("Duração do replay (segundos):");
                dirty |= ui.add(egui::Slider::new(&mut cfg.replay_seconds, 5..=300).suffix("s")).changed();
                ui.end_row();

                ui.label("Resolução:");
                egui::ComboBox::from_id_salt("res_cb")
                    .selected_text(cfg.resolution.label())
                    .show_ui(ui, |ui| {
                        for r in Resolution::ALL {
                            if ui.selectable_value(&mut cfg.resolution, r, r.label()).changed() {
                                dirty = true;
                            }
                        }
                    });
                ui.end_row();

                ui.label("Taxa de quadros (FPS):");
                ui.horizontal(|ui| {
                    for f in [30u32, 60, 120] {
                        if ui.selectable_value(&mut cfg.fps, f, format!("{f} fps")).changed() {
                            dirty = true;
                        }
                    }
                });
                ui.end_row();

                ui.label("Bitrate (Mbps):");
                let mut mbps = cfg.bitrate_kbps / 1000;
                if ui.add(egui::Slider::new(&mut mbps, 4..=80).suffix(" Mbps")).changed() {
                    cfg.bitrate_kbps = mbps * 1000;
                    dirty = true;
                }
                ui.end_row();

                ui.label("Codec:");
                ui.horizontal(|ui| {
                    dirty |= ui.selectable_value(&mut cfg.codec, Codec::H264, "H.264 (recomendado)").changed();
                    dirty |= ui.selectable_value(&mut cfg.codec, Codec::Hevc, Codec::Hevc.label()).changed();
                    if cfg.codec == Codec::Hevc {
                        ui.label(RichText::new("Requer Extensão HEVC do Windows para tocar no app").small().color(MUTED));
                    }
                });
                ui.end_row();

                ui.label("Monitor:");
                let sel_label = app
                    .monitors
                    .get(cfg.monitor_index)
                    .map(|m| m.label())
                    .unwrap_or_else(|| format!("Monitor {}", cfg.monitor_index + 1));
                egui::ComboBox::from_id_salt("mon_cb").selected_text(sel_label).show_ui(ui, |ui| {
                    for m in &app.monitors {
                        if ui.selectable_value(&mut cfg.monitor_index, m.index, m.label()).changed() {
                            dirty = true;
                        }
                    }
                });
                ui.end_row();

                ui.label("Área de captura:");
                ui.horizontal(|ui| {
                    dirty |= ui
                        .selectable_value(
                            &mut cfg.capture_mode,
                            CaptureMode::GameOnly,
                            "Somente o jogo (recorta + pausa no Alt+Tab)",
                        )
                        .changed();
                    dirty |= ui
                        .selectable_value(&mut cfg.capture_mode, CaptureMode::FullMonitor, "Monitor inteiro")
                        .changed();
                });
                ui.end_row();

                ui.label("Modo do buffer:");
                ui.horizontal(|ui| {
                    dirty |= ui.selectable_value(&mut cfg.buffer_mode, BufferMode::Always, "Sempre ativo").changed();
                    dirty |= ui
                        .selectable_value(
                            &mut cfg.buffer_mode,
                            BufferMode::OnlyWhenGameDetected,
                            "Só quando um jogo estiver aberto",
                        )
                        .changed();
                });
                ui.end_row();

                ui.label("Gravação manual:");
                dirty |= ui
                    .checkbox(&mut cfg.record_include_buffer, "Incluir últimos segundos do buffer ao iniciar gravação")
                    .changed();
                ui.end_row();
            });
        });

        ui.add_space(10.0);

        // Audio section
        section(ui, "Áudio", |ui| {
            egui::Grid::new("audio_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label("Áudio do jogo / sistema:");
                dirty |= ui.checkbox(&mut cfg.capture_system_audio, "Capturar áudio do sistema").changed();
                ui.end_row();

                ui.label("Volume do jogo:");
                if ui.add(egui::Slider::new(&mut cfg.game_volume, 0.0..=2.0).fixed_decimals(2)).changed() {
                    if let Some(s) = &app.session {
                        s.set_volumes(cfg.game_volume, cfg.mic_volume);
                    }
                    dirty = true;
                }
                ui.end_row();

                ui.label("Microfone:");
                dirty |= ui.checkbox(&mut cfg.capture_mic, "Capturar microfone").changed();
                ui.end_row();

                if cfg.capture_mic {
                    ui.label("Dispositivo de microfone:");
                    let cur_name = cfg
                        .mic_device_id
                        .as_deref()
                        .and_then(|id| app.mics.iter().find(|m| m.id == id).map(|m| m.name.as_str()))
                        .unwrap_or("Padrão do Windows");
                    egui::ComboBox::from_id_salt("mic_cb").selected_text(cur_name).show_ui(ui, |ui| {
                        if ui.selectable_label(cfg.mic_device_id.is_none(), "Padrão do Windows").clicked() {
                            cfg.mic_device_id = None;
                            dirty = true;
                        }
                        for mic in &app.mics {
                            let sel = cfg.mic_device_id.as_deref() == Some(mic.id.as_str());
                            if ui.selectable_label(sel, &mic.name).clicked() {
                                cfg.mic_device_id = Some(mic.id.clone());
                                dirty = true;
                            }
                        }
                    });
                    ui.end_row();

                    ui.label("Volume do microfone:");
                    if ui.add(egui::Slider::new(&mut cfg.mic_volume, 0.0..=2.0).fixed_decimals(2)).changed() {
                        if let Some(s) = &app.session {
                            s.set_volumes(cfg.game_volume, cfg.mic_volume);
                        }
                        dirty = true;
                    }
                    ui.end_row();

                    ui.label("Modo das faixas:");
                    ui.horizontal(|ui| {
                        dirty |= ui.selectable_value(&mut cfg.audio_mode, AudioMode::Mixed, "Mixado (1 faixa)").changed();
                        dirty |= ui
                            .selectable_value(&mut cfg.audio_mode, AudioMode::SeparateTracks, "Faixas separadas (jogo + mic)")
                            .changed();
                    });
                    ui.end_row();
                }
            });
        });

        ui.add_space(10.0);

        // Hotkeys & folders
        section(ui, "Atalhos, Pasta e Sistema", |ui| {
            egui::Grid::new("sys_grid").num_columns(2).spacing([16.0, 10.0]).show(ui, |ui| {
                ui.label("Atalho para salvar clipe:");
                ui.horizontal(|ui| {
                    dirty |= ui.add(egui::TextEdit::singleline(&mut cfg.hotkey_clip).desired_width(140.0)).changed();
                    ui.label(RichText::new("Ex: F8, Ctrl+Shift+F8").small().color(MUTED));
                });
                ui.end_row();

                ui.label("Atalho para gravação completa:");
                ui.horizontal(|ui| {
                    dirty |= ui.add(egui::TextEdit::singleline(&mut cfg.hotkey_record).desired_width(140.0)).changed();
                    ui.label(RichText::new("Ex: F9, Alt+R").small().color(MUTED));
                });
                ui.end_row();

                ui.label("Pasta dos clipes:");
                ui.horizontal(|ui| {
                    ui.label(cfg.clips_dir.display().to_string());
                    if ui.button("Escolher pasta...").clicked()
                        && let Some(dir) = rfd::FileDialog::new().set_directory(&cfg.clips_dir).pick_folder() {
                            cfg.clips_dir = dir;
                            dirty = true;
                        }
                });
                ui.end_row();

                ui.label("Feedback sonoro e overlay:");
                ui.horizontal(|ui| {
                    dirty |= ui.checkbox(&mut cfg.play_sounds, "Tocar som ao salvar clipe / gravar").changed();
                    if ui.button("Testar notificação").clicked() {
                        app.play_sound(crate::sound::SoundKind::ClipSaved);
                        app.overlay.show(
                            "Clipe salvo!",
                            format!("Crips  •  {}s", cfg.replay_seconds),
                            crate::overlay::OverlayAccent::Green,
                        );
                    }
                });
                ui.end_row();

                ui.label("Windows:");
                dirty |= ui.checkbox(&mut cfg.start_with_windows, "Iniciar com o Windows (minimizado na bandeja)").changed();
                ui.end_row();
            });
        });

        ui.add_space(10.0);

        // Custom games
        section(ui, "Jogos customizados (detecção automática)", |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.new_game_exe).hint_text("executavel.exe").desired_width(180.0));
                ui.add(egui::TextEdit::singleline(&mut app.new_game_name).hint_text("Nome do jogo").desired_width(180.0));
                if ui.button("Adicionar").clicked()
                    && !app.new_game_exe.trim().is_empty() && !app.new_game_name.trim().is_empty() {
                        cfg.custom_games.push(CustomGame {
                            exe: app.new_game_exe.trim().to_ascii_lowercase(),
                            name: app.new_game_name.trim().to_string(),
                        });
                        app.new_game_exe.clear();
                        app.new_game_name.clear();
                        dirty = true;
                    }
            });
            let mut remove_idx = None;
            for (i, g) in cfg.custom_games.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{} → {}", g.exe, g.name));
                    if ui.small_button("Remover").clicked() {
                        remove_idx = Some(i);
                    }
                });
            }
            if let Some(i) = remove_idx {
                cfg.custom_games.remove(i);
                dirty = true;
            }
        });

        ui.add_space(12.0);
        if ui
            .add(egui::Button::new(RichText::new("Salvar e aplicar configurações").strong().color(Color32::WHITE)).fill(ACCENT))
            .clicked()
            || dirty
        {
            app.apply_config(cfg);
        }
    });
}

fn section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    Frame::NONE
        .fill(CARD_BG)
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0, Color32::from_rgb(42, 46, 62)))
        .inner_margin(14.0)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).strong().size(15.0));
            ui.add_space(8.0);
            body(ui);
        });
}
