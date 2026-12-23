//! Desktop Duplication API capture.

use anyhow::{Context, Result};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

pub enum Acquire {
    /// A new desktop image was copied into the destination texture.
    NewFrame,
    /// Nothing changed on screen since the last frame.
    NoChange,
    /// Duplication was invalidated (mode change, UAC, fullscreen switch...). Recreate it.
    AccessLost,
}

pub struct Duplication {
    dup: IDXGIOutputDuplication,
    context: ID3D11DeviceContext,
    pub width: u32,
    pub height: u32,
}

impl Duplication {
    pub fn new(device: &ID3D11Device, context: &ID3D11DeviceContext, output: &IDXGIOutput1) -> Result<Self> {
        unsafe {
            let dup = output.DuplicateOutput(device).context("DuplicateOutput")?;
            let desc = dup.GetDesc();
            Ok(Self {
                dup,
                context: context.clone(),
                width: desc.ModeDesc.Width,
                height: desc.ModeDesc.Height,
            })
        }
    }

    /// Try to grab the next desktop frame and copy it into `dst` (same size, BGRA).
    pub fn acquire_into(&mut self, dst: &ID3D11Texture2D, timeout_ms: u32) -> Result<Acquire> {
        unsafe {
            let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
            let mut res: Option<IDXGIResource> = None;
            if let Err(e) = self.dup.AcquireNextFrame(timeout_ms, &mut info, &mut res) {
                return match e.code() {
                    c if c == DXGI_ERROR_WAIT_TIMEOUT => Ok(Acquire::NoChange),
                    c if c == DXGI_ERROR_ACCESS_LOST || c == DXGI_ERROR_INVALID_CALL => Ok(Acquire::AccessLost),
                    _ => Err(e).context("AcquireNextFrame"),
                };
            }
            let mut result = Acquire::NoChange;
            if info.LastPresentTime != 0
                && let Some(res) = res {
                    let tex: ID3D11Texture2D = res.cast()?;
                    self.context.CopyResource(dst, &tex);
                    result = Acquire::NewFrame;
                }
            if let Err(e) = self.dup.ReleaseFrame()
                && e.code() == DXGI_ERROR_ACCESS_LOST {
                    return Ok(Acquire::AccessLost);
                }
            Ok(result)
        }
    }
}
