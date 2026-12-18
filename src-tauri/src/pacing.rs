//! PURE timelapse pacing: the user picks the video's fps and playback speed,
//! and we derive how often to grab a frame. Unit-tested. Keep OS calls out.
//!
//! A video at `fps` shows `fps` frames per second of playback. To play `speed`
//! times faster than real (active) time, each frame must cover `speed / fps`
//! seconds of drawing.

/// The tracker ticks once a second, so we can't capture more often than this.
pub const MIN_INTERVAL_SECS: f64 = 1.0;
pub const MAX_FPS: f64 = 120.0;
pub const MAX_SPEED: f64 = 100_000.0;

/// Seconds of active time between captured frames.
pub fn frame_interval_secs(fps: f64, speed: f64) -> f64 {
    speed / fps
}

/// Slowest speed reachable at this fps (one frame per tracker tick).
pub fn min_speed(fps: f64) -> f64 {
    fps * MIN_INTERVAL_SECS
}

pub fn clamp_fps(fps: f64) -> f64 {
    if fps.is_finite() { fps.clamp(1.0, MAX_FPS) } else { 30.0 }
}

/// Keep speed reachable for the given (already clamped) fps.
pub fn clamp_speed(speed: f64, fps: f64) -> f64 {
    let lo = min_speed(fps);
    if speed.is_finite() { speed.clamp(lo, MAX_SPEED) } else { lo }
}

/// Seconds of video produced by one hour of active drawing.
pub fn video_secs_per_hour(speed: f64) -> f64 {
    3600.0 / speed
}

/// After `since` seconds of active time since the last frame: if a frame is due,
/// returns the time to carry over. Carrying the remainder (instead of resetting
/// to 0) keeps fractional intervals like 2.5 s accurate on average with 1 s
/// ticks; the modulo drops any backlog so a stall never causes a burst.
pub fn take_frame(since: f64, interval: f64) -> Option<f64> {
    (since >= interval).then(|| since % interval)
}

/// ffmpeg `-framerate` value. NTSC rates (23.976, 29.97, 59.94...) are passed
/// as exact fractions so the video's timing doesn't drift.
pub fn ffmpeg_rate(fps: f64) -> String {
    for n in [24u32, 30, 48, 60, 120] {
        if (fps - n as f64 * 1000.0 / 1001.0).abs() < 0.01 {
            return format!("{}/1001", n * 1000);
        }
    }
    if (fps - fps.round()).abs() < 1e-6 { format!("{}", fps.round() as u32) } else { format!("{fps}") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_is_speed_over_fps() {
        assert_eq!(frame_interval_secs(30.0, 90.0), 3.0);
        assert_eq!(frame_interval_secs(24.0, 120.0), 5.0);
        assert!((frame_interval_secs(23.976, 300.0) - 12.5125).abs() < 1e-3);
    }

    #[test]
    fn speed_never_needs_more_than_one_frame_per_tick() {
        assert_eq!(clamp_speed(2.0, 24.0), 24.0);
        assert!(frame_interval_secs(24.0, clamp_speed(2.0, 24.0)) >= MIN_INTERVAL_SECS);
        assert_eq!(clamp_speed(600.0, 24.0), 600.0);
        assert_eq!(clamp_speed(f64::NAN, 30.0), 30.0);
        assert_eq!(clamp_speed(1e9, 30.0), MAX_SPEED);
    }

    #[test]
    fn fps_is_clamped() {
        assert_eq!(clamp_fps(0.0), 1.0);
        assert_eq!(clamp_fps(500.0), MAX_FPS);
        assert_eq!(clamp_fps(f64::NAN), 30.0);
        assert_eq!(clamp_fps(23.976), 23.976);
    }

    #[test]
    fn video_length_per_hour() {
        assert_eq!(video_secs_per_hour(60.0), 60.0);
        assert_eq!(video_secs_per_hour(120.0), 30.0);
    }

    #[test]
    fn fractional_interval_is_accurate_on_average() {
        // 1 s ticks, 2.5 s interval: 100 s of drawing should give 40 frames.
        let (mut since, mut frames) = (0.0, 0);
        for _ in 0..100 {
            since += 1.0;
            if let Some(rest) = take_frame(since, 2.5) {
                since = rest;
                frames += 1;
            }
        }
        assert_eq!(frames, 40);
    }

    #[test]
    fn backlog_does_not_burst() {
        // A stalled capture let 10 s build up: one frame, then wait a full interval again.
        let rest = take_frame(10.0, 3.0).unwrap();
        assert!(rest < 3.0);
        assert_eq!(take_frame(2.0, 3.0), None);
    }

    #[test]
    fn ffmpeg_rate_uses_exact_ntsc_fractions() {
        assert_eq!(ffmpeg_rate(23.976), "24000/1001");
        assert_eq!(ffmpeg_rate(29.97), "30000/1001");
        assert_eq!(ffmpeg_rate(59.94), "60000/1001");
        assert_eq!(ffmpeg_rate(24.0), "24");
        assert_eq!(ffmpeg_rate(30.0), "30");
        assert_eq!(ffmpeg_rate(12.5), "12.5");
    }
}
