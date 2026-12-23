//! Crips core: screen/audio capture, hardware encoding, replay buffer, MP4 muxing,
//! clip library, lossless trimming, video player and automatic game detection.

pub mod audio;
pub mod autostart;
pub mod buffer;
pub mod capture;
pub mod clock;
pub mod config;
pub mod d3d;
pub mod detect;
pub mod encode;
pub mod library;
pub mod mf;
pub mod mux;
pub mod nal;
pub mod packet;
pub mod pipeline;
pub mod player;
pub mod session;
pub mod trim;
