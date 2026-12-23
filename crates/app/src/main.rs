//! Crips desktop application: egui GUI + system tray + global hotkeys + automatic game detection.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hotkeys;
mod overlay;
mod sound;
mod tray;
mod ui;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use eframe::egui::{self, Color32, RichText};
use crips_core::audio::wasapi::{AudioDeviceInfo, enumerate_input_devices};
use crips_core::autostart::set_autostart;
use crips_core::config::{BufferMode, CaptureMode, Config};
use crips_core::d3d::{MonitorInfo, enumerate_monitors};
use crips_core::detect::{DetectedGame, GameDetector};
use crips_core::library::{ClipEntry, RgbaImage, extract_thumbnail, scan_clips};
use crips_core::pipeline::writer_thread::SessionEvent;
use crips_core::player::ClipPlayer;
use crips_core::session::Session;
use tracing::{info, warn};
use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
use windows::Win32::System::Threading::CreateMutexW;
use windows::core::HSTRING;

#[link(name = "user32")]
unsafe extern "system" {
    fn MessageBeep(u_type: u32) -> i32;
}

use crate::hotkeys::{HotkeyAction, HotkeyController};
use crate::overlay::{OverlayAccent, OverlayNotifier};
use crate::sound::SoundKind;
use crate::tray::{TrayAction, TrayController, TrayStatus};
use crate::ui::{ACCENT, GREEN, MUTED, RED};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Home,
    Library,
    Player,
    Settings,
}

pub struct CripsApp {
    pub cfg: Config,
    pub tab: Tab,
    pub session: Option<Session>,
    pub user_paused: bool,
    pub detector: GameDetector,
    pub current_game: Option<DetectedGame>,
    last_game_poll: Instant,
    last_focus_poll: Instant,

    hotkeys: Option<HotkeyController>,
    tray: Option<TrayController>,
    pub overlay: OverlayNotifier,
    quitting: bool,

    // FPS measurement
    last_fps_sample: Instant,
    last_frames: u64,
    pub measured_fps: f32,

    // Hardware lists for Settings
    pub monitors: Vec<MonitorInfo>,
    pub mics: Vec<AudioDeviceInfo>,
    pub new_game_exe: String,
    pub new_game_name: String,

    // Library & async thumbnails
    pub clips: Vec<ClipEntry>,
    pub lib_search: String,
    pub lib_game_filter: Option<String>,
    pub renaming_path: Option<PathBuf>,
    pub rename_buf: String,
    pub thumbs: HashMap<PathBuf, Option<egui::TextureHandle>>,
    thumb_requested: HashSet<PathBuf>,
    thumb_tx: Sender<(PathBuf, Option<RgbaImage>)>,
    thumb_rx: Receiver<(PathBuf, Option<RgbaImage>)>,

    // Player & trim
    pub player_clip: Option<ClipEntry>,
    pub player: Option<ClipPlayer>,
    pub player_tex: Option<egui::TextureHandle>,
    pub player_volume: f32,
    pub trim_start: f64,
    pub trim_end: f64,

    // Toast notification
    toast_msg: Option<(String, bool, Instant)>,
}

impl CripsApp {
    fn new(cc: &eframe::CreationContext<'_>, start_minimized: bool) -> Self {
        ui::apply_theme(&cc.egui_ctx);
        let cfg = Config::load_or_default();
        let monitors = enumerate_monitors().unwrap_or_default();
        let mics = enumerate_input_devices().unwrap_or_default();
        let hotkeys = HotkeyController::new(&cfg.hotkey_clip, &cfg.hotkey_record).ok();
        let tray = TrayController::new().ok();
        let overlay = OverlayNotifier::spawn();
        let detector = GameDetector::new(&cfg.custom_games);
        let clips = scan_clips(&cfg.clips_dir);
        let (thumb_tx, thumb_rx) = unbounded();

        let mut app = Self {
            cfg,
            tab: Tab::Home,
            session: None,
            user_paused: false,
            detector,
            current_game: None,
            last_game_poll: Instant::now() - Duration::from_secs(10),
            last_focus_poll: Instant::now() - Duration::from_secs(1),
            hotkeys,
            tray,
            overlay,
            quitting: false,
            last_fps_sample: Instant::now(),
            last_frames: 0,
            measured_fps: 0.0,
            monitors,
            mics,
            new_game_exe: String::new(),
            new_game_name: String::new(),
            clips,
            lib_search: String::new(),
            lib_game_filter: None,
            renaming_path: None,
            rename_buf: String::new(),
            thumbs: HashMap::new(),
            thumb_requested: HashSet::new(),
            thumb_tx,
            thumb_rx,
            player_clip: None,
            player: None,
            player_tex: None,
            player_volume: 0.8,
            trim_start: 0.0,
            trim_end: 0.0,
            toast_msg: None,
        };

        if app.cfg.buffer_mode == BufferMode::Always {
            app.start_session();
        }
        if start_minimized {
            cc.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
        app
    }

    pub fn toast(&mut self, msg: &str, is_error: bool) {
        if is_error {
            warn!("{msg}");
        } else {
            info!("{msg}");
        }
        self.toast_msg = Some((msg.to_string(), is_error, Instant::now()));
    }

    pub fn play_sound(&self, kind: SoundKind) {
        if self.cfg.play_sounds {
            sound::play(kind);
        }
    }

    fn start_session(&mut self) {
        if self.session.is_some() {
            return;
        }
        match Session::start(&self.cfg) {
            Ok(s) => {
                self.session = Some(s);
                self.last_frames = 0;
                self.last_fps_sample = Instant::now();
                info!("sessão de captura iniciada");
            }
            Err(e) => self.toast(&format!("Falha ao iniciar captura: {e:#}"), true),
        }
    }

    fn stop_session(&mut self) {
        if let Some(s) = self.session.take() {
            s.stop();
            self.measured_fps = 0.0;
        }
    }

    pub fn trigger_save_clip(&mut self) {
        let Some(s) = &self.session else {
            self.toast("Buffer pausado. Inicie o buffer primeiro.", true);
            return;
        };
        let game = self.current_game.as_ref().map(|g| g.name.clone());
        if let Err(e) = s.save_clip(game, None) {
            self.toast(&format!("Erro ao salvar clipe: {e}"), true);
        }
    }

    pub fn trigger_toggle_record(&mut self) {
        let Some(s) = &self.session else {
            self.toast("Buffer pausado. Inicie o buffer primeiro.", true);
            return;
        };
        if s.is_recording() {
            let _ = s.stop_recording();
        } else {
            let game = self.current_game.as_ref().map(|g| g.name.clone());
            let _ = s.start_recording(game, self.cfg.record_include_buffer);
        }
    }

    pub fn trigger_toggle_buffer(&mut self) {
        if self.session.is_some() {
            self.user_paused = true;
            self.stop_session();
            self.toast("Replay buffer pausado", false);
        } else {
            self.user_paused = false;
            self.start_session();
            self.toast("Replay buffer ativo", false);
        }
    }

    pub fn refresh_library(&mut self) {
        self.clips = scan_clips(&self.cfg.clips_dir);
    }

    pub fn request_thumbnail(&mut self, path: &Path) {
        if self.thumbs.contains_key(path) || self.thumb_requested.contains(path) {
            return;
        }
        self.thumb_requested.insert(path.to_path_buf());
        let p = path.to_path_buf();
        let tx = self.thumb_tx.clone();
        std::thread::spawn(move || {
            let img = extract_thumbnail(&p, 320).ok();
            let _ = tx.send((p, img));
        });
    }

    pub fn open_in_player(&mut self, clip: ClipEntry) {
        self.close_player();
        match ClipPlayer::open(&clip.path) {
            Ok(p) => {
                p.set_volume(self.player_volume as f64);
                p.play();
                self.trim_start = 0.0;
                self.trim_end = clip.duration_secs.max(0.1);
                self.player = Some(p);
                self.player_clip = Some(clip);
                self.tab = Tab::Player;
            }
            Err(e) => self.toast(&format!("Falha ao abrir player: {e:#}"), true),
        }
    }

    pub fn close_player(&mut self) {
        self.player = None;
        self.player_tex = None;
        self.player_clip = None;
    }

    pub fn apply_config(&mut self, mut new_cfg: Config) {
        new_cfg.sanitize();
        let restart_capture = self.cfg.capture_settings_differ(&new_cfg);
        let hotkeys_changed =
            self.cfg.hotkey_clip != new_cfg.hotkey_clip || self.cfg.hotkey_record != new_cfg.hotkey_record;
        let autostart_changed = self.cfg.start_with_windows != new_cfg.start_with_windows;
        let clips_dir_changed = self.cfg.clips_dir != new_cfg.clips_dir;

        if autostart_changed
            && let Err(e) = set_autostart(new_cfg.start_with_windows) {
                self.toast(&format!("Erro ao configurar início com Windows: {e}"), true);
            }
        if hotkeys_changed
            && let Some(hk) = self.hotkeys.as_mut() {
                hk.update(&new_cfg.hotkey_clip, &new_cfg.hotkey_record);
            }
        if clips_dir_changed
            && let Some(s) = &self.session {
                let _ = s.update_clips_dir(new_cfg.clips_dir.clone());
            }
        if self.cfg.custom_games != new_cfg.custom_games {
            self.detector = GameDetector::new(&new_cfg.custom_games);
        }

        self.cfg = new_cfg;
        let _ = self.cfg.save_default();

        if restart_capture && self.session.is_some() {
            self.stop_session();
            self.start_session();
            self.toast("Configurações aplicadas (captura reiniciada)", false);
        }
        if clips_dir_changed {
            self.refresh_library();
        }
    }

    fn poll_background(&mut self, ctx: &egui::Context) {
        // 1. Hotkeys
        if let Some(hk) = &self.hotkeys {
            for act in hk.poll() {
                match act {
                    HotkeyAction::SaveClip => self.trigger_save_clip(),
                    HotkeyAction::ToggleRecord => self.trigger_toggle_record(),
                }
            }
        }

        // 2. Tray
        if let Some(tray) = &self.tray {
            for act in tray.poll() {
                match act {
                    TrayAction::ShowWindow => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    TrayAction::SaveClip => self.trigger_save_clip(),
                    TrayAction::ToggleRecord => self.trigger_toggle_record(),
                    TrayAction::ToggleBuffer => self.trigger_toggle_buffer(),
                    TrayAction::Quit => {
                        self.quitting = true;
                        self.stop_session();
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
        }

        // 3. Session events
        let mut events = Vec::new();
        if let Some(s) = &self.session {
            while let Ok(ev) = s.events().try_recv() {
                events.push(ev);
            }
        }
        for ev in events {
            match ev {
                SessionEvent::ClipSaved { path, duration_secs } => {
                    self.play_sound(SoundKind::ClipSaved);
                    let game = self
                        .current_game
                        .as_ref()
                        .map(|g| g.name.as_str())
                        .unwrap_or("Desktop");
                    self.overlay.show(
                        "Clipe salvo!",
                        format!("{game}  •  {duration_secs:.0}s"),
                        OverlayAccent::Green,
                    );
                    let fname = path.file_name().unwrap_or_default().to_string_lossy();
                    self.toast(&format!("Clipe salvo ({duration_secs:.0}s): {fname}"), false);
                    self.refresh_library();
                }
                SessionEvent::RecordingStarted { .. } => {
                    self.play_sound(SoundKind::RecStart);
                    self.overlay.show(
                        "Gravação iniciada",
                        format!("Aperte {} para parar", self.cfg.hotkey_record),
                        OverlayAccent::Red,
                    );
                    self.toast("Gravação completa iniciada", false);
                }
                SessionEvent::RecordingStopped { path, duration_secs } => {
                    self.play_sound(SoundKind::RecStop);
                    self.overlay.show(
                        "Gravação salva!",
                        format!("{duration_secs:.0}s gravados"),
                        OverlayAccent::Purple,
                    );
                    let fname = path.file_name().unwrap_or_default().to_string_lossy();
                    self.toast(&format!("Gravação salva ({duration_secs:.0}s): {fname}"), false);
                    self.refresh_library();
                }
                SessionEvent::Error(e) => self.toast(&e, true),
            }
        }

        // 4. Thumbnails ready
        while let Ok((path, maybe_img)) = self.thumb_rx.try_recv() {
            let tex = maybe_img.map(|img| {
                let color = egui::ColorImage::from_rgba_unmultiplied(
                    [img.width as usize, img.height as usize],
                    &img.rgba,
                );
                ctx.load_texture(
                    format!("thumb_{}", path.display()),
                    color,
                    egui::TextureOptions::LINEAR,
                )
            });
            self.thumbs.insert(path, tex);
        }

        // 5a. Fast foreground focus + crop update (every 100ms) for GameOnly mode
        if self.last_focus_poll.elapsed() >= Duration::from_millis(100) {
            self.last_focus_poll = Instant::now();
            if let Some(s) = &self.session {
                match self.cfg.capture_mode {
                    CaptureMode::FullMonitor => s.set_capture_target(true, None),
                    CaptureMode::GameOnly => {
                        if let Some((game, rect)) = self.detector.poll_foreground_game() {
                            if self.current_game.as_ref() != Some(&game) {
                                info!("jogo em foco: {} ({})", game.name, game.exe);
                                self.current_game = Some(game);
                            }
                            s.set_capture_target(true, Some(rect));
                        } else {
                            s.set_capture_target(false, None);
                        }
                    }
                }
            }
        }

        // 5b. Game detection every 2s (includes background windows via EnumWindows)
        if self.last_game_poll.elapsed() >= Duration::from_secs(2) {
            self.last_game_poll = Instant::now();
            let detected = self.detector.poll();
            if detected != self.current_game {
                if let Some(g) = &detected {
                    info!("jogo detectado: {} ({})", g.name, g.exe);
                }
                self.current_game = detected;
            }
            if !self.user_paused && self.cfg.buffer_mode == BufferMode::OnlyWhenGameDetected {
                if self.current_game.is_some() && self.session.is_none() {
                    self.start_session();
                } else if self.current_game.is_none()
                    && self.session.as_ref().is_some_and(|s| !s.is_recording())
                {
                    self.stop_session();
                }
            }
        }

        // 6. FPS counter (every 1s)
        if let Some(s) = &self.session {
            let dt = self.last_fps_sample.elapsed().as_secs_f32();
            if dt >= 1.0 {
                let f = s.stats().frames_encoded;
                self.measured_fps = (f.saturating_sub(self.last_frames)) as f32 / dt;
                self.last_frames = f;
                self.last_fps_sample = Instant::now();
            }
        }

        // 7. Tray badge color
        let status = match &self.session {
            None => TrayStatus::Idle,
            Some(s) if s.is_recording() => TrayStatus::Recording,
            Some(_) => TrayStatus::Buffering,
        };
        if let Some(t) = self.tray.as_mut() {
            t.set_status(status);
        }
    }
}

impl eframe::App for CripsApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.poll_background(&ctx);

        // Minimize to tray on close unless the user chose Quit from tray.
        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting && self.tray.is_some() {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }

        // Left sidebar
        egui::Panel::left("sidebar").resizable(false).exact_size(175.0).show(ui, |ui| {
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("●").color(ACCENT).size(18.0));
                ui.label(RichText::new("Crips").strong().size(20.0));
            });
            ui.add_space(16.0);

            nav_btn(ui, &mut self.tab, Tab::Home, "🏠  Início");
            if nav_btn(ui, &mut self.tab, Tab::Library, "🎬  Biblioteca") {
                self.refresh_library();
            }
            nav_btn(ui, &mut self.tab, Tab::Player, "▶  Player / Corte");
            nav_btn(ui, &mut self.tab, Tab::Settings, "⚙  Configurações");

            ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                ui.add_space(8.0);
                if ui.button("Sair do Crips").clicked() {
                    self.quitting = true;
                    self.stop_session();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.label(RichText::new("F8 Clipe • F9 Gravar").small().color(MUTED));
            });
        });

        // Bottom toast bar
        if let Some((msg, is_err, ts)) = &self.toast_msg
            && ts.elapsed() < Duration::from_secs(5) {
                egui::Panel::bottom("toast").show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let col = if *is_err { RED } else { GREEN };
                        ui.label(RichText::new("●").color(col));
                        ui.label(msg);
                    });
                });
            }

        // Main content
        egui::CentralPanel::default().show(ui, |ui| {
            ui.add_space(6.0);
            match self.tab {
                Tab::Home => ui::home::draw(self, ui),
                Tab::Library => ui::library::draw(self, ui),
                Tab::Player => ui::player::draw(self, ui, &ctx),
                Tab::Settings => ui::settings::draw(self, ui),
            }
        });

        // Keep polling hotkeys/tray/events smoothly even when idle.
        ctx.request_repaint_after(Duration::from_millis(100));
    }
}

fn nav_btn(ui: &mut egui::Ui, current: &mut Tab, target: Tab, label: &str) -> bool {
    let active = *current == target;
    let btn = egui::Button::new(RichText::new(label).size(14.0).color(if active { Color32::WHITE } else { Color32::LIGHT_GRAY }))
        .fill(if active { ACCENT } else { Color32::TRANSPARENT })
        .min_size(egui::vec2(155.0, 34.0));
    if ui.add(btn).clicked() {
        *current = target;
        true
    } else {
        false
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    // Enforce single instance via named Windows mutex.
    let mutex_name = HSTRING::from("Global\\CripsSingleInstanceMutex");
    let _mutex = unsafe { CreateMutexW(None, true, &mutex_name)? };
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = MessageBeep(0); // MB_OK
        }
        return Ok(());
    }

    // Do NOT call CoInitializeEx(COINIT_MULTITHREADED) on the UI thread:
    // winit requires STA (OleInitialize) for the main window.
    let start_minimized = std::env::args().any(|a| a == "--minimized");

    let icon_rgba = include_bytes!("../../../assets/icon_64.rgba").to_vec();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1080.0, 680.0])
            .with_min_inner_size([820.0, 520.0])
            .with_title("Crips")
            .with_icon(egui::IconData { rgba: icon_rgba, width: 64, height: 64 }),
        ..Default::default()
    };

    eframe::run_native(
        "Crips",
        options,
        Box::new(move |cc| Ok(Box::new(CripsApp::new(cc, start_minimized)))),
    )
    .map_err(|e| anyhow::anyhow!("eframe error: {e}"))
}
