//! Audio mixer: aligns game/system loopback and microphone to the session clock,
//! fills loopback silence gaps, applies volumes, and emits 1024-sample PCM16 frames.

use std::collections::VecDeque;

use crate::audio::resample::TARGET_RATE;
use crate::clock::HNS_PER_SEC;

/// AAC-LC frame size in stereo sample frames (1024 / 48000 = 21.333ms).
pub const AAC_FRAME_SAMPLES: usize = 1024;
pub const AAC_FRAME_DURATION_HNS: i64 = (AAC_FRAME_SAMPLES as i64 * HNS_PER_SEC) / TARGET_RATE as i64;

/// A single PCM16 stereo block ready for the AAC encoder.
pub struct PcmBlock {
    pub pts: i64,
    pub duration: i64,
    pub pcm16: Vec<u8>,
}

/// Queue of stereo f32 samples with simple drift clamping so audio stays synced to video.
pub struct SourceQueue {
    samples: VecDeque<f32>,
    max_samples: usize,
}

impl SourceQueue {
    pub fn new(max_ms: usize) -> Self {
        let max_samples = (TARGET_RATE as usize * max_ms / 1000) * 2;
        Self { samples: VecDeque::with_capacity(max_samples), max_samples }
    }

    pub fn push(&mut self, stereo_f32: &[f32]) {
        self.samples.extend(stereo_f32.iter().copied());
        // Prevent unbounded latency if a source runs slightly fast.
        if self.samples.len() > self.max_samples {
            let excess = self.samples.len() - self.max_samples;
            let drop_n = excess & !1;
            self.samples.drain(..drop_n);
        }
    }

    /// Pop up to `frames` stereo frames; pads with silence if fewer are available.
    pub fn pop_into(&mut self, frames: usize, out: &mut [f32]) {
        let need = frames * 2;
        let avail = self.samples.len().min(need);
        for item in out.iter_mut().take(avail) {
            *item = self.samples.pop_front().unwrap();
        }
        for item in out.iter_mut().take(need).skip(avail) {
            *item = 0.0;
        }
    }
}

/// Mix `game` and `mic` buffers (both stereo f32) with volumes into interleaved i16 bytes.
pub fn mix_to_pcm16(game: &[f32], game_vol: f32, mic: Option<(&[f32], f32)>) -> Vec<u8> {
    let mut out = Vec::with_capacity(game.len() * 2);
    match mic {
        Some((m, mic_vol)) => {
            for (g, mv) in game.iter().zip(m.iter()) {
                let s = (g * game_vol + mv * mic_vol).clamp(-1.0, 1.0);
                let i = (s * 32767.0) as i16;
                out.extend_from_slice(&i.to_le_bytes());
            }
        }
        None => {
            for g in game {
                let s = (g * game_vol).clamp(-1.0, 1.0);
                let i = (s * 32767.0) as i16;
                out.extend_from_slice(&i.to_le_bytes());
            }
        }
    }
    out
}

pub fn scale_to_pcm16(buf: &[f32], vol: f32) -> Vec<u8> {
    mix_to_pcm16(buf, vol, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_fill_when_queue_empty() {
        let mut q = SourceQueue::new(200);
        q.push(&[0.5, -0.5]);
        let mut out = vec![1.0; 8];
        q.pop_into(4, &mut out);
        assert_eq!(out, vec![0.5, -0.5, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    }

    #[test]
    fn mix_clamps_and_applies_volume() {
        let g = [0.8f32, -0.8];
        let m = [0.8f32, -0.8];
        let bytes = mix_to_pcm16(&g, 1.0, Some((&m, 1.0)));
        let l = i16::from_le_bytes([bytes[0], bytes[1]]);
        let r = i16::from_le_bytes([bytes[2], bytes[3]]);
        assert_eq!(l, 32767);
        assert_eq!(r, -32767);
    }
}
