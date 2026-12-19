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

interface SessionSummary {
  id: string;
  lastActive: number;
  targetApp: string | null;
  activeSecs: number;
  frames: number;
  dir: string | null;
  hasVideo: boolean;
  current: boolean;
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
const btnExport = $<HTMLButtonElement>("btn-export");
const settingsEl = $("settings");
const historyEl = $("history");
const sessionList = $("session-list");
const selApp = $<HTMLSelectElement>("sel-app");
const inIdle = $<HTMLInputElement>("in-idle");
const selFps = $<HTMLSelectElement>("sel-fps");
const inSpeed = $<HTMLInputElement>("in-speed");
const pacing = $("pacing");
const msg = $("msg");
const historyMsg = $("history-msg");

let status: Status | null = null;

function fmt(total: number): string {
  const h = Math.floor(total / 3600);
  const m = Math.floor((total % 3600) / 60);
  const s = total % 60;
  return [h, m, s].map((n) => String(n).padStart(2, "0")).join(":");
}

/// Up to 2 decimals, trailing zeros dropped: 3, 12.51, 23.98.
const num = (n: number) => String(Math.round(n * 100) / 100);

const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? "" : "s"}`;

/// 40 -> "40 s", 150 -> "2 min 30 s".
function dur(secs: number): string {
  const total = Math.round(secs);
  if (total < 60) return `${num(secs)} s`;
  const m = Math.floor(total / 60);
  const s = total % 60;
  return s ? `${m} min ${s} s` : `${m} min`;
}

const dateFmt = new Intl.DateTimeFormat(undefined, { weekday: "short", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });

function render(s: Status) {
  status = s;
  app.dataset.activity = s.activity;
  timer.textContent = fmt(s.activeSecs);
  label.textContent = s.targetApp ?? "Pick an app in ⚙";
  btnRun.textContent = s.running ? "❚❚" : "▶";
  btnRec.classList.toggle("on", s.recording);
  const info = s.recording || s.frames > 0 ? [plural(s.frames, "frame")] : [];
  if (s.lastError) info.push("⚠ " + s.lastError);
  frames.textContent = info.join(" · ");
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

function say(text: string) {
  msg.textContent = text;
  historyMsg.textContent = text;
}

/// Run a backend command that returns the new status. An error means it couldn't be saved.
async function act(command: string, args?: Record<string, unknown>): Promise<Status | null> {
  try {
    const next = await invoke<Status>(command, args);
    render(next);
    return next;
  } catch (e) {
    say(String(e));
    return null;
  }
}

async function reveal(path: string) {
  try {
    await revealItemInDir(path);
  } catch {
    say("That folder isn't there any more.");
  }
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
  const next = await act("update_settings", { settings });
  if (!next) return;
  // The backend raises speed if it would need more than one frame per second.
  if (next.settings.speed > speed + 0.001) {
    say(`Slowest at ${next.settings.videoFps} fps is ×${num(next.minSpeed)} (max 1 frame per second).`);
  } else if (msg.textContent?.startsWith("Slowest")) {
    say("");
  }
}

// ---- History ----

function el<K extends keyof HTMLElementTagNameMap>(tag: K, className: string, text = ""): HTMLElementTagNameMap[K] {
  const e = document.createElement(tag);
  e.className = className;
  e.textContent = text;
  return e;
}

function sessionRow(s: SessionSummary): HTMLElement {
  const row = el("li", s.current ? "session current" : "session");
  const info = el("div", "info");
  info.append(el("div", "when", dateFmt.format(new Date(s.lastActive * 1000))));
  // Recordings from before history existed have no saved time.
  const parts = [s.activeSecs > 0 ? fmt(s.activeSecs) : "time not saved"];
  if (s.hasVideo) parts.push("video");
  else if (s.frames > 0) parts.push(plural(s.frames, "frame"));
  if (s.targetApp) parts.push(s.targetApp);
  const detail = el("div", "detail", parts.join(" · "));
  detail.title = detail.textContent ?? "";
  info.append(detail);
  row.append(info);

  if (s.dir) {
    const dir = s.dir;
    const open = el("button", "small", "Folder");
    open.onclick = () => reveal(dir);
    row.append(open);
  }
  if (s.current) {
    row.append(el("span", "tag", "Current"));
  } else {
    const go = el("button", "small primary", "Continue");
    go.onclick = async () => {
      if (await act("continue_session", { id: s.id })) await showPanel(null);
    };
    row.append(go);
  }
  return row;
}

async function refreshHistory() {
  try {
    const sessions = await invoke<SessionSummary[]>("list_sessions");
    sessionList.replaceChildren(...sessions.map(sessionRow));
    if (!sessions.length) say("No sessions yet. Press ▶ and start drawing.");
  } catch (e) {
    say(String(e));
  }
}

/// Show one panel under the timer, or none.
async function showPanel(panel: HTMLElement | null) {
  for (const p of [settingsEl, historyEl]) p.hidden = p !== panel;
  say("");
  await getCurrentWindow().setSize(panel ? EXPANDED : COMPACT);
  if (panel === settingsEl) await refreshApps();
  if (panel === historyEl) await refreshHistory();
}

// ---- Wiring ----

btnRun.onclick = () => act("toggle_running");
btnRec.onclick = () => act("set_recording", { recording: !status?.recording });
$("btn-close").onclick = () => getCurrentWindow().close();
$("btn-settings").onclick = () => showPanel(settingsEl.hidden ? settingsEl : null);
$("btn-history").onclick = () => showPanel(historyEl.hidden ? historyEl : null);
$("btn-refresh").onclick = refreshApps;
selApp.onchange = () => act("set_target_app", { app: selApp.value || null });
inIdle.onchange = saveSettings;
selFps.onchange = saveSettings;
inSpeed.onchange = saveSettings;

$("btn-new").onclick = async () => {
  if (await act("new_session")) say("Started a new session. The last one is in your history.");
};
btnExport.onclick = async () => {
  say("Exporting…");
  btnExport.disabled = true;
  try {
    const { path, undeleted } = await invoke<{ path: string; undeleted: number }>("export_timelapse");
    say(undeleted ? `Saved timelapse.mp4. Couldn't delete ${plural(undeleted, "image")}.` : "Saved timelapse.mp4 and deleted the images.");
    await reveal(path);
  } catch (e) {
    say(String(e));
  } finally {
    btnExport.disabled = false;
  }
};
$("btn-folder").onclick = async () => {
  if (status?.sessionDir) await reveal(status.sessionDir);
  else say("No frames yet. Turn on ● and start drawing.");
};

listen<Status>("status", (e) => render(e.payload));
invoke<Status>("get_status").then(render);
