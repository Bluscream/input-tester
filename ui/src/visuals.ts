// Device drawings: an Xbox-layout gamepad, a racing wheel with pedals, and a flight stick.
// Each drawing is built once per container and then only updated (snapshots arrive at ~60 Hz).

export interface ButtonState { pressed: boolean; value: number; tested: boolean }
export interface AxisState { value: number; minSeen: number; maxSeen: number; bipolar: boolean; coverage: number }

/** Segments an axis range is split into (must match `AXIS_BINS` in the core crate). */
export const AXIS_BINS = 32;
export interface ControlsView { buttons: Record<string, ButtonState>; axes: Record<string, AxisState> }

const NS = "http://www.w3.org/2000/svg";

export function axisTested(a: AxisState | undefined): boolean {
  // Every segment reached once: a full working sweep (same rule as the core crate).
  return !!a && a.coverage >>> 0 === 0xffffffff;
}

function setState(el: Element, b: ButtonState | undefined): void {
  el.classList.toggle("pressed", b?.pressed === true);
  el.classList.toggle("tested", b?.tested === true);
}

function mount(container: HTMLElement, kind: string, svg: string): SVGSVGElement {
  if (container.dataset["visual"] !== kind) {
    container.innerHTML = svg;
    container.dataset["visual"] = kind;
  }
  const el = container.querySelector("svg");
  if (!(el instanceof SVGSVGElement)) throw new Error("visual missing");
  return el;
}

// ---- gamepads: one drawing, labelled per family ----

/** Controller family, from USB ids first and the name second (clones often copy Sony's ids). */
export type PadStyle = "xbox" | "playstation" | "nintendo" | "steam" | "generic";

export interface PadInfo { name: string; vendorId: number | null; backend: string }

export function padStyle(info: PadInfo): PadStyle {
  const n = info.name.toLowerCase();
  switch (info.vendorId) {
    case 0x054c: return "playstation";
    case 0x057e: return "nintendo";
    case 0x28de: return "steam";
    case 0x045e: return "xbox";
    default: break;
  }
  if (info.backend === "xinput" || n.includes("xbox")) return "xbox";
  // "Wireless Controller" is the DualShock 4's own HID name, which clones keep.
  if (/dualsense|dualshock|playstation|ps[345]\b|wireless controller/.test(n)) return "playstation";
  if (/pro controller|joy-con|nintendo|switch/.test(n)) return "nintendo";
  if (n.includes("steam")) return "steam";
  return "generic";
}

interface Labels {
  face: { north: string; east: string; south: string; west: string };
  faceClass: string;
  lt: string; rt: string; lb: string; rb: string;
  select: string; start: string; mode: string;
  pads: boolean; touchpad: boolean;
}

const LABELS: Record<PadStyle, Labels> = {
  xbox: { face: { north: "Y", east: "B", south: "A", west: "X" }, faceClass: "xb", lt: "LT", rt: "RT", lb: "LB", rb: "RB", select: "View", start: "Menu", mode: "⊗", pads: false, touchpad: false },
  generic: { face: { north: "Y", east: "B", south: "A", west: "X" }, faceClass: "xb", lt: "LT", rt: "RT", lb: "LB", rb: "RB", select: "Select", start: "Start", mode: "⌂", pads: false, touchpad: false },
  // gilrs names buttons by position (South = bottom), so only the labels change.
  playstation: { face: { north: "△", east: "○", south: "✕", west: "□" }, faceClass: "ps", lt: "L2", rt: "R2", lb: "L1", rb: "R1", select: "Share", start: "Options", mode: "PS", pads: false, touchpad: true },
  nintendo: { face: { north: "X", east: "A", south: "B", west: "Y" }, faceClass: "nin", lt: "ZL", rt: "ZR", lb: "L", rb: "R", select: "−", start: "+", mode: "⌂", pads: false, touchpad: false },
  steam: { face: { north: "Y", east: "B", south: "A", west: "X" }, faceClass: "xb", lt: "LT", rt: "RT", lb: "LB", rb: "RB", select: "◀", start: "▶", mode: "Steam", pads: true, touchpad: false },
};

function dpad(pads: boolean): string {
  if (!pads) {
    return `<g transform="translate(225 270)" class="dpad">
    <rect class="btn" data-c="DPadUp" x="-14" y="-46" width="28" height="34" rx="5"/>
    <rect class="btn" data-c="DPadDown" x="-14" y="12" width="28" height="34" rx="5"/>
    <rect class="btn" data-c="DPadLeft" x="-46" y="-14" width="34" height="28" rx="5"/>
    <rect class="btn" data-c="DPadRight" x="12" y="-14" width="34" height="28" rx="5"/></g>`;
  }
  // Steam Controller: the left trackpad, clicked in four zones.
  const q = (c: string, rot: number): string =>
    `<path class="btn" data-c="${c}" transform="rotate(${rot})" d="M0 0 L-31 -31 A44 44 0 0 1 31 -31 Z"/>`;
  return `<g transform="translate(205 275)" class="pad">${q("DPadUp", 0)}${q("DPadRight", 90)}${q("DPadDown", 180)}${q("DPadLeft", 270)}</g>`;
}

function rightStick(pads: boolean): string {
  if (!pads) {
    return `<g class="stick" data-x="RightStickX" data-y="RightStickY" transform="translate(375 270)">
    <circle class="well" r="40"/><g class="thumb"><circle class="btn" data-c="RightThumb" r="26"/><text y="5">R</text></g></g>`;
  }
  // Steam Controller: the right trackpad; the dot shows where it is touched.
  return `<g class="stick trackpad" data-x="RightStickX" data-y="RightStickY" transform="translate(395 275)">
    <circle class="btn" data-c="RightThumb" r="46"/><g class="thumb"><circle class="dot" r="9"/></g></g>`;
}

function gamepadSvg(style: PadStyle): string {
  const l = LABELS[style];
  const f = l.face;
  return `
<svg xmlns="${NS}" viewBox="0 0 600 400" class="visual gamepad ${style}" role="img" aria-label="${style} controller">
  <g class="trigger" data-c="LeftTrigger2"><rect class="frame" x="118" y="8" width="70" height="54" rx="12"/><rect class="fill" x="118" y="62" width="70" height="0" rx="12"/><text x="153" y="42">${l.lt}</text></g>
  <g class="trigger" data-c="RightTrigger2"><rect class="frame" x="412" y="8" width="70" height="54" rx="12"/><rect class="fill" x="412" y="62" width="70" height="0" rx="12"/><text x="447" y="42">${l.rt}</text></g>
  <path class="btn bumper" data-c="LeftTrigger" d="M110 92 q10 -22 90 -22 h40 v22 z"/><text class="lbl" x="170" y="88">${l.lb}</text>
  <path class="btn bumper" data-c="RightTrigger" d="M490 92 q-10 -22 -90 -22 h-40 v22 z"/><text class="lbl" x="430" y="88">${l.rb}</text>
  <path class="body" d="M150 96 C80 96 40 150 30 250 C20 340 60 392 110 392 C150 392 175 350 205 315 C230 290 370 290 395 315 C425 350 450 392 490 392 C540 392 580 340 570 250 C560 150 520 96 450 96 Z"/>
  ${l.touchpad ? `<rect class="btn touchpad" data-c="Touchpad" x="225" y="112" width="150" height="62" rx="12"/>` : ""}
  <g class="stick" data-x="LeftStickX" data-y="LeftStickY" transform="translate(165 190)">
    <circle class="well" r="40"/><g class="thumb"><circle class="btn" data-c="LeftThumb" r="26"/><text y="5">L</text></g>
  </g>
  ${rightStick(l.pads)}
  ${dpad(l.pads)}
  <g transform="translate(435 190)" class="face ${l.faceClass}">
    <g><circle class="btn n" data-c="North" cy="-40" r="20"/><text y="-34">${f.north}</text></g>
    <g><circle class="btn e" data-c="East" cx="40" r="20"/><text x="40" y="6">${f.east}</text></g>
    <g><circle class="btn s" data-c="South" cy="40" r="20"/><text y="46">${f.south}</text></g>
    <g><circle class="btn w" data-c="West" cx="-40" r="20"/><text x="-40" y="6">${f.west}</text></g>
  </g>
  <g transform="translate(300 ${l.touchpad ? 205 : 150})">
    <circle class="btn guide" data-c="Mode" r="22"/><text y="6" class="${l.mode.length > 2 ? "small" : ""}">${l.mode}</text>
  </g>
  <g><rect class="btn small" data-c="Select" x="${l.touchpad ? 196 : 246}" y="${l.touchpad ? 120 : 182}" width="30" height="20" rx="10"/><text class="lbl" x="${l.touchpad ? 211 : 261}" y="${l.touchpad ? 158 : 220}">${l.select}</text></g>
  <g><rect class="btn small" data-c="Start" x="${l.touchpad ? 374 : 324}" y="${l.touchpad ? 120 : 182}" width="30" height="20" rx="10"/><text class="lbl" x="${l.touchpad ? 389 : 339}" y="${l.touchpad ? 158 : 220}">${l.start}</text></g>
</svg>`;
}

export function renderGamepad(container: HTMLElement, d: ControlsView, style: PadStyle = "xbox"): void {
  const svg = mount(container, `gamepad-${style}`, gamepadSvg(style));
  for (const el of svg.querySelectorAll<SVGElement>("[data-c]")) {
    const name = el.dataset["c"] ?? "";
    const b = d.buttons[name];
    // Controls this pad has not reported (e.g. Guide over XInput) are drawn faded.
    el.classList.toggle("absent", !(name in d.buttons));
    if (el.classList.contains("trigger")) {
      const v = Math.max(0, Math.min(1, b?.value ?? 0));
      const fill = el.querySelector(".fill");
      fill?.setAttribute("y", String(62 - 54 * v));
      fill?.setAttribute("height", String(54 * v));
    }
    setState(el, b);
  }
  for (const stick of svg.querySelectorAll<SVGGElement>(".stick")) {
    const ax = d.axes[stick.dataset["x"] ?? ""];
    const ay = d.axes[stick.dataset["y"] ?? ""];
    const reach = stick.classList.contains("trackpad") ? 34 : 16;
    // Screen y grows downward; stick "up" is positive.
    stick.querySelector(".thumb")?.setAttribute("transform", `translate(${(ax?.value ?? 0) * reach} ${-(ay?.value ?? 0) * reach})`);
    stick.classList.toggle("swept", axisTested(ax) && axisTested(ay));
  }
}

// ---- mouse ----

const MOUSE_SVG = `
<svg xmlns="${NS}" viewBox="0 0 600 340" class="visual mouse" role="img" aria-label="Mouse">
  <g transform="translate(150 10)">
    <path class="body" d="M10 120 C10 40 50 6 110 6 C170 6 210 40 210 120 L210 230 C210 290 170 320 110 320 C50 320 10 290 10 230 Z"/>
    <path class="btn" data-c="Left" d="M14 118 C14 48 50 12 104 10 L104 128 L14 128 Z"/>
    <path class="btn" data-c="Right" d="M206 118 C206 48 170 12 116 10 L116 128 L206 128 Z"/>
    <g class="wheel"><rect class="btn" data-c="Middle" x="96" y="40" width="28" height="64" rx="14"/>
      <path class="arrow up" d="M110 22 l-10 12 h20 z"/><path class="arrow down" d="M110 122 l-10 -12 h20 z"/></g>
    <rect class="btn side" data-c="Forward" x="0" y="150" width="14" height="40" rx="5"/>
    <rect class="btn side" data-c="Back" x="0" y="196" width="14" height="40" rx="5"/>
    <text class="lbl" x="-30" y="174">Fwd</text><text class="lbl" x="-30" y="220">Back</text>
    <text x="59" y="80">L</text><text x="161" y="80">R</text>
  </g>
  <g transform="translate(470 120)" class="motion">
    <circle class="well" r="60"/><line x1="-60" y1="0" x2="60" y2="0" class="grid"/><line x1="0" y1="-60" x2="0" y2="60" class="grid"/>
    <line class="vector" x1="0" y1="0" x2="0" y2="0"/><circle class="thumb" r="8"/>
    <text class="lbl" y="84">movement</text>
  </g>
</svg>`;

export interface MouseView extends ControlsView { motion: [number, number]; scroll: [number, number] }

/** Last counters seen per container, to turn running totals into "what just happened". */
const mouseLast = new WeakMap<HTMLElement, { motion: [number, number]; scroll: number; at: number; dx: number; dy: number; dir: number }>();

export function renderMouse(container: HTMLElement, d: MouseView): void {
  const svg = mount(container, "mouse", MOUSE_SVG);
  for (const el of svg.querySelectorAll<SVGElement>("[data-c]")) setState(el, d.buttons[el.dataset["c"] ?? ""]);
  const now = performance.now();
  const last = mouseLast.get(container) ?? { motion: d.motion, scroll: d.scroll[0], at: now, dx: 0, dy: 0, dir: 0 };
  const dx = d.motion[0] - last.motion[0];
  const dy = d.motion[1] - last.motion[1];
  // Show the latest movement direction; let it fade back to centre over ~0.4 s of stillness.
  const moving = dx !== 0 || dy !== 0;
  const len = Math.hypot(dx, dy) || 1;
  const k = moving ? Math.min(1, len / 40) : Math.max(0, 1 - (now - last.at) / 400);
  const vx = moving ? (dx / len) * 52 * k : last.dx * k;
  const vy = moving ? (dy / len) * 52 * k : last.dy * k;
  const scrollDelta = d.scroll[0] - last.scroll;
  const dir = scrollDelta !== 0 ? Math.sign(scrollDelta) : now - last.at < 250 ? last.dir : 0;
  mouseLast.set(container, {
    motion: d.motion, scroll: d.scroll[0], at: moving || scrollDelta ? now : last.at,
    dx: moving ? (dx / len) * 52 * Math.min(1, len / 40) : last.dx, dy: moving ? (dy / len) * 52 * Math.min(1, len / 40) : last.dy, dir,
  });
  svg.querySelector(".motion .thumb")?.setAttribute("transform", `translate(${vx} ${vy})`);
  const vec = svg.querySelector(".motion .vector");
  vec?.setAttribute("x2", String(vx));
  vec?.setAttribute("y2", String(vy));
  svg.querySelector(".arrow.up")?.classList.toggle("on", dir > 0);
  svg.querySelector(".arrow.down")?.classList.toggle("on", dir < 0);
}

// ---- wheel and pedals ----

const WHEEL_SVG = `
<svg xmlns="${NS}" viewBox="0 0 600 320" class="visual wheel" role="img" aria-label="Wheel and pedals">
  <g transform="translate(170 160)">
    <g class="rim">
      <circle r="130" class="tyre"/><circle r="104" class="inner"/>
      <rect x="-104" y="-10" width="208" height="20" class="spoke"/><rect x="-10" y="0" width="20" height="104" class="spoke"/>
      <circle r="30" class="hub"/><rect x="-6" y="-130" width="12" height="26" class="mark"/>
    </g>
    <text class="angle" y="170">0°</text>
  </g>
  <g class="pedals" transform="translate(360 40)"></g>
</svg>`;

/** Steering = the first two-way axis; pedals = the one-way axes (up to four). */
export function renderWheel(container: HTMLElement, d: ControlsView, rangeDegrees = 900): void {
  const svg = mount(container, "wheel", WHEEL_SVG);
  const entries = Object.entries(d.axes);
  const steer = entries.find(([, a]) => a.bipolar) ?? entries[0];
  const v = steer?.[1].value ?? 0;
  const deg = v * (rangeDegrees / 2);
  svg.querySelector(".rim")?.setAttribute("transform", `rotate(${deg})`);
  const angle = svg.querySelector(".angle");
  if (angle) angle.textContent = steer ? `${steer[0]}  ${deg.toFixed(0)}°` : "Turn the wheel";
  svg.querySelector(".rim")?.classList.toggle("swept", axisTested(steer?.[1]));
  const pedals = entries.filter(([n, a]) => !a.bipolar && n !== steer?.[0]).slice(0, 4);
  const group = svg.querySelector(".pedals");
  if (!group) return;
  if (group.childElementCount !== pedals.length) {
    group.innerHTML = pedals.map((_, i) => `
      <g transform="translate(${i * 56} 0)" class="pedal"><rect class="frame" width="40" height="220" rx="8"/>
      <rect class="fill" y="220" width="40" height="0" rx="8"/><text class="lbl" x="20" y="245"></text></g>`).join("");
  }
  pedals.forEach(([name, a], i) => {
    const g = group.children[i];
    if (!g) return;
    const p = Math.max(0, Math.min(1, a.value));
    g.querySelector(".fill")?.setAttribute("y", String(220 - 220 * p));
    g.querySelector(".fill")?.setAttribute("height", String(220 * p));
    const t = g.querySelector("text");
    if (t) t.textContent = name;
    g.classList.toggle("swept", axisTested(a));
  });
}

// ---- flight stick ----

const JOYSTICK_SVG = `
<svg xmlns="${NS}" viewBox="0 0 600 320" class="visual joystick" role="img" aria-label="Joystick">
  <g transform="translate(170 160)" class="stick">
    <rect x="-130" y="-130" width="260" height="260" rx="24" class="well"/>
    <line x1="-130" y1="0" x2="130" y2="0" class="grid"/><line x1="0" y1="-130" x2="0" y2="130" class="grid"/>
    <circle r="18" class="thumb"/>
  </g>
  <g transform="translate(380 30)" class="throttle"><rect class="frame" width="50" height="260" rx="10"/>
    <rect class="fill" y="260" width="50" height="0" rx="10"/><text class="lbl" x="25" y="285">Throttle</text></g>
  <g transform="translate(470 30)" class="twist"><rect class="frame" width="50" height="260" rx="10"/>
    <rect class="fill" y="130" width="50" height="0"/><text class="lbl" x="25" y="285">Twist</text></g>
</svg>`;

/** X/Y = the first two two-way axes; twist = the third; throttle = the first one-way axis. */
export function renderJoystick(container: HTMLElement, d: ControlsView): void {
  const svg = mount(container, "joystick", JOYSTICK_SVG);
  const two = Object.entries(d.axes).filter(([, a]) => a.bipolar);
  const one = Object.entries(d.axes).filter(([, a]) => !a.bipolar);
  const [x, y, twist] = [two[0]?.[1], two[1]?.[1], two[2]?.[1]];
  svg.querySelector(".stick .thumb")?.setAttribute("cx", String((x?.value ?? 0) * 112));
  svg.querySelector(".stick .thumb")?.setAttribute("cy", String((y?.value ?? 0) * 112));
  svg.querySelector(".stick")?.classList.toggle("swept", axisTested(x) && axisTested(y));
  const thr = Math.max(0, Math.min(1, one[0]?.[1].value ?? 0));
  const tf = svg.querySelector(".throttle .fill");
  tf?.setAttribute("y", String(260 - 260 * thr));
  tf?.setAttribute("height", String(260 * thr));
  const tw = twist?.value ?? 0;
  const wf = svg.querySelector(".twist .fill");
  wf?.setAttribute("y", String(tw >= 0 ? 130 - 130 * tw : 130));
  wf?.setAttribute("height", String(Math.abs(130 * tw)));
}
