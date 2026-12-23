//! Passthrough MP4 muxer built on Media Foundation `IMFSinkWriter`.

use std::collections::HashMap;
use std::path::Path;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Media::MediaFoundation::*;
use windows::core::HSTRING;

use crate::mf;
use crate::packet::{EncodedPacket, StreamFormats, Track};

pub struct Mp4Writer {
    writer: IMFSinkWriter,
    streams: HashMap<Track, u32>,
    started: bool,
    finalized: bool,
}

impl Mp4Writer {
    /// Create a new MP4 file at `path` for the tracks present in `formats`.
    pub fn create(path: &Path, formats: &StreamFormats) -> Result<Self> {
        mf::mf_startup()?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        let url = HSTRING::from(path.as_os_str());
        unsafe {
            let mut attrs: Option<IMFAttributes> = None;
            MFCreateAttributes(&mut attrs, 2)?;
            let attrs = attrs.ok_or_else(|| anyhow!("MFCreateAttributes returned null"))?;
            attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 0)?;

            let writer = MFCreateSinkWriterFromURL(&url, None, &attrs)
                .with_context(|| format!("MFCreateSinkWriterFromURL({})", path.display()))?;

            let mut streams = HashMap::new();
            for track in formats.tracks() {
                let blob = formats.get(track).unwrap();
                let mt = blob.to_media_type()?;
                let idx = writer.AddStream(&mt).with_context(|| format!("AddStream({track:?})"))?;
                // Setting the exact same compressed media type on input enables zero-reencode passthrough.
                writer
                    .SetInputMediaType(idx, &mt, None)
                    .with_context(|| format!("SetInputMediaType({track:?})"))?;
                streams.insert(track, idx);
            }

            if streams.is_empty() {
                anyhow::bail!("nenhuma faixa disponível para gravar no MP4");
            }

            Ok(Self { writer, streams, started: false, finalized: false })
        }
    }

    pub fn begin(&mut self) -> Result<()> {
        if !self.started {
            unsafe { self.writer.BeginWriting().context("BeginWriting")? };
            self.started = true;
        }
        Ok(())
    }

    pub fn write(&mut self, pkt: &EncodedPacket) -> Result<()> {
        let Some(&idx) = self.streams.get(&pkt.track) else {
            return Ok(());
        };
        if !self.started {
            self.begin()?;
        }
        let sample = mf::sample_from_bytes(&pkt.data, pkt.pts, pkt.duration, pkt.keyframe)?;
        unsafe { self.writer.WriteSample(idx, &sample).context("WriteSample")? };
        Ok(())
    }

    pub fn finish(mut self) -> Result<()> {
        if self.started && !self.finalized {
            unsafe { self.writer.Finalize().context("Finalize")? };
            self.finalized = true;
        }
        Ok(())
    }
}

impl Drop for Mp4Writer {
    fn drop(&mut self) {
        if self.started && !self.finalized {
            unsafe {
                let _ = self.writer.Finalize();
            }
            self.finalized = true;
        }
    }
}

/// Write a complete `ClipSnapshot` to an MP4 file.
pub fn write_snapshot(path: &Path, snap: &crate::buffer::ring::ClipSnapshot) -> Result<()> {
    let mut w = Mp4Writer::create(path, &snap.formats)?;
    w.begin()?;
    for pkt in &snap.packets {
        w.write(pkt)?;
    }
    w.finish()
}
