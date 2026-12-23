//! Media Foundation AAC-LC audio encoder (48 kHz stereo PCM16 -> AAC).

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::Interface;

use crate::audio::resample::{TARGET_CHANNELS, TARGET_RATE};
use crate::mf::{self, MediaTypeBlob};

pub struct AudioEncoder {
    mft: IMFTransform,
    out_buf_size: u32,
    provides_samples: bool,
    pub format_blob: MediaTypeBlob,
}

impl AudioEncoder {
    pub fn new(bitrate_kbps: u32) -> Result<Self> {
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Audio,
            guidSubtype: MFAudioFormat_AAC,
        };
        let mfts = mf::enum_mfts(
            MFT_CATEGORY_AUDIO_ENCODER,
            MFT_ENUM_FLAG_SYNCMFT | MFT_ENUM_FLAG_LOCALMFT | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(out_info),
        )?;
        let Some(act) = mfts.into_iter().next() else {
            bail!("encoder AAC do Windows não encontrado");
        };

        unsafe {
            let mft: IMFTransform = act.ActivateObject().context("ActivateObject AAC")?;

            // Input: 48 kHz, stereo, 16-bit PCM.
            let it = MFCreateMediaType()?;
            it.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            it.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
            it.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            it.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_RATE)?;
            it.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)?;
            it.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, (TARGET_CHANNELS * 2) as u32)?;
            it.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, TARGET_RATE * (TARGET_CHANNELS as u32) * 2)?;
            mft.SetInputType(0, &it, 0).context("AAC SetInputType")?;

            // Output: raw AAC (payload type 0) for MP4 container.
            let ot = MFCreateMediaType()?;
            ot.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
            ot.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            ot.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
            ot.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, TARGET_RATE)?;
            ot.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, TARGET_CHANNELS as u32)?;
            ot.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, (bitrate_kbps * 1000) / 8)?;
            ot.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
            ot.SetUINT32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0x29)?;
            mft.SetOutputType(0, &ot, 0).context("AAC SetOutputType")?;

            let current_out = mft.GetOutputCurrentType(0)?;
            let format_blob = MediaTypeBlob::from_media_type(&current_out)?;

            let info = mft.GetOutputStreamInfo(0)?;
            let provides_samples = info.dwFlags
                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32 | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32)
                != 0;
            let out_buf_size = info.cbSize.max(8192);

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self { mft, out_buf_size, provides_samples, format_blob })
        }
    }

    /// Encode a PCM16 stereo block and append any resulting AAC packets to `out`.
    pub fn encode(&mut self, pcm16: &[u8], pts: i64, duration: i64, out: &mut Vec<(i64, i64, Vec<u8>)>) -> Result<()> {
        let sample = mf::sample_from_bytes(pcm16, pts, duration, true)?;
        unsafe {
            self.mft.ProcessInput(0, &sample, 0).context("AAC ProcessInput")?;
        }
        self.pull_outputs(out)
    }

    pub fn drain(&mut self, out: &mut Vec<(i64, i64, Vec<u8>)>) -> Result<()> {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_DRAIN, 0);
        }
        self.pull_outputs(out)
    }

    fn pull_outputs(&mut self, out: &mut Vec<(i64, i64, Vec<u8>)>) -> Result<()> {
        unsafe {
            loop {
                let sample = if self.provides_samples {
                    None
                } else {
                    let s = MFCreateSample()?;
                    s.AddBuffer(&MFCreateMemoryBuffer(self.out_buf_size)?)?;
                    Some(s)
                };
                let mut dbs = [MFT_OUTPUT_DATA_BUFFER {
                    dwStreamID: 0,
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
                            let bytes = mf::sample_to_bytes(&s)?;
                            let pts = s.GetSampleTime().unwrap_or(0);
                            let dur = s.GetSampleDuration().unwrap_or(crate::audio::mixer::AAC_FRAME_DURATION_HNS);
                            if !bytes.is_empty() {
                                out.push((pts, dur, bytes));
                            }
                        }
                    }
                    Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => break,
                    Err(e) => return Err(e).context("AAC ProcessOutput"),
                }
            }
        }
        Ok(())
    }
}

impl Drop for AudioEncoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            if let Ok(sd) = self.mft.cast::<IMFShutdown>() {
                let _ = sd.Shutdown();
            }
        }
    }
}
