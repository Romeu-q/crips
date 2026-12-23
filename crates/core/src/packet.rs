//! Encoded media packets flowing between pipeline stages.

use std::sync::Arc;

use crate::mf::MediaTypeBlob;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Track {
    Video,
    /// Audio track index (0 = game/system or mixed, 1 = microphone when separate).
    Audio(u8),
}

#[derive(Clone, Debug)]
pub struct EncodedPacket {
    pub track: Track,
    /// Presentation time in 100ns units, relative to session start.
    pub pts: i64,
    pub duration: i64,
    pub keyframe: bool,
    pub data: Arc<[u8]>,
}

impl EncodedPacket {
    pub fn size(&self) -> usize {
        self.data.len()
    }
}

/// Media types of every track, needed by muxers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamFormats {
    pub video: Option<MediaTypeBlob>,
    pub audio: Vec<Option<MediaTypeBlob>>,
}

impl StreamFormats {
    pub fn set(&mut self, track: Track, blob: MediaTypeBlob) {
        match track {
            Track::Video => self.video = Some(blob),
            Track::Audio(i) => {
                let i = i as usize;
                if self.audio.len() <= i {
                    self.audio.resize(i + 1, None);
                }
                self.audio[i] = Some(blob);
            }
        }
    }

    pub fn get(&self, track: Track) -> Option<&MediaTypeBlob> {
        match track {
            Track::Video => self.video.as_ref(),
            Track::Audio(i) => self.audio.get(i as usize).and_then(|a| a.as_ref()),
        }
    }

    /// All tracks that have a known format, video first.
    pub fn tracks(&self) -> Vec<Track> {
        let mut v = Vec::new();
        if self.video.is_some() {
            v.push(Track::Video);
        }
        for (i, a) in self.audio.iter().enumerate() {
            if a.is_some() {
                v.push(Track::Audio(i as u8));
            }
        }
        v
    }
}

/// Messages emitted by the capture/encode threads.
#[derive(Clone, Debug)]
pub enum PipelineMsg {
    Format(Track, MediaTypeBlob),
    Packet(EncodedPacket),
    Error(String),
}
