//! Lightweight audio format conversion + resampling to 48 kHz stereo f32.

pub const TARGET_RATE: u32 = 48_000;
pub const TARGET_CHANNELS: usize = 2;

#[derive(Clone, Copy, Debug)]
pub struct AudioFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: u16,
    pub is_float: bool,
}

/// Decode raw interleaved PCM bytes (f32 or i16) into stereo f32 frames `[L, R, L, R, ...]`.
pub fn decode_to_stereo_f32(raw: &[u8], fmt: AudioFormat, num_frames: usize, out: &mut Vec<f32>) {
    out.clear();
    let ch = (fmt.channels as usize).max(1);
    out.reserve(num_frames * 2);

    if fmt.is_float && fmt.bits_per_sample == 32 {
        let samples: &[f32] = bytemuck_cast_f32(raw);
        for f in 0..num_frames {
            let base = f * ch;
            if base >= samples.len() {
                break;
            }
            let (l, r) = downmix_frame(&samples[base..(base + ch).min(samples.len())]);
            out.push(l);
            out.push(r);
        }
    } else if !fmt.is_float && fmt.bits_per_sample == 16 {
        let samples = bytemuck_cast_i16(raw);
        for f in 0..num_frames {
            let base = f * ch;
            if base >= samples.len() {
                break;
            }
            let l = samples[base] as f32 / 32768.0;
            let r = if ch >= 2 && base + 1 < samples.len() {
                samples[base + 1] as f32 / 32768.0
            } else {
                l
            };
            out.push(l);
            out.push(r);
        }
    } else {
        // Fallback: silence
        out.resize(num_frames * 2, 0.0);
    }
}

fn bytemuck_cast_f32(raw: &[u8]) -> &[f32] {
    let n = raw.len() / 4;
    unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const f32, n) }
}

fn bytemuck_cast_i16(raw: &[u8]) -> &[i16] {
    let n = raw.len() / 2;
    unsafe { std::slice::from_raw_parts(raw.as_ptr() as *const i16, n) }
}

fn downmix_frame(frame: &[f32]) -> (f32, f32) {
    match frame.len() {
        0 => (0.0, 0.0),
        1 => (frame[0], frame[0]),
        2 => (frame[0], frame[1]),
        // 5.1 / 7.1: FL, FR, FC, LFE, BL, BR, (SL, SR)
        _ => {
            let mut l = frame[0];
            let mut r = frame[1];
            if frame.len() >= 3 {
                let c = frame[2] * 0.707;
                l += c;
                r += c;
            }
            if frame.len() >= 6 {
                l += frame[4] * 0.5;
                r += frame[5] * 0.5;
            }
            if frame.len() >= 8 {
                l += frame[6] * 0.5;
                r += frame[7] * 0.5;
            }
            (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0))
        }
    }
}

/// Stateful linear stereo resampler converting `in_rate` -> `TARGET_RATE` (48 kHz).
pub struct StereoResampler {
    in_rate: u32,
    phase: f64,
    prev: [f32; 2],
    has_prev: bool,
}

impl StereoResampler {
    pub fn new(in_rate: u32) -> Self {
        Self { in_rate: in_rate.max(1), phase: 0.0, prev: [0.0, 0.0], has_prev: false }
    }

    pub fn resample(&mut self, input: &[f32], out: &mut Vec<f32>) {
        let frames = input.len() / 2;
        if frames == 0 {
            return;
        }
        if self.in_rate == TARGET_RATE {
            out.extend_from_slice(input);
            self.prev = [input[(frames - 1) * 2], input[(frames - 1) * 2 + 1]];
            self.has_prev = true;
            return;
        }
        let step = self.in_rate as f64 / TARGET_RATE as f64;
        if !self.has_prev {
            self.prev = [input[0], input[1]];
            self.has_prev = true;
        }
        let mut pos = self.phase;
        while pos < frames as f64 {
            let idx = pos.floor() as isize;
            let frac = (pos - idx as f64) as f32;
            let a = if idx < 0 {
                self.prev
            } else {
                let i = (idx as usize).min(frames - 1);
                [input[i * 2], input[i * 2 + 1]]
            };
            let b_idx = ((idx + 1).max(0) as usize).min(frames - 1);
            let b = [input[b_idx * 2], input[b_idx * 2 + 1]];
            out.push(a[0] + (b[0] - a[0]) * frac);
            out.push(a[1] + (b[1] - a[1]) * frac);
            pos += step;
        }
        self.phase = pos - frames as f64;
        self.prev = [input[(frames - 1) * 2], input[(frames - 1) * 2 + 1]];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_44100_to_48000_length() {
        let mut r = StereoResampler::new(44_100);
        let input = vec![0.5f32; 44_100 * 2]; // 1 second stereo
        let mut out = Vec::new();
        r.resample(&input, &mut out);
        let out_frames = out.len() / 2;
        assert!((out_frames as i64 - 48_000).abs() <= 2, "got {out_frames}");
    }

    #[test]
    fn passthrough_at_48000() {
        let mut r = StereoResampler::new(48_000);
        let input = vec![0.25f32, -0.25, 0.5, -0.5];
        let mut out = Vec::new();
        r.resample(&input, &mut out);
        assert_eq!(out, input);
    }
}
