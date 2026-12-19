//! Window enumeration + timelapse frame capture.
//!
//! Strategy: instead of recording video, grab one still of the target app's
//! window every N seconds while time is counting. That costs almost nothing
//! (one capture + one JPEG encode every few seconds) and the stills are
//! stitched into a video at export time.

use image::{imageops, DynamicImage, ImageFormat, RgbImage, RgbaImage};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use xcap::Window;

/// Unique app names that currently have a visible window, excluding ourselves.
pub fn list_apps() -> Vec<String> {
    let me = std::process::id();
    let mut set = BTreeSet::new();
    for w in Window::all().unwrap_or_default() {
        if w.pid().ok() == Some(me) || w.is_minimized().unwrap_or(false) {
            continue;
        }
        if let Ok(name) = w.app_name() {
            if !name.trim().is_empty() {
                set.insert(name);
            }
        }
    }
    set.into_iter().collect()
}

/// App name for a process id, as xcap reports it (so it matches `list_apps`).
pub fn app_name_for_pid(pid: u32) -> Option<String> {
    Window::all()
        .ok()?
        .into_iter()
        .find(|w| w.pid().ok() == Some(pid))
        .and_then(|w| w.app_name().ok())
}

/// The window to capture: the largest non-minimized window owned by `pid`.
/// Drawing apps often have floating palettes; the canvas window is the biggest.
fn main_window_for_pid(pid: u32) -> Option<Window> {
    Window::all()
        .ok()?
        .into_iter()
        .filter(|w| w.pid().ok() == Some(pid) && !w.is_minimized().unwrap_or(true))
        .max_by_key(|w| {
            w.width().unwrap_or(0) as u64 * w.height().unwrap_or(0) as u64
        })
}

/// Output frame size for a session: fit the first capture within `max_edge`,
/// rounded down to even numbers (H.264 requires even dimensions).
pub fn frame_size_for(src_w: u32, src_h: u32, max_edge: u32) -> (u32, u32) {
    let scale = (max_edge as f64 / src_w.max(src_h).max(1) as f64).min(1.0);
    let w = ((src_w as f64 * scale) as u32).max(2) & !1;
    let h = ((src_h as f64 * scale) as u32).max(2) & !1;
    (w, h)
}

/// Fit `img` inside a fixed `(w, h)` canvas, letterboxed on black. Every frame
/// in a session has the same size, even if the user resizes the app window.
fn fit_to_canvas(img: RgbaImage, (w, h): (u32, u32)) -> RgbImage {
    let rgb = DynamicImage::ImageRgba8(img).to_rgb8();
    let (sw, sh) = rgb.dimensions();
    if (sw, sh) == (w, h) {
        return rgb;
    }
    let scale = (w as f64 / sw as f64).min(h as f64 / sh as f64);
    let (nw, nh) = (
        ((sw as f64 * scale).round() as u32).clamp(1, w),
        ((sh as f64 * scale).round() as u32).clamp(1, h),
    );
    let resized = imageops::resize(&rgb, nw, nh, imageops::FilterType::Triangle);
    let mut canvas = RgbImage::new(w, h);
    imageops::overlay(&mut canvas, &resized, ((w - nw) / 2) as i64, ((h - nh) / 2) as i64);
    canvas
}

/// The exported video, next to the images in the session's folder.
pub const VIDEO_NAME: &str = "timelapse.mp4";

pub fn frame_path(dir: &Path, index: u32) -> PathBuf {
    dir.join(format!("frame_{index:06}.jpg"))
}

/// Our images in `dir` as (index, path), in order. Other files are ignored.
pub fn frame_files(dir: &Path) -> Vec<(u32, PathBuf)> {
    let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let index = name.strip_prefix("frame_")?.strip_suffix(".jpg")?.parse().ok()?;
            Some((index, e.path()))
        })
        .collect();
    files.sort();
    files
}

/// Capture the focused app's main window and save it as frame `index`.
/// `frame_size` is `None` for the first frame of a session; the chosen size is
/// returned so the caller can lock it in.
pub fn capture_frame(
    pid: u32,
    dir: &Path,
    index: u32,
    frame_size: Option<(u32, u32)>,
    max_edge: u32,
) -> Result<(u32, u32), String> {
    let window = main_window_for_pid(pid).ok_or("target window not found")?;
    let img = window.capture_image().map_err(|e| e.to_string())?;
    let size = frame_size.unwrap_or_else(|| frame_size_for(img.width(), img.height(), max_edge));
    let frame = fit_to_canvas(img, size);
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    // Write then rename, so a crash can't leave half an image behind.
    let path = frame_path(dir, index);
    let tmp = path.with_extension("tmp");
    frame.save_with_format(&tmp, ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_size_downscales_and_is_even() {
        assert_eq!(frame_size_for(3840, 2160, 1920), (1920, 1080));
        let (w, h) = frame_size_for(2561, 1441, 1920);
        assert!(w <= 1920 && h <= 1920 && w % 2 == 0 && h % 2 == 0);
    }

    #[test]
    fn frame_size_never_upscales() {
        assert_eq!(frame_size_for(1280, 721, 1920), (1280, 720));
    }

    #[test]
    fn fit_keeps_canvas_size() {
        let img = RgbaImage::new(1000, 300);
        let out = fit_to_canvas(img, (640, 480));
        assert_eq!(out.dimensions(), (640, 480));
    }
}
