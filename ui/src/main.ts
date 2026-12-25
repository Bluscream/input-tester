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

interface GameView { state: "playing" | "won" | "lost"; minesLeft: number; field: "main" | "numpad" | "full" | null; seconds: number; paused: boolean }

type DeviceStatus =
  | { state: "disabled" }
  | { state: "connecting" }
  | { state: "connected"; name: string; leds: number }
  | { state: "error"; message: string; unreachable: boolean }
  | { state: "notResponding"; message: string }
  | { state: "unsupported"; name: string; message: string };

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
  locked: boolean;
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

/** Fire-and-forget backend command; failures are logged with the command's name. */
function call(cmd: string, args?: Record<string, unknown>): void {
  invoke(cmd, args).catch((e: unknown) => { console.error(`${cmd} failed:`, e); });
}

function el<T extends HTMLElement>(id: string): T {
  const node = document.getElementById(id);
  if (!node) throw new Error(`missing #${id}`);
  return node as T;
}

function make<K extends keyof HTMLElementTagNameMap>(tag: K, cls = "", text = ""): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text) node.textContent = text;
  return node;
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
    const node = make("div", "key");
    // The volume knob: its click is play/pause, flanked by volume down/up.
    if (k.code === "MediaPlayPause") node.classList.add("knob");
    const [x, y, w, h] = k.rect;
    node.style.left = `${(x / width) * 100}%`;
    node.style.top = `${(y / height) * 100}%`;
    node.style.width = `${(w / width) * 100}%`;
    node.style.height = `${(h / height) * 100}%`;
    node.title = `${k.name} (${k.code})${k.led === null ? "" : ` · LED ${k.led}`}`;
    node.append(make("span", "", legend(k.name)));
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

// ---- helpers ----

const KIND_ICON: Record<DeviceKind, string> = {
  keyboard: "⌨", mouse: "🖱", gamepad: "🎮", wheel: "🛞", joystick: "🕹", other: "◻",
};

function hex4(n: number | null): string {
  return n === null ? "????" : n.toString(16).toUpperCase().padStart(4, "0");
}

function countBits(n: number): number {
  let c = 0;
  for (let v = n >>> 0; v; v >>>= 1) c += v & 1;
  return c;
}

/** Keyboard key progress: presses are not attributed to a keyboard, so all share one board. */
function keyProgress(s: Snapshot): [number, number] {
  const testable = s.keys.filter((k) => k.testable);
  return [testable.filter((k) => k.tested).length, testable.length];
}

// ---- device list (sidebar): scrolls to and highlights a card ----

interface DeviceRow {
  li: HTMLLIElement; button: HTMLButtonElement; hide: HTMLButtonElement;
  icon: HTMLSpanElement; name: HTMLSpanElement; prog: HTMLSpanElement; sub: HTMLSpanElement;
}
const deviceRows = new Map<string, DeviceRow>();

/** The card that shows a device: all keyboards share the keyboard card. */
function cardFor(id: string, kind: DeviceKind): HTMLElement | undefined {
  return kind === "keyboard" ? el("kb-card") : deviceCards.get(id)?.root;
}

function deviceRow(id: string): DeviceRow {
  const existing = deviceRows.get(id);
  if (existing) return existing;
  const li = make("li");
  const button = make("button", "dev-select");
  button.type = "button";
  const hide = make("button", "dev-hide");
  hide.type = "button";
  const row = { li, button, hide, icon: make("span", "dev-icon"), name: make("span", "dev-name"), prog: make("span", "dev-progress"), sub: make("span", "dev-sub") };
  button.append(row.icon, row.name, row.prog, row.sub);
  button.addEventListener("click", () => {
    call("select_device", { id });
    const d = current?.devices.find((v) => v.info.id === id);
    if (d) cardFor(id, d.info.kind)?.scrollIntoView({ behavior: "smooth", block: "nearest" });
  });
  hide.addEventListener("click", () => {
    call("set_device_hidden", { id, hidden: !li.classList.contains("is-hidden") });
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
  const [kd, kt] = keyProgress(s);
  s.devices.forEach((d, i) => {
    seen.add(d.info.id);
    const r = deviceRow(d.info.id);
    r.button.setAttribute("aria-current", String(d.info.id === s.selected));
    r.button.title = `${d.info.name}\n${d.info.backend} · ${hex4(d.info.vendorId)}:${hex4(d.info.productId)}`;
    r.icon.textContent = KIND_ICON[d.info.kind];
    r.name.textContent = d.info.name;
    r.prog.textContent = d.info.kind === "keyboard" ? `${kd}/${kt}` : `${d.done}/${d.total}`;
    r.sub.textContent = `${d.info.kind} · ${d.info.backend}`;
    r.li.classList.toggle("is-hidden", d.hidden);
    // The stand-in keyboard is not a real device; it cannot be hidden.
    r.hide.hidden = d.info.backend === "hook";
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

// ---- device cards (mice, controllers, wheels, joysticks) ----

interface DeviceCard {
  root: HTMLElement; title: HTMLSpanElement; prog: HTMLSpanElement;
  visual: HTMLDivElement; stats: HTMLDivElement; buttons: HTMLDivElement; axesTitle: HTMLHeadingElement; axes: HTMLDivElement;
}
const deviceCards = new Map<string, DeviceCard>();

function deviceCard(id: string): DeviceCard {
  const existing = deviceCards.get(id);
  if (existing) return existing;
  const root = make("article", "card");
  const head = make("header", "card-head");
  const card: DeviceCard = {
    root,
    title: make("span", "card-title"),
    prog: make("span", "card-prog"),
    visual: make("div", "device-visual"),
    stats: make("div", "stats"),
    buttons: make("div", "buttons"),
    axesTitle: make("h3", "", "Axes"),
    axes: make("div", "axes"),
  };
  head.append(card.title, card.prog);
  // Clicking a card selects that device (where a Full Test starts).
  root.addEventListener("click", () => { call("select_device", { id }); });
  root.append(head, card.visual, card.stats, make("h3", "", "Buttons"), card.buttons, card.axesTitle, card.axes);
  deviceCards.set(id, card);
  return card;
}

const DRAW: Partial<Record<DeviceKind, (c: HTMLElement, v: DeviceView) => void>> = {
  gamepad: (c, v) => renderGamepad(c, v, padStyle(v.info)),
  mouse: renderMouse,
  wheel: (c, v) => renderWheel(c, v),
  joystick: renderJoystick,
};

function axisRow(name: string, a: AxisState): HTMLElement {
  const wrap = make("div", "axis");
  wrap.classList.toggle("tested", axisTested(a));
  const pct = Math.round((countBits(a.coverage >>> 0) / AXIS_BINS) * 100);
  wrap.append(make("div", "name", `${name}  ${a.value.toFixed(2)}  ·  ${pct}% covered`));
  const track = make("div", "track");
  // One segment per coverage bin, lit once reached; a gap is a part never reached.
  for (let i = 0; i < AXIS_BINS; i++) {
    if (!((a.coverage >>> i) & 1)) continue;
    const seg = make("div", "seen");
    seg.style.left = `${(i / AXIS_BINS) * 100}%`;
    seg.style.width = `${100 / AXIS_BINS}%`;
    track.append(seg);
  }
  const val = make("div", "val");
  val.style.left = `${(a.bipolar ? (a.value + 1) / 2 : Math.max(a.value, 0)) * 100}%`;
  track.append(val);
  wrap.append(track);
  return wrap;
}

function renderDeviceCard(card: DeviceCard, d: DeviceView): void {
  card.title.textContent = `${KIND_ICON[d.info.kind]} ${d.info.name}`;
  card.prog.textContent = `${d.done} / ${d.total}`;
  card.root.classList.toggle("done", d.total > 0 && d.done === d.total);
  card.root.dataset["kind"] = d.info.kind;
  const draw = DRAW[d.info.kind];
  card.visual.hidden = !draw;
  if (draw) draw(card.visual, d);
  card.stats.hidden = d.info.kind !== "mouse";
  if (d.info.kind === "mouse") {
    card.stats.replaceChildren(...([["Moved X", d.motion[0]], ["Moved Y", d.motion[1]], ["Scroll ↕", d.scroll[0]], ["Scroll ↔", d.scroll[1]]] as const)
      .map(([label, value]) => {
        const span = make("span", "", `${label} `);
        span.append(make("b", "", String(value)));
        return span;
      }));
  }
  const names = Object.keys(d.buttons);
  card.buttons.replaceChildren(...names.map((n) => {
    const st = d.buttons[n];
    // Analog buttons (triggers) show how much of their travel has been covered so far.
    const travel = st?.travel;
    const pct = travel ? Math.round((countBits(travel.coverage >>> 0) / AXIS_BINS) * 100) : null;
    const chip = make("div", "btn-chip", pct !== null && !st?.tested ? `${n} ${pct}%` : n);
    chip.classList.toggle("pressed", st?.pressed === true);
    chip.classList.toggle("tested", st?.tested === true);
    return chip;
  }));
  if (names.length === 0) card.buttons.textContent = "Press a button to list it.";
  const axes = Object.entries(d.axes);
  card.axesTitle.hidden = axes.length === 0 && d.info.kind === "mouse";
  card.axes.replaceChildren(...axes.map(([n, a]) => axisRow(n, a)));
  if (axes.length === 0 && d.info.kind !== "mouse") card.axes.textContent = "Move a stick, trigger or pedal to list it.";
}

/// Keeps one card per visible non-keyboard device, in list order, after the keyboard card.
function renderCards(s: Snapshot): void {
  const grid = el("cards");
  const kb = el("kb-card");
  const keyboards = s.devices.filter((d) => d.info.kind === "keyboard" && !d.hidden);
  const [kd, kt] = keyProgress(s);
  el("kb-title").textContent = `⌨ ${keyboards.map((d) => d.info.name).join(" · ") || "Keyboard"}`;
  el("kb-prog").textContent = `${kd} / ${kt} keys`;
  kb.classList.toggle("done", kt > 0 && kd === kt);
  kb.classList.toggle("selected", s.selectedKind === "keyboard");
  const others = s.devices.filter((d) => d.info.kind !== "keyboard" && !d.hidden);
  const seen = new Set<string>();
  others.forEach((d, i) => {
    seen.add(d.info.id);
    const card = deviceCard(d.info.id);
    renderDeviceCard(card, d);
    card.root.classList.toggle("selected", d.info.id === s.selected);
    // Position i + 1: the keyboard card comes first.
    if (grid.children[i + 1] !== card.root) grid.insertBefore(card.root, grid.children[i + 1] ?? null);
  });
  for (const [id, card] of deviceCards) {
    if (!seen.has(id)) {
      card.root.remove();
      deviceCards.delete(id);
    }
  }
  // During a Full Test only the device under test is shown.
  const testing = s.phase === "testing";
  kb.classList.toggle("current", testing && s.selectedKind === "keyboard");
  for (const [id, card] of deviceCards) card.root.classList.toggle("current", testing && id === s.selected);
  // Overall progress across everything shown.
  const done = kd + others.reduce((n, d) => n + d.done, 0);
  const total = kt + others.reduce((n, d) => n + d.total, 0);
  el("overall").textContent = `${done}/${total}`;
}

// ---- OpenRGB missing / not running ----

interface SetupView {
  /** Its SDK server answers now (it came up during the backoff): just wait for the retry. */
  running: boolean;
  installed: boolean;
  plans: { manager: string; command: string; needsReboot: boolean }[];
  url: string | null;
}

/** The banner was already offered for the current outage (shown, cancelled or acted on);
 *  reset only once OpenRGB is connected or lighting is switched off, so backoff retries
 *  (connecting → error → connecting …) do not bring it back every few seconds. */
let setupOffered = false;
let setupBusy = false;

function banner(text: string, buttons: HTMLButtonElement[]): void {
  el("orgb-setup").hidden = false;
  el("orgb-text").textContent = text;
  el("orgb-actions").replaceChildren(...buttons);
}

function action(label: string, onClick: () => void, cmd = "", primary = false): HTMLButtonElement {
  const b = make("button", primary ? "primary" : "", label);
  b.type = "button";
  if (cmd) b.append(make("span", "cmd", cmd));
  b.addEventListener("click", onClick);
  return b;
}

function hideSetup(): void {
  el("orgb-setup").hidden = true;
}

/** Runs a long backend step with the buttons replaced by a progress line. */
function busy(text: string, step: Promise<string | null>): void {
  setupBusy = true;
  banner(text, []);
  step
    .then((msg) => {
      setupBusy = false;
      if (msg) banner(msg, [action("OK", hideSetup)]);
      else hideSetup();
    })
    .catch((e: unknown) => {
      setupBusy = false;
      banner(`Failed: ${String(e)}`, [action("Back", () => { setupOffered = false; if (current) renderSetup(current); }), action("Close", hideSetup)]);
    });
}

/** Shows the exact install command and runs `go` only on confirmation. */
const installDialog = el<HTMLDialogElement>("install-dialog");
let installGo: (() => void) | null = null;
el("install-cancel").addEventListener("click", () => { installDialog.close(); });
el("install-go").addEventListener("click", () => {
  installDialog.close();
  installGo?.();
});
installDialog.addEventListener("close", () => { installGo = null; });

function confirmInstall(p: SetupView["plans"][number], go: () => void): void {
  el("install-title").textContent = `Install OpenRGB with ${p.manager}?`;
  el("install-cmd").textContent = p.command;
  el("install-note").textContent = p.needsReboot
    ? "Needs a reboot before OpenRGB can be used."
    : "A permission prompt may appear.";
  installGo = go;
  installDialog.showModal();
}

function showSetup(v: SetupView): void {
  const cancel = action("Cancel", hideSetup);
  const download = v.url ? [action("Download page", () => { call("openrgb_download"); })] : [];
  if (v.running) {
    hideSetup();
    return;
  }
  if (v.installed) {
    banner("OpenRGB is installed but not reachable. Start it with its SDK server?", [
      action("Start OpenRGB", () => busy("Starting OpenRGB…", invoke<null>("openrgb_start")), "", true),
      cancel,
    ]);
    return;
  }
  const installs = v.plans.map((p, i) => {
    const b = action(`Install with ${p.manager}${p.needsReboot ? " (needs reboot)" : ""}`, () => {
      confirmInstall(p, () => {
        busy(`Installing OpenRGB with ${p.manager}… a permission prompt may appear.`, invoke<string>("openrgb_install", { index: i }));
      });
    }, "", i === 0);
    b.title = p.command;
    return b;
  });
  banner(
    installs.length ? "OpenRGB is not installed. Per-key lighting needs it." : "OpenRGB is not installed, and no supported package manager was found.",
    [...installs, ...download, cancel],
  );
}

/** Offers to install or start OpenRGB when the connection fails. */
function renderSetup(s: Snapshot): void {
  if (setupBusy) return;
  // A server that answered (even about a device it cannot drive) is installed and running.
  // A stuck server ("not responding") is there too: no install or start offer for it.
  const answered = s.device.state === "connected" || s.device.state === "unsupported"
    || s.device.state === "notResponding";
  if (answered || s.device.state === "disabled") {
    if (answered) hideSetup();
    setupOffered = false;
    return;
  }
  // Only "nothing answered" means OpenRGB may be missing or stopped; other errors (a
  // dropped connection mid-session) are retried automatically by the backend.
  if (s.device.state !== "error" || !s.device.unreachable || setupOffered) return;
  setupOffered = true;
  invoke<SetupView>("openrgb_setup").then(showSetup).catch(console.error);
}

// ---- minesweeper easter egg ----

/** Built once: snapshots arrive many times a second, and replacing a button between press
 *  and release swallows the click. */
const gameText = make("div", "gs-info");
interface Hint { kind: "safe" | "mine" | "guess"; code: string }

/** The last hint's message, shown in the bar while its key blinks. */
let hintNote: { text: string; until: number } | null = null;

function askHint(): void {
  invoke<Hint | null>("game_hint")
    .then((h) => {
      if (!h) return;
      const k = current?.keys.find((key) => key.code === h.code);
      const name = k ? legend(k.name) : h.code;
      const text = {
        safe: `💡 ${name} is safe: open it`,
        mine: `💡 ${name} is a mine: flag it`,
        guess: `💡 No certain move. ${name} is the best guess`,
      }[h.kind];
      hintNote = { text, until: Date.now() + 3000 };
      if (current) render(current);
    })
    .catch((e: unknown) => { console.error("game_hint failed:", e); });
}

const gameButtons = {
  hint: action("💡 Hint", askHint),
  pause: action("⏸ Pause", () => { call("toggle_pause"); }),
  restart: action("New game", () => { call("restart_game"); }),
  quit: action("Quit", () => { call("toggle_game"); }),
};
const gameActions = make("div", "gs-actions");
gameActions.append(...Object.values(gameButtons));
el("game-status").append(gameText, gameActions);

/** Inline pieces of the game bar: plain text, a key cap, a stat chip, or a dim hint. */
type Piece = string | { key: string } | { chip: string } | { hint: (string | { key: string })[] };

function piece(p: Piece): Node {
  if (typeof p === "string") return document.createTextNode(p);
  if ("key" in p) return make("kbd", "", p.key);
  if ("chip" in p) return make("span", "gs-chip", p.chip);
  const hint = make("span", "gs-hint");
  hint.append(...p.hint.map(piece));
  return hint;
}

function gameLine(...pieces: Piece[]): void {
  gameText.replaceChildren(...pieces.map(piece));
}

/** The 💣 emoji as PNG bytes, drawn with the webview's colour-emoji font. */
function bombPng(): Promise<number[]> {
  const size = 64;
  const canvas = make("canvas");
  canvas.width = size;
  canvas.height = size;
  const ctx = canvas.getContext("2d");
  if (!ctx) return Promise.reject(new Error("no 2d canvas"));
  ctx.font = `${size * 0.8}px "Segoe UI Emoji", "Noto Color Emoji", "Apple Color Emoji", sans-serif`;
  ctx.textAlign = "center";
  ctx.textBaseline = "middle";
  ctx.fillText("💣", size / 2, size / 2 + size * 0.05);
  return new Promise((resolve, reject) => {
    canvas.toBlob((blob) => {
      if (!blob) { reject(new Error("canvas export failed")); return; }
      blob.arrayBuffer().then((b) => resolve(Array.from(new Uint8Array(b))), reject);
    }, "image/png");
  });
}

/** Whether the window currently wears the KeySweeper look (only switch on changes). */
let sweeperLook = false;

function renderSweeperLook(on: boolean): void {
  if (on === sweeperLook) return;
  sweeperLook = on;
  el("app-name").textContent = on ? "KeySweeper" : "Input Tester";
  document.title = on ? "KeySweeper" : "Input Tester";
  // The bomb is text, not an image: the CSP only allows images from the app itself.
  el("app-logo").hidden = on;
  el("app-bomb").hidden = !on;
  const icon = on ? bombPng() : Promise.resolve(null);
  icon.then((png) => invoke("set_game_window", { icon: png })).catch(console.error);
}

function renderGame(g: GameView | null): void {
  renderSweeperLook(g !== null);
  const status = el("game-status");
  status.hidden = g === null;
  document.body.classList.toggle("playing-game", g !== null);
  if (!g) return;
  status.dataset["state"] = g.state;
  // New game and Quit are buttons in every mode (the key shortcuts are extras; the whole
  // keyboard has none, since all its keys are cells).
  gameButtons.restart.hidden = g.field === null;
  // Only a running game pauses; the label flips to Resume while paused.
  gameButtons.pause.hidden = g.field === null || (g.state !== "playing" && !g.paused);
  gameButtons.pause.textContent = g.paused ? "▶ Resume" : "⏸ Pause";
  gameButtons.hint.hidden = g.field === null || g.paused || g.state !== "playing";
  if (g.paused) {
    gameLine("⏸ Paused", { chip: `⏱ ${g.seconds}s` }, { hint: ["keys go to other apps; the field is kept"] });
    return;
  }
  if (g.field === null) {
    gameLine(
      "Press a key to pick the field:",
      { chip: "main block" },
      { chip: "number pad" },
      { chip: "Ins – PgDn → whole keyboard" },
      { hint: [{ key: "Esc" }, " quit"] },
    );
    return;
  }
  const field = { main: "Main block", numpad: "Number pad", full: "Whole keyboard" }[g.field];
  const title = g.state === "won" ? "😎 You win!" : g.state === "lost" ? "💥 Boom!" : field;
  const hint: (string | { key: string })[] = g.state === "playing"
    ? ["key reveals · ", { key: "Shift" }, " + key flags"]
    : [{ key: "Enter" }, " new game"];
  if (g.field !== "full") hint.push(" · ", { key: "Esc" }, " quit");
  // A fresh hint replaces the controls reminder while its key blinks.
  const note = hintNote && Date.now() < hintNote.until && g.state === "playing" ? hintNote.text : null;
  gameLine(title, { chip: `💣 ${g.minesLeft}` }, { chip: `⏱ ${g.seconds}s` }, note ? { chip: note } : { hint });
}

el("app-title").addEventListener("click", () => {
  if (current?.phase === "setup") call("toggle_game");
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
      const ok = !r.skipped && r.total > 0 && r.done === r.total;
      const status = ok ? "✓ all tested" : r.skipped ? `skipped (${r.done}/${r.total})` : `${r.done}/${r.total}`;
      return make("li", ok ? "ok" : r.skipped ? "skipped" : "partial", `${KIND_ICON[r.kind]} ${r.name} — ${status}`);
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
    : d.state === "unsupported" ? `OpenRGB: ${d.message}`
    : d.state === "notResponding" ? `OpenRGB: ${d.message}`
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
  renderGame(s.game);
  el("lock").setAttribute("aria-pressed", String(s.locked));
  renderSetup(s);
  renderDeviceList(s);
  renderCards(s);
  renderRun(s, selected);
  const unmapped = el("unmapped");
  unmapped.hidden = s.unmapped.length === 0;
  unmapped.textContent = `Device LEDs not on the layout: ${s.unmapped.join(", ")}`;
  if (!formDirty) fillForm(s.settings);
  renderBoard(s.keys, s.game !== null);
}

// ---- key capture fallback (only used when no OS hook is active) ----

function onKey(ev: KeyboardEvent, down: boolean): void {
  if (!current) return;
  if (current.phase === "testing") ev.preventDefault();
  // With the OS hook active, window events only matter during a test (as a safety net).
  if (current.inputBackend !== "webview" && current.phase !== "testing") return;
  if (ev.target instanceof HTMLInputElement || ev.target instanceof HTMLSelectElement) return;
  call("web_key", { code: ev.code, down });
}
window.addEventListener("keydown", (ev) => onKey(ev, true));
window.addEventListener("keyup", (ev) => onKey(ev, false));
window.addEventListener("contextmenu", (ev) => { if (current?.phase === "testing") ev.preventDefault(); });

for (const [id, cmd] of [["lock", "toggle_lock"], ["start", "start_test"], ["stop", "stop_test"], ["reset", "reset_test"], ["reconnect", "reload"], ["reset-all", "reset_all"], ["skip", "skip_device"]] as const) {
  el(id).addEventListener("click", () => { call(cmd); });
}

// The keyboard card selects the keyboard (first keyboard in the list).
el("kb-card").addEventListener("click", () => {
  const kb = current?.devices.find((d) => d.info.kind === "keyboard" && !d.hidden);
  if (kb) call("select_device", { id: kb.info.id });
});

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
  call("show_hidden", { show: !(current?.showHidden ?? false) });
});

void tauri.event.listen<Snapshot>("snapshot", (e) => render(e.payload));
invoke<Snapshot>("snapshot").then(render).catch(console.error);
