//! High-resolution session clock based on QueryPerformanceCounter.
//!
//! All media timestamps in Crips are expressed in 100 ns units ("hns"),
//! which is the native unit of Media Foundation, relative to the session start.

use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// 100ns ticks per second.
pub const HNS_PER_SEC: i64 = 10_000_000;

/// Current raw QPC value.
pub fn qpc_now() -> i64 {
    let mut v = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut v);
    }
    v
}

/// QPC frequency (ticks per second).
pub fn qpc_freq() -> i64 {
    static FREQ: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *FREQ.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f.max(1)
    })
}

/// Convert a raw QPC delta to 100ns units without overflow.
pub fn qpc_to_hns(qpc_delta: i64) -> i64 {
    let f = qpc_freq() as i128;
    ((qpc_delta as i128 * HNS_PER_SEC as i128) / f) as i64
}

/// Convert a 100ns duration to raw QPC ticks.
pub fn hns_to_qpc(hns: i64) -> i64 {
    let f = qpc_freq() as i128;
    ((hns as i128 * f) / HNS_PER_SEC as i128) as i64
}

/// Clock anchored at session start. Cheap to copy and share across threads.
#[derive(Clone, Copy, Debug)]
pub struct SessionClock {
    origin_qpc: i64,
}

impl SessionClock {
    pub fn new() -> Self {
        Self { origin_qpc: qpc_now() }
    }

    /// Current session time in hns.
    pub fn now(&self) -> i64 {
        qpc_to_hns(qpc_now() - self.origin_qpc)
    }

    /// Convert an absolute QPC value to session time in hns.
    pub fn from_qpc(&self, qpc: i64) -> i64 {
        qpc_to_hns(qpc - self.origin_qpc)
    }

    /// Convert an absolute value expressed in hns of QPC (as returned by
    /// `IAudioCaptureClient::GetBuffer`'s `pu64QPCPosition`) to session time.
    pub fn from_qpc_hns(&self, qpc_hns: u64) -> i64 {
        qpc_hns as i64 - qpc_to_hns(self.origin_qpc)
    }

    pub fn origin_qpc(&self) -> i64 {
        self.origin_qpc
    }
}

impl Default for SessionClock {
    fn default() -> Self {
        Self::new()
    }
}

/// Thread-safe pausable clock shared by video and audio threads.
///
/// While paused (e.g. during Alt-Tab in GameOnly mode), `now()` freezes cleanly
/// so resuming produces continuous A/V timestamps with no gaps or frozen frames.
pub struct PausableClock {
    inner: parking_lot::Mutex<PauseState>,
}

struct PauseState {
    base: SessionClock,
    paused: bool,
    pause_started: i64,
    paused_total: i64,
}

impl PausableClock {
    pub fn new(initially_paused: bool) -> Self {
        let base = SessionClock::new();
        let t = base.now();
        Self {
            inner: parking_lot::Mutex::new(PauseState {
                base,
                paused: initially_paused,
                pause_started: if initially_paused { t } else { 0 },
                paused_total: 0,
            }),
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let mut s = self.inner.lock();
        if s.paused == paused {
            return;
        }
        let raw = s.base.now();
        if paused {
            s.pause_started = raw;
            s.paused = true;
        } else {
            s.paused_total += (raw - s.pause_started).max(0);
            s.paused = false;
        }
    }

    pub fn is_paused(&self) -> bool {
        self.inner.lock().paused
    }

    /// Current media timestamp in hns, excluding paused intervals.
    pub fn now(&self) -> i64 {
        let s = self.inner.lock();
        if s.paused {
            (s.pause_started - s.paused_total).max(0)
        } else {
            (s.base.now() - s.paused_total).max(0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn conversions_roundtrip() {
        let f = qpc_freq();
        assert_eq!(qpc_to_hns(f), HNS_PER_SEC);
        assert_eq!(hns_to_qpc(HNS_PER_SEC), f);
    }

    #[test]
    fn clock_monotonic() {
        let c = SessionClock::new();
        let a = c.now();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let b = c.now();
        assert!(b > a);
        assert!(b - a >= 40_000); // >= 4ms
    }
}
