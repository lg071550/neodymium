import { $, shell, snapshot, setHtml, link, esc, fmt, cusd, pct } from "./common.js";

await shell();
for (const a of document.querySelectorAll("a[data-page]")) a.href = link(a.dataset.page);

const ALIAS = { delays: "micro", rpi: "micro", pool: "vaults", escape: "trust" };
const nav = [...document.querySelectorAll(".dx-side")];
const order = nav.map((a) => a.getAttribute("href").slice(1));
const docs = Object.fromEntries([...document.querySelectorAll("article[data-doc]")].map((a) => [a.dataset.doc, a]));
const title = (id) => nav.find((a) => a.getAttribute("href") === "#" + id)?.textContent || id;

for (const [id, art] of Object.entries(docs)) {
  art.insertAdjacentHTML("afterbegin", `<span class="lbl crumb">${esc(art.dataset.crumb)} · Specification v1.0</span>`);
  art.querySelectorAll("h2").forEach((h, i) => { h.id = `${id}-${i + 1}`; });
}

let current = null;
function open(id, scroll) {
  id = ALIAS[id] || id;
  if (!docs[id]) id = "overview";
  current = id;
  for (const [k, a] of Object.entries(docs)) a.hidden = k !== id;
  for (const a of nav) a.toggleAttribute("aria-current", a.getAttribute("href") === "#" + id);
  const art = docs[id];
  const hs = [art.querySelector("h1"), ...art.querySelectorAll("h2")];
  setHtml($("dx-toc"), `<span class="lbl">On this page</span>` + hs.map((h, i) => `<a href="#${id}" data-to="${i ? h.id : ""}"${i ? "" : ' class="on"'}>${esc(h.textContent)}</a>`).join(""));
  const i = order.indexOf(id), prev = order[i - 1], next = order[i + 1];
  document.querySelector(".dx-pager")?.remove();
  $("dx-article").insertAdjacentHTML("beforeend", `<div class="dx-pager">${prev ? `<a href="#${prev}"><span class="lbl">Previous</span><span>${esc(title(prev))}</span></a>` : ""}${next ? `<a class="nx" href="#${next}"><span class="lbl">Next</span><span>${esc(title(next))}</span></a>` : ""}</div>`);
  if (scroll) $("view").scrollTo({ top: 0 });
}
addEventListener("hashchange", () => open(location.hash.slice(1), true));
open(location.hash.slice(1), false);

$("dx-toc").addEventListener("click", (e) => {
  const a = e.target.closest("a[data-to]");
  if (!a) return;
  e.preventDefault();
  const el = a.dataset.to ? $(a.dataset.to) : docs[current];
  el?.scrollIntoView({ block: "start", behavior: "smooth" });
  for (const x of $("dx-toc").querySelectorAll("a")) x.classList.toggle("on", x === a);
});

const text = Object.fromEntries(Object.entries(docs).map(([k, a]) => [k, a.textContent.toLowerCase()]));
const q = $("dx-q");
q.addEventListener("input", () => {
  const s = q.value.trim().toLowerCase();
  let any = false;
  for (const a of nav) { const id = a.getAttribute("href").slice(1); const hit = !s || text[id]?.includes(s) || a.textContent.toLowerCase().includes(s); a.hidden = !hit; any ||= hit; }
  for (const g of document.querySelectorAll(".dx-grp")) g.hidden = ![...g.querySelectorAll(".dx-side")].some((a) => !a.hidden);
  $("dx-none").hidden = any;
});
q.addEventListener("keydown", (e) => {
  if (e.key === "Enter") { const a = nav.find((x) => !x.hidden); if (a) location.hash = a.getAttribute("href"); }
  if (e.key === "Escape") { q.value = ""; q.dispatchEvent(new Event("input")); q.blur(); }
});
addEventListener("keydown", (e) => {
  if (e.key === "/" && !/^(INPUT|TEXTAREA|SELECT)$/.test(document.activeElement?.tagName || "")) { e.preventDefault(); q.focus(); }
});

let markets = {}, tiersKey = "";
const sel = $("tier-mkt");
function paintTiers() {
  const list = Object.values(markets).filter((m) => m.margin_tiers?.length);
  const key = JSON.stringify(list.map((m) => [m.id, m.margin_tiers]));
  if (key === tiersKey && sel.options.length) return;
  tiersKey = key;
  if (!list.length) { setHtml($("tiers"), `<table class="dt"><tbody><tr><td class="n">The node lists no margin tiers.</td></tr></tbody></table>`); return; }
  const was = sel.value;
  setHtml(sel, list.map((m) => `<option value="${m.id}">${esc(m.symbol)}</option>`).join(""));
  if (was && list.some((m) => String(m.id) === was)) sel.value = was;
  const m = markets[sel.value] || list[0];
  $("tier-max").textContent = `up to ${fmt(m.max_leverage ?? m.margin_tiers[0].max_leverage, 0)}×`;
  let from = 0;
  const rows = m.margin_tiers.map((t) => {
    const open = Number(t.max_notional) >= 1.8e19;
    const r = `<tr><td>${open ? `${cusd(from)} and up` : `up to ${cusd(t.max_notional_usd)}`}</td><td class="m">${fmt(t.im_bps / 100, 1)}%</td><td class="m">${fmt(t.mm_bps / 100, 1)}%</td><td class="m">${fmt(t.max_leverage, 0)}×</td></tr>`;
    if (!open) from = t.max_notional_usd;
    return r;
  }).join("");
  setHtml($("tiers"), `<table class="dt"><thead><tr><th>Position size</th><th>To open</th><th>To stay open</th><th>Leverage</th></tr></thead><tbody>${rows}</tbody></table>`);
}
sel.addEventListener("change", () => { tiersKey = ""; paintTiers(); });

function paintFunding() {
  const ms = Object.values(markets);
  if (!ms.length) return;
  setHtml($("fund"), `<table class="dt"><thead><tr><th>Market</th><th>Rate per hour</th><th>Who pays</th></tr></thead><tbody>${ms.map((m) => {
    const r = (m.funding_rate_ppm_hour || 0) / 1e4;
    return `<tr><td>${esc(m.symbol)}</td><td class="m">${pct(r, 4)}</td><td class="n">${r > 0 ? "Longs pay shorts" : r < 0 ? "Shorts pay longs" : "Nobody"}</td></tr>`;
  }).join("")}</tbody></table>`);
}

async function refresh() {
  try { ({ markets } = await snapshot()); }
  catch (e) {
    if (!Object.keys(markets).length) setHtml($("tiers"), `<table class="dt"><tbody><tr><td class="n">Cannot read tiers from the node: ${esc(e.message)}</td></tr></tbody></table>`);
    return;
  }
  const n = Object.keys(markets).length;
  $("qr-mk").textContent = n ? String(n) : "–";
  $("mk-count").textContent = n ? `The node lists ${n}` : "The node lists";
  paintTiers();
  paintFunding();
}
refresh();
setInterval(() => { if (!document.hidden) refresh(); }, 5000);
