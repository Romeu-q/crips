//! Hardware (or software fallback) H.264/HEVC encoding through Media Foundation transforms.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, anyhow, bail};
use tracing::{info, warn};
use windows::Win32::Foundation::E_NOTIMPL;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Variant::VARIANT;
use windows::core::Interface;

use crate::config::Codec;
use crate::d3d::create_texture;
use crate::mf::{self, MediaTypeBlob, set_ratio, set_size};
use crate::nal;

#[derive(Clone, Copy, Debug)]
pub struct VideoEncoderSettings {
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
}

pub enum EncoderOutput {
    /// Output media type (with sequence header), emitted before the first frame.
    Format(MediaTypeBlob),
    Frame { pts: i64, duration: i64, keyframe: bool, data: Vec<u8> },
}

pub struct VideoEncoder {
    mft: IMFTransform,
    events: Option<IMFMediaEventGenerator>,
    in_id: u32,
    out_id: u32,
    need_input: u32,
    provides_samples: bool,
    out_buf_size: u32,
    settings: VideoEncoderSettings,
    context: ID3D11DeviceContext,
    staging: Option<ID3D11Texture2D>,
    format_sent: bool,
    pub drained: bool,
    pub name: String,
    pub hardware: bool,
}

fn subtype(codec: Codec) -> windows::core::GUID {
    match codec {
        Codec::H264 => MFVideoFormat_H264,
        Codec::Hevc => MFVideoFormat_HEVC,
    }
}

fn codec_set(api: &ICodecAPI, key: &windows::core::GUID, v: VARIANT, what: &str) {
    if let Err(e) = unsafe { api.SetValue(key, &v) } {
        warn!("ICodecAPI {what} não suportado: {e}");
    }
}

impl VideoEncoder {
    pub fn new(
        settings: VideoEncoderSettings,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        manager: &IMFDXGIDeviceManager,
    ) -> Result<Self> {
        let out_info = MFT_REGISTER_TYPE_INFO { guidMajorType: MFMediaType_Video, guidSubtype: subtype(settings.codec) };

        let hw = mf::enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(out_info),
        )
        .unwrap_or_default();
        for a in hw {
            let name = mf::activate_name(&a);
            match Self::create(&a, name.clone(), true, settings, device, context, Some(manager)) {
                Ok(e) => return Ok(e),
                Err(err) => warn!("encoder de hardware '{name}' falhou: {err:#}"),
            }
        }

        let sw = mf::enum_mfts(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(out_info),
        )?;
        for a in sw {
            let name = mf::activate_name(&a);
            match Self::create(&a, name.clone(), false, settings, device, context, None) {
                Ok(e) => return Ok(e),
                Err(err) => warn!("encoder de software '{name}' falhou: {err:#}"),
            }
        }
        bail!("nenhum encoder {:?} disponível", settings.codec)
    }

    fn create(
        activate: &IMFActivate,
        name: String,
        hardware: bool,
        s: VideoEncoderSettings,
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        manager: Option<&IMFDXGIDeviceManager>,
    ) -> Result<Self> {
        unsafe {
            let mft: IMFTransform = activate.ActivateObject().context("ActivateObject")?;
            let attrs = mft.GetAttributes().ok();
            let is_async = attrs
                .as_ref()
                .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC).ok())
                .unwrap_or(0)
                != 0;
            if is_async {
                attrs
                    .as_ref()
                    .ok_or_else(|| anyhow!("async MFT without attributes"))?
                    .SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1)?;
            }
            let d3d_aware = attrs
                .as_ref()
                .and_then(|a| a.GetUINT32(&MF_SA_D3D11_AWARE).ok())
                .unwrap_or(0)
                != 0;
            let use_d3d = d3d_aware && manager.is_some();
            if let Some(m) = manager.filter(|_| use_d3d) {
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, m.as_raw() as usize)
                    .context("SET_D3D_MANAGER")?;
            } else if hardware {
                bail!("encoder de hardware não aceita texturas D3D11");
            }
            if let Some(a) = &attrs {
                let _ = a.SetUINT32(&MF_LOW_LATENCY, 1);
            }

            let mut ins = [0u32];
            let mut outs = [0u32];
            let (in_id, out_id) = match mft.GetStreamIDs(&mut ins, &mut outs) {
                Ok(()) => (ins[0], outs[0]),
                Err(e) if e.code() == E_NOTIMPL => (0, 0),
                Err(e) => return Err(e).context("GetStreamIDs"),
            };

            if let Ok(api) = mft.cast::<ICodecAPI>() {
                codec_set(&api, &CODECAPI_AVEncCommonRateControlMode, VARIANT::from(eAVEncCommonRateControlMode_CBR.0 as u32), "rate control");
                codec_set(&api, &CODECAPI_AVEncCommonMeanBitRate, VARIANT::from(s.bitrate_kbps * 1000), "bitrate");
                codec_set(&api, &CODECAPI_AVEncMPVGOPSize, VARIANT::from(s.fps), "GOP");
                codec_set(&api, &CODECAPI_AVEncMPVDefaultBPictureCount, VARIANT::from(0u32), "B-frames");
                codec_set(&api, &CODECAPI_AVLowLatencyMode, VARIANT::from(true), "low latency");
            }

            // Output type must be set before the input type for encoders.
            let ot = MFCreateMediaType()?;
            ot.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            ot.SetGUID(&MF_MT_SUBTYPE, &subtype(s.codec))?;
            ot.SetUINT32(&MF_MT_AVG_BITRATE, s.bitrate_kbps * 1000)?;
            set_size(&ot, &MF_MT_FRAME_SIZE, s.width, s.height)?;
            set_ratio(&ot, &MF_MT_FRAME_RATE, s.fps, 1)?;
            set_ratio(&ot, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            ot.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            let profile = match s.codec {
                Codec::H264 => eAVEncH264VProfile_High.0 as u32,
                Codec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
            };
            ot.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
            ot.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
            ot.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
            ot.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
            ot.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
            mft.SetOutputType(out_id, &ot, 0).context("SetOutputType")?;

            let mut input_set = false;
            let mut i = 0;
            while let Ok(t) = mft.GetInputAvailableType(in_id, i) {
                i += 1;
                if t.GetGUID(&MF_MT_SUBTYPE).ok() == Some(MFVideoFormat_NV12) {
                    set_size(&t, &MF_MT_FRAME_SIZE, s.width, s.height)?;
                    set_ratio(&t, &MF_MT_FRAME_RATE, s.fps, 1)?;
                    set_ratio(&t, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                    t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                    mft.SetInputType(in_id, &t, 0).context("SetInputType")?;
                    input_set = true;
                    break;
                }
            }
            if !input_set {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
                set_size(&t, &MF_MT_FRAME_SIZE, s.width, s.height)?;
                set_ratio(&t, &MF_MT_FRAME_RATE, s.fps, 1)?;
                set_ratio(&t, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                mft.SetInputType(in_id, &t, 0).context("SetInputType (NV12)")?;
            }

            let info = mft.GetOutputStreamInfo(out_id)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            let out_buf_size = info.cbSize.max(s.width * s.height * 3 / 2);

            let events = if is_async { Some(mft.cast::<IMFMediaEventGenerator>()?) } else { None };

            mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            let staging = if use_d3d {
                None
            } else {
                Some(create_texture(
                    device,
                    s.width,
                    s.height,
                    DXGI_FORMAT_NV12,
                    D3D11_BIND_FLAG(0),
                    D3D11_USAGE_STAGING,
                    D3D11_CPU_ACCESS_READ,
                )?)
            };

            info!("encoder de vídeo: {name} (hardware={hardware}, async={is_async}, d3d={use_d3d})");
            Ok(Self {
                mft,
                events,
                in_id,
                out_id,
                need_input: 0,
                provides_samples,
                out_buf_size,
                settings: s,
                context: context.clone(),
                staging,
                format_sent: false,
                drained: false,
                name,
                hardware,
            })
        }
    }

    /// Process pending async events (NeedInput / HaveOutput). No-op for sync MFTs.
    pub fn pump(&mut self, out: &mut Vec<EncoderOutput>) -> Result<()> {
        let Some(ev_gen) = self.events.clone() else { return Ok(()) };
        loop {
            let ev = match unsafe { ev_gen.GetEvent(MF_EVENT_FLAG_NO_WAIT) } {
                Ok(e) => e,
                Err(e) if e.code() == MF_E_NO_EVENTS_AVAILABLE => return Ok(()),
                Err(e) => return Err(e).context("GetEvent"),
            };
            let t = unsafe { ev.GetType()? };
            if t == METransformNeedInput.0 as u32 {
                self.need_input += 1;
            } else if t == METransformHaveOutput.0 as u32 {
                self.process_output(out)?;
            } else if t == METransformDrainComplete.0 as u32 {
                self.drained = true;
            }
        }
    }

    /// Whether the encoder can accept a frame right now.
    pub fn ready(&self) -> bool {
        self.events.is_none() || self.need_input > 0
    }

    /// Submit an NV12 texture for encoding.
    pub fn encode(&mut self, tex: &ID3D11Texture2D, pts: i64, duration: i64, out: &mut Vec<EncoderOutput>) -> Result<()> {
        unsafe {
            let sample = match &self.staging {
                None => {
                    let buf = MFCreateDXGISurfaceBuffer(&ID3D11Texture2D::IID, tex, 0, false)?;
                    if let Ok(b2) = buf.cast::<IMF2DBuffer>() {
                        buf.SetCurrentLength(b2.GetContiguousLength()?)?;
                    }
                    let s = MFCreateSample()?;
                    s.AddBuffer(&buf)?;
                    s
                }
                Some(staging) => self.readback_sample(staging, tex)?,
            };
            sample.SetSampleTime(pts)?;
            sample.SetSampleDuration(duration)?;
            match self.mft.ProcessInput(self.in_id, &sample, 0) {
                Ok(()) => {}
                Err(e) if e.code() == MF_E_NOTACCEPTING => return Ok(()),
                Err(e) => return Err(e).context("ProcessInput"),
            }
        }
        if self.events.is_some() {
            self.need_input = self.need_input.saturating_sub(1);
        } else {
            while self.process_output(out)? {}
        }
        Ok(())
    }

    /// Software path: copy the NV12 texture to system memory.
    unsafe fn readback_sample(&self, staging: &ID3D11Texture2D, tex: &ID3D11Texture2D) -> Result<IMFSample> {
        unsafe {
            let (w, h) = (self.settings.width as usize, self.settings.height as usize);
            self.context.CopyResource(staging, tex);
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            self.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
            let size = w * h * 3 / 2;
            let buf = MFCreateMemoryBuffer(size as u32)?;
            let mut dst: *mut u8 = std::ptr::null_mut();
            buf.Lock(&mut dst, None, None)?;
            let src = mapped.pData as *const u8;
            let pitch = mapped.RowPitch as usize;
            for row in 0..h {
                std::ptr::copy_nonoverlapping(src.add(row * pitch), dst.add(row * w), w);
            }
            let uv_src = src.add(pitch * h);
            let uv_dst = dst.add(w * h);
            for row in 0..h / 2 {
                std::ptr::copy_nonoverlapping(uv_src.add(row * pitch), uv_dst.add(row * w), w);
            }
            buf.Unlock()?;
            self.context.Unmap(staging, 0);
            buf.SetCurrentLength(size as u32)?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            Ok(s)
        }
    }

    /// Pull one output sample. Returns false when the MFT needs more input.
    fn process_output(&mut self, out: &mut Vec<EncoderOutput>) -> Result<bool> {
        unsafe {
            let sample = if self.provides_samples {
                None
            } else {
                let s = MFCreateSample()?;
                s.AddBuffer(&MFCreateMemoryBuffer(self.out_buf_size)?)?;
                Some(s)
            };
            let mut dbs = [MFT_OUTPUT_DATA_BUFFER {
                dwStreamID: self.out_id,
                pSample: ManuallyDrop::new(sample),
                dwStatus: 0,
                pEvents: ManuallyDrop::new(None),
            }];
            let mut status = 0u32;
            let r = self.mft.ProcessOutput(0, &mut dbs, &mut status);
            let [db] = dbs;
            let sample = ManuallyDrop::into_inner(db.pSample);
            drop(ManuallyDrop::into_inner(db.pEvents));
            match r {
                Ok(()) => {
                    if let Some(s) = sample {
                        self.handle_sample(&s, out)?;
                    }
                    Ok(true)
                }
                Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(false),
                Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                    let t = self.mft.GetOutputAvailableType(self.out_id, 0)?;
                    self.mft.SetOutputType(self.out_id, &t, 0)?;
                    self.format_sent = false;
                    Ok(true)
                }
                Err(e) => Err(e).context("ProcessOutput"),
            }
        }
    }

    fn handle_sample(&mut self, s: &IMFSample, out: &mut Vec<EncoderOutput>) -> Result<()> {
        let data = mf::sample_to_bytes(s)?;
        let keyframe = mf::sample_is_keyframe(s);
        let (pts, duration) = unsafe { (s.GetSampleTime().unwrap_or(0), s.GetSampleDuration().unwrap_or(0)) };
        if !self.format_sent {
            if !keyframe {
                return Ok(()); // wait for the first IDR
            }
            let clean = unsafe {
                let t = MFCreateMediaType()?;
                t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
                t.SetGUID(&MF_MT_SUBTYPE, &subtype(self.settings.codec))?;
                t.SetUINT32(&MF_MT_AVG_BITRATE, self.settings.bitrate_kbps * 1000)?;
                set_size(&t, &MF_MT_FRAME_SIZE, self.settings.width, self.settings.height)?;
                set_ratio(&t, &MF_MT_FRAME_RATE, self.settings.fps, 1)?;
                set_ratio(&t, &MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
                t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
                let profile = match self.settings.codec {
                    Codec::H264 => eAVEncH264VProfile_High.0 as u32,
                    Codec::Hevc => eAVEncH265VProfile_Main_420_8.0 as u32,
                };
                t.SetUINT32(&MF_MT_MPEG2_PROFILE, profile)?;
                t.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32)?;
                t.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32)?;
                t.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32)?;
                if let Some(ps) = nal::extract_parameter_sets(self.settings.codec, &data) {
                    t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &ps)?;
                } else if let Ok(orig) = self.mft.GetOutputCurrentType(self.out_id)
                    && let Some(sh) = mf::get_blob(&orig, &MF_MT_MPEG_SEQUENCE_HEADER).filter(|b| !b.is_empty()) {
                        t.SetBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &sh)?;
                    }
                t
            };
            out.push(EncoderOutput::Format(MediaTypeBlob::from_media_type(&clean)?));
            self.format_sent = true;
        }
        let duration = if duration > 0 { duration } else { crate::clock::HNS_PER_SEC / self.settings.fps as i64 };
        out.push(EncoderOutput::Frame { pts, duration, keyframe, data });
        Ok(())
    }

    /// Ask the encoder to emit everything it is holding, waiting up to `timeout`.
    pub fn drain(&mut self, out: &mut Vec<EncoderOutput>, timeout: std::time::Duration) -> Result<()> {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0)?;
        }
        if self.events.is_none() {
            while self.process_output(out)? {}
            return Ok(());
        }
        let deadline = std::time::Instant::now() + timeout;
        while !self.drained && std::time::Instant::now() < deadline {
            self.pump(out)?;
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Ok(())
    }
}

impl Drop for VideoEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(sd) = self.mft.cast::<IMFShutdown>() {
                let _ = sd.Shutdown();
            }
        }
    }
}
