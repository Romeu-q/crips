//! Automatic game detection based on the foreground window, a curated known-games
//! database, user custom entries, and fullscreen/game-library heuristics.

use std::collections::HashMap;
use std::path::Path;

use serde::Deserialize;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClientRect, GetForegroundWindow, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId,
    IsWindowVisible,
};
use windows::core::{BOOL, PWSTR};

use crate::config::CustomGame;

const BUILTIN_GAMES_TOML: &str = include_str!("../../../assets/games.toml");

const IGNORED_EXES: &[&str] = &[
    "explorer.exe",
    "searchhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "applicationframehost.exe",
    "dwm.exe",
    "lockapp.exe",
    "taskmgr.exe",
    "chrome.exe",
    "msedge.exe",
    "firefox.exe",
    "opera.exe",
    "brave.exe",
    "vivaldi.exe",
    "discord.exe",
    "spotify.exe",
    "code.exe",
    "devenv.exe",
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "notepad.exe",
    "obs64.exe",
    "vlc.exe",
    "mpv.exe",
    "crips.exe",
    "steam.exe",
    "steamwebhelper.exe",
    "epicgameslauncher.exe",
    "riotclientux.exe",
    "riotclientservices.exe",
    "battle.net.exe",
];

const GAME_DIR_HINTS: &[&str] = &[
    "\\steamapps\\common\\",
    "\\epic games\\",
    "\\riot games\\",
    "\\xboxgames\\",
    "\\gog galaxy\\games\\",
    "\\ea games\\",
    "\\ubisoft game launcher\\games\\",
];

#[derive(Deserialize)]
struct GamesFile {
    games: HashMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedGame {
    pub name: String,
    pub exe: String,
    pub pid: u32,
}

#[derive(Clone, Debug)]
pub struct WindowSnapshot {
    pub exe_path: String,
    pub title: String,
    pub pid: u32,
    pub covers_monitor: bool,
}

pub struct GameDetector {
    known: HashMap<String, String>,
}

impl GameDetector {
    pub fn new(custom: &[CustomGame]) -> Self {
        let mut known = toml::from_str::<GamesFile>(BUILTIN_GAMES_TOML)
            .map(|f| f.games)
            .unwrap_or_default();
        for g in custom {
            if !g.exe.trim().is_empty() && !g.name.trim().is_empty() {
                known.insert(g.exe.trim().to_ascii_lowercase(), g.name.trim().to_string());
            }
        }
        Self { known }
    }

    /// Inspect the foreground window ONLY: if it is a game, return it together with
    /// its client area rectangle in screen coordinates `[left, top, right, bottom]`.
    pub fn poll_foreground_game(&self) -> Option<(DetectedGame, [i32; 4])> {
        unsafe {
            let hwnd: HWND = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let snap = snapshot_hwnd(hwnd)?;
            let game = self.classify(&snap)?;
            let rect = window_client_screen_rect(hwnd)?;
            Some((game, rect))
        }
    }

    /// Inspect the foreground window first; if it isn't a game (e.g. user Alt-Tabbed
    /// to Crips or Discord), fall back to scanning all visible top-level windows.
    pub fn poll(&self) -> Option<DetectedGame> {
        if let Some(snap) = foreground_snapshot()
            && let Some(game) = self.classify(&snap)
        {
            return Some(game);
        }
        // Fallback: check all visible windows in Z-order (topmost first).
        for snap in visible_window_snapshots() {
            if let Some(game) = self.classify(&snap) {
                return Some(game);
            }
        }
        None
    }

    /// Pure classification logic (unit-testable without real windows).
    pub fn classify(&self, snap: &WindowSnapshot) -> Option<DetectedGame> {
        let exe_lower = Path::new(&snap.exe_path)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase())?;

        if IGNORED_EXES.contains(&exe_lower.as_str()) {
            return None;
        }

        // 1. Exact match in built-in or user custom games table.
        if let Some(name) = self.known.get(&exe_lower) {
            return Some(DetectedGame { name: name.clone(), exe: exe_lower, pid: snap.pid });
        }

        let path_lower = snap.exe_path.to_ascii_lowercase();
        if path_lower.starts_with("c:\\windows\\") {
            return None;
        }

        // 2. Located in a known game launcher library folder.
        let in_game_dir = GAME_DIR_HINTS.iter().any(|h| path_lower.contains(h));

        // 3. Fullscreen/borderless non-browser window or known game folder.
        if in_game_dir || snap.covers_monitor {
            let name = if !snap.title.trim().is_empty() {
                snap.title.trim().to_string()
            } else {
                exe_lower.strip_suffix(".exe").unwrap_or(&exe_lower).to_string()
            };
            return Some(DetectedGame { name, exe: exe_lower, pid: snap.pid });
        }

        None
    }
}

fn foreground_snapshot() -> Option<WindowSnapshot> {
    unsafe {
        let hwnd: HWND = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        snapshot_hwnd(hwnd)
    }
}

fn visible_window_snapshots() -> Vec<WindowSnapshot> {
    let mut hwnds: Vec<HWND> = Vec::new();
    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let list = &mut *(lparam.0 as *mut Vec<HWND>);
                list.push(hwnd);
            }
        }
        BOOL(1)
    }
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut hwnds as *mut Vec<HWND> as isize));
    }
    let mut seen_pids = std::collections::HashSet::new();
    let mut out = Vec::new();
    for hwnd in hwnds {
        if let Some(snap) = unsafe { snapshot_hwnd(hwnd) }
            && seen_pids.insert(snap.pid)
        {
            out.push(snap);
        }
    }
    out
}

unsafe fn snapshot_hwnd(hwnd: HWND) -> Option<WindowSnapshot> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return None;
        }
        let exe_path = process_exe_path(pid)?;
        let title = window_title(hwnd);
        let covers_monitor = window_covers_monitor(hwnd);
        Some(WindowSnapshot { exe_path, title, pid, covers_monitor })
    }
}

unsafe fn process_exe_path(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_FORMAT(0), PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
        let _ = CloseHandle(h);
        if !ok || len == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..len as usize]))
    }
}

unsafe fn window_title(hwnd: HWND) -> String {
    unsafe {
        let mut buf = [0u16; 256];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        }
    }
}

unsafe fn window_client_screen_rect(hwnd: HWND) -> Option<[i32; 4]> {
    unsafe {
        let mut cr = RECT::default();
        if GetClientRect(hwnd, &mut cr).is_err() {
            return None;
        }
        let w = cr.right - cr.left;
        let h = cr.bottom - cr.top;
        if w < 64 || h < 64 {
            return None;
        }
        let mut tl = POINT { x: cr.left, y: cr.top };
        let mut br = POINT { x: cr.right, y: cr.bottom };
        if !ClientToScreen(hwnd, &mut tl).as_bool() || !ClientToScreen(hwnd, &mut br).as_bool() {
            return None;
        }
        Some([tl.x, tl.y, br.x, br.y])
    }
}

unsafe fn window_covers_monitor(hwnd: HWND) -> bool {
    unsafe {
        let mut wr = RECT::default();
        if GetWindowRect(hwnd, &mut wr).is_err() {
            return false;
        }
        let hmon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        if !GetMonitorInfoW(hmon, &mut mi).as_bool() {
            return false;
        }
        let mr = mi.rcMonitor;
        // Allow a few pixels of tolerance for borderless windows.
        wr.left <= mr.left + 2
            && wr.top <= mr.top + 2
            && wr.right >= mr.right - 2
            && wr.bottom >= mr.bottom - 2
            && (wr.right - wr.left) >= 640
            && (wr.bottom - wr.top) >= 480
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_builtin_game() {
        let d = GameDetector::new(&[]);
        let g = d
            .classify(&WindowSnapshot {
                exe_path: r"C:\Riot Games\VALORANT\live\ShooterGame\Binaries\Win64\VALORANT-Win64-Shipping.exe".into(),
                title: "VALORANT  ".into(),
                pid: 42,
                covers_monitor: false,
            })
            .unwrap();
        assert_eq!(g.name, "Valorant");
    }

    #[test]
    fn matches_custom_game() {
        let d = GameDetector::new(&[CustomGame { exe: "MyIndie.exe".into(), name: "My Indie".into() }]);
        let g = d
            .classify(&WindowSnapshot {
                exe_path: r"D:\Games\MyIndie.exe".into(),
                title: "Window".into(),
                pid: 1,
                covers_monitor: false,
            })
            .unwrap();
        assert_eq!(g.name, "My Indie");
    }

    #[test]
    fn ignores_browsers_even_fullscreen() {
        let d = GameDetector::new(&[]);
        assert!(d
            .classify(&WindowSnapshot {
                exe_path: r"C:\Program Files\Google\Chrome\Application\chrome.exe".into(),
                title: "YouTube".into(),
                pid: 2,
                covers_monitor: true,
            })
            .is_none());
    }

    #[test]
    fn heuristic_detects_steam_or_fullscreen_game() {
        let d = GameDetector::new(&[]);
        let g = d
            .classify(&WindowSnapshot {
                exe_path: r"D:\SteamLibrary\steamapps\common\SomeNewGame\game.exe".into(),
                title: "Some New Game".into(),
                pid: 3,
                covers_monitor: false,
            })
            .unwrap();
        assert_eq!(g.name, "Some New Game");
    }
}
