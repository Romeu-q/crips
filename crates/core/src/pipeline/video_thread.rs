//! Dedicated video capture + conversion + hardware encoding thread.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use crossbeam_channel::Sender;
use tracing::{info, warn};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_NV12};
use windows::Win32::Media::MediaFoundation::*;

use crate::capture::convert::VideoConverter;
use crate::capture::dda::{Acquire, Duplication};
use crate::clock::{HNS_PER_SEC, PausableClock};
use crate::config::Config;
use crate::d3d::{self, create_texture};
use crate::encode::video::{EncoderOutput, VideoEncoder, VideoEncoderSettings};
use crate::mf;
use crate::packet::{EncodedPacket, PipelineMsg, Track};

#[derive(Default)]
pub struct VideoStats {
    pub frames_encoded: AtomicU64,
    pub frames_dropped: AtomicU64,
    pub encoder_name: parking_lot::RwLock<String>,
    pub hardware: AtomicBool,
}

struct Nv12Slot {
    tex: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
}

/// Dynamic capture target updated by the UI/game detector (crop rect + Alt-Tab pause).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CaptureTarget {
    /// Optional crop rectangle in screen coordinates `[left, top, right, bottom]`.
    /// `None` captures the entire monitor.
    pub crop_screen_rect: Option<[i32; 4]>,
}

pub fn spawn_video_thread(
    cfg: Config,
    clock: Arc<PausableClock>,
    target: Arc<parking_lot::RwLock<CaptureTarget>>,
    tx: Sender<PipelineMsg>,
    stop: Arc<AtomicBool>,
    stats: Arc<VideoStats>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("crips-video".into())
        .spawn(move || {
            let _com = mf::com_init();
            if let Err(e) = run_video_loop(&cfg, &clock, &target, &tx, &stop, &stats) {
                warn!("video thread error: {e:#}");
                let _ = tx.send(PipelineMsg::Error(format!("Erro no vídeo: {e:#}")));
            }
        })
        .expect("spawn video thread")
}

fn run_video_loop(
    cfg: &Config,
    clock: &PausableClock,
    target: &parking_lot::RwLock<CaptureTarget>,
    tx: &Sender<PipelineMsg>,
    stop: &Arc<AtomicBool>,
    stats: &Arc<VideoStats>,
) -> Result<()> {
    mf::mf_startup()?;
    let d3d_ctx = d3d::create_for_monitor(cfg.monitor_index)?;
    let (src_w, src_h) = (d3d_ctx.monitor.width, d3d_ctx.monitor.height);
    let (out_w, out_h) = cfg.resolution.output_size(src_w, src_h);

    let mut reset_token = 0u32;
    let mut manager: Option<IMFDXGIDeviceManager> = None;
    unsafe {
        MFCreateDXGIDeviceManager(&mut reset_token, &mut manager).context("MFCreateDXGIDeviceManager")?;
        let manager = manager.as_ref().ok_or_else(|| anyhow!("null DXGI device manager"))?;
        manager.ResetDevice(&d3d_ctx.device, reset_token).context("ResetDevice")?;
    }
    let manager = manager.unwrap();

    let mut encoder = VideoEncoder::new(
        VideoEncoderSettings {
            codec: cfg.codec,
            width: out_w,
            height: out_h,
            fps: cfg.fps,
            bitrate_kbps: cfg.bitrate_kbps,
        },
        &d3d_ctx.device,
        &d3d_ctx.context,
        &manager,
    )?;

    *stats.encoder_name.write() = encoder.name.clone();
    stats.hardware.store(encoder.hardware, Ordering::Relaxed);
    info!("capturando {}x{} -> {}x{} @ {}fps ({})", src_w, src_h, out_w, out_h, cfg.fps, encoder.name);

    let mut dup = Duplication::new(&d3d_ctx.device, &d3d_ctx.context, &d3d_ctx.output)?;
    let mut bgra = create_texture(
        &d3d_ctx.device,
        dup.width,
        dup.height,
        DXGI_FORMAT_B8G8R8A8_UNORM,
        D3D11_BIND_RENDER_TARGET,
        D3D11_USAGE_DEFAULT,
        D3D11_CPU_ACCESS_FLAG(0),
    )?;
    let mut converter = VideoConverter::new(&d3d_ctx.device, &d3d_ctx.context, dup.width, dup.height, out_w, out_h, cfg.fps)?;
    converter.set_input(&bgra)?;

    // Ring of 4 NV12 textures so the async hardware encoder can hold previous surfaces.
    let mut pool = Vec::with_capacity(4);
    for _ in 0..4 {
        let tex = create_texture(
            &d3d_ctx.device,
            out_w,
            out_h,
            DXGI_FORMAT_NV12,
            D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT,
            D3D11_CPU_ACCESS_FLAG(0),
        )?;
        let view = converter.create_output_view(&tex)?;
        pool.push(Nv12Slot { tex, view });
    }
    let mut slot_idx = 0usize;

    let frame_dur = HNS_PER_SEC / cfg.fps as i64;
    let mut next_tick = clock.now();
    let mut have_first_frame = false;
    let mut out_buf = Vec::with_capacity(8);

    while !stop.load(Ordering::Relaxed) {
        if clock.is_paused() {
            // Drain DDA so desktop state stays fresh, without encoding or advancing timestamps.
            match dup.acquire_into(&bgra, 16) {
                Ok(Acquire::NewFrame) => have_first_frame = true,
                Ok(Acquire::AccessLost) => {
                    let _ = recreate_capture(&d3d_ctx, &mut dup, &mut bgra, &mut converter, out_w, out_h, cfg.fps);
                }
                _ => {}
            }
            next_tick = clock.now();
            continue;
        }

        let now = clock.now();
        if now < next_tick {
            let wait_ms = ((next_tick - now) / 10_000).min(16) as u32;
            match dup.acquire_into(&bgra, wait_ms) {
                Ok(Acquire::NewFrame) => have_first_frame = true,
                Ok(Acquire::NoChange) => {}
                Ok(Acquire::AccessLost) => {
                    if let Err(e) = recreate_capture(&d3d_ctx, &mut dup, &mut bgra, &mut converter, out_w, out_h, cfg.fps) {
                        warn!("aguardando recuperação do DDA: {e:#}");
                        thread::sleep(Duration::from_millis(100));
                    }
                }
                Err(e) => {
                    warn!("erro DDA: {e:#}");
                    thread::sleep(Duration::from_millis(50));
                }
            }
            encoder.pump(&mut out_buf)?;
            flush_outputs(&mut out_buf, tx, stats);
            continue;
        }

        // Catch up if we fell behind by more than 2 frames.
        let behind = now - next_tick;
        if behind > frame_dur * 2 {
            let skipped = (behind / frame_dur) as u64;
            stats.frames_dropped.fetch_add(skipped, Ordering::Relaxed);
            next_tick = now;
        }

        // Grab latest frame with 0ms timeout if available.
        match dup.acquire_into(&bgra, 0) {
            Ok(Acquire::NewFrame) => have_first_frame = true,
            Ok(Acquire::NoChange) => {}
            Ok(Acquire::AccessLost) => {
                if let Err(e) = recreate_capture(&d3d_ctx, &mut dup, &mut bgra, &mut converter, out_w, out_h, cfg.fps) {
                    warn!("aguardando recuperação do DDA: {e:#}");
                    thread::sleep(Duration::from_millis(100));
                    next_tick = clock.now() + frame_dur;
                    continue;
                }
            }
            Err(e) => warn!("erro DDA: {e:#}"),
        }

        encoder.pump(&mut out_buf)?;
        flush_outputs(&mut out_buf, tx, stats);

        if have_first_frame {
            if encoder.ready() {
                // Apply dynamic game-window crop (converted from screen coords to monitor-local).
                let crop = target.read().crop_screen_rect;
                let local_rect = match crop {
                    Some([l, t, r, b]) => [
                        l - d3d_ctx.monitor.left,
                        t - d3d_ctx.monitor.top,
                        r - d3d_ctx.monitor.left,
                        b - d3d_ctx.monitor.top,
                    ],
                    None => [0, 0, dup.width as i32, dup.height as i32],
                };
                converter.set_source_rect(local_rect);

                let slot = &pool[slot_idx % pool.len()];
                slot_idx = slot_idx.wrapping_add(1);
                converter.convert(&slot.view)?;
                let pts = clock.now();
                encoder.encode(&slot.tex, pts, frame_dur, &mut out_buf)?;
                flush_outputs(&mut out_buf, tx, stats);
            } else {
                stats.frames_dropped.fetch_add(1, Ordering::Relaxed);
            }
        }

        next_tick += frame_dur;
    }

    let _ = encoder.drain(&mut out_buf, Duration::from_millis(500));
    flush_outputs(&mut out_buf, tx, stats);
    Ok(())
}

fn recreate_capture(
    d3d_ctx: &d3d::D3DContext,
    dup: &mut Duplication,
    bgra: &mut ID3D11Texture2D,
    converter: &mut VideoConverter,
    out_w: u32,
    out_h: u32,
    fps: u32,
) -> Result<()> {
    let new_dup = Duplication::new(&d3d_ctx.device, &d3d_ctx.context, &d3d_ctx.output)?;
    if new_dup.width != dup.width || new_dup.height != dup.height {
        *bgra = create_texture(
            &d3d_ctx.device,
            new_dup.width,
            new_dup.height,
            DXGI_FORMAT_B8G8R8A8_UNORM,
            D3D11_BIND_RENDER_TARGET,
            D3D11_USAGE_DEFAULT,
            D3D11_CPU_ACCESS_FLAG(0),
        )?;
        *converter = VideoConverter::new(
            &d3d_ctx.device,
            &d3d_ctx.context,
            new_dup.width,
            new_dup.height,
            out_w,
            out_h,
            fps,
        )?;
        converter.set_input(bgra)?;
    }
    *dup = new_dup;
    Ok(())
}

fn flush_outputs(out: &mut Vec<EncoderOutput>, tx: &Sender<PipelineMsg>, stats: &VideoStats) {
    for item in out.drain(..) {
        match item {
            EncoderOutput::Format(blob) => {
                let _ = tx.send(PipelineMsg::Format(Track::Video, blob));
            }
            EncoderOutput::Frame { pts, duration, keyframe, data } => {
                stats.frames_encoded.fetch_add(1, Ordering::Relaxed);
                let _ = tx.send(PipelineMsg::Packet(EncodedPacket {
                    track: Track::Video,
                    pts,
                    duration,
                    keyframe,
                    data: data.into(),
                }));
            }
        }
    }
}
