import { microUnits, preview } from "./pool-preview.js";
import { $, api, optional, shell, snapshot, setHtml, swap, table, tabs, abChart, axisNum, empty, link, esc, fmt, usd, susd, micro,
  notional, qtys, coin, pxs, hm, sendActions, sfx, poll } from "./common.js";

const me = await shell();
const SHARE = 1e6, DAY = 86_400_000;
const POOL_ACCOUNTS = [0, 32_763, 32_764, 32_765];
let markets = {}, ext = null, vaults = [], book = [], failed = 0;
let mode = "deposit", target = 0, range = 7_776_000_000;

const cm = (v, signed = false) => {
  const a = Math.abs(v), s = v < 0 ? "−" : signed && v > 0 ? "+" : "";
  return s + "$" + (a >= 1e9 ? fmt(a / 1e9, 2) + "B" : a >= 1e6 ? fmt(a / 1e6, 2) + "M" : a >= 1e3 ? fmt(a / 1e3, 1) + "k" : fmt(a, 2));
};
const md = (t) => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric" });
const spanLabel = (ms) => (ms >= 365 * DAY ? "1y" : ms >= DAY ? `${Math.floor(ms / DAY)}d` : ms >= 3_600_000 ? `${Math.floor(ms / 3_600_000)}h` : `${Math.max(1, Math.round(ms / 60_000))}m`);
const lockShort = (ms) => { const h = Number(ms || 0) / 3_600_000; return h <= 0 ? "none" : h >= 24 ? `${fmt(h / 24, h % 24 ? 1 : 0)}d` : `${fmt(h, 0)}h`; };
const amount = () => microUnits($("amt").value) / SHARE;
const acc = () => ext?.account || {};
const targetVault = () => (target ? vaults.find((v) => v.id === target) : null);

function paintStrip() {
  const nav = micro(ext?.nav), px = ext?.share_price;
  const red = micro(ext?.redeemable), req = micro(ext?.required_equity);
  $("pool-sub").textContent = `NLPV · ${Object.keys(markets).length} markets · trading losses possible · instant exit fee ${fmt((ext?.instant_exit_fee_bps ?? 0) / 100, 2)}%`;
  $("s-tvl").textContent = ext ? cm(nav) : "–";
  $("s-px").textContent = px != null ? fmt(px, 5) : "–";
  $("s-util").textContent = nav > 0 ? `${fmt((req / nav) * 100, 1)}%` : "–";
  $("s-free").textContent = ext ? cm(red) : "–";
  $("s-ins").textContent = ext ? cm(micro(ext.insurance_balance)) : "–";

  const hist = (ext?.nav_history || []).filter((p) => p.share_price != null);
  const last = hist[hist.length - 1], first = last && hist.find((p) => p.t >= last.t - 30 * DAY);
  const span = first && last ? last.t - first.t : 0;
  if (span >= 3_600_000 && first.share_price > 0) {
    const apr = (last.share_price / first.share_price - 1) * (365 * DAY / span) * 100;
    $("s-apr-k").textContent = `APR, ${spanLabel(Math.min(span, 30 * DAY))} realized`;
    $("s-apr").textContent = `${fmt(apr, 1)}%`;
    $("s-apr").style.color = apr > 0 ? "var(--buy)" : apr < 0 ? "var(--sell)" : "";
  } else { $("s-apr").textContent = "–"; $("s-apr").style.color = ""; }
}

function paintChart() {
  const all = (ext?.nav_history || []).filter((p) => p.share_price != null).map((p) => ({ t: p.t, v: p.share_price }));
  if (ext?.share_price != null && all.length) all.push({ t: Math.max(Date.now(), all[all.length - 1].t + 1), v: ext.share_price });
  const from = range ? Date.now() - range : 0;
  let pts = all.filter((p) => p.t >= from);
  if (pts.length < 2) pts = all.slice(-2);
  const px = ext?.share_price;
  if (pts.length < 2) {
    setHtml($("px-head"), px != null ? `${fmt(px, 5)} USDC` : "");
    abChart($("chart"), { pts: [], emptyHtml: `<div class="ch-empty" style="position:relative;min-height:240px">Collecting minute snapshots of the share price…</div>` });
    return;
  }
  const t0 = pts[0].t, t1 = pts[pts.length - 1].t, chg = (pts[pts.length - 1].v / pts[0].v - 1) * 100;
  const c2 = Math.round(chg * 100) / 100 || 0;
  setHtml($("px-head"), `${fmt(px ?? pts[pts.length - 1].v, 5)} USDC <span class="${c2 > 0 ? "up" : c2 < 0 ? "dn" : "lbl"}">${c2 > 0 ? "+" : ""}${fmt(c2, 2)}% ${spanLabel(t1 - t0)}</span>`);
  const span = t1 - t0, size = span > 1.5 * DAY ? DAY : 3_600_000;
  const flows = (ext?.flows || []).filter((f) => f.tick >= t0);
  const bars = [];
  for (let s = Math.floor(t0 / size) * size; s < t1; s += size) {
    let v = 0;
    for (const f of flows) if (f.tick >= s && f.tick < s + size) v += (f.kind === "deposit" ? 1 : -1) * micro(f.amount);
    bars.push({ t0: s, t1: s + size, v });
  }
  abChart($("chart"), {
    pts, bars: flows.length ? bars : [], barLabel: size === DAY ? "Net deposits per day" : "Net deposits per hour",
    barPos: "var(--ab-flow)", barNeg: "var(--sell)", axis: axisNum, tip: (v) => fmt(v, 5) + " USDC",
    tfmt: (t) => (span > 1.5 * DAY ? md(t) : hm(t)), label: "NLPV share price",
  });
}

function paintRisk() {
  const nav = micro(ext?.nav), req = micro(ext?.required_equity), red = micro(ext?.redeemable);
  const util = nav > 0 ? (req / nav) * 100 : 0;
  $("u-pct").textContent = ext ? `${fmt(util, 1)}%` : "–";
  $("u-bar").style.width = Math.min(100, util).toFixed(1) + "%";
  $("u-brake").textContent = !ext ? "–" : ext.brake_active ? "Active: reduce-only quotes"
    : ext.brake_at != null ? `Reduce-only past ${cm(-micro(ext.brake_at))} loss from the peak` : "Off";
  const cap = micro(ext?.caps?.total_notional);
  $("u-cap").textContent = ext && cap > 0 ? `${cm(micro(ext.inventory_value))} of ${cm(cap)}` : "–";
  $("u-free").textContent = ext ? `${cm(red)}${nav > 0 ? ` (${fmt((red / nav) * 100, 1)}%)` : ""}` : "–";

  let L = 0, S = 0;
  for (const p of book) { const n = notional(markets[p.market], p.size, p.mark); if (p.size > 0) L += n; else S += n; }
  const gross = L + S, net = L - S;
  $("b-net").textContent = `Net ${cm(net, true)}`;
  $("b-l").style.width = (gross > 0 ? (L / gross) * 100 : 50).toFixed(1) + "%";
  $("b-l").style.background = gross > 0 ? "var(--buy)" : "var(--raised)";
  $("b-s").style.background = gross > 0 ? "var(--sell)" : "var(--raised)";
  $("b-long").textContent = `Long ${cm(L)}`;
  $("b-short").textContent = `Short ${cm(S)}`;
  $("b-share").textContent = gross > 0 ? `${fmt((Math.abs(net) / gross) * 100, 1)}%` : "–";
  $("b-ins").textContent = ext ? cm(micro(ext.insurance_balance)) : "–";
}

function paintTicket() {
  const a = acc(), amt = amount();
  const tv = targetVault();
  const units = microUnits($("amt").value);
  const quote = preview(tv || ext, units);
  const when = t => new Date(t).toLocaleString();
  const basis = quote ? "As of " + when((tv || ext).tick) : "Fresh valuation unavailable";
  const sh = Number(a.shares ?? 0) / SHARE, unl = Number(a.unlocked_shares ?? a.shares ?? 0) / SHARE;
  const total = tv ? Number(tv.total_shares || 0) / SHARE : Number(ext?.shares_outstanding ?? 0) / SHARE;
  const avail = Math.max(0, micro(a.available_margin));
  $("tk-target").hidden = !tv;
  if (tv) $("tk-target-name").textContent = tv.name || `Vault ${tv.id}`;
  $("amt-unit").textContent = mode === "deposit" ? "USDC" : "NLPV";
  $("amt-lbl").textContent = mode === "deposit" ? "Amount" : "Shares to redeem";
  $("amt-bal").textContent = me.account === null ? "" : mode === "deposit" ? `Wallet ${fmt(avail, 2)} USDC` : `Unlocked ${fmt(unl, 3)} of ${fmt(sh, 3)}`;
  const row = (k, v) => `<div class="line"><span class="k">${k}</span><span class="m">${v}</span></div>`;
  const go = $("go");
  if (mode === "deposit") {
    const est = Number(quote?.minted ?? 0) / SHARE;
    const price = est > 0 ? amt / est : 0;
    setHtml($("est"), row("Estimated shares", est > 0 ? fmt(est, 6) : "–")
      + row("Mint price", price > 0 ? fmt(price, 6) + " USDC" : "–")
      + row("Estimated unlock", quote ? when(quote.unlock) : "–")
      + (tv || !quote || !units ? "" : row("Exit at unchanged prices¹", fmt(Number(quote.roundTrip) / SHARE, 6) + " USDC")
        + "<small>¹ Before fees. Virtual shares leave part of the assets in the pool, especially at launch.</small>")
      + (!tv && est > 0 ? row("Your share after deposit", fmt((sh + est) / (total + est) * 100, 4) + "%") : "")
      + "<small>" + basis + "</small>");
    go.textContent = amt > 0 ? `Deposit ${fmt(amt, amt % 1 ? 2 : 0)} USDC` : "Deposit";
    go.disabled = me.account === null || !quote || !(est > 0) || amt > avail;
  } else {
    const locked = sh - unl;
    const belowMinimum = quote && !quote.instant && units < ext.redeem_min_shares && amt < unl;
    setHtml($("est"), row("Estimated payment", quote && units ? fmt(Number(quote.payout) / SHARE, 6) + " USDC" : "–")
      + row("Last unlock", locked > 1e-9 && a.unlock ? when(a.unlock) : sh > 0 ? "Unlocked now" : "–")
      + row("Instant fee included", quote ? fmt(Number(quote.fee) / SHARE, 6) + " USDC" : "–")
      + row("Settlement", !quote ? "–" : quote.instant ? "Free liquidity" : "Queue eligible " + when(quote.eligible))
      + (quote && !quote.instant ? "<small>Payment depends on available cash and NAV at settlement. Partial payments are possible.</small>" : "")
      + (belowMinimum ? "<small>Below the queue minimum. Redeem all unlocked shares or increase the amount.</small>" : "")
      + "<small>" + basis + "</small>");
    const isLocked = sh > 0 && unl <= 0 && a.unlock;
    go.textContent = isLocked ? `Locked until ${md(a.unlock)}` : amt > 0 ? `Redeem ${fmt(amt, 3)} NLPV` : "Redeem";
    go.disabled = me.account === null || isLocked || !quote || belowMinimum || amt > unl || !units || quote.payout <= 0n;
  }
  $("h-sh").textContent = me.account === null ? "–" : `${fmt(sh, 3)} NLPV`;
  $("h-val").textContent = me.account === null ? "–" : usd(micro(a.value));
  const days = a.unlock ? Math.ceil((a.unlock - Date.now()) / DAY) : 0;
  $("h-unl").textContent = me.account === null || sh <= 0 ? "–" : sh - unl > 1e-9 && a.unlock ? `${md(a.unlock)}, in ${days} ${days === 1 ? "day" : "days"}` : "Unlocked";
}

function setMode(m) {
  mode = m;
  if (m === "redeem") target = 0;
  for (const [id, on] of [["mode-dep", m === "deposit"], ["mode-red", m === "redeem"]]) { $(id).classList.toggle("on", on); $(id).setAttribute("aria-selected", String(on)); }
  $("msg").textContent = "";
  const unl = Number(acc().unlocked_shares ?? acc().shares ?? 0) / SHARE;
  $("amt").value = m === "redeem" ? (unl > 0 ? fmt(Math.floor(unl * 1000) / 1000, 3) : "") : "1,000";
  paintTicket();
}
$("mode-dep").onclick = () => setMode("deposit");
$("mode-red").onclick = () => setMode("redeem");
$("tk-nlpv").onclick = () => { target = 0; paintTicket(); };
$("amt").addEventListener("input", paintTicket);
$("amt-max").onclick = () => {
  const a = acc();
  const v = mode === "deposit" ? Math.max(0, micro(a.available_margin)) : Number(a.unlocked_shares ?? a.shares ?? 0) / SHARE;
  $("amt").value = fmt(Math.floor(v * 100) / 100, 2);
  paintTicket();
};
$("go").onclick = async () => {
  const msg = $("msg"), v = amount();
  if (!(v > 0) || me.account === null) return;
  const units = microUnits($("amt").value);
  const action = mode === "redeem" ? { type: "pool_redeem", shares: units } : target ? { type: "vault_deposit", vault: target, amount: units } : { type: "pool_deposit", amount: units };
  $("go").disabled = true;
  try {
    const res = await sendActions(me.account, [action]);
    const ev = (res.events || []).find((x) => /^(PoolDeposited|PoolRedeemed|VaultRedeemRequested|VaultDeposited)$/.test(x.type));
    msg.className = "pl-msg ok";
    msg.textContent = ev?.type === "PoolDeposited" || ev?.type === "VaultDeposited"
      ? `Deposited ${usd(micro(ev.amount))}${ev.shares != null ? ` for ${fmt(ev.shares / SHARE, 4)} shares` : ""}.`
      : ev?.type === "VaultRedeemRequested" ? `Queued ${fmt(ev.shares / SHARE, 4)} NLPV for settlement (request #${ev.request}).`
        : ev ? `Redeemed ${fmt(ev.shares / SHARE, 4)} NLPV for ${usd(micro(ev.amount))}.` : "Confirmed.";
    sfx(mode === "deposit" ? "deposit" : "withdraw");
    refresh();
  } catch (err) {
    const why = { InsufficientMargin: "exceeds available free collateral", PoolLocked: "shares are still in their lockup", PoolIlliquid: "the pool needs this equity for open inventory; try a smaller amount",
      PoolInsolvent: "pool NAV is not positive", InsufficientShares: "exceeds available shares", MarketStale: "stale oracle mark on a held market", Liquidating: "account is in liquidation" };
    msg.className = "pl-msg bad";
    msg.textContent = "Refused: " + String(err.message).split(", ").map((r) => why[r] || r).join(", ") + ".";
    sfx("error");
  } finally { paintTicket(); }
};

const TABS = [{ id: "reg", label: "Strategy vaults" }, { id: "inv", label: "Pool positions" }];
const tab = tabs($("tabs"), TABS, { param: "vaults", onChange: () => paintPane(true) });
const ini = (name) => (name || "V").split(/\s+/).filter(Boolean).slice(0, 2).map((w) => w[0]).join("").toUpperCase();

function paintPane(changed) {
  let html;
  if (tab.current === "inv") {
    html = table("1.4fr repeat(5, minmax(0, 1fr))", [["Market", 1], ["Side", 1], ["Size"], ["Mark"], ["Notional"], ["Unrealized PnL"]],
      [...book].sort((x, y) => notional(markets[y.market], y.size, y.mark) - notional(markets[x.market], x.size, x.mark)).map((p) => {
        const m = markets[p.market], u = p.upnl;
        return [esc(m.symbol), { v: p.size > 0 ? "Long" : "Short", c: p.size > 0 ? "var(--buy)" : "var(--sell)" }, `${qtys(m, Math.abs(p.size))} ${esc(coin(m))}`,
          pxs(m, p.mark ?? m.mark), cm(notional(m, p.size, p.mark)), { v: susd(u), c: u > 0 ? "var(--buy)" : u < 0 ? "var(--sell)" : "" }];
      }), empty("chart", "Pool is flat", "The vault holds no positions right now."), 760);
  } else {
    const list = vaults.filter((v) => !(v.is_protocol || v.id === 0));
    html = table("2.2fr repeat(3, minmax(0, 1fr)) 0.9fr", [["Vault", 1], ["TVL"], ["Perf. fee"], ["Lockup / cap"], [""]],
      list.map((v) => {
        const p = v.params || {}, name = v.name || `Vault ${v.id}`;
        return [
          { v: `<span class="v-cell"><span class="v-ini m" aria-hidden="true">${esc(ini(name))}</span><span><b>${esc(name)}</b><span class="lbl">#${v.id} · operator #${v.operator}${v.unwind ? " · unwinding" : ""}</span></span></span>` },
          cm(micro(v.nav ?? v.equity ?? 0)),
          `${fmt((p.perf_fee_bps ?? 0) / 100, 0)}%`,
          { v: `${lockShort(p.lockup_ms)} / ${Number(p.max_tvl) > 0 ? cm(micro(p.max_tvl)) : "no cap"}`, c: "var(--ab-ink3)" },
          { v: `<button type="button" class="ab-ghost sm" data-dep-vault="${v.id}" ${me.account === null ? "disabled" : ""}>Deposit</button>`, acts: 1 },
        ];
      }), empty("drop", "No strategy vaults yet", $("vc-open").hidden ? "Strategy vaults open here once settlement proofs cover them." : "Anyone can deploy a non-custodial strategy vault with a high-water-mark fee and operator stake."), 760);
  }
  if (changed) swap($("pane"), html); else setHtml($("pane"), html);
}
$("pane").addEventListener("click", (e) => {
  const b = e.target.closest("[data-dep-vault]");
  if (!b) return;
  target = Number(b.dataset.depVault);
  setMode("deposit");
  $("amt").focus(); $("amt").select();
  $("ticket").scrollIntoView({ block: "nearest", behavior: "smooth" });
});

const vc = $("vc-pop");
const placeVc = () => {
  if (matchMedia("(max-width: 719px)").matches) { vc.style.top = vc.style.right = ""; return; }
  const r = $("vc-open").getBoundingClientRect();
  vc.style.top = Math.min(innerHeight - vc.offsetHeight - 8, r.bottom + 6) + "px";
  vc.style.right = Math.max(8, innerWidth - r.right) + "px";
};
const showVc = (on) => { vc.hidden = !on; $("vc-open").setAttribute("aria-expanded", String(on)); if (on) { placeVc(); $("vc-name").focus(); } };
$("vc-open").onclick = (e) => { e.stopPropagation(); showVc(vc.hidden); };
$("vc-x").onclick = () => showVc(false);
document.addEventListener("click", (e) => { if (!vc.hidden && !vc.contains(e.target) && e.target !== $("vc-open")) showVc(false); });
addEventListener("keydown", (e) => { if (e.key === "Escape" && !vc.hidden) { showVc(false); $("vc-open").focus(); } });
addEventListener("resize", () => { if (!vc.hidden) placeVc(); });
vc.onsubmit = async (e) => {
  e.preventDefault();
  const msg = $("vc-msg");
  if (me.account === null) { msg.className = "pl-msg bad"; msg.textContent = "Create an account on Trade first."; return; }
  const name = ($("vc-name").value || "").trim();
  if (!name) { msg.className = "pl-msg bad"; msg.textContent = "Enter a vault name."; return; }
  const perf_fee_bps = Math.round(parseFloat($("vc-fee").value || "10") * 100);
  const lockup_ms = Math.round(parseFloat($("vc-lock").value || "1") * DAY);
  const max_leverage = Math.max(1, Math.min(50, parseInt($("vc-lev").value || "10", 10)));
  $("vc-go").disabled = true;
  try {
    const res = await sendActions(me.account, [{ type: "vault_create", name, perf_fee_bps, lockup_ms, min_operator_share_bps: 500, max_tvl: 0, max_leverage, drawdown_brake_bps: 2000 }]);
    const ev = (res.events || []).find((x) => x.type === "VaultCreated");
    msg.className = "pl-msg ok";
    msg.textContent = ev ? `Deployed vault #${ev.vault} (trading account #${ev.trading_account}).` : "Vault deployed.";
    sfx("success");
    $("vc-name").value = "";
    refresh();
  } catch (err) {
    msg.className = "pl-msg bad";
    msg.textContent = "Refused: " + err.message;
    sfx("error");
  } finally { $("vc-go").disabled = false; }
};

const pickRange = () => { for (const b of $("range").children) { const on = Number(b.dataset.v) === range; b.classList.toggle("on", on); b.setAttribute("aria-selected", String(on)); } };
$("range").onclick = (e) => { const b = e.target.closest("[data-v]"); if (!b) return; range = Number(b.dataset.v); pickRange(); paintChart(); };
pickRange();

async function refresh() {
  let accts;
  try {
    [{ markets }, ...accts] = await Promise.all([snapshot(), api("/v1/account/0"), ...POOL_ACCOUNTS.slice(1).map((id) => optional(`/v1/account/${id}`))]);
  } catch (e) {
    if (++failed === 2) setHtml($("wrap"), `<section class="gate panel">${empty("plug", "Sequencer unreachable", esc(e.message) + ". Reconnecting automatically.")}</section>`);
    return;
  }
  if (failed >= 2) { location.reload(); return; }
  failed = 0;
  const [p, v] = await Promise.all([optional(`/v1/pool?limit=10080${me.account !== null ? "&account=" + me.account : ""}`), optional("/v1/vaults")]);
  ext = p; vaults = v?.vaults || [];

  $("vc-open").hidden = v?.can_create === false;
  if ($("vc-open").hidden && !vc.hidden) showVc(false);
  const merged = new Map();
  for (const a of accts) for (const q of a?.positions || []) {
    if (!q.size || !markets[q.market]) continue;
    const m = merged.get(q.market) || { market: q.market, size: 0, mark: q.mark, upnl: 0 };
    m.size += q.size; m.mark = q.mark ?? m.mark; m.upnl += micro(q.unrealized_pnl || 0);
    merged.set(q.market, m);
  }
  book = [...merged.values()].filter((q) => q.size !== 0);
  paintStrip();
  paintChart();
  paintRisk();
  paintTicket();
  tab.count("reg", vaults.filter((x) => !(x.is_protocol || x.id === 0)).length);
  tab.count("inv", book.length);
  paintPane(false);
}

if (me.account === null) $("msg").textContent = "Open Trade once to create a session account, then deposit here.";
refresh();
poll(refresh, 2000);
addEventListener("nd:transfer", () => refresh());
