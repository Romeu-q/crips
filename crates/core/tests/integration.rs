//! End-to-end integration test exercising real GPU capture, hardware H.264 encode,
//! WASAPI loopback + AAC, replay buffer MP4 saving, thumbnail extraction and lossless trim.
//!
//! Run with: `cargo test -p crips-core --test integration -- --ignored --nocapture`

use std::time::{Duration, Instant};

use crips_core::config::{CaptureMode, Config, Resolution};
use crips_core::library::{extract_thumbnail, probe_mp4};
use crips_core::pipeline::writer_thread::SessionEvent;
use crips_core::session::Session;
use crips_core::trim::trim_clip;

#[test]
#[ignore]
fn capture_replay_clip_and_trim_end_to_end() {
    let _ = tracing_subscriber::fmt().with_env_filter("info").try_init();

    let tmp_dir = std::env::temp_dir().join(format!("crips_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    let cfg = Config {
        replay_seconds: 10,
        resolution: Resolution::P1080,
        fps: 60,
        bitrate_kbps: 12_000,
        capture_mode: CaptureMode::FullMonitor,
        capture_system_audio: true,
        capture_mic: false,
        clips_dir: tmp_dir.clone(),
        ..Default::default()
    };

    let session = Session::start(&cfg).expect("start session");

    // Record into replay buffer for 4 seconds.
    std::thread::sleep(Duration::from_secs(4));

    let stats = session.stats();
    println!(
        "Stats after 4s: encoder='{}' hw={} frames={} dropped={} ring={}KB",
        stats.encoder_name,
        stats.hardware,
        stats.frames_encoded,
        stats.frames_dropped,
        stats.ring_bytes / 1024
    );
    assert!(stats.frames_encoded >= 60, "expected >= 60 encoded frames, got {}", stats.frames_encoded);

    // Save a 3-second clip.
    session.save_clip(Some("TestGame".into()), Some(3)).expect("save_clip");

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut saved_path = None;
    while Instant::now() < deadline {
        match session.events().recv_timeout(Duration::from_millis(100)) {
            Ok(SessionEvent::ClipSaved { path, duration_secs }) => {
                println!("Clip saved: {} ({duration_secs:.2}s)", path.display());
                saved_path = Some(path);
                break;
            }
            Ok(SessionEvent::Error(e)) => panic!("session error: {e}"),
            Ok(_) => {}
            Err(_) => {}
        }
    }
    session.stop();

    let path = saved_path.expect("clip should have been saved within timeout");
    assert!(path.exists());
    let file_size = std::fs::metadata(&path).unwrap().len();
    println!("MP4 size: {} KB", file_size / 1024);
    assert!(file_size > 10_000, "MP4 too small: {file_size} bytes");

    let (dur, w, h) = probe_mp4(&path).expect("probe_mp4");
    println!("Probed MP4: {w}x{h}, {dur:.2}s");
    assert!(w > 0 && h > 0, "invalid video dimensions");
    assert!((1.5..=5.5).contains(&dur), "unexpected duration: {dur:.2}s");

    // Trim the clip to [0.5, dur - 0.3]
    let trim_end = (dur - 0.3).max(1.5);
    let trimmed = trim_clip(&path, 0.5, trim_end, false).expect("trim_clip");
    let (tdur, tw, th) = probe_mp4(&trimmed).expect("probe trimmed mp4");
    println!("Trimmed MP4: {} -> {tw}x{th}, {tdur:.2}s", trimmed.display());
    assert_eq!((tw, th), (w, h));
    assert!(tdur > 0.5, "trimmed duration too short: {tdur:.2}s");

    let thumb = extract_thumbnail(&path, 320).expect("extract_thumbnail");
    println!("Thumbnail: {}x{}", thumb.width, thumb.height);
    assert!(thumb.width > 0 && thumb.height > 0);
    assert_eq!(thumb.rgba.len(), (thumb.width * thumb.height * 4) as usize);

    // Verify ClipPlayer decodes H.264 frames cleanly
    let mut player = crips_core::player::ClipPlayer::open(&path).expect("open player on H264");
    player.play();
    let mut got_frame = false;
    for _ in 0..40 {
        std::thread::sleep(Duration::from_millis(50));
        if let Some(f) = player.poll_frame(640) {
            println!("ClipPlayer H264 frame: {}x{} dur={:.2}s", f.width, f.height, player.duration());
            got_frame = true;
            break;
        }
    }
    assert!(got_frame, "ClipPlayer did not produce a frame for H264 (err={})", player.has_error());

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
