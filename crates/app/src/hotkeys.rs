//! Global hotkey parsing and management (e.g. "F8", "Ctrl+Shift+F9").

use anyhow::{Result, bail};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use global_hotkey::{GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState};
use tracing::warn;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyAction {
    SaveClip,
    ToggleRecord,
}

pub struct HotkeyController {
    manager: GlobalHotKeyManager,
    clip_hk: Option<HotKey>,
    record_hk: Option<HotKey>,
}

impl HotkeyController {
    pub fn new(clip_str: &str, record_str: &str) -> Result<Self> {
        let manager = GlobalHotKeyManager::new()?;
        let mut ctrl = Self { manager, clip_hk: None, record_hk: None };
        ctrl.update(clip_str, record_str);
        Ok(ctrl)
    }

    pub fn update(&mut self, clip_str: &str, record_str: &str) {
        if let Some(hk) = self.clip_hk.take() {
            let _ = self.manager.unregister(hk);
        }
        if let Some(hk) = self.record_hk.take() {
            let _ = self.manager.unregister(hk);
        }
        match parse_hotkey(clip_str) {
            Ok(hk) => {
                if let Err(e) = self.manager.register(hk) {
                    warn!("falha ao registrar atalho de clipe '{clip_str}': {e}");
                } else {
                    self.clip_hk = Some(hk);
                }
            }
            Err(e) => warn!("atalho de clipe inválido '{clip_str}': {e}"),
        }
        match parse_hotkey(record_str) {
            Ok(hk) => {
                if let Err(e) = self.manager.register(hk) {
                    warn!("falha ao registrar atalho de gravação '{record_str}': {e}");
                } else {
                    self.record_hk = Some(hk);
                }
            }
            Err(e) => warn!("atalho de gravação inválido '{record_str}': {e}"),
        }
    }

    /// Drain pending hotkey events and return triggered actions.
    pub fn poll(&self) -> Vec<HotkeyAction> {
        let mut actions = Vec::new();
        while let Ok(ev) = GlobalHotKeyEvent::receiver().try_recv() {
            if ev.state != HotKeyState::Pressed {
                continue;
            }
            if self.clip_hk.is_some_and(|h| h.id() == ev.id) {
                actions.push(HotkeyAction::SaveClip);
            } else if self.record_hk.is_some_and(|h| h.id() == ev.id) {
                actions.push(HotkeyAction::ToggleRecord);
            }
        }
        actions
    }
}

pub fn parse_hotkey(spec: &str) -> Result<HotKey> {
    let mut mods = Modifiers::empty();
    let mut code: Option<Code> = None;

    for raw in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        match raw.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= Modifiers::CONTROL,
            "shift" => mods |= Modifiers::SHIFT,
            "alt" => mods |= Modifiers::ALT,
            "win" | "super" | "meta" => mods |= Modifiers::META,
            other => {
                code = Some(parse_code(other)?);
            }
        }
    }
    let Some(c) = code else {
        bail!("nenhuma tecla principal em '{spec}'");
    };
    let m = if mods.is_empty() { None } else { Some(mods) };
    Ok(HotKey::new(m, c))
}

fn parse_code(s: &str) -> Result<Code> {
    let c = match s {
        "f1" => Code::F1,
        "f2" => Code::F2,
        "f3" => Code::F3,
        "f4" => Code::F4,
        "f5" => Code::F5,
        "f6" => Code::F6,
        "f7" => Code::F7,
        "f8" => Code::F8,
        "f9" => Code::F9,
        "f10" => Code::F10,
        "f11" => Code::F11,
        "f12" => Code::F12,
        "a" => Code::KeyA,
        "b" => Code::KeyB,
        "c" => Code::KeyC,
        "d" => Code::KeyD,
        "e" => Code::KeyE,
        "f" => Code::KeyF,
        "g" => Code::KeyG,
        "h" => Code::KeyH,
        "i" => Code::KeyI,
        "j" => Code::KeyJ,
        "k" => Code::KeyK,
        "l" => Code::KeyL,
        "m" => Code::KeyM,
        "n" => Code::KeyN,
        "o" => Code::KeyO,
        "p" => Code::KeyP,
        "q" => Code::KeyQ,
        "r" => Code::KeyR,
        "s" => Code::KeyS,
        "t" => Code::KeyT,
        "u" => Code::KeyU,
        "v" => Code::KeyV,
        "w" => Code::KeyW,
        "x" => Code::KeyX,
        "y" => Code::KeyY,
        "z" => Code::KeyZ,
        "0" => Code::Digit0,
        "1" => Code::Digit1,
        "2" => Code::Digit2,
        "3" => Code::Digit3,
        "4" => Code::Digit4,
        "5" => Code::Digit5,
        "6" => Code::Digit6,
        "7" => Code::Digit7,
        "8" => Code::Digit8,
        "9" => Code::Digit9,
        "insert" | "ins" => Code::Insert,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" | "pgup" => Code::PageUp,
        "pagedown" | "pgdn" => Code::PageDown,
        "pause" => Code::Pause,
        "printscreen" | "prtsc" => Code::PrintScreen,
        "scrolllock" => Code::ScrollLock,
        _ => bail!("tecla não suportada: '{s}'"),
    };
    Ok(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_simple_and_modified_hotkeys() {
        assert!(parse_hotkey("F8").is_ok());
        assert!(parse_hotkey("Ctrl+Shift+F9").is_ok());
        assert!(parse_hotkey("Alt+C").is_ok());
        assert!(parse_hotkey("Ctrl+").is_err());
        assert!(parse_hotkey("InvalidKey").is_err());
    }
}
