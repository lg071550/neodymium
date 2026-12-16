import { spawn } from "node:child_process";

import { readFileSync, writeFileSync, mkdirSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
const SW = process.env.ND_SHOTS || join(tmpdir(), "nd-shots");
mkdirSync(SW, { recursive: true });
const BROWSERS = [
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/microsoft-edge",
];
const browser = process.env.ND_BROWSER || BROWSERS.find((b) => existsSync(b));
if (!browser) { console.error("no Chrome or Edge found: set ND_BROWSER"); process.exit(1); }
const cfg = JSON.parse(readFileSync(process.argv[2], "utf8"));
const port = cfg.port || 9500;
const edge = spawn(browser, [
  "--headless=new", "--enable-unsafe-webgpu", `--remote-debugging-port=${port}`, `--user-data-dir=${SW}/${cfg.profile || "edgeprof-anim"}`,
  `--window-size=${cfg.w},${cfg.h}`, "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let targets;
for (let i = 0; i < 50; i++) { try { targets = await (await fetch(`http://127.0.0.1:${port}/json`)).json(); if (targets.find((t) => t.type === "page")) break; } catch {} await sleep(200); }
const t = targets?.find((t) => t.type === "page");
if (!t) {
  edge.kill();
  throw new Error("No headless page opened. Use a separate idle browser profile for each test.");
}
const ws = new WebSocket(t.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r));
let id = 0; const pending = new Map();
ws.addEventListener("message", (m) => { const v = JSON.parse(m.data); if (v.id && pending.has(v.id)) { pending.get(v.id)(v); pending.delete(v.id); } else if (v.method === "Runtime.consoleAPICalled" && cfg.console) console.log("console:", v.params.args.map((a) => a.value ?? a.description).join(" ")); else if (v.method === "Runtime.exceptionThrown") console.log("exception:", JSON.stringify(v.params.exceptionDetails).slice(0, 400)); });
const cmd = (method, params = {}) => new Promise((r) => { const i = ++id; pending.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
await cmd("Runtime.enable"); await cmd("Page.enable");
await cmd("Emulation.setDeviceMetricsOverride", { width: cfg.w, height: cfg.h, deviceScaleFactor: cfg.dpr || 1, mobile: false });
if (cfg.reducedMotion) await cmd("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
if (cfg.pre) await cmd("Page.addScriptToEvaluateOnNewDocument", { source: cfg.pre });
const shot = async (name) => { const r = await cmd("Page.captureScreenshot", { format: "png" }); writeFileSync(`${SW}/${name}.png`, Buffer.from(r.result.data, "base64")); console.log("shot", name); };
const mouse = (type, x, y, extra = {}) => cmd("Input.dispatchMouseEvent", { type, x, y, button: "left", clickCount: 1, ...extra });
for (const s of [{ nav: cfg.url }, ...cfg.steps]) {
  if (s.nav) { await cmd("Page.navigate", { url: s.nav }); await sleep(s.after ?? 6000); }
  if (s.eval) { const r = await cmd("Runtime.evaluate", { expression: s.eval, awaitPromise: true, returnByValue: true }); if (s.print) console.log(JSON.stringify(r.result?.result?.value ?? r.result)); }
  if (s.click) { const [x, y] = s.click; await mouse("mouseMoved", x, y, { button: "none" }); await mouse("mousePressed", x, y); await mouse("mouseReleased", x, y); await sleep(s.after ?? 400); }
  if (s.down) { await mouse("mouseMoved", s.down[0], s.down[1], { button: "none" }); await mouse("mousePressed", s.down[0], s.down[1]); await sleep(s.after ?? 0); }
  if (s.drag) { await mouse("mouseMoved", s.drag[0], s.drag[1], { buttons: 1 }); await sleep(s.after ?? 16); }
  if (s.up) { await mouse("mouseReleased", s.up[0], s.up[1]); await sleep(s.after ?? 0); }
  if (s.move) { await mouse("mouseMoved", s.move[0], s.move[1], { button: "none" }); await sleep(s.after ?? 300); }

  if (s.at) {
    const expr = `(() => { let v; try { v = (0, eval)(${JSON.stringify(s.at)}); } catch (e) { v = null; } if (Array.isArray(v)) return v; const el = document.querySelector(${JSON.stringify(s.at)}); if (!el) return null; const b = el.getBoundingClientRect(); return [b.left + b.width / 2, b.top + b.height / 2]; })()`;
    const r = await cmd("Runtime.evaluate", { expression: expr, returnByValue: true });
    const p = r.result?.result?.value;
    if (p) { await mouse("mouseMoved", p[0] - 30, p[1] - 6, { button: "none" }); await mouse("mouseMoved", p[0], p[1], { button: "none" }); } else console.log("at: nothing at", s.at);
    await sleep(s.after ?? 400);
  }
  if (s.wheel) { await cmd("Input.dispatchMouseEvent", { type: "mouseWheel", x: s.wheel[0], y: s.wheel[1], deltaX: 0, deltaY: s.wheel[2] }); await sleep(s.after ?? 300); }
  if (s.key) { for (const type of ["keyDown", "keyUp"]) await cmd("Input.dispatchKeyEvent", { type, key: s.key, code: s.code || s.key, windowsVirtualKeyCode: s.vk || 0 }); await sleep(s.after ?? 100); }
  if (s.wait) await sleep(s.wait);
  if (s.shot) await shot(s.shot);
  if (s.burst) { for (let i = 0; i < (s.n || 4); i++) { await shot(`${s.burst}-${i}`); if (s.gap) await sleep(s.gap); } }
}

await Promise.race([cmd("Browser.close"), sleep(1000)]);
ws.close(); edge.kill();
setTimeout(() => process.exit(0), 500);
