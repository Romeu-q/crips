//! Direct3D 11 device creation and monitor enumeration.

use anyhow::{Context, Result, anyhow};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::core::Interface;

#[derive(Clone, Debug)]
pub struct MonitorInfo {
    /// Index into the flattened list of monitors (what the config stores).
    pub index: usize,
    pub adapter_index: u32,
    pub output_index: u32,
    pub device_name: String,
    pub adapter_name: String,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub primary: bool,
}

impl MonitorInfo {
    pub fn label(&self) -> String {
        format!(
            "Monitor {}{} - {}x{} ({})",
            self.index + 1,
            if self.primary { " (principal)" } else { "" },
            self.width,
            self.height,
            self.adapter_name
        )
    }
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// List all monitors attached to the desktop, across all adapters.
pub fn enumerate_monitors() -> Result<Vec<MonitorInfo>> {
    let mut out = Vec::new();
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut ai = 0u32;
        while let Ok(adapter) = factory.EnumAdapters1(ai) {
            let adesc = adapter.GetDesc1()?;
            let adapter_name = wide_to_string(&adesc.Description);
            let mut oi = 0u32;
            while let Ok(output) = adapter.EnumOutputs(oi) {
                let d = output.GetDesc()?;
                if d.AttachedToDesktop.as_bool() {
                    let r = d.DesktopCoordinates;
                    out.push(MonitorInfo {
                        index: out.len(),
                        adapter_index: ai,
                        output_index: oi,
                        device_name: wide_to_string(&d.DeviceName),
                        adapter_name: adapter_name.clone(),
                        left: r.left,
                        top: r.top,
                        width: (r.right - r.left) as u32,
                        height: (r.bottom - r.top) as u32,
                        primary: r.left == 0 && r.top == 0,
                    });
                }
                oi += 1;
            }
            ai += 1;
        }
    }
    // Put the primary monitor first so index 0 is always the main screen.
    out.sort_by_key(|m| !m.primary);
    for (i, m) in out.iter_mut().enumerate() {
        m.index = i;
    }
    Ok(out)
}

pub struct D3DContext {
    pub device: ID3D11Device,
    pub context: ID3D11DeviceContext,
    pub output: IDXGIOutput1,
    pub monitor: MonitorInfo,
}

/// Create a D3D11 device on the adapter that owns the given monitor.
pub fn create_for_monitor(monitor_index: usize) -> Result<D3DContext> {
    let monitors = enumerate_monitors()?;
    let monitor = monitors
        .get(monitor_index)
        .or_else(|| monitors.first())
        .cloned()
        .ok_or_else(|| anyhow!("nenhum monitor encontrado"))?;
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let adapter = factory.EnumAdapters1(monitor.adapter_index)?;
        let output = adapter.EnumOutputs(monitor.output_index)?;
        let output: IDXGIOutput1 = output.cast().context("IDXGIOutput1")?;

        let mut device = None;
        let mut context = None;
        let levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
        D3D11CreateDevice(
            &adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .context("D3D11CreateDevice")?;
        let device: ID3D11Device = device.ok_or_else(|| anyhow!("no device"))?;
        let context = context.ok_or_else(|| anyhow!("no context"))?;

        // The device is shared with Media Foundation, which uses it from its own threads.
        if let Ok(mt) = device.cast::<ID3D11Multithread>() {
            let _ = mt.SetMultithreadProtected(true);
        }
        // Ask the GPU scheduler to favour us so heavy games don't starve capture/encode.
        if let Ok(dxgi) = device.cast::<IDXGIDevice>() {
            let _ = dxgi.SetGPUThreadPriority(7);
        }

        Ok(D3DContext { device, context, output, monitor })
    }
}

/// Create a 2D texture with the given parameters.
pub fn create_texture(
    device: &ID3D11Device,
    w: u32,
    h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind: D3D11_BIND_FLAG,
    usage: D3D11_USAGE,
    cpu: D3D11_CPU_ACCESS_FLAG,
) -> Result<ID3D11Texture2D> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: format,
        SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: usage,
        BindFlags: bind.0 as u32,
        CPUAccessFlags: cpu.0 as u32,
        MiscFlags: 0,
    };
    let mut tex = None;
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)).context("CreateTexture2D")? };
    tex.ok_or_else(|| anyhow!("CreateTexture2D returned null"))
}
