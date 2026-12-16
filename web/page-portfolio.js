import { $, api, optional, shell, snapshot, table, tabs, swap, setHtml, abChart, axisUsd, sampler, empty, openTransfer, poll, link, esc, fmt, usd, susd, pct, micro,
  pxs, qtys, coin, notional, tone, toneCls, hm, dayhms } from "./common.js";

const me = await shell();
$("doc-link").href = link("docs.html") + "#margin";
$("rc-link").href = link("receipts.html");
$("trade-link").href = link("index.html");

const ck = (v, signed = true) => {
  const a = Math.abs(v), s = v < 0 ? "−" : signed && v > 0 ? "+" : "";
  return s + "$" + (a >= 1e6 ? fmt(a / 1e6, 2) + "M" : a >= 1e3 ? fmt(a / 1e3, 1) + "k" : fmt(a, 0));
};
const md = (t) => new Date(t).toLocaleDateString("en-US", { month: "short", day: "numeric" });
const DAY = 86_400_000;

if (me.account === null) {
  for (const id of ["csv", "wd-btn"]) $(id).disabled = true;
  $("wrap").innerHTML = `<section class="gate panel">${empty("user", "No session account initialized",
    "Open the Trade terminal once to generate a browser session key and receive $1,000 test USDC.",
    `<a class="ab-pri" href="${link("index.html")}">Open Trade</a>`)}</section>`;
} else {
  $("acct-sub").textContent = `Account #${me.account} · Cross margin`;
  start();
}

function start() {
  let markets = {}, acct = null, hist = { fills: [], funding: [] }, transfers = null, curve = null, pool = null, failed = 0;
  let range = 7_776_000_000, view = "equity";
  const session = sampler();

  $("wd-btn").onclick = (e) => { e.stopPropagation(); openTransfer("withdraw", $("wd-btn")); };
  $("csv").onclick = () => {
    const pane = $("pane");
    const head = [...pane.querySelectorAll(".tbl-h > span")].map((s) => s.textContent.trim());
    const rows = [...pane.querySelectorAll(".tbl-r")].map((r) => [...r.children].map((c) => [...c.childNodes].map((n) => n.textContent.trim()).filter(Boolean).join(" ")));
    if (!rows.length) return;
    const q = (s) => /[",\n]/.test(s) ? `"${s.replace(/"/g, '""')}"` : s;
    const csv = [head, ...rows].map((r) => r.map(q).join(",")).join("\n");
    const a = document.createElement("a");
    a.href = URL.createObjectURL(new Blob([csv], { type: "text/csv" }));
    a.download = `neodymium-account-${me.account}-${tab.current}.csv`;
    a.click();
  };
  const pick = (box, v) => { for (const b of box.children) { const on = b.dataset.v === String(v); b.classList.toggle("on", on); b.setAttribute("aria-selected", String(on)); } };
  $("views").onclick = (e) => { const b = e.target.closest("[data-v]"); if (!b) return; view = b.dataset.v; pick($("views"), view); paintCurve(); };
  $("range").onclick = (e) => { const b = e.target.closest("[data-v]"); if (!b) return; range = Number(b.dataset.v); pick($("range"), range); paintCurve(); };
  pick($("range"), range);
  addEventListener("nd:transfer", () => refresh());

  const TABS = [
    { id: "positions", label: "Positions" },
    { id: "balances", label: "Balances" },
    { id: "funding", label: "Funding" },
    { id: "transfers", label: "Deposits and withdrawals" },
  ];
  let tab = tabs($("tabs"), TABS, { onChange: () => paintTab(true) });
  const tradeBtn = `<a class="ab-ghost sm" href="${link("index.html")}">Open Trade</a>`;
  const openPos = () => (acct?.positions || []).filter((p) => p.size !== 0 && markets[p.market]);

  const PANES = {
    positions() {
      return table("1.1fr 1.4fr repeat(4, minmax(0, 1fr))",
        [["Market", 1], ["Side", 1], ["Size"], ["Entry → Mark"], ["Unrealized PnL"], ["Liq. price"]],
        openPos().map((p) => {
          const m = markets[p.market], u = micro(p.unrealized_pnl);
          const lev = Number(p.leverage || 0);
          const side = `${p.size > 0 ? "Long" : "Short"}${lev > 0 ? ` ${fmt(lev, 0)}×` : ""} ${p.margin_mode === "isolated" ? "Isolated" : "Cross"}`;
          return [
            { v: `<a href="${link("index.html", "market=" + encodeURIComponent(m.symbol))}" style="color:inherit">${esc(m.symbol)}</a>` },
            { v: side, c: p.size > 0 ? "var(--buy)" : "var(--sell)" },
            `${qtys(m, Math.abs(p.size))} ${esc(coin(m))}`,
            `${p.entry_price != null ? pxs(m, p.entry_price) : "–"} → ${pxs(m, p.mark ?? m.mark)}`,
            { v: susd(u), c: tone(u) },
            { v: p.liquidation_price != null ? pxs(m, p.liquidation_price) : "–", c: "var(--dim)" },
          ];
        }), empty("chart", "No open positions", "Filled orders appear here with live mark, liquidation price and unrealized PnL.", tradeBtn), 760);
    },
    balances() {
      const rows = [];
      const coll = micro(acct.collateral), avail = Math.max(0, micro(acct.available_margin)), im = micro(acct.initial_margin);
      rows.push(["USDC", { v: "Collateral", c: "var(--ab-ink3)" }, fmt(coll, 2), usd(coll), usd(avail), usd(im)]);
      const sh = Number(acct.shares || 0) / 1e6;
      if (sh > 0) {
        const px = pool?.share_price, unl = Number(acct.unlocked_shares || 0) / 1e6;
        const val = pool?.account?.value != null ? micro(pool.account.value) : px != null ? sh * px : null;
        const locked = sh - unl > 1e-9;
        rows.push(["NLPV shares", { v: "Vault", c: "var(--ab-ink3)" }, fmt(sh, 3), val != null ? usd(val) : "–",
          px != null ? usd(unl * px) : "–", { v: locked && acct.pool_unlock ? `Unlocks ${md(acct.pool_unlock)}` : "$0.00", c: "var(--ab-ink3)" }]);
      }
      return table("1.1fr 1.4fr repeat(4, minmax(0, 1fr))", [["Asset", 1], ["Type", 1], ["Balance"], ["Value"], ["Available"], ["Locked"]], rows, "", 760);
    },
    funding() {
      const fund = (hist.funding || []).filter((f) => markets[f.market]).slice(0, 200);
      return table("1.1fr repeat(2, minmax(0, 1fr))", [["Market", 1], ["Payment"], ["Time"]],
        fund.map((f) => [esc(markets[f.market].symbol), { v: susd(micro(f.amount)), c: tone(f.amount) }, { v: dayhms(f.tick), c: "var(--dim)" }]),
        empty("swap", "No realized funding", "Funding accrues continuously and settles into collateral when a position is touched."), 560);
    },
    transfers() {
      if (transfers === null) return empty("wallet", "Transfer feed unavailable", "This node does not report transfer history.");
      return table("1.1fr 1.4fr repeat(2, minmax(0, 1fr))", [["Type", 1], ["Amount"], ["Log entry"], ["Date"]],
        transfers.slice(0, 200).map((t) => [
          t.kind === "deposit" ? "Deposit" : "Withdraw",
          `${usd(micro(t.amount))} USDC`,
          { v: "#" + fmt(t.seq, 0), c: "var(--ab-ink2)" },
          { v: dayhms(t.tick), c: "var(--dim)" },
        ]), empty("wallet", "No deposits or withdrawals", "Deposits and withdrawals appear here with their sequencer log entry."), 640);
    },
  };

  function paintTab(changed) {
    if (!acct) return;
    const html = PANES[tab.current]();
    if (changed) swap($("pane"), html); else setHtml($("pane"), html);
  }

  const flows = () => (transfers || []).map((t) => ({ t: t.tick, v: (t.kind === "deposit" ? 1 : -1) * micro(t.amount) })).sort((x, y) => x.t - y.t);
  const netFlow = (fl, a, b) => { let s = 0; for (const f of fl) if (f.t > a && f.t <= b) s += f.v; return s; };

  function paintCurve() {
    const eq = micro(acct.equity);
    let all = curve?.points?.length >= 2 ? curve.points.map((p) => ({ t: p.t, v: micro(p.equity) })) : session.pts.slice();
    if (all.length) all.push({ t: Math.max(Date.now(), all[all.length - 1].t + 1), v: eq });
    const from = range ? Date.now() - range : 0;
    let pts = all.filter((p) => p.t >= from);
    if (pts.length < 2) pts = all.slice(-2);
    $("eq-big").textContent = usd(eq);
    $("eq-range").textContent = { 86400000: "past day", 604800000: "past week", 2592000000: "past month", 7776000000: "past 3 months", 0: "all time" }[range];
    if (pts.length < 2) {
      $("eq-delta").textContent = "";
      abChart($("eq-chart"), { pts: [], emptyHtml: `<div class="ch-empty" style="position:relative;min-height:260px">Collecting equity history…</div>` });
      return;
    }
    const fl = flows(), t0 = pts[0].t, base = pts[0].v;
    const pnl = eq - base - netFlow(fl, t0, Date.now());
    $("eq-delta").className = "m d " + toneCls(pnl);
    $("eq-delta").textContent = `${susd(pnl)}${base > 0 ? ` (${pct(pnl / base * 100)})` : ""}`;

    const series = view === "pnl" ? pts.map((p) => ({ t: p.t, v: p.v - base - netFlow(fl, t0, p.t) })) : pts;
    const span = pts[pts.length - 1].t - t0;
    const [size, label] = span <= 1.5 * DAY ? [3_600_000, "Hourly PnL"] : span <= 10 * DAY ? [4 * 3_600_000, "PnL per 4 hours"] : span <= 120 * DAY ? [DAY, "Daily PnL"] : [7 * DAY, "Weekly PnL"];
    const eqAt = (t) => { let a = 0, b = pts.length - 1; if (t <= pts[0].t) return pts[0].v; while (a < b) { const m = (a + b + 1) >> 1; if (pts[m].t <= t) a = m; else b = m - 1; } return pts[a].v; };
    const bars = [];
    if (curve) {
      for (let s = Math.floor(t0 / size) * size; s < pts[pts.length - 1].t; s += size) {
        const e = s + size;
        bars.push({ t0: s, t1: e, v: eqAt(e) - eqAt(s) - netFlow(fl, Math.max(s, t0), e) });
      }
    }
    abChart($("eq-chart"), {
      pts: series, bars, barLabel: label, barPos: "var(--buy)", barNeg: "var(--sell)",
      axis: axisUsd(view === "pnl"), tip: view === "pnl" ? susd : usd,
      tfmt: (t) => (span > 1.5 * DAY ? md(t) : hm(t)), label: view === "pnl" ? "Cumulative PnL" : "Account equity",
    });
  }

  function paintRisk(pos, eq, im, mm) {
    const ratio = eq > 0 ? (mm / eq) * 100 : mm > 0 ? 100 : 0;
    $("s-ratio").textContent = `${fmt(ratio, 1)}%`;
    $("mh-ratio").textContent = `${fmt(ratio, 1)}%`;
    $("mh-bar").style.width = Math.min(100, ratio).toFixed(1) + "%";
    $("mh-bar").style.background = acct.liquidating ? "var(--sell)" : "var(--ink)";
    $("mh-im").textContent = usd(im);
    $("mh-mm").textContent = usd(mm);
    $("mh-buf").textContent = usd(eq - mm);
    $("mh-wd").textContent = acct.withdrawable != null ? usd(Math.max(0, micro(acct.withdrawable))) : "–";
    let worst = null;
    for (const p of pos) {
      if (p.liquidation_price == null) continue;
      const m = markets[p.market], mark = p.mark ?? m.mark, d = ((p.liquidation_price - mark) / mark) * 100;
      if (!worst || Math.abs(d) < Math.abs(worst.d)) worst = { m, d };
    }
    $("mh-worst").textContent = worst ? `${coin(worst.m)} ${worst.d < 0 ? "−" : "+"}${fmt(Math.abs(worst.d), 1)}%` : "–";
    const li = $("fall").children;
    li[0].classList.toggle("on", !acct.liquidating);
    li[1].classList.toggle("on", !!acct.liquidating);
  }

  function paintExposure(pos, eq) {
    const val = (p) => notional(markets[p.market], p.size, p.mark);
    const gross = pos.reduce((s, p) => s + val(p), 0);
    const net = pos.reduce((s, p) => s + Math.sign(p.size) * val(p), 0);
    const lev = eq > 0 ? gross / eq : 0;
    $("s-lev").textContent = `${fmt(lev, 2)}×`;
    $("ex-gross").textContent = pos.length ? `Gross ${ck(gross, false)} · ${fmt(lev, 2)}×` : "";
    if (!pos.length) { setHtml($("expo"), `<span class="pf-none">Flat across all markets.</span>`); return; }
    const row = (k, p, v, c) => `<div class="pf-ex-row"><span>${esc(k)}</span><span class="meter"><span style="width:${p.toFixed(1)}%"></span></span><span class="m" style="color:${c}">${v}</span></div>`;
    const top = [...pos].sort((a, b) => val(b) - val(a)).slice(0, 5);
    setHtml($("expo"), top.map((p) => row(markets[p.market].symbol, gross > 0 ? (val(p) / gross) * 100 : 0, ck(Math.sign(p.size) * val(p)), p.size > 0 ? "var(--buy)" : "var(--sell)")).join("")
      + row("Net", gross > 0 ? (Math.abs(net) / gross) * 100 : 0, ck(net), "var(--ink)"));
  }

  function paintVolume() {
    const cut = Date.now() - 30 * DAY;
    const fills = (hist.fills || []).filter((f) => markets[f.market]);
    const vol = fills.filter((f) => f.tick >= cut).reduce((s, f) => s + micro(f.quote), 0);
    const truncated = (hist.fills || []).length >= 500 && fills.length && fills[fills.length - 1].tick > cut;
    const txt = (truncated ? "≥" : "") + ck(vol, false);
    $("s-vol").textContent = txt;
    $("fee-vol").textContent = `${txt} traded, 30d`;
  }

  async function refresh() {
    let a, h;
    try {
      [{ markets }, a, h] = await Promise.all([snapshot(), api(`/v1/account/${me.account}`), api(`/v1/account/${me.account}/history?limit=500`)]);
    } catch (e) {
      if (++failed === 2) $("wrap").innerHTML = `<section class="gate panel">${empty("plug", `Cannot reach account #${me.account}`, esc(e.message) + ". Reconnecting automatically.")}</section>`;
      return;
    }
    if (failed >= 2) { location.reload(); return; }
    failed = 0;
    acct = a; hist = h;
    [curve, transfers, pool] = await Promise.all([
      optional(`/v1/account/${me.account}/equity?limit=1500`),
      optional(`/v1/account/${me.account}/transfers`).then((t) => (t ? t.transfers || [] : null)),
      Number(a.shares || 0) > 0 ? optional(`/v1/pool?account=${me.account}&limit=1`) : null,
    ]);

    const eq = micro(a.equity), im = micro(a.initial_margin), mm = micro(a.maintenance_margin), avail = micro(a.available_margin);
    const pos = openPos();
    const upnl = pos.reduce((s, p) => s + micro(p.unrealized_pnl || 0), 0);
    session.add(eq);
    const modes = new Set(pos.map((p) => p.margin_mode === "isolated" ? "iso" : "cross"));
    $("acct-sub").textContent = `Account #${me.account} · ${modes.size > 1 ? "Cross and isolated margin" : modes.has("iso") ? "Isolated margin" : "Cross margin"}`;
    $("s-eq").textContent = usd(eq);
    $("s-upnl").textContent = susd(upnl);
    $("s-upnl").style.color = tone(upnl);
    $("s-avail").textContent = usd(Math.max(0, avail));

    paintCurve();
    paintRisk(pos, eq, im, mm);
    paintExposure(pos, eq);
    paintVolume();
    tab.count("positions", pos.length);
    paintTab(false);
  }

  refresh();
  poll(refresh, 2000);
}
