# Worklol: notes for Claude Code

A small always-on-top floating window for artists that:
1. **Counts only real working time**: the timer runs only while the chosen drawing app is focused AND the user has given input (mouse/keyboard/pen) within the idle threshold.
2. **Records a timelapse of only that time**: grabs a still of the drawing app's window every N seconds of *active* time, then stitches the stills into an MP4.

Targets: **Windows and macOS** (the owner draws on both). Linux compiles and tests run there, but it isn't a target.

## Stack
- Tauri 2 (Rust backend, webview UI)
- Frontend: Vite + vanilla TypeScript (no framework on purpose, the UI is tiny)
- Rust crates: `active-win-pos-rs` (focused window), `user-idle` (seconds since last input), `xcap` (window capture; `wgc` feature on Windows), `image` (JPEG), `chrono`
- macOS only: `objc2-app-kit` to let the window float over full-screen apps
- Export uses `ffmpeg` from PATH (v0)

## Commands
```bash
npm install
npm run tauri dev       # run the app
npm run tauri build     # release bundle
cd src-tauri && cargo test   # unit tests (the export ones need ffmpeg on PATH)
```

## Layout
```
src/                 UI (index.html is at repo root)
  main.ts            renders `status` events, calls commands
  styles.css
src-tauri/src/
  lib.rs             app state, 1s tracker loop thread, #[tauri::command]s
  tracker.rs         PURE logic: classify() -> Activity. Unit-tested. Keep OS calls out.
  pacing.rs          PURE logic: video fps + speed -> capture interval, ffmpeg rate. Unit-tested.
  prefs.rs           load/save chosen app, settings + which session is open, as JSON. Unit-tested.
  sessions.rs        one JSON record per session: save, load, history list, import. Unit-tested.
  capture.rs         list apps, find the target window, capture + letterbox + save JPEG
  export.rs          ffmpeg: encode new images, join onto the existing video. Tested with real ffmpeg
  platform.rs        per-OS window tweaks (macOS FullScreenAuxiliary)
src-tauri/tauri.conf.json   window: 280x100, no decorations, alwaysOnTop, visibleOnAllWorkspaces
src-tauri/capabilities/default.json   permissions the UI uses
```

## How it works
- `spawn_tracker` (lib.rs) ticks every 1s: gets the focused window's pid, maps it to an app name via xcap (so names match the app picker list), reads idle seconds, then `tracker::classify`.
- Activity states: `stopped`, `no_target`, `active`, `idle`, `other_app`, `overlay` (the user is clicking our own window, which counts as neutral, not "away").
- Only `active` adds time. When recording, `since_last_frame` also only grows while `active`, so the timelapse naturally skips breaks and doom-scrolling.
- The user picks **video fps** and **speed** (×N); the capture interval is derived: `speed / fps` seconds of active time per frame (`pacing.rs`). Speed is clamped to >= fps because the tracker ticks once a second (max 1 frame/s). `take_frame` carries the remainder so fractional intervals (e.g. 2.5 s) stay accurate on average. NTSC fps (23.976, 29.97) go to ffmpeg as exact fractions (`24000/1001`).
- Capture runs on its own thread (`capturing` flag prevents overlap). It captures the **largest window of the focused pid** (drawing apps have floating palettes; the canvas window is the biggest).
- Frame size is locked on the first frame of a session (fit within `max_frame_edge`, even dims). Later frames are letterboxed onto that canvas, so a window resize doesn't break ffmpeg.
- Frames: `~/Pictures/Worklol/<YYYY-mm-dd_HH-MM-SS>/frame_000001.jpg`. Export writes `timelapse.mp4` in the same folder, then deletes the images.
- The backend pushes a `status` event every tick; the UI is a pure render of it.
- The chosen app and `Settings` are saved to `settings.json` in the app config dir (Windows: `%APPDATA%\com.keenlol.worklol\`) on every change and loaded at startup (`prefs.rs`). Missing/corrupt files fall back to defaults; `Settings::sanitized` clamps values from both the file and the UI.
- **Sessions**: `sessions/<id>.json` in the config dir holds time, frame count, frame size, app, fps/speed and the record toggle. A session gets its id on its first active second. Saved every 10 s of active time, on pause, switch and quit; the open one reopens paused. `frames` is the last image index and never goes down; on load it is reconciled with the images on disk. Folders without a record (made before history existed) are imported at startup.
- **Export never loses footage**: images are deleted, so a continued session *appends*. `exported_through` marks which images are already in the video; only newer ones are encoded, then joined (lossless copy at the same fps, re-encode if fps changed). Order matters: verify frame count -> replace video -> save record -> delete images.
- Only one copy runs at a time (single-instance plugin), because two would overwrite the open session. `WORKLOL_HOME=<dir>` moves all data there and skips that check: use it for test runs.

## Platform notes / gotchas
- **macOS Screen Recording permission** is required for capture (and for window titles). On first capture macOS prompts. Until granted, frames come back blank or capture errors show in the UI. Consider detecting this and showing a "grant permission" hint.
- **macOS full-screen Spaces**: `alwaysOnTop` + `visibleOnAllWorkspaces` only sets CanJoinAllSpaces. `platform.rs` adds `FullScreenAuxiliary` so it shows over full-screen apps. **Not yet tested on a real Mac.**
- **Windows GPU canvases**: the `wgc` xcap feature (Windows Graphics Capture) is enabled because GDI capture often returns black for GPU-rendered canvases. Recording works on the owner's Windows PC; not yet checked per drawing app.
- App names differ across OS APIs; `tracker::app_matches` is case-insensitive and ignores `.exe`.
- Thinking time with no input counts as idle after `idleThresholdSecs` (default 90). This is intentional and configurable.

## Status
Runs on Windows 11 (timer, recording, export, history). **Not run on macOS yet**: run `npm run tauri dev` there and fix whatever breaks.

## Roadmap (rough priority)
1. Run on macOS, fix platform issues; add a Screen Recording permission hint on macOS.
2. Totals from the history: active time per day/app.
3. Bundle ffmpeg as a Tauri sidecar so users don't need it installed; or encode in-process.
4. Transparent rounded window (needs `macOSPrivateApi` on macOS).
5. Exclude our overlay from screen capture just in case (`SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` on Windows, `NSWindow.sharingType = .none` on macOS).
6. Global hotkey to start/pause; tray icon.
7. Option to track multiple apps (e.g. Clip Studio + a reference viewer).

## Conventions
- Keep `tracker.rs` pure and covered by tests; add a test for every new rule.
- Backend owns all state; the UI never computes time itself.
- Keep the idle loop cheap: it runs every second, all day.
