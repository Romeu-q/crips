//! High-level capture session orchestrating video, audio and writer threads.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::JoinHandle;

use anyhow::Result;
use crossbeam_channel::{Receiver, Sender, unbounded};

use crate::clock::PausableClock;
use crate::config::{CaptureMode, Config};
use crate::pipeline::audio_thread::{AudioVolumes, spawn_audio_thread};
use crate::pipeline::video_thread::{CaptureTarget, VideoStats, spawn_video_thread};
use crate::pipeline::writer_thread::{SessionEvent, WriterCmd, spawn_writer_thread};

#[derive(Clone, Debug)]
pub struct SessionStats {
    pub frames_encoded: u64,
    pub frames_dropped: u64,
    pub ring_bytes: usize,
    pub encoder_name: String,
    pub hardware: bool,
    pub is_recording: bool,
}

pub struct Session {
    stop: Arc<AtomicBool>,
    clock: Arc<PausableClock>,
    target: Arc<parking_lot::RwLock<CaptureTarget>>,
    cmd_tx: Sender<WriterCmd>,
    evt_rx: Receiver<SessionEvent>,
    video_stats: Arc<VideoStats>,
    volumes: Arc<AudioVolumes>,
    ring_bytes: Arc<AtomicUsize>,
    is_recording: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Session {
    pub fn start(cfg: &Config) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let start_paused = cfg.capture_mode == CaptureMode::GameOnly;
        let clock = Arc::new(PausableClock::new(start_paused));
        let target = Arc::new(parking_lot::RwLock::new(CaptureTarget::default()));
        let (pkt_tx, pkt_rx) = crossbeam_channel::bounded(512);
        let (cmd_tx, cmd_rx) = unbounded();
        let (evt_tx, evt_rx) = unbounded();

        let video_stats = Arc::new(VideoStats::default());
        let volumes = Arc::new(AudioVolumes::new(cfg.game_volume, cfg.mic_volume));
        let ring_bytes = Arc::new(AtomicUsize::new(0));
        let is_recording = Arc::new(AtomicBool::new(false));

        let writer_handle = spawn_writer_thread(
            cfg.clone(),
            pkt_rx,
            cmd_rx,
            evt_tx,
            ring_bytes.clone(),
            is_recording.clone(),
        );
        let video_handle = spawn_video_thread(
            cfg.clone(),
            clock.clone(),
            target.clone(),
            pkt_tx.clone(),
            stop.clone(),
            video_stats.clone(),
        );
        let mut threads = vec![video_handle];
        if let Some(audio_handle) =
            spawn_audio_thread(cfg.clone(), clock.clone(), pkt_tx, stop.clone(), volumes.clone())
        {
            threads.push(audio_handle);
        }
        threads.push(writer_handle);

        Ok(Self {
            stop,
            clock,
            target,
            cmd_tx,
            evt_rx,
            video_stats,
            volumes,
            ring_bytes,
            is_recording,
            threads,
        })
    }

    /// Update capture active state (for Alt-Tab pausing) and optional game window crop rect.
    pub fn set_capture_target(&self, active: bool, crop_screen_rect: Option<[i32; 4]>) {
        self.target.write().crop_screen_rect = crop_screen_rect;
        self.clock.set_paused(!active);
    }

    pub fn is_paused_alt_tab(&self) -> bool {
        self.clock.is_paused()
    }

    pub fn save_clip(&self, game: Option<String>, seconds: Option<u32>) -> Result<()> {
        self.cmd_tx.send(WriterCmd::SaveClip { game, seconds })?;
        Ok(())
    }

    pub fn start_recording(&self, game: Option<String>, include_buffer: bool) -> Result<()> {
        self.cmd_tx.send(WriterCmd::StartRecording { game, include_buffer })?;
        Ok(())
    }

    pub fn stop_recording(&self) -> Result<()> {
        self.cmd_tx.send(WriterCmd::StopRecording)?;
        Ok(())
    }

    pub fn update_replay_seconds(&self, seconds: u32) -> Result<()> {
        self.cmd_tx.send(WriterCmd::UpdateReplaySeconds(seconds))?;
        Ok(())
    }

    pub fn update_clips_dir(&self, dir: PathBuf) -> Result<()> {
        self.cmd_tx.send(WriterCmd::UpdateClipsDir(dir))?;
        Ok(())
    }

    pub fn set_volumes(&self, game: f32, mic: f32) {
        self.volumes.set_game(game);
        self.volumes.set_mic(mic);
    }

    pub fn events(&self) -> &Receiver<SessionEvent> {
        &self.evt_rx
    }

    pub fn is_recording(&self) -> bool {
        self.is_recording.load(Ordering::Relaxed)
    }

    pub fn stats(&self) -> SessionStats {
        SessionStats {
            frames_encoded: self.video_stats.frames_encoded.load(Ordering::Relaxed),
            frames_dropped: self.video_stats.frames_dropped.load(Ordering::Relaxed),
            ring_bytes: self.ring_bytes.load(Ordering::Relaxed),
            encoder_name: self.video_stats.encoder_name.read().clone(),
            hardware: self.video_stats.hardware.load(Ordering::Relaxed),
            is_recording: self.is_recording(),
        }
    }

    pub fn stop(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.cmd_tx.send(WriterCmd::Shutdown);
        for h in self.threads.drain(..) {
            let _ = h.join();
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop_inner();
    }
}
