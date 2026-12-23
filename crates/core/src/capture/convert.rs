//! GPU colour conversion + scaling (BGRA desktop -> NV12 encoder input) via D3D11 Video Processor.

use std::mem::ManuallyDrop;

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::Interface;

pub struct VideoConverter {
    vctx: ID3D11VideoContext,
    vdev: ID3D11VideoDevice,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    input_view: Option<ID3D11VideoProcessorInputView>,
    current_src_rect: [i32; 4],
    pub in_w: u32,
    pub in_h: u32,
    pub out_w: u32,
    pub out_h: u32,
}

/// Largest rectangle with the source aspect ratio centred inside `out_w x out_h`.
pub fn letterbox(in_w: u32, in_h: u32, out_w: u32, out_h: u32) -> RECT {
    let (iw, ih, ow, oh) = (in_w as u64, in_h as u64, out_w as u64, out_h as u64);
    let (w, h) = if iw * oh > ow * ih {
        (ow, (ow * ih / iw).max(2))
    } else {
        ((oh * iw / ih).max(2), oh)
    };
    let x = (ow - w) / 2;
    let y = (oh - h) / 2;
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

impl VideoConverter {
    pub fn new(
        device: &ID3D11Device,
        context: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
    ) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = device.cast().context("ID3D11VideoDevice")?;
            let vctx: ID3D11VideoContext = context.cast().context("ID3D11VideoContext")?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: rate,
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumerator = vdev.CreateVideoProcessorEnumerator(&desc).context("CreateVideoProcessorEnumerator")?;
            let processor = vdev.CreateVideoProcessor(&enumerator, 0).context("CreateVideoProcessor")?;

            let full_in = RECT { left: 0, top: 0, right: in_w as i32, bottom: in_h as i32 };
            let full_out = RECT { left: 0, top: 0, right: out_w as i32, bottom: out_h as i32 };
            let dest = letterbox(in_w, in_h, out_w, out_h);
            vctx.VideoProcessorSetStreamFrameFormat(&processor, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamSourceRect(&processor, 0, true, Some(&full_in));
            vctx.VideoProcessorSetStreamDestRect(&processor, 0, true, Some(&dest));
            vctx.VideoProcessorSetOutputTargetRect(&processor, true, Some(&full_out));
            vctx.VideoProcessorSetStreamAutoProcessingMode(&processor, 0, false);
            let black = D3D11_VIDEO_COLOR {
                Anonymous: D3D11_VIDEO_COLOR_0 {
                    YCbCr: D3D11_VIDEO_COLOR_YCbCrA { Y: 16.0 / 255.0, Cb: 0.5, Cr: 0.5, A: 1.0 },
                },
            };
            vctx.VideoProcessorSetOutputBackgroundColor(&processor, true, &black);
            // Full-range sRGB in, BT.709 limited-range YUV out (what players expect).
            if let Ok(vctx1) = vctx.cast::<ID3D11VideoContext1>() {
                vctx1.VideoProcessorSetStreamColorSpace1(&processor, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
                vctx1.VideoProcessorSetOutputColorSpace1(&processor, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            }

            Ok(Self {
                vctx,
                vdev,
                enumerator,
                processor,
                input_view: None,
                current_src_rect: [0, 0, in_w as i32, in_h as i32],
                in_w,
                in_h,
                out_w,
                out_h,
            })
        }
    }

    /// Update the cropped source region (in monitor-local pixels) and recompute letterbox dest rect.
    pub fn set_source_rect(&mut self, rect: [i32; 4]) {
        let l = rect[0].clamp(0, self.in_w as i32 - 2);
        let t = rect[1].clamp(0, self.in_h as i32 - 2);
        let r = rect[2].clamp(l + 2, self.in_w as i32);
        let b = rect[3].clamp(t + 2, self.in_h as i32);
        let clamped = [l, t, r, b];
        if clamped == self.current_src_rect {
            return;
        }
        self.current_src_rect = clamped;
        let src = RECT { left: l, top: t, right: r, bottom: b };
        let dest = letterbox((r - l) as u32, (b - t) as u32, self.out_w, self.out_h);
        unsafe {
            self.vctx.VideoProcessorSetStreamSourceRect(&self.processor, 0, true, Some(&src));
            self.vctx.VideoProcessorSetStreamDestRect(&self.processor, 0, true, Some(&dest));
        }
    }

    /// Bind the (single, persistent) BGRA input texture.
    pub fn set_input(&mut self, tex: &ID3D11Texture2D) -> Result<()> {
        let desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
            FourCC: 0,
            ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
            },
        };
        let mut view = None;
        unsafe {
            self.vdev
                .CreateVideoProcessorInputView(tex, &self.enumerator, &desc, Some(&mut view))
                .context("CreateVideoProcessorInputView")?;
        }
        self.input_view = view;
        Ok(())
    }

    pub fn create_output_view(&self, tex: &ID3D11Texture2D) -> Result<ID3D11VideoProcessorOutputView> {
        let desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
        };
        let mut view = None;
        unsafe {
            self.vdev
                .CreateVideoProcessorOutputView(tex, &self.enumerator, &desc, Some(&mut view))
                .context("CreateVideoProcessorOutputView")?;
        }
        view.ok_or_else(|| anyhow!("null output view"))
    }

    /// Convert the current input texture into the given output view.
    pub fn convert(&self, out: &ID3D11VideoProcessorOutputView) -> Result<()> {
        let input = self.input_view.clone().ok_or_else(|| anyhow!("no input bound"))?;
        let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
            Enable: true.into(),
            OutputIndex: 0,
            InputFrameOrField: 0,
            PastFrames: 0,
            FutureFrames: 0,
            ppPastSurfaces: std::ptr::null_mut(),
            pInputSurface: ManuallyDrop::new(Some(input)),
            ppFutureSurfaces: std::ptr::null_mut(),
            ppPastSurfacesRight: std::ptr::null_mut(),
            pInputSurfaceRight: ManuallyDrop::new(None),
            ppFutureSurfacesRight: std::ptr::null_mut(),
        };
        let r = unsafe { self.vctx.VideoProcessorBlt(&self.processor, out, 0, std::slice::from_ref(&stream)) };
        unsafe {
            ManuallyDrop::drop(&mut stream.pInputSurface);
            ManuallyDrop::drop(&mut stream.pInputSurfaceRight);
        }
        r.context("VideoProcessorBlt")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn letterbox_same_aspect_fills() {
        let r = letterbox(2560, 1440, 1920, 1080);
        assert_eq!((r.left, r.top, r.right, r.bottom), (0, 0, 1920, 1080));
    }

    #[test]
    fn letterbox_ultrawide_bars_top_bottom() {
        let r = letterbox(3440, 1440, 1920, 1080);
        assert_eq!(r.left, 0);
        assert_eq!(r.right, 1920);
        assert!(r.top > 0);
        assert_eq!(r.bottom - r.top, (1920u64 * 1440 / 3440) as i32);
    }

    #[test]
    fn letterbox_4_3_bars_sides() {
        let r = letterbox(1024, 768, 1920, 1080);
        assert_eq!((r.top, r.bottom), (0, 1080));
        assert_eq!(r.right - r.left, 1440);
        assert_eq!(r.left, 240);
    }
}
