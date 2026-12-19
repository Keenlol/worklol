//! Session history: one small JSON record per session, so closing the app never
//! loses time and any session can be continued later. The images and video live
//! separately, in the session's folder under Pictures.

use crate::capture::{frame_files, VIDEO_NAME};
use crate::prefs::write_json;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Session ids double as folder names, e.g. `2026-12-19_18-08-14`.
const ID_FORMAT: &str = "%Y-%m-%d_%H-%M-%S";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    /// Empty until the session has counted any time (so idle launches leave no trace).
    pub id: String,
    /// Unix seconds when time last counted.
    pub last_active: i64,
    pub target_app: Option<String>,
    pub active_secs: f64,
    /// Index of the last captured frame. Never goes down, even after images are deleted.
    pub frames: u32,
    pub frame_size: Option<(u32, u32)>,
    pub recording: bool,
    /// fps + speed the latest frames were captured at, restored on continue.
    pub video_fps: Option<f64>,
    pub speed: Option<f64>,
    /// Frames up to this index are already in the exported video.
    pub exported_through: u32,
    pub exported_fps: Option<f64>,
}

pub fn new_id() -> String {
    chrono::Local::now().format(ID_FORMAT).to_string()
}

/// Ids become file names, so only accept ones we could have made.
pub fn is_id(id: &str) -> bool {
    chrono::NaiveDateTime::parse_from_str(id, ID_FORMAT).is_ok_and(|t| t.format(ID_FORMAT).to_string() == id)
}

fn record_path(records: &Path, id: &str) -> PathBuf {
    records.join(format!("{id}.json"))
}

pub fn save(records: &Path, record: &Record) -> Result<(), String> {
    write_json(&record_path(records, &record.id), record).map_err(|e| format!("Couldn't save session: {e}"))
}

/// Load a record, trusting the images on disk over the saved frame count: the
/// app may have been killed after a capture but before the next save.
pub fn load(records: &Path, root: &Path, id: &str) -> Option<Record> {
    if !is_id(id) {
        return None;
    }
    let text = std::fs::read_to_string(record_path(records, id)).ok()?;
    let mut record: Record = serde_json::from_str(&text).ok()?;
    record.id = id.to_string();
    if let Some((last, _)) = frame_files(&root.join(id)).last() {
        record.frames = record.frames.max(*last);
    }
    Some(record)
}

/// Every saved record, most recently worked on first. Unreadable files are skipped.
pub fn load_all(records: &Path) -> Vec<Record> {
    let mut all: Vec<Record> = std::fs::read_dir(records)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let id = name.strip_suffix(".json").filter(|id| is_id(id))?;
            let mut record: Record = serde_json::from_str(&std::fs::read_to_string(e.path()).ok()?).ok()?;
            record.id = id.to_string();
            Some(record)
        })
        .collect();
    all.sort_by(|a, b| b.last_active.cmp(&a.last_active).then_with(|| b.id.cmp(&a.id)));
    all
}

/// Recordings made before history existed have images but no record. Add one so
/// they can be continued. Their drawing time was never saved, so it stays 0.
pub fn import_folders(records: &Path, root: &Path) {
    for entry in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let Ok(id) = entry.file_name().into_string() else { continue };
        if !is_id(&id) || record_path(records, &id).exists() {
            continue;
        }
        let files = frame_files(&entry.path());
        let (Some((first, first_file)), Some((last, last_file))) = (files.first(), files.last()) else { continue };
        // A video whose first images are gone was already exported (and its record
        // lost): the next export must add to it, not replace it.
        let exported = *first > 1 && entry.path().join(VIDEO_NAME).is_file();
        let last_active = std::fs::metadata(last_file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let record = Record {
            id,
            last_active,
            frames: *last,
            frame_size: image::image_dimensions(first_file).ok(),
            recording: true,
            exported_through: if exported { first - 1 } else { 0 },
            ..Default::default()
        };
        let _ = save(records, &record);
    }
}

/// One row of the history list.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    pub last_active: i64,
    pub target_app: Option<String>,
    pub active_secs: u64,
    pub frames: u32,
    /// The session's folder, if it still exists.
    pub dir: Option<String>,
    pub has_video: bool,
    pub current: bool,
}

pub fn summarize(record: &Record, root: &Path, current: bool) -> Summary {
    let dir = root.join(&record.id);
    Summary {
        id: record.id.clone(),
        last_active: record.last_active,
        target_app: record.target_app.clone(),
        active_secs: record.active_secs as u64,
        frames: record.frames,
        has_video: dir.join(VIDEO_NAME).is_file(),
        dir: dir.is_dir().then(|| dir.to_string_lossy().into_owned()),
        current,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capture::frame_path;
    use crate::prefs::testing::TempDir;

    const A: &str = "2026-12-17_21-10-36";
    const B: &str = "2026-12-18_20-41-16";

    fn add_image(root: &Path, id: &str, index: u32) {
        std::fs::create_dir_all(root.join(id)).unwrap();
        image::RgbImage::new(64, 36).save(frame_path(&root.join(id), index)).unwrap();
    }

    #[test]
    fn record_survives_save_and_load() {
        let dir = TempDir::new("session-roundtrip");
        let record = Record {
            id: A.into(),
            last_active: 1_797_600_000,
            target_app: Some("Krita".into()),
            active_secs: 5025.5,
            frames: 12,
            frame_size: Some((1920, 1080)),
            recording: true,
            video_fps: Some(23.976),
            speed: Some(120.0),
            exported_through: 10,
            exported_fps: Some(23.976),
        };
        save(&dir.0, &record).unwrap();
        assert_eq!(load(&dir.0, &dir.0.join("none"), A), Some(record));
    }

    #[test]
    fn load_never_reuses_a_frame_number_already_on_disk() {
        let dir = TempDir::new("session-reconcile");
        let root = dir.0.join("pics");
        save(&dir.0, &Record { id: A.into(), frames: 3, ..Default::default() }).unwrap();
        add_image(&root, A, 5);
        assert_eq!(load(&dir.0, &root, A).unwrap().frames, 5);
    }

    #[test]
    fn list_is_newest_first_and_skips_junk() {
        let dir = TempDir::new("session-list");
        save(&dir.0, &Record { id: A.into(), last_active: 200, ..Default::default() }).unwrap();
        save(&dir.0, &Record { id: B.into(), last_active: 100, ..Default::default() }).unwrap();
        std::fs::write(dir.0.join("2026-12-18_20-54-53.json"), "{ broken").unwrap();
        std::fs::write(dir.0.join("notes.json"), "{}").unwrap();
        let ids: Vec<_> = load_all(&dir.0).into_iter().map(|r| r.id).collect();
        assert_eq!(ids, [A, B]);
        assert!(load_all(&dir.0.join("missing")).is_empty());
    }

    #[test]
    fn ids_cannot_escape_the_folder() {
        assert!(is_id(A));
        for bad in ["", "..", "../x", "2026-12-17", "2026-13-40_00-00-00", "2026-12-17_21-10-36/.."] {
            assert!(!is_id(bad), "{bad}");
        }
        assert_eq!(load(Path::new("."), Path::new("."), "../x"), None);
    }

    #[test]
    fn import_never_replaces_a_video_whose_images_are_gone() {
        let dir = TempDir::new("session-import-video");
        let (records, root) = (dir.0.join("records"), dir.0.join("pics"));
        // A: exported by this version, then 41.. recorded. B: exported by an old version that kept images.
        add_image(&root, A, 41);
        add_image(&root, B, 1);
        for id in [A, B] {
            std::fs::write(root.join(id).join(VIDEO_NAME), b"video").unwrap();
        }
        import_folders(&records, &root);
        assert_eq!(load(&records, &root, A).unwrap().exported_through, 40);
        assert_eq!(load(&records, &root, B).unwrap().exported_through, 0);
    }

    #[test]
    fn old_recordings_are_imported_once() {
        let dir = TempDir::new("session-import");
        let (records, root) = (dir.0.join("records"), dir.0.join("pics"));
        add_image(&root, A, 1);
        add_image(&root, A, 4);
        std::fs::create_dir_all(root.join(B)).unwrap(); // no images: nothing to continue
        std::fs::create_dir_all(root.join("my stuff")).unwrap();
        import_folders(&records, &root);
        let all = load_all(&records);
        assert_eq!(all.len(), 1);
        assert_eq!((all[0].id.as_str(), all[0].frames, all[0].frame_size), (A, 4, Some((64, 36))));
        assert!(all[0].last_active > 0);

        // A later launch must not reset a record that has gained time since.
        save(&records, &Record { active_secs: 60.0, ..all[0].clone() }).unwrap();
        import_folders(&records, &root);
        assert_eq!(load_all(&records)[0].active_secs, 60.0);
    }
}
