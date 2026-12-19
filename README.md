# Worklol

A tiny floating timer for artists that only counts the time you're **actually drawing**, and records a timelapse of just those moments.

- Floats above every app (including full-screen ones), and you can drag it anywhere.
- The timer runs only when your chosen app (Clip Studio, Photoshop, Krita…) is in focus **and** you've touched the mouse, keyboard or pen recently.
- Switch to another app to doom-scroll, or take a break, and the timer stops. So does the timelapse.
- The timelapse captures only the drawing app's window, so notifications and other apps never end up in it.
- Timelapse frames are grabbed every few seconds instead of recording video, so it barely uses any CPU.

Windows + macOS. Built with [Tauri 2](https://tauri.app).

## Use it
1. Click ⚙ and pick the app you draw in.
2. Press ▶ to start the session. Press ● to also record a timelapse.
   In ⚙, set the **video fps** and **speed** first (e.g. 23.976 fps at ×120 turns 1 hour of drawing into 30 seconds). Worklol works out how often to grab a frame.
3. Draw. The dot shows 🟢 counting, 🟡 idle, ⚫ away or paused.
4. ⚙ → **Export video** puts the images into `timelapse.mp4` and then deletes them (needs [ffmpeg](https://ffmpeg.org) installed for now).

Your session is saved as you go and reopens, paused, the next time you start Worklol. Click the clock icon for your **history**, where you can continue any past session. Exporting a continued session adds to its existing video.

Images and videos are in `Pictures/Worklol/<session date>/`.

## Develop
Prerequisites: [Rust](https://rustup.rs), Node 20+, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your OS.

```bash
npm install
npm run tauri dev
```

Tests: `cd src-tauri && cargo test`

macOS will ask for **Screen Recording** permission the first time you record. Allow it in System Settings → Privacy & Security.

See `CLAUDE.md` for architecture and the roadmap.
