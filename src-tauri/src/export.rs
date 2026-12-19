//! Turn a session's images into an MP4 with ffmpeg, then the images can go.
//!
//! Images are deleted after export, so a continued session can't be re-encoded
//! from scratch. Instead, new images are encoded and joined onto the end of the
//! existing video. Nothing is replaced or deleted until ffmpeg has confirmed
//! that every image made it into the new video.
//!
//! v0 uses an `ffmpeg` found on PATH. Roadmap: bundle ffmpeg as a Tauri
//! sidecar so users don't need to install it.

use crate::capture::{frame_files, VIDEO_NAME};
use crate::pacing::ffmpeg_rate;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Divides evenly by every fps we offer, so parts can be joined without re-encoding.
const TIMESCALE: &str = "120000";

pub struct Job {
    pub dir: PathBuf,
    pub fps: f64,
    /// Images up to this index are already in the video.
    pub exported_through: u32,
    /// fps of the existing video, if this session was exported before.
    pub exported_fps: Option<f64>,
    /// Last image to include. Anything newer is still being recorded.
    pub through: u32,
}

/// Files that are only there while an export runs.
struct Scratch {
    part: PathBuf,
    joined: PathBuf,
    list: PathBuf,
}

impl Scratch {
    fn new(dir: &Path) -> Self {
        Self {
            part: dir.join("timelapse.part.mp4"),
            joined: dir.join("timelapse.joined.mp4"),
            list: dir.join("timelapse.parts.txt"),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        for f in [&self.part, &self.joined, &self.list] {
            let _ = std::fs::remove_file(f);
        }
    }
}

/// Encode the session's new images, adding to the existing video if there is one.
/// Does not delete images: see `delete_images`.
pub fn export_mp4(job: &Job) -> Result<PathBuf, String> {
    let files: Vec<PathBuf> = frame_files(&job.dir)
        .into_iter()
        .filter(|(i, _)| *i > job.exported_through && *i <= job.through)
        .map(|(_, path)| path)
        .collect();
    let out = job.dir.join(VIDEO_NAME);
    if files.is_empty() {
        return Err(if job.exported_through > 0 {
            "No new frames since the last export.".into()
        } else {
            "No frames recorded in this session yet.".into()
        });
    }

    if let Some(bad) = files.iter().find(|f| !is_whole_jpeg(f)) {
        let name = bad.file_name().unwrap_or_default().to_string_lossy();
        return Err(format!("{name} is damaged. Delete it and export again."));
    }

    let scratch = Scratch::new(&job.dir);
    let count = files.len() as u64;
    let encoded = run_ffmpeg(&encode_args(job.fps, &scratch.part), files)?;
    if encoded != count {
        return Err(format!("Only {encoded} of {count} images could be encoded. Nothing was deleted."));
    }

    let finished = if job.exported_through > 0 && out.is_file() {
        let list = format!("file '{VIDEO_NAME}'\nfile 'timelapse.part.mp4'\n");
        std::fs::write(&scratch.list, list).map_err(|e| e.to_string())?;
        let same_fps = job.exported_fps.is_some_and(|f| (f - job.fps).abs() < 0.001);
        let total = run_ffmpeg(&join_args(&scratch.list, job.fps, same_fps, &scratch.joined), vec![])?;
        if total == 0 || (same_fps && total <= count) {
            return Err("Couldn't add to the existing video. Nothing was deleted.".into());
        }
        &scratch.joined
    } else {
        &scratch.part
    };
    std::fs::rename(finished, &out)
        .map_err(|e| format!("Couldn't write {VIDEO_NAME}. If it's open in a player, close it and try again. ({e})"))?;
    Ok(out)
}

/// Delete images up to `through`, which must already be in the video. Returns how
/// many couldn't be deleted; the next export tries those again.
pub fn delete_images(dir: &Path, through: u32) -> usize {
    frame_files(dir)
        .iter()
        .filter(|(i, path)| *i <= through && std::fs::remove_file(path).is_err())
        .count()
}

/// Cheap check for a half-written file: JPEGs start with FFD8 and end with FFD9.
fn is_whole_jpeg(path: &Path) -> bool {
    let check = || -> std::io::Result<bool> {
        let mut f = std::fs::File::open(path)?;
        let (mut start, mut end) = ([0u8; 2], [0u8; 2]);
        f.read_exact(&mut start)?;
        f.seek(SeekFrom::End(-2))?;
        f.read_exact(&mut end)?;
        Ok(start == [0xFF, 0xD8] && end == [0xFF, 0xD9])
    };
    check().unwrap_or(false)
}

fn x264_args() -> [&'static str; 8] {
    ["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "20", "-preset", "veryfast"]
}

/// Images are piped in rather than matched by number, so a gap (an image the
/// user removed by hand) can't cut the video short.
fn encode_args(fps: f64, out: &Path) -> Vec<String> {
    let rate = ffmpeg_rate(fps);
    let mut args = vec!["-f", "image2pipe", "-c:v", "mjpeg", "-framerate", &rate, "-i", "pipe:0"];
    args.extend(x264_args());
    finish_args(args, out)
}

/// Same fps: lossless copy. Different fps: re-encode so the whole video has one
/// constant rate and the older part still plays at its original speed.
fn join_args(list: &Path, fps: f64, same_fps: bool, out: &Path) -> Vec<String> {
    let rate = ffmpeg_rate(fps);
    let list = list.to_string_lossy();
    let mut args = vec!["-f", "concat", "-safe", "0", "-i", &list];
    if same_fps {
        args.extend(["-c", "copy"]);
    } else {
        args.extend(["-r", &rate]);
        args.extend(x264_args());
    }
    finish_args(args, out)
}

fn finish_args(args: Vec<&str>, out: &Path) -> Vec<String> {
    let out = out.to_string_lossy();
    ["-y", "-v", "error", "-nostats", "-progress", "pipe:1"]
        .into_iter()
        .chain(args)
        .chain(["-video_track_timescale", TIMESCALE, &out])
        .map(String::from)
        .collect()
}

/// Run ffmpeg, feeding it `images` on stdin. Returns the number of frames written.
fn run_ffmpeg(args: &[String], images: Vec<PathBuf>) -> Result<u64, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW); // no console flashing up
    }
    let mut child = cmd.spawn().map_err(|_| {
        "ffmpeg not found. Install it (brew install ffmpeg / winget install ffmpeg) and try again.".to_string()
    })?;
    let mut stdin = child.stdin.take().ok_or("ffmpeg has no input")?;
    // Feed from another thread: ffmpeg blocks if nobody reads its output meanwhile.
    let feeder = std::thread::spawn(move || -> std::io::Result<()> {
        for path in images {
            stdin.write_all(&std::fs::read(path)?)?;
        }
        Ok(())
    });
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let fed = feeder.join().map_err(|_| "Reading the images failed.".to_string())?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        let lines: Vec<&str> = err.lines().collect();
        return Err(format!("ffmpeg failed:\n{}", lines[lines.len().saturating_sub(5)..].join("\n")));
    }
    fed.map_err(|e| format!("Couldn't read an image: {e}"))?;
    Ok(last_frame_count(&String::from_utf8_lossy(&output.stdout)))
}

/// `-progress` prints `frame=N` blocks; the last one is the final count.
fn last_frame_count(progress: &str) -> u64 {
    progress.lines().rev().find_map(|l| l.strip_prefix("frame=")?.trim().parse().ok()).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::frame_path;
    use crate::prefs::testing::TempDir;

    fn add_images(dir: &Path, range: std::ops::RangeInclusive<u32>) {
        std::fs::create_dir_all(dir).unwrap();
        for i in range {
            image::RgbImage::from_pixel(64, 36, image::Rgb([(i * 8) as u8, 90, 160])).save(frame_path(dir, i)).unwrap();
        }
    }

    /// (frames, fps, duration) read back by actually decoding the video.
    fn probe(video: &Path) -> (u32, String, f64) {
        let out = Command::new("ffprobe")
            .args(["-v", "error", "-count_frames", "-select_streams", "v"])
            .args(["-show_entries", "stream=nb_read_frames,avg_frame_rate,duration", "-of", "default=nw=1"])
            .arg(video)
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        let get = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)).unwrap().to_string();
        (get("nb_read_frames=").parse().unwrap(), get("avg_frame_rate="), get("duration=").parse().unwrap())
    }

    fn have_ffmpeg() -> bool {
        let ok = Command::new("ffmpeg").arg("-version").output().is_ok();
        if !ok {
            eprintln!("skipped: ffmpeg not on PATH");
        }
        ok
    }

    fn job(dir: &Path, fps: f64, exported_through: u32, exported_fps: Option<f64>, through: u32) -> Job {
        Job { dir: dir.into(), fps, exported_through, exported_fps, through }
    }

    #[test]
    fn continued_session_adds_to_the_video() {
        if !have_ffmpeg() {
            return;
        }
        let dir = TempDir::new("export-append");
        add_images(&dir.0, 1..=12);
        std::fs::remove_file(frame_path(&dir.0, 5)).unwrap(); // a gap must not cut the video short
        let out = export_mp4(&job(&dir.0, 23.976, 0, None, 10)).unwrap();
        assert_eq!(probe(&out).0, 9);

        // 11 and 12 were "still recording", so they stay.
        assert_eq!(delete_images(&dir.0, 10), 0);
        assert_eq!(frame_files(&dir.0).iter().map(|f| f.0).collect::<Vec<_>>(), [11, 12]);

        add_images(&dir.0, 13..=30);
        export_mp4(&job(&dir.0, 23.976, 10, Some(23.976), 30)).unwrap();
        let (frames, fps, secs) = probe(&out);
        assert_eq!((frames, fps.as_str()), (29, "24000/1001"));
        assert!((secs - 29.0 * 1001.0 / 24000.0).abs() < 0.005, "{secs}");

        delete_images(&dir.0, 30);
        let left: Vec<_> = std::fs::read_dir(&dir.0).unwrap().flatten().map(|e| e.file_name()).collect();
        assert_eq!(left, [VIDEO_NAME]);
        let err = export_mp4(&job(&dir.0, 23.976, 30, Some(23.976), 30)).unwrap_err();
        assert!(err.contains("No new frames"), "{err}");
        assert_eq!(probe(&out).0, 29);
    }

    #[test]
    fn changing_fps_keeps_the_older_part_at_its_own_speed() {
        if !have_ffmpeg() {
            return;
        }
        let dir = TempDir::new("export-fps");
        add_images(&dir.0, 1..=24);
        let out = export_mp4(&job(&dir.0, 24.0, 0, None, 24)).unwrap(); // 1 s
        delete_images(&dir.0, 24);
        add_images(&dir.0, 25..=84);
        export_mp4(&job(&dir.0, 60.0, 24, Some(24.0), 84)).unwrap(); // + 1 s
        let (_, fps, secs) = probe(&out);
        assert_eq!(fps, "60/1");
        assert!((secs - 2.0).abs() < 0.06, "{secs}");
    }

    #[test]
    fn a_failed_export_leaves_everything_alone() {
        if !have_ffmpeg() {
            return;
        }
        let dir = TempDir::new("export-fail");
        add_images(&dir.0, 1..=6);
        std::fs::write(frame_path(&dir.0, 3), b"not an image").unwrap();
        std::fs::write(dir.0.join(VIDEO_NAME), b"old video").unwrap();
        let err = export_mp4(&job(&dir.0, 30.0, 0, None, 6)).unwrap_err();
        assert!(err.contains("frame_000003.jpg"), "{err}");
        assert_eq!(std::fs::read(dir.0.join(VIDEO_NAME)).unwrap(), b"old video");
        assert_eq!(frame_files(&dir.0).len(), 6);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 7); // no scratch files left
    }

    #[test]
    fn reads_the_final_frame_count() {
        assert_eq!(last_frame_count("frame=3\nprogress=continue\nframe=48\nfps=0.0\nprogress=end\n"), 48);
        assert_eq!(last_frame_count(""), 0);
    }
}
