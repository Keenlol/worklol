mod capture;
mod export;
mod pacing;
mod platform;
mod prefs;
mod tracker;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tracker::{classify, Activity, Inputs};

/// How often the tracker samples focus + idle time.
const TICK: Duration = Duration::from_secs(1);
/// Cap per-tick time so waking from sleep doesn't add a huge jump.
const MAX_TICK_SECS: f64 = 2.0;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// No input for this long (while the target app is focused) = idle.
    pub idle_threshold_secs: u64,
    /// Longest edge of saved frames, in pixels.
    pub max_frame_edge: u32,
    /// Playback frame rate of the exported timelapse (e.g. 23.976, 30).
    pub video_fps: f64,
    /// How many times faster than active drawing time the video plays.
    /// The capture interval is derived from this and `video_fps` (see pacing.rs).
    pub speed: f64,
}

impl Settings {
    fn frame_interval_secs(&self) -> f64 {
        pacing::frame_interval_secs(self.video_fps, self.speed)
    }

    /// Force every value into its allowed range (input from the UI or the settings file).
    fn sanitized(self) -> Self {
        let video_fps = pacing::clamp_fps(self.video_fps);
        Self {
            idle_threshold_secs: self.idle_threshold_secs.max(5),
            max_frame_edge: self.max_frame_edge.clamp(320, 7680),
            video_fps,
            speed: pacing::clamp_speed(self.speed, video_fps),
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        // 30 fps at 90x = one frame every 3 s of drawing; 1 h of drawing = 40 s of video.
        Self { idle_threshold_secs: 90, max_frame_edge: 1920, video_fps: 30.0, speed: 90.0 }
    }
}

#[derive(Default)]
struct Session {
    running: bool,
    recording: bool,
    active_secs: f64,
    frames: u32,
    dir: Option<PathBuf>,
    frame_size: Option<(u32, u32)>,
    since_last_frame: f64,
    capturing: bool,
    last_error: Option<String>,
}

struct Inner {
    settings: Settings,
    target_app: Option<String>,
    activity: Activity,
    session: Session,
    sessions_root: PathBuf,
    /// Where the chosen app + settings are remembered between launches.
    prefs_path: Option<PathBuf>,
}

type Shared = Arc<Mutex<Inner>>;
struct AppState(Shared);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Status {
    activity: Activity,
    active_secs: u64,
    running: bool,
    recording: bool,
    frames: u32,
    target_app: Option<String>,
    session_dir: Option<String>,
    last_error: Option<String>,
    settings: Settings,
    /// Derived from fps + speed, for display.
    frame_interval_secs: f64,
    /// Seconds of video one hour of drawing makes, for display.
    video_secs_per_hour: f64,
    /// Slowest speed allowed at the current fps.
    min_speed: f64,
}

impl Inner {
    fn status(&self) -> Status {
        let s = &self.session;
        Status {
            activity: self.activity,
            active_secs: s.active_secs as u64,
            running: s.running,
            recording: s.recording,
            frames: s.frames,
            target_app: self.target_app.clone(),
            session_dir: s.dir.as_ref().map(|d| d.to_string_lossy().into_owned()),
            last_error: s.last_error.clone(),
            settings: self.settings.clone(),
            frame_interval_secs: self.settings.frame_interval_secs(),
            video_secs_per_hour: pacing::video_secs_per_hour(self.settings.speed),
            min_speed: pacing::min_speed(self.settings.video_fps),
        }
    }

    fn save_prefs(&self) -> Result<(), String> {
        let Some(path) = &self.prefs_path else { return Ok(()) };
        prefs::save(path, &prefs::Prefs { target_app: self.target_app.clone(), settings: self.settings.clone() })
    }

    fn ensure_session_dir(&mut self) -> PathBuf {
        self.session
            .dir
            .get_or_insert_with(|| {
                let stamp = chrono::Local::now().format("%Y-%m-%d_%H-%M-%S");
                self.sessions_root.join(stamp.to_string())
            })
            .clone()
    }
}

fn spawn_tracker(app: AppHandle, state: Shared) {
    std::thread::spawn(move || {
        let me = std::process::id();
        let mut last = Instant::now();
        loop {
            std::thread::sleep(TICK);
            let dt = last.elapsed().as_secs_f64().min(MAX_TICK_SECS);
            last = Instant::now();

            let focused = active_win_pos_rs::get_active_window().ok();
            let pid = focused.as_ref().map(|w| w.process_id as u32);
            let focused_app = pid
                .and_then(capture::app_name_for_pid)
                .or_else(|| focused.as_ref().map(|w| w.app_name.clone()));
            let idle_secs = user_idle::UserIdle::get_time().map(|t| t.as_seconds()).unwrap_or(0);

            let mut g = state.lock().unwrap();
            let activity = classify(&Inputs {
                running: g.session.running,
                target_app: g.target_app.as_deref(),
                focused_app: focused_app.as_deref(),
                focused_is_self: pid == Some(me),
                idle_secs,
                idle_threshold_secs: g.settings.idle_threshold_secs,
            });
            g.activity = activity;

            if activity.counts() {
                g.session.active_secs += dt;
                if g.session.recording {
                    g.session.since_last_frame += dt;
                    let due = pacing::take_frame(g.session.since_last_frame, g.settings.frame_interval_secs());
                    if let (Some(rest), false, Some(pid)) = (due, g.session.capturing, pid) {
                        g.session.since_last_frame = rest;
                        g.session.capturing = true;
                        let dir = g.ensure_session_dir();
                        let index = g.session.frames + 1;
                        let size = g.session.frame_size;
                        let max_edge = g.settings.max_frame_edge;
                        let state = state.clone();
                        // Capture off the tracker thread so a slow grab never stalls the timer.
                        std::thread::spawn(move || {
                            let result = capture::capture_frame(pid, &dir, index, size, max_edge);
                            let mut g = state.lock().unwrap();
                            g.session.capturing = false;
                            match result {
                                Ok(size) => {
                                    g.session.frame_size = Some(size);
                                    g.session.frames = index;
                                    g.session.last_error = None;
                                }
                                Err(e) => g.session.last_error = Some(e),
                            }
                        });
                    }
                }
            }

            let status = g.status();
            drop(g);
            let _ = app.emit("status", status);
        }
    });
}

// ---- Commands (called from the UI) ----

#[tauri::command]
fn list_apps() -> Vec<String> {
    capture::list_apps()
}

#[tauri::command]
fn get_status(state: State<AppState>) -> Status {
    state.0.lock().unwrap().status()
}

/// An error here means the change applies now but couldn't be saved for next launch.
#[tauri::command]
fn set_target_app(state: State<AppState>, app: Option<String>) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    g.target_app = app.filter(|a| !a.is_empty());
    g.save_prefs()?;
    Ok(g.status())
}

/// An error here means the change applies now but couldn't be saved for next launch.
#[tauri::command]
fn update_settings(state: State<AppState>, settings: Settings) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    g.settings = settings.sanitized();
    g.save_prefs()?;
    Ok(g.status())
}

/// Start or pause the timer.
#[tauri::command]
fn toggle_running(state: State<AppState>) -> Status {
    let mut g = state.0.lock().unwrap();
    g.session.running = !g.session.running;
    g.status()
}

#[tauri::command]
fn set_recording(state: State<AppState>, recording: bool) -> Status {
    let mut g = state.0.lock().unwrap();
    g.session.recording = recording;
    g.status()
}

/// Finish the current session and start fresh (frames stay on disk).
#[tauri::command]
fn new_session(state: State<AppState>) -> Status {
    let mut g = state.0.lock().unwrap();
    let recording = g.session.recording;
    g.session = Session { recording, ..Default::default() };
    g.status()
}

#[tauri::command]
async fn export_timelapse(state: State<'_, AppState>) -> Result<String, String> {
    let (dir, fps) = {
        let g = state.0.lock().unwrap();
        (g.session.dir.clone().ok_or("No frames recorded in this session yet.")?, g.settings.video_fps)
    };
    tauri::async_runtime::spawn_blocking(move || export::export_mp4(&dir, fps))
        .await
        .map_err(|e| e.to_string())?
        .map(|p| p.to_string_lossy().into_owned())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let root = app
                .path()
                .picture_dir()
                .or_else(|_| app.path().home_dir())
                .unwrap_or_else(|_| PathBuf::from("."))
                .join("Worklol");
            let prefs_path = app.path().app_config_dir().ok().map(|d| d.join("settings.json"));
            let prefs = prefs_path.as_deref().map(prefs::load).unwrap_or_default();
            let shared: Shared = Arc::new(Mutex::new(Inner {
                settings: prefs.settings,
                target_app: prefs.target_app,
                activity: Activity::Stopped,
                session: Session::default(),
                sessions_root: root,
                prefs_path,
            }));
            app.manage(AppState(shared.clone()));
            if let Some(window) = app.get_webview_window("main") {
                platform::float_over_fullscreen(&window);
            }
            spawn_tracker(app.handle().clone(), shared);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_apps,
            get_status,
            set_target_app,
            update_settings,
            toggle_running,
            set_recording,
            new_session,
            export_timelapse
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
