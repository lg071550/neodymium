const L = window.LightweightCharts;
const $ = (id) => document.getElementById(id);
const css = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
const rgba = (hex, a) => {
  const n = parseInt(hex.replace("#", ""), 16);
  return `rgba(${(n >> 16) & 255},${(n >> 8) & 255},${n & 255},${a})`;
};

const local = (t) => t - new Date(t * 1000).getTimezoneOffset() * 60;

const I = { EMA1: 0, EMA2: 1, SMA: 2, BB: 3, VOL: 4, RSI: 5, MACD: 6 };
const esc = (t) => String(t).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c]));
const X_ICON = '<svg width="8" height="8" viewBox="0 0 8 8" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" aria-hidden="true"><path d="M1.5 1.5l5 5M6.5 1.5l-5 5"/></svg>';

function ema(src, p) {
  const out = new Array(src.length).fill(null);
  if (p < 1 || src.length < p) return out;
  let e = 0;
  for (let i = 0; i < p; i++) e += src[i];
  e /= p;
  out[p - 1] = e;
  const a = 2 / (p + 1);
  for (let i = p; i < src.length; i++) { e = src[i] * a + e * (1 - a); out[i] = e; }
  return out;
}
function sma(src, p) {
  const out = new Array(src.length).fill(null);
  let s = 0;
  for (let i = 0; i < src.length; i++) {
    s += src[i];
    if (i >= p) s -= src[i - p];
    if (i >= p - 1) out[i] = s / p;
  }
  return out;
}
function bands(src, p) {
  const mid = sma(src, p), up = mid.slice(), lo = mid.slice();
  for (let i = p - 1; i < src.length; i++) {
    let v = 0;
    for (let k = i - p + 1; k <= i; k++) v += (src[k] - mid[i]) ** 2;
    const sd = Math.sqrt(v / p);
    up[i] = mid[i] + 2 * sd; lo[i] = mid[i] - 2 * sd;
  }
  return [mid, up, lo];
}
function rsi(src, p) {
  const out = new Array(src.length).fill(null);
  if (src.length <= p) return out;
  let g = 0, l = 0;
  for (let i = 1; i <= p; i++) { const d = src[i] - src[i - 1]; if (d > 0) g += d; else l -= d; }
  g /= p; l /= p;
  const at = () => (l === 0 ? (g === 0 ? 50 : 100) : 100 - 100 / (1 + g / l));
  out[p] = at();
  for (let i = p + 1; i < src.length; i++) {
    const d = src[i] - src[i - 1];
    g = (g * (p - 1) + (d > 0 ? d : 0)) / p;
    l = (l * (p - 1) + (d < 0 ? -d : 0)) / p;
    out[i] = at();
  }
  return out;
}

function emaOf(src, p) {
  const first = src.findIndex((v) => v != null);
  if (first < 0) return src.map(() => null);
  return new Array(first).fill(null).concat(ema(src.slice(first), p));
}

export function initTvChart(M) {
  const el = $("tvchart");
  if (!L || !el || !M || !M._ui_tv_ready) return null;
  const host = el.querySelector(".tv-host"), legend = el.querySelector(".tv-legend");

  let chart = null, candle = null, volume = null;
  let over = {}, panes = {};
  let bars = [];
  let ind = [];
  let fmt = { precision: 2, minMove: 0.01 };
  let title = "", lastName = "", ivSec = 60, hover = null, lineSpec = [], markSpec = [];
  let theme = {};

  const readTheme = () => {
    theme = { buy: css("--buy"), sell: css("--sell"), ink: css("--ink"), dim: css("--dim"), mute: css("--mute"), line: css("--line"),
              strong: css("--line-strong"), panel: css("--panel"), raised: css("--raised"), accent: css("--accent"), warn: css("--warn"),
              onBuy: css("--on-buy"), onSell: css("--on-sell"), fx2: css("--fx2") };

    theme.ind = [theme.accent, theme.warn, theme.fx2, theme.dim];
  };
  const price = (v) => (v == null ? "–" : v.toLocaleString("en-US", { minimumFractionDigits: fmt.precision, maximumFractionDigits: fmt.precision }));
  const volColor = (b) => rgba(b.close >= b.open ? theme.buy : theme.sell, b.own ? 0.5 : 0.22);
  const point = (b, v) => (v == null ? { time: b.time } : { time: b.time, value: v });

  function chartOptions() {
    return {
      autoSize: true,
      layout: { background: { type: "solid", color: "transparent" }, textColor: theme.dim, fontFamily: "'Geist Mono', ui-monospace, Consolas, monospace", fontSize: 11,
                attributionLogo: true, panes: { separatorColor: rgba(theme.ink, 0.07), separatorHoverColor: rgba(theme.ink, 0.12), enableResize: true } },
      grid: { vertLines: { color: rgba(theme.ink, 0.035) }, horzLines: { color: rgba(theme.ink, 0.045) } },
      rightPriceScale: { borderVisible: false, scaleMargins: { top: 0.08, bottom: 0.08 }, minimumWidth: 74 },
      timeScale: { borderVisible: false, timeVisible: ivSec < 86400, secondsVisible: false, rightOffset: 6, barSpacing: 9, minBarSpacing: 1.5 },
      crosshair: { mode: L.CrosshairMode.Normal,
                   vertLine: { color: rgba(theme.ink, 0.28), width: 1, style: L.LineStyle.Dashed, labelBackgroundColor: theme.raised },
                   horzLine: { color: rgba(theme.ink, 0.28), width: 1, style: L.LineStyle.Dashed, labelBackgroundColor: theme.raised } },
      handleScale: { axisPressedMouseMove: { time: true, price: true } },
    };
  }

  function build(sameData = false) {
    const keep = sameData && chart ? chart.timeScale().getVisibleLogicalRange() : null;
    if (chart) chart.remove();
    readTheme();
    chart = L.createChart(host, chartOptions());
    candle = chart.addSeries(L.CandlestickSeries, {
      upColor: theme.buy, downColor: theme.sell, wickUpColor: theme.buy, wickDownColor: theme.sell, borderVisible: false,
      priceFormat: { type: "custom", formatter: price, minMove: fmt.minMove }, priceLineStyle: L.LineStyle.Dashed, priceLineWidth: 1,
    });
    over = {}; panes = {};
    const line = (color, width = 1.25, pane = 0, opts = {}) => chart.addSeries(L.LineSeries,
      { color, lineWidth: width, priceLineVisible: false, lastValueVisible: false, crosshairMarkerVisible: false,
        priceFormat: { type: "custom", formatter: price, minMove: fmt.minMove }, ...opts }, pane);
    const on = (i) => ind[i]?.on;
    if (on(I.BB)) over.bb = [line(rgba(theme.ind[I.BB], 0.6), 1), line(rgba(theme.ind[I.BB], 0.9), 1), line(rgba(theme.ind[I.BB], 0.9), 1)];
    if (on(I.SMA)) over.sma = line(theme.ind[I.SMA], 1.5);
    if (on(I.EMA2)) over.ema2 = line(theme.ind[I.EMA2], 1.5);
    if (on(I.EMA1)) over.ema1 = line(theme.ind[I.EMA1], 1.5);
    let next = 1;
    if (on(I.VOL)) {
      panes.vol = next++;
      volume = chart.addSeries(L.HistogramSeries, { priceFormat: { type: "volume" }, priceLineVisible: false, lastValueVisible: false }, panes.vol);
    } else volume = null;
    if (on(I.RSI)) {
      panes.rsi = next++;
      over.rsi = line(theme.accent, 1.5, panes.rsi, { priceFormat: { type: "price", precision: 1, minMove: 0.1 }, lastValueVisible: true, autoscaleInfoProvider: () => ({ priceRange: { minValue: 0, maxValue: 100 } }) });
      for (const v of [70, 30]) over.rsi.createPriceLine({ price: v, color: rgba(theme.dim, 0.45), lineWidth: 1, lineStyle: L.LineStyle.Dashed, axisLabelVisible: false });
    }
    if (on(I.MACD)) {
      panes.macd = next++;
      over.macdHist = chart.addSeries(L.HistogramSeries, { priceLineVisible: false, lastValueVisible: false, priceFormat: { type: "custom", formatter: price, minMove: fmt.minMove } }, panes.macd);
      over.macd = line(theme.accent, 1.5, panes.macd);
      over.macdSig = line(theme.warn, 1.3, panes.macd);
    }
    candle.attachPrimitive(primitive);
    for (const p of pills.values()) p.axis = null;
    hits = []; setHot(null);
    chart.subscribeCrosshairMove((p) => {
      hover = p.time != null ? p : null;
      drawLegend();
      let h = null;
      if (p.point && (p.paneIndex == null || p.paneIndex === 0))
        for (const q of hits) { const dx = p.point.x - q.x, dy = p.point.y - q.y; if (dx * dx + dy * dy <= q.r * q.r) { h = q; break; } }
      setHot(h);
    });

    chart.timeScale().subscribeVisibleLogicalRangeChange((r) => { if (r && r.from < 80 && bars.length && window.ndMoreCandles) window.ndMoreCandles(); });
    fill();

    const all = chart.panes(), h = host.clientHeight || 400;
    for (const [k, i] of Object.entries(panes)) if (all[i]) all[i].setHeight(Math.round(Math.max(64, h * (k === "vol" ? 0.17 : 0.2))));
    if (keep && bars.length) chart.timeScale().setVisibleLogicalRange(keep);
    else chart.timeScale().scrollToRealTime();
    applyLines(); applyMarks(); drawLegend();
  }

  function series() {
    const c = bars.map((b) => b.close), out = {};
    if (over.ema1) out.ema1 = ema(c, ind[I.EMA1].period);
    if (over.ema2) out.ema2 = ema(c, ind[I.EMA2].period);
    if (over.sma) out.sma = sma(c, ind[I.SMA].period);
    if (over.bb) out.bb = bands(c, ind[I.BB].period);
    if (over.rsi) out.rsi = rsi(c, ind[I.RSI].period);
    if (over.macd) {
      const fast = ind[I.MACD].period, f = ema(c, fast), s = ema(c, Math.round(fast * 13 / 6));
      const m = c.map((_, i) => (f[i] != null && s[i] != null ? f[i] - s[i] : null));
      const sig = emaOf(m, 9);
      out.macd = [m, sig, m.map((v, i) => (v != null && sig[i] != null ? v - sig[i] : null))];
    }
    return out;
  }
  const histPoint = (b, v, prev) => (v == null ? { time: b.time } : { time: b.time, value: v, color: rgba(v >= 0 ? theme.buy : theme.sell, prev != null && Math.abs(v) >= Math.abs(prev) ? 0.55 : 0.3) });

  function push(last) {
    const s = series(), n = bars.length, from = last ? n - 1 : 0;
    const each = (target, values, make = point) => {
      if (!target || !values) return;
      if (last) target.update(make(bars[n - 1], values[n - 1], values[n - 2]));
      else target.setData(bars.map((b, i) => make(b, values[i], values[i - 1])));
    };
    each(over.ema1, s.ema1); each(over.ema2, s.ema2); each(over.sma, s.sma); each(over.rsi, s.rsi);
    if (over.bb) over.bb.forEach((t, i) => each(t, s.bb[i]));
    if (over.macd) { each(over.macd, s.macd[0]); each(over.macdSig, s.macd[1]); each(over.macdHist, s.macd[2], histPoint); }
    if (volume) {
      if (last) volume.update({ time: bars[n - 1].time, value: bars[n - 1].vol, color: volColor(bars[n - 1]) });
      else volume.setData(bars.map((b) => ({ time: b.time, value: b.vol, color: volColor(b) })));
    }
    return from;
  }
  function fill() {
    candle.setData(bars);
    push(false);
  }

  const layer = document.createElement("div");
  layer.className = "tv-over";
  host.appendChild(layer);
  const tip = document.createElement("div");
  tip.className = "tv-tip";
  tip.hidden = true;
  layer.appendChild(tip);
  const pills = new Map();
  const born = new Map();
  const barAt = new Map();
  let hits = [], hotMark = null, request = null, paneW = 0, paneH = 0;
  const redraw = () => { if (request) request(); };
  const keyOf = (s) => (s.k === 1 ? "pos" : s.k === 2 ? "liq" : s.id ? "o" + s.id : s.k + "@" + s.p);

  function makePill(key) {
    const el = document.createElement("div");
    el.className = "tv-pill";
    el.innerHTML = `<div class="in"><span class="a"></span><span class="b"></span><button type="button" class="x" aria-label="Cancel order">${X_ICON}</button></div>`;
    const p = { el, key, spec: null, text: "", axis: null, hot: false, w: 0, r: 10, y: 0, off: 0 };
    const inn = el.firstChild;
    inn.addEventListener("pointerenter", () => { p.hot = true; redraw(); });
    inn.addEventListener("pointerleave", () => { p.hot = false; redraw(); });
    inn.querySelector(".x").addEventListener("click", (e) => {
      e.stopPropagation();
      if (!p.spec || !p.spec.id || !window.ndCancel) return;
      el.classList.add("busy");
      window.ndCancel(p.spec.m, p.spec.id);
    });
    layer.appendChild(el);
    return p;
  }
  function setPill(p, s) {
    const text = [s.k, s.a, s.b, s.c, s.v, s.id].join("|");
    if (text !== p.text) {
      p.text = text;
      const a = p.el.querySelector(".a"), b = p.el.querySelector(".b"), sp = s.a.indexOf(" ");

      if (s.k === 1 && sp > 0) a.innerHTML = `<b>${esc(s.a.slice(0, sp))}</b>${esc(s.a.slice(sp + 1))}`;
      else a.innerHTML = `<b>${esc(s.k === 2 ? "Liq." : s.k === 3 ? "TP" : s.k === 4 ? "SL" : s.a)}</b>`;
      b.textContent = s.b;
      const busy = p.el.classList.contains("busy");
      p.el.className = "tv-pill k" + s.k + (s.k >= 3 ? " pend" : "") + (s.id ? " can" : "") + (busy ? " busy" : "");
      p.el.style.setProperty("--c", s.c);
      p.el.style.setProperty("--v", s.k === 1 || s.k === 2 ? s.v : "var(--ink)");
      p.w = 0; p.offCls = null;
    }
    const moved = !p.spec || p.spec.p !== s.p || p.spec.c !== s.c || p.spec.on !== s.on;
    p.spec = s;
    const opts = { price: s.p, color: s.c, lineVisible: false, axisLabelVisible: true, title: "", axisLabelColor: s.c, axisLabelTextColor: s.on };
    if (!p.axis) p.axis = candle.createPriceLine(opts);
    else if (moved) p.axis.applyOptions(opts);
  }
  function applyLines() {
    if (!candle) return;
    const seen = new Set();
    for (const s of lineSpec) {
      const key = keyOf(s);
      if (seen.has(key)) continue;
      seen.add(key);
      let p = pills.get(key);
      if (!p) { p = makePill(key); pills.set(key, p); }
      setPill(p, s);
    }
    for (const [key, p] of pills) {
      if (seen.has(key)) continue;
      if (p.axis) { try { candle.removePriceLine(p.axis); } catch (e) {} }
      p.el.classList.add("out");
      setTimeout(() => p.el.remove(), 200);
      pills.delete(key);
    }
    redraw();
  }
  function applyMarks() {
    const live = new Set(markSpec.map((m) => m.key));
    for (const k of born.keys()) if (!live.has(k)) born.delete(k);
    if (hotMark && !live.has(hotMark.key)) setHot(null);
    redraw();
  }

  function placePills() {
    const w = Math.max(0, host.clientWidth - chart.priceScale("right").width());
    const pane = chart.panes()[0], h = pane ? pane.getHeight() : host.clientHeight;
    if (w !== paneW || h !== paneH) { paneW = w; paneH = h; layer.style.width = w + "px"; layer.style.height = h + "px"; }
    const list = [];
    for (const p of pills.values()) {
      const y = candle.priceToCoordinate(p.spec.p);
      if (y == null) { p.el.style.visibility = "hidden"; p.off = 2; continue; }
      if (!p.w) p.w = p.el.firstChild.offsetWidth;
      p.off = y < 12 ? -1 : y > h - 12 ? 1 : 0;
      p.y = Math.round(Math.max(14, Math.min(h - 14, y)));
      list.push(p);
    }
    list.sort((a, b) => a.y - b.y || (a.key < b.key ? -1 : 1));
    const placed = [];
    for (const p of list) {
      let r = 10, moved = true;
      while (moved) {
        moved = false;
        for (const q of placed) if (Math.abs(q.y - p.y) < 25 && r < q.r + q.w + 6 && q.r < r + p.w + 6) { r = q.r + q.w + 6; moved = true; }
      }
      p.r = r;
      placed.push(p);
      const t = `translate(${-r}px,${p.y - 11}px)`;
      if (p.t !== t) { p.t = t; p.el.style.transform = t; p.el.style.visibility = ""; }
      const cls = p.off < 0 ? "up" : p.off > 0 ? "down" : "";
      if (p.offCls !== cls) { p.el.classList.remove("up", "down"); if (cls) p.el.classList.add(cls); p.offCls = cls; }
    }
  }

  function drawLines(target) {
    if (!chart || !candle || !pills.size) return;
    placePills();
    target.useBitmapCoordinateSpace(({ context: c, bitmapSize: bs, horizontalPixelRatio: hr, verticalPixelRatio: vr }) => {
      for (const p of pills.values()) {
        if (p.off) continue;
        const s = p.spec, th = Math.max(1, Math.round(vr * (p.hot ? 2 : 1))), y = Math.round(p.y * vr) - (th >> 1);
        const alpha = p.hot ? 1 : s.k === 1 ? 0.75 : 0.6;

        const x1 = Math.round((paneW - p.r - p.w - 6) * hr), x2 = Math.round((paneW - p.r + 6) * hr);
        if (s.k === 1) {
          const g = c.createLinearGradient(0, 0, x1, 0);
          g.addColorStop(0, rgba(s.c, alpha * 0.1)); g.addColorStop(0.6, rgba(s.c, alpha * 0.75)); g.addColorStop(1, rgba(s.c, alpha));
          c.fillStyle = g;
          c.fillRect(0, y, Math.max(0, x1), th);
        } else {
          const [on, off] = s.k === 2 ? [2, 3] : s.k <= 4 ? [3, 3] : [6, 4];
          const dash = Math.max(1, Math.round(on * hr)), step = Math.max(2, Math.round((on + off) * hr));
          c.fillStyle = rgba(s.c, alpha);
          for (let x = x1 - dash; x > -dash; x -= step) c.fillRect(x, y, dash, th);
        }
        c.fillStyle = rgba(s.c, alpha);
        c.fillRect(x2, y, Math.max(0, bs.width - x2), th);
      }
    });
  }

  function drawMarks(target) {
    hits = [];
    if (!chart || !candle || !markSpec.length) return;
    const ts = chart.timeScale(), spacing = Math.abs(ts.logicalToCoordinate(1) - ts.logicalToCoordinate(0)) || 8;
    const r = Math.max(3.5, Math.min(8, spacing * 0.74)), now = performance.now();
    let moving = false;
    target.useMediaCoordinateSpace(({ context: c, mediaSize }) => {
      c.textAlign = "center"; c.textBaseline = "middle"; c.font = `600 ${r >= 7.5 ? 10 : 9}px Geist, system-ui, sans-serif`;
      for (const m of markSpec) {
        const bar = barAt.get(m.time);
        if (!bar) continue;
        const x = ts.timeToCoordinate(m.time), edge = candle.priceToCoordinate(m.buy ? bar.low : bar.high);
        if (x == null || edge == null || x < -12 || x > mediaSize.width + 12) continue;
        if (!born.has(m.key)) born.set(m.key, now);
        const age = Math.min(1, (now - born.get(m.key)) / 260);
        if (age < 1) moving = true;
        const pop = 1 + 0.9 * Math.pow(1 - age, 3) * Math.sin(age * Math.PI);
        const hot = hotMark && hotMark.key === m.key, rr = (hot ? r + 1.5 : r) * pop * Math.min(1, age * 3 + 0.2);
        const y = edge + (m.buy ? 1 : -1) * (r + 6), col = m.buy ? theme.buy : theme.sell;
        if (hot) {

          const py = candle.priceToCoordinate(m.price);
          if (py != null) {
            c.strokeStyle = rgba(col, 0.75); c.lineWidth = 1; c.setLineDash([3, 3]);
            c.beginPath(); c.moveTo(x, Math.round(py) + 0.5); c.lineTo(mediaSize.width, Math.round(py) + 0.5); c.stroke();
            c.setLineDash([]);
            c.fillStyle = col; c.beginPath(); c.arc(x, py, 2.5, 0, 6.2832); c.fill();
          }
          c.fillStyle = rgba(col, 0.22); c.beginPath(); c.arc(x, y, rr + 4, 0, 6.2832); c.fill();
        }
        c.fillStyle = theme.panel; c.beginPath(); c.arc(x, y, rr + 1.5, 0, 6.2832); c.fill();
        c.fillStyle = col; c.beginPath(); c.arc(x, y, rr, 0, 6.2832); c.fill();
        if (r >= 6.5) { c.fillStyle = m.buy ? theme.onBuy : theme.onSell; c.fillText(m.buy ? "B" : "S", x, y + 0.5); }
        hits.push({ m, x, y, r: r + 5 });
      }
    });
    if (moving) requestAnimationFrame(redraw);
  }
  const clock = (sec) => new Date(sec * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
  function setHot(h) {
    const m = h ? h.m : null;
    if (m === hotMark || (m && hotMark && m.key === hotMark.key)) return;
    hotMark = m;
    if (!m) { tip.hidden = true; redraw(); return; }
    const base = title.split(/[-\s]/)[0];
    tip.innerHTML = `<div class="h"><b style="color:var(${m.buy ? "--buy" : "--sell"})">${m.buy ? "Bought" : "Sold"}</b><span>${m.qty} ${esc(base)}</span></div>` +
      `<div class="r"><i>Average price</i><span>${price(m.price)}</span></div>` +
      `<div class="r"><i>${m.n > 1 ? m.n + " fills, last at" : "Filled at"}</i><span>${clock(m.at)}</span></div>`;
    tip.hidden = false;

    const w = tip.offsetWidth, hh = tip.offsetHeight;
    let x = h.x - w / 2, y = m.buy ? h.y + h.r + 4 : h.y - h.r - 4 - hh;
    if (y < 6 || y + hh > paneH - 6) { x = h.x + 18 + w > paneW - 6 ? h.x - 18 - w : h.x + 18; y = h.y - hh / 2; }
    x = Math.max(6, Math.min(paneW - w - 6, x)); y = Math.max(6, Math.min(paneH - hh - 6, y));
    tip.style.transform = `translate(${Math.round(x)}px,${Math.round(y)}px)`;
    redraw();
  }
  const primitive = {
    attached(p) { request = p.requestUpdate; },
    detached() { request = null; },
    updateAllViews() {},
    paneViews() { return views; },
  };
  const views = [
    { zOrder: () => "normal", renderer: () => ({ draw: drawLines }) },
    { zOrder: () => "top", renderer: () => ({ draw: drawMarks }) },
  ];

  function drawLegend() {
    const b = hover && hover.seriesData.get(candle) || bars[bars.length - 1];
    if (!b) { legend.textContent = ""; return; }
    const up = b.close >= b.open, chg = b.close - b.open, pct = b.open ? chg / b.open * 100 : 0;
    const kv = (k, v, c = "var(--ink)") => `<span><i>${k}</i><b style="color:${c}">${v}</b></span>`;
    let h = `<span class="t">${title}</span>` + kv("O", price(b.open)) + kv("H", price(b.high)) + kv("L", price(b.low)) + kv("C", price(b.close)) +
      `<span><b style="color:var(${up ? "--buy" : "--sell"})">${chg >= 0 ? "+" : "−"}${price(Math.abs(chg))} (${chg >= 0 ? "+" : "−"}${Math.abs(pct).toFixed(2)}%)</b></span>`;
    const val = (s) => { const d = hover ? hover.seriesData.get(s) : s.dataByIndex(bars.length - 1, -1); return d && d.value != null ? d.value : null; };
    for (const [key, name, color] of [["ema1", "EMA", "var(--accent)"], ["ema2", "EMA", "var(--warn)"], ["sma", "SMA", "var(--fx2)"]]) {
      if (over[key]) h += kv(`${name} ${ind[I[key.toUpperCase()]].period}`, price(val(over[key])), color);
    }
    if (over.rsi) { const v = val(over.rsi); h += kv(`RSI ${ind[I.RSI].period}`, v == null ? "–" : v.toFixed(1), "var(--accent)"); }
    if (ivSec < 7 * 86400 && bars.length) {
      const left = Math.max(0, bars[bars.length - 1].raw + ivSec - Date.now() / 1000), s = Math.floor(left);
      const cd = s >= 3600 ? `${Math.floor(s / 3600)}:${String(Math.floor(s % 3600 / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`
                           : `${String(Math.floor(s / 60)).padStart(2, "0")}:${String(s % 60).padStart(2, "0")}`;
      h += kv("closes in", cd, "var(--dim)");
    }
    legend.innerHTML = h;
  }
  setInterval(() => { if (!el.hidden && bars.length) drawLegend(); }, 1000);

  const bar = (a, i) => ({ time: local(a[i]), raw: a[i], open: a[i + 1], high: a[i + 2], low: a[i + 3], close: a[i + 4], vol: a[i + 5], own: a[i + 6] > 0 });

  const api = {
    layout(x, y, w, h, show, hx, hy, hw, hh) {
      el.hidden = !show;
      if (!show) return;
      el.style.left = x + "px"; el.style.top = y + "px"; el.style.width = w + "px"; el.style.height = h + "px";

      el.style.clipPath = hw > 0 && hh > 0
        ? `polygon(evenodd, 0 0, 100% 0, 100% 100%, 0 100%, 0 0, ${hx}px ${hy}px, ${hx + hw}px ${hy}px, ${hx + hw}px ${hy + hh}px, ${hx}px ${hy + hh}px, ${hx}px ${hy}px)`
        : "";
    },
    candles(a, n, full, precision, minMove, iv, name) {
      const reformat = precision !== fmt.precision || minMove !== fmt.minMove || iv !== ivSec;
      fmt = { precision, minMove }; ivSec = iv; title = name;
      if (full) {
        const old = bars, was = chart && !reformat && old.length ? chart.timeScale().getVisibleLogicalRange() : null;
        const sameChart = was && name === lastName;
        bars = [];
        barAt.clear();
        for (let i = 0; i < n; i++) { const b = bar(a, i * 7); bars.push(b); barAt.set(b.time, b); }
        lastName = name;

        const shift = sameChart && bars.length >= old.length ? bars.findIndex((b) => b.time === old[0].time) : -1;
        if (!chart || reformat) build();
        else if (shift > 0 || (shift === 0 && was.to < old.length - 1)) {

          fill(); applyMarks();
          chart.timeScale().setVisibleLogicalRange({ from: was.from + shift, to: was.to + shift });
        } else { fill(); applyMarks(); chart.timeScale().scrollToRealTime(); }
      } else if (chart && bars.length) {
        for (let i = 0; i < n; i++) {
          const b = bar(a, i * 7), tail = bars[bars.length - 1];
          if (b.time < tail.time) continue;
          if (b.time === tail.time) bars[bars.length - 1] = b; else bars.push(b);
          barAt.set(b.time, b);
          candle.update(b);
          push(true);
        }
      }
      drawLegend();
    },
    lines(json) {
      try { lineSpec = JSON.parse(json); } catch (e) { lineSpec = []; }
      applyLines();
    },
    marks(a, n) {
      markSpec = [];
      for (let i = 0; i < n; i++) {
        const o = i * 6, time = local(a[o]), buy = a[o + 1] > 0;
        markSpec.push({ key: time + (buy ? "b" : "s"), time, buy, price: a[o + 2], qty: +a[o + 3].toPrecision(4), n: a[o + 4], at: a[o + 5] });
      }
      applyMarks();
    },
    indicators(cfg) {
      ind = cfg.split(",").filter(Boolean).map((s) => { const [on, p] = s.split(":"); return { on: on === "1", period: +p }; });
      if (chart) build(true);
    },
    loading(on) { el.classList.toggle("loading", !!on); },

    span() { return bars.length ? [bars.length, bars[0].raw, bars[bars.length - 1].raw] : [0, 0, 0]; },

    range(from, to) { const ts = chart.timeScale(); if (to != null) ts.setVisibleLogicalRange({ from, to }); const r = ts.getVisibleLogicalRange(); return r ? [r.from, r.to] : null; },
    fillPoints() { const b = layer.getBoundingClientRect(); return hits.map((h) => [b.left + h.x, b.top + h.y]); },
    theme() { if (chart) build(true); },
  };
  window.ndTv = api;
  M._ui_tv_ready(1);
  return api;
}
