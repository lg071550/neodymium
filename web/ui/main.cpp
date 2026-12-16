#include "renderer.h"
#include "draw_list.h"

#include <emscripten.h>
#include <emscripten/html5.h>

#include <algorithm>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <ctime>
#include <deque>
#include <map>
#include <string>
#include <unordered_map>
#include <vector>

EM_JS(void, js_pick_price, (int market, double priceTicks), { if (window.ndPickPrice) window.ndPickPrice(market, priceTicks); });
EM_JS(void, js_select_market, (int market), { if (window.ndSelectMarket) window.ndSelectMarket(market); });
EM_JS(void, js_cancel, (int market, double orderId), { if (window.ndCancel) window.ndCancel(market, orderId); });
EM_JS(void, js_cancel_all, (), { if (window.ndCancelAll) window.ndCancelAll(); });
EM_JS(void, js_close, (int market), { if (window.ndClose) window.ndClose(market); });
EM_JS(void, js_more_candles, (), { if (window.ndMoreCandles) window.ndMoreCandles(); });
EM_JS(void, js_close_limit, (int market), { if (window.ndCloseLimit) window.ndCloseLimit(market); });
EM_JS(void, js_edit, (int market, double orderId), { if (window.ndEdit) window.ndEdit(market, orderId); });
EM_JS(void, js_open_receipt, (double seq, double orderId), { if (window.ndReceipt) window.ndReceipt(seq, orderId); });
EM_JS(void, js_interval, (int index), { if (window.ndInterval) window.ndInterval(index); });
EM_JS(void, js_price_source, (int src), { if (window.ndPriceSource) window.ndPriceSource(src); });
EM_JS(void, js_sheet, (int which, int buy), { if (window.ndSheet) window.ndSheet(which, buy); });
EM_JS(void, js_nav, (const char* name), { if (window.ndNav) window.ndNav(UTF8ToString(name)); });
EM_JS(void, js_export, (const char* name, const char* csv), { if (window.ndExport) window.ndExport(UTF8ToString(name), UTF8ToString(csv)); });
EM_JS(void, js_customize, (), {
  if (window.ndCustomize) window.ndCustomize();
  else { var b = document.getElementById('customize-btn'); if (b) b.click(); }
});
EM_JS(void, js_hide_splash, (), {
  if (window.ndSplashReady) window.ndSplashReady();
  else { var el = document.getElementById('loading'); if (el) el.style.display = 'none'; }
});
EM_JS(void, js_error, (const char* msg), {
  var s = UTF8ToString(msg);
  if (window.ndGpuError) window.ndGpuError(s);
  else {
    var el = document.getElementById('loading');
    if (el) { el.style.display = 'flex'; el.textContent = 'renderer failed to start: ' + s; el.style.color = '#ff5c7a'; }
  }
});
EM_JS(int, js_side_left, (), { var p = document.getElementById('side'); return p ? Math.round(p.getBoundingClientRect().left) : 0; });
EM_JS(int, js_side_width, (), { var p = document.getElementById('side'); return p ? p.offsetWidth : 0; });
EM_JS(int, js_topright_width, (), { var p = document.getElementById('topright'); return p ? p.offsetWidth : 0; });
EM_JS(int, js_hash, (const char* key, const char* options), {
  var v = new URLSearchParams(location.hash.slice(1)).get(UTF8ToString(key));
  return v === null ? -1 : UTF8ToString(options).split(",").indexOf(v);
});
EM_JS(int, js_ls_get, (const char* key, char* buf, int cap), {
  var v = "";
  try { v = localStorage.getItem(UTF8ToString(key)) || ""; } catch (e) {}
  return stringToUTF8(v, buf, cap);
});
EM_JS(void, js_ls_set, (const char* key, const char* val), {
  try { localStorage.setItem(UTF8ToString(key), UTF8ToString(val)); } catch (e) {}
});
EM_JS(void, js_cursor, (int mode), {
  var c = document.getElementById('canvas');
  if (c) c.style.cursor = ['default', 'pointer', 'crosshair', 'grabbing', 'ns-resize'][mode] || 'default';
});

struct Level { double px, qty; };
struct Trade { double px, qty, t; bool buy; };
struct Point { double t, px; };
struct Source { std::string name; double usd; bool used; double weight, ageMs; };
struct Tier { double maxUsd, imBps, mmBps, lev; };
struct Candle { double t, o, h, l, c, v, bv; };

struct Market {
  int id = 0;
  std::string symbol;
  double tickUsd = 1, lot = 1, qptl = 0;
  double mark = 0, index = 0;
  int dir = 1;
  std::vector<Level> bids, asks;
  std::deque<Trade> trades;
  std::deque<Trade> liveTrades;
  double tapeBuy = 0, tapeSell = 0, tapeN = 0, tapeT = 0;
  std::deque<Point> marks;
  std::deque<Point> funding;
  double lastFundingT = 0;
  std::vector<Source> sources;
  std::vector<Tier> tiers;
  bool hasStats = false;
  double chg = 0, chgPct = 0, hi24 = 0, lo24 = 0, volUsd = 0, volLots = 0, trades24 = 0, oiUsd = 0, oiLots = 0,
         fundingPpmH = 0, maxLev = 0;
  double histIv = 0;
  int histSrc = 0;
  double histAsOf = 0;
  std::vector<Candle> hist;
  bool fav = false;
};

struct Position { int market; double size, entry, liq, im, funding, lev; bool isolated; };
struct Order { double id; int market; bool buy; double px, remaining; bool rpi; double placed, qty, filled; bool post; };
struct HistOrder {
  double id; int market; bool buy; double px, qty, filled, t;
  std::string status, reason, kind, tif, cls;
  double trig, avg;
};
struct HistFill { double seq, id, t; int market; bool buy, rpi, maker; double px, qty; };
struct FillInfo { double bestBid, bestAsk; int status; double batch; };
struct HistFunding { double t; int market; double amount; };
struct Fill { int market; double px, qty, t; bool buy, rpi; };

static std::vector<Market> g_markets;
static int g_selected = 1;
static std::vector<Position> g_positions;
static std::vector<Order> g_orders;
static std::vector<HistOrder> g_hOrders;
static std::vector<HistFill> g_hFills;
static std::map<double, FillInfo> g_fillInfo;
static std::vector<HistFunding> g_hFunding;
static std::deque<Fill> g_myFills;
static std::deque<std::string> g_log;
static std::string g_status = "connecting...";
static double g_ackMs = 0;
static double g_batches = -1, g_provenSeq = 0, g_headSeq = 0;
[[maybe_unused]] static double g_block = 0, g_lag = -1;
static bool g_l1 = false;

static int g_interval = 1;
static bool g_candles = true;
static int g_priceSource = 0;
struct IndDef { const char* name; bool pane; bool on; int period, lo, hi; };
enum { I_EMA1, I_EMA2, I_SMA, I_BB, I_VOL, I_RSI, I_MACD, kIndCount };
static IndDef g_ind[kIndCount] = {
  {"EMA", false, true, 21, 2, 200},
  {"EMA", false, false, 50, 2, 400},
  {"SMA", false, false, 20, 2, 400},
  {"Bollinger Bands", false, false, 20, 5, 200},
  {"Volume", true, true, 0, 0, 0},
  {"RSI", true, false, 14, 2, 60},
  {"MACD", true, false, 12, 3, 40},
};
static bool g_indOpen = false;
static Rect g_indMenuRect;
static Rect g_indAnchor;
static unsigned g_indAnchorSeen = 0;
static int g_paneIds[3] = {0, 0, 0};
static int g_paneN = 0;
static int g_chartView = 0;
static int g_bookTab = 0;
static int g_bookView = 0;
static int g_group = 0;
static bool g_groupOpen = false;
static int g_bottomTab = 0;
static bool g_onlyThis = false;

struct Interval { const char* label; double ms; };

static const Interval kIntervals[] = {{"1m", 60e3}, {"5m", 300e3}, {"15m", 900e3}, {"1H", 3600e3}, {"4H", 14400e3}, {"1D", 86400e3}, {"1W", 7 * 86400e3}};
static const int kIntervalDesk = 7;
static float g_artBoxH = 0;
static const size_t kMaxMarks = 60000;

static Market* market(int id) {
  for (auto& m : g_markets) if (m.id == id) return &m;
  g_markets.push_back(Market{});
  g_markets.back().id = id;
  return &g_markets.back();
}

static void tapeAge(Market& m) {
  const double now = emscripten_get_now() / 1000.0;
  if (m.tapeT > 0) {
    const double k = std::exp(-(now - m.tapeT) / 6.0);
    m.tapeBuy *= k; m.tapeSell *= k; m.tapeN *= k;
  }
  m.tapeT = now;
}

EM_JS(int, js_fav_get, (char* buf, int cap), {
  var v = "";
  try { v = localStorage.getItem("nd.fav") || ""; } catch (e) {}
  return stringToUTF8(v, buf, cap);
});
EM_JS(void, js_fav_set, (const char* val), { try { localStorage.setItem("nd.fav", UTF8ToString(val)); } catch (e) {} });
static bool favStored(const std::string& sym) {
  static std::string favs;
  static bool loaded = false;
  if (!loaded) { char b[512] = {0}; js_fav_get(b, sizeof b); favs = b; loaded = true; }
  return favs.find("," + sym + ",") != std::string::npos;
}
static void favSave() {
  std::string s = ",";
  for (auto& m : g_markets) if (m.fav && !m.symbol.empty()) s += m.symbol + ",";
  js_fav_set(s.c_str());
}

struct AssetClass { const char* base; const char* cls; };
static const AssetClass kAssetClass[] = {
  {"BTC", "Crypto"}, {"ETH", "Crypto"}, {"SOL", "Crypto"}, {"BNB", "Crypto"}, {"XRP", "Crypto"},
  {"DOGE", "Crypto"}, {"AVAX", "Crypto"}, {"LINK", "Crypto"}, {"SUI", "Crypto"}, {"HYPE", "Crypto"},
  {"AAPL", "Equities"}, {"NVDA", "Equities"}, {"TSLA", "Equities"}, {"MSFT", "Equities"}, {"AMZN", "Equities"},
  {"GOOGL", "Equities"}, {"META", "Equities"}, {"COIN", "Equities"},
  {"SPY", "Indices"}, {"QQQ", "Indices"},
  {"XAU", "Commodities"}, {"XAG", "Commodities"}, {"WTI", "Commodities"}, {"BRENT", "Commodities"},
  {"NATGAS", "Commodities"}, {"COPPER", "Commodities"}, {"XPT", "Commodities"},
};
static const char* kClassOrder[] = {"Crypto", "Equities", "Indices", "FX", "Commodities"};
static std::string assetClass(const std::string& symbol) {
  std::string base = symbol.substr(0, symbol.find('-'));
  for (auto& a : kAssetClass) if (base == a.base) return a.cls;
  return "Crypto";
}

enum { C_BG, C_PANEL, C_RAISED, C_HOVER, C_LINE, C_INK, C_DIM, C_ACCENT, C_ON_ACCENT, C_BUY, C_ON_BUY, C_SELL, C_ON_SELL, C_WARN, C_FX1, C_FX2, C_COUNT };
static Color T[C_COUNT] = {
  hexColor(0x08090D), hexColor(0x10121A), hexColor(0x1A1D28), hexColor(0x232736), hexColor(0x1E2130),
  hexColor(0xECEDF5), hexColor(0x8D91A6), hexColor(0xB6A1FF), hexColor(0x140B33), hexColor(0x3DDBA4),
  hexColor(0x03180F), hexColor(0xFF5C7A), hexColor(0x2A0610), hexColor(0xF5C451), hexColor(0xA78BFA), hexColor(0x4FD1E8),
};
static float g_rs = 0.5f;
static float g_rowH = 22.0f;
static float g_trowH = 38.0f;
static bool g_light = false;
static bool g_themeDirty = true;
static bool g_hidden = false;

static bool g_busy = false;
static bool g_busyLast = true;
static double g_wakeAt = 0;
static bool g_dirty = true;
static double g_drawnAt = 0;
static constexpr double kIdleFrame = 0.25;

static constexpr double kFieldFrame = 0.031;
static bool g_fieldLive = false;
static bool g_skipped = false;
static void wake() { g_wakeAt = emscripten_get_now() / 1000.0; }
static bool g_layoutCached = false;
static float g_sideLeft = 0, g_sideWidth = 0, g_topRightWidth = 0;

static float R(float px) { return px * g_rs; }

static float Rd(float px) { return R(px * 2.0f); }
static Color mix(Color fg, Color bg, float a) {
  return {fg.r * a + bg.r * (1 - a), fg.g * a + bg.g * (1 - a), fg.b * a + bg.b * (1 - a), 1.0f};
}
static Color over(int slot, float a) { return mix(T[slot], T[C_PANEL], a); }

extern "C" {
EMSCRIPTEN_KEEPALIVE void ui_market(int id, const char* symbol, double tickUsd, double lot, double mark, double index) {
  Market* m = market(id);
  if (m->symbol != symbol) { m->symbol = symbol; m->fav = favStored(m->symbol); }
  m->tickUsd = tickUsd;
  m->lot = lot;
  m->index = index;
  if (mark > 0 && mark != m->mark) {
    if (m->mark > 0) m->dir = mark > m->mark ? 1 : -1;
    m->mark = mark;
    m->marks.push_back({emscripten_date_now(), mark});
    while (m->marks.size() > kMaxMarks) m->marks.pop_front();
  }
}
EMSCRIPTEN_KEEPALIVE void ui_market_info(int id, double qptl, double oiLots, double volLots, double trades24) {
  Market* m = market(id);
  m->qptl = qptl; m->oiLots = oiLots; m->volLots = volLots; m->trades24 = trades24;
}
EMSCRIPTEN_KEEPALIVE void ui_tiers_clear(int id) { market(id)->tiers.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_tier(int id, double maxUsd, double imBps, double mmBps, double lev) {
  market(id)->tiers.push_back({maxUsd, imBps, mmBps, lev});
}
EMSCRIPTEN_KEEPALIVE void ui_book_clear(int id) { market(id)->bids.clear(); market(id)->asks.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_level(int id, int ask, double px, double qty) {
  (ask ? market(id)->asks : market(id)->bids).push_back({px, qty});
}
EMSCRIPTEN_KEEPALIVE void ui_trades_clear(int id) { market(id)->trades.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_trade(int id, double px, double qty, int buy, double t) {
  market(id)->trades.push_back({px, qty, t, buy != 0});
}
EMSCRIPTEN_KEEPALIVE void ui_live_trade(int id, double px, double qty, int buy, double t) {
  if (px <= 0 || qty <= 0) return;
  Market* m = market(id);
  m->liveTrades.push_back({px, qty, t > 0 ? t : emscripten_date_now(), buy != 0});
  tapeAge(*m);
  (buy ? m->tapeBuy : m->tapeSell) += px * qty;
  m->tapeN += 1;
  while (m->liveTrades.size() > 8000) m->liveTrades.pop_front();
}
EMSCRIPTEN_KEEPALIVE void ui_sources_clear(int id) { market(id)->sources.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_source(int id, const char* name, double usd, int used, double weight, double ageMs) {
  market(id)->sources.push_back({name, usd, used != 0, weight, ageMs});
}
EMSCRIPTEN_KEEPALIVE void ui_positions_clear() { g_positions.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_position(int id, double size, double entry, double liq, double im, double funding, double lev, int isolated) {
  g_positions.push_back({id, size, entry, liq, im, funding, lev, isolated != 0});
}
EMSCRIPTEN_KEEPALIVE void ui_stats(int id, double chg, double chgPct, double hi, double lo, double volUsd, double oiUsd, double fundingPpmH, double maxLev) {
  Market* m = market(id);
  m->hasStats = true;
  m->chg = chg; m->chgPct = chgPct; m->hi24 = hi; m->lo24 = lo; m->volUsd = volUsd; m->oiUsd = oiUsd;
  m->fundingPpmH = fundingPpmH; m->maxLev = maxLev;
  double now = emscripten_date_now();
  if (now - m->lastFundingT >= 1000) {
    m->lastFundingT = now;
    m->funding.push_back({now, fundingPpmH});
    while (m->funding.size() > 20000) m->funding.pop_front();
  }
}
EMSCRIPTEN_KEEPALIVE void ui_hist_clear(int id, double ivMs) {
  Market* m = market(id);
  m->hist.clear();
  m->histIv = ivMs;
  m->histSrc = g_priceSource;
  m->histAsOf = 0;
}
EMSCRIPTEN_KEEPALIVE void ui_hist_source(int id, int src) { market(id)->histSrc = src; }
EMSCRIPTEN_KEEPALIVE void ui_hist_asof(int id, double asOf) { market(id)->histAsOf = asOf; }
EMSCRIPTEN_KEEPALIVE void ui_hist_candle(int id, double tMs, double o, double h, double l, double c, double v) {
  Market* m = market(id);
  if (m->histIv > 0 && o > 0 && h > 0 && l > 0 && c > 0) m->hist.push_back({std::floor(tMs / m->histIv), o, h, l, c, v, 0});
}
EMSCRIPTEN_KEEPALIVE void ui_hist_candle_ex(int id, double tMs, double o, double h, double l, double c, double v, double bv) {
  Market* m = market(id);
  if (m->histIv > 0 && o > 0 && h > 0 && l > 0 && c > 0) m->hist.push_back({std::floor(tMs / m->histIv), o, h, l, c, v, bv});
}

EMSCRIPTEN_KEEPALIVE void ui_hist_tail(int id, double tMs, double o, double h, double l, double c, double v, double bv) {
  Market* m = market(id);
  if (m->histIv <= 0 || !(o > 0 && h > 0 && l > 0 && c > 0)) return;
  const Candle k{std::floor(tMs / m->histIv), o, h, l, c, v, bv};
  for (size_t i = m->hist.size(); i-- > 0;) {
    if (m->hist[i].t == k.t) { m->hist[i] = k; return; }
    if (m->hist[i].t < k.t) { m->hist.insert(m->hist.begin() + (std::ptrdiff_t)i + 1, k); return; }
  }
  m->hist.insert(m->hist.begin(), k);
}
EMSCRIPTEN_KEEPALIVE void ui_history_clear() { g_hOrders.clear(); g_hFills.clear(); g_hFunding.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_hist_order(double id, int mk, int buy, double px, double qty, double filled, double t,
                                        const char* status, const char* reason, const char* kind, const char* tif,
                                        const char* cls, double trig, double avg) {
  g_hOrders.push_back({id, mk, buy != 0, px, qty, filled, t, status, reason, kind, tif, cls, trig, avg});
}
EMSCRIPTEN_KEEPALIVE void ui_hist_fill(double seq, double id, double t, int mk, int buy, int rpi, int maker, double px, double qty) {
  g_hFills.push_back({seq, id, t, mk, buy != 0, rpi != 0, maker != 0, px, qty});
}
EMSCRIPTEN_KEEPALIVE void ui_fill_info(double seq, double bestBid, double bestAsk, int status, double batch) {
  g_fillInfo[seq] = {bestBid, bestAsk, status, batch};
}
EMSCRIPTEN_KEEPALIVE void ui_hist_funding(double t, int mk, double amount) { g_hFunding.push_back({t, mk, amount}); }
EMSCRIPTEN_KEEPALIVE void ui_proofs(int l1, double batches, double provenSeq, double headSeq, double block, double lag) {
  g_l1 = l1 != 0; g_batches = batches; g_provenSeq = provenSeq; g_headSeq = headSeq; g_block = block; g_lag = lag;
}
EMSCRIPTEN_KEEPALIVE void ui_orders_clear() { g_orders.clear(); }
EMSCRIPTEN_KEEPALIVE void ui_order(double oid, int id, int buy, double px, double remaining, int rpi, double placed,
                                   double qty, double filled, int post) {
  g_orders.push_back({oid, id, buy != 0, px, remaining, rpi != 0, placed, qty, filled, post != 0});
}
EMSCRIPTEN_KEEPALIVE void ui_my_fill(int id, double px, double qty, int buy, int rpi) {
  g_myFills.push_front({id, px, qty, emscripten_date_now(), buy != 0, rpi != 0});
  while (g_myFills.size() > 200) g_myFills.pop_back();
}
EMSCRIPTEN_KEEPALIVE void ui_log(const char* line) {
  g_log.push_front(line);
  while (g_log.size() > 80) g_log.pop_back();
}
EMSCRIPTEN_KEEPALIVE void ui_status(const char* s) { g_status = s; }
EMSCRIPTEN_KEEPALIVE void ui_ack(double ms) { g_ackMs = ms; }
EMSCRIPTEN_KEEPALIVE void ui_select(int id) { g_selected = id; }
EMSCRIPTEN_KEEPALIVE void ui_color(int slot, unsigned rgb) {
  if (slot >= 0 && slot < C_COUNT) { T[slot] = hexColor(rgb); g_themeDirty = true; }
}
EMSCRIPTEN_KEEPALIVE void ui_style(double radiusScale, double rowH, double tableRowH, int light) {
  g_rs = (float)radiusScale;
  g_rowH = (float)rowH;
  g_trowH = (float)tableRowH;
  g_light = light != 0;
}
}

static int stepDecimals(double step) {
  if (step >= 1) return 0;
  return std::min(8, (int)std::ceil(-std::log10(step) - 1e-9));
}
static int priceDecimals(const Market& m) { return stepDecimals(m.tickUsd); }
static int sizeDecimals(const Market& m) { return stepDecimals(m.lot); }

static std::string fmtNum(double v, int dec) {
  char raw[64];
  std::snprintf(raw, sizeof raw, "%.*f", dec, std::fabs(v));
  std::string s(raw), out;
  size_t dot = s.find('.');
  std::string ip = dot == std::string::npos ? s : s.substr(0, dot);
  for (size_t i = 0; i < ip.size(); ++i) {
    if (i && (ip.size() - i) % 3 == 0) out += ',';
    out += ip[i];
  }
  if (dot != std::string::npos) out += s.substr(dot);
  bool zero = true;
  for (char c : out) if (c >= '1' && c <= '9') zero = false;
  return (v < 0 && !zero ? "-" : "") + out;
}
static std::string trimZeros(std::string s) {
  if (s.find('.') == std::string::npos) return s;
  while (s.back() == '0') s.pop_back();
  if (s.back() == '.') s.pop_back();
  return s;
}
static std::string sgn(double v, int dec) {
  std::string a = fmtNum(std::fabs(v), dec);
  bool zero = a.find_first_of("123456789") == std::string::npos;
  return (v >= 0 || zero ? "+" : "-") + a;
}
static std::string usd(const Market& m, double ticks) { return fmtNum(ticks * m.tickUsd, priceDecimals(m)); }
static std::string size(const Market& m, double lots) { return fmtNum(lots * m.lot, sizeDecimals(m)); }
static std::string money(double v) { return (v < 0 ? "-$" : "$") + fmtNum(std::fabs(v), 2); }
static std::string signedMoney(double v) { return (v < 0 ? "-$" : "+$") + fmtNum(std::fabs(v), 2); }
static std::string compactUsd(double v) {
  double a = std::fabs(v);
  std::string s = a >= 1e9 ? fmtNum(a / 1e9, 1) + "B" : a >= 1e6 ? fmtNum(a / 1e6, 1) + "M" : a >= 1e3 ? fmtNum(a / 1e3, 1) + "K" : fmtNum(a, 2);
  return (v < 0 ? "-$" : "$") + s;
}
static std::string fundingPct(double ppmH) { return sgn(ppmH / 1e4, 4) + "%"; }
static std::string coin(const Market& m) { return m.symbol.substr(0, m.symbol.find('-')); }
static std::string clock(double ms, bool seconds) {
  if (ms <= 0) return "";
  time_t tt = (time_t)(ms / 1000.0);
  struct tm* lt = localtime(&tt);
  char b[16];
  if (!lt) return "";
  strftime(b, sizeof b, seconds ? "%H:%M:%S" : "%H:%M", lt);
  return b;
}
static std::string dayLabel(double ms) {
  time_t tt = (time_t)(ms / 1000.0);
  struct tm* lt = localtime(&tt);
  char b[16];
  if (!lt) return "";
  strftime(b, sizeof b, "%b %d", lt);
  std::string s = b;
  if (s.size() > 4 && s[4] == '0') s.erase(4, 1);
  return s;
}

static Renderer g_renderer;
static DrawList g_dl;
static bool g_inited = false;
static int g_faceUi = 0, g_faceMed = 0, g_faceBold = 0, g_faceMono = 0, g_faceMonoMed = 0;
static const float kBaseFont = 16.0f;

enum { K_MARKET, K_PRICE, K_CANCEL, K_CLOSE, K_INTERVAL, K_MODE, K_PSRC, K_BOOKTAB, K_TAB, K_CANCEL_ALL, K_RECEIPT,
       K_PVIEW, K_PTAB, K_SHEET, K_NAV, K_IND, K_CVIEW, K_BOOKVIEW, K_GROUP, K_ONLY, K_EXPORT, K_CLOSE_ALL,
       K_CLOSE_LIMIT, K_EDIT, K_FAV, K_CUSTOM, K_PMARKETS, K_GROUP_ITEM, K_LIVE, K_IND_ITEM, K_IND_STEP,
       K_IND_BG, K_FILLMK, K_MKT_MENU, K_MKT_ITEM, K_MKT_CLASS, K_MKT_BG, K_NONE };
static int g_pView = 0, g_pTab = 1;
struct Hit { Rect r; int kind; int a; double v; };
static std::vector<Hit> g_hits;
static float g_mouseX = -1, g_mouseY = -1;
static Rect g_scrollRect;
static Rect g_bottomRect;
static Rect g_scrollTrackRect;
static Rect g_scrollThumbRect;
static float g_scroll = 0, g_scrollMax = 0;
static float g_scrollTarget = 0;
static double g_scrollActive = -10;
static bool g_scrollDrag = false;
static float g_scrollGrabY = 0;
static Rect g_splitRect;
static float g_lowerHFrac = 0.36f;
static bool g_splitLoaded = false;
static bool g_splitDrag = false;
static float g_workY = 0, g_workH = 0;
static bool g_mouseDown = false;

static Rect g_menuBlock[2];
static bool g_inMenu = false;
static bool hot(Rect r) {
  if (!g_inMenu)
    for (auto& b : g_menuBlock) if (b.w > 0 && b.contains(g_mouseX, g_mouseY)) return false;
  return r.contains(g_mouseX, g_mouseY);
}
static void hit(Rect r, int kind, int a = 0, double v = 0) { g_hits.push_back({r, kind, a, v}); }

EM_JS(void, js_sfx, (const char* name), { if (window.ndSfx) { try { window.ndSfx(UTF8ToString(name)); } catch (e) {} } });

static bool g_motion = true;
static bool g_glow = true;
static int g_backdrop = 1;

static const float kGlass = 0.78f;
static const float kGlassLight = 0.84f;
static double g_now = 0;
static float g_dt = 0;
static unsigned g_frame = 1;

struct Tween { double v = 0, target = 0, aux = 0; unsigned seen = 0; };
struct IdHash { size_t operator()(uint64_t k) const { return (size_t)(k ^ (k >> 32)); } };
static std::unordered_map<uint64_t, Tween, IdHash> g_tweens;

enum : uint64_t { A_HOVER = 1, A_PRESS, A_ON, A_FLASH, A_WATCH, A_BAR, A_FADE, A_SLIDE, A_SIZE, A_CHART };

static uint64_t key(uint64_t ns, uint64_t a = 0, uint64_t b = 0) {
  uint64_t h = ns * 0x9E3779B97F4A7C15ull;
  h = (h ^ a) * 0xBF58476D1CE4E5B9ull;
  h ^= h >> 29;
  h = (h ^ b) * 0x94D049BB133111EBull;
  return h ^ (h >> 32);
}
static uint64_t bits(double v) { uint64_t u; std::memcpy(&u, &v, sizeof u); return u; }

static float clamp01(float t) { return t < 0 ? 0 : t > 1 ? 1 : t; }
static float ease(float t) { float u = 1 - clamp01(t); return 1 - u * u * u; }
static Color blend(Color a, Color b, float t) {
  return {a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, a.a + (b.a - a.a) * t};
}
static Color fade(Color c, float a) { return {c.r, c.g, c.b, c.a * a}; }

static const Color kWhite{1, 1, 1, 1};

static Tween& tween(uint64_t k, double init, bool* fresh = nullptr) {
  auto it = g_tweens.find(k);
  if (it == g_tweens.end()) {
    Tween t;
    t.v = t.target = init;
    it = g_tweens.emplace(k, t).first;
    if (fresh) *fresh = true;
  }
  return it->second;
}
static double animD(uint64_t k, double target, float ms = 150, double from = NAN) {
  Tween& t = tween(k, std::isnan(from) ? target : from);
  t.target = target;
  if (!g_motion) t.v = target;
  else if (t.seen != g_frame && t.v != target) {
    t.v += (target - t.v) * (1.0 - std::exp(-4.6 * g_dt * 1000.0 / ms));
    if (std::fabs(target - t.v) < 0.004 * std::max(1.0, std::fabs(target) * 0.01)) t.v = target;
  }
  if (t.v != target) g_busy = true;
  t.seen = g_frame;
  return t.v;
}
static float anim(uint64_t k, double target, float ms = 150, double from = NAN) { return (float)animD(k, target, ms, from); }
static void kick(uint64_t k, double v = 1) {
  if (!g_motion) return;
  Tween& t = tween(k, 0);
  t.v = v;
  t.target = 0;
  t.seen = g_frame;
}
static float flash(uint64_t k, float ms = 600) {
  auto it = g_tweens.find(k);
  if (it == g_tweens.end()) return 0;
  Tween& t = it->second;
  if (!g_motion) t.v = 0;
  else if (t.seen != g_frame && t.v != 0) {
    double step = g_dt * 1000.0 / ms;
    t.v = t.v > 0 ? std::max(0.0, t.v - step) : std::min(0.0, t.v + step);
  }
  if (t.v != 0) g_busy = true;
  t.seen = g_frame;
  return (float)t.v;
}
static int watch(uint64_t k, double value) {
  bool fresh = false;
  Tween& t = tween(k, 0, &fresh);
  t.seen = g_frame;
  if (fresh) { t.aux = value; return 2; }
  if (t.aux == value) return 0;
  int dir = value > t.aux ? 1 : -1;
  t.aux = value;
  return dir;
}

struct Slide { Rect from, cur; int id = -1; double t0 = -1e9; unsigned seen = 0; };
static std::unordered_map<uint64_t, Slide, IdHash> g_slides;
static Rect slide(uint64_t group, int id, Rect to, float ms = 200) {
  auto it = g_slides.find(group);
  if (it == g_slides.end()) {
    Slide s;
    s.from = s.cur = to;
    s.id = id;
    it = g_slides.emplace(group, s).first;
  }
  Slide& s = it->second;
  bool stale = g_frame - s.seen > 2;
  s.seen = g_frame;
  if (!g_motion || stale) { s.id = id; s.cur = to; s.t0 = -1e9; return to; }
  if (s.id != id) { s.from = s.cur; s.id = id; s.t0 = g_now; }
  float p = (float)((g_now - s.t0) * 1000.0 / ms);
  if (p >= 1) s.cur = to;
  else {
    g_busy = true;
    float e = ease(p);
    s.cur = {s.from.x + (to.x - s.from.x) * e, s.from.y + (to.y - s.from.y) * e, s.from.w + (to.w - s.from.w) * e, s.from.h + (to.h - s.from.h) * e};
  }
  return s.cur;
}

static void pruneMotion() {
  if (g_frame % 128) return;
  for (auto it = g_tweens.begin(); it != g_tweens.end();) it = g_frame - it->second.seen > 400 ? g_tweens.erase(it) : std::next(it);
  for (auto it = g_slides.begin(); it != g_slides.end();) it = g_frame - it->second.seen > 400 ? g_slides.erase(it) : std::next(it);
  if (g_tweens.size() > 8192) g_tweens.clear();
}

static uint64_t g_pressKey = 0;
static uint64_t hitKey(int kind, int a, double v) { return key(A_PRESS, ((uint64_t)(unsigned)kind << 32) | (unsigned)a, bits(v)); }
struct Fb { Rect r; float hover, press; };
static Fb fb(Rect r, int kind, int a = 0, double v = 0, const Rect* hotR = nullptr) {
  uint64_t k = hitKey(kind, a, v);
  float h = anim(k ^ 0x5bd1e9955bd1e995ull, hot(hotR ? *hotR : r) ? 1.0 : 0.0, 120);
  float p;
  if (g_mouseDown && g_pressKey == k && g_motion) { kick(k); p = 1; }
  else p = flash(k, 170);
  return {r.inset(p * 1.0f), h, p};
}

struct Switcher { int shown = -1; float t = 1; bool in = false; };
static void switchStep(Switcher& s, int target) {
  if (s.shown < 0 || !g_motion) { s.shown = target; s.t = 1; s.in = false; return; }
  if (s.shown != target) {
    s.shown = target;
    s.t = 0;
    s.in = true;
  } else if (s.t < 1) {
    s.t = std::min(1.0f, s.t + g_dt / 0.11f);
  }
}
static float switchVeil(const Switcher& s) { return 1 - ease(s.t); }
static float switchRise(const Switcher& s) { return s.in ? std::round((1 - ease(s.t)) * 4.0f) : 0; }

static const float kEmPerHeight = 1.300f;

static const int W500 = 2;
static void font(DrawList& dl, float px, int bold = 0) {
  dl.setFont(bold == W500 ? g_faceMed : bold ? g_faceBold : g_faceUi);
  dl.setTextScale(px / kBaseFont * kEmPerHeight);
  dl.setTracking(0);
}

static void fontNum(DrawList& dl, float px, int bold = 0) {
  dl.setFont(bold ? g_faceMonoMed : g_faceMono);
  dl.setTextScale(px / kBaseFont * kEmPerHeight);
  dl.setTracking(-0.01f * px);
}
static void fontEm(DrawList& dl, float px, int bold, bool mono, float em) {
  if (mono) fontNum(dl, px, bold); else font(dl, px, bold);
  dl.setTracking(em * px);
}
static float textW(DrawList& dl, const std::string& s, float px = 12, int bold = 0) {
  font(dl, px, bold);
  return dl.measure(s.c_str());
}
static void label(DrawList& dl, Rect r, const std::string& s, Color c, float px = 12,
                  DrawList::Align a = DrawList::Left, int bold = 0, float pad = 0) {
  font(dl, px, bold);
  dl.textAligned(r, s.c_str(), c, a, pad);
}
static void labelFit(DrawList& dl, Rect r, const std::string& s, Color c, float px = 12, int bold = 0) {
  font(dl, px, bold);
  dl.textFit(r, s.c_str(), c);
}
static float textWEm(DrawList& dl, const std::string& s, float px, int bold, bool mono, float em) {
  fontEm(dl, px, bold, mono, em);
  return dl.measure(s.c_str());
}
static void labelEm(DrawList& dl, Rect r, const std::string& s, Color c, float px, DrawList::Align a, int bold, bool mono, float em) {
  fontEm(dl, px, bold, mono, em);
  dl.textAligned(r, s.c_str(), c, a);
}

[[maybe_unused]] static int utf8Step(const char*& p, char out[5]) {
  int n = 0;
  out[n++] = *p++;
  while ((*p & 0xC0) == 0x80 && n < 4) out[n++] = *p++;
  out[n] = 0;
  return n;
}
static float numW(DrawList& dl, const std::string& s, float px = 12, int bold = 0) {
  fontNum(dl, px, bold);
  return dl.measure(s.c_str());
}
static void num(DrawList& dl, Rect r, const std::string& s, Color c, float px = 12,
                DrawList::Align a = DrawList::Right, int bold = 0, float pad = 0) {
  fontNum(dl, px, bold);
  dl.textAligned(r, s.c_str(), c, a, pad);
}
static bool hasDigit(const std::string& s) {
  for (char c : s) if (c >= '0' && c <= '9') return true;
  return false;
}
static float anyW(DrawList& dl, const std::string& s, float px = 12, int bold = 0) {
  return hasDigit(s) ? numW(dl, s, px, bold) : textW(dl, s, px, bold);
}
static void any(DrawList& dl, Rect r, const std::string& s, Color c, float px = 12,
                DrawList::Align a = DrawList::Left, int bold = 0) {
  if (hasDigit(s)) num(dl, r, s, c, px, a, bold);
  else label(dl, r, s, c, px, a, bold);
}
struct Piece { std::string s; Color c; int bold; };
static float runs(DrawList& dl, float x, float y, float h, const std::vector<Piece>& ps, float px = 11) {
  for (auto& p : ps) {
    float w = anyW(dl, p.s, px, p.bold);
    any(dl, {x, y, w + 1, h}, p.s, p.c, px, DrawList::Left, p.bold);
    x += w;
  }
  return x;
}
static float runsW(DrawList& dl, const std::vector<Piece>& ps, float px = 11) {
  float w = 0;
  for (auto& p : ps) w += anyW(dl, p.s, px, p.bold);
  return w;
}

static bool defPal() { return T[C_PANEL].r == hexColor(0x0C1018).r && T[C_PANEL].g == hexColor(0x0C1018).g && T[C_PANEL].b == hexColor(0x0C1018).b; }
static Color ink2() { return defPal() ? hexColor(0xCBD2DE) : blend(T[C_DIM], T[C_INK], 0.62f); }
static Color ink3() { return defPal() ? hexColor(0xA6AFC0) : blend(T[C_DIM], T[C_INK], 0.27f); }
static Color navInk() { return defPal() ? hexColor(0x97A0B2) : blend(T[C_DIM], T[C_INK], 0.1f); }
static Color tagBg() { return defPal() ? hexColor(0x2A3140) : blend(T[C_RAISED], T[C_DIM], 0.12f); }
static Color rowHover() { return defPal() ? hexColor(0x10141C) : blend(T[C_PANEL], T[C_RAISED], 0.25f); }
static Color thBg() { return defPal() ? hexColor(0x0F1420) : blend(T[C_PANEL], T[C_RAISED], 0.2f); }
static Color muteInk() { return defPal() ? hexColor(0x6B758A) : blend(T[C_DIM], T[C_LINE], 0.35f); }
static Color sepInk() { return defPal() ? hexColor(0x1D2430) : T[C_LINE]; }
static Color hairline(float a) { return g_light ? T[C_LINE] : fade(kWhite, a); }
static Color black(float a) { return {0, 0, 0, a}; }

static bool fieldOn() { return g_backdrop != 0 && g_renderer.effectsEnabled(); }

struct Slab { Rect r; float rad, under; float frost = 4.5f, beads = 0.45f; };
static std::vector<Slab> g_slabs;
static Slab g_domSlabs[4];
static int g_domSlabN = 0;
static float g_ptrX = -1, g_ptrY = -1;

static std::vector<uint8_t> g_iconPixels;
static std::vector<std::string> g_iconNames;
static int g_iconW = 0, g_iconH = 0, g_iconCell = 0, g_iconImage = 0, g_iconCols = 1;
static bool g_iconDirty = false, g_iconReady = false;
static bool iconUV(const std::string& base, Rect& uv) {
  if (!g_iconReady) return false;
  for (size_t i = 0; i < g_iconNames.size(); ++i) {
    if (g_iconNames[i] != base) continue;
    const float pad = (g_iconCell - g_iconImage) * 0.5f;
    uv = {((float)(i % g_iconCols) * g_iconCell + pad) / g_iconW, ((float)(i / g_iconCols) * g_iconCell + pad) / g_iconH,
          (float)g_iconImage / g_iconW, (float)g_iconImage / g_iconH};
    return true;
  }
  return false;
}

static void cssShadow(DrawList& dl, Rect r, float rad, float blur, float dy, float spread, Color c) {
  Rect s{r.x - spread, r.y - spread, r.w + 2 * spread, r.h + 2 * spread};
  if (s.w <= 0 || s.h <= 0 || c.a <= 0) return;
  float sr = std::max(0.0f, rad + spread);
  if (blur <= 0.5f) { dl.rect({s.x, s.y + dy, s.w, s.h}, c, sr); return; }
  float k = blur;
  float fx = std::min(1.0f, s.w / (2 * k)), fy = std::min(1.0f, s.h / (2 * k));
  float ix = std::min(k, s.w * 0.5f), iy = std::min(k, s.h * 0.5f);
  Rect in{s.x + ix, s.y + iy, std::max(0.0f, s.w - 2 * k), std::max(0.0f, s.h - 2 * k)};
  dl.shadow(in, std::max(0.0f, sr - k), 2 * k, dy, fade(c, fx * fy));
}

static void topSheen(DrawList& dl, Rect r, float rad, Color c) {
  dl.rect({r.x + rad, r.y + (r.h > 2 ? 1.0f : 0.0f), std::max(0.0f, r.w - 2 * rad), 1}, c);
}

static void card(DrawList& dl, Rect r, float radius = 20, float under = 0.8f) {
  float rad = R(radius);
  bool full = !g_renderer.fastPath();
  const bool glass = fieldOn();
  if (glass && g_slabs.size() < 8 && r.w > 40 && r.h > 40) g_slabs.push_back({r, rad, under});
  if (g_light) {
    if (!glass) cssShadow(dl, r, rad, 2, 1, 0, black(0.06f));
    dl.rect(r, fade(T[C_PANEL], glass ? kGlassLight : 1.0f), rad);
    dl.rectOutline(r, T[C_LINE], 1.0f, rad);
    return;
  }
  if (full && !glass) cssShadow(dl, r, rad, 48, 24, -24, black(0.85f));

  if (glass) dl.rectOutline({r.x, r.y + 1, r.w, r.h}, black(0.5f), 1.0f, rad);
  else dl.rect({r.x, r.y + 1, r.w, r.h}, black(0.6f), rad);
  const float ga = glass ? kGlass : 1.0f;
  Color c0 = fade(defPal() ? hexColor(0x111621) : mix(kWhite, T[C_PANEL], 0.022f), ga);
  Color c1 = fade(defPal() ? hexColor(0x0D1119) : T[C_PANEL], ga);
  Color c2 = fade(defPal() ? hexColor(0x0A0D14) : mix({0, 0, 0, 1}, T[C_PANEL], 0.18f), ga);
  const float s = 120.0f;
  if (r.h <= s) {
    dl.rectGradientV(r, c0, blend(c0, c1, r.h / s), rad);
  } else {

    dl.pushClip({r.x, r.y, r.w, s});
    dl.rectGradientV({r.x, r.y, r.w, s + rad}, c0, blend(c0, c1, (s + rad) / s), rad);
    dl.popClip();
    dl.pushClip({r.x, r.y + s, r.w, r.h - s});
    float lh = r.h - s;
    dl.rectGradientV({r.x, r.y + s - rad, r.w, lh + rad}, blend(c1, c2, -rad / lh), c2, rad);
    dl.popClip();
  }
  topSheen(dl, r, rad, fade(kWhite, 0.05f));
  dl.rectOutline(r.inset(1), black(0.25f), 1.0f, std::max(0.0f, rad - 1));
  float hv = anim(key(A_HOVER, 7000, bits((double)r.x) ^ (bits((double)r.w) << 1)), hot(r) ? 1.0 : 0.0, 200);
  dl.rectOutline(r, fade(kWhite, 0.06f + 0.03f * hv), 1.0f, rad);
}

static const float kHeadH = 42;
static void panelHead(DrawList& dl, Rect r, float radius = 20) {
  float rad = R(radius);
  Rect h{r.x + 1, r.y + 1, r.w - 2, kHeadH - 1};
  if (!g_light) {
    dl.pushClip(h);
    float t = (h.h + rad) / h.h;
    dl.rectGradientV({h.x, h.y, h.w, h.h + rad}, fade(kWhite, 0.03f), fade(kWhite, std::max(0.0f, 0.03f + (0.005f - 0.03f) * t)), std::max(0.0f, rad - 1));
    dl.popClip();
  }
  dl.rect({r.x + 1, r.y + kHeadH - 1, r.w - 2, 1}, hairline(0.05f));
  if (!g_light) dl.rect({r.x + 1, r.y + kHeadH, r.w - 2, 1}, black(0.45f));
}

static void ambient(DrawList& dl, float W, float H) {
  if (g_light || fieldOn()) return;
  Color a = T[C_ACCENT];

  float cx = W * 0.78f, cy = -H * 0.18f;
  dl.radialGradient({cx - 1400, cy - 700, 2800, 1400}, fade(a, 0.075f), fade(a, 0.0f), 0.0f, 0.62f);

  Color cool{70 / 255.0f, 110 / 255.0f, 200 / 255.0f, 1};
  cx = -W * 0.08f; cy = H * 1.18f;
  dl.radialGradient({cx - 1000, cy - 600, 2000, 1200}, fade(cool, 0.05f), fade(cool, 0.0f), 0.0f, 0.60f);
}

static float tabW(DrawList& dl, const std::string& text, bool mono = false, const std::string& count = "") {
  float w = mono ? numW(dl, text, 12, W500) : textW(dl, text, 12, W500);
  if (!count.empty()) w += textW(dl, " ", 12, W500) + 3 + numW(dl, count, 12, W500);
  return std::round(w + 20);
}
static void tabChip(DrawList& dl, Rect r, float artRadius = 6) {
  float rad = Rd(artRadius);
  if (g_light) { dl.rect(r, blend(T[C_RAISED], T[C_ACCENT], 0.12f), rad); return; }
  cssShadow(dl, r, rad, 2, 1, 0, black(0.5f));
  if (defPal()) dl.rectGradientV(r, hexColor(0x262D3B), hexColor(0x1B2130), rad);
  else dl.rectGradientV(r, blend(mix(kWhite, T[C_RAISED], 0.04f), T[C_ACCENT], 0.17f), blend(T[C_RAISED], T[C_ACCENT], 0.09f), rad);
  topSheen(dl, r, rad, fade(blend(kWhite, T[C_ACCENT], 0.5f), 0.11f));
}
static float tab(DrawList& dl, float x, float y, const std::string& text, bool active, int kind, int a,
                 bool mono = false, const std::string& count = "", float h = 28, bool slides = true) {
  float w = tabW(dl, text, mono, count);
  Rect r{std::round(x), std::round(y), w, h};
  Fb f = fb(r, kind, a);
  if (active) tabChip(dl, slides ? slide(key(A_SLIDE, (uint64_t)kind), a, r) : r);
  else if (f.hover > 0.01f || f.press > 0.01f)
    dl.rect(f.r, g_light ? fade(T[C_RAISED], 0.6f * f.hover) : fade(kWhite, 0.045f * f.hover + 0.03f * f.press), Rd(6));
  float on = anim(key(A_ON, (uint64_t)kind, (uint64_t)a), active ? 1.0 : 0.0, 120);
  Color tc = blend(T[C_DIM], T[C_INK], std::max(on, f.hover));
  float tw = mono ? numW(dl, text, 12, W500) : textW(dl, text, 12, W500);
  if (mono) num(dl, {r.x + 10, r.y, tw + 1, h}, text, tc, 12, DrawList::Left, W500);
  else label(dl, {r.x + 10, r.y, tw + 1, h}, text, tc, 12, DrawList::Left, W500);
  if (!count.empty()) {
    float cx = r.x + 10 + tw + textW(dl, " ", 12, W500) + 3;
    num(dl, {cx, r.y, w, h}, count, T[C_DIM], 12, DrawList::Left, W500);
  }
  hit(r, kind, a);
  return w;
}

static void ghostFace(DrawList& dl, Rect b, float hv, float press = 0) {
  float rad = Rd(7);
  if (g_light) {
    dl.rect(b, blend(T[C_PANEL], T[C_RAISED], 0.5f + 0.5f * hv - 0.3f * press), rad);
    dl.rectOutline(b, blend(T[C_LINE], T[C_DIM], 0.5f * hv), 1.0f, rad);
    return;
  }
  cssShadow(dl, b, rad, 2 + 4 * hv * (1 - press), 1 + hv * (1 - press), 0, black(0.4f));
  float lift = hv * (1 - 0.8f * press);
  dl.rectGradientV(b, fade(kWhite, 0.04f + 0.055f * lift), fade(kWhite, 0.012f + 0.03f * lift), rad);
  if (press > 0.01f) dl.rect(b, black(0.22f * press), rad);
  topSheen(dl, b, rad, fade(kWhite, 0.05f + 0.04f * lift));
  dl.rectOutline(b, fade(kWhite, 0.08f + 0.09f * hv), 1.0f, rad);
}
static void ghost(DrawList& dl, Rect b, const std::string& text, int kind, int a = 0, double v = 0,
                  float px = 12, bool mono = false, const Rect* hotR = nullptr) {
  Fb f = fb(b, kind, a, v, hotR);
  float hv = std::max(f.hover, f.press);
  ghostFace(dl, f.r, hv, f.press);
  Color tc = blend(ink2(), T[C_INK], hv);
  if (mono) num(dl, b, text, tc, px, DrawList::Center, W500);
  else label(dl, b, text, tc, px, DrawList::Center, W500);
  Rect hr = hotR ? *hotR : b;
  if (hr.h > 0) hit(hr, kind, a, v);
}
static float ghostW(DrawList& dl, const std::string& text, float px = 12, bool mono = false) {
  return std::round((mono ? numW(dl, text, px, W500) : textW(dl, text, px, W500)) + 22);
}

static void veil(DrawList& dl, Rect r, float a, float radius = 0, bool squareTop = false) {
  if (a <= 0.01f) return;
  Color vc = fade(T[C_PANEL], std::min(1.0f, a));
  dl.breakCmd();
  if (squareTop && radius > 0.5f && r.h > radius * 2) {
    float splitY = r.y + r.h - radius;
    dl.rect({r.x, r.y, r.w, splitY - r.y}, vc, 0);
    dl.pushClip({r.x, splitY, r.w, radius});
    dl.rect(r, vc, radius);
    dl.popClip();
  } else {
    dl.rect(r, vc, radius);
  }
  dl.breakCmd();
}

static Color priceFlash(uint64_t id, double value, Color rest, float ms = 700) {
  int ch = watch(key(A_WATCH, 100, id), value);
  if (ch == 1 || ch == -1) kick(key(A_FLASH, 100, id), ch);
  float f = flash(key(A_FLASH, 100, id), ms);
  if (f == 0) return rest;
  return blend(rest, f > 0 ? T[C_BUY] : T[C_SELL], std::min(1.0f, std::fabs(f) * 1.7f));
}

static void emptyState(DrawList& dl, Rect area, const std::string& title, const std::string& hint) {
  bool two = area.h >= 44 && !hint.empty();
  bool tile = false;
  float h = (tile ? 40.0f : 0.0f) + 18 + (two ? 19.0f : 0.0f);
  float y = std::round(area.y + (area.h - h) * 0.5f);
  if (tile) {
    Rect t{std::round(area.x + area.w * 0.5f) - 15, y, 30, 30};
    dl.rect(t, T[C_RAISED], R(10));
    dl.rectOutline(t, T[C_LINE], 1.0f, R(10));
    for (int i = 0; i < 3; ++i) dl.rect({t.x + 8, t.y + 9 + i * 5.0f, i == 2 ? 8.0f : 14.0f, 2}, T[C_DIM], 1);
    y += 40;
  }
  label(dl, {area.x + 12, y, area.w - 24, 18}, title, T[C_INK], 12, DrawList::Center, true);
  if (two) label(dl, {area.x + 12, y + 20, area.w - 24, 15}, hint, T[C_DIM], 11, DrawList::Center);
}

static void scrollThumb(DrawList& dl, Rect area, float content) {
  g_scrollTrackRect = {0, 0, 0, 0};
  g_scrollThumbRect = {0, 0, 0, 0};
  if (g_scrollMax <= 0) return;
  if (g_scroll > 2.0f) {
    float a = std::min(1.0f, g_scroll / 16.0f);
    for (int i = 0; i < 8; ++i) {
      float t = 1.0f - (float)i / 8.0f;
      dl.rect({area.x, area.y + i * 2.0f, area.w, 2.0f}, fade(T[C_PANEL], t * t * 0.92f * a));
    }
  }
  if (g_scroll < g_scrollMax - 2.0f) {
    float a = std::min(1.0f, (g_scrollMax - g_scroll) / 16.0f);
    for (int i = 0; i < 8; ++i) {
      float t = 1.0f - (float)i / 8.0f;
      dl.rect({area.x, area.y + area.h - 2.0f - i * 2.0f, area.w, 2.0f}, fade(T[C_PANEL], t * t * 0.92f * a));
    }
  }
  Rect track{area.x + area.w - 13.0f, area.y + 4.0f, 11.0f, std::max(1.0f, area.h - 8.0f)};
  g_scrollTrackRect = track;
  bool over = area.contains(g_mouseX, g_mouseY) || g_scrollDrag;
  bool near = g_scrollDrag || track.contains(g_mouseX, g_mouseY);
  float vis = anim(key(A_FADE, 10), near || g_now - g_scrollActive < 1.2 ? 1.0 : over ? 0.72 : 0.45, 180);
  float w = anim(key(A_FADE, 11), near ? 6.5 : 4.0, 120);
  float th = std::max(28.0f, track.h * area.h / content);
  float ty = track.y + (track.h - th) * (g_scroll / g_scrollMax);
  g_scrollThumbRect = {area.x + area.w - 13.0f, ty - 2.0f, 13.0f, th + 4.0f};
  dl.breakCmd();
  if (near) dl.rect({area.x + area.w - 4.0f - w, track.y, w, track.h}, fade(T[C_LINE], 0.55f), w * 0.5f);
  Color thumbC = g_scrollDrag ? T[C_ACCENT] : near ? blend(T[C_DIM], T[C_INK], 0.45f) : T[C_DIM];
  dl.rect({area.x + area.w - 4.0f - w, ty, w, th}, fade(thumbC, (g_scrollDrag ? 0.9f : near ? 0.78f : 0.55f) * vis), w * 0.5f);
}

static void logo(DrawList& dl, float x, float y) {
  const float s = 20.0f / 24.0f, th = 4.5f * s;
  float xy[2 * 40];
  int n = 0;
  auto P = [&](float ux, float uy) { xy[2 * n] = x + ux * s; xy[2 * n + 1] = y + uy * s; ++n; };
  P(5.5f, 15);
  for (int i = 0; i <= 32; ++i) {
    float a = 3.14159265f * (1.0f - i / 32.0f);
    P(12 + 6.5f * std::cos(a), 11.5f - 6.5f * std::sin(a));
  }
  P(18.5f, 15);
  Rect l1{x + 3.25f * s, y + 17 * s, th, 4.5f * s}, l2{x + 16.25f * s, y + 17 * s, th, 4.5f * s};
  dl.polyline(xy, n, T[C_ACCENT], th);
  dl.rect(l1, T[C_INK]);
  dl.rect(l2, T[C_INK]);
}

static void star(DrawList& dl, float cx, float cy, float rad, bool fill, Color c) {
  float xs[11], ys[11];
  for (int i = 0; i < 10; ++i) {
    float a = -3.14159265f / 2 + i * 3.14159265f / 5;
    float rr = i % 2 ? rad * 0.48f : rad;
    xs[i] = cx + rr * std::cos(a);
    ys[i] = cy + rr * std::sin(a);
  }
  xs[10] = xs[0]; ys[10] = ys[0];
  if (fill) {
    for (float y = cy - rad; y < cy + rad; y += 0.5f) {
      float yc = y + 0.25f, hits[10];
      int n = 0;
      for (int i = 0; i < 10; ++i) {
        float y0 = ys[i], y1 = ys[i + 1];
        if ((yc >= y0 && yc < y1) || (yc >= y1 && yc < y0)) hits[n++] = xs[i] + (yc - y0) / (y1 - y0) * (xs[i + 1] - xs[i]);
      }
      std::sort(hits, hits + n);
      for (int i = 0; i + 1 < n; i += 2) dl.rectExact({hits[i], y, hits[i + 1] - hits[i], 0.5f}, c);
    }
  }
  float xy[22];
  for (int i = 0; i < 11; ++i) { xy[2 * i] = xs[i]; xy[2 * i + 1] = ys[i]; }
  dl.polyline(xy, 11, c, 1.2f);
}

static void ipath(DrawList& dl, float x, float y, float s, std::initializer_list<float> pts, Color c, float t = 1.5f) {
  float xy[32];
  int n = 0;
  for (auto it = pts.begin(); it != pts.end() && n < 32; ++it) xy[n++] = (n % 2 == 0 ? x : y) + *it * s;
  dl.polyline(xy, n / 2, c, t);
}
[[maybe_unused]] static void iconCandles(DrawList& dl, float x, float y, Color c) {
  float s = 13.0f / 16;
  ipath(dl, x, y, s, {5, 2, 5, 5}, c); ipath(dl, x, y, s, {5, 11, 5, 14}, c);
  ipath(dl, x, y, s, {11, 2, 11, 7}, c); ipath(dl, x, y, s, {11, 12, 11, 14}, c);
  dl.rectOutline({x + 3.2f * s, y + 5 * s, 3.6f * s, 6 * s}, c, 1.2f, 1);
  dl.rectOutline({x + 9.2f * s, y + 7 * s, 3.6f * s, 5 * s}, c, 1.2f, 1);
}
[[maybe_unused]] static void iconLine(DrawList& dl, float x, float y, Color c) {
  float s = 13.0f / 16;
  ipath(dl, x, y, s, {2, 11, 5.5f, 7, 8.5f, 9.5f, 14, 4}, c);
  ipath(dl, x, y, s, {2, 14, 14, 14}, c);
}

static void chevron(DrawList& dl, float x, float y, float size, Color c) {
  float s = size / 12;
  ipath(dl, x, y, s, {2.5f, 4.5f, 6, 8, 9.5f, 4.5f}, c, 1.7f);
}

static const char* kNav[6] = {"Trade", "Portfolio", "Pool", "Receipts", "Proofs", "Docs"};

[[maybe_unused]] static float rollNum(DrawList& dl, float x, Rect r, const std::string& s, Color c, float px, uint64_t slot = 901) {
  struct RollState { std::string prev, cur; };
  static std::unordered_map<uint64_t, RollState, IdHash> states;
  RollState& st = states[slot];
  if (s != st.cur) {
    st.prev = st.cur.empty() ? s : st.cur;
    st.cur = s;
    if (st.prev != st.cur) kick(key(A_FLASH, slot));
  }
  float f = flash(key(A_FLASH, slot), 420);
  float p = ease(1 - f);
  fontNum(dl, px, false);
  float w = numW(dl, st.cur, px);
  if (f <= 0 || st.prev.size() != st.cur.size()) {
    if (f > 0) {
      dl.pushClip(r);
      num(dl, {x, r.y - p * r.h * 0.6f, w + 1, r.h}, st.prev, mix(c, T[C_PANEL], 1 - p), px, DrawList::Left);
      num(dl, {x, r.y + (1 - p) * r.h * 0.6f, w + 1, r.h}, st.cur, mix(c, T[C_PANEL], p), px, DrawList::Left);
      dl.popClip();
    } else num(dl, {x, r.y, w + 1, r.h}, st.cur, c, px, DrawList::Left);
    return w;
  }
  dl.pushClip(r);
  float cx = x;
  for (size_t i = 0; i < st.cur.size(); ++i) {
    std::string a(1, st.cur[i]), o(1, st.prev[i]);
    float cw = numW(dl, a, px);
    if (a == o) num(dl, {cx, r.y, cw + 1, r.h}, a, c, px, DrawList::Left);
    else {
      float q = p;
      num(dl, {cx, r.y - q * r.h * 0.65f, cw + 1, r.h}, o, mix(c, T[C_PANEL], 1 - q), px, DrawList::Left);
      num(dl, {cx, r.y + (1 - q) * r.h * 0.65f, cw + 1, r.h}, a, mix(blend(c, T[C_BUY], 0.6f * (1 - q)), T[C_PANEL], q), px, DrawList::Left);
    }
    cx += cw;
  }
  dl.popClip();
  return w;
}

static void drawTopBar(DrawList& dl, Rect r, float W) {
  const float ba = fieldOn() ? 0.8f : 0.92f;
  if (g_light) dl.rect(r, fade(T[C_PANEL], fieldOn() ? 0.86f : 1.0f), 0);
  else {
    if (!g_renderer.fastPath()) {
      dl.pushClip({r.x, r.y + r.h, r.w, 60});
      cssShadow(dl, r, 0, 30, 10, -20, black(0.9f));
      dl.popClip();
    }
    if (defPal()) dl.rectGradientV(r, hexColor(0x101520, 0.92f), hexColor(0x080B11, 0.92f), 0);
    else dl.rectGradientV(r, fade(mix(kWhite, T[C_PANEL], 0.025f), ba), fade(mix({0, 0, 0, 1}, T[C_PANEL], 0.2f), ba), 0);
    dl.rect({r.x, r.y, r.w, 1}, fade(kWhite, 0.035f));
  }
  dl.rect({r.x, r.y + r.h - 1, r.w, 1}, hairline(0.05f));
  logo(dl, r.x + 16, r.y + (r.h - 20) * 0.5f);
  float ww = textWEm(dl, "neodymium", 15, true, false, -0.035f);
  labelEm(dl, {r.x + 45, r.y, ww + 4, r.h}, "neodymium", T[C_INK], 15, DrawList::Left, true, false, -0.035f);
  float trw = g_layoutCached ? g_topRightWidth : (float)js_topright_width();
  float right = W - 16 - trw - 18;
  float x = std::round(r.x + 45 + ww + 18);
  const float ih = 30;
  for (int i = 0; i < 6; ++i) {
    bool on = i == 0;
    float tw = textW(dl, kNav[i], 13, W500);
    float w = std::round(11 + tw + 11);
    if (x + w > right) break;
    Rect it{x, std::round(r.y + (r.h - ih) * 0.5f), w, ih};
    float h = on ? 0 : anim(key(A_HOVER, K_NAV, (uint64_t)i), hot(it) ? 1.0 : 0.0, 120);
    Color tc = on ? T[C_INK] : blend(navInk(), T[C_INK], h);
    float tx = it.x + 11;
    if (!on && h > 0.01f) dl.rect(it, g_light ? fade(T[C_RAISED], 0.6f * h) : fade(kWhite, 0.045f * h), Rd(7));
    if (on) {
      float rad = Rd(7);
      if (g_light) dl.rect(it, T[C_RAISED], rad);
      else {
        cssShadow(dl, it, rad, 2, 1, 0, black(0.45f));
        if (defPal()) dl.rectGradientV(it, hexColor(0x212837), hexColor(0x161B26), rad);
        else dl.rectGradientV(it, T[C_HOVER], mix({0, 0, 0, 1}, T[C_HOVER], 0.3f), rad);
        topSheen(dl, it, rad, fade(kWhite, 0.06f));
      }
    }
    label(dl, {tx, it.y, tw + 2, it.h}, kNav[i], tc, 13, DrawList::Left, W500);
    hit(it, K_NAV, i);
    x += w + 2;
  }
}

static bool g_mktOpen = false;
static Rect g_mktAnchor;
static unsigned g_mktAnchorSeen = 0;
static int g_mktTab = 0;
static std::string g_mktQuery;
static double g_mktTypedAt = 0;
static int g_mktCursor = -1;
static bool g_mktKeys = false;
static std::vector<int> g_mktList;
static int g_mktTop = 0;
static float g_mktWheel = 0;
static double maxLev(const Market& m) { return m.maxLev > 0 ? m.maxLev : m.tiers.empty() ? 0 : m.tiers[0].lev; }

[[maybe_unused]] static float levBadge(DrawList& dl, float x, float cy, const Market& m, Color bg) {
  double lev = maxLev(m);
  if (lev <= 0) return 0;
  std::string s = std::to_string((long long)std::llround(lev)) + "×";
  float w = std::round(numW(dl, s, 10, true) + 14);
  Rect b{std::round(x), std::round(cy - 8.5f), w, 17};
  dl.rect(b, mix(T[C_ACCENT], bg, 0.14f), R(5));
  num(dl, b, s, T[C_ACCENT], 10, DrawList::Center, true);
  return w;
}

struct CoinInfo { const char* base; const char* name; unsigned bg; const char* ini; };
static const CoinInfo kCoins[] = {
  {"BTC", "Bitcoin", 0xF7931A, "B"}, {"ETH", "Ether", 0x8EA2FF, "E"}, {"SOL", "Solana", 0x34E0A1, "S"},
  {"BNB", "BNB", 0xF3BA2F, "B"}, {"XRP", "XRP", 0x9AA4B2, "X"}, {"DOGE", "Dogecoin", 0xC2A633, "D"},
  {"AVAX", "Avalanche", 0xE84142, "A"}, {"LINK", "Chainlink", 0x2A5ADA, "L"}, {"SUI", "Sui", 0x4DA2FF, "S"},
  {"HYPE", "Hyperliquid", 0x7FE3D0, "H"}, {"AAPL", "Apple", 0xD6D9DE, "A"}, {"NVDA", "NVIDIA", 0x76B900, "N"},
  {"TSLA", "Tesla", 0xFF8A8A, "T"}, {"MSFT", "Microsoft", 0x7FBA00, "M"}, {"AMZN", "Amazon", 0xFF9900, "a"},
  {"GOOGL", "Alphabet", 0x4285F4, "G"}, {"META", "Meta", 0x0082FB, "M"}, {"COIN", "Coinbase", 0x0052FF, "C"},
  {"SPY", "S&P 500 ETF", 0x7CC4FF, "S"}, {"QQQ", "Nasdaq 100 ETF", 0x38BDF8, "Q"}, {"XAU", "Gold", 0xF5C451, "Au"},
  {"XAG", "Silver", 0xBFC7D2, "Ag"}, {"WTI", "WTI crude", 0xC9A27E, "W"}, {"BRENT", "Brent crude", 0x6FE3D2, "B"},
  {"NATGAS", "Natural gas", 0x4FA8F5, "G"}, {"COPPER", "Copper", 0xD0794A, "Cu"}, {"XPT", "Platinum", 0xC9D2DB, "Pt"},
};
static const CoinInfo* coinInfo(const Market& m) {
  std::string b = coin(m);
  for (auto& c : kCoins) if (b == c.base) return &c;
  return nullptr;
}

static void coinTile(DrawList& dl, Rect t, const Market& m, float px, float rad, bool big) {
  Rect uv;
  if (iconUV(coin(m), uv)) {
    dl.image(t, uv, t.w * 0.5f);
    return;
  }
  const CoinInfo* ci = coinInfo(m);
  Color bg = ci ? hexColor(ci->bg) : T[C_RAISED];
  Color ink = ci ? hexColor(big ? 0x1A0E00 : 0x0B0C0E) : T[C_INK];
  dl.rect(t, bg, rad);
  std::string ini = ci ? ci->ini : coin(m).substr(0, 1);
  float cx = t.x + t.w * 0.5f, cy = t.y + t.h * 0.5f;
  if (ci && ini == "E") {
    float u = px * 0.62f, th = std::max(1.5f, px * 0.13f);
    dl.rect({std::round(cx - u * 0.5f), std::round(cy - px * 0.36f), u, th}, ink);
    dl.rect({std::round(cx - u * 0.36f), std::round(cy - th * 0.5f), u * 0.72f, th}, ink);
    dl.rect({std::round(cx - u * 0.5f), std::round(cy + px * 0.36f - th), u, th}, ink);
    return;
  }
  label(dl, t, ini, ink, px, DrawList::Center, true);
  if (ci && ini == "B") {
    float bw = textW(dl, "B", px, true);
    float th = std::max(1.0f, px * 0.1f), lx = cx - bw * 0.5f + bw * 0.28f;
    for (float ox : {0.0f, bw * 0.3f}) {
      dl.rect({std::round(lx + ox), std::round(cy - px * 0.58f), th, px * 0.16f}, ink);
      dl.rect({std::round(lx + ox), std::round(cy + px * 0.42f), th, px * 0.16f}, ink);
    }
  }
}

static double lastPx(const Market& m, bool* buy = nullptr) {
  const Trade* t = nullptr;
  if (!m.liveTrades.empty()) t = &m.liveTrades.back();
  if (!m.trades.empty() && (!t || m.trades.front().t > t->t)) t = &m.trades.front();
  if (buy) *buy = t ? t->buy : m.dir >= 0;
  return t ? t->px : m.mark;
}

static const float kFavH = 35;
static const float kTickIcon = 22;
static float g_tickerOff = 0;
static void drawFavRow(DrawList& dl, Rect r) {
  dl.rect({r.x, r.y + r.h - 1, r.w, 1}, defPal() ? hexColor(0x141922) : T[C_LINE]);
  struct Chip { const Market* m; std::string cn, p, ch; float cw, pw, chw, w; };
  std::vector<Chip> chips;
  float total = 0;
  for (auto& fm : g_markets) {
    if (fm.symbol.empty()) continue;
    Chip c{&fm, coin(fm), fm.mark > 0 ? usd(fm, fm.mark) : "\xe2\x80\x94", "", 0, 0, 0, 0};
    if (fm.hasStats) c.ch = std::string(fm.chgPct < 0 ? "\xe2\x88\x92" : "+") + fmtNum(std::fabs(fm.chgPct), 2) + "%";
    c.cw = textW(dl, c.cn, 12, W500);
    c.pw = numW(dl, c.p, 12, W500);
    c.chw = c.ch.empty() ? 0 : numW(dl, c.ch, 12, W500);
    c.w = std::round(10 + kTickIcon + c.cw + 8 + c.pw + (c.chw > 0 ? 8 + c.chw : 0) + 10);
    total += c.w + 6;
    chips.push_back(std::move(c));
  }
  if (chips.empty()) return;
  Rect band{r.x, r.y, r.w, r.h - 1};
  bool hovered = hot(band);
  bool loop = g_motion && total > r.w - 24;
  if (loop && !hovered) {
    g_tickerOff = std::fmod(g_tickerOff + g_dt * 28.0f, total);
    g_busy = true;
  }
  if (!loop) g_tickerOff = 0;
  dl.pushClip(band);
  float x0 = r.x + 12 - (loop ? g_tickerOff : 0);
  for (int pass = 0; pass < (loop ? 3 : 1); ++pass) {
    float x = x0 + pass * total;
    for (const Chip& c : chips) {
      if (x > r.x + r.w) break;
      if (!loop && x + c.w > r.x + r.w - 12) break;
      if (x + c.w >= r.x) {
        const Market& fm = *c.m;
        Rect cr{std::round(x), r.y + 3, c.w, 28};
        Fb f = fb(cr, K_MARKET, (uint64_t)fm.id * 4 + (uint64_t)pass);
        float hv = std::max(f.hover, f.press);
        bool sel = fm.id == g_selected;
        if (sel || hv > 0.01f) dl.rect(cr, fade(defPal() ? hexColor(0x131823) : T[C_HOVER], sel ? std::max(0.75f, hv) : hv), Rd(6));
        const float tx = cr.x + 10 + kTickIcon;
        coinTile(dl, {cr.x + 9, cr.y + 6, 16, 16}, fm, 8, Rd(4), false);
        label(dl, {tx, cr.y, c.cw + 2, cr.h}, c.cn, T[C_INK], 12, DrawList::Left, W500);
        num(dl, {tx + c.cw + 8, cr.y, c.pw + 1, cr.h}, c.p, priceFlash((uint64_t)fm.id, fm.mark, ink3()), 12, DrawList::Left, W500);
        if (c.chw > 0) num(dl, {tx + c.cw + 8 + c.pw + 8, cr.y, c.chw + 1, cr.h}, c.ch, fm.chgPct >= 0 ? T[C_BUY] : T[C_SELL], 12, DrawList::Left, W500);
        hit(cr, K_MARKET, fm.id);
      }
      x += c.w + 6;
    }
  }
  if (loop) {

    dl.breakCmd();
    const float fw = 48;
    Color g = T[C_BG];
    dl.rectGradientH({r.x, band.y, fw, band.h}, g, fade(g, 0.0f));
    dl.rectGradientH({r.x + r.w - fw, band.y, fw, band.h}, fade(g, 0.0f), g);
  }
  dl.popClip();
}

static const float kStripH = 62;
static void kvSep(DrawList& dl, float x, float cy, float h) {
  dl.rect({std::round(x), std::round(cy - h * 0.5f), 1, std::round(h)}, hairline(0.055f));
}
static void drawMarketBar(DrawList& dl, Rect r) {
  if (!g_light) dl.rectGradientV(r, fade(kWhite, 0.022f), fade(kWhite, 0.004f), 0);
  else dl.rect(r, T[C_PANEL], 0);
  if (!g_light) dl.rect({r.x, r.y + r.h - 2, r.w, 1}, black(0.5f));
  dl.rect({r.x, r.y + r.h - 1, r.w, 1}, hairline(0.045f));
  Market* m = market(g_selected);
  const float cy = r.y + r.h * 0.5f;
  float x = r.x + 16;
  {
    std::string sym = m->symbol.empty() ? "\xe2\x80\x94" : m->symbol;
    const CoinInfo* ci = m->symbol.empty() ? nullptr : coinInfo(*m);
    double lev = maxLev(*m);
    std::string sub = ci ? ci->name : "";
    if (lev > 0) sub += (sub.empty() ? "" : " \xc2\xb7 ") + fmtNum(lev, 0) + "\xc3\x97 max";
    float sw = std::max(textW(dl, sym, 15, true), sub.empty() ? 0.0f : textW(dl, sub, 11));
    float bw = std::round(30 + 11 + sw + 11 + 12 + 22);
    Rect tr{x, cy - 21, bw, 42};
    g_mktAnchor = {x, r.y, bw, r.h};
    g_mktAnchorSeen = g_frame;
    Fb f = fb(tr, K_MKT_MENU, 0);
    float open = anim(key(A_ON, K_MKT_MENU), g_mktOpen ? 1.0 : 0.0, 160);

    if (float lit = std::max(std::max(f.hover, f.press), open); lit > 0.01f) {
      Rect plate{f.r.x - 8, f.r.y, f.r.w + 2, f.r.h};
      dl.rect(plate, g_light ? fade(T[C_RAISED], 0.7f * lit) : fade(kWhite, 0.05f * lit), Rd(10));
      dl.rectOutline(plate, hairline(0.07f * lit), 1.0f, Rd(10));
    }
    if (!m->symbol.empty()) coinTile(dl, {x, std::round(cy - 15), 30, 30}, *m, 15, Rd(8), true);
    float colH = 20.25f + (sub.empty() ? 0 : 2 + 14.85f);
    float ty = std::round(cy - colH * 0.5f);
    label(dl, {x + 41, ty, sw + 2, 20.25f}, sym, T[C_INK], 15, DrawList::Left, true);
    if (!sub.empty()) label(dl, {x + 41, ty + 22.25f, sw + 2, 14.85f}, sub, T[C_DIM], 11);
    float chx = std::round(x + 41 + sw + 11), chy = std::round(cy - 6);
    Color cc = blend(T[C_DIM], T[C_INK], std::max(open, f.hover * 0.5f));
    float a = 4.5f + 3.5f * open, b = 8.0f - 3.5f * open;
    ipath(dl, chx, chy, 1.0f, {2.5f, a, 6, b, 9.5f, a}, cc, 1.7f);
    hit(tr, K_MKT_MENU, 0);
    x += bw;
  }
  if (m->symbol.empty()) return;
  {
    bool buy = true;
    double lp = lastPx(*m, &buy);
    std::string p = lp > 0 ? usd(*m, lp) : "\xe2\x80\x94";
    std::string d = lp > 0 ? "$" + fmtNum(lp * m->tickUsd, 2) : "";
    float pw = textWEm(dl, p, 20, true, true, -0.03f), dw = numW(dl, d, 11);
    float w = std::max(pw, dw);
    if (x + 41 + w > r.x + r.w - 16) return;
    const float kh = 27 + 4 + 14.85f;
    kvSep(dl, x, cy, kh);
    float ky = std::round(cy - kh * 0.5f);

    bool up = m->hasStats ? m->chg >= 0 : buy;
    Color pc = priceFlash(2000 + (uint64_t)m->id, lp, up ? T[C_BUY] : T[C_SELL]);
    labelEm(dl, {x + 21, ky, pw + 2, 27}, p, pc, 20, DrawList::Left, true, true, -0.03f);
    num(dl, {x + 21, ky + 31, dw + 2, 14.85f}, d, T[C_DIM], 11, DrawList::Left);
    x += 41 + w;
  }
  auto kv = [&](const std::string& k, const std::string& v, Color c) {
    float w = std::max(textW(dl, k, 11), numW(dl, v, 12.5f));
    if (x + 41 + w > r.x + r.w - 16) { x = 1e9f; return; }
    const float kh = 14.85f + 4 + 16.9f;
    kvSep(dl, x, cy, kh);
    float ky = std::round(cy - kh * 0.5f);
    label(dl, {x + 21, ky, w + 2, 14.85f}, k, T[C_DIM], 11);
    num(dl, {x + 21, ky + 18.85f, w + 2, 16.9f}, v, c, 12.5f, DrawList::Left);
    x += 41 + w;
  };
  kv("Mark", m->mark > 0 ? usd(*m, m->mark) : "\xe2\x80\x94", T[C_INK]);
  kv("Oracle", m->index > 0 ? usd(*m, m->index) : "\xe2\x80\x94", T[C_INK]);
  if (m->hasStats) {
    kv("24h change", sgn(m->chg * m->tickUsd, priceDecimals(*m)) + " " + sgn(m->chgPct, 2) + "%", m->chg >= 0 ? T[C_BUY] : T[C_SELL]);
    kv("24h volume", compactUsd(m->volUsd), T[C_INK]);
    kv("Open interest", compactUsd(m->oiUsd), T[C_INK]);

    kv("Funding 1h", fundingPct(m->fundingPpmH), T[C_INK]);
  }
}

static void buildCandles(const Market& m, double ivMs, int maxN, std::vector<Candle>& out) {
  out.clear();
  if (maxN <= 0) return;
  const bool lastMode = (g_priceSource == 0);
  if (m.histIv == ivMs && m.histSrc == g_priceSource) out = m.hist;
  double lastHist = out.empty() ? -1e300 : out.back().t;
  double liveStart = m.liveTrades.empty() ? 1e300 : m.liveTrades.front().t;
  auto eachRecentTrade = [&](auto&& fn) {
    for (auto it = m.trades.rbegin(); it != m.trades.rend(); ++it) {
      if (it->t > 0 && it->t < liveStart) fn(*it);
    }
    for (auto& t : m.liveTrades) fn(t);
  };

  if (lastMode) {
    double maxTradedBucket = (!out.empty() && out.back().v > 0) ? out.back().t : -1e300;
    eachRecentTrade([&](const Trade& t) {
      if (t.t <= 0 || t.qty <= 0 || t.px <= 0) return;
      double b = std::floor(t.t / ivMs);
      if (b < lastHist) return;
      if (m.histAsOf > 0 ? t.t <= m.histAsOf : b <= lastHist) return;
      if (out.empty() || out.back().t < b) {
        double o = out.empty() ? t.px : out.back().c;
        out.push_back({b, o, std::max(o, t.px), std::min(o, t.px), t.px, t.qty, 0});
      } else if (out.back().t == b) {
        Candle& c = out.back();
        c.h = std::max(c.h, t.px);
        c.l = std::min(c.l, t.px);
        c.c = t.px;
        c.v += t.qty;
      } else {
        for (auto it = out.rbegin(); it != out.rend(); ++it) {
          if (it->t == b) {
            it->h = std::max(it->h, t.px);
            it->l = std::min(it->l, t.px);
            it->c = t.px;
            it->v += t.qty;
            break;
          }
          if (it->t < b) break;
        }
      }
      if (b > maxTradedBucket) maxTradedBucket = b;
    });
    for (auto& p : m.marks) {
      if (p.px <= 0) continue;
      double b = std::floor(p.t / ivMs);
      if (b < lastHist || b <= maxTradedBucket) continue;
      if (!out.empty() && b < out.back().t) continue;
      if (out.empty() || out.back().t < b) {
        double o = out.empty() ? p.px : out.back().c;
        out.push_back({b, o, std::max(o, p.px), std::min(o, p.px), p.px, 0, 0});
      } else if (m.histAsOf <= 0 || p.t >= m.histAsOf || b > lastHist) {
        Candle& c = out.back();
        c.h = std::max(c.h, p.px);
        c.l = std::min(c.l, p.px);
        c.c = p.px;
      }
    }
  } else {
    for (auto& p : m.marks) {
      if (p.px <= 0) continue;
      double b = std::floor(p.t / ivMs);
      if (b < lastHist) continue;
      if (!out.empty() && b < out.back().t) continue;
      if (out.empty() || out.back().t < b) {
        double o = out.empty() ? p.px : out.back().c;
        out.push_back({b, o, std::max(o, p.px), std::min(o, p.px), p.px, 0, 0});
      } else if (m.histAsOf <= 0 || p.t >= m.histAsOf || b > lastHist) {
        Candle& c = out.back();
        c.h = std::max(c.h, p.px);
        c.l = std::min(c.l, p.px);
        c.c = p.px;
      }
    }
    eachRecentTrade([&](const Trade& t) {
      if (t.t <= 0 || t.qty <= 0) return;
      double b = std::floor(t.t / ivMs);
      if (b < lastHist) return;
      if (m.histAsOf > 0 ? t.t <= m.histAsOf : b <= lastHist) return;
      for (auto it = out.rbegin(); it != out.rend(); ++it) {
        if (it->t == b) { it->v += t.qty; break; }
        if (it->t < b) break;
      }
    });
  }
  if ((int)out.size() > maxN) out.erase(out.begin(), out.end() - maxN);
}

static double niceStep(double raw) {
  if (raw <= 0) return 1;
  double pw = std::pow(10.0, std::floor(std::log10(raw)));
  double n = raw / pw;
  return (n < 1.5 ? 1 : n < 3.5 ? 2 : n < 7.5 ? 5 : 10) * pw;
}

static float chip2(DrawList& dl, float x, float y, const std::string& a, const std::string& b, Color c, Color onC, Color bc) {
  const float h = 20, rad = Rd(5);
  float wa = std::round(textW(dl, a, 11, W500) + 16), wb = std::round(numW(dl, b, 11) + 16);
  Rect r{std::round(x), std::round(y) - h * 0.5f, wa + wb, h};
  if (!g_light && !g_renderer.fastPath()) cssShadow(dl, r, rad, 8, 2, 0, black(0.45f));
  dl.rect(r, T[C_PANEL], rad);
  dl.pushClip({r.x, r.y, wa, r.h});
  dl.rect(r, c, rad);
  dl.popClip();
  dl.rectOutline(r, c, 1.0f, rad);
  label(dl, {r.x, r.y, wa, r.h}, a, onC, 11, DrawList::Center, W500);
  num(dl, {r.x + wa, r.y, wb, r.h}, b, bc, 11, DrawList::Center);
  return r.w;
}

struct ChartLine { double px; std::string a, b; Color c, on, vc; bool pos; bool liq = false; int kind = 0; double oid = 0; };

static void chartLines(Market* m, std::vector<ChartLine>& out) {
  out.clear();
  for (auto& p : g_positions) if (p.market == m->id && p.size != 0) {
    bool lng = p.size > 0;
    double upnl = (p.size * m->mark - p.entry) * m->tickUsd * m->lot;
    double entryPx = p.entry / p.size;
    out.push_back({entryPx, std::string(lng ? "Long " : "Short ") + size(*m, std::fabs(p.size)), signedMoney(upnl),
                   lng ? T[C_BUY] : T[C_SELL], lng ? T[C_ON_BUY] : T[C_ON_SELL], upnl >= 0 ? T[C_BUY] : T[C_SELL], true});
    out.back().kind = 1;
    if (p.liq > 0 && m->mark > 0) {
      double dist = (p.liq - m->mark) / m->mark * 100.0;
      ChartLine l{p.liq, "Liquidation", sgn(dist, 2) + "%", T[C_WARN], hexColor(0x1A1000), T[C_WARN], false};
      l.liq = true;
      l.kind = 2;
      out.push_back(l);
    }
    for (auto& o : g_hOrders) {
      if (o.status != "trigger" || o.market != m->id || o.buy == lng || o.trig <= 0) continue;
      bool profit = lng ? o.trig > entryPx : o.trig < entryPx;
      Color c = profit ? T[C_BUY] : T[C_SELL];
      out.push_back({o.trig, profit ? "Take profit" : "Stop loss", o.qty > 0 ? size(*m, o.qty) : std::string("all"),
                     c, profit ? T[C_ON_BUY] : T[C_ON_SELL], T[C_INK], false});
      out.back().kind = profit ? 3 : 4;
    }
  }
  for (auto& o : g_orders) if (o.market == m->id) {
    out.push_back({o.px, o.buy ? "Limit buy" : "Limit sell", size(*m, o.remaining),
                   o.buy ? T[C_BUY] : T[C_SELL], o.buy ? T[C_ON_BUY] : T[C_ON_SELL], T[C_INK], false});
    out.back().kind = o.buy ? 5 : 6;
    out.back().oid = o.id;
  }
}

static float g_zoom = 1.0f;
static double g_panC = 0;
static double g_panVel = 0;
static bool g_panHome = false;
static bool g_chartDrag = false;
static float g_dragX = 0;
static double g_dragT = 0;
static bool g_zoomAnchor = false;
static double g_anchorIdx = 0;
static float g_anchorX = 0;
static Rect g_plotRect;
static float g_plotCw = 8;
static int g_plotN = 0;
static float g_plotPR = 0;
static unsigned g_plotSeen = 0;
static bool plotLive() { return g_frame - g_plotSeen <= 2 && g_plotRect.w > 0; }

static void indSave() {
  std::string s;
  for (int i = 0; i < kIndCount; ++i) s += std::string(g_ind[i].on ? "1:" : "0:") + std::to_string(g_ind[i].period) + ",";
  js_ls_set("nd.ind", s.c_str());
}
static void indLoad() {
  char buf[256];
  if (js_ls_get("nd.ind", buf, sizeof buf) <= 0) return;
  const char* p = buf;
  for (int i = 0; i < kIndCount; ++i) {
    int on = 0, per = 0, used = 0;
    if (sscanf(p, "%d:%d,%n", &on, &per, &used) != 2 || used <= 0) break;
    g_ind[i].on = on != 0;
    if (g_ind[i].period > 0) g_ind[i].period = std::max(g_ind[i].lo, std::min(g_ind[i].hi, per));
    p += used;
  }
}
static int macdSlow(int fast) { return (int)std::lround(fast * 13.0 / 6.0); }
static const int kMacdSignal = 9;
static std::string indName(int i) {
  const IndDef& d = g_ind[i];
  if (i == I_MACD) return "MACD " + std::to_string(d.period) + " " + std::to_string(macdSlow(d.period)) + " " + std::to_string(kMacdSignal);
  if (i == I_BB) return "BB " + std::to_string(d.period) + " 2";
  if (d.period > 0) return std::string(d.name) + " " + std::to_string(d.period);
  return d.name;
}
static Color indColor(int i) {
  switch (i) {
    case I_EMA1: return hexColor(0x8FA8D6);
    case I_EMA2: return T[C_WARN];
    case I_SMA: return hexColor(0x5EB6FF);
    case I_BB: return hexColor(0x8C9DC8);
    case I_RSI: return T[C_ACCENT];
    case I_MACD: return T[C_ACCENT];
    default: return T[C_DIM];
  }
}

static const double kNA = std::nan("");
static void emaSeries(const std::vector<double>& src, int p, std::vector<double>& out) {
  int n = (int)src.size();
  out.assign(n, kNA);
  int first = 0;
  while (first < n && std::isnan(src[first])) ++first;
  if (p < 1 || n - first < p) return;
  double e = 0;
  for (int i = first; i < first + p; ++i) e += src[i];
  e /= p;
  out[first + p - 1] = e;
  double a = 2.0 / (p + 1);
  for (int i = first + p; i < n; ++i) { e = src[i] * a + e * (1 - a); out[i] = e; }
}
static void smaSeries(const std::vector<double>& src, int p, std::vector<double>& out) {
  int n = (int)src.size();
  out.assign(n, kNA);
  if (p < 1 || n < p) return;
  double s = 0;
  for (int i = 0; i < n; ++i) {
    s += src[i];
    if (i >= p) s -= src[i - p];
    if (i >= p - 1) out[i] = s / p;
  }
}
static void bbSeries(const std::vector<double>& src, int p, std::vector<double>& mid, std::vector<double>& up, std::vector<double>& lo) {
  int n = (int)src.size();
  mid.assign(n, kNA); up.assign(n, kNA); lo.assign(n, kNA);
  if (p < 2 || n < p) return;
  for (int i = p - 1; i < n; ++i) {
    double s = 0;
    for (int k = i - p + 1; k <= i; ++k) s += src[k];
    double mu = s / p, v = 0;
    for (int k = i - p + 1; k <= i; ++k) v += (src[k] - mu) * (src[k] - mu);
    double sd = std::sqrt(v / p);
    mid[i] = mu; up[i] = mu + 2 * sd; lo[i] = mu - 2 * sd;
  }
}
static void rsiSeries(const std::vector<double>& src, int p, std::vector<double>& out) {
  int n = (int)src.size();
  out.assign(n, kNA);
  if (p < 1 || n <= p) return;
  double g = 0, l = 0;
  for (int i = 1; i <= p; ++i) { double d = src[i] - src[i - 1]; (d > 0 ? g : l) += std::fabs(d); }
  g /= p; l /= p;
  auto rs = [&]() { return l == 0 ? (g == 0 ? 50.0 : 100.0) : 100.0 - 100.0 / (1.0 + g / l); };
  out[p] = rs();
  for (int i = p + 1; i < n; ++i) {
    double d = src[i] - src[i - 1];
    g = (g * (p - 1) + (d > 0 ? d : 0)) / p;
    l = (l * (p - 1) + (d < 0 ? -d : 0)) / p;
    out[i] = rs();
  }
}
static void macdSeries(const std::vector<double>& src, int fast, std::vector<double>& line, std::vector<double>& sig, std::vector<double>& hist) {
  static std::vector<double> f, s;
  emaSeries(src, fast, f);
  emaSeries(src, macdSlow(fast), s);
  int n = (int)src.size();
  line.assign(n, kNA);
  for (int i = 0; i < n; ++i) if (!std::isnan(f[i]) && !std::isnan(s[i])) line[i] = f[i] - s[i];
  emaSeries(line, kMacdSignal, sig);
  hist.assign(n, kNA);
  for (int i = 0; i < n; ++i) if (!std::isnan(line[i]) && !std::isnan(sig[i])) hist[i] = line[i] - sig[i];
}

static std::vector<double> s_cl, s_ema1, s_ema2, s_sma, s_bbm, s_bbu, s_bbl, s_rsi, s_mac, s_sig, s_hist;
static void indCompute(const std::vector<Candle>& cs) {
  int n = (int)cs.size();
  s_cl.resize(n);
  for (int i = 0; i < n; ++i) s_cl[i] = cs[i].c;
  if (g_ind[I_EMA1].on) emaSeries(s_cl, g_ind[I_EMA1].period, s_ema1);
  if (g_ind[I_EMA2].on) emaSeries(s_cl, g_ind[I_EMA2].period, s_ema2);
  if (g_ind[I_SMA].on) smaSeries(s_cl, g_ind[I_SMA].period, s_sma);
  if (g_ind[I_BB].on) bbSeries(s_cl, g_ind[I_BB].period, s_bbm, s_bbu, s_bbl);
  if (g_ind[I_RSI].on) rsiSeries(s_cl, g_ind[I_RSI].period, s_rsi);
  if (g_ind[I_MACD].on) macdSeries(s_cl, g_ind[I_MACD].period, s_mac, s_sig, s_hist);
}

struct FillMk { double bucket; bool buy; double qty, notional, t, seq; int n; };
static void collectFills(int market, double iv, std::vector<FillMk>& out) {
  out.clear();
  auto add = [&](double t, bool buy, double px, double qty, double seq) {
    double b = std::floor(t / iv);
    for (auto& f : out) if (f.bucket == b && f.buy == buy) {
      f.qty += qty; f.notional += px * qty; f.n++;
      if (t >= f.t) { f.t = t; f.seq = seq; }
      return;
    }
    out.push_back({b, buy, qty, px * qty, t, seq, 1});
  };
  for (auto& f : g_hFills) if (f.market == market && f.t > 0) add(f.t, f.buy, f.px, f.qty, f.seq);
  for (auto& s : g_myFills) {
    if (s.market != market) continue;
    bool dup = false;
    for (auto& f : g_hFills) if (f.market == market && f.buy == s.buy && f.qty == s.qty && std::fabs(f.t - s.t) < 6000) { dup = true; break; }
    if (!dup) add(s.t, s.buy, s.px, s.qty, 0);
  }
}

static double tzOffsetMs() {
  static double off = 1e300;
  if (off == 1e300) {
    time_t t = time(nullptr);
    struct tm l = *localtime(&t), g = *gmtime(&t);
    l.tm_isdst = g.tm_isdst = 0;
    off = difftime(mktime(&l), mktime(&g)) * 1000.0;
  }
  return off;
}

static Color skel(float x, float x0, float w) {
  if (!g_motion || w <= 0) return T[C_RAISED];
  g_busy = true;
  float ph = (float)std::fmod(g_now * 0.7, 1.0) * 1.9f - 0.45f;
  float d = (x - x0) / w - ph;
  return blend(T[C_RAISED], blend(T[C_HOVER], T[C_DIM], 0.2f), std::exp(-d * d * 26.0f));
}

static void chartSkeleton(DrawList& dl, Rect plot, Rect axis, Rect volR, float a, bool phone) {
  if (a <= 0.01f) return;
  float cw = phone ? 9.0f : 11.0f;
  int n = (int)(plot.w / cw);
  dl.pushClip({plot.x, plot.y, plot.w, plot.h + volR.h});
  float y = plot.y + plot.h * 0.66f;
  uint32_t s = 0x9E3779B9u;
  for (int i = 0; i < n; ++i) {
    s = s * 1664525u + 1013904223u;
    float r1 = (float)((s >> 8) & 0xFFFF) / 65535.0f;
    s = s * 1664525u + 1013904223u;
    float r2 = (float)((s >> 8) & 0xFFFF) / 65535.0f;
    float x = std::floor(plot.x + plot.w - (n - i) * cw + cw * 0.5f);
    float y1 = std::max(plot.y + plot.h * 0.14f, std::min(plot.y + plot.h * 0.86f, y - (r1 - 0.46f) * plot.h * 0.09f));
    float wick = 4 + r2 * plot.h * 0.035f;
    Color c = fade(skel(x, plot.x, plot.w), a);
    dl.rect({x, std::min(y, y1) - wick, 1, std::fabs(y1 - y) + 2 * wick}, c);
    dl.rect({x - 3, std::min(y, y1), 7, std::max(3.0f, std::fabs(y1 - y))}, c, 2);
    if (volR.h > 30) {
      float vh = (0.12f + r2 * 0.6f) * (volR.h - 26);
      dl.rect({x - 3, volR.y + volR.h - vh, 7, vh}, c, 2);
    }
    y = y1;
  }
  dl.popClip();
  for (int k = 0; k < 5; ++k) {
    float ty = plot.y + plot.h * (0.14f + 0.18f * k);
    dl.rect({axis.x + 10, ty - 4, axis.w - 28, 8}, fade(skel(axis.x, plot.x, plot.w + axis.w), a), 4);
  }
}

static void pricePlot(DrawList& dl, Rect plot, Rect axis, Rect volR, Rect timeR, Rect readR, bool phone) {
  static std::vector<Candle> cur, held;
  static double heldIv = 0;
  static int heldMarket = -1;
  static std::vector<float> xy, xs, top, bot;
  static std::vector<ChartLine> lines;
  static std::vector<FillMk> fmk;
  static std::vector<std::pair<float, float>> placed;
  static uint64_t shownKey = 0;
  static double keyAt = 0, lastEndT = -1e300, revealAt = -1e9;
  static bool revealed = true;
  static float crossX = 0, crossY = 0;

  Market* m = market(g_selected);
  const double ivSel = kIntervals[g_interval].ms;
  const float axF = phone ? 10.0f : 11.0f;
  uint64_t ck = key(A_CHART, (uint64_t)m->id, (uint64_t)(g_interval * 2 + g_priceSource));
  if (ck != shownKey) {
    shownKey = ck; keyAt = g_now; lastEndT = -1e300; revealed = false;
    g_panC = 0; g_panVel = 0; g_panHome = false; g_zoomAnchor = false;
  }
  if (plot.h < 30) return;

  const bool art = !phone;
  const bool volZone = art && g_paneN > 0 && g_paneIds[0] == I_VOL && volR.h > 0;
  const float boxH = art && volZone ? g_artBoxH : phone ? plot.h + volR.h : plot.h;
  const float mapY = art || phone ? plot.y + boxH * 0.03f : plot.y;
  const float mapH = art ? (volZone ? boxH * 0.72f : boxH * 0.94f) : phone ? boxH * 0.73f : plot.h;
  const Rect box{plot.x, plot.y, plot.w, boxH};
  if (art && !g_light) {
    dl.rectGradientV({box.x, box.y, box.w, box.h * 0.6f}, fade(kWhite, 0.018f), fade(kWhite, 0.0f), Rd(6));
    if (volZone) dl.rectGradientV({box.x, box.y + box.h * 0.79f, box.w, box.h * 0.21f}, black(0.18f), black(0.0f), 0);
  }
  buildCandles(*m, ivSel, 1 << 30, cur);
  bool ready = m->mark > 0 && !cur.empty() && ((m->histIv == ivSel && m->histSrc == g_priceSource) || g_now - keyAt > 1.5);
  const std::vector<Candle>* csp = &cur;
  double iv = ivSel;
  bool holding = false;

  if (ready && !revealed) { revealed = true; revealAt = g_now; }
  if (ready) { held = cur; heldIv = ivSel; heldMarket = m->id; }
  else if (heldMarket == m->id && !held.empty()) { csp = &held; iv = heldIv; holding = true; }
  else {
    float a = m->mark <= 0 ? 1.0f : clamp01((float)(g_now - keyAt - 0.08) / 0.2f);
    chartSkeleton(dl, plot, axis, volR, a, phone);
    if (art) {
      if (volZone) dl.rect({volR.x, volR.y, volR.w, 1}, hairline(0.06f));
    } else if (volR.h > 0) {
      dl.rect({volR.x, volR.y, volR.w, 1}, T[C_LINE]);
    }
    if (m->mark <= 0 && g_now > 5.0) {
      Rect cap{plot.x + plot.w * 0.5f - 190, plot.y + plot.h * 0.5f - 34, 380, 68};
      cap = cap.intersect(plot);
      veil(dl, cap, 0.92f, R(12));
      emptyState(dl, cap, "Waiting for prices", "The chart starts with the first mark price from the node.");
    }
    return;
  }
  const std::vector<Candle>& cs = *csp;

  int n = (int)cs.size();

  float cw0 = phone ? std::max(7.5f, std::min(12.0f, plot.w / (float)(n + 3)))
                    : std::max(8.7f, std::min(14.0f, plot.w / (float)(n + 5)));
  float cwT = std::max(2.5f, std::min(42.0f, cw0 * g_zoom));
  float cw = anim(key(A_CHART, 1), cwT, 170);
  const float gap = (phone ? 3.0f : 5.0f) * cw;
  const float PR = plot.x + plot.w - gap;
  float across = (plot.w - gap) / cw;
  double maxPan = std::max(0.0, (double)n - across * 0.5);
  double endT = cs.back().t;
  if (!holding) {
    if (lastEndT > -1e200 && endT > lastEndT && g_panC > 0.01) g_panC += (endT - lastEndT);
    lastEndT = endT;
  }
  if (g_zoomAnchor) {
    g_panC = (double)(n - 1) - g_anchorIdx - (PR - g_anchorX) / cw + 0.5;
    if (std::fabs(cw - cwT) < 0.01f) g_zoomAnchor = false;
  }
  if (g_panHome) {
    g_panC = g_motion ? g_panC * std::exp(-g_dt * 12.0) : 0;
    if (g_panC < 0.02) { g_panC = 0; g_panHome = false; }
  } else if (!g_chartDrag && g_panVel != 0) {
    g_panC += g_panVel * g_dt;
    g_panVel *= std::exp(-g_dt * 3.2);
    if (std::fabs(g_panVel) < 0.3 || !g_motion) g_panVel = 0;
  }
  if (g_panC < 0) { g_panC = 0; g_panVel = 0; }
  if (g_panC > maxPan) { g_panC = maxPan; g_panVel = 0; }

  {
    static double askedAt = 0;
    if (n > 0 && g_panC > 0.5 && g_panC > maxPan - 40 && g_now - askedAt > 1.0) { askedAt = g_now; js_more_candles(); }
  }
  g_plotRect = art || phone ? box : plot; g_plotCw = cw; g_plotN = n; g_plotPR = PR; g_plotSeen = g_frame;

  double rightIdx = (double)(n - 1) - g_panC;
  auto X = [&](int i) { return PR - (float)(rightIdx - i) * cw - cw * 0.5f; };
  int i1 = std::max(0, std::min(n - 1, (int)std::ceil(rightIdx) + 1));
  int i0 = std::max(0, std::min(i1, (int)std::floor(rightIdx - across) - 1));

  chartLines(m, lines);
  if (phone) lines.clear();
  double lo = 1e300, hi = -1e300;
  for (int i = i0; i <= i1; ++i) { lo = std::min(lo, cs[i].l); hi = std::max(hi, cs[i].h); }
  double span = std::max(hi - lo, 20.0);
  for (auto& l : lines) if (l.px > lo - span * 2 && l.px < hi + span * 2) { lo = std::min(lo, l.px); hi = std::max(hi, l.px); }
  if (hi - lo < 20.0) { double mid = (hi + lo) * 0.5; lo = mid - 10; hi = mid + 10; }
  double pad = (hi - lo) * 0.06;
  lo = animD(key(A_CHART, (uint64_t)m->id, 2), lo - pad, 240);
  hi = animD(key(A_CHART, (uint64_t)m->id, 3), hi + pad, 240);
  if (hi - lo < 1e-6) hi = lo + 1;
  auto Y = [&](double px) { return (float)(mapY + (hi - px) / (hi - lo) * mapH); };
  const float baseY = plot.y + plot.h;

  float rev = g_motion ? ease(clamp01((float)((g_now - revealAt) / 0.42))) : 1.0f;
  if (rev < 1) g_busy = true;
  const float yPivot = mapY + mapH * 0.5f;
  auto G = [&](int) { return rev; };
  auto YG = [&](double px, float g) { float y = Y(px); return g >= 1 ? y : yPivot + (y - yPivot) * g; };

  const bool menuHot = g_indOpen && g_indMenuRect.contains(g_mouseX, g_mouseY);
  bool inPlot = hot(art || phone ? box : plot) && !g_chartDrag && !menuHot;
  if (inPlot) { crossX = g_mouseX; crossY = g_mouseY; }
  float ca = anim(key(A_FADE, 2), inPlot ? 1.0 : 0.0, 110);
  int crossI = std::max(0, std::min(n - 1, (int)std::floor(rightIdx - (PR - crossX) / cw + 1.0)));
  int hiIdx = inPlot ? crossI : n - 1;
  const Candle& hc = cs[hiIdx];
  const Candle& last = cs[n - 1];
  double lastC = animD(key(A_CHART, (uint64_t)m->id, 4), last.c, 180);
  {
    int ch = watch(key(A_WATCH, (uint64_t)m->id, 5), last.c);
    if (ch == 1 || ch == -1) kick(key(A_FLASH, (uint64_t)m->id, 5));
  }
  float tagFlash = flash(key(A_FLASH, (uint64_t)m->id, 5), 520);
  bool up = last.c >= last.o;
  Color lastCol = up ? T[C_BUY] : T[C_SELL];
  Color hcCol = hc.c >= hc.o ? T[C_BUY] : T[C_SELL];
  struct PaneR { int id; Rect r; };
  static std::vector<PaneR> panes;
  panes.clear();
  if (!phone) {
    indCompute(cs);
    float py = volR.y;
    for (int k = 0; k < g_paneN && volR.h > 0; ++k) {
      float ph = g_paneIds[k] == I_VOL ? boxH * 0.21f : 78.0f;
      panes.push_back({g_paneIds[k], {volR.x, py, volR.w, ph}});
      py += ph;
    }
  } else if (volR.h > 0) {
    panes.push_back({I_VOL, volR});
  }
  auto dollars = [&](double ticks) { return fmtNum(ticks * m->tickUsd, std::max(2, priceDecimals(*m))); };
  if (readR.w > 0 && art) {

    const float lp = 11.5f;
    float rx = readR.x, rr = readR.x + readR.w;
    auto item = [&](std::initializer_list<Piece> ps) {
      float w = 0;
      for (auto& q : ps) w += numW(dl, q.s, lp);
      if (rx + w > rr) { rx = 1e9f; return; }
      for (auto& q : ps) { float qw = numW(dl, q.s, lp); num(dl, {rx, readR.y, qw + 1, readR.h}, q.s, q.c, lp, DrawList::Left); rx += qw; }
      rx += 14;
    };
    item({{m->symbol + " \xc2\xb7 " + kIntervals[g_interval].label + (g_priceSource == 0 ? " \xc2\xb7 Last trade" : " \xc2\xb7 Mark price"), ink3(), 0}});
    const char* ks[4] = {"O ", "H ", "L ", "C "};
    double vs[4] = {hc.o, hc.h, hc.l, hc.c};
    for (int i = 0; i < 4; ++i) item({{ks[i], T[C_DIM], 0}, {usd(*m, vs[i]), T[C_INK], 0}});
    double dch = hc.c - hc.o, dpc = hc.o > 0 ? dch / hc.o * 100.0 : 0;
    item({{sgn(dch * m->tickUsd, priceDecimals(*m)) + " (" + sgn(dpc, 2) + "%)", dch >= 0 ? T[C_BUY] : T[C_SELL], 0}});
    const std::vector<double>* ovs[4] = {&s_ema1, &s_ema2, &s_sma, &s_bbm};
    for (int k = 0; k < 4; ++k) {
      if (!g_ind[k].on || (int)ovs[k]->size() <= hiIdx || std::isnan((*ovs[k])[hiIdx])) continue;
      item({{indName(k) + " ", T[C_DIM], 0}, {usd(*m, (*ovs[k])[hiIdx]), indColor(k), 0}});
    }
  } else if (readR.w > 0) {
    float rx = readR.x;
    std::string head = m->symbol + " · " + kIntervals[g_interval].label + (g_priceSource == 0 ? " · last" : " · mark");
    float hw = textW(dl, head, 11, true);
    label(dl, {rx, readR.y, hw + 2, readR.h}, head, T[C_INK], 11, DrawList::Left, true);
    rx += hw + 12;
    const char* ks[4] = {"O ", "H ", "L ", "C "};
    double vs[4] = {hc.o, hc.h, hc.l, hc.c};
    for (int i = 0; i < 4; ++i) rx = runs(dl, rx, readR.y, readR.h, {{ks[i], T[C_DIM], false}, {usd(*m, vs[i]), hcCol, false}}) + 12;
    const std::vector<double>* ovs[4] = {&s_ema1, &s_ema2, &s_sma, &s_bbm};
    for (int k = 0; k < 4; ++k) {
      if (!g_ind[k].on || (int)ovs[k]->size() <= hiIdx || std::isnan((*ovs[k])[hiIdx])) continue;
      std::string v = usd(*m, (*ovs[k])[hiIdx]);
      float w = runsW(dl, {{indName(k) + " ", T[C_DIM], false}, {v, T[C_DIM], false}});
      if (rx + w > readR.x + readR.w) break;
      rx = runs(dl, rx, readR.y, readR.h, {{indName(k) + " ", T[C_DIM], false}, {v, indColor(k), false}}) + 12;
    }
  }

  double step = niceStep((hi - lo) / (phone ? 5.0 : 6.0));

  static const double kSteps[] = {60e3, 300e3, 600e3, 900e3, 1800e3, 3600e3, 7200e3, 10800e3, 14400e3, 21600e3, 43200e3,
                                  86400e3, 2 * 86400e3, 7 * 86400e3, 14 * 86400e3, 28 * 86400e3};
  double stepMs = 28 * 86400e3;
  {
    double want = (double)(plot.w / (phone ? 3.6f : 7.5f)) / cw * iv;
    for (double s : kSteps) if (s >= want && std::fmod(s, iv) == 0) { stepMs = s; break; }
  }
  const double tz = tzOffsetMs();
  const double tAlign = std::fmod(tz, iv) == 0 && stepMs < 86400e3 ? tz : 0;
  if (art) {
    for (int i = i0; i <= i1; ++i) {
      if (std::fmod(cs[i].t * iv + tAlign, stepMs) != 0) continue;
      float gx = std::floor(X(i));
      if (gx > plot.x + 1 && gx < plot.x + plot.w - 1) dl.rect({gx, box.y, 1, boxH}, hairline(0.026f));
    }
  }
  auto gridVis = [&](float y) {
    return art ? (y > box.y + boxH * 0.04f && y < box.y + boxH * 0.73f) : (y > box.y + boxH * 0.05f && y < box.y + boxH * 0.74f);
  };
  Color grid = defPal() ? hexColor(0x131823) : over(C_LINE, 0.7f);
  for (double p = std::ceil(lo / step) * step; p < hi; p += step) {
    float y = Y(p);
    if (!gridVis(y)) continue;
    if (art) dl.rect({plot.x, std::floor(y), plot.w, 1}, hairline(0.034f));
    else dl.rect({plot.x, std::floor(y), plot.w, 1}, grid);
  }

  dl.pushClip(plot);
  int bwi = std::max(1, (int)std::lround(art ? cw * 0.7f : cw * 0.64f));
  if (bwi > 1 && !(bwi & 1)) --bwi;
  const float bw = (float)bwi, bOff = (float)(bwi - 1) * 0.5f;
  const float bbOn = phone ? 0.0f : anim(key(A_ON, K_IND, 10 + I_BB), g_ind[I_BB].on ? 1.0 : 0.0, 180);
  if (bbOn > 0.01f && (int)s_bbu.size() == n) {
    xs.clear(); top.clear(); bot.clear();
    auto flushBand = [&]() {
      if (xs.size() >= 2) dl.seriesBand(xs.data(), top.data(), bot.data(), (int)xs.size(), fade(indColor(I_BB), 0.07f * bbOn));
      xs.clear(); top.clear(); bot.clear();
    };
    for (int i = i0; i <= i1; ++i) {
      if (std::isnan(s_bbu[i])) { flushBand(); continue; }
      float g = G(i);
      xs.push_back(X(i)); top.push_back(YG(s_bbu[i], g)); bot.push_back(YG(s_bbl[i], g));
    }
    flushBand();
  }
  float mode = anim(key(A_ON, K_MODE), g_candles ? 1.0 : 0.0, 180);
  if (mode > 0.01f) {
    for (int i = i0; i <= i1; ++i) {
      const Candle& c = cs[i];
      float g = G(i);
      if (g <= 0) continue;
      double close = i == n - 1 ? lastC : c.c;
      Color col = c.c >= c.o ? T[C_BUY] : T[C_SELL];
      float al = mode * (g < 1 ? std::min(1.0f, g * 1.8f) : 1.0f);
      if (al < 1) col = mix(col, T[C_PANEL], al);
      float wx = std::floor(X(i));
      float yh = YG(std::max(c.h, close), g), yl = YG(std::min(c.l, close), g), yo = YG(c.o, g), yc = YG(close, g);
      float bt = std::min(yo, yc), bh = std::max(1.0f, std::fabs(yo - yc));
      dl.rect({wx, yh, 1, std::max(1.0f, yl - yh)}, col);
      dl.rect({wx - bOff, bt, bw, bh}, col);
    }
  }
  if (mode < 0.99f) {
    xy.clear(); xs.clear(); top.clear(); bot.clear();
    for (int i = i0; i <= i1; ++i) {
      float x = X(i), y = YG(i == n - 1 ? lastC : cs[i].c, G(i));
      xy.push_back(x); xy.push_back(y);
      xs.push_back(x); top.push_back(y); bot.push_back(baseY);
    }
    int k = (int)xs.size();
    if (k >= 2) {
      dl.seriesBand(xs.data(), top.data(), bot.data(), k, over(C_ACCENT, 0.10f * (1 - mode)));
      dl.polyline(xy.data(), k, mix(T[C_ACCENT], T[C_PANEL], 1 - mode), 1.8f);
    }
  }
  auto series = [&](const std::vector<double>& v, Color c, float a, float th) {
    if ((int)v.size() != n || a < 0.01f) return;
    Color col = mix(c, T[C_PANEL], 0.9f * a);
    xy.clear();
    auto flush = [&]() {
      if (xy.size() >= 4) {
        int cnt = (int)xy.size() / 2;
        dl.polyline(xy.data(), cnt, col, th);
      }
      xy.clear();
    };
    for (int i = i0; i <= i1; ++i) {
      if (std::isnan(v[i])) { flush(); continue; }
      xy.push_back(X(i)); xy.push_back(YG(v[i], G(i)));
    }
    flush();
  };
  if (!phone && i1 > i0) {
    if (bbOn > 0.01f) {
      series(s_bbu, indColor(I_BB), bbOn, 1.2f);
      series(s_bbl, indColor(I_BB), bbOn, 1.2f);
      series(s_bbm, indColor(I_BB), bbOn * 0.7f, 1.0f);
    }
    series(s_sma, indColor(I_SMA), anim(key(A_ON, K_IND, 10 + I_SMA), g_ind[I_SMA].on ? 1.0 : 0.0, 180), 1.5f);
    series(s_ema2, indColor(I_EMA2), anim(key(A_ON, K_IND, 10 + I_EMA2), g_ind[I_EMA2].on ? 1.0 : 0.0, 180), 1.5f);
    series(s_ema1, indColor(I_EMA1), anim(key(A_ON, K_IND, 10 + I_EMA1), g_ind[I_EMA1].on ? 1.0 : 0.0, 180), 1.25f);
  }
  float yLast = Y(lastC);
  const bool markLine = art && g_priceSource == 0 && m->mark > 0;
  const float yMark = markLine ? Y(m->mark) : 0.0f;
  if (art) {
    if (markLine) dl.linePattern(plot.x, std::floor(yMark) + 0.5f, plot.x + plot.w, std::floor(yMark) + 0.5f, muteInk(), 1.0f, DrawList::LineStyle::Dotted);

    dl.linePattern(plot.x, std::floor(yLast) + 0.5f, plot.x + plot.w, std::floor(yLast) + 0.5f, fade(lastCol, 0.7f), 1.0f, DrawList::LineStyle::Dashed);
  } else {

    dl.linePattern(plot.x, std::floor(yLast) + 0.5f, plot.x + plot.w, std::floor(yLast) + 0.5f, fade(lastCol, 0.55f), 1.0f, DrawList::LineStyle::Dashed);
  }
  for (auto& l : lines) {
    float y = std::round(Y(l.px)) + 0.5f;
    if (y > plot.y && y < plot.y + plot.h) dl.linePattern(plot.x, y, plot.x + plot.w, y, l.c, l.liq ? 1.5f : 1.0f, l.liq ? DrawList::LineStyle::Dotted : DrawList::LineStyle::Dashed);
  }
  const Color crossC = art ? fade(g_light ? T[C_DIM] : hexColor(0xE8EAED), (g_light ? 0.7f : 0.28f) * ca) : over(C_DIM, 0.7f * ca);
  if (ca > 0.01f) {
    float cx = std::floor(X(crossI)) + 0.5f;
    dl.linePattern(cx, plot.y, cx, plot.y + plot.h, crossC, 1.0f, DrawList::LineStyle::Dashed);
    if (!art || crossY < plot.y + plot.h) dl.linePattern(plot.x, std::floor(crossY) + 0.5f, plot.x + plot.w, std::floor(crossY) + 0.5f, crossC, 1.0f, DrawList::LineStyle::Dashed);
  }
  dl.breakCmd();
  placed.clear();
  for (auto& l : lines) {
    float y = Y(l.px);
    if (y < plot.y + 10 || y > plot.y + plot.h - 10) continue;
    float x = plot.x + 10;
    for (auto& p : placed) if (std::fabs(p.first - y) < 20) x = std::max(x, p.second + 6);
    float w;
    if (phone) {
      std::string t = l.a + (l.pos ? " · entry " + usd(*m, l.px) : " · " + l.b);
      w = textW(dl, t, 11, true) + 14;
      Rect cr{x, std::round(y) - 9.5f, w, 19};
      dl.rect(cr, l.c, R(7));
      label(dl, cr, t, l.on, 11, DrawList::Center, true);
    } else {
      w = chip2(dl, x, y, l.a, l.b, l.c, l.on, l.vc);
    }
    placed.push_back({y, x + w});
  }
  struct Hov { bool on = false; FillMk f{}; float x = 0, y = 0; } hov;
  {
    collectFills(m->id, iv, fmk);
    if (phone) fmk.clear();
    std::sort(fmk.begin(), fmk.end(), [](const FillMk& a, const FillMk& b) { return a.bucket > b.bucket; });
    dl.breakCmd();
    float lastX[2] = {1e9f, 1e9f};
    const float pinW = phone ? 14.0f : 16.0f;
    for (auto& f : fmk) {
      int idx = (int)(std::lower_bound(cs.begin(), cs.end(), f.bucket, [](const Candle& c, double b) { return c.t < b; }) - cs.begin());
      if (idx >= n) { if (f.bucket - cs[n - 1].t > 1.5) continue; idx = n - 1; }
      else if (cs[idx].t != f.bucket) { if (idx == 0) continue; --idx; }
      if (idx < i0 || idx > i1) continue;
      float x = std::floor(X(idx)) + 0.5f, y = std::round(Y(f.notional / f.qty));
      if (y < plot.y + 3 || y > plot.y + plot.h - 3) continue;
      int sd = f.buy ? 0 : 1;
      if (lastX[sd] - x < pinW + 2) continue;
      lastX[sd] = x;
      Rect hr{x - 10, y - 10, 20, 20};
      bool hv = hot(hr) && !g_chartDrag && !menuHot;
      float hova = anim(key(A_HOVER, K_FILLMK, (uint64_t)f.bucket * 2 + (uint64_t)sd), hv ? 1.0 : 0.0, 110);
      Color base = f.buy ? T[C_BUY] : T[C_SELL], onc = f.buy ? T[C_ON_BUY] : T[C_ON_SELL];
      Color col = blend(base, T[C_INK], 0.22f * hova);

      float rr = 7.5f + 1.5f * hova;
      dl.circle(x, y, rr + 2.0f, T[C_PANEL]);
      dl.circle(x, y, rr, col);
      label(dl, {x - 8.5f, y - 8, 16, 16}, f.buy ? "B" : "S", onc, phone ? 9.0f : 9.5f, DrawList::Center, true);
      hit(hr, K_FILLMK, sd, f.seq);
      if (hv) hov = {true, f, x, y};
    }
  }
  dl.popClip();

  auto polyRuns = [&](const std::vector<double>& v, auto&& toY, Color c, float th) {
    if ((int)v.size() != n) return;
    xy.clear();
    auto flush = [&]() { if (xy.size() >= 4) dl.polyline(xy.data(), (int)xy.size() / 2, c, th); xy.clear(); };
    for (int i = i0; i <= i1; ++i) {
      if (std::isnan(v[i])) { flush(); continue; }
      xy.push_back(X(i)); xy.push_back(toY(v[i], G(i)));
    }
    flush();
  };
  auto at = [&](const std::vector<double>& v, int i) { return (int)v.size() > i && !std::isnan(v[i]) ? v[i] : kNA; };
  auto fnum = [&](double v, int dec) { return std::isnan(v) ? std::string("—") : fmtNum(v, dec); };
  for (auto& pn : panes) {
    Rect pr = pn.r;
    if (art) dl.rect({pr.x, pr.y, pr.w, 1}, hairline(0.06f));
    else dl.rect({pr.x, pr.y, pr.w, 1}, T[C_LINE]);
    if (art && pn.id != I_VOL) dl.rect({pr.x + pr.w, pr.y, axis.w, 1}, hairline(0.06f));
    const bool artVol = (art || phone) && pn.id == I_VOL;
    const float vh = artVol ? boxH * (phone ? 0.16f : 0.17f) : pr.h - 22 - (pn.id == I_VOL ? 0.0f : 4.0f);
    const float vt = artVol ? pr.y + pr.h - vh : pr.y + 22;
    const float lx = axis.x + 8, lw = axis.w - 8;
    if (pn.id == I_VOL) {
      double vmaxOwn = 0, vmaxBack = 0;
      for (int i = i0; i <= i1; ++i) {
        if (cs[i].v > 0) vmaxOwn = std::max(vmaxOwn, cs[i].v);
        else if (cs[i].bv > 0) vmaxBack = std::max(vmaxBack, cs[i].bv);
      }
      double vOwn = vmaxOwn > 0 ? animD(key(A_CHART, (uint64_t)m->id, 6), vmaxOwn, 200, vmaxOwn) : 0;
      double vBack = vmaxBack > 0 ? animD(key(A_CHART, (uint64_t)m->id, 9), vmaxBack, 200, vmaxBack) : 0;
      if (vOwn > 0 || vBack > 0) {
        dl.pushClip({pr.x, vt, pr.w, vh});
        for (int i = i0; i <= i1; ++i) {
          bool own = cs[i].v > 0;
          float bh = 0;
          if (own && vOwn > 0) {
            bh = std::max(2.0f, (float)(cs[i].v / vOwn) * vh);
          } else if (!own && cs[i].bv > 0 && vBack > 0) {
            bh = std::max(1.5f, (float)(cs[i].bv / vBack) * (vh * 0.72f));
          } else {
            continue;
          }
          bh = std::min(bh, vh);
          const float lift = ca > 0.01f && i == crossI ? 0.3f * ca : 0.0f;
          Color col = artVol ? fade(T[cs[i].c >= cs[i].o ? C_BUY : C_SELL], (own ? 0.34f : 0.2f) + lift)
                             : over(cs[i].c >= cs[i].o ? C_BUY : C_SELL, own ? 0.34f : 0.18f);
          dl.rect({std::floor(X(i)) - bOff, vt + vh - bh, bw, bh}, col, artVol ? 0.0f : std::min(2.0f, bw * 0.3f));
        }
        dl.popClip();
      }
      if (phone) {

      } else if (artVol) {
        std::string vs = hc.v > 0 ? size(*m, hc.v) + " " + coin(*m) : hc.bv > 0 ? size(*m, hc.bv) + " " + coin(*m) + " \xc2\xb7 index" : "0 " + coin(*m);
        num(dl, {pr.x, pr.y + boxH * 0.01f, pr.w, 14.85f}, "Vol " + vs, T[C_DIM], 11, DrawList::Left);
      } else if (hc.v > 0) {
        runs(dl, pr.x + 12, pr.y + 6, 15, {{"Volume ", T[C_DIM], false}, {size(*m, hc.v) + " " + coin(*m), T[C_INK], false}});
      } else if (hc.bv > 0) {
        runs(dl, pr.x + 12, pr.y + 6, 15, {{"Volume ", T[C_DIM], false}, {size(*m, hc.bv) + " " + coin(*m), T[C_DIM], false}, {" · index", T[C_DIM], false}});
      } else {
        runs(dl, pr.x + 12, pr.y + 6, 15, {{"Volume ", T[C_DIM], false}, {std::string("0 ") + coin(*m), T[C_DIM], false}});
      }
    } else if (pn.id == I_RSI) {
      const float rt = vt + 3, rh = vh - 6;
      auto Yr = [&](double q, float) { return rt + (float)(100.0 - q) / 100.0f * rh; };
      float y70 = rt + 0.30f * rh, y30 = rt + 0.70f * rh;
      dl.rect({pr.x, y70, pr.w, y30 - y70}, over(C_ACCENT, 0.05f));
      dl.linePattern(pr.x, std::round(y70) + 0.5f, pr.x + pr.w, std::round(y70) + 0.5f, over(C_DIM, 0.45f), 1.0f, DrawList::LineStyle::Dashed);
      dl.linePattern(pr.x, std::round(y30) + 0.5f, pr.x + pr.w, std::round(y30) + 0.5f, over(C_DIM, 0.45f), 1.0f, DrawList::LineStyle::Dashed);
      dl.pushClip({pr.x, vt, pr.w, vh});
      polyRuns(s_rsi, Yr, indColor(I_RSI), 1.5f);
      dl.popClip();
      for (double q : {70.0, 30.0}) num(dl, {lx, Yr(q, 1) - 8, lw, 16}, fmtNum(q, 0), T[C_DIM], 10, DrawList::Left);
      double rv = at(s_rsi, hiIdx);
      Color rc = std::isnan(rv) ? T[C_DIM] : rv >= 70 ? T[C_SELL] : rv <= 30 ? T[C_BUY] : T[C_INK];
      runs(dl, pr.x + 12, pr.y + 6, 15, {{indName(I_RSI) + " ", T[C_DIM], false}, {fnum(rv, 2), rc, false}});
    } else if (pn.id == I_MACD) {
      double mx = 0;
      for (int i = i0; i <= i1; ++i) {
        if (!std::isnan(s_mac[i])) mx = std::max(mx, std::fabs(s_mac[i]));
        if (!std::isnan(s_sig[i])) mx = std::max(mx, std::fabs(s_sig[i]));
        if (!std::isnan(s_hist[i])) mx = std::max(mx, std::fabs(s_hist[i]));
      }
      mx = animD(key(A_CHART, (uint64_t)m->id, 7), mx > 0 ? mx * 1.15 : 1.0, 240);
      const float mt = vt + 3, mh = vh - 6, zero = mt + mh * 0.5f;
      auto Ym = [&](double v, float) { return zero - (float)(v / mx) * mh * 0.5f; };
      dl.pushClip({pr.x, vt, pr.w, vh});
      dl.rect({pr.x, std::floor(zero), pr.w, 1}, over(C_LINE, 0.9f));
      if ((int)s_hist.size() == n) {
        for (int i = i0; i <= i1; ++i) {
          if (std::isnan(s_hist[i])) continue;
          float y = Ym(s_hist[i] * G(i), 1), x = std::floor(X(i)) - bOff;
          bool pos = s_hist[i] >= 0;
          bool grow = i > 0 && !std::isnan(s_hist[i - 1]) && std::fabs(s_hist[i]) >= std::fabs(s_hist[i - 1]);
          Color hc2 = over(pos ? C_BUY : C_SELL, grow ? 0.55f : 0.3f);
          dl.rect({x, std::min(y, zero), bw, std::max(1.0f, std::fabs(zero - y))}, hc2, std::min(1.5f, bw * 0.25f));
        }
      }
      polyRuns(s_mac, Ym, indColor(I_MACD), 1.5f);
      polyRuns(s_sig, Ym, T[C_WARN], 1.3f);
      dl.popClip();
      num(dl, {lx, mt - 8, lw, 16}, "+" + dollars(mx), T[C_DIM], 10, DrawList::Left);
      num(dl, {lx, zero - 8, lw, 16}, "0", T[C_DIM], 10, DrawList::Left);
      num(dl, {lx, mt + mh - 8, lw, 16}, "-" + dollars(mx), T[C_DIM], 10, DrawList::Left);
      double mv = at(s_mac, hiIdx), sv = at(s_sig, hiIdx), hv2 = at(s_hist, hiIdx);
      auto dv = [&](double v) { return std::isnan(v) ? std::string("—") : dollars(v); };
      runs(dl, pr.x + 12, pr.y + 6, 15, {{indName(I_MACD) + "  ", T[C_DIM], false}, {dv(mv) + "  ", indColor(I_MACD), false},
                                       {dv(sv) + "  ", T[C_WARN], false}, {dv(hv2), hv2 >= 0 ? T[C_BUY] : T[C_SELL], false}});
    }
    if (ca > 0.01f) {
      float cx = std::floor(X(crossI)) + 0.5f;
      dl.linePattern(cx, pr.y + 1, cx, pr.y + pr.h, crossC, 1.0f, DrawList::LineStyle::Dashed);
    }
  }

  const bool lastShown = yLast > plot.y + 4 && yLast < plot.y + plot.h - 4;

  const float cdH = art ? 15.0f : 0.0f;

  struct LineTag { float y, cy; size_t k; };
  static std::vector<LineTag> tags;
  tags.clear();
  if (!phone) {
    std::vector<std::pair<float, size_t>> above, below;
    for (size_t k = 0; k < lines.size(); ++k) {
      float y = Y(lines[k].px);
      if (y < plot.y + 10 || y > plot.y + plot.h - 10) continue;
      (y <= yLast ? above : below).push_back({y, k});
    }
    std::sort(above.begin(), above.end(), [](auto& a, auto& b) { return a.first > b.first; });
    std::sort(below.begin(), below.end(), [](auto& a, auto& b) { return a.first < b.first; });
    const float pitch = 20.5f;
    float prev = lastShown ? yLast - 21.0f : 1e9f;
    for (auto& [y, k] : above) { float cy = std::min(y, prev); tags.push_back({y, cy, k}); prev = cy - pitch; }
    prev = lastShown ? yLast + 21.0f + cdH : -1e9f;
    for (auto& [y, k] : below) { float cy = std::max(y, prev); tags.push_back({y, cy, k}); prev = cy + pitch; }
  }

  float markTop = yMark + 0.4f * 16.0f;
  if (markLine) {
    auto clear = [&](float top) {
      if (lastShown && top < yLast + 3.2f + cdH + 1 && top + 16 > yLast - 12.8f - 1) return false;
      for (auto& t : tags) if (top < t.cy + 9.5f + 1 && top + 16 > t.cy - 9.5f - 1) return false;
      return true;
    };
    if (!clear(markTop)) {
      std::vector<float> cand;
      if (lastShown) { cand.push_back(yLast + 3.2f + cdH + 1); cand.push_back(yLast - 12.8f - 17); }
      for (auto& t : tags) { cand.push_back(t.cy + 9.5f + 1); cand.push_back(t.cy - 9.5f - 17); }
      float best = markTop, bestD = 1e9f;
      for (float c : cand)
        if (clear(c) && std::fabs(c - markTop) < bestD) { best = c; bestD = std::fabs(c - markTop); }
      markTop = best;
    }
  }
  if (art) {
    for (double p = std::ceil(lo / step) * step; p < hi; p += step) {
      float y = Y(p);
      if (!gridVis(y)) continue;

      if (lastShown && y > yLast - 0.3f * 16.0f - 17.0f && y < yLast - 0.3f * 16.0f + 17.0f + cdH) continue;
      if (markLine && std::fabs(y - (markTop + 8.0f)) < 17.0f) continue;

      if (ca > 0.3f && std::fabs(y - std::max(box.y, std::min(crossY, box.y + boxH))) < 17.0f) continue;
      bool covered = false;
      for (auto& t : tags) if (std::fabs(y - t.cy) < 16.0f) { covered = true; break; }
      if (covered) continue;
      num(dl, {axis.x + 10, y - 9, axis.w - 10, 18}, usd(*m, p), T[C_DIM], 10.5f, DrawList::Left);
    }
  }

  for (double p = std::ceil(lo / step) * step; p < hi && !art; p += step) {
    float y = Y(p);
    if (!gridVis(y)) continue;
    if (lastShown && std::fabs(y - yLast) < 13.0f) continue;
    num(dl, {axis.x + 8, y - 9, axis.w - 8, 18}, fmtNum(p * m->tickUsd, 0), T[C_DIM], axF, DrawList::Left);
  }
  dl.breakCmd();
  for (auto& t : tags) {
    const ChartLine& l = lines[t.k];
    if (std::fabs(t.cy - t.y) > 0.5f) dl.rect({axis.x, std::round(t.y), 6, 1}, l.c);
    Rect tag{axis.x + 5, std::round(t.cy) - 9.5f, axis.w - 10, 19};
    dl.rect(tag, T[C_PANEL], R(7));
    dl.rectOutline(tag, l.c, 1.0f, R(7));
    num(dl, tag, usd(*m, l.px), l.c, 11, DrawList::Center);
  }

  const float tagH = 16;
  auto axisTag = [&](float top, const std::string& t, Color bg, Color fg, int w8) {
    float tw = numW(dl, t, 10.5f, w8);
    Rect tg{axis.x + 4, std::round(top), std::round(tw + 10), tagH};
    dl.rect(tg, bg, Rd(3));
    num(dl, {tg.x + 5, tg.y, tw + 1, tg.h}, t, fg, 10.5f, DrawList::Left, w8);
    return tg;
  };
  if (markLine && yMark > plot.y && yMark < plot.y + plot.h) axisTag(markTop, usd(*m, m->mark), tagBg(), ink2(), 0);
  if (lastShown && art) {
    dl.breakCmd();
    std::string t = usd(*m, last.c);
    float tw = numW(dl, t, 10.5f, 1);
    Rect tag{axis.x + 4, std::round(yLast - 0.8f * tagH), std::round(tw + 10), tagH};
    Color on = up ? T[C_ON_BUY] : T[C_ON_SELL];
    if (!g_light && !g_renderer.fastPath()) {
      cssShadow(dl, tag, Rd(3), 12, 0, 0, fade(lastCol, 0.09f));
      cssShadow(dl, tag, Rd(3), 6, 2, 0, black(0.5f));
    }
    dl.rect(tag, blend(lastCol, kWhite, 0.30f * tagFlash), Rd(3));
    num(dl, {tag.x + 5, tag.y, tw + 1, tag.h}, t, on, 10.5f, DrawList::Left, 1);

    double left = std::max(0.0, (last.t + 1) * iv - emscripten_date_now()) / 1000.0;
    char cd[24];
    long long sec = (long long)left;
    if (sec >= 86400) snprintf(cd, sizeof cd, "%lldd %lldh", sec / 86400, sec % 86400 / 3600);
    else if (sec >= 3600) snprintf(cd, sizeof cd, "%lld:%02lld:%02lld", sec / 3600, sec % 3600 / 60, sec % 60);
    else snprintf(cd, sizeof cd, "%02lld:%02lld", sec / 60, sec % 60);
    Rect ct{tag.x, tag.y + tag.h + 1, tag.w, cdH - 1};
    dl.rect(ct, mix(lastCol, T[C_PANEL], 0.26f), Rd(3));
    num(dl, ct, cd, g_light ? blend(lastCol, hexColor(0x000000), 0.4f) : blend(lastCol, kWhite, 0.72f), 10.0f, DrawList::Center);
  } else if (lastShown) {

    std::string t = usd(*m, last.c);
    float tw = numW(dl, t, axF, 1), th = std::round(axF * 1.35f + 2);
    Rect tag{axis.x + 3, std::round(yLast - th * 0.5f), std::round(tw + 8), th};
    Color on = up ? T[C_ON_BUY] : T[C_ON_SELL];
    bool darkText = on.r * 0.3f + on.g * 0.59f + on.b * 0.11f < 0.5f;
    dl.rect(tag, blend(lastCol, darkText ? hexColor(0xFFFFFF) : hexColor(0x000000), 0.30f * tagFlash), Rd(3));
    num(dl, {tag.x + 4, tag.y, tw + 1, tag.h}, t, on, axF, DrawList::Left, 1);
  }
  if (art && ca > 0.01f) {
    dl.breakCmd();
    float t = std::max(box.y, std::min(crossY, box.y + boxH));
    axisTag(t - tagH * 0.5f, usd(*m, hi - (t - mapY) / mapH * (hi - lo)), fade(tagBg(), ca), fade(T[C_INK], ca), 0);
  }
  if (timeR.h > 0) {
    float lastRight = -1e9f;
    for (int i = i0; i <= i1; ++i) {
      double t = cs[i].t * iv;
      if (std::fmod(t + tAlign, stepMs) != 0) continue;
      bool day = stepMs >= 86400e3 || std::fmod(t + tz, 86400e3) == 0;
      std::string s = day ? dayLabel(t) : clock(t, false);
      float tw = numW(dl, s, art ? 10.5f : axF);
      float l = std::round(X(i) - tw * 0.5f);
      if (l < timeR.x + (art ? 8 : 0) || l + tw > std::min(plot.x + plot.w - 2, timeR.x + timeR.w) || l < lastRight + 12) continue;

      if (art) num(dl, {l, timeR.y + 6, tw + 1, 14.2f}, s, T[C_DIM], 10.5f, DrawList::Left);
      else num(dl, {l, timeR.y, tw + 1, timeR.h}, s, T[C_DIM], axF, DrawList::Left);
      lastRight = l + tw;
    }
  }
  if (ca > 0.01f && art) {
    dl.breakCmd();
    const Candle& cc = cs[crossI];
    std::string t = dayLabel(cc.t * iv) + " " + clock(cc.t * iv, false);
    float tw = numW(dl, t, 10.5f) + 12;
    float cxm = std::floor(X(crossI)) + 0.5f;
    Rect tt{std::round(cxm - tw * 0.5f), std::round(box.y + boxH - tagH), std::round(tw), tagH};
    dl.rect(tt, fade(tagBg(), ca), Rd(3));
    num(dl, tt, t, fade(T[C_INK], ca), 10.5f, DrawList::Center);

    float dy = std::max(box.y, std::min(crossY, box.y + boxH));
    if (!g_light) cssShadow(dl, {cxm - 3.5f, dy - 3.5f, 7, 7}, 3.5f, 12, 0, 0, fade(hexColor(0xE8EAED), 0.7f * ca));
    dl.circle(cxm, dy, 6.5f, fade(g_light ? T[C_PANEL] : hexColor(0x0C1018), 0.9f * ca));
    dl.circle(cxm, dy, 3.5f, fade(T[C_INK], ca));
  } else if (ca > 0.01f) {
    dl.breakCmd();

    float th = std::round(axF * 1.35f + 2);
    std::string pv = usd(*m, hi - (crossY - mapY) / mapH * (hi - lo));
    float pw = numW(dl, pv, axF);
    Rect pt{axis.x + 3, std::round(crossY - th * 0.5f), std::round(pw + 8), th};
    dl.rect(pt, fade(T[C_RAISED], ca), Rd(3));
    num(dl, {pt.x + 4, pt.y, pw + 1, pt.h}, pv, fade(T[C_INK], ca), axF, DrawList::Left);
    if (timeR.h > 0) {
      const Candle& cc = cs[crossI];
      std::string t = iv >= 14400e3 ? dayLabel(cc.t * iv) + " " + clock(cc.t * iv, false) : clock(cc.t * iv, false);
      float tw = numW(dl, t, axF) + 8;
      Rect tt{std::max(timeR.x, std::min(std::round(X(crossI) - tw * 0.5f), plot.x + plot.w - tw)), std::round(timeR.y + (timeR.h - th) * 0.5f), std::round(tw), th};
      dl.rect(tt, fade(T[C_RAISED], ca), Rd(3));
      num(dl, tt, t, fade(T[C_INK], ca), axF, DrawList::Center);
    }
  }
  if (ca > 0.01f && !phone && !hov.on && crossI >= 0 && crossI < n) {

    const Candle& k = cs[crossI];
    double kc = crossI == n - 1 ? lastC : k.c;
    Color kcCol = kc >= k.o ? T[C_BUY] : T[C_SELL];
    std::string t = dayLabel(k.t * iv) + " " + clock(k.t * iv, false);
    const float lh = 14.85f, cwid = 176, chh = 10 + lh + 2 + 4 + 5 * lh + 4 * 4 + 10;
    float kx = std::floor(X(crossI)) + 0.5f;
    float cx = kx + 14 + cwid > box.x + box.w - 4 ? kx - 14 - cwid : kx + 14;
    float cy = crossY - 118;
    cy = std::max(box.y + 4, std::min(cy, box.y + boxH - chh - 4));
    Rect cr{std::round(cx), std::round(cy), cwid, std::round(chh)};
    float rad = Rd(9);
    dl.breakCmd();
    if (!g_light && !g_renderer.fastPath()) cssShadow(dl, cr, rad, 32, 16, -12, black(0.8f * ca));
    if (g_renderer.effectsEnabled() && !g_light) {
      dl.backdropBlur(cr, rad, 10.0f, ca);
      dl.rect(cr, fade(hexColor(0x101520), 0.82f * ca), rad);
    } else {
      dl.rect(cr, fade(g_light ? T[C_PANEL] : hexColor(0x101520), 0.97f * ca), rad);
    }
    if (!g_light) topSheen(dl, cr, rad, fade(kWhite, 0.06f * ca));
    dl.rectOutline(cr, g_light ? fade(T[C_LINE], ca) : fade(kWhite, 0.08f * ca), 1.0f, rad);
    Color ink = fade(T[C_INK], ca), dim = fade(T[C_DIM], ca);
    label(dl, {cr.x + 12, cr.y + 10, cr.w - 24, lh}, t, fade(ink3(), ca), 11);
    const char* ks[5] = {"Open", "High", "Low", "Close", "Volume"};
    double kv = k.v > 0 ? k.v : k.bv;
    std::string vs[5] = {usd(*m, k.o), usd(*m, k.h), usd(*m, k.l), usd(*m, kc), size(*m, kv) + " " + coin(*m)};
    for (int i = 0; i < 5; ++i) {
      float yy = cr.y + 10 + lh + 2 + 4 + i * (lh + 4);
      num(dl, {cr.x + 12, yy, cr.w - 24, lh}, ks[i], dim, 11, DrawList::Left);
      num(dl, {cr.x + 12, yy, cr.w - 24, lh}, vs[i], i == 3 ? fade(kcCol, ca) : ink, 11, DrawList::Right);
    }
  }
  {
    static FillMk hf{};
    static float hx = 0, hy = 0;
    if (hov.on) { hf = hov.f; hx = hov.x; hy = hov.y; }
    float ta = anim(key(A_FADE, 41), hov.on ? 1.0 : 0.0, 110);
    if (ta > 0.01f && hf.qty > 0) {
      dl.breakCmd();
      double avg = hf.notional / hf.qty;
      std::string l1 = std::string(hf.buy ? "Bought " : "Sold ") + size(*m, hf.qty) + " " + coin(*m);
      std::string l2 = "Avg " + usd(*m, avg) + (hf.n > 1 ? " · " + std::to_string(hf.n) + " fills" : std::string());
      std::string l3 = (iv >= 14400e3 ? dayLabel(hf.t) + " " : std::string()) + clock(hf.t, true);
      std::string l4 = hf.seq > 0 ? "Click for the receipt" : "Receipt follows in a moment";
      float w = std::max(std::max(textW(dl, l1, 12, true), anyW(dl, l2, 11)), std::max(anyW(dl, l3, 11), textW(dl, l4, 11))) + 28;
      float h = 18 + 22 + 3 * 17;
      float bx = hx + 18 + (1 - ease(ta)) * 4;
      if (bx + w > plot.x + plot.w - 6) bx = hx - 18 - w - (1 - ease(ta)) * 4;
      Rect tr{std::round(bx), std::round(std::max(plot.y + 6, std::min(plot.y + plot.h - h - 6, hy - h * 0.5f))), w, h};
      Color side = hf.buy ? T[C_BUY] : T[C_SELL];
      dl.shadow(tr, R(10), 22.0f, 6.0f, hexColor(0x000000, (g_light ? 0.14f : 0.45f) * ta));
      dl.rect(tr, mix(T[C_RAISED], T[C_PANEL], ta), R(10));
      dl.rectOutline(tr, mix(T[C_LINE], T[C_PANEL], ta), 1.0f, R(10));
      dl.rect({tr.x + 1, tr.y + 12, 2, 16}, mix(side, T[C_RAISED], ta), 1);
      float ty = tr.y + 9;
      label(dl, {tr.x + 14, ty, w - 20, 20}, l1, mix(side, T[C_RAISED], ta), 12, DrawList::Left, true);
      ty += 25;
      any(dl, {tr.x + 14, ty, w - 20, 17}, l2, mix(T[C_INK], T[C_RAISED], ta), 11);
      any(dl, {tr.x + 14, ty + 17, w - 20, 17}, l3, mix(T[C_DIM], T[C_RAISED], ta), 11);
      label(dl, {tr.x + 14, ty + 34, w - 20, 17}, l4, mix(T[C_DIM], T[C_RAISED], ta * 0.8f), 11);
    }
  }
  float dim = anim(key(A_CHART, 8), holding ? 0.55 : 0.0, holding ? 160 : 320);
  if (dim > 0.01f) {
    Rect all{plot.x, plot.y, plot.w + axis.w + 1, plot.h + volR.h + timeR.h};
    veil(dl, all, dim);
    std::string t = std::string("Loading ") + kIntervals[g_interval].label;
    float w = textW(dl, t, 11, true) + 34;
    Rect chip{std::round(plot.x + plot.w * 0.5f - w * 0.5f), std::round(plot.y + plot.h * 0.5f - 13), w, 26};
    float a = dim / 0.55f;
    dl.shadow(chip, R(13), 14.0f, 4.0f, hexColor(0x000000, (g_light ? 0.10f : 0.35f) * a));
    dl.rect(chip, mix(T[C_RAISED], T[C_PANEL], a), R(13));
    dl.rectOutline(chip, mix(T[C_LINE], T[C_PANEL], a), 1.0f, R(13));
    g_busy = true;
    for (int k = 0; k < 6; ++k) {
      float ang = (float)(g_now * 7.0) + k * 0.55f;
      dl.circle(chip.x + 15 + std::cos(ang) * 4.5f, chip.y + 13 + std::sin(ang) * 4.5f, 1.1f, mix(T[C_ACCENT], T[C_PANEL], a * (0.25f + k * 0.15f)));
    }
    label(dl, {chip.x + 25, chip.y, w - 25, chip.h}, t, mix(T[C_INK], T[C_PANEL], a), 11, DrawList::Left, true);
  }
  float lv = anim(key(A_FADE, 3), g_panC > 0.5 && !holding ? 1.0 : 0.0, 160);
  if (lv > 0.02f) {
    dl.breakCmd();
    float bwid = textW(dl, "Live", 11, true) + 46;
    Rect b{plot.x + plot.w - bwid - 10, plot.y + plot.h - 36 + (1 - ease(lv)) * 8, bwid, 26};
    Fb f = fb(b, K_LIVE);
    float hv = std::max(f.hover, f.press);
    dl.shadow(b, R(13), 12.0f, 3.0f, hexColor(0x000000, (g_light ? 0.10f : 0.35f) * lv));
    dl.rect(f.r, mix(blend(T[C_RAISED], T[C_HOVER], hv), T[C_PANEL], lv), R(13));
    dl.rectOutline(f.r, mix(blend(T[C_LINE], T[C_ACCENT], hv * 0.6f), T[C_PANEL], lv), 1.0f, R(13));
    dl.circle(b.x + 13, b.y + 13, 3.0f, mix(T[C_BUY], T[C_PANEL], lv));
    label(dl, {b.x + 21, b.y, bwid, b.h}, "Live", mix(T[C_INK], T[C_PANEL], lv), 11, DrawList::Left, true);
    float ix = b.x + b.w - 15 + hv * 2, iy = b.y + 8;
    float ar[6] = {ix, iy, ix + 5, iy + 5, ix, iy + 10};
    dl.polyline(ar, 3, mix(T[C_ACCENT], T[C_PANEL], lv), 1.6f);
    if (g_panC > 0.5) hit(b, K_LIVE);
  }
}

static void depthPlot(DrawList& dl, Rect plot, Rect axis, Rect timeR, Rect readR) {
  Market* m = market(g_selected);
  if (m->bids.empty() || m->asks.empty()) { label(dl, plot, "The book is empty", T[C_DIM], 12, DrawList::Center); return; }
  double bb = m->bids.front().px, ba = m->asks.front().px, mid = (bb + ba) * 0.5;
  double half = std::max(mid - m->bids.back().px, m->asks.back().px - mid) * 1.04;
  double lo = mid - half, hi = mid + half;
  double cb = 0, ca = 0;
  for (auto& l : m->bids) cb += l.qty;
  for (auto& l : m->asks) ca += l.qty;
  double vmax = std::max(cb, ca) * 1.12;
  auto X = [&](double p) { return (float)(plot.x + (p - lo) / (hi - lo) * plot.w); };
  auto Y = [&](double q) { return (float)(plot.y + plot.h - q / vmax * plot.h); };
  {
    double sp = ba - bb;
    std::vector<Piece> ps = {{m->symbol + " · order book depth", T[C_INK], true}};
    float rx = runs(dl, readR.x, readR.y, readR.h, ps) + 12;
    rx = runs(dl, rx, readR.y, readR.h, {{"Bids ", T[C_DIM], false}, {size(*m, cb) + " " + coin(*m), T[C_BUY], false}}) + 12;
    rx = runs(dl, rx, readR.y, readR.h, {{"Asks ", T[C_DIM], false}, {size(*m, ca) + " " + coin(*m), T[C_SELL], false}}) + 12;
    runs(dl, rx, readR.y, readR.h, {{"Spread ", T[C_DIM], false}, {usd(*m, sp), T[C_INK], false}, {" · " + fmtNum(sp / mid * 1e4, 2) + " bp", T[C_DIM], false}});
  }
  double step = niceStep(vmax / 5.0);
  Color grid = over(C_LINE, 0.7f);
  for (double q = step; q < vmax; q += step) {
    float y = Y(q);
    dl.rect({plot.x, std::floor(y), plot.w, 1}, grid);
    num(dl, {axis.x + 8, y - 9, axis.w - 8, 18}, size(*m, q), T[C_DIM], 11, DrawList::Left);
  }
  dl.rect({axis.x - 1, axis.y, 1, axis.h}, T[C_LINE]);
  dl.pushClip(plot);
  std::vector<float> line;
  double cum = 0;
  float x0 = X(mid);
  line.push_back(x0); line.push_back(Y(0));
  for (size_t i = 0; i < m->bids.size(); ++i) {
    cum += m->bids[i].qty;
    double pTop = m->bids[i].px, pBot = i + 1 < m->bids.size() ? m->bids[i + 1].px : lo;
    float xa = X(pBot), xb = i == 0 ? x0 : X(pTop), y = Y(cum);
    if (i == 0) { line.push_back(X(pTop)); line.push_back(Y(0)); }
    dl.rect({xa, y, std::max(0.5f, (i == 0 ? X(pTop) : xb) - xa), plot.y + plot.h - y}, over(C_BUY, 0.16f));
    line.push_back(X(pTop)); line.push_back(y);
    line.push_back(xa); line.push_back(y);
  }
  dl.polyline(line.data(), (int)line.size() / 2, T[C_BUY], 1.5f);
  line.clear();
  cum = 0;
  line.push_back(x0); line.push_back(Y(0));
  for (size_t i = 0; i < m->asks.size(); ++i) {
    cum += m->asks[i].qty;
    double pBot = m->asks[i].px, pTop = i + 1 < m->asks.size() ? m->asks[i + 1].px : hi;
    float xa = X(pBot), xb = X(pTop), y = Y(cum);
    if (i == 0) { line.push_back(xa); line.push_back(Y(0)); }
    dl.rect({xa, y, std::max(0.5f, xb - xa), plot.y + plot.h - y}, over(C_SELL, 0.16f));
    line.push_back(xa); line.push_back(y);
    line.push_back(xb); line.push_back(y);
  }
  dl.polyline(line.data(), (int)line.size() / 2, T[C_SELL], 1.5f);
  dl.linePattern(x0, plot.y + 24, x0, plot.y + plot.h, over(C_DIM, 0.8f), 1.0f, DrawList::LineStyle::Dashed);
  bool in = plot.contains(g_mouseX, g_mouseY);
  if (in) dl.linePattern(g_mouseX, plot.y, g_mouseX, plot.y + plot.h, over(C_DIM, 0.7f), 1.0f, DrawList::LineStyle::Dashed);
  dl.breakCmd();
  {
    std::string t = "Mid " + usd(*m, mid);
    float w = numW(dl, t, 11) + 16;
    Rect c{x0 - w * 0.5f, plot.y + 6, w, 19};
    dl.rect(c, T[C_RAISED], R(7));
    dl.rectOutline(c, T[C_LINE], 1.0f, R(7));
    num(dl, c, t, T[C_INK], 11, DrawList::Center);
  }
  if (in) {
    double p = lo + (g_mouseX - plot.x) / plot.w * (hi - lo);
    double q = 0;
    bool bid = p < mid;
    if (bid) { for (auto& l : m->bids) if (l.px >= p) q += l.qty; }
    else { for (auto& l : m->asks) if (l.px <= p) q += l.qty; }
    std::string t = usd(*m, p) + " · " + size(*m, q) + " " + coin(*m) + (bid ? " bid" : " ask") + " depth";
    float w = numW(dl, t, 11) + 16;
    float cx = std::max(plot.x + 4, std::min(g_mouseX + 8, plot.x + plot.w - w - 4));
    Rect c{cx, std::max(plot.y + 30, g_mouseY - 30), w, 20};
    dl.rect(c, T[C_HOVER], R(7));
    num(dl, c, t, bid ? T[C_BUY] : T[C_SELL], 11, DrawList::Center);
  }
  dl.popClip();
  dl.rect({timeR.x, timeR.y, timeR.w, 1}, T[C_LINE]);
  double ps = niceStep((hi - lo) / 6.0);
  for (double p = std::ceil(lo / ps) * ps; p < hi; p += ps) {
    float x = X(p);
    std::string t = usd(*m, p);
    float tw = numW(dl, t, 11);
    if (x - tw * 0.5f < plot.x + 4 || x + tw * 0.5f > plot.x + plot.w - 4) continue;
    num(dl, {x - tw * 0.5f, timeR.y + 7, tw + 1, 15}, t, T[C_DIM], 11, DrawList::Left);
  }
}

static void fundingPlot(DrawList& dl, Rect plot, Rect axis, Rect noteR, Rect timeR, Rect readR) {
  Market* m = market(g_selected);
  double ppm = m->fundingPpmH;
  {
    float rx = runs(dl, readR.x, readR.y, readR.h, {{m->symbol + " · funding rate / hour", T[C_INK], true}}) + 12;
    rx = runs(dl, rx, readR.y, readR.h, {{"Now ", T[C_DIM], false}, {fundingPct(ppm), ppm >= 0 ? T[C_BUY] : T[C_SELL], false}}) + 12;
    rx = runs(dl, rx, readR.y, readR.h, {{"Annualized ", T[C_DIM], false}, {sgn(ppm / 1e4 * 24 * 365, 2) + "%", T[C_INK], false}}) + 12;
    runs(dl, rx, readR.y, readR.h, {{ppm >= 0 ? "Longs pay shorts" : "Shorts pay longs", T[C_DIM], false}});
  }
  dl.rect({axis.x - 1, axis.y, 1, axis.h + noteR.h}, T[C_LINE]);
  dl.rect({noteR.x, noteR.y, noteR.w + axis.w + 1, 1}, T[C_LINE]);
  label(dl, {noteR.x + 12, noteR.y + 6, noteR.w - 24, 15}, "Funding accrues every second at the current rate and is settled into your balance when the position changes.", T[C_DIM], 11);
  label(dl, {noteR.x + 12, noteR.y + 24, noteR.w - 24, 15}, "History starts when this page was opened; the node publishes the current rate only.", T[C_DIM], 11);
  dl.rect({timeR.x, timeR.y, timeR.w, 1}, T[C_LINE]);
  auto& f = m->funding;
  if (f.size() < 2) { label(dl, plot, "Collecting the funding rate", T[C_DIM], 12, DrawList::Center); return; }
  double lo = 0, hi = 0;
  for (auto& p : f) { lo = std::min(lo, p.px); hi = std::max(hi, p.px); }
  double pad = std::max((hi - lo) * 0.15, 1.0);
  lo -= pad; hi += pad;
  double t0 = f.front().t, t1 = std::max(f.back().t, t0 + 1);
  auto X = [&](double t) { return (float)(plot.x + 8 + (t - t0) / (t1 - t0) * (plot.w - 16)); };
  auto Y = [&](double v) { return (float)(plot.y + (hi - v) / (hi - lo) * plot.h); };
  double step = niceStep((hi - lo) / 5.0);
  Color grid = over(C_LINE, 0.7f);
  for (double v = std::ceil(lo / step) * step; v < hi; v += step) {
    float y = Y(v);
    if (y < plot.y + 6 || y > plot.y + plot.h - 6) continue;
    dl.rect({plot.x, std::floor(y), plot.w, 1}, grid);
    num(dl, {axis.x + 8, y - 9, axis.w - 8, 18}, sgn(v / 1e4, 4) + "%", T[C_DIM], 10, DrawList::Left);
  }
  dl.linePattern(plot.x, Y(0), plot.x + plot.w, Y(0), over(C_DIM, 0.6f), 1.0f, DrawList::LineStyle::Dashed);
  std::vector<float> xy;
  size_t stride = std::max<size_t>(1, f.size() / 2000);
  for (size_t i = 0; i < f.size(); i += stride) { xy.push_back(X(f[i].t)); xy.push_back(Y(f[i].px)); }
  xy.push_back(X(f.back().t)); xy.push_back(Y(f.back().px));
  dl.polyline(xy.data(), (int)xy.size() / 2, T[C_ACCENT], 1.6f);
  dl.breakCmd();
  Rect tag{axis.x + 5, Y(ppm) - 10.5f, axis.w - 10, 21};
  dl.rect(tag, ppm >= 0 ? T[C_BUY] : T[C_SELL], R(7));
  num(dl, tag, sgn(ppm / 1e4, 4) + "%", ppm >= 0 ? T[C_ON_BUY] : T[C_ON_SELL], 10, DrawList::Center, true);
  for (int k = 0; k < 5; ++k) {
    double t = t0 + (t1 - t0) * k / 4;
    std::string s = clock(t, true);
    float tw = numW(dl, s, 11);
    float x = std::max(timeR.x + 12, std::min(X(t) - tw * 0.5f, plot.x + plot.w - tw - 4));
    num(dl, {x, timeR.y + 7, tw + 1, 15}, s, T[C_DIM], 11, DrawList::Left);
  }
}

static void detailsView(DrawList& dl, Rect body) {
  Market* m = market(g_selected);
  float x = body.x + 16, y = body.y + 14;
  bool two = body.w > 640;
  float colW = two ? (body.w - 48) * 0.5f : body.w - 32;
  label(dl, {x, y, colW, 18}, m->symbol + " · perpetual", T[C_INK], 13, DrawList::Left, true);
  y += 26;
  std::string c = coin(*m);
  double qUsd = m->qptl / 1e6;
  struct KV { std::string k, v; Color c; };
  std::vector<KV> kv = {
    {"Settlement", "USDC, cross margin", T[C_INK]},
    {"Tick size", fmtNum(m->tickUsd, priceDecimals(*m)) + " USD", T[C_INK]},
    {"Lot size", fmtNum(m->lot, sizeDecimals(*m)) + " " + c, T[C_INK]},
    {"Quote per tick · lot", m->qptl > 0 ? "$" + trimZeros(fmtNum(qUsd, 6)) + " (" + fmtNum(m->qptl, 0) + " micro-USDC)" : "—", T[C_INK]},
    {"Max leverage", m->maxLev > 0 ? fmtNum(m->maxLev, 0) + "×" : "—", T[C_INK]},
    {"Open interest", size(*m, m->oiLots) + " " + c + " · " + money(m->oiUsd), T[C_INK]},
    {"Mark / index", usd(*m, m->mark) + " / " + usd(*m, m->index), T[C_INK]},
    {"24h change", sgn(m->chg * m->tickUsd, priceDecimals(*m)) + " / " + sgn(m->chgPct, 2) + "%", m->chg >= 0 ? T[C_BUY] : T[C_SELL]},
    {"24h high / low", usd(*m, m->hi24) + " / " + usd(*m, m->lo24), T[C_INK]},
    {"24h volume", compactUsd(m->volUsd) + " · " + size(*m, m->volLots) + " " + c + " · " + fmtNum(m->trades24, 0) + " trades", T[C_INK]},
    {"Funding / hour", fundingPct(m->fundingPpmH) + ", accrues every second", m->fundingPpmH >= 0 ? T[C_BUY] : T[C_SELL]},
    {"Taker delay", "Retail 200 ms · API 100 ms · Cancels 0 ms", T[C_INK]},
    {"Fees", "None, maker and taker", T[C_INK]},
  };
  float rowH = 26;
  dl.pushClip(body);
  for (auto& e : kv) {
    if (y + rowH > body.y + body.h) break;
    dl.rect({x, y + rowH - 1, colW, 1}, over(C_LINE, 0.7f));
    label(dl, {x, y, colW * 0.42f, rowH}, e.k, T[C_DIM], 12);
    any(dl, {x + colW * 0.42f, y, colW * 0.58f, rowH}, e.v, e.c, 12, DrawList::Right);
    y += rowH;
  }
  float rx = two ? x + colW + 16 : x, ry = two ? body.y + 14 : y + 16;
  label(dl, {rx, ry, colW, 18}, "Margin tiers", T[C_INK], 13, DrawList::Left, true);
  ry += 26;
  const char* th[4] = {"Position value up to", "Initial", "Maintenance", "Max leverage"};
  float cws[4] = {0.34f, 0.18f, 0.24f, 0.24f};
  float cx = rx;
  for (int i = 0; i < 4; ++i) {
    label(dl, {cx, ry, colW * cws[i], 20}, th[i], T[C_DIM], 11, i ? DrawList::Right : DrawList::Left);
    cx += colW * cws[i];
  }
  ry += 22;
  for (auto& t : m->tiers) {
    dl.rect({rx, ry - 1, colW, 1}, over(C_LINE, 0.7f));
    std::string v[4] = {t.maxUsd > 1e12 ? "No limit" : money(t.maxUsd), fmtNum(t.imBps / 100, 2) + "%", fmtNum(t.mmBps / 100, 2) + "%", fmtNum(t.lev, 0) + "×"};
    cx = rx;
    for (int i = 0; i < 4; ++i) {
      any(dl, {cx, ry, colW * cws[i], 24}, v[i], T[C_INK], 12, i ? DrawList::Right : DrawList::Left);
      cx += colW * cws[i];
    }
    ry += 24;
  }
  if (m->tiers.empty()) { label(dl, {rx, ry, colW, 24}, "—", T[C_DIM], 12); ry += 24; }
  ry += 16;
  label(dl, {rx, ry, colW, 18}, "Oracle sources", T[C_INK], 13, DrawList::Left, true);
  ry += 26;
  const char* oh[4] = {"Source", "Price", "Weight", "Age"};
  float ows[4] = {0.4f, 0.24f, 0.18f, 0.18f};
  cx = rx;
  for (int i = 0; i < 4; ++i) {
    label(dl, {cx, ry, colW * ows[i], 20}, oh[i], T[C_DIM], 11, i ? DrawList::Right : DrawList::Left);
    cx += colW * ows[i];
  }
  ry += 22;
  for (auto& s : m->sources) {
    dl.rect({rx, ry - 1, colW, 1}, over(C_LINE, 0.7f));
    dl.circle(rx + 4, ry + 12, 3.0f, s.used ? T[C_BUY] : T[C_DIM]);
    std::string v[4] = {s.name, fmtNum(s.usd, priceDecimals(*m)), fmtNum(s.weight * 100, 0) + "%", fmtNum(s.ageMs, 0) + " ms"};
    cx = rx;
    for (int i = 0; i < 4; ++i) {
      any(dl, {i ? cx : cx + 14, ry, colW * ows[i] - (i ? 0 : 14), 24}, v[i], i == 0 && !s.used ? T[C_DIM] : T[C_INK], 12, i ? DrawList::Right : DrawList::Left);
      cx += colW * ows[i];
    }
    ry += 24;
  }
  if (m->sources.empty()) label(dl, {rx, ry, colW, 24}, "—", T[C_DIM], 12);
  dl.popClip();
}

EM_JS(void, js_tv_layout, (double x, double y, double w, double h, int show, double hx, double hy, double hw, double hh), {
  if (window.ndTv) window.ndTv.layout(x, y, w, h, show, hx, hy, hw, hh);
});
EM_JS(void, js_tv_candles, (const double* p, int n, int full, int precision, double minMove, double ivSec, const char* title), {
  if (window.ndTv) window.ndTv.candles(HEAPF64.slice(p >> 3, (p >> 3) + n * 7), n, full, precision, minMove, ivSec, UTF8ToString(title));
});
EM_JS(void, js_tv_lines, (const char* json), { if (window.ndTv) window.ndTv.lines(UTF8ToString(json)); });
EM_JS(void, js_tv_marks, (const double* p, int n), { if (window.ndTv) window.ndTv.marks(HEAPF64.slice(p >> 3, (p >> 3) + n * 6), n); });
EM_JS(void, js_tv_indicators, (const char* cfg), { if (window.ndTv) window.ndTv.indicators(UTF8ToString(cfg)); });
EM_JS(void, js_tv_loading, (int on), { if (window.ndTv) window.ndTv.loading(on); });

static bool g_tv = true;
static bool g_tvReady = false;
static bool tvOn() { return g_tv && g_tvReady; }

static void tvPlace(bool show, Rect body) {
  static double last[9] = {-1, 0, 0, 0, 0, 0, 0, 0, 0};
  Rect hole{0, 0, 0, 0};
  if (show)
    for (auto& b : g_menuBlock) {
      Rect i = b.w > 0 ? b.intersect(body) : Rect{0, 0, 0, 0};
      if (i.w <= 0 || i.h <= 0) continue;
      if (hole.w <= 0) hole = i;
      else {
        float x0 = std::min(hole.x, i.x), y0 = std::min(hole.y, i.y);
        hole = {x0, y0, std::max(hole.x + hole.w, i.x + i.w) - x0, std::max(hole.y + hole.h, i.y + i.h) - y0};
      }
    }
  double v[9] = {body.x, body.y, body.w, body.h, show ? 1.0 : 0.0, hole.x - body.x, hole.y - body.y, hole.w, hole.h};
  if (!show) for (int i = 0; i < 4; ++i) v[i] = last[i];
  if (std::memcmp(v, last, sizeof v) == 0) return;
  std::memcpy(last, v, sizeof v);
  js_tv_layout(v[0], v[1], v[2], v[3], show ? 1 : 0, v[5], v[6], v[7], v[8]);
}

static std::string hexOf(Color c) {
  char b[8];
  snprintf(b, sizeof b, "#%02X%02X%02X", (int)std::lround(c.r * 255), (int)std::lround(c.g * 255), (int)std::lround(c.b * 255));
  return b;
}

static void tvSync() {
  static std::vector<Candle> cur;
  static std::vector<double> buf;
  static std::vector<ChartLine> lines;
  static std::vector<FillMk> fmk;
  static uint64_t shown = 0, sentKey = 0;
  static double keyAt = 0, sentFirst = 0, sentMarks = -1;
  static size_t sentN = 0;
  static Candle sentLast{}, sentPrev{};
  static std::string sentLines = "?", sentInd;

  Market* m = market(g_selected);
  const double iv = kIntervals[g_interval].ms;
  const uint64_t k = key(A_CHART, (uint64_t)m->id, (uint64_t)(g_interval * 2 + g_priceSource)) ^ bits(m->tickUsd);
  if (k != shown) { shown = k; keyAt = g_now; sentKey = 0; js_tv_loading(1); }

  std::string ind;
  for (int i = 0; i < kIndCount; ++i) ind += std::string(g_ind[i].on ? "1:" : "0:") + std::to_string(g_ind[i].period) + ",";
  if (ind != sentInd) { sentInd = ind; js_tv_indicators(ind.c_str()); }

  buildCandles(*m, iv, 1 << 30, cur);
  const bool ready = m->mark > 0 && !cur.empty() && ((m->histIv == iv && m->histSrc == g_priceSource) || g_now - keyAt > 1.5);
  if (!ready) return;
  const size_t n = cur.size();
  auto put = [&](const Candle& c) {
    const double row[7] = {c.t * iv / 1000.0, c.o * m->tickUsd, c.h * m->tickUsd, c.l * m->tickUsd, c.c * m->tickUsd,
                           (c.v > 0 ? c.v : c.bv) * m->lot, c.v > 0 ? 1.0 : 0.0};
    buf.insert(buf.end(), row, row + 7);
  };
  auto same = [](const Candle& a, const Candle& b) {
    return a.t == b.t && a.o == b.o && a.h == b.h && a.l == b.l && a.c == b.c && a.v == b.v && a.bv == b.bv;
  };

  const bool grew = n == sentN + 1 && n >= 2 && cur[n - 2].t == sentLast.t;

  const bool fixed = n >= 2 && n == sentN && cur[n - 2].t == sentPrev.t && !same(cur[n - 2], sentPrev);
  const bool full = sentKey != k || cur[0].t != sentFirst || fixed || (!grew && (n != sentN || cur[n - 1].t != sentLast.t));
  std::string title = m->symbol + " \xc2\xb7 " + kIntervals[g_interval].label + (g_priceSource == 0 ? " \xc2\xb7 Last trade" : " \xc2\xb7 Mark price");
  buf.clear();
  if (full) {
    buf.reserve(n * 7);
    for (auto& c : cur) put(c);
  } else if (grew) {
    put(cur[n - 2]);
    put(cur[n - 1]);
  } else if (!same(cur[n - 1], sentLast)) {
    put(cur[n - 1]);
  }
  if (!buf.empty()) js_tv_candles(buf.data(), (int)(buf.size() / 7), full ? 1 : 0, priceDecimals(*m), m->tickUsd, iv / 1000.0, title.c_str());
  if (full) js_tv_loading(0);
  sentKey = k; sentN = n; sentFirst = cur[0].t; sentLast = cur[n - 1];
  sentPrev = n >= 2 ? cur[n - 2] : Candle{};

  chartLines(m, lines);
  std::string json = "[";
  for (auto& l : lines) {
    char row[384];
    snprintf(row, sizeof row, "%s{\"p\":%.10g,\"k\":%d,\"a\":\"%s\",\"b\":\"%s\",\"c\":\"%s\",\"on\":\"%s\",\"v\":\"%s\",\"m\":%d,\"id\":%.0f}",
             json.size() > 1 ? "," : "", l.px * m->tickUsd, l.kind, l.a.c_str(), l.b.c_str(), hexOf(l.c).c_str(), hexOf(l.on).c_str(),
             hexOf(l.vc).c_str(), m->id, l.oid);
    json += row;
  }
  json += "]";
  if (json != sentLines) { sentLines = json; js_tv_lines(json.c_str()); }

  collectFills(m->id, iv, fmk);
  std::sort(fmk.begin(), fmk.end(), [](const FillMk& a, const FillMk& b) { return a.bucket < b.bucket || (a.bucket == b.bucket && a.buy && !b.buy); });
  double sig = (double)fmk.size() * 7919.0 + (double)(k % 1000003);
  for (auto& f : fmk) sig += f.bucket * (f.buy ? 3.0 : 5.0) + f.qty + f.seq * 1e-3 + f.n;
  if (sig != sentMarks) {
    sentMarks = sig;
    buf.clear();
    for (auto& f : fmk) {
      const double row[6] = {f.bucket * iv / 1000.0, f.buy ? 1.0 : 0.0, f.qty > 0 ? f.notional / f.qty * m->tickUsd : 0.0, f.qty * m->lot,
                             (double)f.n, f.t / 1000.0};
      buf.insert(buf.end(), row, row + 6);
    }
    js_tv_marks(buf.data(), (int)fmk.size());
  }
}

static void drawChart(DrawList& dl, Rect r) {
  card(dl, r, 20, 0.5f);
  panelHead(dl, r);
  if (g_chartView > 1) g_chartView = 0;
  const float ty = r.y + 8;
  float x = r.x + 1 + 10;
  for (int i = 0; i < kIntervalDesk; ++i) x += tab(dl, x, ty, kIntervals[i].label, i == g_interval, K_INTERVAL, i, true) + 4;
  dl.rect({std::round(x + 6), r.y + 14, 1, 16}, sepInk());
  x += 6 + 1 + 6 + 4;
  {
    float w = tabW(dl, "Indicators");
    g_indAnchor = {std::round(x), std::round(ty), w, 28};
    g_indAnchorSeen = g_frame;
    x += tab(dl, x, ty, "Indicators", g_indOpen, K_IND, 0, false, "", 28, false) + 4;
  }
  x += tab(dl, x, ty, "Depth", g_chartView == 1, K_CVIEW, g_chartView == 1 ? 0 : 1, false, "", 28, false) + 4;
  {
    float wl = tabW(dl, "Last"), wm = tabW(dl, "Mark");
    float rx = r.x + r.w - 1 - 10 - wl - 2 - wm;
    if (rx > x + 8) {
      tab(dl, rx, ty, "Last", g_priceSource == 0, K_PSRC, 0);
      tab(dl, rx + wl + 2, ty, "Mark", g_priceSource == 1, K_PSRC, 1);
    }
  }

  static Switcher sw;
  switchStep(sw, g_chartView);
  const float rise = switchRise(sw);
  Rect body{r.x + 1, r.y + kHeadH + 1, r.w - 2, r.h - kHeadH - 2};
  const float padL = 12, padT = 10, legH = 15.5f, legGap = 6, timeH = 28.2f, axisW = 74;
  Rect readR{body.x + padL, body.y + padT + rise, body.w - padL - axisW, legH};
  const float top = body.y + padT + legH + legGap + rise;
  const float boxW = body.w - padL - axisW;
  const float avail = std::max(60.0f, body.y + body.h - timeH - top);
  dl.pushClip(body);
  const bool tv = tvOn() && sw.shown == 0;
  tvPlace(tv, body);
  if (tv) {
    tvSync();
  } else if (sw.shown == 0) {
    g_paneN = 0;
    int nOther = 0;
    if (g_ind[I_VOL].on) g_paneIds[g_paneN++] = I_VOL;
    int maxOther = std::max(0, (int)std::floor((avail - 260) / 78));
    for (int i = I_VOL + 1; i < kIndCount && nOther < maxOther && g_paneN < 3; ++i)
      if (g_ind[i].on) { g_paneIds[g_paneN++] = i; ++nOther; }
    float boxH = avail - 78.0f * (float)nOther;
    g_artBoxH = boxH;
    float ph = g_ind[I_VOL].on ? boxH * 0.79f : boxH;
    Rect pPlot{body.x + padL, top, boxW, ph};
    Rect pPanes{pPlot.x, top + ph, boxW, avail - ph};
    Rect pAxis{pPlot.x + boxW, top, axisW, ph};
    Rect pTime{body.x + padL, top + avail, boxW + axisW, timeH};
    pricePlot(dl, pPlot, pAxis, pPanes, pTime, readR, false);
  } else if (sw.shown == 1) {
    depthPlot(dl, {body.x + padL, top, boxW, avail}, {body.x + padL + boxW, top, axisW, avail}, {body.x + padL, top + avail, boxW + axisW, timeH}, readR);
  } else if (sw.shown == 2) {
    fundingPlot(dl, {body.x, top, body.w - axisW, avail - 44}, {body.x + body.w - axisW, top, axisW, avail - 44},
                {body.x, top + avail - 44, body.w - axisW, 44}, {body.x, top + avail, body.w, timeH}, readR);
  } else detailsView(dl, {body.x, body.y + rise, body.w, body.h});
  veil(dl, body, switchVeil(sw), Rd(10), true);
  dl.popClip();
}

static void grouped(const std::vector<Level>& in, bool ask, double step, std::vector<Level>& out) {
  out.clear();
  for (auto& l : in) {
    double p = ask ? std::ceil(l.px / step) * step : std::floor(l.px / step) * step;
    if (!out.empty() && out.back().px == p) out.back().qty += l.qty;
    else out.push_back({p, l.qty});
  }
}

static Rect g_groupAnchor;
static unsigned g_groupAnchorSeen = 0;
static std::string g_groupLabels[3];
static void drawGroupMenu(DrawList& dl) {
  if (g_frame - g_groupAnchorSeen > 2) g_groupOpen = false;
  float t = anim(key(A_FADE, 20), g_groupOpen ? 1.0 : 0.0, g_groupOpen ? 170 : 120);
  if (t < 0.01f || g_groupAnchorSeen == 0) return;
  float e = ease(t);
  const float itemH = 28, pad = 4;
  Rect a = g_groupAnchor;
  float mw = std::max(a.w, 132.0f);
  Rect menu{a.x + a.w - mw, a.y + a.h + 6 - (1 - e) * 6, mw, 3 * itemH + 2 * pad};
  dl.breakCmd();

  cssShadow(dl, menu, Rd(12), 64, 24, 0, black((g_light ? 0.14f : 0.55f) * t));
  dl.pushClip({menu.x - 2, menu.y - 2, menu.w + 4, (menu.h + 4) * (0.4f + 0.6f * e)});
  dl.rect(menu, fade(T[C_PANEL], t), Rd(12));
  dl.rectOutline(menu, fade(defPal() ? hexColor(0x262E3B) : T[C_LINE], t), 1.0f, Rd(12));
  int hov = -1;
  for (int i = 0; i < 3; ++i) if (hot({menu.x + pad, menu.y + pad + i * itemH, menu.w - 2 * pad, itemH})) hov = i;
  float ha = anim(key(A_FADE, 21), hov >= 0 && g_groupOpen ? 1.0 : 0.0, 110);
  static int lastHov = 0;
  if (hov >= 0) lastHov = hov;
  Rect hr = slide(key(A_SLIDE, 9100), lastHov, {menu.x + pad, menu.y + pad + lastHov * itemH, menu.w - 2 * pad, itemH}, 140);
  if (ha > 0.01f) dl.rect(hr, mix(T[C_HOVER], T[C_PANEL], ha * t), R(7));
  static const char* mult[3] = {"1×", "10×", "100×"};
  for (int i = 0; i < 3; ++i) {
    Rect ir{menu.x + pad, menu.y + pad + i * itemH, menu.w - 2 * pad, itemH};
    bool cur = i == g_group;
    float on = anim(key(A_ON, K_GROUP_ITEM, (uint64_t)i), cur ? 1.0 : 0.0, 150);
    float h = anim(key(A_HOVER, K_GROUP_ITEM, (uint64_t)i), hov == i ? 1.0 : 0.0, 110);
    if (on > 0.01f) {
      float x0 = ir.x + 9, y0 = ir.y + 9;
      float p1 = clamp01(on * 2), p2 = clamp01(on * 2 - 1);
      Color cc = mix(T[C_ACCENT], T[C_PANEL], t);
      dl.line(x0, y0 + 5, x0 + 3.5f * p1, y0 + 5 + 3.5f * p1, cc, 1.6f);
      if (p2 > 0) dl.line(x0 + 3.5f, y0 + 8.5f, x0 + 3.5f + 6.5f * p2, y0 + 8.5f - 8 * p2, cc, 1.6f);
    }
    Color tc = blend(T[C_DIM], T[C_INK], std::max(on, h));
    num(dl, {ir.x + 26, ir.y, ir.w - 30, ir.h}, g_groupLabels[i], mix(tc, T[C_PANEL], t), 12, DrawList::Left, cur);
    label(dl, {ir.x, ir.y, ir.w - 10, ir.h}, mult[i], mix(T[C_DIM], T[C_PANEL], t * (0.7f + 0.3f * h)), 11, DrawList::Right);
    if (g_groupOpen) hit(ir, K_GROUP_ITEM, i);
  }
  dl.popClip();
}

static int indStep(const IndDef& d, int dir) {
  int ref = dir > 0 ? d.period : d.period - 1;
  int s = ref < 20 ? 1 : ref < 60 ? 5 : 10;
  return std::max(d.lo, std::min(d.hi, d.period + dir * s));
}
static void drawIndMenu(DrawList& dl) {
  if (g_frame - g_indAnchorSeen > 2) g_indOpen = false;
  float t = anim(key(A_FADE, 22), g_indOpen ? 1.0 : 0.0, g_indOpen ? 170 : 120);
  if (t < 0.01f || g_indAnchorSeen == 0) { g_indMenuRect = g_menuBlock[1] = {0, 0, 0, 0}; return; }
  float e = ease(t);
  const float rowH = 32, headH = 28, pad = 6, mw = 272;
  const float mh = pad * 2 + headH * 2 + rowH * (float)kIndCount + 4;
  Rect a = g_indAnchor;
  Rect menu{a.x, a.y + a.h + 6 - (1 - e) * 6, mw, mh};
  g_indMenuRect = menu;
  g_menuBlock[1] = g_indOpen ? menu : Rect{0, 0, 0, 0};
  g_inMenu = true;
  struct Done { ~Done() { g_inMenu = false; } } done;
  dl.breakCmd();
  cssShadow(dl, menu, Rd(12), 64, 24, 0, black((g_light ? 0.14f : 0.55f) * t));
  dl.pushClip({menu.x - 2, menu.y - 2, menu.w + 4, (menu.h + 4) * (0.4f + 0.6f * e)});
  dl.rect(menu, fade(T[C_PANEL], t), Rd(12));
  dl.rectOutline(menu, fade(defPal() ? hexColor(0x262E3B) : T[C_LINE], t), 1.0f, Rd(12));
  if (g_indOpen) hit(menu, K_IND_BG, 0);
  Rect rr[kIndCount];
  float hy[2];
  float y = menu.y + pad;
  hy[0] = y; y += headH;
  for (int i = 0; i < I_VOL; ++i) { rr[i] = {menu.x + pad, y, mw - 2 * pad, rowH}; y += rowH; }
  y += 4;
  hy[1] = y; y += headH;
  for (int i = I_VOL; i < kIndCount; ++i) { rr[i] = {menu.x + pad, y, mw - 2 * pad, rowH}; y += rowH; }
  Color bgc = T[C_PANEL];
  label(dl, {menu.x + 16, hy[0], mw - 32, headH}, "OVERLAYS", mix(T[C_DIM], bgc, t * 0.85f), 10, DrawList::Left, true);
  dl.rect({menu.x + pad, hy[1] - 4, mw - 2 * pad, 1}, mix(T[C_LINE], bgc, t));
  label(dl, {menu.x + 16, hy[1], mw - 32, headH}, "PANELS", mix(T[C_DIM], bgc, t * 0.85f), 10, DrawList::Left, true);
  int hov = -1;
  for (int i = 0; i < kIndCount; ++i) if (hot(rr[i])) hov = i;
  float ha = anim(key(A_FADE, 23), hov >= 0 && g_indOpen ? 1.0 : 0.0, 110);
  static int lastHov = 0;
  if (hov >= 0) lastHov = hov;
  Rect hr = slide(key(A_SLIDE, 9200), lastHov, rr[lastHov], 140);
  if (ha > 0.01f) dl.rect(hr, mix(T[C_HOVER], bgc, ha * t), R(8));
  for (int i = 0; i < kIndCount; ++i) {
    IndDef& d = g_ind[i];
    Rect r = rr[i];
    float on = anim(key(A_ON, K_IND_ITEM, (uint64_t)i), d.on ? 1.0 : 0.0, 150);
    float hv = anim(key(A_HOVER, K_IND_ITEM, (uint64_t)i), hov == i ? 1.0 : 0.0, 110);
    Color ic = indColor(i);
    Rect cb{r.x + 10, r.y + (rowH - 16) * 0.5f, 16, 16};
    if (g_indOpen) hit(r, K_IND_ITEM, i);
    dl.rect(cb, mix(blend(T[C_LINE], T[C_DIM], 0.35f + 0.25f * hv), bgc, t), R(5));
    dl.rect({cb.x + 1, cb.y + 1, cb.w - 2, cb.h - 2}, mix(T[C_HOVER], bgc, hv * t), R(4));
    if (on > 0.01f) {
      dl.rect(cb, mix(ic, bgc, t * on), R(5));
      float p1 = clamp01(on * 2), p2 = clamp01(on * 2 - 1);
      Color cc = mix(T[C_ON_ACCENT], bgc, t);
      float x0 = cb.x + 3.5f, y0 = cb.y + 8;
      dl.line(x0, y0, x0 + 3.0f * p1, y0 + 3.0f * p1, cc, 1.7f);
      if (p2 > 0) dl.line(x0 + 3.0f, y0 + 3.0f, x0 + 3.0f + 6.0f * p2, y0 + 3.0f - 7.0f * p2, cc, 1.7f);
    }
    std::string sub = i == I_EMA1 ? "fast" : i == I_EMA2 ? "slow" : i == I_BB ? "× 2" : i == I_MACD ? std::to_string(macdSlow(d.period)) + " · " + std::to_string(kMacdSignal) : "";
    float nx = r.x + 36;
    float nw = textW(dl, d.name, 12, d.on);
    label(dl, {nx, r.y, nw + 2, r.h}, d.name, mix(blend(T[C_DIM], T[C_INK], std::max(on, hv * 0.6f)), bgc, t), 12, DrawList::Left, d.on);
    if (!sub.empty()) label(dl, {nx + nw + 6, r.y, 80, r.h}, sub, mix(T[C_DIM], bgc, t * 0.75f), 11);
    if (d.period > 0) {
      Rect pl{r.x + r.w - 10 - 24, r.y + (rowH - 24) * 0.5f, 24, 24}, mi{pl.x - 34 - 24, pl.y, 24, 24};
      Rect nr{mi.x + mi.w, pl.y, 34, 24};
      for (int k = 0; k < 2; ++k) {
        Rect b = k ? pl : mi;
        bool can = k ? d.period < d.hi : d.period > d.lo;
        Fb fbk = fb(b, K_IND_STEP, i * 2 + k);
        float bh = can ? std::max(fbk.hover, fbk.press) : 0.0f;
        if (bh > 0.01f) dl.rect(fbk.r, mix(T[C_HOVER], bgc, t * (0.5f + 0.5f * bh)), R(7));
        dl.rectOutline(fbk.r, mix(blend(T[C_LINE], T[C_DIM], bh * 0.5f), bgc, t), 1.0f, R(7));
        Color gc = mix(can ? blend(T[C_DIM], T[C_INK], bh) : fade(T[C_DIM], 0.4f), bgc, t * (can ? 1.0f : 0.5f));
        float cx = b.x + 12, cy = b.y + 12;
        dl.line(cx - 4, cy, cx + 4, cy, gc, 1.5f);
        if (k) dl.line(cx, cy - 4, cx, cy + 4, gc, 1.5f);
        if (g_indOpen) hit(b, K_IND_STEP, i * 2 + k);
      }
      num(dl, nr, std::to_string(d.period), mix(blend(T[C_DIM], T[C_INK], std::max(on, 0.7f)), bgc, t), 12, DrawList::Center, d.on);
    }
  }
  dl.popClip();
}

static std::string menuClass(const std::string& symbol) {
  std::string c = assetClass(symbol);
  return c == "Indices" ? "Equities" : c;
}
static std::vector<std::string> marketClasses() {
  std::vector<std::string> present, out;
  for (auto& m : g_markets) if (!m.symbol.empty()) {
    std::string c = menuClass(m.symbol);
    if (std::find(present.begin(), present.end(), c) == present.end()) present.push_back(c);
  }
  for (auto* c : kClassOrder) if (std::find(present.begin(), present.end(), c) != present.end()) out.push_back(c);
  for (auto& c : present) if (std::find(out.begin(), out.end(), c) == out.end()) out.push_back(c);
  return out;
}
static std::string lower(std::string v) {
  for (auto& ch : v) if (ch >= 'A' && ch <= 'Z') ch = (char)(ch - 'A' + 'a');
  return v;
}
static void iconSearch(DrawList& dl, float x, float y, Color c) {
  float s = 13.0f / 16;
  dl.circleOutline(x + 7 * s, y + 7 * s, 4.6f * s, c, 1.6f * s);
  ipath(dl, x, y, s, {10.8f, 10.8f, 14, 14}, c, 1.6f * s);
}

static void drawMarketMenu(DrawList& dl) {
  if (g_frame - g_mktAnchorSeen > 2) g_mktOpen = false;
  float t = anim(key(A_FADE, 30), g_mktOpen ? 1.0 : 0.0, g_mktOpen ? 170 : 120);
  if (t < 0.01f || g_mktAnchorSeen == 0) { g_menuBlock[0] = {0, 0, 0, 0}; return; }
  g_inMenu = true;
  struct Done { ~Done() { g_inMenu = false; } } done;
  float e = ease(t);
  std::vector<std::string> classes = marketClasses();
  int nTabs = 2 + (int)classes.size();
  if (g_mktTab >= nTabs) g_mktTab = 0;
  std::string q = lower(g_mktQuery);
  int total = 0;
  std::vector<int>& list = g_mktList;
  list.clear();
  for (auto& m : g_markets) {
    if (m.symbol.empty()) continue;
    ++total;
    if (g_mktTab == 1 && !m.fav) continue;
    if (g_mktTab >= 2 && menuClass(m.symbol) != classes[g_mktTab - 2]) continue;
    if (!q.empty()) {
      const CoinInfo* ci = coinInfo(m);
      if (lower(m.symbol).find(q) == std::string::npos && !(ci && lower(ci->name).find(q) != std::string::npos)) continue;
    }
    list.push_back(m.id);
  }
  const float rowH = 40, headH = 9 + 14.85f + 9, maxListH = 420;
  const int kRows = std::max(1, (int)((maxListH - headH) / rowH));
  if (g_mktCursor == -2) {
    g_mktCursor = -1;
    for (size_t i = 0; i < list.size(); ++i) if (list[i] == g_selected) g_mktCursor = (int)i;
    g_mktTop = std::max(0, g_mktCursor - kRows / 2);
  }
  if (g_mktCursor >= (int)list.size()) g_mktCursor = (int)list.size() - 1;
  const int vis = std::min((int)list.size(), kRows);
  if (g_mktKeys && g_mktCursor >= 0) {
    if (g_mktCursor < g_mktTop) g_mktTop = g_mktCursor;
    if (g_mktCursor >= g_mktTop + vis) g_mktTop = g_mktCursor - vis + 1;
  }
  g_mktTop = std::max(0, std::min(g_mktTop, (int)list.size() - vis));
  const int top = g_mktTop;

  double W = 0, H = 0;
  emscripten_get_element_css_size("#canvas", &W, &H);
  Rect a = g_mktAnchor;
  const float mw = std::min(760.0f, (float)W - 24);

  float tabsW = 0;
  std::vector<std::string> names = {"All", "Favorites"};
  for (auto& c : classes) names.push_back(c);
  for (auto& nm : names) tabsW += tabW(dl, nm) + 2;
  tabsW -= 2;
  bool wrapTabs = 10 + 240 + 8 + tabsW + 10 > mw;
  const float barH = wrapTabs ? 10 + 34 + 8 + 28 + 10 : 10 + 34 + 10;
  const float listH = list.empty() ? 96 : headH + rowH * (float)vis;
  const float mh = barH + 1 + listH;
  Rect menu{12, std::round(a.y + a.h + 4 - (1 - e) * 6), mw, std::round(mh)};
  g_menuBlock[0] = g_mktOpen ? menu : Rect{0, 0, 0, 0};
  const float rad = Rd(12);
  dl.breakCmd();
  if (!g_light) cssShadow(dl, menu, rad, 64, 24, 0, black(0.55f * t));
  dl.pushClip({menu.x - 2, menu.y - 2, menu.w + 4, (menu.h + 4) * (0.4f + 0.6f * e)});
  dl.rect(menu, fade(T[C_PANEL], t), rad);
  dl.rectOutline(menu, fade(defPal() ? hexColor(0x262E3B) : T[C_LINE], t), 1.0f, rad);
  if (g_mktOpen) hit(menu, K_MKT_BG, 0);
  dl.pushClip({menu.x + 1, menu.y + 1, menu.w - 2, menu.h - 2});

  {
    float sw = wrapTabs ? menu.w - 20 : menu.w - 20 - 8 - tabsW;
    Rect in{menu.x + 10, menu.y + 10, sw, 34};
    float r8 = Rd(8);
    if (!g_light) dl.rect({in.x, in.y + 1, in.w, in.h}, fade(kWhite, 0.03f * t), r8);
    dl.rect(in, fade(g_light ? T[C_PANEL] : hexColor(0x070A0F), t), r8);
    if (!g_light) dl.rectGradientV({in.x + 1, in.y + 1, in.w - 2, 6}, black(0.35f * t), black(0.0f), std::max(0.0f, r8 - 1));
    dl.rectOutline(in, fade(hairline(0.07f), t), 1.0f, r8);
    iconSearch(dl, in.x + 12, in.y + (in.h - 13) * 0.5f, fade(T[C_DIM], t));
    float tx = in.x + 12 + 13 + 8;
    if (g_mktQuery.empty()) {
      label(dl, {tx, in.y, in.w - (tx - in.x) - 12, in.h}, "Search " + std::to_string(total) + " markets", fade(T[C_DIM], t), 13);
    } else {
      label(dl, {tx, in.y, in.w - (tx - in.x) - 12, in.h}, g_mktQuery, fade(T[C_INK], t), 13);
    }
    float cw = g_mktQuery.empty() ? 0 : textW(dl, g_mktQuery, 13);
    bool blinkOn = !g_motion || std::fmod(g_now - g_mktTypedAt, 1.06) < 0.53;
    if (g_mktOpen && g_motion) g_busy = true;
    if (g_mktOpen && blinkOn) dl.rect({std::round(tx + cw) + 0.5f, in.y + 9, 1, in.h - 18}, fade(T[C_INK], t));
    float x = wrapTabs ? menu.x + 10 : in.x + in.w + 8;
    float y = wrapTabs ? in.y + in.h + 8 : in.y + 3;
    for (int i = 0; i < (int)names.size() && i < 8; ++i) x += tab(dl, x, y, names[i], i == g_mktTab, K_MKT_CLASS, i) + 2;
    dl.rect({menu.x + 1, menu.y + barH, menu.w - 2, 1}, fade(T[C_LINE], t));
  }
  const float ly = menu.y + barH + 1;
  if (list.empty()) {
    emptyState(dl, {menu.x, ly, menu.w, listH}, g_mktTab == 1 && q.empty() ? "No favourites yet" : "No markets match",
               g_mktTab == 1 && q.empty() ? "Hover a market in All and click its star to pin it" : "Try another search or category");
    dl.popClip();
    dl.popClip();
    return;
  }

  const float fr[6] = {2, 1, 1, 1, 1, 1.5f};
  float gx[6], gw[6];
  {
    float cx = menu.x + 1, inner = menu.w - 2;
    for (int i = 0; i < 6; ++i) { gx[i] = std::round(cx); cx += inner * fr[i] / 7.5f; gw[i] = std::round(cx) - gx[i]; }
  }
  const float pad = 14;
  dl.rect({menu.x + 1, ly, menu.w - 2, headH}, fade(thBg(), t));
  static const char* heads[6] = {"Market", "Price", "24h", "Funding 1h", "Volume", "Session"};
  for (int i = 0; i < 6; ++i)
    label(dl, {gx[i] + pad, ly, gw[i] - 2 * pad, headH}, heads[i], fade(T[C_DIM], t), 11, i ? DrawList::Right : DrawList::Left, W500);
  int hov = -1;
  static float lastMx = -1, lastMy = -1;
  bool moved = g_mouseX != lastMx || g_mouseY != lastMy;
  lastMx = g_mouseX; lastMy = g_mouseY;
  auto rowY = [&](int i) { return ly + headH + (float)(i - top) * rowH; };
  for (int i = top; i < top + vis; ++i)
    if (hot({menu.x + 1, rowY(i), menu.w - 2, rowH})) hov = i;
  if (hov >= 0 && (moved || !g_mktKeys)) { g_mktCursor = hov; g_mktKeys = false; }
  bool showHl = g_mktCursor >= top && g_mktCursor < top + vis && (hov >= 0 || g_mktKeys);
  for (int i = top; i < top + vis; ++i) {
    Market& m = *market(list[i]);
    Rect rr{menu.x + 1, rowY(i), menu.w - 2, rowH};
    float hv = anim(key(A_HOVER, K_MKT_ITEM, (uint64_t)m.id), i == g_mktCursor && showHl ? 1.0 : 0.0, 120) * t;
    if (hv > 0.01f) {
      if (g_light) dl.rect(rr, fade(T[C_HOVER], hv));
      else dl.rectGradientH(rr, fade(kWhite, 0.035f * hv), fade(kWhite, 0.012f * hv));
    }
    dl.rect({rr.x, rr.y, rr.w, 1}, fade(hairline(0.035f), t));
    if (g_mktOpen) hit(rr, K_MKT_ITEM, m.id);
    float cy = rr.y + rr.h * 0.5f;
    float x = gx[0] + pad;
    coinTile(dl, {x, std::round(cy - 11), 22, 22}, m, 10, Rd(6), false);
    x += 22 + 10;
    float sw = textW(dl, m.symbol, 13, true);
    label(dl, {x, rr.y, sw + 1, rr.h}, m.symbol, fade(T[C_INK], t), 13, DrawList::Left, true);
    x += sw;
    const CoinInfo* ci = coinInfo(m);
    float cellR = gx[0] + gw[0] - pad;
    double lev = maxLev(m);
    if (lev > 0) {
      std::string ls = fmtNum(lev, 0) + "\xc3\x97";
      float lw = numW(dl, ls, 11);
      num(dl, {x + 9, rr.y, lw + 1, rr.h}, ls, fade(ink3(), t), 11, DrawList::Left);
      x += 9 + lw;
    }
    if (ci) {
      float nw = textW(dl, ci->name, 11);
      if (x + 9 + nw < cellR - 20) { label(dl, {x + 9, rr.y, nw + 1, rr.h}, ci->name, fade(T[C_DIM], t), 11); x += 9 + nw; }
    }

    {
      Rect sb{std::min(x + 6, cellR - 18), cy - 9, 18, 18};
      Fb fs = fb(sb, K_FAV, m.id);
      float fo = anim(key(A_ON, K_FAV, (uint64_t)m.id), m.fav ? 1.0 : 0.0, 160);
      float show = std::max(hv, fs.hover);
      if (show > 0.01f) {
        Color sc = blend(blend(fade(T[C_DIM], 0.7f), T[C_DIM], fs.hover), T[C_WARN], fo);
        star(dl, sb.x + 9, sb.y + 9.5f, 5.0f, false, fade(sc, show));
        if (fo > 0.01f) star(dl, sb.x + 9, sb.y + 9.5f, 5.0f * (0.6f + 0.4f * ease(fo)), true, fade(T[C_WARN], show * fo));
        if (g_mktOpen) hit(sb, K_FAV, m.id);
      }
    }
    auto cell = [&](int k, const std::string& v, Color c) { num(dl, {gx[k] + pad, rr.y, gw[k] - 2 * pad, rr.h}, v, fade(c, t), 13, DrawList::Right); };
    cell(1, m.mark > 0 ? usd(m, m.mark) : "\xe2\x80\x94", priceFlash((uint64_t)m.id, m.mark, T[C_INK]));
    if (m.hasStats) {
      cell(2, std::string(m.chgPct < 0 ? "\xe2\x88\x92" : "+") + fmtNum(std::fabs(m.chgPct), 2) + "%", m.chgPct >= 0 ? T[C_BUY] : T[C_SELL]);
      cell(3, fundingPct(m.fundingPpmH), ink3());
      cell(4, compactUsd(m.volUsd), ink3());
    } else for (int k = 2; k < 5; ++k) cell(k, "\xe2\x80\x94", T[C_DIM]);

    bool crypto = menuClass(m.symbol) == "Crypto";
    label(dl, {gx[5] + pad, rr.y, gw[5] - 2 * pad, rr.h}, crypto ? "24/7" : "\xe2\x80\x94", fade(crypto ? ink3() : T[C_DIM], t), 12, DrawList::Right);
  }
  if ((int)list.size() > vis) {
    float lh = rowH * (float)vis;
    float th = lh * (float)vis / (float)list.size();
    float tyy = ly + headH + (lh - th) * (float)top / (float)((int)list.size() - vis);
    dl.rect({menu.x + menu.w - 6, tyy + 2, 3, th - 4}, fade(defPal() ? hexColor(0x262E3B) : T[C_LINE], t), 1.5f);
  }
  dl.popClip();
  dl.popClip();
}

static void drawBook(DrawList& dl, Rect r) {
  static std::vector<Level> asks, bids;
  Market* m = market(g_selected);
  card(dl, r);
  panelHead(dl, r);
  g_bookView = 0;
  const float ty = r.y + 8;
  float x = r.x + 1 + 10;
  x += tab(dl, x, ty, "Order book", g_bookTab == 0, K_BOOKTAB, 0) + 4;
  x += tab(dl, x, ty, "Trades", g_bookTab == 1, K_BOOKTAB, 1) + 4;
  {
    double step = g_group == 0 ? 1 : g_group == 1 ? 10 : 100;
    std::string g = fmtNum(step * m->tickUsd, step * m->tickUsd >= 1 ? 0 : priceDecimals(*m));
    float gw = ghostW(dl, g, 11, true);
    Rect gr{r.x + r.w - 1 - 10 - gw, r.y + 9, gw, 26};
    if (gr.x > x + 4) {
      ghost(dl, gr, g, K_GROUP, 0, 0, 11, true);
      g_groupAnchor = gr;
      g_groupAnchorSeen = g_frame;
      for (int k = 0; k < 3; ++k) {
        double st = k == 0 ? 1 : k == 1 ? 10 : 100;
        g_groupLabels[k] = fmtNum(st * m->tickUsd, st * m->tickUsd >= 1 ? 0 : priceDecimals(*m));
      }
    }
  }

  const float rowH = g_rowH * (21.2f / 22.0f), px = 12;
  static Switcher sw;
  switchStep(sw, g_bookTab);
  Rect bodyR{r.x + 1, r.y + kHeadH + 1, r.w - 2, r.h - kHeadH - 2};
  struct VeilOnExit { DrawList& dl; Rect r; const Switcher& sw; ~VeilOnExit() { veil(dl, r, switchVeil(sw), Rd(10), true); dl.popClip(); } };
  dl.breakCmd();
  dl.pushClip(bodyR);
  VeilOnExit veilOnExit{dl, bodyR, sw};
  const float rise = switchRise(sw);
  Rect head{r.x + 1 + px, r.y + kHeadH + 1 + 8 + rise, r.w - 2 - 2 * px, 14.85f};
  const float rowsTop = head.y + head.h + 4;
  std::string c = coin(*m);

  if (sw.shown == 1) {

    float fr = (head.w - 16 - 3 * 6) / 3.2f;
    float cP = 1.2f * fr, cS = fr, cT = fr;
    float xS = head.x + cP + 6, xT = xS + cS + 6;
    label(dl, {head.x, head.y, cP, head.h}, "Price", T[C_DIM], 11);
    label(dl, {xS, head.y, cS, head.h}, "Size", T[C_DIM], 11, DrawList::Right);
    label(dl, {xT, head.y, cT, head.h}, "Time", T[C_DIM], 11, DrawList::Right);
    float y0 = rowsTop;
    int rows = (int)((r.y + r.h - 1 - y0) / rowH);
    static Trade head0{};
    static int headMarket = -1;
    static float off = 0;
    if (!m->trades.empty()) {
      const Trade& h0 = m->trades.front();
      bool same = headMarket == m->id && h0.px == head0.px && h0.qty == head0.qty && h0.t == head0.t && h0.buy == head0.buy;
      if (!same) {
        int k = 0;
        if (headMarket == m->id && g_motion)
          for (int i = 1; i < (int)m->trades.size() && i <= rows; ++i) {
            const Trade& q = m->trades[i];
            if (q.px == head0.px && q.qty == head0.qty && q.t == head0.t && q.buy == head0.buy) { k = i; break; }
          }
        off = headMarket != m->id ? 0 : std::min((float)rows, off / rowH + k) * rowH;
        head0 = h0;
        headMarket = m->id;
      }
    }
    if (off > 0) {
      off *= std::exp(-g_dt * 1000.0f / 260.0f * 4.6f);
      if (off < 0.25f) off = 0;
    }
    float bodyBottom = r.y + r.h - 1;
    dl.pushClip({r.x + 1, y0, r.w - 2, bodyBottom - y0});
    for (int i = 0; i < rows + 1 && i < (int)m->trades.size(); ++i) {
      const Trade& t = m->trades[i];
      float y = y0 + i * rowH - off;
      if (y >= bodyBottom) break;
      float in = 1;
      if (off > 0 && i * rowH < off) in = clamp01(1 - (off - i * rowH) / rowH);
      Rect rr{r.x + 1, y, r.w - 2, rowH};
      float hv = anim(key(A_HOVER, 300, (uint64_t)i), hot(rr) ? 1.0 : 0.0, 120);
      if (hv > 0.01f) dl.rect(rr, fade(rowHover(), hv));
      float a = 0.25f + 0.75f * in;
      num(dl, {head.x, y, cP, rowH}, usd(*m, t.px), fade(t.buy ? T[C_BUY] : T[C_SELL], a), 12, DrawList::Left);
      num(dl, {xS, y, cS, rowH}, size(*m, t.qty), fade(T[C_INK], a), 12);
      if (t.t > 0) num(dl, {xT, y, cT, rowH}, clock(t.t, true), fade(T[C_DIM], a), 12);
    }
    dl.popClip();
    if (m->trades.empty()) emptyState(dl, {r.x, y0, r.w, std::min(160.0f, r.y + r.h - y0)}, "No trades yet", "Trades in this market appear here");
    return;
  }

  const float col = head.w / 3;
  label(dl, {head.x, head.y, col, head.h}, "Price", T[C_DIM], 11);
  label(dl, {head.x + col, head.y, col, head.h}, "Size " + c, T[C_DIM], 11, DrawList::Right);
  label(dl, {head.x + 2 * col, head.y, col, head.h}, "Total", T[C_DIM], 11, DrawList::Right);

  double gstep = g_group == 0 ? 1 : g_group == 1 ? 10 : 100;
  grouped(m->asks, true, gstep, asks);
  grouped(m->bids, false, gstep, bids);

  const float midH = 38, footH = 84;
  float bodyH = r.y + r.h - 1 - footH - rowsTop;
  float half = std::max(0.0f, (bodyH - midH) * 0.5f);
  int both = std::max(1, std::min(30, (int)(half / rowH + 0.02f)));
  int nA = both, nB = both;
  double askCum = 0, bidCum = 0;
  for (int i = 0; i < nA && i < (int)asks.size(); ++i) askCum += asks[i].qty;
  for (int i = 0; i < nB && i < (int)bids.size(); ++i) bidCum += bids[i].qty;
  double maxCumRaw = std::max(askCum, bidCum);
  const float midY = rowsTop + half;

  static int lastBookMkt = -1, lastBookGrp = -1;
  static uint64_t lastBookSig = 0;
  static std::unordered_map<uint64_t, double, IdHash> prevBookQty;
  bool bookReset = (lastBookMkt != m->id || lastBookGrp != g_group);
  if (bookReset) {
    lastBookMkt = m->id; lastBookGrp = g_group;
    lastBookSig = 0;
    prevBookQty.clear();
  }
  double maxCum = maxCumRaw > 0 ? animD(key(A_BAR, 50, (uint64_t)m->id * 4 + (uint64_t)g_group), maxCumRaw, 260, bookReset ? maxCumRaw : NAN) : 0;
  auto priceKey = [&](bool ask, double p) {
    return key(A_SIZE, (uint64_t)m->id * 2 + ask, (uint64_t)std::llround(p / gstep) ^ ((uint64_t)(unsigned)g_group << 48));
  };
  {
    uint64_t sig = 14695981039346656037ull;
    auto mixSig = [&](uint64_t v) { sig = (sig ^ v) * 1099511628211ull; };
    for (int i = 0; i < nA && i < (int)asks.size(); ++i) { mixSig(priceKey(true, asks[i].px)); mixSig(bits(asks[i].qty)); }
    for (int i = 0; i < nB && i < (int)bids.size(); ++i) { mixSig(priceKey(false, bids[i].px)); mixSig(bits(bids[i].qty)); }
    if (sig != lastBookSig) {
      int visCount = std::min(nA, (int)asks.size()) + std::min(nB, (int)bids.size());
      bool healthy = visCount >= 4 && prevBookQty.size() >= 4;
      std::unordered_map<uint64_t, double, IdHash> nextQty;
      nextQty.reserve((size_t)visCount * 2 + 8);
      auto diffSide = [&](const std::vector<Level>& ls, int nSide, bool ask) {
        for (int i = 0; i < nSide && i < (int)ls.size(); ++i) {
          uint64_t sk = priceKey(ask, ls[i].px);
          nextQty[sk] = ls[i].qty;
          if (!healthy) continue;
          auto it = prevBookQty.find(sk);
          if (it != prevBookQty.end()) {
            double delta = ls[i].qty - it->second;
            if (std::fabs(delta) > 1e-9) kick(sk ^ 1, delta > 0 ? 1.0 : -1.0);
          }
        }
      };
      diffSide(asks, nA, true);
      diffSide(bids, nB, false);
      if (visCount >= 4 || prevBookQty.empty()) prevBookQty.swap(nextQty);
      lastBookSig = sig;
    }
  }

  auto hasMyOrder = [&](bool ask, double groupedPx) {
    for (const auto& o : g_orders) {
      if (o.market != m->id || o.buy != !ask) continue;
      double gp = ask ? std::ceil(o.px / gstep) * gstep : std::floor(o.px / gstep) * gstep;
      if (std::fabs(gp - groupedPx) < gstep * 0.25) return true;
    }
    return false;
  };

  auto row = [&](float y, const Level& l, double cum, bool ask, int i) {
    Color sideC = ask ? T[C_SELL] : T[C_BUY];
    uint64_t sk = priceKey(ask, l.px);
    float rawF = flash(sk ^ 1, 280);
    float fEase = rawF * rawF;
    Rect rr{r.x + 1, y, r.w - 2, rowH};
    float hv = anim(key(A_HOVER, 200 + ask, (uint64_t)i), hot(rr) ? 1.0 : 0.0, 90);
    if (hv > 0.01f) dl.rect(rr, fade(rowHover(), hv));
    float bw0 = maxCum > 0 ? (float)(cum / maxCum) * rr.w : 0;
    float bw = anim(key(A_BAR, (uint64_t)m->id * 2 + ask, (uint64_t)i), bw0, 130, 0.0);
    if (bw > 0.5f) dl.rect({rr.x + rr.w - bw, y + 1.0f, bw, rowH - 2.0f}, fade(sideC, g_light ? 0.14f : 0.19f));
    if (hasMyOrder(ask, l.px)) dl.circle(r.x + 6.5f, y + rowH * 0.5f, 2.3f, T[C_ACCENT]);
    Color szCol = rawF > 0 ? blend(T[C_INK], sideC, 0.65f * fEase) : blend(T[C_INK], T[C_DIM], 0.42f * fEase);
    num(dl, {head.x, y, col, rowH}, usd(*m, l.px), sideC, 12, DrawList::Left);
    num(dl, {head.x + col, y, col, rowH}, size(*m, l.qty), szCol, 12, DrawList::Right);
    num(dl, {head.x + 2 * col, y, col, rowH}, size(*m, cum), T[C_DIM], 12, DrawList::Right);
    hit(rr, K_PRICE, m->id, l.px);
  };
  double cum = 0;
  for (int i = 0; i < nA && i < (int)asks.size(); ++i) { cum += asks[i].qty; row(midY - (i + 1) * rowH, asks[i], cum, true, i); }
  cum = 0;
  for (int i = 0; i < nB && i < (int)bids.size(); ++i) { cum += bids[i].qty; row(midY + midH + i * rowH, bids[i], cum, false, i); }

  {

    bool buy = m->dir >= 0;
    double lp = lastPx(*m, &buy);
    Color dirC = buy ? T[C_BUY] : T[C_SELL];
    Rect mr{r.x + 1, midY, r.w - 2, midH};
    if (!g_light) {
      dl.rectGradientH({mr.x, mr.y, mr.w * 0.6f, mr.h}, fade(dirC, 0.09f), fade(kWhite, 0.02f));
      dl.rect({mr.x + mr.w * 0.6f, mr.y, mr.w * 0.4f, mr.h}, fade(kWhite, 0.02f));
      dl.rect({mr.x, mr.y + 1, mr.w, 1}, fade(kWhite, 0.03f));
    } else dl.rectGradientH({mr.x, mr.y, mr.w * 0.6f, mr.h}, fade(dirC, 0.09f), fade(dirC, 0.0f));
    dl.rect({mr.x, mr.y, mr.w, 1}, hairline(0.06f));
    dl.rect({mr.x, mr.y + mr.h - 1, mr.w, 1}, hairline(0.06f));
    std::string mk = lp > 0 ? usd(*m, lp) : "\xe2\x80\x94";
    float mw = numW(dl, mk, 15, 1);
    Rect pr{mr.x + px, mr.y, mw + 1, mr.h};
    num(dl, pr, mk, priceFlash(1000 + (uint64_t)m->id, lp, dirC, 380), 15, DrawList::Left, 1);
    if (!m->bids.empty() && !m->asks.empty()) {
      double sp = m->asks.front().px - m->bids.front().px, mid = (m->asks.front().px + m->bids.front().px) * 0.5;
      std::string t = "Spread " + usd(*m, sp) + " \xc2\xb7 " + fmtNum(mid > 0 ? sp / mid * 100.0 : 0, 4) + "%";
      float tw = numW(dl, t, 11);
      if (pr.x + mw + 12 + tw < mr.x + mr.w - px) num(dl, {mr.x + mr.w - px - tw, mr.y, tw + 1, mr.h}, t, T[C_DIM], 11, DrawList::Left);
    }
  }

  Rect fr{r.x + 1, r.y + r.h - 1 - footH, r.w - 2, footH};
  if (!g_light) dl.rectGradientV(fr, black(0.15f), black(0.0f), 0);
  dl.rect({fr.x, fr.y, fr.w, 1}, hairline(0.05f));
  {
    float fy = fr.y + 1 + 8;
    double a = 0, b = 0;
    if (!bids.empty() && !asks.empty()) {
      double bb = bids.front().px, ba = asks.front().px;
      for (auto& l : bids) if (l.px >= bb - 4 * gstep - 1e-9) b += l.qty;
      for (auto& l : asks) if (l.px <= ba + 4 * gstep + 1e-9) a += l.qty;
    }
    if (a + b > 0) {
      int bp = (int)std::lround(b / (a + b) * 100.0);
      std::string bl = "Bids " + std::to_string(bp) + "%", sl = std::to_string(100 - bp) + "% Asks";
      num(dl, {fr.x + px, fy, fr.w, 14.85f}, bl, T[C_BUY], 11, DrawList::Left);
      num(dl, {fr.x, fy, fr.w - px, 14.85f}, sl, T[C_SELL], 11, DrawList::Right);
      label(dl, {fr.x, fy, fr.w, 14.85f}, "Depth \xc2\xb1" "5 ticks", T[C_DIM], 11, DrawList::Center);
    }
    Rect dr{fr.x + px, fy + 14.85f + 6, fr.w - 2 * px, 44};
    int nb = std::min(both, (int)bids.size()), na = std::min(both, (int)asks.size());
    if (nb > 0 && na > 0) {
      double cb = 0, ca2 = 0;
      for (int i = 0; i < nb; ++i) cb += bids[i].qty;
      for (int i = 0; i < na; ++i) ca2 += asks[i].qty;
      const double mx = std::max(cb, ca2);
      const float cx = dr.x + dr.w * 0.5f, hw = dr.w * 0.5f, base = std::round(dr.y + dr.h) - 0.5f;

      auto X = [&](int side, int i, int cnt) { float o = hw * (float)i / (float)cnt; return std::round(side == 0 ? cx - o : cx + o) + 0.5f; };
      auto Y = [&](double q) { return std::round(base - (float)(q / mx) * (dr.h - 2)) + 0.5f; };
      static std::vector<float> xs, top, bot, ln;
      for (int side = 0; side < 2; ++side) {
        const std::vector<Level>& lv = side == 0 ? bids : asks;
        const int cnt = side == 0 ? nb : na;
        const float edge = side == 0 ? dr.x : dr.x + dr.w;

        std::vector<std::pair<float, float>> path;
        double cm = 0;
        path.push_back({X(side, 0, cnt), base});
        for (int i = 0; i < cnt; ++i) {
          cm += lv[i].qty;
          float x = X(side, i, cnt), nx = i + 1 < cnt ? X(side, i + 1, cnt) : std::round(edge) + 0.5f;
          path.push_back({x, Y(cm)});
          path.push_back({nx, Y(cm)});
        }
        if (side == 0) std::reverse(path.begin(), path.end());
        xs.clear(); top.clear(); bot.clear(); ln.clear();
        for (auto& p : path) { xs.push_back(p.first); top.push_back(p.second); bot.push_back(base); ln.push_back(p.first); ln.push_back(p.second); }
        Color sc = side == 0 ? T[C_BUY] : T[C_SELL];
        dl.seriesBand(xs.data(), top.data(), bot.data(), (int)xs.size(), fade(sc, g_light ? 0.14f : 0.12f));
        dl.polyline(ln.data(), (int)ln.size() / 2, fade(sc, 0.9f), 1.0f);
      }
      dl.rect({dr.x, base + 0.5f, dr.w, 1}, hairline(0.06f));
    }
  }
}

struct TCell { std::string v, sub, chip, tail; Color c, sc, chipC; bool bold = false, left = false; };
struct TAct { std::string label; int kind, a; double v; };
struct TRow { std::vector<TCell> cells; std::vector<TAct> acts; bool link = false; double seq = 0; };
struct THead { const char* t; float fr; bool right; float hideBelow = 0; };
struct TabDef { const char* label; const char* action; const char* note; std::vector<THead> cols; float fixed; };

static const TabDef kTabs[5] = {
  {"Positions", "Close all", "Liquidation prices are estimates at the current mark. Isolated positions are liquidated on their own margin.",
   {{"Market", 1.5f, false}, {"Size", 1, true}, {"Value", 0.9f, true, 1000}, {"Entry", 0.9f, true}, {"Mark", 0.9f, true}, {"Liq. price", 1.1f, true},
    {"Margin", 0.8f, true, 900}, {"Unrealized PnL", 1.1f, true}, {"Funding", 0.7f, true, 1000}, {"TP / SL", 0.8f, true, 1000}, {"Close", 0, true}}, 126},
  {"Open orders", "Cancel all", "Cancels are never delayed.",
   {{"Placed", 0.8f, false, 900}, {"Market", 1, false}, {"Type", 0.7f, false}, {"Side", 0.6f, false}, {"Price", 0.9f, true}, {"Size", 0.8f, true},
    {"Filled", 0.8f, true, 1000}, {"Value", 1, true, 900}, {"Flags", 0.9f, true, 1000}, {"Status", 0.9f, true}, {"", 0, true}}, 126},
  {"Order history", "Export", "Orders placed here are Retail orders: 200 ms taker delay, access to retail-only quotes.",
   {{"Placed", 0.8f, false}, {"Market", 1, false}, {"Type", 0.8f, false}, {"Side", 0.6f, false}, {"Avg. price", 0.9f, true}, {"Size", 0.8f, true},
    {"Class", 0.8f, true, 900}, {"Taker delay", 0.9f, true, 1000}, {"Status", 0.9f, true}}, 0},
  {"Fills and receipts", "Export", "Every fill has a receipt showing it followed the published matching rules.",
   {{"Time", 0.8f, false}, {"Market", 1, false}, {"Side", 0.6f, false}, {"Price", 0.9f, true}, {"Size", 0.8f, true}, {"Value", 1, true, 900},
    {"Against lit book", 1.1f, true, 1000}, {"Fee", 0.6f, true, 1000}, {"Validity proof", 1.5f, true}, {"", 0, true}}, 72},
  {"Funding", "Export", "Funding accrues every second and is realized the next time the position is touched.",
   {{"Realized", 0.8f, false}, {"Market", 1, false}, {"Position", 1, true}, {"Avg. rate / hour", 1, true}, {"Payment", 1, true}}, 0},
};

static TCell L(const std::string& v, Color c, bool bold = false) { TCell t; t.v = v; t.c = c; t.sc = T[C_DIM]; t.bold = bold; t.left = true; return t; }
static TCell Cc(const std::string& v, Color c, bool bold = false) { TCell t; t.v = v; t.c = c; t.sc = T[C_DIM]; t.bold = bold; return t; }
static TCell withSub(TCell t, const std::string& sub, Color sc) { t.sub = sub; t.sc = sc; return t; }
static TCell withChip(TCell t, const std::string& chip, Color c, const std::string& tail = "") { t.chip = chip; t.chipC = c; t.tail = tail; return t; }

static std::string orderType(const HistOrder& o) {
  if (o.trig > 0 || o.status == "trigger" || o.status == "triggered") return "Trigger";
  if (o.tif == "Ioc") return "Market";
  if (o.tif == "Fok") return "FOK";
  return "Limit";
}
static std::string orderStatus(const HistOrder& o) {
  if (o.status == "open") return o.filled > 0 ? "Partly filled" : "Resting";
  if (o.status == "filled") return "Filled";
  if (o.status == "cancelled") return o.filled > 0 ? "Partly filled" : "Cancelled";
  if (o.status == "rejected") return "Rejected";
  if (o.status == "trigger") return "Waiting";
  if (o.status == "triggered") return "Triggered";
  return o.status;
}

static int countFor(int tab) {
  int n = 0;
  if (tab == 0) { for (auto& p : g_positions) if (p.size != 0 && (!g_onlyThis || p.market == g_selected)) ++n; }
  else if (tab == 1) { for (auto& o : g_orders) if (!g_onlyThis || o.market == g_selected) ++n; }
  else if (tab == 3) { for (auto& f : g_hFills) if (!g_onlyThis || f.market == g_selected) ++n; }
  return n;
}

static void buildRows(int tab, std::vector<TRow>& rows) {
  rows.clear();
  const Color INK = T[C_INK], DIM = T[C_DIM], BUY = T[C_BUY], SELL = T[C_SELL], ACC = T[C_ACCENT], WARN = T[C_WARN];
  auto side = [&](bool buy) { return withChip(L("", INK), buy ? "Buy" : "Sell", buy ? BUY : SELL); };
  if (tab == 0) {
    for (auto& p : g_positions) {
      if (p.size == 0 || (g_onlyThis && p.market != g_selected)) continue;
      Market* m = market(p.market);
      bool lng = p.size > 0;
      double q = m->tickUsd * m->lot;
      double upnl = (p.size * m->mark - p.entry) * q;
      double entry = p.entry / p.size;
      double tp = 0, sl = 0;
      for (auto& o : g_hOrders) {
        if (o.status != "trigger" || o.market != p.market || o.buy == lng || o.trig <= 0) continue;
        bool profit = lng ? o.trig > entry : o.trig < entry;
        if (profit) { if (tp == 0) tp = o.trig; } else if (sl == 0) sl = o.trig;
      }
      double lev = p.lev > 0 ? p.lev : maxLev(*m);
      TRow r;
      r.cells.push_back(withChip(L(m->symbol, INK, true), lng ? "Long" : "Short", lng ? BUY : SELL, lev > 0 ? fmtNum(lev, 0) + "×" : ""));
      r.cells.push_back(Cc((lng ? "+" : "-") + size(*m, std::fabs(p.size)) + " " + coin(*m), lng ? BUY : SELL));
      r.cells.push_back(Cc(money(std::fabs(p.size) * m->mark * q), INK));
      r.cells.push_back(Cc(usd(*m, entry), INK));
      r.cells.push_back(Cc(usd(*m, m->mark), INK));
      if (p.liq > 0 && m->mark > 0) {
        double away = std::fabs(p.liq - m->mark) / m->mark * 100.0;
        Color lc = away < 3.0 ? SELL : away < 10.0 ? WARN : INK;
        r.cells.push_back(withSub(Cc(usd(*m, p.liq), lc), fmtNum(away, 2) + "% away", away < 10.0 ? lc : DIM));
      } else {
        r.cells.push_back(Cc("—", DIM));
      }
      r.cells.push_back(withSub(Cc(money(p.im), INK), p.isolated ? "Isolated" : "Cross", DIM));
      std::string pct = p.im > 0 ? sgn(upnl / p.im * 100.0, 2) + "%" : "";
      r.cells.push_back(withSub(Cc(signedMoney(upnl), upnl >= 0 ? BUY : SELL), pct, upnl >= 0 ? BUY : SELL));
      r.cells.push_back(Cc(signedMoney(p.funding), INK));
      if (tp > 0 || sl > 0) r.cells.push_back(withSub(Cc(tp > 0 ? usd(*m, tp) : "—", tp > 0 ? BUY : DIM), sl > 0 ? usd(*m, sl) : "—", sl > 0 ? SELL : DIM));
      else r.cells.push_back(Cc("— / —", DIM));
      r.acts = {{"Limit", K_CLOSE_LIMIT, p.market, 0}, {"Market", K_CLOSE, p.market, 0}};
      rows.push_back(r);
    }
  } else if (tab == 1) {
    for (auto& o : g_orders) {
      if (g_onlyThis && o.market != g_selected) continue;
      Market* m = market(o.market);
      double qty = o.qty > 0 ? o.qty : o.remaining;
      TRow r;
      r.cells.push_back(L(o.placed > 0 ? clock(o.placed, true) : "—", DIM));
      r.cells.push_back(L(m->symbol, INK, true));
      r.cells.push_back(L("Limit", INK));
      r.cells.push_back(side(o.buy));
      r.cells.push_back(Cc(usd(*m, o.px), INK));
      r.cells.push_back(Cc(size(*m, qty), INK));
      r.cells.push_back(Cc(size(*m, o.filled), DIM));
      r.cells.push_back(Cc(money(qty * o.px * m->tickUsd * m->lot), INK));
      r.cells.push_back(Cc(o.post ? "Post only" : o.rpi ? "RPI" : "—", DIM));
      r.cells.push_back(Cc(o.filled > 0 ? "Partly filled" : "Resting", INK));
      r.acts = {{"Edit", K_EDIT, o.market, o.id}, {"Cancel", K_CANCEL, o.market, o.id}};
      rows.push_back(r);
    }
  } else if (tab == 2) {
    for (auto& o : g_hOrders) {
      if (g_onlyThis && o.market != g_selected) continue;
      Market* m = market(o.market);
      std::string type = orderType(o), st = orderStatus(o);
      double avg = o.avg > 0 ? o.avg : type == "Limit" && o.px > 0 ? o.px : 0;
      std::string delay;
      if (o.tif.rfind("Post", 0) == 0 || (type == "Limit" && o.filled == 0)) delay = "None (maker)";
      else if (o.cls == "Retail") delay = "200 ms";
      else if (o.cls == "Standard") delay = "100 ms";
      else delay = "—";
      TRow r;
      r.cells.push_back(L(clock(o.t, true), DIM));
      r.cells.push_back(L(m->symbol, INK, true));
      r.cells.push_back(L(type, INK));
      r.cells.push_back(side(o.buy));
      r.cells.push_back(Cc(avg > 0 ? usd(*m, avg) : "—", avg > 0 ? INK : DIM));
      r.cells.push_back(Cc(size(*m, o.qty), INK));
      r.cells.push_back(Cc(o.cls.empty() ? "—" : o.cls, o.cls == "Retail" ? ACC : DIM));
      r.cells.push_back(Cc(delay, DIM));
      r.cells.push_back(Cc(st, st == "Cancelled" || st == "Rejected" ? DIM : INK));
      rows.push_back(r);
    }
  } else if (tab == 3) {
    for (auto& f : g_hFills) {
      if (g_onlyThis && f.market != g_selected) continue;
      Market* m = market(f.market);
      auto it = g_fillInfo.find(f.seq);
      const FillInfo* fi = it == g_fillInfo.end() ? nullptr : &it->second;
      TCell lit = Cc("—", DIM);
      if (fi && !f.maker && fi->bestBid > 0 && fi->bestAsk > 0) {
        double better = f.buy ? fi->bestAsk - f.px : f.px - fi->bestBid;
        if (better > 0.5) lit = Cc("$" + fmtNum(better * m->tickUsd, priceDecimals(*m) < 2 ? 2 : priceDecimals(*m)) + " better", BUY);
        else if (better > -0.5) lit = Cc("At best lit", DIM);
        else lit = Cc("$" + fmtNum(-better * m->tickUsd, 2) + " through", DIM);
      } else if (f.maker) lit = Cc("Maker", DIM);
      TCell proof = Cc("—", DIM);
      if (fi && fi->status == 2) proof = Cc("Proven · batch " + fmtNum(fi->batch, 0), ACC);
      else if (fi && fi->status == 1) proof = Cc("Proving", WARN);
      TRow r;
      r.cells.push_back(L(clock(f.t, true), DIM));
      r.cells.push_back(L(m->symbol, INK, true));
      r.cells.push_back(side(f.buy));
      r.cells.push_back(Cc(usd(*m, f.px), INK));
      r.cells.push_back(Cc(size(*m, f.qty), INK));
      r.cells.push_back(Cc(money(f.qty * f.px * m->tickUsd * m->lot), INK));
      r.cells.push_back(lit);
      r.cells.push_back(Cc("$0.00", DIM));
      r.cells.push_back(proof);
      r.link = true;
      r.seq = f.seq;
      rows.push_back(r);
    }
  } else {
    for (auto& f : g_hFunding) {
      if (g_onlyThis && f.market != g_selected) continue;
      Market* m = market(f.market);
      TRow r;
      r.cells.push_back(L(clock(f.t, true), DIM));
      r.cells.push_back(L(m->symbol, INK, true));
      r.cells.push_back(Cc("—", DIM));
      r.cells.push_back(Cc("—", DIM));
      r.cells.push_back(Cc(signedMoney(f.amount / 1e6), f.amount >= 0 ? BUY : SELL));
      rows.push_back(r);
    }
  }
}

static std::string csvField(const std::string& s) {
  if (s.find_first_of(",\"\n") == std::string::npos) return s;
  std::string o = "\"";
  for (char c : s) { if (c == '"') o += '"'; o += c; }
  return o + "\"";
}
static void exportTab(int tab) {
  std::vector<TRow> rows;
  buildRows(tab, rows);
  const TabDef& d = kTabs[tab];
  std::string out;
  bool first = true;
  for (auto& h : d.cols) {
    if (!*h.t) continue;
    if (!first) out += ',';
    out += csvField(h.t);
    first = false;
  }
  out += '\n';
  for (auto& r : rows) {
    for (size_t i = 0; i < r.cells.size(); ++i) {
      if (i) out += ',';
      const TCell& c = r.cells[i];
      std::string v = c.v;
      for (const std::string* p : {&c.chip, &c.tail, &c.sub}) if (!p->empty()) v += (v.empty() ? "" : " ") + *p;
      out += csvField(v);
    }
    out += '\n';
  }
  js_export(d.label, out.c_str());
}

static void checkbox(DrawList& dl, float x, float y, float t, float hv = 0, float press = 0) {
  float in = press * 1.0f;
  Rect b{x + in, y + in, 13 - 2 * in, 13 - 2 * in};
  dl.rect(b, mix(T[C_ACCENT], T[C_PANEL], t), 3);
  dl.rectOutline(b, blend(blend(T[C_DIM], T[C_INK], hv * 0.5f), T[C_ACCENT], t), 1.2f, 3);
  if (t > 0.3f) {
    float p = clamp01((t - 0.3f) / 0.7f);
    float p1 = clamp01(p * 2.2f), p2 = clamp01(p * 2.2f - 1.0f);
    dl.breakCmd();
    dl.line(x + 3.2f, y + 6.8f, x + 3.2f + 2.4f * p1, y + 6.8f + 2.4f * p1, T[C_ON_ACCENT], 1.6f);
    if (p2 > 0) dl.line(x + 5.6f, y + 9.2f, x + 5.6f + 4.4f * p2, y + 9.2f - 5.0f * p2, T[C_ON_ACCENT], 1.6f);
  }
}

struct ACell {
  std::string v; Color c; bool mono = true; int w = 0;
  std::vector<Piece> inl;
  std::vector<Piece> sub; bool subMono = true;
  int dot = -1;
  bool link = false;
};
struct ARow { std::vector<ACell> cells; std::vector<TAct> acts; double seq = 0; };
struct ACol { const char* t; float fr; bool left; };
static const std::vector<ACol>& artCols(int tab) {
  static const std::vector<ACol> pos = {{"Market", 1.2f, true}, {"Size", 1, false}, {"Entry", 1, false}, {"Mark", 1, false}, {"Liq. price", 1, false},
                                        {"Margin", 1, false}, {"Unrealized PnL", 1, false}, {"Funding", 1, false}, {"TP / SL", 1, false}, {"Close", 1.3f, false}};
  static const std::vector<ACol> ord = {{"Market", 1.5f, true}, {"Type", 1, false}, {"Price", 1, false}, {"Size", 1, false}, {"Filled", 1, false},
                                        {"Flags", 1, false}, {"Placed", 1, false}, {"", 1.3f, false}};
  static const std::vector<ACol> fil = {{"Time", 0.9f, true}, {"Market", 1.4f, true}, {"Price", 1, false}, {"Size", 1, false}, {"Fee", 1, false},
                                        {"Role", 1, false}, {"Settlement", 1.7f, false}, {"", 0.7f, false}};
  return tab == 0 ? pos : tab == 1 ? ord : fil;
}
static void artRows(int tab, std::vector<ARow>& rows) {
  rows.clear();
  const Color INK = T[C_INK], DIM = T[C_DIM], BUY = T[C_BUY], SELL = T[C_SELL];
  auto C = [](const std::string& v, Color c, bool mono = true, int w = 0) { ACell a; a.v = v; a.c = c; a.mono = mono; a.w = w; return a; };
  if (tab == 0) {
    for (auto& p : g_positions) {
      if (p.size == 0 || (g_onlyThis && p.market != g_selected)) continue;
      Market* m = market(p.market);
      bool lng = p.size > 0;
      double q = m->tickUsd * m->lot;
      double upnl = (p.size * m->mark - p.entry) * q;
      double entry = p.entry / p.size;
      double tp = 0, sl = 0;
      for (auto& o : g_hOrders) {
        if (o.status != "trigger" || o.market != p.market || o.buy == lng || o.trig <= 0) continue;
        bool profit = lng ? o.trig > entry : o.trig < entry;
        if (profit) { if (tp == 0) tp = o.trig; } else if (sl == 0) sl = o.trig;
      }
      double lev = p.lev > 0 ? p.lev : maxLev(*m);
      ARow r;
      ACell mk = C(m->symbol, INK, false, 1);
      mk.sub = {{lng ? "Long" : "Short", lng ? BUY : SELL, 0}, {" " + (lev > 0 ? fmtNum(lev, 0) + "\xc3\x97 " : std::string()) + (p.isolated ? "Isolated" : "Cross"), DIM, 0}};
      mk.subMono = false;
      r.cells.push_back(mk);
      ACell sz = C(size(*m, std::fabs(p.size)) + " " + coin(*m), INK);
      sz.sub = {{money(std::fabs(p.size) * m->mark * q), DIM, 0}};
      r.cells.push_back(sz);
      r.cells.push_back(C(usd(*m, entry), INK));
      r.cells.push_back(C(usd(*m, m->mark), INK));
      if (p.liq > 0 && m->mark > 0) {
        ACell lq = C(usd(*m, p.liq), T[C_WARN]);
        lq.sub = {{fmtNum(std::fabs(p.liq - m->mark) / m->mark * 100.0, 1) + "% away", DIM, 0}};
        r.cells.push_back(lq);
      } else r.cells.push_back(C("\xe2\x80\x94", DIM));
      r.cells.push_back(C(money(p.im), INK));
      Color pc = upnl >= 0 ? BUY : SELL;
      ACell pn = C(signedMoney(upnl), pc);
      if (p.im > 0) pn.sub = {{sgn(upnl / p.im * 100.0, 1) + "%", pc, 0}};
      r.cells.push_back(pn);
      r.cells.push_back(C(signedMoney(p.funding), ink3()));
      std::string ts = tp > 0 || sl > 0 ? (tp > 0 ? usd(*m, tp) : "\xe2\x80\x94") + " / " + (sl > 0 ? usd(*m, sl) : "\xe2\x80\x94") : "\xe2\x80\x94";
      r.cells.push_back(C(ts, ink3()));
      r.cells.push_back(C("", INK));
      r.acts = {{"Limit", K_CLOSE_LIMIT, p.market, 0}, {"Market", K_CLOSE, p.market, 0}};
      rows.push_back(r);
    }
  } else if (tab == 1) {
    for (auto& o : g_orders) {
      if (g_onlyThis && o.market != g_selected) continue;
      Market* m = market(o.market);
      double qty = o.qty > 0 ? o.qty : o.remaining;
      ARow r;
      ACell mk = C(m->symbol, INK, false, 1);
      mk.inl = {{o.buy ? "Buy" : "Sell", o.buy ? BUY : SELL, 0}};
      r.cells.push_back(mk);
      r.cells.push_back(C("Limit", INK, false));
      r.cells.push_back(C(usd(*m, o.px), INK));
      r.cells.push_back(C(size(*m, qty), INK));
      r.cells.push_back(C(fmtNum(qty > 0 ? o.filled / qty * 100.0 : 0, 0) + "%", INK));
      r.cells.push_back(C(o.post ? "Post only" : o.rpi ? "RPI" : "\xe2\x80\x94", ink3(), false));
      r.cells.push_back(C(o.placed > 0 ? clock(o.placed, true) : "\xe2\x80\x94", DIM));
      r.cells.push_back(C("", INK));
      r.acts = {{"Edit", K_EDIT, o.market, o.id}, {"Cancel", K_CANCEL, o.market, o.id}};
      rows.push_back(r);
    }
  } else {
    for (auto& f : g_hFills) {
      if (g_onlyThis && f.market != g_selected) continue;
      Market* m = market(f.market);
      auto it = g_fillInfo.find(f.seq);
      const FillInfo* fi = it == g_fillInfo.end() ? nullptr : &it->second;
      ARow r;
      r.cells.push_back(C(clock(f.t, true), DIM));
      ACell mk = C(m->symbol, INK, false, 1);
      mk.inl = {{f.buy ? "Buy" : "Sell", f.buy ? BUY : SELL, 0}};
      r.cells.push_back(mk);
      r.cells.push_back(C(usd(*m, f.px), INK));
      r.cells.push_back(C(size(*m, f.qty), INK));
      r.cells.push_back(C("$0.00", ink3()));
      r.cells.push_back(C(std::string(f.maker ? "Maker" : "Taker") + (f.rpi ? ", RPI" : ""), INK, false));
      ACell st;
      if (fi && fi->status == 2) { st = C("Proven, batch " + fmtNum(fi->batch, 0), ink2(), false); st.dot = 1; }
      else { st = C("Sequenced #" + fmtNum(f.seq, 0), ink2(), false); st.dot = 0; }
      r.cells.push_back(st);
      ACell lk = C("Receipt", T[C_ACCENT], false);
      lk.link = true;
      r.cells.push_back(lk);
      r.seq = f.seq;
      rows.push_back(r);
    }
  }
}

static void drawBottom(DrawList& dl, Rect r) {
  static std::vector<ARow> rows;
  g_bottomRect = r;
  card(dl, r);
  panelHead(dl, r);

  if (g_bottomTab == 2 || g_bottomTab == 4) g_bottomTab = 0;
  static const int kTabIds[3] = {0, 1, 3};
  static const char* kTabNames[3] = {"Positions", "Open orders", "Fills"};
  const float ty = r.y + 8;
  float x = r.x + 1 + 10;
  for (int i = 0; i < 3; ++i) {
    int id = kTabIds[i];
    x += tab(dl, x, ty, kTabNames[i], g_bottomTab == id, K_TAB, id, false, std::to_string(countFor(id))) + 4;
  }
  {
    const TabDef& d = kTabs[g_bottomTab];
    float aw = ghostW(dl, d.action);
    Rect ab{r.x + r.w - 1 - 10 - aw, r.y + 9, aw, 26};
    std::string ol = "Hide other markets";
    float ow = std::ceil(13 + 7 + textW(dl, ol, 12));
    float ox = ab.x - 10 - ow;
    if (ox > x + 8) {
      int kind = g_bottomTab == 0 ? K_CLOSE_ALL : g_bottomTab == 1 ? K_CANCEL_ALL : K_EXPORT;
      ghost(dl, ab, d.action, kind, g_bottomTab);
      Rect orr{ox, r.y + 1, ow, kHeadH - 2};
      Fb fo = fb(orr, K_ONLY, 0);
      float ck = anim(key(A_ON, K_ONLY), g_onlyThis ? 1.0 : 0.0, 200);
      label(dl, {ox + 20, orr.y, ow - 20, orr.h}, ol, blend(ink3(), T[C_INK], fo.hover * 0.6f), 12);
      hit(orr, K_ONLY, 0);
      checkbox(dl, ox, std::round(r.y + 1 + (kHeadH - 1 - 13) * 0.5f), ck, fo.hover, fo.press);
    }
  }

  static Switcher sw;
  switchStep(sw, g_bottomTab);
  const float rise = switchRise(sw);
  Rect bodyR{r.x + 1, r.y + kHeadH + 1, r.w - 2, r.h - kHeadH - 2};
  struct VeilOnExit { DrawList& dl; Rect r; const Switcher& sw; ~VeilOnExit() { veil(dl, r, switchVeil(sw), Rd(10), true); dl.popClip(); } };
  dl.breakCmd();
  dl.pushClip(bodyR);
  VeilOnExit veilOnExit{dl, bodyR, sw};
  int tabShown = sw.shown == 2 || sw.shown == 4 ? 0 : sw.shown;
  int ti = tabShown == 0 ? 0 : tabShown == 1 ? 1 : 2;
  const std::vector<ACol>& cols = artCols(ti);
  int nc = (int)cols.size();
  float gx[12], gw[12];
  bool show[12];
  {

    static const int dropPos[] = {7, 8, 5, 3, 2}, dropOrd[] = {5, 6, 4, 1}, dropFil[] = {5, 4, 0};
    const int* drop = ti == 0 ? dropPos : ti == 1 ? dropOrd : dropFil;
    int nd = ti == 0 ? 5 : ti == 1 ? 4 : 3;
    for (int i = 0; i < nc; ++i) show[i] = true;
    auto frSum = [&]() { float f = 0; for (int i = 0; i < nc; ++i) if (show[i]) f += cols[i].fr; return f; };
    for (int k = 0; k < nd && bodyR.w / frSum() < 84.0f; ++k) if (drop[k] < nc) show[drop[k]] = false;
    float fs = frSum();
    float cx = bodyR.x;
    for (int i = 0; i < nc; ++i) {
      gx[i] = std::round(cx);
      if (show[i]) cx += bodyR.w * cols[i].fr / fs;
      gw[i] = std::round(cx) - gx[i];
    }
  }
  const float pad = 14, headH = 9 + 14.85f + 9;
  const float dens = g_trowH / 38.0f;
  const float rowH = std::round((ti == 0 ? 50.4f : ti == 1 ? 44.0f : 35.55f) * dens * 10) / 10;
  float hy = bodyR.y + rise;
  Rect area{bodyR.x, hy + headH, bodyR.w, std::max(1.0f, bodyR.y + bodyR.h - (hy + headH))};
  artRows(ti, rows);
  float content = rows.size() * rowH;
  g_scrollRect = area;
  g_scrollMax = std::max(0.0f, content - area.h);
  g_scrollTarget = std::max(0.0f, std::min(g_scrollTarget, g_scrollMax));
  g_scroll = std::max(0.0f, std::min(g_scroll, g_scrollMax));
  auto drawHead = [&]() {
    dl.rect({bodyR.x, hy, bodyR.w, headH}, thBg());
    for (int i = 0; i < nc; ++i)
      if (*cols[i].t && show[i]) label(dl, {gx[i] + pad, hy, gw[i] - 2 * pad, headH}, cols[i].t, T[C_DIM], 11, cols[i].left ? DrawList::Left : DrawList::Right, W500);
  };
  if (rows.empty()) {
    static const char* e[5] = {"No open positions", "No open orders", "No orders yet", "No fills yet", "No funding payments yet"};
    static const char* hint[5] = {"Place an order with the ticket; filled positions show up here",
                                  "Resting limit orders show up here until they fill or you cancel",
                                  "Every order you place is listed here with its outcome",
                                  "Each fill links to a receipt you can verify against the proof",
                                  "Funding is paid or received every hour while a position is open"};
    drawHead();
    emptyState(dl, area, g_onlyThis ? std::string(e[tabShown]) + " in this market" : e[tabShown], hint[tabShown]);
    return;
  }
  dl.pushClip(area);
  float y = area.y - std::round(g_scroll);
  for (auto& row : rows) {
    if (y + rowH < area.y) { y += rowH; continue; }
    if (y > area.y + area.h) break;
    Rect rr{bodyR.x, y, bodyR.w, rowH};
    Rect hitR = rr.intersect(area);
    bool vis = hitR.h > 0;
    float hv = vis ? anim(key(A_HOVER, 400, (uint64_t)(&row - rows.data())), hot(hitR) ? 1.0 : 0.0, 120) : 0;
    if (hv > 0.01f) {
      if (g_light) dl.rect(rr, fade(T[C_HOVER], hv));
      else dl.rectGradientH(rr, fade(kWhite, 0.035f * hv), fade(kWhite, 0.012f * hv));
    }
    dl.rect({rr.x, y, rr.w, 1}, hairline(0.035f));
    float mid = y + rowH * 0.5f;
    for (int i = 0; i < nc && i < (int)row.cells.size(); ++i) {
      if (!show[i]) continue;
      const ACell& c = row.cells[i];
      Rect cell{gx[i] + pad, y, gw[i] - 2 * pad, rowH};
      DrawList::Align al = cols[i].left ? DrawList::Left : DrawList::Right;
      if (c.link) {
        Rect lr{cell.x + cell.w - textW(dl, c.v, 12), mid - 8, textW(dl, c.v, 12), 16};
        Fb fl = fb(lr, K_RECEIPT, 0, row.seq, nullptr);
        Color lc = defPal() ? blend(hexColor(0xF0B888), hexColor(0xF8D3B2), fl.hover) : blend(T[C_ACCENT], T[C_INK], fl.hover * 0.4f);
        label(dl, lr, c.v, lc, 12);
        Rect lh = lr.intersect(area);
        if (lh.h > 0) hit(lh, K_RECEIPT, 0, row.seq);
        continue;
      }
      if (c.v.empty()) continue;
      const float lh1 = 17.55f, lh2 = 14.85f;
      float vy = c.sub.empty() ? mid - lh1 * 0.5f : mid - (lh1 + lh2) * 0.5f;
      if (c.dot >= 0) {
        float tw = textW(dl, c.v, 12);
        float tx = cell.x + cell.w - tw;
        label(dl, {tx, y, tw + 1, rowH}, c.v, c.c, 12);
        float dx = tx - 7 - 3.5f;
        Color dc = c.dot == 1 ? T[C_ACCENT] : muteInk();
        dl.circleOutline(dx, mid, 3.5f, dc, 1.5f);
        continue;
      }
      float vw = c.mono ? numW(dl, c.v, 13, c.w) : textW(dl, c.v, 13, c.w);
      float iw = 0;
      for (auto& q : c.inl) iw += 6 + textW(dl, q.s, 11);
      float vx = al == DrawList::Left ? cell.x : cell.x + cell.w - vw - iw;
      if (c.mono) num(dl, {vx, vy, vw + 1, lh1}, c.v, c.c, 13, DrawList::Left, c.w);
      else label(dl, {vx, vy, vw + 1, lh1}, c.v, c.c, 13, DrawList::Left, c.w);
      float ix = vx + vw;
      for (auto& q : c.inl) {
        ix += 6;
        float qw = textW(dl, q.s, 11);
        label(dl, {ix, vy, qw + 1, lh1}, q.s, q.c, 11);
        ix += qw;
      }
      if (!c.sub.empty()) {
        float sw = 0;
        for (auto& q : c.sub) sw += c.subMono ? numW(dl, q.s, 11) : textW(dl, q.s, 11);
        float sx = al == DrawList::Left ? cell.x : cell.x + cell.w - sw;
        for (auto& q : c.sub) {
          float qw = c.subMono ? numW(dl, q.s, 11) : textW(dl, q.s, 11);
          if (c.subMono) num(dl, {sx, vy + lh1, qw + 1, lh2}, q.s, q.c, 11, DrawList::Left);
          else label(dl, {sx, vy + lh1, qw + 1, lh2}, q.s, q.c, 11);
          sx += qw;
        }
      }
    }
    if (!row.acts.empty()) {
      float ax = gx[nc - 1] + gw[nc - 1] - pad;
      for (int k = (int)row.acts.size() - 1; k >= 0; --k) {
        const TAct& a = row.acts[k];
        float bw = ghostW(dl, a.label);
        ax -= bw;
        Rect b{ax, std::round(mid - 13), bw, 26};
        Rect bh = b.intersect(area);
        ghost(dl, b, a.label, a.kind, a.a, a.v, 12, false, &bh);
        ax -= 6;
      }
    }
    y += rowH;
  }
  dl.popClip();
  drawHead();
  scrollThumb(dl, area, content);
}

static void drawStatus(DrawList& dl, Rect r) {
  const float sa = fieldOn() ? 0.8f : 1.0f;
  if (g_light) dl.rect(r, fade(T[C_PANEL], fieldOn() ? 0.86f : 1.0f), 0);
  else if (defPal()) dl.rectGradientV(r, hexColor(0x080B11), hexColor(0x05070C), 0);
  else dl.rectGradientV(r, fade(mix(kWhite, T[C_BG], 0.015f), sa), fade(T[C_BG], sa), 0);
  dl.rect({r.x, r.y, r.w, 1}, hairline(0.05f));
  if (!g_light) dl.rect({r.x, r.y + 1, r.w, 1}, black(0.5f));
  const float px = 11;
  bool ok = g_status == "connected";
  float x = r.x + 16, cy = r.y + r.h * 0.5f;
  {
    Color dc = ok ? T[C_BUY] : T[C_WARN];
    dl.circle(x + 3, cy, 3.0f, dc);
    std::string s = ok ? (g_ackMs > 0 ? "Connected " + fmtNum(g_ackMs, 0) + " ms" : std::string("Connected")) : g_status;
    float w = numW(dl, s, px);
    num(dl, {x + 12, r.y, w + 1, r.h}, s, dc, px, DrawList::Left);
    x += 12 + w + 20;
  }
  const float limit = r.x + r.w - 16;
  auto item = [&](const std::vector<Piece>& ps) {
    float w = 0;
    for (auto& q : ps) w += numW(dl, q.s, px);
    if (x + w > limit) return;
    for (auto& q : ps) { float qw = numW(dl, q.s, px); num(dl, {x, r.y, qw + 1, r.h}, q.s, q.c, px, DrawList::Left); x += qw; }
    x += 20;
  };
  const std::string dash = "\xe2\x80\x94";
  item({{"Sequencer ", T[C_DIM], 0}, {g_headSeq > 0 ? "#" + fmtNum(g_headSeq, 0) : dash, ink2(), 0}});
  item({{"Proven ", T[C_DIM], 0}, {g_provenSeq > 0 ? "#" + fmtNum(g_provenSeq, 0) : dash, ink2(), 0}});
  item({{"L1 final ", T[C_DIM], 0}, {g_l1 && g_batches >= 0 ? "batch " + fmtNum(g_batches, 0) : dash, ink2(), 0}});

  item({{"Taker delay ", T[C_DIM], 0}, {"200 ms", ink2(), 0}});
}

static Color phBand() { return defPal() ? hexColor(0x080B11) : mix(T[C_PANEL], T[C_BG], 0.35f); }
static Color phRule() { return defPal() ? hexColor(0x141922) : T[C_LINE]; }
static Color phNavOff() { return defPal() ? hexColor(0x7D8592) : blend(T[C_DIM], T[C_BG], 0.11f); }

static float cssLH(float px) { return px * 1.35f; }

static void numBase(DrawList& dl, float x, float base, float w, const std::string& s, Color c, float px,
                    DrawList::Align a = DrawList::Left, int bold = 0) {
  fontNum(dl, px, bold);
  dl.textAligned({x, base - dl.ascent(), w, dl.lineHeight()}, s.c_str(), c, a);
}
static void labelBase(DrawList& dl, float x, float base, float w, const std::string& s, Color c, float px,
                      DrawList::Align a = DrawList::Left, int bold = 0) {
  font(dl, px, bold);
  dl.textAligned({x, base - dl.ascent(), w, dl.lineHeight()}, s.c_str(), c, a);
}

static void phoneCard(DrawList& dl, Rect r, float artRadius = 10) {
  float rad = Rd(artRadius);
  if (g_light) {
    cssShadow(dl, r, rad, 2, 1, 0, black(0.06f));
    dl.rect(r, T[C_PANEL], rad);
    dl.rectOutline(r, T[C_LINE], 1.0f, rad);
    return;
  }
  if (!g_renderer.fastPath()) cssShadow(dl, r, rad, 36, 18, -22, black(0.85f));
  Color c0 = defPal() ? hexColor(0x111621) : mix(kWhite, T[C_PANEL], 0.022f);
  Color c1 = defPal() ? hexColor(0x0A0D14) : mix({0, 0, 0, 1}, T[C_PANEL], 0.18f);
  dl.rectGradientV(r, c0, c1, rad);
  topSheen(dl, r, rad, fade(kWhite, 0.05f));
  dl.rectOutline(r, fade(kWhite, 0.06f), 1.0f, rad);
}

static void fillPoly(DrawList& dl, const float* xs, const float* ys, int n, Color c) {
  float y0 = ys[0], y1 = ys[0];
  for (int i = 1; i < n; ++i) { y0 = std::min(y0, ys[i]); y1 = std::max(y1, ys[i]); }
  for (float y = y0; y < y1; y += 0.5f) {
    float yc = y + 0.25f, hits[16];
    int k = 0;
    for (int i = 0; i < n && k < 16; ++i) {
      float a = ys[i], b = ys[i + 1];
      if ((yc >= a && yc < b) || (yc >= b && yc < a)) hits[k++] = xs[i] + (yc - a) / (b - a) * (xs[i + 1] - xs[i]);
    }
    std::sort(hits, hits + k);
    for (int i = 0; i + 1 < k; i += 2) dl.rectExact({hits[i], y, hits[i + 1] - hits[i], 0.5f}, c);
  }
}

static void phoneStar(DrawList& dl, float x, float y, float s, bool fill, Color c) {
  static const float P[20] = {8, 1.5f, 10, 5.7f, 14.6f, 6.3f, 11.2f, 9.5f, 12.1f, 14, 8, 11.8f, 3.9f, 14, 4.8f, 9.5f, 1.4f, 6.3f, 6, 5.7f};
  float xs[11], ys[11], xy[22];
  for (int i = 0; i < 10; ++i) { xs[i] = x + P[2 * i] * s; ys[i] = y + P[2 * i + 1] * s; }
  xs[10] = xs[0]; ys[10] = ys[0];
  for (int i = 0; i < 11; ++i) { xy[2 * i] = xs[i]; xy[2 * i + 1] = ys[i]; }
  if (fill) fillPoly(dl, xs, ys, 10, c);
  dl.polyline(xy, 11, c, fill ? 0.7f : 1.3f);
}

static void bez(std::vector<float>& v, float x, float y, float x0, float y0, float x1, float y1, float x2, float y2, float x3, float y3) {
  for (int i = 1; i <= 10; ++i) {
    float t = i / 10.0f, u = 1 - t;
    v.push_back(x + u * u * u * x0 + 3 * u * u * t * x1 + 3 * u * t * t * x2 + t * t * t * x3);
    v.push_back(y + u * u * u * y0 + 3 * u * u * t * y1 + 3 * u * t * t * y2 + t * t * t * y3);
  }
}

static void phoneNavIcon(DrawList& dl, int i, float x, float y, Color c) {
  const float t = 1.6f;
  std::vector<float> v;
  switch (i) {
    case 0:
      ipath(dl, x, y, 1, {6.5f, 16, 6.5f, 4.5f}, c, t); ipath(dl, x, y, 1, {3.5f, 7.5f, 6.5f, 4.5f, 9.5f, 7.5f}, c, t);
      ipath(dl, x, y, 1, {13.5f, 4, 13.5f, 15.5f}, c, t); ipath(dl, x, y, 1, {10.5f, 12.5f, 13.5f, 15.5f, 16.5f, 12.5f}, c, t);
      break;
    case 1:
      ipath(dl, x, y, 1, {3, 16.5f, 3, 10}, c, t); ipath(dl, x, y, 1, {8, 16.5f, 8, 4.5f}, c, t);
      ipath(dl, x, y, 1, {13, 16.5f, 13, 8}, c, t); ipath(dl, x, y, 1, {17.5f, 16.5f, 17.5f, 12.5f}, c, t);
      break;
    case 2:
      v = {x + 10, y + 2.8f};
      bez(v, x, y, 10, 2.8f, 12.6f, 5.9f, 15, 8.4f, 15, 11.4f);
      for (int k = 1; k <= 16; ++k) {
        float a = 3.14159265f * k / 16.0f;
        v.push_back(x + 10 + 5 * std::cos(a)); v.push_back(y + 11.4f + 5 * std::sin(a));
      }
      bez(v, x, y, 5, 11.4f, 5, 8.4f, 7.4f, 5.9f, 10, 2.8f);
      dl.polyline(v.data(), (int)v.size() / 2, c, t);
      break;
    case 3:
      ipath(dl, x, y, 1, {5, 2.8f, 15, 2.8f, 15, 17.2f, 12.5f, 15.6f, 10, 17.2f, 7.5f, 15.6f, 5, 17.2f, 5, 2.8f}, c, t);
      break;
    default:
      v = {x + 10, y + 2.3f, x + 16, y + 4.6f, x + 16, y + 9.4f};
      bez(v, x, y, 16, 9.4f, 16, 13.1f, 13.5f, 15.8f, 10, 17.3f);
      bez(v, x, y, 10, 17.3f, 6.5f, 15.8f, 4, 13.1f, 4, 9.4f);
      v.insert(v.end(), {x + 4, y + 4.6f, x + 10, y + 2.3f});
      dl.polyline(v.data(), (int)v.size() / 2, c, t);
  }
}

static Color phoneDayColor(const Market& m) {
  bool upDay = m.hasStats ? m.chgPct >= 0 : m.dir >= 0;
  return upDay ? T[C_BUY] : T[C_SELL];
}

static const float kPhonePosH = 2 + 12 + 13 * 1.35f + 6 + 11 * 1.35f + 12;
static void phonePosCard(DrawList& dl, Rect pc, const Position& p, bool chartView) {
  Market* m = market(p.market);
  phoneCard(dl, pc);
  bool lng = p.size > 0;
  Color sc = lng ? T[C_BUY] : T[C_SELL];
  double upnl = (p.size * m->mark - p.entry) * m->tickUsd * m->lot;
  double lev = p.lev > 0 ? p.lev : maxLev(*m);
  std::string levS = lev > 0 ? fmtNum(lev, 0) + "\xc3\x97" : std::string();
  float lx = pc.x + 13, rx = pc.x + pc.w - 13;
  float r1 = pc.y + 13, l1 = cssLH(13);
  font(dl, 13, 1);
  float base = r1 + (l1 - dl.lineHeight()) * 0.5f + dl.ascent();
  std::string pnl = signedMoney(upnl);
  float pnlW = numW(dl, pnl, 13);
  numBase(dl, rx - pnlW - 1, base, pnlW + 1, pnl, upnl >= 0 ? T[C_BUY] : T[C_SELL], 13);
  float maxX = rx - pnlW - 8;
  if (maxX > lx) {
    dl.pushClip({lx, pc.y, maxX - lx, pc.h});
    std::string sym = m->symbol.empty() ? "..." : m->symbol;
    float x = lx, sp = textW(dl, " ", 13, 1);
    labelBase(dl, x, base, maxX - x, sym, T[C_INK], 13, DrawList::Left, 1);
    x += textW(dl, sym, 13, 1) + sp;
    std::string side = std::string(lng ? "Long" : "Short") + (!chartView && !levS.empty() ? " " + levS : std::string());
    labelBase(dl, x, base, maxX - x, side, sc, 11, DrawList::Left, W500);
    x += textW(dl, side, 11, W500) + sp;
    if (chartView) labelBase(dl, x, base, maxX - x, (levS.empty() ? std::string() : levS + " ") + (p.isolated ? "Isolated" : "Cross"), T[C_DIM], 11);
    dl.popClip();
  }
  float r2 = r1 + l1 + 6, l2 = cssLH(11);
  std::string right = "liq " + (p.liq > 0 ? usd(*m, p.liq) : std::string("\xe2\x80\x94"));
  float rw = numW(dl, right, 11);
  num(dl, {rx - rw - 1, r2, rw + 1, l2}, right, T[C_DIM], 11, DrawList::Left);
  std::string left = size(*m, std::fabs(p.size)) + " " + coin(*m) + (chartView ? " \xc2\xb7 entry " + usd(*m, p.entry / p.size) : std::string());
  float lw = rx - rw - 8 - lx;
  if (lw > 0) {
    dl.pushClip({lx, r2, lw, l2});
    num(dl, {lx, r2, lw, l2}, left, T[C_DIM], 11, DrawList::Left);
    dl.popClip();
  }
}

static void phoneBook(DrawList& dl, Rect c) {
  Market* m = market(g_selected);
  const float x0 = c.x + 16, w = c.w - 32;
  float y = c.y + 8;
  const float l11 = cssLH(11);
  label(dl, {x0, y + 4, w, l11}, "Price", T[C_DIM], 11);
  label(dl, {x0, y + 4, w, l11}, "Size " + coin(*m), T[C_DIM], 11, DrawList::Right);
  y += 4 + l11 + 6;
  const float rowH = cssLH(13) + 7, l16 = cssLH(16), midH = 4 + 1 + 8 + l16 + 8 + 1 + 4;
  float avail = c.y + c.h - 8 - y - midH;
  int rows = std::max(1, std::min(10, (int)std::floor(avail / (2 * rowH))));
  int na = std::min(rows, (int)m->asks.size()), nb = std::min(rows, (int)m->bids.size());
  double ta = 0, tb = 0;
  for (int i = 0; i < na; ++i) ta += m->asks[i].qty;
  for (int i = 0; i < nb; ++i) tb += m->bids[i].qty;
  const double mx = std::max(ta, tb);
  auto row = [&](float ry, const Level& l, double cum, bool ask, int i) {
    Color col = ask ? T[C_SELL] : T[C_BUY];
    float d0 = mx > 0 ? (float)(cum / mx) * w : 0;
    float d = anim(key(A_BAR, 2000 + (uint64_t)m->id * 2 + (ask ? 1 : 0), (uint64_t)i), d0, 130, 0.0);
    if (d > 0.5f) dl.rect({x0 + w - d, ry + 1, d, rowH - 2}, fade(col, 0.09f));
    num(dl, {x0, ry, w, rowH}, usd(*m, l.px), col, 13, DrawList::Left);
    num(dl, {x0, ry, w, rowH}, size(*m, l.qty), T[C_INK], 13, DrawList::Right);
    hit({x0, ry, w, rowH}, K_PRICE, m->id, l.px);
  };
  const float midY = y + rows * rowH;
  double cum = 0;
  for (int k = 0; k < na; ++k) { cum += m->asks[k].qty; row(midY - (k + 1) * rowH, m->asks[k], cum, true, k); }

  dl.rect({x0, midY + 4, w, 1}, T[C_LINE]);
  dl.rect({x0, midY + midH - 5, w, 1}, T[C_LINE]);
  Rect mr{x0, midY + 4 + 1 + 8, w, l16};
  if (m->mark > 0) {
    fontNum(dl, 16, 1);
    float base = mr.y + (mr.h - dl.lineHeight()) * 0.5f + dl.ascent();
    numBase(dl, x0, base, w, usd(*m, lastPx(*m)), phoneDayColor(*m), 16, DrawList::Left, 1);
    if (!m->bids.empty() && !m->asks.empty())
      labelBase(dl, x0, base, w, "spread " + usd(*m, m->asks.front().px - m->bids.front().px), T[C_DIM], 11, DrawList::Right);
  }
  cum = 0;
  for (int k = 0; k < nb; ++k) { cum += m->bids[k].qty; row(midY + midH + k * rowH, m->bids[k], cum, false, k); }
}

static void phonePositions(DrawList& dl, Rect c) {
  g_scrollRect = c;
  float y = c.y + 12 - std::round(g_scroll);
  int n = 0;
  dl.pushClip(c);
  for (auto& p : g_positions) {
    if (p.size == 0) continue;
    if (y + kPhonePosH > c.y && y < c.y + c.h) phonePosCard(dl, {c.x + 16, y, c.w - 32, kPhonePosH}, p, false);
    y += kPhonePosH + 8;
    ++n;
  }
  if (!n) label(dl, {c.x + 16, c.y + 12, c.w - 32, 40}, "No open positions", T[C_DIM], 12, DrawList::Center);
  dl.popClip();
  float total = 12 + n * (kPhonePosH + 8) + 4;
  g_scrollMax = std::max(0.0f, total - c.h);
  g_scrollTarget = std::max(0.0f, std::min(g_scrollTarget, g_scrollMax));
  g_scroll = std::max(0.0f, std::min(g_scroll, g_scrollMax));
}

static void drawPhone(DrawList& dl, float W, float H) {
  Market* m = market(g_selected);
  if (g_pView == 2) g_pView = 0;
  if (!fieldOn()) dl.rect({0, 0, W, H}, T[C_BG]);

  {
    const float rowY = 10, rowH = 44, cy = rowY + rowH * 0.5f;
    std::string sym = m->symbol.empty() ? "..." : m->symbol;
    std::string sub = (maxLev(*m) > 0 ? fmtNum(maxLev(*m), 0) + "\xc3\x97 max \xc2\xb7 " : std::string()) + "funding " + fundingPct(m->fundingPpmH);
    const float tx = 16 + 30 + 10;
    float colW = std::min(std::max(textW(dl, sym, 16, 1), textW(dl, sub, 11)), W - 12 - 44 - 10 - 22 - tx);
    float l16 = cssLH(16), l11 = cssLH(11), colY = cy - (l16 + 1 + l11) * 0.5f;
    Rect mb{16, rowY, tx + colW + 10 + 12 - 16, rowH};
    Fb fm = fb(mb, K_PMARKETS, 0);
    if (std::max(fm.hover, fm.press) > 0.01f) dl.rect({fm.r.x - 6, fm.r.y, fm.r.w + 12, fm.r.h}, fade(T[C_HOVER], std::max(fm.hover * 0.6f, fm.press)), Rd(8));
    coinTile(dl, {16, cy - 15, 30, 30}, *m, 13, Rd(8), true);
    labelFit(dl, {tx, colY, colW + 1, l16}, sym, T[C_INK], 16, 1);
    labelFit(dl, {tx, colY + l16 + 1, colW + 1, l11}, sub, T[C_DIM], 11);
    chevron(dl, tx + colW + 10, cy - 6, 12, g_pTab == 0 ? T[C_ACCENT] : T[C_DIM]);
    hit(mb, K_PMARKETS, 0);

    Rect fbR{W - 12 - 44, rowY, 44, 44};
    Fb f = fb(fbR, K_FAV, m->id);
    if (std::max(f.hover, f.press) > 0.01f) dl.rect(f.r, fade(T[C_HOVER], std::max(f.hover * 0.6f, f.press)), Rd(8));
    float on = anim(key(A_ON, K_FAV, (uint64_t)m->id), m->fav ? 1.0 : 0.0, 180);
    int ch = watch(key(A_WATCH, K_FAV, (uint64_t)m->id), m->fav ? 1 : 0);
    if (ch == 1) kick(key(A_FLASH, K_FAV, (uint64_t)m->id));
    float pop = flash(key(A_FLASH, K_FAV, (uint64_t)m->id), 320);
    float s = 18.0f / 16.0f * (1 + 0.25f * std::sin(pop * 3.14159265f));
    float sx = fbR.x + 22 - 8 * s, sy = fbR.y + 22 - 8 * s;
    if (on < 0.99f) phoneStar(dl, sx, sy, s, false, fade(T[C_DIM], 1 - on));
    if (on > 0.01f) phoneStar(dl, sx, sy, s, true, fade(T[C_WARN], on));
    hit(fbR, K_FAV, m->id);
  }

  const float priceY = 60, priceH = cssLH(28);
  {
    Color pc = phoneDayColor(*m);
    double lp = lastPx(*m);
    std::string p = m->mark > 0 ? usd(*m, lp) : std::string("\xe2\x80\x94");
    fontEm(dl, 28, 1, true, -0.04f);
    float pw = dl.measure(p.c_str());
    float base = priceY + (priceH - dl.lineHeight()) * 0.5f + dl.ascent();
    dl.textAligned({16, priceY, pw + 2, priceH}, p.c_str(), priceFlash(3000 + (uint64_t)m->id, lp, pc), DrawList::Left);
    if (m->hasStats) numBase(dl, 16 + pw + 10, base, 120, sgn(m->chgPct, 2) + "%", pc, 13);
    if (m->mark > 0) numBase(dl, 16, base, W - 32, "Mark " + usd(*m, m->mark), T[C_DIM], 11, DrawList::Right);
  }

  const float navH = 69, navY = H - navH;
  {
    dl.rect({0, navY, W, navH}, phBand());
    dl.rect({0, navY, W, 1}, phRule());
    const char* nn[5] = {"Trade", "Portfolio", "Pool", "Receipts", "Proofs"};
    const float tw = (W - 8) / 5, l105 = cssLH(10.5f), off = (48 - (20 + 4 + l105)) * 0.5f;
    for (int i = 0; i < 5; ++i) {
      Rect tr{4 + i * tw, navY + 1 + 4, tw, 48};
      bool on = i == 0;
      Color c = on ? T[C_INK] : phNavOff();
      if (!on) {
        Fb f = fb(tr, K_NAV, i);
        c = blend(c, T[C_INK], std::max(f.hover * 0.6f, f.press));
      }
      phoneNavIcon(dl, i, std::round(tr.x + tw * 0.5f - 10), std::round(tr.y + off), c);
      label(dl, {tr.x, tr.y + off + 24, tw, l105}, nn[i], c, 10.5f, DrawList::Center, W500);
      if (!on) hit(tr, K_NAV, i);
    }
  }

  const float bandH = 69, bandY = navY - bandH;
  {
    dl.rect({0, bandY, W, bandH}, phBand());
    dl.rect({0, bandY, W, 1}, phRule());
    float bw = (W - 32 - 8) * 0.5f, by = bandY + 1 + 10;
    Rect bb{16, by, bw, 48}, sb{16 + bw + 8, by, bw, 48};
    for (int k = 0; k < 2; ++k) {
      Rect b = k ? sb : bb;
      Fb f = fb(b, K_SHEET, 1, k ? 0 : 1);
      dl.rect(f.r, k ? T[C_SELL] : T[C_BUY], Rd(10));
      label(dl, f.r, k ? "Sell / Short" : "Buy / Long", k ? T[C_ON_SELL] : T[C_ON_BUY], 15, DrawList::Center, 1);
    }
    hit(bb, K_SHEET, 1, 1);
    hit(sb, K_SHEET, 1, 0);
  }
  const float contentBottom = bandY;
  const float tabsY = std::round(priceY + priceH + 10);

  if (g_pTab == 0) {

    Rect mc{12, tabsY, W - 24, contentBottom - 10 - tabsY};
    phoneCard(dl, mc, 10);
    dl.pushClip(mc);
    float ry = mc.y + 6;
    for (auto& mk : g_markets) {
      if (mk.symbol.empty()) continue;
      Rect rr{mc.x + 6, ry, mc.w - 12, 56};
      Fb f = fb(rr, K_MARKET, mk.id);
      float on = anim(key(A_ON, K_MARKET, 100 + (uint64_t)mk.id), mk.id == g_selected ? 1.0 : 0.0, 160);
      float hv = std::max(std::max(f.hover * 0.6f, f.press), on);
      if (hv > 0.01f) dl.rect(f.r, mix(on > 0.5f ? T[C_RAISED] : T[C_HOVER], T[C_PANEL], hv), Rd(7));
      star(dl, rr.x + 16, rr.y + 18, 5.0f, mk.fav, mk.fav ? T[C_WARN] : T[C_DIM]);
      label(dl, {rr.x + 28, rr.y + 8, 200, 20}, mk.symbol, T[C_INK], 13, DrawList::Left, true);
      label(dl, {rr.x + 28, rr.y + 30, 260, 16}, "Vol " + compactUsd(mk.volUsd) + " \xc2\xb7 OI " + compactUsd(mk.oiUsd), T[C_DIM], 11);
      num(dl, {rr.x, rr.y + 8, rr.w - 12, 20}, usd(mk, mk.mark), T[C_INK], 13, DrawList::Right, true);
      num(dl, {rr.x, rr.y + 30, rr.w - 12, 16}, sgn(mk.chgPct, 2) + "%", mk.chgPct >= 0 ? T[C_BUY] : T[C_SELL], 11, DrawList::Right);
      hit(rr.intersect(mc), K_MARKET, mk.id);
      ry += 60;
    }
    dl.popClip();
    return;
  }

  const float ruleY = tabsY + 32 + 8;
  {
    int npos = 0;
    for (auto& p : g_positions) if (p.size != 0) ++npos;
    const int ids[3] = {0, 1, 3};
    std::string lb[3] = {"Chart", "Order book", npos ? "Positions " + std::to_string(npos) : std::string("Positions")};
    float x = 12;
    for (int i = 0; i < 3; ++i) {
      float w = std::round(textW(dl, lb[i], 13, W500) + 24);
      Rect r{x, tabsY, w, 32};
      Fb f = fb(r, K_PVIEW, ids[i]);
      bool on = g_pView == ids[i];
      if (on) tabChip(dl, slide(key(A_SLIDE, (uint64_t)K_PVIEW), ids[i], r), 7);
      float t = anim(key(A_ON, (uint64_t)K_PVIEW, 300 + (uint64_t)ids[i]), on ? 1.0 : 0.0, 120);
      label(dl, r, lb[i], blend(T[C_DIM], T[C_INK], std::max(t, f.hover)), 13, DrawList::Center, W500);
      hit(r, K_PVIEW, ids[i]);
      x += w + 4;
    }
    dl.rect({0, ruleY, W, 1}, phRule());
  }
  const float contentTop = ruleY + 1;
  if (contentBottom - contentTop < 80) return;

  if (g_pView == 1) {
    dl.pushClip({0, contentTop, W, contentBottom - contentTop});
    phoneBook(dl, {0, contentTop, W, contentBottom - contentTop});
    dl.popClip();
    return;
  }
  if (g_pView == 3) {
    phonePositions(dl, {0, contentTop, W, contentBottom - contentTop});
    return;
  }

  float y = contentTop + 10;
  {
    static const int kTf[5] = {1, 2, 3, 4, 5};
    static const char* kTfLabel[5] = {"5m", "15m", "1H", "4H", "1D"};
    const float tfH = std::round(cssLH(12) + 8);
    float x = 12;
    for (int i = 0; i < 5; ++i) {
      int idx = kTf[i];
      float w = std::round(numW(dl, kTfLabel[i], 12) + 18);
      Rect r{x, y, w, tfH};
      Fb f = fb(r, K_INTERVAL, idx);
      bool on = g_interval == idx;
      if (on) dl.rect(slide(key(A_SLIDE, K_INTERVAL, 1), idx, r), T[C_RAISED], Rd(6));
      float t = anim(key(A_ON, (uint64_t)K_INTERVAL, 300 + (uint64_t)idx), on ? 1.0 : 0.0, 120);
      num(dl, r, kTfLabel[i], blend(T[C_DIM], T[C_INK], std::max(t, f.hover)), 12, DrawList::Center);
      hit(r, K_INTERVAL, idx);
      x += w + 4;
    }
    y += tfH + 8;
  }
  const Position* pos = nullptr;
  for (auto& p : g_positions) if (p.market == g_selected && p.size != 0) pos = &p;
  const float l11 = cssLH(11), l13 = cssLH(13);
  const float statH = 2 + 9 + l11 + 2 + l13 + 9, timeH = cssLH(10);
  const float bottom = contentBottom - 10;
  const float posY = std::round(pos ? bottom - kPhonePosH : bottom);
  const float statY = std::round((pos ? posY - 8 : bottom) - statH);
  const float timeY = std::round(statY - 8 - timeH);
  const float chartH = timeY - 8 - y;
  if (chartH > 80) {

    const float axisW = 62;
    Rect plot{12, y, W - 12 - axisW, std::round(chartH * 0.8f)};
    Rect volR{12, plot.y + plot.h, plot.w, chartH - plot.h};
    Rect axis{W - axisW, y, axisW, chartH};
    dl.pushClip({12, y, W - 12, timeY + timeH - y});
    pricePlot(dl, plot, axis, volR, {12, timeY, W - 12 - 74, timeH}, {0, 0, 0, 0}, true);
    dl.popClip();
  }

  {
    float cw3 = (W - 24 - 12) / 3;
    const char* ks[3] = {"24h volume", "Open interest", "Funding 1h"};
    std::string vs[3] = {compactUsd(m->volUsd), compactUsd(m->oiUsd), fundingPct(m->fundingPpmH)};
    for (int i = 0; i < 3; ++i) {
      Rect sc{12 + i * (cw3 + 6), statY, cw3, statH};
      phoneCard(dl, sc);
      labelFit(dl, {sc.x + 11, sc.y + 10, sc.w - 22, l11}, ks[i], T[C_DIM], 11);
      dl.pushClip({sc.x + 11, sc.y, sc.w - 22, sc.h});
      num(dl, {sc.x + 11, sc.y + 10 + l11 + 2, sc.w - 22, l13}, vs[i], T[C_INK], 13, DrawList::Left);
      dl.popClip();
    }
  }
  if (pos) phonePosCard(dl, {12, posY, W - 24, kPhonePosH}, *pos, true);
}

static EM_BOOL onMouse(int type, const EmscriptenMouseEvent* e, void*) {
  wake();
  g_mouseX = (float)e->targetX;
  g_mouseY = (float)e->targetY;
  if (type == EMSCRIPTEN_EVENT_MOUSELEAVE) { g_mouseX = g_mouseY = -1; return EM_FALSE; }
  if (type == EMSCRIPTEN_EVENT_MOUSEMOVE && g_splitDrag && g_workH > 100.0f) {
    float upperH = g_mouseY - g_workY;
    float lowerH = g_workH - 8.0f - upperH;
    g_lowerHFrac = std::clamp(lowerH / g_workH, 0.22f, 0.68f);
    return EM_TRUE;
  }
  if (type == EMSCRIPTEN_EVENT_MOUSEMOVE && g_scrollDrag && g_scrollMax > 0 && g_scrollTrackRect.h > 1.0f) {
    float th = std::max(28.0f, g_scrollThumbRect.h - 4.0f);
    float span = std::max(1.0f, g_scrollTrackRect.h - th);
    float f = std::clamp((g_mouseY - g_scrollGrabY - g_scrollTrackRect.y) / span, 0.0f, 1.0f);
    g_scroll = g_scrollTarget = f * g_scrollMax;
    g_scrollActive = g_now;
    return EM_TRUE;
  }
  if (type == EMSCRIPTEN_EVENT_MOUSEMOVE && g_chartDrag) {
    float dx = g_mouseX - g_dragX;
    double now = emscripten_get_now() / 1000.0, dt = now - g_dragT;
    if (dx != 0) {
      g_panC = std::max(0.0, g_panC + dx / std::max(1.0f, g_plotCw));
      if (dt > 0.001) g_panVel = 0.6 * (dx / std::max(1.0f, g_plotCw) / dt) + 0.4 * g_panVel;
      g_dragX = g_mouseX;
      g_dragT = now;
    }
    return EM_TRUE;
  }
  if (type != EMSCRIPTEN_EVENT_MOUSEDOWN) return EM_FALSE;
  if (e->button != 0) return EM_FALSE;
  if (g_splitRect.w > 0 && g_splitRect.contains(g_mouseX, g_mouseY)) {
    g_splitDrag = true;
    return EM_TRUE;
  }
  if (g_scrollMax > 0 && g_scrollTrackRect.w > 0 && g_scrollTrackRect.contains(g_mouseX, g_mouseY)) {
    g_scrollActive = g_now;
    if (g_scrollThumbRect.contains(g_mouseX, g_mouseY)) {
      g_scrollDrag = true;
      g_scrollGrabY = g_mouseY - (g_scrollThumbRect.y + 2.0f);
    } else {
      float th = std::max(28.0f, g_scrollThumbRect.h - 4.0f);
      float span = std::max(1.0f, g_scrollTrackRect.h - th);
      float f = std::clamp((g_mouseY - g_scrollTrackRect.y - th * 0.5f) / span, 0.0f, 1.0f);
      g_scrollTarget = f * g_scrollMax;
    }
    return EM_TRUE;
  }
  if (g_groupOpen) {
    bool inMenu = false;
    for (auto& h : g_hits) if ((h.kind == K_GROUP_ITEM || h.kind == K_GROUP) && h.r.contains(g_mouseX, g_mouseY)) inMenu = true;
    if (!inMenu) { g_groupOpen = false; js_sfx("close"); return EM_TRUE; }
  }
  if (g_indOpen) {
    bool inMenu = false;
    for (auto& h : g_hits)
      if ((h.kind == K_IND || h.kind == K_IND_BG || h.kind == K_IND_ITEM || h.kind == K_IND_STEP) && h.r.contains(g_mouseX, g_mouseY)) inMenu = true;
    if (!inMenu) { g_indOpen = false; js_sfx("close"); return EM_TRUE; }
  }
  if (g_mktOpen) {
    bool inMenu = false;
    for (auto& h : g_hits)
      if ((h.kind == K_MKT_MENU || h.kind == K_MKT_BG || h.kind == K_MKT_ITEM || h.kind == K_MKT_CLASS || h.kind == K_FAV) && h.r.contains(g_mouseX, g_mouseY)) inMenu = true;
    if (!inMenu) { g_mktOpen = false; js_sfx("close"); return EM_TRUE; }
  }
  for (auto it = g_hits.rbegin(); it != g_hits.rend(); ++it) {
    if (!it->r.contains(g_mouseX, g_mouseY)) continue;
    g_mouseDown = true;
    g_pressKey = hitKey(it->kind, it->a, it->v);
    const char* sfx = "tap";
    switch (it->kind) {
      case K_MARKET: g_selected = it->a; js_select_market(it->a); if (g_pTab == 0) g_pTab = 1; break;
      case K_PRICE: js_pick_price(it->a, it->v); sfx = "tick"; break;
      case K_CANCEL: js_cancel(it->a, it->v); break;
      case K_CLOSE: js_close(it->a); break;
      case K_CLOSE_LIMIT: js_close_limit(it->a); break;
      case K_EDIT: js_edit(it->a, it->v); break;
      case K_CLOSE_ALL: {
        int n = 0;
        for (auto& p : g_positions) if (p.size != 0 && (!g_onlyThis || p.market == g_selected)) { js_close(p.market); ++n; }
        if (!n) sfx = "error";
        break;
      }
      case K_INTERVAL: if (g_interval == it->a) sfx = nullptr; g_interval = it->a; js_interval(it->a); break;
      case K_MODE: g_candles = !g_candles; sfx = "toggle"; break;
      case K_PSRC:
        if (g_priceSource == it->a) sfx = nullptr;
        else { g_priceSource = it->a; js_price_source(g_priceSource); sfx = "toggle"; }
        break;
      case K_IND: g_indOpen = !g_indOpen; g_groupOpen = g_mktOpen = false; sfx = g_indOpen ? "open" : "close"; break;
      case K_IND_BG: sfx = nullptr; break;
      case K_IND_ITEM: g_ind[it->a].on = !g_ind[it->a].on; indSave(); sfx = "toggle"; break;
      case K_IND_STEP: {
        IndDef& d = g_ind[it->a / 2];
        int p = indStep(d, it->a % 2 ? 1 : -1);
        if (p == d.period) sfx = "error";
        else { d.period = p; d.on = true; indSave(); sfx = "tick"; }
        break;
      }
      case K_FILLMK: if (it->v > 0) js_open_receipt(it->v, 0); else sfx = nullptr; break;
      case K_CVIEW: if (g_chartView == it->a) sfx = nullptr; g_chartView = it->a; break;
      case K_BOOKTAB: if (g_bookTab == it->a) sfx = nullptr; g_bookTab = it->a; break;
      case K_BOOKVIEW: if (g_bookView == it->a) sfx = nullptr; g_bookView = it->a; break;
      case K_GROUP: g_groupOpen = !g_groupOpen; g_indOpen = g_mktOpen = false; sfx = g_groupOpen ? "open" : "close"; break;
      case K_GROUP_ITEM: if (g_group == it->a) sfx = "close"; else sfx = "tick"; g_group = it->a; g_groupOpen = false; break;
      case K_LIVE: g_panHome = true; g_panVel = 0; g_zoomAnchor = false; break;
      case K_TAB: if (g_bottomTab != it->a) g_scroll = g_scrollTarget = 0; else sfx = nullptr; g_bottomTab = it->a; break;
      case K_ONLY: g_onlyThis = !g_onlyThis; g_scroll = g_scrollTarget = 0; sfx = "toggle"; break;
      case K_EXPORT: exportTab(it->a); break;
      case K_CANCEL_ALL: if (g_orders.empty()) sfx = "error"; js_cancel_all(); break;
      case K_RECEIPT: js_open_receipt(it->v, 0); break;
      case K_NAV: js_nav(kNav[it->a]); break;
      case K_PVIEW: if (g_pView == it->a) sfx = nullptr; g_pView = it->a; break;
      case K_PTAB:
        if (it->a == 4) js_sheet(2, 0);
        else { if (g_pTab != it->a) g_scroll = g_scrollTarget = 0; g_pTab = it->a; }
        break;
      case K_PMARKETS: g_pTab = g_pTab == 0 ? 1 : 0; break;
      case K_FAV: market(it->a)->fav = !market(it->a)->fav; favSave(); sfx = "toggle"; break;
      case K_MKT_MENU:
        g_mktOpen = !g_mktOpen; g_indOpen = g_groupOpen = false;
        if (g_mktOpen) { g_mktCursor = -2; g_mktKeys = false; g_mktQuery.clear(); g_mktTypedAt = g_now; }
        sfx = g_mktOpen ? "open" : "close";
        break;
      case K_MKT_BG: sfx = nullptr; break;
      case K_MKT_CLASS: if (g_mktTab == it->a) sfx = nullptr; else { g_mktTab = it->a; g_mktCursor = -2; } break;
      case K_MKT_ITEM:
        if (g_selected != it->a) { g_selected = it->a; js_select_market(it->a); sfx = "tick"; } else sfx = "close";
        g_mktOpen = false;
        break;
      case K_CUSTOM: js_customize(); break;
      case K_SHEET: js_sheet(it->a, (int)it->v); break;
    }
    if (sfx) js_sfx(sfx);
    return EM_TRUE;
  }
  if (plotLive() && g_plotRect.contains(g_mouseX, g_mouseY)) {
    g_chartDrag = true;
    g_dragX = g_mouseX;
    g_dragT = emscripten_get_now() / 1000.0;
    g_panVel = 0;
    g_panHome = false;
    g_zoomAnchor = false;
    return EM_TRUE;
  }
  return EM_FALSE;
}

static EM_BOOL onWheel(int, const EmscriptenWheelEvent* e, void*) {
  wake();
  g_mouseX = (float)e->mouse.targetX;
  g_mouseY = (float)e->mouse.targetY;
  float k0 = e->deltaMode == DOM_DELTA_LINE ? 16.0f : e->deltaMode == DOM_DELTA_PAGE ? 200.0f : 1.0f;
  if (g_mktOpen && g_menuBlock[0].w > 0 && g_menuBlock[0].contains(g_mouseX, g_mouseY)) {
    g_mktWheel += (float)e->deltaY * k0;
    int rows = (int)(g_mktWheel / 40.0f);
    if (rows != 0) {
      g_mktWheel -= rows * 40.0f;
      g_mktTop = std::max(0, g_mktTop + rows);
      g_mktKeys = false;
    }
    return EM_TRUE;
  }
  for (auto& b : g_menuBlock) if (b.w > 0 && b.contains(g_mouseX, g_mouseY)) return EM_TRUE;
  k0 = e->deltaMode == DOM_DELTA_LINE ? 16.0f : e->deltaMode == DOM_DELTA_PAGE ? 200.0f : 1.0f;
  if (plotLive() && g_plotRect.contains(g_mouseX, g_mouseY)) {
    float f = std::exp(-(float)e->deltaY * k0 * 0.0016f);
    float z = std::max(0.2f, std::min(5.0f, g_zoom * f));
    if (z == g_zoom) return EM_TRUE;
    g_zoom = z;
    g_panVel = 0;
    g_panHome = false;
    if (g_panC > 0.01) {
      float PR = g_plotPR;
      g_anchorX = g_mouseX;
      g_anchorIdx = (double)(g_plotN - 1) - g_panC - (PR - g_mouseX) / g_plotCw + 0.5;
      g_zoomAnchor = true;
    }
    return EM_TRUE;
  }
  bool overBottom = g_bottomRect.w > 0 ? g_bottomRect.contains(g_mouseX, g_mouseY) : g_scrollRect.contains(g_mouseX, g_mouseY);
  if (!overBottom || g_scrollMax <= 0) return EM_FALSE;
  float delta = 0.0f;
  if (e->deltaMode == DOM_DELTA_LINE) delta = (float)e->deltaY * g_trowH * 1.15f;
  else if (e->deltaMode == DOM_DELTA_PAGE) delta = (float)e->deltaY * std::max(g_trowH * 3.0f, g_scrollRect.h * 0.85f);
  else {
    float raw = (float)e->deltaY;
    delta = std::fabs(raw) >= 60.0f ? std::copysign(std::min(std::fabs(raw) * 0.65f, g_trowH * 2.0f), raw) : raw;
  }
  g_scrollTarget = std::max(0.0f, std::min(g_scrollMax, g_scrollTarget + delta));
  g_scrollActive = g_now;
  return EM_TRUE;
}

static EM_BOOL onUp(int, const EmscriptenMouseEvent*, void*) {
  wake();
  g_mouseDown = false;
  g_scrollDrag = false;
  if (g_splitDrag) {
    g_splitDrag = false;
    char buf[32];
    std::snprintf(buf, sizeof buf, "%.4f", g_lowerHFrac);
    js_ls_set("nd.split", buf);
  }
  if (g_chartDrag) {
    g_chartDrag = false;
    if (emscripten_get_now() / 1000.0 - g_dragT > 0.08) g_panVel = 0;
    g_panVel = std::max(-400.0, std::min(400.0, g_panVel));
  }
  return EM_FALSE;
}
static EM_BOOL onDbl(int, const EmscriptenMouseEvent* e, void*) {
  wake();
  float x = (float)e->targetX, y = (float)e->targetY;
  if (g_splitRect.w > 0 && g_splitRect.contains(x, y)) {
    g_lowerHFrac = 0.36f;
    js_ls_set("nd.split", "0.3600");
    js_sfx("tap");
    return EM_TRUE;
  }
  if (!plotLive() || !g_plotRect.contains(x, y)) return EM_FALSE;
  if (g_zoom == 1.0f && g_panC < 0.01) return EM_TRUE;
  g_zoom = 1.0f;
  g_panHome = true;
  g_panVel = 0;
  g_zoomAnchor = false;
  js_sfx("tap");
  return EM_TRUE;
}
static EM_BOOL onKey(int, const EmscriptenKeyboardEvent* e, void*) {
  wake();
  if (std::strcmp(e->key, "Escape") == 0 && (g_groupOpen || g_indOpen || g_mktOpen)) {
    g_groupOpen = g_indOpen = g_mktOpen = false;
    js_sfx("close");
    return EM_TRUE;
  }
  if (g_mktOpen) {

    if (std::strcmp(e->key, "Backspace") == 0) {
      while (!g_mktQuery.empty() && ((unsigned char)g_mktQuery.back() & 0xC0) == 0x80) g_mktQuery.pop_back();
      if (!g_mktQuery.empty()) g_mktQuery.pop_back();
      g_mktCursor = -2; g_mktTop = 0; g_mktTypedAt = g_now;
      return EM_TRUE;
    }
    size_t kl = std::strlen(e->key);
    bool printable = kl > 0 && kl <= 4 && !(kl == 1 && (unsigned char)e->key[0] < 0x20) && (kl == 1 || ((unsigned char)e->key[0] & 0x80));
    if (printable && !e->ctrlKey && !e->metaKey && !e->altKey && g_mktQuery.size() < 32) {
      g_mktQuery += e->key;
      g_mktCursor = -2; g_mktTop = 0; g_mktTypedAt = g_now;
      return EM_TRUE;
    }
  }
  if (g_mktOpen && !g_mktList.empty()) {
    int n = (int)g_mktList.size();
    if (std::strcmp(e->key, "ArrowDown") == 0 || std::strcmp(e->key, "ArrowUp") == 0) {
      int d = e->key[5] == 'D' ? 1 : -1;
      g_mktCursor = g_mktCursor < 0 ? (d > 0 ? 0 : n - 1) : (g_mktCursor + d + n) % n;
      g_mktKeys = true;
      js_sfx("tick");
      return EM_TRUE;
    }
    if (std::strcmp(e->key, "Enter") == 0 && g_mktCursor >= 0 && g_mktCursor < n) {
      int id = g_mktList[g_mktCursor];
      if (id != g_selected) { g_selected = id; js_select_market(id); }
      g_mktOpen = false;
      js_sfx("tap");
      return EM_TRUE;
    }
  }
  return EM_FALSE;
}

extern "C" {
EMSCRIPTEN_KEEPALIVE void ui_motion(int on) { g_motion = on != 0; }
EMSCRIPTEN_KEEPALIVE void ui_backdrop(int mode) { g_backdrop = mode < 0 || mode > 2 ? 1 : mode; }

EMSCRIPTEN_KEEPALIVE void ui_pointer(double x, double y) {
  if (x == g_ptrX && y == g_ptrY) return;
  g_ptrX = (float)x; g_ptrY = (float)y;
  if (g_backdrop != 0) wake();
}

EMSCRIPTEN_KEEPALIVE void ui_slabs(int n) { g_domSlabN = std::max(0, std::min(4, n)); }
EMSCRIPTEN_KEEPALIVE void ui_slab(int i, double x, double y, double w, double h, double rad) {
  if (i >= 0 && i < 4) g_domSlabs[i] = {Rect{(float)x, (float)y, (float)w, (float)h}, (float)rad, 0.8f};
}

EMSCRIPTEN_KEEPALIVE void ui_chart_engine(int tv) { g_tv = tv != 0; }
EMSCRIPTEN_KEEPALIVE void ui_tv_ready(int on) { g_tvReady = on != 0; }

EMSCRIPTEN_KEEPALIVE void ui_icon_begin(int w, int h, int cell, int image, int cols, const char* names) {
  g_iconNames.clear();
  g_iconPixels.clear();
  g_iconW = g_iconH = 0;
  if (w <= 0 || h <= 0 || w > 4096 || h > 4096 || cell <= 0 || image <= 0 || image > cell || cols <= 0) return;
  g_iconW = w; g_iconH = h; g_iconCell = cell; g_iconImage = image; g_iconCols = cols;
  g_iconPixels.assign((size_t)w * h * 4, 0);
  std::string all = names ? names : "";
  for (size_t at = 0; at <= all.size();) {
    size_t end = all.find(',', at);
    if (end == std::string::npos) end = all.size();
    g_iconNames.push_back(all.substr(at, end - at));
    at = end + 1;
  }
}
EMSCRIPTEN_KEEPALIVE void ui_icon_rows(int y, const uint8_t* rgba, int bytes) {
  size_t at = (size_t)std::max(0, y) * g_iconW * 4;
  if (!rgba || bytes <= 0 || y < 0 || at + (size_t)bytes > g_iconPixels.size()) return;
  std::memcpy(g_iconPixels.data() + at, rgba, (size_t)bytes);
}
EMSCRIPTEN_KEEPALIVE void ui_icon_end() { g_iconDirty = !g_iconPixels.empty(); }
EMSCRIPTEN_KEEPALIVE void ui_glow(int on) { g_glow = on != 0; }

EMSCRIPTEN_KEEPALIVE void ui_open_markets() {
  if (!g_mktOpen) js_sfx("open");
  g_mktOpen = true;
  g_indOpen = g_groupOpen = false;
  g_mktCursor = -2;
  g_mktKeys = false;
  g_mktQuery.clear();
  g_mktTypedAt = g_now;
}
EMSCRIPTEN_KEEPALIVE void ui_layout(int sideLeft, int sideWidth, int topRightWidth) {
  g_sideLeft = (float)sideLeft;
  g_sideWidth = (float)sideWidth;
  g_topRightWidth = (float)topRightWidth;
  g_layoutCached = true;
}

EMSCRIPTEN_KEEPALIVE void ui_wake() { g_dirty = true; }
EMSCRIPTEN_KEEPALIVE void ui_visibility(int visible) {
  g_hidden = visible == 0;
  if (!g_hidden) {
    g_now = emscripten_get_now() / 1000.0;
    g_dt = 0;
  }
}
}

static void fluxField(float W, float H) {
  SceneField field;
  if (!fieldOn()) { g_fieldLive = false; g_renderer.setSceneField(field); return; }
  static double t = 0, phase = 0, flow = 0, busy = 0, last = 0;
  static float px = -1, py = -1;

  const double now = emscripten_get_now() / 1000.0;
  const float dt = last > 0 ? (float)std::min(0.1, std::max(0.0, now - last)) : 0.016f;
  last = now;
  const bool live = g_backdrop == 1 && g_motion;
  g_fieldLive = live;
  if (live) {
    t += dt;
    double want = 0, act = 0;
    if (Market* m = market(g_selected)) {
      tapeAge(*m);
      const double sum = m->tapeBuy + m->tapeSell;
      act = 1.0 - std::exp(-m->tapeN / 6.0);
      if (sum > 0) want = (m->tapeBuy - m->tapeSell) / sum * act;
    }
    const double k = 1.0 - std::exp(-dt * 1.2);
    flow += (want - flow) * k;
    busy += (act - busy) * k;
    phase = std::fmod(phase + dt * (0.25 * (1.0 - std::fabs(flow)) + 1.2 * flow), 65536.0);
  }

  float tx = g_ptrX >= 0 ? g_ptrX : W * 0.6f + 120.0f * (float)std::sin(0.07 * t);
  float ty = g_ptrX >= 0 ? g_ptrY : H * 0.42f + 70.0f * (float)std::cos(0.05 * t);
  if (px < 0 || !g_motion) { px = tx; py = ty; }
  else {
    const float k = 1.0f - std::exp(-dt * 6.0f);
    px += (tx - px) * k; py += (ty - py) * k;
    if (std::fabs(tx - px) + std::fabs(ty - py) > 2.5f) g_busy = true;
  }

  field.strength = (g_light ? 0.9f : 0.58f) * (W < 720 ? 0.5f : 1.0f);
  field.light = g_light;
  field.phase = (float)phase;
  field.beads = (float)(0.75 + 0.9 * busy);
  field.spacing = 34.0f;
  const Color bg = T[C_BG], c1 = T[C_FX1], c2 = T[C_FX2];
  const float base[3] = {bg.r, bg.g, bg.b}, p3[3] = {c1.r, c1.g, c1.b}, m3[3] = {c2.r, c2.g, c2.b};
  std::memcpy(field.base, base, sizeof base);
  std::memcpy(field.plus, p3, sizeof p3);
  std::memcpy(field.minus, m3, sizeof m3);
  const float s = (float)t;
  const float poles[5][4] = {
    {-0.16f * W + 60 * std::sin(0.21f * s), 0.30f * H + 90 * std::sin(0.17f * s + 1.0f), 1.0f, 1.0f},
    {1.14f * W + 60 * std::cos(0.19f * s), 0.74f * H + 90 * std::cos(0.15f * s), -1.0f, 1.0f},
    {0.58f * W + 160 * std::sin(0.11f * s + 2.0f), -0.42f * H + 40 * std::sin(0.13f * s), -1.0f, 1.0f},
    {0.36f * W + 160 * std::cos(0.09f * s), 1.46f * H + 40 * std::cos(0.12f * s + 0.6f), 1.0f, 1.0f},
    {px, py, 0.5f, 0.0f},
  };
  field.poleCount = 5;
  std::memcpy(field.poles, poles, sizeof poles);
  auto add = [&](const Slab& b) {
    if (field.slabCount >= SceneField::kSlabs || b.r.w <= 0 || b.r.h <= 0) return;
    const int i = field.slabCount++;
    field.slabs[i][0] = b.r.x; field.slabs[i][1] = b.r.y; field.slabs[i][2] = b.r.w; field.slabs[i][3] = b.r.h;
    field.slabStyle[i][0] = b.rad; field.slabStyle[i][1] = b.under; field.slabStyle[i][2] = b.frost; field.slabStyle[i][3] = b.beads;
  };
  for (auto& b : g_slabs) add(b);
  for (int i = 0; i < g_domSlabN; ++i) add(g_domSlabs[i]);
  g_renderer.setSceneField(field);
}

static void frame() {
  if (g_hidden && g_inited) return;
  double w = 0, h = 0;
  emscripten_get_element_css_size("#canvas", &w, &h);
  if (w < 1.0 || h < 1.0) return;
  float dpr = (float)emscripten_get_device_pixel_ratio();
  int pw = std::max(1, (int)(w * dpr + 0.5)), ph = std::max(1, (int)(h * dpr + 0.5));
  static int cw = 0, ch = 0;
  if (pw != cw || ph != ch) { emscripten_set_canvas_element_size("#canvas", pw, ph); cw = pw; ch = ph; wake(); }
  {
    double t = emscripten_get_now() / 1000.0;
    bool quiet = g_inited && !g_dirty && !g_busyLast && !g_themeDirty && !g_mouseDown && t - g_wakeAt > 0.3;
    if (quiet && t - g_drawnAt < (g_fieldLive ? kFieldFrame : kIdleFrame)) { g_skipped = true; return; }
    g_drawnAt = t;
    g_dirty = false;
  }
  if (!g_renderer.ready("/fonts/Geist-Regular.ttf", kBaseFont, dpr)) return;
  if (!g_inited) {
    g_dl.setAtlas(g_renderer.atlas());
    g_dl.setPixelSnap(true);
    g_faceUi = 0;
    int m = g_renderer.atlas()->addFace("/fonts/Geist-Medium.ttf");
    g_faceMed = m >= 0 ? m : g_faceUi;
    int b = g_renderer.atlas()->addFace("/fonts/Geist-SemiBold.ttf");
    g_faceBold = b >= 0 ? b : g_faceMed;
    int mr = g_renderer.atlas()->addFace("/fonts/GeistMono-Regular.ttf");
    g_faceMono = mr >= 0 ? mr : g_faceUi;
    int mm = g_renderer.atlas()->addFace("/fonts/GeistMono-Medium.ttf");
    g_faceMonoMed = mm >= 0 ? mm : g_faceMono;
    if (!g_splitLoaded) {
      g_splitLoaded = true;
      char sb[32] = {0};
      if (js_ls_get("nd.split", sb, sizeof sb) > 0) {
        float v = std::strtof(sb, nullptr);
        if (v >= 0.22f && v <= 0.68f) g_lowerHFrac = v;
      }
    }
    g_inited = true;
    js_hide_splash();
    indLoad();
    int v;
    if ((v = js_hash("view", "price,depth,funding,details")) >= 0) g_chartView = v;
    if ((v = js_hash("tab", "positions,orders,history,fills,funding")) >= 0) g_bottomTab = v;
    if ((v = js_hash("book", "book,trades")) >= 0) g_bookTab = v;
    if ((v = js_hash("iv", "1m,5m,15m,1h,4h,1D,1W")) >= 0) { g_interval = v; js_interval(v); }
    if ((v = js_hash("ptab", "markets,trade,orders,receipts")) >= 0) g_pTab = v;
    if ((v = js_hash("pview", "chart,book,trades,positions")) >= 0) g_pView = v;
    if (g_pTab >= 2) { if (g_pTab == 2) g_pView = 3; g_pTab = 1; }
  }
  if (g_themeDirty) {
    g_renderer.setClearColor(T[C_BG].r, T[C_BG].g, T[C_BG].b);
    g_themeDirty = false;
  }
  g_dl.setQuality(g_renderer.fastPath() ? DrawList::Quality::Fast : DrawList::Quality::Full);
  if (g_iconDirty) {
    g_renderer.setImageAtlas(g_iconPixels.data(), g_iconW, g_iconH);
    std::vector<uint8_t>().swap(g_iconPixels);
    g_iconDirty = false;
    g_iconReady = true;
  }
  {
    PostFx fx;
    fx.grain = g_light ? 0.0f : 0.035f;

    fx.bloom = g_light || !g_glow ? 0.0f : 0.26f;
    g_renderer.setPostFx(fx);
  }
  {
    double now = emscripten_get_now() / 1000.0;

    g_dt = g_now > 0 && (!g_skipped || now - g_now < 0.07) ? (float)std::min(0.1, std::max(0.0, now - g_now)) : 0.016f;
    g_skipped = false;
    g_now = now;
    ++g_frame;
    pruneMotion();
    g_busy = false;
    if (!g_motion || g_scrollDrag) g_scroll = g_scrollTarget;
    else if (g_scroll != g_scrollTarget) {
      g_busy = true;
      g_scroll += (g_scrollTarget - g_scroll) * (1.0f - std::exp(-g_dt * 24.0f));
      if (std::fabs(g_scrollTarget - g_scroll) < 0.25f) g_scroll = g_scrollTarget;
      g_scrollActive = g_now;
    }
  }
  DrawList& dl = g_dl;
  dl.reset();
  g_hits.clear();
  g_slabs.clear();
  g_scrollRect = {0, 0, 0, 0};
  g_bottomRect = {0, 0, 0, 0};
  g_splitRect = {0, 0, 0, 0};

  float W = (float)w, H = (float)h;
  if (W < 720) {
    g_mktOpen = false;
    g_menuBlock[0] = g_menuBlock[1] = Rect{0, 0, 0, 0};
    tvPlace(false, Rect{0, 0, 0, 0});
    drawPhone(dl, W, H);
  } else {

    const float P = 8, G = 8;
    Rect top{0, 0, W, 52};
    Rect favs{0, top.h, W, kFavH};
    Rect mkt{0, favs.y + favs.h, W, kStripH};
    Rect status{0, H - 30, W, 30};
    float wy = mkt.y + mkt.h + P, wh = status.y - P - wy;
    g_workY = wy; g_workH = wh;
    float ax = P, aw = W - 2 * P;
    float sl = g_layoutCached ? g_sideLeft : (float)js_side_left();
    float sw = g_layoutCached ? g_sideWidth : (float)js_side_width();
    if (sw > 0) {
      if (sl < W * 0.5f) { ax = sl + sw + G; aw = W - P - ax; }
      else aw = sl - G - P;
    }
    ambient(dl, W, H);
    drawFavRow(dl, favs);
    drawMarketBar(dl, mkt);
    if (aw > 200 && wh > 200) {
      float bookW = aw >= 760 ? 290.0f : 0;
      float lowerH = std::max(160.0f, std::min(286.0f, wh - G - 300));
      float upperH = wh - G - lowerH;
      float chartW = bookW > 0 ? aw - bookW - G : aw;
      drawChart(dl, {ax, wy, chartW, upperH});
      if (bookW > 0) drawBook(dl, {ax + chartW + G, wy, bookW, upperH});

      drawBottom(dl, {ax, wy + upperH + G, aw, lowerH});
    }
    drawTopBar(dl, top, W);
    drawStatus(dl, status);
    drawGroupMenu(dl);
    drawIndMenu(dl);
    drawMarketMenu(dl);
  }
  dl.setFont(0);
  dl.setTextScale(1.0f);
  fluxField((float)w, (float)h);
  g_renderer.render(dl, pw, ph, dpr);

  static int lastPointer = -1;
  int pointer = 0;
  if (g_splitDrag || (g_splitRect.w > 0 && hot(g_splitRect))) pointer = 4;
  else if (g_scrollDrag) pointer = 3;
  else {
    for (auto& hh : g_hits) if (hh.r.contains(g_mouseX, g_mouseY)) { pointer = 1; break; }
    if (!pointer && g_scrollMax > 0 && g_scrollTrackRect.w > 0 && g_scrollTrackRect.contains(g_mouseX, g_mouseY)) pointer = 1;
    if (g_chartDrag) pointer = 3;
    else if (!pointer && plotLive() && g_plotRect.contains(g_mouseX, g_mouseY)) pointer = 2;
  }
  if (pointer != lastPointer) { js_cursor(pointer); lastPointer = pointer; }
  g_busyLast = g_busy;
}

int main() {
  gpu_set_error_handler(js_error);
  g_renderer.setBrowserBlend(true);
  g_renderer.beginInit("#canvas");
  emscripten_set_mousedown_callback("#canvas", nullptr, EM_TRUE, onMouse);
  emscripten_set_mousemove_callback("#canvas", nullptr, EM_TRUE, onMouse);
  emscripten_set_mouseleave_callback("#canvas", nullptr, EM_TRUE, onMouse);
  emscripten_set_mouseup_callback(EMSCRIPTEN_EVENT_TARGET_WINDOW, nullptr, EM_TRUE, onUp);
  emscripten_set_wheel_callback("#canvas", nullptr, EM_TRUE, onWheel);
  emscripten_set_dblclick_callback("#canvas", nullptr, EM_TRUE, onDbl);
  emscripten_set_keydown_callback(EMSCRIPTEN_EVENT_TARGET_WINDOW, nullptr, EM_TRUE, onKey);
  emscripten_set_main_loop(frame, 0, true);
  return 0;
}
