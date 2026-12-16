let ctx = null, master = null, bus = null;

function volume() {
  let v = document.documentElement.dataset.volume;
  if (v === undefined) { try { v = JSON.parse(localStorage.getItem("nd.ui") || "{}").volume; } catch (e) {  } }
  const n = Number(v ?? 60);
  return Number.isFinite(n) ? Math.max(0, Math.min(100, n)) / 100 : 0.6;
}

function ready() {
  if (document.documentElement.dataset.sound === "off") return false;
  if (!ctx) {
    const AC = window.AudioContext || window.webkitAudioContext;
    if (!AC || !navigator.userActivation?.hasBeenActive) return false;
    ctx = new AC();
    master = ctx.createGain();
    const lp = ctx.createBiquadFilter();
    lp.type = "lowpass"; lp.frequency.value = 4600; lp.Q.value = 0.4;
    const comp = ctx.createDynamicsCompressor();
    comp.threshold.value = -18; comp.ratio.value = 3; comp.attack.value = 0.003; comp.release.value = 0.15;
    master.connect(lp).connect(comp).connect(ctx.destination);
    bus = ctx.createGain();
    const len = Math.floor(ctx.sampleRate * 0.45), ir = ctx.createBuffer(2, len, ctx.sampleRate);
    for (let c = 0; c < 2; c++) { const d = ir.getChannelData(c); for (let i = 0; i < len; i++) d[i] = (Math.random() * 2 - 1) * Math.pow(1 - i / len, 3.2); }
    const verb = ctx.createConvolver(); verb.buffer = ir;
    const wet = ctx.createGain(); wet.gain.value = 0.16;
    bus.connect(master); bus.connect(verb).connect(wet).connect(master);
  }
  if (ctx.state === "suspended") ctx.resume();
  const v = volume();
  master.gain.setTargetAtTime(v * v * 0.9, ctx.currentTime, 0.01);
  return v > 0;
}

function note(freq, at, len, gain, o = {}) {
  const t0 = ctx.currentTime + at, atk = o.attack ?? 0.006;
  const g = ctx.createGain();
  g.gain.setValueAtTime(0.0001, t0);
  g.gain.exponentialRampToValueAtTime(gain, t0 + atk);
  g.gain.exponentialRampToValueAtTime(0.0001, t0 + len);
  let out = g;
  if (o.lp) { const f = ctx.createBiquadFilter(); f.type = "lowpass"; f.frequency.value = o.lp; f.Q.value = 0.5; g.connect(f); out = f; }
  out.connect(bus);
  for (const dt of o.detune ? [-o.detune, o.detune] : [0]) {
    const osc = ctx.createOscillator();
    osc.type = o.type || "sine";
    osc.detune.value = dt;
    osc.frequency.setValueAtTime(freq, t0);
    if (o.to) osc.frequency.exponentialRampToValueAtTime(o.to, t0 + len * 0.8);
    osc.connect(g);
    osc.start(t0); osc.stop(t0 + len + 0.03);
  }
}

function bell(freq, at, len, gain) {
  note(freq, at, len, gain, { attack: 0.004, detune: 3 });
  note(freq * 3, at, len * 0.35, gain * 0.18, { attack: 0.003 });
  note(freq / 2, at, len * 0.6, gain * 0.25, { attack: 0.01 });
}

function noise(at, len, gain, f0, f1, q = 0.8) {
  const t0 = ctx.currentTime + at, n = Math.floor(ctx.sampleRate * (len + 0.02));
  const buf = ctx.createBuffer(1, n, ctx.sampleRate), d = buf.getChannelData(0);
  for (let i = 0; i < n; i++) d[i] = Math.random() * 2 - 1;
  const src = ctx.createBufferSource(); src.buffer = buf;
  const bp = ctx.createBiquadFilter(); bp.type = "bandpass"; bp.Q.value = q;
  bp.frequency.setValueAtTime(f0, t0); bp.frequency.exponentialRampToValueAtTime(f1, t0 + len);
  const g = ctx.createGain();
  g.gain.setValueAtTime(0.0001, t0); g.gain.exponentialRampToValueAtTime(gain, t0 + len * 0.35); g.gain.exponentialRampToValueAtTime(0.0001, t0 + len);
  src.connect(bp).connect(g).connect(bus);
  src.start(t0); src.stop(t0 + len + 0.02);
}

const C5 = 523.25, D5 = 587.33, E5 = 659.25, G5 = 783.99, A5 = 880, B5 = 987.77, C6 = 1046.5, E6 = 1318.5, G4 = 392, A4 = 440;
const SOUNDS = {
  tap: () => { note(1500, 0, 0.035, 0.05, { to: 1150 }); noise(0, 0.02, 0.02, 3000, 2500, 2); },
  tab: () => { note(1240, 0, 0.06, 0.045, { to: 1100, detune: 4 }); note(620, 0, 0.05, 0.025); },
  toggle: () => note(1300, 0, 0.05, 0.05, { to: 1650, detune: 4 }),
  on: () => { note(990, 0, 0.045, 0.045, { detune: 3 }); note(1480, 0.045, 0.07, 0.045, { detune: 3 }); },
  off: () => { note(1320, 0, 0.045, 0.04, { detune: 3 }); note(880, 0.045, 0.07, 0.035, { detune: 3 }); },
  tick: () => note(2600, 0, 0.018, 0.028),
  detent: () => { note(1760, 0, 0.03, 0.05, { detune: 4 }); noise(0, 0.018, 0.02, 4000, 3000, 3); },
  open: () => { noise(0, 0.14, 0.03, 700, 2600, 1.2); note(C5, 0, 0.11, 0.035, { to: G5, attack: 0.02 }); },
  close: () => { noise(0, 0.12, 0.025, 2400, 700, 1.2); note(G5, 0, 0.1, 0.03, { to: C5, attack: 0.015 }); },
  send: () => { note(G4, 0, 0.08, 0.06, { to: C5, type: "triangle", lp: 2400 }); note(C6, 0.05, 0.14, 0.035, { detune: 4 }); },
  rest: () => bell(A5, 0, 0.32, 0.06),
  cancel: () => { note(E5, 0, 0.09, 0.05, { type: "triangle", lp: 2000 }); note(C5 * 0.75, 0.07, 0.16, 0.05, { type: "triangle", lp: 1600, to: 330 }); },
  error: () => { note(220, 0, 0.13, 0.11, { type: "triangle", lp: 900 }); note(207.65, 0.12, 0.2, 0.1, { type: "triangle", lp: 800 }); noise(0, 0.06, 0.02, 400, 300); },
  "fill-buy": () => { bell(E5, 0, 0.3, 0.07); bell(B5, 0.07, 0.42, 0.07); note(E6, 0.14, 0.5, 0.02, { detune: 5 }); },
  "fill-sell": () => { bell(B5, 0, 0.3, 0.07); bell(E5, 0.07, 0.42, 0.07); note(E5 / 2, 0.14, 0.5, 0.03, { detune: 5 }); },
  partial: () => { bell(G5, 0, 0.22, 0.05); bell(G5, 0.13, 0.22, 0.022); },
  deposit: () => { bell(C5, 0, 0.18, 0.05); bell(E5, 0.06, 0.18, 0.05); bell(G5, 0.12, 0.2, 0.05); bell(C6, 0.18, 0.5, 0.055); noise(0.18, 0.3, 0.012, 5000, 7000, 2); },
  withdraw: () => { bell(C6, 0, 0.18, 0.05); bell(G5, 0.06, 0.18, 0.05); bell(E5, 0.12, 0.2, 0.05); bell(C5, 0.18, 0.45, 0.05); },
  leverage: () => { noise(0, 0.03, 0.03, 2200, 1800, 3); note(D5, 0.02, 0.24, 0.05, { detune: 4 }); note(A5, 0.05, 0.28, 0.04, { detune: 4 }); note(D5 / 4, 0.02, 0.2, 0.05, { lp: 400 }); },
  warn: () => { bell(A4, 0, 0.22, 0.08); bell(A4, 0.24, 0.22, 0.07); },

  place: () => { noise(0, 0.025, 0.028, 3400, 2600, 2); note(1320, 0.008, 0.08, 0.04, { to: 1760, detune: 3 }); note(660, 0.008, 0.07, 0.018, { type: "triangle", lp: 1800 }); },
  fill: () => { bell(A5, 0, 0.28, 0.06); bell(E6, 0.06, 0.38, 0.045); },
  reject: () => { note(311.13, 0, 0.09, 0.075, { type: "triangle", lp: 1300 }); note(233.08, 0.085, 0.17, 0.075, { type: "triangle", lp: 1100 }); },
  notify: () => { bell(E5, 0, 0.24, 0.04); bell(A5, 0.085, 0.3, 0.036); },
  success: () => { bell(G5, 0, 0.18, 0.045); bell(1174.66, 0.07, 0.32, 0.042); },
  liquidation: () => { for (const [i, f] of [[0, 440], [1, 392], [2, 349.23]]) note(f, i * 0.15, 0.13, 0.085, { type: "triangle", lp: 1400, attack: 0.008 }); note(110, 0, 0.5, 0.04, { lp: 300 }); },
  slider: () => note(2200, 0, 0.014, 0.02),
};
SOUNDS["menu-open"] = SOUNDS.open;
SOUNDS["menu-close"] = SOUNDS.close;

const lastAt = {};
export function sfx(name) {
  const play = SOUNDS[name];
  if (!play || !ready()) return;
  const now = performance.now();
  if (now - (lastAt[name] || 0) < (name === "tick" || name === "slider" ? 25 : 40)) return;
  lastAt[name] = now;
  try { play(); } catch (e) {  }
}

export function wireButtons(root = document) {
  root.addEventListener("pointerdown", (e) => {
    const b = e.target.closest?.("button, [role=tab], a.nav");
    if (!b || b.disabled || b.dataset.sfxOff) return;
    const s = b.dataset.sfx;
    if (s === "none") return;
    sfx(s || (b.getAttribute("aria-pressed") !== null ? "toggle" : "tap"));
  }, { passive: true });
}

window.ndSfx = sfx;
