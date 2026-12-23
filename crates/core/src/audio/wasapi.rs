//! WASAPI audio capture (system loopback and microphone) and device enumeration.

use anyhow::{Context, Result, anyhow};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::*;
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree, STGM_READ};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows::core::{HSTRING, PCWSTR};

use crate::audio::resample::AudioFormat;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
}

/// List active microphone (capture) endpoints for the settings UI.
pub fn enumerate_input_devices() -> Result<Vec<AudioDeviceInfo>> {
    let mut out = Vec::new();
    unsafe {
        let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let coll = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let count = coll.GetCount()?;
        for i in 0..count {
            if let Ok(dev) = coll.Item(i)
                && let (Ok(id_pw), Ok(store)) = (dev.GetId(), dev.OpenPropertyStore(STGM_READ)) {
                    let id = id_pw.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(id_pw.0 as *const _));
                    let name = store
                        .GetValue(&PKEY_Device_FriendlyName)
                        .ok()
                        .map(|pv| pv.to_string())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "Microfone".into());
                    out.push(AudioDeviceInfo { id, name });
                }
        }
    }
    Ok(out)
}

pub struct WasapiCapture {
    client: IAudioClient,
    capture: IAudioCaptureClient,
    event: HANDLE,
    pub format: AudioFormat,
}

impl WasapiCapture {
    /// Open the default render endpoint in loopback mode (captures game/system audio).
    pub fn open_loopback() -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = enumerator
                .GetDefaultAudioEndpoint(eRender, eConsole)
                .context("nenhum dispositivo de saída de áudio encontrado")?;
            Self::init(device, true)
        }
    }

    /// Open a microphone endpoint (`device_id == None` selects default).
    pub fn open_microphone(device_id: Option<&str>) -> Result<Self> {
        unsafe {
            let enumerator: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = match device_id {
                Some(id) if !id.is_empty() => {
                    let h = HSTRING::from(id);
                    enumerator
                        .GetDevice(PCWSTR(h.as_ptr()))
                        .or_else(|_| enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications))
                        .context("dispositivo de microfone não encontrado")?
                }
                _ => enumerator
                    .GetDefaultAudioEndpoint(eCapture, eCommunications)
                    .or_else(|_| enumerator.GetDefaultAudioEndpoint(eCapture, eConsole))
                    .context("nenhum microfone encontrado")?,
            };
            Self::init(device, false)
        }
    }

    unsafe fn init(device: IMMDevice, loopback: bool) -> Result<Self> {
        unsafe {
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None).context("Activate IAudioClient")?;
            let mix_ptr = client.GetMixFormat().context("GetMixFormat")?;
            let fmt = parse_wave_format(mix_ptr);
            let flags = if loopback {
                AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            } else {
                AUDCLNT_STREAMFLAGS_EVENTCALLBACK
            };
            // 100ms shared buffer
            let r = client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 1_000_000, 0, mix_ptr, None);
            CoTaskMemFree(Some(mix_ptr as *const _));
            r.context("IAudioClient::Initialize")?;

            let event = CreateEventW(None, false, false, None).context("CreateEventW")?;
            client.SetEventHandle(event).context("SetEventHandle")?;
            let capture: IAudioCaptureClient = client.GetService().context("GetService IAudioCaptureClient")?;
            client.Start().context("IAudioClient::Start")?;

            Ok(Self { client, capture, event, format: fmt })
        }
    }

    /// Wait up to `timeout_ms` for an audio packet event.
    pub fn wait(&self, timeout_ms: u32) {
        unsafe {
            let _ = WaitForSingleObject(self.event, timeout_ms);
        }
    }

    /// Drain all available packets, calling `f(raw_bytes, num_frames, silent, qpc_hns)`.
    /// Returns `Err` if the device was invalidated (e.g. unplugged / default changed).
    pub fn read_packets<F>(&self, mut f: F) -> Result<usize>
    where
        F: FnMut(&[u8], usize, bool, u64),
    {
        let mut total_frames = 0usize;
        let frame_bytes = (self.format.channels as usize) * (self.format.bits_per_sample as usize / 8);
        unsafe {
            loop {
                let next = match self.capture.GetNextPacketSize() {
                    Ok(n) => n,
                    Err(e) => return Err(e).context("GetNextPacketSize"),
                };
                if next == 0 {
                    break;
                }
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                let mut qpc = 0u64;
                self.capture
                    .GetBuffer(&mut data, &mut frames, &mut flags, None, Some(&mut qpc))
                    .context("GetBuffer")?;
                let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                let n = frames as usize;
                let slice = if silent || data.is_null() {
                    &[]
                } else {
                    std::slice::from_raw_parts(data, n * frame_bytes)
                };
                f(slice, n, silent, qpc);
                self.capture.ReleaseBuffer(frames).context("ReleaseBuffer")?;
                total_frames += n;
            }
        }
        Ok(total_frames)
    }
}

impl Drop for WasapiCapture {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if !self.event.is_invalid() {
                let _ = CloseHandle(self.event);
            }
        }
    }
}

unsafe fn parse_wave_format(ptr: *const WAVEFORMATEX) -> AudioFormat {
    unsafe {
        let wf = &*ptr;
        let is_float = if wf.wFormatTag == 3 {
            true // WAVE_FORMAT_IEEE_FLOAT
        } else if wf.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE && wf.cbSize >= 22 {
            let ext = &*(ptr as *const WAVEFORMATEXTENSIBLE);
            let sub = ext.SubFormat;
            sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
        } else {
            false
        };
        AudioFormat {
            sample_rate: wf.nSamplesPerSec,
            channels: wf.nChannels,
            bits_per_sample: wf.wBitsPerSample,
            is_float,
        }
    }
}

pub fn format_label(fmt: AudioFormat) -> String {
    format!(
        "{} Hz, {} ch, {}-bit {}",
        fmt.sample_rate,
        fmt.channels,
        fmt.bits_per_sample,
        if fmt.is_float { "float" } else { "PCM" }
    )
}

#[allow(dead_code)]
fn _dummy_err() -> anyhow::Error {
    anyhow!("unused")
}
