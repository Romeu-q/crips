//! Top-left click-through overlay toast window rendered natively via Win32 GDI.
//!
//! Uses `WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW`
//! so it appears over borderless/windowed games without stealing focus, blocking mouse clicks,
//! or injecting anything into the game process.

use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use crossbeam_channel::{Sender, unbounded};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR};

const OVERLAY_W: i32 = 310;
const OVERLAY_H: i32 = 66;
const MARGIN_X: i32 = 22;
const MARGIN_Y: i32 = 22;

#[derive(Clone, Copy, Debug)]
pub enum OverlayAccent {
    Green,
    Purple,
    Red,
}

impl OverlayAccent {
    fn colorref(self) -> COLORREF {
        // Win32 COLORREF is 0x00BBGGRR
        match self {
            Self::Green => COLORREF(0x0071CC2E),
            Self::Purple => COLORREF(0x00FF5C7C),
            Self::Red => COLORREF(0x004B4DEB),
        }
    }
}

#[derive(Clone, Debug)]
struct ToastData {
    title: String,
    subtitle: String,
    accent: OverlayAccent,
}

static CURRENT_TOAST: Mutex<Option<ToastData>> = Mutex::new(None);

pub struct OverlayNotifier {
    tx: Sender<ToastData>,
}

impl OverlayNotifier {
    pub fn spawn() -> Self {
        let (tx, rx) = unbounded::<ToastData>();
        thread::Builder::new()
            .name("crips-overlay".into())
            .spawn(move || run_overlay_thread(rx))
            .ok();
        Self { tx }
    }

    pub fn show(&self, title: impl Into<String>, subtitle: impl Into<String>, accent: OverlayAccent) {
        let _ = self.tx.send(ToastData {
            title: title.into(),
            subtitle: subtitle.into(),
            accent,
        });
    }
}

fn run_overlay_thread(rx: crossbeam_channel::Receiver<ToastData>) {
    let hwnd = match create_overlay_window() {
        Some(h) => h,
        None => return,
    };

    let mut hide_at: Option<Instant> = None;
    let mut visible = false;

    loop {
        // Pump Win32 messages
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }

        // Check for new toast notifications (keep latest if multiple queued)
        let mut latest = None;
        while let Ok(t) = rx.try_recv() {
            latest = Some(t);
        }
        if let Some(toast) = latest {
            *CURRENT_TOAST.lock().unwrap() = Some(toast);
            hide_at = Some(Instant::now() + Duration::from_millis(2800));
            visible = true;
            unsafe {
                let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 238, LWA_ALPHA);
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    MARGIN_X,
                    MARGIN_Y,
                    OVERLAY_W,
                    OVERLAY_H,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
                let _ = InvalidateRect(Some(hwnd), None, true);
                let _ = UpdateWindow(hwnd);
            }
        }

        // Smooth fade-out after hold time
        if let Some(deadline) = hide_at {
            let now = Instant::now();
            if now >= deadline {
                let fade_ms = now.duration_since(deadline).as_millis() as u64;
                if fade_ms >= 350 {
                    if visible {
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                        visible = false;
                    }
                    hide_at = None;
                } else {
                    let alpha = ((350 - fade_ms) * 238 / 350) as u8;
                    unsafe {
                        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), alpha, LWA_ALPHA);
                    }
                }
            }
        }

        thread::sleep(Duration::from_millis(16));
    }
}

fn create_overlay_window() -> Option<HWND> {
    unsafe {
        let hinst: HINSTANCE = GetModuleHandleW(None).ok()?.into();
        let class_name = HSTRING::from("CripsOverlayToastClass");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst,
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        let _ = RegisterClassW(&wc);

        let ex_style = WS_EX_TOPMOST
            | WS_EX_LAYERED
            | WS_EX_TRANSPARENT
            | WS_EX_NOACTIVATE
            | WS_EX_TOOLWINDOW;

        let hwnd = CreateWindowExW(
            ex_style,
            PCWSTR(class_name.as_ptr()),
            PCWSTR::null(),
            WS_POPUP,
            MARGIN_X,
            MARGIN_Y,
            OVERLAY_W,
            OVERLAY_H,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()?;

        // Rounded corners
        let rgn = CreateRoundRectRgn(0, 0, OVERLAY_W + 1, OVERLAY_H + 1, 18, 18);
        let _ = SetWindowRgn(hwnd, Some(rgn), false);
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 238, LWA_ALPHA);
        Some(hwnd)
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            unsafe {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                paint_toast(hdc);
                let _ = EndPaint(hwnd, &ps);
            }
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

unsafe fn paint_toast(hdc: HDC) {
    let data = CURRENT_TOAST.lock().unwrap().clone();
    let Some(toast) = data else { return };

    unsafe {
        // Dark rounded background + colored border
        let bg_brush = CreateSolidBrush(COLORREF(0x001E1714)); // #14171E
        let border_pen = CreatePen(PS_SOLID, 2, toast.accent.colorref());
        let old_brush = SelectObject(hdc, bg_brush.into());
        let old_pen = SelectObject(hdc, border_pen.into());
        let _ = RoundRect(hdc, 1, 1, OVERLAY_W - 1, OVERLAY_H - 1, 16, 16);

        // Colored indicator dot on the left
        let dot_brush = CreateSolidBrush(toast.accent.colorref());
        let dot_pen = CreatePen(PS_SOLID, 1, toast.accent.colorref());
        SelectObject(hdc, dot_brush.into());
        SelectObject(hdc, dot_pen.into());
        let _ = RoundRect(hdc, 16, 25, 30, 39, 14, 14);

        // Fonts
        let face = HSTRING::from("Segoe UI");
        let title_font = CreateFontW(
            -16,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        );
        let sub_font = CreateFontW(
            -13,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            PCWSTR(face.as_ptr()),
        );

        let _ = SetBkMode(hdc, TRANSPARENT);

        // Title
        let old_font = SelectObject(hdc, title_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00FFFFFF));
        let mut title_w: Vec<u16> = toast.title.encode_utf16().collect();
        let mut r_title = RECT { left: 42, top: 12, right: OVERLAY_W - 14, bottom: 34 };
        let _ = DrawTextW(hdc, &mut title_w, &mut r_title, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        // Subtitle
        SelectObject(hdc, sub_font.into());
        let _ = SetTextColor(hdc, COLORREF(0x00B8A89E));
        let mut sub_w: Vec<u16> = toast.subtitle.encode_utf16().collect();
        let mut r_sub = RECT { left: 42, top: 35, right: OVERLAY_W - 14, bottom: 56 };
        let _ = DrawTextW(hdc, &mut sub_w, &mut r_sub, DT_LEFT | DT_SINGLELINE | DT_END_ELLIPSIS);

        // Cleanup GDI objects
        SelectObject(hdc, old_font);
        SelectObject(hdc, old_brush);
        SelectObject(hdc, old_pen);
        let _ = DeleteObject(title_font.into());
        let _ = DeleteObject(sub_font.into());
        let _ = DeleteObject(dot_brush.into());
        let _ = DeleteObject(dot_pen.into());
        let _ = DeleteObject(bg_brush.into());
        let _ = DeleteObject(border_pen.into());
    }
}
