import { spawn } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const dir = join(root, "web", "icons");
const manifest = JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8"));
const browsers = [
  "C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
  "C:/Program Files/Google/Chrome/Application/chrome.exe",
  "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
  "/usr/bin/google-chrome", "/usr/bin/chromium", "/usr/bin/microsoft-edge",
];
const browser = process.env.ND_BROWSER || browsers.find((b) => existsSync(b));
if (!browser) { console.error("no Chrome or Edge found: set ND_BROWSER"); process.exit(1); }

const font = (file) => readFileSync(join(root, "web", "fonts", file)).toString("base64");
const css = [["Geist-SemiBold.ttf", 600], ["Geist-SemiBold.ttf", 700]]
  .map(([f, w]) => `@font-face{font-family:Geist;font-weight:${w};src:url(data:font/ttf;base64,${font(f)})}`).join("");
const icons = manifest.icons.map((name) => {
  const svg = readFileSync(join(dir, "src", `${name}.svg`), "utf8").replace("<svg ", `<svg width="64" height="64" `);
  return svg.replace(/<svg ([^>]*)>/, (m, a) => `<svg ${a}><style>${css}</style>`);
});

const profile = mkdtempSync(join(tmpdir(), "nd-icons-"));
const port = 9530 + Math.floor(Math.random() * 400);
const proc = spawn(browser, ["--headless=new", `--remote-debugging-port=${port}`, `--user-data-dir=${profile}`, "about:blank"], { stdio: "ignore" });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let page;
for (let i = 0; i < 60 && !page; i++) {
  try { page = (await (await fetch(`http://127.0.0.1:${port}/json`)).json()).find((t) => t.type === "page"); } catch {}
  if (!page) await sleep(200);
}
if (!page) { proc.kill(); console.error("the browser did not start"); process.exit(1); }
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => ws.addEventListener("open", r));
let id = 0;
const pending = new Map();
ws.addEventListener("message", (m) => { const v = JSON.parse(m.data); if (pending.has(v.id)) { pending.get(v.id)(v); pending.delete(v.id); } });
const cmd = (method, params = {}) => new Promise((r) => { pending.set(++id, r); ws.send(JSON.stringify({ id, method, params })); });

const draw = async (icons, m, scale) => {
  const rows = Math.ceil(icons.length / m.columns);
  const c = document.createElement("canvas");
  c.width = m.columns * m.cell * scale;
  c.height = rows * m.cell * scale;
  const g = c.getContext("2d");
  const pad = (m.cell - m.image) / 2;
  for (let i = 0; i < icons.length; i++) {
    const img = new Image();
    img.src = "data:image/svg+xml;base64," + btoa(unescape(encodeURIComponent(icons[i])));
    await img.decode();
    g.drawImage(img, ((i % m.columns) * m.cell + pad) * scale, (Math.floor(i / m.columns) * m.cell + pad) * scale, m.image * scale, m.image * scale);
  }
  return c.toDataURL("image/png").split(",")[1];
};
const render = async (scale) => {
  const r = await cmd("Runtime.evaluate", {
    expression: `(${draw})(${JSON.stringify(icons)}, ${JSON.stringify(manifest)}, ${scale})`, awaitPromise: true, returnByValue: true,
  });
  if (r.result?.exceptionDetails || !r.result?.result?.value) throw new Error(JSON.stringify(r.result?.exceptionDetails || r).slice(0, 600));
  return Buffer.from(r.result.result.value, "base64");
};

try {
  writeFileSync(join(dir, "atlas.png"), await render(1));
  console.log(`web/icons/atlas.png: ${icons.length} icons, ${manifest.columns} columns of ${manifest.cell}px cells`);
  const sheet = process.argv.indexOf("--sheet");
  if (sheet > 0 && process.argv[sheet + 1]) writeFileSync(process.argv[sheet + 1], await render(3));
} finally {
  ws.close();
  proc.kill();
  await sleep(300);
  try { rmSync(profile, { recursive: true, force: true }); } catch {}
}
