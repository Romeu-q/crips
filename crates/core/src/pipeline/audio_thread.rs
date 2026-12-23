//! Audio thread: captures WASAPI loopback + microphone, resamples to 48 kHz stereo,
//! mixes (or splits into separate tracks), encodes to AAC and publishes to PacketBus.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;
use crossbeam_channel::Sender;
use tracing::{info, warn};

use crate::audio::mixer::{AAC_FRAME_DURATION_HNS, AAC_FRAME_SAMPLES, SourceQueue, mix_to_pcm16, scale_to_pcm16};
use crate::audio::resample::{StereoResampler, decode_to_stereo_f32};
use crate::audio::wasapi::{WasapiCapture, format_label};
use crate::clock::PausableClock;
use crate::config::{AudioMode, Config};
use crate::encode::audio::AudioEncoder;
use crate::mf;
use crate::packet::{EncodedPacket, PipelineMsg, Track};

/// Live-adjustable audio volumes (stored as `f32::to_bits`).
pub struct AudioVolumes {
    game_bits: AtomicU32,
    mic_bits: AtomicU32,
}

impl AudioVolumes {
    pub fn new(game: f32, mic: f32) -> Self {
        Self {
            game_bits: AtomicU32::new(game.to_bits()),
            mic_bits: AtomicU32::new(mic.to_bits()),
        }
    }
    pub fn game(&self) -> f32 {
        f32::from_bits(self.game_bits.load(Ordering::Relaxed))
    }
    pub fn mic(&self) -> f32 {
        f32::from_bits(self.mic_bits.load(Ordering::Relaxed))
    }
    pub fn set_game(&self, v: f32) {
        self.game_bits.store(v.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }
    pub fn set_mic(&self, v: f32) {
        self.mic_bits.store(v.clamp(0.0, 2.0).to_bits(), Ordering::Relaxed);
    }
}

pub fn spawn_audio_thread(
    cfg: Config,
    clock: Arc<PausableClock>,
    tx: Sender<PipelineMsg>,
    stop: Arc<AtomicBool>,
    volumes: Arc<AudioVolumes>,
) -> Option<JoinHandle<()>> {
    if !cfg.capture_system_audio && !cfg.capture_mic {
        return None;
    }
    Some(
        thread::Builder::new()
            .name("crips-audio".into())
            .spawn(move || {
                let _com = mf::com_init();
                if let Err(e) = run_audio_loop(&cfg, &clock, &tx, &stop, &volumes) {
                    warn!("audio thread error: {e:#}");
                    let _ = tx.send(PipelineMsg::Error(format!("Erro no áudio: {e:#}")));
                }
            })
            .expect("spawn audio thread"),
    )
}

fn run_audio_loop(
    cfg: &Config,
    clock: &PausableClock,
    tx: &Sender<PipelineMsg>,
    stop: &Arc<AtomicBool>,
    volumes: &Arc<AudioVolumes>,
) -> Result<()> {
    mf::mf_startup()?;

    let mut game_cap = if cfg.capture_system_audio {
        match WasapiCapture::open_loopback() {
            Ok(c) => {
                info!("áudio do sistema: {}", format_label(c.format));
                Some(c)
            }
            Err(e) => {
                warn!("falha ao abrir loopback: {e:#}");
                None
            }
        }
    } else {
        None
    };

    let mut mic_cap = if cfg.capture_mic {
        match WasapiCapture::open_microphone(cfg.mic_device_id.as_deref()) {
            Ok(c) => {
                info!("microfone: {}", format_label(c.format));
                Some(c)
            }
            Err(e) => {
                warn!("falha ao abrir microfone: {e:#}");
                None
            }
        }
    } else {
        None
    };

    if game_cap.is_none() && mic_cap.is_none() {
        warn!("nenhuma fonte de áudio disponível, continuando sem áudio");
        return Ok(());
    }

    let separate = cfg.audio_mode == AudioMode::SeparateTracks && game_cap.is_some() && mic_cap.is_some();

    let mut enc0 = AudioEncoder::new(cfg.audio_bitrate_kbps)?;
    let _ = tx.send(PipelineMsg::Format(Track::Audio(0), enc0.format_blob.clone()));

    let mut enc1 = if separate {
        let e = AudioEncoder::new(cfg.audio_bitrate_kbps)?;
        let _ = tx.send(PipelineMsg::Format(Track::Audio(1), e.format_blob.clone()));
        Some(e)
    } else {
        None
    };

    let mut game_rs = game_cap.as_ref().map(|c| StereoResampler::new(c.format.sample_rate));
    let mut mic_rs = mic_cap.as_ref().map(|c| StereoResampler::new(c.format.sample_rate));
    let mut game_q = SourceQueue::new(300);
    let mut mic_q = SourceQueue::new(300);

    let mut scratch_dec = Vec::with_capacity(4096);
    let mut scratch_rs = Vec::with_capacity(4096);
    let mut game_block = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
    let mut mic_block = vec![0.0f32; AAC_FRAME_SAMPLES * 2];
    let mut aac_out = Vec::with_capacity(4);

    let mut next_pts = clock.now();
    let mut reopen_cooldown = 0u32;

    while !stop.load(Ordering::Relaxed) {
        let paused = clock.is_paused();

        // Drain WASAPI buffers from both sources (discard while paused so queues don't stale).
        if let Some(cap) = game_cap.as_ref() {
            let fmt = cap.format;
            let rs = game_rs.as_mut().unwrap();
            let res = cap.read_packets(|raw, frames, silent, _| {
                if paused {
                    return;
                }
                if silent {
                    scratch_dec.clear();
                    scratch_dec.resize(frames * 2, 0.0);
                } else {
                    decode_to_stereo_f32(raw, fmt, frames, &mut scratch_dec);
                }
                scratch_rs.clear();
                rs.resample(&scratch_dec, &mut scratch_rs);
                game_q.push(&scratch_rs);
            });
            if res.is_err() {
                warn!("dispositivo de saída mudou, reabrindo loopback...");
                game_cap = None;
                reopen_cooldown = 25;
            }
        }

        if let Some(cap) = mic_cap.as_ref() {
            let fmt = cap.format;
            let rs = mic_rs.as_mut().unwrap();
            let res = cap.read_packets(|raw, frames, silent, _| {
                if paused {
                    return;
                }
                if silent {
                    scratch_dec.clear();
                    scratch_dec.resize(frames * 2, 0.0);
                } else {
                    decode_to_stereo_f32(raw, fmt, frames, &mut scratch_dec);
                }
                scratch_rs.clear();
                rs.resample(&scratch_dec, &mut scratch_rs);
                mic_q.push(&scratch_rs);
            });
            if res.is_err() {
                warn!("microfone desconectado, tentando reabrir...");
                mic_cap = None;
                reopen_cooldown = 25;
            }
        }

        if paused {
            next_pts = clock.now();
            thread::sleep(Duration::from_millis(10));
            continue;
        }

        // Periodically try to reopen lost devices.
        if reopen_cooldown > 0 {
            reopen_cooldown -= 1;
            if reopen_cooldown == 0 {
                if cfg.capture_system_audio && game_cap.is_none() {
                    if let Ok(c) = WasapiCapture::open_loopback() {
                        game_rs = Some(StereoResampler::new(c.format.sample_rate));
                        game_cap = Some(c);
                        info!("loopback reaberto");
                    } else {
                        reopen_cooldown = 50;
                    }
                }
                if cfg.capture_mic && mic_cap.is_none() {
                    if let Ok(c) = WasapiCapture::open_microphone(cfg.mic_device_id.as_deref()) {
                        mic_rs = Some(StereoResampler::new(c.format.sample_rate));
                        mic_cap = Some(c);
                        info!("microfone reaberto");
                    } else {
                        reopen_cooldown = 50;
                    }
                }
            }
        }

        let now = clock.now();
        // Catch up if audio thread stalled for >250ms.
        if now - next_pts > 2_500_000 {
            next_pts = now - AAC_FRAME_DURATION_HNS;
        }

        while next_pts + AAC_FRAME_DURATION_HNS <= now {
            let pts = next_pts;
            next_pts += AAC_FRAME_DURATION_HNS;

            let gv = volumes.game();
            let mv = volumes.mic();

            if separate {
                game_q.pop_into(AAC_FRAME_SAMPLES, &mut game_block);
                let pcm0 = scale_to_pcm16(&game_block, gv);
                encode_and_send(&mut enc0, Track::Audio(0), &pcm0, pts, &mut aac_out, tx)?;

                mic_q.pop_into(AAC_FRAME_SAMPLES, &mut mic_block);
                let pcm1 = scale_to_pcm16(&mic_block, mv);
                if let Some(e1) = enc1.as_mut() {
                    encode_and_send(e1, Track::Audio(1), &pcm1, pts, &mut aac_out, tx)?;
                }
            } else if cfg.capture_system_audio && cfg.capture_mic {
                game_q.pop_into(AAC_FRAME_SAMPLES, &mut game_block);
                mic_q.pop_into(AAC_FRAME_SAMPLES, &mut mic_block);
                let pcm = mix_to_pcm16(&game_block, gv, Some((&mic_block, mv)));
                encode_and_send(&mut enc0, Track::Audio(0), &pcm, pts, &mut aac_out, tx)?;
            } else if cfg.capture_system_audio {
                game_q.pop_into(AAC_FRAME_SAMPLES, &mut game_block);
                let pcm = scale_to_pcm16(&game_block, gv);
                encode_and_send(&mut enc0, Track::Audio(0), &pcm, pts, &mut aac_out, tx)?;
            } else {
                mic_q.pop_into(AAC_FRAME_SAMPLES, &mut mic_block);
                let pcm = scale_to_pcm16(&mic_block, mv);
                encode_and_send(&mut enc0, Track::Audio(0), &pcm, pts, &mut aac_out, tx)?;
            }
        }

        thread::sleep(Duration::from_millis(5));
    }

    let _ = enc0.drain(&mut aac_out);
    flush_aac(Track::Audio(0), &mut aac_out, tx);
    if let Some(e1) = enc1.as_mut() {
        let _ = e1.drain(&mut aac_out);
        flush_aac(Track::Audio(1), &mut aac_out, tx);
    }
    Ok(())
}

fn encode_and_send(
    enc: &mut AudioEncoder,
    track: Track,
    pcm16: &[u8],
    pts: i64,
    out: &mut Vec<(i64, i64, Vec<u8>)>,
    tx: &Sender<PipelineMsg>,
) -> Result<()> {
    enc.encode(pcm16, pts, AAC_FRAME_DURATION_HNS, out)?;
    flush_aac(track, out, tx);
    Ok(())
}

fn flush_aac(track: Track, out: &mut Vec<(i64, i64, Vec<u8>)>, tx: &Sender<PipelineMsg>) {
    for (pts, duration, data) in out.drain(..) {
        let _ = tx.send(PipelineMsg::Packet(EncodedPacket {
            track,
            pts,
            duration,
            keyframe: true,
            data: data.into(),
        }));
    }
}
