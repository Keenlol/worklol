import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { LogicalSize } from "@tauri-apps/api/dpi";
import { revealItemInDir } from "@tauri-apps/plugin-opener";

type Activity = "stopped" | "no_target" | "active" | "idle" | "other_app" | "overlay";

interface Settings {
  idleThresholdSecs: number;
  maxFrameEdge: number;
  videoFps: number;
  speed: number;
}

interface Status {
  activity: Activity;
  activeSecs: number;
  running: boolean;
  recording: boolean;
  frames: number;
  targetApp: string | null;
  sessionDir: string | null;
  lastError: string | null;
  settings: Settings;
  // Derived by the backend from videoFps + speed.
  frameIntervalSecs: number;
  videoSecsPerHour: number;
  minSpeed: number;
}

const COMPACT = new LogicalSize(280, 100);
const EXPANDED = new LogicalSize(280, 395);

const $ = <T extends HTMLElement>(id: string) => document.getElementById(id) as T;
const app = $("app");
const timer = $("timer");
const label = $("label");
const frames = $("frames");
const btnRun = $<HTMLButtonElement>("btn-run");
const btnRec = $<HTMLButtonElement>("btn-rec");
const settingsEl = $("settings");
const selApp = $<HTMLSelectElement>("sel-app");
const inIdle = $<HTMLInputElement>("in-idle");
const selFps = $<HTMLSelectElement>("sel-fps");
const inSpeed = $<HTMLInputElement>("in-speed");
const pacing = $("pacing");
const msg = $("msg");

let status: Status | null = null;

const LABELS: Record<Activity, string> = {
  stopped: "Paused",
  no_target: "Pick an app in ⚙",
  active: "Drawing",
  idle: "Idle",
  other_app: "Away",
  overlay: "…",
};

function fmt(total: number): string {
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return [h, m, s].map((n) => String(n).padStart(2, "0")).join(":");
}

/// Up to 2 decimals, trailing zeros dropped: 3, 12.51, 23.98.
const num = (n: number) => String(Math.round(n * 100) / 100);

/// 40 -> "40 s", 150 -> "2 min 30 s".
function dur(secs: number): string {
  const total = Math.round(secs);
  if (total < 60) return `${num(secs)} s`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return s ? `${m} min ${s} s` : `${m} min`;
}

function render(s: Status) {
  status = s;
  app.dataset.activity = s.activity;
  timer.textContent = fmt(s.activeSecs);
  const state = LABELS[s.activity];
  label.textContent = s.targetApp && s.activity !== "no_target" ? `${state} · ${s.targetApp}` : state;
  btnRun.textContent = s.running ? "❚❚" : "▶";
  btnRec.classList.toggle("on", s.recording);
  frames.textContent = s.recording || s.frames > 0 ? `${s.frames} frames${s.lastError ? " · ⚠ " + s.lastError : ""}` : "";
  if (document.activeElement !== inIdle) inIdle.value = String(s.settings.idleThresholdSecs);
  if (document.activeElement !== selFps) {
    const match = [...selFps.options].find((o) => Math.abs(Number(o.value) - s.settings.videoFps) < 0.001);
    if (!match) selFps.add(new Option(num(s.settings.videoFps), String(s.settings.videoFps)));
    selFps.value = match ? match.value : String(s.settings.videoFps);
  }
  if (document.activeElement !== inSpeed) inSpeed.value = num(s.settings.speed);
  inSpeed.min = String(Math.ceil(s.minSpeed));
  pacing.textContent = `1 frame every ${num(s.frameIntervalSecs)} s · 1 h drawing → ${dur(s.videoSecsPerHour)} video`;
  if (s.targetApp && selApp.value !== s.targetApp) ensureOption(s.targetApp, true);
}

function ensureOption(name: string, select = false) {
  if (![...selApp.options].some((o) => o.value === name)) {
    selApp.add(new Option(name, name));
  }
  if (select) selApp.value = name;
}

async function refreshApps() {
  const apps = await invoke<string[]>("list_apps");
  const current = status?.targetApp ?? "";
  selApp.length = 1;
  apps.forEach((a) => ensureOption(a));
  if (current) ensureOption(current, true);
}

async function saveSettings() {
  if (!status) return;
  const speed = Number(inSpeed.value) || status.settings.speed;
  const settings: Settings = {
    ...status.settings,
    idleThresholdSecs: Number(inIdle.value) || status.settings.idleThresholdSecs,
    videoFps: Number(selFps.value) || status.settings.videoFps,
    speed,
  };
  let next: Status;
  try {
    next = await invoke<Status>("update_settings", { settings });
  } catch (e) {
    say(String(e)); // applied, but not saved for next launch
    return;
  }
  render(next);
  // The backend raises speed if it would need more than one frame per second.
  if (next.settings.speed > speed + 0.001) {
    say(`Slowest at ${next.settings.videoFps} fps is ×${num(next.minSpeed)} (max 1 frame per second).`);
  } else if (msg.textContent?.startsWith("Slowest")) {
    say("");
  }
}

function say(text: string) {
  msg.textContent = text;
}

btnRun.onclick = async () => render(await invoke<Status>("toggle_running"));
btnRec.onclick = async () => render(await invoke<Status>("set_recording", { recording: !status?.recording }));
$("btn-close").onclick = () => getCurrentWindow().close();

$("btn-settings").onclick = async () => {
  const open = settingsEl.hidden;
  settingsEl.hidden = !open;
  await getCurrentWindow().setSize(open ? EXPANDED : COMPACT);
  if (open) refreshApps();
};
$("btn-refresh").onclick = refreshApps;
selApp.onchange = async () => {
  try {
    render(await invoke<Status>("set_target_app", { app: selApp.value || null }));
  } catch (e) {
    say(String(e)); // applied, but not saved for next launch
  }
};
inIdle.onchange = saveSettings;
selFps.onchange = saveSettings;
inSpeed.onchange = saveSettings;

$("btn-new").onclick = async () => {
  render(await invoke<Status>("new_session"));
  say("Started a new session.");
};
$("btn-export").onclick = async () => {
  say("Exporting…");
  try {
    const path = await invoke<string>("export_timelapse");
    say("Saved timelapse.mp4");
    await revealItemInDir(path);
  } catch (e) {
    say(String(e));
  }
};
$("btn-folder").onclick = async () => {
  if (status?.sessionDir) await revealItemInDir(status.sessionDir);
  else say("No frames yet. Turn on ● and start drawing.");
};

listen<Status>("status", (e) => render(e.payload));
invoke<Status>("get_status").then(render);
