//! Lossless (keyframe-aligned) MP4 trimming using `IMFSourceReader` -> `Mp4Writer` passthrough.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::core::{GUID, HSTRING};

use crate::clock::HNS_PER_SEC;
use crate::mf::{self, MediaTypeBlob};
use crate::mux::mp4::Mp4Writer;
use crate::packet::{EncodedPacket, StreamFormats, Track};

/// Trim `input` to `[start_secs, end_secs]` without re-encoding.
///
/// The start point snaps back to the nearest video keyframe at or before `start_secs`
/// (with 1s GOP, accuracy is ~1s). If `replace_original` is true, atomically replaces `input`.
pub fn trim_clip(input: &Path, start_secs: f64, end_secs: f64, replace_original: bool) -> Result<PathBuf> {
    if end_secs <= start_secs + 0.1 {
        bail!("intervalo de corte inválido");
    }
    mf::mf_startup()?;

    let out_path = if replace_original {
        input.with_extension("trim_tmp.mp4")
    } else {
        let stem = input.file_stem().and_then(|s| s.to_str()).unwrap_or("clip");
        let mut candidate = input.with_file_name(format!("{stem} (cortado).mp4"));
        let mut n = 2u32;
        while candidate.exists() {
            candidate = input.with_file_name(format!("{stem} (cortado {n}).mp4"));
            n += 1;
        }
        candidate
    };

    let res = run_trim(input, &out_path, start_secs, end_secs);
    if res.is_err() {
        let _ = std::fs::remove_file(&out_path);
        res?;
    }

    if replace_original {
        std::fs::rename(&out_path, input).context("substituir arquivo original")?;
        Ok(input.to_path_buf())
    } else {
        Ok(out_path)
    }
}

fn run_trim(input: &Path, output: &Path, start_secs: f64, end_secs: f64) -> Result<()> {
    let url = HSTRING::from(input.as_os_str());
    let start_hns = (start_secs.max(0.0) * HNS_PER_SEC as f64) as i64;
    let end_hns = (end_secs * HNS_PER_SEC as f64) as i64;

    unsafe {
        let reader = MFCreateSourceReaderFromURL(&url, None).context("abrir MP4 para corte")?;

        // Discover native streams (1 video + 0..N audio).
        let mut formats = StreamFormats::default();
        let mut stream_map: Vec<(u32, Track)> = Vec::new();
        let mut audio_idx = 0u8;
        let mut s_idx = 0u32;
        while let Ok(mt) = reader.GetNativeMediaType(s_idx, 0) {
            if let Ok(major) = mt.GetGUID(&MF_MT_MAJOR_TYPE) {
                if major == MFMediaType_Video && formats.video.is_none() {
                    formats.set(Track::Video, MediaTypeBlob::from_media_type(&mt)?);
                    stream_map.push((s_idx, Track::Video));
                    reader.SetStreamSelection(s_idx, true)?;
                } else if major == MFMediaType_Audio && audio_idx < 4 {
                    let t = Track::Audio(audio_idx);
                    audio_idx += 1;
                    formats.set(t, MediaTypeBlob::from_media_type(&mt)?);
                    stream_map.push((s_idx, t));
                    reader.SetStreamSelection(s_idx, true)?;
                } else {
                    let _ = reader.SetStreamSelection(s_idx, false);
                }
            }
            s_idx += 1;
        }

        if formats.video.is_none() {
            bail!("nenhuma faixa de vídeo encontrada no arquivo");
        }

        // Seek slightly before start_hns to make sure we catch the preceding keyframe.
        let seek_hns = (start_hns - HNS_PER_SEC * 2).max(0);
        let seek_pv = PROPVARIANT::from(seek_hns);
        let _ = reader.SetCurrentPosition(&GUID::zeroed(), &seek_pv);

        let mut writer = Mp4Writer::create(output, &formats)?;
        writer.begin()?;

        // Buffer packets from the last keyframe <= start_hns so we snap cleanly.
        let mut pending: Vec<EncodedPacket> = Vec::new();
        let mut started = false;
        let mut base_pts = 0i64;
        let mut video_done = false;

        loop {
            let mut actual_idx = 0u32;
            let mut flags = 0u32;
            let mut ts = 0i64;
            let mut sample = None;
            reader.ReadSample(
                MF_SOURCE_READER_ANY_STREAM.0 as u32,
                0,
                Some(&mut actual_idx),
                Some(&mut flags),
                Some(&mut ts),
                Some(&mut sample),
            )?;
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
            let Some(sample) = sample else { continue };
            let Some(&(_, track)) = stream_map.iter().find(|(i, _)| *i == actual_idx) else {
                continue;
            };

            let pts = sample.GetSampleTime().unwrap_or(ts);
            let duration = sample.GetSampleDuration().unwrap_or(0);
            let keyframe = mf::sample_is_keyframe(&sample);
            let data: std::sync::Arc<[u8]> = mf::sample_to_bytes(&sample)?.into();
            let pkt = EncodedPacket { track, pts, duration, keyframe, data };

            if !started {
                if track == Track::Video && keyframe && pts <= start_hns {
                    pending.clear();
                    pending.push(pkt);
                    continue;
                }
                if track == Track::Video && pts >= start_hns {
                    // Flush from the buffered keyframe, or start right here if keyframe.
                    if let Some(first_v) = pending.iter().find(|p| p.track == Track::Video && p.keyframe) {
                        base_pts = first_v.pts;
                        for mut p in pending.drain(..) {
                            if p.pts >= base_pts {
                                p.pts -= base_pts;
                                writer.write(&p)?;
                            }
                        }
                        started = true;
                    } else if keyframe {
                        base_pts = pts;
                        started = true;
                        pending.clear();
                    } else {
                        continue;
                    }
                } else {
                    if !pending.is_empty() {
                        pending.push(pkt);
                    }
                    continue;
                }
            }

            if pts > end_hns {
                if track == Track::Video {
                    video_done = true;
                }
                if video_done {
                    break;
                }
                continue;
            }

            if pts >= base_pts {
                let mut adj = pkt;
                adj.pts -= base_pts;
                writer.write(&adj)?;
            }
        }

        if !started {
            bail!("não foi possível encontrar frames no intervalo selecionado");
        }
        writer.finish()
    }
}
