// UI for Input Tester. Renders the backend's `snapshot` events; never holds state
// of its own beyond the last snapshot.

import { AXIS_BINS, axisTested, padStyle, renderGamepad, renderJoystick, renderMouse, renderWheel } from "./visuals.js";

type Rgb = string; // "#rrggbb"

interface KeyView {
  code: string;
  name: string;
  rect: [number, number, number, number];
  led: number | null;
  testable: boolean;
  color: Rgb;
  held: boolean;
  tested: boolean;
  /** What Minesweeper shows on the key, while the easter egg runs. */
  gameLabel: string | null;
}

interface GameView { state: "playing" | "won" | "lost"; minesLeft: number; field: "main" | "numpad" | null; seconds: number }

type DeviceStatus =
  | { state: "disabled" }
  | { state: "connecting" }
  | { state: "connected"; name: string; leds: number }
  | { state: "error"; message: string };

type DeviceKind = "keyboard" | "mouse" | "gamepad" | "wheel" | "joystick" | "other";

interface ButtonState { pressed: boolean; value: number; tested: boolean; travel: AxisState | null }
interface AxisState { value: number; minSeen: number; maxSeen: number; bipolar: boolean; coverage: number }

interface DeviceView {
  info: { id: string; kind: DeviceKind; name: string; backend: string; vendorId: number | null; productId: number | null };
  buttons: Record<string, ButtonState>;
  axes: Record<string, AxisState>;
  motion: [number, number];
  scroll: [number, number];
  done: number;
  total: number;
  hidden: boolean;
}

interface RunResult { id: string; name: string; kind: DeviceKind; done: number; total: number; skipped: boolean }
interface RunView { index: number; count: number; results: RunResult[]; finished: boolean }

interface Snapshot {
  devices: DeviceView[];
  selected: string;
  selectedKind: DeviceKind;
  hiddenCount: number;
  showHidden: boolean;
  run: RunView | null;
  game: GameView | null;
  phase: "setup" | "testing";
  settings: Record<string, unknown>;
  device: DeviceStatus;
  inputBackend: string;
  inputError: string | null;
  layout: string;
  keys: KeyView[];
  unmapped: string[];
  done: number;
  total: number;
  complete: boolean;
}

interface TauriGlobal {
  core: { invoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> };
  event: { listen<T>(name: string, cb: (e: { payload: T }) => void): Promise<() => void> };
}

const tauri = (window as unknown as { __TAURI__: TauriGlobal }).__TAURI__;
const invoke = tauri.core.invoke;

function el<T extends HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`missing #${id}`);
  return node as T;
}

const board = el<HTMLDivElement>("board");
const form = el<HTMLFormElement>("settings");
let current: Snapshot | null = null;
let formDirty = false;

// ---- keyboard rendering ----

/** Short on-screen legend from an OpenRGB LED name ("Key: Number Pad 7" → "7"). */
function legend(name: string): string {
  const n = name.replace(/^Key: /, "");
  const map: Record<string, string> = {
    "Left Arrow": "←", "Right Arrow": "→", "Up Arrow": "↑", "Down Arrow": "↓",
    "Left Windows": "Win", "Right Windows": "Win", "Right Fn": "Fn", "Caps Lock": "Caps",
    "Left Shift": "Shift", "Right Shift": "Shift", "Left Control": "Ctrl", "Right Control": "Ctrl",
    "Left Alt": "Alt", "Right Alt": "AltGr", "Print Screen": "PrtSc", "Scroll Lock": "ScrLk",
    "Pause/Break": "Pause", "Num Lock": "Num", "Page Up": "PgUp", "Page Down": "PgDn",
    "Backspace": "⌫", "Enter (ISO)": "Enter", "Dead Acute": "´", "Escape": "Esc",
    "Insert": "Ins", "Delete": "Del", "\\ (ISO)": "<", "\\ (ANSI)": "\\",
    "Media Previous": "⏮", "Media Stop": "⏹", "Media Next": "⏭",
    "Media Volume -": "−", "Media Play/Pause": "⏯", "Media Volume +": "+",
  };
  return map[n] ?? n.replace(/^Number Pad /, "");
}

/** Splits an LED colour into a full-scale hue and a 0–1 brightness level. */
function visible(color: Rgb): { fill: string; level: number } {
  const v = [1, 3, 5].map((i) => parseInt(color.slice(i, i + 2), 16));
  const max = Math.max(...v);
  if (max === 0) return { fill: "rgb(0,0,0)", level: 0 };
  const [r, g, b] = v.map((c) => Math.round((c / max) * 255));
  return { fill: `rgb(${r},${g},${b})`, level: max / 255 };
}

const keyNodes = new Map<string, HTMLDivElement>();
let layoutKey = "";

function buildBoard(keys: KeyView[]): void {
  board.replaceChildren();
  keyNodes.clear();
  const width = Math.max(...keys.map((k) => k.rect[0] + k.rect[2]));
  const height = Math.max(...keys.map((k) => k.rect[1] + k.rect[3]));
  board.style.setProperty("--cols", String(width));
  board.style.aspectRatio = `${width} / ${height}`;
  for (const k of keys) {
    const node = document.createElement("div");
    node.className = "key";
    // The volume knob: its click is play/pause, flanked by volume down/up.
    if (k.code === "MediaPlayPause") node.classList.add("knob");
    const [x, y, w, h] = k.rect;
    node.style.left = `${(x / width) * 100}%`;
    node.style.top = `${(y / height) * 100}%`;
    node.style.width = `${(w / width) * 100}%`;
    node.style.height = `${(h / height) * 100}%`;
    node.title = `${k.name} (${k.code})${k.led === null ? "" : ` · LED ${k.led}`}`;
    const label = document.createElement("span");
    label.textContent = legend(k.name);
    node.append(label);
    board.append(node);
    keyNodes.set(k.code, node);
  }
}

function renderBoard(keys: KeyView[], game: boolean): void {
  const signature = keys.map((k) => `${k.code}:${k.rect.join(",")}`).join("|");
  if (signature !== layoutKey) {
    buildBoard(keys);
    layoutKey = signature;
  }
  board.classList.toggle("game", game);
  for (const k of keys) {
    const node = keyNodes.get(k.code);
    if (!node) continue;
    const { fill, level } = visible(k.color);
    node.style.setProperty("--fill", fill);
    // In the game the real colour is the point (numbers, flags, mines): no opacity floor.
    node.style.setProperty("--level", String(game ? Math.max(level, 0.12) : 0.25 + level * 0.75));
    node.classList.toggle("held", k.held && !game);
    node.classList.toggle("tested", k.tested && !game);
    node.classList.toggle("untestable", !k.testable);
    const label = node.querySelector("span");
    if (label) label.textContent = game ? (k.gameLabel ?? "") : legend(k.name);
  }
}

// ---- devices ----

const KIND_ICON: Record<DeviceKind, string> = {
  keyboard: "⌨", mouse: "🖱", gamepad: "🎮", wheel: "🛞", joystick: "🕹", other: "◻",
};

function hex4(n: number | null): string {
  return n === null ? "????" : n.toString(16).toUpperCase().padStart(4, "0");
}

interface DeviceRow {
  li: HTMLLIElement; button: HTMLButtonElement; hide: HTMLButtonElement;
  icon: HTMLSpanElement; name: HTMLSpanElement; prog: HTMLSpanElement; sub: HTMLSpanElement;
}
const deviceRows = new Map<string, DeviceRow>();

function deviceRow(id: string): DeviceRow {
  const existing = deviceRows.get(id);
  if (existing) return existing;
  const li = document.createElement("li");
  const button = document.createElement("button");
  button.type = "button";
  button.className = "dev-select";
  const hide = document.createElement("button");
  hide.type = "button";
  hide.className = "dev-hide";
  const span = (cls: string): HTMLSpanElement => {
    const s = document.createElement("span");
    s.className = cls;
    return s;
  };
  const row = { li, button, hide, icon: span("dev-icon"), name: span("dev-name"), prog: span("dev-progress"), sub: span("dev-sub") };
  button.append(row.icon, row.name, row.prog, row.sub);
  button.addEventListener("click", () => { invoke("select_device", { id }).catch(console.error); });
  hide.addEventListener("click", () => {
    invoke("set_device_hidden", { id, hidden: !li.classList.contains("is-hidden") }).catch(console.error);
  });
  li.append(button, hide);
  deviceRows.set(id, row);
  return row;
}

/// Updates rows in place: snapshots arrive many times a second, and replacing the element under
/// the pointer between press and release swallows the click.
function renderDeviceList(s: Snapshot): void {
  const list = el<HTMLUListElement>("device-list");
  const seen = new Set<string>();
  s.devices.forEach((d, i) => {
    seen.add(d.info.id);
    const r = deviceRow(d.info.id);
    r.button.setAttribute("aria-current", String(d.info.id === s.selected));
    r.button.title = `${d.info.name}\n${d.info.backend} · ${hex4(d.info.vendorId)}:${hex4(d.info.productId)}`;
    r.icon.textContent = d.info.backend === "combined" ? "▦" : KIND_ICON[d.info.kind];
    r.name.textContent = d.info.name;
    r.prog.textContent = d.info.kind === "keyboard" ? "" : `${d.done}/${d.total}`;
    r.sub.textContent = `${d.info.kind} · ${d.info.backend}`;
    r.li.classList.toggle("is-hidden", d.hidden);
    // The stand-in keyboard is not a real device; it cannot be hidden.
    // Stand-in entries (fallback keyboard, "All combined") are not devices; no hiding.
    r.hide.hidden = d.info.backend === "hook" || d.info.backend === "combined";
    if (d.info.backend === "combined") {
      r.sub.textContent = "every device at once";
      r.prog.textContent = ""; // it has no controls of its own
    }
    r.hide.textContent = d.hidden ? "↺" : "×";
    r.hide.title = d.hidden ? "Show this device again" : "Hide this device";
    if (list.children[i] !== r.li) list.insertBefore(r.li, list.children[i] ?? null);
  });
  const toggle = el<HTMLButtonElement>("show-hidden");
  toggle.hidden = s.hiddenCount === 0;
  toggle.textContent = s.showHidden ? "Hide hidden devices" : `Show ${s.hiddenCount} hidden`;
  for (const [id, r] of deviceRows) {
    if (!seen.has(id)) {
      r.li.remove();
      deviceRows.delete(id);
    }
  }
}

function countBits(n: number): number {
  let c = 0;
  for (let v = n >>> 0; v; v >>>= 1) c += v & 1;
  return c;
}

function renderVisual(d: DeviceView): void {
  const box = el("device-visual");
  const draw: ((c: HTMLElement, v: DeviceView) => void) | undefined = {
    gamepad: (c: HTMLElement, v: DeviceView) => renderGamepad(c, v, padStyle(v.info)),
    mouse: renderMouse,
    wheel: (c: HTMLElement, v: DeviceView) => renderWheel(c, v),
    joystick: renderJoystick,
  }[d.info.kind as "gamepad" | "mouse" | "wheel" | "joystick"];
  box.hidden = !draw;
  if (draw) draw(box, d);
}

function renderDevicePanel(d: DeviceView): void {
  renderVisual(d);
  const stats = el("mouse-stats");
  stats.hidden = d.info.kind !== "mouse";
  if (d.info.kind === "mouse") {
    stats.innerHTML = "";
    for (const [label, value] of [["Moved X", d.motion[0]], ["Moved Y", d.motion[1]], ["Scroll ↕", d.scroll[0]], ["Scroll ↔", d.scroll[1]]] as const) {
      const span = document.createElement("span");
      const b = document.createElement("b");
      b.textContent = String(value);
      span.append(`${label} `, b);
      stats.append(span);
    }
  }
  const buttons = el("buttons");
  const names = Object.keys(d.buttons);
  buttons.replaceChildren(...names.map((n) => {
    const st = d.buttons[n];
    const chip = document.createElement("div");
    chip.className = "btn-chip";
    // Analog buttons (triggers) show how much of their travel has been covered so far.
    const travel = st?.travel;
    const pct = travel ? Math.round((countBits(travel.coverage >>> 0) / AXIS_BINS) * 100) : null;
    chip.textContent = pct !== null && !st?.tested ? `${n} ${pct}%` : n;
    chip.classList.toggle("pressed", st?.pressed === true);
    chip.classList.toggle("tested", st?.tested === true);
    return chip;
  }));
  if (names.length === 0) buttons.textContent = "Press a button to list it.";
  const axes = el("axes");
  const axisNames = Object.keys(d.axes);
  el("axes-title").hidden = axisNames.length === 0 && d.info.kind === "mouse";
  axes.replaceChildren(...axisNames.map((n) => {
    const a = d.axes[n];
    const wrap = document.createElement("div");
    wrap.className = "axis";
    if (!a) return wrap;
    // Map −1…1 (bipolar) or 0…1 onto 0…100 % of the track.
    const pos = (v: number): number => (a.bipolar ? (v + 1) / 2 : Math.max(v, 0)) * 100;
    wrap.classList.toggle("tested", axisTested(a));
    const reached = countBits(a.coverage >>> 0);
    const label = document.createElement("div");
    label.className = "name";
    label.textContent = `${n}  ${a.value.toFixed(2)}  ·  ${Math.round((reached / AXIS_BINS) * 100)}% covered`;
    const track = document.createElement("div");
    track.className = "track";
    // One segment per coverage bin, lit once reached; a gap is a part never reached.
    for (let i = 0; i < AXIS_BINS; i++) {
      if (!((a.coverage >>> i) & 1)) continue;
      const seg = document.createElement("div");
      seg.className = "seen";
      seg.style.left = `${(i / AXIS_BINS) * 100}%`;
      seg.style.width = `${100 / AXIS_BINS}%`;
      track.append(seg);
    }
    const val = document.createElement("div");
    val.className = "val";
    val.style.left = `${pos(a.value)}%`;
    track.append(val);
    wrap.append(label, track);
    return wrap;
  }));
  if (axisNames.length === 0 && d.info.kind !== "mouse") axes.textContent = "Move a stick, trigger or pedal to list it.";
}

// ---- "All combined": every device's inputs in one grid ----

function chip(text: string, pressed: boolean, tested: boolean): HTMLDivElement {
  const c = document.createElement("div");
  c.className = "btn-chip";
  c.textContent = text;
  c.classList.toggle("pressed", pressed);
  c.classList.toggle("tested", tested);
  return c;
}

function miniAxis(name: string, a: AxisState): HTMLDivElement {
  const wrap = document.createElement("div");
  wrap.className = "axis mini";
  wrap.classList.toggle("tested", axisTested(a));
  const label = document.createElement("div");
  label.className = "name";
  label.textContent = name;
  const track = document.createElement("div");
  track.className = "track";
  for (let i = 0; i < AXIS_BINS; i++) {
    if (!((a.coverage >>> i) & 1)) continue;
    const seg = document.createElement("div");
    seg.className = "seen";
    seg.style.left = `${(i / AXIS_BINS) * 100}%`;
    seg.style.width = `${100 / AXIS_BINS}%`;
    track.append(seg);
  }
  const val = document.createElement("div");
  val.className = "val";
  val.style.left = `${(a.bipolar ? (a.value + 1) / 2 : Math.max(a.value, 0)) * 100}%`;
  track.append(val);
  wrap.append(label, track);
  return wrap;
}

function card(title: string, done: number, total: number, body: HTMLElement[]): HTMLElement {
  const c = document.createElement("section");
  c.className = "combined-card";
  const h = document.createElement("h3");
  h.textContent = `${title}  ${done}/${total}`;
  h.classList.toggle("done", total > 0 && done === total);
  c.append(h, ...body);
  return c;
}

function renderCombined(s: Snapshot): void {
  const cards: HTMLElement[] = [];
  // The keyboard's keys (presses are not attributed to a specific keyboard).
  const keys = document.createElement("div");
  keys.className = "buttons";
  keys.append(...s.keys.filter((k) => k.testable).map((k) => chip(legend(k.name), k.held, k.tested)));
  const keyDone = s.keys.filter((k) => k.testable && k.tested).length;
  cards.push(card(`${KIND_ICON.keyboard} Keyboard`, keyDone, s.keys.filter((k) => k.testable).length, [keys]));
  for (const d of s.devices) {
    if (d.info.kind === "keyboard" || d.info.backend === "combined" || d.hidden) continue;
    const buttons = document.createElement("div");
    buttons.className = "buttons";
    buttons.append(...Object.entries(d.buttons).map(([n, b]) => chip(n, b.pressed, b.tested)));
    const axes = document.createElement("div");
    axes.className = "axes mini";
    axes.append(...Object.entries(d.axes).map(([n, a]) => miniAxis(n, a)));
    cards.push(card(`${KIND_ICON[d.info.kind]} ${d.info.name}`, d.done, d.total, [buttons, axes]));
  }
  el("combined-grid").replaceChildren(...cards);
}

// ---- minesweeper easter egg ----

function renderGame(g: GameView | null): void {
  const status = el("game-status");
  status.hidden = g === null;
  document.body.classList.toggle("playing-game", g !== null);
  if (!g) return;
  status.dataset["state"] = g.state;
  if (g.field === null) {
    status.textContent =
      "💣 Minesweeper   ·   press any key on the main block or the number pad to pick your field   ·   keyboard locked   ·   Esc: quit";
    return;
  }
  const face = g.state === "won" ? "😎 You win!" : g.state === "lost" ? "💥 Boom!" : "💣 Minesweeper";
  const field = g.field === "numpad" ? "number pad" : "main block";
  const end = g.state === "playing" ? "" : "   ·   Enter: new game";
  status.textContent =
    `${face}   ·   ${field}   ·   mines left ${g.minesLeft}   ·   ${g.seconds}s   ·   key: reveal   ·   Shift+key: flag${end}   ·   Esc: quit`;
}

el("app-title").addEventListener("click", () => {
  if (current?.phase === "setup") invoke("toggle_game").catch(console.error);
});

// ---- guided run ----

function renderRun(s: Snapshot, selected: DeviceView | undefined): void {
  const run = s.run;
  el("test-title").textContent = selected ? `${KIND_ICON[selected.info.kind]} ${selected.info.name}` : "Test";
  el("run-step").textContent = run && !run.finished ? `Device ${run.index + 1} of ${run.count}` : "";
  el("skip").hidden = !run || run.finished || run.index + 1 > run.count;
  const summary = el("run-summary");
  summary.hidden = !run || !run.finished || run.results.length === 0;
  if (run?.finished) {
    el("run-results").replaceChildren(...run.results.map((r) => {
      const li = document.createElement("li");
      const ok = !r.skipped && r.total > 0 && r.done === r.total;
      li.className = ok ? "ok" : r.skipped ? "skipped" : "partial";
      const status = ok ? "✓ all tested" : r.skipped ? `skipped (${r.done}/${r.total})` : `${r.done}/${r.total}`;
      li.textContent = `${KIND_ICON[r.kind]} ${r.name} — ${status}`;
      return li;
    }));
  }
}

// ---- status ----

function statusText(s: Snapshot): string {
  const d = s.device;
  const device =
    d.state === "connected" ? `OpenRGB: ${d.name} (${d.leds} LEDs)`
    : d.state === "connecting" ? "OpenRGB: connecting…"
    : d.state === "error" ? `OpenRGB error: ${d.message}`
    : "OpenRGB: off";
  const input = s.inputBackend === "webview"
    ? `Input: this window only${s.inputError ? ` (${s.inputError})` : ""}`
    : `Input: ${s.inputBackend}`;
  return `${device} · ${input} · Layout: ${s.layout}`;
}

function hintText(s: Snapshot): string {
  const exit: string[] = [];
  const e = s.settings["exit"] as { ctrlQ: boolean; altF4: boolean };
  exit.push("Alt + E");
  if (e.ctrlQ) exit.push("Ctrl + Q");
  if (e.altF4) exit.push("Alt + F4");
  return `Skip: Alt + S   ·   Reset: Alt + R   ·   End: ${exit.join(" / ")}`;
}

// ---- settings form (field names are dotted paths into the settings object) ----

function getPath(obj: Record<string, unknown>, path: string): unknown {
  return path.split(".").reduce<unknown>(
    (o, k) => (o && typeof o === "object" ? (o as Record<string, unknown>)[k] : undefined), obj);
}

function setPath(obj: Record<string, unknown>, path: string, value: unknown): void {
  const parts = path.split(".");
  const last = parts.pop();
  if (last === undefined) return;
  let o = obj;
  for (const p of parts) {
    const next = o[p];
    if (!next || typeof next !== "object") o[p] = {};
    o = o[p] as Record<string, unknown>;
  }
  o[last] = value;
}

function fields(): (HTMLInputElement | HTMLSelectElement)[] {
  return Array.from(form.querySelectorAll<HTMLInputElement | HTMLSelectElement>("[name]"));
}

function fillForm(settings: Record<string, unknown>): void {
  for (const f of fields()) {
    const v = getPath(settings, f.name);
    if (f instanceof HTMLInputElement && f.type === "checkbox") f.checked = v === true;
    else f.value = v === null || v === undefined ? "" : String(v);
  }
}

function readForm(base: Record<string, unknown>): Record<string, unknown> {
  const out = structuredClone(base);
  for (const f of fields()) {
    let v: unknown = f.value;
    if (f instanceof HTMLInputElement && f.type === "checkbox") v = f.checked;
    else if (f instanceof HTMLInputElement && f.type === "number") v = Number(f.value);
    else if (f.name === "lighting.device") v = f.value.trim() === "" ? null : f.value;
    setPath(out, f.name, v);
  }
  return out;
}

form.addEventListener("input", () => { formDirty = true; });
form.addEventListener("submit", (ev) => {
  ev.preventDefault();
  if (!current) return;
  const msg = el<HTMLSpanElement>("save-msg");
  invoke<Snapshot>("save_settings", { settings: readForm(current.settings) })
    .then((snap) => {
      // Re-fill from what was actually stored (values may have been clamped or forced).
      formDirty = false;
      render(snap);
      msg.textContent = "Saved.";
    })
    .catch((e: unknown) => { msg.textContent = String(e); });
});

// ---- render ----

function render(s: Snapshot): void {
  current = s;
  document.body.dataset["phase"] = s.phase;
  el("status").textContent = statusText(s);
  el("hint").textContent = hintText(s);
  const selected = s.devices.find((d) => d.info.id === s.selected);
  const isCombined = selected?.info.backend === "combined";
  const isKeyboard = s.selectedKind === "keyboard" && !isCombined;
  const icon = isCombined ? "▦" : selected ? KIND_ICON[selected.info.kind] : "";
  el("device-title").textContent = selected ? `${icon} ${selected.info.name}` : "";
  el("progress").textContent = `${s.done} / ${s.total} ${isKeyboard ? "keys" : isCombined ? "inputs" : "controls"} tested`;
  // The minesweeper easter egg takes over the keyboard view, whatever is selected.
  const game = s.game !== null;
  el("keyboard-view").hidden = !isKeyboard && !game;
  el("device-view").hidden = isKeyboard || isCombined || game;
  el("combined-view").hidden = !isCombined || game;
  renderGame(s.game);
  renderDeviceList(s);
  renderRun(s, selected);
  if (isCombined) renderCombined(s);
  else if (selected && !isKeyboard) renderDevicePanel(selected);
  el("complete").hidden = !s.complete;
  const unmapped = el("unmapped");
  unmapped.hidden = s.unmapped.length === 0;
  unmapped.textContent = `Device LEDs not on the layout: ${s.unmapped.join(", ")}`;
  if (!formDirty) fillForm(s.settings);
  renderBoard(s.keys, game);
}

// ---- key capture fallback (only used when no OS hook is active) ----

function onKey(ev: KeyboardEvent, down: boolean): void {
  if (!current) return;
  if (current.phase === "testing") ev.preventDefault();
  // With the OS hook active, window events only matter during a test (as a safety net).
  if (current.inputBackend !== "webview" && current.phase !== "testing") return;
  if (ev.target instanceof HTMLInputElement || ev.target instanceof HTMLSelectElement) return;
  invoke("web_key", { code: ev.code, down }).catch(console.error);
}
window.addEventListener("keydown", (ev) => onKey(ev, true));
window.addEventListener("keyup", (ev) => onKey(ev, false));
window.addEventListener("contextmenu", (ev) => { if (current?.phase === "testing") ev.preventDefault(); });

for (const [id, cmd] of [["start", "start_test"], ["stop", "stop_test"], ["reset", "reset_test"], ["reconnect", "reload"], ["reset-all", "reset_all"], ["skip", "skip_device"]] as const) {
  el(id).addEventListener("click", () => { invoke(cmd).catch(console.error); });
}

// ---- settings dialog ----

const settingsDialog = el<HTMLDialogElement>("settings-dialog");
el("open-settings").addEventListener("click", () => {
  // Show the stored values, not half-edited ones from a previous opening.
  formDirty = false;
  if (current) fillForm(current.settings);
  el("save-msg").textContent = "";
  settingsDialog.showModal();
});
el("settings-close").addEventListener("click", () => settingsDialog.close());
// A click on the backdrop closes it. Backdrop clicks also target the dialog element, as do
// clicks on its padding, so compare the position with the dialog's box.
settingsDialog.addEventListener("click", (ev) => {
  if (ev.target !== settingsDialog) return;
  const r = settingsDialog.getBoundingClientRect();
  const inside = ev.clientX >= r.left && ev.clientX <= r.right && ev.clientY >= r.top && ev.clientY <= r.bottom;
  if (!inside) settingsDialog.close();
});

el("show-hidden").addEventListener("click", () => {
  invoke("show_hidden", { show: !(current?.showHidden ?? false) }).catch(console.error);
});

void tauri.event.listen<Snapshot>("snapshot", (e) => render(e.payload));
invoke<Snapshot>("snapshot").then(render).catch(console.error);
