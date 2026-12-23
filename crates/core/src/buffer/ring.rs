//! In-memory ring buffer of encoded packets for instant replay clipping.

use std::collections::VecDeque;

use crate::clock::HNS_PER_SEC;
use crate::packet::{EncodedPacket, StreamFormats, Track};

#[derive(Clone, Debug)]
pub struct ClipSnapshot {
    pub formats: StreamFormats,
    /// Packets with timestamps rebased so the earliest packet starts at 0.
    pub packets: Vec<EncodedPacket>,
    pub duration_hns: i64,
    /// Original session PTS of the starting keyframe (for seamless continuation).
    pub base_pts: i64,
}

pub struct ReplayRing {
    packets: VecDeque<EncodedPacket>,
    window_hns: i64,
    total_bytes: usize,
    latest_pts: i64,
}

impl ReplayRing {
    pub fn new(seconds: u32) -> Self {
        Self {
            packets: VecDeque::new(),
            window_hns: (seconds.max(1) as i64) * HNS_PER_SEC,
            total_bytes: 0,
            latest_pts: 0,
        }
    }

    pub fn set_window_seconds(&mut self, seconds: u32) {
        self.window_hns = (seconds.max(1) as i64) * HNS_PER_SEC;
        self.prune();
    }

    pub fn bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn push(&mut self, pkt: EncodedPacket) {
        if pkt.pts > self.latest_pts {
            self.latest_pts = pkt.pts;
        }
        self.total_bytes += pkt.size();
        self.packets.push_back(pkt);
        self.prune();
    }

    pub fn clear(&mut self) {
        self.packets.clear();
        self.total_bytes = 0;
        self.latest_pts = 0;
    }

    /// Discard packets older than `window_hns`, while always keeping the
    /// oldest video keyframe at or before the cutoff so snapshots can start cleanly.
    fn prune(&mut self) {
        let cutoff = self.latest_pts - self.window_hns;
        if cutoff <= 0 {
            return;
        }
        // Find the last video keyframe with pts <= cutoff.
        let mut keep_from_idx = None;
        for (i, p) in self.packets.iter().enumerate() {
            if p.track == Track::Video && p.keyframe && p.pts <= cutoff {
                keep_from_idx = Some(i);
            }
        }
        let Some(kf_idx) = keep_from_idx else { return };
        let kf_pts = self.packets[kf_idx].pts;
        // Drop anything strictly before kf_pts (and before kf_idx for video).
        while let Some(front) = self.packets.front() {
            if front.pts < kf_pts {
                let p = self.packets.pop_front().unwrap();
                self.total_bytes = self.total_bytes.saturating_sub(p.size());
            } else {
                break;
            }
        }
    }

    /// Extract the last `seconds` of media starting at a video keyframe,
    /// with all timestamps rebased to start at 0.
    pub fn snapshot(&self, seconds: u32, formats: StreamFormats) -> Option<ClipSnapshot> {
        if self.packets.is_empty() {
            return None;
        }
        let target_start = self.latest_pts - (seconds.max(1) as i64) * HNS_PER_SEC;

        // Prefer the last video keyframe <= target_start; fallback to the first video keyframe.
        let mut start_kf: Option<usize> = None;
        let mut first_kf: Option<usize> = None;
        for (i, p) in self.packets.iter().enumerate() {
            if p.track == Track::Video && p.keyframe {
                if first_kf.is_none() {
                    first_kf = Some(i);
                }
                if p.pts <= target_start {
                    start_kf = Some(i);
                }
            }
        }
        let kf_idx = start_kf.or(first_kf)?;
        let base_pts = self.packets[kf_idx].pts;

        let mut out = Vec::with_capacity(self.packets.len().saturating_sub(kf_idx));
        let mut max_end = 0i64;
        for (i, p) in self.packets.iter().enumerate() {
            if p.track == Track::Video && i < kf_idx {
                continue;
            }
            if p.pts < base_pts {
                continue;
            }
            let mut cloned = p.clone();
            cloned.pts -= base_pts;
            let end = cloned.pts + cloned.duration;
            if end > max_end {
                max_end = end;
            }
            out.push(cloned);
        }

        if out.is_empty() {
            return None;
        }

        Some(ClipSnapshot { formats, packets: out, duration_hns: max_end, base_pts })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn pkt(track: Track, sec: i64, kf: bool) -> EncodedPacket {
        EncodedPacket {
            track,
            pts: sec * HNS_PER_SEC,
            duration: HNS_PER_SEC / 2,
            keyframe: kf,
            data: Arc::from([1u8, 2, 3, 4]),
        }
    }

    #[test]
    fn snapshot_starts_at_keyframe_and_rebases() {
        let mut ring = ReplayRing::new(10);
        for s in 0..15 {
            ring.push(pkt(Track::Video, s, s % 3 == 0));
            ring.push(pkt(Track::Audio(0), s, true));
        }
        let snap = ring.snapshot(5, StreamFormats::default()).unwrap();
        // latest_pts = 14s, target_start = 9s -> keyframe at 9s
        let first_v = snap.packets.iter().find(|p| p.track == Track::Video).unwrap();
        assert!(first_v.keyframe);
        assert_eq!(first_v.pts, 0);
        // Last packet is at 14s - 9s = 5s
        assert_eq!(snap.packets.last().unwrap().pts, 5 * HNS_PER_SEC);
    }

    #[test]
    fn prunes_old_packets_keeping_keyframe() {
        let mut ring = ReplayRing::new(5);
        for s in 0..20 {
            ring.push(pkt(Track::Video, s, s % 2 == 0));
        }
        // Should have pruned older packets, keeping roughly 5-7s
        assert!(ring.len() <= 8);
        assert!(ring.packets.front().unwrap().keyframe);
    }
}
