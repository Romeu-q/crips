//! Writer thread: maintains the replay ring buffer, saves clips asynchronously,
//! and handles continuous manual recordings simultaneously.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread::{self, JoinHandle};

use anyhow::Result;
use chrono::Local;
use crossbeam_channel::{Receiver, Sender, select};
use tracing::{info, warn};

use crate::buffer::ring::ReplayRing;
use crate::config::Config;
use crate::mf;
use crate::mux::mp4::{self, Mp4Writer};
use crate::packet::{EncodedPacket, PipelineMsg, StreamFormats, Track};

pub enum WriterCmd {
    SaveClip { game: Option<String>, seconds: Option<u32> },
    StartRecording { game: Option<String>, include_buffer: bool },
    StopRecording,
    UpdateReplaySeconds(u32),
    UpdateClipsDir(PathBuf),
    Shutdown,
}

#[derive(Clone, Debug)]
pub enum SessionEvent {
    ClipSaved { path: PathBuf, duration_secs: f32 },
    RecordingStarted { path: PathBuf },
    RecordingStopped { path: PathBuf, duration_secs: f32 },
    Error(String),
}

struct ActiveRecording {
    writer: Option<Mp4Writer>,
    path: PathBuf,
    base_pts: Option<i64>,
    last_pts: i64,
    waiting_keyframe: bool,
}

pub fn spawn_writer_thread(
    cfg: Config,
    pkt_rx: Receiver<PipelineMsg>,
    cmd_rx: Receiver<WriterCmd>,
    evt_tx: Sender<SessionEvent>,
    ring_bytes: Arc<AtomicUsize>,
    is_recording: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("crips-writer".into())
        .spawn(move || {
            let _com = mf::com_init();
            run_writer(cfg, pkt_rx, cmd_rx, evt_tx, ring_bytes, is_recording);
        })
        .expect("spawn writer thread")
}

fn run_writer(
    mut cfg: Config,
    pkt_rx: Receiver<PipelineMsg>,
    cmd_rx: Receiver<WriterCmd>,
    evt_tx: Sender<SessionEvent>,
    ring_bytes: Arc<AtomicUsize>,
    is_recording: Arc<AtomicBool>,
) {
    let mut ring = ReplayRing::new(cfg.replay_seconds);
    let mut formats = StreamFormats::default();
    let mut rec: Option<ActiveRecording> = None;

    loop {
        select! {
            recv(pkt_rx) -> msg => {
                match msg {
                    Ok(PipelineMsg::Format(track, blob)) => {
                        formats.set(track, blob);
                    }
                    Ok(PipelineMsg::Packet(pkt)) => {
                        if let Some(r) = rec.as_mut()
                            && let Err(e) = feed_recording(r, &formats, &pkt) {
                                warn!("erro na gravação manual: {e:#}");
                                let _ = evt_tx.send(SessionEvent::Error(format!("Erro na gravação: {e:#}")));
                                rec = None;
                                is_recording.store(false, Ordering::Relaxed);
                            }
                        ring.push(pkt);
                        ring_bytes.store(ring.bytes(), Ordering::Relaxed);
                    }
                    Ok(PipelineMsg::Error(e)) => {
                        let _ = evt_tx.send(SessionEvent::Error(e));
                    }
                    Err(_) => break,
                }
            }
            recv(cmd_rx) -> cmd => {
                match cmd {
                    Ok(WriterCmd::SaveClip { game, seconds }) => {
                        let secs = seconds.unwrap_or(cfg.replay_seconds);
                        if formats.video.is_none() {
                            let _ = evt_tx.send(SessionEvent::Error("Buffer ainda inicializando, tente em 1 segundo.".into()));
                            continue;
                        }
                        match ring.snapshot(secs, formats.clone()) {
                            Some(snap) => {
                                let path = build_output_path(&cfg.clips_dir, game.as_deref(), false);
                                let tx = evt_tx.clone();
                                thread::Builder::new()
                                    .name("crips-save-clip".into())
                                    .spawn(move || {
                                        let _com = mf::com_init();
                                        let dur = snap.duration_hns as f32 / crate::clock::HNS_PER_SEC as f32;
                                        match mp4::write_snapshot(&path, &snap) {
                                            Ok(()) => {
                                                info!("clipe salvo: {} ({dur:.1}s)", path.display());
                                                let _ = tx.send(SessionEvent::ClipSaved { path, duration_secs: dur });
                                            }
                                            Err(e) => {
                                                warn!("falha ao salvar clipe: {e:#}");
                                                let _ = tx.send(SessionEvent::Error(format!("Falha ao salvar clipe: {e:#}")));
                                            }
                                        }
                                    })
                                    .ok();
                            }
                            None => {
                                let _ = evt_tx.send(SessionEvent::Error("Buffer vazio, nada para salvar ainda.".into()));
                            }
                        }
                    }
                    Ok(WriterCmd::StartRecording { game, include_buffer }) => {
                        if rec.is_some() {
                            continue;
                        }
                        if formats.video.is_none() {
                            let _ = evt_tx.send(SessionEvent::Error("Captura ainda inicializando.".into()));
                            continue;
                        }
                        let path = build_output_path(&cfg.clips_dir, game.as_deref(), true);
                        match start_recording(&path, &formats, &ring, cfg.replay_seconds, include_buffer) {
                            Ok(active) => {
                                info!("gravação iniciada: {}", path.display());
                                is_recording.store(true, Ordering::Relaxed);
                                let _ = evt_tx.send(SessionEvent::RecordingStarted { path: active.path.clone() });
                                rec = Some(active);
                            }
                            Err(e) => {
                                warn!("falha ao iniciar gravação: {e:#}");
                                let _ = evt_tx.send(SessionEvent::Error(format!("Falha ao iniciar gravação: {e:#}")));
                            }
                        }
                    }
                    Ok(WriterCmd::StopRecording) => {
                        if let Some(active) = rec.take() {
                            finish_recording(active, &evt_tx);
                            is_recording.store(false, Ordering::Relaxed);
                        }
                    }
                    Ok(WriterCmd::UpdateReplaySeconds(s)) => {
                        cfg.replay_seconds = s;
                        ring.set_window_seconds(s);
                        ring_bytes.store(ring.bytes(), Ordering::Relaxed);
                    }
                    Ok(WriterCmd::UpdateClipsDir(dir)) => {
                        cfg.clips_dir = dir;
                    }
                    Ok(WriterCmd::Shutdown) | Err(_) => break,
                }
            }
        }
    }

    if let Some(active) = rec.take() {
        finish_recording(active, &evt_tx);
        is_recording.store(false, Ordering::Relaxed);
    }
}

fn start_recording(
    path: &Path,
    formats: &StreamFormats,
    ring: &ReplayRing,
    replay_secs: u32,
    include_buffer: bool,
) -> Result<ActiveRecording> {
    if include_buffer
        && let Some(snap) = ring.snapshot(replay_secs, formats.clone()) {
            let mut w = Mp4Writer::create(path, formats)?;
            w.begin()?;
            for p in &snap.packets {
                w.write(p)?;
            }
            return Ok(ActiveRecording {
                writer: Some(w),
                path: path.to_path_buf(),
                base_pts: Some(snap.base_pts),
                last_pts: snap.duration_hns,
                waiting_keyframe: false,
            });
        }
    Ok(ActiveRecording {
        writer: None,
        path: path.to_path_buf(),
        base_pts: None,
        last_pts: 0,
        waiting_keyframe: true,
    })
}

fn feed_recording(rec: &mut ActiveRecording, formats: &StreamFormats, pkt: &EncodedPacket) -> Result<()> {
    if rec.waiting_keyframe {
        if pkt.track != Track::Video || !pkt.keyframe {
            return Ok(());
        }
        let mut w = Mp4Writer::create(&rec.path, formats)?;
        w.begin()?;
        rec.writer = Some(w);
        rec.base_pts = Some(pkt.pts);
        rec.waiting_keyframe = false;
    }
    let Some(base) = rec.base_pts else { return Ok(()) };
    if pkt.pts < base {
        return Ok(());
    }
    let mut adj = pkt.clone();
    adj.pts -= base;
    rec.last_pts = rec.last_pts.max(adj.pts + adj.duration);
    if let Some(w) = rec.writer.as_mut() {
        w.write(&adj)?;
    }
    Ok(())
}

fn finish_recording(mut rec: ActiveRecording, evt_tx: &Sender<SessionEvent>) {
    let dur = rec.last_pts as f32 / crate::clock::HNS_PER_SEC as f32;
    if let Some(w) = rec.writer.take() {
        match w.finish() {
            Ok(()) => {
                info!("gravação finalizada: {} ({dur:.1}s)", rec.path.display());
                let _ = evt_tx.send(SessionEvent::RecordingStopped { path: rec.path, duration_secs: dur });
            }
            Err(e) => {
                warn!("erro ao finalizar gravação: {e:#}");
                let _ = evt_tx.send(SessionEvent::Error(format!("Erro ao finalizar gravação: {e:#}")));
            }
        }
    } else {
        let _ = evt_tx.send(SessionEvent::Error("Gravação cancelada antes de receber vídeo.".into()));
    }
}

pub fn sanitize_filename(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();
    let trimmed = cleaned.trim().trim_matches('.');
    if trimmed.is_empty() { "Desktop".into() } else { trimmed.to_string() }
}

pub fn build_output_path(clips_dir: &Path, game: Option<&str>, is_recording: bool) -> PathBuf {
    let game_name = sanitize_filename(game.unwrap_or("Desktop"));
    let ts = Local::now().format("%Y-%m-%d %H-%M-%S");
    let suffix = if is_recording { " (REC)" } else { "" };
    clips_dir.join(&game_name).join(format!("{game_name} {ts}{suffix}.mp4"))
}
