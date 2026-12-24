// Device drawings: an Xbox-layout gamepad, a racing wheel with pedals, and a flight stick.
// Each drawing is built once per container and then only updated (snapshots arrive at ~60 Hz).

export interface ButtonState { pressed: boolean; value: number; tested: boolean }
export interface AxisState { value: number; minSeen: number; maxSeen: number; bipolar: boolean }
export interface ControlsView { buttons: Record<string, ButtonState>; axes: Record<string, AxisState> }

const NS = "http://www.w3.org/2000/svg";

function axisTested(a: AxisState | undefined): boolean {
  return !!a && a.maxSeen >= 0.9 && (!a.bipolar || a.minSeen <= -0.9);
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

// ---- gamepad (Xbox layout) ----

const GAMEPAD_SVG = `
<svg xmlns="${NS}" viewBox="0 0 600 400" class="visual gamepad" role="img" aria-label="Gamepad">
  <g class="trigger" data-c="LeftTrigger2"><rect class="frame" x="118" y="8" width="70" height="54" rx="12"/><rect class="fill" x="118" y="62" width="70" height="0" rx="12"/><text x="153" y="42">LT</text></g>
  <g class="trigger" data-c="RightTrigger2"><rect class="frame" x="412" y="8" width="70" height="54" rx="12"/><rect class="fill" x="412" y="62" width="70" height="0" rx="12"/><text x="447" y="42">RT</text></g>
  <path class="btn bumper" data-c="LeftTrigger" d="M110 92 q10 -22 90 -22 h40 v22 z"/><text class="lbl" x="170" y="88">LB</text>
  <path class="btn bumper" data-c="RightTrigger" d="M490 92 q-10 -22 -90 -22 h-40 v22 z"/><text class="lbl" x="430" y="88">RB</text>
  <path class="body" d="M150 96 C80 96 40 150 30 250 C20 340 60 392 110 392 C150 392 175 350 205 315 C230 290 370 290 395 315 C425 350 450 392 490 392 C540 392 580 340 570 250 C560 150 520 96 450 96 Z"/>
  <g class="stick" data-x="LeftStickX" data-y="LeftStickY" transform="translate(165 190)">
    <circle class="well" r="40"/><g class="thumb"><circle class="btn" data-c="LeftThumb" r="26"/><text y="5">L</text></g>
  </g>
  <g class="stick" data-x="RightStickX" data-y="RightStickY" transform="translate(375 270)">
    <circle class="well" r="40"/><g class="thumb"><circle class="btn" data-c="RightThumb" r="26"/><text y="5">R</text></g>
  </g>
  <g transform="translate(225 270)" class="dpad">
    <rect class="btn" data-c="DPadUp" x="-14" y="-46" width="28" height="34" rx="5"/>
    <rect class="btn" data-c="DPadDown" x="-14" y="12" width="28" height="34" rx="5"/>
    <rect class="btn" data-c="DPadLeft" x="-46" y="-14" width="34" height="28" rx="5"/>
    <rect class="btn" data-c="DPadRight" x="12" y="-14" width="34" height="28" rx="5"/>
  </g>
  <g transform="translate(435 190)" class="face">
    <g><circle class="btn y" data-c="North" cy="-40" r="20"/><text y="-34">Y</text></g>
    <g><circle class="btn b" data-c="East" cx="40" r="20"/><text x="40" y="6">B</text></g>
    <g><circle class="btn a" data-c="South" cy="40" r="20"/><text y="46">A</text></g>
    <g><circle class="btn x" data-c="West" cx="-40" r="20"/><text x="-40" y="6">X</text></g>
  </g>
  <g transform="translate(300 150)">
    <circle class="btn guide" data-c="Mode" r="22"/><text y="6">⊗</text>
  </g>
  <g><rect class="btn small" data-c="Select" x="246" y="182" width="30" height="20" rx="10"/><text class="lbl" x="261" y="220">View</text></g>
  <g><rect class="btn small" data-c="Start" x="324" y="182" width="30" height="20" rx="10"/><text class="lbl" x="339" y="220">Menu</text></g>
</svg>`;

export function renderGamepad(container: HTMLElement, d: ControlsView): void {
  const svg = mount(container, "gamepad", GAMEPAD_SVG);
  for (const el of svg.querySelectorAll<SVGElement>("[data-c]")) {
    const name = el.dataset["c"] ?? "";
    const b = d.buttons[name];
    // Controls this pad does not have (e.g. Guide over XInput) are drawn faded.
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
    // Screen y grows downward; stick "up" is positive.
    stick.querySelector(".thumb")?.setAttribute("transform", `translate(${(ax?.value ?? 0) * 16} ${-(ay?.value ?? 0) * 16})`);
    stick.classList.toggle("swept", axisTested(ax) && axisTested(ay));
  }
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
