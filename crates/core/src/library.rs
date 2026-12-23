//! Clip library: scanning, metadata inspection, thumbnail decoding, rename, delete and reveal.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::UI::Shell::{FO_DELETE, FOF_ALLOWUNDO, FOF_NOCONFIRMATION, FOF_SILENT, SHFILEOPSTRUCTW, SHFileOperationW};
use windows::core::{HSTRING, PCWSTR};

use crate::clock::HNS_PER_SEC;
use crate::mf;

#[derive(Clone, Debug)]
pub struct ClipEntry {
    pub path: PathBuf,
    pub name: String,
    pub game: String,
    pub size_bytes: u64,
    pub modified: SystemTime,
    pub duration_secs: f64,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Scan `clips_dir` (both direct `.mp4` files and `<game>/*.mp4` subfolders), sorted newest first.
pub fn scan_clips(clips_dir: &Path) -> Vec<ClipEntry> {
    let mut entries = Vec::new();
    if !clips_dir.exists() {
        return entries;
    }
    let Ok(rd) = std::fs::read_dir(clips_dir) else {
        return entries;
    };
    for item in rd.flatten() {
        let p = item.path();
        if p.is_dir() {
            let game = p.file_name().and_then(|s| s.to_str()).unwrap_or("Desktop").to_string();
            if let Ok(sub) = std::fs::read_dir(&p) {
                for f in sub.flatten() {
                    let fp = f.path();
                    if is_mp4(&fp)
                        && let Some(e) = build_entry(&fp, &game) {
                            entries.push(e);
                        }
                }
            }
        } else if is_mp4(&p)
            && let Some(e) = build_entry(&p, "Desktop") {
                entries.push(e);
            }
    }
    entries.sort_by_key(|a| std::cmp::Reverse(a.modified));
    entries
}

fn is_mp4(p: &Path) -> bool {
    p.is_file() && p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("mp4"))
}

fn build_entry(path: &Path, game: &str) -> Option<ClipEntry> {
    let meta = std::fs::metadata(path).ok()?;
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("clip").to_string();
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let (duration_secs, width, height) = probe_mp4(path).unwrap_or((0.0, 0, 0));
    Some(ClipEntry {
        path: path.to_path_buf(),
        name,
        game: game.to_string(),
        size_bytes: meta.len(),
        modified,
        duration_secs,
        width,
        height,
    })
}

/// Probe duration (seconds) and video dimensions of an MP4 using `IMFSourceReader`.
pub fn probe_mp4(path: &Path) -> Result<(f64, u32, u32)> {
    mf::mf_startup()?;
    let url = HSTRING::from(path.as_os_str());
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&url, None).context("MFCreateSourceReaderFromURL")?;
        let duration_secs = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|pv| i64::try_from(&pv).ok().or_else(|| u64::try_from(&pv).ok().map(|u| u as i64)))
            .map(|hns| hns as f64 / HNS_PER_SEC as f64)
            .unwrap_or(0.0);

        let (width, height) = reader
            .GetNativeMediaType(MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32, 0)
            .ok()
            .and_then(|mt| mf::get_size(&mt, &MF_MT_FRAME_SIZE).ok())
            .unwrap_or((0, 0));

        Ok((duration_secs, width, height))
    }
}

/// Decode a single thumbnail frame (downscaled to fit `max_w`) as RGBA bytes.
pub fn extract_thumbnail(path: &Path, max_w: u32) -> Result<RgbaImage> {
    let _com = mf::com_init();
    mf::mf_startup()?;
    let url = HSTRING::from(path.as_os_str());
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&url, None)?;
        let vstream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

        let out_mt = MFCreateMediaType()?;
        out_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_mt.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        reader.SetCurrentMediaType(vstream, None, &out_mt)?;

        let actual_mt = reader.GetCurrentMediaType(vstream)?;
        let (mut w, mut h) = mf::get_size(&actual_mt, &MF_MT_FRAME_SIZE)?;
        let mut stride = actual_mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(w as i32);

        let mut sample = None;
        for _ in 0..60 {
            let mut flags = 0u32;
            let mut s = None;
            reader.ReadSample(vstream, 0, None, Some(&mut flags), None, Some(&mut s))?;
            if (flags & MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32) != 0
                && let Ok(mt) = reader.GetCurrentMediaType(vstream) {
                    if let Ok((nw, nh)) = mf::get_size(&mt, &MF_MT_FRAME_SIZE) {
                        w = nw;
                        h = nh;
                    }
                    stride = mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).map(|v| v as i32).unwrap_or(w as i32);
                }
            if let Some(got) = s {
                sample = Some(got);
                break;
            }
            if (flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
                break;
            }
        }
        let sample = sample.ok_or_else(|| anyhow!("nenhum frame decodificado"))?;
        let raw = mf::sample_to_bytes(&sample)?;

        let (tw, th) = if w > max_w && w > 0 {
            let th = ((h as u64 * max_w as u64) / w as u64).max(1) as u32;
            (max_w, th)
        } else {
            (w.max(1), h.max(1))
        };

        let abs_stride = (stride.unsigned_abs() as usize).max(w as usize);
        let uv_offset = abs_stride * (h as usize);
        let mut rgba = vec![0u8; (tw * th * 4) as usize];

        for y in 0..th {
            let sy = ((y as u64 * h as u64) / th as u64) as usize;
            let y_row = sy * abs_stride;
            let uv_row = uv_offset + (sy / 2) * abs_stride;
            for x in 0..tw {
                let sx = ((x as u64 * w as u64) / tw as u64) as usize;
                let yi = y_row + sx;
                let uvi = uv_row + (sx & !1);
                let di = ((y * tw + x) * 4) as usize;
                if yi < raw.len() && uvi + 1 < raw.len() {
                    let yv = (raw[yi] as f32 - 16.0) * 1.164383;
                    let u = raw[uvi] as f32 - 128.0;
                    let v = raw[uvi + 1] as f32 - 128.0;
                    let r = (yv + 1.792741 * v).clamp(0.0, 255.0) as u8;
                    let g = (yv - 0.213249 * u - 0.532909 * v).clamp(0.0, 255.0) as u8;
                    let b = (yv + 2.112402 * u).clamp(0.0, 255.0) as u8;
                    rgba[di] = r;
                    rgba[di + 1] = g;
                    rgba[di + 2] = b;
                    rgba[di + 3] = 255;
                }
            }
        }

        Ok(RgbaImage { width: tw, height: th, rgba })
    }
}

/// Rename a clip (keeping its directory and `.mp4` extension). Returns the new path.
pub fn rename_clip(path: &Path, new_stem: &str) -> Result<PathBuf> {
    let clean = crate::pipeline::writer_thread::sanitize_filename(new_stem);
    let new_path = path.with_file_name(format!("{clean}.mp4"));
    if new_path == path {
        return Ok(new_path);
    }
    if new_path.exists() {
        anyhow::bail!("já existe um clipe com esse nome");
    }
    std::fs::rename(path, &new_path).context("renomear clipe")?;
    Ok(new_path)
}

/// Send a clip to the Windows Recycle Bin (falls back to `remove_file`).
pub fn delete_clip(path: &Path) -> Result<()> {
    let mut wide: Vec<u16> = path.as_os_str().to_string_lossy().encode_utf16().collect();
    wide.push(0);
    wide.push(0); // double-null terminated
    let mut op = SHFILEOPSTRUCTW {
        wFunc: FO_DELETE,
        pFrom: PCWSTR(wide.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT).0 as u16,
        ..Default::default()
    };
    let rc = unsafe { SHFileOperationW(&mut op) };
    if rc != 0 {
        std::fs::remove_file(path).context("excluir arquivo")?;
    }
    Ok(())
}

/// Open Windows Explorer with the clip selected.
pub fn reveal_in_explorer(path: &Path) {
    let arg = format!("/select,\"{}\"", path.display());
    let _ = std::process::Command::new("explorer.exe").raw_arg(arg).spawn();
}

use std::os::windows::process::CommandExt;
