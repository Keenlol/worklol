//! What Worklol remembers between launches: the chosen app, the settings and
//! which session was open, as JSON in the app config dir. The sessions
//! themselves are in sessions.rs.

use crate::Settings;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Prefs {
    pub target_app: Option<String>,
    pub settings: Settings,
    /// Session to reopen on the next launch.
    pub current_session: Option<String>,
}

/// Never fails: a missing or unreadable file just means defaults, and fields
/// missing from an older file get their default value.
pub fn load(path: &Path) -> Prefs {
    let mut prefs: Prefs = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    prefs.settings = prefs.settings.sanitized();
    prefs.target_app = prefs.target_app.filter(|a| !a.is_empty());
    prefs
}

pub fn save(path: &Path, prefs: &Prefs) -> Result<(), String> {
    write_json(path, prefs).map_err(|e| format!("Couldn't save settings: {e}"))
}

/// Write to a temp file, then rename, so a crash can't leave a half-written file.
pub fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(value)?)?;
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
pub mod testing {
    use std::path::PathBuf;

    /// A folder path per test (not created yet), removed when dropped.
    pub struct TempDir(pub PathBuf);
    impl TempDir {
        pub fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("worklol-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::testing::TempDir;
    use super::*;
    use std::path::PathBuf;

    fn file(dir: &TempDir, text: &str) -> PathBuf {
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("settings.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn saved_prefs_come_back_and_can_be_overwritten() {
        let dir = TempDir::new("roundtrip");
        let path = dir.0.join("nested").join("settings.json");
        let mut prefs = Prefs {
            target_app: Some("CLIP STUDIO PAINT".into()),
            settings: Settings { idle_threshold_secs: 45, max_frame_edge: 1280, video_fps: 23.976, speed: 120.0 },
            current_session: Some("2026-12-19_18-08-14".into()),
        };
        save(&path, &prefs).unwrap();
        assert_eq!(load(&path), prefs);

        prefs.target_app = None;
        prefs.settings.speed = 300.0;
        prefs.current_session = None;
        save(&path, &prefs).unwrap();
        assert_eq!(load(&path), prefs);
    }

    #[test]
    fn missing_or_corrupt_file_means_defaults() {
        let dir = TempDir::new("corrupt");
        assert_eq!(load(&dir.0.join("nope.json")), Prefs::default());
        assert_eq!(load(&file(&dir, "{ not json")), Prefs::default());
    }

    #[test]
    fn missing_fields_get_defaults() {
        let dir = TempDir::new("partial");
        let prefs = load(&file(&dir, r#"{"targetApp":"Krita","settings":{"speed":600}}"#));
        assert_eq!(prefs.target_app.as_deref(), Some("Krita"));
        assert_eq!(prefs.settings, Settings { speed: 600.0, ..Default::default() });
        assert_eq!(prefs.current_session, None);
    }

    #[test]
    fn out_of_range_values_are_fixed() {
        let dir = TempDir::new("range");
        let prefs = load(&file(
            &dir,
            r#"{"targetApp":"","settings":{"idleThresholdSecs":0,"maxFrameEdge":1,"videoFps":24,"speed":2}}"#,
        ));
        assert_eq!(prefs.target_app, None);
        assert_eq!(
            prefs.settings,
            Settings { idle_threshold_secs: 5, max_frame_edge: 320, video_fps: 24.0, speed: 24.0 }
        );
    }
}
