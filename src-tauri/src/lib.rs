mod capture;
mod export;
mod pacing;
mod platform;
mod prefs;
mod sessions;
mod tracker;

use serde::{Deserialize, Serialize};
use sessions::Record;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tracker::{classify, Activity, Inputs};

/// How often the tracker samples focus + idle time.
const TICK: Duration = Duration::from_secs(1);
/// Cap per-tick time so waking from sleep doesn't add a huge jump.
const MAX_TICK_SECS: f64 = 2.0;
/// Write the session to disk this often while time is counting (also on pause and quit).
const AUTOSAVE_SECS: f64 = 10.0;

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

/// The open session. `record` is what gets saved; the rest is only for this run.
#[derive(Default)]
struct Session {
    record: Record,
    running: bool,
    since_last_frame: f64,
    /// Active time counted since the record was last written.
    unsaved_secs: f64,
    capturing: bool,
    last_error: Option<String>,
}

struct Inner {
    settings: Settings,
    target_app: Option<String>,
    activity: Activity,
    session: Session,
    exporting: bool,
    /// Images + videos: one folder per session.
    sessions_root: PathBuf,
    /// settings.json and the session records.
    data_dir: PathBuf,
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
            active_secs: s.record.active_secs as u64,
            running: s.running,
            recording: s.record.recording,
            frames: s.record.frames,
            target_app: self.target_app.clone(),
            session_dir: self.session_dir().filter(|d| d.is_dir()).map(|d| d.to_string_lossy().into_owned()),
            last_error: s.last_error.clone(),
            settings: self.settings.clone(),
            frame_interval_secs: self.settings.frame_interval_secs(),
            video_secs_per_hour: pacing::video_secs_per_hour(self.settings.speed),
            min_speed: pacing::min_speed(self.settings.video_fps),
        }
    }

    fn records_dir(&self) -> PathBuf {
        self.data_dir.join("sessions")
    }

    /// Where this session's images go. `None` until it has counted any time.
    fn session_dir(&self) -> Option<PathBuf> {
        let id = &self.session.record.id;
        (!id.is_empty()).then(|| self.sessions_root.join(id))
    }

    fn save_prefs(&self) -> Result<(), String> {
        let id = &self.session.record.id;
        let prefs = prefs::Prefs {
            target_app: self.target_app.clone(),
            settings: self.settings.clone(),
            current_session: (!id.is_empty()).then(|| id.clone()),
        };
        prefs::save(&self.data_dir.join("settings.json"), &prefs)
    }

    fn save_session(&mut self) -> Result<(), String> {
        self.session.unsaved_secs = 0.0;
        if self.session.record.id.is_empty() {
            return Ok(());
        }
        sessions::save(&self.records_dir(), &self.session.record)
    }

    /// Count `dt` seconds of drawing. The first ones give the session its id.
    fn count_active(&mut self, dt: f64) {
        let is_new = self.session.record.id.is_empty();
        let record = &mut self.session.record;
        if is_new {
            record.id = sessions::new_id();
        }
        record.active_secs += dt;
        record.last_active = chrono::Local::now().timestamp();
        record.target_app.clone_from(&self.target_app);
        self.session.unsaved_secs += dt;
        let saved = if is_new {
            self.save_session().and_then(|_| self.save_prefs())
        } else if self.session.unsaved_secs >= AUTOSAVE_SECS {
            self.save_session()
        } else {
            return;
        };
        if let Err(e) = saved {
            self.session.last_error = Some(e);
        }
    }

    /// The video for session `id` now contains every image up to `through`.
    fn mark_exported(&mut self, id: &str, through: u32, fps: f64) -> Result<(), String> {
        let mark = |r: &mut Record| {
            r.exported_through = through;
            r.exported_fps = Some(fps);
        };
        if self.session.record.id == id {
            mark(&mut self.session.record);
            return self.save_session();
        }
        // The user moved on to another session while this one was exporting.
        let records = self.records_dir();
        let mut record = sessions::load(&records, &self.sessions_root, id).ok_or("Session record not found.")?;
        mark(&mut record);
        sessions::save(&records, &record)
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
                g.count_active(dt);
                if g.session.record.recording {
                    g.session.since_last_frame += dt;
                    let due = pacing::take_frame(g.session.since_last_frame, g.settings.frame_interval_secs());
                    if let (Some(rest), false, Some(pid), Some(dir)) = (due, g.session.capturing, pid, g.session_dir()) {
                        g.session.since_last_frame = rest;
                        g.session.capturing = true;
                        let id = g.session.record.id.clone();
                        let index = g.session.record.frames + 1;
                        let size = g.session.record.frame_size;
                        let max_edge = g.settings.max_frame_edge;
                        let state = state.clone();
                        // Capture off the tracker thread so a slow grab never stalls the timer.
                        std::thread::spawn(move || {
                            let result = capture::capture_frame(pid, &dir, index, size, max_edge);
                            let mut g = state.lock().unwrap();
                            if g.session.record.id != id {
                                return; // switched session meanwhile; its record finds the image on load
                            }
                            g.session.capturing = false;
                            match result {
                                Ok(size) => {
                                    let (fps, speed) = (g.settings.video_fps, g.settings.speed);
                                    let record = &mut g.session.record;
                                    record.frame_size = Some(size);
                                    record.frames = record.frames.max(index);
                                    record.video_fps = Some(fps);
                                    record.speed = Some(speed);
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
fn toggle_running(state: State<AppState>) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    g.session.running = !g.session.running;
    g.save_session()?;
    Ok(g.status())
}

#[tauri::command]
fn set_recording(state: State<AppState>, recording: bool) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    g.session.record.recording = recording;
    g.save_session()?;
    Ok(g.status())
}

/// Put the current session away in the history and start fresh.
#[tauri::command]
fn new_session(state: State<AppState>) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    g.save_session()?; // don't drop it if it can't be saved
    let recording = g.session.record.recording;
    g.session = Session { record: Record { recording, ..Default::default() }, ..Default::default() };
    g.save_prefs()?;
    Ok(g.status())
}

#[tauri::command]
async fn list_sessions(state: State<'_, AppState>) -> Result<Vec<sessions::Summary>, String> {
    let (records, root, current) = {
        let mut g = state.0.lock().unwrap();
        g.save_session()?; // so the open session's row is up to date
        (g.records_dir(), g.sessions_root.clone(), g.session.record.id.clone())
    };
    Ok(sessions::load_all(&records).iter().map(|r| sessions::summarize(r, &root, r.id == current)).collect())
}

/// Reopen a past session and start its timer where it left off.
#[tauri::command]
fn continue_session(state: State<AppState>, id: String) -> Result<Status, String> {
    let mut g = state.0.lock().unwrap();
    if g.session.record.id != id {
        g.save_session()?;
        let record = sessions::load(&g.records_dir(), &g.sessions_root, &id).ok_or("Couldn't open that session.")?;
        if record.target_app.is_some() {
            g.target_app.clone_from(&record.target_app);
        }
        // Keep the video's pace consistent with the part already recorded.
        if let (Some(video_fps), Some(speed)) = (record.video_fps, record.speed) {
            g.settings = Settings { video_fps, speed, ..g.settings.clone() }.sanitized();
        }
        g.session = Session { record, ..Default::default() };
        g.save_prefs()?;
    }
    g.session.running = true;
    Ok(g.status())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Exported {
    path: String,
    /// Images that are in the video but couldn't be deleted.
    undeleted: usize,
}

/// Put the new images in the video, then delete them.
#[tauri::command]
async fn export_timelapse(state: State<'_, AppState>) -> Result<Exported, String> {
    let shared = state.0.clone();
    let (id, job) = {
        let mut g = shared.lock().unwrap();
        let dir = g.session_dir().ok_or("No frames recorded in this session yet.")?;
        if g.exporting {
            return Err("Already exporting.".into());
        }
        g.exporting = true;
        let r = &g.session.record;
        let job = export::Job {
            dir,
            fps: g.settings.video_fps,
            exported_through: r.exported_through,
            exported_fps: r.exported_fps,
            through: r.frames,
        };
        (r.id.clone(), job)
    };
    let worker = shared.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        let path = export::export_mp4(&job)?;
        // Record what's in the video before deleting, so nothing is ever added twice.
        worker.lock().unwrap().mark_exported(&id, job.through, job.fps)?;
        let undeleted = export::delete_images(&job.dir, job.through);
        Ok(Exported { path: path.to_string_lossy().into_owned(), undeleted })
    })
    .await;
    shared.lock().unwrap().exporting = false;
    result.map_err(|e| e.to_string())?
}

/// Where images/videos and settings/records live. `WORKLOL_HOME` moves both
/// somewhere else, so a test run can't touch real sessions.
fn locations(app: &tauri::App) -> (PathBuf, PathBuf) {
    if let Some(home) = std::env::var_os("WORKLOL_HOME").map(PathBuf::from) {
        return (home.join("Pictures"), home.join("data"));
    }
    let root = app
        .path()
        .picture_dir()
        .or_else(|_| app.path().home_dir())
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("Worklol");
    let data = app.path().app_config_dir().unwrap_or_else(|_| root.clone());
    (root, data)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let mut builder = tauri::Builder::default();
    // Two copies would both write to the open session, so a second launch just
    // brings the first one forward.
    if std::env::var_os("WORKLOL_HOME").is_none() {
        builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.unminimize();
                let _ = window.set_focus();
            }
        }));
    }
    builder
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let (sessions_root, data_dir) = locations(app);
            let records = data_dir.join("sessions");
            sessions::import_folders(&records, &sessions_root);
            let prefs = prefs::load(&data_dir.join("settings.json"));
            let record = prefs.current_session.and_then(|id| sessions::load(&records, &sessions_root, &id));
            let shared: Shared = Arc::new(Mutex::new(Inner {
                settings: prefs.settings,
                target_app: prefs.target_app,
                activity: Activity::Stopped,
                session: Session { record: record.unwrap_or_default(), ..Default::default() },
                exporting: false,
                sessions_root,
                data_dir,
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
            list_sessions,
            continue_session,
            export_timelapse
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                if let Ok(mut g) = app.state::<AppState>().0.lock() {
                    let _ = g.save_session();
                }
            }
        });
}
