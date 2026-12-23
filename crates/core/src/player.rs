//! Video clip player backed by Media Foundation `IMFMediaEngine` (frame-server mode).
//!
//! Audio playback and A/V sync are handled natively by Windows Media Engine, while
//! video frames are transferred to a D3D11 texture and copied to RGBA for egui.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::{HMODULE, RECT};
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{BSTR, Interface, implement};

use crate::d3d::create_texture;
use crate::library::RgbaImage;
use crate::mf;

#[implement(IMFMediaEngineNotify)]
struct EngineNotify {
    loaded: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    error: Arc<AtomicBool>,
}

impl IMFMediaEngineNotify_Impl for EngineNotify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32
            || event == MF_MEDIA_ENGINE_EVENT_CANPLAY.0 as u32
        {
            self.loaded.store(true, Ordering::Relaxed);
        } else if event == MF_MEDIA_ENGINE_EVENT_ENDED.0 as u32 {
            self.ended.store(true, Ordering::Relaxed);
        } else if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            self.error.store(true, Ordering::Relaxed);
        }
        Ok(())
    }
}

pub struct ClipPlayer {
    engine: IMFMediaEngine,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    render_tex: Option<ID3D11Texture2D>,
    staging_tex: Option<ID3D11Texture2D>,
    tex_size: (u32, u32),
    loaded: Arc<AtomicBool>,
    ended: Arc<AtomicBool>,
    error: Arc<AtomicBool>,
}

impl ClipPlayer {
    pub fn open(path: &Path) -> Result<Self> {
        mf::mf_startup()?;
        unsafe {
            let mut device = None;
            let mut context = None;
            let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            )
            .context("D3D11CreateDevice player")?;
            let device = device.ok_or_else(|| anyhow!("no player device"))?;
            let context = context.ok_or_else(|| anyhow!("no player context"))?;
            if let Ok(mt) = device.cast::<ID3D11Multithread>() {
                let _ = mt.SetMultithreadProtected(true);
            }

            let mut reset_token = 0u32;
            let mut manager: Option<IMFDXGIDeviceManager> = None;
            MFCreateDXGIDeviceManager(&mut reset_token, &mut manager)?;
            let manager = manager.ok_or_else(|| anyhow!("null DXGI manager"))?;
            manager.ResetDevice(&device, reset_token)?;

            let loaded = Arc::new(AtomicBool::new(false));
            let ended = Arc::new(AtomicBool::new(false));
            let error = Arc::new(AtomicBool::new(false));
            let notify: IMFMediaEngineNotify =
                EngineNotify { loaded: loaded.clone(), ended: ended.clone(), error: error.clone() }.into();

            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.ok_or_else(|| anyhow!("null attrs"))?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;

            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)
                    .context("CoCreateInstance MFMediaEngineClassFactory")?;
            let engine = factory.CreateInstance(0, &attrs).context("IMFMediaEngine::CreateInstance")?;

            let url = BSTR::from(path.to_string_lossy().as_ref());
            engine.SetSource(&url).context("SetSource")?;
            let _ = engine.Load();

            Ok(Self {
                engine,
                device,
                context,
                render_tex: None,
                staging_tex: None,
                tex_size: (0, 0),
                loaded,
                ended,
                error,
            })
        }
    }

    pub fn play(&self) {
        self.ended.store(false, Ordering::Relaxed);
        unsafe {
            let _ = self.engine.Play();
        }
    }

    pub fn pause(&self) {
        unsafe {
            let _ = self.engine.Pause();
        }
    }

    pub fn is_paused(&self) -> bool {
        unsafe { self.engine.IsPaused().as_bool() }
    }

    pub fn set_volume(&self, vol: f64) {
        unsafe {
            let _ = self.engine.SetVolume(vol.clamp(0.0, 1.0));
        }
    }

    pub fn current_time(&self) -> f64 {
        let t = unsafe { self.engine.GetCurrentTime() };
        if t.is_finite() { t } else { 0.0 }
    }

    pub fn duration(&self) -> f64 {
        let d = unsafe { self.engine.GetDuration() };
        if d.is_finite() && d > 0.0 { d } else { 0.0 }
    }

    pub fn seek(&self, secs: f64) {
        self.ended.store(false, Ordering::Relaxed);
        unsafe {
            let _ = self.engine.SetCurrentTime(secs.max(0.0));
        }
    }

    pub fn has_error(&self) -> bool {
        self.error.load(Ordering::Relaxed)
    }

    pub fn is_loaded(&self) -> bool {
        self.loaded.load(Ordering::Relaxed)
    }

    /// If a new video frame is ready, transfer it and return an RGBA image (capped to `max_w`).
    pub fn poll_frame(&mut self, max_w: u32) -> Option<RgbaImage> {
        unsafe {
            // OnVideoStreamTick returns S_OK when a new frame should be transferred.
            if self.engine.OnVideoStreamTick().is_err() {
                return None;
            }
            let (mut vw, mut vh) = (0u32, 0u32);
            if self.engine.GetNativeVideoSize(Some(&mut vw), Some(&mut vh)).is_err() || vw == 0 || vh == 0 {
                return None;
            }
            let (tw, th) = if vw > max_w {
                (max_w & !1, (((vh as u64 * max_w as u64) / vw as u64) as u32).max(2) & !1)
            } else {
                (vw, vh)
            };

            if self.tex_size != (tw, th) {
                self.render_tex = create_texture(
                    &self.device,
                    tw,
                    th,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_RENDER_TARGET,
                    D3D11_USAGE_DEFAULT,
                    D3D11_CPU_ACCESS_FLAG(0),
                )
                .ok();
                self.staging_tex = create_texture(
                    &self.device,
                    tw,
                    th,
                    DXGI_FORMAT_B8G8R8A8_UNORM,
                    D3D11_BIND_FLAG(0),
                    D3D11_USAGE_STAGING,
                    D3D11_CPU_ACCESS_READ,
                )
                .ok();
                self.tex_size = (tw, th);
            }

            let rtex = self.render_tex.as_ref()?;
            let stex = self.staging_tex.as_ref()?;
            let dst = RECT { left: 0, top: 0, right: tw as i32, bottom: th as i32 };
            let border = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
            if self.engine.TransferVideoFrame(rtex, None, &dst, Some(&border)).is_err() {
                return None;
            }

            self.context.CopyResource(stex, rtex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            if self.context.Map(stex, 0, D3D11_MAP_READ, 0, Some(&mut mapped)).is_err() {
                return None;
            }
            let pitch = mapped.RowPitch as usize;
            let src = mapped.pData as *const u8;
            let mut rgba = vec![0u8; (tw * th * 4) as usize];
            for y in 0..th as usize {
                let row = std::slice::from_raw_parts(src.add(y * pitch), tw as usize * 4);
                let out_row = &mut rgba[y * tw as usize * 4..(y + 1) * tw as usize * 4];
                for (px, dst_px) in row.as_chunks::<4>().0.iter().zip(out_row.as_chunks_mut::<4>().0.iter_mut()) {
                    dst_px[0] = px[2];
                    dst_px[1] = px[1];
                    dst_px[2] = px[0];
                    dst_px[3] = 255;
                }
            }
            self.context.Unmap(stex, 0);
            Some(RgbaImage { width: tw, height: th, rgba })
        }
    }
}

impl Drop for ClipPlayer {
    fn drop(&mut self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}
