(() => {
  const M = window.Module;
  const cc = M.ccall.bind(M);
  const raw = {};
  for (const k of Object.keys(M)) if (k.startsWith("_ui_")) raw[k] = M[k];
  const rng = (s) => () => { s |= 0; s = (s + 0x6D2B79F5) | 0; let t = Math.imul(s ^ (s >>> 15), 1 | s); t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t; return ((t ^ (t >>> 14)) >>> 0) / 4294967296; };
  const MK = {
    1: { sym: "BTC-PERP", px: 97412.6, tick: 0.1, lot: 0.001, typ: 0.9, chg: 1.24, vol: 48.2e6, oi: 12.6e6, fund: 12, seed: 7, dir: 1 },
    2: { sym: "ETH-PERP", px: 3398.2, tick: 0.01, lot: 0.01, typ: 14, chg: -0.42, vol: 21.7e6, oi: 6.9e6, fund: -8, seed: 19, dir: -1 },
    3: { sym: "SOL-PERP", px: 244.312, tick: 0.001, lot: 0.1, typ: 160, chg: 2.1, vol: 9.4e6, oi: 3.1e6, fund: 21, seed: 31, dir: 1 },
  };
  const now = Date.now();
  const IV = [60e3, 300e3, 900e3, 3600e3, 14400e3, 86400e3];

  function candles(ivIndex) {
    const tfI = ivIndex + 1, iv = IV[ivIndex], N = 84, last = Math.floor(now / iv) * iv;
    for (const [ids, m] of Object.entries(MK)) {
      const id = Number(ids), vol = 0.0009 * Math.sqrt(tfI), r3 = rng(m.seed * 100 + tfI);
      let cl = m.px * (1 - m.dir * 0.009 * Math.sqrt(tfI));
      const K = [];
      for (let i = 0; i < N; i++) { const o = cl; cl = o * (1 + (r3() - 0.5) * 2 * vol); K.push({ o, c: cl }); }
      const drift = m.px - K[N - 1].c;
      K.forEach((k, i) => {
        k.o += drift * (i / N); k.c += drift * ((i + 1) / N);
        k.h = Math.max(k.o, k.c) + r3() * m.px * vol * 0.6;
        k.l = Math.min(k.o, k.c) - r3() * m.px * vol * 0.6;
        k.v = (0.25 + r3()) * (Math.abs(k.c - k.o) / (m.px * vol) + 0.4);
      });
      raw._ui_hist_clear(id, iv);
      K.forEach((k, i) => raw._ui_hist_candle(id, last - (N - 1 - i) * iv, k.o / m.tick, k.h / m.tick, k.l / m.tick, k.c / m.tick, k.v * m.typ * 40 / m.lot));
    }
  }

  for (const [ids, m] of Object.entries(MK)) {
    const id = Number(ids), T = (p) => Math.round(p / m.tick), L = (q) => q / m.lot;
    const index = m.px - m.tick * 17 * m.dir;
    cc("ui_market", null, ["number", "string", "number", "number", "number", "number"], [id, m.sym, m.tick, m.lot, T(m.px), T(index)]);
    raw._ui_market_info(id, m.tick * m.lot * 1e6, L(m.oi / m.px), L(m.vol / m.px), 18234);
    raw._ui_stats(id, T(m.px * m.chg / 100), m.chg, T(m.px * 1.011), T(m.px * 0.985), m.vol, m.oi, m.fund, 20);
    raw._ui_tiers_clear(id);
    raw._ui_tier(id, 1e6, 500, 250, 20); raw._ui_tier(id, 5e6, 1000, 500, 10); raw._ui_tier(id, 1e13, 2000, 1000, 5);
    raw._ui_sources_clear(id);
    for (const s of ["binance", "hyperliquid", "lighter"]) cc("ui_source", null, ["number", "string", "number", "number", "number", "number"], [id, s, index, 1, 1 / 3, 120]);
    const r1 = rng(m.seed);
    const side = (s) => { let p = m.px + s * m.tick * (s > 0 ? 5 : 4); const rows = []; for (let i = 0; i < 11; i++) { const sz = m.typ * (0.15 + r1() * 1.6) * (1 + i * 0.12); rows.push([p, sz]); p += s * m.tick * (1 + Math.floor(r1() * 7)); } return rows; };
    const A = side(1), B = side(-1);
    raw._ui_book_clear(id);
    for (const [p, q] of A) raw._ui_level(id, 1, T(p), L(q));
    for (const [p, q] of B) raw._ui_level(id, 0, T(p), L(q));
    const r2 = rng(m.seed + 1);
    let ts = now;
    raw._ui_trades_clear(id);
    for (let i = 0; i < 24; i++) {
      const b = r2() > 0.46, p = m.px + Math.round((r2() - 0.5) * 14) * m.tick;
      raw._ui_trade(id, T(p), L(m.typ * (0.02 + r2() * 0.5)), b ? 1 : 0, ts);
      ts -= (1 + Math.floor(r2() * 4)) * 1000;
    }
  }
  candles(1);

  raw._ui_positions_clear();
  raw._ui_position(1, 250, 968800 * 250, 582140, 1217.66, -0.42);
  raw._ui_position(2, -200, 341250 * -200, 830640, 339.82, -0.05);
  raw._ui_orders_clear();
  raw._ui_order(9001, 1, 1, 971500, 100, 0, now - 18 * 60e3, 100, 0, 1);
  raw._ui_order(9002, 3, 0, 244800, 150, 0, now - 52 * 60e3, 150, 0, 0);
  const S = ["number", "number", "number", "number", "number", "number", "number", "string", "string", "string", "string", "string", "number", "number"];
  const ago = (min) => now - min * 60e3;
  raw._ui_history_clear();
  [[1, 1, 1, 974119, 50, 50, 3, "filled", "Limit", "Ioc", "Retail"], [2, 1, 1, 971500, 100, 0, 18, "open", "Limit", "Post", "Standard"],
   [3, 2, 0, 341250, 200, 200, 33, "filled", "Limit", "Ioc", "Retail"], [4, 3, 1, 243100, 100, 0, 45, "cancelled", "Limit", "Post", "Standard"],
   [5, 1, 1, 967470, 200, 200, 67, "filled", "Limit", "Ioc", "Retail"]]
    .forEach(([id, mk, buy, px, qty, filled, min, st, kind, tif, cls]) => cc("ui_hist_order", null, S, [id, mk, buy, px, qty, filled, ago(min), st, "", kind, tif, cls, 0, filled ? px : 0]));
  raw._ui_hist_fill(1204118, 1, ago(3), 1, 1, 1, 0, 974119, 50); raw._ui_fill_info(1204118, 974112, 974120, 0, 150514);
  raw._ui_hist_fill(1201900, 3, ago(33), 2, 0, 0, 0, 341250, 200); raw._ui_fill_info(1201900, 341250, 341262, 1, 150203);
  raw._ui_hist_fill(1199700, 5, ago(67), 1, 1, 1, 0, 967470, 200); raw._ui_fill_info(1199700, 967465, 967472, 1, 149871);
  raw._ui_hist_funding(ago(3), 1, -290000); raw._ui_hist_funding(ago(3), 2, -50000); raw._ui_hist_funding(ago(33), 1, -130000);
  raw._ui_proofs(1, 150512, 1204100, 1204118, 482193, 18);
  raw._ui_ack(0.6);
  cc("ui_status", null, ["string"], ["connected"]);
  raw._ui_select(1);

  const keep = new Set(["_ui_color", "_ui_style", "_ui_select"]);
  for (const k of Object.keys(raw)) if (!keep.has(k)) M[k] = () => {};
  M.ccall = (name, ...rest) => (String(name).startsWith("ui_") ? undefined : cc(name, ...rest));
  window.ndInterval = (i) => candles(i);
  return "mock fed";
})();
