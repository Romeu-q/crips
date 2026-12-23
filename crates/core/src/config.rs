//! User configuration, persisted as TOML in `%APPDATA%\Crips\config.toml`.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    P720,
    P1080,
    P1440,
    Native,
}

impl Resolution {
    pub const ALL: [Resolution; 4] = [Self::P720, Self::P1080, Self::P1440, Self::Native];

    /// Output size for a given source size, keeping aspect ratio and even dimensions.
    pub fn output_size(self, src_w: u32, src_h: u32) -> (u32, u32) {
        let target_h = match self {
            Self::P720 => 720,
            Self::P1080 => 1080,
            Self::P1440 => 1440,
            Self::Native => src_h,
        };
        let (w, h) = if target_h >= src_h {
            (src_w, src_h)
        } else {
            let w = (src_w as u64 * target_h as u64 / src_h as u64) as u32;
            (w, target_h)
        };
        (w & !1, h & !1)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::P720 => "720p",
            Self::P1080 => "1080p",
            Self::P1440 => "1440p",
            Self::Native => "Nativa",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

impl Codec {
    pub fn label(self) -> &'static str {
        match self {
            Self::H264 => "H.264",
            Self::Hevc => "HEVC (H.265)",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioMode {
    /// Game + mic mixed into a single AAC track.
    Mixed,
    /// Track 1 = game/system, track 2 = microphone.
    SeparateTracks,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    /// Crop to the game window client area and pause capture when Alt-Tabbed.
    GameOnly,
    /// Capture the entire monitor continuously.
    FullMonitor,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferMode {
    /// Replay buffer always running.
    Always,
    /// Replay buffer only runs while a game is detected.
    OnlyWhenGameDetected,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    pub replay_seconds: u32,
    pub resolution: Resolution,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: Codec,
    pub monitor_index: usize,
    pub capture_mode: CaptureMode,
    pub capture_cursor: bool,

    pub capture_system_audio: bool,
    pub capture_mic: bool,
    /// WASAPI endpoint id; `None` = default communications/console device.
    pub mic_device_id: Option<String>,
    pub audio_mode: AudioMode,
    pub game_volume: f32,
    pub mic_volume: f32,
    pub audio_bitrate_kbps: u32,

    pub clips_dir: PathBuf,
    pub hotkey_clip: String,
    pub hotkey_record: String,
    pub buffer_mode: BufferMode,
    /// Prepend the replay buffer contents when starting a manual recording.
    pub record_include_buffer: bool,
    pub start_with_windows: bool,
    pub start_minimized: bool,
    pub play_sounds: bool,
    /// Extra user-defined games: exe file name (lowercase) -> display name.
    pub custom_games: Vec<CustomGame>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct CustomGame {
    pub exe: String,
    pub name: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            replay_seconds: 30,
            resolution: Resolution::P1080,
            fps: 60,
            bitrate_kbps: 20_000,
            codec: Codec::H264,
            monitor_index: 0,
            capture_mode: CaptureMode::GameOnly,
            capture_cursor: false,
            capture_system_audio: true,
            capture_mic: false,
            mic_device_id: None,
            audio_mode: AudioMode::Mixed,
            game_volume: 1.0,
            mic_volume: 1.0,
            audio_bitrate_kbps: 160,
            clips_dir: default_clips_dir(),
            hotkey_clip: "F8".into(),
            hotkey_record: "F9".into(),
            buffer_mode: BufferMode::Always,
            record_include_buffer: false,
            start_with_windows: false,
            start_minimized: false,
            play_sounds: true,
            custom_games: Vec::new(),
        }
    }
}

pub fn default_clips_dir() -> PathBuf {
    directories::UserDirs::new()
        .and_then(|u| u.video_dir().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Crips")
}

/// `%APPDATA%\Crips`
pub fn config_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "Crips")
        .map(|p| p.config_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from("."))
}

/// `%LOCALAPPDATA%\Crips`
pub fn cache_dir() -> PathBuf {
    directories::ProjectDirs::from("", "", "Crips")
        .map(|p| p.cache_dir().to_path_buf())
        .unwrap_or_else(|| PathBuf::from(".cache"))
}

impl Config {
    pub fn default_path() -> PathBuf {
        config_dir().join("config.toml")
    }

    pub fn load_or_default() -> Self {
        Self::load(&Self::default_path()).unwrap_or_default()
    }

    pub fn load(path: &Path) -> Result<Self> {
        let s = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        let mut cfg: Config = toml::from_str(&s).context("parsing config")?;
        cfg.sanitize();
        Ok(cfg)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(path, toml::to_string_pretty(self)?)?;
        Ok(())
    }

    pub fn save_default(&self) -> Result<()> {
        self.save(&Self::default_path())
    }

    /// Clamp values into supported ranges.
    pub fn sanitize(&mut self) {
        self.replay_seconds = self.replay_seconds.clamp(5, 600);
        self.fps = self.fps.clamp(10, 240);
        self.bitrate_kbps = self.bitrate_kbps.clamp(1_000, 150_000);
        self.audio_bitrate_kbps = match self.audio_bitrate_kbps {
            0..=111 => 96,
            112..=143 => 128,
            144..=175 => 160,
            _ => 192,
        };
        self.game_volume = self.game_volume.clamp(0.0, 2.0);
        self.mic_volume = self.mic_volume.clamp(0.0, 2.0);
    }

    /// Settings that require restarting the capture session when changed.
    pub fn capture_settings_differ(&self, other: &Config) -> bool {
        self.replay_seconds != other.replay_seconds
            || self.resolution != other.resolution
            || self.fps != other.fps
            || self.bitrate_kbps != other.bitrate_kbps
            || self.codec != other.codec
            || self.monitor_index != other.monitor_index
            || self.capture_cursor != other.capture_cursor
            || self.capture_system_audio != other.capture_system_audio
            || self.capture_mic != other.capture_mic
            || self.mic_device_id != other.mic_device_id
            || self.audio_mode != other.audio_mode
            || self.audio_bitrate_kbps != other.audio_bitrate_kbps
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toml_roundtrip() {
        let mut c = Config::default();
        c.custom_games.push(CustomGame { exe: "foo.exe".into(), name: "Foo".into() });
        c.capture_mic = true;
        let s = toml::to_string_pretty(&c).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(c, back);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let c: Config = toml::from_str("fps = 30").unwrap();
        assert_eq!(c.fps, 30);
        assert_eq!(c.replay_seconds, 30);
        assert_eq!(c.hotkey_clip, "F8");
    }

    #[test]
    fn sanitize_clamps() {
        let mut c = Config { fps: 1000, replay_seconds: 1, audio_bitrate_kbps: 150, ..Default::default() };
        c.sanitize();
        assert_eq!(c.fps, 240);
        assert_eq!(c.replay_seconds, 5);
        assert_eq!(c.audio_bitrate_kbps, 160);
    }

    #[test]
    fn output_size_keeps_aspect() {
        assert_eq!(Resolution::P1080.output_size(2560, 1440), (1920, 1080));
        assert_eq!(Resolution::P1080.output_size(1920, 1080), (1920, 1080));
        assert_eq!(Resolution::P1440.output_size(1920, 1080), (1920, 1080));
        assert_eq!(Resolution::P720.output_size(3440, 1440), (1720, 720));
        assert_eq!(Resolution::Native.output_size(1366, 768), (1366, 768));
    }
}
