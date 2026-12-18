//! Stitch a session's frames into an MP4 with ffmpeg.
//!
//! v0 uses an `ffmpeg` found on PATH. Roadmap: bundle ffmpeg as a Tauri
//! sidecar so users don't need to install it.

use std::path::{Path, PathBuf};
use std::process::Command;

pub fn ffmpeg_args(dir: &Path, fps: f64, out: &Path) -> Vec<String> {
    vec![
        "-y".into(),
        "-framerate".into(),
        crate::pacing::ffmpeg_rate(fps),
        "-i".into(),
        dir.join("frame_%06d.jpg").to_string_lossy().into_owned(),
        "-c:v".into(),
        "libx264".into(),
        "-pix_fmt".into(),
        "yuv420p".into(),
        "-crf".into(),
        "20".into(),
        "-preset".into(),
        "veryfast".into(),
        out.to_string_lossy().into_owned(),
    ]
}

pub fn export_mp4(dir: &Path, fps: f64) -> Result<PathBuf, String> {
    let has_frames = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .any(|e| e.file_name().to_string_lossy().ends_with(".jpg"));
    if !has_frames {
        return Err("No frames recorded in this session yet.".into());
    }
    let out = dir.join("timelapse.mp4");
    let output = Command::new("ffmpeg")
        .args(ffmpeg_args(dir, fps, &out))
        .output()
        .map_err(|_| "ffmpeg not found. Install it (brew install ffmpeg / winget install ffmpeg) and try again.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let tail: String = err.lines().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect::<Vec<_>>().join("\n");
        return Err(format!("ffmpeg failed:\n{tail}"));
    }
    Ok(out)
}
