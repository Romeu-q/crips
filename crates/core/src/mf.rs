//! Media Foundation / COM helpers shared by the whole pipeline.

use std::sync::{Arc, OnceLock};

use anyhow::{Context, Result, anyhow};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoUninitialize};
use windows::core::{GUID, Interface};

/// `MF_VERSION` = (MF_SDK_VERSION << 16) | MF_API_VERSION
const MF_VERSION: u32 = (0x0002 << 16) | 0x0070;

/// RAII guard for per-thread COM initialization (MTA).
pub struct ComGuard {
    owns: bool,
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.owns {
            unsafe { CoUninitialize() };
        }
    }
}

/// Initialize COM on the current thread in the multithreaded apartment.
pub fn com_init() -> ComGuard {
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    // S_OK / S_FALSE both require a matching CoUninitialize; RPC_E_CHANGED_MODE does not.
    ComGuard { owns: hr.is_ok() }
}

/// Start Media Foundation once per process (never shut down; lives for the process).
pub fn mf_startup() -> Result<()> {
    static STARTED: OnceLock<std::result::Result<(), String>> = OnceLock::new();
    STARTED
        .get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL).map_err(|e| e.to_string()) })
        .clone()
        .map_err(|e| anyhow!("MFStartup failed: {e}"))
}

pub fn pack_u32x2(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | lo as u64
}

pub fn unpack_u32x2(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

/// `MFSetAttributeSize` (inline in the SDK headers).
pub fn set_size(attrs: &IMFAttributes, key: &GUID, w: u32, h: u32) -> Result<()> {
    unsafe { attrs.SetUINT64(key, pack_u32x2(w, h))? };
    Ok(())
}

/// `MFSetAttributeRatio` (inline in the SDK headers).
pub fn set_ratio(attrs: &IMFAttributes, key: &GUID, num: u32, den: u32) -> Result<()> {
    unsafe { attrs.SetUINT64(key, pack_u32x2(num, den))? };
    Ok(())
}

pub fn get_size(attrs: &IMFAttributes, key: &GUID) -> Result<(u32, u32)> {
    Ok(unpack_u32x2(unsafe { attrs.GetUINT64(key)? }))
}

pub fn get_blob(attrs: &IMFAttributes, key: &GUID) -> Option<Vec<u8>> {
    unsafe {
        let size = attrs.GetBlobSize(key).ok()?;
        let mut v = vec![0u8; size as usize];
        attrs.GetBlob(key, &mut v, None).ok()?;
        Some(v)
    }
}

/// A serialized `IMFMediaType`, so formats can cross thread boundaries as plain bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MediaTypeBlob(pub Arc<[u8]>);

impl MediaTypeBlob {
    pub fn from_media_type(mt: &IMFMediaType) -> Result<Self> {
        unsafe {
            let n = MFGetAttributesAsBlobSize(mt)?;
            let mut v = vec![0u8; n as usize];
            MFGetAttributesAsBlob(mt, &mut v)?;
            Ok(Self(v.into()))
        }
    }

    pub fn to_media_type(&self) -> Result<IMFMediaType> {
        unsafe {
            let mt = MFCreateMediaType()?;
            MFInitAttributesFromBlob(&mt, &self.0).context("MFInitAttributesFromBlob")?;
            Ok(mt)
        }
    }
}

/// Wrap a byte slice into a new `IMFSample` with timing info.
pub fn sample_from_bytes(data: &[u8], pts: i64, duration: i64, keyframe: bool) -> Result<IMFSample> {
    unsafe {
        let buf = MFCreateMemoryBuffer(data.len().max(1) as u32)?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), ptr, data.len());
        buf.Unlock()?;
        buf.SetCurrentLength(data.len() as u32)?;
        let s = MFCreateSample()?;
        s.AddBuffer(&buf)?;
        s.SetSampleTime(pts)?;
        s.SetSampleDuration(duration)?;
        if keyframe {
            s.SetUINT32(&MFSampleExtension_CleanPoint, 1)?;
        }
        Ok(s)
    }
}

/// Copy all bytes of a sample into a Vec.
pub fn sample_to_bytes(s: &IMFSample) -> Result<Vec<u8>> {
    unsafe {
        let buf = s.ConvertToContiguousBuffer()?;
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buf.Lock(&mut ptr, None, Some(&mut len))?;
        let v = std::slice::from_raw_parts(ptr, len as usize).to_vec();
        buf.Unlock()?;
        Ok(v)
    }
}

pub fn sample_is_keyframe(s: &IMFSample) -> bool {
    unsafe { s.GetUINT32(&MFSampleExtension_CleanPoint).map(|v| v != 0).unwrap_or(false) }
}

/// Enumerate MFTs and return the activation objects (first = best match).
pub fn enum_mfts(
    category: GUID,
    flags: MFT_ENUM_FLAG,
    input: Option<MFT_REGISTER_TYPE_INFO>,
    output: Option<MFT_REGISTER_TYPE_INFO>,
) -> Result<Vec<IMFActivate>> {
    unsafe {
        let mut pp: *mut Option<IMFActivate> = std::ptr::null_mut();
        let mut count = 0u32;
        MFTEnumEx(
            category,
            flags,
            input.as_ref().map(|i| i as *const _),
            output.as_ref().map(|o| o as *const _),
            &mut pp,
            &mut count,
        )?;
        let mut out = Vec::with_capacity(count as usize);
        if !pp.is_null() {
            for i in 0..count as usize {
                if let Some(a) = std::ptr::read(pp.add(i)) {
                    out.push(a);
                }
            }
            windows::Win32::System::Com::CoTaskMemFree(Some(pp as *const _));
        }
        Ok(out)
    }
}

/// Friendly name of an MFT activation object.
pub fn activate_name(a: &IMFActivate) -> String {
    unsafe {
        let mut p = windows::core::PWSTR::null();
        let mut len = 0u32;
        if a.GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut p, &mut len).is_ok() && !p.is_null() {
            let s = p.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
            return s;
        }
    }
    "Unknown MFT".into()
}

/// Cast helper with a readable error.
pub fn cast<T: Interface, U: Interface>(u: &U, what: &str) -> Result<T> {
    u.cast::<T>().with_context(|| format!("QueryInterface {what}"))
}
