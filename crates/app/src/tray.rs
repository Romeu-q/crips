//! System tray icon with status-colored badge and quick-action context menu.

use anyhow::Result;
use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayStatus {
    Idle,
    Buffering,
    Recording,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    SaveClip,
    ToggleRecord,
    ToggleBuffer,
    Quit,
}

pub struct TrayController {
    tray: TrayIcon,
    status: TrayStatus,
    id_open: MenuId,
    id_clip: MenuId,
    id_rec: MenuId,
    id_buf: MenuId,
    id_quit: MenuId,
}

impl TrayController {
    pub fn new() -> Result<Self> {
        let menu = Menu::new();
        let m_open = MenuItem::new("Abrir Crips", true, None);
        let m_clip = MenuItem::new("Salvar clipe", true, None);
        let m_rec = MenuItem::new("Iniciar / Parar gravação", true, None);
        let m_buf = MenuItem::new("Pausar / Retomar buffer", true, None);
        let m_quit = MenuItem::new("Sair", true, None);

        let id_open = m_open.id().clone();
        let id_clip = m_clip.id().clone();
        let id_rec = m_rec.id().clone();
        let id_buf = m_buf.id().clone();
        let id_quit = m_quit.id().clone();

        menu.append(&m_open)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&m_clip)?;
        menu.append(&m_rec)?;
        menu.append(&m_buf)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&m_quit)?;

        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("Crips - Clipador de jogos")
            .with_icon(make_status_icon(TrayStatus::Idle))
            .build()?;

        Ok(Self {
            tray,
            status: TrayStatus::Idle,
            id_open,
            id_clip,
            id_rec,
            id_buf,
            id_quit,
        })
    }

    pub fn set_status(&mut self, status: TrayStatus) {
        if self.status != status {
            self.status = status;
            let _ = self.tray.set_icon(Some(make_status_icon(status)));
            let tip = match status {
                TrayStatus::Idle => "Crips - Parado",
                TrayStatus::Buffering => "Crips - Buffer ativo",
                TrayStatus::Recording => "Crips - Gravando...",
            };
            let _ = self.tray.set_tooltip(Some(tip));
        }
    }

    pub fn poll(&self) -> Vec<TrayAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = MenuEvent::receiver().try_recv() {
            if ev.id == self.id_open {
                actions.push(TrayAction::ShowWindow);
            } else if ev.id == self.id_clip {
                actions.push(TrayAction::SaveClip);
            } else if ev.id == self.id_rec {
                actions.push(TrayAction::ToggleRecord);
            } else if ev.id == self.id_buf {
                actions.push(TrayAction::ToggleBuffer);
            } else if ev.id == self.id_quit {
                actions.push(TrayAction::Quit);
            }
        }
        while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = ev {
                actions.push(TrayAction::ShowWindow);
            }
        }
        actions
    }
}

/// Generate a crisp 32x32 circular badge icon with an inner dot for the tray.
pub fn make_status_icon(status: TrayStatus) -> Icon {
    let (rgba, w, h) = make_icon_rgba(status);
    Icon::from_rgba(rgba, w, h).expect("valid tray icon rgba")
}

pub fn make_icon_rgba(status: TrayStatus) -> (Vec<u8>, u32, u32) {
    let (w, h) = (32u32, 32u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let (r, g, b) = match status {
        TrayStatus::Idle => (130u8, 136, 152),
        TrayStatus::Buffering => (46, 204, 113),
        TrayStatus::Recording => (231, 76, 60),
    };
    let cx = 15.5f32;
    let cy = 15.5f32;
    for y in 0..h {
        for x in 0..w {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let dist = (dx * dx + dy * dy).sqrt();
            let i = ((y * w + x) * 4) as usize;
            if dist <= 13.5 {
                let alpha = if dist > 12.2 { ((13.5 - dist) / 1.3 * 255.0) as u8 } else { 255 };
                if dist <= 6.0 {
                    rgba[i] = 255;
                    rgba[i + 1] = 255;
                    rgba[i + 2] = 255;
                    rgba[i + 3] = alpha;
                } else {
                    rgba[i] = r;
                    rgba[i + 1] = g;
                    rgba[i + 2] = b;
                    rgba[i + 3] = alpha;
                }
            }
        }
    }
    (rgba, w, h)
}
