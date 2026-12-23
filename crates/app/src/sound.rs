//! Synthesized in-memory WAV sound effects played via Win32 `PlaySoundW`.
//! Works even if the Windows system sound scheme is muted/disabled.

use std::f32::consts::TAU;
use std::sync::OnceLock;

use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};
use windows::core::PCWSTR;

#[derive(Clone, Copy, Debug)]
pub enum SoundKind {
    ClipSaved,
    RecStart,
    RecStop,
}

pub fn play(kind: SoundKind) {
    let wav: &'static [u8] = match kind {
        SoundKind::ClipSaved => {
            static WAV: OnceLock<Vec<u8>> = OnceLock::new();
            // Pleasant ascending double chime (Medal-like)
            WAV.get_or_init(|| build_chime(&[(880.0, 0.0, 0.14, 0.35), (1318.5, 0.085, 0.24, 0.38)]))
        }
        SoundKind::RecStart => {
            static WAV: OnceLock<Vec<u8>> = OnceLock::new();
            WAV.get_or_init(|| build_chime(&[(660.0, 0.0, 0.10, 0.30), (990.0, 0.07, 0.15, 0.32)]))
        }
        SoundKind::RecStop => {
            static WAV: OnceLock<Vec<u8>> = OnceLock::new();
            WAV.get_or_init(|| build_chime(&[(880.0, 0.0, 0.10, 0.30), (587.3, 0.07, 0.16, 0.30)]))
        }
    };

    unsafe {
        let _ = PlaySoundW(
            PCWSTR(wav.as_ptr() as *const u16),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

/// Render a sequence of `(freq_hz, start_sec, dur_sec, amp)` sine tones with soft
/// exponential decay + subtle 2nd harmonic into a 44.1 kHz 16-bit mono WAV buffer.
fn build_chime(notes: &[(f32, f32, f32, f32)]) -> Vec<u8> {
    const RATE: u32 = 44_100;
    let total_sec = notes
        .iter()
        .map(|(_, s, d, _)| s + d)
        .fold(0.0f32, f32::max)
        + 0.02;
    let num_samples = (total_sec * RATE as f32) as usize;
    let mut mix = vec![0.0f32; num_samples];

    for &(freq, start, dur, amp) in notes {
        let s0 = (start * RATE as f32) as usize;
        let len = (dur * RATE as f32) as usize;
        for i in 0..len {
            let idx = s0 + i;
            if idx >= num_samples {
                break;
            }
            let t = i as f32 / RATE as f32;
            let attack = (t / 0.008).min(1.0);
            let decay = (-t * 10.0 / dur.max(0.05) * 0.45).exp();
            let env = attack * decay;
            let wave = (TAU * freq * t).sin() + 0.18 * (TAU * freq * 2.0 * t).sin();
            mix[idx] += wave * amp * env;
        }
    }

    let data_bytes = (num_samples * 2) as u32;
    let mut wav = Vec::with_capacity(44 + data_bytes as usize);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    wav.extend_from_slice(&1u16.to_le_bytes()); // mono
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes()); // byte rate
    wav.extend_from_slice(&2u16.to_le_bytes()); // block align
    wav.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_bytes.to_le_bytes());
    for s in mix {
        let v = (s.clamp(-1.0, 1.0) * 32767.0) as i16;
        wav.extend_from_slice(&v.to_le_bytes());
    }
    wav
}
