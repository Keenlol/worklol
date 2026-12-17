import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { LogicalSize } from "@tauri-apps/api/dpi";
import { revealItemInDir } from "@tauri-apps/plugin-opener";

type Activity = "stopped" | "no_target" | "active" | "idle" | "other_app" | "overlay";

interface Settings {
  idleThresholdSecs: number;
  frameIntervalSecs: number;
  maxFrameEdge: number;
  exportFps: number;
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
}

const COMPACT = new LogicalSize(280, 100);
const EXPANDED = new LogicalSize(280, 350);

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
const inInterval = $<HTMLInputElement>("in-interval");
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
  if (document.activeElement !== inInterval) inInterval.value = String(s.settings.frameIntervalSecs);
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
  const settings: Settings = {
    ...status.settings,
    idleThresholdSecs: Number(inIdle.value) || status.settings.idleThresholdSecs,
    frameIntervalSecs: Number(inInterval.value) || status.settings.frameIntervalSecs,
  };
  render(await invoke<Status>("update_settings", { settings }));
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
selApp.onchange = async () => render(await invoke<Status>("set_target_app", { app: selApp.value || null }));
inIdle.onchange = saveSettings;
inInterval.onchange = saveSettings;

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
